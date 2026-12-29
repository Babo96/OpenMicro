//! Automatic PCB trace detection from a click point on an RGBA still image.
//!
//! Pure-Rust, dependency-free (std only), deterministic and single-threaded.
//! Given a still frame (frozen live view, Library image or board preview) and
//! the user's click on a copper trace, [`detect_trace`] returns a clean
//! polyline of straight segments that follows the trace as straight as
//! possible (straight runs, crisp corners), ready to be drawn as an overlay in
//! image coordinates, plus an estimate of the trace width and length.
//!
//! Input alpha is ignored (frames are treated as opaque). The detector is
//! single-threaded and deterministic: identical inputs give identical outputs.
//!
//! # Coordinate convention
//!
//! Continuous input-image pixel coordinates: `x` in `0..width`, `y` in
//! `0..height`; pixel `(i, j)` has its centre at `(i + 0.5, j + 0.5)`. Clicks
//! use the same convention. Returned [`DetectedTrace::points`] are in input
//! pixel coordinates, so the left/top image edge is `0.0` and the right/bottom
//! edge is `width`/`height`.
//!
//! # Algorithm overview
//!
//! 1. **Reduce**: images with `max(width, height) > max_dim` (default
//!    [`DEFAULT_MAX_DIM`] = 1600, so 4K live frames are handled quickly) are
//!    box/area-averaged down to the limit. All detection happens at reduced
//!    resolution; click, points, width and length are mapped back to the
//!    original input pixel coordinates. Images within the limit are used as-is.
//! 2. **Smooth + colour space**: RGB is blurred with a 5-tap binomial kernel
//!    (sigma ~1.1 reduced px) and converted to CIELAB, so luma and hue
//!    contrast are both available and brighter/darker traces behave the same.
//! 3. **Local trace vs background model** (`mask::build_model`): the seed
//!    trace colour is the mean of the 9 Lab samples closest to the click pixel
//!    inside a 5x5 window; the background is the per-channel median of a ring
//!    around the click (radius `clamp(max(w, h) / 10, 40, 160)` reduced px,
//!    ring `0.8R..1.15R`) plus a robust linear lighting gradient fitted to the
//!    medians of 8 angular ring sectors (so uneven illumination neither leaks
//!    into the mask nor shortens the trace). The projection score
//!    `s(p) = dot(Lab(p) - bg(p), dir)` measures how trace-like each pixel is
//!    independently of polarity, and a lenient orthogonal-residual guard keeps
//!    differently-coloured objects (silkscreen, white pads) out.
//! 4. **Mask + component** (`mask::component`): weak pixels
//!    (`s >= 0.28 * contrast`) are 8-connected flood filled from the click;
//!    strong pixels (`s >= 0.55 * contrast`) near the click activate a
//!    strong-core gate that keeps only weak pixels within 2 px of a strong
//!    pixel (cuts gradient leaks far from the trace; thin traces whose peak
//!    never reaches "strong" use the ungated weak mask). Components covering
//!    more than 45% of the frame are rejected as a pour/background leak
//!    (`TraceTooBroad`).
//! 5. **Skeleton** (`skeleton`): Zhang-Suen thinning on the component
//!    bounding box, then the 8-neighbour skeleton graph is walked from the
//!    pixel nearest the click in both directions, always choosing the
//!    unvisited neighbour most aligned with the recent travel direction. A
//!    junction start pixel uses the most opposed pair of neighbours. This
//!    keeps the path straight through T-junctions and pads.
//! 6. **Vectorize** (`vector`): the path is lightly smoothed, split with
//!    Ramer-Douglas-Peucker (epsilon `clamp(0.2 * width + 0.9, 1.8, 5.0)`
//!    reduced px), each straight run is fitted by total least squares (first
//!    on the skeleton points, then refined on the full-width mask pixels in
//!    the run's interior), consecutive fitted lines are intersected into crisp
//!    corner vertices (guarded by proximity to the RDP corner), and the two
//!    ends are extended along the first/last line to the mask boundary,
//!    because thinning insets bar ends by about half the trace width.
//!
//! # Errors
//!
//! * [`DetectError::EmptyImage`] - zero-sized image or `rgba` shorter than
//!   `width * height * 4`.
//! * [`DetectError::ClickOutside`] - non-finite or out-of-image click.
//! * [`DetectError::TooLittleContrast`] - the image has no meaningful colour
//!   variation around the click at all (flat/blank frame).
//! * [`DetectError::TraceNotFound`] - the image has structure but the click is
//!   not on a trace-like region (e.g. plain substrate), or the image is
//!   smaller than 8x8.
//! * [`DetectError::TraceTooShort`] - the component's centreline is shorter
//!   than ~6 reduced pixels or degenerate.
//! * [`DetectError::TraceTooBroad`] - the clicked region floods more than 45%
//!   of the frame (a copper pour or background leak, not a single trace).

