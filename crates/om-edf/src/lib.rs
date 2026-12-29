//! `om-edf` — a pure-Rust focus stacking / extended depth of field (EDF) engine.
//!
//! Given a focus bracket (several captures of the same scene at different focus
//! planes), the engine produces one all-in-focus RGBA image, a per-pixel depth
//! map (winning frame index) and per-frame alignment diagnostics. It has no UI,
//! OS or camera dependencies; callers convert their capture buffers (for
//! example `om_image::DecodedImage` or raw camera RGBA8 frames) into
//! [`RgbaImage`] by copying `width`, `height` and `rgba`.
//!
//! # Public API at a glance
//!
//! * [`RgbaImage`] — tightly packed RGBA8 buffer (`width`, `height`, `rgba`).
//! * [`EdfConfig`] / [`BlendMode`] — alignment and compositing settings;
//!   `EdfConfig::default()` gives sensible PCB/microscopy values.
//! * [`focus_stack`] / [`focus_stack_with_progress`] — run the whole pipeline.
//! * [`EdfResult`] — composite [`EdfResult::image`], grayscale
//!   [`EdfResult::depth_map`] (frame index scaled to `0..=255`),
//!   [`EdfResult::frame_index_map`] (raw index per pixel) and
//!   [`EdfResult::alignment`] diagnostics.
//! * [`focus_score`] — Tenengrad sharpness score of any [`RgbaImage`] (same
//!   definition as `om_image::focus_score_rgba`), handy for before/after
//!   reporting.
//!
//! # Pipeline
//!
//! 1. **Validation** — at least one frame, all frames the same non-zero size,
//!    buffer lengths consistent, at most [`MAX_FRAMES`] frames (the winner map
//!    stores one `u8` per pixel).
//! 2. **Translation alignment** (optional, `cfg.align`, skipped for a single
//!    frame or frames smaller than 32x32). Each frame `i > 0` is registered
//!    against frame 0 with FFT phase correlation (`om_stitch`'s
//!    `phase_correlation_shift`). Before phase correlation both luma images
//!    are lightly box-blurred (radius 3) so complementary focal sharpness in
//!    fine grain does not dominate the whitened spectrum; the resulting
//!    correction is applied to the untouched full-bandwidth frame. The
//!    estimator reports where the frame's content moved relative to the
//!    reference, i.e. content at
//!    `frame(x, y) == reference(x - shift_x, y - shift_y)`. The correction
//!    stored in [`AlignmentInfo`] is the opposite translation
//!
//!    ```text
//!    dx = -shift_x,  dy = -shift_y
//!    ```
//!
//!    and is applied as `aligned(x, y) = frame(x - dx, y - dy)` with clamped
//!    bilinear sampling. A correction is rejected (frame left untouched,
//!    `aligned = false`, `dx = dy = 0`) when it is non-finite, larger than
//!    `max_align_shift_px` in either axis, or the correlation confidence `ncc`
//!    is below `min_align_ncc`. In addition every surviving candidate is
//!    verified with a strided full-frame zero-mean NCC on luma: the corrected
//!    frame must match frame 0 at least as well as the untouched frame (small
//!    tolerance for sub-pixel corrections), which rejects spurious phase peaks
//!    when the sharp regions of two frames do not overlap. Frame 0 is always
//!    the identity reference:
//!    `dx = dy = 0`, `aligned = true`, `ncc = 1.0` — even when `cfg.align` is
//!    false. When alignment is disabled, frames `i > 0` report `aligned =
//!    false`, `ncc = 0.0`.
//!
//!    For frames longer than 1000 px the estimate is taken from a centred
//!    1000 px crop of both frames, so it keeps full-resolution sub-pixel
//!    precision instead of the working-resolution (downscaled) estimate; the
//!    full-frame estimate is the fallback.
//! 3. **Focus measure** — per frame, luma (Rec.601 floats) is lightly smoothed
//!    with a 3x3 `[1 2 1]/4` Gaussian, then the Modified Laplacian
//!    `|2L - L_left - L_right| + |2L - L_up - L_down|` is integrated over a
//!    `(2 * focus_window_radius + 1)^2` box via a 64-bit integral image
//!    (clamped edges) and stored as the mean response in an `f32` map. The
//!    formula is identical for all frames, so values are comparable.
//! 4. **Compositing** — the per-pixel winner is the argmax focus frame
//!    (ties keep the lower index). [`BlendMode::Sharpest`] builds binary
//!    winner masks, feather-blurs each with two separable box passes of
//!    `blend_smooth_radius` (a triangular kernel) and normalizes across frames.
//!    [`BlendMode::Smooth`] assigns soft weights
//!    `w_i = exp((F_i - F_max) / T)` with adaptive temperature `T = max(0.15 *
//!    F_max, 0.5)`, then spatially blurs and normalizes them the same way. In
//!    flat regions (`F_max <= 1e-4`) frame 0 takes the weight, so a fully flat
//!    bracket returns frame 0. If the total weight at a pixel is ever zero or
//!    non-finite the pixel falls back to frame 0 — there are no black holes or
//!    NaNs. All four RGBA channels are weighted equally; opaque inputs give
//!    alpha 255.
//! 5. **Depth map** — the winning frame index `k` is scaled to
//!    `round(k * 255 / (n - 1))` grayscale with alpha 255 (0 for a single
//!    frame).
//!
//! A single-frame stack short-circuits: the output is an exact copy of the
//! input (including alpha), `used_frames = 1`, the depth map and winner map are
//! all zero, and the progress callback still reports `(1, 1)`.
//!
//! # Limitations
//!
//! * Alignment is **translation only** (no rotation/scale, no lens breathing
//!   compensation) and needs shared scene structure across frames. Pre-blurring
//!   to mid/low frequencies makes it robust to complementary focal sharpness
//!   (the normal focus-bracket case), but frames with no common structure at
//!   all (e.g. independent noise) or severe parallax are left unaligned.
//! * No de-ghosting: strong parallax or moving subjects between frames can
//!   leave seams or ghost edges near region boundaries where the feathered
//!   weights mix frames.
//! * Memory is roughly `frames + n * width * height * 4` bytes for the `f32`
//!   focus maps plus a few single-image work buffers (~150 MB for six 1080p
//!   frames including the input copies owned by the caller).
//! * Exposures are assumed comparable; there is no exposure fusion or
//!   radiometric normalization. Frames should be captured in focus order
//!   (frame index 0 nearest, `n - 1` farthest, or vice versa) for the depth map
//!   to be monotonic.
//! * At most [`MAX_FRAMES`] (256) frames are supported.
//!
//! # Example
//!
//! ```
//! use om_edf::{focus_stack, EdfConfig, RgbaImage};
//!
//! let flat = |c: [u8; 4]| RgbaImage::filled(16, 16, c).unwrap();
//! let frames = [flat([80, 80, 80, 255]), flat([80, 80, 80, 255])];
//! let result = focus_stack(&frames, &EdfConfig::default()).unwrap();
//! assert_eq!(result.image.rgba, frames[0].rgba);
//! assert_eq!(result.used_frames, 2);
//! ```

