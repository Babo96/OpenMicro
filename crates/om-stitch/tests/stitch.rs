//! Host tests for the om-stitch engine using synthetic PCB imagery only.

use om_stitch::synthetic::{crop_tile, generate_pcb, smooth_texture, tile_to_board_matrix};
use om_stitch::{
    phase_correlation_shift, AlignmentMethod, BlendMode, Mat3, RgbaImage, StitchConfig,
    StitchError, StitchSession,
};

const BOARD_W: u32 = 2600;
const BOARD_H: u32 = 1800;
const TILE_W: u32 = 1100;
const TILE_H: u32 = 760;

fn mat_mul(a: &Mat3, b: &Mat3) -> Mat3 {
    let mut out = [[0.0; 3]; 3];
    for (r, row) in out.iter_mut().enumerate() {
        for (c, cell) in row.iter_mut().enumerate() {
            *cell = a[r][0] * b[0][c] + a[r][1] * b[1][c] + a[r][2] * b[2][c];
        }
    }
    out
}

fn mat_apply(m: &Mat3, x: f64, y: f64) -> (f64, f64) {
    (
        m[0][0] * x + m[0][1] * y + m[0][2],
        m[1][0] * x + m[1][1] * y + m[1][2],
    )
}

fn mat_inv_t(m: &Mat3) -> Mat3 {
    let det = m[0][0] * m[1][1] - m[0][1] * m[1][0];
    let (i00, i01, i10, i11) = (m[1][1] / det, -m[0][1] / det, -m[1][0] / det, m[0][0] / det);
    [
        [i00, i01, -(i00 * m[0][2] + i01 * m[1][2])],
        [i10, i11, -(i10 * m[0][2] + i11 * m[1][2])],
        [0.0, 0.0, 1.0],
    ]
}

fn sample_board(board: &RgbaImage, x: f64, y: f64) -> [f64; 3] {
    let (w, h) = (board.width as usize, board.height as usize);
    let x = x.clamp(0.0, (w - 1) as f64);
    let y = y.clamp(0.0, (h - 1) as f64);
    let x0 = x.floor() as usize;
    let y0 = y.floor() as usize;
    let x1 = (x0 + 1).min(w - 1);
    let y1 = (y0 + 1).min(h - 1);
    let fx = x - x0 as f64;
    let fy = y - y0 as f64;
    let mut out = [0.0; 3];
    for (c, o) in out.iter_mut().enumerate() {
        let a = board.rgba[(y0 * w + x0) * 4 + c] as f64 * (1.0 - fx)
            + board.rgba[(y0 * w + x1) * 4 + c] as f64 * fx;
        let b = board.rgba[(y1 * w + x0) * 4 + c] as f64 * (1.0 - fx)
            + board.rgba[(y1 * w + x1) * 4 + c] as f64 * fx;
        *o = a * (1.0 - fy) + b * fy;
    }
    out
}

/// Bounding box (origin + size) of tile footprints under the given transforms.
fn expected_bounds(transforms: &[Mat3], w: u32, h: u32) -> (i64, i64, u32, u32) {
    let (mut min_x, mut min_y) = (f64::INFINITY, f64::INFINITY);
    let (mut max_x, mut max_y) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
    for t in transforms {
        for (x, y) in [
            (-0.5, -0.5),
            (w as f64 - 0.5, -0.5),
            (w as f64 - 0.5, h as f64 - 0.5),
            (-0.5, h as f64 - 0.5),
        ] {
            let (u, v) = mat_apply(t, x, y);
            min_x = min_x.min(u);
            min_y = min_y.min(v);
            max_x = max_x.max(u);
            max_y = max_y.max(v);
        }
    }
    let ox = (min_x - 1e-6).ceil() as i64;
    let oy = (min_y - 1e-6).ceil() as i64;
    let lx = (max_x + 1e-6).floor() as i64;
    let ly = (max_y + 1e-6).floor() as i64;
    (ox, oy, (lx - ox + 1) as u32, (ly - oy + 1) as u32)
}

struct TileSpec {
    cx: f64,
    cy: f64,
    rot: f64,
    exposure: f32,
}

fn snake_specs() -> Vec<TileSpec> {
    vec![
        TileSpec {
            cx: 550.0,
            cy: 380.0,
            rot: 0.4,
            exposure: 1.0,
        },
        TileSpec {
            cx: 1250.0,
            cy: 380.0,
            rot: -0.8,
            exposure: 1.08,
        },
        TileSpec {
            cx: 1950.0,
            cy: 380.0,
            rot: 1.1,
            exposure: 0.93,
        },
        TileSpec {
            cx: 1950.0,
            cy: 860.0,
            rot: -0.6,
            exposure: 1.06,
        },
        TileSpec {
            cx: 1250.0,
            cy: 860.0,
            rot: 0.9,
            exposure: 0.92,
        },
        TileSpec {
            cx: 550.0,
            cy: 860.0,
            rot: -1.2,
            exposure: 1.10,
        },
    ]
}

