//! `om-stitch` — a pure-Rust PCB tile stitching engine.
//!
//! The engine is designed for the workflow *take snapshot of PCB -> move board
//! -> take snapshot -> auto-stitch -> repeat* and produces one high-resolution
//! RGBA board image. It has no UI, OS or camera dependencies.
//!
//! # Public API at a glance
//!
//! * [`RgbaImage`] — tightly packed RGBA8 tile / mosaic buffer (`width`,
//!   `height`, `rgba`). Convert from `om_image::DecodedImage` by copying the
//!   three fields.
//! * [`StitchConfig`] — registration and compositing thresholds
//!   (`Default` gives sensible PCB values).
//! * [`StitchSession::add_tile`] — register a new tile against the previous
//!   tile (or, failing that, earlier tiles, most recent first). On error the
//!   session is left completely unchanged. A same-position view (near-identity
//!   transform) is accepted as an
//!   [`AlignmentMethod::SharpnessUpgrade`] when the new tile is sufficiently
//!   sharper than every tile already covering that footprint; otherwise it is
//!   rejected as [`StitchError::NoMovement`].
//! * [`StitchSession::match_preview`] — non-mutating live-frame registration:
//!   map a live camera frame into the session's mosaic canvas frame as soon as
//!   features match, including near-identity (same position) views.
//! * [`StitchSession::render`] / [`StitchSession::render_preview`] — composite
//!   the mosaic with center+sharpness weighted feather blending and per-tile
//!   exposure compensation, at full canvas resolution.
//!
//! # Algorithm
//!
//! 1. **Preprocess**: grayscale, area-downscale so the long side is at most
//!    [`StitchConfig::work_max_dim`] (default 1000 px), contrast-normalise and
//!    apply a light 3x3 blur. All registration runs on this working image and
//!    the resulting transform is scaled back to full-resolution tile pixels.
//! 2. **Primary alignment — features**: FAST-9 corners (grid-distributed,
//!    non-maximum suppressed), intensity-centroid orientation, 256-bit steered
//!    BRIEF descriptors, brute-force mutual-nearest-neighbour matching with a
//!    Lowe ratio test, 2-point similarity RANSAC (MSAC scoring) and a
//!    least-squares (Procrustes) refinement on the inliers. The model has four
//!    degrees of freedom: rotation, uniform scale and translation. Near
//!    identity models are flagged rather than rejected so `add_tile` can apply
//!    the sharpness-upgrade rule.
//! 3. **Fallback — phase correlation**: Hann-windowed FFT cross-power spectrum
//!    on the working images (`rustfft`), sub-pixel peak refinement, accepted
//!    only with a dominant peak and high zero-mean NCC over the overlap. This
//!    recovers pure translation (`scale = 1`, `rotation = 0`) for low-texture
//!    tiles, including zero-shift near-identity frames (which then go through
//!    the same sharpness-upgrade check in `add_tile`).
//! 4. **Validation**: minimum inliers, inlier ratio, residual, rotation within
//!    `+-max_rotation_deg`, scale within `1 +- max_scale_deviation` and overlap
//!    of at least `min_overlap_fraction` of the smaller tile.
//! 5. **Compositing**: each tile is inverse-mapped (general 3x3 affine
//!    inverse, bilinear sampling) into a canvas sized from the transformed tile
//!    footprints. Feather blending accumulates RGB * weight in `f32` with a
//!    smoothstep border weight multiplied by a centrality weight (tile centre
//!    strongly preferred over edges) and a sharpness weight built from a
//!    per-tile, stored-downsampled local Sobel gradient map and the tile's mean
//!    sharpness. Hard blending paints tiles in order (later wins). Exposure
//!    compensation computes per-channel gain from the mean intensity ratio in
//!    the overlap and propagates it along the chain.

mod align;
mod blend;
mod features;
mod math;
mod phase;
mod prep;
mod sharp;
pub mod synthetic;

use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// 3x3 row-major affine transform (last row `[0, 0, 1]`).
///
/// Maps homogeneous points `(x, y, 1)`: `x' = m[0][0]*x + m[0][1]*y + m[0][2]`,
/// `y' = m[1][0]*x + m[1][1]*y + m[1][2]`. Coordinates are pixel-centre based:
/// pixel `(i, j)` sits at `(i, j)` and a `w x h` tile spans `[-0.5, w-0.5]`.
pub type Mat3 = [[f64; 3]; 3];

/// Minimum accepted tile side length in pixels.
pub const MIN_TILE_DIM: u32 = 32;

/// Default canvas area limit (150 megapixels).
pub const DEFAULT_MAX_CANVAS_PX: u64 = 150_000_000;

/// How overlapping tiles are combined by [`StitchSession::render`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlendMode {
    /// Center+sharpness weighted average. The existing smoothstep border
    /// ramp (`feather_fraction` of the smaller tile dimension) is multiplied
    /// by a centrality weight (tile centre preferred strongly over edges) and
    /// a sharpness weight (sharper tiles and sharper local neighbourhoods
    /// preferred; see [`StitchConfig::center_weighting`] and
    /// [`StitchConfig::sharpness_weighting`]). Default.
    #[default]
    Feather,
    /// Tiles are painted in order; later tiles overwrite earlier ones.
    Hard,
}

