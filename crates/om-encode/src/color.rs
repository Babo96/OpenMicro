//! Colour-space helpers shared by the hardware and software encoders.
//!
//! * [`rgba_to_nv12`] / [`rgba_to_nv12_into`] convert tightly packed RGBA8 to
//!   NV12 (Y plane followed by one interleaved CbCr plane) using **limited
//!   range** (16–235 luma, 16–240 chroma) BT.601 or BT.709 coefficients.
//!   Video encoders and hardware decoders overwhelmingly expect limited-range
//!   "video" YUV, and VideoToolbox' `420v` CVPixelBuffer format is limited
//!   range as well, so both backends can share this conversion.
//! * [`nv12_to_i420`] de-interleaves NV12 into planar I420, which is what the
//!   `openh264` encoder consumes.
//!
//! Dimensions must be non-zero and even for all functions here: 4:2:0 chroma
//! subsampling has no representation for odd widths or heights.

use crate::error::EncodeError;

/// YCbCr matrix used for RGB → YUV conversion.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ColorMatrix {
    /// ITU-R BT.601 (SD video; `Kr = 0.299`, `Kb = 0.114`).
    Bt601,
    /// ITU-R BT.709 (HD video / sRGB primaries; `Kr = 0.2126`, `Kb = 0.0722`).
    #[default]
    Bt709,
}

impl ColorMatrix {
    /// Fixed-point coefficients scaled by 256, for limited-range YUV:
    /// `(y_r, y_g, y_b, u_r, u_g, u_b, v_r, v_g, v_b)`.
    ///
    /// * `Y = ((y_r*R + y_g*G + y_b*B + 128) >> 8) + 16`
    /// * `U = ((u_r*R + u_g*G + u_b*B + 128) >> 8) + 128`
    /// * `V = ((v_r*R + v_g*G + v_b*B + 128) >> 8) + 128`
    const fn coeffs(self) -> [i32; 9] {
        match self {
            // 220/256 * (0.299, 0.587, 0.114)
            ColorMatrix::Bt601 => [66, 129, 25, -38, -74, 112, 112, -94, -18],
            // 220/256 * (0.2126, 0.7152, 0.0722)
            ColorMatrix::Bt709 => [47, 157, 16, -26, -86, 112, 112, -102, -10],
        }
    }
}

/// Number of bytes in a tightly packed NV12 frame of the given dimensions.
pub fn nv12_len(width: usize, height: usize) -> usize {
    width * height + (width / 2) * (height / 2) * 2
}

/// Number of bytes in a tightly packed I420 frame of the given dimensions.
pub fn i420_len(width: usize, height: usize) -> usize {
    width * height + 2 * (width / 2) * (height / 2)
}

#[inline]
fn clamp_u8(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}

fn check_even_dims(what: &str, width: usize, height: usize) -> Result<(), EncodeError> {
    if width == 0 || height == 0 || width % 2 != 0 || height % 2 != 0 {
        return Err(EncodeError::InvalidFrame(format!(
            "{what} requires non-zero even dimensions, got {width}x{height}"
        )));
    }
    Ok(())
}

/// Convert tightly packed RGBA8 pixels to a newly allocated NV12 buffer.
///
/// `rgba` must contain `width * height * 4` bytes. See [`rgba_to_nv12_into`]
/// for the exact layout and colour handling.
pub fn rgba_to_nv12(
    rgba: &[u8],
    width: usize,
    height: usize,
    matrix: ColorMatrix,
) -> Result<Vec<u8>, EncodeError> {
    check_even_dims("RGBA→NV12", width, height)?;
    let mut out = vec![0u8; nv12_len(width, height)];
    rgba_to_nv12_into(rgba, width, height, matrix, &mut out)?;
    Ok(out)
}

