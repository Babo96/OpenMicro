//! Deterministic synthetic two-sided PCB generator for tests and demos.
//!
//! Produces a front scan (board silhouette on a contrasting mat, traces, pads,
//! IC bodies, silkscreen, dark holes with bright annular rings) and a back
//! scan: the same silhouette and hole layout but different copper artwork and
//! colours, rendered through a known mirrored similarity into a differently
//! sized canvas with its own background and noise. Ground-truth hole positions
//! on both sides and the ground-truth transform are returned.

use crate::holes::{DetectedHole, HoleKind};
use crate::image::RgbaImage;
use crate::rng::Rng;
use crate::transform::MirrorTransform;
use crate::warp::warp_image;

/// Parameters for [`generate`].
#[derive(Clone, Debug)]
pub struct SynthSpec {
    /// Front canvas size `(width, height)`. Default `(2000, 1400)`.
    pub front_size: (u32, u32),
    /// Back canvas size `(width, height)`. Default `(2300, 1800)`.
    pub back_size: (u32, u32),
    /// Margin between the board and the front canvas edges. Default `200`.
    pub board_margin: u32,
    /// Board corner radius in pixels. Default `60`.
    pub corner_radius: f32,
    /// Master seed. Default `0x5EED_2024`.
    pub seed: u64,
    /// Number of random through-holes / vias in addition to two mounting
    /// holes in opposite corners. Default `14`.
    pub hole_count: usize,
    /// Ground-truth rotation of the transform (degrees), applied after the
    /// horizontal mirror. Default `23.0`.
    pub rotation_deg: f64,
    /// Ground-truth scale (front px per back px). Default `1.02`.
    pub scale: f64,
    /// Ground-truth mirror flag. Default `true`.
    pub mirrored: bool,
    /// Front mat colour. Default `[213, 212, 204]`.
    pub bg_front: [u8; 3],
    /// Back mat colour (exposure shifted). Default `[186, 188, 184]`.
    pub bg_back: [u8; 3],
    /// Front solder-mask colour. Default `[28, 96, 52]`.
    pub board_front: [u8; 3],
    /// Back solder-mask colour (slightly different exposure). Default
    /// `[24, 84, 56]`.
    pub board_back: [u8; 3],
    /// Per-channel Gaussian noise sigma (0 disables). Default `3.0`.
    pub noise: f32,
    /// Extra offset of the back board centre from the back canvas centre.
    /// Default `(0, 0)`.
    pub extra_translation: (f64, f64),
}

impl Default for SynthSpec {
    fn default() -> Self {
        Self {
            front_size: (2000, 1400),
            back_size: (2300, 1800),
            board_margin: 200,
            corner_radius: 60.0,
            seed: 0x5EED_2024,
            hole_count: 14,
            rotation_deg: 23.0,
            scale: 1.02,
            mirrored: true,
            bg_front: [213, 212, 204],
            bg_back: [186, 188, 184],
            board_front: [28, 96, 52],
            board_back: [24, 84, 56],
            noise: 3.0,
            extra_translation: (0.0, 0.0),
        }
    }
}

/// Generated image pair with ground truth.
#[derive(Clone, Debug)]
pub struct SynthPair {
    /// Front scan.
    pub front: RgbaImage,
    /// Back scan (mirrored / rotated / scaled board on a larger canvas).
    pub back: RgbaImage,
    /// Ground-truth transform from back pixels to front pixels.
    pub ground_truth: MirrorTransform,
    /// Ground-truth holes in front image coordinates (`confidence` 1.0).
    pub front_holes: Vec<DetectedHole>,
    /// Ground-truth holes in back image coordinates (`confidence` 1.0).
    pub back_holes: Vec<DetectedHole>,
}

