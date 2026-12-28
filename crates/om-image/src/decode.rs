//! Frame decoding into a canonical, tightly packed RGBA8 buffer.
//!
//! Every camera pixel format exposed by [`om_core::PixelFormat`] is normalised
//! to [`DecodedImage`] (row-major, 4 bytes per pixel: R, G, B, A) so that the
//! adjustment and analysis stages only ever deal with a single representation.
//!
//! YUV conversions (NV12 and YUY2) use the standard BT.601 **video range**
//! (limited range) coefficients: `Y` in `16..=235`, `Cb`/`Cr` in `16..=240`:
//!
//! ```text
//! C = Y - 16, D = U - 128, E = V - 128
//! R = 1.164 * C + 1.596 * E
//! G = 1.164 * C - 0.392 * D - 0.813 * E
//! B = 1.164 * C + 2.017 * D
//! ```
//!
//! Results are rounded and clamped to `0..=255`. Alpha is always `255`.

use om_core::{Frame, PixelFormat};
use thiserror::Error;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::JpegDecoder;

/// Errors produced while decoding a raw [`Frame`] into [`DecodedImage`].
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum ImageError {
    /// The JPEG bitstream could not be decoded.
    #[error("jpeg decode failed: {0}")]
    Jpeg(String),
    /// The pixel format (or a colorspace produced by the decoder) is not supported.
    #[error("unsupported pixel format: {0}")]
    UnsupportedFormat(String),
    /// Width or height is zero or overflows buffer size arithmetic.
    #[error("invalid dimensions {width}x{height}: {reason}")]
    InvalidDimensions {
        width: u32,
        height: u32,
        reason: String,
    },
    /// The byte buffer does not match the size implied by format and dimensions.
    #[error("invalid buffer size: expected {expected} bytes, got {actual}")]
    InvalidBuffer { expected: usize, actual: usize },
    /// The JPEG dimensions disagree with the dimensions declared on the frame.
    #[error(
        "frame dimensions {frame_w}x{frame_h} do not match decoded dimensions {decoded_w}x{decoded_h}"
    )]
    DimensionMismatch {
        frame_w: u32,
        frame_h: u32,
        decoded_w: u32,
        decoded_h: u32,
    },
}

/// A decoded image in tightly packed RGBA8 (4 bytes per pixel, row-major).
///
/// The invariant `rgba.len() == width * height * 4` is established by every
/// constructor; use [`DecodedImage::new`] when building one from raw parts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl DecodedImage {
    /// Build an image from raw RGBA bytes, validating dimensions and length.
    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> Result<Self, ImageError> {
        let expected = checked_pixel_len(width, height, 4)?;
        if rgba.len() != expected {
            return Err(ImageError::InvalidBuffer {
                expected,
                actual: rgba.len(),
            });
        }
        Ok(Self {
            width,
            height,
            rgba,
        })
    }

    /// Alias for [`DecodedImage::new`].
    pub fn from_rgba(width: u32, height: u32, rgba: Vec<u8>) -> Result<Self, ImageError> {
        Self::new(width, height, rgba)
    }

    /// Create an image filled with one RGBA colour.
    pub fn filled(width: u32, height: u32, color: [u8; 4]) -> Result<Self, ImageError> {
        let len = checked_pixel_len(width, height, 4)?;
        let mut rgba = Vec::with_capacity(len);
        for _ in 0..(len / 4) {
            rgba.extend_from_slice(&color);
        }
        Ok(Self {
            width,
            height,
            rgba,
        })
    }

    /// Number of pixels in the image.
    pub fn pixel_count(&self) -> usize {
        self.width as usize * self.height as usize
    }

    /// Image dimensions as `(width, height)`.
    pub fn dims(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Bounds-checked pixel access. Returns `None` when `(x, y)` is outside the image.
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let i = (y as usize * self.width as usize + x as usize) * 4;
        Some([
            self.rgba[i],
            self.rgba[i + 1],
            self.rgba[i + 2],
            self.rgba[i + 3],
        ])
    }

    /// Bounds-checked pixel write. Returns `false` when `(x, y)` is outside the image.
    pub fn set_pixel(&mut self, x: u32, y: u32, color: [u8; 4]) -> bool {
        if x >= self.width || y >= self.height {
            return false;
        }
        let i = (y as usize * self.width as usize + x as usize) * 4;
        self.rgba[i..i + 4].copy_from_slice(&color);
        true
    }

    /// One row as an RGBA slice, or `None` when `y` is out of bounds.
    pub fn row(&self, y: u32) -> Option<&[u8]> {
        if y >= self.height {
            return None;
        }
        let stride = self.width as usize * 4;
        let start = y as usize * stride;
        Some(&self.rgba[start..start + stride])
    }
}

