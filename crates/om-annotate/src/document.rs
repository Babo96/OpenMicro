//! Annotation document: layers, annotations, badge counter and snapshot undo/redo.

use serde::{Deserialize, Serialize};

use crate::model::{
    Annotation, AnnotationKind, AnnotationLayer, DEFAULT_INK, DEFAULT_STROKE_WIDTH,
};

/// Maximum number of undo states kept. Older states are discarded first.
pub const MAX_UNDO: usize = 200;

fn default_counter() -> u64 {
    1
}

fn default_badge() -> u32 {
    1
}

/// Snapshot of the mutable document state (without undo/redo stacks).
#[derive(Clone, Debug)]
struct DocState {
    layers: Vec<AnnotationLayer>,
    active_layer_id: Option<u64>,
    next_id: u64,
    next_layer_id: u64,
    next_badge: u32,
}

/// A document of annotation layers with undo/redo, JSON persistence and CSV log export.
///
/// The document starts empty. Adding an annotation with no active layer (or a
/// stale `active_layer_id`) automatically creates a layer named
/// `"Markings <n>"` in the default silkscreen ink and makes it active.
///
/// The badge counter `next_badge` auto-increments for each numbered callout
/// and can be reset or set explicitly (`reset_badges`, `set_next_badge`).
/// Callouts can opt out of numbering (`badge = None`) via
/// [`AnnotationDocument::add_callout_numbered`] with `numbered = false`, or
/// choose an explicit badge via [`AnnotationDocument::add_callout_with_badge`].
///
/// Undo/redo is snapshot based: every mutation pushes a full copy of the
/// document state onto the undo stack (capped at [`MAX_UNDO`]) and clears the
/// redo stack. Undo and redo swap states; the stacks are not serialized and
/// are excluded from equality comparisons.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AnnotationDocument {
    #[serde(default)]
    pub layers: Vec<AnnotationLayer>,
    #[serde(default)]
    pub active_layer_id: Option<u64>,
    #[serde(default = "default_counter")]
    pub next_id: u64,
    #[serde(default = "default_counter")]
    pub next_layer_id: u64,
    #[serde(default = "default_badge")]
    pub next_badge: u32,
    #[serde(skip)]
    undo_stack: Vec<DocState>,
    #[serde(skip)]
    redo_stack: Vec<DocState>,
}

impl PartialEq for AnnotationDocument {
    fn eq(&self, other: &Self) -> bool {
        self.layers == other.layers
            && self.active_layer_id == other.active_layer_id
            && self.next_id == other.next_id
            && self.next_layer_id == other.next_layer_id
            && self.next_badge == other.next_badge
    }
}

impl Default for AnnotationDocument {
    fn default() -> Self {
        Self::new()
    }
}

impl AnnotationDocument {
    /// Create an empty document.
    pub fn new() -> Self {
        Self {
            layers: Vec::new(),
            active_layer_id: None,
            next_id: 1,
            next_layer_id: 1,
            next_badge: 1,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }

    // ---------------------------------------------------------------- undo/redo

    fn state(&self) -> DocState {
        DocState {
            layers: self.layers.clone(),
            active_layer_id: self.active_layer_id,
            next_id: self.next_id,
            next_layer_id: self.next_layer_id,
            next_badge: self.next_badge,
        }
    }

    fn restore(&mut self, state: DocState) {
        self.layers = state.layers;
        self.active_layer_id = state.active_layer_id;
        self.next_id = state.next_id;
        self.next_layer_id = state.next_layer_id;
        self.next_badge = state.next_badge;
    }

    fn push_undo(&mut self) {
        self.undo_stack.push(self.state());
        if self.undo_stack.len() > MAX_UNDO {
            let excess = self.undo_stack.len() - MAX_UNDO;
            self.undo_stack.drain(..excess);
        }
        self.redo_stack.clear();
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    /// Number of states currently available for undo (at most [`MAX_UNDO`]).
    pub fn undo_depth(&self) -> usize {
        self.undo_stack.len()
    }

    /// Undo the last mutation. Returns `false` when there is nothing to undo.
    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop() else {
            return false;
        };
        let current = self.state();
        self.redo_stack.push(current);
        self.restore(prev);
        true
    }

    /// Redo the last undone mutation. Returns `false` when there is nothing to redo.
    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        let current = self.state();
        self.undo_stack.push(current);
        self.restore(next);
        true
    }

