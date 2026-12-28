//! Marking + calibrated measurement state, view transform and pure helpers.
//!
//! Everything geometric is stored in **image pixel coordinates**; the canvas
//! maps to/from screen points through [`ViewTransform`] (fit scale + zoom + pan
//! relative to the canvas rectangle). This module is UI-framework-light: it
//! owns the tool/pending/selection state and the `om-annotate` /
//! `om-measure` documents so the canvas, dock, inspector and unit tests all
//! share the same logic.

use std::path::{Path, PathBuf};

use eframe::egui::{vec2, Color32, Pos2, Rect, Vec2};
use om_annotate::{palette, Annotation, AnnotationDocument, AnnotationKind};
use om_measure::{
    distance_px, evaluate_with_unit, Calibration, EvaluatedMeasurement, LengthUnit, Measurement,
    MeasurementDocument, MeasurementKind, Tolerance, Verdict,
};

use crate::session::CameraSession;

/// Lime selection/UI accent on the (always dark) canvas.
pub const ACCENT: Color32 = Color32::from_rgb(0xC9, 0xF2, 0x6B);

/// Canvas tool. Shortcuts: V Select, N Callout, T Text, B Highlight, A Arrow,
/// P Pin, G Trace, M Quick Caliper. `C` opens calibration (not a tool).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Tool {
    #[default]
    Select,
    Callout,
    Text,
    Highlight,
    Arrow,
    Pin,
    Trace,
    QuickCaliper,
}

impl Tool {
    pub const ALL: [Tool; 8] = [
        Tool::Select,
        Tool::Callout,
        Tool::Text,
        Tool::Highlight,
        Tool::Arrow,
        Tool::Pin,
        Tool::Trace,
        Tool::QuickCaliper,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Tool::Select => "Select",
            Tool::Callout => "Callout",
            Tool::Text => "Text",
            Tool::Highlight => "Highlight",
            Tool::Arrow => "Arrow",
            Tool::Pin => "Pin",
            Tool::Trace => "Trace",
            Tool::QuickCaliper => "Quick Caliper",
        }
    }

    pub fn shortcut(self) -> &'static str {
        match self {
            Tool::Select => "V",
            Tool::Callout => "N",
            Tool::Text => "T",
            Tool::Highlight => "B",
            Tool::Arrow => "A",
            Tool::Pin => "P",
            Tool::Trace => "G",
            Tool::QuickCaliper => "M",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Tool::Select => "Select: click a marking or caliper · drag to pan · scroll to zoom",
            Tool::Callout => {
                "Callout: click a target, type a label, Enter commits and re-arms the next badge · Esc ends"
            }
            Tool::Text => {
                "Text: click where the label should start, type, Enter commits · Esc ends"
            }
            Tool::Highlight => "Highlight: drag a rectangle around the area of interest",
            Tool::Arrow => "Arrow: drag from the tail to the point you want to call out",
            Tool::Pin => "Pin: click to drop a pin dot",
            Tool::Trace => "Trace: drag along a track or pin row · released stroke is simplified",
            Tool::QuickCaliper => {
                "Quick Caliper: click two points · click again for the next · K pins · Esc cancels"
            }
        }
    }

    pub fn paints_calipers(self) -> bool {
        matches!(self, Tool::QuickCaliper)
    }

    /// Tools that draw their geometry with a press-drag-release gesture.
    pub fn uses_drag(self) -> bool {
        matches!(self, Tool::Highlight | Tool::Arrow | Tool::Trace)
    }
}

/// Quick Caliper measurement kind chosen on the caliper HUD.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum CaliperKind {
    #[default]
    Distance,
    Width,
    Diameter,
}

impl CaliperKind {
    pub const ALL: [(CaliperKind, &'static str); 3] = [
        (CaliperKind::Distance, "Distance"),
        (CaliperKind::Width, "Width"),
        (CaliperKind::Diameter, "Diameter"),
    ];
}

/// In-progress canvas gesture in image pixel coordinates.
#[derive(Clone, Debug, PartialEq, Default)]
pub enum CanvasPending {
    #[default]
    None,
    DragRect {
        start: [f32; 2],
        current: [f32; 2],
    },
    DragArrow {
        start: [f32; 2],
        current: [f32; 2],
    },
    DragTrace {
        points: Vec<[f32; 2]>,
    },
    /// Quick Caliper first click.
    CaliperFirst {
        p1: [f32; 2],
    },
    /// Calibration wizard first click.
    CalibrationFirst {
        p1: [f32; 2],
    },
}

/// Inline label editor opened right after placing a callout/text.
#[derive(Clone, Debug)]
pub struct TextEntry {
    pub annotation_id: u64,
    pub buffer: String,
    pub first_frame: bool,
    /// Callouts chain: Enter commits and keeps the Callout tool armed.
    pub chain: bool,
}

/// Which object the inspector edit buffers belong to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BufferTarget {
    Annotation(u64),
    Measurement(u64),
}

/// Tolerance editor mode in the inspector.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum TolMode {
    #[default]
    None,
    PlusMinus,
    Min,
    Max,
}

impl TolMode {
    pub const ALL: [(TolMode, &'static str); 4] = [
        (TolMode::None, "None"),
        (TolMode::PlusMinus, "Nominal ± tol"),
        (TolMode::Min, "Min (≥)"),
        (TolMode::Max, "Max (≤)"),
    ];

    pub fn label(self) -> &'static str {
        Self::ALL
            .iter()
            .find(|(m, _)| *m == self)
            .map(|(_, l)| *l)
            .unwrap_or("None")
    }

    pub fn of(t: Option<Tolerance>) -> Self {
        match t {
            Some(Tolerance::PlusMinus { .. }) => TolMode::PlusMinus,
            Some(Tolerance::Min { .. }) => TolMode::Min,
            Some(Tolerance::Max { .. }) => TolMode::Max,
            _ => TolMode::None,
        }
    }
}

/// Screen ↔ image transform for the canvas: the image rectangle is centred in
/// the canvas (plus pan) and sized `image_px * scale`, where `scale` is logical
/// points per image pixel (`zoom / ppp`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewTransform {
    /// Full canvas rectangle in logical points.
    pub canvas: Rect,
    /// On-screen rectangle of the image.
    pub img_rect: Rect,
    /// Logical points per image pixel.
    pub scale: f32,
}

impl ViewTransform {
    pub fn new(canvas: Rect, pan: Vec2, image_size: [u32; 2], scale: f32) -> Self {
        let size = vec2(
            image_size[0].max(1) as f32 * scale,
            image_size[1].max(1) as f32 * scale,
        );
        Self {
            canvas,
            img_rect: Rect::from_center_size(canvas.center() + pan, size),
            scale,
        }
    }

