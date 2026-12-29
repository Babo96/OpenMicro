//! Zhang-Suen thinning and straightest-continuation centreline walking.
//!
//! The trace mask is reduced to a 1-px 8-connected skeleton (on the component
//! bounding box), turned into a neighbour graph with diagonal-triangle
//! ambiguity removed, and walked from the skeleton pixel nearest the click in
//! both directions. At junctions the walk continues in the direction most
//! aligned with the recent travel direction, so a click on a trunk follows the
//! trunk straight through rather than turning into a branch.

/// Below this alignment (dot product of unit step and travel direction) the
/// walk stops instead of making a hairpin turn into a dead-end branch.
const MIN_CONTINUE: f32 = -0.25;

/// Zhang-Suen thinning in place: `mask` is `w*h`, `true` = foreground.
///
/// Only active foreground pixels are scanned each iteration, so the cost is
/// proportional to the mask area times the number of erosion layers. Thin
/// (1-px) lines are preserved by the standard transition-count condition.
pub fn thin(mask: &mut [bool], w: usize, h: usize) {
    if w < 3 || h < 3 {
        return;
    }
    let mut active: Vec<usize> = (0..w * h).filter(|&i| mask[i]).collect();
    if active.is_empty() {
        return;
    }
    let mut del: Vec<usize> = Vec::new();
    loop {
        let mut removed_any = false;
        for step in 0..2u8 {
            del.clear();
            for &idx in &active {
                if should_delete(mask, w, h, idx, step) {
                    del.push(idx);
                }
            }
            if !del.is_empty() {
                removed_any = true;
                for &idx in &del {
                    mask[idx] = false;
                }
                active.retain(|&i| mask[i]);
                if active.is_empty() {
                    return;
                }
            }
        }
        if !removed_any {
            break;
        }
    }
}

#[inline]
fn should_delete(mask: &[bool], w: usize, h: usize, idx: usize, step: u8) -> bool {
    let x = idx % w;
    let y = idx / w;
    // P2..P9 = N, NE, E, SE, S, SW, W, NW
    let at = |dx: isize, dy: isize| -> u8 {
        let nx = x as isize + dx;
        let ny = y as isize + dy;
        if nx < 0 || ny < 0 || nx >= w as isize || ny >= h as isize {
            return 0;
        }
        u8::from(mask[ny as usize * w + nx as usize])
    };
    let p2 = at(0, -1);
    let p3 = at(1, -1);
    let p4 = at(1, 0);
    let p5 = at(1, 1);
    let p6 = at(0, 1);
    let p7 = at(-1, 1);
    let p8 = at(-1, 0);
    let p9 = at(-1, -1);
    let p = [p2, p3, p4, p5, p6, p7, p8, p9];
    let b: u8 = p.iter().sum();
    if !(2..=6).contains(&b) {
        return false;
    }
    // Number of 0->1 transitions in P2,P3,...,P9,P2 must be exactly 1.
    let mut a = 0u8;
    for i in 0..8 {
        if p[i] == 0 && p[(i + 1) % 8] == 1 {
            a += 1;
        }
    }
    if a != 1 {
        return false;
    }
    if step == 0 {
        p2 * p4 * p6 == 0 && p4 * p6 * p8 == 0
    } else {
        p2 * p4 * p8 == 0 && p2 * p6 * p8 == 0
    }
}

/// 8-neighbours of `(x, y)` that are skeleton pixels, excluding the diagonal
/// of any filled triangle: a diagonal edge is skipped when either shared
/// orthogonal neighbour is also skeleton, so orthogonal chains do not look
/// like junctions.
fn neighbours(
    skel: &[bool],
    w: usize,
    h: usize,
    x: usize,
    y: usize,
    out: &mut Vec<(usize, usize)>,
) {
    out.clear();
    let on = |xx: isize, yy: isize| -> bool {
        xx >= 0
            && yy >= 0
            && (xx as usize) < w
            && (yy as usize) < h
            && skel[yy as usize * w + xx as usize]
    };
    for dy in -1isize..=1 {
        for dx in -1isize..=1 {
            if dx == 0 && dy == 0 {
                continue;
            }
            let nx = x as isize + dx;
            let ny = y as isize + dy;
            if !on(nx, ny) {
                continue;
            }
            if dx != 0
                && dy != 0
                && (on(x as isize + dx, y as isize) || on(x as isize, y as isize + dy))
            {
                continue;
            }
            out.push((nx as usize, ny as usize));
        }
    }
}

/// Walk one arm from `start` through `first`, always taking the unvisited
/// neighbour most aligned with the travel direction of the last few steps.
#[allow(clippy::too_many_arguments)]
fn walk_arm(
    skel: &[bool],
    w: usize,
    h: usize,
    start: (usize, usize),
    first: (usize, usize),
    visited: &mut [bool],
    cands: &mut Vec<(usize, usize)>,
    max_points: usize,
) -> Vec<(usize, usize)> {
    visited[start.1 * w + start.0] = true;
    visited[first.1 * w + first.0] = true;
    let mut path = vec![start, first];
    let mut cur = first;
    while path.len() < max_points {
        neighbours(skel, w, h, cur.0, cur.1, cands);
        // Travel direction from a point a few steps back (smoothed heading).
        let ref_idx = path.len().saturating_sub(5);
        let refp = path[ref_idx];
        let mut travel = [cur.0 as f32 - refp.0 as f32, cur.1 as f32 - refp.1 as f32];
        let tl = (travel[0] * travel[0] + travel[1] * travel[1]).sqrt();
        if tl < 1e-6 {
            let pp = path[path.len() - 2];
            travel = [cur.0 as f32 - pp.0 as f32, cur.1 as f32 - pp.1 as f32];
        } else {
            travel = [travel[0] / tl, travel[1] / tl];
        }
        let mut best: Option<(usize, usize)> = None;
        let mut best_score = -2.0f32;
        for &nb in cands.iter() {
            if visited[nb.1 * w + nb.0] {
                continue;
            }
            let step = [nb.0 as f32 - cur.0 as f32, nb.1 as f32 - cur.1 as f32];
            let sl = (step[0] * step[0] + step[1] * step[1]).sqrt();
            let score = (step[0] * travel[0] + step[1] * travel[1]) / sl;
            if score > best_score {
                best_score = score;
                best = Some(nb);
            }
        }
        match best {
            Some(nb) if best_score >= MIN_CONTINUE => {
                visited[nb.1 * w + nb.0] = true;
                path.push(nb);
                cur = nb;
            }
            _ => break,
        }
    }
    path
}

