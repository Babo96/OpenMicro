//! Stitch a synthetic PCB board from six overlapping tiles and save PNGs.
//!
//! ```text
//! cargo run -p om-stitch --release --example stitch_synthetic -- [out_dir]
//! ```
//!
//! Writes `stitched.png` and `stitched_preview.png` into `out_dir`
//! (default: current directory) and prints per-tile placements, canvas size,
//! alignment/render timings.

use std::path::PathBuf;
use std::time::Instant;

use om_stitch::synthetic::{crop_tile, generate_pcb};
use om_stitch::{StitchConfig, StitchSession};

const BOARD_W: u32 = 2600;
const BOARD_H: u32 = 1800;
const TILE_W: u32 = 1100;
const TILE_H: u32 = 760;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out_dir: PathBuf = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    std::fs::create_dir_all(&out_dir)?;

    let t0 = Instant::now();
    let board = generate_pcb(BOARD_W, BOARD_H, 0xC0FFEE);
    println!(
        "synthetic board {BOARD_W}x{BOARD_H} generated in {:.0} ms",
        t0.elapsed().as_secs_f64() * 1000.0
    );

    // Snake path: left->right on the top row, then right->left below it.
    // Horizontal step 700 px (36 % overlap), vertical step 480 px (37 % overlap).
    let specs: [(f64, f64, f64, f32); 6] = [
        (550.0, 380.0, 0.4, 1.00),
        (1250.0, 380.0, -0.8, 1.08),
        (1950.0, 380.0, 1.1, 0.93),
        (1950.0, 860.0, -0.6, 1.06),
        (1250.0, 860.0, 0.9, 0.92),
        (550.0, 860.0, -1.2, 1.10),
    ];

    let mut session = StitchSession::new(StitchConfig::default());
    let mut align_ms = 0.0;
    for (i, &(cx, cy, rot, exposure)) in specs.iter().enumerate() {
        let tile = crop_tile(&board, cx, cy, TILE_W, TILE_H, rot, 1.0, exposure);
        let t = Instant::now();
        let p = session.add_tile(tile)?;
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        align_ms += ms;
        println!(
            "tile {i}: matched={:?} method={:<17} inliers={:<4} confidence={:.2} overlap={:.2} \
             translation=({:8.2}, {:7.2}) rotation={:6.3} deg gain=[{:.3}, {:.3}, {:.3}] {ms:.0} ms",
            p.matched_with,
            p.method.to_string(),
            p.inliers,
            p.confidence,
            p.overlap_fraction,
            p.translation_px.0,
            p.translation_px.1,
            p.rotation_deg,
            p.exposure_gain[0],
            p.exposure_gain[1],
            p.exposure_gain[2],
        );
    }
    println!("alignment total: {align_ms:.0} ms");

    let (cw, ch) = session.canvas_size();
    let origin = session.canvas_origin();
    println!(
        "canvas: {cw}x{ch} px ({:.2} MPix), origin ({}, {})",
        cw as f64 * ch as f64 / 1e6,
        origin.0,
        origin.1
    );

    let t = Instant::now();
    let mosaic = session.render()?;
    println!(
        "render: {:.0} ms ({:.2} MPix, feather blend, exposure compensation on)",
        t.elapsed().as_secs_f64() * 1000.0,
        mosaic.width as f64 * mosaic.height as f64 / 1e6
    );

    let t = Instant::now();
    let preview = session.render_preview(1024)?;
    println!(
        "preview: {}x{} in {:.0} ms",
        preview.width,
        preview.height,
        t.elapsed().as_secs_f64() * 1000.0
    );

    save_png(&mosaic, &out_dir.join("stitched.png"))?;
    save_png(&preview, &out_dir.join("stitched_preview.png"))?;
    println!("wrote {}", out_dir.join("stitched.png").display());
    println!("wrote {}", out_dir.join("stitched_preview.png").display());
    Ok(())
}

fn save_png(
    img: &om_stitch::RgbaImage,
    path: &std::path::Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let buf = image::RgbaImage::from_raw(img.width, img.height, img.rgba.clone())
        .ok_or("image buffer does not match dimensions")?;
    buf.save(path)?;
    Ok(())
}
