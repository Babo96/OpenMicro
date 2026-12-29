//! Mosaic canvas bounds, inverse-mapped bilinear compositing with
//! center+sharpness weighted feathering (or hard overwrite), and preview
//! downsampling.
//!
//! # Feather blending weights
//!
//! For [`BlendMode::Feather`] every tile sample is multiplied by:
//!
//! * a **border feather** ramp (`feather_fraction`) so tile edges fade to
//!   ~0.001,
//! * a **centrality** factor `0.02 + 0.98 * (1 - r^2)^center_power`, where
//!   `r` is the normalised elliptical distance from the tile centre (`0` at
//!   the centre, `1` at the border/corners). Enabled by
//!   `StitchConfig::center_weighting`; the centre of the newest tile therefore
//!   dominates its overlaps instead of averaging 50/50 with an old tile's edge,
//! * a **sharpness** factor: tile-level `0.01 + 0.99 * tile_rel^(2*sharpness_power)`
//!   where `tile_rel` is the tile's mean gradient magnitude normalised by the
//!   sharpest covering tile, multiplied by local
//!   `0.35 + 0.65 * clamp(local/mean, 0..1)^sharpness_power` where `local` is
//!   the sampled local gradient magnitude. Enabled by
//!   `StitchConfig::sharpness_weighting`; it makes sharper tiles and sharper
//!   local neighbourhoods win, with floors so flat areas still blend normally
//!   and tiles reproduce their source seamlessly when they are identical.
//!
//! Output stays at full canvas resolution; weighting only chooses which
//! source samples contribute, never downsamples the result.

use crate::math::{self, Mat3};
use crate::sharp::{SharpnessMap, SHARPNESS_FLOOR, SHARPNESS_MIN_MEAN};
use crate::{BlendMode, RgbaImage, StitchConfig, StitchError};

/// Floor for the local sharpness factor so flat/low-texture areas still blend
/// normally instead of letting one tile's noise dominate.
const LOCAL_SHARPNESS_FLOOR: f32 = 0.35;

/// Centrality floor at tile borders/corners.
const CENTER_FLOOR: f32 = 0.02;

/// Hard upper bound on the canvas area accepted by [`crate::StitchSession::render`]
/// even if `max_canvas_px` is configured higher, to avoid aborting on
/// impossible allocations.
pub(crate) const HARD_MAX_CANVAS_PX: u64 = 400_000_000;

/// One tile ready for compositing.
pub(crate) struct RenderTile<'a> {
    /// Tile pixel-centre coordinates -> mosaic canvas pixel-centre coordinates.
    pub transform: &'a Mat3,
    pub image: &'a RgbaImage,
    pub gain: [f32; 3],
    /// Per-tile sharpness map (computed once when the tile was added).
    pub sharpness: &'a SharpnessMap,
}

