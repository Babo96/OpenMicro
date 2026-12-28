//! Two-sided PCB registration demo.
//!
//! Generates a deterministic synthetic front/back board pair (the back is
//! flipped horizontally, rotated 23 degrees and scaled 1.02), runs the
//! automatic alignment, warps the back into the front frame and writes
//! `front.png`, `back.png` and `aligned_overlay.png` (front with the aligned
//! back tinted cyan at 55 % opacity) to the output directory.
//!
//! Usage: `cargo run --release -p om-align --example two_sided_demo -- [out_dir]`

use std::path::PathBuf;
use std::time::Instant;

use om_align::synth::{generate, SynthSpec};
use om_align::{
    align_sides, detect_holes, overlay, warp_image, AlignConfig, HoleDetectionConfig, RgbaImage,
};

fn save_png(img: &RgbaImage, path: &PathBuf) -> Result<(), Box<dyn std::error::Error>> {
    let buf = image::RgbaImage::from_raw(img.width, img.height, img.rgba.clone())
        .ok_or("image buffer size mismatch")?;
    buf.save(path)?;
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out_dir: PathBuf = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    std::fs::create_dir_all(&out_dir)?;

    // --- Synthetic board scan pair -----------------------------------------
    let spec = SynthSpec::default();
    let t = Instant::now();
    let pair = generate(&spec);
    let gen_ms = t.elapsed().as_secs_f64() * 1e3;
    println!(
        "Synthetic pair: front {}x{}, back {}x{}, {} holes, ground truth rot {:.1} deg, scale {:.3}, mirrored {} ({:.0} ms)",
        pair.front.width,
        pair.front.height,
        pair.back.width,
        pair.back.height,
        pair.front_holes.len(),
        spec.rotation_deg,
        spec.scale,
        spec.mirrored,
        gen_ms
    );

    // --- Hole detection (what the UI would draw as handles) ----------------
    let hcfg = HoleDetectionConfig::default();
    let t = Instant::now();
    let front_holes = detect_holes(&pair.front, &hcfg);
    let holes_front_ms = t.elapsed().as_secs_f64() * 1e3;
    let t = Instant::now();
    let back_holes = detect_holes(&pair.back, &hcfg);
    let holes_back_ms = t.elapsed().as_secs_f64() * 1e3;
    println!(
        "Detected holes: front {} ({:.0} ms), back {} ({:.0} ms)",
        front_holes.len(),
        holes_front_ms,
        back_holes.len(),
        holes_back_ms
    );
    for h in &back_holes {
        println!(
            "  back hole ({:7.1}, {:7.1}) r={:4.1} px  {:?}  conf {:.2}",
            h.position[0], h.position[1], h.radius, h.kind, h.confidence
        );
    }

    // --- Auto alignment ------------------------------------------------------
    let cfg = AlignConfig::default();
    let t = Instant::now();
    let res = align_sides(&pair.front, &pair.back, &cfg)?;
    let align_ms = t.elapsed().as_secs_f64() * 1e3;
    println!("Auto alignment ({:.0} ms):", align_ms);
    println!("  method          : {:?}", res.method);
    println!("  confidence      : {:.3}", res.confidence);
    println!("  inliers         : {}", res.inliers);
    println!("  RMS residual    : {:.3} px", res.residual_rms_px);
    println!(
        "  transform       : rotation {:.3} deg, scale {:.4}, translation ({:.2}, {:.2}), mirrored {}",
        res.transform.rotation_deg,
        res.transform.scale,
        res.transform.translation.0,
        res.transform.translation.1,
        res.transform.mirrored
    );
    for note in &res.notes {
        println!("  note: {note}");
    }

    // Ground-truth check: map true back holes through the recovered transform.
    let mut sum = 0.0;
    let mut max = 0.0f64;
    for (f, b) in pair.front_holes.iter().zip(pair.back_holes.iter()) {
        let p = res.transform.apply(b.position);
        let d = ((p[0] - f.position[0]).powi(2) + (p[1] - f.position[1]).powi(2)).sqrt();
        sum += d;
        max = max.max(d);
    }
    let n = pair.front_holes.len() as f64;
    println!(
        "  hole error vs truth: mean {:.2} px, max {:.2} px (n = {})",
        sum / n,
        max,
        pair.front_holes.len()
    );

    // --- Warp back into the front frame + overlay preview ---------------------
    let t = Instant::now();
    let aligned = warp_image(
        &pair.back,
        &res.transform,
        pair.front.width,
        pair.front.height,
    );
    let warp_ms = t.elapsed().as_secs_f64() * 1e3;
    let t = Instant::now();
    let overlay_img = overlay(&pair.front, &aligned, 0.55, Some([0, 220, 255]));
    let overlay_ms = t.elapsed().as_secs_f64() * 1e3;
    println!(
        "Warp {}x{}: {:.0} ms; overlay: {:.0} ms",
        aligned.width, aligned.height, warp_ms, overlay_ms
    );

    // --- Save previews ---------------------------------------------------------
    let front_path = out_dir.join("front.png");
    let back_path = out_dir.join("back.png");
    let overlay_path = out_dir.join("aligned_overlay.png");
    save_png(&pair.front, &front_path)?;
    save_png(&pair.back, &back_path)?;
    save_png(&overlay_img, &overlay_path)?;
    println!("Wrote {}", front_path.display());
    println!("Wrote {}", back_path.display());
    println!("Wrote {}", overlay_path.display());
    Ok(())
}
