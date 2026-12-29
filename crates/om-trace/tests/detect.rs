//! End-to-end synthetic tests for `om-trace`.

mod common;

use common::{
    check_invariants, dist_to_stroke, max_dist_polyline_to_polyline, max_output_deviation, Synth,
};
use om_trace::{detect_trace, detect_trace_with_max_dim, DetectError, DEFAULT_MAX_DIM};

fn detect(s: &Synth, click: [f32; 2]) -> Result<om_trace::DetectedTrace, DetectError> {
    let rgba = s.render();
    detect_trace(&rgba, s.w, s.h, click)
}

/// Endpoints ordered left-to-right; the polyline direction is arbitrary.
fn ends(t: &om_trace::DetectedTrace) -> ([f32; 2], [f32; 2]) {
    let a = t.points[0];
    let b = *t.points.last().unwrap();
    if a[0] <= b[0] {
        (a, b)
    } else {
        (b, a)
    }
}

// ---------------------------------------------------------------------------
// Straight traces
// ---------------------------------------------------------------------------

#[test]
fn horizontal_straight_trace() {
    let s = Synth::new(600, 400)
        .noise(2)
        .polyline(&[[80.0, 200.5], [520.0, 200.5]], 8.0);
    let t = detect(&s, [300.0, 200.5]).expect("horizontal trace");
    check_invariants(&t, 600, 400);
    eprintln!("horizontal: {t:?}");
    assert!(
        t.points.len() <= 3,
        "straight trace should be ~2 points: {:?}",
        t.points
    );
    let first = t.points[0];
    let last = *t.points.last().unwrap();
    // Round caps extend the visible trace by width/2 = 4 px beyond each end.
    assert!((first[0] - 76.0).abs() <= 4.0, "x start {} ~ 76", first[0]);
    assert!((last[0] - 524.0).abs() <= 4.0, "x end {} ~ 524", last[0]);
    for p in &t.points {
        assert!((p[1] - 200.5).abs() <= 1.0, "y {} ~ 200.5", p[1]);
    }
    assert!(
        (t.length_px - 448.0).abs() <= 14.0,
        "length {} ~ 448",
        t.length_px
    );
    assert!((t.width_px - 8.0).abs() <= 2.0, "width {} ~ 8", t.width_px);
}

#[test]
fn vertical_straight_trace() {
    let s = Synth::new(400, 600)
        .noise(2)
        .polyline(&[[200.5, 60.0], [200.5, 540.0]], 10.0);
    let t = detect(&s, [200.5, 300.0]).expect("vertical trace");
    check_invariants(&t, 400, 600);
    eprintln!("vertical: {t:?}");
    assert!(t.points.len() <= 3, "straight trace: {:?}", t.points);
    let first = t.points[0];
    let last = *t.points.last().unwrap();
    for p in &t.points {
        assert!((p[0] - 200.5).abs() <= 1.0, "x {} ~ 200.5", p[0]);
    }
    assert!((first[1] - 55.0).abs() <= 4.0, "y start {} ~ 55", first[1]);
    assert!((last[1] - 545.0).abs() <= 4.0, "y end {} ~ 545", last[1]);
    assert!(
        (t.length_px - 490.0).abs() <= 16.0,
        "length {} ~ 490",
        t.length_px
    );
    assert!(
        (t.width_px - 10.0).abs() <= 2.5,
        "width {} ~ 10",
        t.width_px
    );
}