/// Compute `width * height * bpp` while validating non-zero dimensions and overflow.
pub(crate) fn checked_pixel_len(width: u32, height: u32, bpp: usize) -> Result<usize, ImageError> {
    if width == 0 || height == 0 {
        return Err(ImageError::InvalidDimensions {
            width,
            height,
            reason: "dimensions must be non-zero".to_string(),
        });
    }
    (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(bpp))
        .ok_or_else(|| ImageError::InvalidDimensions {
            width,
            height,
            reason: "buffer size overflows usize".to_string(),
        })
}

/// Decode a raw camera frame into canonical RGBA8.
///
/// * `Mjpeg` — decoded with `zune-jpeg`. The decoded dimensions are read from
///   the JPEG header and must match `frame.width`/`frame.height` when those are
///   non-zero. The decoded RGB/RGBA/Luma output is expanded to RGBA.
/// * `Rgba8` — copied verbatim (must be exactly `w * h * 4` bytes).
/// * `Bgr24` — channel-swapped to RGBA (must be exactly `w * h * 3` bytes).
/// * `Nv12` — limited-range BT.601 YUV 4:2:0 semi-planar; requires at least
///   `w * h + 2 * ceil(w/2) * ceil(h/2)` bytes.
/// * `Yuy2` — limited-range BT.601 packed YUYV; each row of `ceil(w/2)` 4-byte
///   pairs requires at least `ceil(w/2) * 4 * h` bytes.
pub fn decode_frame(frame: &Frame) -> Result<DecodedImage, ImageError> {
    match frame.format {
        PixelFormat::Mjpeg => decode_mjpeg(frame),
        PixelFormat::Rgba8 => decode_rgba8(frame),
        PixelFormat::Bgr24 => decode_bgr24(frame),
        PixelFormat::Nv12 => decode_nv12(frame),
        PixelFormat::Yuy2 => decode_yuy2(frame),
    }
}