mod align;
mod blend;
mod focus;

use thiserror::Error;

/// Minimum image side length required for phase-correlation alignment.
pub const MIN_ALIGN_DIM: u32 = 32;

/// Maximum number of frames in one stack (`frame_index_map` stores `u8`).
pub const MAX_FRAMES: usize = 256;

/// Tightly packed RGBA8 image buffer (`rgba.len() == width * height * 4`,
/// row-major, alpha last). Used for input frames and output images.
///
/// Convert from `om_image::DecodedImage` (or camera frames) by copying the
/// three fields into [`RgbaImage::new`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl RgbaImage {
    /// Build an image after validating non-zero dimensions and that
    /// `rgba.len() == width * height * 4`.
    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> Result<Self, EdfError> {
        if width == 0 || height == 0 {
            return Err(EdfError::InvalidImage(format!(
                "image dimensions must be non-zero (got {width}x{height})"
            )));
        }
        let expected = u64::from(width) * u64::from(height) * 4;
        if rgba.len() as u64 != expected {
            return Err(EdfError::InvalidImage(format!(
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
    pub fn from_rgba(width: u32, height: u32, rgba: Vec<u8>) -> Result<Self, EdfError> {
        Self::new(width, height, rgba)
    }

    /// Create an opaque image filled with one RGBA colour.
    pub fn filled(width: u32, height: u32, color: [u8; 4]) -> Result<Self, EdfError> {
        if width == 0 || height == 0 {
            return Err(EdfError::InvalidImage(format!(
                "image dimensions must be non-zero (got {width}x{height})"
            )));
        }
        let len = u64::from(width) * u64::from(height) * 4;
        let len = usize::try_from(len).map_err(|_| {
            EdfError::InvalidImage("dimensions too large for an in-memory buffer".into())
        })?;
        let mut rgba = vec![0u8; len];
        for px in rgba.as_chunks_mut::<4>().0 {
            px.copy_from_slice(&color);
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
}

/// Errors returned by the EDF engine. Alignment failures are *not* errors: the
/// affected frame simply stays unwarped (`AlignmentInfo::aligned == false`).
#[derive(Clone, Debug, Error, PartialEq)]
pub enum EdfError {
    /// No frames were supplied.
    #[error("no frames supplied")]
    Empty,
    /// A frame has zero dimensions, an inconsistent RGBA buffer length, or
    /// dimensions too large to address in memory.
    #[error("invalid image: {0}")]
    InvalidImage(String),
    /// A frame's dimensions differ from the first frame's.
    #[error("frame {frame} has dimensions {got:?}, expected {expected:?}")]
    DimensionMismatch {
        expected: (u32, u32),
        got: (u32, u32),
        frame: usize,
    },
    /// More than [`MAX_FRAMES`] frames were supplied.
    #[error("{count} frames exceed the supported maximum of {max}")]
    TooManyFrames { count: usize, max: usize },
}

/// How focus-weighted frames are combined into the composite.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlendMode {
    /// Soft focus-weighted average: `w_i = exp((F_i - F_max) / T)` with an
    /// adaptive temperature, blurred with `blend_smooth_radius` and normalized.
    /// Smooth transitions, slight cross-fade near region boundaries.
    Smooth,
    /// Winner-takes-most: binary argmax masks feather-blurred with
    /// `blend_smooth_radius` and normalized. Crisper, keeps the sharpest frame
    /// dominant away from seams.
    Sharpest,
}

/// Alignment and compositing configuration.
///
/// Construct with `EdfConfig { ..EdfConfig::default() }` and override fields.
#[derive(Clone, Debug, PartialEq)]
pub struct EdfConfig {
    /// Translation-align frames `i > 0` to frame 0 with phase correlation.
    /// Disabled automatically for a single frame or frames smaller than 32x32
    /// on either side. Default: `true`.
    pub align: bool,
    /// Compositing strategy. Default: [`BlendMode::Smooth`].
    pub blend: BlendMode,
    /// Radius of the local focus-measure integration window in pixels; the
    /// Modified Laplacian is averaged over a `(2r+1) x (2r+1)` box. Default: 4.
    pub focus_window_radius: u32,
    /// Feather / weight smoothing radius in pixels (two box-blur passes of
    /// this radius per frame weight map). Clamped to `max(width, height)`.
    /// `0` disables spatial weight smoothing. Default: 6.
    pub blend_smooth_radius: u32,
    /// Reject alignment corrections whose `|dx|` or `|dy|` exceeds this many
    /// full-resolution pixels. Default: 64.0.
    pub max_align_shift_px: f64,
    /// Reject alignment estimates whose phase-correlation NCC confidence is
    /// below this value (`0..=1`). Default: 0.35.
    pub min_align_ncc: f32,
}

impl Default for EdfConfig {
    fn default() -> Self {
        Self {
            align: true,
            blend: BlendMode::Smooth,
            focus_window_radius: 4,
            blend_smooth_radius: 6,
            max_align_shift_px: 64.0,
            min_align_ncc: 0.35,
        }
    }
}

/// Alignment diagnostics for one frame.
///
/// `dx`/`dy` are the translation applied to the frame's content to register it
/// onto frame 0, in full-resolution pixels: `aligned(x, y) = frame(x - dx, y -
/// dy)`. Content that moved right by `+s` in the frame gets `dx = -s`.
#[derive(Clone, Debug, PartialEq)]
pub struct AlignmentInfo {
    /// Zero-based frame index.
    pub frame: usize,
    /// Horizontal correction applied to this frame (`0.0` when not aligned).
    /// Frame 0 is always `0.0`.
    pub dx: f64,
    /// Vertical correction applied to this frame (`0.0` when not aligned).
    /// Frame 0 is always `0.0`.
    pub dy: f64,
    /// `true` when the frame is registered to frame 0 (including frame 0
    /// itself and accepted zero-shift estimates); `false` when the original
    /// frame was used untransformed (alignment disabled, too small, failed,
    /// low confidence, or shift rejected).
    pub aligned: bool,
    /// Zero-mean normalized cross-correlation of the overlap after alignment
    /// (`1.0` for frame 0; `0.0` when no estimate was produced).
    pub ncc: f32,
}

/// Result of a focus stack.
#[derive(Clone, Debug, PartialEq)]
pub struct EdfResult {
    /// All-in-focus RGBA composite, same dimensions as the inputs.
    pub image: RgbaImage,
    /// Grayscale RGBA depth map: winning frame index `k` scaled to
    /// `round(k * 255 / (n - 1))` in R=G=B, alpha 255.
    pub depth_map: RgbaImage,
    /// `width * height` values: 0-based index of the winning (highest focus)
    /// frame per pixel.
    pub frame_index_map: Vec<u8>,
    /// Number of frames processed (equals `frames.len()`).
    pub used_frames: usize,
    /// Per-frame alignment information, same length and order as the input
    /// frames.
    pub alignment: Vec<AlignmentInfo>,
    /// Width of the composite / depth map in pixels.
    pub width: u32,
    /// Height of the composite / depth map in pixels.
    pub height: u32,
}

/// Tenengrad sharpness score of `img` on BT.601 integer luma:
///
/// ```text
/// score = mean(Gx^2 + Gy^2) / (4 * 255)^2
/// ```
///
/// over interior pixels (Sobel kernels). Matches
/// `om_image::focus_score_rgba`; `0.0` for images smaller than 3x3 or flat
/// images; larger is sharper. Useful for before/after reporting.
pub fn focus_score(img: &RgbaImage) -> f32 {
    focus::tenengrad(img.width, img.height, &img.rgba)
}

/// Stack focus-bracket `frames` into one all-in-focus image.
///
/// Across a 6-frame stack, each frame is processed once (focus map) and once
/// per frame in the blend loop; progress is not reported — use
/// [`focus_stack_with_progress`] for a callback. On error no partial output is
/// returned.
pub fn focus_stack(frames: &[RgbaImage], cfg: &EdfConfig) -> Result<EdfResult, EdfError> {
    focus_stack_with_progress(frames, cfg, &|_, _| {})
}

/// Like [`focus_stack`], calling `progress(done, total)` after each frame's
/// focus map has been computed (`done` runs `1..=total`, `total =
/// frames.len()`, monotonically). Validation and alignment happen before the
/// first callback; a single-frame stack reports `(1, 1)`.
pub fn focus_stack_with_progress(
    frames: &[RgbaImage],
    cfg: &EdfConfig,
    progress: &(dyn Fn(usize, usize) + Sync),
) -> Result<EdfResult, EdfError> {
    validate(frames)?;
    let n = frames.len();
    let width = frames[0].width;
    let height = frames[0].height;
    let w = width as usize;
    let h = height as usize;
    let n_px = w * h;

    let alignment = align::align_frames(frames, cfg);

    // Single frame: exact copy, no focus analysis or blending needed.
    if n == 1 {
        let mut depth = vec![0u8; n_px * 4];
        for px in depth.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        progress(1, 1);
        return Ok(EdfResult {
            image: frames[0].clone(),
            depth_map: RgbaImage {
                width,
                height,
                rgba: depth,
            },
            frame_index_map: vec![0u8; n_px],
            used_frames: 1,
            alignment,
            width,
            height,
        });
    }

    // Per-frame focus maps, computed on the aligned frame. Warped pixels go
    // through one reusable scratch buffer; unaligned frames are borrowed.
    let focus_radius = cfg.focus_window_radius.min(w.max(h) as u32);
    let mut focus_maps: Vec<Vec<f32>> = Vec::with_capacity(n);
    let mut warp_buf: Vec<u8> = Vec::new();
    for (i, frame) in frames.iter().enumerate() {
        let info = &alignment[i];
        let needs_warp = info.aligned && i > 0 && (info.dx != 0.0 || info.dy != 0.0);
        if needs_warp {
            align::warp_into(frame, info.dx, info.dy, &mut warp_buf);
            focus_maps.push(focus::focus_map(width, height, &warp_buf, focus_radius));
        } else {
            focus_maps.push(focus::focus_map(width, height, &frame.rgba, focus_radius));
        }
        progress(i + 1, n);
    }
    drop(warp_buf);

    let composite = blend::composite(frames, &alignment, &focus_maps, cfg);
    Ok(EdfResult {
        image: composite.image,
        depth_map: composite.depth_map,
        frame_index_map: composite.frame_index_map,
        used_frames: n,
        alignment,
        width,
        height,
    })
}

fn validate(frames: &[RgbaImage]) -> Result<(), EdfError> {
    let Some(first) = frames.first() else {
        return Err(EdfError::Empty);
    };
    if frames.len() > MAX_FRAMES {
        return Err(EdfError::TooManyFrames {
            count: frames.len(),
            max: MAX_FRAMES,
        });
    }
    let expected = (first.width, first.height);
    for (i, frame) in frames.iter().enumerate() {
        if frame.width == 0 || frame.height == 0 {
            return Err(EdfError::InvalidImage(format!(
                "frame {i} has zero dimensions ({}x{})",
                frame.width, frame.height
            )));
        }
        if (frame.width, frame.height) != expected {
            return Err(EdfError::DimensionMismatch {
                expected,
                got: (frame.width, frame.height),
                frame: i,
            });
        }
        let expected_len = u64::from(frame.width) * u64::from(frame.height) * 4;
        if frame.rgba.len() as u64 != expected_len {
            return Err(EdfError::InvalidImage(format!(
                "frame {i} buffer length {} does not match {}x{} RGBA ({expected_len} bytes)",
                frame.rgba.len(),
                frame.width,
                frame.height
            )));
        }
    }
    Ok(())
}
