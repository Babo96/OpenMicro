//! Record an animated synthetic test pattern to an MP4 file.
//!
//! ```text
//! record_synthetic [--backend auto|hw|sw] [--out PATH] [--codec h264|hevc]
//!                  [--format rgba|nv12] [--fps FPS] [--bitrate BPS]
//!                  [--keyint SECONDS] [WIDTH HEIGHT FRAMES]
//! ```
//!
//! Defaults: `--backend auto --codec h264 --format rgba --fps 30`, preset
//! bitrate and 2 s keyframes, `1280 720 60`, output in the system temp dir.
//!
//! The moving pattern (shifting colour gradients plus a white box travelling
//! across the frame) gives the encoder real inter-frame motion. Frame
//! generation is done before the timed section, so the printed encode time and
//! frame rate reflect only `push_frame` + `finish` cost.
//!
//! Example:
//!
//! ```sh
//! cargo run -p om-encode --example record_synthetic -- --backend hw --out /tmp/hw.mp4 1920 1080 120
//! ffprobe -v error -show_entries stream=codec_name,width,height,r_frame_rate,nb_frames -of default=nw=1 /tmp/hw.mp4
//! ```

use std::path::PathBuf;
use std::time::Instant;

use bytes::Bytes;
use om_core::{Frame, PixelFormat};
use om_encode::color::{nv12_len, rgba_to_nv12, ColorMatrix};
use om_encode::{create_recorder, preset_bitrate, Acceleration, RecordConfig, VideoCodec};

struct Args {
    backend: Acceleration,
    out: Option<PathBuf>,
    codec: VideoCodec,
    format: PixelFormat,
    fps: f32,
    bitrate: Option<u32>,
    keyint: f32,
    width: u32,
    height: u32,
    frames: u64,
}

impl Default for Args {
    fn default() -> Self {
        Self {
            backend: Acceleration::Auto,
            out: None,
            codec: VideoCodec::H264,
            format: PixelFormat::Rgba8,
            fps: 30.0,
            bitrate: None,
            keyint: 2.0,
            width: 1280,
            height: 720,
            frames: 60,
        }
    }
}

fn usage() -> ! {
    eprintln!(
        "usage: record_synthetic [--backend auto|hw|sw] [--out PATH] [--codec h264|hevc]\n\
         \x20                       [--format rgba|nv12] [--fps FPS] [--bitrate BPS]\n\
         \x20                       [--keyint SECONDS] [WIDTH HEIGHT FRAMES]"
    );
    std::process::exit(2);
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args::default();
    let mut positional: Vec<String> = Vec::new();
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--backend" => {
                args.backend = match it.next().as_deref() {
                    Some("auto") => Acceleration::Auto,
                    Some("hw") | Some("hardware") => Acceleration::HardwareOnly,
                    Some("sw") | Some("software") => Acceleration::SoftwareOnly,
                    other => return Err(format!("invalid --backend value: {other:?}")),
                };
            }
            "--out" => {
                args.out = Some(PathBuf::from(it.next().ok_or("--out needs a path")?));
            }
            "--codec" => {
                let value = it.next().ok_or("--codec needs h264 or hevc")?;
                args.codec = VideoCodec::parse(&value)
                    .ok_or_else(|| format!("invalid --codec value: {value}"))?;
            }
            "--format" => {
                args.format = match it.next().as_deref() {
                    Some("rgba") | Some("rgba8") => PixelFormat::Rgba8,
                    Some("nv12") => PixelFormat::Nv12,
                    other => return Err(format!("invalid --format value: {other:?}")),
                };
            }
            "--fps" => {
                args.fps = it
                    .next()
                    .ok_or("--fps needs a value")?
                    .parse()
                    .map_err(|_| "--fps: not a number".to_string())?;
            }
            "--bitrate" => {
                args.bitrate = Some(
                    it.next()
                        .ok_or("--bitrate needs a value")?
                        .parse()
                        .map_err(|_| "--bitrate: not an integer".to_string())?,
                );
            }
            "--keyint" => {
                args.keyint = it
                    .next()
                    .ok_or("--keyint needs a value")?
                    .parse()
                    .map_err(|_| "--keyint: not a number".to_string())?;
            }
            "-h" | "--help" => usage(),
            other if other.starts_with("--") => return Err(format!("unknown option: {other}")),
            other => positional.push(other.to_string()),
        }
    }
    if !positional.is_empty() {
        if positional.len() != 3 {
            return Err("expected exactly three positional arguments: WIDTH HEIGHT FRAMES".into());
        }
        args.width = positional[0].parse().map_err(|_| "WIDTH: not an integer")?;
        args.height = positional[1]
            .parse()
            .map_err(|_| "HEIGHT: not an integer")?;
        args.frames = positional[2]
            .parse()
            .map_err(|_| "FRAMES: not an integer")?;
    }
    Ok(args)
}

