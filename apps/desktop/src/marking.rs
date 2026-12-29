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
use om_annotate::{palette, Annotation, AnnotationDocument, AnnotationKind, DEFAULT_INK};
use om_measure::{
    distance_px, evaluate_with_unit, Calibration, EvaluatedMeasurement, LengthUnit, Measurement,
    MeasurementDocument, MeasurementKind, Tolerance, Verdict,
};

use crate::session::CameraSession;

/// Lime selection/UI accent on the (always dark) canvas.
pub const ACCENT: Color32 = Color32::from_rgb(0xC9, 0xF2, 0x6B);

/// Canvas tool. Shortcuts: V Select, N Callout, T Text, B Highlight, A Arrow,
/// P Pin, G Trace, D Auto trace, M Quick Caliper. `C` opens calibration (not a tool).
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
    AutoTrace,
    QuickCaliper,
}

impl Tool {
    pub const ALL: [Tool; 9] = [
        Tool::Select,
        Tool::Callout,
        Tool::Text,
        Tool::Highlight,
        Tool::Arrow,
        Tool::Pin,
        Tool::Trace,
        Tool::AutoTrace,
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
            Tool::AutoTrace => "Auto trace",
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
            Tool::AutoTrace => "D",
            Tool::QuickCaliper => "M",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Tool::Select => {
                "Select: click a marking or caliper · drag a trace point to move it · drag to pan · scroll to zoom"
            }
            Tool::Callout => {
                "Callout: click a target, type a label, Enter commits and re-arms the next badge · Esc ends"
            }
            Tool::Text => {
                "Text: click where the label should start, type, Enter commits · Esc ends"
            }
            Tool::Highlight => "Highlight: drag a rectangle around the area of interest",
            Tool::Arrow => "Arrow: drag from the tail to the point you want to call out",
            Tool::Pin => "Pin: click to drop a pin dot",
            Tool::Trace => {
                "Trace: click points · Enter finish · Backspace undo point · Esc cancel · Shift = free angle"
            }
            Tool::AutoTrace => {
                "Auto trace: click a trace on a still image to detect its path · Esc cancels"
            }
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
        matches!(self, Tool::Highlight | Tool::Arrow)
    }
}

/// Why a live Auto trace click did not produce an annotation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveAutoTraceError {
    /// The live view is not frozen: the user must freeze the frame first.
    Unfrozen,
    /// No displayed RGBA still frame is available yet.
    NoFrame,
    /// The detector rejected the click / image.
    Detect(om_trace::DetectError),
}

/// Pure live Auto trace detection helper: enforces the freeze guard and the
/// displayed RGBA frame requirement, clamps the click inside the frame and
/// runs [`om_trace::detect_trace`]. `frame_rgba` is the displayed frame when it
/// is RGBA8 (else `None`).
pub fn detect_live_auto_trace(
    frozen: bool,
    frame_rgba: Option<(&[u8], u32, u32)>,
    click: [f32; 2],
) -> Result<om_trace::DetectedTrace, LiveAutoTraceError> {
    if !frozen {
        return Err(LiveAutoTraceError::Unfrozen);
    }
    let Some((rgba, width, height)) = frame_rgba else {
        return Err(LiveAutoTraceError::NoFrame);
    };
    if width == 0 || height == 0 {
        return Err(LiveAutoTraceError::Detect(om_trace::DetectError::EmptyImage));
    }
    let click = [
        click[0].clamp(0.0, (width as f32 - 1e-3).max(0.0)),
        click[1].clamp(0.0, (height as f32 - 1e-3).max(0.0)),
    ];
    om_trace::detect_trace(rgba, width, height, click).map_err(LiveAutoTraceError::Detect)
}

/// PCB path-tracing angle snapping mode (persists per viewer for the session).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum TraceSnap {
    /// 45° increments relative to the last committed vertex (default).
    #[default]
    Snap45,
    /// Nearest axis (±x / ±y).
    Ortho90,
    /// Unconstrained pointer position.
    Free,
}

impl TraceSnap {
    pub const ALL: [(TraceSnap, &'static str); 3] = [
        (TraceSnap::Snap45, "45°"),
        (TraceSnap::Ortho90, "90°"),
        (TraceSnap::Free, "Free"),
    ];

    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        match self {
            TraceSnap::Snap45 => "45°",
            TraceSnap::Ortho90 => "90°",
            TraceSnap::Free => "Free",
        }
    }

    pub fn cycle(self) -> Self {
        match self {
            TraceSnap::Snap45 => TraceSnap::Ortho90,
            TraceSnap::Ortho90 => TraceSnap::Free,
            TraceSnap::Free => TraceSnap::Snap45,
        }
    }
}

/// Path palette cycle order (used only for per-path `next_color` cycling).
pub const TRACE_PALETTE: [[u8; 3]; 6] = [
    palette::SILKSCREEN,
    palette::MARKER_YELLOW,
    palette::CORAL,
    palette::SKY,
    palette::MAGENTA,
    palette::MINT,
];

/// Human names matching [`TRACE_PALETTE`] order.
pub const TRACE_PALETTE_NAMES: [&str; 6] = [
    "Silkscreen",
    "Marker yellow",
    "Coral",
    "Sky",
    "Magenta",
    "Mint",
];

/// Display name for an ink colour (falls back to `"Custom"`).
#[allow(dead_code)]
pub fn trace_ink_name(color: [u8; 3]) -> &'static str {
    TRACE_PALETTE
        .iter()
        .position(|c| *c == color)
        .map(|i| TRACE_PALETTE_NAMES[i])
        .unwrap_or("Custom")
}

/// `#RRGGBB` hex string for an ink colour.
pub fn trace_ink_hex(color: [u8; 3]) -> String {
    format!("#{:02X}{:02X}{:02X}", color[0], color[1], color[2])
}

/// Next palette ink after `current`; non-palette colours fall back to silk.
pub fn next_trace_color(current: [u8; 3]) -> [u8; 3] {
    match TRACE_PALETTE.iter().position(|c| *c == current) {
        Some(i) => TRACE_PALETTE[(i + 1) % TRACE_PALETTE.len()],
        None => palette::SILKSCREEN,
    }
}

/// Per-viewer Trace tool options (snap mode, next path colour, swatch popover).
#[derive(Clone, Debug, PartialEq)]
pub struct TraceUiState {
    pub snap: TraceSnap,
    /// Colour the next NEW path will use.
    pub next_color: [u8; 3],
    pub swatch_open: bool,
    /// (active layer id, its ink) last used to initialize `next_color`.
    pub color_source: Option<(Option<u64>, [u8; 3])>,
}

impl Default for TraceUiState {
    fn default() -> Self {
        Self {
            snap: TraceSnap::Snap45,
            next_color: palette::SILKSCREEN,
            swatch_open: false,
            color_source: None,
        }
    }
}

impl TraceUiState {
    /// Re-initialize `next_color` from the active layer ink when the active
    /// layer or its ink changed. Manual picks remain until then.
    pub fn sync_layer(&mut self, layer_id: Option<u64>, ink: [u8; 3]) {
        let source = (layer_id, ink);
        if self.color_source != Some(source) {
            self.color_source = Some(source);
            self.next_color = ink;
        }
    }

    pub fn cycle_snap(&mut self) {
        self.snap = self.snap.cycle();
    }

    /// Record the current active layer source without touching `next_color`
    /// (used after auto-creating the first layer when finishing a new path).
    pub fn adopt_layer_source(&mut self, layer_id: Option<u64>, ink: [u8; 3]) {
        self.color_source = Some((layer_id, ink));
    }
}

/// An open click-to-click path owned by the Trace tool.
#[derive(Clone, Debug, PartialEq)]
pub struct OpenTracePath {
    pub points: Vec<[f32; 2]>,
    pub color: [u8; 3],
    /// Existing trace being extended in place (Continue), else `None`.
    pub continue_id: Option<u64>,
}

/// Endpoint hit for the Continue hover (Idle Trace tool).
#[derive(Clone, Debug, PartialEq)]
pub struct TraceEndpointHit {
    pub id: u64,
    pub color: [u8; 3],
    /// Index of the hovered endpoint in the trace's point list (0 or last).
    pub endpoint_index: usize,
    pub endpoint: [f32; 2],
    pub points: Vec<[f32; 2]>,
}

impl TraceEndpointHit {
    /// Build the open path for continuing this trace from the hovered endpoint.
    /// Points are ordered so the clicked endpoint is the last point; reversing
    /// when the first point was clicked.
    pub fn open_path(&self) -> OpenTracePath {
        let mut points = self.points.clone();
        if self.endpoint_index == 0 && points.len() > 1 {
            points.reverse();
        }
        OpenTracePath {
            points,
            color: self.color,
            continue_id: Some(self.id),
        }
    }
}

/// Outcome of a Trace click (see [`trace_click`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TraceClickOutcome {
    Started,
    Continued(u64),
    Added,
    Ignored,
}

/// Outcome of finishing an open Trace path (see [`finish_trace`]).
#[derive(Clone, Debug, PartialEq)]
pub enum TraceFinish {
    None,
    New {
        points: Vec<[f32; 2]>,
        color: [u8; 3],
    },
    Extend {
        id: u64,
        points: Vec<[f32; 2]>,
        color: [u8; 3],
    },
}