    /// Image pixel → screen points (uses the exact canvas centre + pan).
    pub fn image_to_screen(&self, p: [f32; 2]) -> Pos2 {
        self.img_rect.min + vec2(p[0] * self.scale, p[1] * self.scale)
    }

    /// Screen points → image pixel (not clamped; may fall outside the image).
    pub fn screen_to_image(&self, pos: Pos2) -> [f32; 2] {
        if self.scale <= 0.0 {
            return [0.0, 0.0];
        }
        let d = pos - self.img_rect.min;
        [d.x / self.scale, d.y / self.scale]
    }

    /// Screen → image pixel clamped to `[0, w] × [0, h]`.
    pub fn screen_to_image_clamped(&self, pos: Pos2, dims: [u32; 2]) -> [f32; 2] {
        let p = self.screen_to_image(pos);
        [
            p[0].clamp(0.0, dims[0] as f32),
            p[1].clamp(0.0, dims[1] as f32),
        ]
    }

    /// A length in screen points expressed in image pixels.
    pub fn screen_len_to_image(&self, pts: f32) -> f32 {
        if self.scale > 0.0 {
            pts / self.scale
        } else {
            0.0
        }
    }

    /// Image rectangle `[x, y, w, h]` → screen rectangle (normalised).
    pub fn image_rect_to_screen(&self, r: [f32; 4]) -> Rect {
        let a = self.image_to_screen([r[0], r[1]]);
        let b = self.image_to_screen([r[0] + r[2], r[1] + r[3]]);
        Rect::from_two_pos(a, b)
    }
}

/// All marking + measurement state owned by the app.
pub struct MarkingState {
    pub tool: Tool,
    pub annotations: AnnotationDocument,
    pub measurements: MeasurementDocument,
    pub calibration: Option<Calibration>,
    pub display_unit: LengthUnit,
    pub caliper_kind: CaliperKind,
    pub selected_annotation: Option<u64>,
    pub selected_measurement: Option<u64>,
    /// Pinned ("always-on") measurement ids.
    pub pinned: Vec<u64>,
    pub pending: CanvasPending,
    pub text_entry: Option<TextEntry>,

    // Calibration wizard / window state
    pub calib_window: bool,
    pub calib_picking: bool,
    pub calib_known: String,
    pub calib_unit: LengthUnit,
    pub calib_note: String,
    pub calib_error: Option<String>,
    /// Screen rect of the calibration window (excluded from canvas input).
    pub calib_window_rect: Option<Rect>,

    // Inspector edit buffers (synced when the selection changes)
    pub buffer_for: Option<BufferTarget>,
    pub label_buffer: String,
    pub badge_buffer: String,
    pub tol_mode: TolMode,
    pub tol_nominal: String,
    pub tol_tol: String,
    pub tol_limit: String,

    /// Screen rectangles of floating UI overlays that must swallow canvas clicks.
    pub overlay_blocks: Vec<Rect>,
}

impl Default for MarkingState {
    fn default() -> Self {
        Self::new()
    }
}

impl MarkingState {
    pub fn new() -> Self {
        Self {
            tool: Tool::Select,
            annotations: AnnotationDocument::new(),
            measurements: MeasurementDocument::new(),
            calibration: None,
            display_unit: LengthUnit::Millimeters,
            caliper_kind: CaliperKind::Distance,
            selected_annotation: None,
            selected_measurement: None,
            pinned: Vec::new(),
            pending: CanvasPending::None,
            text_entry: None,
            calib_window: false,
            calib_picking: false,
            calib_known: "2.54".to_string(),
            calib_unit: LengthUnit::Millimeters,
            calib_note: String::new(),
            calib_error: None,
            calib_window_rect: None,
            buffer_for: None,
            label_buffer: String::new(),
            badge_buffer: String::new(),
            tol_mode: TolMode::None,
            tol_nominal: String::new(),
            tol_tol: String::new(),
            tol_limit: String::new(),
            overlay_blocks: Vec::new(),
        }
    }

    // ------------------------------------------------------------------ tools

    pub fn set_tool(&mut self, tool: Tool) {
        if self.tool == tool && !self.calib_picking {
            return;
        }
        self.commit_text_entry();
        self.tool = tool;
        self.pending = CanvasPending::None;
        self.calib_picking = false;
    }

    /// Esc: commit any open label, cancel pending drag/pick and return to Select.
    /// Returns `true` when something was cancelled.
    pub fn escape(&mut self) -> bool {
        let had = self.tool != Tool::Select
            || self.pending != CanvasPending::None
            || self.text_entry.is_some()
            || self.calib_picking;
        self.commit_text_entry();
        self.pending = CanvasPending::None;
        self.calib_picking = false;
        self.tool = Tool::Select;
        had
    }

    pub fn open_text_entry(&mut self, annotation_id: u64, chain: bool) {
        self.commit_text_entry();
        self.text_entry = Some(TextEntry {
            annotation_id,
            buffer: String::new(),
            first_frame: true,
            chain,
        });
    }

    /// Close the inline editor and write its buffer into the annotation.
    pub fn commit_text_entry(&mut self) {
        let Some(entry) = self.text_entry.take() else {
            return;
        };
        if self.annotations.annotation(entry.annotation_id).is_some() {
            self.annotations
                .update_annotation_text(entry.annotation_id, entry.buffer.trim().to_string());
        }
    }

    // --------------------------------------------------------------- selection

    pub fn select_annotation(&mut self, id: u64) {
        self.selected_annotation = Some(id);
        self.selected_measurement = None;
    }

    pub fn select_measurement(&mut self, id: u64) {
        self.selected_measurement = Some(id);
        self.selected_annotation = None;
    }

    pub fn clear_selection(&mut self) {
        self.selected_annotation = None;
        self.selected_measurement = None;
    }

    /// Delete the selected measurement (else annotation). Returns `true` if
    /// anything was removed. Annotations are removed with undo support.
    pub fn delete_selected(&mut self) -> bool {
        if let Some(id) = self.selected_annotation.take() {
            if self.annotations.remove_annotation(id) {
                self.text_entry = None;
                self.buffer_for = None;
                return true;
            }
        }
        if let Some(id) = self.selected_measurement.take() {
            self.pinned.retain(|p| *p != id);
            self.buffer_for = None;
            return self.measurements.remove(id);
        }
        false
    }

