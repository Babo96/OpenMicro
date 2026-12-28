//! `om-encode` — hardware-accelerated video recording to MP4 with a portable
//! software fallback.
//!
//! This crate implements the encoder side of `docs/implementation-plan.md`
//! §5.2 / §7: a small, UI-independent API that turns raw [`om_core::Frame`]s
//! into a constant-frame-rate video file, preferring the platform hardware
//! encoder and otherwise using `openh264`.
//!
//! # Quick start
//!
//! ```no_run
//! use om_encode::{create_recorder, default_config, RecordConfig};
//!
//! # fn main() -> Result<(), om_encode::EncodeError> {
//! let config = RecordConfig::default(); // 1920x1080 @ 30, H.264, Auto
//! let mut recorder = create_recorder("/tmp/recording.mp4", &config)?;
//! println!(
//!     "recording with {} ({})",
//!     recorder.info().backend,
//!     if recorder.info().hardware { "hardware" } else { "software" }
//! );
//! // for frame in ... { recorder.push_frame(&frame)?; }
//! // let summary = recorder.finish()?;
//! # let _ = recorder.finish();
//! # Ok(())
//! # }
//! ```
//!
//! # Backends
//!
//! | Platform | Hardware backend | Software fallback |
//! |----------|------------------|-------------------|
//! | macOS    | `AVAssetWriter/VideoToolbox` (H.264, HEVC; hardware required) | `openh264` (H.264) |
//! | Linux    | not implemented yet (planned: VA-API / V4L2-M2M via ffmpeg) | `openh264` (H.264) |
//! | Windows  | not implemented yet (planned: Media Foundation Sink Writer)   | `openh264` (H.264) |
//!
//! [`create_recorder`] applies the selection policy from
//! [`Acceleration`]:
//!
//! * [`Acceleration::Auto`] (default) tries the platform hardware backend and,
//!   if it cannot be created or started, logs a warning and falls back to the
//!   software encoder. Hardware setup (including `AVAssetWriter.startWriting`)
//!   completes inside `create_recorder`, so an unusable hardware encoder is
//!   detected before any frame is pushed. The fallback is only possible for
//!   H.264, because `openh264` is H.264-only; `Auto` + HEVC without a hardware
//!   encoder returns the original creation error.
//! * [`Acceleration::HardwareOnly`] returns an error instead of falling back.
//! * [`Acceleration::SoftwareOnly`] always uses `openh264`.
//!
//! [`RecorderInfo`] (available from [`VideoRecorder::info`] before the first
//! frame) reports the backend that was actually chosen, whether it is
//! hardware-accelerated, the codec, container and output path.
//!
//! # Frame input and timing
//!
//! [`VideoRecorder::push_frame`] accepts [`PixelFormat::Rgba8`] and
//! [`PixelFormat::Nv12`](om_core::PixelFormat::Nv12) frames whose dimensions
//! match the configuration; anything else is rejected with
//! [`EncodeError::InvalidFrame`]. Width and height must be even (4:2:0 chroma).
//!
//! * **NV12** is the zero-copy path on macOS: the two planes are copied
//!   straight into a `CVPixelBuffer` (`420v`, video range) from the adaptor's
//!   pool. On the software path NV12 is de-interleaved into I420.
//! * **RGBA8** is converted to limited-range BT.709 NV12 by
//!   [`color::rgba_to_nv12_into`] (sRGB primaries: BT.709 is the right matrix
//!   for HD content; the software encoder signals BT.709 limited range in its
//!   SPS VUI, matching macOS `420v`).
//!
//! The frame rate is constant and fixed by the configuration: the presentation
//! timestamp of the *n*-th pushed frame is `n / fps`. `frame.seq` and
//! `frame.timestamp_ns` are ignored (frames are encoded in push order); a
//! recording is therefore a framed sequence, not a variable-frame-rate capture.
//!
//! # Output
//!
//! Always MP4: H.264 (`avc1`) or, on macOS hardware, HEVC (`hvc1`). The
//! software path uses the `mp4` crate with AVCC samples and `avcC` parameter
//! sets taken from the first IDR access unit. Finalising is explicit
//! ([`VideoRecorder::finish`]) and returns a [`RecordingSummary`]; dropping a
//! recorder without finishing attempts a best-effort finalisation for the
//! software backend and logs a warning.
//!
//! # Bitrate
//!
//! [`preset_bitrate`] / [`default_config`] scale from 16 Mbps for H.264
//! 1080p30 (≈7 Mbps at 720p30, 64 Mbps at 4K30) and use 65 % of that for HEVC.
//! On macOS the value is passed as `AVVideoAverageBitRateKey` and the encoder
//! rate control is left to VideoToolbox (no hard VBV cap is set); on the
//! software path it is openh264's target bitrate in bitrate-controlled mode.