    // -------------------------------------------------------------------- layers

    /// Add a layer, make it active and return its id.
    pub fn add_layer(&mut self, name: impl Into<String>, color: [u8; 3]) -> u64 {
        self.push_undo();
        let id = self.next_layer_id;
        self.next_layer_id += 1;
        self.layers.push(AnnotationLayer::new(id, name, color));
        self.active_layer_id = Some(id);
        id
    }

    /// Remove a layer and all annotations on it. Returns `false` if not found.
    pub fn remove_layer(&mut self, id: u64) -> bool {
        let Some(pos) = self.layers.iter().position(|l| l.id == id) else {
            return false;
        };
        self.push_undo();
        self.layers.remove(pos);
        if self.active_layer_id == Some(id) {
            self.active_layer_id = self.layers.last().map(|l| l.id);
        }
        true
    }

    /// Look up a layer by id.
    pub fn layer(&self, id: u64) -> Option<&AnnotationLayer> {
        self.layers.iter().find(|l| l.id == id)
    }

    fn layer_index(&self, id: u64) -> Option<usize> {
        self.layers.iter().position(|l| l.id == id)
    }

    /// Show or hide a layer. Returns `false` if the layer does not exist.
    pub fn set_layer_visible(&mut self, id: u64, visible: bool) -> bool {
        let Some(idx) = self.layer_index(id) else {
            return false;
        };
        if self.layers[idx].visible == visible {
            return true;
        }
        self.push_undo();
        self.layers[idx].visible = visible;
        true
    }

    /// Lock or unlock a layer. Locks are advisory UI state (this model does not
    /// refuse edits to locked layers). Returns `false` if the layer does not exist.
    pub fn set_layer_locked(&mut self, id: u64, locked: bool) -> bool {
        let Some(idx) = self.layer_index(id) else {
            return false;
        };
        if self.layers[idx].locked == locked {
            return true;
        }
        self.push_undo();
        self.layers[idx].locked = locked;
        true
    }

    /// Rename a layer. Returns `false` if the layer does not exist.
    pub fn rename_layer(&mut self, id: u64, name: impl Into<String>) -> bool {
        let Some(idx) = self.layer_index(id) else {
            return false;
        };
        let name = name.into();
        if self.layers[idx].name == name {
            return true;
        }
        self.push_undo();
        self.layers[idx].name = name;
        true
    }

    /// Change a layer's default ink. Returns `false` if the layer does not exist.
    pub fn set_layer_color(&mut self, id: u64, color: [u8; 3]) -> bool {
        let Some(idx) = self.layer_index(id) else {
            return false;
        };
        if self.layers[idx].color == color {
            return true;
        }
        self.push_undo();
        self.layers[idx].color = color;
        true
    }

    /// Select the active layer. Selection is not an undoable mutation.
    /// Returns `false` if the layer does not exist.
    pub fn set_active_layer(&mut self, id: u64) -> bool {
        if self.layer_index(id).is_some() {
            self.active_layer_id = Some(id);
            true
        } else {
            false
        }
    }

    /// Ensure there is a valid active layer, auto-creating `"Markings <n>"`
    /// when needed. Does not push an undo snapshot (callers do that first).
    fn ensure_active_layer_raw(&mut self) -> u64 {
        if let Some(id) = self.active_layer_id {
            if self.layer_index(id).is_some() {
                return id;
            }
        }
        let id = self.next_layer_id;
        self.next_layer_id += 1;
        let name = format!("Markings {}", self.layers.len() + 1);
        self.layers.push(AnnotationLayer::new(id, name, DEFAULT_INK));
        self.active_layer_id = Some(id);
        id
    }

    // --------------------------------------------------------------------- badges

    /// Set the next badge number (minimum 1). No-op if unchanged.
    pub fn set_next_badge(&mut self, next: u32) {
        let next = next.max(1);
        if self.next_badge != next {
            self.push_undo();
            self.next_badge = next;
        }
    }

    /// Restart badge numbering at 1.
    pub fn reset_badges(&mut self) {
        self.set_next_badge(1);
    }

    // --------------------------------------------------------------- annotations