/// Generate a deterministic synthetic front/back board pair.
pub fn generate(spec: &SynthSpec) -> SynthPair {
    let fw = spec.front_size.0.max(64);
    let fh = spec.front_size.1.max(64);
    let bw = spec.back_size.0.max(64);
    let bh = spec.back_size.1.max(64);
    let margin = spec
        .board_margin
        .min(fw.min(fh).saturating_sub(64) / 3)
        .max(8);
    let x0 = margin;
    let y0 = margin;
    let x1 = fw - margin;
    let y1 = fh - margin;
    let board_w = x1 - x0;
    let board_h = y1 - y0;
    let corner = spec
        .corner_radius
        .min(board_w as f32 * 0.25)
        .min(board_h as f32 * 0.25);

    // --- Hole layout (front / board coordinates) ---------------------------
    let mut layout_rng = Rng::new(spec.seed ^ 0x0048_4F4C_4553_5F31);
    let mut holes: Vec<DetectedHole> = Vec::new();
    let push_hole = |holes: &mut Vec<DetectedHole>, x: f64, y: f64, r: f32, kind| {
        holes.push(DetectedHole {
            position: [x, y],
            radius: r,
            kind,
            confidence: 1.0,
        });
    };
    if board_w > 320 && board_h > 320 {
        push_hole(
            &mut holes,
            x0 as f64 + 150.0,
            y0 as f64 + 150.0,
            25.0,
            HoleKind::MountingHole,
        );
        push_hole(
            &mut holes,
            x1 as f64 - 160.0,
            y1 as f64 - 160.0,
            28.0,
            HoleKind::MountingHole,
        );
    }
    let target_total = holes.len() + spec.hole_count;
    let inside_x = (x0 as f64 + 78.0, x1 as f64 - 78.0);
    let inside_y = (y0 as f64 + 78.0, y1 as f64 - 78.0);
    let mut attempts = 0usize;
    while holes.len() < target_total
        && inside_x.1 > inside_x.0
        && inside_y.1 > inside_y.0
        && attempts < spec.hole_count * 80 + 40
    {
        attempts += 1;
        let cx = layout_rng.range(inside_x.0, inside_x.1);
        let cy = layout_rng.range(inside_y.0, inside_y.1);
        let u = layout_rng.unit();
        let r: f32 = if u < 0.35 {
            5.5 + layout_rng.range(0.0, 1.5)
        } else if u < 0.80 {
            10.0 + layout_rng.range(0.0, 5.0)
        } else {
            6.5 + layout_rng.range(0.0, 2.0)
        } as f32;
        let clear = holes.iter().all(|h| {
            let dx = h.position[0] - cx;
            let dy = h.position[1] - cy;
            let min_sep = h.radius as f64 + r as f64 + 45.0;
            dx * dx + dy * dy > min_sep * min_sep
        });
        // Keep holes (including their annular rings) fully inside the board
        // silhouette so they are never clipped by edges or rounded corners.
        let edge_ok = circle_fits_board(
            cx,
            cy,
            r as f64 + 3.0,
            (x0 as f64, y0 as f64, x1 as f64, y1 as f64),
            corner as f64,
        );
        if clear && edge_ok {
            push_hole(&mut holes, cx, cy, r, HoleKind::ThroughHole);
        }
    }

    // --- Textures in front / board coordinates ------------------------------
    let mut front_tex = RgbaImage::new(fw, fh).expect("front texture dimensions");
    paint_board(&mut front_tex, x0, y0, x1, y1, corner, spec.board_front);
    draw_features(
        &mut front_tex,
        (x0, y0, x1, y1),
        &holes,
        spec.board_front,
        Rng::new(spec.seed ^ 0x4652_4F4E_5400),
    );
    for h in &holes {
        draw_hole(&mut front_tex, h, [196, 194, 172], [15, 15, 17]);
    }

    let mut back_tex = RgbaImage::new(fw, fh).expect("back texture dimensions");
    paint_board(&mut back_tex, x0, y0, x1, y1, corner, spec.board_back);
    draw_features(
        &mut back_tex,
        (x0, y0, x1, y1),
        &holes,
        spec.board_back,
        Rng::new(spec.seed ^ 0x4241_434B_5400),
    );
    for h in &holes {
        draw_hole(&mut back_tex, h, [184, 184, 170], [16, 16, 18]);
    }

    // --- Ground-truth transform (back -> front) ------------------------------
    let cx = (x0 as f64 + x1 as f64) * 0.5;
    let cy = (y0 as f64 + y1 as f64) * 0.5;
    let base =
        MirrorTransform::from_params(spec.rotation_deg, spec.scale, (0.0, 0.0), spec.mirrored);
    let target_x = bw as f64 * 0.5 + spec.extra_translation.0;
    let target_y = bh as f64 * 0.5 + spec.extra_translation.1;
    let acx = base.apply([cx, cy]);
    let ground_truth = MirrorTransform::from_params(
        spec.rotation_deg,
        spec.scale,
        (target_x - acx[0], target_y - acx[1]),
        spec.mirrored,
    );

    // --- Compose canvases -----------------------------------------------------
    let bg_front = RgbaImage::filled(
        fw,
        fh,
        [spec.bg_front[0], spec.bg_front[1], spec.bg_front[2], 255],
    )
    .expect("front canvas");
    let mut front = composite_over(&front_tex, &bg_front);
    add_noise(
        &mut front,
        &mut Rng::new(spec.seed ^ 0x4E4F_4953_4501),
        spec.noise,
    );

    let bg_back = RgbaImage::filled(
        bw,
        bh,
        [spec.bg_back[0], spec.bg_back[1], spec.bg_back[2], 255],
    )
    .expect("back canvas");
    let inv = ground_truth.invert().expect("ground-truth invertible");
    let warped = warp_image(&back_tex, &inv, bw, bh);
    let mut back = composite_over(&warped, &bg_back);
    add_noise(
        &mut back,
        &mut Rng::new(spec.seed ^ 0x4E4F_4953_4502),
        spec.noise,
    );

    // --- Hole ground truth on both sides ---------------------------------------
    let front_holes = holes.clone();
    let back_holes: Vec<DetectedHole> = holes
        .iter()
        .map(|h| DetectedHole {
            position: inv.apply(h.position),
            radius: h.radius / spec.scale as f32,
            kind: h.kind,
            confidence: 1.0,
        })
        .collect();

    SynthPair {
        front,
        back,
        ground_truth,
        front_holes,
        back_holes,
    }
}

