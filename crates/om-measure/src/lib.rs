//! `om-measure` — calibration, measurement evaluation, tolerances and exports.
//!
//! Pure data/math library (no UI or OS calls):
//! * [`Calibration`] — two-point calibration and px↔µm conversion.
//! * [`LengthUnit`] — µm/mm/mil/inch conversion and smart-decimal formatting.
//! * [`Tolerance`] / [`Verdict`] — nominal±tol, min, max rules with pass/fail/unset.
//! * [`Measurement`] / [`MeasurementKind`] — distance, width, diameter, angle,
//!   point (and reserved line profile), evaluated by [`evaluate`].
//! * [`MeasurementDocument`] — ordered measurements with calibration, JSON
//!   persistence and CSV sheet export.

pub mod calibration;
pub mod measurement;

pub use calibration::{format_length, Calibration, LengthUnit, MeasureError};
pub use measurement::{
    angle_deg, distance_px, evaluate, evaluate_with_unit, EvaluatedMeasurement, Measurement,
    MeasurementDocument, MeasurementKind, Tolerance, Verdict,
};