#[test]
fn diagonal_45_trace() {
    let true_line = [[100.0, 500.0], [500.0, 100.0]];
    let s = Synth::new(600, 600).noise(2).polyline(&true_line, 8.0);
    let t = detect(&s, [300.0, 300.0]).expect("45 degree trace");
    check_invariants(&t, 600, 600);
    eprintln!("diagonal: {t:?}");
    assert!(t.points.len() <= 3, "straight diagonal: {:?}", t.points);
    assert!(
        max_output_deviation(&t.points, &true_line, 8.0) <= 1.5,
        "off diagonal: {:?}",
        t.points
    );
    let (first, last) = ends(&t);
    // Caps extend by 4 px along the 45 degree direction: (4/sqrt2, -4/sqrt2).
    assert!(
        (first[0] - 97.17).abs() <= 4.0 && (first[1] - 502.83).abs() <= 4.0,
        "{first:?}"
    );
    assert!(
        (last[0] - 502.83).abs() <= 4.0 && (last[1] - 97.17).abs() <= 4.0,
        "{last:?}"
    );
    let expected = 400.0 * 2.0f32.sqrt() + 8.0;
    assert!(
        (t.length_px - expected).abs() <= 16.0,
        "length {} ~ {expected}",
        t.length_px
    );
    assert!((t.width_px - 8.0).abs() <= 2.0, "width {} ~ 8", t.width_px);
}

// ---------------------------------------------------------------------------
// Corners
// ---------------------------------------------------------------------------

#[test]
fn multi_corner_45_route() {
    // horizontal -> 45 degree -> horizontal ("jog")
    let path = [
        [80.0, 120.0],
        [220.0, 120.0],
        [340.0, 240.0],
        [520.0, 240.0],
    ];
    let s = Synth::new(700, 400).noise(2).polyline(&path, 8.0);
    let t = detect(&s, [150.0, 120.0]).expect("jog trace");
    check_invariants(&t, 700, 400);
    eprintln!("jog: {t:?}");
    assert!(
        (3..=5).contains(&t.points.len()),
        "expected 3-5 points for the 45 degree route: {:?}",
        t.points
    );
    for p in &t.points {
        assert!(
            dist_to_stroke(*p, &path, 8.0) <= 3.0,
            "point {p:?} far from true centreline"
        );
    }
    // Corner vertices near the true corners.
    for corner in [[220.0, 120.0], [340.0, 240.0]] {
        let nearest = t
            .points
            .iter()
            .map(|p| ((p[0] - corner[0]).powi(2) + (p[1] - corner[1]).powi(2)).sqrt())
            .fold(f32::INFINITY, f32::min);
        assert!(
            nearest <= 3.5,
            "no vertex near corner {corner:?} (nearest {nearest})"
        );
    }
    let worst = max_output_deviation(&t.points, &path, 8.0);
    assert!(worst <= 3.0, "output deviates from centreline by {worst}");
    let covered = max_dist_polyline_to_polyline(&path, &t.points);
    assert!(covered <= 4.0, "centreline not covered: max gap {covered}");
    let first = t.points[0];
    let last = *t.points.last().unwrap();
    assert!((first[0] - 76.0).abs() <= 4.0, "start x {}", first[0]);
    assert!((last[0] - 524.0).abs() <= 4.0, "end x {}", last[0]);
}

#[test]
fn l_shape_90_corner() {
    let path = [[100.0, 300.0], [400.0, 300.0], [400.0, 100.0]];
    let s = Synth::new(600, 450).noise(2).polyline(&path, 10.0);
    let t = detect(&s, [250.0, 300.0]).expect("L trace");
    check_invariants(&t, 600, 450);
    eprintln!("L: {t:?}");
    assert!(
        (3..=4).contains(&t.points.len()),
        "L shape points: {:?}",
        t.points
    );
    for p in &t.points {
        assert!(
            dist_to_stroke(*p, &path, 10.0) <= 3.0,
            "point {p:?} far from true centreline"
        );
    }
    let corner = [400.0, 300.0];
    let nearest = t
        .points
        .iter()
        .map(|p| ((p[0] - corner[0]).powi(2) + (p[1] - corner[1]).powi(2)).sqrt())
        .fold(f32::INFINITY, f32::min);
    assert!(nearest <= 3.5, "corner vertex off by {nearest}");
    assert!(max_output_deviation(&t.points, &path, 10.0) <= 3.0);
    let first = t.points[0];
    let last = *t.points.last().unwrap();
    assert!((first[0] - 95.0).abs() <= 4.0, "start x {}", first[0]);
    assert!((last[1] - 95.0).abs() <= 4.0, "end y {}", last[1]);
    assert!(
        (t.width_px - 10.0).abs() <= 2.5,
        "width {} ~ 10",
        t.width_px
    );
}

