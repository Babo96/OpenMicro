//! High-level alignment: Auto / Shape / Holes / Combined / Manual.

use serde::{Deserialize, Serialize};

use crate::holes::{detect_holes, DetectedHole, HoleDetectionConfig};
use crate::image::RgbaImage;
use crate::mask::{detect_board_mask, MaskConfig};
use crate::rng::Rng;
use crate::shape::{self, build_work_masks, iou_work, to_work, ShapeFit, MIN_SHAPE_IOU};
use crate::transform::{solve_similarity, MirrorTransform};
use crate::AlignError;

/// Strategy requested from [`align_sides`].
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum AlignMethod {
    /// Try shape and holes, combine evidence (recommended).
    Auto,
    /// Board silhouette only (moments + contour ICP + IoU).
    Shape,
    /// Shape coarse pose first, then holes refinement; falls back to the
    /// shape result if holes cannot refine it. (Auto is the fully automatic
    /// variant that also works when the silhouette or holes alone succeed.)
    Combined,
    /// Holes / vias only (RANSAC + least squares).
    Holes,
    /// Manual point pairs — [`align_sides`] rejects this; call
    /// [`apply_manual_pairs`] instead.
    Manual,
}

/// Method that actually produced an [`AlignmentResult`].
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum AlignmentMethod {
    /// Shape only.
    Shape,
    /// Holes only.
    Holes,
    /// Shape coarse pose refined / validated with holes.
    Combined,
    /// Manual point pairs.
    Manual,
}

/// Configuration for [`align_sides`]. Start from `AlignConfig::default()` and
/// override fields.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AlignConfig {
    /// Strategy. Default [`AlignMethod::Auto`].
    pub method: AlignMethod,
    /// Maximum absolute rotation of the transform's `rotation_deg` (degrees).
    /// Default `180.0` = any orientation (a flipped board can be upside down).
    /// Values below 180 restrict candidates, e.g. `45.0` when the user
    /// promises the board was only slightly rotated.
    pub max_rotation_deg: f32,
    /// Minimum accepted scale (front px per back px). Default `0.8`.
    pub min_scale: f32,
    /// Maximum accepted scale. Default `1.25`.
    pub max_scale: f32,
    /// Hole detector settings; `None` uses [`HoleDetectionConfig::default`].
    pub hole_config: Option<HoleDetectionConfig>,
    /// Board mask settings; `None` uses [`MaskConfig::default`].
    pub mask_config: Option<MaskConfig>,
    /// Allow unmirrored (det > 0) solutions in addition to mirrored ones.
    /// Default `false` (turning a board over always mirrors the image).
    pub allow_unmirrored: bool,
    /// Inlier distance tolerance for hole matching in front pixels; `None`
    /// uses `max(3.0, 0.004 * front_diagonal)` (~10 px for a 2000x1400 scan).
    pub hole_tolerance_px: Option<f32>,
    /// Minimum hole inliers required for a holes pose. Default `4`.
    pub min_hole_inliers: usize,
}

impl Default for AlignConfig {
    fn default() -> Self {
        Self {
            method: AlignMethod::Auto,
            max_rotation_deg: 180.0,
            min_scale: 0.8,
            max_scale: 1.25,
            hole_config: None,
            mask_config: None,
            allow_unmirrored: false,
            hole_tolerance_px: None,
            min_hole_inliers: 4,
        }
    }
}

impl AlignConfig {
    /// Config with a given [`AlignMethod`] and otherwise defaults.
    pub fn with_method(method: AlignMethod) -> Self {
        Self {
            method,
            ..Self::default()
        }
    }
}

/// Result of a successful alignment.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AlignmentResult {
    /// Back pixel -> front pixel transform.
    pub transform: MirrorTransform,
    /// Which method produced the result.
    pub method: AlignmentMethod,
    /// Confidence in `0..=1` (shape: IoU; holes: inlier quality; combined:
    /// mean of both; manual: `1 - rms/spread`).
    pub confidence: f32,
    /// Number of inliers (contour correspondences, hole pairs or manual pairs).
    pub inliers: usize,
    /// Inlier correspondences `(back point, front point)` in full-res pixels
    /// (for holes: detected hole centres; for manual: the input pairs).
    pub matched_pairs: Vec<([f64; 2], [f64; 2])>,
    /// RMS residual of the inliers in front pixels.
    pub residual_rms_px: f64,
    /// Human-readable diagnostics.
    pub notes: Vec<String>,
}

