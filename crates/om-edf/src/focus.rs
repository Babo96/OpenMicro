//! Per-frame focus (sharpness) maps.
//!
//! Pipeline per frame:
//!
//! 1. Luma plane using floating-point Rec.601 weights
//!    (`0.299 R + 0.587 G + 0.114 B`, range `0..=255`).
//! 2. Light 3x3 Gaussian pre-smoothing (`[1 2 1] / 4` separable, clamped edges)
//!    to suppress single-pixel sensor noise.
//! 3. Modified Laplacian (ML) response per pixel:
//!
//!    ```text
//!    ML(x, y) = |2 L(x, y) - L(x-1, y) - L(x+1, y)|
//!             + |2 L(x, y) - L(x, y-1) - L(x, y+1)|
//!    ```
//!
//!    with clamped (replicated) edges.
//! 4. Box integration of `ML` over a `(2r+1) x (2r+1)` window (`r =
//!    focus_window_radius`) using an integral image, divided by the window
//!    area so the map holds the *mean* ML response. Clamped edges are handled
//!    by replicating the border rows/columns across the missing window taps.
//!
//! The same formula and scale are used for every frame, so focus values are
//! directly comparable across frames. Flat regions produce `0`.

/// Rec.601 luma of one RGB triple in `0.0..=255.0`.
#[inline]
pub(crate) fn luma_f32(r: u8, g: u8, b: u8) -> f32 {
    0.299 * f32::from(r) + 0.587 * f32::from(g) + 0.114 * f32::from(b)
}

/// Compute the mean Modified-Laplacian focus map (`width * height` samples).
///
/// `rgba` must hold `width * height * 4` bytes.
pub(crate) fn focus_map(width: u32, height: u32, rgba: &[u8], radius: u32) -> Vec<f32> {
    let w = width as usize;
    let h = height as usize;
    let n = w * h;
    if n == 0 {
        return Vec::new();
    }

    // 1. Luma plane.
    let mut luma = vec![0f32; n];
    for (dst, px) in luma.iter_mut().zip(rgba.as_chunks::<4>().0) {
        *dst = luma_f32(px[0], px[1], px[2]);
    }

    // 2. Separable 3x3 Gaussian [1 2 1]/4 with clamped edges.
    let mut tmp = vec![0f32; n];
    for y in 0..h {
        let row = y * w;
        for x in 0..w {
            let xm = x.saturating_sub(1);
            let xp = (x + 1).min(w - 1);
            tmp[row + x] = 0.25 * luma[row + xm] + 0.5 * luma[row + x] + 0.25 * luma[row + xp];
        }
    }
    let mut smooth = vec![0f32; n];
    for y in 0..h {
        let ym = y.saturating_sub(1);
        let yp = (y + 1).min(h - 1);
        for x in 0..w {
            smooth[y * w + x] =
                0.25 * tmp[ym * w + x] + 0.5 * tmp[y * w + x] + 0.25 * tmp[yp * w + x];
        }
    }
    drop(tmp);
    drop(luma);

    // 3. Modified Laplacian.
    let mut ml = vec![0f32; n];
    for y in 0..h {
        let ym = y.saturating_sub(1);
        let yp = (y + 1).min(h - 1);
        for x in 0..w {
            let xm = x.saturating_sub(1);
            let xp = (x + 1).min(w - 1);
            let c = smooth[y * w + x];
            let lap_x = (2.0 * c - smooth[y * w + xm] - smooth[y * w + xp]).abs();
            let lap_y = (2.0 * c - smooth[ym * w + x] - smooth[yp * w + x]).abs();
            ml[y * w + x] = lap_x + lap_y;
        }
    }
    drop(smooth);

    // 4. Box integration with an f64 integral image.
    let iw = w + 1;
    let mut integral = vec![0f64; iw * (h + 1)];
    for y in 0..h {
        let mut row_sum = 0f64;
        let src = y * w;
        let prev = y * iw;
        let cur = (y + 1) * iw;
        for x in 0..w {
            row_sum += f64::from(ml[src + x]);
            integral[cur + x + 1] = integral[prev + x + 1] + row_sum;
        }
    }

    // Inclusive rectangle sum; callers pass `x0 <= x1` and `y0 <= y1`.
    // `integral[r * iw + c]` holds the sum of rows `0..r` and columns `0..c`.
    let rect = |x0: usize, y0: usize, x1: usize, y1: usize| -> f64 {
        let top = y0 * iw;
        let bottom = (y1 + 1) * iw;
        (integral[bottom + x1 + 1] - integral[bottom + x0])
            - (integral[top + x1 + 1] - integral[top + x0])
    };

    let r = i64::from(radius);
    let window = 2.0 * f64::from(radius) + 1.0;
    let norm = window * window;
    let mut out = vec![0f32; n];
    for y in 0..h {
        let y_lo_w = y as i64 - r;
        let y_hi_w = y as i64 + r;
        let lo_y = y_lo_w.max(0) as usize;
        let hi_y = (y_hi_w.min(h as i64 - 1)) as usize;
        let top_missing = (lo_y as i64 - y_lo_w) as f64;
        let bot_missing = (y_hi_w - hi_y as i64) as f64;
        let top_row = 0usize; // index base of row 0
        let bot_row = (h - 1) * w;
        for x in 0..w {
            let x_lo_w = x as i64 - r;
            let x_hi_w = x as i64 + r;
            let lo_x = x_lo_w.max(0) as usize;
            let hi_x = (x_hi_w.min(w as i64 - 1)) as usize;
            let left_missing = (lo_x as i64 - x_lo_w) as f64;
            let right_missing = (x_hi_w - hi_x as i64) as f64;

            let mut sum = rect(lo_x, lo_y, hi_x, hi_y);
            if left_missing > 0.0 {
                sum += left_missing * rect(0, lo_y, 0, hi_y);
            }
            if right_missing > 0.0 {
                sum += right_missing * rect(w - 1, lo_y, w - 1, hi_y);
            }
            if top_missing > 0.0 {
                sum += top_missing * rect(lo_x, 0, hi_x, 0);
            }
            if bot_missing > 0.0 {
                sum += bot_missing * rect(lo_x, h - 1, hi_x, h - 1);
            }
            // Corner replicas (clamped in both axes at once).
            if left_missing > 0.0 && top_missing > 0.0 {
                sum += left_missing * top_missing * f64::from(ml[top_row]);
            }
            if left_missing > 0.0 && bot_missing > 0.0 {
                sum += left_missing * bot_missing * f64::from(ml[bot_row]);
            }
            if right_missing > 0.0 && top_missing > 0.0 {
                sum += right_missing * top_missing * f64::from(ml[w - 1]);
            }
            if right_missing > 0.0 && bot_missing > 0.0 {
                sum += right_missing * bot_missing * f64::from(ml[bot_row + w - 1]);
            }
            out[y * w + x] = (sum / norm) as f32;
        }
    }
    out
}

