//! FFT phase-correlation fallback for pure-translation alignment.

use std::f32::consts::PI;

use rustfft::num_complex::Complex32;
use rustfft::{Fft, FftPlanner};

use crate::prep::GrayWork;

/// Result of a phase correlation between a reference image `a` and a new image `b`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PhaseResult {
    /// Translation of `b` relative to `a`: content at `b(x, y)` corresponds to
    /// `a(x - shift_x, y - shift_y)` (working pixels).
    pub shift: (f64, f64),
    /// Height of the correlation peak divided by the highest secondary peak
    /// outside a 4 px radius.
    pub peak_ratio: f32,
    /// Zero-mean normalised cross-correlation of the overlapping region after
    /// applying the estimated shift.
    pub ncc: f32,
}

fn fft2d(buf: &mut [Complex32], n: usize, m: usize, plan_n: &dyn Fft<f32>, plan_m: &dyn Fft<f32>) {
    for y in 0..m {
        plan_n.process(&mut buf[y * n..(y + 1) * n]);
    }
    let mut col = vec![Complex32::new(0.0, 0.0); m];
    for x in 0..n {
        for (y, c) in col.iter_mut().enumerate() {
            *c = buf[y * n + x];
        }
        plan_m.process(&mut col);
        for (y, c) in col.iter().enumerate() {
            buf[y * n + x] = *c;
        }
    }
}

fn hann(len: usize) -> Vec<f32> {
    if len <= 1 {
        return vec![1.0; len];
    }
    (0..len)
        .map(|i| 0.5 - 0.5 * (2.0 * PI * i as f32 / (len - 1) as f32).cos())
        .collect()
}