const RANSAC_ITERS: usize = 3000;
const MIN_HOLE_CONFIDENCE: f32 = 0.25;
/// Radius filter used during hole matching: `rf / (s * rb)` bounds.
const RADIUS_RATIO_LO: f64 = 0.55;
const RADIUS_RATIO_HI: f64 = 1.8;

fn validate_config(cfg: &AlignConfig) -> Result<(), AlignError> {
    let finite =
        cfg.max_rotation_deg.is_finite() && cfg.min_scale.is_finite() && cfg.max_scale.is_finite();
    if !finite
        || cfg.max_rotation_deg <= 0.0
        || cfg.min_scale <= 0.0
        || cfg.max_scale < cfg.min_scale
        || cfg.min_hole_inliers < 2
    {
        return Err(AlignError::InvalidInput(
            "invalid AlignConfig (need finite positive scales with min<=max, max_rotation_deg in (0,180], min_hole_inliers>=2)"
                .into(),
        ));
    }
    if let Some(t) = cfg.hole_tolerance_px {
        if !t.is_finite() || t <= 0.0 {
            return Err(AlignError::InvalidInput(
                "hole_tolerance_px must be finite and > 0".into(),
            ));
        }
    }
    Ok(())
}

fn pose_in_range(t: &MirrorTransform, cfg: &AlignConfig) -> bool {
    let s = t.scale;
    if !s.is_finite() || s < cfg.min_scale as f64 || s > cfg.max_scale as f64 {
        return false;
    }
    if cfg.max_rotation_deg < 180.0 && t.rotation_deg.abs() > cfg.max_rotation_deg as f64 + 1e-6 {
        return false;
    }
    true
}

// ---------------------------------------------------------------------------
// Holes matching
// ---------------------------------------------------------------------------

struct HoleFit {
    transform: MirrorTransform,
    inliers: usize,
    pairs: Vec<([f64; 2], [f64; 2])>,
    rms_px: f64,
    confidence: f32,
}

impl HoleFit {
    fn passes(&self, cfg: &AlignConfig, tol: f64) -> bool {
        self.inliers >= cfg.min_hole_inliers
            && self.rms_px <= tol
            && self.confidence >= MIN_HOLE_CONFIDENCE
            && pose_in_range(&self.transform, cfg)
    }

    fn summary(&self, nb: usize, nf: usize) -> String {
        format!(
            "holes: {} inliers ({} back / {} front detected), RMS {:.2} px, confidence {:.2}, rotation {:.2} deg, scale {:.4}, {}",
            self.inliers,
            nb,
            nf,
            self.rms_px,
            self.confidence,
            self.transform.rotation_deg,
            self.transform.scale,
            if self.transform.mirrored { "mirrored" } else { "unmirrored" }
        )
    }
}

fn is_better_hole_fit(a: &HoleFit, b: &HoleFit) -> bool {
    a.inliers > b.inliers || (a.inliers == b.inliers && a.rms_px < b.rms_px)
}

/// One-to-one inlier matching under `t`, within `tol` px and with radius
/// consistency. Returns `(back index, front index, distance)` sorted by back
/// index.
fn match_inliers(
    t: &MirrorTransform,
    back: &[DetectedHole],
    front: &[DetectedHole],
    tol: f64,
) -> Vec<(usize, usize, f64)> {
    let s = t.scale;
    let mut best_for_front: Vec<Option<(usize, f64)>> = vec![None; front.len()];
    let tol2 = tol * tol;
    for (bi, b) in back.iter().enumerate() {
        let q = t.apply(b.position);
        let mut nearest: Option<(usize, f64)> = None;
        for (fi, f) in front.iter().enumerate() {
            let dx = f.position[0] - q[0];
            let dy = f.position[1] - q[1];
            let d2 = dx * dx + dy * dy;
            if d2 <= tol2 {
                let d = d2.sqrt();
                if nearest.is_none_or(|(_, nd)| d < nd) {
                    nearest = Some((fi, d));
                }
            }
        }
        let Some((fi, d)) = nearest else { continue };
        let expected = s * b.radius as f64;
        let rf = front[fi].radius as f64;
        if expected <= 1e-6 {
            continue;
        }
        let ratio = rf / expected;
        if !(RADIUS_RATIO_LO..=RADIUS_RATIO_HI).contains(&ratio) {
            continue;
        }
        if (rf - expected).abs() > 3.0 + 0.4 * rf {
            continue;
        }
        match best_for_front[fi] {
            Some((_, bd)) if bd <= d => {}
            _ => best_for_front[fi] = Some((bi, d)),
        }
    }
    let mut pairs: Vec<(usize, usize, f64)> = best_for_front
        .into_iter()
        .enumerate()
        .filter_map(|(fi, v)| v.map(|(bi, d)| (bi, fi, d)))
        .collect();
    pairs.sort_by_key(|p| p.0);
    pairs
}

