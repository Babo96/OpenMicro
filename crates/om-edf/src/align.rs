//! Translation alignment of focus-bracket frames.
//!
//! Each frame `i > 0` is registered against frame 0 with FFT phase correlation
//! (`om_stitch::phase_correlation_shift`). The estimator returns the shift of
//! the frame's *content* relative to the reference: content at `frame(x, y)`
//! corresponds to `reference(x - shift_x, y - shift_y)`. To register the frame
//! onto the reference we therefore translate its content by
//!
//! ```text
//! dx = -shift_x,   dy = -shift_y
//! ```
//!
//! so that `aligned(x, y) = frame(x - dx, y - dy)`. `AlignmentInfo::dx/dy`
//! store exactly this correction, in full-resolution pixels.
//!
//! `phase_correlation_shift` downscales images so the long side is at most
//! 1000 px. For larger frames the primary estimate is taken from a centred
//! 1000 px crop of both frames (no downscale, so full-resolution sub-pixel
//! precision); the full-frame estimate is used as a fallback. Frames smaller
//! than [`MIN_ALIGN_DIM`] skip alignment. Any failed, low-confidence (`ncc <
//! min_align_ncc`) or excessive (`|dx|`/`|dy| > max_align_shift_px`) estimate
//! leaves the frame unwarped (`aligned = false`, `dx = dy = 0`).
//!
//! **Low-pass before phase correlation.** A focus bracket has complementary
//! sharpness: fine grain/sensor noise is crisp in one frame's focal band and
//! blurred in the others. The whitened phase spectrum would otherwise be
//! dominated by those mismatched (or pure-noise) high frequencies. Both frames
//! are therefore reduced to their luma plane and lightly box-blurred
//! (`ALIGN_PREBLUR_RADIUS`) before `phase_correlation_shift`; the shared
//! mid/low-frequency scene structure then dominates and yields the right
//! peak. The resulting correction is still applied to the untouched,
//! full-bandwidth frame.
//!
//! **Verification.** Every surviving candidate is additionally checked with a
//! full-frame zero-mean NCC on the original luma: the corrected frame must
//! correlate at least as well with frame 0 as the unshifted frame (with a
//! small tolerance for sub-pixel corrections). This rejects spurious peaks
//! when the frames have too little shared structure for a trustworthy estimate
//! (e.g. completely independent noise, or non-overlapping sharp regions).

use om_stitch::{phase_correlation_shift, RgbaImage as StitchImage};

use crate::blend::{box_blur_x, box_blur_y};
use crate::{AlignmentInfo, EdfConfig, RgbaImage, MIN_ALIGN_DIM};

/// Long-side limit of the working images used by `phase_correlation_shift`.
const PHASE_WORK_MAX_DIM: u32 = 1000;

/// Box-blur radius applied to the luma images before phase correlation so
/// per-frame sharpness differences in fine grain do not dominate the whitened
/// cross-power spectrum.
const ALIGN_PREBLUR_RADIUS: u32 = 3;

/// Compute alignment information for every frame (frame 0 is always the
/// identity reference: `dx = dy = 0`, `aligned = true`, `ncc = 1`).
pub(crate) fn align_frames(frames: &[RgbaImage], cfg: &EdfConfig) -> Vec<AlignmentInfo> {
    let n = frames.len();
    let (w, h) = (frames[0].width, frames[0].height);
    let identity = AlignmentInfo {
        frame: 0,
        dx: 0.0,
        dy: 0.0,
        aligned: true,
        ncc: 1.0,
    };
    let unaligned = |i: usize| AlignmentInfo {
        frame: i,
        dx: 0.0,
        dy: 0.0,
        aligned: false,
        ncc: 0.0,
    };

    let mut out = Vec::with_capacity(n);
    out.push(identity);

    let alignable = cfg.align && w >= MIN_ALIGN_DIM && h >= MIN_ALIGN_DIM;
    if !alignable {
        out.extend((1..n).map(unaligned));
        return out;
    }

    let reference_work = preblur_frame(&frames[0], ALIGN_PREBLUR_RADIUS);
    let reference = match StitchImage::new(w, h, reference_work.rgba.clone()) {
        Ok(img) => img,
        Err(_) => {
            out.extend((1..n).map(unaligned));
            return out;
        }
    };

    // Frames longer than the phase-correlation working limit are registered on
    // a centred, non-downscaled crop for full-resolution precision.
    let downscaled = w > PHASE_WORK_MAX_DIM || h > PHASE_WORK_MAX_DIM;
    let crop_w = w.min(PHASE_WORK_MAX_DIM);
    let crop_h = h.min(PHASE_WORK_MAX_DIM);
    let crop_ref = if downscaled {
        crop_to_stitch(&reference_work, crop_w, crop_h)
    } else {
        None
    };

    let reference_pixels = &frames[0];
    for (i, frame) in frames.iter().enumerate().skip(1) {
        let mut ncc = 0.0f32;
        let mut chosen: Option<(f64, f64, f32)> = None;
        let consider = |cand: (f64, f64, f32), ncc_slot: &mut f32| -> bool {
            *ncc_slot = cand.2;
            acceptable(&cand, cfg) && verify(&cand, reference_pixels, frame)
        };
        let frame_work = preblur_frame(frame, ALIGN_PREBLUR_RADIUS);

        if downscaled {
            if let (Some(crop_ref), Some(crop_frame)) = (
                crop_ref.as_ref(),
                crop_to_stitch(&frame_work, crop_w, crop_h),
            ) {
                if let Some(cand) = estimate(crop_ref, &crop_frame) {
                    if consider(cand, &mut ncc) {
                        chosen = Some(cand);
                    }
                }
            }
        }

        if chosen.is_none() {
            if let Ok(frame_img) = StitchImage::new(w, h, frame_work.rgba) {
                if let Some(cand) = estimate(&reference, &frame_img) {
                    if consider(cand, &mut ncc) {
                        chosen = Some(cand);
                    }
                }
            }
        }

        out.push(match chosen {
            Some((dx, dy, ncc)) => AlignmentInfo {
                frame: i,
                dx,
                dy,
                aligned: true,
                ncc,
            },
            None => AlignmentInfo {
                frame: i,
                dx: 0.0,
                dy: 0.0,
                aligned: false,
                ncc,
            },
        });
    }
    out
}

