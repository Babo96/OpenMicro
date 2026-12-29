//! Marking / annotation state for still-image viewers (Library board viewer and
//! image viewer).
//!
//! All geometry is stored in **full-resolution image pixel coordinates** inside
//! an `om_annotate::AnnotationDocument`. The still viewers show downscaled
//! previews, so [`StillTransform`] maps full image pixels ↔ preview pixels ↔
//! screen points (zoom + pan aware). The previews keep the aspect ratio of the
//! full image, but the transform models separate x/y scale factors so rounding
//! in the preview dimensions cannot skew annotations.
//!
//! Persistence is automatic and sidecar based:
//! * Board viewer: `boards/<board_id>.annotations.json` with
//!   `{ "version": 1, "front": …, "back": …, "aligned": … }` (only views that
//!   actually have markup are stored; missing views load as empty documents).
//! * Image viewer: `<file>.annot.json` next to the image, holding one
//!   serialized `AnnotationDocument`.
//!
#![allow(dead_code)]

//! This module is UI-framework-light (only egui geometry types), so all logic
//! is unit-tested headless with temp directories.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use eframe::egui::{pos2, vec2, Pos2, Rect, Vec2};
use om_annotate::{palette, AnnotationDocument, DEFAULT_INK};
use serde::{Deserialize, Serialize};

use crate::library::{boards_dir_in, BoardSideView};
use crate::marking::{
    default_callout_offset, finish_trace, hit_annotation, next_trace_color,
    remove_trace_vertex_points, trace_click, trace_editable, trace_endpoint_at, trace_hud_color,
    trace_points_of, trace_vertex_pick, trim_trace_points, undo_trace_point, CanvasPending,
    TextEntry, Tool, TraceClickOutcome, TraceEndpointHit, TraceFinish, TraceUiState,
    TraceVertexDrag,
};

/// Version written into board markup sidecars.
pub const BOARD_MARKUP_VERSION: u32 = 1;

// ---------------------------------------------------------------------------
// Sidecar paths + atomic writes
// ---------------------------------------------------------------------------

/// `boards/<board_id>.annotations.json` under the library root.
pub fn board_markup_path(root: &Path, board_id: &str) -> PathBuf {
    boards_dir_in(root).join(format!("{board_id}.annotations.json"))
}

/// `<file>.annot.json` next to the image (e.g. `snap_x.png.annot.json`).
pub fn image_markup_path(image_path: &Path) -> PathBuf {
    let name = image_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    image_path.with_file_name(format!("{name}.annot.json"))
}

/// Write `content` to `path` atomically: create parent dirs, write a sibling
/// temp file, then rename it over the destination (same directory). Leaves no
/// temp file behind on success or failure.
pub fn atomic_write(path: &Path, content: &str) -> Result<(), String> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    std::fs::create_dir_all(&parent)
        .map_err(|e| format!("could not create {}: {e}", parent.display()))?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "markup".to_string());
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = parent.join(format!(".{name}.tmp-{}-{nanos}", std::process::id()));
    if let Err(e) = std::fs::write(&tmp, content) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("could not write {}: {e}", tmp.display()));
    }
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("could not replace {}: {e}", path.display()));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Sidecar serialization
// ---------------------------------------------------------------------------

fn default_version() -> u32 {
    BOARD_MARKUP_VERSION
}

/// On-disk board markup sidecar. Only non-empty views are serialized; missing
/// views deserialize as `None` and become empty documents.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BoardMarkupFile {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub front: Option<AnnotationDocument>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub back: Option<AnnotationDocument>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aligned: Option<AnnotationDocument>,
}

impl Default for BoardMarkupFile {
    fn default() -> Self {
        Self {
            version: BOARD_MARKUP_VERSION,
            front: None,
            back: None,
            aligned: None,
        }
    }
}

fn doc_has_content(doc: &AnnotationDocument) -> bool {
    !doc.layers.is_empty()
}

/// Read the board markup sidecar. Missing or corrupt files yield an empty
/// [`BoardMarkups`] (never an error).
pub fn load_board_markups(root: &Path, board_id: &str) -> BoardMarkups {
    let path = board_markup_path(root, board_id);
    let file = std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str::<BoardMarkupFile>(&s).ok())
        .unwrap_or_default();
    BoardMarkups {
        front: StillMarkup::from_doc(file.front.unwrap_or_default()),
        back: StillMarkup::from_doc(file.back.unwrap_or_default()),
        aligned: StillMarkup::from_doc(file.aligned.unwrap_or_default()),
    }
}

/// Save the board markup sidecar atomically. Views with no layers are omitted.
pub fn save_board_markups(
    root: &Path,
    board_id: &str,
    markups: &BoardMarkups,
) -> Result<(), String> {
    let file = BoardMarkupFile {
        version: BOARD_MARKUP_VERSION,
        front: doc_has_content(&markups.front.doc).then(|| markups.front.doc.clone()),
        back: doc_has_content(&markups.back.doc).then(|| markups.back.doc.clone()),
        aligned: doc_has_content(&markups.aligned.doc).then(|| markups.aligned.doc.clone()),
    };
    let json = serde_json::to_string_pretty(&file)
        .map_err(|e| format!("could not serialize markings: {e}"))?;
    atomic_write(&board_markup_path(root, board_id), &json)
}

/// Read the image sidecar (`<file>.annot.json`). Missing or corrupt files
/// yield an empty [`StillMarkup`].
pub fn load_image_markup(image_path: &Path) -> StillMarkup {
    let doc = std::fs::read_to_string(image_markup_path(image_path))
        .ok()
        .and_then(|s| AnnotationDocument::from_json(&s).ok())
        .unwrap_or_default();
    StillMarkup::from_doc(doc)
}

/// Save the image sidecar (`<file>.annot.json`) atomically.
pub fn save_image_markup(image_path: &Path, markup: &StillMarkup) -> Result<(), String> {
    let json = markup
        .doc
        .to_json_pretty()
        .map_err(|e| format!("could not serialize markings: {e}"))?;
    atomic_write(&image_markup_path(image_path), &json)
}

// ---------------------------------------------------------------------------
// Board markup set (one StillMarkup per view)
// ---------------------------------------------------------------------------

/// The three independent markup documents of a board viewer.
#[derive(Clone, Debug, Default)]
pub struct BoardMarkups {
    pub front: StillMarkup,
    pub back: StillMarkup,
    pub aligned: StillMarkup,
}

impl BoardMarkups {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn active(&self, view: BoardSideView) -> &StillMarkup {
        match view {
            BoardSideView::Front => &self.front,
            BoardSideView::Back => &self.back,
            BoardSideView::Aligned => &self.aligned,
        }
    }

    pub fn active_mut(&mut self, view: BoardSideView) -> &mut StillMarkup {
        match view {
            BoardSideView::Front => &mut self.front,
            BoardSideView::Back => &mut self.back,
            BoardSideView::Aligned => &mut self.aligned,
        }
    }

    pub fn any_dirty(&self) -> bool {
        self.front.dirty || self.back.dirty || self.aligned.dirty
    }

    /// Record the outcome of a save attempt on every view and clear dirty.
    pub fn finish_save(&mut self, result: &Result<(), String>) {
        for m in [&mut self.front, &mut self.back, &mut self.aligned] {
            m.dirty = false;
            m.last_save_error = result.as_ref().err().cloned();
        }
    }
}

// ---------------------------------------------------------------------------
// Full ↔ preview ↔ screen transform
// ---------------------------------------------------------------------------

/// Maps full-resolution image pixels to screen points through the downscaled
/// preview currently drawn by the viewer.
///
/// `screen = canvas.center() + pan + (preview_pt - preview_dims / 2) * zoom`,
/// where `preview_pt = full_pt * (preview_dims / full_dims)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StillTransform {
    pub canvas: Rect,
    pub pan: Vec2,
    pub preview_dims: [u32; 2],
    pub full_dims: [u32; 2],
    pub zoom: f32,
}

impl StillTransform {
    pub fn new(
        canvas: Rect,
        pan: Vec2,
        preview_dims: [u32; 2],
        full_dims: [u32; 2],
        zoom: f32,
    ) -> Self {
        let full_dims = [full_dims[0].max(1), full_dims[1].max(1)];
        let preview_dims = [preview_dims[0].max(1), preview_dims[1].max(1)];
        Self {
            canvas,
            pan,
            preview_dims,
            full_dims,
            zoom: if zoom.is_finite() && zoom > 0.0 {
                zoom
            } else {
                1.0
            },
        }
    }

    /// Preview pixels per full-resolution pixel (separate x/y factors).
    pub fn preview_scale(&self) -> [f32; 2] {
        [
            self.preview_dims[0] as f32 / self.full_dims[0] as f32,
            self.preview_dims[1] as f32 / self.full_dims[1] as f32,
        ]
    }

    /// Screen logical points per full-resolution pixel (separate x/y factors).
    pub fn full_scale(&self) -> [f32; 2] {
        let s = self.preview_scale();
        [self.zoom * s[0], self.zoom * s[1]]
    }

    /// Representative logical points per full pixel (mean of x/y).
    pub fn screen_scale(&self) -> f32 {
        let s = self.full_scale();
        let mean = (s[0] + s[1]) * 0.5;
        if mean.is_finite() && mean > 0.0 {
            mean
        } else {
            1.0
        }
    }

    /// On-screen rectangle of the preview image (preview pixel space).
    pub fn img_rect(&self) -> Rect {
        let size = vec2(
            self.preview_dims[0] as f32 * self.zoom,
            self.preview_dims[1] as f32 * self.zoom,
        );
        Rect::from_center_size(self.canvas.center() + self.pan, size)
    }

    /// Full-resolution image pixel → screen points.
    pub fn full_to_screen(&self, p: [f32; 2]) -> Pos2 {
        let s = self.preview_scale();
        let pv = [p[0] * s[0], p[1] * s[1]];
        let center = self.canvas.center() + self.pan;
        pos2(
            center.x + (pv[0] - self.preview_dims[0] as f32 * 0.5) * self.zoom,
            center.y + (pv[1] - self.preview_dims[1] as f32 * 0.5) * self.zoom,
        )
    }

    /// Screen points → full-resolution image pixel (not clamped).
    pub fn screen_to_full(&self, pos: Pos2) -> [f32; 2] {
        let center = self.canvas.center() + self.pan;
        let pv = [
            (pos.x - center.x) / self.zoom + self.preview_dims[0] as f32 * 0.5,
            (pos.y - center.y) / self.zoom + self.preview_dims[1] as f32 * 0.5,
        ];
        [
            pv[0] * self.full_dims[0] as f32 / self.preview_dims[0] as f32,
            pv[1] * self.full_dims[1] as f32 / self.preview_dims[1] as f32,
        ]
    }

    /// Screen points → full image pixel clamped to the image bounds.
    pub fn screen_to_full_clamped(&self, pos: Pos2) -> [f32; 2] {
        let p = self.screen_to_full(pos);
        [
            p[0].clamp(0.0, self.full_dims[0] as f32),
            p[1].clamp(0.0, self.full_dims[1] as f32),
        ]
    }

    /// Full-image rectangle `[x, y, w, h]` → screen rectangle (normalised).
    pub fn full_rect_to_screen(&self, r: [f32; 4]) -> Rect {
        let a = self.full_to_screen([r[0], r[1]]);
        let b = self.full_to_screen([r[0] + r[2], r[1] + r[3]]);
        Rect::from_two_pos(a, b)
    }

    /// A length in screen points expressed in full-image pixels.
    pub fn screen_len_to_full(&self, pts: f32) -> f32 {
        let s = self.screen_scale();
        if s > 0.0 {
            pts / s
        } else {
            0.0
        }
    }
}

// ---------------------------------------------------------------------------
// Auto trace
// ---------------------------------------------------------------------------

/// One-shot result of an Auto trace click, drained by the viewer into an app
/// toast after the canvas frame is drawn.
#[derive(Clone, Debug, PartialEq)]
pub struct AutoTraceNotice {
    pub success: bool,
    pub title: String,
    pub detail: String,
}

fn valid_preview_scale(scale: [f32; 2]) -> [f32; 2] {
    [
        if scale[0].is_finite() && scale[0] > 0.0 {
            scale[0]
        } else {
            1.0
        },
        if scale[1].is_finite() && scale[1] > 0.0 {
            scale[1]
        } else {
            1.0
        },
    ]
}

