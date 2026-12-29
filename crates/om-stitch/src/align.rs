//! Feature matching, similarity RANSAC and polygon overlap geometry.

use crate::features::{next_rand, Features};
use crate::math::{self, Mat3};
use crate::StitchConfig;

/// 4-DOF similarity transform in working coordinates: `p -> scale * R(theta) * p + t`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Similarity {
    pub scale: f64,
    pub theta: f64,
    pub tx: f64,
    pub ty: f64,
}

impl Similarity {
    pub fn matrix(&self) -> Mat3 {
        math::similarity(self.scale, self.theta, self.tx, self.ty)
    }
}

/// Outcome of the feature-based alignment between a new tile and a reference tile.
pub(crate) struct FeatureModel {
    pub sim: Similarity,
    pub inliers: usize,
    pub confidence: f32,
    /// The best model maps the new view onto the reference almost identically
    /// (duplicate frame / frozen camera / same-position view). The caller
    /// decides whether this is an accepted sharpness upgrade or a rejected
    /// duplicate.
    pub near_identity: bool,
}

/// Why the feature path rejected a candidate pair.
pub(crate) enum FeatureReject {
    TooFewFeatures {
        new: usize,
        reference: usize,
        matches: usize,
    },
    Unreliable {
        confidence: f32,
        inliers: usize,
    },
    TooMuchRotationOrScale,
}

/// Hamming distance between two 256-bit descriptors.
#[inline]
fn hamming(a: &[u64; 4], b: &[u64; 4]) -> u32 {
    (a[0] ^ b[0]).count_ones()
        + (a[1] ^ b[1]).count_ones()
        + (a[2] ^ b[2]).count_ones()
        + (a[3] ^ b[3]).count_ones()
}

/// One tentative correspondence: `p` in the new working image, `q` in the
/// reference working image.
#[derive(Clone, Copy)]
struct Match {
    p: (f64, f64),
    q: (f64, f64),
}

/// Brute-force descriptor matching with mutual (cross-check) nearest
/// neighbours, Lowe ratio test and an absolute Hamming-distance ceiling.
fn match_descriptors(new: &Features, reference: &Features) -> Vec<Match> {
    let n = new.points.len();
    let m = reference.points.len();
    if n == 0 || m == 0 {
        return Vec::new();
    }
    const MAX_DIST: u32 = 80;
    const RATIO: f32 = 0.85;

    // (best dist, best index, second-best dist) per new keypoint.
    let mut best_new = vec![(u32::MAX, usize::MAX, u32::MAX); n];
    // (best dist, best new index) per reference keypoint.
    let mut best_ref = vec![(u32::MAX, usize::MAX); m];

    for (i, kp) in new.points.iter().enumerate() {
        let entry = &mut best_new[i];
        for (j, rp) in reference.points.iter().enumerate() {
            let d = hamming(&kp.desc, &rp.desc);
            if d < entry.0 {
                entry.2 = entry.0;
                entry.0 = d;
                entry.1 = j;
            } else if d < entry.2 {
                entry.2 = d;
            }
            if d < best_ref[j].0 {
                best_ref[j] = (d, i);
            }
        }
    }

    let mut out = Vec::new();
    for (i, &(d, j, second)) in best_new.iter().enumerate() {
        if j == usize::MAX || d > MAX_DIST || best_ref[j].1 != i {
            continue;
        }
        if second != u32::MAX && (d as f32) >= RATIO * second as f32 {
            continue;
        }
        let p = (new.points[i].x as f64, new.points[i].y as f64);
        let q = (reference.points[j].x as f64, reference.points[j].y as f64);
        out.push(Match { p, q });
    }
    out
}

struct RansacResult {
    sim: Similarity,
    inliers: Vec<usize>,
    rms: f64,
}

fn inlier_set(matches: &[Match], sim: &Similarity, thr: f64) -> Vec<usize> {
    let mat = sim.matrix();
    let t2 = thr * thr;
    let mut out = Vec::new();
    for (i, m) in matches.iter().enumerate() {
        let (x, y) = math::apply(&mat, m.p.0, m.p.1);
        let ex = x - m.q.0;
        let ey = y - m.q.1;
        if ex * ex + ey * ey <= t2 {
            out.push(i);
        }
    }
    out
}

