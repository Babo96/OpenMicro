//! Mosaic canvas bounds, inverse-mapped bilinear compositing with feather
//! weights (or hard overwrite), and preview downsampling.

use crate::math::{self, Mat3};
use crate::{BlendMode, RgbaImage, StitchError};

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
/// * `Feather`: weighted average of all tiles covering a pixel, with a
///   smoothstep weight that ramps from ~0 at the tile border to 1 over a band
///   of `feather_fraction * min(tile_width, tile_height)` pixels.
/// * `Hard`: tiles are painted in order, later tiles overwrite earlier ones.
///
/// Per-tile RGB gains are applied before accumulation; uncovered pixels are
/// `(0, 0, 0, 0)` and covered pixels have alpha 255.
pub(crate) fn render(
    tiles: &[RenderTile<'_>],
    blend: BlendMode,
    feather_fraction: f32,
    max_canvas_px: u64,
) -> Result<RgbaImage, StitchError> {
    let Some((ox, oy, cw, ch)) = canvas_bounds(tiles) else {
        return Err(StitchError::NoTiles);
    };
    let limit = max_canvas_px.min(HARD_MAX_CANVAS_PX);
    let area = cw as u64 * ch as u64;
    if area > limit || area > (usize::MAX / 4) as u64 {
        return Err(StitchError::CanvasTooLarge { w: cw, h: ch });
    }
    let (cwu, chu) = (cw as usize, ch as usize);
    let n = cwu * chu;
    let mut out = vec![0u8; n * 4];

    match blend {
        BlendMode::Feather => {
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

                for cy in y0..=y1 {
                    let fy = cy as f64;
                    let mut x = inv[0][0] * x0 as f64 + inv[0][1] * fy + inv[0][2];
                    let mut y = inv[1][0] * x0 as f64 + inv[1][1] * fy + inv[1][2];
                    let step_x = inv[0][0];
                    let step_y = inv[1][0];
                    let row = cy * cwu;
                    for cx in x0..=x1 {
                        if x >= -0.5 && x <= max_x && y >= -0.5 && y <= max_y {
                            // Distance to the nearest tile border in tile pixels.
                            let dxl = (x + 0.5) as f32;
                            let dxr = (max_x - x) as f32;
                            let dyt = (y + 0.5) as f32;
                            let dyb = (max_y - y) as f32;
                            let d = dxl.min(dxr).min(dyt).min(dyb).max(0.0);
                            let s = (d / band).min(1.0);
                            let wt = 0.001 + 0.999 * (s * s * (3.0 - 2.0 * s));
                            let [r, g, b] = sample_rgba(data, tw, th, x, y);
                            let a = &mut acc[row + cx];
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