    fn add_internal(
        &mut self,
        kind: AnnotationKind,
        text: Option<String>,
        badge: Option<u32>,
        auto_badge: bool,
    ) -> u64 {
        self.add_internal_colored(kind, text, badge, auto_badge, None)
    }

    fn add_internal_colored(
        &mut self,
        kind: AnnotationKind,
        text: Option<String>,
        badge: Option<u32>,
        auto_badge: bool,
        color_override: Option<[u8; 3]>,
    ) -> u64 {
        self.push_undo();
        let layer_id = self.ensure_active_layer_raw();
        let color = color_override.unwrap_or_else(|| {
            self.layer(layer_id)
                .map(|l| l.color)
                .unwrap_or(DEFAULT_INK)
        });
        let badge = if auto_badge {
            let b = self.next_badge;
            self.next_badge = self.next_badge.saturating_add(1);
            Some(b)
        } else {
            badge
        };
        let id = self.next_id;
        self.next_id += 1;
        let annotation = Annotation {
            id,
            kind,
            text,
            badge,
            color,
            stroke_width: DEFAULT_STROKE_WIDTH,
            layer_id,
        };
        if let Some(layer) = self.layers.iter_mut().find(|l| l.id == layer_id) {
            layer.annotations.push(annotation);
        }
        id
    }

    /// Add a generic annotation (no text, no badge) to the active layer.
    pub fn add_annotation(&mut self, kind: AnnotationKind) -> u64 {
        self.add_internal(kind, None, None, false)
    }

    /// Add a numbered callout at `anchor`, auto-incrementing the badge counter.
    /// The label is drawn at `anchor + label_offset`.
    pub fn add_callout(
        &mut self,
        anchor: [f32; 2],
        text: impl Into<String>,
        label_offset: [f32; 2],
    ) -> u64 {
        self.add_internal(
            AnnotationKind::Callout {
                anchor,
                label_offset,
            },
            Some(text.into()),
            None,
            true,
        )
    }

    /// Add a callout, choosing whether it receives an auto-incremented badge.
    /// `numbered = false` models Alt-placement: the callout has `badge = None`
    /// and the badge counter is not advanced.
    pub fn add_callout_numbered(
        &mut self,
        anchor: [f32; 2],
        text: impl Into<String>,
        label_offset: [f32; 2],
        numbered: bool,
    ) -> u64 {
        if numbered {
            self.add_callout(anchor, text, label_offset)
        } else {
            self.add_internal(
                AnnotationKind::Callout {
                    anchor,
                    label_offset,
                },
                Some(text.into()),
                None,
                false,
            )
        }
    }

    /// Add a callout with an explicit badge (`None` = unnumbered). The badge
    /// counter is not advanced.
    pub fn add_callout_with_badge(
        &mut self,
        anchor: [f32; 2],
        text: impl Into<String>,
        label_offset: [f32; 2],
        badge: Option<u32>,
    ) -> u64 {
        self.add_internal(
            AnnotationKind::Callout {
                anchor,
                label_offset,
            },
            Some(text.into()),
            badge,
            false,
        )
    }

    /// Add a text annotation at `pos`.
    pub fn add_text(&mut self, pos: [f32; 2], text: impl Into<String>) -> u64 {
        self.add_internal(
            AnnotationKind::Text { pos },
            Some(text.into()),
            None,
            false,
        )
    }

    /// Add a highlight rectangle `[x, y, w, h]`.
    pub fn add_highlight_rect(&mut self, rect: [f32; 4]) -> u64 {
        self.add_internal(AnnotationKind::HighlightRect { rect }, None, None, false)
    }

    /// Add a highlight ellipse from centre and radii.
    pub fn add_highlight_ellipse(&mut self, center: [f32; 2], radii: [f32; 2]) -> u64 {
        self.add_internal(
            AnnotationKind::HighlightEllipse { center, radii },
            None,
            None,
            false,
        )
    }

    /// Add a pointer arrow from `from` to `to`.
    pub fn add_arrow(&mut self, from: [f32; 2], to: [f32; 2]) -> u64 {
        self.add_internal(AnnotationKind::Arrow { from, to }, None, None, false)
    }

