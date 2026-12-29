//! End-to-end tests for `om-encode`.
//!
//! Every test records synthetic frames to a temporary MP4 and, when the
//! `ffprobe` / `ffmpeg` binaries are available, validates the result
//! (`codec_name`, dimensions, frame rate, decoded frame count, full decode and
//! a colour round-trip). Tests that need a tool skip gracefully when it is not
//! installed; hardware tests skip when no hardware encoder is available.

use std::path::{Path, PathBuf};
use std::process::Command;

use bytes::Bytes;
use om_core::{Frame, PixelFormat};
use om_encode::color::{rgba_to_nv12, ColorMatrix};
use om_encode::{
    create_recorder, default_config, Acceleration, EncodeError, RecordConfig, VideoCodec,
};

// ---------------------------------------------------------------------------
// Tool discovery and probing helpers
// ---------------------------------------------------------------------------

fn find_tool(name: &str) -> Option<PathBuf> {
    let env_key = format!("OM_{}", name.to_ascii_uppercase());
    if let Some(p) = std::env::var_os(&env_key) {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(path) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    // Common install locations (Homebrew / MacPorts / local).
    for dir in [
        "/opt/homebrew/bin",
        "/usr/local/bin",
        "/usr/bin",
        "/opt/local/bin",
    ] {
        let candidate = Path::new(dir).join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn ffprobe_bin() -> Option<PathBuf> {
    find_tool("ffprobe")
}

fn ffmpeg_bin() -> Option<PathBuf> {
    find_tool("ffmpeg")
}

#[derive(Debug, Default)]
struct Probe {
    codec_name: String,
    width: Option<u32>,
    height: Option<u32>,
    r_frame_rate: Option<String>,
    avg_frame_rate: Option<String>,
    nb_frames: Option<u64>,
    nb_read_frames: Option<u64>,
}

fn probe(path: &Path) -> Option<Probe> {
    let ffprobe = ffprobe_bin()?;
    let output = Command::new(ffprobe)
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-count_frames",
            "-show_entries",
            "stream=codec_name,width,height,r_frame_rate,avg_frame_rate,nb_frames,nb_read_frames",
            "-of",
            "default=nw=1",
        ])
        .arg(path)
        .output()
        .ok()?;
    assert!(
        output.status.success(),
        "ffprobe failed on {}: {}",
        path.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8_lossy(&output.stdout);
    let mut probe = Probe::default();
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key {
            "codec_name" => probe.codec_name = value.to_string(),
            "width" => probe.width = value.parse().ok(),
            "height" => probe.height = value.parse().ok(),
            "r_frame_rate" => probe.r_frame_rate = Some(value.to_string()),
            "avg_frame_rate" => probe.avg_frame_rate = Some(value.to_string()),
            "nb_frames" => probe.nb_frames = value.parse().ok(),
            "nb_read_frames" => probe.nb_read_frames = value.parse().ok(),
            _ => {}
        }
    }
    Some(probe)
}

/// Decode the whole file with ffmpeg; returns `None` if ffmpeg is unavailable.
fn ffmpeg_decodes(path: &Path) -> Option<bool> {
    let ffmpeg = ffmpeg_bin()?;
    let output = Command::new(ffmpeg)
        .args(["-v", "error", "-i"])
        .arg(path)
        .args(["-f", "null", "-"])
        .output()
        .ok()?;
    assert!(
        output.status.success(),
        "ffmpeg failed to decode {}: {}",
        path.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    Some(true)
}

/// Decode the first frame of `path` to tightly packed RGB24.
fn decode_first_frame_rgb24(path: &Path, width: usize, height: usize) -> Option<Vec<u8>> {
    let ffmpeg = ffmpeg_bin()?;
    let output = Command::new(ffmpeg)
        .args(["-v", "error", "-i"])
        .arg(path)
        .args(["-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"])
        .output()
        .ok()?;
    assert!(
        output.status.success(),
        "ffmpeg frame extraction failed for {}: {}",
        path.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    let expected = width * height * 3;
    if output.stdout.len() != expected {
        return None;
    }
    Some(output.stdout)
}

fn assert_color(rgb: &[u8], expected: [u8; 3], what: &str) {
    let diff = (0..3)
        .map(|i| rgb[i].abs_diff(expected[i]))
        .max()
        .unwrap_or(0);
    assert!(
        diff <= 36,
        "{what}: decoded RGB {rgb:?}, expected ~{expected:?} (max channel diff {diff})"
    );
}

// ---------------------------------------------------------------------------
// Synthetic frame helpers
// ---------------------------------------------------------------------------

/// A frame with a moving gradient and a travelling white box.
fn moving_frame(index: u64, width: u32, height: u32, format: PixelFormat) -> Frame {
    let w = width as usize;
    let h = height as usize;
    let mut rgba = vec![255u8; w * h * 4];
    let t = (index * 7) as i32 % 256;
    for y in 0..h {
        let gy = (y * 255 / h.max(1)) as i32;
        for x in 0..w {
            let gx = (x * 255 / w.max(1)) as i32;
            let i = (y * w + x) * 4;
            rgba[i] = ((gx + t) & 0xff) as u8;
            rgba[i + 1] = ((gy + t / 2) & 0xff) as u8;
            rgba[i + 2] = (((gx ^ gy) + t) & 0xff) as u8;
        }
    }
    let bw = (w / 8).max(8);
    let bh = (h / 8).max(8);
    let span = w.saturating_sub(bw).max(1) as u64;
    let bx = ((index * 9) % span) as usize;
    let by = (h - bh) / 2;
    for y in by..(by + bh).min(h) {
        for x in bx..(bx + bw).min(w) {
            let i = (y * w + x) * 4;
            rgba[i..i + 3].fill(255);
        }
    }
    frame_from_rgba(index, width, height, format, &rgba)
}

fn frame_from_rgba(index: u64, width: u32, height: u32, format: PixelFormat, rgba: &[u8]) -> Frame {
    let data = match format {
        PixelFormat::Nv12 => {
            rgba_to_nv12(rgba, width as usize, height as usize, ColorMatrix::Bt709)
                .expect("NV12 conversion")
        }
        _ => rgba.to_vec(),
    };
    Frame::new(
        "synthetic",
        index,
        index * 1_000_000_000 / 30,
        width,
        height,
        format,
        Bytes::from(data),
    )
}

/// Four solid quadrants: top-left red, top-right green, bottom-left blue,
/// bottom-right white. Static across frames so any decoded frame can be used
/// for the colour round-trip check.
fn quadrants_frame(index: u64, width: u32, height: u32, format: PixelFormat) -> Frame {
    let w = width as usize;
    let h = height as usize;
    let mut rgba = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let rgb = match (x < w / 2, y < h / 2) {
                (true, true) => [255, 0, 0],
                (false, true) => [0, 255, 0],
                (true, false) => [0, 0, 255],
                (false, false) => [255, 255, 255],
            };
            let i = (y * w + x) * 4;
            rgba[i..i + 3].copy_from_slice(&rgb);
        }
    }
    frame_from_rgba(index, width, height, format, &rgba)
}

fn check_quadrant_colours(path: &Path, width: u32, height: u32) {
    let (w, h) = (width as usize, height as usize);
    let Some(rgb) = decode_first_frame_rgb24(path, w, h) else {
        eprintln!("ffmpeg not available; skipping colour round-trip check");
        return;
    };
    let pixel = |x: usize, y: usize| -> [u8; 3] {
        let i = (y * w + x) * 3;
        [rgb[i], rgb[i + 1], rgb[i + 2]]
    };
    assert_color(&pixel(w / 4, h / 4), [255, 0, 0], "top-left quadrant (red)");
    assert_color(
        &pixel(3 * w / 4, h / 4),
        [0, 255, 0],
        "top-right quadrant (green)",
    );
    assert_color(
        &pixel(w / 4, 3 * h / 4),
        [0, 0, 255],
        "bottom-left quadrant (blue)",
    );
    assert_color(
        &pixel(3 * w / 4, 3 * h / 4),
        [255, 255, 255],
        "bottom-right quadrant (white)",
    );
}

/// Record `count` frames generated by `make` and return the summary.
fn record_frames(
    path: &Path,
    config: &RecordConfig,
    count: u64,
    make: impl Fn(u64) -> Frame,
) -> Result<om_encode::RecordingSummary, EncodeError> {
    let mut recorder = create_recorder(path, config)?;
    for index in 0..count {
        recorder.push_frame(&make(index))?;
    }
    recorder.finish()
}

/// Validate a finished H.264 file with ffprobe/ffmpeg (skips missing tools).
fn validate_h264(path: &Path, width: u32, height: u32, frames: u64) {
    if let Some(probe) = probe(path) {
        assert_eq!(probe.codec_name, "h264", "unexpected codec: {probe:?}");
        assert_eq!(probe.width, Some(width));
        assert_eq!(probe.height, Some(height));
        assert_eq!(
            probe.r_frame_rate.as_deref(),
            Some("30/1"),
            "probe: {probe:?}"
        );
        assert_eq!(probe.nb_frames, Some(frames), "probe: {probe:?}");
        assert_eq!(probe.nb_read_frames, Some(frames), "probe: {probe:?}");
    } else {
        eprintln!("ffprobe not available; skipping container validation");
    }
    if let Some(decoded) = ffmpeg_decodes(path) {
        assert!(decoded);
    } else {
        eprintln!("ffmpeg not available; skipping decode validation");
    }
}

// ---------------------------------------------------------------------------
// Software recorder tests
// ---------------------------------------------------------------------------

#[test]
fn software_h264_records_valid_mp4_from_rgba() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sw-rgba.mp4");
    let mut config = default_config(640, 360, 30.0);
    config.acceleration = Acceleration::SoftwareOnly;

    let summary = record_frames(&path, &config, 60, |i| {
        moving_frame(i, 640, 360, PixelFormat::Rgba8)
    })
    .expect("software recording should succeed");

    assert_eq!(summary.frames_written, 60);
    assert_eq!(summary.info.backend, "openh264");
    assert!(!summary.info.hardware);
    assert_eq!(summary.info.codec, VideoCodec::H264);
    assert_eq!(summary.info.container, "mp4");
    assert_eq!(summary.info.path, path);
    assert!(
        (summary.duration_s - 2.0).abs() < 1e-6,
        "duration {}",
        summary.duration_s
    );
    let file_len = std::fs::metadata(&path).unwrap().len();
    assert_eq!(summary.bytes_written, file_len);
    assert!(
        file_len > 2_000,
        "unexpectedly small file: {file_len} bytes"
    );
    // A 2 s 640x360 clip at ~1.8 Mbps must stay well below some absurd size.
    assert!(
        file_len < 5_000_000,
        "unexpectedly large file: {file_len} bytes"
    );

    validate_h264(&path, 640, 360, 60);
}