/// In-progress interactive drag of one vertex of an existing Trace annotation.
/// `original` holds the points when the drag began (the checkpointed undo
/// state); `current` is updated every frame and mirrored into the document via
/// `update_trace_points_live`.
#[derive(Clone, Debug, PartialEq)]
pub struct TraceVertexDrag {
    pub id: u64,
    pub index: usize,
    pub original: Vec<[f32; 2]>,
    pub current: Vec<[f32; 2]>,
    pub checkpointed: bool,
    pub moved: bool,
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
    /// Open click-to-click Trace path (straight snapped legs until finished).
    PathOpen {
        points: Vec<[f32; 2]>,
        color: [u8; 3],
        continue_id: Option<u64>,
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

/// Which native viewport a canvas surface belongs to. The marking document is
/// shared by both; only the view transform and transient widget ownership
/// (inline label editor, calibration window rect) are per-viewport.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum CanvasTarget {
    /// Main window canvas (Library still viewer uses its own markup type).
    #[default]
    Main,
    /// Mirrored camera popout window.
    Popout,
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
    /// Index of the selected vertex of the selected editable Trace (Select tool).
    pub selected_trace_vertex: Option<usize>,
    /// In-progress vertex drag on the selected editable Trace.
    pub trace_drag: Option<TraceVertexDrag>,
    /// Pinned ("always-on") measurement ids.
    pub pinned: Vec<u64>,
    pub pending: CanvasPending,
    pub text_entry: Option<TextEntry>,
    /// Viewport that owns (renders + focuses) the inline label editor. The
    /// other viewport still paints the annotation's live text preview.
    pub text_entry_view: CanvasTarget,
    /// Trace tool options: snap mode, next path colour, swatch popover.
    pub trace: TraceUiState,
    /// Endpoint hover for Continue (Idle Trace tool).
    pub trace_hover: Option<TraceEndpointHit>,

    // Calibration wizard / window state
    pub calib_window: bool,
    pub calib_picking: bool,
    pub calib_known: String,
    pub calib_unit: LengthUnit,
    pub calib_note: String,
    pub calib_error: Option<String>,
    /// Screen rect of the calibration window per viewport (excluded from that
    /// viewport's canvas input; the window can be shown in both windows).
    pub calib_window_rect_main: Option<Rect>,
    pub calib_window_rect_popout: Option<Rect>,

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
            selected_trace_vertex: None,
            trace_drag: None,
            pinned: Vec::new(),
            pending: CanvasPending::None,
            text_entry: None,
            text_entry_view: CanvasTarget::Main,
            trace: TraceUiState::default(),
            trace_hover: None,
            calib_window: false,
            calib_picking: false,
            calib_known: "2.54".to_string(),
            calib_unit: LengthUnit::Millimeters,
            calib_note: String::new(),
            calib_error: None,
            calib_window_rect_main: None,
            calib_window_rect_popout: None,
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
        self.trace_hover = None;
        if tool != Tool::Trace {
            self.trace.swatch_open = false;
        }
        self.trace_drag = None;
        if tool != Tool::Select {
            self.selected_trace_vertex = None;
        }
        self.calib_picking = false;
    }

    /// Esc: close the Trace swatch popover first, then discard an open Trace
    /// path (staying armed); otherwise clear a selected trace vertex, commit
    /// any open label, cancel pending drag/pick and return to Select. Returns
    /// `true` when something was cancelled.
    pub fn escape(&mut self) -> bool {
        if self.trace.swatch_open {
            self.trace.swatch_open = false;
            return true;
        }
        if self.trace_drag.is_some() {
            // End a vertex drag in place (the checkpoint already exists).
            self.trace_drag = None;
            return true;
        }
        if matches!(self.pending, CanvasPending::PathOpen { .. }) {
            self.pending = CanvasPending::None;
            self.trace_hover = None;
            return true;
        }
        if self.tool == Tool::Select && self.selected_trace_vertex.is_some() {
            self.selected_trace_vertex = None;
            return true;
        }
        let had = self.tool != Tool::Select
            || self.pending != CanvasPending::None
            || self.text_entry.is_some()
            || self.calib_picking;
        self.commit_text_entry();
        self.pending = CanvasPending::None;
        self.calib_picking = false;
        self.trace_hover = None;
        self.tool = Tool::Select;
        had
    }

    /// Open the inline editor for `annotation_id`. `target` is the viewport
    /// that placed the object and therefore owns the floating editor.
    pub fn open_text_entry(&mut self, annotation_id: u64, chain: bool, target: CanvasTarget) {
        self.commit_text_entry();
        self.text_entry = Some(TextEntry {
            annotation_id,
            buffer: String::new(),
            first_frame: true,
            chain,
        });
        self.text_entry_view = target;
    }

    /// Close the inline editor and write its buffer into the annotation.
    pub fn commit_text_entry(&mut self) {
        self.text_entry_view = CanvasTarget::Main;
        let Some(entry) = self.text_entry.take() else {
            return;
        };
        if self.annotations.annotation(entry.annotation_id).is_some() {
            self.annotations
                .update_annotation_text(entry.annotation_id, entry.buffer.trim().to_string());
        }
    }

    /// Hand an inline editor owned by `target` back to the main window: commit
    /// its buffer and reset ownership. Used when the popout window closes so
    /// the main window never shows a stale editor.
    pub fn release_text_entry_from(&mut self, target: CanvasTarget) {
        if self.text_entry.is_some() && self.text_entry_view == target {
            self.commit_text_entry();
        }
        if self.text_entry_view == target {
            self.text_entry_view = CanvasTarget::Main;
        }
    }

    /// Screen rect of the calibration window in `target`'s viewport.
    pub fn calib_window_rect(&self, target: CanvasTarget) -> Option<Rect> {
        match target {
            CanvasTarget::Main => self.calib_window_rect_main,
            CanvasTarget::Popout => self.calib_window_rect_popout,
        }
    }

    pub fn set_calib_window_rect(&mut self, target: CanvasTarget, rect: Option<Rect>) {
        match target {
            CanvasTarget::Main => self.calib_window_rect_main = rect,
            CanvasTarget::Popout => self.calib_window_rect_popout = rect,
        }
    }

    pub fn clear_calib_window_rects(&mut self) {
        self.calib_window_rect_main = None;
        self.calib_window_rect_popout = None;
    }

    // --------------------------------------------------------------- selection

    pub fn select_annotation(&mut self, id: u64) {
        self.selected_annotation = Some(id);
        self.selected_measurement = None;
        self.selected_trace_vertex = None;
        self.trace_drag = None;
    }

    pub fn select_measurement(&mut self, id: u64) {
        self.selected_measurement = Some(id);
        self.selected_annotation = None;
        self.selected_trace_vertex = None;
        self.trace_drag = None;
    }

    pub fn clear_selection(&mut self) {
        self.selected_annotation = None;
        self.selected_measurement = None;
        self.selected_trace_vertex = None;
        self.trace_drag = None;
    }

