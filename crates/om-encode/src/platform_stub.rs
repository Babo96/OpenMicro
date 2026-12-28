//! Hardware-encoder stubs for platforms whose native backend is not
//! implemented yet. They always fail with [`EncodeError::Unsupported`] so
//! [`crate::Acceleration::Auto`] falls back to the `openh264` software
//! recorder and [`crate::Acceleration::HardwareOnly`] reports the reason.

use std::path::Path;

use crate::config::{RecordConfig, VideoRecorder};
use crate::error::EncodeError;

/// Planned Linux backend: VA-API (`h264_vaapi` / `hevc_vaapi`) or V4L2-M2M
/// (`h264_v4l2m2m`) through an `ffmpeg` sidecar, with the `openh264` fallback
/// when `/dev/dri/renderD*` or the required encoders are missing.
#[cfg(target_os = "linux")]
const REASON: &str = "Linux VA-API hardware recorder is not implemented yet";

/// Planned Windows backend: Media Foundation Sink Writer
/// (`MFCreateSinkWriterFromURL` with `MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS`,
/// vendor hardware MFTs NVENC/QSV/AMF when present).
#[cfg(target_os = "windows")]
const REASON: &str = "Media Foundation recorder pending";

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
const REASON: &str = "no hardware video encoder backend for this platform";

/// Always fails: no hardware backend on this platform yet.
pub fn create_hardware(
    _path: &Path,
    _config: &RecordConfig,
) -> Result<Box<dyn VideoRecorder>, EncodeError> {
    Err(EncodeError::Unsupported(REASON.to_string()))
}