// ---------------------------------------------------------------------------
// Contrast / width variants
// ---------------------------------------------------------------------------

#[test]
fn low_contrast_with_noise_and_gradient() {
    // dL ~ 8-10 sRGB levels: uniformly +9 over the mask, plus noise + gradient.
    let trace_colour = [51, 117, 73];
    let s = Synth::new(700, 500)
        .trace_colour(trace_colour)
        .noise(2)
        .gradient(0.10)
        .polyline(&[[80.0, 250.5], [620.0, 250.5]], 9.0);
    let t = detect(&s, [350.0, 250.5]).expect("low contrast trace");
    check_invariants(&t, 700, 500);
    eprintln!("low contrast: {t:?}");
    assert!(t.points.len() <= 3, "straight trace: {:?}", t.points);
    let first = t.points[0];
    let last = *t.points.last().unwrap();
    assert!((first[0] - 75.5).abs() <= 6.0, "x start {}", first[0]);
    assert!((last[0] - 624.5).abs() <= 6.0, "x end {}", last[0]);
    for p in &t.points {
        assert!((p[1] - 250.5).abs() <= 1.5, "y {} ~ 250.5", p[1]);
    }
    assert!((t.width_px - 9.0).abs() <= 3.0, "width {} ~ 9", t.width_px);
}

#[test]
fn thin_trace_4px() {
    let s = Synth::new(600, 400)
        .noise(2)
        .polyline(&[[80.0, 200.5], [520.0, 200.5]], 4.5);
    let t = detect(&s, [300.0, 200.5]).expect("thin trace");
    check_invariants(&t, 600, 400);
    eprintln!("thin: {t:?}");
    assert!(t.points.len() <= 3, "straight trace: {:?}", t.points);
    let first = t.points[0];
    let last = *t.points.last().unwrap();
    assert!((first[0] - 77.75).abs() <= 4.0, "x start {}", first[0]);
    assert!((last[0] - 522.25).abs() <= 4.0, "x end {}", last[0]);
    for p in &t.points {
        assert!((p[1] - 200.5).abs() <= 1.2, "y {} ~ 200.5", p[1]);
    }
    assert!(
        (t.width_px - 4.5).abs() <= 2.2,
        "width {} ~ 4.5",
        t.width_px
    );
}

#[test]
fn wide_trace_40px() {
    let s = Synth::new(900, 600)
        .noise(2)
        .polyline(&[[100.0, 300.5], [800.0, 300.5]], 40.0);
    let t = detect(&s, [450.0, 300.5]).expect("wide trace");
    check_invariants(&t, 900, 600);
    eprintln!("wide: {t:?}");
    assert!(t.points.len() <= 3, "straight trace: {:?}", t.points);
    let first = t.points[0];
    let last = *t.points.last().unwrap();
    // Round caps extend by 20 px.
    assert!((first[0] - 80.0).abs() <= 6.0, "x start {}", first[0]);
    assert!((last[0] - 820.0).abs() <= 6.0, "x end {}", last[0]);
    for p in &t.points {
        assert!((p[1] - 300.5).abs() <= 1.5, "y {} ~ 300.5", p[1]);
    }
    assert!(
        (t.width_px - 40.0).abs() <= 5.0,
        "width {} ~ 40",
        t.width_px
    );
    assert!(
        (t.length_px - 740.0).abs() <= 20.0,
        "length {} ~ 740",
        t.length_px
    );
}