fn build_hole_fit(
    t: MirrorTransform,
    pairs: &[(usize, usize, f64)],
    back: &[DetectedHole],
    front: &[DetectedHole],
    tol: f64,
) -> HoleFit {
    let k = pairs.len();
    let sum: f64 = pairs.iter().map(|p| p.2 * p.2).sum();
    let rms_px = if k > 0 {
        (sum / k as f64).sqrt()
    } else {
        f64::INFINITY
    };
    let nb = back.len();
    let nf = front.len();
    let recall = if nb.min(nf) > 0 {
        (k as f64 / nb.min(nf) as f64).min(1.0)
    } else {
        0.0
    };
    let precision = if nb.max(nf) > 0 {
        (k as f64 / nb.max(nf) as f64).min(1.0)
    } else {
        0.0
    };
    let quality = (recall * precision).sqrt();
    let residual_factor = if tol > 0.0 {
        (-rms_px / tol).exp()
    } else {
        0.0
    };
    let confidence = (quality * residual_factor).clamp(0.0, 1.0) as f32;
    let matched_pairs = pairs
        .iter()
        .map(|&(bi, fi, _)| (back[bi].position, front[fi].position))
        .collect();
    HoleFit {
        transform: t,
        inliers: k,
        pairs: matched_pairs,
        rms_px,
        confidence,
    }
}

