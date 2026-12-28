#![allow(clippy::chunks_exact_to_as_chunks)] // `as_chunks` needs Rust 1.88; workspace MSRV is 1.85

//! `om-align` — two-sided PCB registration engine.
//!
//! Pure-Rust, no UI or OS dependencies. Aligns a scanned **back** side of a
//! PCB to the **front** side. When a board is turned over its image is
//! mirrored, so the pose model is a *mirrored similarity* (reflection +
//! rotation + uniform scale + translation, 4 DOF), represented by
//! [`MirrorTransform`] (back pixel -> front pixel).
//!
//! Three alignment strategies, all driven from [`align_sides`]:
//!
//! * **Shape** ([`AlignmentMethod::Shape`]) — segment the board silhouette
//!   from the background ([`detect_board_mask`]), seed mirrored-similarity
//!   candidates from image moments / principal axes, refine with trimmed ICP
//!   on contour points (closed-form Procrustes), score by mask IoU.
//! * **Holes** ([`AlignmentMethod::Holes`]) — detect circular through-holes /
//!   vias / mounting holes ([`detect_holes`]), then 2-point RANSAC over hole
//!   pairs with radius consistency, followed by least-squares refinement on
//!   the inliers.
//! * **Combined** ([`AlignmentMethod::Combined`]) — shape for the coarse pose,
//!   holes for precise refinement; confidence blends both.
//!
//! Manual alignment uses [`apply_manual_pairs`] with >= 2 corresponding
//! points. [`warp_image`] resamples the back side into the front frame and
//! [`overlay`] composites it for preview / X-ray export.
//!
//! The [`synth`] module provides a deterministic synthetic board generator
//! used by the tests and the `two_sided_demo` example.
//!
//! ## Pixel coordinate convention
//!
//! Continuous image coordinates: pixel `(i, j)` has its centre at
//! `(i + 0.5, j + 0.5)`. [`MirrorTransform`] values map back-image coordinates
//! to front-image coordinates in that convention (the same convention used by
//! [`warp_image`]). [`RgbaImage`] stores rows top-to-bottom, RGBA8.
//!
//! ## Typical UI flow
//!
//! 1. Call [`align_sides`] with [`AlignMethod::Auto`]. On success show
//!    [`AlignmentResult::confidence`], `notes`, matched pairs and the overlay
//!    from [`warp_image`] + [`overlay`].
//! 2. If it returns [`AlignError::LowConfidence`] / [`AlignError::MaskNotFound`]
//!    / [`AlignError::NotEnoughFeatures`], fall back to manual: collect
//!    corresponding front/back points (e.g. from [`detect_holes`] drawn on
//!    both sides) and call [`apply_manual_pairs`].
//! 3. Persist the transform (`serde` is derived on the public types) and
//!    re-apply it later with [`warp_image`].

pub mod align;
pub mod holes;
pub mod image;
pub mod mask;
pub mod rng;
pub mod shape;
pub mod synth;
pub mod transform;
pub mod warp;

pub use align::{
    align_sides, apply_manual_pairs, AlignConfig, AlignMethod, AlignmentMethod, AlignmentResult,
};
pub use holes::{detect_holes, DetectedHole, HoleDetectionConfig, HoleKind};
pub use image::RgbaImage;
pub use mask::{detect_board_mask, BoardMask, MaskConfig};
pub use transform::MirrorTransform;
pub use warp::{overlay, warp_image};

/// Errors returned by the alignment engine.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum AlignError {
    /// One of the input images is smaller than the minimum supported size.
    #[error("image is too small for alignment")]
    ImageTooSmall,
    /// No board silhouette could be separated from the background.
    #[error("board mask not found")]
    MaskNotFound,
    /// Too few holes / contour features / point pairs to solve a pose.
    #[error("not enough features for alignment")]
    NotEnoughFeatures,
    /// The best pose found did not pass the confidence / residual checks.
    #[error("alignment confidence too low (best score {best:?})")]
    LowConfidence {
        /// Best score seen (IoU for shape, confidence for holes), if any.
        best: Option<f32>,
    },
    /// Points are coincident or collinear and do not define a pose.
    #[error("degenerate point configuration")]
    DegeneratePoints,
    /// The linear part of a transform is singular and cannot be inverted.
    #[error("transform is singular")]
    SingularTransform,
    /// Malformed input image, config or argument.
    #[error("invalid input: {0}")]
    InvalidInput(String),
}