fn run_snake(session: &mut StitchSession, board: &RgbaImage, specs: &[TileSpec]) -> Vec<Mat3> {
    let mut gts = Vec::new();
    for (i, s) in specs.iter().enumerate() {
        let gt = tile_to_board_matrix(s.cx, s.cy, TILE_W, TILE_H, s.rot, 1.0);
        let tile = crop_tile(board, s.cx, s.cy, TILE_W, TILE_H, s.rot, 1.0, s.exposure);
        let t0 = std::time::Instant::now();
        let p = session
            .add_tile(tile)
            .unwrap_or_else(|e| panic!("tile {i} failed to align: {e}"));
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        eprintln!(
            "tile {i}: matched_with={:?} method={} inliers={} conf={:.2} overlap={:.2} \
             t=({:.2},{:.2}) rot={:.3}deg gain={:?} ({:.0} ms)",
            p.matched_with,
            p.method,
            p.inliers,
            p.confidence,
            p.overlap_fraction,
            p.translation_px.0,
            p.translation_px.1,
            p.rotation_deg,
            p.exposure_gain,
            ms
        );
        if i == 0 {
            assert_eq!(p.matched_with, None);
            assert_eq!(p.method, AlignmentMethod::Identity);
            assert_eq!(
                p.transform,
                [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]
            );
            assert_eq!(p.translation_px, (0.0, 0.0));
            assert_eq!(p.exposure_gain, [1.0, 1.0, 1.0]);
            assert_eq!(p.confidence, 1.0);
        } else {
            assert_eq!(
                p.matched_with,
                Some(i - 1),
                "tile {i} should align to its predecessor"
            );
            assert!(p.inliers >= 12, "tile {i}: only {} inliers", p.inliers);
            assert!(p.confidence >= 0.4, "tile {i}: confidence {}", p.confidence);
            assert!(
                p.overlap_fraction >= 0.25,
                "tile {i}: overlap {}",
                p.overlap_fraction
            );

            // Ground-truth relative transform: previous tile -> this tile.
            let prev_gt = &gts[i - 1];
            let rel_gt = mat_mul(&mat_inv_t(prev_gt), &gt);
            let gt_tx = rel_gt[0][2];
            let gt_ty = rel_gt[1][2];
            let gt_rot = rel_gt[1][0].atan2(rel_gt[0][0]).to_degrees();
            let dt = ((p.translation_px.0 - gt_tx).powi(2) + (p.translation_px.1 - gt_ty).powi(2))
                .sqrt();
            let dr = (p.rotation_deg - gt_rot).abs();
            eprintln!("   vs gt: translation error {dt:.3} px, rotation error {dr:.4} deg");
            if std::env::var("STITCH_DEBUG").is_ok() {
                let rel = mat_mul(
                    &mat_inv_t(&session.placements()[i - 1].transform),
                    &session.placements()[i].transform,
                );
                eprintln!("   est rel: {:?}\n   gt  rel: {:?}", rel, rel_gt);
            }
            assert!(dt < 3.0, "tile {i}: translation error {dt:.3} px");
            assert!(dr < 0.7, "tile {i}: rotation error {dr:.4} deg");
        }
        gts.push(gt);
    }
    gts
}

#[test]
fn snake_stitch_recovers_board() {
    let board = generate_pcb(BOARD_W, BOARD_H, 0xC0FFEE);
    let specs = snake_specs();
    let cfg = StitchConfig::default();
    let mut session = StitchSession::new(cfg.clone());
    let gts = run_snake(&mut session, &board, &specs);

    assert_eq!(session.tile_count(), 6);
    assert_eq!(session.placements().len(), 6);
    assert_eq!(session.tiles().len(), 6);
    assert_eq!(session.tiles()[0].image.width, TILE_W);

    // Most alignments should use the feature path (phase correlation is a fallback).
    let feature_count = session
        .placements()
        .iter()
        .filter(|p| p.method == AlignmentMethod::Features)
        .count();
    assert!(
        feature_count >= 4,
        "only {feature_count} feature alignments"
    );

    // Exposure gains: tile 1 is 8 % brighter, so its gain should be ~1/1.08.
    let g1 = session.placements()[1].exposure_gain;
    let expected = 1.0 / 1.08;
    assert!(
        (g1[0] - expected).abs() < 0.06
            && (g1[1] - expected).abs() < 0.06
            && (g1[2] - expected).abs() < 0.06,
        "tile 1 gain {g1:?}, expected ~{expected:.3}"
    );

    // Canvas size within a few pixels of the ground-truth bounds (in tile-0 frame).
    let inv_gt0 = mat_inv_t(&gts[0]);
    let rel_gts: Vec<Mat3> = gts.iter().map(|g| mat_mul(&inv_gt0, g)).collect();
    let (eox, eoy, ew, eh) = expected_bounds(&rel_gts, TILE_W, TILE_H);
    let (cw, ch) = session.canvas_size();
    let (ox, oy) = session.canvas_origin();
    eprintln!(
        "canvas: session {cw}x{ch} origin ({ox},{oy}); expected {ew}x{eh} origin ({eox},{eoy})"
    );
    assert!(
        (cw as i64 - ew as i64).abs() <= 4,
        "canvas width {cw} vs {ew}"
    );
    assert!(
        (ch as i64 - eh as i64).abs() <= 4,
        "canvas height {ch} vs {eh}"
    );
    assert!((ox - eox).abs() <= 4, "canvas origin x {ox} vs {eox}");
    assert!((oy - eoy).abs() <= 4, "canvas origin y {oy} vs {eoy}");

    // Render and compare with the ground-truth board over covered pixels.
    let t0 = std::time::Instant::now();
    let rendered = session.render().expect("render");
    let render_ms = t0.elapsed().as_secs_f64() * 1000.0;
    eprintln!(
        "render: {}x{} ({:.2} MPix) in {:.0} ms",
        rendered.width,
        rendered.height,
        rendered.width as f64 * rendered.height as f64 / 1e6,
        render_ms
    );
    assert_eq!((rendered.width, rendered.height), (cw, ch));

    let exposure0 = specs[0].exposure as f64;
    let mut sum_abs = 0f64;
    let mut n = 0u64;
    let mut transparent = 0u64;
    let (mut sx, mut sy, mut sxx, mut syy, mut sxy) = (0f64, 0f64, 0f64, 0f64, 0f64);
    for cy in 0..rendered.height {
        for cx in 0..rendered.width {
            let p = rendered.pixel(cx, cy).unwrap();
            if p[3] == 0 {
                transparent += 1;
                continue;
            }
            assert_eq!(p[3], 255, "covered pixel must be opaque");
            let (bx, by) = mat_apply(&gts[0], cx as f64 + ox as f64, cy as f64 + oy as f64);
            let gt = sample_board(&board, bx, by);
            let mut lr = 0.0;
            let mut lg = 0.0;
            for c in 0..3 {
                let diff = (p[c] as f64 - gt[c] * exposure0).abs();
                sum_abs += diff;
                n += 1;
                lr += p[c] as f64;
                lg += gt[c] * exposure0;
            }
            let (lr, lg) = (lr / 3.0, lg / 3.0);
            sx += lr;
            sy += lg;
            sxx += lr * lr;
            syy += lg * lg;
            sxy += lr * lg;
        }
    }
    let covered = (rendered.width as u64 * rendered.height as u64 - transparent) as f64;
    assert!(covered > 0.5 * rendered.width as f64 * rendered.height as f64);
    let mae = sum_abs / n as f64;
    let cov = covered * sxy - sx * sy;
    let ncc = cov / ((covered * sxx - sx * sx).sqrt() * (covered * syy - sy * sy).sqrt());
    eprintln!("ground-truth comparison: MAE {mae:.2}/255, NCC {ncc:.4} over {covered:.0} px");
    assert!(mae < 10.0, "mean absolute error {mae:.2}");
    assert!(ncc > 0.93, "NCC {ncc:.4}");

    // Uncovered bottom strip (below tile row 2) must be transparent.
    let bottom_y = rendered.height - 2;
    assert_eq!(rendered.pixel(rendered.width / 2, bottom_y).unwrap()[3], 0);

    // Preview is downscaled to fit max_dim and keeps aspect ratio.
    let preview = session.render_preview(512).expect("preview");
    assert_eq!(preview.width.max(preview.height), 512);
    let aspect = rendered.width as f64 / rendered.height as f64;
    let p_aspect = preview.width as f64 / preview.height as f64;
    assert!(
        (aspect - p_aspect).abs() < 0.02,
        "preview aspect {p_aspect} vs {aspect}"
    );
    // A max_dim larger than the canvas returns the full-resolution image.
    let full = session.render_preview(10_000).expect("preview full");
    assert_eq!((full.width, full.height), (rendered.width, rendered.height));
}