/// Tenengrad focus score on luma, matching `om_image::focus_score_rgba`:
///
/// ```text
/// score = mean(Gx^2 + Gy^2) / (4 * 255)^2
/// ```
///
/// over the interior pixels (1-pixel border excluded), with Sobel kernels on
/// the BT.601 integer luma `(77 R + 150 G + 29 B) >> 8`. `0.0` for images
/// smaller than 3x3 or flat images; larger is sharper.
pub(crate) fn tenengrad(width: u32, height: u32, rgba: &[u8]) -> f32 {
    let w = width as usize;
    let h = height as usize;
    if w < 3 || h < 3 || rgba.len() < w * h * 4 {
        return 0.0;
    }
    let mut luma = vec![0u8; w * h];
    for (dst, px) in luma.iter_mut().zip(rgba.as_chunks::<4>().0) {
        *dst = ((77 * u32::from(px[0]) + 150 * u32::from(px[1]) + 29 * u32::from(px[2])) >> 8)
            .min(255) as u8;
    }
    let at = |x: usize, y: usize| f64::from(luma[y * w + x]);
    let mut sum = 0.0f64;
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let gx = (at(x + 1, y - 1) + 2.0 * at(x + 1, y) + at(x + 1, y + 1))
                - (at(x - 1, y - 1) + 2.0 * at(x - 1, y) + at(x - 1, y + 1));
            let gy = (at(x - 1, y + 1) + 2.0 * at(x, y + 1) + at(x + 1, y + 1))
                - (at(x - 1, y - 1) + 2.0 * at(x, y - 1) + at(x + 1, y - 1));
            sum += gx * gx + gy * gy;
        }
    }
    let n = ((w - 2) * (h - 2)) as f64;
    let norm = (4.0 * 255.0) * (4.0 * 255.0);
    (sum / n / norm) as f32
}
