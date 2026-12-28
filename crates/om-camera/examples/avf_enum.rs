//! Enumerate AVFoundation video devices and their NV12 capture formats.
//!
//! Usage: `cargo run -p om-camera --example avf_enum`
//!
//! This only reads device metadata (`AVCaptureDeviceDiscoverySession` and
//! `AVCaptureDevice.formats`) and does not require camera permission.

#[cfg(target_os = "macos")]
use om_camera::MacOsBackend;
#[cfg(target_os = "macos")]
use om_core::camera::CameraBackend;

#[cfg(target_os = "macos")]
fn main() {
    let backend = MacOsBackend::new();
    let devices = match backend.enumerate() {
        Ok(devices) => devices,
        Err(e) => {
            eprintln!("enumerate failed: {e}");
            std::process::exit(1);
        }
    };

    if devices.is_empty() {
        println!("no AVFoundation video devices found");
        return;
    }

    println!("found {} AVFoundation video device(s)", devices.len());
    for info in &devices {
        let model = backend
            .model_id(&info.id)
            .unwrap_or_else(|e| format!("<error: {e}>"));
        println!(
            "=== Device: {} | id={} | model={} | vendor_id={:?} product_id={:?} | backend={}",
            info.name, info.id, model, info.vendor_id, info.product_id, info.backend
        );
        match backend.formats_for(&info.id) {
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
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {
    println!("macos only");
}
