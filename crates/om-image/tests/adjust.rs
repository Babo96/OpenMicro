use om_image::{
    apply_adjustments, apply_rgb_gains, focus_score, histogram, white_balance_gains_from_roi,
    DecodedImage, ImageAdjustments, NormalizedRect,
};

fn sample_image(w: u32, h: u32) -> DecodedImage {
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let r = (x * 255 / w.max(1).saturating_sub(1).max(1)) as u8;
            let g = (y * 255 / h.max(1).saturating_sub(1).max(1)) as u8;
            let b = ((x + y) * 40 % 256) as u8;
            rgba.extend_from_slice(&[r, g, b, 255]);
        }
    }
    DecodedImage::new(w, h, rgba).unwrap()
}

fn colorful_image() -> DecodedImage {
    let mut rgba = Vec::new();
    for &(r, g, b) in &[
        (200u8, 40u8, 40u8),
        (40, 200, 40),
        (40, 40, 200),
        (128, 128, 128),
        (250, 250, 250),
        (5, 5, 5),
        (180, 90, 30),
        (30, 90, 180),
    ] {
        rgba.extend_from_slice(&[r, g, b, 200]);
    }
    DecodedImage::new(4, 2, rgba).unwrap()
}

#[test]
fn default_adjustments_are_exact_noop() {
    let mut img = sample_image(17, 11);
    let before = img.clone();
    let adj = ImageAdjustments::default();
    assert!(adj.is_identity());
    apply_adjustments(&mut img, &adj);
    assert_eq!(img, before);

    // Explicit neutral values are identical to Default.
    let explicit = ImageAdjustments {
        brightness: 0.0,
        contrast: 0.0,
        saturation: 100.0,
        hue_deg: 0.0,
        gamma: 1.0,
        temperature: 0.0,
        tint: 0.0,
        sharpness: 0.0,
        invert: false,
        grayscale: false,
    };
    assert_eq!(explicit, adj);
    let mut img2 = sample_image(17, 11);
    apply_adjustments(&mut img2, &explicit);
    assert_eq!(img2, before);
}

#[test]
fn serde_defaults_fill_missing_fields() {
    let adj: ImageAdjustments = serde_json::from_str("{\"brightness\": 25.0}").unwrap();
    assert_eq!(adj.brightness, 25.0);
    assert_eq!(adj.saturation, 100.0);
    assert_eq!(adj.gamma, 1.0);
    assert!(!adj.invert);
}

#[test]
fn brightness_is_monotonic_and_increases_values() {
    let base = sample_image(8, 8);
    let mut brighter = base.clone();
    apply_adjustments(
        &mut brighter,
        &ImageAdjustments {
            brightness: 50.0,
            ..Default::default()
        },
    );
    let mut darker = base.clone();
    apply_adjustments(
        &mut darker,
        &ImageAdjustments {
            brightness: -50.0,
            ..Default::default()
        },
    );
    for i in 0..base.rgba.len() / 4 {
        for c in 0..3 {
            let orig = base.rgba[i * 4 + c];
            assert!(brighter.rgba[i * 4 + c] >= orig, "pixel {i} channel {c}");
            assert!(darker.rgba[i * 4 + c] <= orig, "pixel {i} channel {c}");
        }
        assert_eq!(brighter.rgba[i * 4 + 3], 255);
    }
    // At least one pixel actually changed.
    assert_ne!(brighter.rgba, base.rgba);
    // A pure black pixel gets lifted by +100 brightness to ~128.
    let black = DecodedImage::filled(1, 1, [0, 0, 0, 255]).unwrap();
    let mut lifted = black.clone();
    apply_adjustments(
        &mut lifted,
        &ImageAdjustments {
            brightness: 100.0,
            ..Default::default()
        },
    );
    let px = lifted.pixel(0, 0).unwrap();
    assert!((127..=129).contains(&px[0]), "px={px:?}");
}