    /// Add a pin dot at `pos`.
    pub fn add_pin(&mut self, pos: [f32; 2]) -> u64 {
        self.add_internal(AnnotationKind::Pin { pos }, None, None, false)
    }

    /// Add a freehand or click-polyline trace.
    pub fn add_trace(&mut self, points: Vec<[f32; 2]>) -> u64 {
        self.add_internal(AnnotationKind::Trace { points }, None, None, false)
    }

    /// Add a trace with an explicit ink colour (one undo snapshot). The active
    /// layer's default ink is left untouched.
    pub fn add_trace_with_color(&mut self, points: Vec<[f32; 2]>, color: [u8; 3]) -> u64 {
        self.add_internal_colored(
            AnnotationKind::Trace { points },
            None,
            None,
            false,
            Some(color),
        )
    }

    /// Replace the points of an existing trace in one undo snapshot. Returns
    /// `false` when the id is not a trace or the points are unchanged.
    pub fn update_trace_points(&mut self, id: u64, points: Vec<[f32; 2]>) -> bool {
        let Some(current) = self.annotation(id) else {
            return false;
        };
        match &current.kind {
            AnnotationKind::Trace { points: existing } => {
                if *existing == points {
                    return false;
                }
            }
            _ => return false,
        }
        self.push_undo();
        let Some(a) = self.annotation_mut(id) else {
            return false;
        };
        if let AnnotationKind::Trace { points: p } = &mut a.kind {
            *p = points;
            true
        } else {
            false
        }
    }

    /// Push one undo snapshot without mutating the document, for the start of
    /// an interactive edit (e.g. dragging a trace vertex). Pair with
    /// [`AnnotationDocument::update_trace_points_live`] and call once per
    /// gesture so undo/redo step over the whole drag. Clears the redo stack.
    pub fn checkpoint(&mut self) {
        self.push_undo();
    }

    /// Replace a trace's points WITHOUT pushing an undo snapshot, for per-frame
    /// updates between [`AnnotationDocument::checkpoint`] and gesture release.
    /// Returns `false` (and changes nothing) when the id is missing or is not a
    /// trace; returns `false` when the points are already identical.
    pub fn update_trace_points_live(&mut self, id: u64, points: Vec<[f32; 2]>) -> bool {
        let Some(a) = self.annotation_mut(id) else {
            return false;
        };
        if let AnnotationKind::Trace { points: existing } = &mut a.kind {
            if *existing == points {
                return false;
            }
            *existing = points;
            true
        } else {
            false
        }
    }

    /// All annotations across layers in layer order.
    pub fn annotations(&self) -> impl Iterator<Item = &Annotation> {
        self.layers.iter().flat_map(|l| l.annotations.iter())
    }

    /// Annotations on visible layers only, in layer order.
    pub fn visible_annotations(&self) -> impl Iterator<Item = &Annotation> {
        self.layers
            .iter()
            .filter(|l| l.visible)
            .flat_map(|l| l.annotations.iter())
    }

    /// Annotations of one layer, or `None` if the layer does not exist.
    pub fn layer_annotations(&self, layer_id: u64) -> Option<&[Annotation]> {
        self.layer(layer_id).map(|l| l.annotations.as_slice())
    }

    /// Find an annotation by id.
    pub fn annotation(&self, id: u64) -> Option<&Annotation> {
        self.annotations().find(|a| a.id == id)
    }

    /// Total number of annotations across all layers.
    pub fn annotation_count(&self) -> usize {
        self.annotations().count()
    }

    fn annotation_mut(&mut self, id: u64) -> Option<&mut Annotation> {
        self.layers
            .iter_mut()
            .flat_map(|l| l.annotations.iter_mut())
            .find(|a| a.id == id)
    }

    /// Set/update the text of an annotation. Returns `false` if not found.
    pub fn update_annotation_text(&mut self, id: u64, text: impl Into<String>) -> bool {
        let text = text.into();
        let Some(current) = self.annotation(id) else {
            return false;
        };
        if current.text.as_deref() == Some(text.as_str()) {
            return true;
        }
        self.push_undo();
        if let Some(a) = self.annotation_mut(id) {
            a.text = Some(text);
            true
        } else {
            false
        }
    }

    /// Alias for [`AnnotationDocument::update_annotation_text`].
    pub fn set_annotation_text(&mut self, id: u64, text: impl Into<String>) -> bool {
        self.update_annotation_text(id, text)
    }

