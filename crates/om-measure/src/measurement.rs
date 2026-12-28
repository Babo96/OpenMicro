//! Measurement objects, tolerances and evaluation.
//!
//! * Length measurements (`Distance`, `Width`, `Diameter`, `LineProfile`) are
//!   computed in image pixels and, when calibrated, converted to micrometres
//!   (`value_native` is µm). Uncalibrated, `value_native` stays in pixels and
//!   the display unit is `px`.
//! * `Angle` is computed in degrees in `0..=180` from three points and does
//!   not require a calibration.
//! * Tolerances are expressed in **µm for lengths** and **degrees for angles**;
//!   they are always evaluated against the calibrated native value.

use serde::{Deserialize, Serialize};

use crate::calibration::{Calibration, LengthUnit};

/// Comparison tolerance used by [`Tolerance::evaluate`] to absorb floating
/// point noise at the exact boundary.
const TOL_EPS: f64 = 1e-9;

/// Geometric-zero threshold (pixels / degrees).
const ZERO_EPS: f64 = 1e-9;

/// Pass/fail verdict of a measurement against its tolerance.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Within tolerance.
    Pass,
    /// Outside tolerance.
    Fail,
    /// No tolerance set (or not evaluable, e.g. uncalibrated length with a µm tolerance).
    #[default]
    Unset,
}

impl Verdict {
    /// Lower-case label used for CSV/JSON (`"pass"`, `"fail"`, `"unset"`).
    pub fn as_str(self) -> &'static str {
        match self {
            Verdict::Pass => "pass",
            Verdict::Fail => "fail",
            Verdict::Unset => "unset",
        }
    }

    pub fn is_pass(self) -> bool {
        matches!(self, Verdict::Pass)
    }

    pub fn is_fail(self) -> bool {
        matches!(self, Verdict::Fail)
    }
}

impl std::fmt::Display for Verdict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Tolerance rule. Values are in µm for length measurements and degrees for angles.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Tolerance {
    /// No tolerance rule; verdict is [`Verdict::Unset`].
    #[default]
    None,
    /// `nominal ± tol` (absolute tolerance).
    PlusMinus { nominal: f64, tol: f64 },
    /// Lower limit: value must be `>= min`.
    Min { min: f64 },
    /// Upper limit: value must be `<= max`.
    Max { max: f64 },
}

impl Tolerance {
    /// Evaluate `value` against this rule.
    ///
    /// Boundaries are inclusive with a tiny epsilon (`1e-9`) so exact-boundary
    /// values pass. Non-finite values yield [`Verdict::Unset`].
    pub fn evaluate(&self, value: f64) -> Verdict {
        if !value.is_finite() {
            return Verdict::Unset;
        }
        match *self {
            Tolerance::None => Verdict::Unset,
            Tolerance::PlusMinus { nominal, tol } => {
                if (value - nominal).abs() <= tol.abs() + TOL_EPS {
                    Verdict::Pass
                } else {
                    Verdict::Fail
                }
            }
            Tolerance::Min { min } => {
                if value >= min - TOL_EPS {
                    Verdict::Pass
                } else {
                    Verdict::Fail
                }
            }
            Tolerance::Max { max } => {
                if value <= max + TOL_EPS {
                    Verdict::Pass
                } else {
                    Verdict::Fail
                }
            }
        }
    }

    /// True when this rule is [`Tolerance::None`].
    pub fn is_none(&self) -> bool {
        matches!(self, Tolerance::None)
    }

    /// Return a copy with all numeric limits multiplied by `factor` (used to
    /// convert µm tolerances into a display unit).
    pub fn scaled(&self, factor: f64) -> Tolerance {
        match *self {
            Tolerance::None => Tolerance::None,
            Tolerance::PlusMinus { nominal, tol } => Tolerance::PlusMinus {
                nominal: nominal * factor,
                tol: tol * factor,
            },
            Tolerance::Min { min } => Tolerance::Min { min: min * factor },
            Tolerance::Max { max } => Tolerance::Max { max: max * factor },
        }
    }