/// Weighted closed-form similarity (2D Procrustes) least squares.
fn weighted_ls_similarity(matches: &[Match], weights: &[f64]) -> Option<Similarity> {
    let mut wsum = 0.0;
    let mut pb = (0.0, 0.0);
    let mut qb = (0.0, 0.0);
    for (m, &w) in matches.iter().zip(weights) {
        if w > 0.0 {
            wsum += w;
            pb.0 += w * m.p.0;
            pb.1 += w * m.p.1;
            qb.0 += w * m.q.0;
            qb.1 += w * m.q.1;
        }
    }
    if wsum < 1e-9 {
        return None;
    }
    pb = (pb.0 / wsum, pb.1 / wsum);
    qb = (qb.0 / wsum, qb.1 / wsum);
    let (mut a, mut b, mut den) = (0.0, 0.0, 0.0);
    for (m, &w) in matches.iter().zip(weights) {
        if w > 0.0 {
            let px = m.p.0 - pb.0;
            let py = m.p.1 - pb.1;
            let qx = m.q.0 - qb.0;
            let qy = m.q.1 - qb.1;
            a += w * (px * qx + py * qy);
            b += w * (px * qy - py * qx);
            den += w * (px * px + py * py);
        }
    }
    if den < 1e-9 {
        return None;
    }
    let theta = b.atan2(a);
    let scale = (a * a + b * b).sqrt() / den;
    if !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    let (st, ct) = theta.sin_cos();
    let tx = qb.0 - scale * (ct * pb.0 - st * pb.1);
    let ty = qb.1 - scale * (st * pb.0 + ct * pb.1);
    Some(Similarity {
        scale,
        theta,
        tx,
        ty,
    })
}

