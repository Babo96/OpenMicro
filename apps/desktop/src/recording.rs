//! Session-level recording helpers: record options, frame pacing and output
//! naming. Kept free of egui so the logic can be unit-tested without a UI.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use om_encode::{
    preset_bitrate, Acceleration, RecorderInfo, RecordingSummary, RecordConfig, VideoCodec,
};
use std::fmt;

/// Quality / size preset for a recording. Scales the codec's baseline bitrate
/// (see [`om_encode::preset_bitrate`], anchored at 16 Mbps for H.264 1080p30).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum BitratePreset {
    /// 1.5× the balanced bitrate (~24 Mbps for H.264 1080p30).
    High,
    /// The codec/resolution/fps baseline (~16 Mbps for H.264 1080p30).
    #[default]
    Balanced,
    /// 0.5× the balanced bitrate (~8 Mbps for H.264 1080p30).
    Small,
}

impl BitratePreset {
    pub const ALL: [(BitratePreset, &'static str); 3] = [
        (BitratePreset::High, "High"),
        (BitratePreset::Balanced, "Balanced"),
        (BitratePreset::Small, "Small"),
    ];

    pub fn label(self) -> &'static str {
        match self {
            BitratePreset::High => "High",
            BitratePreset::Balanced => "Balanced",
            BitratePreset::Small => "Small",
        }
    }

    /// Multiplier applied to the baseline bitrate.
    pub fn factor(self) -> f64 {
        match self {
            BitratePreset::High => 1.5,
            BitratePreset::Balanced => 1.0,
            BitratePreset::Small => 0.5,
        }
    }
}

impl fmt::Display for BitratePreset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// User-facing recording options (Capture panel). Defaults: H.264, Auto
/// acceleration, Balanced bitrate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordOptions {
    pub codec: VideoCodec,
    pub acceleration: Acceleration,
    pub bitrate_preset: BitratePreset,
}

impl Default for RecordOptions {
    fn default() -> Self {
        Self {
            codec: VideoCodec::H264,
            acceleration: Acceleration::Auto,
            bitrate_preset: BitratePreset::Balanced,
        }
    }
}

