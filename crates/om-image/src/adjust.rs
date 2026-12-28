//! Deterministic, non-destructive image adjustments.
//!
//! [`apply_adjustments`] is the CPU reference implementation of the preview
//! shader pipeline. It runs in three passes and is fully deterministic:
//!
//! 1. **Tone & white balance** — one 256-entry lookup table per channel built
//!    from the scalar parameters. For an 8-bit input value `v` and channel
//!    gain `g` (see below):
//!
//!    ```text
//!    x = (v / 255) * g                       // white-balance gain
//!    x = (x - 0.5) * (1 + contrast/100) + 0.5 // contrast around mid-gray
//!    x = x + (brightness/100) * 0.5           // brightness offset (+-128/255)
//!    x = clamp(x, 0, 1)
//!    x = x ^ (1 / gamma)                      // gamma > 1 lifts mid-tones
//!    x = 1 - x  if invert
//!    out = round(x * 255)
//!    ```
//!
//!    White balance gains are derived from `temperature` (`t = temp/100`) and
//!    `tint` (`k = tint/100`):
//!    `gR = 1 + 0.25 t + 0.10 k`, `gG = 1 - 0.10 k`, `gB = 1 - 0.25 t + 0.10 k`.
//!    Positive temperature warms the image (more red, less blue); positive
//!    tint shifts towards magenta (more red/blue, less green).
//!
//! 2. **Saturation & hue** — a YIQ colour-matrix pass. With
//!    `Y = 0.299R + 0.587G + 0.114B`,
//!    `I = 0.596R - 0.274G - 0.322B`, `Q = 0.211R - 0.523G + 0.312B`,
//!    and `s = saturation/100`, `theta = hue_deg.to_radians()`:
//!
//!    ```text
//!    I' = (I cos(theta) - Q sin(theta)) * s
//!    Q' = (I sin(theta) + Q cos(theta)) * s
//!    R' = Y + 0.956 I' + 0.621 Q'
//!    G' = Y - 0.272 I' - 0.647 Q'
//!    B' = Y - 1.106 I' + 1.703 Q'
//!    ```
//!
//!    `grayscale` (or `saturation == 0`) replaces RGB with the luma `Y`.
//!    When saturation is 100 and hue is 0 (and not grayscale) this pass is
//!    skipped completely, so the output stays byte-identical.
//!
//! 3. **Sharpness** — optional unsharp mask on luma, applied only when
//!    `sharpness > 0`. A 3x3 binomial blur (`[1 2 1; 2 4 2; 1 2 1] / 16`) of
//!    the luma plane is computed, `detail = luma - blur`, and
//!    `detail * (1.5 * sharpness/100)` is added to each RGB channel of the
//!    interior pixels (border pixels are unchanged).
//!
//! All outputs are rounded and clamped to `0..=255`. Alpha is never modified.
//! With the neutral (`Default`) adjustments the function returns immediately:
//! identity is an exact no-op.

use serde::{Deserialize, Serialize};

use crate::analysis::luma_plane;
use crate::decode::{clamp_u8, DecodedImage};

/// All software image adjustments. Neutral values are the `Default`:
/// brightness 0, contrast 0, saturation 100, hue 0, gamma 1, temperature 0,
/// tint 0, sharpness 0, invert false, grayscale false.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ImageAdjustments {
    /// Brightness offset, `-100..=100` (0 = neutral).
    pub brightness: f32,
    /// Contrast around mid-gray, `-100..=100` (0 = neutral).
    pub contrast: f32,
    /// Saturation percentage, `0..=200` (100 = neutral, 0 = grayscale).
    pub saturation: f32,
    /// Hue rotation in degrees, `-180..=180` (0 = neutral).
    pub hue_deg: f32,
    /// Gamma, `0.1..=3.0` (1.0 = neutral; > 1 brightens mid-tones).
    pub gamma: f32,
    /// Colour temperature shift, `-100..=100` (positive = warmer, 0 = neutral).
    pub temperature: f32,
    /// Tint shift, `-100..=100` (positive = magenta, negative = green, 0 = neutral).
    pub tint: f32,
    /// Unsharp-mask amount, `0..=100` (0 = off).
    pub sharpness: f32,
    /// Invert tones (negative).
    pub invert: bool,
    /// Force grayscale output.
    pub grayscale: bool,
}

impl Default for ImageAdjustments {
    fn default() -> Self {
        Self {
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
        }
    }
}

impl ImageAdjustments {
    /// True when every parameter is at its neutral value (exact comparison).
    pub fn is_identity(&self) -> bool {
        self.brightness == 0.0
            && self.contrast == 0.0
            && self.saturation == 100.0
            && self.hue_deg == 0.0
            && self.gamma == 1.0
            && self.temperature == 0.0
            && self.tint == 0.0
            && self.sharpness == 0.0
            && !self.invert
            && !self.grayscale
    }

    /// Return a copy with every parameter clamped to its documented range and
    /// non-finite values replaced by the neutral default.
    pub fn clamped(&self) -> Self {
        fn c(v: f32, min: f32, max: f32, default: f32) -> f32 {
            if v.is_finite() {
                v.clamp(min, max)
            } else {
                default
            }
        }
        Self {
            brightness: c(self.brightness, -100.0, 100.0, 0.0),
            contrast: c(self.contrast, -100.0, 100.0, 0.0),
            saturation: c(self.saturation, 0.0, 200.0, 100.0),
            hue_deg: c(self.hue_deg, -180.0, 180.0, 0.0),
            gamma: c(self.gamma, 0.1, 3.0, 1.0),
            temperature: c(self.temperature, -100.0, 100.0, 0.0),
            tint: c(self.tint, -100.0, 100.0, 0.0),
            sharpness: c(self.sharpness, 0.0, 100.0, 0.0),
            invert: self.invert,
            grayscale: self.grayscale,
        }
    }
}