/// How a tile's position was determined.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlignmentMethod {
    /// FAST + steered BRIEF + similarity RANSAC.
    Features,
    /// FFT phase correlation (translation only).
    PhaseCorrelation,
    /// Same-position view accepted because it is sharper than every tile
    /// already covering that footprint (near-identity transform).
    SharpnessUpgrade,
    /// First tile of the session (identity transform).
    #[default]
    Identity,
}

/// Registration and compositing configuration.
///
/// Construct with `StitchConfig { ..Default::default() }` and override fields.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StitchConfig {
    /// Maximum number of keypoints kept per tile for feature alignment.
    pub max_features: usize,
    /// Minimum RANSAC inlier count for a feature alignment to be accepted.
    pub min_inliers: usize,
    /// Minimum ratio `inliers / tentative matches`.
    pub min_inlier_ratio: f32,
    /// Minimum overlap, as a fraction of the smaller tile's area.
    pub min_overlap_fraction: f32,
    /// Maximum accepted rotation (degrees) relative to the matched tile.
    pub max_rotation_deg: f32,
    /// Maximum accepted uniform scale deviation `|s - 1|` relative to the
    /// matched tile.
    pub max_scale_deviation: f32,
    /// Estimate and apply per-tile RGB exposure gains from overlap statistics.
    pub exposure_compensation: bool,
    /// Compositing blend mode.
    pub blend: BlendMode,
    /// Canvas area limit in pixels; `render` returns
    /// [`StitchError::CanvasTooLarge`] above this (hard-capped at 400 MPix).
    pub max_canvas_px: u64,
    /// Registration runs on images downscaled so the long side is at most
    /// this many pixels (clamped to `64..`).
    pub work_max_dim: u32,
    /// Width of the feather ramp as a fraction of `min(width, height)` of each
    /// tile (also the trapezoid band used for border weights).
    pub feather_fraction: f32,
    /// Range to which per-tile exposure gains are clamped.
    pub gain_min: f32,
    /// Upper end of the exposure gain clamp.
    pub gain_max: f32,
    /// Weight feather blending towards each tile's central region (centrality
    /// factor `0.02 + 0.98 * (1 - r^2)^center_power`). Enabled by default.
    pub center_weighting: bool,
    /// Exponent of the centrality falloff. Larger values concentrate the
    /// contribution more tightly around the tile centre. Default `2.0`.
    pub center_power: f32,
    /// Weight feather blending towards sharper tiles and sharper local
    /// neighbourhoods using a per-tile stored sharpness map. Enabled by
    /// default.
    pub sharpness_weighting: bool,
    /// Exponent of the sharpness weighting: applied to the local sharpness
    /// factor and twice to the tile-level sharpness factor (so a globally
    /// sharper tile decisively wins its overlaps). Larger values are more
    /// decisive. Default `2.0`.
    pub sharpness_power: f32,
    /// Minimum ratio `new_mean_sharpness / covering_tile_mean_sharpness` for a
    /// near-identity tile to be accepted as
    /// [`AlignmentMethod::SharpnessUpgrade`]. Default `1.06`.
    pub upgrade_min_sharpness_gain: f32,
}

impl Default for StitchConfig {
    fn default() -> Self {
        Self {
            max_features: 1500,
            min_inliers: 12,
            min_inlier_ratio: 0.25,
            min_overlap_fraction: 0.10,
            max_rotation_deg: 15.0,
            max_scale_deviation: 0.08,
            exposure_compensation: true,
            blend: BlendMode::Feather,
            max_canvas_px: DEFAULT_MAX_CANVAS_PX,
            work_max_dim: 1000,
            feather_fraction: 0.08,
            gain_min: 0.7,
            gain_max: 1.4,
            center_weighting: true,
            center_power: 2.0,
            sharpness_weighting: true,
            sharpness_power: 2.0,
            upgrade_min_sharpness_gain: 1.06,
        }
    }
}

/// Placement of one tile in the mosaic canvas.
///
/// All geometric fields are in full-resolution tile pixels.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TilePlacement {
    /// Zero-based tile index in insertion order.
    pub index: usize,
    /// 3x3 transform mapping tile pixel coordinates to mosaic canvas pixel
    /// coordinates. The first tile's transform is the identity. Canvas pixel
    /// indices are offset by [`StitchSession::canvas_origin`] relative to these
    /// coordinates.
    pub transform: Mat3,
    /// Index of the earlier tile this tile was aligned against (`None` for the
    /// first tile).
    pub matched_with: Option<usize>,
    /// RANSAC inlier count (0 when aligned by phase correlation, 0 for the
    /// first tile).
    pub inliers: usize,
    /// Confidence in `0..=1`. Features: `0.7 * inlier_ratio + 0.3 * n/(n+12)`.
    /// Phase correlation: `ncc * clamp((peak_ratio - 1) / 1.5)`.
    pub confidence: f32,
    /// Overlap with the matched tile as a fraction of the smaller tile's area
    /// (0 for the first tile).
    pub overlap_fraction: f32,
    /// Translation component of the tile-to-matched-tile transform: where the
    /// new tile's origin `(0, 0)` lands in the matched tile's pixel
    /// coordinates. `(0, 0)` for the first tile.
    pub translation_px: (f64, f64),
    /// Rotation component of the tile-to-matched-tile transform in degrees
    /// (positive rotates +x towards +y, i.e. clockwise on screen).
    pub rotation_deg: f64,
    /// Per-channel RGB gain applied when compositing (`[1, 1, 1]` for the
    /// first tile or when exposure compensation is disabled).
    pub exposure_gain: [f32; 3],
    /// Alignment method used.
    pub method: AlignmentMethod,
}