    /// Drop stale ids after undo/redo/removal so the UI never points at ghosts.
    pub fn validate_selection(&mut self) {
        if let Some(id) = self.selected_annotation {
            if self.annotations.annotation(id).is_none() {
                self.selected_annotation = None;
            }
        }
        if let Some(id) = self.selected_measurement {
            if self.measurements.get(id).is_none() {
                self.selected_measurement = None;
            }
        }
        if let Some(e) = &self.text_entry {
            if self.annotations.annotation(e.annotation_id).is_none() {
                self.text_entry = None;
            }
        }
        let (anns, meas) = (&self.annotations, &self.measurements);
        self.pinned.retain(|id| meas.get(*id).is_some());
        if let Some(t) = self.buffer_for {
            let alive = match t {
                BufferTarget::Annotation(id) => anns.annotation(id).is_some(),
                BufferTarget::Measurement(id) => meas.get(id).is_some(),
            };
            if !alive {
                self.buffer_for = None;
            }
        }
    }

    pub fn undo(&mut self) -> bool {
        // Undo while typing drops the open editor instead of committing it.
        self.text_entry = None;
        let ok = self.annotations.undo();
        if ok {
            self.validate_selection();
        }
        ok
    }

    pub fn redo(&mut self) -> bool {
        self.text_entry = None;
        let ok = self.annotations.redo();
        if ok {
            self.validate_selection();
        }
        ok
    }

    // ------------------------------------------------------------- calibration

    /// Store (or clear) the calibration on both the app state and the document.
    pub fn set_calibration(&mut self, cal: Option<Calibration>) {
        self.calibration = cal.clone();
        self.measurements.set_calibration(cal);
    }

    /// Status-bar text plus whether a valid calibration is present.
    pub fn calibration_chip(&self) -> (String, bool) {
        match &self.calibration {
            Some(c) if c.is_valid() => (
                format!(
                    "Calibrated · {} µm/px",
                    format_microns_per_px(c.microns_per_px)
                ),
                true,
            ),
            _ => ("Uncalibrated · px".to_string(), false),
        }
    }

    /// Known length from the wizard inputs, converted to µm.
    pub fn known_length_um(&self) -> Result<f64, String> {
        let raw: f64 = self
            .calib_known
            .trim()
            .replace(',', ".")
            .parse()
            .map_err(|_| "Enter a known length as a number".to_string())?;
        if !raw.is_finite() || raw <= 0.0 {
            return Err("Known length must be greater than zero".to_string());
        }
        Ok(self.calib_unit.to_um(raw))
    }

    /// Calibrate from the two picked image points and the wizard's known length.
    pub fn apply_two_point_calibration(
        &mut self,
        p1: [f32; 2],
        p2: [f32; 2],
    ) -> Result<Calibration, String> {
        let known_um = self.known_length_um()?;
        let cal = Calibration::calibrate_two_point(p1, p2, known_um).map_err(|e| e.to_string())?;
        let note = self.calib_note.trim();
        let cal = if note.is_empty() {
            cal
        } else {
            cal.with_note(note)
        };
        self.set_calibration(Some(cal.clone()));
        Ok(cal)
    }

    pub fn set_display_unit(&mut self, unit: LengthUnit) {
        self.display_unit = unit;
        self.measurements.default_unit = unit;
    }

    // ------------------------------------------------------------ measurements

    pub fn evaluated(&self, m: &Measurement) -> EvaluatedMeasurement {
        evaluate_with_unit(m, self.calibration.as_ref(), self.display_unit)
    }

    /// Create a caliper measurement of the current kind between two image
    /// points. Degenerate (sub-half-pixel) spans are ignored. Returns the id.
    pub fn commit_caliper(&mut self, p1: [f32; 2], p2: [f32; 2]) -> Option<u64> {
        if distance_px(p1, p2) < 0.5 {
            return None;
        }
        let id = match self.caliper_kind {
            CaliperKind::Distance => self.measurements.add_distance(p1, p2),
            CaliperKind::Width => self.measurements.add_width(p1, p2),
            CaliperKind::Diameter => self.measurements.add_diameter(p1, p2),
        };
        self.select_measurement(id);
        Some(id)
    }

    pub fn is_pinned(&self, id: u64) -> bool {
        self.pinned.contains(&id)
    }

    /// Toggle the pin on `id`; returns the new pinned state.
    pub fn toggle_pin(&mut self, id: u64) -> bool {
        if self.measurements.get(id).is_none() {
            return false;
        }
        if let Some(pos) = self.pinned.iter().position(|p| *p == id) {
            self.pinned.remove(pos);
            false
        } else {
            self.pinned.push(id);
            true
        }
    }

    /// `K`: toggle the pin on the selected (or most recent) measurement.
    pub fn pin_last(&mut self) -> Option<(u64, bool)> {
        let id = self
            .selected_measurement
            .or_else(|| self.measurements.measurements.last().map(|m| m.id))?;
        let pinned = self.toggle_pin(id);
        Some((id, pinned))
    }

    pub fn clear_measurements(&mut self) -> usize {
        let n = self.measurements.len();
        self.measurements.measurements.clear();
        self.pinned.clear();
        self.selected_measurement = None;
        if self.measurements.next_id < 1 {
            self.measurements.next_id = 1;
        }
        if matches!(self.pending, CanvasPending::CaliperFirst { .. }) {
            self.pending = CanvasPending::None;
        }
        if matches!(self.buffer_for, Some(BufferTarget::Measurement(_))) {
            self.buffer_for = None;
        }
        n
    }

    // ----------------------------------------------------------------- layers

    pub fn new_layer(&mut self) -> u64 {
        let inks = [
            palette::SILKSCREEN,
            palette::MARKER_YELLOW,
            palette::SKY,
            palette::MINT,
            palette::CORAL,
            palette::MAGENTA,
        ];
        let n = self.annotations.layers.len();
        self.annotations
            .add_layer(format!("Layer {}", n + 1), inks[n % inks.len()])
    }

    // ------------------------------------------------------------ edit buffers