    /// Human-readable description in `unit`, e.g. `"12.4 ±0.15 mm"`, `"≥0.25 mm"`.
    /// [`Tolerance::None`] renders as an empty string.
    pub fn describe(&self, unit: &str) -> String {
        let suffix = |text: String| {
            if unit.is_empty() {
                text
            } else {
                format!("{text} {unit}")
            }
        };
        match *self {
            Tolerance::None => String::new(),
            Tolerance::PlusMinus { nominal, tol } => {
                suffix(format!("{} ±{}", fmt_num(nominal), fmt_num(tol)))
            }
            Tolerance::Min { min } => suffix(format!("≥{}", fmt_num(min))),
            Tolerance::Max { max } => suffix(format!("≤{}", fmt_num(max))),
        }
    }
}

/// Geometry of a measurement, tagged by `"type"` in JSON (`snake_case`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MeasurementKind {
    /// Point-to-point distance (Quick Caliper "Distance").
    Distance { p1: [f32; 2], p2: [f32; 2] },
    /// Trace / gap width, computed identically to `Distance` but semantically a width.
    Width { p1: [f32; 2], p2: [f32; 2] },
    /// Diameter from two edge points, computed identically to `Distance`.
    Diameter { p1: [f32; 2], p2: [f32; 2] },
    /// Interior angle at `vertex` between `vertex->p1` and `vertex->p2`, in `0..=180` degrees.
    Angle {
        p1: [f32; 2],
        vertex: [f32; 2],
        p2: [f32; 2],
    },
    /// A point marker; carries no measured value.
    Point { p: [f32; 2] },
    /// Reserved for line-profile intensity analysis; currently evaluated as a length.
    LineProfile { p1: [f32; 2], p2: [f32; 2] },
}

impl MeasurementKind {
    /// Stable `snake_case` type name, used in CSV exports.
    pub fn type_name(&self) -> &'static str {
        match self {
            MeasurementKind::Distance { .. } => "distance",
            MeasurementKind::Width { .. } => "width",
            MeasurementKind::Diameter { .. } => "diameter",
            MeasurementKind::Angle { .. } => "angle",
            MeasurementKind::Point { .. } => "point",
            MeasurementKind::LineProfile { .. } => "line_profile",
        }
    }

    /// True for kinds whose value is a length (pixels or µm).
    pub fn is_length(&self) -> bool {
        matches!(
            self,
            MeasurementKind::Distance { .. }
                | MeasurementKind::Width { .. }
                | MeasurementKind::Diameter { .. }
                | MeasurementKind::LineProfile { .. }
        )
    }

    /// True for kinds whose value is an angle in degrees.
    pub fn is_angle(&self) -> bool {
        matches!(self, MeasurementKind::Angle { .. })
    }

    /// Primary anchor point, useful for overlays and "centre on measurement".
    pub fn primary_point(&self) -> Option<[f32; 2]> {
        match *self {
            MeasurementKind::Distance { p1, p2 }
            | MeasurementKind::Width { p1, p2 }
            | MeasurementKind::Diameter { p1, p2 }
            | MeasurementKind::LineProfile { p1, p2 } => {
                Some([(p1[0] + p2[0]) * 0.5, (p1[1] + p2[1]) * 0.5])
            }
            MeasurementKind::Angle { vertex, .. } => Some(vertex),
            MeasurementKind::Point { p } => Some(p),
        }
    }

    /// The two endpoints for length kinds.
    pub fn endpoints(&self) -> Option<([f32; 2], [f32; 2])> {
        match *self {
            MeasurementKind::Distance { p1, p2 }
            | MeasurementKind::Width { p1, p2 }
            | MeasurementKind::Diameter { p1, p2 }
            | MeasurementKind::LineProfile { p1, p2 } => Some((p1, p2)),
            _ => None,
        }
    }
}

/// A measurement object.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Measurement {
    pub id: u64,
    pub kind: MeasurementKind,
    /// Optional annotation layer the measurement is attached to (for inherited tolerances).
    #[serde(default)]
    pub layer_id: Option<u64>,
    #[serde(default)]
    pub label: Option<String>,
    /// Tolerance rule in µm (lengths) or degrees (angles); `None` = no rule.
    #[serde(default)]
    pub tolerance: Option<Tolerance>,
}

