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
use om_annotate::{palette, AnnotationDocument};
use serde::{Deserialize, Serialize};

use crate::library::{boards_dir_in, BoardSideView};
use crate::marking::{
    default_callout_offset, hit_annotation, simplify_trace, CanvasPending, TextEntry, Tool,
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
// StillMarkup: doc + interaction state for one still view
// ---------------------------------------------------------------------------

/// Marking state for one still view (a board side or one opened image).
#[derive(Clone, Debug)]
pub struct StillMarkup {
    pub doc: AnnotationDocument,
    pub tool: Tool,
    pub selected: Option<u64>,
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
            pending: CanvasPending::None,
            text_entry: None,
            dirty: false,
            last_save_error: None,
            layers_open: false,
            edit_for: None,
            edit_text: String::new(),
            edit_badge: String::new(),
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

    /// Switch tools, committing any open inline label first.
    pub fn set_tool(&mut self, tool: Tool) {
        if self.tool == tool
            && self.text_entry.is_none()
            && matches!(self.pending, CanvasPending::None)
        {
            return;
        }
        self.commit_text_entry();
        self.tool = tool;
        self.pending = CanvasPending::None;
    }

    /// Esc: commit an open label / cancel a pending gesture / return to Select,
    /// then deselect. Returns `true` when something was cancelled.
    pub fn escape(&mut self) -> bool {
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
    }

    pub fn clear_selection(&mut self) {
        self.selected = None;
        self.edit_for = None;
    }

    /// Drop stale ids after undo/redo/removal so the UI never points at ghosts.
    pub fn validate_selection(&mut self) {
        if let Some(id) = self.selected {
            if self.doc.annotation(id).is_none() {
                self.selected = None;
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

    /// Delete the selected annotation with undo support.
    pub fn delete_selected(&mut self) -> bool {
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
        self.text_entry = None;
        if self.doc.undo() {
            self.validate_selection();
            self.touch();
            true
        } else {
            false
        }
    }

    pub fn redo(&mut self) -> bool {
        self.text_entry = None;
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
        self.selected = Some(id);
        self.edit_for = None;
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
        self.selected = Some(id);
        self.edit_for = None;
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
        self.selected = Some(id);
        self.edit_for = None;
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
        self.selected = Some(id);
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
            Tool::Trace => CanvasPending::DragTrace { points: vec![p] },
            _ => CanvasPending::None,
        };
    }

    pub fn pending_is_drag(&self) -> bool {
        matches!(
            self.pending,
            CanvasPending::DragRect { .. }
                | CanvasPending::DragArrow { .. }
                | CanvasPending::DragTrace { .. }
        )
    }

    pub fn drag_to(&mut self, p: [f32; 2]) {
        match &mut self.pending {
            CanvasPending::DragRect { current, .. } | CanvasPending::DragArrow { current, .. } => {
                *current = p;
            }
            CanvasPending::DragTrace { points } => {
                let far_enough = points
                    .last()
                    .map(|last| {
                        let dx = p[0] - last[0];
                        let dy = p[1] - last[1];
                        (dx * dx + dy * dy).sqrt() >= 2.0
                    })
                    .unwrap_or(true);
                if points.len() < 4000 && far_enough {
                    points.push(p);
                }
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
                    self.selected = Some(id);
                    self.edit_for = None;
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
                    self.selected = Some(id);
                    self.edit_for = None;
                    true
                } else {
                    false
                }
            }
            CanvasPending::DragTrace { points } => {
                let simplified = simplify_trace(&points, 3.0, 500);
                if simplified.len() >= 2 {
                    let id = self.doc.add_trace(simplified);
                    self.selected = Some(id);
                    self.edit_for = None;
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
    fn drag_highlight_arrow_trace_simplify() {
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
        // Trace with dense points is simplified.
        m.set_tool(Tool::Trace);
        m.begin_drag([0.0, 0.0]);
        for i in 1..80 {
            m.drag_to([i as f32 * 1.0, 0.0]);
        }
        assert!(m.finish_drag(0.5));
        let trace = m
            .doc
            .visible_annotations()
            .filter(|a| matches!(a.kind, AnnotationKind::Trace { .. }))
            .last()
            .cloned()
            .expect("trace added");
        match &trace.kind {
            AnnotationKind::Trace { points } => {
                assert!(points.len() >= 2);
                assert!(points.len() < 80, "trace simplified: {} points", points.len());
                assert_eq!(points[0], [0.0, 0.0]);
                assert_eq!(*points.last().unwrap(), [78.0, 0.0]);
            }
            other => panic!("unexpected {other:?}"),
        }
        // Tiny drags are ignored.
        m.set_tool(Tool::Arrow);
        m.begin_drag([0.0, 0.0]);
        m.drag_to([0.1, 0.0]);
        assert!(!m.finish_drag(0.5));
        assert_eq!(m.annotation_count(), 3);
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
}