/// 2-point mirrored-similarity RANSAC with radius consistency.
fn ransac_pose(
    back: &[DetectedHole],
    front: &[DetectedHole],
    mirrored: bool,
    cfg: &AlignConfig,
    tol: f64,
    diag: f64,
    rng: &mut Rng,
) -> Option<HoleFit> {
    let nb = back.len();
    let nf = front.len();
    if nb < 2 || nf < 2 {
        return None;
    }
    let min_pair_sep = (0.01 * diag).max(2.0);
    let mut best_score: Option<(usize, f64)> = None;
    let mut best_pairs: Vec<(usize, usize, f64)> = Vec::new();
    let mut best_t: Option<MirrorTransform> = None;
    let max_iters = RANSAC_ITERS;
    let mut needed = max_iters;
    let mut done = 0usize;
    while done < max_iters && done < needed {
        done += 1;
        let bi1 = rng.below(nb);
        let bi2 = rng.below(nb - 1);
        let bi2 = if bi2 >= bi1 { bi2 + 1 } else { bi2 };
        let fj1 = rng.below(nf);
        let fj2 = rng.below(nf - 1);
        let fj2 = if fj2 >= fj1 { fj2 + 1 } else { fj2 };
        let b1 = &back[bi1];
        let b2 = &back[bi2];
        let f1 = &front[fj1];
        let f2 = &front[fj2];
        let db = ((b2.position[0] - b1.position[0]).powi(2)
            + (b2.position[1] - b1.position[1]).powi(2))
        .sqrt();
        if db < min_pair_sep {
            continue;
        }
        let df = ((f2.position[0] - f1.position[0]).powi(2)
            + (f2.position[1] - f1.position[1]).powi(2))
        .sqrt();
        let s_est = df / db;
        if !s_est.is_finite() || s_est < cfg.min_scale as f64 || s_est > cfg.max_scale as f64 {
            continue;
        }
        // Radius consistency of the sampled pair.
        let rb = (b1.radius + b2.radius) as f64 * 0.5;
        let rf = (f1.radius + f2.radius) as f64 * 0.5;
        let rr = rf / (s_est * rb).max(1e-9);
        if !(RADIUS_RATIO_LO..=RADIUS_RATIO_HI).contains(&rr) {
            continue;
        }
        let Some(t) = solve_similarity(
            &[b1.position, b2.position],
            &[f1.position, f2.position],
            mirrored,
        ) else {
            continue;
        };
        if !pose_in_range(&t, cfg) {
            continue;
        }
        let pairs = match_inliers(&t, back, front, tol);
        let k = pairs.len();
        if k < cfg.min_hole_inliers.min(2) {
            continue;
        }
        let sum: f64 = pairs.iter().map(|p| p.2 * p.2).sum();
        let better = match best_score {
            None => true,
            Some((bk, bsum)) => k > bk || (k == bk && sum < bsum),
        };
        if better {
            best_score = Some((k, sum));
            best_pairs = pairs;
            best_t = Some(t);
            // Adaptive iteration count: probability a sampled pair of points
            // on both sides is all-inlier is conservatively w^4.
            let w = k as f64 / nb.max(nf) as f64;
            if w > 0.0 {
                let p_good = w * w * w * w;
                if p_good >= 0.9999 {
                    needed = done;
                } else {
                    let n = 0.001f64.ln() / (1.0 - p_good).ln();
                    needed = (n.ceil() as usize).clamp(50, max_iters);
                }
            }
        }
    }
    let mut t = best_t?;
    let mut pairs = best_pairs;
    if pairs.len() < cfg.min_hole_inliers {
        return None;
    }
    // Least-squares refinement on inliers + re-matching (2 rounds).
    for _ in 0..2 {
        let src: Vec<[f64; 2]> = pairs.iter().map(|&(bi, _, _)| back[bi].position).collect();
        let dst: Vec<[f64; 2]> = pairs.iter().map(|&(_, fi, _)| front[fi].position).collect();
        let Some(nt) = solve_similarity(&src, &dst, mirrored) else {
            break;
        };
        if !pose_in_range(&nt, cfg) {
            break;
        }
        let np = match_inliers(&nt, back, front, tol);
        if np.len() < cfg.min_hole_inliers {
            break;
        }
        t = nt;
        pairs = np;
    }
    Some(build_hole_fit(t, &pairs, back, front, tol))
}

/// Refine a seed transform (e.g. the shape pose) using hole correspondences.
/// Returns `None` when too few consistent hole pairs are found.
fn refine_holes_from_seed(
    seed: &MirrorTransform,
    back: &[DetectedHole],
    front: &[DetectedHole],
    cfg: &AlignConfig,
    seed_tol: f64,
    tol: f64,
) -> Option<HoleFit> {
    let min_inl = cfg.min_hole_inliers;
    if back.len() < min_inl || front.len() < min_inl {
        return None;
    }
    let mirrored = seed.mirrored;
    if !mirrored && !cfg.allow_unmirrored {
        return None;
    }
    let mut pairs = match_inliers(seed, back, front, seed_tol);
    if pairs.len() < min_inl {
        return None;
    }
    let mut t = seed.clone();
    for _ in 0..2 {
        let src: Vec<[f64; 2]> = pairs.iter().map(|&(bi, _, _)| back[bi].position).collect();
        let dst: Vec<[f64; 2]> = pairs.iter().map(|&(_, fi, _)| front[fi].position).collect();
        let nt = solve_similarity(&src, &dst, mirrored)?;
        if !pose_in_range(&nt, cfg) {
            break;
        }
        let np = match_inliers(&nt, back, front, tol);
        if np.len() < min_inl {
            break;
        }
        t = nt;
        pairs = np;
    }
    let mut final_pairs = match_inliers(&t, back, front, tol);
    if final_pairs.len() < min_inl {
        final_pairs = match_inliers(&t, back, front, seed_tol);
    }
    if final_pairs.len() < min_inl {
        return None;
    }
    let fit = build_hole_fit(t, &final_pairs, back, front, tol);
    if fit.passes(cfg, tol) {
        Some(fit)
    } else {
        None
    }
}