#[test]
fn low_contrast_stronger_gradient_and_noise() {
    // +8 sRGB levels (~3.7 Lab units), noise +-3, 12% lighting gradient, 12 px wide.
    let s = Synth::new(700, 500)
        .trace_colour([50, 116, 72])
        .noise(3)
        .gradient(0.12)
        .polyline(&[[80.0, 250.5], [620.0, 250.5]], 12.0);
    let t = detect(&s, [350.0, 250.5]).expect("low contrast trace with gradient");
    check_invariants(&t, 700, 500);
    eprintln!("low contrast 2: {t:?}");
    assert!(t.points.len() <= 3, "straight trace: {:?}", t.points);
    let (first, last) = ends(&t);
    assert!((first[0] - 74.0).abs() <= 6.5, "x start {}", first[0]);
    assert!((last[0] - 626.0).abs() <= 6.5, "x end {}", last[0]);
    for p in &t.points {
        assert!((p[1] - 250.5).abs() <= 1.5, "y {} ~ 250.5", p[1]);
    }
    assert!(
        (t.width_px - 12.0).abs() <= 3.0,
        "width {} ~ 12",
        t.width_px
    );
}

#[test]
fn darker_trace_than_substrate() {
    // Polarity independence: the trace is darker than the solder mask.
    let s = Synth::new(700, 500)
        .trace_colour([30, 96, 52])
        .noise(2)
        .gradient(0.10)
        .polyline(&[[80.0, 250.5], [620.0, 250.5]], 10.0);
    let t = detect(&s, [350.0, 250.5]).expect("darker trace");
    check_invariants(&t, 700, 500);
    eprintln!("darker: {t:?}");
    assert!(t.points.len() <= 3, "straight trace: {:?}", t.points);
    let (first, last) = ends(&t);
    assert!((first[0] - 75.0).abs() <= 6.0, "x start {}", first[0]);
    assert!((last[0] - 625.0).abs() <= 6.0, "x end {}", last[0]);
    for p in &t.points {
        assert!((p[1] - 250.5).abs() <= 1.5, "y {} ~ 250.5", p[1]);
    }
    assert!(
        (t.width_px - 10.0).abs() <= 2.5,
        "width {} ~ 10",
        t.width_px
    );
}

// ---------------------------------------------------------------------------
// Pads and junctions
// ---------------------------------------------------------------------------

#[test]
fn trace_ending_in_pad() {
    let s = Synth::new(700, 400)
        .noise(2)
        .polyline(&[[80.0, 200.5], [450.0, 200.5]], 8.0)
        .pad(450.0, 180.0, 500.0, 220.0);
    let t = detect(&s, [250.0, 200.5]).expect("trace with pad");
    check_invariants(&t, 700, 400);
    eprintln!("pad: {t:?}");
    assert!(t.points.len() <= 6, "too many points: {:?}", t.points);
    for p in &t.points {
        assert!(
            p[1] >= 175.0 && p[1] <= 225.0,
            "point {p:?} wandered off the trace/pad"
        );
    }
    let first = t.points[0];
    let last = *t.points.last().unwrap();
    assert!((first[0] - 76.0).abs() <= 4.0, "start x {}", first[0]);
    // Ends inside / near the pad.
    assert!(
        last[0] >= 448.0 && last[0] <= 505.0 && (last[1] - 200.5).abs() <= 4.0,
        "end {last:?} not in pad"
    );
    // Follows the trace centreline up to the pad.
    let trace_line = [[80.0, 200.5], [450.0, 200.5]];
    let up_to_pad: Vec<[f32; 2]> = t
        .points
        .iter()
        .copied()
        .map(|mut p| {
            if p[0] > 450.0 {
                p[0] = 450.0;
            }
            p
        })
        .collect();
    let worst = max_output_deviation(&up_to_pad, &trace_line, 8.0);
    assert!(worst <= 3.0, "deviates from trace centreline by {worst}");
}

