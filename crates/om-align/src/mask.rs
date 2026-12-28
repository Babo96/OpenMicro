//! Board silhouette segmentation from the background.

use serde::{Deserialize, Serialize};

use crate::image::RgbaImage;
use crate::AlignError;

/// Binary board mask at the input image's resolution.
///
/// `data` has `width * height` bytes, each `0` (background) or `255` (board).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoardMask {
    /// Mask width (same as source image).
    pub width: u32,
    /// Mask height (same as source image).
    pub height: u32,
    /// Row-major bytes, `0` = background, `255` = board.
    pub data: Vec<u8>,
}

impl BoardMask {
    /// Is `(x, y)` foreground? Out-of-bounds is background.
    #[inline]
    pub fn is_foreground(&self, x: i64, y: i64) -> bool {
        if x < 0 || y < 0 || x >= self.width as i64 || y >= self.height as i64 {
            return false;
        }
        self.data[y as usize * self.width as usize + x as usize] != 0
    }

    /// Number of foreground pixels.
    pub fn foreground_pixels(&self) -> usize {
        self.data.iter().filter(|&&v| v != 0).count()
    }

    /// Fraction of the image covered by the mask (`0..=1`).
    pub fn area_fraction(&self) -> f32 {
        if self.width == 0 || self.height == 0 {
            return 0.0;
        }
        self.foreground_pixels() as f32 / (self.width as f32 * self.height as f32)
    }
}

/// Configuration for [`detect_board_mask`].
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct MaskConfig {
    /// Minimum board area as a fraction of the image; below this (or if the
    /// foreground covers almost the whole frame) `MaskNotFound` is returned.
    /// Default `0.03`.
    pub min_area_fraction: f32,
    /// Euclidean RGB distance from the estimated background colour above
    /// which a pixel counts as foreground. Default `40.0`.
    pub background_tolerance: f32,
}

impl Default for MaskConfig {
    fn default() -> Self {
        Self {
            min_area_fraction: 0.03,
            background_tolerance: 40.0,
        }
    }
}

/// Distance from the frame edge treated as "almost the whole frame" (no
/// usable background left to segment the board from).
const MAX_FOREGROUND_FRACTION: f32 = 0.97;