    /// Delete the selected measurement (else annotation). Returns `true` if
    /// anything was removed. Annotations are removed with undo support. While a
    /// Trace path is open, Backspace/Delete pops its last vertex instead and
    /// never deletes a prior selection. With a trace vertex selected, Delete
    /// removes just that vertex (removing the whole trace when fewer than two
    /// points remain) instead of the annotation.
    pub fn delete_selected(&mut self) -> bool {
        if matches!(self.pending, CanvasPending::PathOpen { .. }) {
            return self.undo_trace_point();
        }
        if self.selected_annotation.is_some() && self.selected_trace_vertex.is_some() {
            if self.remove_selected_trace_vertex() {
                return true;
            }
            // Vertex unavailable (e.g. locked layer): first press clears the
            // vertex selection without deleting the trace.
            self.selected_trace_vertex = None;
            return true;
        }
        if let Some(id) = self.selected_annotation.take() {
            if self.annotations.remove_annotation(id) {
                self.text_entry = None;
                self.text_entry_view = CanvasTarget::Main;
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
    /// Also clears the selected trace vertex / drag when the selection is no
    /// longer an editable Trace or the vertex index is out of range.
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
        if let Some(id) = self.selected_annotation {
            if !trace_editable(&self.annotations, id) {
                self.selected_trace_vertex = None;
            } else if let Some(v) = self.selected_trace_vertex {
                let len = trace_points_of(&self.annotations, id)
                    .map(|p| p.len())
                    .unwrap_or(0);
                if v >= len {
                    self.selected_trace_vertex = None;
                }
            }
        } else {
            self.selected_trace_vertex = None;
        }
        if let Some(drag) = &self.trace_drag {
            let alive = trace_editable(&self.annotations, drag.id)
                && drag.index < drag.current.len()
                && self.selected_annotation == Some(drag.id);
            if !alive {
                self.trace_drag = None;
            }
        }
        if let Some(e) = &self.text_entry {
            if self.annotations.annotation(e.annotation_id).is_none() {
                self.text_entry = None;
                self.text_entry_view = CanvasTarget::Main;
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
        // While a Trace path is open, undo pops its last vertex and never
        // touches committed document history.
        if matches!(self.pending, CanvasPending::PathOpen { .. }) {
            self.undo_trace_point();
            return true;
        }
        // Undo while typing drops the open editor instead of committing it.
        self.text_entry = None;
        self.text_entry_view = CanvasTarget::Main;
        self.selected_trace_vertex = None;
        self.trace_drag = None;
        let ok = self.annotations.undo();
        if ok {
            self.validate_selection();
        }
        ok
    }

    pub fn redo(&mut self) -> bool {
        // Redo is ignored while a Trace path is open.
        if matches!(self.pending, CanvasPending::PathOpen { .. }) {
            return false;
        }
        self.text_entry = None;
        self.text_entry_view = CanvasTarget::Main;
        self.selected_trace_vertex = None;
        self.trace_drag = None;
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

    // ------------------------------------------------------------------ trace

    /// True while a Trace path is open (click-to-click in progress).
    pub fn trace_path_open(&self) -> bool {
        matches!(self.pending, CanvasPending::PathOpen { .. })
    }

    /// Initialize/refresh `next_color` from the active layer's ink.
    pub fn sync_trace_layer(&mut self) {
        let (layer_id, ink) = self.active_layer_ink();
        self.trace.sync_layer(layer_id, ink);
    }

    fn active_layer_ink(&self) -> (Option<u64>, [u8; 3]) {
        match self
            .annotations
            .active_layer_id
            .and_then(|id| self.annotations.layer(id))
        {
            Some(l) => (Some(l.id), l.color),
            None => (None, DEFAULT_INK),
        }
    }

    /// Remember the current active layer without resetting `next_color`
    /// (after adding a trace auto-created the first layer).
    fn adopt_trace_layer_source(&mut self) {
        let (layer_id, ink) = self.active_layer_ink();
        self.trace.adopt_layer_source(layer_id, ink);
    }

    /// Colour shown in the Trace HUD swatch: open path colour, else next_color.
    pub fn trace_hud_color(&self) -> [u8; 3] {
        trace_hud_color(&self.pending, self.trace.next_color)
    }

    /// Recompute the Continue hover (Idle Trace tool) from an image point.
    pub fn update_trace_hover(&mut self, p_img: Option<[f32; 2]>, tol_img: f32) {
        if self.tool == Tool::Trace {
            self.sync_trace_layer();
        }
        self.trace_hover = if self.tool == Tool::Trace
            && !matches!(self.pending, CanvasPending::PathOpen { .. })
            && self.text_entry.is_none()
            && !self.calib_picking
        {
            p_img.and_then(|p| trace_endpoint_at(&self.annotations, p, tol_img))
        } else {
            None
        };
    }

    /// Route a Trace click at clamped image point `p` (min leg length in image
    /// px, `dims` for border clipping, Shift = free angle, Alt = force new).
    pub fn trace_click_path(
        &mut self,
        p: [f32; 2],
        min_len: f32,
        dims: [u32; 2],
        shift: bool,
        alt: bool,
    ) -> TraceClickOutcome {
        if !matches!(self.pending, CanvasPending::PathOpen { .. }) {
            self.sync_trace_layer();
        }
        let hover = self.trace_hover.clone();
        let mut next_color = self.trace.next_color;
        let outcome = trace_click(
            &mut self.pending,
            &mut next_color,
            p,
            min_len,
            self.trace.snap,
            shift,
            dims,
            hover.as_ref(),
            alt,
        );
        self.trace.next_color = next_color;
        if outcome != TraceClickOutcome::Ignored {
            self.trace_hover = None;
        }
        outcome
    }

    /// Finish the open Trace path (Enter / double-click / HUD). Returns the
    /// committed annotation id, if any.
    pub fn finish_trace_path(&mut self) -> Option<u64> {
        let mut next_color = self.trace.next_color;
        let finish = finish_trace(&mut self.pending, &mut next_color);
        self.trace.next_color = next_color;
        self.trace_hover = None;
        match finish {
            TraceFinish::None => None,
            TraceFinish::New { points, color } => {
                let id = self.annotations.add_trace_with_color(points, color);
                self.select_annotation(id);
                self.adopt_trace_layer_source();
                Some(id)
            }
            TraceFinish::Extend { id, points, .. } => {
                if self.annotations.update_trace_points(id, points) {
                    self.select_annotation(id);
                    Some(id)
                } else {
                    Some(id)
                }
            }
        }
    }

    /// Add a detected trace polyline as a normal Trace annotation in one
    /// undo step, using and advancing the shared trace colour palette.
    pub fn add_auto_trace(&mut self, points: Vec<[f32; 2]>) -> Option<u64> {
        if points.len() < 2 {
            return None;
        }
        self.sync_trace_layer();
        let color = self.trace.next_color;
        let id = self.annotations.add_trace_with_color(points, color);
        self.select_annotation(id);
        self.trace.next_color = next_trace_color(color);
        self.adopt_trace_layer_source();
        Some(id)
    }

    /// Remove the last vertex of the open path (cancel when only the start
    /// remains). Returns `false` when no path is open.
    pub fn undo_trace_point(&mut self) -> bool {
        let removed = undo_trace_point(&mut self.pending);
        self.trace_hover = None;
        removed
    }

    /// Pick a colour from the Trace swatch popover / HUD. Recolours an existing
    /// trace in place while continuing, otherwise sets the next/new path color.
    pub fn pick_trace_color(&mut self, color: [u8; 3]) {
        self.trace.swatch_open = false;
        if let CanvasPending::PathOpen {
            color: open_color,
            continue_id,
            ..
        } = &mut self.pending
        {
            *open_color = color;
            if let Some(id) = *continue_id {
                let changed = self
                    .annotations
                    .annotation(id)
                    .map(|a| a.color != color)
                    .unwrap_or(false);
                if changed {
                    self.annotations.update_annotation_style(id, Some(color), None);
                }
            } else {
                self.trace.next_color = color;
            }
        } else {
            self.trace.next_color = color;
        }
    }

    // ------------------------------------------------------------- trace edit

    /// `(id, points)` of the selected annotation when it is an editable Trace
    /// (exists, visible + unlocked layer), else `None`.
    pub fn selected_editable_trace(&self) -> Option<(u64, Vec<[f32; 2]>)> {
        let id = self.selected_annotation?;
        if !trace_editable(&self.annotations, id) {
            return None;
        }
        Some((id, trace_points_of(&self.annotations, id)?))
    }

    /// Nearest vertex of the selected editable trace within `tol_px` screen
    /// points of `screen_pos`.
    pub fn trace_vertex_at_screen<F: Fn([f32; 2]) -> Pos2>(
        &self,
        screen_pos: Pos2,
        to_screen: F,
        tol_px: f32,
    ) -> Option<usize> {
        let (_, points) = self.selected_editable_trace()?;
        trace_vertex_pick(&points, screen_pos, to_screen, tol_px)
    }

    /// Select-mode vertex click: when `screen_pos` hits a vertex of the
    /// selected editable trace, remember it and return `true`. Otherwise
    /// clear any vertex selection and return `false` so normal body
    /// hit-testing continues.
    pub fn pick_selected_trace_vertex<F: Fn([f32; 2]) -> Pos2>(
        &mut self,
        screen_pos: Pos2,
        to_screen: F,
        tol_px: f32,
    ) -> bool {
        match self.trace_vertex_at_screen(screen_pos, to_screen, tol_px) {
            Some(i) => {
                self.selected_trace_vertex = Some(i);
                true
            }
            None => {
                self.selected_trace_vertex = None;
                false
            }
        }
    }

    /// Start an interactive vertex drag on the selected editable trace.
    /// Selects the vertex. Returns `false` when unavailable.
    pub fn trace_drag_start(&mut self, index: usize) -> bool {
        let Some((id, points)) = self.selected_editable_trace() else {
            return false;
        };
        if index >= points.len() {
            return false;
        }
        self.selected_trace_vertex = Some(index);
        self.trace_drag = Some(TraceVertexDrag {
            id,
            index,
            original: points.clone(),
            current: points,
            checkpointed: false,
            moved: false,
        });
        true
    }

    /// Move the dragged vertex to `p` (image pixels, already clamped by the
    /// caller). On the first actual movement pushes ONE undo checkpoint, then
    /// mirrors the points into the document live every frame. Returns `true`
    /// when the vertex position changed.
    pub fn trace_drag_update(&mut self, p: [f32; 2]) -> bool {
        let Some(drag) = self.trace_drag.as_ref() else {
            return false;
        };
        if drag.index >= drag.current.len() || drag.current[drag.index] == p {
            return false;
        }
        let id = drag.id;
        let index = drag.index;
        let first = !drag.checkpointed;
        let mut current = drag.current.clone();
        current[index] = p;
        if first {
            self.annotations.checkpoint();
        }
        if let Some(d) = self.trace_drag.as_mut() {
            d.current = current.clone();
            d.checkpointed = true;
            d.moved = true;
        }
        self.annotations.update_trace_points_live(id, current);
        true
    }

    /// End the active vertex drag. If the vertex never moved nothing was
    /// checkpointed (no undo entry); otherwise the document already holds the
    /// final live-updated points and one undo snapshot restores the pre-drag
    /// points. Selection and the selected vertex index stay. Returns `true`
    /// when the drag moved a vertex.
    pub fn trace_drag_finish(&mut self) -> bool {
        let Some(drag) = self.trace_drag.take() else {
            return false;
        };
        drag.moved && drag.checkpointed
    }

    /// Remove the selected vertex from the selected editable trace. One
    /// undo snapshot: `update_trace_points` when >= 2 points remain (keeps
    /// selection, clears the vertex index), else removes the whole trace and
    /// clears selection. Returns `false` unless editable + vertex valid.
    pub fn remove_selected_trace_vertex(&mut self) -> bool {
        let Some(id) = self.selected_annotation else {
            return false;
        };
        let Some(index) = self.selected_trace_vertex else {
            return false;
        };
        if !trace_editable(&self.annotations, id) {
            return false;
        }
        let Some(points) = trace_points_of(&self.annotations, id) else {
            return false;
        };
        if index >= points.len() {
            return false;
        }
        let new_points = remove_trace_vertex_points(&points, index);
        self.selected_trace_vertex = None;
        self.trace_drag = None;
        if new_points.len() >= 2 {
            self.annotations.update_trace_points(id, new_points)
        } else {
            if self.selected_annotation == Some(id) {
                self.selected_annotation = None;
            }
            self.annotations.remove_annotation(id)
        }
    }

    /// Trim the first (`trim_start`) or last point of the selected editable
    /// trace. One undo snapshot; removes the whole trace when fewer than two
    /// points remain (so trimming a 2-point trace deletes it). Keeps the
    /// trace selected while it still exists; clears the vertex selection.
    fn trim_selected_trace(&mut self, trim_start: bool) -> bool {
        let Some(id) = self.selected_annotation else {
            return false;
        };
        if !trace_editable(&self.annotations, id) {
            return false;
        }
        let Some(points) = trace_points_of(&self.annotations, id) else {
            return false;
        };
        if points.is_empty() {
            return false;
        }
        let new_points = trim_trace_points(&points, trim_start);
        self.selected_trace_vertex = None;
        self.trace_drag = None;
        if new_points.len() >= 2 {
            self.annotations.update_trace_points(id, new_points)
        } else {
            if self.selected_annotation == Some(id) {
                self.selected_annotation = None;
            }
            self.annotations.remove_annotation(id)
        }
    }

    /// "− Start": drop the first point of the selected editable trace.
    pub fn trim_selected_trace_start(&mut self) -> bool {
        self.trim_selected_trace(true)
    }

    /// "− End": drop the last point of the selected editable trace.
    pub fn trim_selected_trace_end(&mut self) -> bool {
        self.trim_selected_trace(false)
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

/// Text for a measurement value in the current display unit (or `px` when
/// uncalibrated). Shared with the caliper HUD before a measurement exists.
pub fn format_px_value(px: f64, cal: Option<&Calibration>, unit: LengthUnit) -> String {
    match cal.filter(|c| c.is_valid()) {
        Some(c) => unit.format(c.px_to_um(px)),
        None => format!("{px:.2} px"),
    }
}

/// Angle of the segment `start → end` in degrees: 0° = right, clockwise
/// positive (screen y down), normalized to `[0, 360)`.
pub fn segment_angle_deg(start: [f32; 2], end: [f32; 2]) -> f32 {
    let deg = (end[1] - start[1]).atan2(end[0] - start[0]).to_degrees();
    if !deg.is_finite() {
        return 0.0;
    }
    let mut d = deg.rem_euclid(360.0);
    if d >= 360.0 || (d - 360.0).abs() < 1e-4 {
        d = 0.0;
    }
    d
}

/// Clip the straight segment `start → end` to the image rectangle
/// `[0, w] × [0, h]`, preserving its direction (ray vs border). `start` is
/// expected inside the rectangle.
pub fn clip_segment_to_image(start: [f32; 2], end: [f32; 2], dims: [u32; 2]) -> [f32; 2] {
    let w = dims[0] as f32;
    let h = dims[1] as f32;
    let clamp = |p: [f32; 2]| -> [f32; 2] {
        [
            if p[0].is_finite() { p[0].clamp(0.0, w) } else { 0.0 },
            if p[1].is_finite() { p[1].clamp(0.0, h) } else { 0.0 },
        ]
    };
    let inside = |p: [f32; 2]| p[0] >= 0.0 && p[0] <= w && p[1] >= 0.0 && p[1] <= h;
    if inside(end) {
        return clamp(end);
    }
    if !inside(start) {
        return clamp(start);
    }
    let d = [end[0] - start[0], end[1] - start[1]];
    if d[0].abs() < 1e-6 && d[1].abs() < 1e-6 {
        return clamp(start);
    }
    let mut t_min = 0.0_f32;
    let mut t_max = f32::INFINITY;
    let axes = [(start[0], d[0], w), (start[1], d[1], h)];
    for (s, dd, max) in axes {
        if dd.abs() < 1e-6 {
            if s < 0.0 || s > max {
                return clamp(start);
            }
        } else {
            let t1 = (0.0 - s) / dd;
            let t2 = (max - s) / dd;
            let (lo, hi) = if t1 <= t2 { (t1, t2) } else { (t2, t1) };
            t_min = t_min.max(lo);
            t_max = t_max.min(hi);
        }
    }
    if t_max < t_min || !t_max.is_finite() {
        return clamp(start);
    }
    let t = t_max.min(1.0).max(t_min).max(0.0);
    clamp([start[0] + d[0] * t, start[1] + d[1] * t])
}

/// Snap `pointer` relative to the last committed vertex `start`:
/// * `Snap45` quantizes the pointer angle to the nearest multiple of 45° and
///   projects the delta onto that ray (distance follows the pointer).
/// * `Ortho90` picks the nearest axis (±x / ±y).
/// * `Free` (or `free_override`, e.g. Shift held) follows the clamped pointer.
///
/// Snapped endpoints stop on the image border along the ray, preserving the
/// angle. The start is never snapped.
pub fn snap_trace_point(
    start: [f32; 2],
    pointer: [f32; 2],
    mode: TraceSnap,
    free_override: bool,
    dims: [u32; 2],
) -> [f32; 2] {
    let w = dims[0] as f32;
    let h = dims[1] as f32;
    let clamped = [pointer[0].clamp(0.0, w), pointer[1].clamp(0.0, h)];
    if free_override || mode == TraceSnap::Free {
        return clamped;
    }
    let dx = pointer[0] - start[0];
    let dy = pointer[1] - start[1];
    if !dx.is_finite() || !dy.is_finite() || dx.hypot(dy) < 1e-4 {
        return start;
    }
    let end = match mode {
        TraceSnap::Snap45 => {
            let step = std::f32::consts::FRAC_PI_4;
            let ang = (dy.atan2(dx) / step).round() * step;
            let (ux, uy) = (ang.cos(), ang.sin());
            let t = (dx * ux + dy * uy).max(0.0);
            [start[0] + ux * t, start[1] + uy * t]
        }
        TraceSnap::Ortho90 => {
            if dx.abs() >= dy.abs() {
                [start[0] + dx, start[1]]
            } else {
                [start[0], start[1] + dy]
            }
        }
        TraceSnap::Free => clamped,
    };
    clip_segment_to_image(start, end, dims)
}

/// Readout chip text for the current leg, e.g. `45° · 412 px`,
/// `Free · 12.400 mm`; `None` when the segment is shorter than `min_len_px`.
pub fn segment_readout(
    start: [f32; 2],
    end: [f32; 2],
    mode: TraceSnap,
    cal: Option<&Calibration>,
    unit: LengthUnit,
    min_len_px: f32,
) -> Option<String> {
    let len = distance_px(start, end);
    if len < f64::from(min_len_px) {
        return None;
    }
    let prefix = if mode == TraceSnap::Free {
        "Free".to_string()
    } else {
        let deg = (segment_angle_deg(start, end).round() as i32).rem_euclid(360);
        format!("{deg}°")
    };
    Some(format!("{prefix} · {}", format_px_value(len, cal, unit)))
}

/// Colour shown in the Trace HUD swatch: open path colour, else `next_color`.
pub fn trace_hud_color(pending: &CanvasPending, next_color: [u8; 3]) -> [u8; 3] {
    match pending {
        CanvasPending::PathOpen { color, .. } => *color,
        _ => next_color,
    }
}

/// Find the nearest visible, unlocked Trace endpoint within `tol` image pixels
/// of `p` (Continue hover). Returns the trace + clicked endpoint info.
pub fn trace_endpoint_at(
    doc: &AnnotationDocument,
    p: [f32; 2],
    tol: f32,
) -> Option<TraceEndpointHit> {
    let mut best: Option<(f32, TraceEndpointHit)> = None;
    for a in doc.visible_annotations() {
        let unlocked = doc
            .layer(a.layer_id)
            .map(|l| !l.locked && l.visible)
            .unwrap_or(false);
        if !unlocked {
            continue;
        }
        let AnnotationKind::Trace { points } = &a.kind else {
            continue;
        };
        if points.is_empty() {
            continue;
        }
        let mut candidates = vec![(0usize, points[0])];
        if points.len() > 1 {
            candidates.push((points.len() - 1, *points.last().expect("non-empty")));
        }
        for (idx, pt) in candidates {
            let d = dist_point(p, pt);
            if d <= tol && best.as_ref().map(|(bd, _)| d < *bd).unwrap_or(true) {
                best = Some((
                    d,
                    TraceEndpointHit {
                        id: a.id,
                        color: a.color,
                        endpoint_index: idx,
                        endpoint: pt,
                        points: points.clone(),
                    },
                ));
            }
        }
    }
    best.map(|(_, h)| h)
}

/// True when `id` names a Trace annotation that may be edited right now: it
/// exists, is a Trace, and lives on a visible, unlocked layer. Manual and
/// auto-detected traces are both plain Trace annotations, so both qualify.
pub fn trace_editable(doc: &AnnotationDocument, id: u64) -> bool {
    let Some(ann) = doc.annotation(id) else {
        return false;
    };
    if !matches!(ann.kind, AnnotationKind::Trace { .. }) {
        return false;
    }
    doc.layer(ann.layer_id)
        .map(|l| l.visible && !l.locked)
        .unwrap_or(false)
}

/// Points of annotation `id` when it is a Trace, else `None`.
pub fn trace_points_of(doc: &AnnotationDocument, id: u64) -> Option<Vec<[f32; 2]>> {
    match &doc.annotation(id)?.kind {
        AnnotationKind::Trace { points } => Some(points.clone()),
        _ => None,
    }
}

/// Index of the trace vertex nearest to `screen_pos` (using `to_screen` for
/// the current view transform) within `tol_px` screen points. Ties pick the
/// lowest index. Works with both the live `ViewTransform` and the still
/// `StillTransform`.
pub fn trace_vertex_pick<F: Fn([f32; 2]) -> Pos2>(
    points: &[[f32; 2]],
    screen_pos: Pos2,
    to_screen: F,
    tol_px: f32,
) -> Option<usize> {
    let mut best: Option<(f32, usize)> = None;
    for (i, p) in points.iter().enumerate() {
        let d = (to_screen(*p) - screen_pos).length();
        if !d.is_finite() || d > tol_px {
            continue;
        }
        match best {
            Some((bd, _)) if d >= bd => {}
            _ => best = Some((d, i)),
        }
    }
    best.map(|(_, i)| i)
}

/// Drop the first (`trim_start`) or last point of a trace. The caller removes
/// the whole annotation when fewer than two points remain.
pub fn trim_trace_points(points: &[[f32; 2]], trim_start: bool) -> Vec<[f32; 2]> {
    if points.is_empty() {
        return Vec::new();
    }
    if trim_start {
        points[1..].to_vec()
    } else {
        points[..points.len() - 1].to_vec()
    }
}

/// Drop one vertex from a trace's points. The caller removes the whole
/// annotation when fewer than two points remain. Out-of-range index leaves
/// the points unchanged.
pub fn remove_trace_vertex_points(points: &[[f32; 2]], index: usize) -> Vec<[f32; 2]> {
    let mut out = points.to_vec();
    if index < out.len() {
        out.remove(index);
    }
    out
}

/// Paint constant-size edit handles at every vertex of a selected editable
/// trace. `selected` is the currently selected vertex (drawn larger in the
/// accent colour). Radii are screen points, independent of zoom.
pub fn paint_trace_vertex_handles<F: Fn([f32; 2]) -> Pos2>(
    painter: &eframe::egui::Painter,
    points: &[[f32; 2]],
    to_screen: F,
    selected: Option<usize>,
    ink: Color32,
) {
    use eframe::egui::Stroke;
    let keyline = Color32::from_black_alpha(180);
    for (i, p) in points.iter().enumerate() {
        let c = to_screen(*p);
        if selected == Some(i) {
            painter.circle_filled(c, 6.5, keyline);
            painter.circle_filled(c, 4.5, ACCENT);
            painter.circle_stroke(c, 7.6, Stroke::new(1.2, ACCENT));
        } else {
            painter.circle_filled(c, 5.5, keyline);
            painter.circle_filled(c, 3.8, ink);
        }
    }
}

/// Shared Trace click state machine (live + still). `p` is the clamped image
/// point, `min_len` the minimum leg length in image pixels (≥4 screen px).
/// `hover_hit` is the Continue target when Idle; `alt` forces a new path.
#[allow(clippy::too_many_arguments)]
pub fn trace_click(
    pending: &mut CanvasPending,
    next_color: &mut [u8; 3],
    p: [f32; 2],
    min_len: f32,
    snap: TraceSnap,
    shift: bool,
    dims: [u32; 2],
    hover_hit: Option<&TraceEndpointHit>,
    alt: bool,
) -> TraceClickOutcome {
    if let CanvasPending::PathOpen { points, .. } = pending {
        if points.is_empty() {
            points.push([
                p[0].clamp(0.0, dims[0] as f32),
                p[1].clamp(0.0, dims[1] as f32),
            ]);
            return TraceClickOutcome::Started;
        }
        let start = *points.last().expect("non-empty");
        let q = snap_trace_point(start, p, snap, shift, dims);
        if distance_px(start, q) < f64::from(min_len) {
            return TraceClickOutcome::Ignored;
        }
        points.push(q);
        return TraceClickOutcome::Added;
    }
    if !alt {
        if let Some(hit) = hover_hit {
            let open = hit.open_path();
            *pending = CanvasPending::PathOpen {
                points: open.points,
                color: open.color,
                continue_id: open.continue_id,
            };
            return TraceClickOutcome::Continued(hit.id);
        }
    }
    let start = [
        p[0].clamp(0.0, dims[0] as f32),
        p[1].clamp(0.0, dims[1] as f32),
    ];
    *pending = CanvasPending::PathOpen {
        points: vec![start],
        color: *next_color,
        continue_id: None,
    };
    TraceClickOutcome::Started
}

/// Remove the last open-path vertex; removing the start cancels the path.
/// Returns `false` when no path is open.
pub fn undo_trace_point(pending: &mut CanvasPending) -> bool {
    match pending {
        CanvasPending::PathOpen { points, .. } => {
            if points.len() > 1 {
                points.pop();
            } else {
                *pending = CanvasPending::None;
            }
            true
        }
        _ => false,
    }
}

/// Drop consecutive duplicate vertices and finish the open Trace path.
/// Clears the pending path; `New` advances `next_color` to the next palette
/// ink (non-palette → silk), `Extend` keeps it. No valid leg → `None`.
pub fn finish_trace(pending: &mut CanvasPending, next_color: &mut [u8; 3]) -> TraceFinish {
    if !matches!(pending, CanvasPending::PathOpen { .. }) {
        return TraceFinish::None;
    }
    let CanvasPending::PathOpen {
        points,
        color,
        continue_id,
    } = std::mem::take(pending)
    else {
        unreachable!();
    };
    let mut cleaned: Vec<[f32; 2]> = Vec::with_capacity(points.len());
    for p in points {
        if !p[0].is_finite() || !p[1].is_finite() {
            continue;
        }
        if let Some(last) = cleaned.last() {
            if dist_point(*last, p) < 1e-4 {
                continue;
            }
        }
        cleaned.push(p);
    }
    if cleaned.len() < 2 {
        return TraceFinish::None;
    }
    match continue_id {
        Some(id) => TraceFinish::Extend {
            id,
            points: cleaned,
            color,
        },
        None => {
            *next_color = next_trace_color(color);
            TraceFinish::New {
                points: cleaned,
                color,
            }
        }
    }
}

/// Simplify a freehand stroke: drop points closer than `min_dist` image pixels
/// to the last kept point, then thin to at most `max_points` (ends kept).
#[allow(dead_code)]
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
        s.open_text_entry(id, true, CanvasTarget::Main);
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
        s.open_text_entry(id2, true, CanvasTarget::Main);
        s.commit_text_entry();
        assert_eq!(
            s.annotations.annotation(id2).unwrap().text.as_deref(),
            Some("")
        );
        assert_eq!(s.annotations.annotation(id2).unwrap().badge, Some(2));
    }

    #[test]
    fn inline_text_entry_ownership_is_per_viewport() {
        let mut s = MarkingState::new();
        assert_eq!(s.text_entry_view, CanvasTarget::Main);
        let id = s
            .annotations
            .add_callout([10.0, 10.0], "", default_callout_offset(1.0));
        s.open_text_entry(id, true, CanvasTarget::Popout);
        assert_eq!(s.text_entry_view, CanvasTarget::Popout);
        s.text_entry.as_mut().unwrap().buffer = " R12 ".into();
        // Releasing the main viewport must not touch a popout-owned editor.
        s.release_text_entry_from(CanvasTarget::Main);
        assert!(s.text_entry.is_some());
        assert_eq!(s.text_entry_view, CanvasTarget::Popout);
        // Closing the popout commits the label and hands ownership to Main.
        s.release_text_entry_from(CanvasTarget::Popout);
        assert!(s.text_entry.is_none());
        assert_eq!(s.text_entry_view, CanvasTarget::Main);
        assert_eq!(
            s.annotations.annotation(id).unwrap().text.as_deref(),
            Some("R12")
        );
        // A fresh editor opened from the main canvas is not released by the popout.
        let id2 = s.annotations.add_text([5.0, 5.0], "");
        s.open_text_entry(id2, false, CanvasTarget::Main);
        s.release_text_entry_from(CanvasTarget::Popout);
        assert!(s.text_entry.is_some());
        assert_eq!(s.text_entry_view, CanvasTarget::Main);
        s.commit_text_entry();
        assert_eq!(s.text_entry_view, CanvasTarget::Main);
    }

    #[test]
    fn calibration_window_rects_are_per_viewport() {
        let mut s = MarkingState::new();
        let main_rect = Rect::from_min_size(Pos2::new(10.0, 20.0), vec2(300.0, 400.0));
        let pop_rect = Rect::from_min_size(Pos2::new(500.0, 60.0), vec2(300.0, 400.0));
        s.set_calib_window_rect(CanvasTarget::Main, Some(main_rect));
        s.set_calib_window_rect(CanvasTarget::Popout, Some(pop_rect));
        assert_eq!(s.calib_window_rect(CanvasTarget::Main), Some(main_rect));
        assert_eq!(s.calib_window_rect(CanvasTarget::Popout), Some(pop_rect));
        // Moving the popout's window does not clobber the main rect.
        s.set_calib_window_rect(CanvasTarget::Popout, None);
        assert_eq!(s.calib_window_rect(CanvasTarget::Main), Some(main_rect));
        assert_eq!(s.calib_window_rect(CanvasTarget::Popout), None);
        s.clear_calib_window_rects();
        assert_eq!(s.calib_window_rect(CanvasTarget::Main), None);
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

    // ------------------------------------------------------------ trace tests

    fn approx(a: [f32; 2], b: [f32; 2]) -> bool {
        (a[0] - b[0]).abs() < 0.02 && (a[1] - b[1]).abs() < 0.02
    }

    #[test]
    fn snap_45_projects_pointer_onto_all_eight_rays() {
        let start = [100.0_f32, 100.0];
        let dims = [400, 400];
        for k in 0..8 {
            let ang = k as f32 * std::f32::consts::FRAC_PI_4;
            let r = 40.0;
            let pointer = [start[0] + r * ang.cos(), start[1] + r * ang.sin()];
            let q = snap_trace_point(start, pointer, TraceSnap::Snap45, false, dims);
            let exp = [start[0] + r * ang.cos(), start[1] + r * ang.sin()];
            assert!(approx(q, exp), "dir {k}: {q:?} != {exp:?}");
        }
        // Projection: off-ray pointer (140, 10) snaps to angle 0 at x = 140.
        let q = snap_trace_point(start, [140.0, 110.0], TraceSnap::Snap45, false, dims);
        assert!(approx(q, [140.0, 100.0]), "{q:?}");
        // Pointer at the start never moves.
        assert_eq!(snap_trace_point(start, start, TraceSnap::Snap45, false, dims), start);
    }

    #[test]
    fn snap_90_picks_nearest_axis_and_free_follows_pointer() {
        let start = [100.0_f32, 100.0];
        let dims = [400, 400];
        let q = snap_trace_point(start, [160.0, 120.0], TraceSnap::Ortho90, false, dims);
        assert!(approx(q, [160.0, 100.0]), "{q:?}");
        let q = snap_trace_point(start, [110.0, 40.0], TraceSnap::Ortho90, false, dims);
        assert!(approx(q, [100.0, 40.0]), "{q:?}");
        let q = snap_trace_point(start, [130.0, 180.0], TraceSnap::Ortho90, false, dims);
        assert!(approx(q, [100.0, 180.0]), "{q:?}");
        let q = snap_trace_point(start, [20.0, 110.0], TraceSnap::Ortho90, false, dims);
        assert!(approx(q, [20.0, 100.0]), "{q:?}");

        // Free (and Shift override) follows the clamped pointer.
        let q = snap_trace_point(start, [123.4, 77.7], TraceSnap::Free, false, dims);
        assert!(approx(q, [123.4, 77.7]), "{q:?}");
        let q = snap_trace_point(start, [123.4, 77.7], TraceSnap::Snap45, true, dims);
        assert!(approx(q, [123.4, 77.7]), "{q:?}");
        let q = snap_trace_point(start, [999.0, -50.0], TraceSnap::Free, false, dims);
        assert_eq!(q, [400.0, 0.0]);
    }

    #[test]
    fn snap_clips_to_border_along_ray_preserving_angle() {
        let dims = [100, 100];
        // 45° from (80,80) towards (120,120) stops at (100,100).
        let q = snap_trace_point([80.0, 80.0], [120.0, 120.0], TraceSnap::Snap45, false, dims);
        assert!(approx(q, [100.0, 100.0]), "{q:?}");
        assert!((segment_angle_deg([80.0, 80.0], q) - 45.0).abs() < 0.05);
        // 90° horizontal stops at the right border, still horizontal.
        let q = snap_trace_point([50.0, 50.0], [150.0, 60.0], TraceSnap::Ortho90, false, dims);
        assert!(approx(q, [100.0, 50.0]), "{q:?}");
        assert!((segment_angle_deg([50.0, 50.0], q) - 0.0).abs() < 0.05);
        // 225° ray exits the left border at (0, 30) from (20, 50).
        let q = snap_trace_point([20.0, 50.0], [-30.0, 0.0], TraceSnap::Snap45, false, dims);
        assert!(approx(q, [0.0, 30.0]), "{q:?}");
        assert!((segment_angle_deg([20.0, 50.0], q) - 225.0).abs() < 0.05);
        // Free clamps to the border too.
        let q = snap_trace_point([20.0, 50.0], [200.0, 150.0], TraceSnap::Free, false, dims);
        assert!(approx(q, [100.0, 100.0]), "{q:?}");
    }

    #[test]
    fn angle_and_readout_px_vs_mm() {
        let o = [0.0_f32, 0.0];
        let cases = [
            ([10.0, 0.0], 0.0),
            ([10.0, 10.0], 45.0),
            ([0.0, 10.0], 90.0),
            ([-10.0, 10.0], 135.0),
            ([-10.0, 0.0], 180.0),
            ([0.0, -10.0], 270.0),
        ];
        for (p, exp) in cases {
            assert!((segment_angle_deg(o, p) - exp).abs() < 0.01, "{p:?}: {}", segment_angle_deg(o, p));
        }
        // 359° normalization.
        let a = (-1.0_f32).to_radians();
        let p359 = [100.0 * a.cos(), 100.0 * a.sin()];
        assert!((segment_angle_deg(o, p359) - 359.0).abs() < 0.01);
        assert_eq!(
            segment_readout(o, [100.0, 0.0], TraceSnap::Snap45, None, LengthUnit::Millimeters, 4.0).as_deref(),
            Some("0° · 100.00 px")
        );
        assert_eq!(
            segment_readout(o, [0.0, 100.0], TraceSnap::Ortho90, None, LengthUnit::Millimeters, 4.0).as_deref(),
            Some("90° · 100.00 px")
        );
        assert_eq!(
            segment_readout(o, [-10.0, 10.0], TraceSnap::Snap45, None, LengthUnit::Millimeters, 4.0).as_deref(),
            Some("135° · 14.14 px")
        );
        assert_eq!(
            segment_readout(o, [10.0, 0.0], TraceSnap::Free, None, LengthUnit::Millimeters, 4.0).as_deref(),
            Some("Free · 10.00 px")
        );
        // Hidden when shorter than the minimum leg length.
        assert!(segment_readout(o, [2.0, 0.0], TraceSnap::Snap45, None, LengthUnit::Millimeters, 4.0).is_none());
        // Calibrated readout uses mm (25.4 µm/px).
        let cal = Calibration::new(25.4, None).unwrap();
        let text = segment_readout(o, [100.0, 0.0], TraceSnap::Snap45, Some(&cal), LengthUnit::Millimeters, 4.0).unwrap();
        assert!(text.starts_with("0° · ") && text.ends_with(" mm"), "{text}");
        assert!(text.contains("2.540"), "{text}");
        let text = segment_readout(o, [100.0, 0.0], TraceSnap::Free, Some(&cal), LengthUnit::Millimeters, 4.0).unwrap();
        assert!(text.starts_with("Free · "), "{text}");
    }

    #[test]
    fn color_cycle_and_layer_sync() {
        let expected = [
            palette::MARKER_YELLOW,
            palette::CORAL,
            palette::SKY,
            palette::MAGENTA,
            palette::MINT,
            palette::SILKSCREEN,
        ];
        let mut c = palette::SILKSCREEN;
        for e in expected {
            c = next_trace_color(c);
            assert_eq!(c, e);
        }
        // Non-palette starting colour falls to silk after use.
        assert_eq!(next_trace_color([1, 2, 3]), palette::SILKSCREEN);
        assert_eq!(trace_ink_name(palette::CORAL), "Coral");
        assert_eq!(trace_ink_hex(palette::SKY), "#6CB6FF");

        let mut t = TraceUiState::default();
        assert_eq!(t.snap, TraceSnap::Snap45);
        t.sync_layer(Some(1), palette::MARKER_YELLOW);
        assert_eq!(t.next_color, palette::MARKER_YELLOW);
        // Manual pick survives repeated syncs of the same layer/ink.
        t.next_color = palette::CORAL;
        t.sync_layer(Some(1), palette::MARKER_YELLOW);
        assert_eq!(t.next_color, palette::CORAL);
        // A layer change or layer ink change re-initializes next_color.
        t.sync_layer(Some(2), palette::MARKER_YELLOW);
        assert_eq!(t.next_color, palette::MARKER_YELLOW);
        t.next_color = palette::CORAL;
        t.sync_layer(Some(2), palette::SKY);
        assert_eq!(t.next_color, palette::SKY);
        t.cycle_snap();
        assert_eq!(t.snap, TraceSnap::Ortho90);
        t.cycle_snap();
        assert_eq!(t.snap, TraceSnap::Free);
        t.cycle_snap();
        assert_eq!(t.snap, TraceSnap::Snap45);
    }

    #[test]
    fn trace_state_machine_click_undo_finish_cancel() {
        let dims = [400, 400];
        let mut pending = CanvasPending::None;
        let mut next_color = palette::SILKSCREEN;

        // Start at the clamped cursor; short legs are ignored.
        assert_eq!(
            trace_click(&mut pending, &mut next_color, [10.0, 10.0], 4.0, TraceSnap::Snap45, false, dims, None, false),
            TraceClickOutcome::Started
        );
        assert_eq!(
            trace_click(&mut pending, &mut next_color, [12.0, 10.0], 4.0, TraceSnap::Snap45, false, dims, None, false),
            TraceClickOutcome::Ignored
        );
        assert!(matches!(&pending, CanvasPending::PathOpen { points, .. } if points.len() == 1));
        // 45° snapped leg.
        assert_eq!(
            trace_click(&mut pending, &mut next_color, [40.0, 20.0], 4.0, TraceSnap::Snap45, false, dims, None, false),
            TraceClickOutcome::Added
        );
        match &pending {
            CanvasPending::PathOpen { points, color, continue_id } => {
                assert_eq!(points.len(), 2);
                assert!(approx(points[0], [10.0, 10.0]));
                assert!(approx(points[1], [40.0, 10.0]));
                assert_eq!(*color, palette::SILKSCREEN);
                assert_eq!(*continue_id, None);
            }
            other => panic!("unexpected {other:?}"),
        }
        // Backspace/undo removes the last vertex; removing the start cancels.
        assert!(undo_trace_point(&mut pending));
        assert!(matches!(&pending, CanvasPending::PathOpen { points, .. } if points.len() == 1));
        assert!(undo_trace_point(&mut pending));
        assert_eq!(pending, CanvasPending::None);
        assert!(!undo_trace_point(&mut pending));

        // Finish with no valid leg creates nothing and does not advance colour.
        trace_click(&mut pending, &mut next_color, [10.0, 10.0], 4.0, TraceSnap::Snap45, false, dims, None, false);
        assert_eq!(finish_trace(&mut pending, &mut next_color), TraceFinish::None);
        assert_eq!(pending, CanvasPending::None);
        assert_eq!(next_color, palette::SILKSCREEN);

        // New path finish advances next_color in palette order.
        trace_click(&mut pending, &mut next_color, [10.0, 10.0], 4.0, TraceSnap::Snap45, false, dims, None, false);
        trace_click(&mut pending, &mut next_color, [50.0, 10.0], 4.0, TraceSnap::Snap45, false, dims, None, false);
        match finish_trace(&mut pending, &mut next_color) {
            TraceFinish::New { points, color } => {
                assert_eq!(points, vec![[10.0, 10.0], [50.0, 10.0]]);
                assert_eq!(color, palette::SILKSCREEN);
            }
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(next_color, palette::MARKER_YELLOW);
        assert_eq!(pending, CanvasPending::None);

        // Cancel via Esc path (pending cleared) consumes no colour.
        trace_click(&mut pending, &mut next_color, [20.0, 20.0], 4.0, TraceSnap::Snap45, false, dims, None, false);
        pending = CanvasPending::None;
        assert_eq!(next_color, palette::MARKER_YELLOW);
    }

    #[test]
    fn continue_endpoint_hit_nearest_reverse_and_excludes_locked_hidden() {
        let mut doc = AnnotationDocument::new();
        let layer = doc.add_layer("L1", palette::SILKSCREEN);
        let a = doc.add_trace_with_color(vec![[10.0, 10.0], [50.0, 10.0]], palette::CORAL);
        let b = doc.add_trace_with_color(vec![[100.0, 100.0], [100.0, 50.0]], palette::SKY);
        // Nearest endpoint picks trace b's first point (100, 100).
        let hit = trace_endpoint_at(&doc, [101.0, 99.0], 8.0).expect("hit");
        assert_eq!(hit.id, b);
        assert_eq!(hit.endpoint_index, 0);
        let open = hit.open_path();
        assert_eq!(open.continue_id, Some(b));
        assert_eq!(open.color, palette::SKY);
        // Reversed so the clicked endpoint is last (append extends from it).
        assert_eq!(open.points, vec![[100.0, 50.0], [100.0, 100.0]]);
        assert_eq!(open.points.last(), Some(&hit.endpoint));
        // Endpoint hit on last point keeps order.
        let hit = trace_endpoint_at(&doc, [50.0, 10.0], 8.0).expect("hit");
        assert_eq!(hit.id, a);
        assert_eq!(hit.endpoint_index, 1);
        assert_eq!(hit.open_path().points, vec![[10.0, 10.0], [50.0, 10.0]]);
        // Nothing within tolerance.
        assert!(trace_endpoint_at(&doc, [200.0, 200.0], 8.0).is_none());
        // Locked layer is excluded.
        assert!(doc.set_layer_locked(layer, true));
        assert!(trace_endpoint_at(&doc, [50.0, 10.0], 8.0).is_none());
        assert!(doc.set_layer_locked(layer, false));
        // Hidden layer is excluded.
        assert!(doc.set_layer_visible(layer, false));
        assert!(trace_endpoint_at(&doc, [50.0, 10.0], 8.0).is_none());
    }

    #[test]
    fn live_marking_state_path_click_finish_continue_undo() {
        let mut s = MarkingState::new();
        s.set_tool(Tool::Trace);
        s.sync_trace_layer();
        assert_eq!(s.trace.next_color, palette::SILKSCREEN);
        let dims = [400, 400];
        // Start + two snapped legs.
        assert_eq!(s.trace_click_path([10.0, 10.0], 4.0, dims, false, false), TraceClickOutcome::Started);
        assert_eq!(s.trace_click_path([50.0, 30.0], 4.0, dims, false, false), TraceClickOutcome::Added);
        assert_eq!(s.trace_click_path([80.0, 30.0], 4.0, dims, false, false), TraceClickOutcome::Added);
        // Undo pops a vertex, not document history.
        let depth = s.annotations.undo_depth();
        assert!(s.undo());
        assert_eq!(s.annotations.undo_depth(), depth);
        assert!(matches!(&s.pending, CanvasPending::PathOpen { points, .. } if points.len() == 2));
        assert!(!s.redo(), "redo ignored while open");
        let id = s.finish_trace_path().expect("trace committed");
        assert_eq!(s.selected_annotation, Some(id));
        assert_eq!(s.annotations.undo_depth(), depth + 1);
        assert_eq!(s.tool, Tool::Trace, "tool stays armed");
        assert_eq!(s.trace.next_color, palette::MARKER_YELLOW);
        match &s.annotations.annotation(id).unwrap().kind {
            AnnotationKind::Trace { points } => {
                assert!(approx(points[0], [10.0, 10.0]));
                assert!(approx(points[1], [40.0, 40.0]));
            }
            other => panic!("unexpected {other:?}"),
        }

        // Continue: hover the end endpoint, click adopts, finish extends in place.
        s.update_trace_hover(Some([40.0, 40.0]), 5.0);
        assert!(s.trace_hover.is_some());
        let hit = s.trace_hover.clone().unwrap();
        assert_eq!(
            s.trace_click_path(hit.endpoint, 4.0, dims, false, false),
            TraceClickOutcome::Continued(id)
        );
        assert_eq!(s.trace_click_path([50.0, 60.0], 4.0, dims, false, false), TraceClickOutcome::Added);
        let depth2 = s.annotations.undo_depth();
        let id2 = s.finish_trace_path().expect("continued");
        assert_eq!(id, id2, "same id");
        assert_eq!(s.annotations.undo_depth(), depth2 + 1, "one undo");
        assert_eq!(s.annotations.annotation_count(), 1);
        assert_eq!(s.trace.next_color, palette::MARKER_YELLOW, "continue keeps palette");
        match &s.annotations.annotation(id).unwrap().kind {
            AnnotationKind::Trace { points } => assert_eq!(points.len(), 3),
            other => panic!("unexpected {other:?}"),
        }

        // Alt-click at an endpoint starts a new path instead.
        let sel = s.selected_annotation;
        s.update_trace_hover(Some([55.0, 55.0]), 5.0);
        assert_eq!(
            s.trace_click_path([55.0, 55.0], 4.0, dims, false, true),
            TraceClickOutcome::Started
        );
        assert_eq!(s.selected_annotation, sel);

        // Esc discards the open path and stays armed; second Esc returns to Select.
        assert!(s.escape());
        assert_eq!(s.tool, Tool::Trace);
        assert_eq!(s.pending, CanvasPending::None);
        assert!(s.escape());
        assert_eq!(s.tool, Tool::Select);

        // Delete/Backspace while open pops the open path, never the selection.
        s.set_tool(Tool::Trace);
        s.select_annotation(id);
        s.trace_click_path([10.0, 10.0], 4.0, dims, false, false);
        assert!(s.delete_selected());
        assert!(s.annotations.annotation(id).is_some(), "selection untouched");
        assert!(s.pending == CanvasPending::None || s.trace_path_open());
        // Swatch popover closes first on Esc.
        s.trace.swatch_open = true;
        s.trace_click_path([10.0, 10.0], 4.0, dims, false, false);
        assert!(s.escape());
        assert!(!s.trace.swatch_open);
        assert!(s.trace_path_open());
    }

    fn synthetic_trace_rgba(w: u32, h: u32) -> Vec<u8> {
        let mut buf = vec![0u8; (w * h * 4) as usize];
        let y0 = (h as f32 * 0.44) as u32;
        let y1 = (h as f32 * 0.56) as u32;
        let x0 = (w as f32 * 0.08) as u32;
        let x1 = (w as f32 * 0.92) as u32;
        for y in 0..h {
            for x in 0..w {
                let on = y >= y0 && y <= y1 && x >= x0 && x <= x1;
                let c = if on {
                    [220u8, 150, 60]
                } else {
                    [25u8, 70, 40]
                };
                let o = ((y * w + x) * 4) as usize;
                buf[o] = c[0];
                buf[o + 1] = c[1];
                buf[o + 2] = c[2];
                buf[o + 3] = 255;
            }
        }
        buf
    }

    #[test]
    fn auto_trace_tool_metadata() {
        let t = Tool::AutoTrace;
        assert_eq!(t.label(), "Auto trace");
        assert_eq!(t.shortcut(), "D");
        assert!(t.hint().contains("Auto trace"));
        assert!(t.hint().contains("Esc"));
        assert!(!t.uses_drag());
        assert!(!t.paints_calipers());
        assert!(Tool::ALL.contains(&Tool::AutoTrace));
    }

    #[test]
    fn auto_trace_add_palette_cycle_single_undo_and_layer_ink() {
        let mut s = MarkingState::new();
        s.set_tool(Tool::AutoTrace);
        assert_eq!(s.trace.next_color, palette::SILKSCREEN);
        let depth = s.annotations.undo_depth();
        let id = s
            .add_auto_trace(vec![[10.0, 10.0], [60.0, 12.0], [110.0, 12.0]])
            .expect("trace added");
        assert_eq!(s.selected_annotation, Some(id));
        assert_eq!(s.annotations.undo_depth(), depth + 1, "single undo");
        match &s.annotations.annotation(id).unwrap().kind {
            AnnotationKind::Trace { points } => assert_eq!(points.len(), 3, "straight-segment path"),
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(s.annotations.annotation(id).unwrap().color, palette::SILKSCREEN);
        assert_eq!(s.trace.next_color, palette::MARKER_YELLOW);
        assert_eq!(s.tool, Tool::AutoTrace, "tool stays armed");

        let id2 = s
            .add_auto_trace(vec![[0.0, 0.0], [30.0, 0.0]])
            .expect("second trace");
        assert_ne!(id, id2);
        assert_eq!(
            s.annotations.annotation(id2).unwrap().color,
            palette::MARKER_YELLOW
        );
        assert_eq!(s.trace.next_color, palette::CORAL);
        assert_eq!(s.selected_annotation, Some(id2));

        // Changing the active layer ink re-syncs the next auto trace colour.
        s.annotations.add_layer("Custom", [9, 8, 7]);
        s.trace.next_color = [1, 1, 1];
        let id3 = s
            .add_auto_trace(vec![[1.0, 1.0], [20.0, 1.0]])
            .unwrap();
        assert_eq!(s.annotations.annotation(id3).unwrap().color, [9, 8, 7]);
        assert_eq!(s.trace.next_color, palette::SILKSCREEN, "non-palette falls back to silk");

        assert!(s.undo());
        assert_eq!(s.annotations.annotation_count(), 2);
        assert_eq!(s.selected_annotation, None, "selection of removed trace cleared on undo");
    }

    #[test]
    fn live_auto_trace_guard_detects_and_maps_errors() {
        let rgba = synthetic_trace_rgba(160, 100);
        let click = [80.0, 50.0];
        // Unfrozen guard.
        assert_eq!(
            detect_live_auto_trace(false, Some((&rgba, 160, 100)), click),
            Err(LiveAutoTraceError::Unfrozen)
        );
        // Missing / non-RGBA frame.
        assert_eq!(
            detect_live_auto_trace(true, None, click),
            Err(LiveAutoTraceError::NoFrame)
        );
        assert_eq!(
            detect_live_auto_trace(true, Some((&rgba[..16], 160, 100)), click),
            Err(LiveAutoTraceError::Detect(om_trace::DetectError::EmptyImage))
        );
        // Background click is a detector error (mapped, not panicking).
        let err = detect_live_auto_trace(true, Some((&rgba, 160, 100)), [2.0, 2.0]).unwrap_err();
        assert!(matches!(err, LiveAutoTraceError::Detect(_)), "{err:?}");

        // Frozen + RGBA frame: detects a straight horizontal trace.
        let found = detect_live_auto_trace(true, Some((&rgba, 160, 100)), click).unwrap();
        assert!(found.points.len() >= 2);
        assert!(found.points.iter().all(|p| (p[1] - 50.0).abs() < 4.0));
        let min_x = found.points.iter().map(|p| p[0]).fold(f32::MAX, f32::min);
        let max_x = found.points.iter().map(|p| p[0]).fold(f32::MIN, f32::max);
        assert!(max_x - min_x > 110.0, "spans the drawn trace: {min_x}..{max_x}");

        // The detected path feeds the marking state as a normal Trace.
        let mut s = MarkingState::new();
        let depth = s.annotations.undo_depth();
        let id = s.add_auto_trace(found.points).unwrap();
        assert_eq!(s.annotations.undo_depth(), depth + 1);
        assert_eq!(s.selected_annotation, Some(id));
        assert_eq!(s.trace.next_color, palette::MARKER_YELLOW);
        let ann = s.annotations.annotation(id).unwrap();
        assert_eq!(ann.color, palette::SILKSCREEN);
        assert!(matches!(ann.kind, AnnotationKind::Trace { .. }));
    }

    // ------------------------------------------------------- trace edit tests

    fn trace_points(s: &MarkingState, id: u64) -> Vec<[f32; 2]> {
        match &s.annotations.annotation(id).unwrap().kind {
            AnnotationKind::Trace { points } => points.clone(),
            other => panic!("not a trace: {other:?}"),
        }
    }

    #[test]
    fn trace_editable_and_vertex_pick_screen_tolerance() {
        // 1000x500 image at 0.5 pt/px, 2x zoom for the pick test.
        let tr = ViewTransform::new(canvas(), vec2(-33.0, 21.0), [1000, 500], 2.0);
        let points = vec![[100.0, 100.0], [200.0, 100.0], [300.0, 150.0]];
        let to_screen = |p: [f32; 2]| tr.image_to_screen(p);
        // Exact hit on vertex 1.
        let s1 = to_screen(points[1]);
        assert_eq!(trace_vertex_pick(&points, s1, to_screen, 10.0), Some(1));
        // Within tolerance, nearest wins.
        assert_eq!(
            trace_vertex_pick(&points, s1 + vec2(6.0, 0.0), to_screen, 10.0),
            Some(1)
        );
        // Outside tolerance → None.
        assert_eq!(
            trace_vertex_pick(&points, s1 + vec2(11.0, 0.0), to_screen, 10.0),
            None
        );
        // Equidistant tie picks the lowest index.
        let p0 = to_screen(points[0]);
        let p1 = to_screen(points[1]);
        let mid = p0 + (p1 - p0) * 0.5;
        assert_eq!(trace_vertex_pick(&points, mid, to_screen, 1000.0), Some(0));
        assert_eq!(trace_vertex_pick(&[], mid, to_screen, 10.0), None);

        // trace_editable: trace on visible unlocked layer only.
        let mut doc = AnnotationDocument::new();
        let id = doc.add_trace(points.clone());
        let callout = doc.add_callout([0.0, 0.0], "x", [1.0, 1.0]);
        let layer = doc.annotation(id).unwrap().layer_id;
        assert!(trace_editable(&doc, id));
        assert!(!trace_editable(&doc, callout));
        assert!(!trace_editable(&doc, 9999));
        doc.set_layer_locked(layer, true);
        assert!(!trace_editable(&doc, id));
        doc.set_layer_locked(layer, false);
        doc.set_layer_visible(layer, false);
        assert!(!trace_editable(&doc, id));
        doc.set_layer_visible(layer, true);
        assert!(trace_editable(&doc, id));
    }

    #[test]
    fn trace_drag_lifecycle_single_undo_and_live_updates() {
        let mut s = MarkingState::new();
        let original = vec![[0.0, 0.0], [100.0, 0.0], [100.0, 100.0]];
        let id = s.annotations.add_trace(original.clone());
        s.select_annotation(id);
        let depth = s.annotations.undo_depth();
        let tr = ViewTransform::new(canvas(), Vec2::ZERO, [1000, 500], 0.5);
        let to_screen = |p: [f32; 2]| tr.image_to_screen(p);

        // Vertex pick via the selected-trace helper (screen tolerance).
        let v1 = tr.image_to_screen(original[1]);
        assert_eq!(s.trace_vertex_at_screen(v1 + vec2(4.0, 0.0), to_screen, 10.0), Some(1));
        assert_eq!(s.trace_vertex_at_screen(v1 + vec2(14.0, 0.0), to_screen, 10.0), None);
        // Click vertex selects it and keeps the annotation selected.
        assert!(s.pick_selected_trace_vertex(v1, to_screen, 10.0));
        assert_eq!(s.selected_trace_vertex, Some(1));
        assert_eq!(s.selected_annotation, Some(id));
        // Clicking elsewhere clears the vertex.
        assert!(!s.pick_selected_trace_vertex(v1 + vec2(40.0, 40.0), to_screen, 10.0));
        assert_eq!(s.selected_trace_vertex, None);

        // Drag start on vertex 1.
        assert!(s.trace_drag_start(1));
        assert_eq!(s.selected_trace_vertex, Some(1));
        let drag = s.trace_drag.clone().expect("drag active");
        assert_eq!(drag.id, id);
        assert_eq!(drag.index, 1);
        assert_eq!(drag.original, original);
        assert!(!drag.checkpointed && !drag.moved);
        assert_eq!(s.annotations.undo_depth(), depth, "start pushes no undo");

        // First movement: ONE checkpoint, doc updated live.
        assert!(s.trace_drag_update([100.0, 20.0]));
        assert_eq!(s.annotations.undo_depth(), depth + 1);
        assert_eq!(trace_points(&s, id)[1], [100.0, 20.0]);
        // Repeated identical update is a no-op.
        assert!(!s.trace_drag_update([100.0, 20.0]));
        // Further movement: doc keeps updating, no extra undo snapshots.
        assert!(s.trace_drag_update([120.0, 30.0]));
        assert!(s.trace_drag_update([130.0, 40.0]));
        assert_eq!(s.annotations.undo_depth(), depth + 1);
        assert_eq!(
            trace_points(&s, id),
            vec![[0.0, 0.0], [130.0, 40.0], [100.0, 100.0]]
        );

        // Finish clears the drag, keeps selection + selected vertex.
        assert!(s.trace_drag_finish());
        assert!(s.trace_drag.is_none());
        assert_eq!(s.selected_annotation, Some(id));
        assert_eq!(s.selected_trace_vertex, Some(1));
        assert_eq!(s.annotations.undo_depth(), depth + 1, "still one snapshot");
        let dragged = trace_points(&s, id);

        // Undo restores original points and clears the vertex selection.
        assert!(s.undo());
        assert_eq!(trace_points(&s, id), original);
        assert_eq!(s.selected_trace_vertex, None);
        assert!(s.trace_drag.is_none());
        // Redo restores the dragged points.
        assert!(s.redo());
        assert_eq!(trace_points(&s, id), dragged);

        // No-movement drag: no checkpoint, no undo entry, no movement flag.
        let depth_now = s.annotations.undo_depth();
        assert!(s.trace_drag_start(0));
        assert!(!s.trace_drag_finish());
        assert!(s.trace_drag.is_none());
        assert_eq!(s.annotations.undo_depth(), depth_now);
        assert_eq!(trace_points(&s, id), dragged);
    }

    #[test]
    fn trace_remove_vertex_trim_delete_priority_and_locked_layers() {
        let mut s = MarkingState::new();
        let pts = vec![[0.0, 0.0], [50.0, 0.0], [100.0, 0.0], [150.0, 0.0]];
        let id = s.annotations.add_trace(pts.clone());
        let layer = s.annotations.annotation(id).unwrap().layer_id;
        s.select_annotation(id);
        // Move this trace onto a layer that we can lock later; it's the same layer.

        // Remove interior vertex: one undo, selection kept, vertex cleared.
        s.selected_trace_vertex = Some(1);
        let depth = s.annotations.undo_depth();
        assert!(s.remove_selected_trace_vertex());
        assert_eq!(s.annotations.undo_depth(), depth + 1);
        assert_eq!(trace_points(&s, id), vec![[0.0, 0.0], [100.0, 0.0], [150.0, 0.0]]);
        assert_eq!(s.selected_annotation, Some(id));
        assert_eq!(s.selected_trace_vertex, None);
        assert!(s.undo());
        assert_eq!(trace_points(&s, id), pts);
        assert!(s.redo());
        s.annotations.undo(); // back to original 4 points
        assert_eq!(trace_points(&s, id), pts);

        // Delete routing: selected vertex removes just that vertex.
        s.select_annotation(id);
        s.selected_trace_vertex = Some(2);
        assert!(s.delete_selected());
        assert_eq!(trace_points(&s, id), vec![[0.0, 0.0], [50.0, 0.0], [150.0, 0.0]]);
        assert_eq!(s.selected_annotation, Some(id), "annotation survives vertex delete");
        // Delete with no vertex selected removes the whole trace.
        s.select_annotation(id);
        s.selected_trace_vertex = None;
        assert!(s.delete_selected());
        assert!(s.annotations.annotation(id).is_none());
        assert_eq!(s.selected_annotation, None);
        // Undo brings the whole trace back.
        assert!(s.undo());
        assert_eq!(trace_points(&s, id), vec![[0.0, 0.0], [50.0, 0.0], [150.0, 0.0]]);

        // Open Trace path takes priority over selected vertex/annotation.
        s.select_annotation(id);
        s.selected_trace_vertex = Some(0);
        s.pending = CanvasPending::PathOpen {
            points: vec![[1.0, 1.0], [2.0, 2.0]],
            color: palette::SILKSCREEN,
            continue_id: None,
        };
        assert!(s.delete_selected(), "open path consumes Delete");
        assert_eq!(
            s.pending,
            CanvasPending::PathOpen {
                points: vec![[1.0, 1.0]],
                color: palette::SILKSCREEN,
                continue_id: None,
            }
        );
        assert!(s.annotations.annotation(id).is_some());
        s.pending = CanvasPending::None;
        s.selected_trace_vertex = None;

        // Trim start/end on a 3+ point trace: one undo each, selection kept.
        let id2 = s.annotations.add_trace(vec![[0.0, 0.0], [10.0, 0.0], [20.0, 0.0]]);
        s.select_annotation(id2);
        s.selected_trace_vertex = Some(1);
        let d = s.annotations.undo_depth();
        assert!(s.trim_selected_trace_start());
        assert_eq!(s.annotations.undo_depth(), d + 1);
        assert_eq!(trace_points(&s, id2), vec![[10.0, 0.0], [20.0, 0.0]]);
        assert_eq!(s.selected_annotation, Some(id2));
        assert_eq!(s.selected_trace_vertex, None);
        assert!(s.undo());
        assert_eq!(trace_points(&s, id2), vec![[0.0, 0.0], [10.0, 0.0], [20.0, 0.0]]);
        s.select_annotation(id2);
        assert!(s.trim_selected_trace_end());
        assert_eq!(trace_points(&s, id2), vec![[0.0, 0.0], [10.0, 0.0]]);
        assert!(s.undo());
        assert_eq!(trace_points(&s, id2).len(), 3);
        s.select_annotation(id2);
        assert!(s.trim_selected_trace_end());
        assert_eq!(trace_points(&s, id2).len(), 2);
        // Trimming a 2-point trace removes the whole trace (one undo).
        assert!(s.trim_selected_trace_start());
        assert!(s.annotations.annotation(id2).is_none());
        assert_eq!(s.selected_annotation, None);
        assert!(s.undo());
        assert_eq!(trace_points(&s, id2), vec![[0.0, 0.0], [10.0, 0.0]]);

        // Removing a vertex from a 2-point trace removes the trace.
        s.select_annotation(id2);
        s.selected_trace_vertex = Some(0);
        assert!(s.delete_selected());
        assert!(s.annotations.annotation(id2).is_none());
        assert_eq!(s.selected_annotation, None);
        assert!(s.undo());
        assert_eq!(trace_points(&s, id2), vec![[0.0, 0.0], [10.0, 0.0]]);

        // Auto-detected traces are editable too and keep their colour.
        s.sync_trace_layer();
        s.pick_trace_color(palette::CORAL);
        let auto_id = s.add_auto_trace(vec![[0.0, 0.0], [10.0, 0.0], [20.0, 0.0], [30.0, 0.0]]).unwrap();
        s.select_annotation(auto_id);
        let auto_depth = s.annotations.undo_depth();
        assert!(s.trim_selected_trace_end());
        assert_eq!(trace_points(&s, auto_id), vec![[0.0, 0.0], [10.0, 0.0], [20.0, 0.0]]);
        assert_eq!(s.annotations.annotation(auto_id).unwrap().color, palette::CORAL);
        assert_eq!(s.annotations.undo_depth(), auto_depth + 1);
        assert!(s.trace_drag_start(1));
        assert!(s.trace_drag_update([12.0, 5.0]));
        assert!(s.trace_drag_finish());
        assert_eq!(trace_points(&s, auto_id)[1], [12.0, 5.0]);
        assert_eq!(s.annotations.annotation(auto_id).unwrap().color, palette::CORAL);

        // Selection/tool/escape clearing of the vertex state.
        s.select_annotation(auto_id);
        s.selected_trace_vertex = Some(1);
        s.escape();
        assert_eq!(s.selected_trace_vertex, None);
        assert_eq!(s.selected_annotation, Some(auto_id));
        s.selected_trace_vertex = Some(1);
        s.set_tool(Tool::Trace);
        assert_eq!(s.selected_trace_vertex, None);
        s.set_tool(Tool::Select);
        s.select_annotation(auto_id);
        s.selected_trace_vertex = Some(1);
        s.select_measurement(12345);
        assert_eq!(s.selected_trace_vertex, None);
        s.select_annotation(auto_id);
        s.selected_trace_vertex = Some(1);
        s.clear_selection();
        assert_eq!(s.selected_trace_vertex, None);
        s.select_annotation(auto_id);
        s.selected_trace_vertex = Some(1);
        s.undo();
        assert_eq!(s.selected_trace_vertex, None);

        // Locked layer: no handles, no drag, trim/remove rejected, Delete then
        // removes the whole trace after the vertex selection is cleared.
        s.annotations.set_layer_locked(layer, true);
        s.select_annotation(auto_id);
        s.selected_trace_vertex = Some(1);
        s.validate_selection();
        assert_eq!(s.selected_trace_vertex, None, "locked layer clears vertex");
        assert_eq!(s.selected_annotation, Some(auto_id));
        assert!(!s.trim_selected_trace_start());
        assert!(!s.trim_selected_trace_end());
        assert!(!s.remove_selected_trace_vertex());
        assert!(!s.trace_drag_start(0));
        assert_eq!(s.trace_vertex_at_screen(pos2(0.0, 0.0), |p| pos2(p[0], p[1]), 1e6), None);
        // Forcing a stale vertex index: Delete clears the vertex without editing.
        s.selected_trace_vertex = Some(0);
        let before = trace_points(&s, auto_id);
        assert!(s.delete_selected());
        assert_eq!(s.selected_trace_vertex, None);
        assert_eq!(trace_points(&s, auto_id), before, "locked trace not edited");
        assert!(s.annotations.annotation(auto_id).is_some());
        // Second Delete removes the whole trace via the normal path.
        assert!(s.delete_selected());
        assert!(s.annotations.annotation(auto_id).is_none());

        // Hidden layer blocks editing too.
        s.annotations.set_layer_locked(layer, false);
        s.annotations.set_layer_visible(layer, true);
        let hidden_id = s.annotations.add_trace(vec![[0.0, 0.0], [50.0, 0.0]]);
        let hidden_layer = s.annotations.annotation(hidden_id).unwrap().layer_id;
        assert!(trace_editable(&s.annotations, hidden_id), "new trace on visible layer");
        s.annotations.set_layer_visible(hidden_layer, false);
        assert!(!trace_editable(&s.annotations, hidden_id));
        s.select_annotation(hidden_id);
        s.selected_trace_vertex = Some(0);
        s.validate_selection();
        assert_eq!(s.selected_trace_vertex, None);
        assert!(!s.trim_selected_trace_start());
    }
}