#[test]
fn phase_correlation_recovers_known_shift() {
    let board = generate_pcb(1500, 1100, 7);
    // b's crop centre is shifted by (+30, -20) board pixels relative to a's,
    // so b's content equals a shifted by (-30, +20).
    let a = crop_tile(&board, 700.0, 550.0, 512, 400, 0.0, 1.0, 1.0);
    let b = crop_tile(&board, 730.0, 530.0, 512, 400, 0.0, 1.0, 1.0);
    let est = phase_correlation_shift(&a, &b).expect("phase estimate");
    eprintln!(
        "phase shift: ({:.3}, {:.3}) peak_ratio {:.2} ncc {:.4}",
        est.shift_x, est.shift_y, est.peak_ratio, est.ncc
    );
    assert!((est.shift_x + 30.0).abs() < 0.5, "shift_x {}", est.shift_x);
    assert!((est.shift_y - 20.0).abs() < 0.5, "shift_y {}", est.shift_y);
    assert!(est.ncc > 0.8, "ncc {}", est.ncc);
    assert!(est.peak_ratio > 2.0, "peak ratio {}", est.peak_ratio);

    // Fractional sub-pixel shift.
    let c = crop_tile(&board, 700.0 + 12.4, 550.0 - 7.3, 512, 400, 0.0, 1.0, 1.0);
    let est2 = phase_correlation_shift(&a, &c).expect("subpixel phase estimate");
    eprintln!(
        "subpixel phase shift: ({:.3}, {:.3})",
        est2.shift_x, est2.shift_y
    );
    assert!(
        (est2.shift_x + 12.4).abs() < 0.4,
        "shift_x {}",
        est2.shift_x
    );
    assert!((est2.shift_y - 7.3).abs() < 0.4, "shift_y {}", est2.shift_y);
}

#[test]
fn low_texture_tiles_fall_back_to_phase_correlation() {
    let board = smooth_texture(900, 700, 11);
    let (tw, th) = (640u32, 480u32);
    let (c0x, c0y) = (450.0, 350.0);
    let (c1x, c1y) = (530.0, 395.0); // +80, +45
    let t0 = crop_tile(&board, c0x, c0y, tw, th, 0.0, 1.0, 0.95);
    let t1 = crop_tile(&board, c1x, c1y, tw, th, 0.0, 1.0, 1.07);

    let mut session = StitchSession::new(StitchConfig::default());
    session.add_tile(t0).unwrap();
    let p1 = session
        .add_tile(t1)
        .expect("phase fallback should align low-texture tiles");
    eprintln!(
        "fallback: method={} matched_with={:?} t=({:.3},{:.3}) rot={:.3} overlap={:.2} conf={:.2}",
        p1.method,
        p1.matched_with,
        p1.translation_px.0,
        p1.translation_px.1,
        p1.rotation_deg,
        p1.overlap_fraction,
        p1.confidence
    );
    assert_eq!(p1.method, AlignmentMethod::PhaseCorrelation);
    assert_eq!(p1.matched_with, Some(0));
    assert_eq!(p1.inliers, 0);
    // mapping new -> ref: p_ref = p_new + (80, 45)
    assert!(
        (p1.translation_px.0 - 80.0).abs() < 1.5,
        "tx {}",
        p1.translation_px.0
    );
    assert!(
        (p1.translation_px.1 - 45.0).abs() < 1.5,
        "ty {}",
        p1.translation_px.1
    );
    assert!(p1.rotation_deg.abs() < 0.05);
    assert!(p1.confidence > 0.3, "confidence {}", p1.confidence);
    // Overlap = (640-80) * (480-45) / (640*480) = 0.793
    assert!(
        (p1.overlap_fraction - 0.793).abs() < 0.02,
        "overlap {}",
        p1.overlap_fraction
    );

    // Exposure compensation still applies on the phase path.
    let g = p1.exposure_gain;
    let expected = 0.95 / 1.07;
    assert!(
        (g[0] - expected).abs() < 0.05
            && (g[1] - expected).abs() < 0.05
            && (g[2] - expected).abs() < 0.05,
        "gain {g:?} expected ~{expected:.3}"
    );

    let (cw, ch) = session.canvas_size();
    assert_eq!((cw, ch), (720, 525));
    let rendered = session.render().expect("render");
    assert_eq!((rendered.width, rendered.height), (cw, ch));
    assert_eq!(rendered.pixel(0, 0).unwrap()[3], 255);
    assert_eq!(rendered.pixel(cw - 1, ch - 1).unwrap()[3], 255);
}