fn fit_holes(
    back: &[DetectedHole],
    front: &[DetectedHole],
    cfg: &AlignConfig,
    tol: f64,
    diag: f64,
) -> Result<HoleFit, AlignError> {
    let need = cfg.min_hole_inliers;
    if back.len() < need || front.len() < need {
        return Err(AlignError::NotEnoughFeatures);
    }
    let mut rng = Rng::new(
        0x00A1_16E5_EED5
            ^ ((back.len() as u64) << 20)
            ^ (front.len() as u64)
            ^ (tol.to_bits().wrapping_mul(0x9E37_79B9)),
    );
    let modes: &[bool] = if cfg.allow_unmirrored {
        &[true, false]
    } else {
        &[true]
    };
    let mut best: Option<HoleFit> = None;
    let mut best_rejected: Option<f32> = None;
    for &mirrored in modes {
        if let Some(cand) = ransac_pose(back, front, mirrored, cfg, tol, diag, &mut rng) {
            if cand.passes(cfg, tol) {
                let replace = match &best {
                    None => true,
                    Some(b) => is_better_hole_fit(&cand, b),
                };
                if replace {
                    best = Some(cand);
                }
            } else {
                best_rejected =
                    Some(best_rejected.map_or(cand.confidence, |b| b.max(cand.confidence)));
            }
        }
    }
    match best {
        Some(b) => Ok(b),
        None => Err(AlignError::LowConfidence {
            best: best_rejected,
        }),
    }
}

fn holes_result(fit: HoleFit, nb: usize, nf: usize, mut notes: Vec<String>) -> AlignmentResult {
    notes.push(fit.summary(nb, nf));
    AlignmentResult {
        transform: fit.transform,
        method: AlignmentMethod::Holes,
        confidence: fit.confidence,
        inliers: fit.inliers,
        matched_pairs: fit.pairs,
        residual_rms_px: fit.rms_px,
        notes,
    }
}

fn shape_summary(fit: &ShapeFit) -> String {
    format!(
        "shape: IoU {:.3}, {} contour inliers, RMS {:.2} px, rotation {:.2} deg, scale {:.4}, {}",
        fit.iou,
        fit.inliers,
        fit.rms_px,
        fit.transform.rotation_deg,
        fit.transform.scale,
        if fit.transform.mirrored {
            "mirrored"
        } else {
            "unmirrored"
        }
    )
}

fn shape_result(
    fit: ShapeFit,
    cfg: &AlignConfig,
    mut notes: Vec<String>,
) -> Result<AlignmentResult, AlignError> {
    if !fit.accepted(cfg) {
        return Err(AlignError::LowConfidence {
            best: Some(fit.iou as f32),
        });
    }
    notes.push(shape_summary(&fit));
    Ok(AlignmentResult {
        transform: fit.transform,
        method: AlignmentMethod::Shape,
        confidence: fit.iou.clamp(0.0, 1.0) as f32,
        inliers: fit.inliers,
        matched_pairs: fit.pairs,
        residual_rms_px: fit.rms_px,
        notes,
    })
}

fn combined_result(
    hf: HoleFit,
    iou: f64,
    nb_back: usize,
    nb_front: usize,
    mut notes: Vec<String>,
) -> AlignmentResult {
    let conf = (0.5 * hf.confidence as f64 + 0.5 * iou).clamp(0.0, 1.0) as f32;
    notes.push(hf.summary(nb_back, nb_front));
    notes.push(format!(
        "combined: mask IoU {:.3} after hole pose; confidence {:.2} = mean(hole {:.2}, IoU)",
        iou, conf, hf.confidence
    ));
    AlignmentResult {
        transform: hf.transform,
        method: AlignmentMethod::Combined,
        confidence: conf,
        inliers: hf.inliers,
        matched_pairs: hf.pairs,
        residual_rms_px: hf.rms_px,
        notes,
    }
}

