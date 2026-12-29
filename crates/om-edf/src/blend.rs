//! Focus-map winner selection and RGBA compositing.

use crate::align::warp_into;
use crate::{AlignmentInfo, BlendMode, EdfConfig, RgbaImage};

/// Below this peak focus the region is treated as flat and frame 0 is used.
const FLAT_EPS: f32 = 1e-4;
/// Adaptive temperature for soft weights: `max(FRACTION * F_max, FLOOR)`.
const WEIGHT_TEMP_FRACTION: f32 = 0.15;
const WEIGHT_TEMP_FLOOR: f32 = 0.5;

/// Per-pixel result of blending: composite image, depth map, winner indices.
pub(crate) struct Composite {
    pub image: RgbaImage,
    pub depth_map: RgbaImage,
    pub frame_index_map: Vec<u8>,
}

/// Composite `frames` using their focus maps.
///
/// `alignment` must have one entry per frame; frames with `aligned == true` and
/// a non-zero `(dx, dy)` are warped onto frame 0 before blending.
pub(crate) fn composite(
    frames: &[RgbaImage],
    alignment: &[AlignmentInfo],
    focus_maps: &[Vec<f32>],
    cfg: &EdfConfig,
) -> Composite {
    let n = frames.len();
    let width = frames[0].width;
    let height = frames[0].height;
    let w = width as usize;
    let h = height as usize;
    let n_px = w * h;

    // Per-pixel peak focus and winning frame (argmax; ties keep the lower index).
    let mut peak = vec![f32::NEG_INFINITY; n_px];
    let mut winner = vec![0u8; n_px];
    for (fi, fm) in focus_maps.iter().enumerate() {
        let fi8 = fi as u8;
        for p in 0..n_px {
            let v = fm[p];
            if v > peak[p] {
                peak[p] = v;
                winner[p] = fi8;
            }
        }
    }
    // Guard against non-finite focus values (cannot happen for validated input,
    // but keeps every downstream stage finite).
    for p in 0..n_px {
        if !peak[p].is_finite() {
            peak[p] = 0.0;
            winner[p] = 0;
        }
    }

    // Radii beyond the image size are meaningless; clamping keeps the box
    // filters well-conditioned and O(N).
    let radius = cfg.blend_smooth_radius.min(w.max(h) as u32) as usize;

    let mut acc = vec![0f32; n_px * 4];
    let mut wsum = vec![0f32; n_px];
    let mut weights = vec![0f32; n_px];
    let mut tmp = vec![0f32; n_px];
    let mut warp_buf: Vec<u8> = Vec::new();

    for (fi, frame) in frames.iter().enumerate() {
        // 1. Raw per-pixel weight of this frame.
        match cfg.blend {
            BlendMode::Sharpest => {
                for p in 0..n_px {
                    weights[p] = if winner[p] as usize == fi { 1.0 } else { 0.0 };
                }
            }
            BlendMode::Smooth => {
                let fm = &focus_maps[fi];
                for p in 0..n_px {
                    let peak_p = peak[p];
                    weights[p] = if peak_p <= FLAT_EPS {
                        // Flat region: frame 0 owns it; no averaging of noise.
                        if fi == 0 {
                            1.0
                        } else {
                            0.0
                        }
                    } else {
                        let temp = (WEIGHT_TEMP_FRACTION * peak_p).max(WEIGHT_TEMP_FLOOR);
                        ((fm[p] - peak_p) / temp).exp()
                    };
                }
            }
        }

        // 2. Two separable box-blur passes (triangular kernel) to feather the
        //    weights spatially and suppress pixel-level focus-measure noise.
        if radius > 0 {
            box_blur_x(&weights, &mut tmp, w, h, radius);
            box_blur_y(&tmp, &mut weights, w, h, radius);
            box_blur_x(&weights, &mut tmp, w, h, radius);
            box_blur_y(&tmp, &mut weights, w, h, radius);
        }

        // 3. Accumulate weighted RGBA.
        let info = &alignment[fi];
        let needs_warp = info.aligned && fi > 0 && (info.dx != 0.0 || info.dy != 0.0);
        let pixels: &[u8] = if needs_warp {
            warp_into(frame, info.dx, info.dy, &mut warp_buf);
            &warp_buf
        } else {
            &frame.rgba
        };
        for (p, px) in pixels.as_chunks::<4>().0.iter().enumerate() {
            let wt = weights[p];
            if wt.is_nan() || wt <= 0.0 {
                continue;
            }
            wsum[p] += wt;
            let base = p * 4;
            acc[base] += wt * f32::from(px[0]);
            acc[base + 1] += wt * f32::from(px[1]);
            acc[base + 2] += wt * f32::from(px[2]);
            acc[base + 3] += wt * f32::from(px[3]);
        }
    }

    // 4. Normalize. Dead pixels fall back to frame 0 so no holes can appear.
    let mut rgba = vec![0u8; n_px * 4];
    for (p, &s) in wsum.iter().enumerate() {
        let base = p * 4;
        if s > 1e-8 && s.is_finite() {
            for c in 0..4 {
                let v = acc[base + c] / s;
                rgba[base + c] = if v.is_finite() {
                    v.round().clamp(0.0, 255.0) as u8
                } else {
                    frames[0].rgba[base + c]
                };
            }
        } else {
            rgba[base..base + 4].copy_from_slice(&frames[0].rgba[base..base + 4]);
        }
    }

    // 5. Depth map: winning frame index scaled to 0..=255 (0 for a single frame).
    let mut depth = vec![0u8; n_px * 4];
    let denom = n.saturating_sub(1) as u32;
    for (p, &win) in winner.iter().enumerate() {
        let gray = (u32::from(win) * 255 + denom / 2)
            .checked_div(denom)
            .unwrap_or(0)
            .min(255) as u8;
        let base = p * 4;
        depth[base] = gray;
        depth[base + 1] = gray;
        depth[base + 2] = gray;
        depth[base + 3] = 255;
    }

    Composite {
        image: RgbaImage {
            width,
            height,
            rgba,
        },
        depth_map: RgbaImage {
            width,
            height,
            rgba: depth,
        },
        frame_index_map: winner,
    }
}

