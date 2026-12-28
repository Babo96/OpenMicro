//! Small 3x3 homogeneous-matrix helpers for 2D affine / similarity transforms.
//!
//! Matrices are row-major and map `(x, y, 1)` column vectors, i.e.
//! `x' = m[0][0]*x + m[0][1]*y + m[0][2]`, `y' = m[1][0]*x + m[1][1]*y + m[1][2]`,
//! with the last row fixed to `[0, 0, 1]`.

/// 3x3 affine transform in row-major order.
pub type Mat3 = [[f64; 3]; 3];

/// Identity transform.
pub const IDENTITY: Mat3 = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

/// Similarity transform `p -> scale * R(theta) * p + (tx, ty)`.
///
/// `theta` is in radians; positive angles rotate from +x towards +y (which is
/// "clockwise" on screen because image y grows downwards).
pub(crate) fn similarity(scale: f64, theta: f64, tx: f64, ty: f64) -> Mat3 {
    let (s, c) = theta.sin_cos();
    [
        [scale * c, -scale * s, tx],
        [scale * s, scale * c, ty],
        [0.0, 0.0, 1.0],
    ]
}

/// Matrix product `a * b` (apply `b` first, then `a`).
pub(crate) fn mul(a: &Mat3, b: &Mat3) -> Mat3 {
    let mut out = [[0.0; 3]; 3];
    for (r, row) in out.iter_mut().enumerate() {
        for (c, cell) in row.iter_mut().enumerate() {
            *cell = a[r][0] * b[0][c] + a[r][1] * b[1][c] + a[r][2] * b[2][c];
        }
    }
    out
}

/// Apply the affine part of `m` to a point.
#[inline]
pub(crate) fn apply(m: &Mat3, x: f64, y: f64) -> (f64, f64) {
    (
        m[0][0] * x + m[0][1] * y + m[0][2],
        m[1][0] * x + m[1][1] * y + m[1][2],
    )
}

/// True when every entry is finite.
pub(crate) fn is_finite(m: &Mat3) -> bool {
    m.iter().flatten().all(|v| v.is_finite())
}

/// Invert an affine 3x3 (last row `[0, 0, 1]`). Returns `None` if singular or
/// non-finite.
pub(crate) fn invert_affine(m: &Mat3) -> Option<Mat3> {
    let det = m[0][0] * m[1][1] - m[0][1] * m[1][0];
    if !det.is_finite() || det.abs() < 1e-12 {
        return None;
    }
    let i00 = m[1][1] / det;
    let i01 = -m[0][1] / det;
    let i10 = -m[1][0] / det;
    let i11 = m[0][0] / det;
    let inv = [
        [i00, i01, -(i00 * m[0][2] + i01 * m[1][2])],
        [i10, i11, -(i10 * m[0][2] + i11 * m[1][2])],
        [0.0, 0.0, 1.0],
    ];
    if is_finite(&inv) {
        Some(inv)
    } else {
        None
    }
}

/// Translation component of the transform.
pub(crate) fn translation(m: &Mat3) -> (f64, f64) {
    (m[0][2], m[1][2])
}

/// Rotation angle (degrees) of the transform's first column.
pub(crate) fn rotation_deg(m: &Mat3) -> f64 {
    m[1][0].atan2(m[0][0]).to_degrees()
}

/// Uniform scale factor (norm of the transform's first column).
pub(crate) fn scale_of(m: &Mat3) -> f64 {
    (m[0][0] * m[0][0] + m[1][0] * m[1][0]).sqrt()
}

/// Pure translation transform.
pub(crate) fn translation_mat(tx: f64, ty: f64) -> Mat3 {
    [[1.0, 0.0, tx], [0.0, 1.0, ty], [0.0, 0.0, 1.0]]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inverse_roundtrip() {
        let m = similarity(1.2, 0.3, 14.0, -9.0);
        let inv = invert_affine(&m).unwrap();
        let (x, y) = apply(&m, 3.0, 7.0);
        let (x2, y2) = apply(&inv, x, y);
        assert!((x2 - 3.0).abs() < 1e-9 && (y2 - 7.0).abs() < 1e-9);
        let p = mul(&m, &inv);
        assert!((p[0][0] - 1.0).abs() < 1e-9 && p[0][1].abs() < 1e-9 && p[1][0].abs() < 1e-9);
    }
}
