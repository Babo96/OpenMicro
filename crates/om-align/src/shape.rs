//! Shape-based alignment: silhouette moments, contour ICP and mask IoU.

use crate::align::AlignConfig;
use crate::mask::BoardMask;
use crate::transform::{solve_similarity, MirrorTransform};
use crate::AlignError;

/// Long side of the downscaled working masks (pixels).
pub(crate) const TARGET_LONG: u32 = 640;
/// Minimum shape IoU for a shape pose to be accepted.
pub(crate) const MIN_SHAPE_IOU: f64 = 0.80;
const MAX_CONTOUR_POINTS: usize = 300;

/// Downscaled board mask with geometric summary used by shape alignment.
pub(crate) struct WorkMask {
    pub k: u32,
    pub w: usize,
    pub h: usize,
    pub data: Vec<u8>,
    pub area: usize,
    /// Centroid in continuous working coordinates (pixel centres at +0.5).
    pub centroid: [f64; 2],
    /// Principal-axis orientation in radians, range `(-pi/2, pi/2]`.
    pub orientation: f64,
    /// Sub-sampled boundary pixels in continuous working coordinates.
    pub contour: Vec<[f64; 2]>,
}

/// Result of a shape pose search (before acceptance thresholds).
#[derive(Clone, Debug)]
pub(crate) struct ShapeFit {
    /// Full-resolution back -> front transform.
    pub transform: MirrorTransform,
    /// Mask IoU at working resolution under `transform`.
    pub iou: f64,
    /// Trimmed contour correspondence pairs in full-resolution pixels.
    pub pairs: Vec<([f64; 2], [f64; 2])>,
    /// RMS contour distance of the inlier pairs, full-resolution pixels.
    pub rms_px: f64,
    /// Number of contour correspondences kept after trimming.
    pub inliers: usize,
}

impl ShapeFit {
    pub fn accepted(&self, cfg: &AlignConfig) -> bool {
        self.iou >= MIN_SHAPE_IOU && self.transform_ok(cfg)
    }

    fn transform_ok(&self, cfg: &AlignConfig) -> bool {
        let s = self.transform.scale;
        let s_ok = s >= cfg.min_scale as f64 * 0.995 && s <= cfg.max_scale as f64 * 1.005;
        let r_ok = cfg.max_rotation_deg >= 180.0 - 1e-6
            || self.transform.rotation_deg.abs() <= cfg.max_rotation_deg as f64 + 1e-3;
        s_ok && r_ok
    }
}

/// Build working-resolution masks for both sides with one shared integer
/// downscale factor so that working coordinates are uniform on both sides.
pub(crate) fn build_work_masks(front: &BoardMask, back: &BoardMask) -> (WorkMask, WorkMask) {
    let longest = front
        .width
        .max(front.height)
        .max(back.width)
        .max(back.height);
    let k = longest.div_ceil(TARGET_LONG).max(1);
    (build_work_mask(front, k), build_work_mask(back, k))
}

