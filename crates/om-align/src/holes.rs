//! Circular hole / via / mounting-hole detection.

use serde::{Deserialize, Serialize};

use crate::image::{luma_rgba, RgbaImage};
use crate::mask::fill_holes;

/// Semantic class of a detected hole (size heuristic).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum HoleKind {
    /// Medium plated through-hole (component lead / header pin).
    ThroughHole,
    /// Small via.
    Via,
    /// Large mounting hole.
    MountingHole,
}

/// Configuration for [`detect_holes`].
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct HoleDetectionConfig {
    /// Minimum hole radius in **full-resolution** pixels. Default `3.0`.
    pub min_radius_px: f32,
    /// Maximum hole radius in **full-resolution** pixels. Default `80.0`.
    pub max_radius_px: f32,
    /// Cap on returned holes (highest confidence kept). Default `64`.
    pub max_holes: usize,
    /// `true` (default): holes are darker than their surroundings (drilled
    /// holes, vias). `false`: holes are brighter than their surroundings.
    pub dark_on_light: bool,
}

impl Default for HoleDetectionConfig {
    fn default() -> Self {
        Self {
            min_radius_px: 3.0,
            max_radius_px: 80.0,
            max_holes: 64,
            dark_on_light: true,
        }
    }
}

/// A detected circular feature. `position` is in full-resolution image
/// coordinates (pixel centres at `i + 0.5`), `radius` in full-resolution
/// pixels.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DetectedHole {
    /// Centre in full-resolution continuous image coordinates.
    pub position: [f64; 2],
    /// Radius in full-resolution pixels.
    pub radius: f32,
    /// Size-based class guess (see [`HoleKind`]).
    pub kind: HoleKind,
    /// Detection quality in `0..=1` from circularity and fill ratio.
    pub confidence: f32,
}

/// Longest side used for detection (downscaled from the input).
const MAX_DETECT_LONG: usize = 2400;
/// Local-adaptive threshold: darker than `mean - max(K_STD * std, MIN_CONTRAST)`.
const K_STD: f64 = 1.8;
const MIN_CONTRAST: f64 = 8.0;

