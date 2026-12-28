//! Write a short MJPEG AVI from synthetic solid-colour frames for manual
//! inspection with `ffprobe` / `ffmpeg` / a media player.
//!
//! ```text
//! cargo run -p om-record --example write_sample_avi -- /tmp/sample.avi [frames]
//! ffprobe -v error -select_streams v:0 \
//!   -show_entries stream=codec_name,width,height,nb_frames -of default=nw=1 /tmp/sample.avi
//! ```

use image::ImageEncoder;
use om_core::{Frame, PixelFormat};
use om_record::MjpegAviWriter;

const WIDTH: u32 = 320;
const HEIGHT: u32 = 240;
const FPS: f32 = 10.0;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let path = args
        .next()
        .unwrap_or_else(|| "om-record-sample.avi".to_string());
    let frames: u32 = match args.next() {
        Some(raw) => raw.parse()?,
        None => 10,
    };

    let mut writer = MjpegAviWriter::create(&path, WIDTH, HEIGHT, FPS)?;
    for seq in 0..frames {
        let frame = synthetic_frame(u64::from(seq))?;
        writer.write_frame(&frame)?;
    }
    let written = writer.frames_written();
    let nominal = writer.duration();
    writer.finish()?;

    let size = std::fs::metadata(&path)?.len();
    println!(
        "wrote {written} frames ({WIDTH}x{HEIGHT} @ {FPS} fps, {:.2}s nominal) to {path} ({size} bytes)",
        nominal.as_secs_f64()
    );
    Ok(())
}

/// A hue-rotating solid-colour 320x240 JPEG wrapped in an MJPEG [`Frame`].
fn synthetic_frame(seq: u64) -> Result<Frame, Box<dyn std::error::Error>> {
    let phase = (seq % 30) as f32 / 30.0 * std::f32::consts::TAU;
    let rgb = [
        (127.5 + 127.5 * phase.sin()) as u8,
        (127.5 + 127.5 * (phase + 2.094).sin()) as u8,
        (127.5 + 127.5 * (phase + 4.189).sin()) as u8,
    ];
    let img = image::RgbImage::from_pixel(WIDTH, HEIGHT, image::Rgb(rgb));
    let mut jpeg = Vec::new();
    let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 80);
    encoder.write_image(img.as_raw(), WIDTH, HEIGHT, image::ExtendedColorType::Rgb8)?;
    Ok(Frame::new(
        "synthetic",
        seq,
        seq * (1_000_000_000 / FPS as u64),
        WIDTH,
        HEIGHT,
        PixelFormat::Mjpeg,
        jpeg,
    ))
}
