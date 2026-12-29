//! Deterministic synthetic PCB still-image renderer for the om-trace tests.
//!
//! Green solder-mask background with optional smooth lighting gradient and
//! per-pixel noise, and traces drawn as round-capped/round-joined thick
//! polylines (plus optional rectangular pads) in a trace colour, anti-aliased
//! by supersampling.

#![allow(dead_code)]

pub const BG: [u8; 3] = [42, 108, 64];
pub const TRACE: [u8; 3] = [86, 160, 96];

/// Supersampling grid per axis (kept small for large images).
fn supersample(w: u32, h: u32) -> u32 {
    if w * h > 600_000 {
        2
    } else {
        3
    }
}

fn hash_u32(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^= x >> 16;
    x
}

/// Squared distance from point `(px, py)` to segment `a..b`.
pub fn dist2_point_segment(px: f32, py: f32, a: [f32; 2], b: [f32; 2]) -> f32 {
    let abx = b[0] - a[0];
    let aby = b[1] - a[1];
    let len2 = abx * abx + aby * aby;
    let t = if len2 < 1e-12 {
        0.0
    } else {
        (((px - a[0]) * abx + (py - a[1]) * aby) / len2).clamp(0.0, 1.0)
    };
    let qx = a[0] + abx * t;
    let qy = a[1] + aby * t;
    let dx = px - qx;
    let dy = py - qy;
    dx * dx + dy * dy
}

/// Distance from `p` to the nearest point of the polyline `pts`.
pub fn dist_to_polyline(p: [f32; 2], pts: &[[f32; 2]]) -> f32 {
    let mut best = f32::INFINITY;
    for w in pts.windows(2) {
        let d2 = dist2_point_segment(p[0], p[1], w[0], w[1]);
        if d2 < best {
            best = d2;
        }
    }
    best.sqrt()
}

pub struct Synth {
    pub w: u32,
    pub h: u32,
    pub bg: [u8; 3],
    pub trace: [u8; 3],
    pub noise: i32,
    pub gradient: f32,
    pub seed: u32,
    lines: Vec<(Vec<[f32; 2]>, f32)>,
    rects: Vec<[f32; 4]>,
}

impl Synth {
    pub fn new(w: u32, h: u32) -> Self {
        Self {
            w,
            h,
            bg: BG,
            trace: TRACE,
            noise: 0,
            gradient: 0.0,
            seed: 0x1234_5678,
            lines: Vec::new(),
            rects: Vec::new(),
        }
    }

    pub fn trace_colour(mut self, c: [u8; 3]) -> Self {
        self.trace = c;
        self
    }

    pub fn noise(mut self, amp: i32) -> Self {
        self.noise = amp;
        self
    }

    /// Relative brightness ramp of `g` across the diagonal (0 = none).
    pub fn gradient(mut self, g: f32) -> Self {
        self.gradient = g;
        self
    }

    pub fn polyline(mut self, pts: &[[f32; 2]], width: f32) -> Self {
        self.lines.push((pts.to_vec(), width));
        self
    }

    /// Axis-aligned rectangular pad `[x0, y0, x1, y1]` in trace colour.
    pub fn pad(mut self, x0: f32, y0: f32, x1: f32, y1: f32) -> Self {
        self.rects.push([x0, y0, x1, y1]);
        self
    }

    fn inside(&self, x: f32, y: f32) -> bool {
        for r in &self.rects {
            if x >= r[0] && x <= r[2] && y >= r[1] && y <= r[3] {
                return true;
            }
        }
        for (pts, width) in &self.lines {
            let hw = width * 0.5;
            let hw2 = hw * hw;
            if pts.len() == 1 {
                let dx = x - pts[0][0];
                let dy = y - pts[0][1];
                if dx * dx + dy * dy <= hw2 {
                    return true;
                }
                continue;
            }
            for w in pts.windows(2) {
                if dist2_point_segment(x, y, w[0], w[1]) <= hw2 {
                    return true;
                }
            }
        }
        false
    }

