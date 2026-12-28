//! Deterministic synthetic test imagery: a PCB-like board with solder mask,
//! copper traces/pads/vias, silkscreen and sensor noise, plus smooth
//! low-texture fields for exercising the phase-correlation fallback.
//!
//! Everything here is generated from a seed, so tests, examples and UI demos
//! are reproducible without external image files.

use std::f32::consts::TAU;

use crate::RgbaImage;

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xD1B5_4A32_D192_ED03 | 1)
    }
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn unit(&mut self) -> f32 {
        (self.next() >> 40) as f32 / ((1u64 << 24) as f32)
    }
    fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.unit()
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// Antialiased scalar coverage mask (0..=1).
struct Mask {
    w: usize,
    h: usize,
    v: Vec<f32>,
}

impl Mask {
    fn new(w: usize, h: usize) -> Self {
        Mask {
            w,
            h,
            v: vec![0.0; w * h],
        }
    }

    #[inline]
    fn put(&mut self, x: i32, y: i32, val: f32) {
        if x >= 0 && y >= 0 && (x as usize) < self.w && (y as usize) < self.h {
            let i = y as usize * self.w + x as usize;
            if val > self.v[i] {
                self.v[i] = val;
            }
        }
    }

    /// Filled disc of radius `r` centred at `(cx, cy)` with a 1 px soft edge.
    fn disc(&mut self, cx: f32, cy: f32, r: f32) {
        let x0 = (cx - r - 2.0).floor() as i32;
        let x1 = (cx + r + 2.0).ceil() as i32;
        let y0 = (cy - r - 2.0).floor() as i32;
        let y1 = (cy + r + 2.0).ceil() as i32;
        for y in y0..=y1 {
            for x in x0..=x1 {
                let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
                let cov = (r + 0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.put(x, y, cov);
                }
            }
        }
    }

    /// Annulus (via ring): copper between `r_inner` and `r_outer`.
    fn ring(&mut self, cx: f32, cy: f32, r_outer: f32, r_inner: f32) {
        let x0 = (cx - r_outer - 2.0).floor() as i32;
        let x1 = (cx + r_outer + 2.0).ceil() as i32;
        let y0 = (cy - r_outer - 2.0).floor() as i32;
        let y1 = (cy + r_outer + 2.0).ceil() as i32;
        for y in y0..=y1 {
            for x in x0..=x1 {
                let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
                let outer = (r_outer + 0.5 - d).clamp(0.0, 1.0);
                let inner = (r_inner + 0.5 - d).clamp(0.0, 1.0);
                let cov = outer - inner;
                if cov > 0.0 {
                    self.put(x, y, cov);
                }
            }
        }
    }

    /// Filled axis-aligned rectangle.
    fn rect(&mut self, x0: f32, y0: f32, x1: f32, y1: f32) {
        let ix0 = x0.floor() as i32;
        let ix1 = x1.ceil() as i32;
        let iy0 = y0.floor() as i32;
        let iy1 = y1.ceil() as i32;
        for y in iy0..=iy1 {
            for x in ix0..=ix1 {
                let cx = x as f32 + 0.5;
                let cy = y as f32 + 0.5;
                let cov_x = (cx - x0 + 0.5)
                    .clamp(0.0, 1.0)
                    .min(x1 - cx + 0.5)
                    .clamp(0.0, 1.0);
                let cov_y = (cy - y0 + 0.5)
                    .clamp(0.0, 1.0)
                    .min(y1 - cy + 0.5)
                    .clamp(0.0, 1.0);
                let cov = cov_x * cov_y;
                if cov > 0.0 {
                    self.put(x, y, cov);
                }
            }
        }
    }

    /// Rectangle outline drawn inside `[x0, x1] x [y0, y1]`.
    fn rect_outline(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, thickness: f32) {
        self.rect(x0, y0, x1, y0 + thickness);
        self.rect(x0, y1 - thickness, x1, y1);
        self.rect(x0, y0, x0 + thickness, y1);
        self.rect(x1 - thickness, y0, x1, y1);
    }