/// Evaluation result of a [`Measurement`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EvaluatedMeasurement {
    pub id: u64,
    /// Native value: µm for calibrated lengths, pixels for uncalibrated lengths,
    /// degrees for angles, `0.0` when invalid or for `Point`.
    pub value_native: f64,
    /// Formatted value including unit, e.g. `"2.540 mm"`, `"5.00 px"`, `"90.0°"`.
    pub value_display: String,
    /// Display unit symbol: `µm`/`mm`/`mil`/`in`, `px`, `deg`, or empty for `Point`.
    pub unit: String,
    pub verdict: Verdict,
    /// `false` for `Point`, degenerate (coincident points / zero-length angle arm) or non-finite geometry.
    pub valid: bool,
    /// `true` when a valid calibration was available for this evaluation.
    pub calibrated: bool,
}

/// Euclidean distance in image pixels between two points.
pub fn distance_px(p1: [f32; 2], p2: [f32; 2]) -> f64 {
    let dx = f64::from(p2[0]) - f64::from(p1[0]);
    let dy = f64::from(p2[1]) - f64::from(p1[1]);
    (dx * dx + dy * dy).sqrt()
}

/// Angle at `vertex` between the arms `vertex -> p1` and `vertex -> p2`, in
/// degrees in `0..=180` (`atan2(|cross|, dot)`).
///
/// Returns `None` when either arm has zero length or any coordinate is non-finite.
pub fn angle_deg(p1: [f32; 2], vertex: [f32; 2], p2: [f32; 2]) -> Option<f64> {
    let ax = f64::from(p1[0]) - f64::from(vertex[0]);
    let ay = f64::from(p1[1]) - f64::from(vertex[1]);
    let bx = f64::from(p2[0]) - f64::from(vertex[0]);
    let by = f64::from(p2[1]) - f64::from(vertex[1]);
    let la = (ax * ax + ay * ay).sqrt();
    let lb = (bx * bx + by * by).sqrt();
    if !la.is_finite() || !lb.is_finite() || la <= ZERO_EPS || lb <= ZERO_EPS {
        return None;
    }
    let cross = ax * by - ay * bx;
    let dot = ax * bx + ay * by;
    let deg = cross.abs().atan2(dot).to_degrees();
    if deg.is_finite() {
        Some(deg.clamp(0.0, 180.0))
    } else {
        None
    }
}

/// Evaluate a measurement with the default display unit for lengths
/// ([`LengthUnit::Millimeters`]). Use [`evaluate_with_unit`] to choose another unit.
pub fn evaluate(m: &Measurement, calib: Option<&Calibration>) -> EvaluatedMeasurement {
    evaluate_with_unit(m, calib, LengthUnit::Millimeters)
}

