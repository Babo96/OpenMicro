//! Colour helpers: sRGB -> CIELAB (D65) and a small separable blur.
//!
//! All colour comparisons in the detector happen in CIELAB, where Euclidean
//! distance approximates perceptual difference and the `L*` channel carries
//! luma. Working in Lab makes the local trace/background model work equally
//! for brighter and darker traces and for traces that differ mostly in hue.

/// CIELAB colour (D65 white point). `L*` in `0..=100`, `a*`/`b*` roughly
/// `-128..=128`.
pub type Lab = [f32; 3];

use std::sync::OnceLock;

/// Lookup tables that keep the per-pixel sRGB -> Lab conversion cheap: a
/// 256-entry sRGB -> linear table and a finely sampled `cbrt`-based Lab
/// transfer function (`lab_f`) with linear interpolation. Together these
/// replace six `powf` calls per pixel with table lookups; the error is far
/// below one 8-bit level.
struct Tables {
    linear: [f32; 256],
    f: Vec<f32>,
    /// Table index per unit of `t` (table covers `0..=F_MAX`).
    scale: f32,
}

const F_MAX: f32 = 1.25;
const F_STEPS: usize = 8192;

fn tables() -> &'static Tables {
    static TABLES: OnceLock<Tables> = OnceLock::new();
    TABLES.get_or_init(|| {
        let mut linear = [0.0f32; 256];
        for (i, slot) in linear.iter_mut().enumerate() {
            let v = i as f32 / 255.0;
            *slot = if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            };
        }
        let mut f = Vec::with_capacity(F_STEPS + 1);
        for i in 0..=F_STEPS {
            let t = F_MAX * i as f32 / F_STEPS as f32;
            f.push(lab_f_exact(t));
        }
        Tables {
            linear,
            f,
            scale: F_STEPS as f32 / F_MAX,
        }
    })
}

#[inline]
fn lab_f_exact(t: f32) -> f32 {
    // CIE standard: threshold (6/29)^3, linear segment below it.
    const DELTA: f32 = 6.0 / 29.0;
    if t > DELTA * DELTA * DELTA {
        t.cbrt()
    } else {
        t / (3.0 * DELTA * DELTA) + 4.0 / 29.0
    }
}

#[inline]
fn lab_f(t: f32, t_: &Tables) -> f32 {
    let x = t * t_.scale;
    if x >= F_STEPS as f32 {
        return lab_f_exact(t);
    }
    let i = x as usize;
    let frac = x - i as f32;
    let a = t_.f[i];
    a + frac * (t_.f[i + 1] - a)
}

/// Convert sRGB components given in `0..=255` (fractional values allowed) to
/// CIELAB (D65).
#[inline]
pub fn srgb_to_lab(r: f32, g: f32, b: f32) -> Lab {
    let t = tables();
    let idx = |v: f32| (v.round().clamp(0.0, 255.0)) as usize;
    let rl = t.linear[idx(r)];
    let gl = t.linear[idx(g)];
    let bl = t.linear[idx(b)];
    // sRGB -> XYZ (D65), normalised by the D65 reference white.
    let x = (0.412_456_4 * rl + 0.357_576_1 * gl + 0.180_437_5 * bl) / 0.950_47;
    let y = 0.212_672_9 * rl + 0.715_152_2 * gl + 0.072_175_0 * bl;
    let z = (0.019_333_9 * rl + 0.119_192 * gl + 0.950_304_1 * bl) / 1.088_83;
    let fx = lab_f(x, t);
    let fy = lab_f(y, t);
    let fz = lab_f(z, t);
    [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
}

/// Separable 5-tap binomial blur (`[1,4,6,4,1]/16`, approximates a Gaussian
/// with sigma ~1.1 px) on an RGB f32 image with clamped edges. Suppresses
/// sensor noise before the colour model is built.
pub fn blur_rgb(src: &[[f32; 3]], w: usize, h: usize) -> Vec<[f32; 3]> {
    const K: [f32; 5] = [1.0 / 16.0, 4.0 / 16.0, 6.0 / 16.0, 4.0 / 16.0, 1.0 / 16.0];
    let mut tmp = vec![[0.0f32; 3]; w * h];
    for y in 0..h {
        for x in 0..w {
            let mut acc = [0.0f32; 3];
            for (k, &wt) in K.iter().enumerate() {
                let xx = (x as isize + k as isize - 2).clamp(0, w as isize - 1) as usize;
                let p = src[y * w + xx];
                acc[0] += p[0] * wt;
                acc[1] += p[1] * wt;
                acc[2] += p[2] * wt;
            }
            tmp[y * w + x] = acc;
        }
    }
    let mut out = vec![[0.0f32; 3]; w * h];
    for y in 0..h {
        for x in 0..w {
            let mut acc = [0.0f32; 3];
            for (k, &wt) in K.iter().enumerate() {
                let yy = (y as isize + k as isize - 2).clamp(0, h as isize - 1) as usize;
                let p = tmp[yy * w + x];
                acc[0] += p[0] * wt;
                acc[1] += p[1] * wt;
                acc[2] += p[2] * wt;
            }
            out[y * w + x] = acc;
        }
    }
    out
}

/// Median of a Lab sample, per channel. Deterministic (`total_cmp`).
pub fn median_lab(samples: &[Lab]) -> Lab {
    let mut vals: Vec<f32> = Vec::with_capacity(samples.len());
    let mut out = [0.0f32; 3];
    for c in 0..3 {
        vals.clear();
        vals.extend(samples.iter().map(|p| p[c]));
        vals.sort_by(|a, b| a.total_cmp(b));
        let n = vals.len();
        out[c] = if n % 2 == 1 {
            vals[n / 2]
        } else {
            0.5 * (vals[n / 2 - 1] + vals[n / 2])
        };
    }
    out
}

/// Median of a slice of scalars. Deterministic (`total_cmp`).
pub fn median_scalar(vals: &mut [f32]) -> f32 {
    if vals.is_empty() {
        return 0.0;
    }
    vals.sort_by(|a, b| a.total_cmp(b));
    let n = vals.len();
    if n % 2 == 1 {
        vals[n / 2]
    } else {
        0.5 * (vals[n / 2 - 1] + vals[n / 2])
    }
}