/// Direction of an arm leaving `start` through `first`, estimated by walking a
/// few pixels along the straightest continuation and taking the displacement
/// from `start`. Used to pick the most opposed pair of arms when the click
/// lands on a junction, where thinning can turn the junction into a small
/// diamond (a local zig-zag that immediate neighbour directions misread).
fn arm_heading(
    skel: &[bool],
    w: usize,
    h: usize,
    start: (usize, usize),
    first: (usize, usize),
    cands: &mut Vec<(usize, usize)>,
) -> [f32; 2] {
    let mut visited = vec![false; w * h];
    let path = walk_arm(skel, w, h, start, first, &mut visited, cands, 8);
    let end = *path.last().unwrap_or(&first);
    let dx = end.0 as f32 - start.0 as f32;
    let dy = end.1 as f32 - start.1 as f32;
    let l = (dx * dx + dy * dy).sqrt();
    if l < 1e-6 {
        let fx = first.0 as f32 - start.0 as f32;
        let fy = first.1 as f32 - start.1 as f32;
        let fl = (fx * fx + fy * fy).sqrt();
        return [fx / fl, fy / fl];
    }
    [dx / l, dy / l]
}

/// Extract the centreline path through the skeleton pixel nearest the click.
///
/// `skel` is the thinned mask on the crop (`cw*ch`); `origin` is the crop's
/// position in the reduced image; `click_crop` is the click in crop
/// coordinates. Returned points are reduced-image coordinates with the
/// pixel-centre (+0.5) convention. Returns `None` when the skeleton is empty.
pub fn trace_centreline(
    skel: &[bool],
    cw: usize,
    ch: usize,
    click_crop: [f32; 2],
    origin: (u32, u32),
) -> Option<Vec<[f32; 2]>> {
    // Nearest skeleton pixel to the click (tie-break: top-most, then left-most
    // for determinism).
    let mut start: Option<(usize, usize)> = None;
    let mut best_d2 = f32::INFINITY;
    for y in 0..ch {
        for x in 0..cw {
            if !skel[y * cw + x] {
                continue;
            }
            let dx = x as f32 + 0.5 - click_crop[0];
            let dy = y as f32 + 0.5 - click_crop[1];
            let d2 = dx * dx + dy * dy;
            if d2 < best_d2 - 1e-6 {
                best_d2 = d2;
                start = Some((x, y));
            }
        }
    }
    let start = start?;

    let mut cands: Vec<(usize, usize)> = Vec::with_capacity(8);
    neighbours(skel, cw, ch, start.0, start.1, &mut cands);
    let nb = cands.clone();

    let to_reduced = |p: (usize, usize)| -> [f32; 2] {
        [
            p.0 as f32 + origin.0 as f32 + 0.5,
            p.1 as f32 + origin.1 as f32 + 0.5,
        ]
    };

    if nb.is_empty() {
        return Some(vec![to_reduced(start)]);
    }

    // Choose the two arms leaving the start pixel.
    let mut arms: Vec<(usize, usize)> = Vec::new(); // first neighbour of each arm
    if nb.len() == 1 {
        arms.push(nb[0]);
    } else if nb.len() == 2 {
        arms.push(nb[0]);
        arms.push(nb[1]);
    } else {
        // Junction / pad start: pick the most opposed pair of arms, judged by
        // each arm's heading a few pixels out (robust to the small diamond
        // thinning leaves at a T junction).
        let headings: Vec<[f32; 2]> = nb
            .iter()
            .map(|&first| arm_heading(skel, cw, ch, start, first, &mut cands))
            .collect();
        let mut best = (0usize, 1usize);
        let mut best_opp = f32::NEG_INFINITY;
        for i in 0..nb.len() {
            for j in (i + 1)..nb.len() {
                let a = headings[i];
                let b = headings[j];
                let opp = -(a[0] * b[0] + a[1] * b[1]);
                if opp > best_opp {
                    best_opp = opp;
                    best = (i, j);
                }
            }
        }
        arms.push(nb[best.0]);
        arms.push(nb[best.1]);
    }

    let zero = vec![false; cw * ch];
    let max_points = 4 * (cw + ch) + 16;
    let mut paths: Vec<Vec<(usize, usize)>> = Vec::with_capacity(arms.len());
    for &first in &arms {
        let mut visited = zero.clone();
        paths.push(walk_arm(
            skel,
            cw,
            ch,
            start,
            first,
            &mut visited,
            &mut cands,
            max_points,
        ));
    }

    let mut full: Vec<(usize, usize)> = Vec::new();
    if paths.len() == 2 {
        // Reverse the first arm (excluding the start pixel), then the start,
        // then the second arm (excluding the start pixel).
        for &p in paths[0].iter().skip(1).rev() {
            full.push(p);
        }
        full.push(start);
        for &p in paths[1].iter().skip(1) {
            full.push(p);
        }
    } else {
        full = paths.remove(0);
    }
    Some(full.into_iter().map(to_reduced).collect())
}