/// Is a circle of radius `r` around `(cx, cy)` fully inside the rounded
/// rectangle (with a small safety margin)?
fn circle_fits_board(
    cx: f64,
    cy: f64,
    r: f64,
    (x0, y0, x1, y1): (f64, f64, f64, f64),
    corner: f64,
) -> bool {
    let m = r + 8.0;
    if cx - m < x0 || cx + m > x1 || cy - m < y0 || cy + m > y1 {
        return false;
    }
    let corners = [
        (
            x0 + corner,
            y0 + corner,
            cx < x0 + corner && cy < y0 + corner,
        ),
        (
            x1 - corner,
            y0 + corner,
            cx > x1 - corner && cy < y0 + corner,
        ),
        (
            x0 + corner,
            y1 - corner,
            cx < x0 + corner && cy > y1 - corner,
        ),
        (
            x1 - corner,
            y1 - corner,
            cx > x1 - corner && cy > y1 - corner,
        ),
    ];
    for (ccx, ccy, applies) in corners {
        if applies {
            let d = ((cx - ccx).powi(2) + (cy - ccy).powi(2)).sqrt();
            if d + m > corner {
                return false;
            }
        }
    }
    true
}

fn composite_over(fg: &RgbaImage, bg: &RgbaImage) -> RgbaImage {
    let mut out = bg.clone();
    let n = out.pixel_count().min(fg.pixel_count());
    for i in 0..n {
        let a = fg.rgba[i * 4 + 3] as f64 / 255.0;
        if a <= 0.0 {
            continue;
        }
        for c in 0..3 {
            out.rgba[i * 4 + c] = (bg.rgba[i * 4 + c] as f64 * (1.0 - a)
                + fg.rgba[i * 4 + c] as f64 * a)
                .round()
                .clamp(0.0, 255.0) as u8;
        }
        out.rgba[i * 4 + 3] = 255;
    }
    out
}

fn add_noise(img: &mut RgbaImage, rng: &mut Rng, sigma: f32) {
    if sigma <= 0.0 {
        return;
    }
    let s = sigma as f64;
    for px in img.rgba.chunks_exact_mut(4) {
        for c in px.iter_mut().take(3) {
            let v = *c as f64 + rng.gauss() * s;
            *c = v.round().clamp(0.0, 255.0) as u8;
        }
    }
}

