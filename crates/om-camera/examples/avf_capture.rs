//! Capture a few frames through the macOS AVFoundation backend.
//!
//! Usage: `cargo run -p om-camera --example avf_capture -- [width height fps frames] [--name <substr>] [--id <uniqueID>]`
//!
//! Defaults: 1280 720 30 10 frames, first enumerated camera.
//!
//! macOS may show a camera permission prompt for the terminal on first use; the
//! backend waits at most 10 s for an answer and then reports `PermissionDenied`.

#[cfg(target_os = "macos")]
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
use om_camera::MacOsBackend;
#[cfg(target_os = "macos")]
use om_core::camera::CameraBackend;

#[cfg(target_os = "macos")]
struct Args {
    width: u32,
    height: u32,
    fps: f32,
    frames: usize,
    name: Option<String>,
    id: Option<String>,
}

#[cfg(target_os = "macos")]
fn parse_args() -> Args {
    let mut args = Args {
        width: 1280,
        height: 720,
        fps: 30.0,
        frames: 10,
        name: None,
        id: None,
    };
    let mut positional: Vec<String> = Vec::new();
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--name" => args.name = it.next(),
            "--id" => args.id = it.next(),
            "-h" | "--help" => {
                println!(
                    "usage: avf_capture [width height fps frames] [--name <substr>] [--id <uniqueID>]"
                );
                std::process::exit(0);
            }
            other => positional.push(other.to_string()),
        }
    }
    if let Some(v) = positional.first().and_then(|s| s.parse().ok()) {
        args.width = v;
    }
    if let Some(v) = positional.get(1).and_then(|s| s.parse().ok()) {
        args.height = v;
    }
    if let Some(v) = positional.get(2).and_then(|s| s.parse().ok()) {
        args.fps = v;
    }
    if let Some(v) = positional.get(3).and_then(|s| s.parse().ok()) {
        args.frames = v;
    }
    args
}

#[cfg(target_os = "macos")]
fn main() {
    let args = parse_args();
    let backend = MacOsBackend::new();

    let devices = match backend.enumerate() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("enumerate failed: {e}");
            std::process::exit(1);
        }
    };
    let Some(info) = devices.into_iter().find(|d| {
        args.id.as_deref().is_none_or(|id| d.id == id)
            && args
                .name
                .as_deref()
                .is_none_or(|n| d.name.to_lowercase().contains(&n.to_lowercase()))
    }) else {
        eprintln!("no matching AVFoundation camera found");
        std::process::exit(1);
    };

    println!(
        "opening '{}' (id={}, vendor={:?}, product={:?})",
        info.name, info.id, info.vendor_id, info.product_id
    );
    let mut device = match backend.open(&info.id) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("open failed: {e}");
            std::process::exit(1);
        }
    };

    match device.configure(args.width, args.height, args.fps) {
        Ok(fmt) => println!(
            "configured: {}x{} {} @ {:.2} fps",
            fmt.width, fmt.height, fmt.pixel_format, fmt.fps
        ),
        Err(e) => {
            eprintln!("configure failed: {e}");
            std::process::exit(1);
        }
    }

    // Small bounded channel: frames are dropped if the consumer falls behind.
    let (tx, rx) = crossbeam_channel::bounded(4);
    if let Err(e) = device.start(tx) {
        eprintln!("start failed: {e}");
        std::process::exit(1);
    }

    let target = args.frames.max(1);
    let mut received = 0usize;
    let mut first_ts: Option<Instant> = None;
    let mut last_ts: Option<Instant> = None;
    let deadline = Instant::now() + Duration::from_secs(20);
    while received < target {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            eprintln!("timed out waiting for frames (received {received}/{target})");
            break;
        }
        match rx.recv_timeout(remaining.min(Duration::from_secs(5))) {
            Ok(frame) => {
                let now = Instant::now();
                first_ts.get_or_insert(now);
                last_ts = Some(now);
                println!(
                    "frame seq={} {}x{} {} byte_len={} ts_ns={}",
                    frame.seq,
                    frame.width,
                    frame.height,
                    frame.format,
                    frame.byte_len(),
                    frame.timestamp_ns
                );
                received += 1;
            }
            Err(e) => {
                eprintln!("frame receive error: {e}");
                break;
            }
        }
    }

    if let (Some(first), Some(last), n) = (first_ts, last_ts, received) {
        let elapsed = last.duration_since(first).as_secs_f64();
        if n > 1 && elapsed > 0.0 {
            println!(
                "received {n} frame(s), average fps ~{:.2} over {:.3}s",
                (n - 1) as f64 / elapsed,
                elapsed
            );
        } else {
            println!("received {n} frame(s)");
        }
    }

    if let Err(e) = device.stop() {
        eprintln!("stop failed: {e}");
    }
    println!("stopped");
    if received == 0 {
        std::process::exit(2);
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {
    println!("macos only");
}