/// Detect circular through-holes / vias / mounting holes.
///
/// The image is converted to luma and box-downscaled so its long side is at
/// most 2400 px (i.e. full resolution for typical 2-5 MP scans); positions and
/// radii are returned in full-resolution pixels.
///
/// Pipeline per polarity (see [`HoleDetectionConfig::dark_on_light`]):
/// 1. Local-adaptive threshold using a box window of ~1.5x the maximum hole
///    radius: `gray < mean - 1.8*std` (or `>` for bright-on-dark), with a
///    minimum contrast of 8 levels. The local mean/std are computed twice
///    with 0.8-sigma clipping in between, so large dark/bright objects that
///    merely overlap the window (IC bodies, connectors) cannot mask a nearby
///    hole's contrast. Works on dark board and light mat without any global
///    threshold.
/// 2. Fill enclosed bright regions, which makes specular / bright-centred
///    filled holes solid discs.
/// 3. 8-connected components; require circular shape (moment roundness at
///    least 0.55, bounding-box fill at least 0.48, bbox aspect at most 1.8)
///    and a radius within `min_radius_px..=max_radius_px`. Large boxes (fill
///    above 0.88 with radius >= 3.5 px) are rejected as square, not circular.
/// 4. Refined centre and radius from a least-squares (Kasa) circle fit on the
///    component boundary, falling back to the area-equivalent circle when the
///    fit is unstable.
/// 5. Size-based classification ([`HoleKind`]) and confidence from roundness
///    and fill ratio; the `max_holes` best are kept and returned sorted by
///    position (row-major).
///
/// Transparent pixels (alpha < 128) are ignored. Returns an empty vector for
/// invalid configs or images with no circular candidates.
pub fn detect_holes(image: &RgbaImage, cfg: &HoleDetectionConfig) -> Vec<DetectedHole> {
    if image.validate().is_err() {
        return Vec::new();
    }
    if !cfg.min_radius_px.is_finite()
        || !cfg.max_radius_px.is_finite()
        || cfg.min_radius_px < 0.0
        || cfg.max_radius_px <= cfg.min_radius_px
        || cfg.max_holes == 0
    {
        return Vec::new();
    }
    let (w, h) = (image.width as usize, image.height as usize);
    let long = w.max(h);
    let kd = long.div_ceil(MAX_DETECT_LONG).max(1);
    let ww = w.div_ceil(kd);
    let wh = h.div_ceil(kd);

    // Box-downscaled luma + validity (alpha majority).
    let mut gray = vec![0f32; ww * wh];
    let mut valid = vec![false; ww * wh];
    for wy in 0..wh {
        let y0 = wy * kd;
        let y1 = (y0 + kd).min(h);
        for wx in 0..ww {
            let x0 = wx * kd;
            let x1 = (x0 + kd).min(w);
            let mut sum = 0.0f64;
            let mut asum = 0u32;
            let mut cnt = 0u32;
            for y in y0..y1 {
                for x in x0..x1 {
                    let i = (y * w + x) * 4;
                    sum += luma_rgba(&image.rgba[i..i + 4]) as f64;
                    asum += image.rgba[i + 3] as u32;
                    cnt += 1;
                }
            }
            if cnt > 0 {
                gray[wy * ww + wx] = (sum / cnt as f64) as f32;
                valid[wy * ww + wx] = asum >= 128 * cnt;
            }
        }
    }

    // Local statistics via integral images, in two passes. Pass 1 computes
    // mean / std over the box window and clips pixels that deviate by more
    // than 0.8 sigma; pass 2 recomputes mean / std on the clipped image and
    // thresholds against that. The sigma clipping keeps large dark or bright
    // objects that merely overlap the window (IC bodies, connectors, large
    // pads next to a hole) from masking the hole's contrast.
    let stride = ww + 1;
    let build_integrals = |src: &[f32]| -> (Vec<f64>, Vec<f64>) {
        let mut s = vec![0.0f64; stride * (wh + 1)];
        let mut q = vec![0.0f64; stride * (wh + 1)];
        for y in 0..wh {
            let mut row_s = 0.0;
            let mut row_q = 0.0;
            for x in 0..ww {
                let g = src[y * ww + x] as f64;
                row_s += g;
                row_q += g * g;
                s[(y + 1) * stride + x + 1] = s[y * stride + x + 1] + row_s;
                q[(y + 1) * stride + x + 1] = q[y * stride + x + 1] + row_q;
            }
        }
        (s, q)
    };
    let rect = |integral: &[f64], x0: usize, y0: usize, x1: usize, y1: usize| -> f64 {
        integral[(y1 + 1) * stride + x1 + 1]
            - integral[y0 * stride + x1 + 1]
            - integral[(y1 + 1) * stride + x0]
            + integral[y0 * stride + x0]
    };
    let local_mean_std =
        |is: &[f64], iq: &[f64], x0: usize, y0: usize, x1: usize, y1: usize| -> (f64, f64) {
            let n = ((x1 - x0 + 1) * (y1 - y0 + 1)) as f64;
            let mean = rect(is, x0, y0, x1, y1) / n;
            let var = (rect(iq, x0, y0, x1, y1) / n - mean * mean).max(0.0);
            (mean, var.sqrt())
        };

    let max_r_work = cfg.max_radius_px as f64 / kd as f64;
    let win = ((max_r_work * 1.5).ceil() as i64 + 3).max(8);
    const CLIP_SIGMA: f64 = 0.8;

    let (isum, isq) = build_integrals(&gray);
    let mut clipped = vec![0f32; ww * wh];
    for y in 0..wh {
        let y0 = (y as i64 - win).max(0) as usize;
        let y1 = ((y as i64 + win).min(wh as i64 - 1)) as usize;
        for x in 0..ww {
            let x0 = (x as i64 - win).max(0) as usize;
            let x1 = ((x as i64 + win).min(ww as i64 - 1)) as usize;
            let (mean, std) = local_mean_std(&isum, &isq, x0, y0, x1, y1);
            let g = gray[y * ww + x] as f64;
            let lo = mean - CLIP_SIGMA * std;
            let hi = mean + CLIP_SIGMA * std;
            clipped[y * ww + x] = g.clamp(lo, hi) as f32;
        }
    }
    drop(isum);
    drop(isq);
    let (isum, isq) = build_integrals(&clipped);

    let mut mask = vec![0u8; ww * wh];
    for y in 0..wh {
        let y0 = (y as i64 - win).max(0) as usize;
        let y1 = ((y as i64 + win).min(wh as i64 - 1)) as usize;
        for x in 0..ww {
            let idx = y * ww + x;
            if !valid[idx] {
                continue;
            }
            let x0 = (x as i64 - win).max(0) as usize;
            let x1 = ((x as i64 + win).min(ww as i64 - 1)) as usize;
            let (mean, std) = local_mean_std(&isum, &isq, x0, y0, x1, y1);
            let delta = (K_STD * std).max(MIN_CONTRAST);
            let g = gray[idx] as f64;
            let hit = if cfg.dark_on_light {
                g < mean - delta
            } else {
                g > mean + delta
            };
            if hit {
                mask[idx] = 1;
            }
        }
    }
    if cfg.dark_on_light {
        // Bright centres inside a dark ring become part of the disc.
        fill_holes(&mut mask, ww, wh);
    }

    // 8-connected components.
    let mut label = vec![0u32; ww * wh];
    let mut next_id = 0u32;
    let mut candidates: Vec<DetectedHole> = Vec::new();
    let mut members: Vec<usize> = Vec::new();
    for start in 0..ww * wh {
        if mask[start] == 0 || label[start] != 0 {
            continue;
        }
        next_id += 1;
        let id = next_id;
        label[start] = id;
        members.clear();
        members.push(start);
        let mut head = 0;
        while head < members.len() {
            let idx = members[head];
            head += 1;
            let x = (idx % ww) as i64;
            let y = (idx / ww) as i64;
            for dy in -1i64..=1 {
                for dx in -1i64..=1 {
                    if dx == 0 && dy == 0 {
                        continue;
                    }
                    let nx = x + dx;
                    let ny = y + dy;
                    if nx < 0 || ny < 0 || nx >= ww as i64 || ny >= wh as i64 {
                        continue;
                    }
                    let n = ny as usize * ww + nx as usize;
                    if mask[n] != 0 && label[n] == 0 {
                        label[n] = id;
                        members.push(n);
                    }
                }
            }
        }
        let area = members.len();
        if area < 4 {
            continue;
        }
        let mut sx = 0.0f64;
        let mut sy = 0.0f64;
        let (mut minx, mut maxx, mut miny, mut maxy) = (usize::MAX, 0usize, usize::MAX, 0usize);
        for &idx in &members {
            let x = idx % ww;
            let y = idx / ww;
            sx += x as f64 + 0.5;
            sy += y as f64 + 0.5;
            minx = minx.min(x);
            maxx = maxx.max(x);
            miny = miny.min(y);
            maxy = maxy.max(y);
        }
        let cx = sx / area as f64;
        let cy = sy / area as f64;
        let mut sxx = 0.0f64;
        let mut sxy = 0.0f64;
        let mut syy = 0.0f64;
        for &idx in &members {
            let dx = (idx % ww) as f64 + 0.5 - cx;
            let dy = (idx / ww) as f64 + 0.5 - cy;
            sxx += dx * dx;
            sxy += dx * dy;
            syy += dy * dy;
        }
        sxx /= area as f64;
        sxy /= area as f64;
        syy /= area as f64;
        let tr = sxx + syy;
        let disc = ((sxx - syy).powi(2) + 4.0 * sxy * sxy).sqrt();
        let l1 = 0.5 * (tr + disc);
        let l2 = (0.5 * (tr - disc)).max(0.0);
        if l1 <= 0.0 {
            continue;
        }
        let roundness = (l2 / l1).sqrt(); // 1 = isotropic, 0 = line
        if roundness < 0.55 {
            continue;
        }
        let bw = maxx - minx + 1;
        let bh = maxy - miny + 1;
        let aspect = bw.max(bh) as f64 / bw.min(bh) as f64;
        if aspect > 1.8 {
            continue;
        }
        let extent = area as f64 / (bw * bh) as f64;
        if extent < 0.48 {
            continue;
        }

        let r_area = (area as f64 / std::f64::consts::PI).sqrt();
        // A filled square / rectangle fills its bounding box ~100 %; real
        // discs stay near pi/4 (~0.785). Reject boxy shapes once they are big
        // enough for the difference to be meaningful (IC bodies, pads, ...).
        if r_area >= 3.5 && extent > 0.88 {
            continue;
        }

        // Kasa circle fit on the 4-neighbour boundary pixels.
        let mut bpts: Vec<[f64; 2]> = Vec::new();
        for &idx in &members {
            let x = idx % ww;
            let y = idx / ww;
            let edge = x == 0
                || y == 0
                || x + 1 == ww
                || y + 1 == wh
                || label[idx - 1] != id
                || label[idx + 1] != id
                || label[idx - ww] != id
                || label[idx + ww] != id;
            if edge {
                bpts.push([x as f64 + 0.5, y as f64 + 0.5]);
            }
        }
        let mut center = [cx, cy];
        let mut radius = r_area;
        // Pixel-centre circle fits are biased inward on tiny blobs (only a few
        // pixels across), so use the area-equivalent circle there.
        if r_area >= 3.0 && bpts.len() >= 6 {
            if let Some((c, r)) = kasa_circle(&bpts) {
                let center_ok = c[0] >= minx as f64 - 1.5
                    && c[0] <= maxx as f64 + 2.5
                    && c[1] >= miny as f64 - 1.5
                    && c[1] <= maxy as f64 + 2.5;
                if r.is_finite() && r >= 0.6 * r_area && r <= 1.4 * r_area && center_ok {
                    center = c;
                    radius = r;
                }
            }
        }

        let radius_full = radius * kd as f64;
        if radius_full < cfg.min_radius_px as f64 || radius_full > cfg.max_radius_px as f64 {
            continue;
        }
        let confidence = (0.5 * roundness + 0.5 * (extent / (std::f64::consts::FRAC_PI_4)).min(1.0))
            .clamp(0.0, 1.0) as f32;
        candidates.push(DetectedHole {
            position: [center[0] * kd as f64, center[1] * kd as f64],
            radius: radius_full as f32,
            kind: HoleKind::ThroughHole,
            confidence,
        });
    }

    // Keep the best `max_holes`, then sort deterministically by position.
    candidates.sort_by(|a, b| {
        b.confidence
            .partial_cmp(&a.confidence)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                b.radius
                    .partial_cmp(&a.radius)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });
    candidates.truncate(cfg.max_holes);
    classify_holes(&mut candidates, long as f64);
    candidates.sort_by(|a, b| {
        (a.position[1], a.position[0])
            .partial_cmp(&(b.position[1], b.position[0]))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    candidates
}

/// Least-squares circle fit (Kasa): returns `(centre, radius)`.
fn kasa_circle(pts: &[[f64; 2]]) -> Option<([f64; 2], f64)> {
    let mut m = [[0.0f64; 3]; 3]; // normal matrix
    let mut rhs = [0.0f64; 3];
    for p in pts {
        let (x, y) = (p[0], p[1]);
        let z = x * x + y * y;
        let row = [x, y, 1.0];
        for i in 0..3 {
            for j in 0..3 {
                m[i][j] += row[i] * row[j];
            }
            rhs[i] += row[i] * z;
        }
    }
    let sol = solve3(m, rhs)?;
    let (a, b, c) = (sol[0] * 0.5, sol[1] * 0.5, sol[2]);
    let r2 = a * a + b * b + c;
    if !r2.is_finite() || r2 <= 0.0 {
        return None;
    }
    Some(([a, b], r2.sqrt()))
}

/// Solve a 3x3 linear system with partial pivoting.
fn solve3(mut a: [[f64; 3]; 3], mut b: [f64; 3]) -> Option<[f64; 3]> {
    for col in 0..3 {
        let mut piv = col;
        for r in col + 1..3 {
            if a[r][col].abs() > a[piv][col].abs() {
                piv = r;
            }
        }
        if a[piv][col].abs() < 1e-12 {
            return None;
        }
        a.swap(col, piv);
        b.swap(col, piv);
        let d = a[col][col];
        for r in col + 1..3 {
            let f = a[r][col] / d;
            for c in col..3 {
                a[r][c] -= f * a[col][c];
            }
            b[r] -= f * b[col];
        }
    }
    let mut x = [0.0f64; 3];
    for r in (0..3).rev() {
        let mut s = b[r];
        for c in r + 1..3 {
            s -= a[r][c] * x[c];
        }
        x[r] = s / a[r][r];
        if !x[r].is_finite() {
            return None;
        }
    }
    Some(x)
}

/// Size-based classification. Radii are split into one, two or three classes:
/// near-uniform radii are all [`HoleKind::ThroughHole`]; two distinct sizes
/// become small = Via, large = ThroughHole; three or more distinct sizes are
/// clustered with 1-D k-means into Via / ThroughHole / MountingHole.
fn classify_holes(holes: &mut [DetectedHole], long_side: f64) {
    let n = holes.len();
    if n == 0 {
        return;
    }
    let mut radii: Vec<f64> = holes.iter().map(|h| h.radius as f64).collect();
    radii.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let min = radii[0];
    let max = radii[n - 1];
    if n == 1 {
        holes[0].kind = if min >= 12.0 && min >= 0.012 * long_side {
            HoleKind::MountingHole
        } else {
            HoleKind::ThroughHole
        };
        return;
    }
    if max < 1.8 * min {
        for h in holes.iter_mut() {
            h.kind = HoleKind::ThroughHole;
        }
        return;
    }
    if max < 2.6 * min {
        let thr = (min * max).sqrt();
        for h in holes.iter_mut() {
            h.kind = if (h.radius as f64) <= thr {
                HoleKind::Via
            } else {
                HoleKind::ThroughHole
            };
        }
        return;
    }
    // Three-means on the radii.
    let mut centers = [min, radii[n / 2], max];
    let mut assign = vec![0usize; n];
    for _ in 0..25 {
        let mut changed = false;
        for (i, &r) in radii.iter().enumerate() {
            let mut best = 0;
            let mut best_d = f64::INFINITY;
            for (c, &cv) in centers.iter().enumerate() {
                let d = (r - cv).abs();
                if d < best_d {
                    best_d = d;
                    best = c;
                }
            }
            if assign[i] != best {
                assign[i] = best;
                changed = true;
            }
        }
        let mut sums = [0.0f64; 3];
        let mut counts = [0usize; 3];
        for (i, &r) in radii.iter().enumerate() {
            sums[assign[i]] += r;
            counts[assign[i]] += 1;
        }
        for c in 0..3 {
            if counts[c] > 0 {
                centers[c] = sums[c] / counts[c] as f64;
            }
        }
        if !changed {
            break;
        }
    }
    centers.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let separated = centers[1] > centers[0] * 1.15 && centers[2] > centers[1] * 1.15;
    for h in holes.iter_mut() {
        let r = h.radius as f64;
        h.kind = if !separated {
            // Fall back to a two-class split.
            if r <= (min * max).sqrt() {
                HoleKind::Via
            } else {
                HoleKind::ThroughHole
            }
        } else {
            let mut best = 0;
            let mut best_d = f64::INFINITY;
            for (c, &cv) in centers.iter().enumerate() {
                let d = (r - cv).abs();
                if d < best_d {
                    best_d = d;
                    best = c;
                }
            }
            match best {
                0 => HoleKind::Via,
                1 => HoleKind::ThroughHole,
                _ => HoleKind::MountingHole,
            }
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disc(img: &mut RgbaImage, cx: f64, cy: f64, r: f64, color: [u8; 4]) {
        let (w, h) = (img.width as i64, img.height as i64);
        for y in 0..h {
            for x in 0..w {
                let dx = x as f64 + 0.5 - cx;
                let dy = y as f64 + 0.5 - cy;
                if dx * dx + dy * dy <= r * r {
                    img.set(x as u32, y as u32, color);
                }
            }
        }
    }

    #[test]
    fn finds_dark_discs_on_light_and_dark_background() {
        for &(bg, label) in &[
            ([210u8, 208, 200, 255], "light"),
            ([30u8, 96, 52, 255], "dark-green"),
        ] {
            let mut img = RgbaImage::filled(900, 700, bg).unwrap();
            let truth = [
                (200.0, 180.0, 24.0),
                (600.0, 200.0, 12.0),
                (430.0, 420.0, 6.0),
                (250.0, 520.0, 5.0),
                (700.0, 540.0, 16.0),
            ];
            for &(cx, cy, r) in &truth {
                // Annular ring is brighter than both backgrounds, so only the
                // dark disc itself falls below the local-adaptive threshold.
                disc(&mut img, cx, cy, r + 3.0, [238, 238, 228, 255]);
                disc(&mut img, cx, cy, r, [16, 16, 18, 255]);
            }
            let holes = detect_holes(
                &img,
                &HoleDetectionConfig {
                    min_radius_px: 3.0,
                    max_radius_px: 60.0,
                    max_holes: 32,
                    dark_on_light: true,
                },
            );
            assert_eq!(holes.len(), truth.len(), "{label}: {holes:?}");
            for &(cx, cy, r) in &truth {
                let best = holes
                    .iter()
                    .map(|h| ((h.position[0] - cx).powi(2) + (h.position[1] - cy).powi(2)).sqrt())
                    .fold(f64::INFINITY, f64::min);
                assert!(best < 1.5, "{label}: hole at ({cx},{cy}) err {best}");
                let best_r = holes
                    .iter()
                    .min_by(|a, b| {
                        let da = (a.position[0] - cx).powi(2) + (a.position[1] - cy).powi(2);
                        let db = (b.position[0] - cx).powi(2) + (b.position[1] - cy).powi(2);
                        da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
                    })
                    .unwrap();
                assert!(
                    (best_r.radius as f64 - r).abs() < 2.0,
                    "{label}: radius {r} vs {} in {holes:?}",
                    best_r.radius
                );
            }
            // Largest is a mounting hole, smallest a via.
            let biggest = holes
                .iter()
                .max_by(|a, b| a.radius.partial_cmp(&b.radius).unwrap());
            assert_eq!(biggest.unwrap().kind, HoleKind::MountingHole);
            let smallest = holes
                .iter()
                .min_by(|a, b| a.radius.partial_cmp(&b.radius).unwrap());
            assert_eq!(smallest.unwrap().kind, HoleKind::Via);
        }
    }

    #[test]
    fn bright_center_is_filled() {
        let mut img = RgbaImage::filled(400, 300, [210, 210, 205, 255]).unwrap();
        disc(&mut img, 200.0, 150.0, 18.0, [20, 20, 22, 255]);
        // Specular highlight in the middle of the hole.
        disc(&mut img, 200.0, 150.0, 6.0, [235, 235, 235, 255]);
        let holes = detect_holes(&img, &HoleDetectionConfig::default());
        assert_eq!(holes.len(), 1, "{holes:?}");
        assert!((holes[0].radius - 18.0).abs() < 2.0);
        assert!((holes[0].position[0] - 200.0).abs() < 1.0);
        assert!((holes[0].position[1] - 150.0).abs() < 1.0);
    }

    #[test]
    fn empty_image_has_no_holes() {
        let img = RgbaImage::filled(400, 300, [120, 120, 120, 255]).unwrap();
        assert!(detect_holes(&img, &HoleDetectionConfig::default()).is_empty());
    }
}