pub mod color;
mod config;
mod error;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(not(target_os = "macos"))]
mod platform_stub;
mod software;

use std::path::Path;

pub use config::{
    default_config, preset_bitrate, Acceleration, RecordConfig, RecorderInfo, RecordingSummary,
    VideoCodec, VideoRecorder,
};
pub use error::EncodeError;

/// Create a recorder for `path` according to `config`.
///
/// The container is always MP4. See the [crate documentation](crate) for the
/// backend selection policy. An existing file at `path` is replaced.
///
/// With [`Acceleration::Auto`], failure to create the platform hardware
/// recorder is logged at `warn` level and the `openh264` software recorder is
/// used instead (H.264 only). Per-frame errors after creation are returned to
/// the caller and are not retried on another backend.
pub fn create_recorder(
    path: impl AsRef<Path>,
    config: &RecordConfig,
) -> Result<Box<dyn VideoRecorder>, EncodeError> {
    create_recorder_with_hardware(path.as_ref(), config, create_hardware)
}

/// Factory policy, parameterised over the hardware backend constructor so the
/// selection / fallback logic can be unit-tested with a simulated failure.
fn create_recorder_with_hardware<F>(
    path: &Path,
    config: &RecordConfig,
    create_hw: F,
) -> Result<Box<dyn VideoRecorder>, EncodeError>
where
    F: FnOnce(&Path, &RecordConfig) -> Result<Box<dyn VideoRecorder>, EncodeError>,
{
    config.validate()?;

    match config.acceleration {
        Acceleration::SoftwareOnly => {
            tracing::debug!(
                path = %path.display(),
                "creating software H.264 recorder (SoftwareOnly requested)"
            );
            Ok(Box::new(software::OpenH264Recorder::new(path, config)?))
        }
        Acceleration::HardwareOnly => create_hw(path, config),
        Acceleration::Auto => match create_hw(path, config) {
            Ok(recorder) => Ok(recorder),
            Err(err) => {
                if config.codec != VideoCodec::H264 {
                    // openh264 cannot encode HEVC; surface the hardware error.
                    tracing::warn!(
                        %err,
                        codec = %config.codec,
                        "hardware encoder unavailable and no software fallback exists for this codec"
                    );
                    return Err(err);
                }
                tracing::warn!(
                    %err,
                    "hardware video encoder unavailable; falling back to openh264 software encoder"
                );
                Ok(Box::new(software::OpenH264Recorder::new(path, config)?))
            }
        },
    }
}

#[cfg(target_os = "macos")]
fn create_hardware(
    path: &Path,
    config: &RecordConfig,
) -> Result<Box<dyn VideoRecorder>, EncodeError> {
    Ok(Box::new(macos::AvAssetWriterRecorder::new(path, config)?))
}