/// 2-point similarity RANSAC (MSAC scoring) followed by least-squares
/// refinement on the inliers.
fn ransac_similarity(matches: &[Match], cfg: &StitchConfig) -> Option<RansacResult> {
    let n = matches.len();
    if n < 2 {
        return None;
    }
    const THR: f64 = 3.0; // work pixels
    const MAX_ITERS: usize = 3000;
    let max_rot = cfg.max_rotation_deg.max(0.0) as f64;
    let max_dev = cfg.max_scale_deviation.max(0.0) as f64;
    let rot_limit = (max_rot + 2.0).to_radians();
    let scale_lo = 1.0 - max_dev - 0.04;
    let scale_hi = 1.0 + max_dev + 0.04;
    let thr2 = THR * THR;

    let mut rng = 0x9E37_79B9_7F4A_7C15u64 ^ (n as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    let mut best_count = 0usize;
    let mut best_err = f64::INFINITY;
    let mut best: Option<Similarity> = None;
    let mut target_iters = MAX_ITERS;
    let mut iter = 0usize;

    while iter < target_iters.min(MAX_ITERS) {
        iter += 1;
        let i = (next_rand(&mut rng) % n as u64) as usize;
        let j = (next_rand(&mut rng) % n as u64) as usize;
        if i == j {
            continue;
        }
        let p1 = matches[i].p;
        let p2 = matches[j].p;
        let dpx = p2.0 - p1.0;
        let dpy = p2.1 - p1.1;
        let dp2 = dpx * dpx + dpy * dpy;
        if dp2 < 144.0 {
            continue; // need a >= 12 px baseline for a stable similarity
        }
        let q1 = matches[i].q;
        let q2 = matches[j].q;
        let dqx = q2.0 - q1.0;
        let dqy = q2.1 - q1.1;
        let s = (dqx * dqx + dqy * dqy).sqrt() / dp2.sqrt();
        if !s.is_finite() || s < scale_lo || s > scale_hi {
            continue;
        }
        let theta = (dpx * dqy - dpy * dqx).atan2(dpx * dqx + dpy * dqy);
        if theta.abs() > rot_limit {
            continue;
        }
        let (st, ct) = theta.sin_cos();
        let tx = q1.0 - s * (ct * p1.0 - st * p1.1);
        let ty = q1.1 - s * (st * p1.0 + ct * p1.1);

        let mut count = 0usize;
        let mut err = 0f64;
        for m in matches {
            let x = s * (ct * m.p.0 - st * m.p.1) + tx;
            let y = s * (st * m.p.0 + ct * m.p.1) + ty;
            let ex = x - m.q.0;
            let ey = y - m.q.1;
            let e2 = ex * ex + ey * ey;
            if e2 <= thr2 {
                count += 1;
                err += e2;
            }
        }
        if count > best_count || (count == best_count && err < best_err) {
            best_count = count;
            best_err = err;
            best = Some(Similarity {
                scale: s,
                theta,
                tx,
                ty,
            });
            let ratio = count as f64 / n as f64;
            if ratio >= 0.999 {
                target_iters = iter;
            } else {
                // Probability that a 2-point sample consists of two inliers.
                let p_good = ratio * ratio;
                if p_good > 0.0 && p_good < 1.0 {
                    let need = 0.0005f64.ln() / (1.0 - p_good).ln();
                    if need.is_finite() {
                        let need = (need.ceil() as usize).max(iter + 1).min(MAX_ITERS);
                        target_iters = target_iters.min(need);
                    }
                }
            }
        }
    }

    let mut sim = best?;
    // Robust IRLS refinement: Tukey biweight on the Euclidean residuals, with
    // the scale estimated from the median absolute residual. This removes the
    // influence of near-threshold mismatches that would otherwise bias the
    // rotation on long lever arms.
    let mut res = vec![0f64; n];
    for _ in 0..10 {
        let mat = sim.matrix();
        let mut abs_in = Vec::with_capacity(n);
        for (m, r) in matches.iter().zip(res.iter_mut()) {
            let (x, y) = math::apply(&mat, m.p.0, m.p.1);
            *r = ((x - m.q.0).powi(2) + (y - m.q.1).powi(2)).sqrt();
            if *r <= THR {
                abs_in.push(*r);
            }
        }
        if abs_in.len() < 2 {
            break;
        }
        abs_in.sort_by(|a, b| a.total_cmp(b));
        let median = abs_in[abs_in.len() / 2];
        let sigma = (1.4826 * median).max(0.25);
        let cutoff = (3.0 * sigma).max(1.0);
        let weights: Vec<f64> = res
            .iter()
            .map(|&r| {
                if r < cutoff {
                    let u = r / cutoff;
                    (1.0 - u * u).powi(2)
                } else {
                    0.0
                }
            })
            .collect();
        let Some(next) = weighted_ls_similarity(matches, &weights) else {
            break;
        };
        let delta = (next.tx - sim.tx).abs()
            + (next.ty - sim.ty).abs()
            + (next.scale - sim.scale).abs() * 1000.0
            + (next.theta - sim.theta).abs() * 1000.0;
        sim = next;
        if delta < 1e-7 {
            break;
        }
    }
    const REPORT_THR: f64 = 2.0;
    let inliers = inlier_set(matches, &sim, REPORT_THR);
    if inliers.len() < 2 {
        return None;
    }
    let mat = sim.matrix();
    let rms = (inliers
        .iter()
        .map(|&i| {
            let m = &matches[i];
            let (x, y) = math::apply(&mat, m.p.0, m.p.1);
            (x - m.q.0).powi(2) + (y - m.q.1).powi(2)
        })
        .sum::<f64>()
        / inliers.len() as f64)
        .sqrt();
    Some(RansacResult { sim, inliers, rms })
}

/// Confidence of a feature alignment in `0..=1`: weighted combination of the
/// inlier ratio (70 %) and the number of inliers via `n / (n + 12)` (30 %).
pub(crate) fn feature_confidence(inlier_ratio: f32, inliers: usize) -> f32 {
    let solidity = inliers as f32 / (inliers as f32 + 12.0);
    (0.7 * inlier_ratio.clamp(0.0, 1.0) + 0.3 * solidity).clamp(0.0, 1.0)
}

/// Feature-based alignment of a new working image against a reference one.
///
/// Returns a model in working coordinates (new -> reference) if it passes the
/// inlier count, inlier ratio, residual, rotation and scale sanity checks.
/// Overlap is checked by the caller after converting to full resolution.
pub(crate) fn align_features(
    new_feat: &Features,
    ref_feat: &Features,
    cfg: &StitchConfig,
) -> Result<FeatureModel, FeatureReject> {
    let matches = match_descriptors(new_feat, ref_feat);
    let min_matches = cfg.min_inliers.max(2);
    if matches.len() < min_matches
        || new_feat.points.len() < min_matches
        || ref_feat.points.len() < min_matches
    {
        return Err(FeatureReject::TooFewFeatures {
            new: new_feat.points.len(),
            reference: ref_feat.points.len(),
            matches: matches.len(),
        });
    }

    // Matches whose two keypoints are at (almost) the same coordinates are a
    // static background: the camera did not move between captures, only the
    // board did. A plain RANSAC over all matches can then be won by the static
    // background (identity transform), which would stack the tile on top of the
    // previous one. Analyse the non-static subset separately and prefer its
    // model when the all-matches model is essentially static (or absent).
    const STATIC_MATCH_EPS: f64 = 2.5; // working pixels
    let is_static_match = |m: &Match| -> bool {
        let dx = m.p.0 - m.q.0;
        let dy = m.p.1 - m.q.1;
        dx * dx + dy * dy <= STATIC_MATCH_EPS * STATIC_MATCH_EPS
    };
    let moving_matches: Vec<Match> = matches
        .iter()
        .copied()
        .filter(|m| !is_static_match(m))
        .collect();
    let moving_frac = moving_matches.len() as f32 / matches.len().max(1) as f32;

    let all_res = ransac_similarity(&matches, cfg);
    let moving_res = if moving_matches.len() >= min_matches && moving_frac >= 0.05 {
        ransac_similarity(&moving_matches, cfg)
    } else {
        None
    };

    let shift_of = |r: &RansacResult| -> f64 { (r.sim.tx * r.sim.tx + r.sim.ty * r.sim.ty).sqrt() };
    let is_small_motion = |r: &RansacResult| -> bool {
        // "Static background" magnitude in working pixels / degrees.
        shift_of(r) < 6.0 && r.sim.theta.abs() < 1.0_f64.to_radians()
    };

    // Pick the model: the moving-subset model when the all-matches model is
    // missing or looks like static background and the moving model is viable;
    // otherwise the all-matches model.
    let mut chosen: Option<(RansacResult, usize)> = None;
    if let Some(mr) = moving_res {
        let m_inl = mr.inliers.len();
        let m_ratio = m_inl as f32 / moving_matches.len().max(1) as f32;
        let m_ok = m_inl >= cfg.min_inliers
            && m_ratio >= cfg.min_inlier_ratio
            && mr.rms <= 3.0
            && !is_small_motion(&mr);
        let all_is_background = match &all_res {
            None => true,
            Some(ar) => is_small_motion(ar),
        };
        if m_ok && all_is_background {
            chosen = Some((mr, moving_matches.len()));
        }
    }
    if chosen.is_none() {
        if let Some(ar) = all_res {
            chosen = Some((ar, matches.len()));
        }
    }
    let Some((res, denom)) = chosen else {
        return Err(FeatureReject::Unreliable {
            confidence: 0.0,
            inliers: 0,
        });
    };

    let inliers = res.inliers.len();
    let ratio = inliers as f32 / denom.max(1) as f32;
    let confidence = feature_confidence(ratio, inliers);
    if inliers < cfg.min_inliers || ratio < cfg.min_inlier_ratio || res.rms > 3.0 {
        return Err(FeatureReject::Unreliable {
            confidence,
            inliers,
        });
    }
    // Loose bounds in working coordinates; the caller re-checks the exact
    // bounds on the full-resolution transform.
    let rot = res.sim.theta.to_degrees();
    let scale_dev = (res.sim.scale - 1.0).abs();
    if rot.abs() > cfg.max_rotation_deg as f64 + 0.5
        || scale_dev > cfg.max_scale_deviation as f64 + 0.01
    {
        return Err(FeatureReject::TooMuchRotationOrScale);
    }
    // Near-identity view: essentially identity transform (frozen frame,
    // camera not moved, same-position view, or only a static background
    // matched). Flagged and returned to the caller instead of rejected here:
    // the session accepts it only when the new tile is a sharper upgrade.
    let near_identity = shift_of(&res) < 1.2 && rot.abs() < 0.25 && scale_dev < 0.006;
    Ok(FeatureModel {
        sim: res.sim,
        inliers,
        confidence,
        near_identity,
    })
}

/// Clip a polygon against one axis-aligned half-plane (`x <= bound`,
/// `x >= bound`, `y <= bound` or `y >= bound`).
fn clip_axis(poly: &[(f64, f64)], vertical: bool, bound: f64, keep_less: bool) -> Vec<(f64, f64)> {
    let mut out = Vec::with_capacity(poly.len() + 2);
    if poly.is_empty() {
        return out;
    }
    let inside = |p: (f64, f64)| -> bool {
        let v = if vertical { p.0 } else { p.1 };
        if keep_less {
            v <= bound
        } else {
            v >= bound
        }
    };
    for i in 0..poly.len() {
        let cur = poly[i];
        let prev = poly[(i + poly.len() - 1) % poly.len()];
        let (ci, pi) = (inside(cur), inside(prev));
        if ci != pi {
            let denom = if vertical {
                cur.0 - prev.0
            } else {
                cur.1 - prev.1
            };
            if denom.abs() > 1e-15 {
                let t = if vertical {
                    (bound - prev.0) / denom
                } else {
                    (bound - prev.1) / denom
                };
                out.push((prev.0 + t * (cur.0 - prev.0), prev.1 + t * (cur.1 - prev.1)));
            }
        }
        if ci {
            out.push(cur);
        }
    }
    out
}

fn polygon_area(poly: &[(f64, f64)]) -> f64 {
    if poly.len() < 3 {
        return 0.0;
    }
    let mut a = 0.0;
    for i in 0..poly.len() {
        let p = poly[i];
        let q = poly[(i + 1) % poly.len()];
        a += p.0 * q.1 - q.0 * p.1;
    }
    (a * 0.5).abs()
}

/// Fraction of the smaller tile's area that overlaps the reference tile after
/// applying `tile_to_ref` (full-resolution pixel-centre coordinates).
pub(crate) fn overlap_fraction(
    tile_to_ref: &Mat3,
    w_new: u32,
    h_new: u32,
    w_ref: u32,
    h_ref: u32,
) -> f64 {
    let w = w_new as f64;
    let h = h_new as f64;
    let corners = [
        (-0.5, -0.5),
        (w - 0.5, -0.5),
        (w - 0.5, h - 0.5),
        (-0.5, h - 0.5),
    ];
    let mut poly: Vec<(f64, f64)> = corners
        .iter()
        .map(|&(x, y)| math::apply(tile_to_ref, x, y))
        .collect();
    if poly.iter().any(|p| !p.0.is_finite() || !p.1.is_finite()) {
        return 0.0;
    }
    let x_min = -0.5;
    let y_min = -0.5;
    let x_max = w_ref as f64 - 0.5;
    let y_max = h_ref as f64 - 0.5;
    poly = clip_axis(&poly, true, x_min, false);
    poly = clip_axis(&poly, true, x_max, true);
    poly = clip_axis(&poly, false, y_min, false);
    poly = clip_axis(&poly, false, y_max, true);
    let area = polygon_area(&poly);
    let min_area = (w * h).min(w_ref as f64 * h_ref as f64);
    if min_area <= 0.0 || !area.is_finite() {
        0.0
    } else {
        (area / min_area).clamp(0.0, 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlap_identity_and_half_shift() {
        let m = math::IDENTITY;
        assert!((overlap_fraction(&m, 100, 100, 100, 100) - 1.0).abs() < 1e-9);
        let m = math::translation_mat(50.0, 0.0);
        assert!((overlap_fraction(&m, 100, 100, 100, 100) - 0.5).abs() < 1e-6);
        let m = math::translation_mat(500.0, 0.0);
        assert_eq!(overlap_fraction(&m, 100, 100, 100, 100), 0.0);
        let m = math::translation_mat(100.0, 0.0);
        assert_eq!(overlap_fraction(&m, 100, 100, 100, 100), 0.0);
    }

    #[test]
    fn ransac_recovers_similarity_with_outliers() {
        let truth = Similarity {
            scale: 1.01,
            theta: 0.02,
            tx: 37.0,
            ty: -18.0,
        };
        let mat = truth.matrix();
        let mut matches = Vec::new();
        let mut rng = 12345u64;
        for i in 0..80 {
            let p = (
                (next_rand(&mut rng) % 500) as f64,
                (next_rand(&mut rng) % 400) as f64,
            );
            let q = math::apply(&mat, p.0, p.1);
            matches.push(Match { p, q });
            let _ = i;
        }
        for _ in 0..40 {
            let p = (
                (next_rand(&mut rng) % 500) as f64,
                (next_rand(&mut rng) % 400) as f64,
            );
            let q = (
                (next_rand(&mut rng) % 500) as f64,
                (next_rand(&mut rng) % 400) as f64,
            );
            matches.push(Match { p, q });
        }
        let cfg = StitchConfig::default();
        let res = ransac_similarity(&matches, &cfg).unwrap();
        assert_eq!(res.inliers.len(), 80);
        assert!((res.sim.tx - 37.0).abs() < 1e-6);
        assert!((res.sim.ty + 18.0).abs() < 1e-6);
        assert!((res.sim.theta - 0.02).abs() < 1e-6);
        assert!((res.sim.scale - 1.01).abs() < 1e-6);
    }
}
