//! Enumerate Windows Media Foundation video capture devices, their capture
//! formats and their hardware controls.
//!
//! Usage: `cargo run -p om-camera --example msmf_enum` (on Windows).
//!
//! Devices are discovered with `MFEnumDeviceSources` (see
//! `om_camera::WindowsBackend`); `id` is the device's symbolic link. Controls are
//! probed through DirectShow, so only cameras whose DirectShow filter exposes
//! `IAMVideoProcAmp`/`IAMCameraControl` list any. Non-Windows targets compile a
//! stub that prints `windows only`.

#[cfg(target_os = "windows")]
fn main() {
    use om_camera::WindowsBackend;
    use om_core::camera::CameraBackend;

    let backend = WindowsBackend::new();
    let devices = match backend.enumerate() {
        Ok(devices) => devices,
        Err(e) => {
            eprintln!("enumerate failed: {e}");
            std::process::exit(1);
        }
    };

    if devices.is_empty() {
        println!("no Media Foundation video capture devices found");
        return;
    }

    println!("found {} Media Foundation video capture device(s)", devices.len());
    for info in &devices {
        println!(
            "=== Device: {} | id={} | backend={}",
            info.name, info.id, info.backend
        );
        match backend.open(&info.id) {
            Ok(mut device) => {
                match device.formats() {
                    Ok(formats) => {
                        println!("formats: {}", formats.len());
                        for f in &formats {
                            println!(
                                "  {}x{} {} fps {:.0}-{:.0}",
                                f.width, f.height, f.pixel_format, f.min_fps, f.max_fps
                            );
                        }
                    }
                    Err(e) => println!("  formats error: {e}"),
                }
                match device.controls() {
                    Ok(controls) => {
                        println!("controls: {}", controls.len());
                        for c in &controls {
                            let range = match &c.kind {
                                om_core::controls::ControlKind::Integer {
                                    min, max, step, ..
                                } => format!(" [{min}..={max} step {step}]"),
                                _ => String::new(),
                            };
                            println!("  {} ({}) = {:?}{}", c.id, c.label, c.current, range);
                        }
                    }
                    Err(e) => println!("  controls error: {e}"),
                }
            }
            Err(e) => println!("  open error: {e}"),
        }
    }
}

#[cfg(not(target_os = "windows"))]
fn main() {
    println!("windows only");
}