fn build_work_mask(mask: &BoardMask, k: u32) -> WorkMask {
    let fw = mask.width as usize;
    let fh = mask.height as usize;
    let w = (mask.width as usize).div_ceil(k as usize);
    let h = (mask.height as usize).div_ceil(k as usize);
    let kk = k as usize;
    let mut data = vec![0u8; w * h];
    for wy in 0..h {
        let y0 = wy * kk;
        let y1 = (y0 + kk).min(fh);
        for wx in 0..w {
            let x0 = wx * kk;
            let x1 = (x0 + kk).min(fw);
            if x0 >= x1 || y0 >= y1 {
                continue;
            }
            let mut fg = 0usize;
            for y in y0..y1 {
                let row = y * fw;
                for x in x0..x1 {
                    if mask.data[row + x] != 0 {
                        fg += 1;
                    }
                }
            }
            let total = (x1 - x0) * (y1 - y0);
            if fg * 2 >= total {
                data[wy * w + wx] = 1;
            }
        }
    }
    // Moments over foreground pixels (continuous coordinates).
    let mut area = 0usize;
    let mut sum = [0.0f64; 2];
    for y in 0..h {
        for x in 0..w {
            if data[y * w + x] != 0 {
                area += 1;
                sum[0] += x as f64 + 0.5;
                sum[1] += y as f64 + 0.5;
            }
        }
    }
    let mut centroid = [0.0, 0.0];
    if area > 0 {
        centroid = [sum[0] / area as f64, sum[1] / area as f64];
    }
    let mut cov = [0.0f64; 3]; // xx, xy, yy
    for y in 0..h {
        for x in 0..w {
            if data[y * w + x] != 0 {
                let dx = x as f64 + 0.5 - centroid[0];
                let dy = y as f64 + 0.5 - centroid[1];
                cov[0] += dx * dx;
                cov[1] += dx * dy;
                cov[2] += dy * dy;
            }
        }
    }
    let orientation = if area > 1 {
        0.5 * (2.0 * cov[1]).atan2(cov[0] - cov[2])
    } else {
        0.0
    };
    // Boundary pixels (4-neighbourhood), sub-sampled to <= MAX_CONTOUR_POINTS.
    let mut boundary: Vec<[f64; 2]> = Vec::new();
    for y in 0..h {
        for x in 0..w {
            if data[y * w + x] == 0 {
                continue;
            }
            let is_edge = x == 0
                || y == 0
                || x + 1 == w
                || y + 1 == h
                || data[y * w + x - 1] == 0
                || data[y * w + x + 1] == 0
                || data[(y - 1) * w + x] == 0
                || data[(y + 1) * w + x] == 0;
            if is_edge {
                boundary.push([x as f64 + 0.5, y as f64 + 0.5]);
            }
        }
    }
    let contour = if boundary.len() <= MAX_CONTOUR_POINTS {
        boundary
    } else {
        let stride = boundary.len().div_ceil(MAX_CONTOUR_POINTS);
        boundary.into_iter().step_by(stride).collect()
    };
    WorkMask {
        k,
        w,
        h,
        data,
        area,
        centroid,
        orientation,
        contour,
    }
}

/// Express a full-resolution transform in working coordinates (k times
/// smaller pixels).
pub(crate) fn to_work(t_full: &MirrorTransform, k: u32) -> Option<MirrorTransform> {
    let m = &t_full.matrix;
    let kf = k as f64;
    MirrorTransform::from_matrix([
        [m[0][0], m[0][1], m[0][2] / kf],
        [m[1][0], m[1][1], m[1][2] / kf],
        [0.0, 0.0, 1.0],
    ])
    .ok()
}

/// Express a working-coordinate transform at full resolution.
fn from_work(t_work: &MirrorTransform, k: u32) -> Option<MirrorTransform> {
    let m = &t_work.matrix;
    let kf = k as f64;
    MirrorTransform::from_matrix([
        [m[0][0], m[0][1], m[0][2] * kf],
        [m[1][0], m[1][1], m[1][2] * kf],
        [0.0, 0.0, 1.0],
    ])
    .ok()
}

/// Mask IoU between the front mask and the transformed back mask, evaluated
/// at working resolution.
pub(crate) fn iou_work(front: &WorkMask, back: &WorkMask, t_work: &MirrorTransform) -> f64 {
    let inv = match t_work.invert() {
        Ok(t) => t,
        Err(_) => return 0.0,
    };
    let bw = back.w as i64;
    let bh = back.h as i64;
    let mut inter = 0usize;
    let m = &inv.matrix;
    for y in 0..front.h {
        let py = y as f64 + 0.5;
        let row = y * front.w;
        for x in 0..front.w {
            if front.data[row + x] == 0 {
                continue;
            }
            let px = x as f64 + 0.5;
            let bx = (m[0][0] * px + m[0][1] * py + m[0][2]).floor();
            let by = (m[1][0] * px + m[1][1] * py + m[1][2]).floor();
            if bx >= 0.0 && by >= 0.0 && (bx as i64) < bw && (by as i64) < bh {
                let idx = by as usize * back.w + bx as usize;
                if back.data[idx] != 0 {
                    inter += 1;
                }
            }
        }
    }
    let scale2 = t_work.determinant().abs();
    let union = front.area as f64 + back.area as f64 * scale2 - inter as f64;
    if union <= 0.0 {
        0.0
    } else {
        (inter as f64 / union).clamp(0.0, 1.0)
    }
}