/// Align the back side of a board to the front side.
///
/// * [`AlignMethod::Auto`] — shape first (mask + moments + contour ICP), holes
///   RANSAC, cross-refinement (holes seeded by shape and shape IoU checked on
///   the hole pose). Returns [`AlignmentMethod::Combined`] when both agree
///   (hole pose with mask IoU >= 0.80), otherwise the single accepted method;
///   if nothing passes, [`AlignError::LowConfidence`] carries the best score.
/// * [`AlignMethod::Shape`] — silhouette only.
/// * [`AlignMethod::Holes`] — holes only (needs >= `min_hole_inliers` holes
///   on both sides, else [`AlignError::NotEnoughFeatures`]).
/// * [`AlignMethod::Combined`] — shape pose must be accepted; holes refine it.
///   Falls back to the shape result (method `Shape`) with a note if there are
///   too few / inconsistent holes.
/// * [`AlignMethod::Manual`] — not handled here; returns
///   [`AlignError::InvalidInput`], use [`apply_manual_pairs`].
///
/// `front` and `back` must be decoded RGBA images; images smaller than 16x16
/// return [`AlignError::ImageTooSmall`].
pub fn align_sides(
    front: &RgbaImage,
    back: &RgbaImage,
    cfg: &AlignConfig,
) -> Result<AlignmentResult, AlignError> {
    front.validate()?;
    back.validate()?;
    if front.width < 16 || front.height < 16 || back.width < 16 || back.height < 16 {
        return Err(AlignError::ImageTooSmall);
    }
    validate_config(cfg)?;

    let mask_cfg = cfg.mask_config.unwrap_or_default();
    let hole_cfg = cfg.hole_config.unwrap_or_default();
    let diag = ((front.width as f64).powi(2) + (front.height as f64).powi(2)).sqrt();
    let tol = match cfg.hole_tolerance_px {
        Some(t) => t as f64,
        None => (0.004 * diag).max(3.0),
    };

    match cfg.method {
        AlignMethod::Manual => Err(AlignError::InvalidInput(
            "AlignMethod::Manual is not handled by align_sides; call apply_manual_pairs".into(),
        )),
        AlignMethod::Shape => {
            let fm = detect_board_mask(front, &mask_cfg)?;
            let bm = detect_board_mask(back, &mask_cfg)?;
            let fit = shape::fit_shape(&fm, &bm, cfg)?;
            shape_result(fit, cfg, Vec::new())
        }
        AlignMethod::Holes => {
            let bh = detect_holes(back, &hole_cfg);
            let fh = detect_holes(front, &hole_cfg);
            let fit = fit_holes(&bh, &fh, cfg, tol, diag)?;
            Ok(holes_result(fit, bh.len(), fh.len(), Vec::new()))
        }
        AlignMethod::Combined => {
            let fm = detect_board_mask(front, &mask_cfg)?;
            let bm = detect_board_mask(back, &mask_cfg)?;
            let fit = shape::fit_shape(&fm, &bm, cfg)?;
            if !fit.accepted(cfg) {
                return Err(AlignError::LowConfidence {
                    best: Some(fit.iou as f32),
                });
            }
            let (wf, wb) = build_work_masks(&fm, &bm);
            let bh = detect_holes(back, &hole_cfg);
            let fh = detect_holes(front, &hole_cfg);
            let seed_note = shape_summary(&fit);
            let seeded = refine_holes_from_seed(&fit.transform, &bh, &fh, cfg, tol * 1.25, tol);
            match seeded {
                Some(hf) => {
                    let iou = to_work(&hf.transform, wf.k)
                        .map(|tw| iou_work(&wf, &wb, &tw))
                        .unwrap_or(0.0);
                    if iou >= MIN_SHAPE_IOU {
                        return Ok(combined_result(
                            hf,
                            iou,
                            bh.len(),
                            fh.len(),
                            vec![seed_note],
                        ));
                    }
                    let mut r = shape_result(fit, cfg, Vec::new())?;
                    r.notes.push(format!(
                        "holes refinement rejected: mask IoU {:.3} under hole pose ({} back / {} front holes)",
                        iou,
                        bh.len(),
                        fh.len()
                    ));
                    r.notes.push(seed_note);
                    Ok(r)
                }
                None => {
                    let mut r = shape_result(fit, cfg, Vec::new())?;
                    r.notes.push(format!(
                        "holes refinement unavailable ({} back / {} front holes detected)",
                        bh.len(),
                        fh.len()
                    ));
                    r.notes.push(seed_note);
                    Ok(r)
                }
            }
        }
        AlignMethod::Auto => align_auto(front, back, cfg, &mask_cfg, &hole_cfg, tol),
    }
}