/// Convert tightly packed RGBA8 pixels into an existing NV12 buffer.
///
/// * `rgba` is `width * height * 4` bytes (R, G, B, A; alpha is ignored).
/// * `dst` is [`nv12_len(width, height)`] bytes: the full-resolution luma
///   plane first, then the interleaved Cb, Cr plane at half resolution in both
///   dimensions (`Cb` at even offsets, `Cr` at odd offsets).
///
/// Luma is computed per pixel; chroma for each 2×2 block from the average of
/// the four RGB pixels (rounding to nearest). Output is limited range:
/// Y ∈ [16, 235], U/V ∈ [16, 240].
pub fn rgba_to_nv12_into(
    rgba: &[u8],
    width: usize,
    height: usize,
    matrix: ColorMatrix,
    dst: &mut [u8],
) -> Result<(), EncodeError> {
    check_even_dims("RGBA→NV12", width, height)?;
    let expected_rgba = width
        .checked_mul(height)
        .and_then(|p| p.checked_mul(4))
        .ok_or_else(|| EncodeError::InvalidFrame("frame dimensions overflow".into()))?;
    if rgba.len() != expected_rgba {
        return Err(EncodeError::InvalidFrame(format!(
            "RGBA frame has {} bytes, expected {expected_rgba} for {width}x{height}",
            rgba.len()
        )));
    }
    let y_len = width * height;
    if dst.len() != nv12_len(width, height) {
        return Err(EncodeError::InvalidFrame(format!(
            "NV12 destination has {} bytes, expected {} for {width}x{height}",
            dst.len(),
            nv12_len(width, height)
        )));
    }

    let [yr, yg, yb, ur, ug, ub, vr, vg, vb] = matrix.coeffs();
    let (y_plane, uv_plane) = dst.split_at_mut(y_len);
    let row_bytes = width * 4;

    // Luma: one pass over every pixel.
    for row in 0..height {
        let src_row = &rgba[row * row_bytes..(row + 1) * row_bytes];
        let y_row = &mut y_plane[row * width..(row + 1) * width];
        for (px, y_out) in src_row.chunks_exact(4).zip(y_row.iter_mut()) {
            let r = i32::from(px[0]);
            let g = i32::from(px[1]);
            let b = i32::from(px[2]);
            *y_out = clamp_u8(((yr * r + yg * g + yb * b + 128) >> 8) + 16);
        }
    }

    // Chroma: one Cb/Cr pair per 2x2 block.
    let half_w = width / 2;
    let chroma_row_bytes = width; // half_w pairs of (Cb, Cr)
    for cy in 0..height / 2 {
        let top = (cy * 2) * row_bytes;
        let bottom = (cy * 2 + 1) * row_bytes;
        let dst_row = &mut uv_plane[cy * chroma_row_bytes..(cy + 1) * chroma_row_bytes];
        for cx in 0..half_w {
            let t = &rgba[top + cx * 8..top + cx * 8 + 8];
            let b = &rgba[bottom + cx * 8..bottom + cx * 8 + 8];
            let rs = i32::from(t[0]) + i32::from(t[4]) + i32::from(b[0]) + i32::from(b[4]);
            let gs = i32::from(t[1]) + i32::from(t[5]) + i32::from(b[1]) + i32::from(b[5]);
            let bs = i32::from(t[2]) + i32::from(t[6]) + i32::from(b[2]) + i32::from(b[6]);
            let r = (rs + 2) >> 2;
            let g = (gs + 2) >> 2;
            let b = (bs + 2) >> 2;
            let u = ((ur * r + ug * g + ub * b + 128) >> 8) + 128;
            let v = ((vr * r + vg * g + vb * b + 128) >> 8) + 128;
            dst_row[cx * 2] = clamp_u8(u);
            dst_row[cx * 2 + 1] = clamp_u8(v);
        }
    }
    Ok(())
}

