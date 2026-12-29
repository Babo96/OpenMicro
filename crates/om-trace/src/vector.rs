//! Straight-line vectorization of a pixel centreline path.
//!
//! Pipeline: light moving-average smoothing, Ramer-Douglas-Peucker splitting
//! with an epsilon scaled to the trace width, collinear/tiny vertex cleanup,
//! total-least-squares line fitting per straight run (first on the skeleton
//! points, then refined on the full-width mask pixels inside a tube around the
//! run), crisp corner vertices from intersecting consecutive fitted lines, and
//! endpoint extension to the mask boundary so bar ends are not inset by half
//! the trace width (the skeleton of a bar is).

/// Smooth the pixel-chain jaggies with a [1,2,3,2,1]/9 moving average; the
/// two endpoints stay fixed.
#[allow(clippy::needless_range_loop)]
pub fn smooth(path: &[[f32; 2]]) -> Vec<[f32; 2]> {
    let n = path.len();
    let mut out = path.to_vec();
    if n < 3 {
        return out;
    }
    const OFFS: [(isize, f32); 5] = [(-2, 1.0), (-1, 2.0), (0, 3.0), (1, 2.0), (2, 1.0)];
    for i in 1..n - 1 {
        let mut sx = 0.0f32;
        let mut sy = 0.0f32;
        let mut ws = 0.0f32;
        for &(off, wt) in &OFFS {
            let j = i as isize + off;
            if j < 0 || j >= n as isize {
                continue;
            }
            let j = j as usize;
            sx += path[j][0] * wt;
            sy += path[j][1] * wt;
            ws += wt;
        }
        out[i] = [sx / ws, sy / ws];
    }
    out
}

