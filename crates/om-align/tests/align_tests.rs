//! Integration tests on deterministic synthetic board scans.

use om_align::rng::Rng;
use om_align::synth::{generate, SynthPair, SynthSpec};
use om_align::{
    align_sides, apply_manual_pairs, detect_board_mask, detect_holes, overlay, warp_image,
    AlignConfig, AlignError, AlignMethod, AlignmentMethod, HoleDetectionConfig, MaskConfig,
    MirrorTransform, RgbaImage,
};

fn wrap_deg(mut a: f64) -> f64 {
    a %= 360.0;
    if a > 180.0 {
        a -= 360.0;
    }
    if a <= -180.0 {
        a += 360.0;
    }
    a
}

fn gt_rotation_deg(spec: &SynthSpec) -> f64 {
    wrap_deg(spec.rotation_deg)
}

/// Mean and max distance between transformed ground-truth back holes and the
/// corresponding ground-truth front holes.
fn hole_position_errors(pair: &SynthPair, t: &MirrorTransform) -> (f64, f64) {
    assert_eq!(pair.front_holes.len(), pair.back_holes.len());
    let mut sum = 0.0;
    let mut max = 0.0f64;
    for (f, b) in pair.front_holes.iter().zip(pair.back_holes.iter()) {
        let p = t.apply(b.position);
        let d = ((p[0] - f.position[0]).powi(2) + (p[1] - f.position[1]).powi(2)).sqrt();
        sum += d;
        max = max.max(d);
    }
    let n = pair.front_holes.len() as f64;
    (sum / n, max)
}

fn default_pair() -> (SynthSpec, SynthPair) {
    let spec = SynthSpec::default();
    let pair = generate(&spec);
    (spec, pair)
}

#[test]
fn auto_align_recovers_mirrored_rotated_board() {
    let (spec, pair) = default_pair();
    // Sanity: the generator produced the expected number of holes.
    assert_eq!(pair.front_holes.len(), spec.hole_count + 2);

    // Detector finds every ground-truth hole on both sides.
    let fh = detect_holes(&pair.front, &HoleDetectionConfig::default());
    let bh = detect_holes(&pair.back, &HoleDetectionConfig::default());
    assert_eq!(fh.len(), pair.front_holes.len(), "front holes: {fh:?}");
    assert_eq!(bh.len(), pair.back_holes.len(), "back holes: {bh:?}");
    for truth in &pair.back_holes {
        let d = bh
            .iter()
            .map(|detected| {
                ((detected.position[0] - truth.position[0]).powi(2)
                    + (detected.position[1] - truth.position[1]).powi(2))
                .sqrt()
            })
            .fold(f64::INFINITY, f64::min);
        assert!(d < 1.5, "back hole offset {d} px");
    }
    for truth in &pair.front_holes {
        let d = fh
            .iter()
            .map(|detected| {
                ((detected.position[0] - truth.position[0]).powi(2)
                    + (detected.position[1] - truth.position[1]).powi(2))
                .sqrt()
            })
            .fold(f64::INFINITY, f64::min);
        assert!(d < 2.0, "front hole offset {d} px");
    }

    let cfg = AlignConfig::default();
    let res = align_sides(&pair.front, &pair.back, &cfg).expect("auto alignment");
    assert_eq!(
        res.method,
        AlignmentMethod::Combined,
        "notes: {:?}",
        res.notes
    );
    assert!(res.confidence > 0.75, "confidence {}", res.confidence);
    assert!(
        res.inliers >= 10,
        "inliers {} notes {:?}",
        res.inliers,
        res.notes
    );
    assert!(res.transform.mirrored);
    assert!(res.residual_rms_px < 1.5, "rms {}", res.residual_rms_px);
    assert!(!res.notes.is_empty());

    // Accuracy against the ground truth.
    let (mean_err, max_err) = hole_position_errors(&pair, &res.transform);
    assert!(
        mean_err < 2.5,
        "mean hole error {mean_err} px; notes {:?}",
        res.notes
    );
    assert!(max_err < 5.0, "max hole error {max_err} px");
    let rot_err = wrap_deg(res.transform.rotation_deg - gt_rotation_deg(&spec)).abs();
    assert!(rot_err < 0.7, "rotation error {rot_err} deg");
    let scale_err = (res.transform.scale - spec.scale).abs() / spec.scale;
    assert!(scale_err < 0.01, "scale error {scale_err}");

    // Matched pairs echo inlier hole correspondences.
    assert_eq!(res.matched_pairs.len(), res.inliers);
    for (back_pt, front_pt) in &res.matched_pairs {
        let p = res.transform.apply(*back_pt);
        let d = ((p[0] - front_pt[0]).powi(2) + (p[1] - front_pt[1]).powi(2)).sqrt();
        assert!(d < 10.0, "inlier residual {d} px");
    }
    // Transform round trip is consistent.
    let inv = res.transform.invert().unwrap();
    let q = inv.apply(res.transform.apply([123.0, 456.0]));
    assert!((q[0] - 123.0).abs() < 1e-6 && (q[1] - 456.0).abs() < 1e-6);
}