mod color;
mod mask;
mod skeleton;
mod vector;

use color::{median_scalar, Lab};

/// A detected PCB trace as a straight-segment polyline in input-image pixel
/// coordinates.
#[derive(Clone, Debug, PartialEq)]
pub struct DetectedTrace {
    /// Ordered polyline in input-image pixel coordinates: `0..width` maps to
    /// the image edges, pixel `(x, y)` centre is at `(x + 0.5, y + 0.5)`.
    pub points: Vec<[f32; 2]>,
    /// Estimated trace width in input-image pixels.
    pub width_px: f32,
    /// Total polyline length in input-image pixels.
    pub length_px: f32,
}

/// Reason a trace could not be detected. [`DetectError::message`] gives a
/// short user-facing hint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DetectError {
    EmptyImage,
    ClickOutside,
    TooLittleContrast,
    TraceNotFound,
    TraceTooShort,
    TraceTooBroad,
}

impl DetectError {
    /// Short user-facing message, e.g. "Click on the centre of a copper trace".
    pub fn message(self) -> &'static str {
        match self {
            DetectError::EmptyImage => "The image is empty or unreadable",
            DetectError::ClickOutside => "Click inside the image on a copper trace",
            DetectError::TooLittleContrast => "That area has too little contrast to detect a trace",
            DetectError::TraceNotFound => "Click on the centre of a copper trace",
            DetectError::TraceTooShort => "That trace is too short to detect",
            DetectError::TraceTooBroad => "That area is too large to be a single trace",
        }
    }
}

/// Default maximum reduced-image dimension; larger images are downscaled.
pub const DEFAULT_MAX_DIM: u32 = 1600;

/// Minimum centreline length (reduced px) for a component to count as a trace.
const MIN_PATH_LEN: f32 = 6.0;

/// Minimum image dimension accepted by the detector.
const MIN_IMAGE_DIM: u32 = 8;

/// Detect the PCB trace under `click` in a tightly packed RGBA8 image.
///
/// `rgba` must hold at least `width * height * 4` bytes (row-major, top to
/// bottom). `click` is in input-image pixel coordinates (pixel centre at
/// `+0.5`). Images larger than [`DEFAULT_MAX_DIM`] on their longest side are
/// downscaled internally with an area filter and all outputs are mapped back
/// to `width` x `height` coordinates. Use [`detect_trace_with_max_dim`] to
/// override the limit (e.g. in tests or for a lower-latency live preview).
///
/// Returns a polyline of at least two distinct points with no consecutive
/// duplicates, `length_px` equal to the sum of its segment lengths, and
/// `width_px` the estimated trace thickness, both in input-image pixels.
/// Deterministic: identical inputs give identical outputs.
pub fn detect_trace(
    rgba: &[u8],
    width: u32,
    height: u32,
    click: [f32; 2],
) -> Result<DetectedTrace, DetectError> {
    detect_trace_with_max_dim(rgba, width, height, click, DEFAULT_MAX_DIM)
}

