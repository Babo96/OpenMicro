//! Owned RGBA8 image type used by the alignment engine.

use crate::AlignError;

/// Owned RGBA8 image, rows top-to-bottom, 4 bytes per pixel.
///
/// Construct through [`RgbaImage::new`], [`RgbaImage::from_rgba`] or
/// [`RgbaImage::from_rgb`] so that `width * height * 4 == rgba.len()` holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RgbaImage {
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
    /// Tightly packed RGBA8 pixels, length `width * height * 4`.
    pub rgba: Vec<u8>,
}

impl RgbaImage {
    /// Allocate an all-transparent (zeroed) image.
    pub fn new(width: u32, height: u32) -> Result<Self, AlignError> {
        if width == 0 || height == 0 {
            return Err(AlignError::InvalidInput(
                "image must have non-zero width and height".into(),
            ));
        }
        let len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or_else(|| AlignError::InvalidInput("image dimensions overflow".into()))?;
        Ok(Self {
            width,
            height,
            rgba: vec![0u8; len],
        })
    }

    /// Allocate an image filled with a constant RGBA colour.
    pub fn filled(width: u32, height: u32, pixel: [u8; 4]) -> Result<Self, AlignError> {
        let mut img = Self::new(width, height)?;
        img.fill(pixel);
        Ok(img)
    }

    /// Wrap an existing RGBA8 buffer, validating its length against the size.
    pub fn from_rgba(width: u32, height: u32, rgba: Vec<u8>) -> Result<Self, AlignError> {
        let img = Self {
            width,
            height,
            rgba,
        };
        img.validate()?;
        Ok(img)
    }

    /// Build an opaque image from tightly packed RGB8 bytes.
    pub fn from_rgb(width: u32, height: u32, rgb: &[u8]) -> Result<Self, AlignError> {
        if width == 0 || height == 0 {
            return Err(AlignError::InvalidInput(
                "image must have non-zero width and height".into(),
            ));
        }
        let n = (width as usize)
            .checked_mul(height as usize)
            .ok_or_else(|| AlignError::InvalidInput("image dimensions overflow".into()))?;
        if rgb.len() != n * 3 {
            return Err(AlignError::InvalidInput(format!(
                "rgb buffer has {} bytes, expected {} for {}x{}",
                rgb.len(),
                n * 3,
                width,
                height
            )));
        }
        let mut rgba = Vec::with_capacity(n * 4);
        for px in rgb.chunks_exact(3) {
            rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
        }
        Ok(Self {
            width,
            height,
            rgba,
        })
    }

    /// Check that the buffer length matches the declared dimensions.
    pub fn validate(&self) -> Result<(), AlignError> {
        if self.width == 0 || self.height == 0 {
            return Err(AlignError::InvalidInput(
                "image must have non-zero width and height".into(),
            ));
        }
        let expected = (self.width as usize)
            .checked_mul(self.height as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or_else(|| AlignError::InvalidInput("image dimensions overflow".into()))?;
        if self.rgba.len() != expected {
            return Err(AlignError::InvalidInput(format!(
                "rgba buffer has {} bytes, expected {} for {}x{}",
                self.rgba.len(),
                expected,
                self.width,
                self.height
            )));
        }
        Ok(())
    }

    /// Fill every pixel with `pixel`.
    pub fn fill(&mut self, pixel: [u8; 4]) {
        for px in self.rgba.chunks_exact_mut(4) {
            px.copy_from_slice(&pixel);
        }
    }

    /// Read the pixel at `(x, y)`; panics on out-of-bounds (use in tight loops).
    #[inline]
    pub fn get(&self, x: u32, y: u32) -> [u8; 4] {
        let i = ((y as usize) * self.width as usize + x as usize) * 4;
        [
            self.rgba[i],
            self.rgba[i + 1],
            self.rgba[i + 2],
            self.rgba[i + 3],
        ]
    }

    /// Write the pixel at `(x, y)`.
    #[inline]
    pub fn set(&mut self, x: u32, y: u32, pixel: [u8; 4]) {
        let i = ((y as usize) * self.width as usize + x as usize) * 4;
        self.rgba[i..i + 4].copy_from_slice(&pixel);
    }

    /// Number of pixels (`width * height`).
    pub fn pixel_count(&self) -> usize {
        (self.width as usize) * (self.height as usize)
    }

    /// Copy out tightly packed RGB8 bytes (drops alpha).
    pub fn to_rgb(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.pixel_count() * 3);
        for px in self.rgba.chunks_exact(4) {
            out.extend_from_slice(&px[..3]);
        }
        out
    }
}

/// Rec.601 luma of an RGBA pixel (alpha ignored).
#[inline]
pub(crate) fn luma_rgba(px: &[u8]) -> f32 {
    0.299 * px[0] as f32 + 0.587 * px[1] as f32 + 0.114 * px[2] as f32
}