#[test]
fn software_h264_accepts_nv12_input() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sw-nv12.mp4");
    let mut config = default_config(320, 180, 30.0);
    config.acceleration = Acceleration::SoftwareOnly;

    let summary = record_frames(&path, &config, 30, |i| {
        moving_frame(i, 320, 180, PixelFormat::Nv12)
    })
    .expect("NV12 software recording should succeed");

    assert_eq!(summary.frames_written, 30);
    assert!(!summary.info.hardware);
    validate_h264(&path, 320, 180, 30);
}

#[test]
fn software_recording_preserves_colours() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sw-colour.mp4");
    let mut config = default_config(320, 180, 30.0);
    config.acceleration = Acceleration::SoftwareOnly;
    config.bitrate_bps = 4_000_000;

    let summary = record_frames(&path, &config, 12, |i| {
        quadrants_frame(i, 320, 180, PixelFormat::Rgba8)
    })
    .unwrap();
    assert_eq!(summary.frames_written, 12);

    check_quadrant_colours(&path, 320, 180);
}

#[test]
fn overwrites_existing_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("existing.mp4");
    std::fs::write(&path, b"not a video, just old bytes that must be replaced").unwrap();

    let mut config = default_config(320, 180, 30.0);
    config.acceleration = Acceleration::SoftwareOnly;
    let summary = record_frames(&path, &config, 10, |i| {
        moving_frame(i, 320, 180, PixelFormat::Rgba8)
    })
    .unwrap();
    assert_eq!(summary.frames_written, 10);
    validate_h264(&path, 320, 180, 10);
}

