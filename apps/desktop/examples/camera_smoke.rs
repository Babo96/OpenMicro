//! Headless smoke test for the real macOS camera path.
//!
//! Opens `MacOsBackend`, picks the USB camera, configures 1280×720@30, receives
//! ~10 frames, decodes them with `om_image::decode_frame` and verifies they are
//! non-uniform RGBA8. Then opens the UVC control transport, probes hardware
//! controls and sets brightness 40 → 50 with read-back. Exits nonzero on failure.
//!
//! Run with: `cargo run -p openmicro --example camera_smoke`

#[cfg(not(target_os = "macos"))]
fn main() {
    println!("camera_smoke: macOS-only example (AVFoundation backend) — nothing to do on this OS.");
}

#[cfg(target_os = "macos")]
mod macos {
    use std::time::{Duration, Instant};

    use om_camera::MacOsBackend;
    use om_core::camera::CameraBackend;
    use om_core::controls::{ids, ControlValue};
    use om_ctrl::{DeviceSelector, UvcControlTransport};
    use om_image::decode_frame;

    const WIDTH: u32 = 1280;
    const HEIGHT: u32 = 720;
    const FPS: f32 = 30.0;
    const TARGET_FRAMES: usize = 10;
    const FRAME_TIMEOUT: Duration = Duration::from_secs(5);

    pub(super) fn main() {
        if let Err(e) = run() {
            eprintln!("camera_smoke FAILED: {e}");
            std::process::exit(1);
        }
        println!("camera_smoke OK");
    }

