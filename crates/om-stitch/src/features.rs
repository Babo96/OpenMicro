//! ORB-style local features: FAST-9 corners, intensity-centroid orientation
//! and a 256-bit steered BRIEF descriptor.

use std::sync::OnceLock;

use crate::prep::GrayWork;

/// A single keypoint with its 256-bit binary descriptor.
#[derive(Clone, Debug)]
pub(crate) struct Keypoint {
    pub x: f32,
    pub y: f32,
    pub desc: [u64; 4],
}

/// Detected features for one working image.
#[derive(Clone, Debug)]
pub(crate) struct Features {
    #[allow(dead_code)]
    pub dims: (usize, usize),
    pub points: Vec<Keypoint>,
}

/// FAST circle offsets (Bresenham radius 3), starting at the top and going
/// clockwise.
const FAST_OFFSETS: [(i32, i32); 16] = [
    (0, -3),
    (1, -3),
    (2, -2),
    (3, -1),
    (3, 0),
    (3, 1),
    (2, 2),
    (1, 3),
    (0, 3),
    (-1, 3),
    (-2, 2),
    (-3, 1),
    (-3, 0),
    (-3, -1),
    (-2, -2),
    (-1, -3),
];

/// Intensity threshold for FAST on the contrast-normalised working image.
const FAST_THRESHOLD: f32 = 0.07;
/// Radius of the patch used for the intensity-centroid orientation.
const ORIENT_RADIUS: i32 = 12;
/// Maximum radius of a BRIEF sampling pair.
const DESC_RADIUS: f32 = 12.0;
/// Border margin required around a keypoint for orientation + descriptor.
const MARGIN: usize = (ORIENT_RADIUS as usize) + 5;
/// Grid cell size used to spread keypoints spatially.
const GRID_CELL: usize = 24;

#[inline(always)]
fn px(g: &GrayWork, x: usize, y: usize, dx: i32, dy: i32) -> f32 {
    let xx = (x as isize + dx as isize) as usize;
    let yy = (y as isize + dy as isize) as usize;
    g.data[yy * g.w + xx]
}

/// True if `mask` has 9 consecutive set bits in a 16-bit circle.
#[inline]
fn has_arc9(mask: u32) -> bool {
    let m = mask | (mask << 16);
    for k in 0..16 {
        if ((m >> k) & 0x1FF) == 0x1FF {
            return true;
        }
    }
    false
}