#[cfg(not(target_os = "macos"))]
fn create_hardware(
    path: &Path,
    config: &RecordConfig,
) -> Result<Box<dyn VideoRecorder>, EncodeError> {
    platform_stub::create_hardware(path, config)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unavailable(_: &Path, _: &RecordConfig) -> Result<Box<dyn VideoRecorder>, EncodeError> {
        Err(EncodeError::HardwareUnavailable(
            "simulated missing hardware encoder".into(),
        ))
    }

    fn rgba_frame() -> om_core::Frame {
        om_core::Frame::new(
            "test",
            0,
            0,
            320,
            180,
            om_core::PixelFormat::Rgba8,
            vec![128u8; 320 * 180 * 4],
        )
    }

    #[test]
    fn auto_falls_back_to_software_when_hardware_creation_fails() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fallback.mp4");
        let config = default_config(320, 180, 30.0);
        assert_eq!(config.acceleration, Acceleration::Auto);

        let mut recorder = create_recorder_with_hardware(&path, &config, unavailable)
            .expect("Auto must fall back to software");
        assert_eq!(recorder.info().backend, "openh264");
        assert!(!recorder.info().hardware);
        assert_eq!(recorder.info().path, path);
        recorder.push_frame(&rgba_frame()).unwrap();
        let summary = recorder.finish().unwrap();
        assert_eq!(summary.frames_written, 1);
        assert!(std::fs::metadata(&path)
            .map(|m| m.len() > 0)
            .unwrap_or(false));
    }

    #[test]
    fn hardware_only_surfaces_the_creation_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hw-only.mp4");
        let mut config = default_config(320, 180, 30.0);
        config.acceleration = Acceleration::HardwareOnly;
        let err = create_recorder_with_hardware(&path, &config, unavailable)
            .err()
            .expect("HardwareOnly must not fall back");
        assert!(
            matches!(err, EncodeError::HardwareUnavailable(_)),
            "got {err:?}"
        );
        assert!(
            !path.exists(),
            "no file should be created when hardware fails"
        );
    }

    #[test]
    fn auto_hevc_without_hardware_returns_the_hardware_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hevc-fallback.mp4");
        let mut config = default_config(320, 180, 30.0);
        config.codec = VideoCodec::Hevc;
        let err = create_recorder_with_hardware(&path, &config, unavailable)
            .err()
            .expect("there is no software HEVC fallback");
        assert!(
            matches!(err, EncodeError::HardwareUnavailable(_)),
            "got {err:?}"
        );
    }

    #[test]
    fn software_only_never_probes_hardware_and_auto_uses_it_when_present() {
        let dir = tempfile::tempdir().unwrap();

        // SoftwareOnly must not call the hardware constructor at all.
        let mut cfg = default_config(320, 180, 30.0);
        cfg.acceleration = Acceleration::SoftwareOnly;
        let recorder = create_recorder_with_hardware(&dir.path().join("sw.mp4"), &cfg, |_, _| {
            panic!("hardware constructor must not be called for SoftwareOnly")
        })
        .unwrap();
        assert_eq!(recorder.info().backend, "openh264");

        // Auto returns whatever the hardware constructor produced.
        let hw_path = dir.path().join("hw.mp4");
        let hw_cfg = default_config(320, 180, 30.0);
        let hw_path_for_closure = hw_path.clone();
        let mut recorder = create_recorder_with_hardware(&hw_path, &hw_cfg, move |path, cfg| {
            assert_eq!(path, hw_path_for_closure);
            assert_eq!(cfg.acceleration, Acceleration::Auto);
            let mut inner = software::OpenH264Recorder::new(path, cfg)?;
            // Pretend this is the hardware backend to test the policy.
            inner.force_hardware_for_test();
            Ok(Box::new(inner) as Box<dyn VideoRecorder>)
        })
        .unwrap();
        assert_eq!(recorder.info().backend, "fake-hw");
        assert!(recorder.info().hardware);
        recorder.push_frame(&rgba_frame()).unwrap();
        let summary = recorder.finish().unwrap();
        assert_eq!(summary.frames_written, 1);
        assert_eq!(summary.info.backend, "fake-hw");
    }
}