/// De-interleave a tightly packed NV12 frame into planar I420 (Y, then U, then
/// V, each tightly packed).
///
/// `u` and `v` each receive `(width/2) * (height/2)` bytes.
pub fn nv12_to_i420(
    nv12: &[u8],
    width: usize,
    height: usize,
    y: &mut [u8],
    u: &mut [u8],
    v: &mut [u8],
) -> Result<(), EncodeError> {
    check_even_dims("NV12→I420", width, height)?;
    let y_len = width * height;
    let c_len = (width / 2) * (height / 2);
    if nv12.len() != nv12_len(width, height) {
        return Err(EncodeError::InvalidFrame(format!(
            "NV12 frame has {} bytes, expected {} for {width}x{height}",
            nv12.len(),
            nv12_len(width, height)
        )));
    }
    if y.len() != y_len || u.len() != c_len || v.len() != c_len {
        return Err(EncodeError::InvalidFrame(format!(
            "I420 planes have wrong sizes for {width}x{height}"
        )));
    }
    y.copy_from_slice(&nv12[..y_len]);
    let uv = &nv12[y_len..];
    for i in 0..c_len {
        u[i] = uv[i * 2];
        v[i] = uv[i * 2 + 1];
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_rgba(width: usize, height: usize, rgb: [u8; 3]) -> Vec<u8> {
        let mut out = Vec::with_capacity(width * height * 4);
        for _ in 0..width * height {
            out.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
        }
        out
    }

    fn first_yuv(nv12: &[u8], width: usize, height: usize) -> (u8, u8, u8) {
        let y_len = width * height;
        (nv12[0], nv12[y_len], nv12[y_len + 1])
    }

    #[test]
    fn bt601_known_colours() {
        // Reference values for limited-range BT.601 (Y 16..235, Cb/Cr 16..240).
        let cases: [([u8; 3], (u8, u8, u8)); 6] = [
            ([0, 0, 0], (16, 128, 128)),
            ([255, 255, 255], (235, 128, 128)),
            ([255, 0, 0], (82, 90, 240)),
            ([0, 255, 0], (145, 54, 34)),
            ([0, 0, 255], (41, 240, 110)),
            ([128, 128, 128], (126, 128, 128)),
        ];
        for (rgb, (ey, eu, ev)) in cases {
            let rgba = solid_rgba(16, 8, rgb);
            let nv12 = rgba_to_nv12(&rgba, 16, 8, ColorMatrix::Bt601).unwrap();
            assert_eq!(nv12.len(), nv12_len(16, 8));
            let (y, u, v) = first_yuv(&nv12, 16, 8);
            assert!(
                y.abs_diff(ey) <= 1 && u.abs_diff(eu) <= 1 && v.abs_diff(ev) <= 1,
                "rgb {rgb:?}: got ({y},{u},{v}), expected ~({ey},{eu},{ev})"
            );
            // The whole solid frame must be uniform.
            let y_len = 16 * 8;
            assert!(nv12[..y_len].iter().all(|&b| b == y));
            assert!(nv12[y_len..].iter().step_by(2).all(|&b| b == u));
            assert!(nv12[y_len + 1..].iter().step_by(2).all(|&b| b == v));
        }
    }

    #[test]
    fn bt709_known_colours() {
        // Reference values for limited-range BT.709.
        let cases: [([u8; 3], (u8, u8, u8)); 5] = [
            ([0, 0, 0], (16, 128, 128)),
            ([255, 255, 255], (235, 128, 128)),
            ([255, 0, 0], (63, 102, 240)),
            ([0, 255, 0], (173, 42, 26)),
            ([0, 0, 255], (32, 240, 118)),
        ];
        for (rgb, (ey, eu, ev)) in cases {
            let rgba = solid_rgba(8, 8, rgb);
            let nv12 = rgba_to_nv12(&rgba, 8, 8, ColorMatrix::Bt709).unwrap();
            let (y, u, v) = first_yuv(&nv12, 8, 8);
            assert!(
                y.abs_diff(ey) <= 1 && u.abs_diff(eu) <= 1 && v.abs_diff(ev) <= 1,
                "rgb {rgb:?}: got ({y},{u},{v}), expected ~({ey},{eu},{ev})"
            );
        }
    }

    #[test]
    fn chroma_averages_2x2_block() {
        // 2x2 image: left column black, right column white -> chroma neutral,
        // luma plane holds the individual pixel values.
        let rgba = [
            0, 0, 0, 255, 255, 255, 255, 255, // row 0
            0, 0, 0, 255, 255, 255, 255, 255, // row 1
        ];
        let nv12 = rgba_to_nv12(&rgba, 2, 2, ColorMatrix::Bt709).unwrap();
        assert_eq!(nv12.len(), 4 + 2);
        assert_eq!(&nv12[..4], &[16, 235, 16, 235]);
        assert_eq!(&nv12[4..], &[128, 128]);
    }

    #[test]
    fn red_green_quadrants_produce_expected_chroma() {
        // 2x2 image: top-left red, top-right green, bottom-left blue, bottom-right white.
        let rgba = [
            255, 0, 0, 255, 0, 255, 0, 255, // row 0
            0, 0, 255, 255, 255, 255, 255, 255, // row 1
        ];
        let nv12 = rgba_to_nv12(&rgba, 2, 2, ColorMatrix::Bt601).unwrap();
        // Average RGB = (127.5, 127.5, 127.5) -> neutral chroma.
        assert_eq!(&nv12[4..], &[128, 128]);
        let (y, _, _) = first_yuv(&nv12, 2, 2);
        assert!(y.abs_diff(82) <= 1);
    }

    #[test]
    fn rejects_odd_dimensions_and_bad_sizes() {
        let rgba = solid_rgba(4, 4, [10, 20, 30]);
        assert!(matches!(
            rgba_to_nv12(&rgba[..rgba.len() - 4], 4, 4, ColorMatrix::Bt709),
            Err(EncodeError::InvalidFrame(_))
        ));
        let mut dst = vec![0u8; nv12_len(4, 4)];
        let short = dst.len() - 1;
        assert!(matches!(
            rgba_to_nv12_into(&rgba, 4, 4, ColorMatrix::Bt709, &mut dst[..short]),
            Err(EncodeError::InvalidFrame(_))
        ));
        // Odd dimensions are rejected before any size check.
        assert!(matches!(
            rgba_to_nv12(&rgba, 3, 3, ColorMatrix::Bt709),
            Err(EncodeError::InvalidFrame(_))
        ));
        assert!(rgba_to_nv12(&rgba, 0, 4, ColorMatrix::Bt709).is_err());
    }

    #[test]
    fn nv12_to_i420_deinterleaves() {
        // 4x2: 8 luma bytes, then 2x1 chroma pairs.
        let nv12: Vec<u8> = vec![1, 2, 3, 4, 5, 6, 7, 8, 100, 200, 101, 201];
        let mut y = [0u8; 8];
        let mut u = [0u8; 2];
        let mut v = [0u8; 2];
        nv12_to_i420(&nv12, 4, 2, &mut y, &mut u, &mut v).unwrap();
        assert_eq!(y, [1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(u, [100, 101]);
        assert_eq!(v, [200, 201]);
        assert!(nv12_to_i420(&nv12[..10], 4, 2, &mut y, &mut u, &mut v).is_err());
    }
}
