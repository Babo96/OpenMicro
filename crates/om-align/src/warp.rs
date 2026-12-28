//! Resampling and overlay compositing.

use crate::image::RgbaImage;
use crate::transform::MirrorTransform;

/// Resample `back` into a front-sized canvas through `transform`.
///
/// `transform` maps **back** pixel coordinates to output (front) pixel
/// coordinates; each output pixel is sampled through the inverse map with
/// bilinear interpolation. Pixels that do not land on the back image are
/// transparent `(0, 0, 0, 0)`; pixels fully inside an opaque back region get
/// alpha 255; silhouette pixels are anti-aliased through fractional alpha.
/// Colour channels are coverage-weighted so edges do not darken.
///
/// Returns an all-transparent image if `out_width`/`out_height` is zero or the
/// transform is singular.
pub fn warp_image(
    back: &RgbaImage,
    transform: &MirrorTransform,
    out_width: u32,
    out_height: u32,
) -> RgbaImage {
    let empty = || RgbaImage {
        width: out_width,
        height: out_height,
        rgba: Vec::new(),
    };
    if out_width == 0 || out_height == 0 || back.validate().is_err() {
        return empty();
    }
    let ow = out_width as usize;
    let oh = out_height as usize;
    let mut out = vec![0u8; ow * oh * 4];
    let inv = match transform.invert() {
        Ok(t) => t,
        Err(_) => return empty(),
    };
    let m = &inv.matrix;
    let bw = back.width as i64;
    let bh = back.height as i64;
    let (m00, m01, m02) = (m[0][0], m[0][1], m[0][2]);
    let (m10, m11, m12) = (m[1][0], m[1][1], m[1][2]);

    for oy in 0..oh {
        let fy = oy as f64 + 0.5;
        let mut row_base = oy * ow * 4;
        for ox in 0..ow {
            let fx = ox as f64 + 0.5;
            // Continuous back coordinates -> pixel-index coordinates.
            let bx = m00 * fx + m01 * fy + m02 - 0.5;
            let by = m10 * fx + m11 * fy + m12 - 0.5;
            let x0 = bx.floor();
            let y0 = by.floor();
            if !x0.is_finite() || !y0.is_finite() {
                row_base += 4;
                continue;
            }
            if x0 < -1.0 || y0 < -1.0 || x0 >= bw as f64 || y0 >= bh as f64 {
                row_base += 4;
                continue;
            }
            let wx = bx - x0;
            let wy = by - y0;
            let xi = x0 as i64;
            let yi = y0 as i64;
            let samples = [
                (xi, yi, (1.0 - wx) * (1.0 - wy)),
                (xi + 1, yi, wx * (1.0 - wy)),
                (xi, yi + 1, (1.0 - wx) * wy),
                (xi + 1, yi + 1, wx * wy),
            ];
            let mut a_sum = 0.0f64;
            let mut col = [0.0f64; 3];
            for &(sx, sy, w) in &samples {
                if w <= 0.0 || sx < 0 || sy < 0 || sx >= bw || sy >= bh {
                    continue;
                }
                let i = (sy as usize * bw as usize + sx as usize) * 4;
                let an = back.rgba[i + 3] as f64 / 255.0;
                let ww = w * an;
                if ww <= 0.0 {
                    continue;
                }
                a_sum += ww;
                col[0] += ww * back.rgba[i] as f64;
                col[1] += ww * back.rgba[i + 1] as f64;
                col[2] += ww * back.rgba[i + 2] as f64;
            }
            if a_sum > 1e-6 {
                let a = (a_sum * 255.0).round().clamp(0.0, 255.0) as u8;
                for c in 0..3 {
                    out[row_base + c] = (col[c] / a_sum).round().clamp(0.0, 255.0) as u8;
                }
                out[row_base + 3] = a;
            }
            row_base += 4;
        }
    }
    RgbaImage {
        width: out_width,
        height: out_height,
        rgba: out,
    }
}