/// A stored tile and its placement.
#[derive(Clone, Debug)]
pub struct StitchedTile {
    pub placement: TilePlacement,
    /// Full-resolution tile width in pixels.
    pub width: u32,
    /// Full-resolution tile height in pixels.
    pub height: u32,
    /// Full-resolution RGBA tile image exactly as supplied to `add_tile`.
    pub image: RgbaImage,
}

/// Errors returned by the stitching engine.
#[derive(Clone, Debug, Error, PartialEq)]
pub enum StitchError {
    /// `render` was called on an empty session (or no tile has a usable
    /// footprint).
    #[error("no tiles in session")]
    NoTiles,
    /// The feature path could not find enough keypoints/matches to attempt an
    /// alignment.
    #[error("too few features to align tiles: {0}")]
    TooFewFeatures(String),
    /// No candidate reference tile overlaps the new tile sufficiently.
    #[error("tiles do not overlap enough to align")]
    NoOverlap,
    /// A model was found but failed the inlier / residual / correlation checks.
    #[error("alignment unreliable (confidence {confidence:.2}, {inliers} inliers)")]
    Unreliable { confidence: f32, inliers: usize },
    /// A reliable model exceeded `max_rotation_deg` or `max_scale_deviation`.
    #[error("tile rotation or scale exceeds the allowed deviation")]
    TooMuchRotationOrScale,
    /// The new tile shows the same view as the reference tile (no movement:
    /// frozen frame, board not moved, or only a static background matched).
    #[error("no movement detected: the view is identical to the reference tile")]
    NoMovement,
    /// A transform was non-finite or not invertible.
    #[error("transform is not invertible or not finite")]
    UnsafeTransform,
    /// The mosaic canvas would exceed `max_canvas_px`.
    #[error("mosaic canvas {w}x{h} exceeds the configured pixel limit")]
    CanvasTooLarge { w: u32, h: u32 },
    /// The supplied image has zero/too-small dimensions or a mismatched buffer.
    #[error("invalid image: {0}")]
    InvalidImage(String),
    /// Reserved for file I/O performed by callers / examples.
    #[error("I/O error: {0}")]
    Io(String),
}

/// Tightly packed RGBA8 image buffer (`rgba.len() == width * height * 4`,
/// row-major, alpha last). Used for input tiles and rendered mosaics.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl RgbaImage {
    /// Build an image after validating that `rgba.len() == width * height * 4`.
    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> Result<Self, StitchError> {
        let expected = width as u64 * height as u64 * 4;
        if rgba.len() as u64 != expected {
            return Err(StitchError::InvalidImage(format!(
                "buffer length {} does not match {width}x{height} RGBA ({expected} bytes)",
                rgba.len()
            )));
        }
        Ok(Self {
            width,
            height,
            rgba,
        })
    }

    /// Alias of [`RgbaImage::new`].
    pub fn from_rgba(width: u32, height: u32, rgba: Vec<u8>) -> Result<Self, StitchError> {
        Self::new(width, height, rgba)
    }

    /// Create an image filled with one RGBA colour.
    pub fn filled(width: u32, height: u32, color: [u8; 4]) -> Result<Self, StitchError> {
        let len = width as u64 * height as u64 * 4;
        if len > usize::MAX as u64 {
            return Err(StitchError::InvalidImage(
                "dimensions too large for a buffer".into(),
            ));
        }
        let mut rgba = vec![0u8; len as usize];
        for chunk in rgba.as_chunks_mut::<4>().0 {
            *chunk = color;
        }
        Ok(Self {
            width,
            height,
            rgba,
        })
    }

    /// Number of pixels (`width * height`).
    pub fn pixel_count(&self) -> usize {
        self.width as usize * self.height as usize
    }

    /// Pixel at `(x, y)` as `[r, g, b, a]`, or `None` when out of bounds.
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let i = (y as usize * self.width as usize + x as usize) * 4;
        Some([
            self.rgba[i],
            self.rgba[i + 1],
            self.rgba[i + 2],
            self.rgba[i + 3],
        ])
    }

    /// Set the pixel at `(x, y)`; returns `false` when out of bounds.
    pub fn set_pixel(&mut self, x: u32, y: u32, color: [u8; 4]) -> bool {
        if x >= self.width || y >= self.height {
            return false;
        }
        let i = (y as usize * self.width as usize + x as usize) * 4;
        self.rgba[i..i + 4].copy_from_slice(&color);
        true
    }
}

impl fmt::Display for AlignmentMethod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            AlignmentMethod::Features => "features",
            AlignmentMethod::PhaseCorrelation => "phase-correlation",
            AlignmentMethod::SharpnessUpgrade => "sharpness-upgrade",
            AlignmentMethod::Identity => "identity",
        })
    }
}

/// Result of matching a live frame against the current stitched tiles.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PreviewMatch {
    /// Live tile pixel-centre coordinates -> session mosaic canvas coords
    /// (same frame as [`TilePlacement::transform`]; subtract
    /// [`StitchSession::canvas_origin`] and scale to map into the rendered
    /// canvas image).
    pub transform: Mat3,
    /// Index of the stored tile the live frame matched best.
    pub matched_with: usize,
    pub inliers: usize,
    pub confidence: f32,
    pub overlap_fraction: f32,
    /// `Features` or `PhaseCorrelation` (never `SharpnessUpgrade`).
    pub method: AlignmentMethod,
}

