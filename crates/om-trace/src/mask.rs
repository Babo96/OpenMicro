//! Local trace-vs-background colour model, hysteresis mask and connected
//! component extraction, plus an exact Euclidean distance transform used to
//! measure trace thickness.

use crate::color::{median_lab, Lab};
use crate::DetectError;

/// Minimum Lab distance between the local trace colour and the local
/// background colour below which we report `TooLittleContrast`/`TraceNotFound`.
/// Low-contrast synthetic traces (dL ~ 8-10 sRGB levels) sit around 3-5 Lab
/// units after blur; blurred noise on a flat image stays well below 1.5.
pub const MIN_CONTRAST: f32 = 2.5;

/// Component area above this percentage of the frame is rejected as a pour /
/// background leak.
pub const MAX_AREA_PCT: usize = 45;

/// Normalised projection thresholds for the "strong" core and the "weak"
/// hysteresis halo of the trace mask.
const HI_FRAC: f32 = 0.55;
const LO_FRAC: f32 = 0.28;

/// Residual guard: pixels whose Lab offset from the background is not roughly
/// parallel to the trace-vs-background direction are ignored (stops
/// differently-coloured silkscreen / white pads from being glued onto the
/// trace). Deliberately lenient so highlights and glare are not punched out.
const RES_ABS: f32 = 8.0;
const RES_REL: f32 = 0.5;

/// Upper projection bound so wildly brighter unrelated things do not join the
/// trace. Generous, because `contrast` comes from the click neighbourhood and
/// can underestimate the real trace contrast (e.g. a click on the trace edge),
/// in which case a tight bound would cut out the trace interior.
const UPPER_FRAC: f32 = 3.0;
const UPPER_ABS: f32 = 30.0;

/// Radius (Chebyshev px) around a strong pixel in which weak pixels are kept
/// when the strong-core gate is active. Cuts background regions that only
/// pass the weak threshold because of a smooth lighting gradient far from the
/// click, while always keeping the anti-aliased halo of the trace core.
const GATE_RADIUS: isize = 2;

/// Number of nearest-to-click samples (in the 5x5 window) averaged for the
/// trace seed colour; biasing towards colours similar to the click pixel keeps
/// the seed on the trace for thin traces and near-edge clicks.
const SEED_K: usize = 9;

/// Click-edge tolerance (pixels) when searching for a mask pixel to seed the
/// flood fill from.
const CLICK_SEARCH: isize = 3;

/// Smooth local background model: a colour at the click plus a linear
/// lighting gradient, `bg(dx, dy) = at_click + gx * dx + gy * dy` (`dx`, `dy`
/// in reduced pixels from the click). Removing a smooth lighting gradient keeps
/// the trace score constant along a trace under uneven lighting and keeps
/// background scores near zero far from the click, so the mask does not leak
/// into brighter/darker parts of the board.
#[derive(Clone, Copy)]
pub struct BgPlane {
    /// Background colour at the click position.
    pub at_click: Lab,
    /// Background colour gradient per reduced pixel in x.
    pub gx: Lab,
    /// Background colour gradient per reduced pixel in y.
    pub gy: Lab,
}

impl BgPlane {
    /// Background colour at offset `(dx, dy)` from the click (reduced px).
    #[inline]
    pub fn at(&self, dx: f32, dy: f32) -> Lab {
        [
            self.at_click[0] + self.gx[0] * dx + self.gy[0] * dy,
            self.at_click[1] + self.gx[1] * dx + self.gy[1] * dy,
            self.at_click[2] + self.gx[2] * dx + self.gy[2] * dy,
        ]
    }
}

/// Robust local colour model built from the click neighbourhood.
pub struct LocalModel {
    /// Local background colour + lighting gradient.
    pub bg: BgPlane,
    /// Unit direction from background towards the local trace colour.
    pub dir: [f32; 3],
    /// Lab distance between the local trace colour and the background at the
    /// click.
    pub contrast: f32,
    /// Click position in reduced-image coordinates.
    pub click: [f32; 2],
    /// Pixel index containing the click.
    pub click_px: (usize, usize),
}