#[test]
fn rejects_unrelated_tiles_and_keeps_session_state() {
    let board_a = generate_pcb(1200, 900, 0x1111);
    let board_b = generate_pcb(1200, 900, 0x9999);
    let (tw, th) = (600u32, 450u32);

    let mut session = StitchSession::new(StitchConfig::default());
    let a = crop_tile(&board_a, 600.0, 450.0, tw, th, 0.0, 1.0, 1.0);
    session.add_tile(a).unwrap();
    let before_placements = session.placements().to_vec();
    assert_eq!(session.tile_count(), 1);

    // A tile from a completely different board must be rejected.
    let b = crop_tile(&board_b, 600.0, 450.0, tw, th, 0.0, 1.0, 1.0);
    let err = session
        .add_tile(b)
        .expect_err("unrelated board must not align");
    eprintln!("unrelated board error: {err}");
    assert!(matches!(
        err,
        StitchError::NoOverlap | StitchError::Unreliable { .. } | StitchError::TooFewFeatures(_)
    ));
    assert_eq!(session.tile_count(), 1);
    assert_eq!(session.placements(), &before_placements[..]);
    assert_eq!(session.canvas_size(), (600, 450));

    // Uniform random noise tiles must be rejected too.
    let mut state = 0xDEAD_BEEF_CAFE_F00Du64;
    let mut noise = vec![0u8; (tw * th * 4) as usize];
    for chunk in noise.as_chunks_mut::<4>().0 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        *chunk = [
            (state & 0xFF) as u8,
            ((state >> 8) & 0xFF) as u8,
            ((state >> 16) & 0xFF) as u8,
            255,
        ];
    }
    let noise_img = RgbaImage::new(tw, th, noise).unwrap();
    let err = session
        .add_tile(noise_img)
        .expect_err("noise must not align");
    eprintln!("noise error: {err}");
    assert_eq!(session.tile_count(), 1);
    assert_eq!(session.placements(), &before_placements[..]);

    // The session is still healthy: a genuinely overlapping tile aligns.
    let a2 = crop_tile(&board_a, 800.0, 450.0, tw, th, 0.0, 1.0, 1.0);
    let p1 = session.add_tile(a2).expect("overlapping tile should align");
    assert_eq!(p1.matched_with, Some(0));
    assert!((p1.translation_px.0 - 200.0).abs() < 2.0);
    assert_eq!(session.tile_count(), 2);
}

#[test]
fn rejects_excessive_rotation_or_scale() {
    let board = generate_pcb(1400, 1000, 0x2222);
    let (tw, th) = (600u32, 450u32);
    let cx = 700.0;
    let cy = 500.0;

    // 35 degrees rotation relative to the previous tile.
    let mut session = StitchSession::new(StitchConfig::default());
    session
        .add_tile(crop_tile(&board, cx, cy, tw, th, 0.0, 1.0, 1.0))
        .unwrap();
    let rotated = crop_tile(&board, cx + 60.0, cy + 20.0, tw, th, 35.0, 1.0, 1.0);
    let err = session
        .add_tile(rotated)
        .expect_err("35 deg rotation must be rejected");
    eprintln!("rotation error: {err}");
    assert_eq!(session.tile_count(), 1);
    assert!(
        matches!(
            err,
            StitchError::TooMuchRotationOrScale
                | StitchError::Unreliable { .. }
                | StitchError::NoOverlap
                | StitchError::TooFewFeatures(_)
        ),
        "unexpected error {err:?}"
    );

    // 25 % zoom relative to the previous tile.
    let mut session = StitchSession::new(StitchConfig::default());
    session
        .add_tile(crop_tile(&board, cx, cy, tw, th, 0.0, 1.0, 1.0))
        .unwrap();
    let zoomed = crop_tile(&board, cx + 40.0, cy + 15.0, tw, th, 0.0, 1.25, 1.0);
    let err = session
        .add_tile(zoomed)
        .expect_err("25% scale change must be rejected");
    eprintln!("scale error: {err}");
    assert_eq!(session.tile_count(), 1);
    assert!(
        matches!(
            err,
            StitchError::TooMuchRotationOrScale
                | StitchError::Unreliable { .. }
                | StitchError::NoOverlap
                | StitchError::TooFewFeatures(_)
        ),
        "unexpected error {err:?}"
    );
}

#[test]
fn jumps_back_to_earlier_overlapping_tile() {
    let board = generate_pcb(BOARD_W, BOARD_H, 0x3333);
    let mut session = StitchSession::new(StitchConfig::default());
    // A, B, C in a horizontal row.
    for cx in [550.0, 1250.0, 1950.0] {
        session
            .add_tile(crop_tile(&board, cx, 380.0, TILE_W, TILE_H, 0.0, 1.0, 1.0))
            .unwrap();
    }
    // D is below B and only overlaps B (not the previous tile C).
    let d = crop_tile(&board, 700.0, 900.0, TILE_W, TILE_H, 0.0, 1.0, 1.0);
    let pd = session
        .add_tile(d)
        .expect("D should align to an earlier tile");
    eprintln!(
        "jump-back: matched_with={:?} t=({:.2},{:.2}) overlap={:.2} inliers={}",
        pd.matched_with, pd.translation_px.0, pd.translation_px.1, pd.overlap_fraction, pd.inliers
    );
    assert_eq!(pd.matched_with, Some(1));
    // In B's coordinates D's origin sits at (700-1250, 900-380) = (-550, 520).
    assert!(
        (pd.translation_px.0 + 550.0).abs() < 3.0,
        "tx {}",
        pd.translation_px.0
    );
    assert!(
        (pd.translation_px.1 - 520.0).abs() < 3.0,
        "ty {}",
        pd.translation_px.1
    );
    assert_eq!(session.tile_count(), 4);
}

