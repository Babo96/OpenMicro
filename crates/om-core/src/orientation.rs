//! Image orientation (rotation in 90° steps + horizontal/vertical mirroring).
//!
//! Order of operations: mirror horizontally/vertically first, then rotate
//! clockwise. All coordinate helpers use continuous image coordinates where
//! the image spans `[0, width] x [0, height]` (the same convention as canvas
//! overlay geometry). Pixel helpers use integer pixel indices.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ImageOrientation {
    /// Clockwise rotation in degrees: 0, 90, 180 or 270.
    pub rotation_deg: u16,
    /// Mirror left ↔ right (applied before rotation).
    pub mirror_h: bool,
    /// Mirror top ↔ bottom (applied before rotation).
    pub mirror_v: bool,
}

impl Default for ImageOrientation {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl ImageOrientation {
    pub const IDENTITY: Self = Self {
        rotation_deg: 0,
        mirror_h: false,
        mirror_v: false,
    };

    /// Normalise rotation to one of 0/90/180/270 (nearest lower multiple of 90).
    pub fn normalized(mut self) -> Self {
        self.rotation_deg = (self.rotation_deg / 90 * 90) % 360;
        self
    }

    pub fn is_identity(&self) -> bool {
        self.normalized() == Self::IDENTITY
    }

    pub fn with_rotation(mut self, deg: u16) -> Self {
        self.rotation_deg = deg % 360;
        self.normalized()
    }

    pub fn with_mirror_h(mut self, on: bool) -> Self {
        self.mirror_h = on;
        self.normalized()
    }

    pub fn with_mirror_v(mut self, on: bool) -> Self {
        self.mirror_v = on;
        self.normalized()
    }

    pub fn rotated_cw(self) -> Self {
        self.with_rotation((self.normalized().rotation_deg + 90) % 360)
    }

    pub fn rotated_ccw(self) -> Self {
        let r = self.normalized().rotation_deg;
        self.with_rotation((r + 270) % 360)
    }

    /// True when the orientation swaps width and height (90°/270°).
    pub fn swaps_axes(&self) -> bool {
        matches!(self.normalized().rotation_deg, 90 | 270)
    }

    /// Output dimensions after applying the orientation.
    pub fn output_size(&self, width: u32, height: u32) -> (u32, u32) {
        if self.swaps_axes() {
            (height, width)
        } else {
            (width, height)
        }
    }

    /// Map a continuous point in raw image coordinates `[0..w] x [0..h]` to the
    /// oriented image coordinates `[0..out_w] x [0..out_h]`.
    pub fn point_to_oriented(&self, p: [f32; 2], raw_w: u32, raw_h: u32) -> [f32; 2] {
        let o = self.normalized();
        let (w, h) = (raw_w as f32, raw_h as f32);
        let (mut x, mut y) = (p[0], p[1]);
        if o.mirror_h {
            x = w - x;
        }
        if o.mirror_v {
            y = h - y;
        }
        match o.rotation_deg {
            0 => [x, y],
            90 => [h - y, x],
            180 => [w - x, h - y],
            270 => [y, w - x],
            _ => [x, y],
        }
    }

    /// Map a continuous point in oriented image coordinates back to raw image
    /// coordinates `[0..raw_w] x [0..raw_h]`.
    pub fn point_to_raw(&self, p: [f32; 2], raw_w: u32, raw_h: u32) -> [f32; 2] {
        let o = self.normalized();
        let (w, h) = (raw_w as f32, raw_h as f32);
        let (ox, oy) = (p[0], p[1]);
        let (mut x, mut y) = match o.rotation_deg {
            0 => (ox, oy),
            90 => (oy, h - ox),
            180 => (w - ox, h - oy),
            270 => (w - oy, ox),
            _ => (ox, oy),
        };
        if o.mirror_h {
            x = w - x;
        }
        if o.mirror_v {
            y = h - y;
        }
        [x, y]
    }