    /// Load the inspector buffers when the selection target changed.
    pub fn ensure_buffers(&mut self) {
        let target = if let Some(id) = self.selected_measurement {
            self.measurements
                .get(id)
                .map(|_| BufferTarget::Measurement(id))
        } else if let Some(id) = self.selected_annotation {
            self.annotations
                .annotation(id)
                .map(|_| BufferTarget::Annotation(id))
        } else {
            None
        };
        if target == self.buffer_for {
            return;
        }
        self.buffer_for = target;
        match target {
            Some(BufferTarget::Measurement(id)) => {
                let Some(m) = self.measurements.get(id) else {
                    return;
                };
                self.label_buffer = m.label.clone().unwrap_or_default();
                self.tol_mode = TolMode::of(m.tolerance);
                let scale = if m.kind.is_angle() {
                    1.0
                } else {
                    1.0 / self.display_unit.microns_per_unit()
                };
                let (nominal, tol, limit) = match m.tolerance {
                    Some(Tolerance::PlusMinus { nominal, tol }) => (
                        fmt_edit_num(nominal * scale),
                        fmt_edit_num(tol * scale),
                        String::new(),
                    ),
                    Some(Tolerance::Min { min }) => {
                        (String::new(), String::new(), fmt_edit_num(min * scale))
                    }
                    Some(Tolerance::Max { max }) => {
                        (String::new(), String::new(), fmt_edit_num(max * scale))
                    }
                    _ => (String::new(), String::new(), String::new()),
                };
                self.tol_nominal = nominal;
                self.tol_tol = tol;
                self.tol_limit = limit;
            }
            Some(BufferTarget::Annotation(id)) => {
                self.label_buffer = self
                    .annotations
                    .annotation(id)
                    .and_then(|a| a.text.clone())
                    .unwrap_or_default();
                self.badge_buffer = self
                    .annotations
                    .annotation(id)
                    .and_then(|a| a.badge)
                    .map(|b| b.to_string())
                    .unwrap_or_default();
            }
            None => {}
        }
    }

    /// Live preview of the tolerance currently typed in the inspector.
    pub fn preview_tolerance(&self, m: &Measurement) -> Result<Tolerance, String> {
        let unit = if m.kind.is_angle() {
            LengthUnit::Micrometers
        } else {
            self.display_unit
        };
        tolerance_from_inputs(
            self.tol_mode,
            &self.tol_nominal,
            &self.tol_tol,
            &self.tol_limit,
            unit,
            m.kind.is_angle(),
        )
    }
}

// ---------------------------------------------------------------------------
// Pure helpers
// ---------------------------------------------------------------------------

/// `25.4` → `"25.40"`, `0.42` → `"0.420"`, `120` → `"120.0"`.
pub fn format_microns_per_px(um_per_px: f64) -> String {
    if !um_per_px.is_finite() {
        return "—".to_string();
    }
    let v = um_per_px.abs();
    if v >= 100.0 {
        format!("{um_per_px:.1}")
    } else if v >= 1.0 {
        format!("{um_per_px:.2}")
    } else {
        format!("{um_per_px:.3}")
    }
}

fn fmt_edit_num(v: f64) -> String {
    if !v.is_finite() || v == 0.0 {
        return String::new();
    }
    let s = format!("{v:.4}");
    let s = s.trim_end_matches('0').trim_end_matches('.').to_string();
    s
}

/// Display text for a tolerance in the current display unit, e.g. `"12.4 ±0.15 mm"`.
pub fn tolerance_display(
    t: Option<Tolerance>,
    is_angle: bool,
    calibrated: bool,
    unit: LengthUnit,
) -> String {
    match t {
        Some(t) if !t.is_none() => {
            if is_angle {
                t.describe("°")
            } else if calibrated {
                t.scaled(1.0 / unit.microns_per_unit())
                    .describe(unit.symbol())
            } else {
                t.describe("µm")
            }
        }
        _ => "—".to_string(),
    }
}

/// Parse inspector tolerance inputs (in `unit`, or degrees for angles) into a
/// native [`Tolerance`] (µm for lengths, degrees for angles).
pub fn tolerance_from_inputs(
    mode: TolMode,
    nominal: &str,
    tol: &str,
    limit: &str,
    unit: LengthUnit,
    is_angle: bool,
) -> Result<Tolerance, String> {
    let parse = |s: &str| {
        s.trim()
            .replace(',', ".")
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
    };
    let to_native = |v: f64| if is_angle { v } else { unit.to_um(v) };
    match mode {
        TolMode::None => Ok(Tolerance::None),
        TolMode::PlusMinus => {
            let n = parse(nominal).ok_or_else(|| "Enter a nominal value".to_string())?;
            let t = parse(tol).ok_or_else(|| "Enter a tolerance".to_string())?;
            if t < 0.0 {
                return Err("Tolerance cannot be negative".to_string());
            }
            Ok(Tolerance::PlusMinus {
                nominal: to_native(n),
                tol: to_native(t.abs()),
            })
        }
        TolMode::Min => {
            let v = parse(limit).ok_or_else(|| "Enter a minimum".to_string())?;
            Ok(Tolerance::Min { min: to_native(v) })
        }
        TolMode::Max => {
            let v = parse(limit).ok_or_else(|| "Enter a maximum".to_string())?;
            Ok(Tolerance::Max { max: to_native(v) })
        }
    }
}

/// `✓ PASS` / `✕ FAIL` colour for a verdict, or `None` when unset.
pub fn verdict_color(v: Verdict) -> Option<Color32> {
    match v {
        Verdict::Pass => Some(Color32::from_rgb(0x6F, 0xDD, 0x9A)),
        Verdict::Fail => Some(Color32::from_rgb(0xFF, 0x6B, 0x6B)),
        Verdict::Unset => None,
    }
}

pub fn verdict_text(v: Verdict) -> &'static str {
    match v {
        Verdict::Pass => "PASS",
        Verdict::Fail => "FAIL",
        Verdict::Unset => "—",
    }
}

/// Export folder: `~/Pictures/OpenMicro/export`.
pub fn export_dir() -> PathBuf {
    CameraSession::snap_dir().join("export")
}

/// Write `content` as `<dir>/<prefix>_<stamp>.csv` (numeric suffix on clash).
pub fn export_csv_in(
    dir: &Path,
    prefix: &str,
    content: &str,
    stamp: &str,
) -> Result<PathBuf, String> {
    if prefix.is_empty()
        || !prefix
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return Err(format!("invalid export prefix: {prefix}"));
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
    let mut path = dir.join(format!("{prefix}_{stamp}.csv"));
    let mut n = 1;
    while path.exists() {
        path = dir.join(format!("{prefix}_{stamp}_{n}.csv"));
        n += 1;
    }
    std::fs::write(&path, content)
        .map_err(|e| format!("could not write {}: {e}", path.display()))?;
    Ok(path)
}

/// Write a CSV export into the user's export folder with a UTC timestamp.
pub fn export_csv(prefix: &str, content: &str) -> Result<PathBuf, String> {
    export_csv_in(&export_dir(), prefix, content, &crate::session::utc_stamp())
}

