//! Focus stacking demo for `om-edf`.
//!
//! Usage:
//!
//! ```text
//! cargo run --release -p om-edf --example focus_stack_demo -- [INPUT_IMAGE] [OUT_DIR]
//! ```
//!
//! * Without `INPUT_IMAGE` a deterministic synthetic 960x540 scene is generated
//!   and split into 4 depth-blurred frames (each frame is sharp in one vertical
//!   band of the image, blurred elsewhere). Small known content shifts are
//!   applied to frames 1..3 so the alignment stage has something to recover;
//!   the synthetic all-sharp reference is kept for an accuracy report.
//! * With `INPUT_IMAGE` that image is loaded (PNG/JPEG/…), converted to RGBA8
//!   and split into 4 bands the same way (plus small shifts to frames 1..3).
//! * `OUT_DIR` defaults to `<temp>/om-edf-demo`; it receives `frame_0.png` …
//!   `frame_3.png`, `stacked.png` and `depth.png`.
//! * `--bench` runs the synthetic 6-frame 1920x1080 benchmark instead (no files
//!   written) and prints the measured wall-clock time.
//!
//! Measured on Apple Silicon (M-series, macOS, `--release`): ~0.67 s wall clock
//! for the 6-frame 1920x1080 benchmark (~0.11 s/frame) including alignment,
//! focus maps and blending, and ~0.2 s for the default 4-frame 960x540 demo.
//! Run `-- --bench` yourself for the exact figure on your machine.
//!
//! The demo prints per-frame alignment, timings and Tenengrad focus scores
//! before/after stacking.

use std::error::Error;
use std::path::{Path, PathBuf};
use std::time::Instant;

use om_edf::{focus_score, focus_stack_with_progress, BlendMode, EdfConfig, EdfResult, RgbaImage};

const BANDS: usize = 4;

/// Content shifts (sx, sy) applied to the demo's 4 frames to exercise alignment.
const MAIN_SHIFTS: [(i32, i32); BANDS] = [(0, 0), (5, -3), (-4, 2), (6, -4)];

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--bench") {
        return run_benchmark();
    }
    let mut input: Option<PathBuf> = None;
    let mut out_dir: Option<PathBuf> = None;
    for arg in args {
        let p = PathBuf::from(&arg);
        if input.is_none() && p.is_file() {
            input = Some(p);
        } else {
            out_dir = Some(p);
        }
    }
    let out_dir = out_dir.unwrap_or_else(|| std::env::temp_dir().join("om-edf-demo"));
    std::fs::create_dir_all(&out_dir)?;

    let (reference, frames, shifts) = match &input {
        Some(path) => {
            let img = image::open(path)?.to_rgba8();
            let (w, h) = img.dimensions();
            let loaded = RgbaImage::new(w, h, img.into_raw())?;
            println!("input: {} ({w}x{h})", path.display());
            let (frames, shifts) = build_frames(&loaded, BANDS, &MAIN_SHIFTS);
            (None, frames, shifts)
        }
        None => {
            let (w, h) = (960u32, 540u32);
            let reference = synthetic_scene(w, h);
            println!("input: synthetic scene ({w}x{h})");
            let (frames, shifts) = build_frames(&reference, BANDS, &MAIN_SHIFTS);
            (Some(reference), frames, shifts)
        }
    };

    println!(
        "frames: {}, shifts applied to frames 1..: {:?}",
        frames.len(),
        shifts
    );
    let cfg = EdfConfig {
        align: true,
        blend: BlendMode::Smooth,
        ..EdfConfig::default()
    };
    println!("config: {cfg:?}");

    // Stack with progress reporting on this (main) thread. In the desktop app
    // run this on a background thread and forward progress to the UI.
    let start = Instant::now();
    let res: EdfResult = focus_stack_with_progress(&frames, &cfg, &|done, total| {
        println!("  progress {done}/{total}");
    })?;
    let elapsed = start.elapsed();

    println!("\nalignment:");
    for info in &res.alignment {
        println!(
            "  frame {}: aligned={} dx={:+.3} dy={:+.3} ncc={:.3}",
            info.frame, info.aligned, info.dx, info.dy, info.ncc
        );
    }

    let stacked_score = focus_score(&res.image);
    println!("\nfocus scores (Tenengrad, higher = sharper):");
    for (i, frame) in frames.iter().enumerate() {
        println!("  frame {i}: {:.5}", focus_score(frame));
    }
    println!("  stacked: {:.5}", stacked_score);

    if let Some(reference) = &reference {
        let diff = mean_abs_diff_rgb(&res.image, reference);
        println!(
            "  mean abs RGB difference vs all-sharp reference: {:.3}/255",
            diff
        );
    }

    let mut changed = 0u64;
    for (a, b) in res
        .image
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(frames[0].rgba.as_chunks::<4>().0.iter())
    {
        if a != b {
            changed += 1;
        }
    }
    let total_px = res.image.pixel_count() as u64;
    println!(
        "pixels changed vs frame 0: {changed}/{total_px} ({:.1}%)",
        100.0 * changed as f64 / total_px as f64
    );

    println!(
        "\ntiming: {:.1} ms total for {} frames at {}x{} ({} pixel/s, release build)",
        elapsed.as_secs_f64() * 1000.0,
        res.used_frames,
        res.width,
        res.height,
        (total_px * res.used_frames as u64) as f64 / elapsed.as_secs_f64()
    );

    for (i, frame) in frames.iter().enumerate() {
        let path = out_dir.join(format!("frame_{i}.png"));
        save_png(&path, frame)?;
        println!("wrote {}", path.display());
    }
    let stacked_path = out_dir.join("stacked.png");
    save_png(&stacked_path, &res.image)?;
    println!("wrote {}", stacked_path.display());
    let depth_path = out_dir.join("depth.png");
    save_png(&depth_path, &res.depth_map)?;
    println!("wrote {}", depth_path.display());
    Ok(())
}