/// Result of [`phase_correlation_shift`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PhaseEstimate {
    /// Translation of `b` relative to `a` in full-resolution pixels (scaled
    /// back from the working resolution): content at `b(x, y)` corresponds to
    /// `a(x - shift_x, y - shift_y)`.
    pub shift_x: f64,
    pub shift_y: f64,
    /// Correlation peak height divided by the highest secondary peak outside a
    /// 4 px radius.
    pub peak_ratio: f32,
    /// Zero-mean normalised cross-correlation of the overlapping region after
    /// applying the estimated shift.
    pub ncc: f32,
}

/// Standalone translation estimator: phase correlation between two equally
/// sized (or differently sized) images, returning the shift of `b` relative to
/// `a` in full-resolution pixels. Images are downscaled to at most 1000 px on
/// the long side first. Useful as a diagnostic and for low-texture frames.
pub fn phase_correlation_shift(a: &RgbaImage, b: &RgbaImage) -> Result<PhaseEstimate, StitchError> {
    if a.width < MIN_TILE_DIM
        || a.height < MIN_TILE_DIM
        || b.width < MIN_TILE_DIM
        || b.height < MIN_TILE_DIM
    {
        return Err(StitchError::InvalidImage(
            "images must be at least 32x32 for phase correlation".into(),
        ));
    }
    for img in [a, b] {
        let expected = img.width as u64 * img.height as u64 * 4;
        if img.rgba.len() as u64 != expected {
            return Err(StitchError::InvalidImage(format!(
                "buffer length {} does not match {}x{} RGBA ({expected} bytes)",
                img.rgba.len(),
                img.width,
                img.height
            )));
        }
    }
    let ga = prep::preprocess(a, 1000);
    let gb = prep::preprocess(b, 1000);
    let res = phase::phase_correlation(&ga, &gb).ok_or(StitchError::NoOverlap)?;
    // Shift in b's work pixels -> b's full pixels -> a's full pixels.
    Ok(PhaseEstimate {
        shift_x: res.shift.0 / gb.sx,
        shift_y: res.shift.1 / gb.sy,
        peak_ratio: res.peak_ratio,
        ncc: res.ncc,
    })
}

const PHASE_MIN_NCC: f32 = 0.6;
const PHASE_MIN_PEAK_RATIO: f32 = 1.3;
/// Phase-correlation fallback is always attempted for the previous tile; for
/// older candidate tiles it is only attempted when the new or reference tile
/// has fewer than this many keypoints (i.e. is low-texture). This keeps a
/// failed jump-back search over a long session cheap on textured imagery,
/// where phase correlation would not succeed anyway.
const PHASE_LOW_TEXTURE_KP: usize = 200;

struct Candidate {
    reference: usize,
    transform: Mat3,
    method: AlignmentMethod,
    inliers: usize,
    confidence: f32,
    overlap_fraction: f64,
    /// Candidate maps the new view almost exactly onto the reference tile.
    near_identity: bool,
}

#[derive(Clone)]
struct TilePrep {
    prep: prep::TilePrep,
}

/// Sequential multi-tile stitching session.
///
/// Tiles are registered in insertion order. Each new tile is aligned against
/// the previous tile first, then against earlier tiles from most recent to
/// oldest, and committed only when a candidate passes validation. Any error
/// leaves the session untouched.
#[derive(Clone)]
pub struct StitchSession {
    config: StitchConfig,
    tiles: Vec<StitchedTile>,
    placements: Vec<TilePlacement>,
    prep: Vec<TilePrep>,
    sharpness: Vec<sharp::SharpnessMap>,
}

impl fmt::Debug for StitchSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StitchSession")
            .field("config", &self.config)
            .field("tile_count", &self.tiles.len())
            .finish()
    }
}

fn validate_tile(image: &RgbaImage) -> Result<(), StitchError> {
    let (w, h) = (image.width as u64, image.height as u64);
    if w < MIN_TILE_DIM as u64 || h < MIN_TILE_DIM as u64 {
        return Err(StitchError::InvalidImage(format!(
            "tile {w}x{h} is smaller than the minimum {MIN_TILE_DIM}px per side"
        )));
    }
    let expected = w
        .checked_mul(h)
        .and_then(|v| v.checked_mul(4))
        .ok_or_else(|| StitchError::InvalidImage("tile dimensions overflow".into()))?;
    if image.rgba.len() as u64 != expected {
        return Err(StitchError::InvalidImage(format!(
            "buffer length {} does not match {w}x{h} RGBA ({expected} bytes)",
            image.rgba.len()
        )));
    }
    Ok(())
}

/// Convert a working-coordinate transform (new work -> ref work) into a
/// full-resolution tile transform (new full -> ref full).
fn to_full(t_work: &Mat3, new_gray: &prep::GrayWork, ref_gray: &prep::GrayWork) -> Mat3 {
    let s_new = [
        [new_gray.sx, 0.0, 0.0],
        [0.0, new_gray.sy, 0.0],
        [0.0, 0.0, 1.0],
    ];
    let s_ref_inv = [
        [1.0 / ref_gray.sx, 0.0, 0.0],
        [0.0, 1.0 / ref_gray.sy, 0.0],
        [0.0, 0.0, 1.0],
    ];
    math::mul(&math::mul(&s_ref_inv, t_work), &s_new)
}