#[test]
fn auto_align_handles_upside_down_flip_and_other_angles() {
    for &rot in &[180.0 + 23.0, 180.0, -57.0, 7.5] {
        let spec = SynthSpec {
            seed: 0x0000_C0FF_EE00_0000 + (rot * 10.0) as u64,
            rotation_deg: rot,
            scale: 0.97,
            ..SynthSpec::default()
        };
        let pair = generate(&spec);
        let res = align_sides(&pair.front, &pair.back, &AlignConfig::default())
            .unwrap_or_else(|e| panic!("rotation {rot}: {e}"));
        assert_eq!(
            res.method,
            AlignmentMethod::Combined,
            "rot {rot}: {:?}",
            res.notes
        );
        let (mean_err, _) = hole_position_errors(&pair, &res.transform);
        assert!(mean_err < 2.5, "rot {rot}: mean hole error {mean_err} px");
        let rot_err = wrap_deg(res.transform.rotation_deg - gt_rotation_deg(&spec)).abs();
        assert!(rot_err < 0.7, "rot {rot}: rotation error {rot_err} deg");
        let scale_err = (res.transform.scale - spec.scale).abs() / spec.scale;
        assert!(scale_err < 0.01, "rot {rot}: scale error {scale_err}");
        assert!(res.transform.mirrored, "rot {rot}: must stay mirrored");
    }
}

#[test]
fn shape_only_aligns_silhouette() {
    let (spec, pair) = default_pair();
    let cfg = AlignConfig::with_method(AlignMethod::Shape);
    let res = align_sides(&pair.front, &pair.back, &cfg).expect("shape alignment");
    assert_eq!(res.method, AlignmentMethod::Shape);
    assert!(res.confidence >= 0.9, "shape IoU {}", res.confidence);
    assert!(res.notes.iter().any(|n| n.contains("shape: IoU")));
    assert!(res.transform.mirrored);
    let (mean_err, max_err) = hole_position_errors(&pair, &res.transform);
    assert!(
        mean_err < 6.0,
        "shape mean hole error {mean_err} px; {:?}",
        res.notes
    );
    assert!(max_err < 12.0, "shape max hole error {max_err} px");
    let rot_err = wrap_deg(res.transform.rotation_deg - gt_rotation_deg(&spec)).abs();
    assert!(rot_err < 1.2, "shape rotation error {rot_err} deg");
    let scale_err = (res.transform.scale - spec.scale).abs() / spec.scale;
    assert!(scale_err < 0.02, "shape scale error {scale_err}");

    // Shape also works on an upside-down board whose silhouette is identical
    // apart from the rotation.
    let spec180 = SynthSpec {
        rotation_deg: 180.0 + 23.0,
        ..SynthSpec::default()
    };
    let pair180 = generate(&spec180);
    let res180 = align_sides(&pair180.front, &pair180.back, &cfg).expect("shape 180");
    let (mean180, _) = hole_position_errors(&pair180, &res180.transform);
    assert!(mean180 < 6.0, "shape 180 mean hole error {mean180} px");
    let rot180 = wrap_deg(res180.transform.rotation_deg - gt_rotation_deg(&spec180)).abs();
    assert!(rot180 < 1.2, "shape 180 rotation error {rot180} deg");
}

#[test]
fn holes_only_aligns_and_reports_rms() {
    let (spec, pair) = default_pair();
    let cfg = AlignConfig::with_method(AlignMethod::Holes);
    let res = align_sides(&pair.front, &pair.back, &cfg).expect("holes alignment");
    assert_eq!(res.method, AlignmentMethod::Holes);
    assert!(res.transform.mirrored);
    assert!(
        res.inliers >= 12,
        "inliers {} ({:?})",
        res.inliers,
        res.notes
    );
    assert!(res.confidence > 0.7, "confidence {}", res.confidence);
    assert!(res.residual_rms_px < 1.2, "rms {}", res.residual_rms_px);
    assert!(res.notes.iter().any(|n| n.contains("holes:")));
    let (mean_err, _) = hole_position_errors(&pair, &res.transform);
    assert!(mean_err < 2.0, "holes mean error {mean_err} px");
    let rot_err = wrap_deg(res.transform.rotation_deg - gt_rotation_deg(&spec)).abs();
    assert!(rot_err < 0.5, "holes rotation error {rot_err} deg");
    let scale_err = (res.transform.scale - spec.scale).abs() / spec.scale;
    assert!(scale_err < 0.01, "holes scale error {scale_err}");

    // Explicit Combined mode: shape seed + hole refinement.
    let res_c = align_sides(
        &pair.front,
        &pair.back,
        &AlignConfig::with_method(AlignMethod::Combined),
    )
    .expect("combined alignment");
    assert_eq!(res_c.method, AlignmentMethod::Combined);
    let (mean_c, _) = hole_position_errors(&pair, &res_c.transform);
    assert!(mean_c < 2.0, "combined mean error {mean_c} px");
    assert!(res_c.notes.iter().any(|n| n.contains("combined:")));
}