#[test]
fn contrast_pulls_and_pushes_midtones() {
    let mid = DecodedImage::filled(1, 1, [100, 100, 100, 255]).unwrap();
    let mut high = mid.clone();
    apply_adjustments(
        &mut high,
        &ImageAdjustments {
            contrast: 50.0,
            ..Default::default()
        },
    );
    assert!(high.pixel(0, 0).unwrap()[0] < 100);
    let light = DecodedImage::filled(1, 1, [160, 160, 160, 255]).unwrap();
    let mut high2 = light.clone();
    apply_adjustments(
        &mut high2,
        &ImageAdjustments {
            contrast: 50.0,
            ..Default::default()
        },
    );
    assert!(high2.pixel(0, 0).unwrap()[0] > 160);
    // Negative contrast collapses towards mid-gray.
    let mut flat = sample_image(8, 8);
    apply_adjustments(
        &mut flat,
        &ImageAdjustments {
            contrast: -100.0,
            ..Default::default()
        },
    );
    for px in flat.rgba.chunks_exact(4) {
        assert_eq!(px[0], 128);
        assert_eq!(px[1], 128);
        assert_eq!(px[2], 128);
    }
}

#[test]
fn invert_flips_all_channels_and_keeps_alpha() {
    let before = colorful_image();
    let mut img = before.clone();
    apply_adjustments(
        &mut img,
        &ImageAdjustments {
            invert: true,
            ..Default::default()
        },
    );
    for (a, b) in before.rgba.chunks_exact(4).zip(img.rgba.chunks_exact(4)) {
        assert_eq!(b[0], 255 - a[0]);
        assert_eq!(b[1], 255 - a[1]);
        assert_eq!(b[2], 255 - a[2]);
        assert_eq!(b[3], a[3]);
    }
}

#[test]
fn grayscale_makes_rgb_equal_and_preserves_alpha() {
    let before = colorful_image();
    let mut img = before.clone();
    apply_adjustments(
        &mut img,
        &ImageAdjustments {
            grayscale: true,
            ..Default::default()
        },
    );
    for (a, b) in before.rgba.chunks_exact(4).zip(img.rgba.chunks_exact(4)) {
        assert_eq!(b[0], b[1]);
        assert_eq!(b[1], b[2]);
        assert_eq!(b[3], a[3]);
    }
    // Pure red becomes the BT.601 luma weight (0.299 * 255 ~= 76).
    let red = DecodedImage::filled(1, 1, [255, 0, 0, 255]).unwrap();
    let mut gray = red;
    apply_adjustments(
        &mut gray,
        &ImageAdjustments {
            grayscale: true,
            ..Default::default()
        },
    );
    let v = gray.pixel(0, 0).unwrap()[0];
    assert!((75..=77).contains(&v), "v={v}");
    // Saturation 0 is also grayscale.
    let mut sat0 = colorful_image();
    apply_adjustments(
        &mut sat0,
        &ImageAdjustments {
            saturation: 0.0,
            ..Default::default()
        },
    );
    for px in sat0.rgba.chunks_exact(4) {
        assert_eq!(px[0], px[1]);
        assert_eq!(px[1], px[2]);
    }
}

#[test]
fn saturation_and_hue_are_bounded_and_hue_rotates() {
    let before = colorful_image();
    assert_eq!(before.rgba.len() % 4, 0);
    // Boosting saturation keeps values clamped and produces valid output.
    let mut boosted = before.clone();
    apply_adjustments(
        &mut boosted,
        &ImageAdjustments {
            saturation: 200.0,
            ..Default::default()
        },
    );
    assert_eq!(boosted.rgba.len(), before.rgba.len());
    // Pure red rotated 120 degrees should become predominantly green-ish.
    let red = DecodedImage::filled(1, 1, [255, 0, 0, 255]).unwrap();
    let mut rotated = red.clone();
    apply_adjustments(
        &mut rotated,
        &ImageAdjustments {
            hue_deg: 120.0,
            ..Default::default()
        },
    );
    let px = rotated.pixel(0, 0).unwrap();
    assert!(px[1] > px[0], "expected green > red, got {px:?}");
    // Red -> 180 degrees is cyan-ish (green and blue > red).
    let mut shifted = red;
    apply_adjustments(
        &mut shifted,
        &ImageAdjustments {
            hue_deg: 180.0,
            ..Default::default()
        },
    );
    let px = shifted.pixel(0, 0).unwrap();
    assert!(px[1] > px[0] && px[2] > px[0], "got {px:?}");
}

