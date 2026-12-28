//! Recorder configuration and the public trait implemented by all backends.

use std::fmt;
use std::path::PathBuf;

use om_core::{Frame, PixelFormat};

use crate::error::EncodeError;

/// Target video codec of a recording.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum VideoCodec {
    /// H.264 / AVC (widely compatible; available in hardware and software).
    #[default]
    H264,
    /// H.265 / HEVC (smaller files; currently requires a hardware encoder).
    Hevc,
}

impl VideoCodec {
    /// Lower-case identifier (`"h264"` / `"hevc"`).
    pub fn as_str(self) -> &'static str {
        match self {
            VideoCodec::H264 => "h264",
            VideoCodec::Hevc => "hevc",
        }
    }

    /// Parse `"h264"` / `"avc"` / `"h265"` / `"hevc"` (case-insensitive).
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "h264" | "h.264" | "avc" | "avc1" => Some(VideoCodec::H264),
            "hevc" | "h265" | "h.265" | "hvc1" => Some(VideoCodec::Hevc),
            _ => None,
        }
    }
}

impl fmt::Display for VideoCodec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Encoder selection policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Acceleration {
    /// Prefer the platform hardware encoder; if it cannot be created, fall
    /// back to the software encoder (H.264 only).
    #[default]
    Auto,
    /// Require a hardware encoder; fail recorder creation if none is usable.
    HardwareOnly,
    /// Always use the software encoder (`openh264`, H.264 only).
    SoftwareOnly,
}

/// Configuration for a single recording session.
#[derive(Clone, Debug, PartialEq)]
pub struct RecordConfig {
    /// Target codec (default [`VideoCodec::H264`]).
    pub codec: VideoCodec,
    /// Frame width in pixels. Must be non-zero and even (4:2:0 chroma).
    pub width: u32,
    /// Frame height in pixels. Must be non-zero and even.
    pub height: u32,
    /// Constant recording frame rate in frames per second.
    pub fps: f32,
    /// Target average bitrate in bits per second (e.g. 12–30 Mbps for 1080p).
    pub bitrate_bps: u32,
    /// Keyframe (IDR) interval in seconds (default 2.0).
    pub keyframe_interval_s: f32,
    /// Hardware / software selection policy (default [`Acceleration::Auto`]).
    pub acceleration: Acceleration,
}

impl Default for RecordConfig {
    /// 1920×1080 @ 30 fps, H.264, 16 Mbps, 2 s keyframe interval, `Auto`.
    fn default() -> Self {
        default_config(1920, 1080, 30.0)
    }
}

impl RecordConfig {
    /// A sensible H.264 `Auto` configuration for the given dimensions and
    /// frame rate; see [`default_config`].
    pub fn new(width: u32, height: u32, fps: f32) -> Self {
        default_config(width, height, fps)
    }

    /// Reject configurations that no backend can honour. Called by
    /// [`crate::create_recorder`] before any backend is probed.
    pub fn validate(&self) -> Result<(), EncodeError> {
        let bad = |msg: String| Err(EncodeError::InvalidConfig(msg));
        if self.width == 0 || self.height == 0 {
            return bad(format!(
                "width and height must be non-zero, got {}x{}",
                self.width, self.height
            ));
        }
        if self.width % 2 != 0 || self.height % 2 != 0 {
            return bad(format!(
                "width and height must be even for 4:2:0 video, got {}x{}",
                self.width, self.height
            ));
        }
        if self.width > 16_384 || self.height > 16_384 {
            return bad(format!(
                "dimensions {}x{} exceed the 16384 px limit",
                self.width, self.height
            ));
        }
        if !self.fps.is_finite() || self.fps <= 0.0 || self.fps > 1000.0 {
            return bad(format!("fps must be in (0, 1000], got {}", self.fps));
        }
        if self.bitrate_bps == 0 {
            return bad("bitrate_bps must be greater than zero".into());
        }
        if !self.keyframe_interval_s.is_finite() || self.keyframe_interval_s <= 0.0 {
            return bad(format!(
                "keyframe_interval_s must be positive and finite, got {}",
                self.keyframe_interval_s
            ));
        }
        if self.keyframe_interval_s > 3600.0 {
            return bad(format!(
                "keyframe_interval_s is unreasonably large: {}",
                self.keyframe_interval_s
            ));
        }
        Ok(())
    }

    /// Frame duration in seconds (`1 / fps`).
    pub fn frame_duration_s(&self) -> f64 {
        1.0 / f64::from(self.fps)
    }

    /// Keyframe interval in frames, at least 1.
    pub fn keyframe_interval_frames(&self) -> u32 {
        ((f64::from(self.fps) * f64::from(self.keyframe_interval_s)).round() as i64)
            .clamp(1, i64::from(u32::MAX)) as u32
    }
}