fn paint_board(
    tex: &mut RgbaImage,
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
    radius: f32,
    color: [u8; 3],
) {
    let r = radius
        .min((x1 - x0) as f32 * 0.5)
        .min((y1 - y0) as f32 * 0.5)
        .max(0.0) as f64;
    let px_color = [color[0], color[1], color[2], 255];
    let (fx0, fy0, fx1, fy1) = (x0 as f64, y0 as f64, x1 as f64, y1 as f64);
    let bw = fx1 - fx0;
    let bh = fy1 - fy0;
    // An asymmetric notch on the top edge breaks the 180-degree rotational
    // symmetry of the rounded rectangle, so the silhouette alone determines
    // the board's orientation (as a real PCB outline does).
    let notch_w = (bw * 0.16).clamp(60.0, 220.0);
    let notch_h = (bh * 0.055).clamp(22.0, 52.0);
    let nx0 = fx0 + bw * 0.26;
    let nx1 = nx0 + notch_w;
    let ny1 = fy0 + notch_h;
    for y in y0..y1 {
        for x in x0..x1 {
            let px = x as f64 + 0.5;
            let py = y as f64 + 0.5;
            if px >= nx0 && px <= nx1 && py >= fy0 && py <= ny1 {
                continue; // notch cut out of the board silhouette
            }
            let inside = if r > 0.0 {
                let in_left = px < fx0 + r;
                let in_right = px > fx1 - r;
                let in_top = py < fy0 + r;
                let in_bottom = py > fy1 - r;
                if (in_left || in_right) && (in_top || in_bottom) {
                    let ccx = if in_left { fx0 + r } else { fx1 - r };
                    let ccy = if in_top { fy0 + r } else { fy1 - r };
                    let dx = px - ccx;
                    let dy = py - ccy;
                    dx * dx + dy * dy <= r * r
                } else {
                    true
                }
            } else {
                true
            };
            if inside {
                tex.set(x, y, px_color);
            }
        }
    }
}

fn draw_hole(tex: &mut RgbaImage, hole: &DetectedHole, ring: [u8; 3], dark: [u8; 3]) {
    fill_circle(
        tex,
        hole.position[0],
        hole.position[1],
        hole.radius as f64 + 3.0,
        [ring[0], ring[1], ring[2], 255],
        true,
    );
    fill_circle(
        tex,
        hole.position[0],
        hole.position[1],
        hole.radius as f64,
        [dark[0], dark[1], dark[2], 255],
        true,
    );
}

fn put_clipped(tex: &mut RgbaImage, x: i64, y: i64, color: [u8; 4], clip_to_board: bool) {
    if x < 0 || y < 0 || x >= tex.width as i64 || y >= tex.height as i64 {
        return;
    }
    let (xu, yu) = (x as u32, y as u32);
    if clip_to_board && tex.get(xu, yu)[3] == 0 {
        return;
    }
    tex.set(xu, yu, color);
}

fn fill_circle(tex: &mut RgbaImage, cx: f64, cy: f64, r: f64, color: [u8; 4], clip_to_board: bool) {
    if r <= 0.0 {
        return;
    }
    let x_start = (cx - r - 1.0).floor() as i64;
    let x_end = (cx + r + 1.0).ceil() as i64;
    let y_start = (cy - r - 1.0).floor() as i64;
    let y_end = (cy + r + 1.0).ceil() as i64;
    let r2 = r * r;
    for y in y_start..=y_end {
        for x in x_start..=x_end {
            let dx = x as f64 + 0.5 - cx;
            let dy = y as f64 + 0.5 - cy;
            if dx * dx + dy * dy <= r2 {
                put_clipped(tex, x, y, color, clip_to_board);
            }
        }
    }
}

fn fill_rect(
    tex: &mut RgbaImage,
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    color: [u8; 4],
    clip_to_board: bool,
) {
    let ix0 = x0.floor() as i64;
    let ix1 = x1.ceil() as i64;
    let iy0 = y0.floor() as i64;
    let iy1 = y1.ceil() as i64;
    for y in iy0..iy1 {
        let py = y as f64 + 0.5;
        if py < y0 || py > y1 {
            continue;
        }
        for x in ix0..ix1 {
            let px = x as f64 + 0.5;
            if px < x0 || px > x1 {
                continue;
            }
            put_clipped(tex, x, y, color, clip_to_board);
        }
    }
}

fn stroke_line(
    tex: &mut RgbaImage,
    a: [f64; 2],
    b: [f64; 2],
    width: f64,
    color: [u8; 4],
    clip_to_board: bool,
) {
    let half = width * 0.5;
    let x_start = (a[0].min(b[0]) - half - 1.0).floor() as i64;
    let x_end = (a[0].max(b[0]) + half + 1.0).ceil() as i64;
    let y_start = (a[1].min(b[1]) - half - 1.0).floor() as i64;
    let y_end = (a[1].max(b[1]) + half + 1.0).ceil() as i64;
    let abx = b[0] - a[0];
    let aby = b[1] - a[1];
    let len2 = abx * abx + aby * aby;
    if len2 <= 1e-9 {
        return;
    }
    for y in y_start..=y_end {
        for x in x_start..=x_end {
            let px = x as f64 + 0.5 - a[0];
            let py = y as f64 + 0.5 - a[1];
            let t = ((px * abx + py * aby) / len2).clamp(0.0, 1.0);
            let dx = px - t * abx;
            let dy = py - t * aby;
            if dx * dx + dy * dy <= half * half {
                put_clipped(tex, x, y, color, clip_to_board);
            }
        }
    }
}