    /// Transform an axis-aligned direction vector (label offsets etc.).
    pub fn vector_to_oriented(&self, v: [f32; 2]) -> [f32; 2] {
        // The linear part of point_to_oriented, obtained by mapping around origin.
        // Use a unit raw image so no translation leaks in after subtracting.
        let a = self.point_to_oriented([0.0, 0.0], 0, 0);
        let b = self.point_to_oriented([v[0], v[1]], 0, 0);
        [b[0] - a[0], b[1] - a[1]]
    }

    /// Apply orientation to a tightly packed RGBA8 buffer.
    ///
    /// Returns `(new_rgba, out_width, out_height)`. Identity input is copied
    /// unchanged; callers may skip this call for identity.
    pub fn apply_rgba(&self, width: u32, height: u32, rgba: &[u8]) -> (Vec<u8>, u32, u32) {
        let o = self.normalized();
        let (w, h) = (width as usize, height as usize);
        let expected = w.saturating_mul(h).saturating_mul(4);
        if o.is_identity() || w == 0 || h == 0 || rgba.len() < expected {
            return (rgba[..rgba.len().min(expected)].to_vec(), width, height);
        }
        let (ow, oh) = if o.swaps_axes() { (h, w) } else { (w, h) };
        let mut out = vec![0u8; expected];
        for y in 0..h {
            let my = if o.mirror_v { h - 1 - y } else { y };
            for x in 0..w {
                let mx = if o.mirror_h { w - 1 - x } else { x };
                let (dx, dy) = match o.rotation_deg {
                    90 => (h - 1 - my, mx),
                    180 => (w - 1 - mx, h - 1 - my),
                    270 => (my, w - 1 - mx),
                    _ => (mx, my),
                };
                let si = (y * w + x) * 4;
                let di = (dy * ow + dx) * 4;
                out[di..di + 4].copy_from_slice(&rgba[si..si + 4]);
            }
        }
        (out, ow as u32, oh as u32)
    }