#[inline]
fn lab_distance(a: Lab, b: Lab) -> f32 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

/// True when the image contains *any* meaningful content (at least 0.05% of
/// pixels differ from `bg` by more than 4 Lab units). Used to distinguish a
/// genuinely flat / low-contrast frame (`TooLittleContrast`) from a click on
/// ordinary board background in an image that clearly shows structure
/// (`TraceNotFound`). Blurred sensor noise on a flat frame stays well below
/// 4 Lab units, so it does not register as structure.
fn has_structure(labs: &[Lab], bg: Lab) -> bool {
    let mut far = 0usize;
    for &l in labs {
        if lab_distance(l, bg) > 4.0 {
            far += 1;
        }
    }
    far * 2000 > labs.len()
}

fn det3(m: &[[f64; 3]; 3]) -> f64 {
    m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
        - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
        + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
}

fn solve3(m: &[[f64; 3]; 3], b: [f64; 3]) -> [f64; 3] {
    let d = det3(m);
    let mut out = [0.0f64; 3];
    for (i, o) in out.iter_mut().enumerate() {
        let mut mi = *m;
        for (r, row) in mi.iter_mut().enumerate() {
            row[i] = b[r];
        }
        *o = det3(&mi) / d;
    }
    out
}

/// Fit a linear background plane to `(dx, dy, Lab)` sector-median samples.
/// Falls back to a constant plane (the ring median) when there are too few
/// samples, the system is ill-conditioned, or the fit is implausible (does not
/// reproduce most sectors or swings too far across the ring).
fn fit_plane(samples: &[(f32, f32, Lab)], fallback: Lab) -> BgPlane {
    let constant = BgPlane {
        at_click: fallback,
        gx: [0.0; 3],
        gy: [0.0; 3],
    };
    if samples.len() < 4 {
        return constant;
    }
    let mut m = [[0.0f64; 3]; 3];
    let mut rhs = [[0.0f64; 3]; 3];
    for &(dx, dy, l) in samples {
        let b = [1.0f64, dx as f64, dy as f64];
        for (r, br) in b.iter().enumerate() {
            for (c, bc) in b.iter().enumerate() {
                m[r][c] += br * bc;
            }
            for ch in 0..3 {
                rhs[ch][r] += br * l[ch] as f64;
            }
        }
    }
    if det3(&m).abs() <= 1e-6 {
        return constant;
    }
    let mut p0 = [0.0f32; 3];
    let mut gx = [0.0f32; 3];
    let mut gy = [0.0f32; 3];
    for ch in 0..3 {
        let sol = solve3(&m, rhs[ch]);
        p0[ch] = sol[0] as f32;
        gx[ch] = sol[1] as f32;
        gy[ch] = sol[2] as f32;
    }
    let plane = BgPlane {
        at_click: p0,
        gx,
        gy,
    };
    // At least ~75% of the sectors must agree with the plane (a trace can
    // pollute one or two sectors of the ring).
    let mut residuals: Vec<f32> = samples
        .iter()
        .map(|&(dx, dy, l)| lab_distance(plane.at(dx, dy), l))
        .collect();
    residuals.sort_by(|a, b| a.total_cmp(b));
    let idx = residuals.len() * 3 / 4;
    if residuals[idx] > 5.0 {
        return constant;
    }
    let max_r = samples
        .iter()
        .map(|&(dx, dy, _)| (dx * dx + dy * dy).sqrt())
        .fold(1.0f32, f32::max);
    let glen = |g: Lab| (g[0] * g[0] + g[1] * g[1] + g[2] * g[2]).sqrt();
    let swing = 2.0 * max_r * glen(gx).max(glen(gy));
    if swing > 24.0 {
        constant
    } else {
        plane
    }
}