#[test]
fn software_rejects_hevc() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = default_config(320, 180, 30.0);
    config.codec = VideoCodec::Hevc;
    config.acceleration = Acceleration::SoftwareOnly;
    let err = create_recorder(dir.path().join("sw-hevc.mp4"), &config)
        .err()
        .expect("openh264 cannot encode HEVC");
    assert!(
        matches!(err, EncodeError::Unsupported(_)),
        "unexpected error: {err:?}"
    );
}

// ---------------------------------------------------------------------------
// Frame / config / lifecycle validation
// ---------------------------------------------------------------------------

#[test]
fn factory_rejects_invalid_configs() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bad.mp4");

    let mut cfg = default_config(640, 360, 30.0);
    cfg.width = 639;
    assert!(matches!(
        create_recorder(&path, &cfg).err(),
        Some(EncodeError::InvalidConfig(_))
    ));

    let mut cfg = default_config(640, 360, 30.0);
    cfg.fps = 0.0;
    assert!(matches!(
        create_recorder(&path, &cfg).err(),
        Some(EncodeError::InvalidConfig(_))
    ));

    let mut cfg = default_config(640, 360, 30.0);
    cfg.bitrate_bps = 0;
    assert!(matches!(
        create_recorder(&path, &cfg).err(),
        Some(EncodeError::InvalidConfig(_))
    ));
}