/// Like [`detect_trace`], with an explicit longest-side limit for the internal
/// working resolution. `max_dim == 0` is treated as `1`. Passing a value
/// `>= max(width, height)` disables downscaling.
pub fn detect_trace_with_max_dim(
    rgba: &[u8],
    width: u32,
    height: u32,
    click: [f32; 2],
    max_dim: u32,
) -> Result<DetectedTrace, DetectError> {
    if width == 0 || height == 0 {
        return Err(DetectError::EmptyImage);
    }
    let Some(need) = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
    else {
        return Err(DetectError::EmptyImage);
    };
    if rgba.len() < need {
        return Err(DetectError::EmptyImage);
    }
    if width < MIN_IMAGE_DIM || height < MIN_IMAGE_DIM {
        return Err(DetectError::TraceNotFound);
    }
    let (fw, fh) = (width as f32, height as f32);
    if !click[0].is_finite()
        || !click[1].is_finite()
        || click[0] < 0.0
        || click[1] < 0.0
        || click[0] >= fw
        || click[1] >= fh
    {
        return Err(DetectError::ClickOutside);
    }

    let (labs, rw, rh, sx, sy) = prepare_lab(rgba, width, height, max_dim.max(1));
    let (rwu, rhu) = (rw as usize, rh as usize);
    let click_r = [
        (click[0] / sx).clamp(0.0, rw as f32 - 1e-4),
        (click[1] / sy).clamp(0.0, rh as f32 - 1e-4),
    ];

    // Local colour model, mask classification and connected component.
    let model = mask::build_model(&labs, rwu, rhu, click_r)?;
    let (class, scores) = mask::classify(&labs, rwu, rhu, &model);
    let comp = mask::component(&class, rwu, rhu, click_r, &model)?;

    // Crop the component bounding box (+1 px) for thinning and path walking.
    let crop_x0 = comp.x0.saturating_sub(1);
    let crop_y0 = comp.y0.saturating_sub(1);
    let crop_x1 = (comp.x1 + 1).min(rw - 1);
    let crop_y1 = (comp.y1 + 1).min(rh - 1);
    let cw = (crop_x1 - crop_x0 + 1) as usize;
    let ch = (crop_y1 - crop_y0 + 1) as usize;
    let mut crop = vec![false; cw * ch];
    for y in comp.y0..=comp.y1 {
        for x in comp.x0..=comp.x1 {
            let val = comp.mask[(y * rw + x) as usize];
            if val {
                crop[((y - crop_y0) as usize) * cw + (x - crop_x0) as usize] = true;
            }
        }
    }

    // Euclidean distance transform (padded crop, edge-replicated so traces that
    // touch the image border are not measured as half width).
    let pad = 2usize;
    let pw = cw + 2 * pad;
    let ph = ch + 2 * pad;
    let mut fg = vec![false; pw * ph];
    for py in 0..ph {
        let gy = (crop_y0 as isize + py as isize - pad as isize).clamp(0, rh as isize - 1) as u32;
        for px in 0..pw {
            let gx =
                (crop_x0 as isize + px as isize - pad as isize).clamp(0, rw as isize - 1) as u32;
            fg[py * pw + px] = comp.mask[(gy * rw + gx) as usize];
        }
    }
    let dist_map = mask::distance_transform(&fg, pw, ph);

    // Thin and walk the centreline.
    let mut skel = crop;
    skeleton::thin(&mut skel, cw, ch);
    let click_crop = [click_r[0] - crop_x0 as f32, click_r[1] - crop_y0 as f32];
    let path = match skeleton::trace_centreline(&skel, cw, ch, click_crop, (crop_x0, crop_y0)) {
        Some(p) => p,
        None => return Err(DetectError::TraceTooShort),
    };
    if path.len() < 2 {
        return Err(DetectError::TraceTooShort);
    }
    let path_len: f32 = path
        .windows(2)
        .map(|w| {
            let dx = w[1][0] - w[0][0];
            let dy = w[1][1] - w[0][1];
            (dx * dx + dy * dy).sqrt()
        })
        .sum();
    if path_len < MIN_PATH_LEN {
        return Err(DetectError::TraceTooShort);
    }

    // Trace width: median distance-to-background along the centreline,
    // converted to full thickness. `2*d` covers both sides; the constant
    // offset compensates for pixel-centre sampling plus the anti-aliased mask
    // halo (the weak threshold includes ~0.6 px of blurred edge per side),
    // calibrated on synthetic bars from 3 to 40 px wide.
    let mut samples: Vec<f32> = Vec::with_capacity(path.len());
    for p in &path {
        // Crop pixel index of this path point (path points are pixel centres).
        let cx =
            ((p[0] - crop_x0 as f32 - 0.5).round() as isize).clamp(0, cw as isize - 1) as usize;
        let cy =
            ((p[1] - crop_y0 as f32 - 0.5).round() as isize).clamp(0, ch as isize - 1) as usize;
        samples.push(dist_map[(cy + pad) * pw + (cx + pad)]);
    }
    let median_dist = median_scalar(&mut samples);
    let width_red = (2.0 * median_dist - 1.5).max(1.0);

    // Straight-line vectorization in reduced coordinates.
    let pts_red = vector::vectorize(&path, &comp.mask, &comp.pixels, &scores, rw, rh, width_red);
    if pts_red.len() < 2 {
        return Err(DetectError::TraceTooShort);
    }

    // Map to input-image coordinates.
    let mut points: Vec<[f32; 2]> = Vec::with_capacity(pts_red.len());
    for p in &pts_red {
        let q = [(p[0] * sx).clamp(0.0, fw), (p[1] * sy).clamp(0.0, fh)];
        if q[0].is_finite() && q[1].is_finite() {
            let duplicate = points.last().is_some_and(|last: &[f32; 2]| {
                let dx = last[0] - q[0];
                let dy = last[1] - q[1];
                dx * dx + dy * dy < 1e-6
            });
            if !duplicate {
                points.push(q);
            }
        }
    }
    if points.len() < 2 {
        return Err(DetectError::TraceTooShort);
    }
    let length_px: f32 = points
        .windows(2)
        .map(|w| {
            let dx = w[1][0] - w[0][0];
            let dy = w[1][1] - w[0][1];
            (dx * dx + dy * dy).sqrt()
        })
        .sum();
    if !(length_px.is_finite() && length_px > 0.0) {
        return Err(DetectError::TraceTooShort);
    }
    let width_px = width_red * 0.5 * (sx + sy);
    Ok(DetectedTrace {
        points,
        width_px,
        length_px,
    })
}