/// Evaluate a measurement using `unit` for calibrated lengths.
///
/// * Calibrated lengths: `value_native = px * microns_per_px` (µm),
///   `value_display = unit.format(µm)`, verdict evaluated against the µm value.
/// * Uncalibrated lengths: `value_native = px`, `value_display = "<px> px"`,
///   `calibrated = false`; a µm tolerance cannot be evaluated so the verdict is
///   [`Verdict::Unset`].
/// * Angles: degrees regardless of calibration; tolerance evaluated in degrees.
/// * `Point`: `valid = false`, `value_native = 0.0`, display `"—"`.
pub fn evaluate_with_unit(
    m: &Measurement,
    calib: Option<&Calibration>,
    unit: LengthUnit,
) -> EvaluatedMeasurement {
    let calib = calib.filter(|c| c.is_valid());
    let calibrated = calib.is_some();

    if let MeasurementKind::Angle { p1, vertex, p2 } = m.kind {
        let Some(angle) = angle_deg(p1, vertex, p2) else {
            return EvaluatedMeasurement {
                id: m.id,
                value_native: 0.0,
                value_display: "—".to_string(),
                unit: "deg".to_string(),
                verdict: Verdict::Unset,
                valid: false,
                calibrated,
            };
        };
        let verdict = m
            .tolerance
            .map(|t| t.evaluate(angle))
            .unwrap_or(Verdict::Unset);
        return EvaluatedMeasurement {
            id: m.id,
            value_native: angle,
            value_display: format!("{angle:.1}°"),
            unit: "deg".to_string(),
            verdict,
            valid: true,
            calibrated,
        };
    }

    if let Some((p1, p2)) = m.kind.endpoints() {
        let px = distance_px(p1, p2);
        if !px.is_finite() {
            return EvaluatedMeasurement {
                id: m.id,
                value_native: 0.0,
                value_display: "—".to_string(),
                unit: unit.symbol().to_string(),
                verdict: Verdict::Unset,
                valid: false,
                calibrated,
            };
        }
        if px <= ZERO_EPS {
            return EvaluatedMeasurement {
                id: m.id,
                value_native: 0.0,
                value_display: "—".to_string(),
                unit: if calibrated {
                    unit.symbol().to_string()
                } else {
                    "px".to_string()
                },
                verdict: Verdict::Unset,
                valid: false,
                calibrated,
            };
        }
        return match calib {
            Some(c) => {
                let um = c.px_to_um(px);
                let verdict = m
                    .tolerance
                    .map(|t| t.evaluate(um))
                    .unwrap_or(Verdict::Unset);
                EvaluatedMeasurement {
                    id: m.id,
                    value_native: um,
                    value_display: unit.format(um),
                    unit: unit.symbol().to_string(),
                    verdict,
                    valid: true,
                    calibrated: true,
                }
            }
            None => EvaluatedMeasurement {
                id: m.id,
                value_native: px,
                value_display: format!("{px:.2} px"),
                unit: "px".to_string(),
                verdict: Verdict::Unset,
                valid: true,
                calibrated: false,
            },
        };
    }

    // Point (no measured value).
    EvaluatedMeasurement {
        id: m.id,
        value_native: 0.0,
        value_display: "—".to_string(),
        unit: String::new(),
        verdict: Verdict::Unset,
        valid: false,
        calibrated,
    }
}

fn default_next_id() -> u64 {
    1
}

/// A list of measurements with the document's calibration and default unit.
///
/// The document keeps a simple ordered `Vec` (no undo history) and provides
/// auto-incrementing ids, JSON persistence and CSV export.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MeasurementDocument {
    #[serde(default)]
    pub measurements: Vec<Measurement>,
    #[serde(default = "default_next_id")]
    pub next_id: u64,
    #[serde(default)]
    pub default_unit: LengthUnit,
    /// Calibration used when evaluating measurements in this document.
    #[serde(default)]
    pub calibration: Option<Calibration>,
}

impl Default for MeasurementDocument {
    fn default() -> Self {
        Self::new()
    }
}

impl MeasurementDocument {
    pub fn new() -> Self {
        Self {
            measurements: Vec::new(),
            next_id: 1,
            default_unit: LengthUnit::Millimeters,
            calibration: None,
        }
    }

    /// Create a document pre-configured with a calibration.
    pub fn with_calibration(calibration: Calibration) -> Self {
        Self {
            calibration: Some(calibration),
            ..Self::new()
        }
    }

    /// Set or clear the document calibration.
    pub fn set_calibration(&mut self, calibration: Option<Calibration>) {
        self.calibration = calibration;
    }

    /// Add a measurement with an auto-incrementing id and no metadata.
    pub fn add(&mut self, kind: MeasurementKind) -> u64 {
        self.add_with(kind, None, None, None)
    }

