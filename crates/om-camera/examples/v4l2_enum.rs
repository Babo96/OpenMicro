//! Enumerate V4L2 video capture devices and the capture formats they expose.
//!
//! Usage: `cargo run -p om-camera --example v4l2_enum`
//!
//! Devices are discovered by scanning `/dev/videoN` (see `om_camera::LinuxBackend`).
//! Opening a node requires read/write access (usually membership in the `video`
//! group). Non-Linux targets compile a stub that prints `linux only`.

#[cfg(target_os = "linux")]
fn main() {
    use om_camera::LinuxBackend;
    use om_core::camera::CameraBackend;

    let backend = LinuxBackend::new();
    let devices = match backend.enumerate() {
        Ok(devices) => devices,
        Err(e) => {
            eprintln!("enumerate failed: {e}");
            std::process::exit(1);
        }
    };

    if devices.is_empty() {
        println!("no V4L2 video capture devices found");
        return;
    }

    println!("found {} V4L2 video capture device(s)", devices.len());
    for info in &devices {
        println!(
            "=== Device: {} | id={} | vendor_id={:?} product_id={:?} | backend={}",
            info.name, info.id, info.vendor_id, info.product_id, info.backend
        );
        match backend.open(&info.id) {
            Ok(mut device) => match device.formats() {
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
            },
            Err(e) => println!("  open error: {e}"),
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn main() {
    println!("linux only");
}