#[test]
fn hard_blend_last_tile_wins_and_origin() {
    let board = generate_pcb(1400, 800, 0x4444);
    let (tw, th) = (600u32, 450u32);
    let t0 = crop_tile(&board, 350.0, 400.0, tw, th, 0.0, 1.0, 1.0);
    let t1 = crop_tile(&board, 750.0, 400.0, tw, th, 0.0, 1.0, 1.0);

    let cfg = StitchConfig {
        blend: BlendMode::Hard,
        exposure_compensation: false,
        ..Default::default()
    };
    let mut session = StitchSession::new(cfg);
    session.add_tile(t0.clone()).unwrap();
    let p1 = session.add_tile(t1.clone()).unwrap();
    assert_eq!(p1.exposure_gain, [1.0, 1.0, 1.0]);
    assert!(
        (p1.translation_px.0 - 400.0).abs() < 1.0,
        "tx {}",
        p1.translation_px.0
    );
    assert!(p1.translation_px.1.abs() < 1.0);
    assert_eq!(session.canvas_size(), (1000, 450));
    assert_eq!(session.canvas_origin(), (0, 0));

    let out = session.render().unwrap();
    assert_eq!((out.width, out.height), (1000, 450));
    // Left-only region comes from tile 0, right-only from tile 1, middle from tile 1.
    for (x, y) in [(300u32, 225u32), (50, 10), (950, 440), (650, 225)] {
        let expected = if x < 600 {
            t0.pixel(x, y).unwrap()
        } else {
            t1.pixel(x - 400, y).unwrap()
        };
        assert_eq!(
            out.pixel(x, y).unwrap(),
            expected,
            "hard blend mismatch at ({x},{y})"
        );
    }
    // Overlap region equals the (later) tile 1.
    for (x, y) in [(450u32, 100u32), (599, 449)] {
        assert_eq!(out.pixel(x, y).unwrap(), t1.pixel(x - 400, y).unwrap());
    }

    // Feather blending with identical exposures should reproduce the board
    // closely in the overlap (both tiles carry the same pixels).
    let cfg = StitchConfig {
        blend: BlendMode::Feather,
        exposure_compensation: false,
        ..Default::default()
    };
    let mut session = StitchSession::new(cfg);
    session.add_tile(t0.clone()).unwrap();
    session.add_tile(t1.clone()).unwrap();
    let out = session.render().unwrap();
    let mut max_diff = 0i32;
    for y in (20..430).step_by(13) {
        for x in (410..590).step_by(11) {
            let got = out.pixel(x, y).unwrap();
            let want = t1.pixel(x - 400, y).unwrap();
            for c in 0..3 {
                max_diff = max_diff.max((got[c] as i32 - want[c] as i32).abs());
            }
        }
    }
    eprintln!("feather overlap max channel diff vs raw tile: {max_diff}");
    assert!(max_diff <= 4, "feather mismatch {max_diff}");
}

#[test]
fn remove_last_reset_and_preview() {
    let board = generate_pcb(1300, 900, 0x5555);
    let (tw, th) = (600u32, 450u32);
    let mut session = StitchSession::new(StitchConfig::default());
    let specs = [(350.0, 300.0), (750.0, 300.0), (750.0, 560.0)];
    for &(cx, cy) in &specs {
        session
            .add_tile(crop_tile(&board, cx, cy, tw, th, 0.0, 1.0, 1.0))
            .unwrap();
    }
    assert_eq!(session.tile_count(), 3);
    assert_eq!(session.canvas_size(), (1000, 710));

    let preview = session.render_preview(300).unwrap();
    assert_eq!(preview.width.max(preview.height), 300);
    let (cw, ch) = session.canvas_size();
    let aspect = cw as f64 / ch as f64;
    let p_aspect = preview.width as f64 / preview.height as f64;
    assert!((aspect - p_aspect).abs() < 0.02);

    // remove_last pops one tile at a time, then reports false.
    assert!(session.remove_last());
    assert_eq!(session.tile_count(), 2);
    assert_eq!(session.placements().len(), 2);
    assert_eq!(session.tiles().len(), 2);
    assert!(session.remove_last());
    assert_eq!(session.tile_count(), 1);
    assert_eq!(session.canvas_size(), (600, 450));
    assert!(session.remove_last());
    assert!(!session.remove_last());
    assert_eq!(session.tile_count(), 0);
    assert_eq!(session.canvas_size(), (0, 0));
    assert!(matches!(session.render(), Err(StitchError::NoTiles)));

    // Refill, reset, and verify the session is reusable.
    session
        .add_tile(crop_tile(&board, 350.0, 300.0, tw, th, 0.0, 1.0, 1.0))
        .unwrap();
    session.reset();
    assert_eq!(session.tile_count(), 0);
    assert!(session.placements().is_empty());
    let p = session
        .add_tile(crop_tile(&board, 350.0, 300.0, tw, th, 0.0, 1.0, 1.0))
        .unwrap();
    assert_eq!(p.index, 0);
    assert_eq!(p.method, AlignmentMethod::Identity);
}

#[test]
fn canvas_too_large_guard_and_invalid_images() {
    let board = generate_pcb(1300, 900, 0x6666);
    let (tw, th) = (600u32, 450u32);
    let cfg = StitchConfig {
        max_canvas_px: 300_000,
        ..Default::default()
    };
    let mut session = StitchSession::new(cfg);
    session
        .add_tile(crop_tile(&board, 350.0, 300.0, tw, th, 0.0, 1.0, 1.0))
        .unwrap();
    assert!(
        session.render().is_ok(),
        "single 600x450 tile (270k px) fits under 300k px"
    );
    session
        .add_tile(crop_tile(&board, 750.0, 300.0, tw, th, 0.0, 1.0, 1.0))
        .unwrap();
    let (cw, ch) = session.canvas_size();
    assert!(
        cw as u64 * ch as u64 > 300_000,
        "canvas {cw}x{ch} should exceed the 300k limit"
    );
    match session.render() {
        Err(StitchError::CanvasTooLarge { w, h }) => {
            assert_eq!((w, h), (cw, ch));
        }
        other => panic!("expected CanvasTooLarge, got {other:?}"),
    }
    assert!(matches!(
        session.render_preview(512),
        Err(StitchError::CanvasTooLarge { .. })
    ));

    // Invalid images.
    let mut empty = StitchSession::new(StitchConfig::default());
    let too_small = RgbaImage::new(8, 8, vec![0; 8 * 8 * 4]).unwrap();
    assert!(matches!(
        empty.add_tile(too_small),
        Err(StitchError::InvalidImage(_))
    ));
    let zero = RgbaImage {
        width: 0,
        height: 0,
        rgba: Vec::new(),
    };
    assert!(matches!(
        empty.add_tile(zero),
        Err(StitchError::InvalidImage(_))
    ));
    let short = RgbaImage {
        width: 100,
        height: 100,
        rgba: vec![0; 100 * 100 * 4 - 4],
    };
    assert!(matches!(
        empty.add_tile(short),
        Err(StitchError::InvalidImage(_))
    ));
    assert!(matches!(
        RgbaImage::new(10, 10, vec![0; 3]),
        Err(StitchError::InvalidImage(_))
    ));
    assert_eq!(empty.tile_count(), 0);
    assert!(matches!(empty.render(), Err(StitchError::NoTiles)));
}