    /// Thick line segment with round caps.
    fn segment(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, width: f32) {
        let half = width * 0.5;
        let bx0 = (x0.min(x1) - half - 2.0).floor() as i32;
        let bx1 = (x0.max(x1) + half + 2.0).ceil() as i32;
        let by0 = (y0.min(y1) - half - 2.0).floor() as i32;
        let by1 = (y0.max(y1) + half + 2.0).ceil() as i32;
        let dx = x1 - x0;
        let dy = y1 - y0;
        let len2 = dx * dx + dy * dy;
        for y in by0..=by1 {
            for x in bx0..=bx1 {
                let px = x as f32 + 0.5 - x0;
                let py = y as f32 + 0.5 - y0;
                let t = if len2 > 1e-9 {
                    ((px * dx + py * dy) / len2).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let ex = px - t * dx;
                let ey = py - t * dy;
                let d = (ex * ex + ey * ey).sqrt();
                let cov = (half + 0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.put(x, y, cov);
                }
            }
        }
    }
}

#[inline]
fn hash01(x: u32, y: u32, seed: u32) -> f32 {
    let mut h = x
        .wrapping_mul(374_761_393)
        .wrapping_add(y.wrapping_mul(668_265_263))
        ^ seed;
    h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    h ^= h >> 16;
    (h & 0xFFFF) as f32 / 65535.0
}

/// Generate a PCB-like RGBA image.
///
/// Dark green solder mask, lighter copper traces (horizontal / vertical /
/// 45-degree buses and meandering tracks), pads and via rings, IC footprints,
/// SMD passives, silkscreen outlines and block "text", plus per-pixel sensor
/// noise, a brightness gradient and vignetting. Fully opaque.
pub fn generate_pcb(width: u32, height: u32, seed: u64) -> RgbaImage {
    let (w, h) = (width as usize, height as usize);
    let (wf, hf) = (w as f32, h as f32);
    let area_scale = ((w as f32 * h as f32) / (2600.0 * 1800.0)).clamp(0.15, 3.0);
    let n = |base: f32| (base * area_scale).round().max(1.0) as usize;
    let mut rng = Rng::new(seed);
    let mut copper = Mask::new(w, h);
    let mut silk = Mask::new(w, h);

    // --- Copper buses: groups of parallel traces at 0 / 90 / +-45 degrees. ---
    for _ in 0..n(26.0) {
        let horizontal = rng.unit() < 0.5;
        let skew = if rng.unit() < 0.3 {
            if rng.unit() < 0.5 {
                0.6f32
            } else {
                -0.6f32
            }
        } else {
            0.0
        };
        let angle = if horizontal {
            skew
        } else {
            std::f32::consts::FRAC_PI_2 - skew
        };
        let (ux, uy) = (angle.cos(), angle.sin());
        let (px, py) = (-uy, ux);
        let lanes = 3 + rng.below(4);
        let pitch = rng.range(11.0, 18.0);
        let lane_w = rng.range(3.5, 7.5);
        let len = rng.range(0.18, 0.5) * if horizontal { wf } else { hf };
        let x = rng.range(0.0, wf);
        let y = rng.range(0.0, hf);
        for l in 0..lanes {
            let off = (l as f32 - (lanes as f32 - 1.0) * 0.5) * pitch;
            let sx = x + px * off;
            let sy = y + py * off;
            copper.segment(sx, sy, sx + ux * len, sy + uy * len, lane_w);
        }
    }

    // --- Meandering single traces with 90-degree corners. ---
    for _ in 0..n(110.0) {
        let mut x = rng.range(0.0, wf);
        let mut y = rng.range(0.0, hf);
        let mut dir = rng.below(4); // 0:+x 1:+y 2:-x 3:-y
        let width = rng.range(3.0, 7.0);
        let segs = 2 + rng.below(3);
        for _ in 0..segs {
            let len = rng.range(60.0, 220.0);
            let (dx, dy) = match dir {
                0 => (len, 0.0),
                1 => (0.0, len),
                2 => (-len, 0.0),
                _ => (0.0, -len),
            };
            copper.segment(x, y, x + dx, y + dy, width);
            x += dx;
            y += dy;
            dir = (dir + if rng.unit() < 0.5 { 1 } else { 3 }) % 4;
        }
        copper.disc(x, y, width * 0.9);
    }

    // --- Pads and vias. ---
    for _ in 0..n(380.0) {
        let cx = rng.range(0.0, wf);
        let cy = rng.range(0.0, hf);
        let r = rng.range(4.0, 11.0);
        copper.disc(cx, cy, r);
        if rng.unit() < 0.35 {
            // drill hole in the pad
            copper.ring(cx, cy, r, r * 0.45);
        }
    }
    for _ in 0..n(150.0) {
        let cx = rng.range(0.0, wf);
        let cy = rng.range(0.0, hf);
        let r = rng.range(7.0, 13.0);
        copper.ring(cx, cy, r, rng.range(2.5, 5.0));
    }

    // --- IC footprints (QFP-style quad pads and SOIC-style dual rows). ---
    for _ in 0..n(16.0) {
        let cx = rng.range(80.0, wf - 80.0);
        let cy = rng.range(80.0, hf - 80.0);
        let quad = rng.unit() < 0.55;
        let bw = rng.range(70.0, 140.0);
        let bh = if quad {
            rng.range(70.0, 140.0)
        } else {
            rng.range(26.0, 56.0)
        };
        silk.rect_outline(
            cx - bw * 0.5 - 8.0,
            cy - bh * 0.5 - 8.0,
            cx + bw * 0.5 + 8.0,
            cy + bh * 0.5 + 8.0,
            2.5,
        );
        let pitch = 12.0f32;
        let pin_len = 16.0f32;
        let pin_w = 6.0f32;
        if quad {
            let nx = (bw / pitch).floor().max(2.0) as usize;
            let ny = (bh / pitch).floor().max(2.0) as usize;
            for i in 0..nx {
                let x = cx - (nx as f32 - 1.0) * pitch * 0.5 + i as f32 * pitch;
                copper.rect(
                    x - pin_w * 0.5,
                    cy - bh * 0.5 - pin_len,
                    x + pin_w * 0.5,
                    cy - bh * 0.5,
                );
                copper.rect(
                    x - pin_w * 0.5,
                    cy + bh * 0.5,
                    x + pin_w * 0.5,
                    cy + bh * 0.5 + pin_len,
                );
            }
            for i in 0..ny {
                let y = cy - (ny as f32 - 1.0) * pitch * 0.5 + i as f32 * pitch;
                copper.rect(
                    cx - bw * 0.5 - pin_len,
                    y - pin_w * 0.5,
                    cx - bw * 0.5,
                    y + pin_w * 0.5,
                );
                copper.rect(
                    cx + bw * 0.5,
                    y - pin_w * 0.5,
                    cx + bw * 0.5 + pin_len,
                    y + pin_w * 0.5,
                );
            }
        } else {
            let nx = (bw / pitch).floor().max(2.0) as usize;
            for i in 0..nx {
                let x = cx - (nx as f32 - 1.0) * pitch * 0.5 + i as f32 * pitch;
                copper.rect(
                    x - pin_w * 0.5,
                    cy - bh * 0.5 - pin_len,
                    x + pin_w * 0.5,
                    cy - bh * 0.5,
                );
                copper.rect(
                    x - pin_w * 0.5,
                    cy + bh * 0.5,
                    x + pin_w * 0.5,
                    cy + bh * 0.5 + pin_len,
                );
            }
        }
        // Pin-1 marker dot
        silk.disc(cx - bw * 0.5 + 3.0, cy - bh * 0.5 + 5.0, 4.0);
    }

    // --- SMD passives: two pads + body outline. ---
    for _ in 0..n(130.0) {
        let cx = rng.range(10.0, wf - 10.0);
        let cy = rng.range(10.0, hf - 10.0);
        let vertical = rng.unit() < 0.5;
        let plen = rng.range(9.0, 14.0);
        let pw = rng.range(8.0, 12.0);
        let gap = rng.range(8.0, 16.0);
        if vertical {
            copper.rect(
                cx - pw * 0.5,
                cy - gap * 0.5 - plen,
                cx + pw * 0.5,
                cy - gap * 0.5,
            );
            copper.rect(
                cx - pw * 0.5,
                cy + gap * 0.5,
                cx + pw * 0.5,
                cy + gap * 0.5 + plen,
            );
            silk.rect_outline(
                cx - pw * 0.5 - 2.0,
                cy - gap * 0.5,
                cx + pw * 0.5 + 2.0,
                cy + gap * 0.5,
                1.8,
            );
        } else {
            copper.rect(
                cx - gap * 0.5 - plen,
                cy - pw * 0.5,
                cx - gap * 0.5,
                cy + pw * 0.5,
            );
            copper.rect(
                cx + gap * 0.5,
                cy - pw * 0.5,
                cx + gap * 0.5 + plen,
                cy + pw * 0.5,
            );
            silk.rect_outline(
                cx - gap * 0.5,
                cy - pw * 0.5 - 2.0,
                cx + gap * 0.5,
                cy + pw * 0.5 + 2.0,
                1.8,
            );
        }
    }

    // --- Silkscreen component outlines. ---
    for _ in 0..n(140.0) {
        let x = rng.range(0.0, wf - 20.0);
        let y = rng.range(0.0, hf - 20.0);
        let bw = rng.range(14.0, 60.0);
        let bh = rng.range(8.0, 36.0);
        silk.rect_outline(x, y, x + bw, y + bh, rng.range(1.8, 3.0));
    }

    // --- Block "text": 3x5 glyph-like pixel clusters. ---
    for _ in 0..n(110.0) {
        let x = rng.range(4.0, wf - 70.0);
        let y = rng.range(4.0, hf - 20.0);
        let chars = 2 + rng.below(5);
        for c in 0..chars {
            let gx = x + c as f32 * 11.0;
            for ry in 0..5 {
                for rx in 0..3 {
                    // deterministic-ish pseudo glyph with ~55% fill
                    if rng.unit() < 0.55 {
                        silk.rect(
                            gx + rx as f32 * 2.6,
                            y + ry as f32 * 2.6,
                            gx + rx as f32 * 2.6 + 2.1,
                            y + ry as f32 * 2.6 + 2.1,
                        );
                    }
                }
            }
        }
    }

    // --- Compose colours. ---
    let seed32 = seed as u32;
    let (gx, gy) = (rng.range(-0.5, 0.5), rng.range(-0.5, 0.5));
    let bg = [15.0f32, 58.0, 38.0];
    let cu = [64.0f32, 142.0, 92.0];
    let si = [232.0f32, 232.0, 222.0];
    let mut rgba = vec![0u8; w * h * 4];
    for y in 0..h {
        let fy = y as f32 / (h - 1).max(1) as f32 - 0.5;
        for x in 0..w {
            let fx = x as f32 / (w - 1).max(1) as f32 - 0.5;
            let i = y * w + x;
            let grad = (1.0 + gx * fx * 0.25 + gy * fy * 0.2).clamp(0.84, 1.16);
            let r2 = (fx * fx + fy * fy).min(1.0);
            let vig = 1.0 - 0.24 * r2;
            let shade = grad * vig;
            let n0 = hash01(x as u32, y as u32, seed32) * 2.0 - 1.0;
            let n1 = hash01(x as u32, y as u32, seed32 ^ 0x5bd1_e995) * 2.0 - 1.0;
            let n2 = hash01(x as u32, y as u32, seed32 ^ 0x27d4_eb2d) * 2.0 - 1.0;
            let tex = 0.9 + 0.2 * hash01(x as u32, y as u32, seed32 ^ 0x1656_67b1);
            let mut c = [bg[0] * shade, bg[1] * shade, bg[2] * shade];
            let cv = copper.v[i].clamp(0.0, 1.0);
            if cv > 0.0 {
                for ch in 0..3 {
                    c[ch] = c[ch] * (1.0 - cv) + cu[ch] * tex * shade * cv;
                }
            }
            let sv = silk.v[i].clamp(0.0, 1.0);
            if sv > 0.0 {
                for ch in 0..3 {
                    c[ch] = c[ch] * (1.0 - sv) + si[ch] * shade * sv;
                }
            }
            let nz = [n0, n1, n2];
            let o = i * 4;
            for ch in 0..3 {
                rgba[o + ch] = (c[ch] + nz[ch] * 7.0).round().clamp(0.0, 255.0) as u8;
            }
            rgba[o + 3] = 255;
        }
    }
    RgbaImage {
        width,
        height,
        rgba,
    }
}

/// Smooth, low-texture field: a sum of broad Gaussian blobs and slow
/// sinusoids. It has plenty of gradient energy for phase correlation but no
/// FAST corners, so feature alignment falls back to the phase-correlation path.
pub fn smooth_texture(width: u32, height: u32, seed: u64) -> RgbaImage {
    let (w, h) = (width as usize, height as usize);
    let (wf, hf) = (w as f32, h as f32);
    let mut rng = Rng::new(seed ^ 0xA5A5_5A5A);
    let mut blobs: Vec<(f32, f32, f32, f32, [f32; 3])> = Vec::new();
    for _ in 0..34 {
        let amp = if rng.unit() < 0.5 {
            rng.range(90.0, 140.0)
        } else {
            rng.range(15.0, 45.0)
        };
        blobs.push((
            rng.range(0.0, wf),
            rng.range(0.0, hf),
            rng.range(22.0, 55.0),
            amp,
            [
                rng.range(0.6, 1.2),
                rng.range(0.6, 1.2),
                rng.range(0.6, 1.2),
            ],
        ));
    }
    let kx = rng.range(1.0, 2.0) * TAU / wf;
    let ky = rng.range(1.0, 2.0) * TAU / hf;
    let ph = rng.range(0.0, TAU);
    let base = [70.0f32, 96.0, 112.0];
    let mut rgba = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let mut c = [
                base[0] + 14.0 * (kx * px + ky * py + ph).sin(),
                base[1] + 14.0 * (kx * px * 1.3 - ky * py + ph * 0.7).cos(),
                base[2] + 14.0 * (kx * px - ky * py * 1.1 + ph * 0.3).sin(),
            ];
            for &(bx, by, sigma, amp, tint) in &blobs {
                let dx = px - bx;
                let dy = py - by;
                let g = amp * (-(dx * dx + dy * dy) / (2.0 * sigma * sigma)).exp();
                for ch in 0..3 {
                    c[ch] += g * tint[ch];
                }
            }
            let o = (y * w + x) * 4;
            for ch in 0..3 {
                rgba[o + ch] = c[ch].round().clamp(0.0, 255.0) as u8;
            }
            rgba[o + 3] = 255;
        }
    }
    RgbaImage {
        width,
        height,
        rgba,
    }
}