/// Integer canvas bounds enclosing all transformed tile footprints.
///
/// Returns `(origin_x, origin_y, width, height)` where canvas pixel `(0, 0)`
/// corresponds to pre-offset mosaic coordinate `(origin_x, origin_y)`.
/// `None` if there are no tiles, the bounds are not finite, or they do not fit
/// in `u32`.
pub(crate) fn canvas_bounds(tiles: &[RenderTile<'_>]) -> Option<(i64, i64, u32, u32)> {
    if tiles.is_empty() {
        return None;
    }
    let (mut min_x, mut min_y) = (f64::INFINITY, f64::INFINITY);
    let (mut max_x, mut max_y) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
    for t in tiles {
        let w = t.image.width as f64;
        let h = t.image.height as f64;
        let corners = [
            (-0.5, -0.5),
            (w - 0.5, -0.5),
            (w - 0.5, h - 0.5),
            (-0.5, h - 0.5),
        ];
        for (x, y) in corners {
            let (u, v) = math::apply(t.transform, x, y);
            if !u.is_finite() || !v.is_finite() {
                return None;
            }
            min_x = min_x.min(u);
            min_y = min_y.min(v);
            max_x = max_x.max(u);
            max_y = max_y.max(v);
        }
    }
    let eps = 1e-6;
    // Integer pixel centres covered: ceil(min) ..= floor(max).
    let x0 = (min_x - eps).ceil();
    let x1 = (max_x + eps).floor();
    let y0 = (min_y - eps).ceil();
    let y1 = (max_y + eps).floor();
    if x1 < x0 || y1 < y0 {
        return None;
    }
    let cw = x1 - x0 + 1.0;
    let ch = y1 - y0 + 1.0;
    if cw > u32::MAX as f64 || ch > u32::MAX as f64 || x0.abs() > 1e12 || y0.abs() > 1e12 {
        return None;
    }
    Some((x0 as i64, y0 as i64, cw as u32, ch as u32))
}

/// RGBA bilinear sample from a raw tightly packed buffer, clamped to edges.
#[inline]
pub(crate) fn sample_rgba(data: &[u8], w: usize, h: usize, x: f64, y: f64) -> [f32; 3] {
    let x = x.clamp(0.0, (w - 1) as f64);
    let y = y.clamp(0.0, (h - 1) as f64);
    let x0 = x.floor() as usize;
    let y0 = y.floor() as usize;
    let x1 = (x0 + 1).min(w - 1);
    let y1 = (y0 + 1).min(h - 1);
    let fx = (x - x0 as f64) as f32;
    let fy = (y - y0 as f64) as f32;
    let r0 = y0 * w * 4;
    let r1 = y1 * w * 4;
    let c0 = x0 * 4;
    let c1 = x1 * 4;
    let mut out = [0f32; 3];
    for (ch, o) in out.iter_mut().enumerate() {
        let a = data[r0 + c0 + ch] as f32 * (1.0 - fx) + data[r0 + c1 + ch] as f32 * fx;
        let b = data[r1 + c0 + ch] as f32 * (1.0 - fx) + data[r1 + c1 + ch] as f32 * fx;
        *o = a * (1.0 - fy) + b * fy;
    }
    out
}

/// Inverse transform folded with the canvas origin: for canvas pixel index
/// `(cx, cy)` the tile coordinate is `inv(cx + ox, cy + oy)`.
fn inverse_for_canvas(transform: &Mat3, ox: i64, oy: i64) -> Option<Mat3> {
    let inv = math::invert_affine(transform)?;
    let (oxf, oyf) = (ox as f64, oy as f64);
    Some([
        [
            inv[0][0],
            inv[0][1],
            inv[0][0] * oxf + inv[0][1] * oyf + inv[0][2],
        ],
        [
            inv[1][0],
            inv[1][1],
            inv[1][0] * oxf + inv[1][1] * oyf + inv[1][2],
        ],
        [0.0, 0.0, 1.0],
    ])
}

/// Integer canvas-space bounding box of one tile, clamped to the canvas.
fn tile_canvas_bbox(
    transform: &Mat3,
    w: u32,
    h: u32,
    ox: i64,
    oy: i64,
    cw: u32,
    ch: u32,
) -> Option<(usize, usize, usize, usize)> {
    let (wf, hf) = (w as f64, h as f64);
    let corners = [
        (-0.5, -0.5),
        (wf - 0.5, -0.5),
        (wf - 0.5, hf - 0.5),
        (-0.5, hf - 0.5),
    ];
    let (mut min_x, mut min_y) = (f64::INFINITY, f64::INFINITY);
    let (mut max_x, mut max_y) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
    for (x, y) in corners {
        let (u, v) = math::apply(transform, x, y);
        let u = u - ox as f64;
        let v = v - oy as f64;
        if !u.is_finite() || !v.is_finite() {
            return None;
        }
        min_x = min_x.min(u);
        min_y = min_y.min(v);
        max_x = max_x.max(u);
        max_y = max_y.max(v);
    }
    let eps = 1e-6;
    let x0 = (min_x - eps).ceil().max(0.0);
    let y0 = (min_y - eps).ceil().max(0.0);
    let x1 = (max_x + eps).floor().min((cw - 1) as f64);
    let y1 = (max_y + eps).floor().min((ch - 1) as f64);
    if x1 < x0 || y1 < y0 {
        return None;
    }
    Some((x0 as usize, y0 as usize, x1 as usize, y1 as usize))
}

/// Composite all tiles into a full-resolution RGBA canvas.
///
/// * `Feather`: weighted average of all tiles covering a pixel, combining the
///   smoothstep border ramp (`feather_fraction * min(tile_width,
///   tile_height)`), the configured centrality weight and the configured
///   local+tile sharpness weight (see the module docs).
/// * `Hard`: tiles are painted in order, later tiles overwrite earlier ones.
///
/// Per-tile RGB gains are applied before accumulation; uncovered pixels are
/// `(0, 0, 0, 0)` and covered pixels have alpha 255.
pub(crate) fn render(
    tiles: &[RenderTile<'_>],
    cfg: &StitchConfig,
) -> Result<RgbaImage, StitchError> {
    let Some((ox, oy, cw, ch)) = canvas_bounds(tiles) else {
        return Err(StitchError::NoTiles);
    };
    let limit = cfg.max_canvas_px.min(HARD_MAX_CANVAS_PX);
    let area = cw as u64 * ch as u64;
    if area > limit || area > (usize::MAX / 4) as u64 {
        return Err(StitchError::CanvasTooLarge { w: cw, h: ch });
    }
    let (cwu, chu) = (cw as usize, ch as usize);
    let n = cwu * chu;
    let mut out = vec![0u8; n * 4];

    match cfg.blend {
        BlendMode::Feather => {
            let feather_fraction = cfg.feather_fraction;
            let center_power = cfg.center_power.max(0.01);
            let sharpness_power = cfg.sharpness_power.max(0.01);
            let max_tile_mean = if cfg.sharpness_weighting {
                tiles.iter().map(|t| t.sharpness.mean).fold(0.0, f32::max)
            } else {
                1.0
            };
            let mut acc = vec![[0f32; 4]; n];
            for t in tiles {
                let (tw, th) = (t.image.width as usize, t.image.height as usize);
                let Some(inv) = inverse_for_canvas(t.transform, ox, oy) else {
                    return Err(StitchError::UnsafeTransform);
                };
                let Some((x0, y0, x1, y1)) =
                    tile_canvas_bbox(t.transform, tw as u32, th as u32, ox, oy, cw, ch)
                else {
                    continue;
                };
                let data = &t.image.rgba;
                let [gr, gg, gb] = t.gain;
                let band = (feather_fraction.max(0.0) * tw.min(th) as f32).max(1.0);
                let max_x = (tw - 1) as f64 + 0.5;
                let max_y = (th - 1) as f64 + 0.5;
                let cx = (tw as f32 - 1.0) * 0.5;
                let cy = (th as f32 - 1.0) * 0.5;
                let hw = (tw as f32 * 0.5).max(1.0);
                let hh = (th as f32 * 0.5).max(1.0);
                let tile_mean = t.sharpness.mean.max(SHARPNESS_MIN_MEAN);
                let tile_rel = if max_tile_mean <= SHARPNESS_MIN_MEAN {
                    1.0
                } else {
                    (t.sharpness.mean / max_tile_mean).clamp(0.0, 1.0)
                };

                for cy_i in y0..=y1 {
                    let fy = cy_i as f64;
                    let mut x = inv[0][0] * x0 as f64 + inv[0][1] * fy + inv[0][2];
                    let mut y = inv[1][0] * x0 as f64 + inv[1][1] * fy + inv[1][2];
                    let step_x = inv[0][0];
                    let step_y = inv[1][0];
                    let row = cy_i * cwu;
                    for cx_i in x0..=x1 {
                        if x >= -0.5 && x <= max_x && y >= -0.5 && y <= max_y {
                            // Distance to the nearest tile border in tile pixels.
                            let dxl = (x + 0.5) as f32;
                            let dxr = (max_x - x) as f32;
                            let dyt = (y + 0.5) as f32;
                            let dyb = (max_y - y) as f32;
                            let d = dxl.min(dxr).min(dyt).min(dyb).max(0.0);
                            let s = (d / band).min(1.0);
                            let mut wt = 0.001 + 0.999 * (s * s * (3.0 - 2.0 * s));

                            if cfg.center_weighting {
                                let nx = (x as f32 - cx) / hw;
                                let ny = (y as f32 - cy) / hh;
                                let r2 = (nx * nx + ny * ny).clamp(0.0, 1.0);
                                wt *= CENTER_FLOOR
                                    + (1.0 - CENTER_FLOOR) * (1.0 - r2).powf(center_power);
                            }
                            if cfg.sharpness_weighting {
                                let local = t.sharpness.sample(x, y, tw, th);
                                // Local detail relative to the tile's own mean
                                // (clamped so very strong edges do not explode).
                                let local_rel = (local / tile_mean).clamp(0.0, 1.0);
                                let local_factor = LOCAL_SHARPNESS_FLOOR
                                    + (1.0 - LOCAL_SHARPNESS_FLOOR)
                                        * local_rel.powf(sharpness_power);
                                // Global tile sharpness relative to the sharpest
                                // covering tile. Squaring the exponent makes a
                                // sharper tile decisively win its overlaps even
                                // where a blurred copy smears edges locally.
                                let tile_factor = SHARPNESS_FLOOR
                                    + (1.0 - SHARPNESS_FLOOR)
                                        * tile_rel.powf(sharpness_power * 2.0);
                                wt *= tile_factor * local_factor;
                            }

                            let [r, g, b] = sample_rgba(data, tw, th, x, y);
                            let a = &mut acc[row + cx_i];
                            a[0] += r * gr * wt;
                            a[1] += g * gg * wt;
                            a[2] += b * gb * wt;
                            a[3] += wt;
                        }
                        x += step_x;
                        y += step_y;
                    }
                }
            }
            for (i, a) in acc.iter().enumerate() {
                let wsum = a[3];
                if wsum > 0.0 {
                    let o = i * 4;
                    let inv_w = 1.0 / wsum;
                    out[o] = (a[0] * inv_w).round().clamp(0.0, 255.0) as u8;
                    out[o + 1] = (a[1] * inv_w).round().clamp(0.0, 255.0) as u8;
                    out[o + 2] = (a[2] * inv_w).round().clamp(0.0, 255.0) as u8;
                    out[o + 3] = 255;
                }
            }
        }
        BlendMode::Hard => {
            for t in tiles {
                let (tw, th) = (t.image.width as usize, t.image.height as usize);
                let Some(inv) = inverse_for_canvas(t.transform, ox, oy) else {
                    return Err(StitchError::UnsafeTransform);
                };
                let Some((x0, y0, x1, y1)) =
                    tile_canvas_bbox(t.transform, tw as u32, th as u32, ox, oy, cw, ch)
                else {
                    continue;
                };
                let data = &t.image.rgba;
                let [gr, gg, gb] = t.gain;
                let max_x = (tw - 1) as f64 + 0.5;
                let max_y = (th - 1) as f64 + 0.5;
                for cy in y0..=y1 {
                    let fy = cy as f64;
                    let mut x = inv[0][0] * x0 as f64 + inv[0][1] * fy + inv[0][2];
                    let mut y = inv[1][0] * x0 as f64 + inv[1][1] * fy + inv[1][2];
                    let step_x = inv[0][0];
                    let step_y = inv[1][0];
                    let row = cy * cwu;
                    for cx in x0..=x1 {
                        if x >= -0.5 && x <= max_x && y >= -0.5 && y <= max_y {
                            let [r, g, b] = sample_rgba(data, tw, th, x, y);
                            let o = (row + cx) * 4;
                            out[o] = (r * gr).round().clamp(0.0, 255.0) as u8;
                            out[o + 1] = (g * gg).round().clamp(0.0, 255.0) as u8;
                            out[o + 2] = (b * gb).round().clamp(0.0, 255.0) as u8;
                            out[o + 3] = 255;
                        }
                        x += step_x;
                        y += step_y;
                    }
                }
            }
        }
    }

    Ok(RgbaImage {
        width: cw,
        height: ch,
        rgba: out,
    })
}

/// Box-filter downsample so the long side is at most `max_dim` (never upscales).
pub(crate) fn downsample(img: &RgbaImage, max_dim: u32) -> RgbaImage {
    let max_dim = max_dim.max(1);
    let (w, h) = (img.width, img.height);
    if w.max(h) <= max_dim {
        return img.clone();
    }
    let scale = max_dim as f64 / w.max(h) as f64;
    let ow = ((w as f64 * scale).round() as u32).max(1);
    let oh = ((h as f64 * scale).round() as u32).max(1);
    let mut out = vec![0u8; (ow as usize) * (oh as usize) * 4];
    let span = |i: u32, out_n: u32, src_n: u32| -> (u32, u32) {
        let a = (i as u64 * src_n as u64 / out_n as u64) as u32;
        let b = (((i + 1) as u64 * src_n as u64 / out_n as u64) as u32).clamp(a + 1, src_n);
        (a, b)
    };
    for oy in 0..oh {
        let (y0, y1) = span(oy, oh, h);
        for ox in 0..ow {
            let (x0, x1) = span(ox, ow, w);
            let mut sum = [0u32; 4];
            let mut cnt = 0u32;
            for y in y0..y1 {
                let row = y as usize * w as usize;
                for x in x0..x1 {
                    let p = (row + x as usize) * 4;
                    for c in 0..4 {
                        sum[c] += img.rgba[p + c] as u32;
                    }
                    cnt += 1;
                }
            }
            let cnt = cnt.max(1);
            let o = (oy as usize * ow as usize + ox as usize) * 4;
            for c in 0..4 {
                out[o + c] = (sum[c] / cnt) as u8;
            }
        }
    }
    RgbaImage {
        width: ow,
        height: oh,
        rgba: out,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synthetic::{crop_tile, generate_pcb};

    fn tile<'a>(
        transform: &'a Mat3,
        image: &'a RgbaImage,
        sharpness: &'a SharpnessMap,
    ) -> RenderTile<'a> {
        RenderTile {
            transform,
            image,
            gain: [1.0; 3],
            sharpness,
        }
    }

    /// Separable Gaussian blur on RGBA (alpha preserved as 255).
    fn blur(img: &RgbaImage, sigma: f32) -> RgbaImage {
        let w = img.width as usize;
        let h = img.height as usize;
        let r = (sigma * 3.0).ceil() as i32;
        let mut kernel = Vec::with_capacity((2 * r + 1) as usize);
        let mut sum = 0f32;
        for i in -r..=r {
            let v = (-(i * i) as f32 / (2.0 * sigma * sigma)).exp();
            kernel.push(v);
            sum += v;
        }
        for k in &mut kernel {
            *k /= sum;
        }
        let mut tmp = vec![0f32; w * h * 3];
        for y in 0..h {
            for x in 0..w {
                let mut acc = [0f32; 3];
                for (ki, &kv) in kernel.iter().enumerate() {
                    let xx = (x as i32 + ki as i32 - r).clamp(0, w as i32 - 1) as usize;
                    let p = (y * w + xx) * 4;
                    for c in 0..3 {
                        acc[c] += img.rgba[p + c] as f32 * kv;
                    }
                }
                let o = (y * w + x) * 3;
                tmp[o..o + 3].copy_from_slice(&acc);
            }
        }
        let mut out = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let mut acc = [0f32; 3];
                for (ki, &kv) in kernel.iter().enumerate() {
                    let yy = (y as i32 + ki as i32 - r).clamp(0, h as i32 - 1) as usize;
                    let p = (yy * w + x) * 3;
                    for c in 0..3 {
                        acc[c] += tmp[p + c] * kv;
                    }
                }
                let o = (y * w + x) * 4;
                for c in 0..3 {
                    out[o + c] = acc[c].round().clamp(0.0, 255.0) as u8;
                }
                out[o + 3] = 255;
            }
        }
        RgbaImage {
            width: img.width,
            height: img.height,
            rgba: out,
        }
    }

    fn mean_abs_diff(
        got: &RgbaImage,
        a: &RgbaImage,
        dx_a: usize,
        b: &RgbaImage,
        dx_b: usize,
        xs: std::ops::Range<usize>,
        ys: std::ops::Range<usize>,
    ) -> (f64, f64) {
        let mut sa = 0f64;
        let mut sb = 0f64;
        let mut n = 0u64;
        for y in ys {
            for x in xs.clone() {
                let g = got.pixel(x as u32, y as u32).unwrap();
                let pa = a.pixel((x - dx_a) as u32, y as u32).unwrap();
                let pb = b.pixel((x - dx_b) as u32, y as u32).unwrap();
                for c in 0..3 {
                    sa += (g[c] as f64 - pa[c] as f64).abs();
                    sb += (g[c] as f64 - pb[c] as f64).abs();
                }
                n += 3;
            }
        }
        (sa / n as f64, sb / n as f64)
    }

    #[test]
    fn sharp_overlapping_tile_wins_over_blurred_one() {
        let board = generate_pcb(1000, 700, 0x51A2);
        let sharp = crop_tile(&board, 450.0, 350.0, 400, 300, 0.0, 1.0, 1.0);
        let sharp_other = crop_tile(&board, 650.0, 350.0, 400, 300, 0.0, 1.0, 1.0);
        let blurred = blur(&sharp_other, 2.2);
        let sharp_map = SharpnessMap::from_image(&sharp);
        let blurred_map = SharpnessMap::from_image(&blurred);
        assert!(
            sharp_map.mean > blurred_map.mean * 1.3,
            "sharpness means {} vs {}",
            sharp_map.mean,
            blurred_map.mean
        );

        let t_sharp = math::IDENTITY;
        let t_blur = math::translation_mat(200.0, 0.0);
        let cfg = StitchConfig {
            exposure_compensation: false,
            center_weighting: false,
            ..Default::default()
        };
        for reversed in [false, true] {
            let tiles = if reversed {
                vec![
                    tile(&t_blur, &blurred, &blurred_map),
                    tile(&t_sharp, &sharp, &sharp_map),
                ]
            } else {
                vec![
                    tile(&t_sharp, &sharp, &sharp_map),
                    tile(&t_blur, &blurred, &blurred_map),
                ]
            };
            let out = render(&tiles, &cfg).unwrap();
            assert_eq!((out.width, out.height), (600, 300));
            let (mae_sharp, mae_blur) =
                mean_abs_diff(&out, &sharp, 0, &blurred, 200, 240..380, 40..260);
            assert!(
                mae_sharp < mae_blur * 0.45,
                "output should track the sharp tile: mae_sharp {mae_sharp:.2}, mae_blur {mae_blur:.2}"
            );
        }
    }

    #[test]
    fn center_weighting_prefers_more_central_tile() {
        let red = RgbaImage::filled(400, 300, [220, 20, 20, 255]).unwrap();
        let blue = RgbaImage::filled(400, 300, [20, 20, 220, 255]).unwrap();
        let red_map = SharpnessMap::from_image(&red);
        let blue_map = SharpnessMap::from_image(&blue);
        let t0 = math::IDENTITY;
        let t1 = math::translation_mat(150.0, 0.0);

        let cfg = StitchConfig {
            exposure_compensation: false,
            ..Default::default()
        };
        let out = render(
            &[tile(&t0, &red, &red_map), tile(&t1, &blue, &blue_map)],
            &cfg,
        )
        .unwrap();
        assert_eq!((out.width, out.height), (550, 300));
        // x=200: centre of red tile, near the left edge of blue tile.
        let p = out.pixel(200, 150).unwrap();
        assert!(
            p[0] as i32 - p[2] as i32 > 100,
            "red should dominate its centre, got {p:?}"
        );
        // x=350: centre of blue tile, near the right edge of red tile.
        let p = out.pixel(350, 150).unwrap();
        assert!(
            p[2] as i32 - p[0] as i32 > 100,
            "blue should dominate its centre, got {p:?}"
        );

        let cfg_off = StitchConfig {
            exposure_compensation: false,
            center_weighting: false,
            ..Default::default()
        };
        let out = render(
            &[tile(&t0, &red, &red_map), tile(&t1, &blue, &blue_map)],
            &cfg_off,
        )
        .unwrap();
        for x in [200u32, 350u32] {
            let p = out.pixel(x, 150).unwrap();
            assert!(
                (p[0] as i32 - p[2] as i32).abs() < 10,
                "without center weighting equal tiles should average evenly at x={x}, got {p:?}"
            );
        }
    }

    #[test]
    fn sharpness_weighting_can_be_disabled() {
        let board = generate_pcb(1000, 700, 0x7777);
        let sharp = crop_tile(&board, 450.0, 350.0, 400, 300, 0.0, 1.0, 1.0);
        let sharp_other = crop_tile(&board, 650.0, 350.0, 400, 300, 0.0, 1.0, 1.0);
        let blurred = blur(&sharp_other, 2.2);
        let sharp_map = SharpnessMap::from_image(&sharp);
        let blurred_map = SharpnessMap::from_image(&blurred);
        let t0 = math::IDENTITY;
        let t1 = math::translation_mat(200.0, 0.0);

        let mae_sharp = |cfg: &StitchConfig| -> f64 {
            let out = render(
                &[
                    tile(&t0, &sharp, &sharp_map),
                    tile(&t1, &blurred, &blurred_map),
                ],
                cfg,
            )
            .unwrap();
            let (mae_sharp, _) = mean_abs_diff(&out, &sharp, 0, &blurred, 200, 240..380, 40..260);
            mae_sharp
        };
        let on = StitchConfig {
            exposure_compensation: false,
            center_weighting: false,
            ..Default::default()
        };
        let off = StitchConfig {
            exposure_compensation: false,
            center_weighting: false,
            sharpness_weighting: false,
            ..Default::default()
        };
        let e_on = mae_sharp(&on);
        let e_off = mae_sharp(&off);
        assert!(
            e_on < e_off * 0.5,
            "sharpness weighting should strongly prefer sharp tile: on {e_on:.2}, off {e_off:.2}"
        );
    }
}