#[test]
fn t_junction_follows_trunk() {
    let trunk = [[80.0, 300.5], [720.0, 300.5]];
    let s = Synth::new(800, 600)
        .noise(2)
        .polyline(&trunk, 8.0)
        .polyline(&[[400.0, 300.5], [400.0, 150.0]], 8.0);
    for click in [[250.0, 300.5], [400.0, 300.5]] {
        let t = detect(&s, click).expect("T-junction trunk");
        check_invariants(&t, 800, 600);
        eprintln!("T click {click:?}: {t:?}");
        assert!(
            t.points.len() <= 4,
            "trunk should be few points: {:?}",
            t.points
        );
        for p in &t.points {
            assert!(
                (p[1] - 300.5).abs() <= 2.5,
                "point {p:?} turned into branch"
            );
        }
        let (first, last) = ends(&t);
        assert!((first[0] - 76.0).abs() <= 5.0, "start x {}", first[0]);
        assert!((last[0] - 724.0).abs() <= 5.0, "end x {}", last[0]);
        assert!(
            (t.length_px - 648.0).abs() <= 20.0,
            "length {} ~ 648",
            t.length_px
        );
    }
}

#[test]
fn cx_junction_and_mid_pad_continue_straight() {
    // Crossing traces: clicking a trunk or the crossing itself must stay on
    // one straight line.
    let s = Synth::new(600, 600)
        .noise(2)
        .polyline(&[[100.0, 300.5], [500.0, 300.5]], 8.0)
        .polyline(&[[300.5, 100.0], [300.5, 500.0]], 8.0);
    for click in [[200.0, 300.5], [300.5, 300.5]] {
        let t = detect(&s, click).expect("crossing traces");
        check_invariants(&t, 600, 600);
        eprintln!("X click {click:?}: {t:?}");
        assert!(
            t.points.len() <= 3,
            "straight through crossing: {:?}",
            t.points
        );
        let horizontal = t.points.iter().all(|p| (p[1] - 300.5).abs() <= 2.5)
            && t.points.iter().any(|p| (p[0] - 95.0).abs() <= 5.0)
            && t.points.iter().any(|p| (p[0] - 503.75).abs() <= 5.0);
        let vertical = t.points.iter().all(|p| (p[0] - 300.5).abs() <= 2.5)
            && t.points.iter().any(|p| (p[1] - 95.0).abs() <= 5.0)
            && t.points.iter().any(|p| (p[1] - 503.75).abs() <= 5.0);
        assert!(
            horizontal || vertical,
            "did not follow a trunk straight: {:?}",
            t.points
        );
    }

    // Pad in the middle of a trace: the trace passes straight through.
    let s = Synth::new(700, 400)
        .noise(2)
        .polyline(&[[80.0, 200.5], [620.0, 200.5]], 8.0)
        .pad(330.0, 170.0, 390.0, 230.0);
    for click in [[200.0, 200.5], [360.0, 200.0]] {
        let t = detect(&s, click).expect("trace with mid pad");
        check_invariants(&t, 700, 400);
        eprintln!("mid pad click {click:?}: {t:?}");
        assert!(t.points.len() <= 4, "straight trace: {:?}", t.points);
        for p in &t.points {
            assert!((p[1] - 200.5).abs() <= 2.0, "point {p:?} left centreline");
        }
        let (first, last) = ends(&t);
        assert!((first[0] - 76.0).abs() <= 5.0, "start x {}", first[0]);
        assert!((last[0] - 624.0).abs() <= 5.0, "end x {}", last[0]);
    }
}

// ---------------------------------------------------------------------------
// Coordinates, downscaling, determinism
// ---------------------------------------------------------------------------

#[test]
fn pixel_centre_coordinate_convention() {
    // Trace centreline at y = 100.5 (between pixel centres 100.5 and 101.5 when
    // indexing from 0: pixel row 100 has centre 100.5). Odd width keeps the
    // mask symmetric about 100.5.
    let s = Synth::new(300, 200)
        .noise(1)
        .polyline(&[[60.0, 100.5], [240.0, 100.5]], 11.0);
    let t = detect(&s, [150.0, 100.5]).expect("convention trace");
    check_invariants(&t, 300, 200);
    eprintln!("convention: {t:?}");
    for p in &t.points {
        assert!(
            (p[1] - 100.5).abs() <= 0.6,
            "y {} should be ~100.5 (pixel-centre +0.5 convention)",
            p[1]
        );
    }
    let first = t.points[0];
    let last = *t.points.last().unwrap();
    // Round caps extend by 5.5 px: true ends at 54.5 and 245.5.
    assert!(
        (first[0] - 54.5).abs() <= 2.5,
        "x start {} ~ 54.5",
        first[0]
    );
    assert!((last[0] - 245.5).abs() <= 2.5, "x end {} ~ 245.5", last[0]);
    assert!(
        (t.length_px - 191.0).abs() <= 6.0,
        "length {} ~ 191",
        t.length_px
    );
}