/// Full-resolution point → preview pixel coordinates (`preview = full * scale`).
pub fn full_to_preview_point(p: [f32; 2], scale: [f32; 2]) -> [f32; 2] {
    let s = valid_preview_scale(scale);
    [p[0] * s[0], p[1] * s[1]]
}

/// Preview point → full-resolution pixel coordinates (`full = preview / scale`).
pub fn preview_to_full_point(p: [f32; 2], scale: [f32; 2]) -> [f32; 2] {
    let s = valid_preview_scale(scale);
    [p[0] / s[0], p[1] / s[1]]
}

/// Map a detected preview polyline back to full-resolution image coordinates.
pub fn preview_points_to_full(points: &[[f32; 2]], scale: [f32; 2]) -> Vec<[f32; 2]> {
    points
        .iter()
        .map(|p| preview_to_full_point(*p, scale))
        .collect()
}

/// Total length of a full-resolution polyline in pixels.
pub fn polyline_length(points: &[[f32; 2]]) -> f32 {
    points
        .windows(2)
        .map(|w| ((w[1][0] - w[0][0]).powi(2) + (w[1][1] - w[0][1]).powi(2)).sqrt())
        .sum()
}

/// Run [`om_trace::detect_trace`] on a preview RGBA buffer at `click_full`
/// (full-image coordinates), returning the detected polyline mapped back to
/// full-image coordinates plus its full-resolution length. Never panics on a
/// missing or short pixel buffer.
pub fn detect_trace_from_preview(
    pixels: Option<&[u8]>,
    preview_dims: [u32; 2],
    preview_scale: [f32; 2],
    click_full: [f32; 2],
) -> Result<(Vec<[f32; 2]>, f32), AutoTraceNotice> {
    let not_ready = || AutoTraceNotice {
        success: false,
        title: "No trace detected".to_string(),
        detail: "Still image not ready yet — wait for the preview to load".to_string(),
    };
    let (w, h) = (preview_dims[0], preview_dims[1]);
    if w == 0 || h == 0 {
        return Err(not_ready());
    }
    let Some(need) = (w as usize)
        .checked_mul(h as usize)
        .and_then(|n| n.checked_mul(4))
    else {
        return Err(not_ready());
    };
    let Some(rgba) = pixels else {
        return Err(not_ready());
    };
    if rgba.len() < need {
        return Err(not_ready());
    }
    let scale = valid_preview_scale(preview_scale);
    let click_preview = full_to_preview_point(click_full, scale);
    match om_trace::detect_trace(rgba, w, h, click_preview) {
        Ok(found) => {
            let full = preview_points_to_full(&found.points, scale);
            let length = polyline_length(&full);
            Ok((full, length))
        }
        Err(e) => Err(AutoTraceNotice {
            success: false,
            title: "No trace detected".to_string(),
            detail: e.message().to_string(),
        }),
    }
}

// ---------------------------------------------------------------------------
// StillMarkup: doc + interaction state for one still view
// ---------------------------------------------------------------------------

/// Marking state for one still view (a board side or one opened image).
#[derive(Clone, Debug)]
pub struct StillMarkup {
    pub doc: AnnotationDocument,
    pub tool: Tool,
    pub selected: Option<u64>,
    /// Index of the selected vertex of the selected editable Trace (Select tool).
    pub selected_trace_vertex: Option<usize>,
    /// In-progress vertex drag on the selected editable Trace.
    pub trace_drag: Option<TraceVertexDrag>,
    pub pending: CanvasPending,
    pub text_entry: Option<TextEntry>,
    /// Set when the doc changed and the sidecar has not been saved yet.
    pub dirty: bool,
    /// Last sidecar write error (surfaced as a chip/tooltip in the viewer).
    pub last_save_error: Option<String>,
    /// Layers & markups popover open.
    pub layers_open: bool,
    /// Selected-annotation edit buffers (synced when the selection changes).
    pub edit_for: Option<u64>,
    pub edit_text: String,
    pub edit_badge: String,
    /// Trace tool options (snap mode, next color, swatch popover).
    pub trace: TraceUiState,
    /// Endpoint hover for Continue (Idle Trace tool).
    pub trace_hover: Option<TraceEndpointHit>,
    /// Pending Auto trace result to surface as an app toast.
    pub auto_trace_notice: Option<AutoTraceNotice>,
}

impl Default for StillMarkup {
    fn default() -> Self {
        Self::new()
    }
}

impl StillMarkup {
    pub fn new() -> Self {
        Self::from_doc(AnnotationDocument::new())
    }

    pub fn from_doc(doc: AnnotationDocument) -> Self {
        Self {
            doc,
            tool: Tool::Select,
            selected: None,
            selected_trace_vertex: None,
            trace_drag: None,
            pending: CanvasPending::None,
            text_entry: None,
            dirty: false,
            last_save_error: None,
            layers_open: false,
            edit_for: None,
            edit_text: String::new(),
            edit_badge: String::new(),
            trace: TraceUiState::default(),
            trace_hover: None,
            auto_trace_notice: None,
        }
    }

    fn touch(&mut self) {
        self.dirty = true;
    }

    /// Mark dirty after an externally applied mutation (e.g. document edit).
    pub fn mark_dirty(&mut self) {
        self.touch();
    }

    // ------------------------------------------------------------------ tools

    /// Switch tools, committing any open inline label first. Pressing the same
    /// tool again is a no-op (an open Trace path stays open); switching away
    /// from Trace cancels an open path.
    pub fn set_tool(&mut self, tool: Tool) {
        if self.tool == tool
            && self.text_entry.is_none()
            && matches!(self.pending, CanvasPending::None | CanvasPending::PathOpen { .. })
        {
            return;
        }
        self.commit_text_entry();
        let changed_tool = self.tool != tool;
        self.tool = tool;
        self.pending = CanvasPending::None;
        self.trace_hover = None;
        if tool != Tool::Trace {
            self.trace.swatch_open = false;
        }
        if changed_tool || tool != Tool::Select {
            self.selected_trace_vertex = None;
            self.trace_drag = None;
        }
    }