/// Detect FAST-9 corners with 3x3 non-maximum suppression, distribute them
/// over a grid and keep at most `max_features` strongest, then compute the
/// orientation and steered BRIEF descriptor for each.
pub(crate) fn detect_and_describe(g: &GrayWork, max_features: usize) -> Features {
    let (w, h) = (g.w, g.h);
    if max_features == 0 || w <= 2 * MARGIN || h <= 2 * MARGIN {
        return Features {
            dims: (w, h),
            points: Vec::new(),
        };
    }

    // 1. FAST-9 score per pixel.
    let mut scores = vec![0f32; w * h];
    for y in MARGIN..h - MARGIN {
        for x in MARGIN..w - MARGIN {
            let p = g.data[y * w + x];
            let hi = p + FAST_THRESHOLD;
            let lo = p - FAST_THRESHOLD;
            let mut nb = 0u32;
            let mut nd = 0u32;
            for &(dx, dy) in FAST_OFFSETS.iter().step_by(4) {
                let v = px(g, x, y, dx, dy);
                if v > hi {
                    nb += 1;
                }
                if v < lo {
                    nd += 1;
                }
            }
            if nb < 3 && nd < 3 {
                continue;
            }
            let mut bm = 0u32;
            let mut dm = 0u32;
            let mut score = 0f32;
            for (i, &(dx, dy)) in FAST_OFFSETS.iter().enumerate() {
                let d = px(g, x, y, dx, dy) - p;
                if d > FAST_THRESHOLD {
                    bm |= 1 << i;
                    score += d;
                } else if d < -FAST_THRESHOLD {
                    dm |= 1 << i;
                    score -= d;
                }
            }
            if has_arc9(bm) || has_arc9(dm) {
                scores[y * w + x] = score;
            }
        }
    }

    // 2. 3x3 non-maximum suppression + grid bucketing.
    let cols = w.div_ceil(GRID_CELL);
    let rows = h.div_ceil(GRID_CELL);
    let cell_cap = (((max_features as f32) * 1.8) / (cols * rows).max(1) as f32)
        .ceil()
        .max(3.0) as usize;
    let mut buckets: Vec<Vec<(f32, usize, usize)>> = vec![Vec::new(); cols * rows];
    for y in MARGIN..h - MARGIN {
        for x in MARGIN..w - MARGIN {
            let i = y * w + x;
            let s = scores[i];
            if s <= 0.0 {
                continue;
            }
            let mut is_max = true;
            'nms: for dy in -1i32..=1 {
                for dx in -1i32..=1 {
                    if dx == 0 && dy == 0 {
                        continue;
                    }
                    let nx = (x as isize + dx as isize) as usize;
                    let ny = (y as isize + dy as isize) as usize;
                    if scores[ny * w + nx] > s {
                        is_max = false;
                        break 'nms;
                    }
                }
            }
            if is_max {
                buckets[(y / GRID_CELL) * cols + (x / GRID_CELL)].push((s, x, y));
            }
        }
    }
    let mut candidates: Vec<(f32, usize, usize)> = Vec::new();
    for mut bucket in buckets {
        if bucket.len() > cell_cap {
            bucket.sort_by(|a, b| b.0.total_cmp(&a.0));
            bucket.truncate(cell_cap);
        }
        candidates.extend(bucket);
    }
    candidates.sort_by(|a, b| b.0.total_cmp(&a.0));
    candidates.truncate(max_features);

    // 3. Orientation + descriptor.
    let pairs = brief_pairs();
    let mut points = Vec::with_capacity(candidates.len());
    let r2 = (ORIENT_RADIUS * ORIENT_RADIUS) as f32;
    for &(_score, x, y) in &candidates {
        let mut m10 = 0f32;
        let mut m01 = 0f32;
        for dy in -ORIENT_RADIUS..=ORIENT_RADIUS {
            for dx in -ORIENT_RADIUS..=ORIENT_RADIUS {
                if (dx * dx + dy * dy) as f32 <= r2 {
                    let v = px(g, x, y, dx, dy);
                    m10 += dx as f32 * v;
                    m01 += dy as f32 * v;
                }
            }
        }
        let angle = m01.atan2(m10);
        let (sa, ca) = angle.sin_cos();
        let (fx, fy) = (x as f32, y as f32);
        let mut desc = [0u64; 4];
        for (bi, pair) in pairs.iter().enumerate() {
            let [x1, y1, x2, y2] = *pair;
            let rx1 = ca * x1 - sa * y1 + fx;
            let ry1 = sa * x1 + ca * y1 + fy;
            let rx2 = ca * x2 - sa * y2 + fx;
            let ry2 = sa * x2 + ca * y2 + fy;
            let v1 = g.sample(rx1 as f64, ry1 as f64);
            let v2 = g.sample(rx2 as f64, ry2 as f64);
            if v1 < v2 {
                desc[bi >> 6] |= 1u64 << (bi & 63);
            }
        }
        points.push(Keypoint { x: fx, y: fy, desc });
    }

    Features {
        dims: (w, h),
        points,
    }
}

/// Deterministic xorshift64 PRNG step.
pub(crate) fn next_rand(state: &mut u64) -> u64 {
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *state = x;
    x
}

/// 256 deterministic BRIEF test pairs `(x1, y1, x2, y2)` drawn from an
/// isotropic, roughly Gaussian distribution (sum of uniforms) truncated to
/// [`DESC_RADIUS`].
fn brief_pairs() -> &'static [[f32; 4]; 256] {
    static PAIRS: OnceLock<[[f32; 4]; 256]> = OnceLock::new();
    PAIRS.get_or_init(|| {
        let mut state = 0x243F_6A88_85A3_08D3u64;
        let gauss = |state: &mut u64| -> f32 {
            let mut sum = 0f32;
            for _ in 0..6 {
                sum += (next_rand(state) % 1024) as f32 / 1023.0;
            }
            // std = 8 * sqrt(6/12) ~= 5.66
            (sum - 3.0) * 8.0
        };
        let point = |state: &mut u64| -> (f32, f32) {
            for _ in 0..64 {
                let x = gauss(state);
                let y = gauss(state);
                if x * x + y * y <= DESC_RADIUS * DESC_RADIUS {
                    return (x, y);
                }
            }
            (0.0, 0.0)
        };
        let mut out = [[0f32; 4]; 256];
        for p in out.iter_mut() {
            let (x1, y1) = point(&mut state);
            let (x2, y2) = point(&mut state);
            *p = [x1, y1, x2, y2];
        }
        out
    })
}