#[test]
fn determinism() {
    let s = Synth::new(500, 350).noise(3).polyline(
        &[[60.0, 80.0], [260.0, 80.0], [360.0, 180.0], [440.0, 180.0]],
        9.0,
    );
    let rgba = s.render();
    let a = detect_trace(&rgba, 500, 350, [150.0, 80.0]);
    let b = detect_trace(&rgba, 500, 350, [150.0, 80.0]);
    assert_eq!(a, b);
    assert!(a.is_ok());
}

#[test]
fn downscale_large_image_maps_back_to_full_res() {
    // 2400x1600 (> DEFAULT_MAX_DIM): diagonal trace across the frame.
    let (w, h) = (2400u32, 1600u32);
    let true_line = [[100.0, 1400.0], [2300.0, 200.0]];
    let width = 16.0f32;
    let s = Synth::new(w, h).noise(1).polyline(&true_line, width);
    let rgba = s.render();
    assert!(w > DEFAULT_MAX_DIM);
    let t = detect_trace(&rgba, w, h, [1200.0, 800.0]).expect("large diagonal");
    check_invariants(&t, w, h);
    eprintln!("downscale: {t:?}");
    assert!(t.points.len() <= 3, "straight diagonal: {:?}", t.points);
    assert!(
        max_output_deviation(&t.points, &true_line, width) <= 3.5,
        "off true line: {:?}",
        t.points
    );
    // Endpoints ordered left-to-right (bottom-left start, top-right end).
    let (first, last) = ends(&t);
    let expected_len = {
        let dx = true_line[1][0] - true_line[0][0];
        let dy = true_line[1][1] - true_line[0][1];
        (dx * dx + dy * dy).sqrt()
    };
    assert!(
        (first[0] - 96.0).abs() <= 8.0 && (first[1] - 1402.0).abs() <= 8.0,
        "start {first:?} not near full-res true start"
    );
    assert!(
        (last[0] - 2304.0).abs() <= 8.0 && (last[1] - 198.0).abs() <= 8.0,
        "end {last:?} not near full-res true end"
    );
    assert!(
        (t.length_px - (expected_len + width)).abs() <= 0.04 * expected_len,
        "length {} ~ {}",
        t.length_px,
        expected_len + width
    );
    assert!(
        (t.width_px - width).abs() <= 4.0,
        "width {} ~ {width}",
        t.width_px
    );
}

#[test]
fn with_max_dim_controls_working_resolution() {
    let true_line = [[60.0, 480.0], [740.0, 180.0]];
    let s = Synth::new(800, 600).noise(1).polyline(&true_line, 12.0);
    let rgba = s.render();
    for max_dim in [800u32, 500, 300] {
        let t = detect_trace_with_max_dim(&rgba, 800, 600, [400.0, 330.0], max_dim)
            .unwrap_or_else(|e| panic!("max_dim {max_dim}: {e:?}"));
        check_invariants(&t, 800, 600);
        let dev = max_output_deviation(&t.points, &true_line, 12.0);
        assert!(
            dev <= 4.0,
            "max_dim {max_dim}: off true line by {dev}: {:?}",
            t.points
        );
        let (first, last) = ends(&t);
        assert!(
            (first[0] - 60.0).abs() <= 12.0 && (first[1] - 480.0).abs() <= 12.0,
            "max_dim {max_dim}: start {first:?}"
        );
        assert!(
            (last[0] - 740.0).abs() <= 12.0 && (last[1] - 180.0).abs() <= 12.0,
            "max_dim {max_dim}: end {last:?}"
        );
    }
}