// ---------------------------------------------------------------------------
// Duplicate frames + moving-board-on-static-background handling
// ---------------------------------------------------------------------------

#[test]
fn duplicate_frame_is_rejected_as_no_movement() {
    let board = generate_pcb(1200, 900, 0xABCD);
    let tile = crop_tile(&board, 600.0, 450.0, 640, 480, 0.0, 1.0, 1.0);
    let mut s = StitchSession::new(StitchConfig::default());
    let first = s.add_tile(tile.clone()).expect("first tile");
    assert_eq!(first.index, 0);
    let err = s
        .add_tile(tile.clone())
        .expect_err("duplicate must be rejected");
    assert!(matches!(err, StitchError::NoMovement), "got {err:?}");
    assert_eq!(
        s.tile_count(),
        1,
        "rejected duplicate must not be committed"
    );
    // Still rejected if the frozen frame is fed a third time.
    assert!(matches!(s.add_tile(tile), Err(StitchError::NoMovement)));
    assert_eq!(s.tile_count(), 1);
}

#[test]
fn moving_board_on_static_textured_background_aligns_to_the_board() {
    // Fixed camera framing: a heavily textured desk stays put while the PCB
    // slides across it. Static background matches are near (0,0); the board
    // motion is (+80, +30). The stitcher must follow the board, not the desk.
    let desk = smooth_texture(1280, 720, 7);
    let mut desk_rgba = desk.rgba.clone();
    // Add plenty of high-contrast static texture (checker patches) to the desk.
    let mut seed = 0x1234_5678u64;
    let mut rand = move || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) as u32
    };
    for _ in 0..90 {
        let x = (rand() % 1210) as usize;
        let y = (rand() % 650) as usize;
        for dy in 0..34 {
            for dx in 0..34 {
                let idx = ((y + dy) * 1280 + (x + dx)) * 4;
                let on = ((dx / 5) + (dy / 5)) % 2 == 0;
                let v = if on { 240u8 } else { 12u8 };
                desk_rgba[idx] = v;
                desk_rgba[idx + 1] = v;
                desk_rgba[idx + 2] = v;
            }
        }
    }
    let board = generate_pcb(1500, 1100, 0xB0A2D);
    let (tile_w, tile_h) = (640u32, 480u32);
    let board_tile = crop_tile(&board, 720.0, 520.0, tile_w, tile_h, 0.0, 1.0, 1.0);

    let scene = |bx: usize, by: usize| -> RgbaImage {
        let mut out = desk_rgba.clone();
        for y in 0..tile_h as usize {
            for x in 0..tile_w as usize {
                let si = (y * tile_w as usize + x) * 4;
                let di = ((by + y) * 1280 + (bx + x)) * 4;
                out[di..di + 4].copy_from_slice(&board_tile.rgba[si..si + 4]);
            }
        }
        RgbaImage::new(1280, 720, out).unwrap()
    };

    let mut s = StitchSession::new(StitchConfig::default());
    s.add_tile(scene(260, 120)).expect("first scene");
    let p = s
        .add_tile(scene(340, 150))
        .expect("second scene should stitch");
    let (tx, ty) = p.translation_px;
    assert!(
        (tx + 80.0).abs() < 4.0 && (ty + 30.0).abs() < 4.0,
        "expected board motion (-80,-30), got ({tx:.1},{ty:.1}) with {p:?}"
    );
    assert!(p.inliers >= 12, "inliers {}", p.inliers);
    let (cw, ch) = s.canvas_size();
    assert!((1340..=1380).contains(&cw), "canvas width {cw}");
    assert!((735..=765).contains(&ch), "canvas height {ch}");
}

// ---------------------------------------------------------------------------
// Center + sharpness blending, same-position sharpness upgrades, live preview
// ---------------------------------------------------------------------------

fn gaussian_blur(img: &RgbaImage, sigma: f32) -> RgbaImage {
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

fn luma(px: [u8; 4]) -> f32 {
    0.299 * px[0] as f32 + 0.587 * px[1] as f32 + 0.114 * px[2] as f32
}

/// Mean absolute difference over all pixels/channels.
fn mae_vs(a: &RgbaImage, b: &RgbaImage) -> f64 {
    assert_eq!((a.width, a.height), (b.width, b.height));
    let mut sum = 0f64;
    let mut n = 0u64;
    for y in 0..a.height {
        for x in 0..a.width {
            let pa = a.pixel(x, y).unwrap();
            let pb = b.pixel(x, y).unwrap();
            for c in 0..3 {
                sum += (pa[c] as f64 - pb[c] as f64).abs();
                n += 1;
            }
        }
    }
    sum / n as f64
}

/// Extract a `w x h` region starting at canvas pixel `(ox, oy)`.
fn crop_region(img: &RgbaImage, ox: i64, oy: i64, w: u32, h: u32) -> RgbaImage {
    let mut out = vec![0u8; w as usize * h as usize * 4];
    for y in 0..h {
        for x in 0..w {
            let sx = ox + x as i64;
            let sy = oy + y as i64;
            if sx >= 0 && sy >= 0 && (sx as u32) < img.width && (sy as u32) < img.height {
                let p = img.pixel(sx as u32, sy as u32).unwrap();
                let o = (y as usize * w as usize + x as usize) * 4;
                out[o..o + 4].copy_from_slice(&p);
            }
        }
    }
    RgbaImage {
        width: w,
        height: h,
        rgba: out,
    }
}

/// Mean absolute central-difference luma gradient (sharpness metric).
fn gradient_metric(img: &RgbaImage) -> f64 {
    let (w, h) = (img.width as i64, img.height as i64);
    if w < 3 || h < 3 {
        return 0.0;
    }
    let at = |x: i64, y: i64| luma(img.pixel(x as u32, y as u32).unwrap());
    let mut sum = 0f64;
    let mut n = 0u64;
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let gx = at(x + 1, y) - at(x - 1, y);
            let gy = at(x, y + 1) - at(x, y - 1);
            sum += (gx * gx + gy * gy).sqrt() as f64;
            n += 1;
        }
    }
    sum / n.max(1) as f64
}

