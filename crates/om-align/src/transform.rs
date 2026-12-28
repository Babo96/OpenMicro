//! Mirrored-similarity transform (back pixel -> front pixel).

use serde::{Deserialize, Serialize};

use crate::AlignError;

/// A 2-D similarity that may include a mirror reflection.
///
/// The matrix maps **back-side** pixel coordinates to **front-side** pixel
/// coordinates (continuous coordinates, pixel centres at `i + 0.5`). The last
/// row is always `[0, 0, 1]`. The linear part is
///
/// * mirrored (`det < 0`): `A = s * R(theta) * F`, with `F = diag(-1, 1)` the
///   horizontal flip,
/// * unmirrored (`det > 0`): `A = s * R(theta)`.
///
/// `translation` is the image of the origin, i.e. `matrix[..2][2]`.
/// The struct is kept in sync with `matrix`; construct via
/// [`MirrorTransform::from_params`], [`MirrorTransform::from_matrix`],
/// [`MirrorTransform::identity_mirrored`] or the methods below rather than by
/// editing fields by hand.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MirrorTransform {
    /// Row-major 3x3 affine matrix, last row `[0, 0, 1]`.
    pub matrix: [[f64; 3]; 3],
    /// Rotation in degrees, canonical range `(-180, 180]`. For mirrored
    /// transforms this is the rotation applied *after* the horizontal flip.
    pub rotation_deg: f64,
    /// Uniform scale factor (> 0).
    pub scale: f64,
    /// Translation part `(tx, ty)` = image of the origin.
    pub translation: (f64, f64),
    /// `true` when the linear part has negative determinant (mirrored).
    pub mirrored: bool,
}

fn normalize_deg(mut a: f64) -> f64 {
    a %= 360.0;
    if a > 180.0 {
        a -= 360.0;
    }
    if a <= -180.0 {
        a += 360.0;
    }
    if a == 0.0 {
        0.0
    } else {
        a
    }
}

impl MirrorTransform {
    /// Build from natural parameters: mirror (if `mirrored`), scale, rotate
    /// (degrees), translate. `translation` is the image of the origin.
    pub fn from_params(
        rotation_deg: f64,
        scale: f64,
        translation: (f64, f64),
        mirrored: bool,
    ) -> Self {
        let th = rotation_deg.to_radians();
        let (sin, cos) = th.sin_cos();
        let a = if mirrored {
            [[-scale * cos, -scale * sin], [-scale * sin, scale * cos]]
        } else {
            [[scale * cos, -scale * sin], [scale * sin, scale * cos]]
        };
        let matrix = [
            [a[0][0], a[0][1], translation.0],
            [a[1][0], a[1][1], translation.1],
            [0.0, 0.0, 1.0],
        ];
        Self {
            matrix,
            rotation_deg: normalize_deg(rotation_deg),
            scale,
            translation,
            mirrored,
        }
    }

    /// Default guess after turning a board over: horizontal flip about the
    /// board centre, i.e. `x' = front_width - x`, `y' = y`. Rotation 0,
    /// scale 1, mirrored; translation `(front_width, 0)`.
    pub fn identity_mirrored(front_width: f64) -> Self {
        Self::from_params(0.0, 1.0, (front_width, 0.0), true)
    }

    /// Plain identity (unmirrored, rotation 0, scale 1, no translation).
    pub fn identity() -> Self {
        Self::from_params(0.0, 1.0, (0.0, 0.0), false)
    }

    /// Build from a 3x3 affine matrix. Validates finite values, the last row
    /// and a non-singular linear part.
    pub fn from_matrix(matrix: [[f64; 3]; 3]) -> Result<Self, AlignError> {
        for row in &matrix {
            if row.iter().any(|v| !v.is_finite()) {
                return Err(AlignError::InvalidInput(
                    "transform matrix contains non-finite values".into(),
                ));
            }
        }
        let last = matrix[2];
        if (last[0]).abs() > 1e-9 || (last[1]).abs() > 1e-9 || (last[2] - 1.0).abs() > 1e-9 {
            return Err(AlignError::InvalidInput(
                "transform matrix last row must be [0, 0, 1]".into(),
            ));
        }
        let (a, b) = (matrix[0][0], matrix[0][1]);
        let (c, d) = (matrix[1][0], matrix[1][1]);
        let det = a * d - b * c;
        let abs_det = det.abs();
        if !abs_det.is_finite() || abs_det < 1e-15 {
            return Err(AlignError::SingularTransform);
        }
        let scale = abs_det.sqrt();
        if !scale.is_finite() || scale <= 0.0 {
            return Err(AlignError::SingularTransform);
        }
        let mirrored = det < 0.0;
        let rotation_deg = if mirrored {
            // A = s[[-cos, -sin],[-sin, cos]] -> cos = -a/s, sin = -b/s
            normalize_deg((-b / scale).atan2(-a / scale).to_degrees())
        } else {
            normalize_deg((c / scale).atan2(a / scale).to_degrees())
        };
        if !rotation_deg.is_finite() {
            return Err(AlignError::SingularTransform);
        }
        Ok(Self {
            matrix,
            rotation_deg,
            scale,
            translation: (matrix[0][2], matrix[1][2]),
            mirrored,
        })
    }