    fn run() -> Result<(), String> {
        let backend = MacOsBackend::new();
        let cameras = backend
            .enumerate()
            .map_err(|e| format!("enumerate failed: {e}"))?;
        if cameras.is_empty() {
            return Err("no cameras found".into());
        }
        println!("found {} camera(s):", cameras.len());
        for c in &cameras {
            println!(
                "  - name={:?} id={:?} vid={:?} pid={:?} backend={}",
                c.name, c.id, c.vendor_id, c.product_id, c.backend
            );
        }
        let info = cameras
            .iter()
            .find(|c| {
                let n = c.name.to_ascii_lowercase();
                n.contains("usb") || n.contains("uvc")
            })
            .unwrap_or(&cameras[0])
            .clone();
        println!("selected camera: {:?} ({})", info.name, info.id);

        let mut device = backend
            .open(&info.id)
            .map_err(|e| format!("open {:?} failed: {e}", info.name))?;

        let formats = device.formats().map_err(|e| format!("formats failed: {e}"))?;
        println!("formats ({}):", formats.len());
        for f in &formats {
            println!(
                "  - {}x{} {} {:.0}-{:.0} fps",
                f.width,
                f.height,
                f.pixel_format.as_str(),
                f.min_fps,
                f.max_fps
            );
        }

        let stream = device
            .configure(WIDTH, HEIGHT, FPS)
            .map_err(|e| format!("configure {WIDTH}x{HEIGHT}@{FPS} failed: {e}"))?;
        println!(
            "configured: {}x{} {} @ {:.1} fps",
            stream.width,
            stream.height,
            stream.pixel_format.as_str(),
            stream.fps
        );

        let (tx, rx) = crossbeam_channel::bounded(8);
        device.start(tx).map_err(|e| format!("start failed: {e}"))?;

        let started = Instant::now();
        let mut received = 0usize;
        let mut raw_bytes_total = 0usize;
        let mut first_raw = 0usize;
        let mut last_seq = 0u64;
        let mut first_frame_at: Option<Instant> = None;
        let mut last_frame_at: Option<Instant> = None;
        let mut decoded_dims = (0u32, 0u32);

        while received < TARGET_FRAMES {
            let raw = match rx.recv_timeout(FRAME_TIMEOUT) {
                Ok(f) => f,
                Err(e) => {
                    let _ = device.stop();
                    return Err(format!(
                        "timed out waiting for frame {} ({e}) after {:.1}s",
                        received + 1,
                        started.elapsed().as_secs_f32()
                    ));
                }
            };
            let now = Instant::now();
            first_frame_at.get_or_insert(now);
            last_frame_at = Some(now);
            last_seq = raw.seq;

            if received == 0 {
                first_raw = raw.data.len();
            }
            raw_bytes_total += raw.data.len();
            if received == 0 || received == TARGET_FRAMES - 1 {
                println!(
                    "frame {}: {}x{} {} raw={} bytes",
                    raw.seq,
                    raw.width,
                    raw.height,
                    raw.format.as_str(),
                    raw.data.len()
                );
            }

            let decoded = decode_frame(&raw)
                .map_err(|e| format!("decode failed on frame {}: {e}", raw.seq))?;
            let expected = (decoded.width as usize)
                .checked_mul(decoded.height as usize)
                .and_then(|n| n.checked_mul(4))
                .ok_or_else(|| "decoded dimensions overflow".to_string())?;
            if decoded.rgba.len() != expected {
                return Err(format!(
                    "decoded RGBA length {} != expected {} ({}x{})",
                    decoded.rgba.len(),
                    expected,
                    decoded.width,
                    decoded.height
                ));
            }
            if !is_non_uniform(&decoded.rgba, decoded.width, decoded.height) {
                return Err(format!("frame {} decoded to a uniform image", raw.seq));
            }
            if decoded_dims == (0, 0) {
                decoded_dims = (decoded.width, decoded.height);
            }
            received += 1;
        }

        let _ = device.stop();
        let span = last_frame_at
            .and_then(|last| first_frame_at.map(|first| last.duration_since(first)))
            .unwrap_or_default();
        let avg_fps = if span.as_secs_f32() > 0.0 {
            (received.saturating_sub(1)) as f32 / span.as_secs_f32()
        } else {
            0.0
        };
        println!(
            "received {received} frames (last seq {last_seq}) in {:.2}s total; decoded {}x{} RGBA",
            started.elapsed().as_secs_f32(),
            decoded_dims.0,
            decoded_dims.1
        );
        println!(
            "raw bytes: first={first_raw} avg={:.0}; avg fps over received span: {avg_fps:.1}",
            raw_bytes_total as f32 / received as f32
        );

        // ---- UVC hardware controls -------------------------------------------
        let (Some(vid), Some(pid)) = (info.vendor_id, info.product_id) else {
            return Err("camera info has no USB vendor/product id; cannot probe UVC".into());
        };
        let selector = DeviceSelector {
            vendor_id: Some(vid),
            product_id: Some(pid),
            interface: None,
            timeout_ms: 500,
        };
        let transport =
            UvcControlTransport::open(&selector).map_err(|e| format!("UVC open failed: {e}"))?;
        if let Some(di) = transport.device_info() {
            println!(
                "UVC device: {:04x}:{:04x} {} (vc interface {})",
                di.vendor_id, di.product_id, di.bcd_device, di.vc_interface
            );
        }
        let probed = transport.probe_controls();
        println!("UVC probed controls: {}", probed.len());
        for c in &probed {
            println!(
                "  - {} {:?} (writable={})",
                c.id,
                c.current,
                c.writable
            );
        }
        if probed.iter().any(|c| c.id == ids::BRIGHTNESS) {
            for target in [40i64, 50i64] {
                transport
                    .set(ids::BRIGHTNESS, &ControlValue::Int(target))
                    .map_err(|e| format!("set brightness {target} failed: {e}"))?;
                let actual = transport
                    .get(ids::BRIGHTNESS)
                    .map_err(|e| format!("get brightness failed: {e}"))?;
                println!("brightness set {target} -> read back {actual:?}");
                if actual != ControlValue::Int(target) {
                    return Err(format!(
                        "brightness read-back mismatch: wanted {target}, got {actual:?}"
                    ));
                }
            }
        } else {
            println!("brightness control not exposed; skipping brightness read-back");
        }

        Ok(())
    }

    /// True when the RGBA image has at least two distinct pixel values.
    fn is_non_uniform(rgba: &[u8], width: u32, height: u32) -> bool {
        if width == 0 || height == 0 {
            return false;
        }
        let first = &rgba[0..4];
        let step_x = (width / 16).max(1);
        let step_y = (height / 16).max(1);
        let mut y = 0;
        while y < height {
            let mut x = 0;
            while x < width {
                let i = ((y * width + x) * 4) as usize;
                if &rgba[i..i + 4] != first {
                    return true;
                }
                x += step_x;
            }
            y += step_y;
        }
        false
    }}

#[cfg(target_os = "macos")]
fn main() {
    macos::main();
}
