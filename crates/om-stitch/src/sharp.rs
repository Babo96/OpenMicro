//! Per-tile local sharpness maps.
//!
//! A tile's sharpness field is the Sobel gradient magnitude of its
//! full-resolution luma channel. It is computed once when the tile is added and
//! stored downsampled (long side at most [`SHARPNESS_MAX_DIM`]) so the
//! compositor can sample local sharpness cheaply during every render. The
//! full-resolution gradient mean (before downsampling) is stored as the tile's
//! global sharpness score, used for same-position sharpness-upgrade checks and
//! for normalising tile-level weight in the blend.

use crate::prep::bilinear;
use crate::RgbaImage;

/// Long side of the stored sharpness map.
pub(crate) const SHARPNESS_MAX_DIM: usize = 1024;

/// Lower bound on a tile's effective mean sharpness so flat/noise-free tiles
/// cannot produce huge relative ratios or divide by zero.
pub(crate) const SHARPNESS_MIN_MEAN: f32 = 0.1;

/// Floor for the sharpness factor so flat/low-texture areas still blend
/// normally instead of letting one tile's noise dominate.
pub(crate) const SHARPNESS_FLOOR: f32 = 0.01;

/// Compact per-tile sharpness field plus its full-resolution mean.
#[derive(Clone, Debug)]
pub(crate) struct SharpnessMap {
    pub w: usize,
    pub h: usize,
    /// Row-major local gradient magnitude (full-resolution luma units, scaled
    /// by 1/4 for Sobel), box-downsampled to `w x h`.
    pub data: Vec<f32>,
    /// Mean gradient magnitude over the full-resolution tile.
    pub mean: f32,
}

impl SharpnessMap {
    /// Compute the sharpness map from a full-resolution RGBA tile.
    pub fn from_image(img: &RgbaImage) -> Self {
        let w = img.width as usize;
        let h = img.height as usize;
        let mut luma = Vec::with_capacity(w * h);
        for px in img.rgba.as_chunks::<4>().0 {
            luma.push(0.299 * px[0] as f32 + 0.587 * px[1] as f32 + 0.114 * px[2] as f32);
        }
        let at = |x: isize, y: isize| -> f32 {
            let xi = x.clamp(0, w as isize - 1) as usize;
            let yi = y.clamp(0, h as isize - 1) as usize;
            luma[yi * w + xi]
        };
        let mut grad = vec![0f32; w * h];
        let mut sum = 0f64;
        for y in 0..h {
            let yi = y as isize;
            let row = y * w;
            for x in 0..w {
                let xi = x as isize;
                let tl = at(xi - 1, yi - 1);
                let tc = at(xi, yi - 1);
                let tr = at(xi + 1, yi - 1);
                let ml = at(xi - 1, yi);
                let mr = at(xi + 1, yi);
                let bl = at(xi - 1, yi + 1);
                let bc = at(xi, yi + 1);
                let br = at(xi + 1, yi + 1);
                let gx = (tr + 2.0 * mr + br) - (tl + 2.0 * ml + bl);
                let gy = (bl + 2.0 * bc + br) - (tl + 2.0 * tc + tr);
                let m = 0.25 * (gx * gx + gy * gy).sqrt();
                grad[row + x] = m;
                sum += m as f64;
            }
        }
        let mean = (sum / (w * h).max(1) as f64) as f32;

        let scale = (SHARPNESS_MAX_DIM as f64 / w.max(h) as f64).min(1.0);
        let mw = ((w as f64 * scale).round() as usize).clamp(1, w);
        let mh = ((h as f64 * scale).round() as usize).clamp(1, h);
        let data = if mw == w && mh == h {
            grad
        } else {
            let inv_x = w as f64 / mw as f64;
            let inv_y = h as f64 / mh as f64;
            let cols: Vec<(usize, usize)> = (0..mw)
                .map(|mx| {
                    let x0 = ((mx as f64 * inv_x).floor() as usize).min(w - 1);
                    let x1 = ((((mx + 1) as f64 * inv_x).ceil() as usize).clamp(x0 + 1, w)).min(w);
                    (x0, x1)
                })
                .collect();
            let mut out = vec![0f32; mw * mh];
            for my in 0..mh {
                let y0 = ((my as f64 * inv_y).floor() as usize).min(h - 1);
                let y1 = ((((my + 1) as f64 * inv_y).ceil() as usize).clamp(y0 + 1, h)).min(h);
                for (mx, &(x0, x1)) in cols.iter().enumerate() {
                    let mut s = 0f32;
                    let mut n = 0u32;
                    for yy in y0..y1 {
                        for xx in x0..x1 {
                            s += grad[yy * w + xx];
                            n += 1;
                        }
                    }
                    out[my * mw + mx] = s / n.max(1) as f32;
                }
            }
            out
        };
        Self {
            w: mw,
            h: mh,
            data,
            mean: mean.max(0.0),
        }
    }

    /// Bilinear sample of the sharpness field at full-resolution tile
    /// pixel-centre coordinates `(x, y)`.
    #[inline]
    pub fn sample(&self, x: f64, y: f64, tile_w: usize, tile_h: usize) -> f32 {
        let mx = ((x + 0.5) * self.w as f64 / tile_w as f64 - 0.5).clamp(0.0, (self.w - 1) as f64);
        let my = ((y + 0.5) * self.h as f64 / tile_h as f64 - 0.5).clamp(0.0, (self.h - 1) as f64);
        bilinear(&self.data, self.w, self.h, mx, my)
    }
}