    /// Set or clear (`None`) an annotation's numeric badge. Does not change the
    /// auto-increment counter. Returns `false` if not found.
    pub fn update_annotation_badge(&mut self, id: u64, badge: Option<u32>) -> bool {
        let Some(current) = self.annotation(id) else {
            return false;
        };
        if current.badge == badge {
            return true;
        }
        self.push_undo();
        if let Some(a) = self.annotation_mut(id) {
            a.badge = badge;
            true
        } else {
            false
        }
    }

    /// Alias for [`AnnotationDocument::update_annotation_badge`].
    pub fn set_annotation_badge(&mut self, id: u64, badge: Option<u32>) -> bool {
        self.update_annotation_badge(id, badge)
    }

    /// Update ink colour and/or stroke width. Invalid stroke widths (non-finite
    /// or `<= 0`) are ignored. Returns `false` if the annotation is not found.
    pub fn update_annotation_style(
        &mut self,
        id: u64,
        color: Option<[u8; 3]>,
        stroke_width: Option<f32>,
    ) -> bool {
        let Some(current) = self.annotation(id) else {
            return false;
        };
        let new_color = color.filter(|c| *c != current.color);
        let new_width = stroke_width
            .filter(|w| w.is_finite() && *w > 0.0 && *w != current.stroke_width);
        if new_color.is_none() && new_width.is_none() {
            return true;
        }
        self.push_undo();
        let Some(a) = self.annotation_mut(id) else {
            return false;
        };
        if let Some(color) = new_color {
            a.color = color;
        }
        if let Some(w) = new_width {
            a.stroke_width = w;
        }
        true
    }

    /// Alias for [`AnnotationDocument::update_annotation_style`].
    pub fn set_annotation_style(
        &mut self,
        id: u64,
        color: Option<[u8; 3]>,
        stroke_width: Option<f32>,
    ) -> bool {
        self.update_annotation_style(id, color, stroke_width)
    }

    /// Remove an annotation by id. Returns `false` if not found.
    pub fn remove_annotation(&mut self, id: u64) -> bool {
        let Some(layer_idx) = self
            .layers
            .iter()
            .position(|l| l.annotations.iter().any(|a| a.id == id))
        else {
            return false;
        };
        self.push_undo();
        if let Some(pos) = self.layers[layer_idx]
            .annotations
            .iter()
            .position(|a| a.id == id)
        {
            self.layers[layer_idx].annotations.remove(pos);
        }
        true
    }

    // --------------------------------------------------------------- exports

    /// Export the markings log as CSV with columns
    /// `index,type,badge,text,layer,x,y`.
    ///
    /// `index` is a 1-based running number across layers in layer order;
    /// `badge` is empty for unnumbered annotations; `x`/`y` are the annotation
    /// centroid/primary point formatted with two decimals (empty for an empty
    /// trace). Text and layer names are RFC 4180 quoted when needed.
    pub fn marking_log_csv(&self) -> String {
        let mut out = String::from("index,type,badge,text,layer,x,y\n");
        let mut index = 0usize;
        for layer in &self.layers {
            for ann in &layer.annotations {
                index += 1;
                let badge = ann.badge.map(|b| b.to_string()).unwrap_or_default();
                let text = ann.text.as_deref().unwrap_or("");
                let (x, y) = match ann.centroid() {
                    Some(p) => (fmt_coord(p[0]), fmt_coord(p[1])),
                    None => (String::new(), String::new()),
                };
                out.push_str(&format!(
                    "{index},{},{},{},{},{x},{y}\n",
                    ann.type_name(),
                    badge,
                    csv_escape(text),
                    csv_escape(&layer.name),
                ));
            }
        }
        out
    }