#[test]
fn holes_only_fails_gracefully_with_too_few_holes() {
    let spec = SynthSpec {
        hole_count: 1, // only the two mounting holes + one random hole
        ..SynthSpec::default()
    };
    let pair = generate(&spec);
    assert_eq!(pair.front_holes.len(), 3);
    let cfg = AlignConfig::with_method(AlignMethod::Holes);
    let err = align_sides(&pair.front, &pair.back, &cfg).unwrap_err();
    assert_eq!(err, AlignError::NotEnoughFeatures);

    // Auto still succeeds via the silhouette when holes are missing.
    let res = align_sides(&pair.front, &pair.back, &AlignConfig::default()).expect("auto fallback");
    assert_eq!(res.method, AlignmentMethod::Shape);
    assert!(res.notes.iter().any(|n| n.contains("holes skipped")));
    let (mean_err, _) = hole_position_errors(&pair, &res.transform);
    assert!(mean_err < 6.0, "auto fallback mean error {mean_err} px");
}

#[test]
fn manual_pairs_least_squares_with_noise() {
    let (_, pair) = default_pair();
    let mut rng = Rng::new(0x1234_5678);
    // Use 5 corresponding hole pairs with small click noise on both sides.
    let indices = [0usize, 2, 5, 9, 13.min(pair.front_holes.len() - 1)];
    let mut front_pts = Vec::new();
    let mut back_pts = Vec::new();
    for &i in &indices {
        let f = pair.front_holes[i].position;
        let b = pair.back_holes[i].position;
        front_pts.push([f[0] + rng.gauss() * 0.4, f[1] + rng.gauss() * 0.4]);
        back_pts.push([b[0] + rng.gauss() * 0.4, b[1] + rng.gauss() * 0.4]);
    }
    let res = apply_manual_pairs(&front_pts, &back_pts, true).expect("manual fit");
    assert_eq!(res.method, AlignmentMethod::Manual);
    assert_eq!(res.inliers, indices.len());
    assert_eq!(res.matched_pairs.len(), indices.len());
    assert!(
        res.confidence > 0.99,
        "manual confidence {}",
        res.confidence
    );
    assert!(
        res.residual_rms_px < 1.0,
        "manual rms {}",
        res.residual_rms_px
    );
    assert!(res.transform.mirrored);
    let (mean_err, max_err) = hole_position_errors(&pair, &res.transform);
    assert!(mean_err < 1.3, "manual mean hole error {mean_err} px");
    assert!(max_err < 2.5, "manual max hole error {max_err} px");

    // Exactly two pairs are solved exactly.
    let exact = apply_manual_pairs(
        &[[100.0, 100.0], [500.0, 220.0]],
        &[[40.0, 300.0], [180.0, 900.0]],
        true,
    )
    .expect("two-point fit");
    assert!(exact.residual_rms_px < 1e-9);
    assert!((exact.confidence - 1.0).abs() < 1e-6);
    assert!(exact.transform.mirrored);
    assert!(exact.transform.determinant() < 0.0);
    // Unmirrored fit has positive determinant.
    let un = apply_manual_pairs(
        &[[100.0, 100.0], [500.0, 220.0]],
        &[[40.0, 300.0], [180.0, 900.0]],
        false,
    )
    .unwrap();
    assert!(!un.transform.mirrored);
    assert!(un.transform.determinant() > 0.0);
    // A wrong mirror flag on >2 mirrored points leaves a large residual.
    let wrong = apply_manual_pairs(&front_pts, &back_pts, false).unwrap();
    assert!(wrong.confidence < res.confidence);
    assert!(wrong.residual_rms_px > 5.0);

    // Errors.
    assert_eq!(
        apply_manual_pairs(&[[1.0, 2.0]], &[[3.0, 4.0]], true).unwrap_err(),
        AlignError::NotEnoughFeatures
    );
    assert_eq!(
        apply_manual_pairs(&[[1.0, 2.0], [3.0, 4.0]], &[[5.0, 6.0]], true).unwrap_err(),
        AlignError::InvalidInput("front has 2 points but back has 1".into())
    );
    assert_eq!(
        apply_manual_pairs(
            &[[1.0, 2.0], [1.0, 2.0], [1.0, 2.0]],
            &[[5.0, 6.0], [7.0, 8.0], [9.0, 1.0]],
            true
        )
        .unwrap_err(),
        AlignError::DegeneratePoints
    );
    assert_eq!(
        apply_manual_pairs(&[[5.0, 6.0], [7.0, 8.0]], &[[1.0, 2.0], [1.0, 2.0]], true).unwrap_err(),
        AlignError::DegeneratePoints
    );
    assert!(matches!(
        apply_manual_pairs(
            &[[0.0, 0.0], [f64::NAN, 1.0]],
            &[[1.0, 2.0], [3.0, 4.0]],
            true
        ),
        Err(AlignError::InvalidInput(_))
    ));
}