/// Apply `adj` to `img` in place. See the module documentation for formulas.
///
/// Neutral adjustments are an exact no-op.
pub fn apply_adjustments(img: &mut DecodedImage, adj: &ImageAdjustments) {
    let a = adj.clamped();
    if a.is_identity() {
        return;
    }

    // --- Pass 1: per-channel tone LUT (brightness/contrast/gamma/invert/temp/tint).
    let tone_identity = a.brightness == 0.0
        && a.contrast == 0.0
        && a.gamma == 1.0
        && a.temperature == 0.0
        && a.tint == 0.0
        && !a.invert;
    if !tone_identity {
        let lut = build_tone_lut(&a);
        for px in img.rgba.chunks_exact_mut(4) {
            px[0] = lut[0][px[0] as usize];
            px[1] = lut[1][px[1] as usize];
            px[2] = lut[2][px[2] as usize];
        }
    }

    // --- Pass 2: saturation / hue rotation (YIQ) and optional grayscale.
    let color_identity = a.saturation == 100.0 && a.hue_deg == 0.0 && !a.grayscale;
    if !color_identity {
        apply_color_matrix(img, &a);
    }

    // --- Pass 3: optional unsharp mask on luma.
    if a.sharpness > 0.0 {
        apply_unsharp(img, a.sharpness);
    }
}

fn build_tone_lut(a: &ImageAdjustments) -> [[u8; 256]; 3] {
    let t = a.temperature / 100.0;
    let k = a.tint / 100.0;
    let gains = [
        1.0 + 0.25 * t + 0.10 * k,
        1.0 - 0.10 * k,
        1.0 - 0.25 * t + 0.10 * k,
    ];
    let brightness = a.brightness / 100.0;
    let contrast_factor = 1.0 + a.contrast / 100.0;
    let inv_gamma = 1.0 / a.gamma;

    let mut lut = [[0u8; 256]; 3];
    for (c, channel_lut) in lut.iter_mut().enumerate() {
        let gain = gains[c];
        for (v, slot) in channel_lut.iter_mut().enumerate() {
            let mut x = (v as f32 / 255.0) * gain;
            x = (x - 0.5) * contrast_factor + 0.5;
            x += brightness * 0.5;
            x = x.clamp(0.0, 1.0);
            if a.gamma != 1.0 {
                x = x.powf(inv_gamma);
            }
            if a.invert {
                x = 1.0 - x;
            }
            *slot = clamp_u8(x * 255.0);
        }
    }
    lut
}

fn apply_color_matrix(img: &mut DecodedImage, a: &ImageAdjustments) {
    let s = a.saturation / 100.0;
    let theta = a.hue_deg.to_radians();
    let (sin_t, cos_t) = theta.sin_cos();
    let gray = a.grayscale;

    for px in img.rgba.chunks_exact_mut(4) {
        let r = f32::from(px[0]);
        let g = f32::from(px[1]);
        let b = f32::from(px[2]);
        let y = 0.299 * r + 0.587 * g + 0.114 * b;
        if gray {
            let l = clamp_u8(y);
            px[0] = l;
            px[1] = l;
            px[2] = l;
            continue;
        }
        let i = 0.596 * r - 0.274 * g - 0.322 * b;
        let q = 0.211 * r - 0.523 * g + 0.312 * b;
        let i2 = (i * cos_t - q * sin_t) * s;
        let q2 = (i * sin_t + q * cos_t) * s;
        let rr = y + 0.956 * i2 + 0.621 * q2;
        let gg = y - 0.272 * i2 - 0.647 * q2;
        let bb = y - 1.106 * i2 + 1.703 * q2;
        px[0] = clamp_u8(rr);
        px[1] = clamp_u8(gg);
        px[2] = clamp_u8(bb);
    }
}

fn apply_unsharp(img: &mut DecodedImage, sharpness: f32) {
    let w = img.width as usize;
    let h = img.height as usize;
    if w < 3 || h < 3 {
        return;
    }
    let luma = luma_plane(img);
    let amount = (sharpness / 100.0) * 1.5;
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let i = y * w + x;
            let blur = (luma[i - w - 1]
                + 2.0 * luma[i - w]
                + luma[i - w + 1]
                + 2.0 * luma[i - 1]
                + 4.0 * luma[i]
                + 2.0 * luma[i + 1]
                + luma[i + w - 1]
                + 2.0 * luma[i + w]
                + luma[i + w + 1])
                / 16.0;
            let detail = luma[i] - blur;
            if detail == 0.0 {
                continue;
            }
            let delta = detail * amount;
            let p = i * 4;
            for c in 0..3 {
                img.rgba[p + c] = clamp_u8(f32::from(img.rgba[p + c]) + delta);
            }
        }
    }
}

/// Apply white-balance gains in place (`channel * gain`, clamped).
///
/// This is a convenience helper for gains returned by
/// [`crate::white_balance_gains_from_roi`]; it leaves alpha untouched.
pub fn apply_rgb_gains(img: &mut DecodedImage, gains: [f32; 3]) {
    if gains == [1.0; 3] {
        return;
    }
    for px in img.rgba.chunks_exact_mut(4) {
        px[0] = clamp_u8(f32::from(px[0]) * gains[0]);
        px[1] = clamp_u8(f32::from(px[1]) * gains[1]);
        px[2] = clamp_u8(f32::from(px[2]) * gains[2]);
    }
}