/// Alpha-composite `front` with the aligned back image for preview / export.
///
/// Both images share the front frame; `back_aligned` is typically the output
/// of [`warp_image`]. `back_opacity` in `0..=1` scales the back contribution.
/// If `tint_back` is `Some(rgb)`, the back's luminance modulates that colour
/// (X-ray look, e.g. cyan `[0, 220, 255]`); otherwise the back's own colours
/// are used. The result is opaque where the front is opaque.
///
/// Output has the front's dimensions. If `back_aligned` is smaller, only the
/// overlapping region contributes.
pub fn overlay(
    front: &RgbaImage,
    back_aligned: &RgbaImage,
    back_opacity: f32,
    tint_back: Option<[u8; 3]>,
) -> RgbaImage {
    let opacity = if back_opacity.is_finite() {
        (back_opacity as f64).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let (w, h) = (front.width as usize, front.height as usize);
    let mut out = vec![0u8; w * h * 4];
    if front.validate().is_err() {
        return RgbaImage {
            width: front.width,
            height: front.height,
            rgba: out,
        };
    }
    let bw = back_aligned.width as usize;
    let bh = back_aligned.height as usize;
    let back_ok = back_aligned.validate().is_ok();
    for y in 0..h {
        for x in 0..w {
            let fi = (y * w + x) * 4;
            let fr = front.rgba[fi] as f64 / 255.0;
            let fg = front.rgba[fi + 1] as f64 / 255.0;
            let fb = front.rgba[fi + 2] as f64 / 255.0;
            let fa = front.rgba[fi + 3] as f64 / 255.0;

            let (mut br, mut bg, mut bb, mut ba) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
            if back_ok && x < bw && y < bh {
                let bi = (y * bw + x) * 4;
                let px = &back_aligned.rgba[bi..bi + 4];
                ba = px[3] as f64 / 255.0;
                if let Some(t) = tint_back {
                    let l = (0.299 * px[0] as f64 + 0.587 * px[1] as f64 + 0.114 * px[2] as f64)
                        / 255.0;
                    br = t[0] as f64 / 255.0 * l;
                    bg = t[1] as f64 / 255.0 * l;
                    bb = t[2] as f64 / 255.0 * l;
                } else {
                    br = px[0] as f64 / 255.0;
                    bg = px[1] as f64 / 255.0;
                    bb = px[2] as f64 / 255.0;
                }
            }
            let b_alpha = ba * opacity;
            let out_a = fa + b_alpha * (1.0 - fa);
            if out_a <= 1e-9 {
                continue;
            }
            // Back is composited *over* the front within the shared frame.
            let wr = fa * (1.0 - b_alpha) / out_a;
            let wb = b_alpha / out_a;
            out[fi] = ((fr * wr + br * wb).clamp(0.0, 1.0) * 255.0).round() as u8;
            out[fi + 1] = ((fg * wr + bg * wb).clamp(0.0, 1.0) * 255.0).round() as u8;
            out[fi + 2] = ((fb * wr + bb * wb).clamp(0.0, 1.0) * 255.0).round() as u8;
            out[fi + 3] = (out_a.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }
    RgbaImage {
        width: front.width,
        height: front.height,
        rgba: out,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transform::MirrorTransform;

    #[test]
    fn warp_translation_and_transparency() {
        let mut back = RgbaImage::new(20, 10).unwrap();
        for y in 2..8 {
            for x in 4..12 {
                back.set(x, y, [10, 200, 30, 255]);
            }
        }
        // Shift by (+5, +3).
        let t = MirrorTransform::from_params(0.0, 1.0, (5.0, 3.0), false);
        let out = warp_image(&back, &t, 30, 16);
        assert_eq!(out.get(0, 0), [0, 0, 0, 0]);
        assert_eq!(out.get(9, 5), [10, 200, 30, 255]);
        assert_eq!(out.get(16, 10), [10, 200, 30, 255]);
        assert_eq!(out.get(17, 10), [0, 0, 0, 0]);
        assert_eq!(out.get(8, 5), [0, 0, 0, 0]);
        assert_eq!(out.get(9, 4), [0, 0, 0, 0]);
    }

    #[test]
    fn warp_mirrored_identity_roundtrip() {
        let mut back = RgbaImage::new(16, 8).unwrap();
        back.set(2, 3, [255, 0, 0, 255]);
        let t = MirrorTransform::identity_mirrored(16.0);
        let out = warp_image(&back, &t, 16, 8);
        // back x=2 -> front x = 16 - 2.5 = 13.5 -> pixel 13
        assert_eq!(out.get(13, 3), [255, 0, 0, 255]);
        assert_eq!(out.get(2, 3), [0, 0, 0, 0]);
    }

    #[test]
    fn overlay_respects_opacity_and_tint() {
        let front = RgbaImage::filled(4, 4, [0, 0, 0, 255]).unwrap();
        let back = RgbaImage::filled(4, 4, [255, 255, 255, 255]).unwrap();
        let out = overlay(&front, &back, 1.0, None);
        assert_eq!(out.get(1, 1), [255, 255, 255, 255]);
        let out = overlay(&front, &back, 0.0, None);
        assert_eq!(out.get(1, 1), [0, 0, 0, 255]);
        let out = overlay(&front, &back, 1.0, Some([0, 128, 255]));
        assert_eq!(out.get(1, 1), [0, 128, 255, 255]);
        let half = overlay(&front, &back, 0.5, None);
        let px = half.get(1, 1);
        assert!((px[0] as i32 - 128).abs() <= 1);
        assert_eq!(px[3], 255);
        // transparent back does not change front
        let empty = RgbaImage::new(4, 4).unwrap();
        assert_eq!(overlay(&front, &empty, 1.0, None).get(1, 1), [0, 0, 0, 255]);
    }
}