/// Ground-truth transform mapping tile pixel-centre coordinates to board
/// pixel-centre coordinates for [`crop_tile`].
///
/// `T = translate(center) * rotate(rotation_deg) * scale(zoom) * translate(-tile_centre)`.
pub fn tile_to_board_matrix(
    center_x: f64,
    center_y: f64,
    tile_w: u32,
    tile_h: u32,
    rotation_deg: f64,
    zoom: f64,
) -> [[f64; 3]; 3] {
    let (sr, cr) = rotation_deg.to_radians().sin_cos();
    let ccx = (tile_w as f64 - 1.0) * 0.5;
    let ccy = (tile_h as f64 - 1.0) * 0.5;
    let a = zoom * cr;
    let b = -zoom * sr;
    let c = zoom * sr;
    let d = zoom * cr;
    [
        [a, b, center_x - (a * ccx + b * ccy)],
        [c, d, center_y - (c * ccx + d * ccy)],
        [0.0, 0.0, 1.0],
    ]
}

/// Crop a `tile_w x tile_h` tile from `board` as if a camera centred at
/// `(center_x, center_y)` (board pixel coordinates) were rotated by
/// `rotation_deg`, zoomed by `zoom` and exposed by `exposure` (RGB multiplier).
///
/// The exact mapping is documented on [`tile_to_board_matrix`]; resampling is
/// bilinear. Out-of-board samples clamp to the board edge. Output is opaque.
#[allow(clippy::too_many_arguments)]
pub fn crop_tile(
    board: &RgbaImage,
    center_x: f64,
    center_y: f64,
    tile_w: u32,
    tile_h: u32,
    rotation_deg: f64,
    zoom: f32,
    exposure: f32,
) -> RgbaImage {
    // tile -> board: p = center + zoom * R(rot) * (tile - tile_centre)
    let (sr, cr) = rotation_deg.to_radians().sin_cos();
    let z = zoom as f64;
    let ccx = (tile_w as f64 - 1.0) * 0.5;
    let ccy = (tile_h as f64 - 1.0) * 0.5;
    let (bw, bh) = (board.width as usize, board.height as usize);
    let mut rgba = vec![0u8; tile_w as usize * tile_h as usize * 4];
    for ty in 0..tile_h {
        for tx in 0..tile_w {
            let dx = tx as f64 - ccx;
            let dy = ty as f64 - ccy;
            let u = center_x + z * (cr * dx - sr * dy);
            let v = center_y + z * (sr * dx + cr * dy);
            let u = u.clamp(0.0, (bw - 1) as f64);
            let v = v.clamp(0.0, (bh - 1) as f64);
            let x0 = u.floor() as usize;
            let y0 = v.floor() as usize;
            let x1 = (x0 + 1).min(bw - 1);
            let y1 = (y0 + 1).min(bh - 1);
            let fx = (u - x0 as f64) as f32;
            let fy = (v - y0 as f64) as f32;
            let o = (ty as usize * tile_w as usize + tx as usize) * 4;
            for ch in 0..3 {
                let a = board.rgba[(y0 * bw + x0) * 4 + ch] as f32 * (1.0 - fx)
                    + board.rgba[(y0 * bw + x1) * 4 + ch] as f32 * fx;
                let b = board.rgba[(y1 * bw + x0) * 4 + ch] as f32 * (1.0 - fx)
                    + board.rgba[(y1 * bw + x1) * 4 + ch] as f32 * fx;
                let val = (a * (1.0 - fy) + b * fy) * exposure;
                rgba[o + ch] = val.round().clamp(0.0, 255.0) as u8;
            }
            rgba[o + 3] = 255;
        }
    }
    RgbaImage {
        width: tile_w,
        height: tile_h,
        rgba,
    }
}