/// Default callout label offset (image pixels) so the chip sits ~ (52, -38)
/// screen points up-right of the anchor at the current zoom.
pub fn default_callout_offset(scale: f32) -> [f32; 2] {
    let s = if scale > 0.0 { scale } else { 1.0 };
    [52.0 / s, -38.0 / s]
}

/// Simplify a freehand stroke: drop points closer than `min_dist` image pixels
/// to the last kept point, then thin to at most `max_points` (ends kept).
pub fn simplify_trace(points: &[[f32; 2]], min_dist: f32, max_points: usize) -> Vec<[f32; 2]> {
    let mut out: Vec<[f32; 2]> = Vec::new();
    for p in points {
        if !p[0].is_finite() || !p[1].is_finite() {
            continue;
        }
        match out.last() {
            Some(last) if distance_px(*last, *p) < min_dist as f64 => {}
            _ => out.push(*p),
        }
    }
    // Always keep the final point: append it when it is far enough from the
    // last kept point, otherwise replace that point so the gap stays >= min_dist.
    if let Some(last) = points
        .last()
        .copied()
        .filter(|p| p[0].is_finite() && p[1].is_finite())
    {
        match out.last().copied() {
            None => out.push(last),
            Some(prev) if distance_px(prev, last) > 1e-6 => {
                if distance_px(prev, last) >= f64::from(min_dist) {
                    out.push(last);
                } else if out.len() >= 2 {
                    *out.last_mut().expect("non-empty") = last;
                } else {
                    out.push(last);
                }
            }
            _ => {}
        }
    }
    let max_points = max_points.max(2);
    if out.len() > max_points {
        let n = out.len();
        let mut thin = Vec::with_capacity(max_points);
        for i in 0..max_points {
            let idx = i * (n - 1) / (max_points - 1);
            thin.push(out[idx]);
        }
        out = thin;
    }
    out
}

/// Colour of an annotation from its RGB ink.
pub fn ink_color(a: &Annotation) -> Color32 {
    Color32::from_rgb(a.color[0], a.color[1], a.color[2])
}

// ---------------------------------------------------------------------------
// Hit-testing (image pixel space; `tol` is the pick radius in image pixels)
// ---------------------------------------------------------------------------

fn dist_point_segment(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
    let ab = [b[0] - a[0], b[1] - a[1]];
    let ap = [p[0] - a[0], p[1] - a[1]];
    let len2 = ab[0] * ab[0] + ab[1] * ab[1];
    let t = if len2 > 1e-9 {
        ((ap[0] * ab[0] + ap[1] * ab[1]) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let c = [a[0] + ab[0] * t, a[1] + ab[1] * t];
    ((p[0] - c[0]).powi(2) + (p[1] - c[1]).powi(2)).sqrt()
}

fn dist_point(p: [f32; 2], q: [f32; 2]) -> f32 {
    ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2)).sqrt()
}

fn dist_polyline(p: [f32; 2], points: &[[f32; 2]]) -> f32 {
    if points.is_empty() {
        return f32::INFINITY;
    }
    if points.len() == 1 {
        return dist_point(p, points[0]);
    }
    points
        .windows(2)
        .map(|w| dist_point_segment(p, w[0], w[1]))
        .fold(f32::INFINITY, f32::min)
}

/// True when image point `p` picks `ann`. `tol` is the screen pick radius
/// (≈10 pt) converted to image pixels; chip extents scale with it.
pub fn hit_annotation(ann: &Annotation, p: [f32; 2], tol: f32) -> bool {
    match &ann.kind {
        AnnotationKind::Callout {
            anchor,
            label_offset,
        } => {
            if dist_point(p, *anchor) <= tol * 1.6 {
                return true;
            }
            let lbl = [anchor[0] + label_offset[0], anchor[1] + label_offset[1]];
            (p[0] - lbl[0]).abs() <= tol * 4.0 && (p[1] - lbl[1]).abs() <= tol * 1.3
        }
        AnnotationKind::Text { pos } => {
            (p[0] - pos[0]).abs() <= tol * 4.0 && (p[1] - pos[1] - tol * 0.8).abs() <= tol * 1.3
        }
        AnnotationKind::HighlightRect { rect } => {
            let x0 = rect[0].min(rect[0] + rect[2]) - tol;
            let x1 = rect[0].max(rect[0] + rect[2]) + tol;
            let y0 = rect[1].min(rect[1] + rect[3]) - tol;
            let y1 = rect[1].max(rect[1] + rect[3]) + tol;
            p[0] >= x0 && p[0] <= x1 && p[1] >= y0 && p[1] <= y1
        }
        AnnotationKind::HighlightEllipse { center, radii } => {
            let rx = radii[0].abs().max(tol * 0.5);
            let ry = radii[1].abs().max(tol * 0.5);
            let nx = (p[0] - center[0]) / (rx + tol);
            let ny = (p[1] - center[1]) / (ry + tol);
            nx * nx + ny * ny <= 1.0
        }
        AnnotationKind::Arrow { from, to } => dist_point_segment(p, *from, *to) <= tol,
        AnnotationKind::Pin { pos } => dist_point(p, *pos) <= tol * 1.6,
        AnnotationKind::Trace { points } => dist_polyline(p, points) <= tol,
    }
}

/// True when image point `p` picks measurement `m`.
pub fn hit_measurement(m: &Measurement, p: [f32; 2], tol: f32) -> bool {
    match &m.kind {
        MeasurementKind::Distance { p1, p2 }
        | MeasurementKind::Width { p1, p2 }
        | MeasurementKind::Diameter { p1, p2 }
        | MeasurementKind::LineProfile { p1, p2 } => {
            let mid = [(p1[0] + p2[0]) * 0.5, (p1[1] + p2[1]) * 0.5];
            dist_point_segment(p, *p1, *p2) <= tol
                || dist_point(p, *p1) <= tol * 1.6
                || dist_point(p, *p2) <= tol * 1.6
                || (dist_point(p, mid) <= tol * 5.0)
        }
        MeasurementKind::Angle { p1, vertex, p2 } => {
            dist_point_segment(p, *vertex, *p1) <= tol
                || dist_point_segment(p, *vertex, *p2) <= tol
                || dist_point(p, *vertex) <= tol * 2.0
        }
        MeasurementKind::Point { p: q } => dist_point(p, *q) <= tol * 1.6,
    }
}