/// Build the local trace/background model from the (blurred, Lab) image at
/// reduced resolution. `click` is in reduced-image pixel coordinates (pixel
/// centres at +0.5).
pub fn build_model(
    labs: &[Lab],
    w: usize,
    h: usize,
    click: [f32; 2],
) -> Result<LocalModel, DetectError> {
    let cx = (click[0].floor() as isize).clamp(0, w as isize - 1) as usize;
    let cy = (click[1].floor() as isize).clamp(0, h as isize - 1) as usize;

    // --- seed (trace) colour: mean of the 9 Lab samples closest to the click
    // pixel within a 5x5 window (clamped at borders). Biasing towards colours
    // similar to the click pixel keeps the seed on the trace for thin traces
    // and clicks a little off the centre line.
    let click_lab = labs[cy * w + cx];
    let mut samples: Vec<(f32, Lab)> = Vec::with_capacity(25);
    for dy in -2isize..=2 {
        for dx in -2isize..=2 {
            let x = (cx as isize + dx).clamp(0, w as isize - 1) as usize;
            let y = (cy as isize + dy).clamp(0, h as isize - 1) as usize;
            let l = labs[y * w + x];
            samples.push((lab_distance(l, click_lab), l));
        }
    }
    samples.sort_by(|a, b| a.0.total_cmp(&b.0));
    let k = SEED_K.min(samples.len());
    let mut seed = [0.0f32; 3];
    for (_, l) in &samples[..k] {
        seed[0] += l[0];
        seed[1] += l[1];
        seed[2] += l[2];
    }
    for c in &mut seed {
        *c /= k as f32;
    }

    // --- background: ring around the click, radius
    // R = clamp(max(w,h)/10, 40, 160) reduced px, ring 0.8R..1.15R. Shrinks R
    // if the ring is clipped to very few pixels (small images).
    let mut r = (w.max(h) as f32 / 10.0).clamp(40.0, 160.0);
    let mut ring: Vec<(f32, f32, Lab)> = Vec::new();
    loop {
        ring.clear();
        let r_in = 0.8 * r;
        let r_out = 1.15 * r;
        let x0 = ((click[0] - r_out).floor() as isize).max(0) as usize;
        let x1 = ((click[0] + r_out).ceil() as isize).clamp(0, w as isize) as usize;
        let y0 = ((click[1] - r_out).floor() as isize).max(0) as usize;
        let y1 = ((click[1] + r_out).ceil() as isize).clamp(0, h as isize) as usize;
        let rin2 = r_in * r_in;
        let rout2 = r_out * r_out;
        for y in y0..y1 {
            let dy = y as f32 + 0.5 - click[1];
            for x in x0..x1 {
                let dx = x as f32 + 0.5 - click[0];
                let d2 = dx * dx + dy * dy;
                if d2 >= rin2 && d2 <= rout2 {
                    ring.push((dx, dy, labs[y * w + x]));
                }
            }
        }
        if ring.len() >= 32 || r <= 6.0 {
            break;
        }
        r *= 0.6;
    }
    if ring.is_empty() {
        // Tiny images where even the shrunken ring is clipped away: use every
        // pixel outside a 2 px disk around the click.
        for y in 0..h {
            let dy = y as f32 + 0.5 - click[1];
            for x in 0..w {
                let dx = x as f32 + 0.5 - click[0];
                if dx * dx + dy * dy > 4.0 {
                    ring.push((dx, dy, labs[y * w + x]));
                }
            }
        }
    }
    if ring.is_empty() {
        return Err(DetectError::TraceNotFound);
    }

    // Robust background colour: per-channel median of all ring pixels.
    let ring_labs: Vec<Lab> = ring.iter().map(|&(_, _, l)| l).collect();
    let bg0 = median_lab(&ring_labs);

    // Lighting gradient: split the ring into 8 angular sectors, take the median
    // colour and mean position of each sector (robust to a trace crossing one
    // or two sectors), then fit a plane through the sector medians.
    let mut sectors: Vec<Vec<(f32, f32, Lab)>> = vec![Vec::new(); 8];
    for &(dx, dy, l) in &ring {
        let a = dy.atan2(dx);
        let idx = (((a + std::f32::consts::PI) / (2.0 * std::f32::consts::PI)) * 8.0).floor();
        let idx = (idx as isize).clamp(0, 7) as usize;
        sectors[idx].push((dx, dy, l));
    }
    let mut sector_samples: Vec<(f32, f32, Lab)> = Vec::with_capacity(8);
    for s in &sectors {
        if s.len() < 4 {
            continue;
        }
        let n = s.len() as f32;
        let mdx = s.iter().map(|p| p.0).sum::<f32>() / n;
        let mdy = s.iter().map(|p| p.1).sum::<f32>() / n;
        let labs_s: Vec<Lab> = s.iter().map(|p| p.2).collect();
        sector_samples.push((mdx, mdy, median_lab(&labs_s)));
    }
    let bg = fit_plane(&sector_samples, bg0);

    let d = [
        seed[0] - bg.at_click[0],
        seed[1] - bg.at_click[1],
        seed[2] - bg.at_click[2],
    ];
    let contrast = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    if contrast < MIN_CONTRAST {
        return Err(if has_structure(labs, bg.at_click) {
            DetectError::TraceNotFound
        } else {
            DetectError::TooLittleContrast
        });
    }
    Ok(LocalModel {
        bg,
        dir: [d[0] / contrast, d[1] / contrast, d[2] / contrast],
        contrast,
        click,
        click_px: (cx, cy),
    })
}