#[test]
fn click_on_or_near_trace_edge() {
    let s = Synth::new(600, 400)
        .noise(2)
        .polyline(&[[80.0, 200.5], [520.0, 200.5]], 8.0);
    // On the trace edge (y = 204.5, trace spans 196.5..204.5): still detects.
    for click in [[300.0, 204.5], [300.0, 205.0]] {
        let t = detect(&s, click).expect("edge click should detect the trace");
        check_invariants(&t, 600, 400);
        eprintln!("edge click {click:?}: {t:?}");
        assert!(t.points.len() <= 3, "straight trace: {:?}", t.points);
        for p in &t.points {
            assert!((p[1] - 200.5).abs() <= 1.5, "y {} ~ 200.5", p[1]);
        }
    }
    // Clearly on the background beside the trace: no trace detected.
    let err = detect(&s, [300.0, 208.0]).expect_err("background beside trace must fail");
    assert!(
        matches!(
            err,
            DetectError::TraceNotFound | DetectError::TraceTooShort | DetectError::TraceTooBroad
        ),
        "unexpected error: {err:?}"
    );
}

#[test]
fn short_stub_reports_too_short() {
    // A small isolated copper dot: no trace-length component.
    let s = Synth::new(600, 400)
        .noise(2)
        .pad(290.0, 190.0, 310.0, 210.0);
    assert_eq!(detect(&s, [300.0, 200.0]), Err(DetectError::TraceTooShort));
    // A 6 px long stub with round caps (~14 px of copper): centreline too short.
    let s = Synth::new(600, 400)
        .noise(2)
        .polyline(&[[300.0, 200.5], [306.0, 200.5]], 8.0);
    assert_eq!(detect(&s, [303.0, 200.5]), Err(DetectError::TraceTooShort));
}

// ---------------------------------------------------------------------------
// Negative cases
// ---------------------------------------------------------------------------

#[test]
fn flat_image_reports_error() {
    let s = Synth::new(400, 300).noise(2);
    let err = detect(&s, [200.0, 150.0]).expect_err("flat image must fail");
    assert_eq!(err, DetectError::TooLittleContrast);
    assert!(!err.message().is_empty());
}

#[test]
fn click_on_background_far_from_trace_reports_error() {
    let s = Synth::new(600, 400)
        .noise(2)
        .polyline(&[[80.0, 80.0], [220.0, 80.0]], 8.0);
    let err = detect(&s, [450.0, 300.0]).expect_err("background click must fail");
    assert!(
        matches!(
            err,
            DetectError::TraceNotFound | DetectError::TraceTooShort | DetectError::TraceTooBroad
        ),
        "unexpected error for background click: {err:?}"
    );
    assert_eq!(err, DetectError::TraceNotFound);
}

#[test]
fn click_outside_or_non_finite() {
    let s = Synth::new(300, 200).noise(1);
    let rgba = s.render();
    for click in [
        [-1.0f32, 50.0],
        [50.0, -0.1],
        [300.0, 50.0],
        [50.0, 200.0],
        [f32::NAN, 50.0],
        [50.0, f32::INFINITY],
        [f32::NEG_INFINITY, 50.0],
    ] {
        assert_eq!(
            detect_trace(&rgba, 300, 200, click),
            Err(DetectError::ClickOutside),
            "click {click:?}"
        );
    }
}