fn save_png(path: &Path, img: &RgbaImage) -> Result<(), Box<dyn Error>> {
    let buf = image::RgbaImage::from_raw(img.width, img.height, img.rgba.clone())
        .ok_or("invalid image buffer")?;
    buf.save(path)?;
    Ok(())
}

fn mean_abs_diff_rgb(a: &RgbaImage, b: &RgbaImage) -> f32 {
    let sum: u64 = a
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.rgba.as_chunks::<4>().0.iter())
        .map(|(p, q)| {
            u64::from(p[0].abs_diff(q[0]))
                + u64::from(p[1].abs_diff(q[1]))
                + u64::from(p[2].abs_diff(q[2]))
        })
        .sum();
    sum as f32 / (a.pixel_count() as f32 * 3.0)
}

fn hash2(x: u32, y: u32, seed: u64) -> u64 {
    let mut z = seed
        ^ u64::from(x).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ u64::from(y).wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Deterministic "PCB-like" synthetic scene: coloured blocks, diagonal
/// stripes, round pads and strong fine-grain noise so every region has plenty
/// of high-frequency detail to focus on.
fn synthetic_scene(w: u32, h: u32) -> RgbaImage {
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            // Solder-mask green base.
            let mut r = 24.0f32;
            let mut g = 96.0f32;
            let mut b = 58.0f32;
            // Copper traces: diagonal bands + horizontal/vertical lines.
            let diag = ((x + 2 * y) / 28) % 5 == 0;
            let grid = (x % 64) < 5 || (y % 48) < 5;
            if diag || grid {
                r = 196.0;
                g = 142.0;
                b = 66.0;
            }
            // Pads: a grid of circles.
            let cx = (x % 96) as f32 - 48.0;
            let cy = (y % 72) as f32 - 36.0;
            if cx * cx + cy * cy < 14.0 * 14.0 {
                r = 232.0;
                g = 232.0;
                b = 220.0;
            }
            // IC body blocks.
            let bx = x / 160;
            let by = y / 120;
            if hash2(bx, by, 0xC0FFEE) % 3 == 0
                && x % 160 > 20
                && x % 160 < 130
                && y % 120 > 20
                && y % 120 < 95
            {
                r = 28.0;
                g = 28.0;
                b = 32.0;
            }
            // Fine grain (the focus cue).
            let grain = |c: u64| -> i32 {
                let n = (hash2(x, y, 0x1234_5678_u64.wrapping_add(c)) & 0xff) as i32;
                (n - 128) * 3 / 5
            };
            let px = [
                (r as i32 + grain(1)).clamp(0, 255) as u8,
                (g as i32 + grain(2)).clamp(0, 255) as u8,
                (b as i32 + grain(3)).clamp(0, 255) as u8,
                255,
            ];
            rgba[i..i + 4].copy_from_slice(&px);
        }
    }
    RgbaImage::new(w, h, rgba).unwrap()
}

fn blur_h(src: &[u8], dst: &mut [u8], w: usize, h: usize, r: usize) {
    for y in 0..h {
        let row = &src[y * w * 4..(y + 1) * w * 4];
        let mut pref = vec![[0u32; 4]; w + 1];
        for x in 0..w {
            for c in 0..4 {
                pref[x + 1][c] = pref[x][c] + u32::from(row[x * 4 + c]);
            }
        }
        for x in 0..w {
            let lo = x.saturating_sub(r);
            let hi = (x + r).min(w - 1);
            let cnt = (hi - lo + 1) as u32;
            let out = &mut dst[(y * w + x) * 4..(y * w + x) * 4 + 4];
            for c in 0..4 {
                out[c] = ((pref[hi + 1][c] - pref[lo][c] + cnt / 2) / cnt) as u8;
            }
        }
    }
}