/// Classify every pixel against the model:
/// bit 0 = weak (s >= lo*contrast), bit 1 = strong (s >= hi*contrast).
/// Also returns a per-pixel soft "trace-ness" weight in `0..=1`
/// (`s / contrast`, clamped), i.e. an estimate of how much of the pixel is
/// covered by trace colour; the vectorizer uses it as an anti-aliasing-aware
/// weight when refining centre lines so the fuzzy mask edge cannot bias them.
///
/// `s(p) = dot(Lab(p) - bg(p), dir)` is the signed projection of the pixel
/// onto the background->trace direction, relative to the local background
/// model (gradient removed). Background scores ~0 and the trace ~ `contrast`,
/// regardless of whether the trace is brighter or darker.
pub fn classify(labs: &[Lab], w: usize, h: usize, model: &LocalModel) -> (Vec<u8>, Vec<f32>) {
    let anydir = model.dir;
    let c = model.contrast;
    let lo = LO_FRAC * c;
    let hi = HI_FRAC * c;
    let upper = UPPER_FRAC * c + UPPER_ABS;
    let res_max = RES_ABS + RES_REL * c;
    let res_max2 = res_max * res_max;
    let mut class = vec![0u8; w * h];
    let mut weight = vec![0.0f32; w * h];
    for y in 0..h {
        let dy = y as f32 + 0.5 - model.click[1];
        for x in 0..w {
            let dx = x as f32 + 0.5 - model.click[0];
            let bg = model.bg.at(dx, dy);
            let i = y * w + x;
            let l = labs[i];
            let ox = l[0] - bg[0];
            let oy = l[1] - bg[1];
            let oz = l[2] - bg[2];
            let proj = ox * anydir[0] + oy * anydir[1] + oz * anydir[2];
            weight[i] = (proj / c).clamp(0.0, 1.0);
            if proj < lo || proj > upper {
                continue;
            }
            let rx = ox - proj * anydir[0];
            let ry = oy - proj * anydir[1];
            let rz = oz - proj * anydir[2];
            let r2 = rx * rx + ry * ry + rz * rz;
            if r2 > res_max2 {
                continue;
            }
            class[i] = if proj >= hi { 3 } else { 1 };
        }
    }
    (class, weight)
}

