//! Registration preprocessing: grayscale, area downscale, contrast
//! normalisation and a light 3x3 binomial blur.

use crate::features::{detect_and_describe, Features};
use crate::RgbaImage;

/// Downscaled grayscale working image used for registration.
///
/// Work coordinates relate to full-resolution tile pixel-centre coordinates by
/// `work_x = full_x * sx`, `work_y = full_y * sy`.
#[derive(Clone)]
pub(crate) struct GrayWork {
    pub w: usize,
    pub h: usize,
    pub sx: f64,
    pub sy: f64,
    /// Row-major f32 gray values, contrast-normalised to roughly `0.5 +- 0.25`
    /// and clamped to `0..=1`.
    pub data: Vec<f32>,
}

impl GrayWork {
    /// Bilinear sample with edge clamping.
    pub fn sample(&self, x: f64, y: f64) -> f32 {
        bilinear(&self.data, self.w, self.h, x, y)
    }
}

/// Preprocessed tile: working gray image plus detected/described keypoints.
#[derive(Clone)]
pub(crate) struct TilePrep {
    pub gray: GrayWork,
    pub features: Features,
}

impl TilePrep {
    pub fn new(img: &RgbaImage, work_max_dim: u32, max_features: usize) -> Self {
        let gray = preprocess(img, work_max_dim);
        let features = detect_and_describe(&gray, max_features);
        Self { gray, features }
    }
}

/// Bilinear sample of a row-major scalar buffer with edge clamping.
#[inline]
pub(crate) fn bilinear(data: &[f32], w: usize, h: usize, x: f64, y: f64) -> f32 {
    let x = x.clamp(0.0, (w - 1) as f64);
    let y = y.clamp(0.0, (h - 1) as f64);
    let x0 = x.floor() as usize;
    let y0 = y.floor() as usize;
    let x1 = (x0 + 1).min(w - 1);
    let y1 = (y0 + 1).min(h - 1);
    let fx = (x - x0 as f64) as f32;
    let fy = (y - y0 as f64) as f32;
    let r0 = y0 * w;
    let r1 = y1 * w;
    let a = data[r0 + x0] * (1.0 - fx) + data[r0 + x1] * fx;
    let b = data[r1 + x0] * (1.0 - fx) + data[r1 + x1] * fx;
    a * (1.0 - fy) + b * fy
}

fn gray_at(rgba: &[u8], idx: usize) -> f32 {
    let p = idx * 4;
    (0.299 * rgba[p] as f32 + 0.587 * rgba[p + 1] as f32 + 0.114 * rgba[p + 2] as f32) / 255.0
}

/// Convert to gray, area-downscale so the long side is at most `max_dim`,
/// normalise contrast and apply a light 3x3 binomial blur.
pub(crate) fn preprocess(img: &RgbaImage, max_dim: u32) -> GrayWork {
    let w = img.width as usize;
    let h = img.height as usize;
    let max_dim = max_dim.max(64) as f64;
    let scale = (max_dim / w.max(h) as f64).min(1.0);
    let ww = ((w as f64 * scale).round() as usize).clamp(1, w);
    let wh = ((h as f64 * scale).round() as usize).clamp(1, h);
    let sx = ww as f64 / w as f64;
    let sy = wh as f64 / h as f64;

    let mut data = vec![0f32; ww * wh];
    if ww == w && wh == h {
        for (i, v) in data.iter_mut().enumerate() {
            *v = gray_at(&img.rgba, i);
        }
    } else {
        let inv_x = w as f64 / ww as f64;
        let inv_y = h as f64 / wh as f64;
        // Precompute source column ranges for each work column.
        let cols: Vec<(usize, usize)> = (0..ww)
            .map(|wx| {
                let x0 = ((wx as f64 * inv_x).floor() as usize).min(w - 1);
                let x1 = ((((wx + 1) as f64 * inv_x).ceil() as usize).clamp(x0 + 1, w)).min(w);
                (x0, x1)
            })
            .collect();
        for wy in 0..wh {
            let y0 = ((wy as f64 * inv_y).floor() as usize).min(h - 1);
            let y1 = ((((wy + 1) as f64 * inv_y).ceil() as usize).clamp(y0 + 1, h)).min(h);
            for (wx, &(x0, x1)) in cols.iter().enumerate() {
                let mut sum = 0f32;
                let mut n = 0u32;
                for y in y0..y1 {
                    let row = y * w;
                    for x in x0..x1 {
                        sum += gray_at(&img.rgba, row + x);
                        n += 1;
                    }
                }
                data[wy * ww + wx] = sum / n.max(1) as f32;
            }
        }
    }

    // Contrast normalisation: zero mean, fixed spread. This makes the
    // detector thresholds and descriptor comparisons insensitive to global
    // exposure changes.
    let n = data.len() as f64;
    let mean = data.iter().map(|&v| v as f64).sum::<f64>() / n.max(1.0);
    let var = data
        .iter()
        .map(|&v| {
            let d = v as f64 - mean;
            d * d
        })
        .sum::<f64>()
        / n.max(1.0);
    let std = var.sqrt();
    if std > 1e-6 {
        for v in data.iter_mut() {
            *v = (0.5 + 0.25 * ((*v as f64 - mean) / std) as f32).clamp(0.0, 1.0);
        }
    } else {
        data.fill(0.5);
    }

    blur3x3(&mut data, ww, wh);
    GrayWork {
        w: ww,
        h: wh,
        sx,
        sy,
        data,
    }
}

/// Separable 3x3 binomial blur `[1, 2, 1] / 4` with edge clamping.
fn blur3x3(data: &mut [f32], w: usize, h: usize) {
    if w < 3 || h < 3 {
        return;
    }
    let mut tmp = vec![0f32; w * h];
    for y in 0..h {
        let row = y * w;
        for x in 0..w {
            let xm = x.saturating_sub(1);
            let xp = (x + 1).min(w - 1);
            tmp[row + x] = 0.25 * data[row + xm] + 0.5 * data[row + x] + 0.25 * data[row + xp];
        }
    }
    for y in 0..h {
        let ym = y.saturating_sub(1) * w;
        let yp = (y + 1).min(h - 1) * w;
        let row = y * w;
        for x in 0..w {
            data[row + x] = 0.25 * tmp[ym + x] + 0.5 * tmp[row + x] + 0.25 * tmp[yp + x];
        }
    }
}