/// Horizontal box filter with clamped (replicated) edges.
pub(crate) fn box_blur_x(src: &[f32], dst: &mut [f32], w: usize, h: usize, r: usize) {
    if w == 0 || h == 0 {
        return;
    }
    let inv = 1.0 / (2.0 * r as f64 + 1.0);
    let mut prefix = vec![0f64; w + 1];
    for y in 0..h {
        let row = &src[y * w..(y + 1) * w];
        prefix[0] = 0.0;
        for (i, &v) in row.iter().enumerate() {
            prefix[i + 1] = prefix[i] + f64::from(v);
        }
        let first = f64::from(row[0]);
        let last = f64::from(row[w - 1]);
        let out = &mut dst[y * w..(y + 1) * w];
        for (x, slot) in out.iter_mut().enumerate() {
            let lo = x.saturating_sub(r);
            let hi = x.saturating_add(r).min(w - 1);
            let mut sum = prefix[hi + 1] - prefix[lo];
            let left_missing = (r - (x - lo)) as f64;
            let right_missing = (r - (hi - x)) as f64;
            sum += left_missing * first + right_missing * last;
            *slot = (sum * inv) as f32;
        }
    }
}

/// Vertical box filter with clamped (replicated) edges, sliding row sums so
/// memory access stays sequential.
pub(crate) fn box_blur_y(src: &[f32], dst: &mut [f32], w: usize, h: usize, r: usize) {
    if w == 0 || h == 0 {
        return;
    }
    let inv = 1.0 / (2.0 * r as f64 + 1.0);
    let mut sums = vec![0f64; w];
    let add_row = |sums: &mut [f64], y: usize, sign: f64| {
        let row = &src[y * w..(y + 1) * w];
        for (s, v) in sums.iter_mut().zip(row) {
            *s += sign * f64::from(*v);
        }
    };

    // Window at y = 0 covers y' in [-r, r]: rows -r..-1 clamp to row 0, rows
    // 0..=r clamp to min(y', h - 1).
    add_row(&mut sums, 0, r as f64);
    for k in 0..=r {
        add_row(&mut sums, k.min(h - 1), 1.0);
    }
    for y in 0..h {
        if y > 0 {
            add_row(&mut sums, y.saturating_sub(1 + r).min(h - 1), -1.0);
            add_row(&mut sums, (y + r).min(h - 1), 1.0);
        }
        let out = &mut dst[y * w..(y + 1) * w];
        for x in 0..w {
            out[x] = (sums[x] * inv) as f32;
        }
    }
}