/// The connected weak-mask component around the click.
pub struct Component {
    /// Full reduced-image bitmap of the component.
    pub mask: Vec<bool>,
    /// Component pixel coordinates (x, y).
    pub pixels: Vec<(u32, u32)>,
    /// Inclusive bounding box of the component.
    pub x0: u32,
    pub y0: u32,
    pub x1: u32,
    pub y1: u32,
}

/// Flood fill the 8-connected weak component around the click. Prefers a
/// strong pixel within a small radius of the click, otherwise the nearest weak
/// pixel; no mask pixel nearby means the click is not on a trace.
pub fn component(
    class: &[u8],
    w: usize,
    h: usize,
    click: [f32; 2],
    model: &LocalModel,
) -> Result<Component, DetectError> {
    let (cx, cy) = model.click_px;
    let total = w * h;

    // Strong-core gate: when there is a strong pixel near the click, only
    // keep weak pixels within GATE_RADIUS (Chebyshev) of some strong pixel.
    // Background pushed over the weak threshold by a lighting gradient far
    // from the click has no strong core nearby, so the flood fill cannot leak
    // into it. Very thin / low-contrast traces whose blurred peak never
    // reaches the strong threshold have no strong pixel near the click and
    // fall back to the ungated weak mask.
    let has_strong_near_click = {
        let mut found = false;
        'search: for dy in -GATE_RADIUS..=GATE_RADIUS {
            for dx in -GATE_RADIUS..=GATE_RADIUS {
                let x = cx as isize + dx;
                let y = cy as isize + dy;
                if x >= 0
                    && y >= 0
                    && x < w as isize
                    && y < h as isize
                    && class[y as usize * w + x as usize] == 3
                {
                    found = true;
                    break 'search;
                }
            }
        }
        found
    };
    let active: Vec<u8> = if has_strong_near_click {
        let mut near = vec![false; total];
        for y in 0..h {
            for x in 0..w {
                if class[y * w + x] != 3 {
                    continue;
                }
                let x0 = (x as isize - GATE_RADIUS).max(0) as usize;
                let x1 = (x as isize + GATE_RADIUS).min(w as isize - 1) as usize;
                let y0 = (y as isize - GATE_RADIUS).max(0) as usize;
                let y1 = (y as isize + GATE_RADIUS).min(h as isize - 1) as usize;
                for ny in y0..=y1 {
                    for nx in x0..=x1 {
                        near[ny * w + nx] = true;
                    }
                }
            }
        }
        class
            .iter()
            .zip(near.iter())
            .map(|(&c, &n)| if n { c } else { 0 })
            .collect()
    } else {
        class.to_vec()
    };

    let mut start: Option<(usize, usize, f32, bool)> = None;
    for dy in -CLICK_SEARCH..=CLICK_SEARCH {
        for dx in -CLICK_SEARCH..=CLICK_SEARCH {
            let x = cx as isize + dx;
            let y = cy as isize + dy;
            if x < 0 || y < 0 || x >= w as isize || y >= h as isize {
                continue;
            }
            let (xu, yu) = (x as usize, y as usize);
            let c = active[yu * w + xu];
            if c == 0 {
                continue;
            }
            let ddx = xu as f32 + 0.5 - click[0];
            let ddy = yu as f32 + 0.5 - click[1];
            let d2 = ddx * ddx + ddy * ddy;
            let strong = c == 3;
            let better = match start {
                None => true,
                Some((_, _, bd, bs)) => {
                    d2 < bd - 1e-6 || ((d2 - bd).abs() <= 1e-6 && strong && !bs)
                }
            };
            if better {
                start = Some((xu, yu, d2, strong));
            }
        }
    }
    let Some((sx, sy, _, _)) = start else {
        return Err(DetectError::TraceNotFound);
    };

    let max_area = total * MAX_AREA_PCT / 100;
    let mut mask = vec![false; total];
    let mut pixels: Vec<(u32, u32)> = Vec::new();
    let mut stack: Vec<(usize, usize)> = Vec::new();
    mask[sy * w + sx] = true;
    stack.push((sx, sy));
    let (mut x0, mut x1, mut y0, mut y1) = (sx, sx, sy, sy);
    while let Some((x, y)) = stack.pop() {
        pixels.push((x as u32, y as u32));
        if pixels.len() > max_area {
            return Err(DetectError::TraceTooBroad);
        }
        x0 = x0.min(x);
        x1 = x1.max(x);
        y0 = y0.min(y);
        y1 = y1.max(y);
        for ddy in -1isize..=1 {
            for ddx in -1isize..=1 {
                if ddx == 0 && ddy == 0 {
                    continue;
                }
                let nx = x as isize + ddx;
                let ny = y as isize + ddy;
                if nx < 0 || ny < 0 || nx >= w as isize || ny >= h as isize {
                    continue;
                }
                let (nxu, nyu) = (nx as usize, ny as usize);
                let ni = nyu * w + nxu;
                if active[ni] != 0 && !mask[ni] {
                    mask[ni] = true;
                    stack.push((nxu, nyu));
                }
            }
        }
    }
    Ok(Component {
        mask,
        pixels,
        x0: x0 as u32,
        y0: y0 as u32,
        x1: x1 as u32,
        y1: y1 as u32,
    })
}

