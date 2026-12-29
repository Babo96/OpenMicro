//! Deterministic synthetic tests for the EDF engine (no external files).

use std::sync::Mutex;

use om_edf::{
    focus_score, focus_stack, focus_stack_with_progress, BlendMode, EdfConfig, EdfError, RgbaImage,
};

// ---------------------------------------------------------------------------
// Synthetic scene helpers
// ---------------------------------------------------------------------------

fn hash2(x: u32, y: u32, seed: u64) -> u64 {
    let mut z = seed
        ^ (u64::from(x)).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (u64::from(y)).wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Rich deterministic "PCB-like" test scene: 32x28 coloured blocks, a diagonal
/// stripe pattern and strong per-pixel fine-grain noise (so blur destroys a
/// large amount of measurable detail).
fn textured_scene(w: u32, h: u32, seed: u64) -> RgbaImage {
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            let bx = x / 32;
            let by = y / 28;
            let pat = match hash2(bx, by, seed ^ 0xABCD) % 4 {
                0 => 55,
                1 => -55,
                2 => 20,
                _ => -20,
            };
            let stripe = if (x / 5 + y / 5) % 2 == 0 { 18 } else { -18 };
            let base = 128 + pat + stripe;
            let grain = |c: u64| -> i32 {
                let n = (hash2(x, y, seed.wrapping_add(c)) & 0xff) as i32;
                (n - 128) * 3 / 4
            };
            let r = (base + grain(1)).clamp(0, 255) as u8;
            let g = (base + grain(2)).clamp(0, 255) as u8;
            let b = (base + grain(3)).clamp(0, 255) as u8;
            rgba[i..i + 4].copy_from_slice(&[r, g, b, 255]);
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

/// Box blur (separable, clipped edges) applied `passes` times.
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

/// Shift the *content* of `img` by `(sx, sy)` pixels (integer, clamped edges):
/// `out(x, y) = img(x - sx, y - sy)`.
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

fn region_third(x: u32, w: u32) -> usize {
    ((x as usize * 3) / w as usize).min(2)
}

/// Build 3 frames where the left / middle / right vertical third is sharp in
/// frame 0 / 1 / 2 respectively and the rest is blurred.
fn thirds_scene(w: u32, h: u32, seed: u64, blur_r: u32) -> (RgbaImage, Vec<RgbaImage>) {
    let reference = textured_scene(w, h, seed);
    let blurred = blur(&reference, blur_r, 2);
    let mut frames = Vec::new();
    for f in 0..3 {
        let mut data = reference.rgba.clone();
        for y in 0..h {
            for x in 0..w {
                if region_third(x, w) != f {
                    let i = ((y * w + x) * 4) as usize;
                    data[i..i + 4].copy_from_slice(&blurred.rgba[i..i + 4]);
                }
            }
        }
        frames.push(RgbaImage::new(w, h, data).unwrap());
    }
    (reference, frames)
}

fn mean_abs_diff_rgb(a: &RgbaImage, b: &RgbaImage) -> f32 {
    assert_eq!((a.width, a.height), (b.width, b.height));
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

/// Mean abs RGB difference over columns `x0..x1` (all rows).
fn mean_abs_diff_columns(a: &RgbaImage, b: &RgbaImage, x0: u32, x1: u32) -> f32 {
    let w = a.width as usize;
    let mut sum = 0u64;
    let mut count = 0u64;
    for y in 0..a.height as usize {
        for x in x0 as usize..x1 as usize {
            let i = (y * w + x) * 4;
            for c in 0..3 {
                sum += u64::from(a.rgba[i + c].abs_diff(b.rgba[i + c]));
                count += 1;
            }
        }
    }
    sum as f32 / count as f32
}

fn max_abs_diff_rgba(a: &RgbaImage, b: &RgbaImage) -> u8 {
    a.rgba
        .iter()
        .zip(b.rgba.iter())
        .map(|(p, q)| p.abs_diff(*q))
        .max()
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[test]
fn synthetic_depth_scene_both_blend_modes() {
    let (w, h) = (384u32, 256u32);
    let (reference, frames) = thirds_scene(w, h, 0x51D3, 5);

    // Sanity: all-sharp reference really is sharper than every input frame.
    let ref_score = focus_score(&reference);
    for (i, frame) in frames.iter().enumerate() {
        let score = focus_score(frame);
        assert!(
            score < ref_score * 0.75,
            "frame {i} should be noticeably blurrier (score {score} vs ref {ref_score})"
        );
    }

    for blend in [BlendMode::Smooth, BlendMode::Sharpest] {
        let cfg = EdfConfig {
            align: false,
            blend,
            ..EdfConfig::default()
        };
        let res = focus_stack(&frames, &cfg).unwrap();
        assert_eq!((res.width, res.height), (w, h));
        assert_eq!(res.image.width, w);
        assert_eq!(res.image.height, h);
        assert_eq!(res.used_frames, 3);
        assert_eq!(res.frame_index_map.len(), (w * h) as usize);
        assert_eq!(res.alignment.len(), 3);
        // Alignment disabled: frame 0 is the identity reference, others untouched.
        assert!(res.alignment[0].aligned);
        assert_eq!(res.alignment[0].ncc, 1.0);
        for info in &res.alignment[1..] {
            assert!(!info.aligned);
            assert_eq!((info.dx, info.dy, info.ncc), (0.0, 0.0, 0.0));
        }

        // Every output pixel is opaque.
        assert!(res
            .image
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .all(|px| px[3] == 255));
        assert_eq!(res.depth_map.width, w);
        assert_eq!(res.depth_map.height, h);

        // Per-region accuracy of the winner map and the composite.
        let bounds = [(0, w / 3), (w / 3, 2 * w / 3), (2 * w / 3, w)];
        let depth_values = [0u8, 128u8, 255u8]; // round(k * 255 / 2)
        for (region, &(x0, x1)) in bounds.iter().enumerate() {
            let mut hits = 0u32;
            let mut total = 0u32;
            for y in 0..h {
                for x in x0..x1 {
                    let p = (y * w + x) as usize;
                    let idx = res.frame_index_map[p] as usize;
                    total += 1;
                    if idx == region {
                        hits += 1;
                    }
                    let d = &res.depth_map.rgba[p * 4..p * 4 + 4];
                    assert_eq!(d[0], depth_values[idx]);
                    assert_eq!(d[1], depth_values[idx]);
                    assert_eq!(d[2], depth_values[idx]);
                    assert_eq!(d[3], 255);
                }
            }
            let frac = hits as f32 / total as f32;
            assert!(
                frac > 0.85,
                "{blend:?}: region {region} winner accuracy {frac:.3} too low"
            );
            let region_diff = mean_abs_diff_columns(&res.image, &reference, x0, x1);
            assert!(
                region_diff < 6.0,
                "{blend:?}: region {region} mean abs diff {region_diff:.2} >= 6"
            );
        }

        let overall = mean_abs_diff_rgb(&res.image, &reference);
        assert!(
            overall < 6.0,
            "{blend:?}: overall mean abs diff {overall:.2} >= 6"
        );

        // The composite must be sharper than every individual input frame.
        let stacked_score = focus_score(&res.image);
        for (i, frame) in frames.iter().enumerate() {
            let score = focus_score(frame);
            assert!(
                stacked_score > score,
                "{blend:?}: stacked score {stacked_score:.4} should exceed frame {i} score {score:.4}"
            );
        }
        assert!(stacked_score > ref_score * 0.9);
    }
}

#[test]
fn alignment_recovers_known_translation() {
    let (w, h) = (384u32, 256u32);
    let top_band = 64u32; // always sharp: shared texture for phase correlation
    let reference = textured_scene(w, h, 0xA11);
    let blurred = blur(&reference, 5, 2);

    let mut frames = Vec::new();
    for f in 0..3u32 {
        let mut data = reference.rgba.clone();
        for y in 0..h {
            for x in 0..w {
                let sharp = y < top_band || region_third(x, w) == f as usize;
                if !sharp {
                    let i = ((y * w + x) * 4) as usize;
                    data[i..i + 4].copy_from_slice(&blurred.rgba[i..i + 4]);
                }
            }
        }
        let frame = RgbaImage::new(w, h, data).unwrap();
        frames.push(match f {
            1 => shift_content(&frame, 7, -5), // content moves right 7, up 5
            2 => shift_content(&frame, -6, 4), // content moves left 6, down 4
            _ => frame,
        });
    }

    let cfg = EdfConfig {
        align: true,
        blend: BlendMode::Smooth,
        ..EdfConfig::default()
    };
    let aligned = focus_stack(&frames, &cfg).unwrap();
    assert_eq!(aligned.alignment.len(), 3);

    let a0 = &aligned.alignment[0];
    assert_eq!((a0.dx, a0.dy, a0.aligned, a0.ncc), (0.0, 0.0, true, 1.0));

    // Correction to undo content shift (sx, sy) is (-sx, -sy).
    let expected = [(1usize, -7.0f64, 5.0f64), (2, 6.0, -4.0)];
    for (i, ex, ey) in expected {
        let info = &aligned.alignment[i];
        assert!(
            info.aligned,
            "frame {i} should be aligned, ncc={} dx={} dy={}",
            info.ncc, info.dx, info.dy
        );
        assert!(
            (info.dx - ex).abs() <= 0.75,
            "frame {i} dx={} expected {ex}",
            info.dx
        );
        assert!(
            (info.dy - ey).abs() <= 0.75,
            "frame {i} dy={} expected {ey}",
            info.dy
        );
        assert!(info.ncc > 0.6, "frame {i} ncc={} too low", info.ncc);
    }

    let aligned_diff = mean_abs_diff_rgb(&aligned.image, &reference);
    assert!(
        aligned_diff < 6.0,
        "aligned composite diff {aligned_diff:.2} vs all-sharp reference"
    );

    // Same stack without alignment must be clearly worse.
    let unaligned = focus_stack(
        &frames,
        &EdfConfig {
            align: false,
            ..cfg
        },
    )
    .unwrap();
    let unaligned_diff = mean_abs_diff_rgb(&unaligned.image, &reference);
    assert!(
        unaligned_diff > 10.0,
        "unaligned composite should be visibly wrong (diff {unaligned_diff:.2})"
    );
    assert!(
        aligned_diff < unaligned_diff * 0.5,
        "alignment should dramatically improve the result (aligned {aligned_diff:.2} vs unaligned {unaligned_diff:.2})"
    );
}

#[test]
fn alignment_rejects_unrelated_and_huge_shifts() {
    let (w, h) = (192u32, 128u32);
    let reference = textured_scene(w, h, 11);
    let unrelated = textured_scene(w, h, 0xDEAD_BEEF); // independent noise
    let shifted = shift_content(&reference, 14, -10);

    let cfg = EdfConfig {
        align: true,
        max_align_shift_px: 8.0,
        ..EdfConfig::default()
    };
    let frames = [reference.clone(), unrelated, shifted];
    let res = focus_stack(&frames, &cfg).unwrap();
    assert_eq!(res.used_frames, 3);

    // Frame 1: below min_align_ncc -> untouched, aligned = false.
    let a1 = &res.alignment[1];
    assert!(!a1.aligned, "unrelated frame must not be aligned");
    assert_eq!((a1.dx, a1.dy), (0.0, 0.0));
    assert!(
        a1.ncc < cfg.min_align_ncc,
        "unrelated frame ncc {} should be below {}",
        a1.ncc,
        cfg.min_align_ncc
    );

    // Frame 2: true correction is (-14, +10) px, exceeds max_align_shift_px=8.
    let a2 = &res.alignment[2];
    assert!(!a2.aligned, "huge-shift frame must be rejected");
    assert_eq!((a2.dx, a2.dy), (0.0, 0.0));

    // Stacking still succeeds with the untransformed frames.
    assert_eq!((res.image.width, res.image.height), (w, h));

    // A low ncc threshold accepts a clean shift even when the limit is loose.
    let cfg_loose = EdfConfig {
        align: true,
        max_align_shift_px: 64.0,
        ..EdfConfig::default()
    };
    let clean = shift_content(&reference, 14, -10);
    let res2 = focus_stack(&[reference.clone(), clean], &cfg_loose).unwrap();
    let b1 = &res2.alignment[1];
    assert!(b1.aligned);
    assert!((b1.dx + 14.0).abs() <= 0.75, "dx={}", b1.dx);
    assert!((b1.dy - 10.0).abs() <= 0.75, "dy={}", b1.dy);
}

#[test]
fn single_frame_is_exact_copy() {
    let w = 37u32;
    let h = 23u32;
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    for (i, px) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let v = hash2(i as u32 % w, i as u32 / w, 7);
        px[0] = v as u8;
        px[1] = (v >> 8) as u8;
        px[2] = (v >> 16) as u8;
        px[3] = (v >> 24) as u8; // includes transparency on purpose
    }
    let frame = RgbaImage::new(w, h, rgba).unwrap();
    let cfg = EdfConfig::default();
    let calls = Mutex::new(Vec::new());
    let res = focus_stack_with_progress(std::slice::from_ref(&frame), &cfg, &|done, total| {
        calls.lock().unwrap().push((done, total));
    })
    .unwrap();

    assert_eq!(res.image, frame, "single frame must be an exact copy");
    assert_eq!(res.used_frames, 1);
    assert_eq!(res.frame_index_map, vec![0u8; (w * h) as usize]);
    assert!(res
        .depth_map
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .all(|px| *px == [0, 0, 0, 255]));
    assert_eq!(res.alignment.len(), 1);
    assert!(res.alignment[0].aligned);
    assert_eq!((res.alignment[0].dx, res.alignment[0].dy), (0.0, 0.0));
    assert_eq!(res.alignment[0].ncc, 1.0);
    assert_eq!(*calls.lock().unwrap(), vec![(1, 1)]);
}

#[test]
fn identical_frames_are_stable() {
    let (w, h) = (48u32, 32u32);
    let img = textured_scene(w, h, 42);
    let frames = vec![img.clone(), img.clone(), img.clone()];

    for blend in [BlendMode::Smooth, BlendMode::Sharpest] {
        let cfg = EdfConfig {
            align: true,
            blend,
            ..EdfConfig::default()
        };
        let res = focus_stack(&frames, &cfg).unwrap();
        let max_diff = max_abs_diff_rgba(&res.image, &img);
        assert!(
            max_diff <= 1,
            "{blend:?}: identical frames changed by up to {max_diff}"
        );
        // All alignment corrections are ~zero and accepted.
        for info in &res.alignment[1..] {
            assert!((info.dx).abs() < 0.2 && (info.dy).abs() < 0.2);
        }
        // Winner map is frame 0 everywhere (ties keep the lowest index).
        assert!(res.frame_index_map.iter().all(|&v| v == 0));
    }
}

#[test]
fn flat_scene_falls_back_to_frame_zero() {
    let (w, h) = (50u32, 40u32);
    let a = RgbaImage::filled(w, h, [10, 20, 30, 255]).unwrap();
    let b = RgbaImage::filled(w, h, [200, 100, 50, 255]).unwrap();
    let c = RgbaImage::filled(w, h, [90, 90, 90, 255]).unwrap();
    let frames = [a.clone(), b, c];

    for blend in [BlendMode::Smooth, BlendMode::Sharpest] {
        for align in [false, true] {
            let cfg = EdfConfig {
                align,
                blend,
                ..EdfConfig::default()
            };
            let res = focus_stack(&frames, &cfg).unwrap();
            assert_eq!(
                res.image, a,
                "{blend:?} align={align}: flat scene must output frame 0"
            );
            assert!(res.frame_index_map.iter().all(|&v| v == 0));
            assert!(res
                .depth_map
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .all(|px| *px == [0, 0, 0, 255]));
        }
    }
}

#[test]
fn two_frame_stack_odd_dimensions() {
    let (w, h) = (129u32, 47u32);
    let reference = textured_scene(w, h, 77);
    let blurred = blur(&reference, 4, 2);
    let mut frames = Vec::new();
    for f in 0..2usize {
        let mut data = reference.rgba.clone();
        for y in 0..h {
            for x in 0..w {
                let region = ((x as usize * 2) / w as usize).min(1);
                if region != f {
                    let i = ((y * w + x) * 4) as usize;
                    data[i..i + 4].copy_from_slice(&blurred.rgba[i..i + 4]);
                }
            }
        }
        frames.push(RgbaImage::new(w, h, data).unwrap());
    }
    let cfg = EdfConfig {
        align: true,
        ..EdfConfig::default()
    };
    let res = focus_stack(&frames, &cfg).unwrap();
    assert_eq!((res.width, res.height), (w, h));
    assert_eq!(res.used_frames, 2);

    let split = w / 2;
    let mut left_hits = 0u32;
    let mut left_total = 0u32;
    let mut right_hits = 0u32;
    let mut right_total = 0u32;
    for y in 0..h {
        for x in 0..w {
            let idx = res.frame_index_map[(y * w + x) as usize];
            // For 2 frames the depth map is binary: 0 -> 0, 1 -> 255.
            let g = res.depth_map.rgba[((y * w + x) * 4) as usize];
            assert_eq!(g, if idx == 0 { 0 } else { 255 });
            if x < split {
                left_total += 1;
                left_hits += u32::from(idx == 0);
            } else {
                right_total += 1;
                right_hits += u32::from(idx == 1);
            }
        }
    }
    assert!(left_hits as f32 / left_total as f32 > 0.85);
    assert!(right_hits as f32 / right_total as f32 > 0.85);

    let diff = mean_abs_diff_rgb(&res.image, &reference);
    assert!(diff < 6.0, "two-frame stack diff {diff:.2}");
}

#[test]
fn tiny_and_degenerate_sizes_are_handled_gracefully() {
    // 1x1 frames: alignment skipped, flat fallback -> frame 0.
    let a = RgbaImage::filled(1, 1, [1, 2, 3, 255]).unwrap();
    let b = RgbaImage::filled(1, 1, [250, 251, 252, 255]).unwrap();
    for blend in [BlendMode::Smooth, BlendMode::Sharpest] {
        let cfg = EdfConfig {
            align: true,
            blend,
            ..EdfConfig::default()
        };
        let res = focus_stack(&[a.clone(), b.clone()], &cfg).unwrap();
        assert_eq!(res.image, a);
        assert!(!res.alignment[1].aligned, "tiny frames skip alignment");
        assert_eq!((res.alignment[1].dx, res.alignment[1].dy), (0.0, 0.0));
    }

    // Frames below 32 px skip alignment but still stack.
    for (w, h) in [(4u32, 4u32), (20, 16), (31, 31), (8, 40)] {
        let (reference, frames) = thirds_scene(w, h, 3, 2);
        let cfg = EdfConfig::default();
        let res = focus_stack(&frames, &cfg).unwrap();
        assert_eq!((res.width, res.height), (w, h));
        assert_eq!(res.used_frames, 3);
        for info in &res.alignment[1..] {
            assert!(!info.aligned, "{w}x{h}: alignment must be skipped");
            assert_eq!((info.dx, info.dy, info.ncc), (0.0, 0.0, 0.0));
        }
        // For these tiny frames the focus window and feather radius span most
        // of the image (frames necessarily mix), so only structural sanity is
        // checked here: valid size, opaque output, finite in-range pixels.
        let _ = &reference;
        assert_eq!(res.image.rgba.len(), (w * h * 4) as usize);
        assert!(res
            .image
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .all(|px| px[3] == 255));
    }
}

#[test]
fn error_cases() {
    let cfg = EdfConfig {
        align: false,
        ..EdfConfig::default()
    };
    let run = |frames: &[RgbaImage]| focus_stack(frames, &cfg);

    // Empty input.
    assert_eq!(run(&[]).unwrap_err(), EdfError::Empty);

    // Dimension mismatch (checked in order, frame index reported).
    let a = RgbaImage::filled(8, 8, [0; 4]).unwrap();
    let b = RgbaImage::filled(10, 8, [0; 4]).unwrap();
    assert_eq!(
        run(&[a.clone(), a.clone(), b]).unwrap_err(),
        EdfError::DimensionMismatch {
            expected: (8, 8),
            got: (10, 8),
            frame: 2,
        }
    );

    // Invalid buffer length via constructor and via a hand-built struct.
    assert!(matches!(
        RgbaImage::new(4, 4, vec![0; 10]),
        Err(EdfError::InvalidImage(_))
    ));
    assert!(matches!(
        RgbaImage::from_rgba(4, 4, vec![0; 63]),
        Err(EdfError::InvalidImage(_))
    ));
    let bad = RgbaImage {
        width: 4,
        height: 4,
        rgba: vec![0; 10],
    };
    assert!(matches!(run(&[bad]), Err(EdfError::InvalidImage(_))));

    // Zero dimensions are invalid.
    assert!(matches!(
        RgbaImage::new(0, 4, vec![]),
        Err(EdfError::InvalidImage(_))
    ));
    assert!(matches!(
        RgbaImage::filled(4, 0, [0; 4]),
        Err(EdfError::InvalidImage(_))
    ));
    let zero = RgbaImage {
        width: 0,
        height: 4,
        rgba: vec![],
    };
    assert!(matches!(run(&[zero]), Err(EdfError::InvalidImage(_))));

    // More than MAX_FRAMES entries are rejected instead of silently truncating.
    let tiny = RgbaImage::filled(2, 2, [0; 4]).unwrap();
    let too_many = vec![tiny; 257];
    assert_eq!(
        run(&too_many).unwrap_err(),
        EdfError::TooManyFrames {
            count: 257,
            max: 256,
        }
    );
}

#[test]
fn progress_callback_is_monotonic_and_exact() {
    let (w, h) = (33u32, 25u32);
    let reference = textured_scene(w, h, 5);
    let blurred = blur(&reference, 3, 2);
    let mut frames = Vec::new();
    for f in 0..4usize {
        let mut data = reference.rgba.clone();
        for y in 0..h {
            for x in 0..w {
                let region = ((x as usize * 4) / w as usize).min(3);
                if region != f {
                    let i = ((y * w + x) * 4) as usize;
                    data[i..i + 4].copy_from_slice(&blurred.rgba[i..i + 4]);
                }
            }
        }
        frames.push(RgbaImage::new(w, h, data).unwrap());
    }
    let cfg = EdfConfig {
        align: false,
        ..EdfConfig::default()
    };
    let calls = Mutex::new(Vec::new());
    let res = focus_stack_with_progress(&frames, &cfg, &|done, total| {
        calls.lock().unwrap().push((done, total));
    })
    .unwrap();
    assert_eq!(res.used_frames, 4);
    let calls = calls.lock().unwrap().clone();
    assert_eq!(calls, vec![(1, 4), (2, 4), (3, 4), (4, 4)]);
    assert!(calls.windows(2).all(|w| w[1].0 > w[0].0));
}

#[test]
fn invalid_alignment_configs_do_not_panic() {
    // min_align_ncc above 1 disables alignment for every non-reference frame;
    // zero blend radius and huge radii must stay well-behaved.
    let (w, h) = (64u32, 48u32);
    let (reference, frames) = thirds_scene(w, h, 9, 3);
    let cfg = EdfConfig {
        align: true,
        min_align_ncc: 1.5,
        blend_smooth_radius: 0,
        focus_window_radius: 0,
        ..EdfConfig::default()
    };
    let res = focus_stack(&frames, &cfg).unwrap();
    for info in &res.alignment[1..] {
        assert!(!info.aligned);
        assert_eq!((info.dx, info.dy), (0.0, 0.0));
    }
    let diff = mean_abs_diff_rgb(&res.image, &reference);
    assert!(diff < 10.0, "diff {diff:.2}");

    // Huge radii clamp to the image size and still produce a valid image.
    let cfg_huge = EdfConfig {
        focus_window_radius: u32::MAX,
        blend_smooth_radius: u32::MAX,
        ..EdfConfig::default()
    };
    let res_huge = focus_stack(&frames, &cfg_huge).unwrap();
    assert_eq!((res_huge.width, res_huge.height), (w, h));
    assert!(res_huge
        .image
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .all(|px| px[3] == 255));
    // No NaN-induced black holes: average brightness stays near the scene.
    let mean = res_huge
        .image
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .map(|px| u32::from(px[0]) + u32::from(px[1]) + u32::from(px[2]))
        .sum::<u32>() as f32
        / (res_huge.image.pixel_count() as f32 * 3.0);
    assert!(mean > 40.0 && mean < 220.0, "mean brightness {mean}");
}