/// True when two full-resolution canvas transforms place a same-sized tile at
/// essentially the same footprint (same-position capture / upgrade chain).
fn transforms_same_footprint(a: &Mat3, b: &Mat3) -> bool {
    let Some(inv_b) = math::invert_affine(b) else {
        return false;
    };
    let rel = math::mul(&inv_b, a);
    if !math::is_finite(&rel) {
        return false;
    }
    let (tx, ty) = math::translation(&rel);
    tx.hypot(ty) < 4.0
        && math::rotation_deg(&rel).abs() < 0.25
        && (math::scale_of(&rel) - 1.0).abs() < 0.01
}

fn error_rank(e: &StitchError) -> u8 {
    match e {
        StitchError::Unreliable { .. } => 4,
        StitchError::TooMuchRotationOrScale => 3,
        StitchError::TooFewFeatures(_) => 2,
        StitchError::NoOverlap => 1,
        _ => 0,
    }
}

fn record_error(best: &mut Option<StitchError>, e: StitchError) {
    let replace = match best {
        None => true,
        Some(cur) => error_rank(&e) > error_rank(cur),
    };
    if replace {
        *best = Some(e);
    }
}

/// Estimate the RGB gain for `new_img` so that it matches the already gain-
/// compensated reference tile `ref_img` over their overlap.
fn estimate_gain(
    new_img: &RgbaImage,
    ref_img: &RgbaImage,
    new_to_ref: &Mat3,
    ref_gain: [f32; 3],
    gain_min: f32,
    gain_max: f32,
) -> Option<[f32; 3]> {
    let (w, h) = (new_img.width as usize, new_img.height as usize);
    let (rw, rh) = (ref_img.width as usize, ref_img.height as usize);
    let step = (w.min(h) / 160).max(1);
    let mut sum_new = [0f64; 3];
    let mut sum_ref = [0f64; 3];
    let mut n = 0u64;
    let mut y = step / 2;
    while y < h {
        let mut x = step / 2;
        while x < w {
            // Map the new-tile sample into the reference tile.
            let (u, v) = math::apply(new_to_ref, x as f64, y as f64);
            if u >= 1.0 && v >= 1.0 && u <= rw as f64 - 2.0 && v <= rh as f64 - 2.0 {
                let pn = &new_img.rgba[(y * w + x) * 4..];
                let pr = blend::sample_rgba(&ref_img.rgba, rw, rh, u, v);
                for c in 0..3 {
                    sum_new[c] += pn[c] as f64;
                    sum_ref[c] += pr[c] as f64;
                }
                n += 1;
            }
            x += step;
        }
        y += step;
    }
    if n < 200 {
        return None;
    }
    let nf = n as f64;
    let mut gain = [1f32; 3];
    for c in 0..3 {
        let mean_new = sum_new[c] / nf;
        let mean_ref = sum_ref[c] / nf;
        if mean_new < 4.0 {
            gain[c] = ref_gain[c].clamp(gain_min, gain_max);
        } else {
            let g = ref_gain[c] as f64 * (mean_ref / mean_new);
            gain[c] = g.clamp(gain_min as f64, gain_max as f64) as f32;
        }
    }
    Some(gain)
}

impl StitchSession {
    /// Create an empty session.
    pub fn new(config: StitchConfig) -> Self {
        Self {
            config,
            tiles: Vec::new(),
            placements: Vec::new(),
            prep: Vec::new(),
            sharpness: Vec::new(),
        }
    }

    /// Create an empty session with [`StitchConfig::default`].
    pub fn with_default_config() -> Self {
        Self::new(StitchConfig::default())
    }

    /// The active configuration.
    pub fn config(&self) -> &StitchConfig {
        &self.config
    }