fn decode_mjpeg(frame: &Frame) -> Result<DecodedImage, ImageError> {
    let mut decoder = JpegDecoder::new(ZCursor::new(frame.data.as_ref()));
    let pixels = decoder
        .decode()
        .map_err(|e| ImageError::Jpeg(e.to_string()))?;
    let info = decoder
        .info()
        .ok_or_else(|| ImageError::Jpeg("decoder returned no image info".to_string()))?;
    let dw = u32::from(info.width);
    let dh = u32::from(info.height);
    if dw == 0 || dh == 0 {
        return Err(ImageError::InvalidDimensions {
            width: dw,
            height: dh,
            reason: "decoded JPEG has a zero dimension".to_string(),
        });
    }
    if frame.width != 0 && frame.height != 0 && (frame.width != dw || frame.height != dh) {
        return Err(ImageError::DimensionMismatch {
            frame_w: frame.width,
            frame_h: frame.height,
            decoded_w: dw,
            decoded_h: dh,
        });
    }
    let pixel_count = checked_pixel_len(dw, dh, 1)?;
    let colorspace = decoder.output_colorspace().unwrap_or(ColorSpace::RGB);
    let rgba = match colorspace {
        ColorSpace::RGB => {
            let expected = pixel_count * 3;
            if pixels.len() != expected {
                return Err(ImageError::Jpeg(format!(
                    "decoded RGB buffer has {} bytes, expected {expected}",
                    pixels.len()
                )));
            }
            let mut rgba = Vec::with_capacity(pixel_count * 4);
            for px in pixels.chunks_exact(3) {
                rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
            rgba
        }
        ColorSpace::RGBA => {
            let expected = pixel_count * 4;
            if pixels.len() != expected {
                return Err(ImageError::Jpeg(format!(
                    "decoded RGBA buffer has {} bytes, expected {expected}",
                    pixels.len()
                )));
            }
            pixels
        }
        ColorSpace::Luma => {
            if pixels.len() != pixel_count {
                return Err(ImageError::Jpeg(format!(
                    "decoded luma buffer has {} bytes, expected {pixel_count}",
                    pixels.len()
                )));
            }
            let mut rgba = Vec::with_capacity(pixel_count * 4);
            for y in pixels {
                rgba.extend_from_slice(&[y, y, y, 255]);
            }
            rgba
        }
        other => {
            return Err(ImageError::UnsupportedFormat(format!(
                "jpeg output colorspace {other:?}"
            )));
        }
    };
    DecodedImage::new(dw, dh, rgba)
}

fn decode_rgba8(frame: &Frame) -> Result<DecodedImage, ImageError> {
    let expected = checked_pixel_len(frame.width, frame.height, 4)?;
    if frame.data.len() != expected {
        return Err(ImageError::InvalidBuffer {
            expected,
            actual: frame.data.len(),
        });
    }
    Ok(DecodedImage {
        width: frame.width,
        height: frame.height,
        rgba: frame.data.to_vec(),
    })
}

fn decode_bgr24(frame: &Frame) -> Result<DecodedImage, ImageError> {
    let expected_src = checked_pixel_len(frame.width, frame.height, 3)?;
    if frame.data.len() != expected_src {
        return Err(ImageError::InvalidBuffer {
            expected: expected_src,
            actual: frame.data.len(),
        });
    }
    let pixel_count = checked_pixel_len(frame.width, frame.height, 1)?;
    let mut rgba = Vec::with_capacity(pixel_count * 4);
    for px in frame.data.chunks_exact(3) {
        rgba.extend_from_slice(&[px[2], px[1], px[0], 255]);
    }
    Ok(DecodedImage {
        width: frame.width,
        height: frame.height,
        rgba,
    })
}

fn decode_nv12(frame: &Frame) -> Result<DecodedImage, ImageError> {
    let w = frame.width as usize;
    let h = frame.height as usize;
    // Validates non-zero dimensions (and overflow).
    let y_size = checked_pixel_len(frame.width, frame.height, 1)?;
    let cw = w.div_ceil(2);
    let ch = h.div_ceil(2);
    let uv_size = cw * ch * 2;
    let expected = y_size + uv_size;
    if frame.data.len() < expected {
        return Err(ImageError::InvalidBuffer {
            expected,
            actual: frame.data.len(),
        });
    }
    let data = frame.data.as_ref();
    let y_plane = &data[..y_size];
    let uv_plane = &data[y_size..expected];

    let mut rgba = Vec::with_capacity(y_size * 4);
    for row in 0..h {
        let y_row = &y_plane[row * w..(row + 1) * w];
        let uv_row = (row / 2) * cw;
        for (col, &y) in y_row.iter().enumerate() {
            let cidx = (uv_row + col / 2) * 2;
            let u = uv_plane[cidx];
            let v = uv_plane[cidx + 1];
            let [r, g, b] = yuv_to_rgb(y, u, v);
            rgba.extend_from_slice(&[r, g, b, 255]);
        }
    }
    Ok(DecodedImage {
        width: frame.width,
        height: frame.height,
        rgba,
    })
}

fn decode_yuy2(frame: &Frame) -> Result<DecodedImage, ImageError> {
    let w = frame.width as usize;
    let h = frame.height as usize;
    let _pixel_count = checked_pixel_len(frame.width, frame.height, 1)?;
    let pairs_per_row = w.div_ceil(2);
    let row_bytes = pairs_per_row * 4;
    let expected = row_bytes * h;
    if frame.data.len() < expected {
        return Err(ImageError::InvalidBuffer {
            expected,
            actual: frame.data.len(),
        });
    }
    let data = frame.data.as_ref();
    let mut rgba = Vec::with_capacity(w * h * 4);
    for row in 0..h {
        let row_start = row * row_bytes;
        for pair in 0..pairs_per_row {
            let base = row_start + pair * 4;
            let y0 = data[base];
            let u = data[base + 1];
            let y1 = data[base + 2];
            let v = data[base + 3];

            let [r, g, b] = yuv_to_rgb(y0, u, v);
            rgba.extend_from_slice(&[r, g, b, 255]);

            let second = pair * 2 + 1;
            if second < w {
                let [r, g, b] = yuv_to_rgb(y1, u, v);
                rgba.extend_from_slice(&[r, g, b, 255]);
            }
        }
    }
    Ok(DecodedImage {
        width: frame.width,
        height: frame.height,
        rgba,
    })
}

/// Convert one limited-range BT.601 YUV triplet to RGB.
///
/// `Y` is expected in `16..=235` and `U`/`V` in `16..=240`; out-of-range
/// inputs are clamped after conversion.
pub fn yuv_to_rgb(y: u8, u: u8, v: u8) -> [u8; 3] {
    let c = f32::from(y) - 16.0;
    let d = f32::from(u) - 128.0;
    let e = f32::from(v) - 128.0;
    let r = 1.164 * c + 1.596 * e;
    let g = 1.164 * c - 0.392 * d - 0.813 * e;
    let b = 1.164 * c + 2.017 * d;
    [clamp_u8(r), clamp_u8(g), clamp_u8(b)]
}

/// Round and clamp a float channel value to `0..=255`.
#[inline]
pub(crate) fn clamp_u8(v: f32) -> u8 {
    if v.is_nan() {
        0
    } else {
        v.round().clamp(0.0, 255.0) as u8
    }
}