#[test]
fn gamma_brightens_or_darkens_midtones() {
    let mid = DecodedImage::filled(1, 1, [100, 100, 100, 255]).unwrap();
    let mut bright = mid.clone();
    apply_adjustments(
        &mut bright,
        &ImageAdjustments {
            gamma: 2.0,
            ..Default::default()
        },
    );
    assert!(bright.pixel(0, 0).unwrap()[0] > 100);
    let mut dark = mid;
    apply_adjustments(
        &mut dark,
        &ImageAdjustments {
            gamma: 0.5,
            ..Default::default()
        },
    );
    assert!(dark.pixel(0, 0).unwrap()[0] < 100);
}

#[test]
fn temperature_warms_and_cool_balances() {
    let gray = DecodedImage::filled(1, 1, [128, 128, 128, 255]).unwrap();
    let mut warm = gray.clone();
    apply_adjustments(
        &mut warm,
        &ImageAdjustments {
            temperature: 60.0,
            ..Default::default()
        },
    );
    let px = warm.pixel(0, 0).unwrap();
    assert!(px[0] > px[2], "warm px={px:?}");
    let mut cool = gray.clone();
    apply_adjustments(
        &mut cool,
        &ImageAdjustments {
            temperature: -60.0,
            ..Default::default()
        },
    );
    let px = cool.pixel(0, 0).unwrap();
    assert!(px[2] > px[0], "cool px={px:?}");
    let mut magenta = gray;
    apply_adjustments(
        &mut magenta,
        &ImageAdjustments {
            tint: 60.0,
            ..Default::default()
        },
    );
    let px = magenta.pixel(0, 0).unwrap();
    assert!(px[0] > px[1] && px[2] > px[1], "magenta px={px:?}");
}

#[test]
fn sharpness_increases_focus_score_and_leaves_flat_images_flat() {
    // Build an image with a blurred edge.
    let (w, h) = (24u32, 24u32);
    let mut rgba = Vec::new();
    for _y in 0..h {
        for x in 0..w {
            let v = if x < 12 { 40u8 } else { 200u8 };
            // Soften the edge in the middle column.
            let v = if x == 11 || x == 12 { (v as u16 + 120) as u8 / 2 } else { v };
            rgba.extend_from_slice(&[v, v, v, 255]);
        }
    }
    let base = DecodedImage::new(w, h, rgba).unwrap();
    let mut sharpened = base.clone();
    apply_adjustments(
        &mut sharpened,
        &ImageAdjustments {
            sharpness: 80.0,
            ..Default::default()
        },
    );
    assert_eq!(sharpened.rgba.len(), base.rgba.len());
    assert!(
        focus_score(&sharpened) > focus_score(&base),
        "sharpened {} vs base {}",
        focus_score(&sharpened),
        focus_score(&base)
    );

    // Flat images have nothing to sharpen.
    let flat = DecodedImage::filled(8, 8, [90, 90, 90, 255]).unwrap();
    let mut flat_sharp = flat.clone();
    apply_adjustments(
        &mut flat_sharp,
        &ImageAdjustments {
            sharpness: 100.0,
            ..Default::default()
        },
    );
    assert_eq!(flat_sharp, flat);
}