/// Segment the board silhouette from a contrasting mat / desk.
///
/// 1. Estimate the background colour as the per-channel median of a border
///    band.
/// 2. Mark pixels whose Euclidean RGB distance from that colour exceeds
///    `cfg.background_tolerance` (and whose alpha is mostly opaque) as
///    foreground.
/// 3. Morphological close then open (3x3) to drop speckle and bridge gaps.
/// 4. Fill enclosed holes (flood fill of the background from the border).
/// 5. Keep only the largest 4-connected component.
///
/// Returns [`AlignError::MaskNotFound`] if the foreground is smaller than
/// `min_area_fraction` of the image or larger than 97 % (uniform image, or no
/// background visible), or if the board touches the frame on all sides.
/// Returns [`AlignError::ImageTooSmall`] for images with a side < 8 px.
pub fn detect_board_mask(image: &RgbaImage, cfg: &MaskConfig) -> Result<BoardMask, AlignError> {
    image.validate()?;
    if !cfg.min_area_fraction.is_finite()
        || !cfg.background_tolerance.is_finite()
        || cfg.background_tolerance < 0.0
        || cfg.min_area_fraction < 0.0
        || cfg.min_area_fraction >= MAX_FOREGROUND_FRACTION
    {
        return Err(AlignError::InvalidInput(
            "invalid mask config (need finite tolerance >= 0 and min_area_fraction in [0, 0.97))"
                .into(),
        ));
    }
    let (w, h) = (image.width as usize, image.height as usize);
    if image.width < 8 || image.height < 8 {
        return Err(AlignError::ImageTooSmall);
    }

    let bg = estimate_background(image);
    let tol2 = (cfg.background_tolerance as f64).powi(2);
    let mut fg = vec![0u8; w * h];
    for y in 0..h {
        for x in 0..w {
            let i = (y * w + x) * 4;
            let px = &image.rgba[i..i + 4];
            if px[3] < 128 {
                continue;
            }
            let dr = px[0] as f64 - bg[0];
            let dg = px[1] as f64 - bg[1];
            let db = px[2] as f64 - bg[2];
            if dr * dr + dg * dg + db * db > tol2 {
                fg[y * w + x] = 1;
            }
        }
    }

    // Morphological cleanup: close (dilate, erode) then open (erode, dilate).
    fg = morph(&fg, w, h, true, 1);
    fg = morph(&fg, w, h, false, 1);
    fg = morph(&fg, w, h, false, 1);
    fg = morph(&fg, w, h, true, 1);

    // Fill enclosed holes.
    fill_holes(&mut fg, w, h);

    // Largest 4-connected component.
    let mut comp = vec![0u32; w * h];
    let mut best_label = 0u32;
    let mut best_size = 0usize;
    let mut label = 0u32;
    let mut queue: Vec<usize> = Vec::new();
    for start in 0..w * h {
        if fg[start] == 0 || comp[start] != 0 {
            continue;
        }
        label += 1;
        comp[start] = label;
        queue.clear();
        queue.push(start);
        let mut head = 0;
        let mut size = 0usize;
        while head < queue.len() {
            let idx = queue[head];
            head += 1;
            size += 1;
            let x = idx % w;
            let y = idx / w;
            if x > 0 {
                let n = idx - 1;
                if fg[n] != 0 && comp[n] == 0 {
                    comp[n] = label;
                    queue.push(n);
                }
            }
            if x + 1 < w {
                let n = idx + 1;
                if fg[n] != 0 && comp[n] == 0 {
                    comp[n] = label;
                    queue.push(n);
                }
            }
            if y > 0 {
                let n = idx - w;
                if fg[n] != 0 && comp[n] == 0 {
                    comp[n] = label;
                    queue.push(n);
                }
            }
            if y + 1 < h {
                let n = idx + w;
                if fg[n] != 0 && comp[n] == 0 {
                    comp[n] = label;
                    queue.push(n);
                }
            }
        }
        if size > best_size {
            best_size = size;
            best_label = label;
        }
    }

    let total = (w * h) as f32;
    let fraction = best_size as f32 / total;
    if best_label == 0 || fraction < cfg.min_area_fraction || fraction > MAX_FOREGROUND_FRACTION {
        return Err(AlignError::MaskNotFound);
    }

    let mut data = vec![0u8; w * h];
    for i in 0..w * h {
        if comp[i] == best_label {
            data[i] = 255;
        }
    }
    Ok(BoardMask {
        width: image.width,
        height: image.height,
        data,
    })
}

/// Per-channel median of the pixels in a border band.
fn estimate_background(image: &RgbaImage) -> [f64; 3] {
    let (w, h) = (image.width as usize, image.height as usize);
    let band = (w.min(h) / 50).clamp(2, 64);
    let mut ch: [Vec<u8>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    let push = |x: usize, y: usize, ch: &mut [Vec<u8>; 3]| {
        let i = (y * w + x) * 4;
        if image.rgba[i + 3] >= 128 {
            ch[0].push(image.rgba[i]);
            ch[1].push(image.rgba[i + 1]);
            ch[2].push(image.rgba[i + 2]);
        }
    };
    for y in 0..h {
        for x in 0..w {
            if x < band || x + band >= w || y < band || y + band >= h {
                push(x, y, &mut ch);
            }
        }
    }
    let mut out = [128.0; 3];
    for c in 0..3 {
        let v = &mut ch[c];
        if v.is_empty() {
            continue;
        }
        let mid = v.len() / 2;
        v.select_nth_unstable(mid);
        out[c] = v[mid] as f64;
    }
    out
}

/// Binary morphology with a `(2*r+1)` square structuring element. `dilate`
/// true dilates (foreground grows), false erodes. Pixels outside the image
/// are treated as background (0).
pub(crate) fn morph(src: &[u8], w: usize, h: usize, dilate: bool, r: usize) -> Vec<u8> {
    let mut dst = vec![0u8; w * h];
    let ri = r as isize;
    for y in 0..h {
        for x in 0..w {
            let mut hit = if dilate { 0u8 } else { 1u8 };
            'outer: for dy in -ri..=ri {
                let yy = y as isize + dy;
                for dx in -ri..=ri {
                    let xx = x as isize + dx;
                    let v = if xx < 0 || yy < 0 || xx >= w as isize || yy >= h as isize {
                        0u8
                    } else {
                        if src[yy as usize * w + xx as usize] != 0 {
                            1
                        } else {
                            0
                        }
                    };
                    if dilate {
                        if v != 0 {
                            hit = 1;
                            break 'outer;
                        }
                    } else if v == 0 {
                        hit = 0;
                        break 'outer;
                    }
                }
            }
            dst[y * w + x] = hit;
        }
    }
    dst
}