    /// Render tightly packed RGBA8 (opaque).
    pub fn render(&self) -> Vec<u8> {
        let (w, h) = (self.w, self.h);
        let ss = supersample(w, h);
        let inv = 1.0 / (ss * ss) as f32;
        let mut out = vec![255u8; (w as usize) * (h as usize) * 4];
        for py in 0..h {
            for px in 0..w {
                let mut cov = 0.0f32;
                for sy in 0..ss {
                    for sx in 0..ss {
                        let x = px as f32 + (sx as f32 + 0.5) / ss as f32;
                        let y = py as f32 + (sy as f32 + 0.5) / ss as f32;
                        if self.inside(x, y) {
                            cov += 1.0;
                        }
                    }
                }
                cov *= inv;
                let grad = if self.gradient != 0.0 {
                    let t = (px as f32 + py as f32) / (w as f32 + h as f32);
                    1.0 + self.gradient * (t - 0.5)
                } else {
                    1.0
                };
                let o = ((py * w + px) * 4) as usize;
                for c in 0..3 {
                    let base = self.bg[c] as f32 * grad;
                    let tr = self.trace[c] as f32 * grad;
                    let mut v = base * (1.0 - cov) + tr * cov;
                    if self.noise > 0 {
                        let hsh = hash_u32(
                            px.wrapping_mul(73_856_093)
                                ^ py.wrapping_mul(19_349_663)
                                ^ self.seed
                                ^ ((c as u32) << 24),
                        );
                        let amp = self.noise as u32;
                        let n = (hsh % (2 * amp + 1)) as f32 - amp as f32;
                        v += n;
                    }
                    out[o + c] = v.round().clamp(0.0, 255.0) as u8;
                }
            }
        }
        out
    }
}

/// Check the documented output invariants of a successful detection.
pub fn check_invariants(trace: &om_trace::DetectedTrace, w: u32, h: u32) {
    assert!(trace.points.len() >= 2, "need at least two points");
    for p in &trace.points {
        assert!(p[0].is_finite() && p[1].is_finite(), "finite point");
        assert!(p[0] >= 0.0 && p[0] <= w as f32, "x in bounds: {p:?}");
        assert!(p[1] >= 0.0 && p[1] <= h as f32, "y in bounds: {p:?}");
    }
    for pair in trace.points.windows(2) {
        let dx = pair[1][0] - pair[0][0];
        let dy = pair[1][1] - pair[0][1];
        let d = (dx * dx + dy * dy).sqrt();
        assert!(d > 1e-3, "no consecutive duplicates: {pair:?}");
    }
    let len: f32 = trace
        .points
        .windows(2)
        .map(|p| {
            let dx = p[1][0] - p[0][0];
            let dy = p[1][1] - p[0][1];
            (dx * dx + dy * dy).sqrt()
        })
        .sum();
    assert!(
        (len - trace.length_px).abs() <= 0.05 + 1e-3 * len,
        "length_px {} != sum {}",
        trace.length_px,
        len
    );
    assert!(trace.width_px.is_finite() && trace.width_px > 0.0);
    assert!(trace.length_px.is_finite() && trace.length_px > 0.0);
}

/// Distance from `p` to the *stroke* of `pts` (round caps of diameter `width`
/// included): `0` when `p` is inside the drawn trace.
pub fn dist_to_stroke(p: [f32; 2], pts: &[[f32; 2]], width: f32) -> f32 {
    (dist_to_polyline(p, pts) - width * 0.5).max(0.0)
}

/// Max deviation of the output polyline from the true centreline, discounting
/// the round end caps (outputs legitimately extend to the cap tips).
pub fn max_output_deviation(out: &[[f32; 2]], true_pts: &[[f32; 2]], width: f32) -> f32 {
    let mut worst = 0.0f32;
    for w in out.windows(2) {
        let len = ((w[1][0] - w[0][0]).powi(2) + (w[1][1] - w[0][1]).powi(2)).sqrt();
        let steps = (len / 0.5).ceil().max(1.0) as usize;
        for k in 0..=steps {
            let t = k as f32 / steps as f32;
            let p = [
                w[0][0] + (w[1][0] - w[0][0]) * t,
                w[0][1] + (w[1][1] - w[0][1]) * t,
            ];
            let d = (dist_to_polyline(p, true_pts) - width * 0.5).max(0.0);
            if d > worst {
                worst = d;
            }
        }
    }
    worst
}

/// Max distance from samples along polyline `a` to polyline `b`.
pub fn max_dist_polyline_to_polyline(a: &[[f32; 2]], b: &[[f32; 2]]) -> f32 {
    let mut worst = 0.0f32;
    for w in a.windows(2) {
        let len = ((w[1][0] - w[0][0]).powi(2) + (w[1][1] - w[0][1]).powi(2)).sqrt();
        let steps = (len / 0.5).ceil().max(1.0) as usize;
        for k in 0..=steps {
            let t = k as f32 / steps as f32;
            let p = [
                w[0][0] + (w[1][0] - w[0][0]) * t,
                w[0][1] + (w[1][1] - w[0][1]) * t,
            ];
            let d = dist_to_polyline(p, b);
            if d > worst {
                worst = d;
            }
        }
    }
    worst
}