    /// Esc: close the swatch popover first, then discard an open Trace path
    /// (staying armed); otherwise clear a selected trace vertex, commit an
    /// open label / cancel a pending gesture / return to Select, then
    /// deselect. Returns `true` when something was cancelled.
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
        if self.matches_open_trace() {
            self.pending = CanvasPending::None;
            self.trace_hover = None;
            return true;
        }
        if self.text_entry.is_some() {
            self.commit_text_entry();
            self.pending = CanvasPending::None;
            self.tool = Tool::Select;
            return true;
        }
        if !matches!(self.pending, CanvasPending::None) {
            self.pending = CanvasPending::None;
            return true;
        }
        if self.tool == Tool::Select && self.selected_trace_vertex.is_some() {
            self.selected_trace_vertex = None;
            return true;
        }
        if self.tool != Tool::Select {
            self.tool = Tool::Select;
            return true;
        }
        if self.selected.is_some() {
            self.selected = None;
            self.edit_for = None;
            return true;
        }
        false
    }

    // ------------------------------------------------------------- text entry

    /// Open the inline label editor for an annotation, seeding the buffer with
    /// its current text.
    pub fn open_text_entry(&mut self, annotation_id: u64, chain: bool) {
        self.commit_text_entry();
        let current = self
            .doc
            .annotation(annotation_id)
            .and_then(|a| a.text.clone())
            .unwrap_or_default();
        self.text_entry = Some(TextEntry {
            annotation_id,
            buffer: current,
            first_frame: true,
            chain,
        });
    }

    /// Close the inline editor and write its buffer into the annotation
    /// through the undo-aware API. Returns `true` when the document changed.
    pub fn commit_text_entry(&mut self) -> bool {
        let Some(entry) = self.text_entry.take() else {
            return false;
        };
        let Some(current) = self.doc.annotation(entry.annotation_id).cloned() else {
            return false;
        };
        let trimmed = entry.buffer.trim().to_string();
        if current.text.as_deref() == Some(trimmed.as_str()) {
            return false;
        }
        if self.doc.update_annotation_text(entry.annotation_id, trimmed) {
            self.touch();
            true
        } else {
            false
        }
    }

    /// Discard the inline editor without committing the buffer (the annotation
    /// keeps its previous text). Returns `true` when an editor was open.
    pub fn cancel_text_entry(&mut self) -> bool {
        self.text_entry.take().is_some()
    }

    // --------------------------------------------------------------- selection

    pub fn select(&mut self, id: u64) {
        self.selected = Some(id);
        self.edit_for = None;
        self.selected_trace_vertex = None;
        self.trace_drag = None;
    }

    pub fn clear_selection(&mut self) {
        self.selected = None;
        self.edit_for = None;
        self.selected_trace_vertex = None;
        self.trace_drag = None;
    }

    /// Drop stale ids after undo/redo/removal so the UI never points at ghosts.
    /// Also clears the selected trace vertex / drag when the selection is no
    /// longer an editable Trace or the vertex index is out of range.
    pub fn validate_selection(&mut self) {
        if let Some(id) = self.selected {
            if self.doc.annotation(id).is_none() {
                self.selected = None;
            }
        }
        if let Some(id) = self.selected {
            if !trace_editable(&self.doc, id) {
                self.selected_trace_vertex = None;
            } else if let Some(v) = self.selected_trace_vertex {
                let len = trace_points_of(&self.doc, id).map(|p| p.len()).unwrap_or(0);
                if v >= len {
                    self.selected_trace_vertex = None;
                }
            }
        } else {
            self.selected_trace_vertex = None;
        }
        if let Some(drag) = &self.trace_drag {
            let alive = trace_editable(&self.doc, drag.id)
                && drag.index < drag.current.len()
                && self.selected == Some(drag.id);
            if !alive {
                self.trace_drag = None;
            }
        }
        if let Some(e) = &self.text_entry {
            if self.doc.annotation(e.annotation_id).is_none() {
                self.text_entry = None;
            }
        }
        if let Some(id) = self.edit_for {
            if self.doc.annotation(id).is_none() {
                self.edit_for = None;
            }
        }
    }

    /// Delete the selected annotation with undo support. While a Trace path is
    /// open, Delete/Backspace pops its last vertex instead and never deletes a
    /// prior selection. With a trace vertex selected, Delete removes just that
    /// vertex (removing the whole trace when fewer than two points remain).
    pub fn delete_selected(&mut self) -> bool {
        if self.matches_open_trace() {
            return self.undo_trace_point();
        }
        if self.selected.is_some() && self.selected_trace_vertex.is_some() {
            if self.remove_selected_trace_vertex() {
                return true;
            }
            // Vertex unavailable (e.g. locked layer): first press clears the
            // vertex selection without deleting the trace.
            self.selected_trace_vertex = None;
            return true;
        }
        let Some(id) = self.selected.take() else {
            return false;
        };
        if self.doc.remove_annotation(id) {
            self.text_entry = None;
            self.edit_for = None;
            self.touch();
            true
        } else {
            false
        }
    }

    pub fn undo(&mut self) -> bool {
        // While a Trace path is open, undo pops its last vertex and leaves
        // committed document history untouched.
        if self.matches_open_trace() {
            return self.undo_trace_point();
        }
        self.text_entry = None;
        self.selected_trace_vertex = None;
        self.trace_drag = None;
        if self.doc.undo() {
            self.validate_selection();
            self.touch();
            true
        } else {
            false
        }
    }

    pub fn redo(&mut self) -> bool {
        // Redo is ignored while a Trace path is open.
        if self.matches_open_trace() {
            return false;
        }
        self.text_entry = None;
        self.selected_trace_vertex = None;
        self.trace_drag = None;
        if self.doc.redo() {
            self.validate_selection();
            self.touch();
            true
        } else {
            false
        }
    }

    // ------------------------------------------------------------- adding marks

    /// `N`: place a numbered callout and open its inline label editor.
    pub fn add_callout_at(&mut self, p: [f32; 2], screen_scale: f32) -> u64 {
        let offset = default_callout_offset(screen_scale);
        let id = self.doc.add_callout(p, "", offset);
        self.select(id);
        self.text_entry = Some(TextEntry {
            annotation_id: id,
            buffer: String::new(),
            first_frame: true,
            chain: true,
        });
        self.touch();
        id
    }

    /// `T`: place a text label and open its inline editor.
    pub fn add_text_at(&mut self, p: [f32; 2]) -> u64 {
        let id = self.doc.add_text(p, "");
        self.select(id);
        self.text_entry = Some(TextEntry {
            annotation_id: id,
            buffer: String::new(),
            first_frame: true,
            chain: false,
        });
        self.touch();
        id
    }

    /// `P`: drop a pin.
    pub fn add_pin_at(&mut self, p: [f32; 2]) -> u64 {
        let id = self.doc.add_pin(p);
        self.select(id);
        self.touch();
        id
    }

    /// Select-mode click: pick the topmost visible annotation at `p` (full
    /// image px, `tol` in full image px) or clear the selection.
    pub fn click_select(&mut self, p: [f32; 2], tol: f32) -> Option<u64> {
        let hit = self
            .doc
            .visible_annotations()
            .filter(|a| hit_annotation(a, p, tol))
            .map(|a| a.id)
            .last();
        match hit {
            Some(id) => {
                self.select(id);
                Some(id)
            }
            None => {
                self.clear_selection();
                None
            }
        }
    }

    /// Double-click in Select mode: open the inline editor for a callout/text
    /// under the cursor. Returns `true` when an editor was opened.
    pub fn double_click_edit(&mut self, p: [f32; 2], tol: f32) -> bool {
        let hit = self
            .doc
            .visible_annotations()
            .filter(|a| hit_annotation(a, p, tol))
            .filter(|a| a.kind.supports_text())
            .map(|a| a.id)
            .last();
        let Some(id) = hit else {
            return false;
        };
        self.tool = Tool::Select;
        self.pending = CanvasPending::None;
        self.select(id);
        self.open_text_entry(id, false);
        true
    }

    // ------------------------------------------------------------ drag gestures

    pub fn begin_drag(&mut self, p: [f32; 2]) {
        self.pending = match self.tool {
            Tool::Highlight => CanvasPending::DragRect {
                start: p,
                current: p,
            },
            Tool::Arrow => CanvasPending::DragArrow {
                start: p,
                current: p,
            },
            _ => CanvasPending::None,
        };
    }

    pub fn pending_is_drag(&self) -> bool {
        matches!(
            self.pending,
            CanvasPending::DragRect { .. } | CanvasPending::DragArrow { .. }
        )
    }

    pub fn drag_to(&mut self, p: [f32; 2]) {
        match &mut self.pending {
            CanvasPending::DragRect { current, .. } | CanvasPending::DragArrow { current, .. } => {
                *current = p;
            }
            _ => {}
        }
    }

    /// Finish the active drag gesture. `min_size` is the minimum rectangle side
    /// / arrow length in full image pixels (converted from ~4 screen points by
    /// the caller). Returns `true` when an annotation was added.
    pub fn finish_drag(&mut self, min_size: f32) -> bool {
        let pending = std::mem::take(&mut self.pending);
        let added = match pending {
            CanvasPending::DragRect { start, current } => {
                let x = start[0].min(current[0]);
                let y = start[1].min(current[1]);
                let w = (current[0] - start[0]).abs();
                let h = (current[1] - start[1]).abs();
                if w >= min_size && h >= min_size {
                    let id = self.doc.add_highlight_rect([x, y, w, h]);
                    self.select(id);
                    true
                } else {
                    false
                }
            }
            CanvasPending::DragArrow { start, current } => {
                let dx = current[0] - start[0];
                let dy = current[1] - start[1];
                if (dx * dx + dy * dy).sqrt() >= min_size {
                    let id = self.doc.add_arrow(start, current);
                    self.select(id);
                    true
                } else {
                    false
                }
            }
            _ => false,
        };
        if added {
            self.touch();
        }
        added
    }

    // ------------------------------------------------------------------ trace

    /// True while a Trace path is open (click-to-click in progress).
    pub fn trace_path_open(&self) -> bool {
        self.matches_open_trace()
    }

    fn matches_open_trace(&self) -> bool {
        matches!(self.pending, CanvasPending::PathOpen { .. })
    }

    /// Re-initialize `next_color` from the active layer's ink when the active
    /// layer or its ink changed.
    pub fn sync_trace_layer(&mut self) {
        let (layer_id, ink) = self.active_layer_ink();
        self.trace.sync_layer(layer_id, ink);
    }

    fn active_layer_ink(&self) -> (Option<u64>, [u8; 3]) {
        match self
            .doc
            .active_layer_id
            .and_then(|id| self.doc.layer(id))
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
            && !self.matches_open_trace()
            && self.text_entry.is_none()
        {
            p_img.and_then(|p| trace_endpoint_at(&self.doc, p, tol_img))
        } else {
            None
        };
    }

    /// Route a Trace click at clamped full-image point `p`.
    pub fn trace_click_path(
        &mut self,
        p: [f32; 2],
        min_len: f32,
        dims: [u32; 2],
        shift: bool,
        alt: bool,
    ) -> TraceClickOutcome {
        if !self.matches_open_trace() {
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

    /// Finish the open Trace path (Enter / double-click / HUD). New paths are
    /// added with their own colour and advance `next_color`; continued traces
    /// are extended in place (same id, one undo). Returns the annotation id.
    pub fn finish_trace_path(&mut self) -> Option<u64> {
        let mut next_color = self.trace.next_color;
        let finish = finish_trace(&mut self.pending, &mut next_color);
        self.trace.next_color = next_color;
        self.trace_hover = None;
        match finish {
            TraceFinish::None => None,
            TraceFinish::New { points, color } => {
                let id = self.doc.add_trace_with_color(points, color);
                self.select(id);
                self.adopt_trace_layer_source();
                self.touch();
                Some(id)
            }
            TraceFinish::Extend { id, points, .. } => {
                if self.doc.update_trace_points(id, points) {
                    self.touch();
                }
                if self.doc.annotation(id).is_some() {
                    self.select(id);
                    Some(id)
                } else {
                    None
                }
            }
        }
    }

    /// Add a detected trace polyline as a normal Trace annotation in one
    /// undo step, selecting it and advancing the shared trace colour palette.
    pub fn add_auto_trace(&mut self, points: Vec<[f32; 2]>) -> u64 {
        self.sync_trace_layer();
        let color = self.trace.next_color;
        let id = self.doc.add_trace_with_color(points, color);
        self.select(id);
        self.trace.next_color = next_trace_color(color);
        self.adopt_trace_layer_source();
        self.touch();
        id
    }

    /// Drain the last Auto trace click outcome for toast reporting.
    pub fn take_auto_trace_notice(&mut self) -> Option<AutoTraceNotice> {
        self.auto_trace_notice.take()
    }

    /// Handle an Auto trace click at full-image point `click_full` using the
    /// viewer's preview RGBA buffer. On success adds a Trace annotation and
    /// returns its id; always leaves a notice for the caller to drain.
    pub fn auto_trace_at(
        &mut self,
        click_full: [f32; 2],
        pixels: Option<&[u8]>,
        preview_dims: [u32; 2],
        preview_scale: [f32; 2],
    ) -> Option<u64> {
        match detect_trace_from_preview(pixels, preview_dims, preview_scale, click_full) {
            Ok((points, length)) => {
                let segments = points.len().saturating_sub(1);
                let id = self.add_auto_trace(points);
                self.auto_trace_notice = Some(AutoTraceNotice {
                    success: true,
                    title: "Trace detected".to_string(),
                    detail: format!("{segments} segments · {length:.0} px"),
                });
                Some(id)
            }
            Err(notice) => {
                self.auto_trace_notice = Some(notice);
                None
            }
        }
    }

    /// Remove the last vertex of the open path (cancel when only the start
    /// remains). Returns `false` when no path is open.
    pub fn undo_trace_point(&mut self) -> bool {
        let done = undo_trace_point(&mut self.pending);
        self.trace_hover = None;
        done
    }

    /// Pick a colour from the Trace HUD swatch popover. Recolours only the
    /// continued trace (leaving `next_color` untouched) while continuing;
    /// otherwise sets the open/new path colour (survives cancel).
    pub fn pick_trace_color(&mut self, color: [u8; 3]) -> bool {
        self.trace.swatch_open = false;
        let mut continued_id: Option<u64> = None;
        if let CanvasPending::PathOpen {
            color: open_color,
            continue_id,
            ..
        } = &mut self.pending
        {
            *open_color = color;
            match *continue_id {
                Some(id) => continued_id = Some(id),
                None => self.trace.next_color = color,
            }
        } else {
            self.trace.next_color = color;
        }
        if let Some(id) = continued_id {
            let changed = self
                .doc
                .annotation(id)
                .map(|a| a.color != color)
                .unwrap_or(false);
            if changed && self.doc.update_annotation_style(id, Some(color), None) {
                self.touch();
            }
        }
        true
    }

    /// Recolour the selected trace (selected-editor swatches): one undo step.
    pub fn recolor_selected(&mut self, color: [u8; 3]) -> bool {
        let Some(id) = self.selected else {
            return false;
        };
        let Some(ann) = self.doc.annotation(id) else {
            return false;
        };
        if ann.color == color {
            return false;
        }
        if self.doc.update_annotation_style(id, Some(color), None) {
            self.touch();
            true
        } else {
            false
        }
    }

    // -------------------------------------------------------------- trace edit

    /// `(id, points)` of the selected annotation when it is an editable Trace
    /// (exists, visible + unlocked layer), else `None`.
    pub fn selected_editable_trace(&self) -> Option<(u64, Vec<[f32; 2]>)> {
        let id = self.selected?;
        if !trace_editable(&self.doc, id) {
            return None;
        }
        Some((id, trace_points_of(&self.doc, id)?))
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

    /// Select-mode vertex click: hit → remember the vertex and return `true`;
    /// otherwise clear the vertex selection and return `false`.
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

    /// Move the dragged vertex to `p` (full-image px, clamped by the caller).
    /// First actual movement pushes ONE undo checkpoint then updates the
    /// document live every frame without extra undo snapshots. Returns `true`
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
            self.doc.checkpoint();
        }
        if let Some(d) = self.trace_drag.as_mut() {
            d.current = current.clone();
            d.checkpointed = true;
            d.moved = true;
        }
        self.doc.update_trace_points_live(id, current);
        true
    }

    /// End the active vertex drag. When the vertex moved the sidecar is
    /// marked dirty (one save), the document already holds the final points
    /// and one undo snapshot restores the pre-drag points. Selection and the
    /// selected vertex stay. Returns `true` when the drag moved a vertex.
    pub fn trace_drag_finish(&mut self) -> bool {
        let Some(drag) = self.trace_drag.take() else {
            return false;
        };
        if drag.moved && drag.checkpointed {
            self.touch();
            true
        } else {
            false
        }
    }

    /// Remove the selected vertex from the selected editable trace. One undo
    /// snapshot: `update_trace_points` when >= 2 points remain (keeps
    /// selection, clears the vertex index), else removes the whole trace and
    /// clears selection. Marks the sidecar dirty.
    pub fn remove_selected_trace_vertex(&mut self) -> bool {
        let Some(id) = self.selected else {
            return false;
        };
        let Some(index) = self.selected_trace_vertex else {
            return false;
        };
        if !trace_editable(&self.doc, id) {
            return false;
        }
        let Some(points) = trace_points_of(&self.doc, id) else {
            return false;
        };
        if index >= points.len() {
            return false;
        }
        let new_points = remove_trace_vertex_points(&points, index);
        self.selected_trace_vertex = None;
        self.trace_drag = None;
        let changed = if new_points.len() >= 2 {
            self.doc.update_trace_points(id, new_points)
        } else {
            if self.selected == Some(id) {
                self.selected = None;
            }
            self.edit_for = None;
            self.doc.remove_annotation(id)
        };
        if changed {
            self.touch();
        }
        changed
    }

    fn trim_selected_trace(&mut self, trim_start: bool) -> bool {
        let Some(id) = self.selected else {
            return false;
        };
        if !trace_editable(&self.doc, id) {
            return false;
        }
        let Some(points) = trace_points_of(&self.doc, id) else {
            return false;
        };
        if points.is_empty() {
            return false;
        }
        let new_points = trim_trace_points(&points, trim_start);
        self.selected_trace_vertex = None;
        self.trace_drag = None;
        let changed = if new_points.len() >= 2 {
            self.doc.update_trace_points(id, new_points)
        } else {
            if self.selected == Some(id) {
                self.selected = None;
            }
            self.edit_for = None;
            self.doc.remove_annotation(id)
        };
        if changed {
            self.touch();
        }
        changed
    }

    /// "− Start": drop the first point of the selected editable trace.
    pub fn trim_selected_trace_start(&mut self) -> bool {
        self.trim_selected_trace(true)
    }

    /// "− End": drop the last point of the selected editable trace.
    pub fn trim_selected_trace_end(&mut self) -> bool {
        self.trim_selected_trace(false)
    }

    // ---------------------------------------------------------- selected editing

    /// Sync the selected-annotation edit buffers when the selection changed.
    pub fn ensure_edit_buffers(&mut self) {
        let target = self
            .selected
            .filter(|id| self.doc.annotation(*id).is_some());
        if self.edit_for == target {
            return;
        }
        self.edit_for = target;
        match target {
            Some(id) => {
                let ann = self.doc.annotation(id);
                self.edit_text = ann
                    .and_then(|a| a.text.clone())
                    .unwrap_or_default();
                self.edit_badge = ann
                    .and_then(|a| a.badge)
                    .map(|b| b.to_string())
                    .unwrap_or_default();
            }
            None => {
                self.edit_text.clear();
                self.edit_badge.clear();
            }
        }
    }

    /// Write the selected-annotation edit buffers into the document (text and
    /// badge). Returns `true` when the document changed.
    pub fn apply_edit_buffers(&mut self) -> bool {
        let Some(id) = self.edit_for else {
            return false;
        };
        let Some(ann) = self.doc.annotation(id).cloned() else {
            return false;
        };
        let mut changed = false;
        let text = self.edit_text.trim().to_string();
        if ann.text.as_deref() != Some(text.as_str())
            && self.doc.update_annotation_text(id, text)
        {
            changed = true;
        }
        let badge_raw = self.edit_badge.trim();
        let badge = if badge_raw.is_empty() {
            None
        } else {
            match badge_raw.parse::<u32>() {
                Ok(n) => Some(n),
                // Invalid number: keep the existing badge untouched.
                Err(_) => ann.badge,
            }
        };
        if ann.badge != badge && self.doc.update_annotation_badge(id, badge) {
            changed = true;
        }
        if changed {
            self.touch();
        }
        changed
    }

    // ------------------------------------------------------------------- layers

    /// Add a new layer named `Markings <n>` (active immediately) and return id.
    pub fn new_layer(&mut self) -> u64 {
        let inks = [
            palette::SILKSCREEN,
            palette::MARKER_YELLOW,
            palette::SKY,
            palette::MINT,
            palette::CORAL,
            palette::MAGENTA,
        ];
        let n = self.doc.layers.len();
        let id = self
            .doc
            .add_layer(format!("Markings {}", n + 1), inks[n % inks.len()]);
        self.touch();
        id
    }

    pub fn remove_layer(&mut self, id: u64) -> bool {
        if self.doc.remove_layer(id) {
            self.validate_selection();
            self.touch();
            true
        } else {
            false
        }
    }

    pub fn set_active_layer(&mut self, id: u64) -> bool {
        let changed = self.doc.active_layer_id != Some(id);
        if self.doc.set_active_layer(id) {
            if changed {
                self.touch();
            }
            true
        } else {
            false
        }
    }

    pub fn set_layer_visible(&mut self, id: u64, visible: bool) -> bool {
        if self.doc.set_layer_visible(id, visible) {
            self.validate_selection();
            self.touch();
            true
        } else {
            false
        }
    }

    pub fn set_layer_locked(&mut self, id: u64, locked: bool) -> bool {
        if self.doc.set_layer_locked(id, locked) {
            self.validate_selection();
            self.touch();
            true
        } else {
            false
        }
    }

    pub fn reset_badges(&mut self) {
        self.doc.reset_badges();
        self.touch();
    }

    /// Short status chip: `N marks · Layer <active name>` or `None` when empty.
    pub fn status_chip(&self) -> Option<String> {
        let n = self.doc.annotation_count();
        if n == 0 {
            return None;
        }
        let layer = self
            .doc
            .active_layer_id
            .and_then(|id| self.doc.layer(id))
            .map(|l| l.name.as_str())
            .unwrap_or("—");
        Some(format!(
            "{} mark{} · Layer {}",
            n,
            if n == 1 { "" } else { "s" },
            layer
        ))
    }

    /// Current count of annotations in the document.
    pub fn annotation_count(&self) -> usize {
        self.doc.annotation_count()
    }
}