/// Default bitrate for a codec / resolution / frame rate combination.
///
/// Anchored at 16 Mbps for H.264 1080p30, scaled linearly with pixel count
/// and frame rate, and reduced to 65 % for HEVC:
///
/// | resolution @30 fps | H.264   | HEVC    |
/// |--------------------|---------|---------|
/// | 1280×720           | ~7 Mbps | ~4.6 Mbps |
/// | 1920×1080          | 16 Mbps | 10.4 Mbps |
/// | 3840×2160          | 64 Mbps | 41.6 Mbps |
pub fn preset_bitrate(codec: VideoCodec, width: u32, height: u32, fps: f32) -> u32 {
    let pixels = f64::from(width) * f64::from(height);
    let fps = if fps.is_finite() && fps > 0.0 {
        f64::from(fps)
    } else {
        30.0
    };
    let relative = (pixels / (1920.0 * 1080.0)) * (fps / 30.0);
    let h264 = 16_000_000.0 * relative;
    let bps = match codec {
        VideoCodec::H264 => h264,
        VideoCodec::Hevc => h264 * 0.65,
    };
    bps.clamp(500_000.0, 200_000_000.0).round() as u32
}

/// Build a default configuration for the given dimensions and frame rate.
///
/// Uses H.264, [`Acceleration::Auto`], a 2 s keyframe interval and the bitrate
/// from [`preset_bitrate`].
pub fn default_config(width: u32, height: u32, fps: f32) -> RecordConfig {
    RecordConfig {
        codec: VideoCodec::H264,
        width,
        height,
        fps,
        bitrate_bps: preset_bitrate(VideoCodec::H264, width, height, fps),
        keyframe_interval_s: 2.0,
        acceleration: Acceleration::Auto,
    }
}

/// Description of the recorder that was actually created.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecorderInfo {
    /// Backend identifier, e.g. `"AVAssetWriter/VideoToolbox"` or `"openh264"`.
    pub backend: String,
    /// `true` if frames are compressed by a hardware encoder.
    pub hardware: bool,
    /// Codec the recorder is producing.
    pub codec: VideoCodec,
    /// Container format written to `path` (currently always `"mp4"`).
    pub container: &'static str,
    /// Destination file.
    pub path: PathBuf,
}

/// Result of finalising a recording.
#[derive(Clone, Debug, PartialEq)]
pub struct RecordingSummary {
    /// Number of frames handed to the encoder and written as samples.
    pub frames_written: u64,
    /// Size of the finished file in bytes.
    pub bytes_written: u64,
    /// Nominal duration (`frames_written / fps`).
    pub duration_s: f64,
    /// Backend description captured at creation time.
    pub info: RecorderInfo,
}

/// A video recorder that consumes raw [`Frame`]s and writes a video file.
///
/// Implementations are single-threaded (`&mut self`): push frames from one
/// thread, then call [`VideoRecorder::finish`] to finalise the file.
pub trait VideoRecorder {
    /// Backend description, available immediately after creation.
    fn info(&self) -> &RecorderInfo;

    /// Encode one frame.
    ///
    /// Accepts [`PixelFormat::Rgba8`] and [`PixelFormat::Nv12`] frames whose
    /// dimensions match the configuration; any other format or a mismatched
    /// size/payload is rejected with [`EncodeError::InvalidFrame`]. Frame
    /// order is the push order; `frame.seq` and `frame.timestamp_ns` are not
    /// used for timing: presentation timestamps are `frame_index / fps`
    /// (fixed frame rate).
    fn push_frame(&mut self, frame: &Frame) -> Result<(), EncodeError>;

    /// Flush the encoder, finalise the container and return what was written.
    ///
    /// Errors if no frames were pushed (an empty MP4 is not a useful
    /// recording) or if the finalisation itself fails.
    fn finish(self: Box<Self>) -> Result<RecordingSummary, EncodeError>;
}