    /// Short human-readable label, e.g. `"Normal"`, `"90° CW · Mirror H"`.
    pub fn label(&self) -> String {
        let o = self.normalized();
        if o.is_identity() {
            return "Normal".to_string();
        }
        let mut parts = Vec::new();
        if o.rotation_deg != 0 {
            parts.push(format!("{}° CW", o.rotation_deg));
        }
        if o.mirror_h {
            parts.push("Mirror H".to_string());
        }
        if o.mirror_v {
            parts.push("Mirror V".to_string());
        }
        parts.join(" · ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_orientations() -> Vec<ImageOrientation> {
        let mut v = Vec::new();
        for rot in [0, 90, 180, 270] {
            for mh in [false, true] {
                for mv in [false, true] {
                    v.push(ImageOrientation {
                        rotation_deg: rot,
                        mirror_h: mh,
                        mirror_v: mv,
                    });
                }
            }
        }
        v
    }

    /// Reference implementation of the pixel mapping used to verify apply_rgba
    /// against the continuous coordinate helpers.
    fn map_point_reference(o: ImageOrientation, p: [f32; 2], w: u32, h: u32) -> [f32; 2] {
        let (mut x, mut y) = (p[0], p[1]);
        let (wf, hf) = (w as f32, h as f32);
        if o.mirror_h {
            x = wf - x;
        }
        if o.mirror_v {
            y = hf - y;
        }
        match o.rotation_deg {
            0 => [x, y],
            90 => [hf - y, x],
            180 => [wf - x, hf - y],
            270 => [y, wf - x],
            _ => unreachable!(),
        }
    }

    #[test]
    fn output_sizes() {
        assert_eq!(ImageOrientation::IDENTITY.output_size(640, 480), (640, 480));
        let r90 = ImageOrientation::IDENTITY.with_rotation(90);
        assert_eq!(r90.output_size(640, 480), (480, 640));
        assert_eq!(r90.rotated_cw().output_size(640, 480), (640, 480));
        assert_eq!(r90.rotated_ccw().output_size(640, 480), (640, 480));
        let mh = ImageOrientation::IDENTITY.with_mirror_h(true);
        assert_eq!(mh.output_size(640, 480), (640, 480));
        assert!(!mh.swaps_axes());
    }

    #[test]
    fn point_roundtrip_all_orientations() {
        let (w, h) = (640u32, 480u32);
        let samples = [
            [0.0, 0.0],
            [640.0, 0.0],
            [0.0, 480.0],
            [640.0, 480.0],
            [123.4, 56.7],
            [600.25, 400.75],
        ];
        for o in all_orientations() {
            for p in samples {
                let q = o.point_to_oriented(p, w, h);
                let (ow, oh) = o.output_size(w, h);
                assert!(
                    q[0] >= -1e-3 && q[0] <= ow as f32 + 1e-3 && q[1] >= -1e-3 && q[1] <= oh as f32 + 1e-3,
                    "orientation {o:?} mapped {p:?} to {q:?} outside {ow}x{oh}"
                );
                let back = o.point_to_raw(q, w, h);
                assert!((back[0] - p[0]).abs() < 1e-3 && (back[1] - p[1]).abs() < 1e-3, "{o:?}: {p:?} -> {q:?} -> {back:?}");
            }
        }
    }

    #[test]
    fn pixel_mapping_matches_continuous_points() {
        // 3x2 image with unique pixel ids (centre verification for all orientations).
        let (w, h) = (3u32, 2u32);
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                let id = (y * w + x) as u8;
                rgba[i] = id;
                rgba[i + 1] = id;
                rgba[i + 2] = id;
                rgba[i + 3] = 255;
            }
        }
        for o in all_orientations() {
            let (out, ow, oh) = o.apply_rgba(w, h, &rgba);
            assert_eq!((ow, oh), o.output_size(w, h));
            for y in 0..h {
                for x in 0..w {
                    let src_id = ((y * w + x) * 4) as usize;
                    let centre = [x as f32 + 0.5, y as f32 + 0.5];
                    let dst = map_point_reference(o, centre, w, h);
                    let dx = (dst[0] - 0.5).round() as u32;
                    let dy = (dst[1] - 0.5).round() as u32;
                    let di = ((dy * ow + dx) * 4) as usize;
                    assert_eq!(
                        out[di], rgba[src_id],
                        "orientation {o:?}: raw pixel ({x},{y}) expected at ({dx},{dy})"
                    );
                }
            }
        }
    }

    #[test]
    fn rotate_90_cw_corners() {
        // 2x1 image: [A, B] -> rotate 90 CW -> column [A; B]? 90 CW maps top-left to top-right,
        // so 1x2 output is [A, B] vertically (A top, B bottom).
        let rgba = [
            255, 0, 0, 255, // A red
            0, 255, 0, 255, // B green
        ];
        let o = ImageOrientation::IDENTITY.with_rotation(90);
        let (out, ow, oh) = o.apply_rgba(2, 1, &rgba);
        assert_eq!((ow, oh), (1, 2));
        assert_eq!(&out[0..4], &[255, 0, 0, 255]); // top = A
        assert_eq!(&out[4..8], &[0, 255, 0, 255]); // bottom = B
    }

    #[test]
    fn mirror_and_labels() {
        let mut o = ImageOrientation::IDENTITY;
        assert!(o.is_identity());
        assert_eq!(o.label(), "Normal");
        o = o.with_mirror_h(true);
        assert_eq!(o.label(), "Mirror H");
        let m = o.apply_rgba(2, 1, &[255, 0, 0, 255, 0, 255, 0, 255]);
        assert_eq!(&m.0[0..4], &[0, 255, 0, 255]);
        assert_eq!(&m.0[4..8], &[255, 0, 0, 255]);
        o = o.with_rotation(270);
        assert_eq!(o.label(), "270° CW · Mirror H");
        assert!(o.swaps_axes());
        assert_eq!(o.normalized().rotation_deg, 270);
        assert_eq!(ImageOrientation::IDENTITY.with_rotation(450).rotation_deg, 90);
    }
}