/// Exact Euclidean distance (pixels) from each foreground pixel of the mask to
/// the nearest background pixel. Felzenszwalb & Huttenlocher's two-pass 1D
/// squared-distance transform, O(w*h).
pub fn distance_transform(fg: &[bool], w: usize, h: usize) -> Vec<f32> {
    const INF: f32 = 1e15;
    let n = w.max(h);
    let mut f = vec![INF; n];
    let mut d = vec![0.0f32; n];
    let mut v = vec![0usize; n];
    let mut z = vec![0.0f32; n + 1];
    let mut grid = vec![INF; w * h];

    // Pass 1: each row.
    for y in 0..h {
        for x in 0..w {
            f[x] = if fg[y * w + x] { INF } else { 0.0 };
        }
        dt_1d(&f[..w], &mut d[..w], &mut v[..w], &mut z[..=w]);
        grid[y * w..(y + 1) * w].copy_from_slice(&d[..w]);
    }
    // Pass 2: each column.
    for x in 0..w {
        for y in 0..h {
            f[y] = grid[y * w + x];
        }
        dt_1d(&f[..h], &mut d[..h], &mut v[..h], &mut z[..=h]);
        for y in 0..h {
            grid[y * w + x] = d[y];
        }
    }
    grid.iter().map(|&s| s.max(0.0).sqrt()).collect()
}

/// 1D squared Euclidean distance transform: `d[q] = min_i (f[i] + (q-i)^2)`.
fn dt_1d(f: &[f32], d: &mut [f32], v: &mut [usize], z: &mut [f32]) {
    let n = f.len();
    if n == 0 {
        return;
    }
    let mut k = 0usize;
    v[0] = 0;
    z[0] = f32::NEG_INFINITY;
    z[1] = f32::INFINITY;
    for q in 1..n {
        let fq = f[q] + (q * q) as f32;
        loop {
            let p = v[k];
            let fp = f[p] + (p * p) as f32;
            let denom = 2.0 * (q as f32 - p as f32);
            let s = (fq - fp) / denom;
            if s > z[k] || k == 0 {
                // If k == 0 and s <= z[0] (only possible with -inf), the new
                // parabola dominates the whole line: replace it.
                if s > z[k] {
                    k += 1;
                    v[k] = q;
                    z[k] = s;
                    z[k + 1] = f32::INFINITY;
                } else {
                    v[0] = q;
                    z[0] = f32::NEG_INFINITY;
                    z[1] = f32::INFINITY;
                }
                break;
            }
            k -= 1;
        }
    }
    let mut k = 0usize;
    for (q, out) in d.iter_mut().enumerate() {
        let qf = q as f32;
        while z[k + 1] < qf {
            k += 1;
        }
        let p = v[k];
        let diff = qf - p as f32;
        *out = diff * diff + f[p];
    }
}