/// Low-pass copy of `frame` for the phase-correlation stage: luma plane, one
/// separable box-blur pass of `radius` (clamped edges), written back as gray
/// RGBA.
fn preblur_frame(frame: &RgbaImage, radius: u32) -> RgbaImage {
    let w = frame.width as usize;
    let h = frame.height as usize;
    let n = w * h;
    let mut luma = vec![0f32; n];
    for (dst, px) in luma.iter_mut().zip(frame.rgba.as_chunks::<4>().0) {
        *dst = crate::focus::luma_f32(px[0], px[1], px[2]);
    }
    let r = radius.min(w.max(h) as u32) as usize;
    if r > 0 {
        let mut tmp = vec![0f32; n];
        box_blur_x(&luma, &mut tmp, w, h, r);
        box_blur_y(&tmp, &mut luma, w, h, r);
    }
    let mut rgba = vec![255u8; n * 4];
    for (px, &v) in rgba.as_chunks_mut::<4>().0.iter_mut().zip(luma.iter()) {
        let g = v.round().clamp(0.0, 255.0) as u8;
        px[0] = g;
        px[1] = g;
        px[2] = g;
    }
    RgbaImage {
        width: frame.width,
        height: frame.height,
        rgba,
    }
}

/// Estimate the *correction* `(dx, dy, ncc)` of `frame` relative to `reference`.
fn estimate(reference: &StitchImage, frame: &StitchImage) -> Option<(f64, f64, f32)> {
    let est = phase_correlation_shift(reference, frame).ok()?;
    // PhaseEstimate: content at frame(x, y) == reference(x - shift_x, y - shift_y).
    // Aligning the frame onto the reference applies the opposite translation.
    Some((-est.shift_x, -est.shift_y, est.ncc))
}

fn acceptable(cand: &(f64, f64, f32), cfg: &EdfConfig) -> bool {
    let (dx, dy, ncc) = *cand;
    dx.is_finite()
        && dy.is_finite()
        && ncc.is_finite()
        && dx.abs() <= cfg.max_align_shift_px
        && dy.abs() <= cfg.max_align_shift_px
        && ncc >= cfg.min_align_ncc
}

/// Verify a candidate correction with full-frame luma NCC: the corrected frame
/// must match frame 0 at least as well as the untouched frame (tiny tolerance
/// for sub-pixel resampling losses).
fn verify(cand: &(f64, f64, f32), reference: &RgbaImage, frame: &RgbaImage) -> bool {
    let (dx, dy, _) = *cand;
    let zero = luma_ncc(reference, frame, 0.0, 0.0);
    let corrected = luma_ncc(reference, frame, dx, dy);
    let margin = if dx.hypot(dy) < 1.0 { -0.02 } else { 0.01 };
    corrected + 1e-9 >= zero + margin
}

/// Rec.601 luma of `rgba` at sub-pixel `(x, y)` with clamped bilinear sampling.
fn luma_at(rgba: &[u8], w: usize, h: usize, x: f64, y: f64) -> f64 {
    let x0f = x.floor();
    let y0f = y.floor();
    let fx = x - x0f;
    let fy = y - y0f;
    let clamp = |v: i64, n: usize| v.clamp(0, n as i64 - 1) as usize;
    let x0 = clamp(x0f as i64, w);
    let x1 = clamp(x0f as i64 + 1, w);
    let y0 = clamp(y0f as i64, h);
    let y1 = clamp(y0f as i64 + 1, h);
    let l = |xx: usize, yy: usize| -> f64 {
        let i = (yy * w + xx) * 4;
        0.299 * f64::from(rgba[i]) + 0.587 * f64::from(rgba[i + 1]) + 0.114 * f64::from(rgba[i + 2])
    };
    (1.0 - fx) * (1.0 - fy) * l(x0, y0)
        + fx * (1.0 - fy) * l(x1, y0)
        + (1.0 - fx) * fy * l(x0, y1)
        + fx * fy * l(x1, y1)
}