fn blur_v(src: &[u8], dst: &mut [u8], w: usize, h: usize, r: usize) {
    for x in 0..w {
        let mut pref = vec![[0u32; 4]; h + 1];
        for y in 0..h {
            let p = (y * w + x) * 4;
            for c in 0..4 {
                pref[y + 1][c] = pref[y][c] + u32::from(src[p + c]);
            }
        }
        for y in 0..h {
            let lo = y.saturating_sub(r);
            let hi = (y + r).min(h - 1);
            let cnt = (hi - lo + 1) as u32;
            let out = &mut dst[(y * w + x) * 4..(y * w + x) * 4 + 4];
            for c in 0..4 {
                out[c] = ((pref[hi + 1][c] - pref[lo][c] + cnt / 2) / cnt) as u8;
            }
        }
    }
}

fn blur(img: &RgbaImage, radius: u32, passes: u32) -> RgbaImage {
    let w = img.width as usize;
    let h = img.height as usize;
    let r = radius as usize;
    let mut cur = img.rgba.clone();
    let mut tmp = vec![0u8; cur.len()];
    for _ in 0..passes {
        blur_h(&cur, &mut tmp, w, h, r);
        blur_v(&tmp, &mut cur, w, h, r);
    }
    RgbaImage::new(img.width, img.height, cur).unwrap()
}

/// Shift content by `(sx, sy)` pixels (integer, clamped edges).
fn shift_content(img: &RgbaImage, sx: i32, sy: i32) -> RgbaImage {
    let w = img.width as i32;
    let h = img.height as i32;
    let mut out = img.rgba.clone();
    for y in 0..h {
        for x in 0..w {
            let sxx = (x - sx).clamp(0, w - 1) as usize;
            let syy = (y - sy).clamp(0, h - 1) as usize;
            let src = (syy * w as usize + sxx) * 4;
            let dst = (y as usize * w as usize + x as usize) * 4;
            out[dst..dst + 4].copy_from_slice(&img.rgba[src..src + 4]);
        }
    }
    RgbaImage::new(img.width, img.height, out).unwrap()
}

/// Split `scene` into `bands` frames (vertical bands, each sharp in one frame)
/// and apply the given content shifts so alignment can be observed. Returns the
/// frames and the content shifts that were applied.
fn build_frames(
    scene: &RgbaImage,
    bands: usize,
    shifts: &[(i32, i32)],
) -> (Vec<RgbaImage>, Vec<(i32, i32)>) {
    let (w, h) = (scene.width, scene.height);
    // Blur radius scales a little with image size (2 passes = triangular blur).
    let radius = ((w as f32 * 0.006).round() as u32).clamp(3, 10);
    let blurred = blur(scene, radius, 2);
    let mut frames = Vec::with_capacity(bands);
    for (f, &(sx, sy)) in shifts.iter().enumerate() {
        let mut data = scene.rgba.clone();
        for y in 0..h {
            for x in 0..w {
                let band = ((x as usize * bands) / w as usize).min(bands - 1);
                if band != f {
                    let i = ((y * w + x) * 4) as usize;
                    data[i..i + 4].copy_from_slice(&blurred.rgba[i..i + 4]);
                }
            }
        }
        let frame = RgbaImage::new(w, h, data).unwrap();
        frames.push(if sx == 0 && sy == 0 {
            frame
        } else {
            shift_content(&frame, sx, sy)
        });
    }
    (frames, shifts.to_vec())
}

/// 6-frame 1920x1080 timing benchmark (alignment on, default config).
fn run_benchmark() -> Result<(), Box<dyn Error>> {
    let (w, h) = (1920u32, 1080u32);
    let bands = 6usize;
    let shifts = [(0, 0), (4, -3), (-5, 2), (3, 4), (-2, -5), (6, -2)];
    let reference = synthetic_scene(w, h);
    let (frames, shifts) = build_frames(&reference, bands, &shifts);
    let cfg = EdfConfig {
        align: true,
        blend: BlendMode::Smooth,
        ..EdfConfig::default()
    };
    println!("benchmark: {bands} frames at {w}x{h}, align=true, blend=Smooth, shifts={shifts:?}");

    let start = Instant::now();
    let res = focus_stack_with_progress(&frames, &cfg, &|_, _| {})?;
    let elapsed = start.elapsed();

    for info in &res.alignment {
        println!(
            "  frame {}: aligned={} dx={:+.3} dy={:+.3} ncc={:.3}",
            info.frame, info.aligned, info.dx, info.dy, info.ncc
        );
    }
    let diff = mean_abs_diff_rgb(&res.image, &reference);
    println!(
        "  timing: {:.1} ms total ({:.1} ms/frame); mean abs diff vs all-sharp reference {:.3}/255",
        elapsed.as_secs_f64() * 1000.0,
        elapsed.as_secs_f64() * 1000.0 / bands as f64,
        diff
    );
    println!(
        "  focus score: frame0={:.5}, stacked={:.5}",
        focus_score(&frames[0]),
        focus_score(&res.image)
    );
    Ok(())
}