/// Fill background regions (0) not reachable from the image border through
/// background with foreground (1).
pub(crate) fn fill_holes(data: &mut [u8], w: usize, h: usize) {
    let mut visited = vec![0u8; w * h];
    let mut queue: Vec<usize> = Vec::new();
    let push = |idx: usize, visited: &mut [u8], queue: &mut Vec<usize>| {
        if data[idx] == 0 && visited[idx] == 0 {
            visited[idx] = 1;
            queue.push(idx);
        }
    };
    for x in 0..w {
        push(x, &mut visited, &mut queue);
        push((h - 1) * w + x, &mut visited, &mut queue);
    }
    for y in 0..h {
        push(y * w, &mut visited, &mut queue);
        push(y * w + w - 1, &mut visited, &mut queue);
    }
    let mut head = 0;
    while head < queue.len() {
        let idx = queue[head];
        head += 1;
        let x = idx % w;
        let y = idx / w;
        if x > 0 {
            push(idx - 1, &mut visited, &mut queue);
        }
        if x + 1 < w {
            push(idx + 1, &mut visited, &mut queue);
        }
        if y > 0 {
            push(idx - w, &mut visited, &mut queue);
        }
        if y + 1 < h {
            push(idx + w, &mut visited, &mut queue);
        }
    }
    for i in 0..w * h {
        if data[i] == 0 && visited[i] == 0 {
            data[i] = 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uniform_image_has_no_mask() {
        let img = RgbaImage::filled(200, 150, [200, 200, 200, 255]).unwrap();
        let err = detect_board_mask(&img, &MaskConfig::default()).unwrap_err();
        assert_eq!(err, AlignError::MaskNotFound);
    }

    #[test]
    fn rectangle_on_background_is_segmented() {
        let mut img = RgbaImage::filled(400, 300, [210, 210, 205, 255]).unwrap();
        for y in 60..240 {
            for x in 80..330 {
                img.set(x, y, [30, 90, 50, 255]);
            }
        }
        // Punch a hole inside the board (should be filled) and a speckle
        // outside (should be removed).
        for y in 140..160 {
            for x in 190..210 {
                img.set(x, y, [210, 210, 205, 255]);
            }
        }
        img.set(10, 10, [0, 0, 0, 255]);
        let mask = detect_board_mask(&img, &MaskConfig::default()).unwrap();
        assert!(mask.is_foreground(190, 140));
        assert!(mask.is_foreground(195, 150));
        assert!(mask.is_foreground(85, 65));
        assert!(!mask.is_foreground(10, 10));
        assert!(!mask.is_foreground(5, 5));
        assert!(!mask.is_foreground(79, 60));
        let frac = mask.area_fraction();
        let expected = (250.0 * 180.0) / (400.0 * 300.0);
        assert!((frac - expected).abs() < 0.01, "{frac} vs {expected}");
    }

    #[test]
    fn tiny_image_is_rejected() {
        let img = RgbaImage::filled(4, 4, [0, 0, 0, 255]).unwrap();
        assert_eq!(
            detect_board_mask(&img, &MaskConfig::default()).unwrap_err(),
            AlignError::ImageTooSmall
        );
    }
}