    /// Map a back-side point to front-side coordinates.
    #[inline]
    pub fn apply(&self, p: [f64; 2]) -> [f64; 2] {
        let m = &self.matrix;
        [
            m[0][0] * p[0] + m[0][1] * p[1] + m[0][2],
            m[1][0] * p[0] + m[1][1] * p[1] + m[1][2],
        ]
    }

    /// Map a direction (vector, ignoring translation).
    #[inline]
    pub fn apply_vector(&self, v: [f64; 2]) -> [f64; 2] {
        let m = &self.matrix;
        [
            m[0][0] * v[0] + m[0][1] * v[1],
            m[1][0] * v[0] + m[1][1] * v[1],
        ]
    }

    /// Determinant of the linear part: negative when mirrored, positive
    /// otherwise; `scale^2` in absolute value.
    pub fn determinant(&self) -> f64 {
        let m = &self.matrix;
        m[0][0] * m[1][1] - m[0][1] * m[1][0]
    }

    /// Inverse transform (front -> back).
    pub fn invert(&self) -> Result<Self, AlignError> {
        let m = &self.matrix;
        let (a, b) = (m[0][0], m[0][1]);
        let (c, d) = (m[1][0], m[1][1]);
        let det = a * d - b * c;
        if !det.is_finite() || det.abs() < 1e-15 {
            return Err(AlignError::SingularTransform);
        }
        let ia = d / det;
        let ib = -b / det;
        let ic = -c / det;
        let id = a / det;
        let (tx, ty) = (m[0][2], m[1][2]);
        let itx = -(ia * tx + ib * ty);
        let ity = -(ic * tx + id * ty);
        Self::from_matrix([[ia, ib, itx], [ic, id, ity], [0.0, 0.0, 1.0]])
    }

    /// Composition `self ∘ other`: apply `other` first, then `self`.
    pub fn compose(&self, other: &Self) -> Self {
        let a = &self.matrix;
        let b = &other.matrix;
        let mut m = [[0.0; 3]; 3];
        for (i, row) in m.iter_mut().enumerate() {
            for (j, cell) in row.iter_mut().enumerate() {
                *cell = (0..3).map(|k| a[i][k] * b[k][j]).sum();
            }
        }
        Self::from_matrix(m).unwrap_or_else(|_| self.clone())
    }
}