    /// Register and commit one tile.
    ///
    /// The first tile is placed at the identity transform. Later tiles are
    /// aligned against the previous tile, then earlier tiles (most recent
    /// first). On `Err` the session is unchanged.
    pub fn add_tile(&mut self, image: RgbaImage) -> Result<TilePlacement, StitchError> {
        validate_tile(&image)?;
        let new_prep = TilePrep {
            prep: prep::TilePrep::new(&image, self.config.work_max_dim, self.config.max_features),
        };
        let new_sharpness = sharp::SharpnessMap::from_image(&image);

        if self.tiles.is_empty() {
            let placement = TilePlacement {
                index: 0,
                transform: math::IDENTITY,
                matched_with: None,
                inliers: 0,
                confidence: 1.0,
                overlap_fraction: 0.0,
                translation_px: (0.0, 0.0),
                rotation_deg: 0.0,
                exposure_gain: [1.0; 3],
                method: AlignmentMethod::Identity,
            };
            self.tiles.push(StitchedTile {
                placement: placement.clone(),
                width: image.width,
                height: image.height,
                image,
            });
            self.placements.push(placement.clone());
            self.prep.push(new_prep);
            self.sharpness.push(new_sharpness);
            return Ok(placement);
        }

        let idx = self.tiles.len();
        let mut best_err: Option<StitchError> = None;
        let mut chosen: Option<Candidate> = None;
        let new_kp = new_prep.prep.features.points.len();
        for cand in (0..idx).rev() {
            let is_previous = cand == idx - 1;
            let low_texture = new_kp < PHASE_LOW_TEXTURE_KP
                || self.prep[cand].prep.features.points.len() < PHASE_LOW_TEXTURE_KP;
            match self.try_candidate(cand, &new_prep.prep, &image, is_previous || low_texture) {
                Ok(c) => {
                    if c.near_identity {
                        let canvas_transform =
                            math::mul(&self.tiles[c.reference].placement.transform, &c.transform);
                        // Compare the new tile against the matched reference and
                        // any other tile already covering the same footprint, so
                        // a sharper duplicate cannot re-upgrade over an even
                        // sharper tile at the same position.
                        let mut required_mean = self.sharpness[c.reference]
                            .mean
                            .max(sharp::SHARPNESS_MIN_MEAN);
                        for (j, t) in self.tiles.iter().enumerate() {
                            if j != c.reference
                                && transforms_same_footprint(
                                    &canvas_transform,
                                    &t.placement.transform,
                                )
                            {
                                required_mean = required_mean
                                    .max(self.sharpness[j].mean.max(sharp::SHARPNESS_MIN_MEAN));
                            }
                        }
                        let gain = self.config.upgrade_min_sharpness_gain.max(1.0);
                        if new_sharpness.mean >= required_mean * gain {
                            chosen = Some(Candidate {
                                method: AlignmentMethod::SharpnessUpgrade,
                                // A same-position upgrade is snapped exactly
                                // onto the reference footprint: sub-pixel
                                // alignment jitter from the near-identity model
                                // (e.g. between a blurred and sharp view) would
                                // only misregister the sharper pixels.
                                transform: math::IDENTITY,
                                ..c
                            });
                            break;
                        }
                        record_error(&mut best_err, StitchError::NoMovement);
                        // A same-position view that is not an upgrade must not
                        // fall through to an older tile (which could otherwise
                        // look like an "upgrade" over a blurry earlier copy).
                        break;
                    } else {
                        chosen = Some(c);
                        break;
                    }
                }
                Err(e) => record_error(&mut best_err, e),
            }
        }
        let Some(c) = chosen else {
            return Err(best_err.unwrap_or(StitchError::NoOverlap));
        };

        let canvas_transform =
            math::mul(&self.tiles[c.reference].placement.transform, &c.transform);
        if !math::is_finite(&canvas_transform) || math::invert_affine(&canvas_transform).is_none() {
            return Err(StitchError::UnsafeTransform);
        }
        let exposure_gain = if self.config.exposure_compensation {
            let ref_gain = self.tiles[c.reference].placement.exposure_gain;
            estimate_gain(
                &image,
                &self.tiles[c.reference].image,
                &c.transform,
                ref_gain,
                self.config.gain_min,
                self.config.gain_max,
            )
            .unwrap_or(ref_gain)
        } else {
            [1.0; 3]
        };
        let placement = TilePlacement {
            index: idx,
            transform: canvas_transform,
            matched_with: Some(c.reference),
            inliers: c.inliers,
            confidence: c.confidence,
            overlap_fraction: c.overlap_fraction as f32,
            translation_px: math::translation(&c.transform),
            rotation_deg: math::rotation_deg(&c.transform),
            exposure_gain,
            method: c.method,
        };
        self.tiles.push(StitchedTile {
            placement: placement.clone(),
            width: image.width,
            height: image.height,
            image,
        });
        self.placements.push(placement.clone());
        self.prep.push(new_prep);
        self.sharpness.push(new_sharpness);
        Ok(placement)
    }