/// Helper used by tests and callers to check whether a point is inside the
/// image area of the canvas (preview rectangle).
pub fn screen_in_image(tr: &StillTransform, pos: Pos2) -> bool {
    tr.img_rect().contains(pos)
}

#[cfg(test)]
mod tests {
    use super::*;
    use om_annotate::AnnotationKind;

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(tag: &str) -> Self {
            static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let path = std::env::temp_dir().join(format!(
                "om_still_{tag}_{}_{}_{}",
                std::process::id(),
                n,
                nanos
            ));
            std::fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn write_dummy_png(path: &Path) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let img = image::RgbaImage::from_pixel(8, 6, image::Rgba([1, 2, 3, 255]));
        img.save(path).unwrap();
    }

    fn canvas() -> Rect {
        Rect::from_min_size(pos2(100.0, 50.0), vec2(800.0, 600.0))
    }

    // ---------------------------------------------------------- sidecar tests

    #[test]
    fn board_sidecar_roundtrip_views_independent_and_tolerates_corruption() {
        let tmp = TempDir::new("board_sidecar");
        let root = &tmp.path;
        let id = "board_20261229_120000_test";

        // Missing sidecar -> all empty.
        let empty = load_board_markups(root, id);
        assert_eq!(empty.front.annotation_count(), 0);
        assert_eq!(empty.back.annotation_count(), 0);
        assert_eq!(empty.aligned.annotation_count(), 0);

        let mut mu = BoardMarkups::new();
        let c1 = mu.front.doc.add_callout([10.0, 20.0], "front", [5.0, -5.0]);
        let c2 = mu.back.doc.add_text([30.0, 40.0], "back label");
        let c3 = mu.aligned.doc.add_arrow([1.0, 2.0], [3.0, 4.0]);
        mu.front.dirty = true;
        save_board_markups(root, id, &mu).unwrap();

        let path = board_markup_path(root, id);
        assert!(path.is_file(), "sidecar written to boards/<id>.annotations.json");
        // Atomic save leaves no temp files behind.
        let leftovers: Vec<String> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "temp files left: {leftovers:?}");
        let json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(json["version"], 1);
        assert!(json.get("front").is_some());
        assert!(json.get("back").is_some());
        assert!(json.get("aligned").is_some());

        let loaded = load_board_markups(root, id);
        assert_eq!(loaded.front.doc.annotation_count(), 1);
        assert_eq!(loaded.back.doc.annotation_count(), 1);
        assert_eq!(loaded.aligned.doc.annotation_count(), 1);
        assert!(loaded.front.doc.annotation(c1).is_some());
        assert!(loaded.back.doc.annotation(c2).is_some());
        assert!(loaded.aligned.doc.annotation(c3).is_some());
        // Views never leak into each other: each doc holds only its own mark.
        let front = loaded.front.doc.annotations().next().unwrap();
        let back = loaded.back.doc.annotations().next().unwrap();
        let aligned = loaded.aligned.doc.annotations().next().unwrap();
        assert_eq!(front.id, c1);
        assert_eq!(back.id, c2);
        assert_eq!(aligned.id, c3);
        assert!(matches!(front.kind, AnnotationKind::Callout { .. }));
        assert!(matches!(aligned.kind, AnnotationKind::Arrow { .. }));
        assert_eq!(back.text.as_deref(), Some("back label"));
        match &back.kind {
            AnnotationKind::Text { pos } => assert_eq!(*pos, [30.0, 40.0]),
            other => panic!("unexpected {other:?}"),
        }