/// Zero-mean normalized cross-correlation on luma between `reference(x, y)`
/// and `frame(x - dx, y - dy)` over a strided full-frame sample grid (at most
/// ~200k samples, so the cost is a few milliseconds even for 1080p frames).
fn luma_ncc(reference: &RgbaImage, frame: &RgbaImage, dx: f64, dy: f64) -> f64 {
    let w = reference.width as usize;
    let h = reference.height as usize;
    if w == 0 || h == 0 || frame.width as usize != w || frame.height as usize != h {
        return 0.0;
    }
    let total = w * h;
    let step = ((total as f64 / 200_000.0).sqrt().ceil() as usize).max(1);
    let (mut sa, mut sb, mut saa, mut sbb, mut sab, mut cnt) =
        (0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0f64, 0u64);
    let mut y = 0;
    while y < h {
        let mut x = 0;
        while x < w {
            let va = luma_at(&reference.rgba, w, h, x as f64, y as f64);
            let vb = luma_at(&frame.rgba, w, h, x as f64 - dx, y as f64 - dy);
            sa += va;
            sb += vb;
            saa += va * va;
            sbb += vb * vb;
            sab += va * vb;
            cnt += 1;
            x += step;
        }
        y += step;
    }
    if cnt < 16 {
        return 0.0;
    }
    let n = cnt as f64;
    let cov = n * sab - sa * sb;
    let den = ((n * saa - sa * sa).max(0.0) * (n * sbb - sb * sb).max(0.0)).sqrt();
    if den > 1e-12 {
        cov / den
    } else {
        0.0
    }
}

/// Copy a centred `crop_w x crop_h` window out of `frame` into an
/// `om_stitch::RgbaImage`.
fn crop_to_stitch(frame: &RgbaImage, crop_w: u32, crop_h: u32) -> Option<StitchImage> {
    let w = frame.width as usize;
    let h = frame.height as usize;
    let cw = crop_w as usize;
    let ch = crop_h as usize;
    if cw == 0 || ch == 0 || cw > w || ch > h {
        return None;
    }
    let x0 = (w - cw) / 2;
    let y0 = (h - ch) / 2;
    let mut buf = Vec::with_capacity(cw * ch * 4);
    for y in y0..y0 + ch {
        let start = (y * w + x0) * 4;
        buf.extend_from_slice(&frame.rgba[start..start + cw * 4]);
    }
    StitchImage::new(crop_w, crop_h, buf).ok()
}

/// Warp `frame` by the correction `(dx, dy)` with clamped bilinear sampling:
/// `out(x, y) = frame(x - dx, y - dy)`, written as tightly packed RGBA into
/// `out` (resized to `width * height * 4`). Border samples replicate the edge.
pub(crate) fn warp_into(frame: &RgbaImage, dx: f64, dy: f64, out: &mut Vec<u8>) {
    let w = frame.width as usize;
    let h = frame.height as usize;
    let n = w * h;
    out.clear();
    out.resize(n * 4, 0);
    if n == 0 {
        return;
    }
    let src = &frame.rgba;
    let clamp = |v: i64, len: usize| -> usize { v.clamp(0, len as i64 - 1) as usize };

    for y in 0..h {
        let sy = y as f64 - dy;
        let y0f = sy.floor();
        let fy = (sy - y0f) as f32;
        let fy0 = 1.0 - fy;
        let y0 = clamp(y0f as i64, h);
        let y1 = clamp(y0f as i64 + 1, h);
        let row0 = &src[y0 * w * 4..(y0 + 1) * w * 4];
        let row1 = &src[y1 * w * 4..(y1 + 1) * w * 4];
        let dst_row = &mut out[y * w * 4..(y + 1) * w * 4];
        for x in 0..w {
            let sx = x as f64 - dx;
            let x0f = sx.floor();
            let fx = (sx - x0f) as f32;
            let fx0 = 1.0 - fx;
            let x0 = clamp(x0f as i64, w) * 4;
            let x1 = clamp(x0f as i64 + 1, w) * 4;
            let w00 = fx0 * fy0;
            let w10 = fx * fy0;
            let w01 = fx0 * fy;
            let w11 = fx * fy;
            let d = &mut dst_row[x * 4..x * 4 + 4];
            for (c, slot) in d.iter_mut().enumerate() {
                let v = w00 * f32::from(row0[x0 + c])
                    + w10 * f32::from(row0[x1 + c])
                    + w01 * f32::from(row1[x0 + c])
                    + w11 * f32::from(row1[x1 + c]);
                *slot = v.round().clamp(0.0, 255.0) as u8;
            }
        }
    }
}