    /// Try to align the new tile against one earlier tile: features first,
    /// then phase correlation. Returns a validated full-resolution transform,
    /// including near-identity candidates (flagged, not rejected).
    fn try_candidate(
        &self,
        cand: usize,
        new_prep: &prep::TilePrep,
        image: &RgbaImage,
        allow_phase: bool,
    ) -> Result<Candidate, StitchError> {
        let cfg = &self.config;
        let ref_prep = &self.prep[cand].prep;
        let (w_new, h_new) = (image.width, image.height);
        let (w_ref, h_ref) = (self.tiles[cand].image.width, self.tiles[cand].image.height);
        let mut err: Option<StitchError> = None;

        // --- Primary: feature matching + similarity RANSAC. ---
        match align::align_features(&new_prep.features, &ref_prep.features, cfg) {
            Ok(m) => {
                let t_full = to_full(&m.sim.matrix(), &new_prep.gray, &ref_prep.gray);
                if !math::is_finite(&t_full) || math::invert_affine(&t_full).is_none() {
                    record_error(&mut err, StitchError::UnsafeTransform);
                } else {
                    let rot = math::rotation_deg(&t_full);
                    let scale = math::scale_of(&t_full);
                    let overlap = align::overlap_fraction(&t_full, w_new, h_new, w_ref, h_ref);
                    if rot.abs() > cfg.max_rotation_deg as f64 + 1e-3
                        || (scale - 1.0).abs() > cfg.max_scale_deviation as f64 + 1e-3
                    {
                        record_error(&mut err, StitchError::TooMuchRotationOrScale);
                    } else if overlap < cfg.min_overlap_fraction as f64 {
                        record_error(&mut err, StitchError::NoOverlap);
                    } else {
                        return Ok(Candidate {
                            reference: cand,
                            transform: t_full,
                            method: AlignmentMethod::Features,
                            inliers: m.inliers,
                            confidence: m.confidence,
                            overlap_fraction: overlap,
                            near_identity: m.near_identity,
                        });
                    }
                }
            }
            Err(align::FeatureReject::TooFewFeatures {
                new,
                reference,
                matches,
            }) => {
                record_error(
                    &mut err,
                    StitchError::TooFewFeatures(format!(
                        "new tile {new}, reference tile {reference}, {matches} tentative matches"
                    )),
                );
            }
            Err(align::FeatureReject::Unreliable {
                confidence,
                inliers,
            }) => {
                record_error(
                    &mut err,
                    StitchError::Unreliable {
                        confidence,
                        inliers,
                    },
                );
            }
            Err(align::FeatureReject::TooMuchRotationOrScale) => {
                record_error(&mut err, StitchError::TooMuchRotationOrScale);
            }
        }

        // --- Fallback: phase correlation (pure translation). ---
        if allow_phase {
            if let Some(pr) = phase::phase_correlation(&ref_prep.gray, &new_prep.gray) {
                let confidence =
                    pr.ncc.clamp(0.0, 1.0) * ((pr.peak_ratio - 1.0) / 1.5).clamp(0.0, 1.0);
                if pr.ncc >= PHASE_MIN_NCC && pr.peak_ratio >= PHASE_MIN_PEAK_RATIO {
                    // shift = d with b(x) ~= a(x - d); the new->ref transform is
                    // therefore the translation -d.
                    let t_work = math::translation_mat(-pr.shift.0, -pr.shift.1);
                    let t_full = to_full(&t_work, &new_prep.gray, &ref_prep.gray);
                    let overlap = align::overlap_fraction(&t_full, w_new, h_new, w_ref, h_ref);
                    let shift_mag = pr.shift.0.hypot(pr.shift.1);
                    if math::is_finite(&t_full)
                        && math::invert_affine(&t_full).is_some()
                        && overlap >= cfg.min_overlap_fraction as f64
                    {
                        // Zero/near-zero shift with (almost) coincident
                        // footprints is a near-identity candidate: `add_tile`
                        // applies the sharpness-upgrade rule and
                        // `match_preview` accepts it. The shift tolerance is a
                        // little wider than the feature-path threshold because
                        // phase correlation on a blurred copy can estimate a
                        // ~1 px sub-pixel bias.
                        let near_identity = shift_mag < 2.5 && overlap >= 0.985;
                        return Ok(Candidate {
                            reference: cand,
                            transform: t_full,
                            method: AlignmentMethod::PhaseCorrelation,
                            inliers: 0,
                            confidence,
                            overlap_fraction: overlap,
                            near_identity,
                        });
                    }
                    record_error(&mut err, StitchError::NoOverlap);
                } else {
                    record_error(
                        &mut err,
                        StitchError::Unreliable {
                            confidence,
                            inliers: 0,
                        },
                    );
                }
            }
        }

        Err(err.unwrap_or(StitchError::NoOverlap))
    }

    /// Remove the most recently added tile. Returns `false` when empty.
    pub fn remove_last(&mut self) -> bool {
        let removed = self.tiles.pop().is_some();
        self.placements.pop();
        self.prep.pop();
        self.sharpness.pop();
        removed
    }

    /// All stored tiles.
    pub fn tiles(&self) -> &[StitchedTile] {
        &self.tiles
    }

    /// Placements of all tiles (same order as [`StitchSession::tiles`]).
    pub fn placements(&self) -> &[TilePlacement] {
        &self.placements
    }

    /// Number of tiles in the session.
    pub fn tile_count(&self) -> usize {
        self.tiles.len()
    }

    /// Forget all tiles and keep the configuration.
    pub fn reset(&mut self) {
        self.tiles.clear();
        self.placements.clear();
        self.prep.clear();
        self.sharpness.clear();
    }