#[test]
fn warp_produces_aligned_board_and_overlay() {
    let (spec, pair) = default_pair();
    let res = align_sides(&pair.front, &pair.back, &AlignConfig::default()).expect("auto");
    let (fw, fh) = (pair.front.width, pair.front.height);
    let warped = warp_image(&pair.back, &res.transform, fw, fh);
    assert_eq!((warped.width, warped.height), (fw, fh));

    // Every ground-truth front hole centre must be dark in the warped image.
    for h in &pair.front_holes {
        let x = h.position[0].floor() as u32;
        let y = h.position[1].floor() as u32;
        let px = warped.get(x, y);
        assert_eq!(px[3], 255, "hole centre must be inside the warped board");
        let luma = 0.299 * px[0] as f32 + 0.587 * px[1] as f32 + 0.114 * px[2] as f32;
        assert!(luma < 60.0, "expected dark hole at ({x},{y}), got {px:?}");
        // The bright annular ring lies just outside the hole radius.
        let rx = (h.position[0] + h.radius as f64 + 1.0) as u32;
        let rpx = warped.get(rx, y);
        assert_eq!(rpx[3], 255);
        let rl = 0.299 * rpx[0] as f32 + 0.587 * rpx[1] as f32 + 0.114 * rpx[2] as f32;
        assert!(
            rl > 110.0,
            "expected bright ring at ({rx},{y}), got {rpx:?}"
        );
    }

    // Board region IoU between the front silhouette and the warped board.
    let front_mask = detect_board_mask(&pair.front, &MaskConfig::default()).unwrap();
    let mut inter = 0usize;
    let mut union = 0usize;
    for y in 0..fh {
        for x in 0..fw {
            let fm = front_mask.is_foreground(x as i64, y as i64);
            let px = warped.get(x, y);
            let wm = px[3] >= 128
                && (0..3).any(|c| (px[c] as f32 - spec.bg_back[c] as f32).abs() > 40.0);
            // Ignore a 2 px rim where bilinear edges mix mat and board.
            let near_edge = px[3] > 0 && px[3] < 255;
            if near_edge {
                continue;
            }
            if fm && wm {
                inter += 1;
            }
            if fm || wm {
                union += 1;
            }
        }
    }
    let iou = inter as f64 / union as f64;
    assert!(iou > 0.94, "warped board IoU {iou}");

    // Overlay: dimensions, opacity and X-ray tint.
    let ov = overlay(&pair.front, &warped, 0.5, Some([0, 220, 255]));
    assert_eq!((ov.width, ov.height), (fw, fh));
    // Sanity at one ground-truth hole centre: the cyan tint dominates the
    // red channel from the dark hole in the back image.
    let h = &pair.front_holes[0];
    let opx = ov.get(h.position[0].floor() as u32, h.position[1].floor() as u32);
    assert_eq!(opx[3], 255);
    assert!(opx[2] > opx[0], "tint should pull blue above red: {opx:?}");
    // Full-opacity untinted overlay equals the back inside the board.
    let ov_full = overlay(&pair.front, &warped, 1.0, None);
    let x = h.position[0].floor() as u32;
    let y = h.position[1].floor() as u32;
    assert_eq!(ov_full.get(x, y), warped.get(x, y));
    // Zero opacity returns the front.
    let ov_zero = overlay(&pair.front, &warped, 0.0, Some([0, 220, 255]));
    assert_eq!(ov_zero.get(x, y), pair.front.get(x, y));
}