/// Axis-aligned image-space bounds `[x, y, w, h]` of an annotation's geometry
/// (used for the selected-object outline).
pub fn annotation_bounds(ann: &Annotation) -> Option<[f32; 4]> {
    let mut min = [f32::INFINITY; 2];
    let mut max = [f32::NEG_INFINITY; 2];
    let mut add = |p: [f32; 2]| {
        if p[0].is_finite() && p[1].is_finite() {
            min[0] = min[0].min(p[0]);
            min[1] = min[1].min(p[1]);
            max[0] = max[0].max(p[0]);
            max[1] = max[1].max(p[1]);
        }
    };
    match &ann.kind {
        AnnotationKind::Callout {
            anchor,
            label_offset,
        } => {
            add(*anchor);
            add([anchor[0] + label_offset[0], anchor[1] + label_offset[1]]);
        }
        AnnotationKind::Text { pos } => add(*pos),
        AnnotationKind::HighlightRect { rect } => {
            add([rect[0], rect[1]]);
            add([rect[0] + rect[2], rect[1] + rect[3]]);
        }
        AnnotationKind::HighlightEllipse { center, radii } => {
            add([center[0] - radii[0].abs(), center[1] - radii[1].abs()]);
            add([center[0] + radii[0].abs(), center[1] + radii[1].abs()]);
        }
        AnnotationKind::Arrow { from, to } => {
            add(*from);
            add(*to);
        }
        AnnotationKind::Pin { pos } => add(*pos),
        AnnotationKind::Trace { points } => {
            for p in points {
                add(*p);
            }
        }
    }
    if !min[0].is_finite() || !min[1].is_finite() {
        return None;
    }
    Some([min[0], min[1], max[0] - min[0], max[1] - min[1]])
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::pos2;
    use om_annotate::AnnotationKind;

    fn canvas() -> Rect {
        Rect::from_min_size(pos2(100.0, 50.0), vec2(800.0, 600.0))
    }

    #[test]
    fn transform_identity_roundtrip() {
        // 1000x500 image at 0.5 pt/px is 500x250 pt, centred in the canvas.
        let tr = ViewTransform::new(canvas(), Vec2::ZERO, [1000, 500], 0.5);
        assert_eq!(tr.img_rect.min, pos2(250.0, 225.0));
        assert_eq!(tr.image_to_screen([0.0, 0.0]), pos2(250.0, 225.0));
        assert_eq!(tr.image_to_screen([1000.0, 500.0]), pos2(750.0, 475.0));
        let img = tr.screen_to_image(pos2(500.0, 350.0));
        assert!((img[0] - 500.0).abs() < 1e-3 && (img[1] - 250.0).abs() < 1e-3);
    }

    #[test]
    fn transform_zoom_and_pan_roundtrip() {
        let scale = 4.0;
        let pan = vec2(-33.5, 21.25);
        let tr = ViewTransform::new(canvas(), pan, [1280, 720], scale);
        for p in [[0.0, 0.0], [640.0, 360.0], [1279.5, 719.25], [123.4, 456.7]] {
            let back = tr.screen_to_image(tr.image_to_screen(p));
            assert!((back[0] - p[0]).abs() < 1e-2, "{p:?} -> {back:?}");
            assert!((back[1] - p[1]).abs() < 1e-2, "{p:?} -> {back:?}");
        }
        // Centre of the image lands on canvas centre + pan.
        let mid = tr.image_to_screen([640.0, 360.0]);
        assert!((mid - (canvas().center() + pan)).length() < 1e-3);
    }

    #[test]
    fn transform_clamps_clicks_to_image() {
        let tr = ViewTransform::new(canvas(), Vec2::ZERO, [1000, 500], 0.5);
        let p = tr.screen_to_image_clamped(pos2(0.0, 0.0), [1000, 500]);
        assert_eq!(p, [0.0, 0.0]);
        let p = tr.screen_to_image_clamped(pos2(5000.0, 5000.0), [1000, 500]);
        assert_eq!(p, [1000.0, 500.0]);
    }

    #[test]
    fn transform_point_scale_changes_with_zoom() {
        // Fit at 0.5 and at 4x: the same screen point maps to different pixels.
        let fit = ViewTransform::new(canvas(), Vec2::ZERO, [1000, 500], 0.5);
        let zoom = ViewTransform::new(canvas(), Vec2::ZERO, [1000, 500], 2.0);
        let s = canvas().center() + vec2(50.0, 0.0);
        let a = fit.screen_to_image(s);
        let b = zoom.screen_to_image(s);
        assert!((a[0] - 600.0).abs() < 1e-3);
        assert!((b[0] - 525.0).abs() < 1e-3);
    }

    #[test]
    fn simplify_trace_thins_and_keeps_ends() {
        let pts: Vec<[f32; 2]> = (0..50).map(|i| [i as f32 * 1.0, 0.0]).collect();
        let out = simplify_trace(&pts, 3.0, 500);
        assert!(out.len() < pts.len());
        assert!(out.len() >= 10);
        assert_eq!(out[0], [0.0, 0.0]);
        assert_eq!(*out.last().unwrap(), [49.0, 0.0]);
        for w in out.windows(2) {
            assert!(distance_px(w[0], w[1]) >= 3.0);
        }
        // Cap respected, ends still kept.
        let capped = simplify_trace(&pts, 0.1, 8);
        assert!(capped.len() <= 8);
        assert_eq!(capped[0], pts[0]);
        assert_eq!(*capped.last().unwrap(), *pts.last().unwrap());
        // Degenerate input never panics.
        assert!(simplify_trace(&[], 3.0, 10).is_empty());
        assert_eq!(simplify_trace(&[[1.0, 2.0]], 3.0, 10), vec![[1.0, 2.0]]);
    }

    #[test]
    fn calibration_wiring_updates_measurements_and_formatting() {
        let mut s = MarkingState::new();
        assert_eq!(
            s.calibration_chip(),
            ("Uncalibrated · px".to_string(), false)
        );

        // 100 px == 2.54 mm pin pitch → 25.4 µm/px.
        let cal = s
            .apply_two_point_calibration([10.0, 10.0], [110.0, 10.0])
            .expect("calibration");
        assert!((cal.microns_per_px - 25.4).abs() < 1e-9);
        assert_eq!(
            s.calibration_chip(),
            ("Calibrated · 25.40 µm/px".to_string(), true)
        );
        assert!(s.measurements.calibration.is_some());

        let id = s.commit_caliper([0.0, 0.0], [10.0, 0.0]).expect("caliper");
        assert_eq!(s.selected_measurement, Some(id));
        let ev = s.evaluated(s.measurements.get(id).unwrap());
        assert_eq!(ev.value_display, "0.254 mm");
        assert_eq!(ev.unit, "mm");

        // Display unit only changes the presentation.
        s.set_display_unit(LengthUnit::Mils);
        assert_eq!(s.measurements.default_unit, LengthUnit::Mils);
        let ev = s.evaluated(s.measurements.get(id).unwrap());
        assert_eq!(ev.value_display, "10.00 mil");
        s.set_display_unit(LengthUnit::Micrometers);
        let ev = s.evaluated(s.measurements.get(id).unwrap());
        assert_eq!(ev.value_display, "254.0 µm");
        s.set_display_unit(LengthUnit::Millimeters);

        // Re-calibration changes existing measurements automatically.
        s.calib_known = "1.27".into();
        let cal2 = s
            .apply_two_point_calibration([0.0, 0.0], [100.0, 0.0])
            .expect("recal");
        assert!((cal2.microns_per_px - 12.7).abs() < 1e-9);
        let ev = s.evaluated(s.measurements.get(id).unwrap());
        assert_eq!(ev.value_display, "0.127 mm");

        // Clearing falls back to pixels.
        s.set_calibration(None);
        let ev = s.evaluated(s.measurements.get(id).unwrap());
        assert_eq!(ev.value_display, "10.00 px");
        assert!(!ev.calibrated);
    }

    #[test]
    fn calibration_rejects_zero_distance_and_bad_known_length() {
        let mut s = MarkingState::new();
        let err = s
            .apply_two_point_calibration([5.0, 5.0], [5.0, 5.0])
            .unwrap_err();
        assert!(err.contains("distinct"), "{err}");
        assert!(s.calibration.is_none());
        assert!(s.measurements.calibration.is_none());

        s.calib_known = "abc".into();
        assert!(s
            .apply_two_point_calibration([0.0, 0.0], [10.0, 0.0])
            .is_err());
        s.calib_known = "-1".into();
        assert!(s
            .apply_two_point_calibration([0.0, 0.0], [10.0, 0.0])
            .is_err());
        s.calib_known = "0".into();
        assert!(s
            .apply_two_point_calibration([0.0, 0.0], [10.0, 0.0])
            .is_err());
        assert!(s.calibration.is_none());

        // 1.27 mm across 50 px → 25.4 µm/px.
        s.calib_known = "1.27".into();
        s.calib_unit = LengthUnit::Millimeters;
        s.calib_note = "pin pitch".into();
        let cal = s
            .apply_two_point_calibration([0.0, 0.0], [0.0, 50.0])
            .unwrap();
        assert!((cal.microns_per_px - 25.4).abs() < 1e-9);
        assert_eq!(cal.note.as_deref(), Some("pin pitch"));
    }

    #[test]
    fn microns_formatting() {
        assert_eq!(format_microns_per_px(25.4), "25.40");
        assert_eq!(format_microns_per_px(0.4213), "0.421");
        assert_eq!(format_microns_per_px(123.46), "123.5");
        assert_eq!(format_microns_per_px(f64::NAN), "—");
    }

    #[test]
    fn caliper_kinds_and_pinning() {
        let mut s = MarkingState::new();
        s.caliper_kind = CaliperKind::Width;
        let a = s.commit_caliper([0.0, 0.0], [12.0, 0.0]).unwrap();
        assert!(matches!(
            s.measurements.get(a).unwrap().kind,
            MeasurementKind::Width { .. }
        ));
        s.caliper_kind = CaliperKind::Diameter;
        let b = s.commit_caliper([0.0, 0.0], [0.0, 9.0]).unwrap();
        assert!(matches!(
            s.measurements.get(b).unwrap().kind,
            MeasurementKind::Diameter { .. }
        ));
        // Degenerate spans are ignored.
        assert!(s.commit_caliper([3.0, 3.0], [3.0, 3.0]).is_none());
        assert_eq!(s.measurements.len(), 2);

        // K pins the selected, else the last measurement.
        assert_eq!(s.pin_last(), Some((b, true)));
        assert!(s.is_pinned(b));
        s.selected_measurement = None;
        assert_eq!(s.pin_last(), Some((b, false)));
        assert!(!s.is_pinned(b));

        // Deleting the selected measurement also unpins it.
        s.select_measurement(a);
        s.toggle_pin(a);
        assert!(s.is_pinned(a));
        assert!(s.delete_selected());
        assert!(!s.is_pinned(a));
        assert!(s.measurements.get(a).is_none());
    }

    #[test]
    fn tolerance_inputs_convert_from_display_unit() {
        let t = tolerance_from_inputs(
            TolMode::PlusMinus,
            "12.4",
            "0.15",
            "",
            LengthUnit::Millimeters,
            false,
        )
        .unwrap();
        match t {
            Tolerance::PlusMinus { nominal, tol } => {
                assert!((nominal - 12_400.0).abs() < 1e-6);
                assert!((tol - 150.0).abs() < 1e-6);
            }
            other => panic!("unexpected {other:?}"),
        }
        assert!(matches!(
            tolerance_from_inputs(TolMode::Min, "", "", "0.25", LengthUnit::Millimeters, false).unwrap(),
            Tolerance::Min { min } if (min - 250.0).abs() < 1e-6
        ));
        assert!(matches!(
            tolerance_from_inputs(TolMode::Max, "", "", "500", LengthUnit::Micrometers, false).unwrap(),
            Tolerance::Max { max } if (max - 500.0).abs() < 1e-6
        ));
        // Angles are already degrees.
        assert!(matches!(
            tolerance_from_inputs(TolMode::Min, "", "", "89.5", LengthUnit::Millimeters, true).unwrap(),
            Tolerance::Min { min } if (min - 89.5).abs() < 1e-9
        ));
        assert_eq!(
            tolerance_from_inputs(TolMode::None, "", "", "", LengthUnit::Millimeters, false)
                .unwrap(),
            Tolerance::None
        );
        assert!(tolerance_from_inputs(
            TolMode::PlusMinus,
            "x",
            "1",
            "",
            LengthUnit::Millimeters,
            false
        )
        .is_err());
        assert!(
            tolerance_from_inputs(TolMode::Min, "", "", "", LengthUnit::Millimeters, false)
                .is_err()
        );
        assert!(tolerance_from_inputs(
            TolMode::PlusMinus,
            "1",
            "-2",
            "",
            LengthUnit::Millimeters,
            false
        )
        .is_err());

        // Display helper converts back and renders verdicts from the document.
        let mut s = MarkingState::new();
        s.calib_known = "2.54".into();
        s.apply_two_point_calibration([0.0, 0.0], [100.0, 0.0])
            .unwrap(); // 25.4 µm/px
        let id = s.commit_caliper([0.0, 0.0], [488.0, 0.0]).unwrap(); // 12.395 mm
        assert_eq!(
            tolerance_display(Some(t), false, true, LengthUnit::Millimeters),
            "12.4 ±0.15 mm"
        );
        s.measurements.get_mut(id).unwrap().tolerance = Some(t);
        let ev = s.evaluated(s.measurements.get(id).unwrap());
        assert_eq!(ev.verdict, Verdict::Pass);
        s.set_display_unit(LengthUnit::Mils);
        let ev = s.evaluated(s.measurements.get(id).unwrap());
        assert_eq!(
            ev.verdict,
            Verdict::Pass,
            "verdict is evaluated in µm, unit-independent"
        );
        assert_eq!(
            tolerance_display(Some(t), false, true, LengthUnit::Mils),
            "488.188976 ±5.905512 mil"
        );
    }

    #[test]
    fn undo_redo_validates_selection() {
        let mut s = MarkingState::new();
        let id = s
            .annotations
            .add_callout([10.0, 10.0], "", default_callout_offset(1.0));
        s.select_annotation(id);
        assert!(s.annotations.can_undo());
        assert!(s.undo());
        assert!(
            s.selected_annotation.is_none(),
            "selection dropped with the annotation"
        );
        assert!(s.annotations.annotation(id).is_none());
        assert!(s.redo());
        assert!(s.annotations.annotation(id).is_some());
        assert!(!s.redo());
    }

    #[test]
    fn inline_text_entry_commits_and_cancels() {
        let mut s = MarkingState::new();
        s.set_tool(Tool::Callout);
        let id = s
            .annotations
            .add_callout([10.0, 10.0], "", default_callout_offset(1.0));
        s.open_text_entry(id, true);
        s.text_entry.as_mut().unwrap().buffer = "  STM32  ".into();
        s.escape();
        assert_eq!(
            s.annotations.annotation(id).unwrap().text.as_deref(),
            Some("STM32")
        );
        assert_eq!(s.tool, Tool::Select);
        assert!(s.text_entry.is_none());
        // Empty text keeps the badge with no label.
        let id2 = s.annotations.add_callout([1.0, 2.0], "", [20.0, -10.0]);
        s.open_text_entry(id2, true);
        s.commit_text_entry();
        assert_eq!(
            s.annotations.annotation(id2).unwrap().text.as_deref(),
            Some("")
        );
        assert_eq!(s.annotations.annotation(id2).unwrap().badge, Some(2));
    }

    #[test]
    fn hit_testing_annotations_and_measurements() {
        let mut doc = AnnotationDocument::new();
        doc.add_callout([50.0, 50.0], "U3", [20.0, -10.0]);
        doc.add_highlight_rect([100.0, 100.0, 40.0, 30.0]);
        doc.add_arrow([10.0, 80.0], [60.0, 80.0]);
        doc.add_pin([200.0, 20.0]);
        doc.add_trace(vec![[0.0, 0.0], [30.0, 30.0], [60.0, 30.0]]);
        let anns: Vec<&Annotation> = doc.annotations().collect();
        assert!(hit_annotation(anns[0], [51.0, 51.0], 5.0)); // callout anchor
        assert!(hit_annotation(anns[0], [70.0, 40.0], 5.0)); // label chip
        assert!(!hit_annotation(anns[0], [52.0, 90.0], 5.0));
        assert!(hit_annotation(anns[1], [120.0, 115.0], 5.0));
        assert!(hit_annotation(anns[1], [98.0, 100.0], 5.0)); // within tol of edge
        assert!(!hit_annotation(anns[1], [90.0, 100.0], 5.0));
        assert!(hit_annotation(anns[2], [35.0, 82.0], 5.0));
        assert!(!hit_annotation(anns[2], [35.0, 95.0], 5.0));
        assert!(hit_annotation(anns[3], [201.0, 21.0], 5.0));
        assert!(hit_annotation(anns[4], [45.0, 32.0], 3.0));
        assert!(!hit_annotation(anns[4], [45.0, 60.0], 3.0));

        let mut m = MeasurementDocument::new();
        let a = m.add_distance([0.0, 0.0], [100.0, 0.0]);
        let b = m.add_width([0.0, 50.0], [0.0, 80.0]);
        let c = m.add_angle([10.0, 0.0], [0.0, 0.0], [0.0, 10.0]);
        assert!(hit_measurement(m.get(a).unwrap(), [50.0, 4.0], 5.0));
        assert!(!hit_measurement(m.get(a).unwrap(), [50.0, 40.0], 5.0));
        assert!(hit_measurement(m.get(b).unwrap(), [4.0, 65.0], 5.0));
        assert!(hit_measurement(m.get(c).unwrap(), [0.0, 0.0], 5.0));
        assert!(hit_measurement(m.get(c).unwrap(), [5.0, 1.0], 5.0));
        assert!(annotation_bounds(anns[1]).is_some());
    }

    #[test]
    fn export_csv_writes_timestamped_files() {
        let dir = std::env::temp_dir().join(format!("om-export-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let p1 = export_csv_in(
            &dir,
            "measurements",
            "id,type\n1,width\n",
            "20260101_120000",
        )
        .unwrap();
        assert!(p1.ends_with("measurements_20260101_120000.csv"));
        assert_eq!(std::fs::read_to_string(&p1).unwrap(), "id,type\n1,width\n");
        // Second export in the same second gets a numeric suffix.
        let p2 = export_csv_in(&dir, "measurements", "x", "20260101_120000").unwrap();
        assert!(p2.ends_with("measurements_20260101_120000_1.csv"));
        // Bad prefix is rejected.
        assert!(export_csv_in(&dir, "../evil", "x", "s").is_err());
        assert!(export_csv_in(&dir, "a b", "x", "s").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn measurement_document_roundtrip_through_state() {
        let mut s = MarkingState::new();
        s.apply_two_point_calibration([0.0, 0.0], [100.0, 0.0])
            .unwrap();
        let id = s.commit_caliper([0.0, 0.0], [50.0, 0.0]).unwrap();
        s.measurements.get_mut(id).unwrap().label = Some("trace".into());
        s.measurements.get_mut(id).unwrap().tolerance = Some(Tolerance::Min { min: 1500.0 });
        let json = s.measurements.to_json().unwrap();
        let doc = MeasurementDocument::from_json(&json).unwrap();
        assert_eq!(doc.measurements.len(), 1);
        let back = evaluate_with_unit(
            doc.get(id).unwrap(),
            doc.calibration.as_ref(),
            LengthUnit::Millimeters,
        );
        assert_eq!(back.value_display, "1.270 mm"); // 50 px * 25.4 µm
        assert_eq!(back.verdict, Verdict::Fail);
        assert_eq!(doc.csv().lines().count(), 2);
    }
}