/// Closed-form least-squares similarity (Umeyama/Procrustes in complex form)
/// mapping `src` points onto `dst` points, with optional mirror
/// (`F = diag(-1, 1)`). Returns `None` when the source cloud is degenerate.
pub(crate) fn solve_similarity(
    src: &[[f64; 2]],
    dst: &[[f64; 2]],
    mirrored: bool,
) -> Option<MirrorTransform> {
    let n = src.len();
    if n < 2 || dst.len() != n {
        return None;
    }
    let mut ms = [0.0f64; 2];
    let mut md = [0.0f64; 2];
    for i in 0..n {
        ms[0] += src[i][0];
        ms[1] += src[i][1];
        md[0] += dst[i][0];
        md[1] += dst[i][1];
    }
    let nf = n as f64;
    ms[0] /= nf;
    ms[1] /= nf;
    md[0] /= nf;
    md[1] /= nf;

    let mut dot = 0.0;
    let mut cross = 0.0;
    let mut norm = 0.0;
    for i in 0..n {
        let sx = src[i][0] - ms[0];
        let sy = src[i][1] - ms[1];
        // Mirror first: F(x, y) = (-x, y).
        let (fx, fy) = if mirrored { (-sx, sy) } else { (sx, sy) };
        let dx = dst[i][0] - md[0];
        let dy = dst[i][1] - md[1];
        dot += fx * dx + fy * dy;
        cross += fx * dy - fy * dx;
        norm += fx * fx + fy * fy;
    }
    if !norm.is_finite() || norm <= 1e-9 {
        return None;
    }
    let a_re = dot / norm; // s * cos(theta)
    let a_im = cross / norm; // s * sin(theta)
    let scale = (a_re * a_re + a_im * a_im).sqrt();
    if !scale.is_finite() || scale < 1e-12 {
        return None;
    }
    let rot = a_im.atan2(a_re).to_degrees();
    // Linear part for mirrored: A = [[-a_re, -a_im], [-a_im, a_re]].
    let t = if mirrored {
        [
            md[0] - (-a_re * ms[0] - a_im * ms[1]),
            md[1] - (-a_im * ms[0] + a_re * ms[1]),
        ]
    } else {
        [
            md[0] - (a_re * ms[0] - a_im * ms[1]),
            md[1] - (a_im * ms[0] + a_re * ms[1]),
        ]
    };
    let tr = MirrorTransform::from_params(rot, scale, (t[0], t[1]), mirrored);
    if tr.matrix.iter().flatten().any(|v| !v.is_finite()) {
        return None;
    }
    Some(tr)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_close(a: f64, b: f64, eps: f64) {
        assert!((a - b).abs() <= eps, "{a} vs {b}");
    }

    #[test]
    fn mirrored_identity_and_roundtrip() {
        let t = MirrorTransform::identity_mirrored(1000.0);
        assert!(t.mirrored);
        assert!(t.determinant() < 0.0);
        let p = t.apply([120.0, 80.0]);
        assert_close(p[0], 880.0, 1e-9);
        assert_close(p[1], 80.0, 1e-9);
        let inv = t.invert().unwrap();
        let q = inv.apply(p);
        assert_close(q[0], 120.0, 1e-9);
        assert_close(q[1], 80.0, 1e-9);
    }

    #[test]
    fn from_params_roundtrip() {
        for &mirrored in &[true, false] {
            for &rot in &[-170.0, -90.0, -23.5, 0.0, 33.0, 180.0] {
                let t = MirrorTransform::from_params(rot, 1.07, (321.0, -45.0), mirrored);
                let p = t.apply([17.0, 29.0]);
                let m = MirrorTransform::from_matrix(t.matrix).unwrap();
                assert_eq!(m.mirrored, mirrored);
                assert_close(m.scale, 1.07, 1e-9);
                assert_close(m.rotation_deg, rot, 1e-7);
                let q = m.apply([17.0, 29.0]);
                assert_close(q[0], p[0], 1e-7);
                assert_close(q[1], p[1], 1e-7);
                // invert ∘ transform = identity
                let back = t.invert().unwrap().apply(p);
                assert_close(back[0], 17.0, 1e-7);
                assert_close(back[1], 29.0, 1e-7);
            }
        }
    }

    #[test]
    fn compose_order() {
        let a = MirrorTransform::from_params(10.0, 1.1, (5.0, 7.0), true);
        let b = MirrorTransform::from_params(-4.0, 0.95, (-3.0, 2.0), false);
        let p = [42.0, -11.0];
        let via_compose = a.compose(&b).apply(p);
        let via_seq = a.apply(b.apply(p));
        assert_close(via_compose[0], via_seq[0], 1e-9);
        assert_close(via_compose[1], via_seq[1], 1e-9);
    }

    #[test]
    fn solve_similarity_exact() {
        let gt = MirrorTransform::from_params(37.0, 1.03, (110.0, 60.0), true);
        let src = [
            [10.0, 20.0],
            [300.0, 40.0],
            [150.0, 280.0],
            [410.0, 310.0],
            [55.0, 190.0],
        ];
        let dst: Vec<[f64; 2]> = src.iter().map(|&p| gt.apply(p)).collect();
        let est = solve_similarity(&src, &dst, true).unwrap();
        assert!(est.mirrored);
        assert_close(est.scale, gt.scale, 1e-9);
        assert_close(est.rotation_deg, gt.rotation_deg, 1e-7);
        for i in 0..src.len() {
            let q = est.apply(src[i]);
            assert_close(q[0], dst[i][0], 1e-7);
            assert_close(q[1], dst[i][1], 1e-7);
        }
        // degenerate source
        assert!(solve_similarity(&[[1.0, 1.0], [1.0, 1.0]], &dst[..2], true).is_none());
    }
}