#[test]
fn out_of_range_and_non_finite_adjustments_are_clamped() {
    let mut img = DecodedImage::filled(2, 2, [100, 100, 100, 255]).unwrap();
    let extreme = ImageAdjustments {
        brightness: 1e9,
        contrast: f32::NAN,
        saturation: 500.0,
        hue_deg: 720.0,
        gamma: -5.0,
        temperature: -1e9,
        tint: f32::INFINITY,
        sharpness: 1000.0,
        invert: false,
        grayscale: false,
    };
    apply_adjustments(&mut img, &extreme);
    assert_eq!(img.rgba.len(), 16);
    // Clamped copy stays inside documented ranges.
    let c = extreme.clamped();
    assert_eq!(c.brightness, 100.0);
    assert_eq!(c.contrast, 0.0);
    assert_eq!(c.saturation, 200.0);
    assert_eq!(c.hue_deg, 180.0);
    assert_eq!(c.gamma, 0.1);
    assert_eq!(c.temperature, -100.0);
    assert_eq!(c.tint, 0.0);
    assert_eq!(c.sharpness, 100.0);
}

#[test]
fn histogram_counts_match_pixels() {
    let img = colorful_image();
    let hist = histogram(&img);
    assert_eq!(hist.pixel_count, 8);
    assert_eq!(hist.total(), 8);
    assert_eq!(hist.r.iter().sum::<u32>(), 8);
    assert_eq!(hist.g.iter().sum::<u32>(), 8);
    assert_eq!(hist.b.iter().sum::<u32>(), 8);
    assert_eq!(hist.luma.iter().sum::<u32>(), 8);
    // Red channel bins: 200, 40, 40, 128, 250, 5, 180, 30.
    assert_eq!(hist.r[40], 2);
    assert_eq!(hist.r[200], 1);
    assert_eq!(hist.r[5], 1);
    let expected_mean = (200.0 + 40.0 + 40.0 + 128.0 + 250.0 + 5.0 + 180.0 + 30.0) / 8.0;
    assert!((hist.r.iter().enumerate().map(|(i, &c)| i as f32 * c as f32).sum::<f32>() / 8.0 - expected_mean).abs() < 1e-3);

    // Luma of pure white is 255 and pure black is 0.
    let white = DecodedImage::filled(2, 2, [255, 255, 255, 255]).unwrap();
    let hw = histogram(&white);
    assert_eq!(hw.luma[255], 4);
    assert_eq!(hw.mean_luma, 255.0);
    let black = DecodedImage::filled(2, 2, [0, 0, 0, 255]).unwrap();
    let hb = histogram(&black);
    assert_eq!(hb.luma[0], 4);
    assert_eq!(hb.mean_luma, 0.0);
    assert_eq!(hb.luma_percentile(0.5), 0);
}

#[test]
fn focus_score_orders_sharp_blurry_flat() {
    let (w, h) = (32u32, 32u32);
    let mut sharp = Vec::new();
    let mut blurry = Vec::new();
    for y in 0..h {
        for x in 0..w {
            let v = if (x / 4 + y / 4) % 2 == 0 { 230u8 } else { 20u8 };
            sharp.extend_from_slice(&[v, v, v, 255]);
            // Smooth gradient version: lower gradient energy.
            let g = ((x * 7 + y * 5) % 256) as u8;
            let g = if x % 2 == 0 { g } else { g.min(128) };
            blurry.extend_from_slice(&[g, g, g, 255]);
        }
    }
    let sharp = DecodedImage::new(w, h, sharp).unwrap();
    let blurry = DecodedImage::new(w, h, blurry).unwrap();
    let flat = DecodedImage::filled(w, h, [128, 128, 128, 255]).unwrap();

    let s = focus_score(&sharp);
    let b = focus_score(&blurry);
    let f = focus_score(&flat);
    assert!(s > b, "sharp {s} should exceed blurry {b}");
    assert!(b > f, "blurry {b} should exceed flat {f}");
    assert_eq!(f, 0.0);
    assert!(s.is_finite() && s > 0.0);

    // Too-small images score zero rather than panicking.
    let tiny = DecodedImage::filled(2, 2, [0, 0, 0, 255]).unwrap();
    assert_eq!(focus_score(&tiny), 0.0);
}

