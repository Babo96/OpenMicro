//! `om-image` — frame decoding, software adjustments and image analysis.
//!
//! Pure Rust, no UI or OS dependencies:
//!
//! * [`decode_frame`] turns an [`om_core::Frame`] (MJPEG, RGBA8, BGR24, NV12,
//!   YUY2) into a canonical [`DecodedImage`].
//! * [`ImageAdjustments`] + [`apply_adjustments`] implement the deterministic
//!   CPU adjustment pipeline (tone LUT, YIQ saturation/hue, unsharp mask).
//! * [`histogram`], [`focus_score`] and [`white_balance_gains_from_roi`] provide
//!   the meters and helpers used by the live pipeline.

pub mod adjust;
pub mod analysis;
pub mod decode;

pub use adjust::{apply_adjustments, apply_rgb_gains, ImageAdjustments};
pub use analysis::{
    focus_score, focus_score_rgba, histogram, luma, white_balance_gains_from_roi, Histogram,
    NormalizedRect,
};
pub use decode::{decode_frame, yuv_to_rgb, DecodedImage, ImageError};