fn nearest_dist(q: [f64; 2], pts: &[[f64; 2]]) -> (usize, f64) {
    let mut best = usize::MAX;
    let mut best_d2 = f64::INFINITY;
    for (j, p) in pts.iter().enumerate() {
        let dx = p[0] - q[0];
        let dy = p[1] - q[1];
        let d2 = dx * dx + dy * dy;
        if d2 < best_d2 {
            best_d2 = d2;
            best = j;
        }
    }
    (best, best_d2)
}

/// Trimmed ICP on contour points with closed-form similarity updates.
fn icp_refine(
    src: &[[f64; 2]],
    dst: &[[f64; 2]],
    initial: MirrorTransform,
    mirrored: bool,
    iters: usize,
) -> MirrorTransform {
    let mut t = initial;
    for _ in 0..iters {
        let mut pairs: Vec<(usize, usize, f64)> = src
            .iter()
            .enumerate()
            .map(|(i, &p)| {
                let q = t.apply(p);
                let (j, d2) = nearest_dist(q, dst);
                (i, j, d2)
            })
            .collect();
        pairs.sort_by(|a, b| a.2.partial_cmp(&b.2).unwrap_or(std::cmp::Ordering::Equal));
        let keep = ((pairs.len() as f64 * 0.72).ceil() as usize)
            .max(8)
            .min(pairs.len());
        if keep < 3 {
            break;
        }
        let s_pts: Vec<[f64; 2]> = pairs[..keep].iter().map(|&(i, _, _)| src[i]).collect();
        let d_pts: Vec<[f64; 2]> = pairs[..keep].iter().map(|&(_, j, _)| dst[j]).collect();
        match solve_similarity(&s_pts, &d_pts, mirrored) {
            Some(new_t) => {
                let old_pts: Vec<[f64; 2]> = s_pts.iter().map(|&p| t.apply(p)).collect();
                let new_pts: Vec<[f64; 2]> = s_pts.iter().map(|&p| new_t.apply(p)).collect();
                t = new_t;
                let max_move = old_pts
                    .iter()
                    .zip(new_pts.iter())
                    .map(|(a, b)| ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt())
                    .fold(0.0f64, f64::max);
                if max_move < 1e-3 {
                    break;
                }
            }
            None => break,
        }
    }
    t
}

/// Inlier pairs `(back point, front point)` in full-resolution pixels.
pub(crate) type PairList = Vec<([f64; 2], [f64; 2])>;

/// Final trimmed correspondences and RMS for a working-coordinate transform.
fn contour_stats(wb: &WorkMask, wf: &WorkMask, t_work: &MirrorTransform) -> (PairList, f64, usize) {
    let mut pairs: Vec<(usize, usize, f64)> = wb
        .contour
        .iter()
        .enumerate()
        .map(|(i, &p)| {
            let q = t_work.apply(p);
            let (j, d2) = nearest_dist(q, &wf.contour);
            (i, j, d2)
        })
        .collect();
    pairs.sort_by(|a, b| a.2.partial_cmp(&b.2).unwrap_or(std::cmp::Ordering::Equal));
    let keep = ((pairs.len() as f64 * 0.72).ceil() as usize)
        .max(8)
        .min(pairs.len());
    let kf = wb.k as f64;
    let mut out = Vec::with_capacity(keep);
    let mut sum = 0.0;
    for &(i, j, _) in &pairs[..keep] {
        let pb = wb.contour[i];
        let pf = wf.contour[j];
        let mapped = [t_work.apply(pb)[0] * kf, t_work.apply(pb)[1] * kf];
        // Pair: back point in full-res back pixels, matched front point.
        out.push(([pb[0] * kf, pb[1] * kf], [pf[0] * kf, pf[1] * kf]));
        sum += (mapped[0] - pf[0] * kf).powi(2) + (mapped[1] - pf[1] * kf).powi(2);
    }
    let rms = if keep > 0 {
        (sum / keep as f64).sqrt()
    } else {
        f64::INFINITY
    };
    (out, rms, keep)
}