#[test]
fn push_frame_validates_dimensions_format_and_length() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("validate.mp4");
    let mut config = default_config(320, 180, 30.0);
    config.acceleration = Acceleration::SoftwareOnly;
    let mut recorder = create_recorder(&path, &config).unwrap();

    // Wrong dimensions.
    let wrong_size = moving_frame(0, 160, 90, PixelFormat::Rgba8);
    assert!(matches!(
        recorder.push_frame(&wrong_size),
        Err(EncodeError::InvalidFrame(_))
    ));
    // Unsupported pixel format.
    let mjpeg = Frame::new(
        "t",
        0,
        0,
        320,
        180,
        PixelFormat::Mjpeg,
        vec![0xFF, 0xD8, 0xFF, 0xD9],
    );
    assert!(matches!(
        recorder.push_frame(&mjpeg),
        Err(EncodeError::InvalidFrame(_))
    ));
    // Truncated payload.
    let short = Frame::new("t", 0, 0, 320, 180, PixelFormat::Rgba8, vec![0u8; 100]);
    assert!(matches!(
        recorder.push_frame(&short),
        Err(EncodeError::InvalidFrame(_))
    ));

    // A failed push must not poison the recorder.
    recorder
        .push_frame(&moving_frame(0, 320, 180, PixelFormat::Rgba8))
        .unwrap();
    let summary = recorder.finish().unwrap();
    assert_eq!(summary.frames_written, 1);
    validate_h264(&path, 320, 180, 1);
}

#[test]
fn finish_without_frames_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("empty.mp4");
    let mut config = default_config(320, 180, 30.0);
    config.acceleration = Acceleration::SoftwareOnly;
    let recorder = create_recorder(&path, &config).unwrap();
    let err = recorder
        .finish()
        .expect_err("finishing without frames must fail");
    assert!(
        matches!(err, EncodeError::Encoder(_)),
        "unexpected error: {err:?}"
    );
}

// ---------------------------------------------------------------------------
// Hardware recorder tests (macOS); skip cleanly when no encoder is present
// ---------------------------------------------------------------------------

#[cfg(target_os = "macos")]
fn skip_if_no_hardware(err: &EncodeError) -> bool {
    matches!(
        err,
        EncodeError::HardwareUnavailable(_) | EncodeError::Unsupported(_)
    )
}

#[cfg(target_os = "macos")]
#[test]
fn hardware_auto_h264_records_valid_mp4() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("hw-h264.mp4");
    let mut config = default_config(640, 360, 30.0);
    config.acceleration = Acceleration::Auto;

    let mut recorder = match create_recorder(&path, &config) {
        Ok(r) => r,
        Err(err) if skip_if_no_hardware(&err) => {
            eprintln!("no hardware H.264 encoder available ({err}); skipping hardware test");
            return;
        }
        Err(err) => panic!("unexpected create_recorder error: {err}"),
    };
    let info = recorder.info().clone();
    if !info.hardware {
        // Some macOS environments (e.g. virtualised Intel CI runners) have no
        // VideoToolbox hardware H.264 encoder; Auto falls back to openh264.
        eprintln!(
            "no hardware H.264 encoder available; Auto fell back to {}; skipping hardware assertions",
            info.backend
        );
        return;
    }
    assert!(
        info.hardware,
        "Auto must pick the hardware backend on macOS: {info:?}"
    );
    assert_eq!(info.backend, "AVAssetWriter/VideoToolbox");
    assert_eq!(info.codec, VideoCodec::H264);
    assert_eq!(info.container, "mp4");
    assert_eq!(info.path, path);

    for i in 0..60 {
        recorder
            .push_frame(&moving_frame(i, 640, 360, PixelFormat::Rgba8))
            .unwrap_or_else(|e| panic!("push_frame failed at frame {i}: {e}"));
    }
    let summary = recorder.finish().unwrap();
    assert_eq!(summary.frames_written, 60);
    assert!(summary.info.hardware);
    assert!((summary.duration_s - 2.0).abs() < 1e-6);
    assert_eq!(
        summary.bytes_written,
        std::fs::metadata(&path).unwrap().len()
    );
    assert!(summary.bytes_written > 2_000);

    validate_h264(&path, 640, 360, 60);
}