    /// Serialize the document to compact JSON (undo stacks are not included).
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    /// Serialize the document to pretty-printed JSON.
    pub fn to_json_pretty(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    /// Deserialize a document from JSON. Undo/redo history starts empty.
    pub fn from_json(json: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(json)
    }
}

/// Format a coordinate with two decimals, normalising negative zero.
fn fmt_coord(v: f32) -> String {
    let v = if v == 0.0 || !v.is_finite() { 0.0 } else { v };
    format!("{v:.2}")
}

/// RFC 4180 CSV field escaping.
pub(crate) fn csv_escape(field: &str) -> String {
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

// ---------------------------------------------------------------------------
// Geometry transforms (camera rotation / mirroring)

impl AnnotationDocument {
    /// Apply an axis-aligned coordinate transform to every annotation in the
    /// document *and* in the undo/redo history, so existing marks stay anchored
    /// to the same image content after the image geometry changes (camera
    /// rotation or mirroring).
    ///
    /// `map` transforms a point in image pixel coordinates. `swaps_axes` must be
    /// true when the transform swaps x and y (90°/270° rotation) so ellipse
    /// radii are swapped accordingly.
    pub fn transform_geometry(
        &mut self,
        map: &dyn Fn([f32; 2]) -> [f32; 2],
        swaps_axes: bool,
    ) {
        transform_layers(&mut self.layers, map, swaps_axes);
        for st in self
            .undo_stack
            .iter_mut()
            .chain(self.redo_stack.iter_mut())
        {
            transform_layers(&mut st.layers, map, swaps_axes);
        }
    }
}

fn transform_layers(
    layers: &mut [AnnotationLayer],
    map: &dyn Fn([f32; 2]) -> [f32; 2],
    swaps_axes: bool,
) {
    for layer in layers {
        for ann in &mut layer.annotations {
            transform_kind(&mut ann.kind, map, swaps_axes);
        }
    }
}

fn vector_map(map: &dyn Fn([f32; 2]) -> [f32; 2], v: [f32; 2]) -> [f32; 2] {
    let origin = map([0.0, 0.0]);
    let p = map(v);
    [p[0] - origin[0], p[1] - origin[1]]
}

fn transform_rect(map: &dyn Fn([f32; 2]) -> [f32; 2], r: [f32; 4]) -> [f32; 4] {
    let [x, y, w, h] = r;
    let corners = [
        map([x, y]),
        map([x + w, y]),
        map([x, y + h]),
        map([x + w, y + h]),
    ];
    let min_x = corners.iter().map(|p| p[0]).fold(f32::INFINITY, f32::min);
    let max_x = corners
        .iter()
        .map(|p| p[0])
        .fold(f32::NEG_INFINITY, f32::max);
    let min_y = corners.iter().map(|p| p[1]).fold(f32::INFINITY, f32::min);
    let max_y = corners
        .iter()
        .map(|p| p[1])
        .fold(f32::NEG_INFINITY, f32::max);
    [min_x, min_y, (max_x - min_x).max(0.0), (max_y - min_y).max(0.0)]
}

fn transform_kind(
    kind: &mut AnnotationKind,
    map: &dyn Fn([f32; 2]) -> [f32; 2],
    swaps_axes: bool,
) {
    match kind {
        AnnotationKind::Callout {
            anchor,
            label_offset,
        } => {
            *anchor = map(*anchor);
            *label_offset = vector_map(map, *label_offset);
        }
        AnnotationKind::Text { pos } => *pos = map(*pos),
        AnnotationKind::HighlightRect { rect } => *rect = transform_rect(map, *rect),
        AnnotationKind::HighlightEllipse { center, radii } => {
            *center = map(*center);
            if swaps_axes {
                *radii = [radii[1], radii[0]];
            }
        }
        AnnotationKind::Arrow { from, to } => {
            *from = map(*from);
            *to = map(*to);
        }
        AnnotationKind::Pin { pos } => *pos = map(*pos),
        AnnotationKind::Trace { points } => {
            for p in points.iter_mut() {
                *p = map(*p);
            }
        }
    }
}

#[cfg(test)]
mod geometry_transform_tests {
    use super::*;

    fn rot90_cw_100x50(p: [f32; 2]) -> [f32; 2] {
        // 100x50 image rotated 90° clockwise -> 50x100 image.
        [50.0 - p[1], p[0]]
    }

    #[test]
    fn transform_geometry_maps_all_kinds_and_undo_history() {
        let mut doc = AnnotationDocument::new();
        let c1 = doc.add_callout([10.0, 20.0], "first", [5.0, 0.0]);
        let c2 = doc.add_callout([30.0, 40.0], "second", [0.0, -4.0]);
        let rect = doc.add_highlight_rect([10.0, 20.0, 30.0, 10.0]);
        let ell = doc.add_highlight_ellipse([25.0, 25.0], [4.0, 2.0]);
        let arrow = doc.add_arrow([0.0, 0.0], [10.0, 0.0]);
        let pin = doc.add_pin([12.0, 34.0]);
        let trace = doc.add_trace(vec![[0.0, 0.0], [10.0, 0.0], [10.0, 5.0]]);
        let text = doc.add_text([7.0, 8.0], "label");

        doc.transform_geometry(&rot90_cw_100x50, true);

        match &doc.annotation(c1).unwrap().kind {
            AnnotationKind::Callout { anchor, label_offset } => {
                assert!((anchor[0] - 30.0).abs() < 1e-4 && (anchor[1] - 10.0).abs() < 1e-4);
                assert!(label_offset[0].abs() < 1e-4 && (label_offset[1] - 5.0).abs() < 1e-4);
            }
            other => panic!("unexpected {other:?}"),
        }
        match &doc.annotation(c2).unwrap().kind {
            AnnotationKind::Callout { anchor, label_offset } => {
                assert!((anchor[0] - 10.0).abs() < 1e-4 && (anchor[1] - 30.0).abs() < 1e-4);
                assert!((label_offset[0] - 4.0).abs() < 1e-4 && label_offset[1].abs() < 1e-4);
            }
            other => panic!("unexpected {other:?}"),
        }
        match &doc.annotation(rect).unwrap().kind {
            AnnotationKind::HighlightRect { rect } => {
                assert!((rect[0] - 20.0).abs() < 1e-4 && (rect[1] - 10.0).abs() < 1e-4);
                assert!((rect[2] - 10.0).abs() < 1e-4 && (rect[3] - 30.0).abs() < 1e-4);
            }
            other => panic!("unexpected {other:?}"),
        }
        match &doc.annotation(ell).unwrap().kind {
            AnnotationKind::HighlightEllipse { center, radii } => {
                assert!((center[0] - 25.0).abs() < 1e-4 && (center[1] - 25.0).abs() < 1e-4);
                assert!((radii[0] - 2.0).abs() < 1e-4 && (radii[1] - 4.0).abs() < 1e-4);
            }
            other => panic!("unexpected {other:?}"),
        }
        match &doc.annotation(arrow).unwrap().kind {
            AnnotationKind::Arrow { from, to } => {
                assert!((from[0] - 50.0).abs() < 1e-4 && from[1].abs() < 1e-4);
                assert!((to[0] - 50.0).abs() < 1e-4 && (to[1] - 10.0).abs() < 1e-4);
            }
            other => panic!("unexpected {other:?}"),
        }
        match &doc.annotation(pin).unwrap().kind {
            AnnotationKind::Pin { pos } => {
                assert!((pos[0] - 16.0).abs() < 1e-4 && (pos[1] - 12.0).abs() < 1e-4);
            }
            other => panic!("unexpected {other:?}"),
        }
        match &doc.annotation(trace).unwrap().kind {
            AnnotationKind::Trace { points } => {
                assert_eq!(points.len(), 3);
                assert!((points[2][0] - 45.0).abs() < 1e-4 && (points[2][1] - 10.0).abs() < 1e-4);
            }
            other => panic!("unexpected {other:?}"),
        }
        match &doc.annotation(text).unwrap().kind {
            AnnotationKind::Text { pos } => {
                assert!((pos[0] - 42.0).abs() < 1e-4 && (pos[1] - 7.0).abs() < 1e-4);
            }
            other => panic!("unexpected {other:?}"),
        }

        // Undo history was transformed too: undoing back to the state before c2
        // was added must keep c1 at its transformed position.
        let mut steps = 0;
        while doc.annotation(c2).is_some() && doc.undo() {
            steps += 1;
            assert!(steps < 20, "undo did not reach the pre-c2 state");
        }
        assert!(doc.annotation(c2).is_none());
        match &doc.annotation(c1).unwrap().kind {
            AnnotationKind::Callout { anchor, .. } => {
                assert!((anchor[0] - 30.0).abs() < 1e-4 && (anchor[1] - 10.0).abs() < 1e-4);
            }
            other => panic!("unexpected {other:?}"),
        }
    }
}
