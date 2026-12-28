//! Image analysis helpers: histogram, focus score and white-balance ROI helper.
//!
//! All luma computations use the integer BT.601 approximation
//!
//! ```text
//! Y = (77 * R + 150 * G + 29 * B) >> 8
//! ```
//!
//! which is deterministic and cheap, and maps pure white to 255 and black to 0.

use serde::{Deserialize, Serialize};

use crate::decode::DecodedImage;

/// BT.601 luma of one RGB triplet, using integer weights `(77, 150, 29) / 256`.
#[inline]
pub fn luma(r: u8, g: u8, b: u8) -> u8 {
    let y = (77 * u32::from(r) + 150 * u32::from(g) + 29 * u32::from(b)) >> 8;
    y.min(255) as u8
}

/// Compute the luma plane (`width * height` samples) as `f32`.
pub(crate) fn luma_plane(img: &DecodedImage) -> Vec<f32> {
    img.rgba
        .chunks_exact(4)
        .map(|px| f32::from(luma(px[0], px[1], px[2])))
        .collect()
}

/// 256-bin histogram for R, G, B and luma plus pixel count and mean luma.
#[derive(Clone, Debug, PartialEq)]
pub struct Histogram {
    pub r: [u32; 256],
    pub g: [u32; 256],
    pub b: [u32; 256],
    pub luma: [u32; 256],
    /// Total number of pixels counted (equals `img.width * img.height`).
    pub pixel_count: u64,
    /// Mean luma in `0.0..=255.0` (0.0 for an empty image).
    pub mean_luma: f32,
}

impl Histogram {
    /// Total number of samples in any channel (`pixel_count`).
    pub fn total(&self) -> u64 {
        self.pixel_count
    }

    /// Fraction of pixels whose luma falls in bins `0..=threshold`.
    pub fn luma_fraction_at_or_below(&self, threshold: u8) -> f32 {
        if self.pixel_count == 0 {
            return 0.0;
        }
        let below: u64 = self.luma[..=threshold as usize]
            .iter()
            .map(|&c| u64::from(c))
            .sum();
        below as f32 / self.pixel_count as f32
    }

    /// Find a luma threshold so that approximately `fraction` (0..=1) of pixels
    /// are at or below it. Useful for live exposure clipping indicators.
    pub fn luma_percentile(&self, fraction: f32) -> u8 {
        if self.pixel_count == 0 {
            return 0;
        }
        let target = (f64::from(fraction.clamp(0.0, 1.0)) * self.pixel_count as f64).ceil() as u64;
        let mut acc: u64 = 0;
        for (bin, &count) in self.luma.iter().enumerate() {
            acc += u64::from(count);
            if acc >= target {
                return bin as u8;
            }
        }
        255
    }
}

/// Compute the RGB + luma histogram and mean luma for `img`.
pub fn histogram(img: &DecodedImage) -> Histogram {
    let mut hist = Histogram {
        r: [0; 256],
        g: [0; 256],
        b: [0; 256],
        luma: [0; 256],
        pixel_count: 0,
        mean_luma: 0.0,
    };
    let mut luma_sum: u64 = 0;
    for px in img.rgba.chunks_exact(4) {
        let (r, g, b) = (px[0] as usize, px[1] as usize, px[2] as usize);
        hist.r[r] += 1;
        hist.g[g] += 1;
        hist.b[b] += 1;
        let y = luma(px[0], px[1], px[2]);
        hist.luma[y as usize] += 1;
        luma_sum += u64::from(y);
        hist.pixel_count += 1;
    }
    if hist.pixel_count > 0 {
        hist.mean_luma = luma_sum as f32 / hist.pixel_count as f32;
    }
    hist
}

/// Tenengrad focus score (Sobel gradient energy on luma).
///
/// For every interior pixel (1-pixel border excluded) the Sobel gradients
/// `Gx`, `Gy` are computed on the luma plane with the classic kernels
/// `[-1 0 1; -2 0 2; -1 0 1]` and its transpose. The score is
///
/// ```text
/// score = mean(Gx^2 + Gy^2) / (4 * 255)^2
/// ```
///
/// `4 * 255` is the maximum magnitude of either Sobel response, so the score
/// is roughly in `0..=2` for 8-bit images and comparable across resolutions
/// and frame sizes. A flat image scores `0.0`; sharper images score higher.
/// Images smaller than 3x3 return `0.0`.
pub fn focus_score(img: &DecodedImage) -> f32 {
    focus_score_rgba(img.width, img.height, &img.rgba)
}