impl RecordOptions {
    pub const CODECS: [(VideoCodec, &'static str); 2] =
        [(VideoCodec::H264, "H.264"), (VideoCodec::Hevc, "HEVC")];
    pub const ACCELERATIONS: [(Acceleration, &'static str); 3] = [
        (Acceleration::Auto, "Auto"),
        (Acceleration::HardwareOnly, "HW"),
        (Acceleration::SoftwareOnly, "SW"),
    ];
    pub const BITRATE_PRESETS: [(BitratePreset, &'static str); 3] = BitratePreset::ALL;

    /// Target average bitrate for a resolution / frame rate under this preset.
    pub fn bitrate_bps(&self, width: u32, height: u32, fps: f32) -> u32 {
        let base = preset_bitrate(self.codec, width, height, fps) as f64;
        (base * self.bitrate_preset.factor())
            .round()
            .clamp(250_000.0, 200_000_000.0) as u32
    }

    /// Build and validate the `om-encode` configuration for a live stream.
    /// Rejects zero/odd dimensions (4:2:0 chroma needs even width and height).
    pub fn to_config(&self, width: u32, height: u32, fps: f32) -> Result<RecordConfig, String> {
        if width == 0 || height == 0 {
            return Err(format!(
                "Cannot record: the live format has no frame size ({width}×{height})."
            ));
        }
        if width % 2 != 0 || height % 2 != 0 {
            return Err(format!(
                "Cannot record {width}×{height}: H.264/HEVC 4:2:0 video needs even width and height. Pick an even-sized live format."
            ));
        }
        if !fps.is_finite() || fps <= 0.0 || fps > 1000.0 {
            return Err(format!(
                "Cannot record: the live format has an invalid frame rate ({fps})."
            ));
        }
        let config = RecordConfig {
            codec: self.codec,
            width,
            height,
            fps,
            bitrate_bps: self.bitrate_bps(width, height, fps),
            keyframe_interval_s: 2.0,
            acceleration: self.acceleration,
        };
        config.validate().map_err(|e| e.to_string())?;
        Ok(config)
    }
}

/// State of the recording currently in progress.
#[derive(Clone, Debug)]
pub struct RecordingState {
    pub active: bool,
    pub started_at: Instant,
    pub path: PathBuf,
    pub info: RecorderInfo,
    pub frames_pushed: u64,
    pub frames_dropped: u64,
}

/// Fixed-cadence gate for pushing processed frames into a recorder.
///
/// `om-encode` timestamps frames by index / configured fps, but capture
/// backends can deliver more frames than requested (macOS AVFoundation often
/// delivers ~54–60 fps even when configured for 30). Only frames accepted at
/// the target interval are pushed; the rest are counted as dropped.
///
/// Schedule: the first frame is accepted immediately, then a frame is accepted
/// when `now >= next_due` and `next_due` advances by one frame interval. If the
/// stream falls more than one frame behind the schedule (a stall or a slower
/// camera), the schedule resynchronises to `now + interval` so there is never a
/// burst of catch-up frames.
#[derive(Clone, Debug)]
pub struct FramePacer {
    interval: Duration,
    next_due: Option<Instant>,
}

impl FramePacer {
    pub fn new(fps: f32) -> Self {
        let fps = if fps.is_finite() && fps > 0.0 && fps <= 1000.0 {
            fps
        } else {
            30.0
        };
        Self {
            interval: Duration::from_secs_f64(1.0 / f64::from(fps)),
            next_due: None,
        }
    }

    /// Target interval between accepted frames.
    #[cfg(test)]
    pub fn interval(&self) -> Duration {
        self.interval
    }

    /// Forget the schedule (next accepted frame is immediate).
    #[cfg(test)]
    pub fn reset(&mut self) {
        self.next_due = None;
    }

    /// Decide whether a processed frame that arrived at `now` should be pushed.
    pub fn accept(&mut self, now: Instant) -> bool {
        let Some(due) = self.next_due else {
            self.next_due = Some(now + self.interval);
            return true;
        };
        if now < due {
            return false;
        }
        let mut next = due + self.interval;
        if now.saturating_duration_since(next) >= self.interval {
            // Fell more than a frame behind: resync instead of bursting.
            next = now + self.interval;
        }
        self.next_due = Some(next);
        true
    }
}

/// `~/Pictures/OpenMicro/recordings` (falls back to `./OpenMicro/...` if `HOME`
/// is unset, via [`crate::session::CameraSession::snap_dir`]).
pub fn recordings_dir() -> PathBuf {
    crate::session::CameraSession::snap_dir().join("recordings")
}

/// `rec_<stamp>.mp4`, or `rec_<stamp>_<n>.mp4` when the base name is taken.
pub fn recording_file_name(stamp: &str, suffix: u32) -> String {
    if suffix == 0 {
        format!("rec_{stamp}.mp4")
    } else {
        format!("rec_{stamp}_{suffix}.mp4")
    }
}

/// First non-existing `rec_<stamp>*.mp4` path in `dir` (does not create `dir`).
pub fn unique_recording_path(dir: &Path, stamp: &str) -> PathBuf {
    let mut n = 0u32;
    loop {
        let path = dir.join(recording_file_name(stamp, n));
        if !path.exists() {
            return path;
        }
        n = n.saturating_add(1);
    }
}

/// `H264` / `HEVC` for pills and chips.
pub fn codec_short(codec: VideoCodec) -> &'static str {
    match codec {
        VideoCodec::H264 => "H264",
        VideoCodec::Hevc => "HEVC",
    }
}

/// `H264 HW` / `HEVC SW` — codec plus whether the encoder is hardware.
pub fn encoder_tag(info: &RecorderInfo) -> String {
    format!(
        "{} {}",
        codec_short(info.codec),
        if info.hardware { "HW" } else { "SW" }
    )
}

/// `H264 · AVAssetWriter/VideoToolbox HW` — for status bar / inspector.
pub fn encoder_long(info: &RecorderInfo) -> String {
    format!(
        "{} · {} {}",
        codec_short(info.codec),
        info.backend,
        if info.hardware { "HW" } else { "SW" }
    )
}

/// `mm:ss` elapsed timer for the REC pill.
pub fn format_elapsed(secs: f64) -> String {
    let total = if secs.is_finite() && secs > 0.0 {
        secs as u64
    } else {
        0
    };
    format!("{:02}:{:02}", total / 60, total % 60)
}

/// Human-readable file size (`24.5 MB`, `812 KB` for sub-megabyte files).
pub fn format_size(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    if bytes < 1024 * 1024 {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / MB)
    }
}

/// Title used in the "recording saved" toast:
/// `Saved rec_….mp4 · 12.3 s · 24.5 MB`.
pub fn saved_title(summary: &RecordingSummary) -> String {
    let name = summary
        .info
        .path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "recording.mp4".into());
    format!(
        "Saved {} · {:.1} s · {}",
        name,
        summary.duration_s,
        format_size(summary.bytes_written)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inst(ms: f64) -> Instant {
        let base = Instant::now();
        base + Duration::from_secs_f64(ms / 1000.0)
    }

    #[test]
    fn default_options_are_h264_auto_balanced() {
        let opts = RecordOptions::default();
        assert_eq!(opts.codec, VideoCodec::H264);
        assert_eq!(opts.acceleration, Acceleration::Auto);
        assert_eq!(opts.bitrate_preset, BitratePreset::Balanced);
    }

    #[test]
    fn bitrate_mapping_scales_from_h264_1080p30_base() {
        let mk = |codec, bitrate_preset| RecordOptions {
            codec,
            acceleration: Acceleration::Auto,
            bitrate_preset,
        };
        // H.264 1080p30: 16 Mbps balanced, 24 high, 8 small.
        assert_eq!(
            mk(VideoCodec::H264, BitratePreset::Balanced).bitrate_bps(1920, 1080, 30.0),
            16_000_000
        );
        assert_eq!(
            mk(VideoCodec::H264, BitratePreset::High).bitrate_bps(1920, 1080, 30.0),
            24_000_000
        );
        assert_eq!(
            mk(VideoCodec::H264, BitratePreset::Small).bitrate_bps(1920, 1080, 30.0),
            8_000_000
        );
        // HEVC uses 65 % of H.264.
        assert_eq!(
            mk(VideoCodec::Hevc, BitratePreset::Balanced).bitrate_bps(1920, 1080, 30.0),
            10_400_000
        );
        // 720p30 H.264 balanced stays near the om-encode baseline (~7 Mbps).
        let hd = mk(VideoCodec::H264, BitratePreset::Balanced).bitrate_bps(1280, 720, 30.0);
        assert!((6_000_000..9_000_000).contains(&hd), "720p30 = {hd}");
        assert!(mk(VideoCodec::H264, BitratePreset::High).bitrate_bps(1280, 720, 30.0) > hd);
        assert!(mk(VideoCodec::H264, BitratePreset::Small).bitrate_bps(1280, 720, 30.0) < hd);
    }

    #[test]
    fn config_from_options_sets_recording_fields_and_validates_dims() {
        let opts = RecordOptions {
            codec: VideoCodec::Hevc,
            acceleration: Acceleration::SoftwareOnly,
            bitrate_preset: BitratePreset::High,
        };
        let cfg = opts.to_config(1280, 720, 29.97).expect("valid config");
        assert_eq!(cfg.codec, VideoCodec::Hevc);
        assert_eq!(cfg.acceleration, Acceleration::SoftwareOnly);
        assert_eq!((cfg.width, cfg.height), (1280, 720));
        assert_eq!(cfg.fps, 29.97);
        assert_eq!(cfg.keyframe_interval_s, 2.0);
        assert_eq!(cfg.bitrate_bps, opts.bitrate_bps(1280, 720, 29.97));

        let def = RecordOptions::default().to_config(1920, 1080, 30.0).unwrap();
        assert_eq!(def.bitrate_bps, 16_000_000);
        assert_eq!(def.acceleration, Acceleration::Auto);
        assert_eq!(def.codec, VideoCodec::H264);

        let odd = RecordOptions::default().to_config(1281, 720, 30.0).unwrap_err();
        assert!(odd.contains("even"), "unexpected error: {odd}");
        assert!(RecordOptions::default().to_config(0, 720, 30.0).is_err());
        assert!(RecordOptions::default().to_config(1280, 720, 0.0).is_err());
    }

    #[test]
    fn pacer_caps_oversampled_stream_to_target_fps() {
        // 100 fps arrivals for one second, target 30 fps → ~30 accepted.
        let mut pacer = FramePacer::new(30.0);
        let mut accepted = 0;
        let mut total = 0;
        for i in 0..=100 {
            total += 1;
            if pacer.accept(inst(i as f64 * 10.0)) {
                accepted += 1;
            }
        }
        assert_eq!(total, 101);
        assert!(
            (29..=31).contains(&accepted),
            "expected ~30 accepted at 30 fps, got {accepted}"
        );
    }

    #[test]
    fn pacer_accepts_native_rate_stream_without_dropping() {
        // Arrivals exactly at 30 fps: every frame is accepted.
        let mut pacer = FramePacer::new(30.0);
        assert_eq!(pacer.interval(), Duration::from_secs_f64(1.0 / 30.0));
        let accepted = (0..30)
            .filter(|i| pacer.accept(inst(*i as f64 * 1000.0 / 30.0)))
            .count();
        assert_eq!(accepted, 30);

        // Slightly slower stream (27.8 fps): all frames accepted, no stuck schedule.
        let mut pacer = FramePacer::new(30.0);
        let accepted = (0..25)
            .filter(|i| pacer.accept(inst(*i as f64 * 36.0)))
            .count();
        assert_eq!(accepted, 25, "a slower camera must not lose frames");

        // Slower than target by a lot (10 fps): still every frame accepted.
        let mut pacer = FramePacer::new(30.0);
        let accepted = (0..20)
            .filter(|i| pacer.accept(inst(*i as f64 * 100.0)))
            .count();
        assert_eq!(accepted, 20);
    }

    #[test]
    fn pacer_resyncs_after_stall_without_burst() {
        let mut pacer = FramePacer::new(30.0);
        assert!(pacer.accept(inst(0.0)));
        assert!(pacer.accept(inst(40.0))); // scheduled at 33.33
        // Long stall: next frame arrives 5 s later.
        assert!(pacer.accept(inst(5000.0)));
        // Frames 10 ms later must be dropped (schedule resynced to 5033.33).
        assert!(!pacer.accept(inst(5010.0)));
        assert!(!pacer.accept(inst(5020.0)));
        assert!(pacer.accept(inst(5040.0)));
    }

    #[test]
    fn pacer_reset_makes_next_frame_immediate() {
        let mut pacer = FramePacer::new(30.0);
        assert!(pacer.accept(inst(0.0)));
        assert!(!pacer.accept(inst(5.0)));
        pacer.reset();
        assert!(pacer.accept(inst(6.0)));
        assert!(!pacer.accept(inst(7.0)));
    }

    #[test]
    fn recording_path_naming_and_collision_suffix() {
        let dir = std::env::temp_dir().join(format!("om-rec-name-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let stamp = "20261228_120000";
        assert_eq!(recording_file_name(stamp, 0), "rec_20261228_120000.mp4");
        assert_eq!(recording_file_name(stamp, 3), "rec_20261228_120000_3.mp4");

        let first = unique_recording_path(&dir, stamp);
        assert_eq!(first, dir.join("rec_20261228_120000.mp4"));
        std::fs::write(&first, b"x").unwrap();
        let second = unique_recording_path(&dir, stamp);
        assert_eq!(second, dir.join("rec_20261228_120000_1.mp4"));
        std::fs::write(&second, b"x").unwrap();
        let third = unique_recording_path(&dir, stamp);
        assert_eq!(third, dir.join("rec_20261228_120000_2.mp4"));
        assert!(first.exists() && second.exists() && !third.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn formatting_helpers() {
        assert_eq!(format_elapsed(0.0), "00:00");
        assert_eq!(format_elapsed(12.7), "00:12");
        assert_eq!(format_elapsed(65.0), "01:05");
        assert_eq!(format_elapsed(600.0), "10:00");
        assert_eq!(format_elapsed(f64::NAN), "00:00");
        assert_eq!(format_size(24_500_000), "23.4 MB");
        assert_eq!(format_size(12_345), "12 KB");

        let info = RecorderInfo {
            backend: "AVAssetWriter/VideoToolbox".into(),
            hardware: true,
            codec: VideoCodec::H264,
            container: "mp4",
            path: PathBuf::from("/tmp/rec_test.mp4"),
        };
        assert_eq!(encoder_tag(&info), "H264 HW");
        assert_eq!(encoder_long(&info), "H264 · AVAssetWriter/VideoToolbox HW");
        let sw = RecorderInfo {
            backend: "openh264".into(),
            hardware: false,
            codec: VideoCodec::H264,
            ..info.clone()
        };
        assert_eq!(encoder_tag(&sw), "H264 SW");

        let summary = RecordingSummary {
            frames_written: 369,
            bytes_written: 23_500_000,
            duration_s: 12.3,
            info,
        };
        assert_eq!(saved_title(&summary), "Saved rec_test.mp4 · 12.3 s · 22.4 MB");
    }
}