#[test]
fn same_position_sharpness_upgrade() {
    let board = generate_pcb(1200, 900, 0xBEEF);
    let sharp = crop_tile(&board, 600.0, 450.0, 640, 480, 0.0, 1.0, 1.0);
    let blurry = gaussian_blur(&sharp, 3.0);

    let cfg = StitchConfig {
        exposure_compensation: false,
        ..Default::default()
    };
    let mut s = StitchSession::new(cfg);
    s.add_tile(blurry.clone()).expect("blurry first tile");
    let before = s.render().unwrap();
    let before_origin = s.canvas_origin();

    let p = s
        .add_tile(sharp.clone())
        .expect("sharper same-position tile should be accepted as upgrade");
    assert_eq!(p.index, 1);
    assert_eq!(p.method, AlignmentMethod::SharpnessUpgrade);
    assert_eq!(p.matched_with, Some(0));
    assert_eq!(s.tile_count(), 2);
    assert!(
        p.translation_px.0.abs() < 2.0 && p.translation_px.1.abs() < 2.0,
        "expected near-zero translation, got {:?}",
        p.translation_px
    );
    assert!(p.overlap_fraction > 0.98);
    assert!(p.method.to_string() == "sharpness-upgrade");

    let after = s.render().unwrap();
    let (oax, oay) = s.canvas_origin();
    let (obx, oby) = before_origin;
    let after_aligned = crop_region(&after, oax, oay, 640, 480);
    let before_aligned = crop_region(&before, obx, oby, 640, 480);
    let mae_before = mae_vs(&before_aligned, &sharp);
    let mae_after = mae_vs(&after_aligned, &sharp);
    let grad_before = gradient_metric(&before_aligned);
    let grad_after = gradient_metric(&after_aligned);
    let grad_sharp = gradient_metric(&sharp);
    eprintln!(
        "upgrade: MAE before {mae_before:.2} after {mae_after:.2}; gradient before {grad_before:.2} after {grad_after:.2} (sharp {grad_sharp:.2})"
    );
    assert!(
        mae_after < mae_before * 0.5,
        "mosaic should become much closer to the sharp tile: before {mae_before:.2} after {mae_after:.2}"
    );
    assert!(
        grad_after > grad_before * 1.3,
        "mosaic sharpness should increase: before {grad_before:.2} after {grad_after:.2}"
    );
    assert!(grad_after > grad_sharp * 0.85);

    // An identical sharp duplicate is not a further upgrade.
    let err = s
        .add_tile(sharp.clone())
        .expect_err("identical sharp duplicate must be rejected");
    assert!(matches!(err, StitchError::NoMovement), "got {err:?}");
    assert_eq!(s.tile_count(), 2);

    // A blurrier same-position tile is not an upgrade either.
    let err = s
        .add_tile(blurry.clone())
        .expect_err("blurrier same-position tile must be rejected");
    assert!(matches!(err, StitchError::NoMovement), "got {err:?}");
    assert_eq!(s.tile_count(), 2);
    assert_eq!(s.placements().len(), 2);

    // The session is still usable for a genuine move.
    let moved = crop_tile(&board, 780.0, 450.0, 640, 480, 0.0, 1.0, 1.0);
    let pm = s.add_tile(moved).expect("overlapping move should align");
    assert_eq!(pm.matched_with, Some(1));
    assert!(
        (pm.translation_px.0 - 180.0).abs() < 3.0,
        "tx {}",
        pm.translation_px.0
    );
    assert_eq!(s.tile_count(), 3);
}