#[test]
fn empty_or_short_buffer() {
    let s = Synth::new(64, 64).noise(1);
    let rgba = s.render();
    assert_eq!(
        detect_trace(&rgba, 0, 64, [10.0, 10.0]),
        Err(DetectError::EmptyImage)
    );
    assert_eq!(
        detect_trace(&rgba, 64, 0, [10.0, 10.0]),
        Err(DetectError::EmptyImage)
    );
    assert_eq!(
        detect_trace(&[], 64, 64, [10.0, 10.0]),
        Err(DetectError::EmptyImage)
    );
    let short = &rgba[..rgba.len() - 1];
    assert_eq!(
        detect_trace(short, 64, 64, [10.0, 10.0]),
        Err(DetectError::EmptyImage)
    );
    // Extra bytes beyond width*height*4 are tolerated.
    let mut long = rgba.clone();
    long.extend_from_slice(&[0, 0, 0, 0, 1, 2]);
    let _ = detect_trace(&long, 64, 64, [10.0, 10.0]);
}

#[test]
fn tiny_image_reports_error() {
    for (w, h) in [(4u32, 4u32), (7, 7), (8, 3), (1, 100)] {
        let rgba = vec![100u8; (w * h * 4) as usize];
        let res = detect_trace(&rgba, w, h, [1.0, 1.0]);
        assert!(res.is_err(), "{w}x{h} should error");
    }
}

#[test]
fn huge_uniform_pour_reports_too_broad() {
    // Substrate everywhere, a large copper pour covering the right 2/3 of the
    // frame, and a narrow neck (10 px) sticking out of it. Clicking the neck
    // seeds from copper but the local ring is mostly substrate, so the flood
    // fill runs from the neck into the pour and covers > 45% of the frame.
    let (w, h) = (600u32, 400u32);
    let mut rgba = vec![255u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let in_pour = x >= 200;
            let in_neck = (140..200).contains(&x) && (195..205).contains(&y);
            let c = if in_pour || in_neck {
                [86u8, 160, 96]
            } else {
                [42u8, 108, 64]
            };
            let o = ((y * w + x) * 4) as usize;
            rgba[o] = c[0];
            rgba[o + 1] = c[1];
            rgba[o + 2] = c[2];
        }
    }
    let res = detect_trace(&rgba, w, h, [170.0, 200.0]);
    assert_eq!(res, Err(DetectError::TraceTooBroad), "neck into pour click");

    // Deep inside the pour the local ring is pure pour -> no local contrast;
    // either way it must not be reported as a detected trace.
    let res = detect_trace(&rgba, w, h, [450.0, 200.0]);
    assert!(res.is_err(), "deep pour click must error: {res:?}");
    assert!(
        matches!(
            res,
            Err(DetectError::TraceNotFound)
                | Err(DetectError::TooLittleContrast)
                | Err(DetectError::TraceTooBroad)
        ),
        "unexpected error: {res:?}"
    );
}

#[test]
fn error_messages_are_distinct_and_non_empty() {
    let all = [
        DetectError::EmptyImage,
        DetectError::ClickOutside,
        DetectError::TooLittleContrast,
        DetectError::TraceNotFound,
        DetectError::TraceTooShort,
        DetectError::TraceTooBroad,
    ];
    for (i, a) in all.iter().enumerate() {
        assert!(!a.message().is_empty());
        for b in all.iter().skip(i + 1) {
            assert_ne!(a.message(), b.message());
        }
    }
}

// ---------------------------------------------------------------------------
// Performance sanity
// ---------------------------------------------------------------------------

#[test]
fn performance_sanity_1600x1000() {
    let s = Synth::new(1600, 1000).noise(2).polyline(
        &[
            [100.0, 200.0],
            [700.0, 200.0],
            [1100.0, 600.0],
            [1500.0, 600.0],
        ],
        8.0,
    );
    let rgba = s.render();
    let start = std::time::Instant::now();
    let t = detect_trace(&rgba, 1600, 1000, [400.0, 200.0]).expect("1600x1000 trace");
    let elapsed = start.elapsed();
    check_invariants(&t, 1600, 1000);
    eprintln!("1600x1000 detection took {elapsed:?}: {t:?}");
    assert!(t.points.len() <= 6, "points: {:?}", t.points);
    // Very generous bound: this suite runs in the debug profile; release is
    // well under the ~250 ms target.
    assert!(
        elapsed.as_secs_f32() < 4.0,
        "detection too slow: {elapsed:?}"
    );
}