/// Downscale (area filter when needed), blur and convert to Lab. Returns the
/// Lab image at reduced size plus the reduced dimensions and the x/y scale
/// factors mapping reduced pixels to input pixels (`input = reduced * scale`).
fn prepare_lab(
    rgba: &[u8],
    width: u32,
    height: u32,
    max_dim: u32,
) -> (Vec<Lab>, u32, u32, f32, f32) {
    let (rgb, rw, rh) = if width.max(height) <= max_dim {
        (rgba_to_rgb(rgba, width, height), width, height)
    } else {
        let scale = max_dim as f32 / width.max(height) as f32;
        let rw = ((width as f32 * scale).round() as u32).clamp(1, width);
        let rh = ((height as f32 * scale).round() as u32).clamp(1, height);
        (downscale_rgba(rgba, width, height, rw, rh), rw, rh)
    };
    let (w, h) = (rw as usize, rh as usize);
    let blurred = color::blur_rgb(&rgb, w, h);
    let labs: Vec<Lab> = blurred
        .iter()
        .map(|c| color::srgb_to_lab(c[0], c[1], c[2]))
        .collect();
    let sx = width as f32 / rw as f32;
    let sy = height as f32 / rh as f32;
    (labs, rw, rh, sx, sy)
}

fn rgba_to_rgb(rgba: &[u8], w: u32, h: u32) -> Vec<[f32; 3]> {
    let n = (w as usize) * (h as usize);
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let o = i * 4;
        out.push([rgba[o] as f32, rgba[o + 1] as f32, rgba[o + 2] as f32]);
    }
    out
}

/// Area-averaged (box filter) downscale of RGBA8 to `rw` x `rh`, averaging
/// RGB with exact source-pixel overlap weights.
fn downscale_rgba(rgba: &[u8], w: u32, h: u32, rw: u32, rh: u32) -> Vec<[f32; 3]> {
    let mut out = vec![[0.0f32; 3]; (rw * rh) as usize];
    let sx = w as f32 / rw as f32;
    let sy = h as f32 / rh as f32;
    for ry in 0..rh {
        let y0 = ry as f32 * sy;
        let y1 = ((ry + 1) as f32 * sy).min(h as f32);
        let iy0 = y0.floor() as u32;
        let iy1 = (y1.ceil() as u32).min(h);
        for rx in 0..rw {
            let x0 = rx as f32 * sx;
            let x1 = ((rx + 1) as f32 * sx).min(w as f32);
            let ix0 = x0.floor() as u32;
            let ix1 = (x1.ceil() as u32).min(w);
            let mut acc = [0.0f32; 3];
            let mut wsum = 0.0f32;
            for iy in iy0..iy1 {
                let wy = (y1.min((iy + 1) as f32) - y0.max(iy as f32)).max(0.0);
                if wy <= 0.0 {
                    continue;
                }
                for ix in ix0..ix1 {
                    let wx = (x1.min((ix + 1) as f32) - x0.max(ix as f32)).max(0.0);
                    let wgt = wx * wy;
                    if wgt <= 0.0 {
                        continue;
                    }
                    let o = ((iy * w + ix) * 4) as usize;
                    acc[0] += rgba[o] as f32 * wgt;
                    acc[1] += rgba[o + 1] as f32 * wgt;
                    acc[2] += rgba[o + 2] as f32 * wgt;
                    wsum += wgt;
                }
            }
            if wsum > 0.0 {
                out[(ry * rw + rx) as usize] = [acc[0] / wsum, acc[1] / wsum, acc[2] / wsum];
            }
        }
    }
    out
}