#[test]
fn white_balance_gains_for_reddish_roi_reduce_red() {
    // Uniform reddish cast over the whole image.
    let img = DecodedImage::filled(4, 4, [200, 100, 100, 255]).unwrap();
    let gains = white_balance_gains_from_roi(&img, NormalizedRect::full(), None);
    assert!(gains[0] < 1.0, "gains={gains:?}");
    assert!(gains[1] > 1.0, "gains={gains:?}");
    assert!(gains[2] > 1.0, "gains={gains:?}");
    // Gray-world: mean R*gr == mean G*gg == mean B*gb.
    let r = 200.0 * gains[0];
    let g = 100.0 * gains[1];
    let b = 100.0 * gains[2];
    assert!((r - g).abs() < 1e-3 && (g - b).abs() < 1e-3, "{r} {g} {b}");

    // Applying the gains neutralises the cast.
    let mut balanced = img.clone();
    apply_rgb_gains(&mut balanced, gains);
    let px = balanced.pixel(0, 0).unwrap();
    assert!(px[0].abs_diff(px[1]) <= 1 && px[1].abs_diff(px[2]) <= 1, "{px:?}");

    // Neutral gray image needs no change.
    let gray = DecodedImage::filled(4, 4, [120, 120, 120, 255]).unwrap();
    let gains = white_balance_gains_from_roi(&gray, NormalizedRect::full(), None);
    for g in gains {
        assert!((g - 1.0).abs() < 1e-4, "gains={gains:?}");
    }
}

#[test]
fn white_balance_roi_and_target_handling() {
    // Left half reddish, right half neutral; ROI selects the right half.
    let mut rgba = Vec::new();
    for _y in 0..4 {
        for x in 0..4 {
            if x < 2 {
                rgba.extend_from_slice(&[220, 80, 80, 255]);
            } else {
                rgba.extend_from_slice(&[100, 100, 100, 255]);
            }
        }
    }
    let img = DecodedImage::new(4, 4, rgba).unwrap();
    let gains = white_balance_gains_from_roi(
        &img,
        NormalizedRect::new(0.5, 0.0, 0.5, 1.0),
        None,
    );
    for g in gains {
        assert!((g - 1.0).abs() < 1e-4, "gains={gains:?}");
    }

    // Custom target ratio: ask for twice as much red as green/blue.
    let target = Some([2.0, 1.0, 1.0]);
    let gains = white_balance_gains_from_roi(
        &img,
        NormalizedRect::new(0.5, 0.0, 0.5, 1.0),
        target,
    );
    assert!(gains[0] > gains[1], "gains={gains:?}");
    assert!((gains[0] / gains[1] - 2.0).abs() < 1e-3, "gains={gains:?}");

    // Empty / out-of-bounds ROI falls back to unity.
    let gains = white_balance_gains_from_roi(
        &img,
        NormalizedRect::new(1.5, 1.5, 0.5, 0.5),
        None,
    );
    assert_eq!(gains, [1.0, 1.0, 1.0]);
    // Black ROI also falls back to unity.
    let black = DecodedImage::filled(2, 2, [0, 0, 0, 255]).unwrap();
    assert_eq!(
        white_balance_gains_from_roi(&black, NormalizedRect::full(), None),
        [1.0, 1.0, 1.0]
    );
    // Pixel conversion helper.
    let r = NormalizedRect::from_pixels(2.0, 1.0, 2.0, 2.0, 4, 4);
    assert_eq!(r, NormalizedRect::new(0.5, 0.25, 0.5, 0.5));
    assert_eq!(r.pixel_bounds(4, 4), (2, 1, 4, 3));
    let array: [f32; 4] = r.into();
    assert_eq!(array, [0.5, 0.25, 0.5, 0.5]);
}