fn draw_features(
    tex: &mut RgbaImage,
    board: (u32, u32, u32, u32),
    holes: &[DetectedHole],
    board_color: [u8; 3],
    mut rng: Rng,
) {
    let (x0, y0, x1, y1) = board;
    let ix0 = x0 as f64 + 48.0;
    let ix1 = x1 as f64 - 48.0;
    let iy0 = y0 as f64 + 48.0;
    let iy1 = y1 as f64 - 48.0;

    let lift = |c: [u8; 3], f: f64| -> [u8; 4] {
        [
            ((c[0] as f64 + f * 34.0).min(255.0)) as u8,
            ((c[1] as f64 + f * 46.0).min(255.0)) as u8,
            ((c[2] as f64 + f * 40.0).min(255.0)) as u8,
            255,
        ]
    };
    let trace_color = lift(board_color, 1.0);
    let silk_color = [206, 206, 196, 255];
    let pad_color = [204, 170, 74, 255];
    let ic_color = [33, 33, 37, 255];
    let pin_color = [190, 190, 176, 255];

    // Copper traces with pad junctions.
    for _ in 0..10 {
        let mut prev = [rng.range(ix0, ix1), rng.range(iy0, iy1)];
        let segments = 2 + rng.below(4);
        for _ in 0..segments {
            let next = [
                (prev[0] + rng.range(-420.0, 420.0)).clamp(ix0, ix1),
                (prev[1] + rng.range(-320.0, 320.0)).clamp(iy0, iy1),
            ];
            let d = ((next[0] - prev[0]).powi(2) + (next[1] - prev[1]).powi(2)).sqrt();
            if d < 40.0 {
                continue;
            }
            stroke_line(tex, prev, next, 7.0, trace_color, true);
            fill_circle(tex, next[0], next[1], 8.0, pad_color, true);
            prev = next;
        }
    }

    // Silkscreen squiggles / component outlines.
    for _ in 0..9 {
        let a = [rng.range(ix0, ix1), rng.range(iy0, iy1)];
        let b = [
            (a[0] + rng.range(-120.0, 120.0)).clamp(ix0, ix1),
            (a[1] + rng.range(-90.0, 90.0)).clamp(iy0, iy1),
        ];
        stroke_line(tex, a, b, 3.0, silk_color, true);
    }

    // Extra pads.
    for _ in 0..14 {
        let cx = rng.range(ix0, ix1);
        let cy = rng.range(iy0, iy1);
        let r = rng.range(8.0, 16.0);
        fill_circle(tex, cx, cy, r, pad_color, true);
    }

    // IC bodies with pin rows. Kept clear of holes so the dark body does not
    // merge with a hole silhouette.
    for _ in 0..3 {
        let w = rng.range(150.0, 210.0);
        let h = rng.range(100.0, 150.0);
        let mut placed = None;
        for _ in 0..40 {
            let cx = rng.range(ix0, (ix1 - w).max(ix0 + 1.0));
            let cy = rng.range(iy0, (iy1 - h).max(iy0 + 1.0));
            let clearance = ((w * w + h * h).sqrt()) * 0.5 + 30.0;
            let clear = holes.iter().all(|hole| {
                (hole.position[0] - (cx + w * 0.5)).powi(2)
                    + (hole.position[1] - (cy + h * 0.5)).powi(2)
                    > (clearance + hole.radius as f64).powi(2)
            });
            if clear {
                placed = Some((cx, cy));
                break;
            }
        }
        let Some((bx, by)) = placed else { continue };
        fill_rect(tex, bx, by, bx + w, by + h, ic_color, true);
        let pins = 7;
        let pitch = w / (pins as f64 + 1.0);
        for i in 1..=pins {
            let px = bx + pitch * i as f64 - 6.0;
            fill_rect(tex, px, by - 10.0, px + 12.0, by, pin_color, true);
            fill_rect(tex, px, by + h, px + 12.0, by + h + 10.0, pin_color, true);
        }
    }
}