#[cfg(target_os = "macos")]
#[test]
fn hardware_only_h264_records_or_reports_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("hw-only.mp4");
    let mut config = default_config(320, 180, 30.0);
    config.acceleration = Acceleration::HardwareOnly;
    config.bitrate_bps = 2_000_000;

    match create_recorder(&path, &config) {
        Ok(mut recorder) => {
            assert!(recorder.info().hardware);
            for i in 0..30 {
                recorder
                    .push_frame(&moving_frame(i, 320, 180, PixelFormat::Nv12))
                    .unwrap();
            }
            let summary = recorder.finish().unwrap();
            assert_eq!(summary.frames_written, 30);
            validate_h264(&path, 320, 180, 30);
        }
        Err(err) if skip_if_no_hardware(&err) => {
            eprintln!("HardwareOnly cleanly reports unavailable ({err}); skipping");
        }
        Err(err) => panic!("unexpected error from HardwareOnly: {err}"),
    }
}

#[cfg(target_os = "macos")]
#[test]
fn hardware_auto_hevc_records_valid_mp4() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("hw-hevc.mp4");
    let mut config = default_config(640, 360, 30.0);
    config.codec = VideoCodec::Hevc;
    config.acceleration = Acceleration::Auto;
    config.bitrate_bps = 2_000_000;

    let mut recorder = match create_recorder(&path, &config) {
        Ok(r) => r,
        Err(err) if skip_if_no_hardware(&err) => {
            eprintln!("no hardware HEVC encoder available ({err}); skipping HEVC test");
            return;
        }
        Err(err) => panic!("unexpected create_recorder error for HEVC: {err}"),
    };
    assert!(recorder.info().hardware);
    assert_eq!(recorder.info().codec, VideoCodec::Hevc);

    for i in 0..30 {
        recorder
            .push_frame(&moving_frame(i, 640, 360, PixelFormat::Rgba8))
            .unwrap();
    }
    let summary = recorder.finish().unwrap();
    assert_eq!(summary.frames_written, 30);

    if let Some(probe) = probe(&path) {
        assert_eq!(probe.codec_name, "hevc", "unexpected codec: {probe:?}");
        assert_eq!(probe.width, Some(640));
        assert_eq!(probe.height, Some(360));
        assert_eq!(
            probe.r_frame_rate.as_deref(),
            Some("30/1"),
            "probe: {probe:?}"
        );
        assert_eq!(probe.nb_read_frames, Some(30), "probe: {probe:?}");
    } else {
        eprintln!("ffprobe not available; skipping HEVC container validation");
    }
    if let Some(decoded) = ffmpeg_decodes(&path) {
        assert!(decoded, "ffmpeg could not decode the HEVC recording");
    }
}

#[cfg(target_os = "macos")]
#[test]
fn hardware_recording_preserves_colours_rgba_and_nv12() {
    for format in [PixelFormat::Rgba8, PixelFormat::Nv12] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(format!("hw-colour-{format}.mp4"));
        let mut config = default_config(320, 180, 30.0);
        config.acceleration = Acceleration::Auto;
        config.bitrate_bps = 4_000_000;

        let mut recorder = match create_recorder(&path, &config) {
            Ok(r) => r,
            Err(err) if skip_if_no_hardware(&err) => {
                eprintln!("no hardware H.264 encoder available ({err}); skipping colour test");
                return;
            }
            Err(err) => panic!("unexpected create_recorder error: {err}"),
        };
        if !recorder.info().hardware {
            eprintln!(
                "no hardware H.264 encoder available; Auto fell back to {}; skipping colour test",
                recorder.info().backend
            );
            return;
        }
        assert!(recorder.info().hardware);
        for i in 0..12 {
            recorder
                .push_frame(&quadrants_frame(i, 320, 180, format))
                .unwrap();
        }
        let summary = recorder.finish().unwrap();
        assert_eq!(summary.frames_written, 12);
        check_quadrant_colours(&path, 320, 180);
    }
}

// Sanity check that non-macOS builds (where the hardware stub lives) still
// exercise the public API's fallback policy.
#[cfg(not(target_os = "macos"))]
#[test]
fn auto_falls_back_to_software_without_platform_backend() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auto-fallback.mp4");
    let config = default_config(320, 180, 30.0);
    let mut recorder = create_recorder(&path, &config).unwrap();
    assert!(!recorder.info().hardware);
    assert_eq!(recorder.info().backend, "openh264");
    for i in 0..10 {
        recorder
            .push_frame(&moving_frame(i, 320, 180, PixelFormat::Rgba8))
            .unwrap();
    }
    let summary = recorder.finish().unwrap();
    assert_eq!(summary.frames_written, 10);
    validate_h264(&path, 320, 180, 10);
}