/// Search for the best mirrored-similarity pose explaining the silhouettes.
///
/// Candidate angles come from the principal axes (with both axis directions
/// and 45-degree grid fallbacks); scale comes from `sqrt(area_front /
/// area_back)`; translation aligns centroids. Each candidate is refined with
/// trimmed ICP and scored by mask IoU. The best two candidates are refined
/// further and the winner returned (not yet thresholded).
pub(crate) fn fit_shape(
    front_mask: &BoardMask,
    back_mask: &BoardMask,
    cfg: &AlignConfig,
) -> Result<ShapeFit, AlignError> {
    let (wf, wb) = build_work_masks(front_mask, back_mask);
    if wf.area < 40 || wb.area < 40 || wf.contour.len() < 16 || wb.contour.len() < 16 {
        return Err(AlignError::NotEnoughFeatures);
    }
    let scale0 = (wf.area as f64 / wb.area as f64).sqrt();
    if !scale0.is_finite() || scale0 <= 0.0 {
        return Err(AlignError::NotEnoughFeatures);
    }

    // Candidate (theta_rad, mirrored).
    let mut candidates: Vec<(f64, bool)> = Vec::new();
    let pi = std::f64::consts::PI;
    let push = |th: f64, mirrored: bool, candidates: &mut Vec<(f64, bool)>| {
        let mut a = th % (2.0 * pi);
        if a > pi {
            a -= 2.0 * pi;
        }
        if a <= -pi {
            a += 2.0 * pi;
        }
        for &(b, m) in candidates.iter() {
            let d = (a - b).abs().min(2.0 * pi - (a - b).abs());
            if d < 0.02 && m == mirrored {
                return;
            }
        }
        candidates.push((a, mirrored));
    };

    let mirrors: &[bool] = if cfg.allow_unmirrored {
        &[true, false]
    } else {
        &[true]
    };
    for &mirrored in mirrors {
        // PCA axis candidates: map the back principal axis onto the front
        // principal axis in both directions.
        let axis_b = if mirrored {
            pi - wb.orientation
        } else {
            wb.orientation
        };
        for target in [wf.orientation, wf.orientation + pi] {
            push(target - axis_b, mirrored, &mut candidates);
        }
        // 45-degree grid fallback for near-isotropic silhouettes.
        for i in 0..8 {
            push(i as f64 * pi / 4.0, mirrored, &mut candidates);
        }
    }

    // Filter by rotation/scale sanity before running ICP.
    let mut screened: Vec<(f64, MirrorTransform)> = Vec::new();
    for &(theta, mirrored) in &candidates {
        let theta_deg = theta.to_degrees();
        if cfg.max_rotation_deg < 180.0 && theta_deg.abs() > cfg.max_rotation_deg as f64 + 1e-6 {
            continue;
        }
        let t0 = MirrorTransform::from_params(theta_deg, scale0, (0.0, 0.0), mirrored);
        let a0 = t0.apply(wb.centroid);
        let t = MirrorTransform::from_params(
            theta_deg,
            scale0,
            (wf.centroid[0] - a0[0], wf.centroid[1] - a0[1]),
            mirrored,
        );
        let t = icp_refine(&wb.contour, &wf.contour, t, mirrored, 5);
        let iou = iou_work(&wf, &wb, &t);
        screened.push((iou, t));
    }
    if screened.is_empty() {
        return Err(AlignError::NotEnoughFeatures);
    }
    screened.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));

    let mut best: Option<ShapeFit> = None;
    for (_, t) in screened.iter().take(2) {
        let mirrored = t.mirrored;
        let t = icp_refine(&wb.contour, &wf.contour, t.clone(), mirrored, 12);
        let iou = iou_work(&wf, &wb, &t);
        let (pairs, rms, inliers) = contour_stats(&wb, &wf, &t);
        let Some(full) = from_work(&t, wf.k) else {
            continue;
        };
        let fit = ShapeFit {
            transform: full,
            iou,
            pairs,
            rms_px: rms,
            inliers,
        };
        let better = match &best {
            None => true,
            Some(b) => fit.iou > b.iou + 1e-9,
        };
        if better {
            best = Some(fit);
        }
    }
    best.ok_or(AlignError::NotEnoughFeatures)
}