/// Phase correlation of two zero-mean working images. Returns `None` for
/// degenerate inputs.
pub(crate) fn phase_correlation(a: &GrayWork, b: &GrayWork) -> Option<PhaseResult> {
    let n = a.w.max(b.w).next_power_of_two();
    let m = a.h.max(b.h).next_power_of_two();
    if n < 8 || m < 8 {
        return None;
    }
    let mut planner = FftPlanner::<f32>::new();
    let fwd_n = planner.plan_fft_forward(n);
    let fwd_m = planner.plan_fft_forward(m);
    let inv_n = planner.plan_fft_inverse(n);
    let inv_m = planner.plan_fft_inverse(m);

    let fill = |g: &GrayWork| -> Vec<Complex32> {
        let hx = hann(g.w);
        let hy = hann(g.h);
        let mut buf = vec![Complex32::new(0.0, 0.0); n * m];
        for (y, &wy) in hy.iter().enumerate().take(g.h) {
            let src = y * g.w;
            let dst = y * n;
            for (x, &wx) in hx.iter().enumerate().take(g.w) {
                let v = (g.data[src + x] - 0.5) * wx * wy;
                buf[dst + x] = Complex32::new(v, 0.0);
            }
        }
        buf
    };

    let mut fa = fill(a);
    let mut fb = fill(b);
    fft2d(&mut fa, n, m, fwd_n.as_ref(), fwd_m.as_ref());
    fft2d(&mut fb, n, m, fwd_n.as_ref(), fwd_m.as_ref());

    // Cross-power spectrum, normalised to unit magnitude.
    for (x, y) in fa.iter_mut().zip(fb.iter()) {
        let c = *x * y.conj();
        let mag = c.norm();
        *x = if mag > 1e-9 {
            c / mag
        } else {
            Complex32::new(0.0, 0.0)
        };
    }
    // Unnormalised inverse FFT: the constant 1/(n*m) factor does not matter
    // for peak finding or ratios.
    fft2d(&mut fa, n, m, inv_n.as_ref(), inv_m.as_ref());

    // Global maximum (peak of the correlation surface).
    let mut px = 0usize;
    let mut py = 0usize;
    let mut peak_v = f32::NEG_INFINITY;
    for y in 0..m {
        for x in 0..n {
            let v = fa[y * n + x].re;
            if v > peak_v {
                peak_v = v;
                px = x;
                py = y;
            }
        }
    }
    if !peak_v.is_finite() || peak_v <= 0.0 {
        return None;
    }

    let at = |x: i64, y: i64| -> f32 {
        let xx = x.rem_euclid(n as i64) as usize;
        let yy = y.rem_euclid(m as i64) as usize;
        fa[yy * n + xx].re
    };
    let subpix = |l: f32, c: f32, r: f32| -> f64 {
        let d = l - 2.0 * c + r;
        if d.abs() < 1e-12 {
            0.0
        } else {
            (0.5 * (l - r) / d).clamp(-0.5, 0.5) as f64
        }
    };
    let sub_x = subpix(
        at(px as i64 - 1, py as i64),
        at(px as i64, py as i64),
        at(px as i64 + 1, py as i64),
    );
    let sub_y = subpix(
        at(px as i64, py as i64 - 1),
        at(px as i64, py as i64),
        at(px as i64, py as i64 + 1),
    );

    // Highest secondary peak outside a 4 px radius.
    let mut second = 0f32;
    for y in 0..m {
        let mut dy = y as i64 - py as i64;
        if dy > m as i64 / 2 {
            dy -= m as i64;
        } else if dy < -(m as i64 / 2) {
            dy += m as i64;
        }
        for x in 0..n {
            let mut dx = x as i64 - px as i64;
            if dx > n as i64 / 2 {
                dx -= n as i64;
            } else if dx < -(n as i64 / 2) {
                dx += n as i64;
            }
            if dx * dx + dy * dy <= 16 {
                continue;
            }
            let v = fa[y * n + x].re;
            if v > second {
                second = v;
            }
        }
    }
    let peak_ratio = peak_v / second.max(1e-12);

    // Peak index n_frac corresponds to -d, where d is the shift of b
    // relative to a (b(x) ~= a(x - d)).
    let mut nsx = px as f64 + sub_x;
    if nsx > n as f64 / 2.0 {
        nsx -= n as f64;
    }
    let mut nsy = py as f64 + sub_y;
    if nsy > m as f64 / 2.0 {
        nsy -= m as f64;
    }
    let shift = (-nsx, -nsy);

    // Normalised cross-correlation over the overlap after the shift:
    // a(x, y) ~= b(x + shift_x, y + shift_y).
    let (dx, dy) = shift;
    let x_lo = [0.0f64, -dx]
        .into_iter()
        .fold(f64::NEG_INFINITY, f64::max)
        .ceil() as i64;
    let x_hi = (a.w as f64 - 1.0).min(b.w as f64 - 1.0 - dx).floor() as i64;
    let y_lo = [0.0f64, -dy]
        .into_iter()
        .fold(f64::NEG_INFINITY, f64::max)
        .ceil() as i64;
    let y_hi = (a.h as f64 - 1.0).min(b.h as f64 - 1.0 - dy).floor() as i64;
    if x_hi < x_lo || y_hi < y_lo {
        return Some(PhaseResult {
            shift,
            peak_ratio,
            ncc: 0.0,
        });
    }
    // Keep the verification cheap on large images: sample at most ~150k points.
    let span_x = (x_hi - x_lo + 1) as usize;
    let span_y = (y_hi - y_lo + 1) as usize;
    let step = ((span_x * span_y) / 150_000).max(1);
    let step_x = (step as f64).sqrt().max(1.0) as i64;
    let step_y = step_x;

    let (mut sa, mut sb, mut saa, mut sbb, mut sab, mut cnt) = (0f64, 0f64, 0f64, 0f64, 0f64, 0u64);
    let mut y = y_lo;
    while y <= y_hi {
        let mut x = x_lo;
        let ay = y as usize * a.w;
        while x <= x_hi {
            let va = a.data[ay + x as usize] as f64;
            let vb = b.sample(x as f64 + dx, y as f64 + dy) as f64;
            sa += va;
            sb += vb;
            saa += va * va;
            sbb += vb * vb;
            sab += va * vb;
            cnt += 1;
            x += step_x;
        }
        y += step_y;
    }
    let n_f = cnt as f64;
    let (ncc, _) = if cnt >= 16 {
        let cov = n_f * sab - sa * sb;
        let va = n_f * saa - sa * sa;
        let vb = n_f * sbb - sb * sb;
        let den = (va.max(0.0) * vb.max(0.0)).sqrt();
        (if den > 1e-12 { cov / den } else { 0.0 }, ())
    } else {
        (0.0, ())
    };

    Some(PhaseResult {
        shift,
        peak_ratio,
        ncc: ncc as f32,
    })
}