    /// Add a measurement with optional layer, label and tolerance.
    pub fn add_with(
        &mut self,
        kind: MeasurementKind,
        layer_id: Option<u64>,
        label: Option<String>,
        tolerance: Option<Tolerance>,
    ) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.measurements.push(Measurement {
            id,
            kind,
            layer_id,
            label,
            tolerance,
        });
        id
    }

    /// Add a `Distance` measurement.
    pub fn add_distance(&mut self, p1: [f32; 2], p2: [f32; 2]) -> u64 {
        self.add(MeasurementKind::Distance { p1, p2 })
    }

    /// Add a `Width` measurement.
    pub fn add_width(&mut self, p1: [f32; 2], p2: [f32; 2]) -> u64 {
        self.add(MeasurementKind::Width { p1, p2 })
    }

    /// Add a `Diameter` measurement.
    pub fn add_diameter(&mut self, p1: [f32; 2], p2: [f32; 2]) -> u64 {
        self.add(MeasurementKind::Diameter { p1, p2 })
    }

    /// Add an `Angle` measurement.
    pub fn add_angle(&mut self, p1: [f32; 2], vertex: [f32; 2], p2: [f32; 2]) -> u64 {
        self.add(MeasurementKind::Angle { p1, vertex, p2 })
    }

    /// Add a `Point` marker.
    pub fn add_point(&mut self, p: [f32; 2]) -> u64 {
        self.add(MeasurementKind::Point { p })
    }

    /// Remove a measurement by id. Returns `false` if not found.
    pub fn remove(&mut self, id: u64) -> bool {
        if let Some(pos) = self.measurements.iter().position(|m| m.id == id) {
            self.measurements.remove(pos);
            true
        } else {
            false
        }
    }

    /// Find a measurement by id.
    pub fn get(&self, id: u64) -> Option<&Measurement> {
        self.measurements.iter().find(|m| m.id == id)
    }

    /// Mutable access to a measurement by id (e.g. to edit tolerance or label).
    pub fn get_mut(&mut self, id: u64) -> Option<&mut Measurement> {
        self.measurements.iter_mut().find(|m| m.id == id)
    }

    /// Iterate measurements in insertion order.
    pub fn iter(&self) -> impl Iterator<Item = &Measurement> {
        self.measurements.iter()
    }

    pub fn len(&self) -> usize {
        self.measurements.len()
    }

    pub fn is_empty(&self) -> bool {
        self.measurements.is_empty()
    }

    /// Evaluate one measurement with the document calibration and default unit.
    pub fn evaluate(&self, m: &Measurement) -> EvaluatedMeasurement {
        evaluate_with_unit(m, self.calibration.as_ref(), self.default_unit)
    }

    /// Evaluate the measurement with `id`, if it exists.
    pub fn evaluate_one(&self, id: u64) -> Option<EvaluatedMeasurement> {
        self.get(id).map(|m| self.evaluate(m))
    }

    /// Evaluate all measurements in order.
    pub fn evaluate_all(&self) -> Vec<EvaluatedMeasurement> {
        self.measurements.iter().map(|m| self.evaluate(m)).collect()
    }

    /// Export the measurement sheet as CSV with columns
    /// `id,type,label,value,unit,verdict,tolerance`.
    ///
    /// `value` is a bare number in the `unit` column's unit (`mm` by default,
    /// `px` when uncalibrated, `deg` for angles); `tolerance` is rendered in the
    /// same display unit when calibrated (µm for uncalibrated lengths, degrees
    /// for angles) and is empty when no tolerance is set.
    pub fn csv(&self) -> String {
        let mut out = String::from("id,type,label,value,unit,verdict,tolerance\n");
        for m in &self.measurements {
            let ev = self.evaluate(m);
            let (value, unit) = if ev.valid {
                match ev.unit.as_str() {
                    "px" => (fmt_num(ev.value_native), "px".to_string()),
                    "deg" => (fmt_num(ev.value_native), "deg".to_string()),
                    _ => (
                        fmt_num(self.default_unit.from_um(ev.value_native)),
                        self.default_unit.symbol().to_string(),
                    ),
                }
            } else {
                (String::new(), ev.unit.clone())
            };
            let tolerance = match m.tolerance {
                Some(t) if !t.is_none() => {
                    if m.kind.is_angle() {
                        t.describe("deg")
                    } else if ev.calibrated {
                        let factor = 1.0 / self.default_unit.microns_per_unit();
                        t.scaled(factor).describe(self.default_unit.symbol())
                    } else {
                        t.describe("µm")
                    }
                }
                _ => String::new(),
            };
            let label = m.label.as_deref().unwrap_or("");
            out.push_str(&format!(
                "{},{},{},{},{},{},{}\n",
                m.id,
                m.kind.type_name(),
                csv_escape(label),
                value,
                unit,
                ev.verdict.as_str(),
                csv_escape(&tolerance),
            ));
        }
        out
    }

    /// Alias for [`MeasurementDocument::csv`].
    pub fn export_csv(&self) -> String {
        self.csv()
    }

    /// Serialize the document to compact JSON.
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    /// Serialize the document to pretty-printed JSON.
    pub fn to_json_pretty(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    /// Deserialize a document from JSON.
    pub fn from_json(json: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(json)
    }
}