/// Tenengrad focus score computed directly from tightly-packed RGBA bytes.
///
/// Same metric as [`focus_score`] without requiring a [`DecodedImage`] wrapper,
/// so live frames can be scored without copying the buffer.
pub fn focus_score_rgba(width: u32, height: u32, rgba: &[u8]) -> f32 {
    let w = width as usize;
    let h = height as usize;
    if w < 3 || h < 3 || rgba.len() < w * h * 4 {
        return 0.0;
    }
    let mut luma_buf = vec![0u8; w * h];
    for (i, px) in rgba[..w * h * 4].chunks_exact(4).enumerate() {
        luma_buf[i] = luma(px[0], px[1], px[2]);
    }
    let at = |x: usize, y: usize| luma_buf[y * w + x] as f64;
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

/// A rectangle in normalised image coordinates (`0.0..=1.0`), origin top-left.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct NormalizedRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl NormalizedRect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    /// The whole image.
    pub const fn full() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            w: 1.0,
            h: 1.0,
        }
    }

    /// Build a normalised rect from pixel coordinates in an image of the given size.
    pub fn from_pixels(x: f32, y: f32, w: f32, h: f32, img_w: u32, img_h: u32) -> Self {
        let iw = img_w.max(1) as f32;
        let ih = img_h.max(1) as f32;
        Self {
            x: x / iw,
            y: y / ih,
            w: w / iw,
            h: h / ih,
        }
    }

    /// Clamp the rectangle to `0..=1` on both axes, preserving a non-negative size.
    pub fn clamped(&self) -> Self {
        let x = if self.x.is_finite() {
            self.x.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let y = if self.y.is_finite() {
            self.y.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let w = if self.w.is_finite() {
            self.w.clamp(0.0, 1.0 - x)
        } else {
            0.0
        };
        let h = if self.h.is_finite() {
            self.h.clamp(0.0, 1.0 - y)
        } else {
            0.0
        };
        Self { x, y, w, h }
    }

    /// Convert to integer pixel bounds `(x0, y0, x1, y1)` with exclusive end.
    pub fn pixel_bounds(&self, img_w: u32, img_h: u32) -> (usize, usize, usize, usize) {
        let r = self.clamped();
        let w = img_w as f32;
        let h = img_h as f32;
        let x0 = ((r.x * w).floor() as i64).clamp(0, img_w as i64) as usize;
        let y0 = ((r.y * h).floor() as i64).clamp(0, img_h as i64) as usize;
        let x1 = (((r.x + r.w) * w).ceil() as i64).clamp(0, img_w as i64) as usize;
        let y1 = (((r.y + r.h) * h).ceil() as i64).clamp(0, img_h as i64) as usize;
        (x0, y0, x1.max(x0), y1.max(y0))
    }
}

impl From<[f32; 4]> for NormalizedRect {
    fn from(v: [f32; 4]) -> Self {
        Self::new(v[0], v[1], v[2], v[3])
    }
}

impl From<NormalizedRect> for [f32; 4] {
    fn from(r: NormalizedRect) -> Self {
        [r.x, r.y, r.w, r.h]
    }
}

/// Gray-world white-balance gains estimated from a normalised ROI.
///
/// The mean `(R, G, B)` of the pixels inside `rect` is computed and gains are
/// returned such that `channel * gain` brings the ROI mean to the target ratio:
///
/// ```text
/// gain_c = (target_c / mean(target)) * (mean(roi_R, roi_G, roi_B) / mean(roi_c))
/// ```
///
/// `target` defaults to `[1.0, 1.0, 1.0]` (neutral gray). Gains are clamped to
/// `0.25..=4.0` to avoid extreme amplifications, and an empty ROI, a black ROI
/// or invalid target values fall back to `1.0` per channel. The returned gains
/// are intended to be applied as a per-channel multiplier (for example through
/// `ImageAdjustments` temperature/tint or directly on raw RGB).
pub fn white_balance_gains_from_roi(
    img: &DecodedImage,
    rect: NormalizedRect,
    target: Option<[f32; 3]>,
) -> [f32; 3] {
    let (x0, y0, x1, y1) = rect.pixel_bounds(img.width, img.height);
    if x1 <= x0 || y1 <= y0 {
        return [1.0; 3];
    }
    let w = img.width as usize;
    let mut sums = [0.0f64; 3];
    let mut count: u64 = 0;
    for y in y0..y1 {
        let row_start = y * w;
        for x in x0..x1 {
            let i = (row_start + x) * 4;
            sums[0] += f64::from(img.rgba[i]);
            sums[1] += f64::from(img.rgba[i + 1]);
            sums[2] += f64::from(img.rgba[i + 2]);
            count += 1;
        }
    }
    if count == 0 {
        return [1.0; 3];
    }
    let means = [
        sums[0] / count as f64,
        sums[1] / count as f64,
        sums[2] / count as f64,
    ];
    let mean_all = (means[0] + means[1] + means[2]) / 3.0;

    let target = target.unwrap_or([1.0, 1.0, 1.0]);
    let target = target.map(|v| {
        if v.is_finite() && v > 0.0 {
            f64::from(v)
        } else {
            1.0
        }
    });
    let target_mean = (target[0] + target[1] + target[2]) / 3.0;

    let mut gains = [1.0f32; 3];
    if mean_all <= 1e-9 || target_mean <= 1e-9 {
        return gains;
    }
    for c in 0..3 {
        if means[c] > 1e-9 {
            let g = (target[c] / target_mean) * (mean_all / means[c]);
            if g.is_finite() {
                gains[c] = g.clamp(0.25, 4.0) as f32;
            }
        }
    }
    gains
}