#[test]
fn uniform_and_invalid_inputs_fail_cleanly() {
    let uniform = RgbaImage::filled(320, 240, [120, 120, 120, 255]).unwrap();

    // Auto on uniform images: nothing to align.
    let err = align_sides(&uniform, &uniform, &AlignConfig::default()).unwrap_err();
    assert!(matches!(err, AlignError::LowConfidence { .. }), "{err:?}");

    // Shape cannot find a mask on a uniform image.
    assert_eq!(
        align_sides(
            &uniform,
            &uniform,
            &AlignConfig::with_method(AlignMethod::Shape)
        )
        .unwrap_err(),
        AlignError::MaskNotFound
    );

    // Holes: no features.
    assert_eq!(
        align_sides(
            &uniform,
            &uniform,
            &AlignConfig::with_method(AlignMethod::Holes)
        )
        .unwrap_err(),
        AlignError::NotEnoughFeatures
    );

    // Manual via align_sides is rejected with guidance.
    assert!(matches!(
        align_sides(
            &uniform,
            &uniform,
            &AlignConfig::with_method(AlignMethod::Manual)
        ),
        Err(AlignError::InvalidInput(_))
    ));

    // Mask detection on uniform images.
    assert_eq!(
        detect_board_mask(&uniform, &MaskConfig::default()).unwrap_err(),
        AlignError::MaskNotFound
    );

    // Bad config.
    let bad = AlignConfig {
        min_scale: 2.0,
        max_scale: 1.0,
        ..AlignConfig::default()
    };
    assert!(matches!(
        align_sides(&uniform, &uniform, &bad),
        Err(AlignError::InvalidInput(_))
    ));

    // Tiny images.
    let tiny = RgbaImage::filled(8, 8, [0, 0, 0, 255]).unwrap();
    assert_eq!(
        align_sides(&tiny, &tiny, &AlignConfig::default()).unwrap_err(),
        AlignError::ImageTooSmall
    );

    // Malformed image buffer.
    let broken = RgbaImage {
        width: 10,
        height: 10,
        rgba: vec![0; 7],
    };
    assert!(matches!(
        align_sides(&broken, &uniform, &AlignConfig::default()),
        Err(AlignError::InvalidInput(_))
    ));
    assert!(matches!(
        RgbaImage::from_rgba(0, 10, vec![]),
        Err(AlignError::InvalidInput(_))
    ));
    assert!(matches!(
        RgbaImage::from_rgb(2, 2, &[1, 2, 3]),
        Err(AlignError::InvalidInput(_))
    ));
    // detect_holes on an empty/invalid image returns no holes.
    assert!(detect_holes(
        &RgbaImage {
            width: 0,
            height: 0,
            rgba: vec![]
        },
        &HoleDetectionConfig::default()
    )
    .is_empty());

    // Serialization of results round-trips (persistence for the UI).
    let spec = SynthSpec {
        front_size: (900, 640),
        back_size: (960, 760),
        board_margin: 90,
        corner_radius: 30.0,
        hole_count: 8,
        ..SynthSpec::default()
    };
    let pair = generate(&spec);
    let res = align_sides(&pair.front, &pair.back, &AlignConfig::default()).expect("small board");
    let json = serde_json::to_string(&res).expect("serialize result");
    let back: om_align::AlignmentResult = serde_json::from_str(&json).expect("deserialize result");
    assert_eq!(res.method, back.method);
    assert_eq!(res.inliers, back.inliers);
    assert_eq!(res.matched_pairs.len(), back.matched_pairs.len());
    for (a, b) in res.matched_pairs.iter().zip(back.matched_pairs.iter()) {
        for c in 0..2 {
            assert!((a.0[c] - b.0[c]).abs() < 1e-9 && (a.1[c] - b.1[c]).abs() < 1e-9);
        }
    }
    assert_eq!(res.notes, back.notes);
    assert_eq!(res.transform.mirrored, back.transform.mirrored);
    assert!((res.transform.rotation_deg - back.transform.rotation_deg).abs() < 1e-9);
    assert!((res.transform.scale - back.transform.scale).abs() < 1e-9);
    let p = [321.0, 654.0];
    let a = res.transform.apply(p);
    let b = back.transform.apply(p);
    assert!((a[0] - b[0]).abs() < 1e-6 && (a[1] - b[1]).abs() < 1e-6);
    let json_t = serde_json::to_string(&res.transform).unwrap();
    let t2: MirrorTransform = serde_json::from_str(&json_t).unwrap();
    assert_eq!(res.transform.mirrored, t2.mirrored);
    assert!((res.transform.determinant() - t2.determinant()).abs() < 1e-9);
}
