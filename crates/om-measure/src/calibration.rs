//! Spatial calibration and length unit conversion.
//!
//! Lengths are stored internally in micrometres (µm); calibration converts
//! between image pixels and µm via a uniform `microns_per_px` factor.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Errors returned by measurement/calibration operations.
#[derive(Clone, Debug, PartialEq, Error)]
pub enum MeasureError {
    /// A calibration factor or known length is zero, negative or non-finite.
    #[error("invalid calibration: {0}")]
    InvalidCalibration(String),
    /// Measurement points are degenerate (e.g. coincident calibration points).
    #[error("invalid geometry: {0}")]
    InvalidGeometry(String),
}

/// Uniform spatial calibration: `microns_per_px` is the physical length of one
/// image pixel (µm/px).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Calibration {
    pub microns_per_px: f64,
    #[serde(default)]
    pub note: Option<String>,
}

impl Calibration {
    /// Create a calibration from a µm/px factor. The factor must be finite and `> 0`.
    pub fn new(microns_per_px: f64, note: Option<String>) -> Result<Self, MeasureError> {
        if !microns_per_px.is_finite() || microns_per_px <= 0.0 {
            return Err(MeasureError::InvalidCalibration(format!(
                "microns_per_px must be finite and > 0, got {microns_per_px}"
            )));
        }
        Ok(Self {
            microns_per_px,
            note,
        })
    }

    /// Calibrate from two clicked points separated by a known physical length
    /// (in µm), e.g. two centres of a 2.54 mm pin header: 100 px apart and
    /// 2540 µm known gives `25.4 µm/px`.
    ///
    /// Returns [`MeasureError::InvalidGeometry`] when the points coincide and
    /// [`MeasureError::InvalidCalibration`] when the known length is not positive.
    pub fn calibrate_two_point(
        p1: [f32; 2],
        p2: [f32; 2],
        known_length_um: f64,
    ) -> Result<Self, MeasureError> {
        let dx = f64::from(p2[0]) - f64::from(p1[0]);
        let dy = f64::from(p2[1]) - f64::from(p1[1]);
        let dist_px = (dx * dx + dy * dy).sqrt();
        if !dist_px.is_finite() || dist_px <= f64::EPSILON {
            return Err(MeasureError::InvalidGeometry(
                "calibration points must be distinct".to_string(),
            ));
        }
        if !known_length_um.is_finite() || known_length_um <= 0.0 {
            return Err(MeasureError::InvalidCalibration(format!(
                "known length must be finite and > 0 µm, got {known_length_um}"
            )));
        }
        Self::new(known_length_um / dist_px, None)
    }

    /// Attach a free-form note (reference used, zoom, objective, ...).
    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.note = Some(note.into());
        self
    }

    /// True when the calibration factor is usable (finite and positive).
    pub fn is_valid(&self) -> bool {
        self.microns_per_px.is_finite() && self.microns_per_px > 0.0
    }

    /// Convert a pixel length to micrometres.
    pub fn px_to_um(&self, px: f64) -> f64 {
        px * self.microns_per_px
    }

    /// Convert a length in micrometres to pixels.
    pub fn um_to_px(&self, um: f64) -> f64 {
        if self.microns_per_px > 0.0 {
            um / self.microns_per_px
        } else {
            0.0
        }
    }
}

/// Display/export units for lengths. Storage is always µm.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LengthUnit {
    /// Micrometres, symbol `µm`, 1 decimal place.
    Micrometers,
    /// Millimetres, symbol `mm`, 3 decimal places.
    #[default]
    Millimeters,
    /// Thousandths of an inch, symbol `mil`, 2 decimal places.
    Mils,
    /// Inches, symbol `in`, 4 decimal places.
    Inches,
}

impl LengthUnit {
    /// All units in display order.
    pub const ALL: [LengthUnit; 4] = [
        LengthUnit::Micrometers,
        LengthUnit::Millimeters,
        LengthUnit::Mils,
        LengthUnit::Inches,
    ];

    /// Short display symbol: `µm`, `mm`, `mil`, `in`.
    pub fn symbol(self) -> &'static str {
        match self {
            LengthUnit::Micrometers => "µm",
            LengthUnit::Millimeters => "mm",
            LengthUnit::Mils => "mil",
            LengthUnit::Inches => "in",
        }
    }

    /// Alias for [`LengthUnit::symbol`].
    pub fn as_str(self) -> &'static str {
        self.symbol()
    }

    /// How many micrometres make one unit (1 mm = 1000 µm, 1 mil = 25.4 µm,
    /// 1 in = 25400 µm).
    pub fn microns_per_unit(self) -> f64 {
        match self {
            LengthUnit::Micrometers => 1.0,
            LengthUnit::Millimeters => 1_000.0,
            LengthUnit::Mils => 25.4,
            LengthUnit::Inches => 25_400.0,
        }
    }

    /// Number of decimal places used for display: µm 1, mm 3, mil 2, in 4.
    pub fn decimals(self) -> usize {
        match self {
            LengthUnit::Micrometers => 1,
            LengthUnit::Millimeters => 3,
            LengthUnit::Mils => 2,
            LengthUnit::Inches => 4,
        }
    }

    /// Convert a length in µm to this unit.
    pub fn from_um(self, um: f64) -> f64 {
        um / self.microns_per_unit()
    }

    /// Convert a value in this unit to µm.
    pub fn to_um(self, value: f64) -> f64 {
        value * self.microns_per_unit()
    }

    /// Format just the number (no unit symbol) with the unit's smart decimals.
    pub fn format_value(self, um: f64) -> String {
        format!("{:.*}", self.decimals(), self.from_um(um))
    }

    /// Format a length with value and symbol, e.g. `"2.540 mm"`.
    pub fn format(self, um: f64) -> String {
        format!("{} {}", self.format_value(um), self.symbol())
    }
}

/// Free-function form of [`LengthUnit::format`], e.g. `format_length(2540.0, LengthUnit::Millimeters) == "2.540 mm"`.
pub fn format_length(um: f64, unit: LengthUnit) -> String {
    unit.format(um)
}