/// Fill `out` with frame `index` of an animated RGBA test pattern.
fn fill_synthetic_rgba(index: u64, width: u32, height: u32, out: &mut Vec<u8>) {
    let w = width as usize;
    let h = height as usize;
    out.resize(w * h * 4, 255);
    let t = (index * 7) as i32 % 256;

    for y in 0..h {
        let gy = (y * 255 / h.max(1)) as i32;
        let row = &mut out[y * w * 4..(y + 1) * w * 4];
        for x in 0..w {
            let gx = (x * 255 / w.max(1)) as i32;
            let p = &mut row[x * 4..x * 4 + 4];
            p[0] = ((gx + t) & 0xff) as u8;
            p[1] = ((gy + t / 2) & 0xff) as u8;
            p[2] = (((gx ^ gy) + t) & 0xff) as u8;
            p[3] = 255;
        }
    }

    // A white box travelling left-to-right gives the encoder clear motion.
    let bw = (w / 8).max(8);
    let bh = (h / 8).max(8);
    let span = w.saturating_sub(bw).max(1) as u64;
    let bx = ((index * 9) % span) as usize;
    let by = (h - bh) / 2;
    for y in by..(by + bh).min(h) {
        let row = &mut out[y * w * 4..(y + 1) * w * 4];
        for x in bx..(bx + bw).min(w) {
            let p = &mut row[x * 4..x * 4 + 4];
            p[0] = 255;
            p[1] = 255;
            p[2] = 255;
            p[3] = 255;
        }
    }
}

fn main() {
    let args = match parse_args() {
        Ok(a) => a,
        Err(msg) => {
            eprintln!("error: {msg}");
            usage();
        }
    };

    let config = RecordConfig {
        codec: args.codec,
        width: args.width,
        height: args.height,
        fps: args.fps,
        bitrate_bps: args
            .bitrate
            .unwrap_or_else(|| preset_bitrate(args.codec, args.width, args.height, args.fps)),
        keyframe_interval_s: args.keyint,
        acceleration: args.backend,
    };
    let backend_tag = match args.backend {
        Acceleration::Auto => "auto",
        Acceleration::HardwareOnly => "hw",
        Acceleration::SoftwareOnly => "sw",
    };
    let out = args.out.clone().unwrap_or_else(|| {
        std::env::temp_dir().join(format!(
            "om-encode-synthetic-{backend_tag}-{}.mp4",
            args.codec.as_str()
        ))
    });

    println!(
        "config: {}x{} @ {:.2} fps, {}, {} bps, keyint {:.1}s, acceleration={:?}, input={}",
        config.width,
        config.height,
        config.fps,
        config.codec,
        config.bitrate_bps,
        config.keyframe_interval_s,
        config.acceleration,
        args.format
    );

    let mut recorder = match create_recorder(&out, &config) {
        Ok(r) => r,
        Err(err) => {
            eprintln!("error: failed to create recorder: {err}");
            std::process::exit(1);
        }
    };
    let info = recorder.info().clone();
    println!(
        "recorder: backend=\"{}\" hardware={} codec={} container={} path={}",
        info.backend,
        info.hardware,
        info.codec,
        info.container,
        info.path.display()
    );

    let w = args.width as usize;
    let h = args.height as usize;
    let mut rgba = Vec::new();

    // Pre-generate every frame first so the measured time is pure encoding
    // (plus colour conversion for RGBA input).
    let mut frames: Vec<Frame> = Vec::with_capacity(args.frames as usize);
    for index in 0..args.frames {
        fill_synthetic_rgba(index, args.width, args.height, &mut rgba);
        let (format, data) = match args.format {
            PixelFormat::Nv12 => {
                let nv12 = match rgba_to_nv12(&rgba, w, h, ColorMatrix::Bt709) {
                    Ok(v) => v,
                    Err(err) => {
                        eprintln!("error: colour conversion failed: {err}");
                        std::process::exit(1);
                    }
                };
                debug_assert_eq!(nv12.len(), nv12_len(w, h));
                (PixelFormat::Nv12, nv12)
            }
            _ => (PixelFormat::Rgba8, rgba.clone()),
        };
        frames.push(Frame::new(
            "synthetic",
            index,
            index * 1_000_000_000 / 30,
            args.width,
            args.height,
            format,
            Bytes::from(data),
        ));
    }

    let started = Instant::now();
    for frame in &frames {
        if let Err(err) = recorder.push_frame(frame) {
            eprintln!("error: push_frame failed at seq {}: {err}", frame.seq);
            std::process::exit(1);
        }
    }
    let pushed = Instant::now();
    let summary = match recorder.finish() {
        Ok(s) => s,
        Err(err) => {
            eprintln!("error: finish failed: {err}");
            std::process::exit(1);
        }
    };
    let finished = Instant::now();

    let encode_s = (pushed - started).as_secs_f64();
    let finish_s = (finished - pushed).as_secs_f64();
    let total_s = (finished - started).as_secs_f64();
    println!(
        "summary: frames={} bytes={} ({:.2} MiB) duration={:.3}s backend=\"{}\" hardware={}",
        summary.frames_written,
        summary.bytes_written,
        summary.bytes_written as f64 / (1024.0 * 1024.0),
        summary.duration_s,
        summary.info.backend,
        summary.info.hardware
    );
    println!(
        "timing: push {:.3}s ({:.1} fps), finish {:.3}s, total {:.3}s ({:.1} fps), {:.2} Mpx/s",
        encode_s,
        summary.frames_written as f64 / encode_s.max(1e-9),
        finish_s,
        total_s,
        summary.frames_written as f64 / total_s.max(1e-9),
        (summary.frames_written as f64 * (args.width as f64) * (args.height as f64))
            / total_s.max(1e-9)
            / 1e6
    );
    println!("output: {}", info.path.display());
}