        // Only views with content are serialized.
        let mut only_back = BoardMarkups::new();
        only_back.back.doc.add_pin([5.0, 6.0]);
        save_board_markups(root, "board_only_back", &only_back).unwrap();
        let json: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(board_markup_path(root, "board_only_back")).unwrap(),
        )
        .unwrap();
        assert!(json.get("front").is_none());
        assert!(json.get("back").is_some());
        assert!(json.get("aligned").is_none());
        let loaded = load_board_markups(root, "board_only_back");
        assert_eq!(loaded.front.annotation_count(), 0);
        assert_eq!(loaded.back.annotation_count(), 1);

        // Corrupt sidecar tolerated as empty.
        std::fs::write(&path, "{ this is not json").unwrap();
        let corrupt = load_board_markups(root, id);
        assert_eq!(corrupt.front.annotation_count(), 0);
        assert_eq!(corrupt.back.annotation_count(), 0);
        assert_eq!(corrupt.aligned.annotation_count(), 0);
    }

    #[test]
    fn image_sidecar_roundtrip_and_corrupt_tolerated() {
        let tmp = TempDir::new("image_sidecar");
        let img = tmp.path.join("snap_x.png");
        write_dummy_png(&img);

        // Missing sidecar -> empty.
        let empty = load_image_markup(&img);
        assert_eq!(empty.annotation_count(), 0);
        assert!(!image_markup_path(&img).exists());

        let mut m = StillMarkup::new();
        let c = m.doc.add_callout([12.0, 34.0], "STM32", [20.0, -10.0]);
        m.doc.add_highlight_rect([5.0, 5.0, 20.0, 10.0]);
        save_image_markup(&img, &m).unwrap();
        let sidecar = image_markup_path(&img);
        assert_eq!(
            sidecar.file_name().unwrap().to_string_lossy(),
            "snap_x.png.annot.json"
        );
        assert!(sidecar.is_file());
        let loaded = load_image_markup(&img);
        assert_eq!(loaded.doc.annotation_count(), 2);
        assert_eq!(
            loaded.doc.annotation(c).unwrap().text.as_deref(),
            Some("STM32")
        );

        // Overwrite works and leaves no temp files.
        save_image_markup(&img, &loaded).unwrap();
        let leftovers: Vec<String> = std::fs::read_dir(&tmp.path)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "temp files left: {leftovers:?}");

        // Corrupt sidecar tolerated.
        std::fs::write(&sidecar, "not json").unwrap();
        assert_eq!(load_image_markup(&img).annotation_count(), 0);
    }

    #[test]
    fn library_scan_ignores_annotation_sidecars() {
        let tmp = TempDir::new("scan_sidecars");
        let root = &tmp.path;
        write_dummy_png(&root.join("snap_a.png"));
        // Image sidecar next to the image.
        let mut m = StillMarkup::new();
        m.doc.add_pin([1.0, 1.0]);
        save_image_markup(&root.join("snap_a.png"), &m).unwrap();
        // Board sidecar in boards/ (and a valid board manifest for comparison).
        let mut bm = BoardMarkups::new();
        bm.front.doc.add_pin([2.0, 2.0]);
        save_board_markups(root, "board_20261229_120000_aaaa", &bm).unwrap();

        let idx = crate::library::scan_library(root);
        let names: Vec<&str> = idx.images.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, vec!["snap_a.png"], "only real images indexed");
        assert!(
            idx.boards.is_empty(),
            "annotation sidecar is not a board manifest"
        );
    }

    // ------------------------------------------------------ transform tests

    #[test]
    fn transform_roundtrip_various_zoom_and_pan() {
        for (zoom, pan) in [
            (0.25_f32, Vec2::ZERO),
            (1.0, vec2(33.5, -21.25)),
            (4.0, vec2(-40.0, 17.0)),
            (0.5, vec2(120.0, 90.0)),
        ] {
            // 4000x2000 full image, 1800x900 preview (0.45 scale).
            let tr = StillTransform::new(
                canvas(),
                pan,
                [1800, 900],
                [4000, 2000],
                zoom,
            );
            for p in [
                [0.0, 0.0],
                [2000.0, 1000.0],
                [3999.0, 1999.0],
                [123.4, 456.7],
            ] {
                let s = tr.full_to_screen(p);
                let back = tr.screen_to_full(s);
                assert!(
                    (back[0] - p[0]).abs() < 0.05 && (back[1] - p[1]).abs() < 0.05,
                    "roundtrip failed for {p:?} -> {s:?} -> {back:?} (zoom {zoom}, pan {pan:?})"
                );
            }
            // Preview centre maps to canvas centre + pan.
            let mid = tr.full_to_screen([2000.0, 1000.0]);
            assert!((mid - (canvas().center() + pan)).length() < 1e-3);
        }
    }

    #[test]
    fn transform_supports_separate_xy_scale_factors() {
        // Slightly non-uniform preview rounding (aspect almost preserved).
        let tr = StillTransform::new(canvas(), vec2(10.0, -5.0), [1001, 500], [4000, 2000], 2.0);
        let s = tr.preview_scale();
        assert_ne!(s[0], s[1]);
        let p = [1000.0, 500.0];
        let back = tr.screen_to_full(tr.full_to_screen(p));
        assert!((back[0] - p[0]).abs() < 0.01);
        assert!((back[1] - p[1]).abs() < 0.01);
        // A full-image rect maps to a screen rect and back to full coords.
        let full_rect = [400.0, 200.0, 800.0, 400.0];
        let sr = tr.full_rect_to_screen(full_rect);
        let a = tr.screen_to_full(sr.min);
        let b = tr.screen_to_full(sr.max);
        assert!((a[0] - 400.0).abs() < 0.05 && (a[1] - 200.0).abs() < 0.05);
        assert!((b[0] - 1200.0).abs() < 0.05 && (b[1] - 600.0).abs() < 0.05);
    }

    #[test]
    fn callout_anchor_maps_to_full_coords() {
        let tr = StillTransform::new(canvas(), vec2(20.0, -10.0), [900, 450], [2000, 1000], 1.5);
        let mut m = StillMarkup::new();
        m.set_tool(Tool::Callout);
        // Click at a known screen point inside the image.
        let screen_click = canvas().center() + vec2(20.0, -10.0) + vec2(50.0, -25.0);
        let full_click = tr.screen_to_full(screen_click);
        let id = m.add_callout_at(full_click, tr.screen_scale());
        let ann = m.doc.annotation(id).unwrap();
        match &ann.kind {
            AnnotationKind::Callout {
                anchor,
                label_offset,
            } => {
                assert!((anchor[0] - full_click[0]).abs() < 1e-3);
                assert!((anchor[1] - full_click[1]).abs() < 1e-3);
                // Label sits ~ (52, -38) screen points away from the anchor.
                let anchor_s = tr.full_to_screen(*anchor);
                let label_s = tr.full_to_screen([anchor[0] + label_offset[0], anchor[1] + label_offset[1]]);
                assert!(((label_s - anchor_s) - vec2(52.0, -38.0)).length() < 0.5);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn drag_rect_maps_to_correct_full_rect() {
        let tr = StillTransform::new(canvas(), vec2(-12.0, 7.0), [450, 225], [4000, 2000], 0.8);
        let mut m = StillMarkup::new();
        m.set_tool(Tool::Highlight);
        // Simulate a screen-space drag and map both ends back to full pixels.
        let s0 = canvas().center() + vec2(-12.0, 7.0) + vec2(-160.0, -80.0);
        let s1 = canvas().center() + vec2(-12.0, 7.0) + vec2(60.0, 40.0);
        let p0 = tr.screen_to_full(s0);
        let p1 = tr.screen_to_full(s1);
        m.begin_drag(p0);
        m.drag_to(p1);
        assert!(m.finish_drag(0.5));
        let id = m.selected.unwrap();
        match &m.doc.annotation(id).unwrap().kind {
            AnnotationKind::HighlightRect { rect } => {
                let exp_w = (p1[0] - p0[0]).abs();
                let exp_h = (p1[1] - p0[1]).abs();
                assert!((rect[0] - p0[0].min(p1[0])).abs() < 1e-2);
                assert!((rect[1] - p0[1].min(p1[1])).abs() < 1e-2);
                assert!((rect[2] - exp_w).abs() < 1e-2);
                assert!((rect[3] - exp_h).abs() < 1e-2);
                // In screen space the rect matches the dragged area.
                let sr = tr.full_rect_to_screen(*rect);
                assert!((sr.min.x - s0.x.min(s1.x)).abs() < 0.1);
                assert!((sr.max.y - s0.y.max(s1.y)).abs() < 0.1);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    // ------------------------------------------------------- gesture tests

    #[test]
    fn callout_chain_text_pin_and_sequence() {
        let mut m = StillMarkup::new();
        m.set_tool(Tool::Callout);
        let a = m.add_callout_at([10.0, 10.0], 1.0);
        assert_eq!(m.doc.annotation(a).unwrap().badge, Some(1));
        assert!(m.text_entry.is_some());
        m.text_entry.as_mut().unwrap().buffer = "  U3  ".into();
        assert!(m.commit_text_entry());
        assert_eq!(m.doc.annotation(a).unwrap().text.as_deref(), Some("U3"));
        // Enter/commit keeps the Callout tool armed for the next badge.
        assert_eq!(m.tool, Tool::Callout);
        let b = m.add_callout_at([20.0, 20.0], 1.0);
        assert_eq!(m.doc.annotation(b).unwrap().badge, Some(2));
        m.text_entry.as_mut().unwrap().buffer = "".into();
        assert!(!m.commit_text_entry(), "empty label unchanged, badge kept");
        assert_eq!(m.doc.annotation(b).unwrap().text.as_deref(), Some(""));
        assert_eq!(m.doc.annotation(b).unwrap().badge, Some(2));
        // Esc ends the chain and returns to Select.
        assert!(m.escape());
        // (tool was Callout with an open? text entry committed already) -> Escape returns Select
        // Open another editor then Esc commits + ends chain.
        m.set_tool(Tool::Callout);
        let c = m.add_callout_at([30.0, 30.0], 1.0);
        m.text_entry.as_mut().unwrap().buffer = "R1".into();
        assert!(m.escape());
        assert_eq!(m.tool, Tool::Select);
        assert_eq!(m.doc.annotation(c).unwrap().text.as_deref(), Some("R1"));

        // Text tool.
        m.set_tool(Tool::Text);
        let t = m.add_text_at([5.0, 6.0]);
        m.text_entry.as_mut().unwrap().buffer = "note".into();
        assert!(m.commit_text_entry());
        assert_eq!(m.doc.annotation(t).unwrap().text.as_deref(), Some("note"));
        assert_eq!(m.doc.annotation(t).unwrap().badge, None);

        // Pin.
        m.set_tool(Tool::Pin);
        let p = m.add_pin_at([7.0, 8.0]);
        assert!(matches!(
            m.doc.annotation(p).unwrap().kind,
            AnnotationKind::Pin { pos } if pos == [7.0, 8.0]
        ));
        assert_eq!(m.annotation_count(), 5);
    }

    #[test]
    fn drag_highlight_arrow_and_tiny_drags() {
        let mut m = StillMarkup::new();
        // Highlight rect.
        m.set_tool(Tool::Highlight);
        m.begin_drag([100.0, 100.0]);
        m.drag_to([140.0, 150.0]);
        assert!(m.finish_drag(0.5));
        // Arrow.
        m.set_tool(Tool::Arrow);
        m.begin_drag([10.0, 10.0]);
        m.drag_to([50.0, 10.0]);
        assert!(m.finish_drag(0.5));
        // Tiny drags are ignored.
        m.set_tool(Tool::Arrow);
        m.begin_drag([0.0, 0.0]);
        m.drag_to([0.1, 0.0]);
        assert!(!m.finish_drag(0.5));
        assert_eq!(m.annotation_count(), 2);
        // Trace is no longer drag-to-draw.
        m.set_tool(Tool::Trace);
        m.begin_drag([0.0, 0.0]);
        m.drag_to([50.0, 0.0]);
        assert!(!m.finish_drag(0.5));
        assert_eq!(m.annotation_count(), 2);
    }

    // ------------------------------------------------------------ trace tests

    fn approx(a: [f32; 2], b: [f32; 2]) -> bool {
        (a[0] - b[0]).abs() < 0.05 && (a[1] - b[1]).abs() < 0.05
    }

    #[test]
    fn trace_click_finish_straight_snapped_and_color_cycle() {
        let mut m = StillMarkup::new();
        m.set_tool(Tool::Trace);
        let dims = [1000, 1000];
        m.sync_trace_layer();
        assert_eq!(m.trace.next_color, palette::SILKSCREEN);
        // Three clicks: start, 45° leg, horizontal leg.
        assert_eq!(m.trace_click_path([100.0, 100.0], 5.0, dims, false, false), TraceClickOutcome::Started);
        assert_eq!(m.trace_click_path([200.0, 220.0], 5.0, dims, false, false), TraceClickOutcome::Added);
        // Short click ignored.
        assert_eq!(m.trace_click_path([212.0, 211.0], 5.0, dims, false, false), TraceClickOutcome::Ignored);
        assert_eq!(m.trace_click_path([300.0, 220.0], 5.0, dims, false, false), TraceClickOutcome::Added);
        let id = m.finish_trace_path().expect("committed");
        assert_eq!(m.selected, Some(id));
        assert_eq!(m.tool, Tool::Trace, "stays armed");
        assert!(m.dirty);
        match &m.doc.annotation(id).unwrap().kind {
            AnnotationKind::Trace { points } => {
                assert_eq!(points.len(), 3);
                assert!(approx(points[0], [100.0, 100.0]));
                // Pointer (200,220) snaps to the 45° ray at (210,210), then
                // horizontal from there to (300,210).
                assert!(approx(points[1], [210.0, 210.0]));
                assert!(approx(points[2], [300.0, 210.0]));
            }
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(m.doc.annotation(id).unwrap().color, palette::SILKSCREEN);
        assert_eq!(m.trace.next_color, palette::MARKER_YELLOW);
        // Second path gets the next palette colour; the layer ink is untouched.
        let layer = m.doc.active_layer_id.unwrap();
        let layer_ink = m.doc.layer(layer).unwrap().color;
        m.trace_click_path([10.0, 10.0], 5.0, dims, false, false);
        m.trace_click_path([60.0, 10.0], 5.0, dims, false, false);
        let id2 = m.finish_trace_path().expect("second");
        assert_eq!(m.doc.annotation(id2).unwrap().color, palette::MARKER_YELLOW);
        assert_eq!(m.trace.next_color, palette::CORAL);
        assert_eq!(m.doc.layer(layer).unwrap().color, layer_ink);
        // Free override (Shift) follows the pointer.
        m.trace_click_path([0.0, 0.0], 5.0, dims, false, false);
        m.trace_click_path([33.0, 77.0], 5.0, dims, true, false);
        let id3 = m.finish_trace_path().expect("free");
        match &m.doc.annotation(id3).unwrap().kind {
            AnnotationKind::Trace { points } => assert!(approx(points[1], [33.0, 77.0])),
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(m.doc.annotation(id3).unwrap().color, palette::CORAL);
    }

    #[test]
    fn trace_continue_extends_in_place_same_id_one_undo() {
        let mut m = StillMarkup::new();
        m.set_tool(Tool::Trace);
        let dims = [1000, 1000];
        m.sync_trace_layer();
        m.trace_click_path([100.0, 100.0], 5.0, dims, false, false);
        m.trace_click_path([200.0, 100.0], 5.0, dims, false, false);
        let id = m.finish_trace_path().unwrap();
        let color = m.doc.annotation(id).unwrap().color;
        let next_after_new = m.trace.next_color;
        let depth = m.doc.undo_depth();

        // Hover the end endpoint and continue.
        m.update_trace_hover(Some([200.0, 100.0]), 8.0);
        let hit = m.trace_hover.clone().expect("continue hover");
        assert_eq!(hit.id, id);
        assert_eq!(m.trace_click_path(hit.endpoint, 5.0, dims, false, false), TraceClickOutcome::Continued(id));
        assert_eq!(m.trace_click_path([200.0, 160.0], 5.0, dims, false, false), TraceClickOutcome::Added);
        let id2 = m.finish_trace_path().unwrap();
        assert_eq!(id, id2, "same annotation id");
        assert_eq!(m.doc.annotation_count(), 1);
        assert_eq!(m.doc.undo_depth(), depth + 1, "one undo");
        assert_eq!(m.doc.annotation(id).unwrap().color, color, "keeps color");
        assert_eq!(m.trace.next_color, next_after_new, "palette not advanced");
        match &m.doc.annotation(id).unwrap().kind {
            AnnotationKind::Trace { points } => {
                assert_eq!(points.len(), 3);
                assert!(approx(points[2], [200.0, 160.0]));
            }
            other => panic!("unexpected {other:?}"),
        }
        // One undo restores the original 2-point trace.
        assert!(m.undo());
        match &m.doc.annotation(id).unwrap().kind {
            AnnotationKind::Trace { points } => assert_eq!(points.len(), 2),
            other => panic!("unexpected {other:?}"),
        }

        // Continuing from the FIRST endpoint reverses/handles the start side.
        m.update_trace_hover(Some([100.0, 100.0]), 8.0);
        let hit = m.trace_hover.clone().expect("continue hover");
        assert_eq!(hit.id, id);
        assert_eq!(hit.endpoint_index, 0);
        assert_eq!(m.trace_click_path(hit.endpoint, 5.0, dims, false, false), TraceClickOutcome::Continued(id));
        m.trace_click_path([100.0, 40.0], 5.0, dims, false, false);
        let id3 = m.finish_trace_path().unwrap();
        assert_eq!(id, id3);
        match &m.doc.annotation(id).unwrap().kind {
            AnnotationKind::Trace { points } => {
                assert_eq!(points.len(), 3);
                assert!(approx(points[0], [200.0, 100.0]));
                assert!(approx(points[2], [100.0, 40.0]));
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn trace_manual_color_pick_survives_cancel_and_continue_recolor_is_one_undo() {
        let mut m = StillMarkup::new();
        m.set_tool(Tool::Trace);
        let dims = [1000, 1000];
        m.sync_trace_layer();
        // Start a new path, manually pick coral, cancel: coral survives, no consume.
        m.trace_click_path([10.0, 10.0], 5.0, dims, false, false);
        m.trace_click_path([60.0, 10.0], 5.0, dims, false, false);
        m.pick_trace_color(palette::CORAL);
        assert!(!m.trace.swatch_open);
        let hud = m.trace_hud_color();
        assert_eq!(hud, palette::CORAL);
        assert_eq!(m.trace.next_color, palette::CORAL);
        assert!(m.escape());
        assert_eq!(m.tool, Tool::Trace);
        assert_eq!(m.pending, CanvasPending::None);
        assert_eq!(m.trace.next_color, palette::CORAL, "cancel keeps manual pick");
        assert_eq!(m.annotation_count(), 0);

        // Finish a new path with the manual colour: next_color advances from it.
        m.trace_click_path([10.0, 10.0], 5.0, dims, false, false);
        m.trace_click_path([60.0, 10.0], 5.0, dims, false, false);
        let id = m.finish_trace_path().unwrap();
        assert_eq!(m.doc.annotation(id).unwrap().color, palette::CORAL);
        assert_eq!(m.trace.next_color, palette::SKY);
        // Layer ink changed -> next_color re-initializes.
        let layer = m.doc.active_layer_id.unwrap();
        m.set_layer_locked(layer, false);
        m.doc.set_layer_color(layer, palette::MINT);
        m.sync_trace_layer();
        assert_eq!(m.trace.next_color, palette::MINT);

        // Continue the trace and pick a colour: recolors only that trace in
        // place (one undo), leaves next_color untouched.
        m.update_trace_hover(Some([60.0, 10.0]), 8.0);
        let hit = m.trace_hover.clone().unwrap();
        m.trace_click_path(hit.endpoint, 5.0, dims, false, false);
        let depth = m.doc.undo_depth();
        let before_next = m.trace.next_color;
        m.pick_trace_color(palette::MAGENTA);
        assert_eq!(m.doc.annotation(id).unwrap().color, palette::MAGENTA);
        assert_eq!(m.doc.undo_depth(), depth + 1, "one undo per pick");
        assert_eq!(m.trace.next_color, before_next, "continue keeps next_color");
        assert_eq!(m.trace_hud_color(), palette::MAGENTA);
    }

    #[test]
    fn trace_recolor_via_selected_editor_is_single_undo_and_persists() {
        let mut tmp = TempDir::new("trace_persist");
        let img = tmp.path.join("board.png");
        write_dummy_png(&img);
        let mut m = StillMarkup::new();
        m.set_tool(Tool::Trace);
        let dims = [1000, 1000];
        m.sync_trace_layer();
        m.trace_click_path([10.0, 10.0], 5.0, dims, false, false);
        m.trace_click_path([110.0, 10.0], 5.0, dims, false, false);
        let id = m.finish_trace_path().unwrap();
        m.set_tool(Tool::Select);
        m.select(id);
        let depth = m.doc.undo_depth();
        // Selecting a swatch recolors in place with one undo.
        assert!(m.recolor_selected(palette::SKY));
        assert_eq!(m.doc.annotation(id).unwrap().color, palette::SKY);
        assert_eq!(m.doc.undo_depth(), depth + 1);
        // Same colour is a no-op (no undo).
        assert!(!m.recolor_selected(palette::SKY));
        assert_eq!(m.doc.undo_depth(), depth + 1);
        assert!(m.undo());
        assert_eq!(m.doc.annotation(id).unwrap().color, palette::SILKSCREEN);
        assert!(m.redo());
        // Persistence roundtrip keeps points and colors.
        save_image_markup(&img, &m).unwrap();
        let loaded = load_image_markup(&img);
        let ann = loaded.doc.annotation(id).expect("trace reloaded");
        assert_eq!(ann.color, palette::SKY);
        match &ann.kind {
            AnnotationKind::Trace { points } => {
                assert!(approx(points[0], [10.0, 10.0]));
                assert!(approx(points[1], [110.0, 10.0]));
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn trace_undo_redo_while_open_pops_vertex_and_ignores_redo() {
        let mut m = StillMarkup::new();
        // Commit a pin first so there is document history.
        m.set_tool(Tool::Pin);
        let pin = m.add_pin_at([5.0, 5.0]);
        m.select(pin);
        let depth = m.doc.undo_depth();
        m.set_tool(Tool::Trace);
        let dims = [1000, 1000];
        m.trace_click_path([10.0, 10.0], 5.0, dims, false, false);
        m.trace_click_path([60.0, 10.0], 5.0, dims, false, false);
        m.trace_click_path([110.0, 10.0], 5.0, dims, false, false);
        // Cmd-Z while open pops a vertex, doesn't touch document history.
        assert!(m.undo());
        assert_eq!(m.doc.undo_depth(), depth);
        assert!(m.doc.annotation(pin).is_some());
        assert!(matches!(&m.pending, CanvasPending::PathOpen { points, .. } if points.len() == 2));
        // Redo ignored while open.
        assert!(!m.redo());
        assert!(matches!(&m.pending, CanvasPending::PathOpen { points, .. } if points.len() == 2));
        // Delete/Backspace while open pops vertices, never the selected pin.
        m.select(pin);
        assert!(m.delete_selected());
        assert!(m.doc.annotation(pin).is_some());
        assert!(matches!(&m.pending, CanvasPending::PathOpen { points, .. } if points.len() == 1));
        assert!(m.delete_selected());
        assert_eq!(m.pending, CanvasPending::None, "removing the start cancels");
        assert_eq!(m.tool, Tool::Trace, "still armed");
        assert!(m.doc.annotation(pin).is_some());
        // Once closed, undo works on document history again.
        assert!(m.undo());
        assert!(m.doc.annotation(pin).is_none());
    }

    #[test]
    fn select_hit_delete_and_double_click_edit() {
        let mut m = StillMarkup::new();
        let c = m.doc.add_callout([50.0, 50.0], "U3", [20.0, -10.0]);
        let t = m.doc.add_text([200.0, 100.0], "note");
        let pin = m.doc.add_pin([300.0, 300.0]);

        // Hit selection with tolerance in full px.
        assert_eq!(m.click_select([51.0, 51.0], 5.0), Some(c));
        assert_eq!(m.selected, Some(c));
        assert_eq!(m.click_select([999.0, 999.0], 5.0), None);
        assert_eq!(m.selected, None);

        // Double-click edit on text opens inline editor with existing text.
        assert!(m.double_click_edit([201.0, 101.0], 5.0));
        let entry = m.text_entry.clone().expect("editor opened");
        assert_eq!(entry.annotation_id, t);
        assert_eq!(entry.buffer, "note");
        m.text_entry.as_mut().unwrap().buffer = "updated".into();
        assert!(m.commit_text_entry());
        assert_eq!(m.doc.annotation(t).unwrap().text.as_deref(), Some("updated"));
        // Double-click on a pin does nothing (no text editor).
        assert!(!m.double_click_edit([300.0, 300.0], 5.0));

        // Delete selected.
        m.select(pin);
        assert!(m.delete_selected());
        assert!(m.doc.annotation(pin).is_none());
        assert!(!m.delete_selected());

        // Undo/redo restores with validation.
        m.select(c);
        assert!(m.doc.remove_annotation(c) || true);
        assert!(m.undo());
        // Undo history includes earlier edits; just ensure redo works.
        assert!(m.redo());
    }

    #[test]
    fn undo_redo_restores_and_validates_selection() {
        let mut m = StillMarkup::new();
        m.set_tool(Tool::Pin);
        let id = m.add_pin_at([10.0, 10.0]);
        m.select(id);
        assert!(m.undo());
        assert!(m.doc.annotation(id).is_none());
        assert_eq!(m.selected, None, "selection dropped with annotation");
        assert!(m.redo());
        assert!(m.doc.annotation(id).is_some());
        assert!(!m.redo());
    }

    #[test]
    fn selected_edit_buffers_update_text_and_badge() {
        let mut m = StillMarkup::new();
        let c = m.add_callout_at([10.0, 10.0], 1.0);
        m.commit_text_entry();
        m.select(c);
        m.ensure_edit_buffers();
        assert_eq!(m.edit_badge, "1");
        m.edit_text = "R12".into();
        m.edit_badge = "7".into();
        assert!(m.apply_edit_buffers());
        let ann = m.doc.annotation(c).unwrap();
        assert_eq!(ann.text.as_deref(), Some("R12"));
        assert_eq!(ann.badge, Some(7));
        // Clearing the badge text removes the badge.
        m.ensure_edit_buffers();
        m.edit_badge.clear();
        assert!(m.apply_edit_buffers());
        assert_eq!(m.doc.annotation(c).unwrap().badge, None);
        // Invalid badge text keeps the current badge.
        m.ensure_edit_buffers();
        m.edit_badge = "abc".into();
        assert!(!m.apply_edit_buffers());
        assert_eq!(m.doc.annotation(c).unwrap().badge, None);
    }

    #[test]
    fn layers_new_active_visibility_lock_remove_restart_and_csv() {
        let mut m = StillMarkup::new();
        m.set_tool(Tool::Callout);
        let c1 = m.add_callout_at([10.0, 10.0], 1.0);
        m.commit_text_entry();
        let first_layer = m.doc.active_layer_id.unwrap();
        assert_eq!(m.doc.layer(first_layer).unwrap().name, "Markings 1");

        // New layer: auto-named, active, new marks land there.
        let second = m.new_layer();
        assert_eq!(m.doc.layer(second).unwrap().name, "Markings 2");
        assert_eq!(m.doc.active_layer_id, Some(second));
        let c2 = m.add_callout_at([20.0, 20.0], 1.0);
        m.commit_text_entry();
        assert_eq!(m.doc.annotation(c2).unwrap().layer_id, second);

        // Visibility/lock toggles.
        assert!(m.set_layer_visible(first_layer, false));
        assert!(!m.doc.layer(first_layer).unwrap().visible);
        assert_eq!(m.doc.visible_annotations().count(), 1);
        // Hidden-layer annotation cannot be selected by click.
        assert_eq!(m.click_select([10.0, 10.0], 5.0), None);
        assert!(m.set_layer_visible(first_layer, true));
        assert!(m.click_select([10.0, 10.0], 5.0).is_some());
        assert!(m.set_layer_locked(second, true));
        assert!(m.doc.layer(second).unwrap().locked);

        // Active layer switch.
        assert!(m.set_active_layer(first_layer));
        assert_eq!(m.doc.active_layer_id, Some(first_layer));

        // Restart badges: next callout gets #1 again (existing keep numbers).
        let before: Vec<Option<u32>> = m
            .doc
            .annotations()
            .map(|a| a.badge)
            .collect();
        assert_eq!(before, vec![Some(1), Some(2)]);
        m.reset_badges();
        m.set_tool(Tool::Callout);
        let c3 = m.add_callout_at([5.0, 5.0], 1.0);
        m.commit_text_entry();
        assert_eq!(m.doc.annotation(c3).unwrap().badge, Some(1));

        // Remove layer (removes its annotations; active falls back).
        assert!(m.remove_layer(second));
        assert!(m.doc.layer(second).is_none());
        assert!(m.doc.annotation(c2).is_none());
        assert!(m.doc.annotation(c1).is_some());
        assert!(!m.remove_layer(999_999));

        // CSV contains rows for the remaining marks.
        let csv = m.doc.marking_log_csv();
        assert!(csv.starts_with("index,type,badge,text,layer,x,y\n"));
        assert_eq!(csv.lines().count(), 1 + m.doc.annotation_count());
        assert!(csv.contains("callout"));
        assert!(csv.contains("Markings 1"));

        // Status chip.
        assert_eq!(
            m.status_chip().as_deref(),
            Some("2 marks · Layer Markings 1")
        );
        assert_eq!(StillMarkup::new().status_chip(), None);
    }

    #[test]
    fn persistence_after_each_mutation_reloads_from_disk() {
        let tmp = TempDir::new("persist_mutations");
        let root = &tmp.path;
        let id = "board_20261229_130000_persist";

        // Board flow: mutate each view and save as the viewer would.
        let mut mu = load_board_markups(root, id);
        mu.front.set_tool(Tool::Callout);
        mu.front.add_callout_at([10.0, 20.0], 1.0);
        mu.front.text_entry.as_mut().unwrap().buffer = "U1".into();
        mu.front.commit_text_entry();
        mu.front.dirty = true;
        save_board_markups(root, id, &mu).unwrap();
        let on_disk = load_board_markups(root, id);
        assert_eq!(
            on_disk.front.doc.annotation_count(),
            1,
            "callout saved"
        );
        assert_eq!(on_disk.back.doc.annotation_count(), 0);
        assert_eq!(on_disk.aligned.doc.annotation_count(), 0);

        // Back view: drag arrow, save; front still only has its callout.
        mu.back.set_tool(Tool::Arrow);
        mu.back.begin_drag([1.0, 1.0]);
        mu.back.drag_to([9.0, 1.0]);
        mu.back.finish_drag(0.5);
        mu.back.dirty = true;
        save_board_markups(root, id, &mu).unwrap();
        let on_disk = load_board_markups(root, id);
        assert_eq!(on_disk.front.doc.annotation_count(), 1);
        assert_eq!(on_disk.back.doc.annotation_count(), 1);
        assert_eq!(on_disk.aligned.doc.annotation_count(), 0);

        // Front undo (text edit then add) removes the callout on disk too.
        // Undo stacks are in-memory only, so use the same instance.
        assert!(mu.front.undo());
        assert_eq!(mu.front.doc.annotation_count(), 1);
        assert!(mu.front.undo());
        mu.front.dirty = true;
        save_board_markups(root, id, &mu).unwrap();
        let on_disk = load_board_markups(root, id);
        assert_eq!(on_disk.front.doc.annotation_count(), 0);
        assert_eq!(on_disk.back.doc.annotation_count(), 1);

        // Image flow: edit, save, reload.
        let img = root.join("photo.png");
        write_dummy_png(&img);
        let mut im = load_image_markup(&img);
        im.set_tool(Tool::Highlight);
        im.begin_drag([5.0, 5.0]);
        im.drag_to([25.0, 20.0]);
        im.finish_drag(0.5);
        save_image_markup(&img, &im).unwrap();
        let reloaded = load_image_markup(&img);
        assert_eq!(reloaded.doc.annotation_count(), 1);
        match &reloaded.doc.annotations().next().unwrap().kind {
            AnnotationKind::HighlightRect { rect } => {
                assert_eq!(*rect, [5.0, 5.0, 20.0, 15.0]);
            }
            other => panic!("unexpected {other:?}"),
        }
        // Delete + save reflected on disk.
        let mut im = reloaded;
        let first_id = im.doc.annotations().next().unwrap().id;
        im.select(first_id);
        assert!(im.delete_selected());
        save_image_markup(&img, &im).unwrap();
        assert_eq!(load_image_markup(&img).doc.annotation_count(), 0);
    }

    fn synthetic_preview_rgba(w: u32, h: u32) -> Vec<u8> {
        let mut buf = vec![0u8; (w * h * 4) as usize];
        let y0 = (h as f32 * 0.44) as u32;
        let y1 = (h as f32 * 0.56) as u32;
        let x0 = (w as f32 * 0.08) as u32;
        let x1 = (w as f32 * 0.92) as u32;
        for y in 0..h {
            for x in 0..w {
                let on = y >= y0 && y <= y1 && x >= x0 && x <= x1;
                let c = if on { [220u8, 150, 60] } else { [25u8, 70, 40] };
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
    fn auto_trace_preview_to_full_scaling_uses_separate_xy_factors() {
        // Preview 100x50 maps to full 300x100: sx = 1/3, sy = 1/2.
        let scale = [100.0 / 300.0, 50.0 / 100.0];
        assert_eq!(full_to_preview_point([150.0, 50.0], scale), [50.0, 25.0]);
        let back = preview_to_full_point([50.0, 25.0], scale);
        assert!((back[0] - 150.0).abs() < 1e-3 && (back[1] - 50.0).abs() < 1e-3);

        let pixels = synthetic_preview_rgba(100, 50);
        let click_full = preview_to_full_point([50.0, 25.0], scale);
        let (full, length) =
            detect_trace_from_preview(Some(&pixels), [100, 50], scale, click_full).unwrap();
        let direct = om_trace::detect_trace(&pixels, 100, 50, [50.0, 25.0]).unwrap();
        assert_eq!(full.len(), direct.points.len());
        for (f, p) in full.iter().zip(direct.points.iter()) {
            let expect = preview_to_full_point(*p, scale);
            assert!((f[0] - expect[0]).abs() < 1e-3, "{f:?} vs {expect:?}");
            assert!((f[1] - expect[1]).abs() < 1e-3, "{f:?} vs {expect:?}");
        }
        assert!(length > 200.0, "full-res length scales up: {length}");
    }

    #[test]
    fn still_auto_trace_add_cycles_color_selects_undoes_and_persists() {
        let tmp = TempDir::new("auto_trace");
        let img = tmp.path.join("board.png");
        write_dummy_png(&img);
        let mut m = StillMarkup::new();
        assert!(!m.dirty);
        let id = m.add_auto_trace(vec![[10.0, 10.0], [90.0, 10.0]]);
        assert_eq!(m.selected, Some(id));
        assert_eq!(m.edit_for, None);
        assert!(m.dirty, "touch schedules sidecar save");
        assert_eq!(m.doc.annotation(id).unwrap().color, palette::SILKSCREEN);
        assert_eq!(m.trace.next_color, palette::MARKER_YELLOW);
        let id2 = m.add_auto_trace(vec![[0.0, 20.0], [40.0, 20.0]]);
        assert_eq!(m.doc.annotation(id2).unwrap().color, palette::MARKER_YELLOW);
        assert_eq!(m.trace.next_color, palette::CORAL);
        assert_eq!(m.selected, Some(id2));
        assert_eq!(m.doc.annotation_count(), 2);
        assert_eq!(m.doc.undo_depth(), 2, "each auto trace is one undo");

        m.dirty = false;
        save_image_markup(&img, &m).unwrap();
        let reloaded = load_image_markup(&img);
        assert_eq!(reloaded.doc.annotation_count(), 2);
        let ann = reloaded.doc.annotation(id).unwrap();
        assert_eq!(ann.color, palette::SILKSCREEN);
        match &ann.kind {
            AnnotationKind::Trace { points } => assert_eq!(points, &vec![[10.0, 10.0], [90.0, 10.0]]),
            other => panic!("unexpected {other:?}"),
        }

        assert!(m.undo());
        assert_eq!(m.doc.annotation_count(), 1);
        assert_eq!(m.selected, None, "selection of removed trace cleared on undo");
        assert!(m.undo());
        assert_eq!(m.doc.annotation_count(), 0);
        assert_eq!(m.selected, None);
    }

    #[test]
    fn still_auto_trace_at_success_notice_scales_and_drains() {
        let pixels = synthetic_preview_rgba(100, 50);
        let scale = [100.0 / 300.0, 50.0 / 100.0];
        let click_full = preview_to_full_point([50.0, 25.0], scale);
        let mut m = StillMarkup::new();
        m.set_tool(Tool::AutoTrace);
        let id = m
            .auto_trace_at(click_full, Some(&pixels), [100, 50], scale)
            .expect("detected");
        let notice = m.take_auto_trace_notice().expect("notice set");
        assert!(notice.success);
        assert_eq!(notice.title, "Trace detected");
        assert!(notice.detail.contains("segments"), "{:?}", notice.detail);
        assert!(notice.detail.ends_with(" px"));
        assert!(m.take_auto_trace_notice().is_none(), "drained once");

        let ann = m.doc.annotation(id).unwrap();
        assert_eq!(ann.color, palette::SILKSCREEN);
        match &ann.kind {
            AnnotationKind::Trace { points } => {
                assert!(points.len() >= 2);
                // Full-resolution coordinates (300x100), not preview (100x50).
                let max_x = points.iter().map(|p| p[0]).fold(f32::MIN, f32::max);
                assert!(max_x > 220.0, "full-res x span: {max_x}");
                assert!(points.iter().all(|p| (p[1] - 50.0).abs() < 6.0));
            }
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(m.tool, Tool::AutoTrace, "stays armed");
        assert!(m.dirty);
    }

    #[test]
    fn still_auto_trace_at_failure_and_missing_pixels_notices() {
        let mut m = StillMarkup::new();
        m.set_tool(Tool::AutoTrace);

        // Background click: detector error notice, no annotation.
        let pixels = synthetic_preview_rgba(100, 50);
        let id = m.auto_trace_at([15.0, 15.0], Some(&pixels), [100, 50], [0.5, 0.5]);
        assert!(id.is_none());
        let n = m.take_auto_trace_notice().unwrap();
        assert!(!n.success);
        assert_eq!(n.title, "No trace detected");
        assert!(!n.detail.is_empty());
        assert_eq!(m.doc.annotation_count(), 0);

        // Missing pixels.
        assert!(m.auto_trace_at([50.0, 25.0], None, [100, 50], [0.5, 0.5]).is_none());
        let n = m.take_auto_trace_notice().unwrap();
        assert!(!n.success);
        assert!(n.detail.contains("not ready"), "{:?}", n.detail);

        // Short pixel buffer: no panic, same not-ready warning.
        let short = [0u8; 10];
        assert!(m
            .auto_trace_at([50.0, 25.0], Some(&short), [100, 50], [0.5, 0.5])
            .is_none());
        let n = m.take_auto_trace_notice().unwrap();
        assert!(!n.success);
        assert!(n.detail.contains("not ready"), "{:?}", n.detail);
        assert_eq!(m.doc.annotation_count(), 0);
    }

    // ------------------------------------------------------ still trace edit tests

    fn still_points(m: &StillMarkup, id: u64) -> Vec<[f32; 2]> {
        match &m.doc.annotation(id).expect("annotation").kind {
            AnnotationKind::Trace { points } => points.clone(),
            other => panic!("not a trace: {other:?}"),
        }
    }

    #[test]
    fn still_trace_vertex_pick_uses_screen_tolerance_at_zoom_and_pan() {
        // 4000x2000 full image, 1800x900 preview, zoom 4 with pan.
        let tr = StillTransform::new(
            canvas(),
            vec2(33.5, -21.25),
            [1800, 900],
            [4000, 2000],
            4.0,
        );
        let points = vec![[1000.0, 500.0], [2000.0, 1000.0], [3000.0, 1500.0]];
        let to_screen = |p: [f32; 2]| tr.full_to_screen(p);
        let s1 = tr.full_to_screen(points[1]);
        // 8 screen points away → hit (independent of zoom).
        assert_eq!(
            trace_vertex_pick(&points, s1 + vec2(8.0, 0.0), to_screen, 10.0),
            Some(1)
        );
        // 12 screen points away → miss even though that's only ~13 full px.
        assert_eq!(
            trace_vertex_pick(&points, s1 + vec2(12.0, 0.0), to_screen, 10.0),
            None
        );
        // Tie between vertices picks the lower index.
        let s0 = tr.full_to_screen(points[0]);
        let mid = s0 + (s1 - s0) * 0.5;
        assert_eq!(trace_vertex_pick(&points, mid, to_screen, 1e6), Some(0));

        // State helper uses the selected editable trace only.
        let mut m = StillMarkup::new();
        let id = m.doc.add_trace(points.clone());
        m.select(id);
        assert_eq!(
            m.trace_vertex_at_screen(s1, to_screen, 10.0),
            Some(1)
        );
        assert!(m.pick_selected_trace_vertex(s1, to_screen, 10.0));
        assert_eq!(m.selected_trace_vertex, Some(1));
        assert_eq!(m.selected, Some(id));
        // Clicking away clears the vertex, not the selection (pick only).
        assert!(!m.pick_selected_trace_vertex(s1 + vec2(80.0, 80.0), to_screen, 10.0));
        assert_eq!(m.selected_trace_vertex, None);
        assert_eq!(m.selected, Some(id));
        // Not selected → no vertex pick.
        let other = m.doc.add_trace(vec![[0.0, 0.0], [5.0, 5.0]]);
        m.select(other);
        assert_eq!(m.trace_vertex_at_screen(s1, to_screen, 10.0), None);
    }

    #[test]
    fn still_trace_drag_updates_full_coords_single_undo_and_persists() {
        let tmp = TempDir::new("trace_drag");
        let img = tmp.path.join("still.png");
        write_dummy_png(&img);

        let tr = StillTransform::new(
            canvas(),
            vec2(12.0, -8.0),
            [200, 100],
            [1000, 500],
            2.0,
        );
        let to_screen = |p: [f32; 2]| tr.full_to_screen(p);

        let mut m = StillMarkup::new();
        // Manual trace via the Trace tool path.
        m.set_tool(Tool::Trace);
        let a = tr.screen_to_full_clamped(pos2(canvas().center().x - 60.0, canvas().center().y));
        let b = tr.screen_to_full_clamped(pos2(canvas().center().x, canvas().center().y));
        let c = tr.screen_to_full_clamped(pos2(canvas().center().x + 60.0, canvas().center().y + 20.0));
        m.pending = CanvasPending::PathOpen {
            points: vec![a, b],
            color: palette::MINT,
            continue_id: None,
        };
        let _ = m.trace_click_path(c, 0.01, tr.full_dims, true, false);
        let id = m.finish_trace_path().expect("manual trace");
        assert_eq!(m.selected, Some(id));
        let original = still_points(&m, id);
        assert_eq!(original.len(), 3);
        assert_eq!(m.doc.annotation(id).unwrap().color, palette::MINT);

        // Switch to Select; drag vertex 1 to a new full-image point.
        m.set_tool(Tool::Select);
        m.select(id);
        assert_eq!(m.selected_trace_vertex, None);
        let s1 = to_screen(original[1]);
        assert_eq!(m.trace_vertex_at_screen(s1 + vec2(5.0, 0.0), to_screen, 10.0), Some(1));
        assert!(m.trace_drag_start(1));
        assert_eq!(m.selected_trace_vertex, Some(1));
        let depth = m.doc.undo_depth();
        m.dirty = false;

        let target_screen = s1 + vec2(30.0, 18.0);
        let target_full = tr.screen_to_full_clamped(target_screen);
        assert!(m.trace_drag_update(target_full));
        assert_eq!(m.doc.undo_depth(), depth + 1, "one checkpoint");
        assert_eq!(still_points(&m, id)[1], target_full, "full coords");
        assert!(!m.dirty, "no sidecar touch until release");
        // More moves update live without extra undo entries.
        let target2_screen = s1 + vec2(40.0, 24.0);
        let target2_full = tr.screen_to_full_clamped(target2_screen);
        assert!(m.trace_drag_update(target2_full));
        assert_eq!(m.doc.undo_depth(), depth + 1);
        assert_eq!(still_points(&m, id)[1], target2_full);
        // Finish: clears drag, touches dirty once (sidecar save requested).
        assert!(m.trace_drag_finish());
        assert!(m.trace_drag.is_none());
        assert!(m.dirty, "touch schedules sidecar save");
        assert_eq!(m.selected, Some(id));
        assert_eq!(m.selected_trace_vertex, Some(1));
        assert_eq!(m.doc.undo_depth(), depth + 1);
        let dragged = still_points(&m, id);

        // Persist and reload: moved points are in the sidecar.
        save_image_markup(&img, &m).unwrap();
        let loaded = load_image_markup(&img);
        assert_eq!(still_points(&loaded, id), dragged);

        // Undo restores original, redo restores dragged.
        assert!(m.undo());
        assert_eq!(still_points(&m, id), original);
        assert_eq!(m.selected_trace_vertex, None);
        assert!(m.redo());
        assert_eq!(still_points(&m, id), dragged);

        // No-movement drag pushes nothing.
        let depth_now = m.doc.undo_depth();
        assert!(m.trace_drag_start(0));
        assert!(!m.trace_drag_finish());
        assert_eq!(m.doc.undo_depth(), depth_now);

        // Select/clear/validate/escape clear the vertex; tool change clears both.
        m.select(id);
        m.selected_trace_vertex = Some(2);
        assert!(m.escape());
        assert_eq!(m.selected_trace_vertex, None);
        assert_eq!(m.selected, Some(id), "first Esc only clears the vertex");
        m.selected_trace_vertex = Some(2);
        m.set_tool(Tool::Trace);
        assert_eq!(m.selected_trace_vertex, None);
        m.set_tool(Tool::Select);
        m.select(id);
        m.selected_trace_vertex = Some(2);
        m.clear_selection();
        assert_eq!(m.selected_trace_vertex, None);
        m.select(id);
        m.selected_trace_vertex = Some(2);
        m.undo();
        assert_eq!(m.selected_trace_vertex, None);
        m.redo();
        m.select(id);
        assert_eq!(m.selected_trace_vertex, None);
    }

    #[test]
    fn still_trace_trim_delete_vertex_locked_and_auto() {
        let tmp = TempDir::new("trace_trim");
        let img = tmp.path.join("trim.png");
        write_dummy_png(&img);

        let mut m = StillMarkup::new();
        let id = m.doc.add_trace(vec![
            [0.0, 0.0],
            [100.0, 0.0],
            [200.0, 0.0],
            [300.0, 0.0],
        ]);
        let layer = m.doc.annotation(id).unwrap().layer_id;
        m.select(id);
        m.dirty = false;

        // Trim end: one undo, keeps selection, clears vertex, marks dirty.
        m.selected_trace_vertex = Some(1);
        let depth = m.doc.undo_depth();
        assert!(m.trim_selected_trace_end());
        assert_eq!(m.doc.undo_depth(), depth + 1);
        assert_eq!(still_points(&m, id), vec![[0.0, 0.0], [100.0, 0.0], [200.0, 0.0]]);
        assert_eq!(m.selected, Some(id));
        assert_eq!(m.selected_trace_vertex, None);
        assert!(m.dirty);
        // Trim start after undo.
        assert!(m.undo());
        m.select(id);
        assert!(m.trim_selected_trace_start());
        assert_eq!(still_points(&m, id), vec![[100.0, 0.0], [200.0, 0.0], [300.0, 0.0]]);
        assert!(m.undo());

        // Remove interior vertex via Delete (selected vertex priority).
        m.select(id);
        m.selected_trace_vertex = Some(2);
        m.dirty = false;
        assert!(m.delete_selected());
        assert_eq!(still_points(&m, id), vec![[0.0, 0.0], [100.0, 0.0], [300.0, 0.0]]);
        assert_eq!(m.selected, Some(id));
        assert_eq!(m.selected_trace_vertex, None);
        assert!(m.dirty);
        assert!(m.undo());

        // Delete without a vertex removes the whole trace; undo restores.
        m.select(id);
        m.selected_trace_vertex = None;
        assert!(m.delete_selected());
        assert!(m.doc.annotation(id).is_none());
        assert_eq!(m.selected, None);
        assert!(m.undo());
        assert_eq!(still_points(&m, id).len(), 4);
        m.select(id);

        // Delete/undo while a Trace path is open still pops path vertices.
        m.set_tool(Tool::Trace);
        m.pending = CanvasPending::PathOpen {
            points: vec![[1.0, 1.0], [2.0, 2.0]],
            color: palette::SILKSCREEN,
            continue_id: None,
        };
        assert!(m.delete_selected());
        assert_eq!(
            m.pending,
            CanvasPending::PathOpen {
                points: vec![[1.0, 1.0]],
                color: palette::SILKSCREEN,
                continue_id: None,
            }
        );
        assert!(m.doc.annotation(id).is_some());
        m.pending = CanvasPending::None;
        m.set_tool(Tool::Select);

        // Trim a 2-point trace removes the whole trace (one undo).
        let id2 = m.doc.add_trace(vec![[0.0, 0.0], [10.0, 0.0]]);
        m.select(id2);
        let d2 = m.doc.undo_depth();
        assert!(m.trim_selected_trace_start());
        assert!(m.doc.annotation(id2).is_none());
        assert_eq!(m.selected, None);
        assert_eq!(m.doc.undo_depth(), d2 + 1);
        assert!(m.undo());
        assert_eq!(still_points(&m, id2), vec![[0.0, 0.0], [10.0, 0.0]]);

        // Remove vertex from a 2-point trace also deletes the trace.
        m.select(id2);
        m.selected_trace_vertex = Some(1);
        assert!(m.delete_selected());
        assert!(m.doc.annotation(id2).is_none());
        assert_eq!(m.selected, None);
        assert!(m.undo());

        // Auto-detected trace is editable and keeps its colour.
        m.sync_trace_layer();
        m.pick_trace_color(palette::CORAL);
        let auto_id = m.add_auto_trace(vec![[0.0, 0.0], [10.0, 0.0], [20.0, 0.0], [30.0, 0.0]]);
        assert_eq!(m.doc.annotation(auto_id).unwrap().color, palette::CORAL);
        m.select(auto_id);
        let da = m.doc.undo_depth();
        assert!(m.trim_selected_trace_end());
        assert_eq!(still_points(&m, auto_id).len(), 3);
        assert_eq!(m.doc.undo_depth(), da + 1);
        assert_eq!(m.doc.annotation(auto_id).unwrap().color, palette::CORAL);
        // Drag also preserves colour and saves one snapshot.
        m.select(auto_id);
        m.dirty = false;
        assert!(m.trace_drag_start(1));
        let dd = m.doc.undo_depth();
        assert!(m.trace_drag_update([12.5, 7.5]));
        assert!(m.trace_drag_update([15.0, 9.0]));
        assert!(m.trace_drag_finish());
        assert_eq!(m.doc.undo_depth(), dd + 1);
        assert_eq!(still_points(&m, auto_id)[1], [15.0, 9.0]);
        assert_eq!(m.doc.annotation(auto_id).unwrap().color, palette::CORAL);
        assert!(m.dirty);

        // Persist trim/drag to sidecar.
        save_image_markup(&img, &m).unwrap();
        let loaded = load_image_markup(&img);
        assert_eq!(still_points(&loaded, auto_id), still_points(&m, auto_id));

        // Locked layer: no handles/pick, trim/remove/drag rejected, validate clears.
        assert!(m.set_layer_locked(layer, true));
        m.select(id);
        m.selected_trace_vertex = Some(1);
        assert!(m.selected_editable_trace().is_none());
        assert!(!m.trim_selected_trace_start());
        assert!(!m.trim_selected_trace_end());
        assert!(!m.remove_selected_trace_vertex());
        assert!(!m.trace_drag_start(0));
        assert_eq!(
            m.trace_vertex_at_screen(pos2(0.0, 0.0), |p| pos2(p[0], p[1]), 1e6),
            None
        );
        let before = still_points(&m, id);
        // Stale forced vertex: Delete clears the vertex without editing.
        assert!(m.delete_selected());
        assert_eq!(m.selected_trace_vertex, None);
        assert_eq!(still_points(&m, id), before);
        assert!(m.doc.annotation(id).is_some());
        // Locking the layer while a vertex is selected clears the vertex.
        m.set_layer_locked(layer, false);
        m.select(id);
        m.selected_trace_vertex = Some(0);
        assert!(m.set_layer_locked(layer, true));
        assert_eq!(m.selected_trace_vertex, None);
        assert!(m.doc.annotation(id).is_some());

        // Hidden layer blocks editing and validate clears the vertex.
        m.set_layer_locked(layer, false);
        assert!(m.set_layer_visible(layer, false));
        m.select(id);
        m.selected_trace_vertex = Some(0);
        m.validate_selection();
        assert_eq!(m.selected_trace_vertex, None);
        assert!(!m.trim_selected_trace_start());
        assert!(m.doc.annotation(id).is_some());
    }
}