fn align_auto(
    front: &RgbaImage,
    back: &RgbaImage,
    cfg: &AlignConfig,
    mask_cfg: &MaskConfig,
    hole_cfg: &HoleDetectionConfig,
    tol: f64,
) -> Result<AlignmentResult, AlignError> {
    let mut notes: Vec<String> = Vec::new();
    let mut best_score: Option<f32> = None;

    // --- Shape -----------------------------------------------------------
    let masks = match (
        detect_board_mask(front, mask_cfg),
        detect_board_mask(back, mask_cfg),
    ) {
        (Ok(fm), Ok(bm)) => Some((fm, bm)),
        (Err(e), _) | (_, Err(e)) => {
            notes.push(format!("shape skipped: {e}"));
            None
        }
    };
    let mut shape_fit: Option<ShapeFit> = None;
    if let Some((fm, bm)) = &masks {
        match shape::fit_shape(fm, bm, cfg) {
            Ok(fit) => {
                if fit.accepted(cfg) {
                    shape_fit = Some(fit);
                } else {
                    notes.push(format!(
                        "shape pose rejected: IoU {:.3} (need >= {:.2}) / scale {}",
                        fit.iou, MIN_SHAPE_IOU, fit.transform.scale
                    ));
                    best_score = Some(fit.iou as f32);
                }
            }
            Err(e) => notes.push(format!("shape failed: {e}")),
        }
    }

    // --- Holes -----------------------------------------------------------
    let bh = detect_holes(back, hole_cfg);
    let fh = detect_holes(front, hole_cfg);
    let mut hole_fit: Option<HoleFit> = None;
    match fit_holes(&bh, &fh, cfg, tol, diag_of(front)) {
        Ok(h) => hole_fit = Some(h),
        Err(AlignError::NotEnoughFeatures) => notes.push(format!(
            "holes skipped: not enough holes ({} back / {} front, need {})",
            bh.len(),
            fh.len(),
            cfg.min_hole_inliers
        )),
        Err(AlignError::LowConfidence { best }) => {
            if let Some(b) = best {
                best_score = Some(best_score.map_or(b, |s: f32| s.max(b)));
            }
            notes.push(format!("holes pose rejected: confidence {best:?}"));
        }
        Err(e) => notes.push(format!("holes failed: {e}")),
    }

    // --- Cross-refinement: seed holes with the shape pose ------------------
    let work = masks.as_ref().map(|(fm, bm)| build_work_masks(fm, bm));
    let iou_of = |t: &MirrorTransform| -> f64 {
        match &work {
            Some((wf, wb)) => to_work(t, wf.k)
                .map(|tw| iou_work(wf, wb, &tw))
                .unwrap_or(0.0),
            None => 0.0,
        }
    };
    if let Some(sf) = &shape_fit {
        if let Some(seeded) = refine_holes_from_seed(&sf.transform, &bh, &fh, cfg, tol * 1.25, tol)
        {
            let replace = match &hole_fit {
                None => true,
                Some(h) => is_better_hole_fit(&seeded, h),
            };
            if replace {
                notes.push("holes refined from shape seed".into());
                hole_fit = Some(seeded);
            }
        }
    }

    // --- Decide ------------------------------------------------------------
    if let Some(hf) = hole_fit {
        if work.is_some() {
            let iou = iou_of(&hf.transform);
            if iou >= MIN_SHAPE_IOU {
                let shape_note = shape_fit
                    .as_ref()
                    .map(shape_summary)
                    .unwrap_or_else(|| "shape: not accepted".into());
                return Ok(combined_result(hf, iou, bh.len(), fh.len(), {
                    let mut n = notes;
                    n.push(shape_note);
                    n
                }));
            }
            // The hole pose disagrees with the silhouette: prefer a solid
            // shape pose if we have one, else report low confidence.
            if let Some(sf) = shape_fit {
                return shape_result(sf, cfg, notes);
            }
            notes.push(format!(
                "holes pose rejected: mask IoU {:.3} under hole pose",
                iou
            ));
            let best = Some(best_score.map_or(hf.confidence, |s| s.max(hf.confidence)));
            return Err(AlignError::LowConfidence { best });
        }
        // No masks at all: trust the holes pose.
        return Ok(holes_result(hf, bh.len(), fh.len(), notes));
    }
    if let Some(sf) = shape_fit {
        return shape_result(sf, cfg, notes);
    }
    Err(AlignError::LowConfidence { best: best_score })
}