/// Validate that `frame` can be consumed by a recorder configured for
/// `width`x`height`: matching dimensions, supported pixel format and exact
/// payload length.
pub(crate) fn check_frame(frame: &Frame, width: u32, height: u32) -> Result<(), EncodeError> {
    if frame.width != width || frame.height != height {
        return Err(EncodeError::InvalidFrame(format!(
            "frame is {}x{}, recorder expects {width}x{height}",
            frame.width, frame.height
        )));
    }
    let pixels = (width as usize) * (height as usize);
    match frame.format {
        PixelFormat::Rgba8 => {
            let expected = pixels * 4;
            if frame.data.len() != expected {
                return Err(EncodeError::InvalidFrame(format!(
                    "RGBA8 frame has {} bytes, expected {expected} for {width}x{height}",
                    frame.data.len()
                )));
            }
        }
        PixelFormat::Nv12 => {
            let expected = pixels + pixels / 2;
            if frame.data.len() != expected {
                return Err(EncodeError::InvalidFrame(format!(
                    "NV12 frame has {} bytes, expected {expected} for {width}x{height}",
                    frame.data.len()
                )));
            }
        }
        other => {
            return Err(EncodeError::InvalidFrame(format!(
                "unsupported pixel format '{other}'; recorder accepts rgba8 or nv12"
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitrate_presets_are_sensible() {
        assert_eq!(
            preset_bitrate(VideoCodec::H264, 1920, 1080, 30.0),
            16_000_000
        );
        assert_eq!(
            preset_bitrate(VideoCodec::Hevc, 1920, 1080, 30.0),
            10_400_000
        );
        let hd = preset_bitrate(VideoCodec::H264, 1280, 720, 30.0);
        assert!((6_000_000..9_000_000).contains(&hd), "720p30 H264 = {hd}");
        let uhd = preset_bitrate(VideoCodec::H264, 3840, 2160, 30.0);
        assert!((40_000_000..80_000_000).contains(&uhd), "4K30 H264 = {uhd}");
        let hevc_4k = preset_bitrate(VideoCodec::Hevc, 3840, 2160, 30.0);
        assert!(hevc_4k < uhd);
        assert!(preset_bitrate(VideoCodec::H264, 16, 16, 1.0) >= 500_000);
    }

    #[test]
    fn default_config_values() {
        let cfg = RecordConfig::default();
        assert_eq!(cfg.codec, VideoCodec::H264);
        assert_eq!(cfg.acceleration, Acceleration::Auto);
        assert_eq!((cfg.width, cfg.height), (1920, 1080));
        assert_eq!(cfg.fps, 30.0);
        assert_eq!(cfg.keyframe_interval_s, 2.0);
        assert_eq!(cfg.bitrate_bps, 16_000_000);
        assert_eq!(cfg.keyframe_interval_frames(), 60);

        let cfg = default_config(640, 360, 29.97);
        assert_eq!(cfg.keyframe_interval_frames(), 60);
        assert_eq!(cfg.width, 640);
    }

    #[test]
    fn validation_rejects_bad_configs() {
        let ok = default_config(1280, 720, 30.0);
        assert!(ok.validate().is_ok());

        let mut cfg = ok.clone();
        cfg.width = 1279;
        assert!(matches!(cfg.validate(), Err(EncodeError::InvalidConfig(_))));

        let mut cfg = ok.clone();
        cfg.height = 0;
        assert!(cfg.validate().is_err());

        let mut cfg = ok.clone();
        cfg.fps = f32::NAN;
        assert!(cfg.validate().is_err());

        let mut cfg = ok.clone();
        cfg.fps = 0.0;
        assert!(cfg.validate().is_err());

        let mut cfg = ok.clone();
        cfg.bitrate_bps = 0;
        assert!(cfg.validate().is_err());

        let mut cfg = ok.clone();
        cfg.keyframe_interval_s = -1.0;
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn codec_parsing() {
        assert_eq!(VideoCodec::parse("H264"), Some(VideoCodec::H264));
        assert_eq!(VideoCodec::parse("hevc"), Some(VideoCodec::Hevc));
        assert_eq!(VideoCodec::parse("h265"), Some(VideoCodec::Hevc));
        assert_eq!(VideoCodec::parse("vp9"), None);
        assert_eq!(VideoCodec::H264.to_string(), "h264");
        assert_eq!(VideoCodec::Hevc.to_string(), "hevc");
    }

    #[test]
    fn frame_validation() {
        let f = Frame::new("t", 0, 0, 4, 4, PixelFormat::Rgba8, vec![0u8; 4 * 4 * 4]);
        assert!(check_frame(&f, 4, 4).is_ok());
        assert!(check_frame(&f, 8, 8).is_err());

        let bad_len = Frame::new("t", 0, 0, 4, 4, PixelFormat::Rgba8, vec![0u8; 10]);
        assert!(matches!(
            check_frame(&bad_len, 4, 4),
            Err(EncodeError::InvalidFrame(_))
        ));

        let nv12 = Frame::new("t", 0, 0, 4, 4, PixelFormat::Nv12, vec![0u8; 4 * 4 * 3 / 2]);
        assert!(check_frame(&nv12, 4, 4).is_ok());

        let mjpeg = Frame::new("t", 0, 0, 4, 4, PixelFormat::Mjpeg, vec![0u8; 100]);
        assert!(matches!(
            check_frame(&mjpeg, 4, 4),
            Err(EncodeError::InvalidFrame(_))
        ));
    }
}