#[test]
fn preview_match_exact_shifted_and_rejects() {
    let board = generate_pcb(1600, 1100, 0xCAFE);
    let (tw, th) = (600u32, 450u32);
    let tile = crop_tile(&board, 700.0, 500.0, tw, th, 0.0, 1.0, 1.0);

    let empty = StitchSession::new(StitchConfig::default());
    let tile_for_empty = tile.clone();
    assert!(matches!(
        empty.match_preview(&tile_for_empty),
        Err(StitchError::NoTiles)
    ));

    let mut s = StitchSession::new(StitchConfig::default());
    let p0 = s.add_tile(tile.clone()).unwrap();
    let before_count = s.tile_count();

    // Exact same view: preview must accept near-identity (unlike add_tile).
    let exact = s.match_preview(&tile).expect("exact preview should match");
    assert_eq!(exact.matched_with, 0);
    assert_eq!(before_count, s.tile_count());
    assert!(exact.confidence > 0.4, "confidence {}", exact.confidence);
    assert!(exact.overlap_fraction > 0.98);
    assert!(exact.method != AlignmentMethod::SharpnessUpgrade);
    assert!(matches!(
        exact.method,
        AlignmentMethod::Features | AlignmentMethod::PhaseCorrelation
    ));
    for (x, y) in [(-0.5, -0.5), (tw as f64 - 0.5, th as f64 - 0.5)] {
        let a = mat_apply(&exact.transform, x, y);
        let b = mat_apply(&p0.transform, x, y);
        assert!(
            (a.0 - b.0).abs() < 2.0 && (a.1 - b.1).abs() < 2.0,
            "exact preview transform should equal placement: {a:?} vs {b:?}"
        );
    }

    // Known offset live crop: live centre (850, 560) -> live origin at (150, 60)
    // in the stored tile's coordinates.
    let live = crop_tile(&board, 850.0, 560.0, tw, th, 0.0, 1.0, 1.0);
    let pm = s
        .match_preview(&live)
        .expect("shifted preview should match");
    assert_eq!(pm.matched_with, 0);
    assert!(
        pm.method == AlignmentMethod::Features || pm.method == AlignmentMethod::PhaseCorrelation
    );
    let check = |lx: f64, ly: f64, ex: f64, ey: f64| {
        let (x, y) = mat_apply(&pm.transform, lx, ly);
        assert!(
            (x - ex).abs() < 2.0 && (y - ey).abs() < 2.0,
            "live ({lx},{ly}) -> ({x:.2},{y:.2}), expected ({ex},{ey})"
        );
    };
    check(0.0, 0.0, 150.0, 60.0);
    check(299.5, 224.5, 449.5, 284.5);
    check(tw as f64 - 1.0, th as f64 - 1.0, 749.0, 509.0);
    assert!(pm.confidence > 0.4);
    // Coordinate bounds overlap = (600-150)*(450-60)/(600*450) = 0.65.
    assert!(
        (pm.overlap_fraction - 0.65).abs() < 0.05,
        "overlap {}",
        pm.overlap_fraction
    );

    // Unrelated board and blank frame must not match.
    let other_board = generate_pcb(1600, 1100, 0x1234);
    let unrelated = crop_tile(&other_board, 700.0, 500.0, tw, th, 0.0, 1.0, 1.0);
    assert!(s.match_preview(&unrelated).is_err());
    let blank = RgbaImage::filled(tw, th, [128, 128, 128, 255]).unwrap();
    assert!(s.match_preview(&blank).is_err());

    // Invalid image validation.
    let small = RgbaImage::filled(8, 8, [0, 0, 0, 255]).unwrap();
    assert!(matches!(
        s.match_preview(&small),
        Err(StitchError::InvalidImage(_))
    ));
    let short = RgbaImage {
        width: 100,
        height: 100,
        rgba: vec![0; 100 * 100 * 4 - 4],
    };
    assert!(matches!(
        s.match_preview(&short),
        Err(StitchError::InvalidImage(_))
    ));
    // Non-mutating.
    assert_eq!(s.tile_count(), 1);
    assert_eq!(s.placements().len(), 1);
    assert_eq!(s.placements()[0], p0);
}

#[test]
fn preview_match_multiple_tiles_matches_earlier_tile() {
    let board = generate_pcb(1400, 900, 0x7777);
    let (tw, th) = (600u32, 450u32);
    let mut s = StitchSession::new(StitchConfig::default());
    for cx in [300.0, 700.0, 1100.0] {
        s.add_tile(crop_tile(&board, cx, 225.0, tw, th, 0.0, 1.0, 1.0))
            .unwrap();
    }
    assert_eq!(s.tile_count(), 3);

    // Live view below tile 0 only: overlaps tile 0 by ~23 % and tile 1 by
    // ~7.8 % (below min_overlap_fraction), tile 2 not at all.
    let live = crop_tile(&board, 300.0, 570.0, tw, th, 0.0, 1.0, 1.0);
    let pm = s
        .match_preview(&live)
        .expect("live frame should match earlier tile");
    assert_eq!(pm.matched_with, 0);
    assert!(
        pm.method == AlignmentMethod::Features || pm.method == AlignmentMethod::PhaseCorrelation
    );
    // Tile 0 placement is identity; expected translation (0, 345).
    for (lx, ly, ex, ey) in [
        (0.0, 0.0, 0.0, 345.0),
        (
            tw as f64 - 1.0,
            th as f64 - 1.0,
            tw as f64 - 1.0,
            345.0 + th as f64 - 1.0,
        ),
    ] {
        let (x, y) = mat_apply(&pm.transform, lx, ly);
        assert!(
            (x - ex).abs() < 2.0 && (y - ey).abs() < 2.0,
            "live ({lx},{ly}) -> ({x:.2},{y:.2}), expected ({ex:.2},{ey:.2})"
        );
    }
    assert_eq!(s.tile_count(), 3);
}

#[test]
fn preview_match_low_texture_phase_and_near_identity_upgrade_rule() {
    let board = smooth_texture(900, 700, 21);
    let (tw, th) = (640u32, 480u32);
    let tile = crop_tile(&board, 450.0, 350.0, tw, th, 0.0, 1.0, 1.0);

    let mut s = StitchSession::new(StitchConfig::default());
    let p0 = s.add_tile(tile.clone()).unwrap();

    // Exact low-texture frame: preview accepts near-identity via phase.
    let exact = s
        .match_preview(&tile)
        .expect("near-identity low-texture preview");
    assert_eq!(exact.matched_with, 0);
    assert_eq!(exact.method, AlignmentMethod::PhaseCorrelation);
    for (x, y) in [(-0.5, -0.5), (tw as f64 - 0.5, th as f64 - 0.5)] {
        let a = mat_apply(&exact.transform, x, y);
        let b = mat_apply(&p0.transform, x, y);
        assert!(
            (a.0 - b.0).abs() < 2.0 && (a.1 - b.1).abs() < 2.0,
            "exact phase preview transform {a:?} vs {b:?}"
        );
    }

    // Shifted low-texture frame still maps to the expected offset.
    let live = crop_tile(&board, 490.0, 370.0, tw, th, 0.0, 1.0, 1.0);
    let pm = s.match_preview(&live).expect("shifted low-texture preview");
    assert_eq!(pm.matched_with, 0);
    assert_eq!(pm.method, AlignmentMethod::PhaseCorrelation);
    let (x, y) = mat_apply(&pm.transform, 0.0, 0.0);
    assert!(
        (x - 40.0).abs() < 2.0 && (y - 20.0).abs() < 2.0,
        "phase preview origin mapped to ({x:.2},{y:.2}), expected (40,20)"
    );

    // The same near-identity phase candidate must not bypass add_tile's
    // sharpness-upgrade rule: an identical copy is rejected as NoMovement.
    let err = s
        .add_tile(tile)
        .expect_err("identical low-texture duplicate must be rejected");
    assert!(matches!(err, StitchError::NoMovement), "got {err:?}");
    assert_eq!(s.tile_count(), 1);
}