/// Closest point on segment `a..b` to `p`: returns `(distance, t)` with
/// `t = 0` at `a`, `t = 1` at `b` (clamped).
pub fn closest_on_segment(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> (f32, f32) {
    let abx = b[0] - a[0];
    let aby = b[1] - a[1];
    let len2 = abx * abx + aby * aby;
    if len2 < 1e-12 {
        let dx = p[0] - a[0];
        let dy = p[1] - a[1];
        return ((dx * dx + dy * dy).sqrt(), 0.0);
    }
    let t = (((p[0] - a[0]) * abx + (p[1] - a[1]) * aby) / len2).clamp(0.0, 1.0);
    let qx = a[0] + abx * t;
    let qy = a[1] + aby * t;
    let dx = p[0] - qx;
    let dy = p[1] - qy;
    ((dx * dx + dy * dy).sqrt(), t)
}

/// Ramer-Douglas-Peucker: indices of kept points (iterative, endpoints kept).
fn rdp(pts: &[[f32; 2]], eps: f32) -> Vec<usize> {
    let n = pts.len();
    if n <= 2 {
        return (0..n).collect();
    }
    let mut keep = vec![false; n];
    keep[0] = true;
    keep[n - 1] = true;
    let mut stack = vec![(0usize, n - 1)];
    while let Some((a, b)) = stack.pop() {
        if b <= a + 1 {
            continue;
        }
        let pa = pts[a];
        let pb = pts[b];
        let mut max_d = -1.0f32;
        let mut max_i = a;
        for (i, &p) in pts.iter().enumerate().take(b).skip(a + 1) {
            let (d, _) = closest_on_segment(p, pa, pb);
            if d > max_d {
                max_d = d;
                max_i = i;
            }
        }
        if max_d > eps {
            keep[max_i] = true;
            stack.push((a, max_i));
            stack.push((max_i, b));
        }
    }
    (0..n).filter(|&i| keep[i]).collect()
}

fn dist(a: [f32; 2], b: [f32; 2]) -> f32 {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    (dx * dx + dy * dy).sqrt()
}

/// Remove duplicate, tiny and nearly-collinear interior vertices in place.
#[allow(clippy::needless_range_loop)]
fn merge_vertices(q: &mut Vec<[f32; 2]>, eps: f32) {
    // Drop consecutive duplicates first.
    q.dedup_by(|a, b| dist(*a, *b) < 1e-3);
    for _ in 0..64 {
        if q.len() < 3 {
            break;
        }
        let mut remove: Option<usize> = None;
        for i in 1..q.len() - 1 {
            let a = q[i - 1];
            let b = q[i];
            let c = q[i + 1];
            let l1 = dist(a, b);
            let l2 = dist(b, c);
            let (dev, _) = closest_on_segment(b, a, c);
            let mut drop = false;
            if dev < 0.6 * eps {
                drop = true;
            }
            if l1 < 1e-3 || l2 < 1e-3 {
                drop = true;
            }
            // Tiny segment whose vertex barely departs from the chord.
            if (l1 < 1.5 || l2 < 1.5) && dev < 1.5 * eps {
                drop = true;
            }
            // Nearly collinear turn (< ~6 degrees).
            if l1 > 1e-3 && l2 > 1e-3 {
                let v1x = b[0] - a[0];
                let v1y = b[1] - a[1];
                let v2x = c[0] - b[0];
                let v2y = c[1] - b[1];
                let cos = (v1x * v2x + v1y * v2y) / (l1 * l2);
                if cos > 0.994_522 {
                    drop = true;
                }
            }
            if drop {
                remove = Some(i);
                break;
            }
        }
        match remove {
            Some(i) => {
                q.remove(i);
            }
            None => break,
        }
    }
    q.dedup_by(|a, b| dist(*a, *b) < 1e-3);
}

/// Total-least-squares line: centroid + unit principal direction.
#[derive(Clone, Copy)]
struct Line {
    p: [f32; 2],
    d: [f32; 2],
}

/// Weighted total-least-squares line through `(point, weight)` samples.
fn fit_tls_w(points: &[([f32; 2], f32)]) -> Option<Line> {
    let mut sw = 0.0f32;
    let mut mx = 0.0f32;
    let mut my = 0.0f32;
    for &(p, w) in points {
        if w <= 0.0 {
            continue;
        }
        sw += w;
        mx += p[0] * w;
        my += p[1] * w;
    }
    if sw <= 1e-6 {
        return None;
    }
    mx /= sw;
    my /= sw;
    let (mut sxx, mut sxy, mut syy) = (0.0f32, 0.0f32, 0.0f32);
    for &(p, w) in points {
        if w <= 0.0 {
            continue;
        }
        let dx = p[0] - mx;
        let dy = p[1] - my;
        sxx += w * dx * dx;
        sxy += w * dx * dy;
        syy += w * dy * dy;
    }
    let tr = sxx + syy;
    if tr < 1e-6 {
        return None;
    }
    // Principal-axis angle of the covariance matrix. Using atan2 directly is
    // numerically stable for near-axis-aligned lines in f32 (solving for the
    // eigenvector via (sxy, lmax - sxx) suffers catastrophic cancellation).
    let theta = 0.5 * (2.0 * sxy).atan2(sxx - syy);
    Some(Line {
        p: [mx, my],
        d: [theta.cos(), theta.sin()],
    })
}

fn orient_line(mut line: Line, dir: [f32; 2]) -> Line {
    if line.d[0] * dir[0] + line.d[1] * dir[1] < 0.0 {
        line.d = [-line.d[0], -line.d[1]];
    }
    line
}

/// Intersection of two lines, or `None` when they are nearly parallel.
fn intersect(a: &Line, b: &Line) -> Option<[f32; 2]> {
    let denom = a.d[0] * b.d[1] - a.d[1] * b.d[0];
    if denom.abs() < 0.035 {
        return None;
    }
    let diff = [b.p[0] - a.p[0], b.p[1] - a.p[1]];
    let t = (diff[0] * b.d[1] - diff[1] * b.d[0]) / denom;
    Some([a.p[0] + a.d[0] * t, a.p[1] + a.d[1] * t])
}

fn project_onto_line(p: [f32; 2], line: &Line) -> [f32; 2] {
    let t = (p[0] - line.p[0]) * line.d[0] + (p[1] - line.p[1]) * line.d[1];
    [line.p[0] + line.d[0] * t, line.p[1] + line.d[1] * t]
}

/// Walk outward from `p` along `dir_out` while the component mask is still
/// occupied; returns the last point inside the mask (max `max_ext` px).
fn extend_endpoint(
    p: [f32; 2],
    dir_out: [f32; 2],
    comp: &[bool],
    rw: u32,
    rh: u32,
    max_ext: f32,
) -> [f32; 2] {
    let step = 0.25f32;
    let steps = (max_ext / step).ceil() as usize;
    let mut last = 0.0f32;
    for k in 1..=steps {
        let t = k as f32 * step;
        let qx = p[0] + dir_out[0] * t;
        let qy = p[1] + dir_out[1] * t;
        if qx < 0.0 || qy < 0.0 || qx >= rw as f32 || qy >= rh as f32 {
            break;
        }
        let px = (qx.floor() as u32).min(rw - 1);
        let py = (qy.floor() as u32).min(rh - 1);
        if comp[(py * rw + px) as usize] {
            last = t;
        } else {
            break;
        }
    }
    [p[0] + dir_out[0] * last, p[1] + dir_out[1] * last]
}

/// Vectorize a centreline path into a clean straight-segment polyline.
///
/// `path` is in reduced-image pixel coordinates (+0.5 convention), `comp` is
/// the full reduced-image component bitmap, `comp_pixels` its pixel list and
/// `scores` the soft per-pixel trace-ness weights (0..=1) from the colour
/// model. Returns reduced-image coordinates with at least two points when the
/// input path has two distinct endpoints.
pub fn vectorize(
    path: &[[f32; 2]],
    comp: &[bool],
    comp_pixels: &[(u32, u32)],
    scores: &[f32],
    rw: u32,
    rh: u32,
    width: f32,
) -> Vec<[f32; 2]> {
    if path.len() < 2 {
        return path.to_vec();
    }
    let sm = smooth(path);
    let eps = (0.2 * width + 0.9).clamp(1.8, 5.0);
    let kept = rdp(&sm, eps);
    let mut q: Vec<[f32; 2]> = kept.iter().map(|&i| sm[i]).collect();
    merge_vertices(&mut q, eps);
    if q.len() < 2 {
        return vec![sm[0], sm[sm.len() - 1]];
    }
    let m = q.len() - 1;

    // --- 1. Skeleton-based TLS line per straight run: assign each smoothed
    // path point to its nearest RDP segment.
    let mut buckets: Vec<Vec<([f32; 2], f32)>> = vec![Vec::new(); m];
    for &p in &sm {
        let mut best = 0usize;
        let mut best_d = f32::INFINITY;
        for i in 0..m {
            let (d, _) = closest_on_segment(p, q[i], q[i + 1]);
            if d < best_d {
                best_d = d;
                best = i;
            }
        }
        buckets[best].push((p, 1.0));
    }
    let mut lines: Vec<Line> = Vec::with_capacity(m);
    for (i, bucket) in buckets.iter().enumerate() {
        let seg_dir = [q[i + 1][0] - q[i][0], q[i + 1][1] - q[i][1]];
        let base = fit_tls_w(bucket).or_else(|| fit_tls_w(&[(q[i], 1.0), (q[i + 1], 1.0)]));
        let base = match base {
            Some(l) => orient_line(l, seg_dir),
            None => Line {
                p: q[i],
                d: {
                    let l = (seg_dir[0] * seg_dir[0] + seg_dir[1] * seg_dir[1]).sqrt();
                    if l < 1e-9 {
                        [1.0, 0.0]
                    } else {
                        [seg_dir[0] / l, seg_dir[1] / l]
                    }
                },
            },
        };
        lines.push(base);
    }

    // --- 2. Refine each line with the component's full-width pixels whose
    // nearest segment is this run and which sit in its interior (avoiding the
    // corners) inside a tube around the run. Each pixel is weighted by its
    // soft trace-ness score (an anti-aliased coverage estimate), so the fuzzy
    // mask edge is averaged symmetrically and the line is centred on the trace
    // to sub-pixel accuracy, cancelling the off-centre bias thinning can leave
    // for even-width traces.
    let mut pixel_buckets: Vec<Vec<([f32; 2], f32)>> = vec![Vec::new(); m];
    for &(px, py) in comp_pixels {
        let pt = [px as f32 + 0.5, py as f32 + 0.5];
        let w = scores[(py * rw + px) as usize];
        if w <= 0.02 {
            continue;
        }
        let mut best = usize::MAX;
        let mut best_d = f32::INFINITY;
        let mut best_t = 0.0f32;
        for i in 0..m {
            let (d, t) = closest_on_segment(pt, q[i], q[i + 1]);
            if d < best_d {
                best_d = d;
                best = i;
                best_t = t;
            }
        }
        if best == usize::MAX {
            continue;
        }
        let len = dist(q[best], q[best + 1]);
        if len < 1e-3 {
            continue;
        }
        let along = best_t * len;
        let margin = (0.5 * width).min(0.3 * len);
        if along >= margin && along <= len - margin && best_d <= 0.5 * width + 0.5 {
            pixel_buckets[best].push((pt, w));
        }
    }
    for i in 0..m {
        let bucket = &pixel_buckets[i];
        let len = dist(q[i], q[i + 1]);
        if bucket.len() < 6 || (bucket.len() as f32) < 0.25 * len {
            continue;
        }
        let Some(cand) = fit_tls_w(bucket) else {
            continue;
        };
        let cand = orient_line(cand, lines[i].d);
        // Sanity: the mask fit must agree with the skeleton fit in direction
        // and offset, otherwise (very short run, pad in the middle, ...) keep
        // the skeleton line.
        let dot = cand.d[0] * lines[i].d[0] + cand.d[1] * lines[i].d[1];
        // Perpendicular offset of the skeleton line centroid from the new line.
        let off = ((lines[i].p[0] - cand.p[0]) * -cand.d[1]
            + (lines[i].p[1] - cand.p[1]) * cand.d[0])
            .abs();
        if dot > 0.978 && off < 1.5 + 0.15 * width {
            lines[i] = cand;
        }
    }

    // --- 3. Assemble vertices: crisp corners from intersecting consecutive
    // fitted lines (guarded by proximity to the RDP corner), endpoints from
    // projecting the path ends onto the first/last line and extending to the
    // mask boundary.
    let guard = 2.0 + 0.35 * width + eps;
    let max_ext = 0.75 * width + 3.0;
    let mut verts: Vec<[f32; 2]> = Vec::with_capacity(m + 1);

    let first_line = lines[0];
    let start_proj = project_onto_line(sm[0], &first_line);
    verts.push(extend_endpoint(
        start_proj,
        [-first_line.d[0], -first_line.d[1]],
        comp,
        rw,
        rh,
        max_ext,
    ));
    for i in 1..m {
        let v = match intersect(&lines[i - 1], &lines[i]) {
            Some(p) if dist(p, q[i]) <= guard => p,
            _ => q[i],
        };
        verts.push(v);
    }
    let last_line = lines[m - 1];
    let end_proj = project_onto_line(sm[sm.len() - 1], &last_line);
    verts.push(extend_endpoint(
        end_proj,
        last_line.d,
        comp,
        rw,
        rh,
        max_ext,
    ));

    // --- 4. Clamp, dedupe and collapse any remaining collinear / tiny kinks.
    for v in &mut verts {
        v[0] = v[0].clamp(0.0, rw as f32);
        v[1] = v[1].clamp(0.0, rh as f32);
    }
    verts.dedup_by(|a, b| dist(*a, *b) < 0.05);
    for _ in 0..64 {
        if verts.len() < 3 {
            break;
        }
        let mut remove: Option<usize> = None;
        for i in 1..verts.len() - 1 {
            let a = verts[i - 1];
            let b = verts[i];
            let c = verts[i + 1];
            let l1 = dist(a, b);
            let l2 = dist(b, c);
            let tiny = l1 < 0.3 || l2 < 0.3;
            let collinear = if l1 > 1e-3 && l2 > 1e-3 {
                let v1 = [b[0] - a[0], b[1] - a[1]];
                let v2 = [c[0] - b[0], c[1] - b[1]];
                (v1[0] * v2[0] + v1[1] * v2[1]) / (l1 * l2) > 0.997_56 // < ~4 deg
            } else {
                false
            };
            if tiny || collinear {
                remove = Some(i);
                break;
            }
        }
        match remove {
            Some(i) => {
                verts.remove(i);
            }
            None => break,
        }
    }
    verts.dedup_by(|a, b| dist(*a, *b) < 0.05);
    if verts.len() < 2 {
        verts = vec![start_proj, end_proj];
    }
    verts
}