/// Format a number for CSV/tolerance text with up to 6 decimals, trimming
/// trailing zeros and normalising negative zero.
fn fmt_num(v: f64) -> String {
    if !v.is_finite() {
        return v.to_string();
    }
    let mut s = format!("{v:.6}");
    if s.contains('.') {
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
    }
    if s == "-0" || s.is_empty() {
        "0".to_string()
    } else {
        s
    }
}

/// RFC 4180 CSV field escaping.
fn csv_escape(field: &str) -> String {
    if field.contains([',', '"', '\n', '\r']) {
        let mut escaped = String::with_capacity(field.len() + 2);
        escaped.push('"');
        for ch in field.chars() {
            if ch == '"' {
                escaped.push('"');
            }
            escaped.push(ch);
        }
        escaped.push('"');
        escaped
    } else {
        field.to_string()
    }
}

impl MeasurementDocument {
    /// Apply a coordinate transform to every measurement's geometry (e.g.
    /// camera rotation/mirroring). Lengths and angles are invariant under the
    /// rotations/mirrors this app produces, so measured values are unchanged.
    pub fn transform_geometry(&mut self, map: &dyn Fn([f32; 2]) -> [f32; 2]) {
        for m in self.measurements.iter_mut() {
            match &mut m.kind {
                MeasurementKind::Distance { p1, p2 }
                | MeasurementKind::Width { p1, p2 }
                | MeasurementKind::Diameter { p1, p2 }
                | MeasurementKind::LineProfile { p1, p2 } => {
                    *p1 = map(*p1);
                    *p2 = map(*p2);
                }
                MeasurementKind::Angle { p1, vertex, p2 } => {
                    *p1 = map(*p1);
                    *vertex = map(*vertex);
                    *p2 = map(*p2);
                }
                MeasurementKind::Point { p } => {
                    *p = map(*p);
                }
            }
        }
    }
}

#[cfg(test)]
mod geometry_transform_tests {
    use super::*;

    fn rot90_cw_100x50(p: [f32; 2]) -> [f32; 2] {
        [50.0 - p[1], p[0]]
    }

    #[test]
    fn transform_geometry_moves_points_and_preserves_values() {
        let mut doc = MeasurementDocument::with_calibration(Calibration::new(10.0, None).unwrap());
        let d = doc.add_distance([0.0, 0.0], [30.0, 40.0]);
        let a = doc.add_angle([10.0, 0.0], [0.0, 0.0], [0.0, 10.0]);
        let p = doc.add_point([12.0, 34.0]);
        let before: Vec<f64> = doc.evaluate_all().iter().map(|e| e.value_native).collect();

        doc.transform_geometry(&rot90_cw_100x50);

        let after: Vec<f64> = doc.evaluate_all().iter().map(|e| e.value_native).collect();
        for (b, a) in before.iter().zip(after.iter()) {
            assert!((b - a).abs() < 1e-6, "value changed under rotation: {b} -> {a}");
        }
        match &doc.get(d).unwrap().kind {
            MeasurementKind::Distance { p1, p2 } => {
                assert!((p1[0] - 50.0).abs() < 1e-4 && p1[1].abs() < 1e-4);
                assert!((p2[0] - 10.0).abs() < 1e-4 && (p2[1] - 30.0).abs() < 1e-4);
            }
            other => panic!("unexpected {other:?}"),
        }
        match &doc.get(a).unwrap().kind {
            MeasurementKind::Angle { p1, vertex, p2 } => {
                assert!((p1[0] - 50.0).abs() < 1e-4 && (p1[1] - 10.0).abs() < 1e-4);
                assert!((vertex[0] - 50.0).abs() < 1e-4 && vertex[1].abs() < 1e-4);
                assert!((p2[0] - 40.0).abs() < 1e-4 && p2[1].abs() < 1e-4);
            }
            other => panic!("unexpected {other:?}"),
        }
        match &doc.get(p).unwrap().kind {
            MeasurementKind::Point { p } => {
                assert!((p[0] - 16.0).abs() < 1e-4 && (p[1] - 12.0).abs() < 1e-4);
            }
            other => panic!("unexpected {other:?}"),
        }
    }
}