    fn render_tiles(&self) -> Vec<blend::RenderTile<'_>> {
        self.tiles
            .iter()
            .zip(self.sharpness.iter())
            .map(|(t, s)| blend::RenderTile {
                transform: &t.placement.transform,
                image: &t.image,
                gain: t.placement.exposure_gain,
                sharpness: s,
            })
            .collect()
    }

    /// Current mosaic bounds in canvas pixels, or `(0, 0)` when empty.
    ///
    /// The origin of these bounds in the session's canvas-coordinate frame
    /// (the frame used by [`TilePlacement::transform`]) is reported by
    /// [`StitchSession::canvas_origin`]. This does not enforce
    /// `max_canvas_px`; [`StitchSession::render`] does.
    pub fn canvas_size(&self) -> (u32, u32) {
        let tiles = self.render_tiles();
        match blend::canvas_bounds(&tiles) {
            Some((_, _, w, h)) => (w, h),
            None => (0, 0),
        }
    }

    /// Canvas-space coordinates of the top-left mosaic pixel: mosaic pixel
    /// `(x, y)` corresponds to canvas coordinate `(x + origin_x, y + origin_y)`
    /// in the frame of [`TilePlacement::transform`]. Returns `(0, 0)` when
    /// empty or when the bounds are not representable.
    pub fn canvas_origin(&self) -> (i64, i64) {
        let tiles = self.render_tiles();
        match blend::canvas_bounds(&tiles) {
            Some((ox, oy, _, _)) => (ox, oy),
            None => (0, 0),
        }
    }

    /// Composite the full-resolution mosaic.
    ///
    /// Covered pixels are opaque (`alpha = 255`); uncovered pixels are
    /// `(0, 0, 0, 0)`. Returns [`StitchError::NoTiles`] for an empty session,
    /// [`StitchError::CanvasTooLarge`] when the bounds exceed
    /// `max_canvas_px` (hard-capped at 400 MPix), and
    /// [`StitchError::UnsafeTransform`] if a stored transform is not
    /// invertible.
    pub fn render(&self) -> Result<RgbaImage, StitchError> {
        if self.tiles.is_empty() {
            return Err(StitchError::NoTiles);
        }
        let tiles = self.render_tiles();
        blend::render(&tiles, &self.config)
    }

    /// Render the mosaic and box-downsample it so the long side is at most
    /// `max_dim` pixels (never upscales). Returns the full-resolution render
    /// unchanged when it already fits. Errors are the same as
    /// [`StitchSession::render`].
    pub fn render_preview(&self, max_dim: u32) -> Result<RgbaImage, StitchError> {
        let full = self.render()?;
        Ok(blend::downsample(&full, max_dim))
    }

    /// Match a live frame against any existing tile without mutating the
    /// session.
    ///
    /// Unlike [`StitchSession::add_tile`], near-identity matches are accepted
    /// (the live camera still shows the same position as an accepted tile) and
    /// no sharpness-upgrade check is applied. Feature matching is tried
    /// against every stored tile (most recent first), with the phase-correlation
    /// fallback for low-texture frames; the best validated match by
    /// confidence/overlap is returned. Rotation, scale and overlap limits are
    /// the same as `add_tile`.
    ///
    /// # Coordinate contract
    ///
    /// `PreviewMatch::transform` maps live-frame pixel-centre coordinates
    /// (pixel `(i, j)` at `(i, j)`, frame spanning `[-0.5, w-0.5]`) into the
    /// session's mosaic canvas-coordinate frame — the same frame used by
    /// [`TilePlacement::transform`]. To draw the live frame as a ghost over
    /// the rendered canvas image, map its corners with `transform`, subtract
    /// [`StitchSession::canvas_origin`], and scale by the ratio of the rendered
    /// preview size to [`StitchSession::canvas_size`].
    pub fn match_preview(&self, image: &RgbaImage) -> Result<PreviewMatch, StitchError> {
        validate_tile(image)?;
        if self.tiles.is_empty() {
            return Err(StitchError::NoTiles);
        }
        let new_prep =
            prep::TilePrep::new(image, self.config.work_max_dim, self.config.max_features);
        let idx = self.tiles.len();
        let new_kp = new_prep.features.points.len();
        let mut best: Option<(f32, PreviewMatch)> = None;
        let mut best_err: Option<StitchError> = None;
        for cand in (0..idx).rev() {
            let is_previous = cand == idx - 1;
            let low_texture = new_kp < PHASE_LOW_TEXTURE_KP
                || self.prep[cand].prep.features.points.len() < PHASE_LOW_TEXTURE_KP;
            match self.try_candidate(cand, &new_prep, image, is_previous || low_texture) {
                Ok(c) => {
                    let canvas_transform =
                        math::mul(&self.tiles[c.reference].placement.transform, &c.transform);
                    if !math::is_finite(&canvas_transform)
                        || math::invert_affine(&canvas_transform).is_none()
                    {
                        record_error(&mut best_err, StitchError::UnsafeTransform);
                        continue;
                    }
                    let overlap = c.overlap_fraction as f32;
                    let score = c.confidence * (0.5 + 0.5 * overlap) + 0.0001 * c.inliers as f32;
                    let replace = match &best {
                        None => true,
                        Some((s, _)) => score > *s,
                    };
                    if replace {
                        best = Some((
                            score,
                            PreviewMatch {
                                transform: canvas_transform,
                                matched_with: c.reference,
                                inliers: c.inliers,
                                confidence: c.confidence,
                                overlap_fraction: overlap,
                                method: c.method,
                            },
                        ));
                    }
                }
                Err(e) => record_error(&mut best_err, e),
            }
        }
        match best {
            Some((_, m)) => Ok(m),
            None => Err(best_err.unwrap_or(StitchError::NoOverlap)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgba_image_validates() {
        assert!(RgbaImage::new(2, 2, vec![0; 16]).is_ok());
        assert!(matches!(
            RgbaImage::new(2, 2, vec![0; 15]),
            Err(StitchError::InvalidImage(_))
        ));
        let img = RgbaImage::filled(3, 2, [1, 2, 3, 4]).unwrap();
        assert_eq!(img.rgba.len(), 24);
        assert_eq!(img.pixel(2, 1), Some([1, 2, 3, 4]));
        assert_eq!(img.pixel(3, 1), None);
    }

    #[test]
    fn empty_session_behaviour() {
        let mut s = StitchSession::new(StitchConfig::default());
        assert_eq!(s.tile_count(), 0);
        assert_eq!(s.canvas_size(), (0, 0));
        assert!(!s.remove_last());
        assert!(matches!(s.render(), Err(StitchError::NoTiles)));
        assert!(matches!(s.render_preview(512), Err(StitchError::NoTiles)));
        s.reset();
    }
}