fn diag_of(img: &RgbaImage) -> f64 {
    ((img.width as f64).powi(2) + (img.height as f64).powi(2)).sqrt()
}

/// Manual alignment from corresponding point pairs.
///
/// `front_points[i]` corresponds to `back_points[i]` (both in full-res pixel
/// coordinates). Needs at least 2 pairs; with exactly 2 the similarity is
/// exact, with more it is a least-squares fit (closed form, Procrustes in
/// complex form). `mirrored` selects the reflection (use `true` for a board
/// that was turned over).
///
/// Errors: [`AlignError::NotEnoughFeatures`] for fewer than 2 pairs,
/// [`AlignError::InvalidInput`] for mismatched lengths or non-finite values,
/// [`AlignError::DegeneratePoints`] when either point set has (near) zero
/// spread, [`AlignError::SingularTransform`] if the fit degenerates.
///
/// Confidence is `1 - rms / spread`, where `spread` is the smaller RMS radius
/// of the two point clouds around its centroid; it is 1.0 for an exact fit.
pub fn apply_manual_pairs(
    front_points: &[[f64; 2]],
    back_points: &[[f64; 2]],
    mirrored: bool,
) -> Result<AlignmentResult, AlignError> {
    if front_points.len() != back_points.len() {
        return Err(AlignError::InvalidInput(format!(
            "front has {} points but back has {}",
            front_points.len(),
            back_points.len()
        )));
    }
    let n = front_points.len();
    if n < 2 {
        return Err(AlignError::NotEnoughFeatures);
    }
    if front_points
        .iter()
        .chain(back_points.iter())
        .any(|p| !p[0].is_finite() || !p[1].is_finite())
    {
        return Err(AlignError::InvalidInput(
            "point coordinates must be finite".into(),
        ));
    }
    let spread = |pts: &[[f64; 2]]| -> f64 {
        let mut c = [0.0f64; 2];
        for p in pts {
            c[0] += p[0];
            c[1] += p[1];
        }
        c[0] /= pts.len() as f64;
        c[1] /= pts.len() as f64;
        let mut s = 0.0;
        for p in pts {
            s += (p[0] - c[0]).powi(2) + (p[1] - c[1]).powi(2);
        }
        s / pts.len() as f64
    };
    let sb = spread(back_points);
    let sf = spread(front_points);
    if sb < 1e-9 || sf < 1e-9 {
        return Err(AlignError::DegeneratePoints);
    }
    let transform = solve_similarity(back_points, front_points, mirrored)
        .ok_or(AlignError::DegeneratePoints)?;
    if !pose_manual_sane(&transform) {
        return Err(AlignError::SingularTransform);
    }
    let mut sum = 0.0;
    for i in 0..n {
        let q = transform.apply(back_points[i]);
        sum += (q[0] - front_points[i][0]).powi(2) + (q[1] - front_points[i][1]).powi(2);
    }
    let rms = (sum / n as f64).sqrt();
    let spread_ref = sb.min(sf).sqrt();
    let confidence = (1.0 - rms / spread_ref.max(1e-9)).clamp(0.0, 1.0) as f32;
    let matched_pairs = back_points
        .iter()
        .zip(front_points.iter())
        .map(|(&b, &f)| (b, f))
        .collect();
    let notes = vec![format!(
        "manual: {} pairs, RMS {:.2} px, confidence {:.3}, rotation {:.2} deg, scale {:.4}, {}",
        n,
        rms,
        confidence,
        transform.rotation_deg,
        transform.scale,
        if mirrored { "mirrored" } else { "unmirrored" }
    )];
    Ok(AlignmentResult {
        transform,
        method: AlignmentMethod::Manual,
        confidence,
        inliers: n,
        matched_pairs,
        residual_rms_px: rms,
        notes,
    })
}

fn pose_manual_sane(t: &MirrorTransform) -> bool {
    t.scale.is_finite() && t.scale > 1e-9 && t.matrix.iter().flatten().all(|v| v.is_finite())
}
