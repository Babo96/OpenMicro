//! UI side of still-image annotation: canvas input, annotation painting, the
//! inline label editor, floating toolbar, layers panel and selected-mark editor
//! for the Library board + image viewers.
//!
//! Rendering mirrors the live canvas look (`marking_canvas::paint_annotations`)
//! but maps full-resolution image coordinates through [`StillTransform`] so the
//! same document renders correctly above the downscaled viewer previews.

use eframe::egui::{
    self, pos2, vec2, Align, Align2, Button, Color32, Context, CornerRadius, FontFamily, FontId,
    Frame, Key, Layout, Margin, Order, Painter, PointerButton, Pos2, Rect, Response, RichText,
    Sense, Stroke, StrokeKind, TextEdit, Ui, UiBuilder, Vec2,
};

use om_annotate::AnnotationKind;

use crate::icons::{self, Icon};
use crate::marking::{
    annotation_bounds, ink_color, paint_trace_vertex_handles, segment_readout, snap_trace_point,
    trace_ink_hex, CanvasPending, Tool, TraceSnap, ACCENT, TRACE_PALETTE, TRACE_PALETTE_NAMES,
};
use crate::marking_canvas::paint_readout_chip;
use crate::still_marking::{StillMarkup, StillTransform};
use crate::theme::{alpha, Palette};
use crate::widgets;

const CHIP_BG: Color32 = Color32::from_rgb(0x15, 0x17, 0x1A);
const CANVAS_TEXT: Color32 = Color32::from_rgb(0xEC, 0xEE, 0xF0);
const TOOLBAR_BUTTON: f32 = 30.0;
const TOOLBAR_GAP: f32 = 3.0;
const TOOLBAR_EXPORT_W: f32 = 40.0;
const TOOLBAR_H: f32 = 36.0;

/// Tools offered in the still viewer toolbar (no measurement/caliper).
pub const STILL_TOOLS: [Tool; 8] = [
    Tool::Select,
    Tool::Callout,
    Tool::Text,
    Tool::Highlight,
    Tool::Arrow,
    Tool::Pin,
    Tool::Trace,
    Tool::AutoTrace,
];

fn keyline() -> Color32 {
    Color32::from_black_alpha(150)
}

fn cyan() -> Color32 {
    Color32::from_rgb(0x5A, 0xD1, 0xE6)
}

fn tool_icon(tool: Tool) -> Icon {
    match tool {
        Tool::Select => Icon::Cursor,
        Tool::Callout => Icon::Callout,
        Tool::Text => Icon::Text,
        Tool::Highlight => Icon::Highlight,
        Tool::Arrow => Icon::Arrow,
        Tool::Pin => Icon::Pin,
        Tool::Trace => Icon::Trace,
        Tool::AutoTrace => Icon::AutoTrace,
        Tool::QuickCaliper => Icon::Caliper,
    }
}

// ---------------------------------------------------------------------------
// Geometry of floating UI (shared by input blocking + rendering)
// ---------------------------------------------------------------------------

/// Shared toolbar sizing: the full-size metrics unless the canvas is too
/// narrow, in which case buttons/gaps shrink proportionally so every control
/// stays on the bar. Both geometry and rendering use these values.
fn toolbar_metrics(canvas: Rect) -> (f32, f32, f32) {
    let icon_buttons = STILL_TOOLS.len() as f32 + 3.0; // undo, redo, layers
    let gaps = icon_buttons; // total buttons = icon_buttons + CSV => gaps - 1
    let avail = (canvas.width() - 16.0).max(120.0);
    let full_w = icon_buttons * TOOLBAR_BUTTON
        + TOOLBAR_EXPORT_W
        + gaps * TOOLBAR_GAP
        + 12.0;
    if full_w <= avail {
        return (TOOLBAR_BUTTON, TOOLBAR_GAP, TOOLBAR_EXPORT_W);
    }
    let export_w = 32.0_f32.min(TOOLBAR_EXPORT_W);
    let gap = 2.0;
    let avail_for_buttons = (avail - export_w - gaps * gap - 12.0).max(1.0);
    let button = (avail_for_buttons / icon_buttons).clamp(18.0, TOOLBAR_BUTTON);
    (button, gap, export_w)
}

/// Bottom-centre floating markup toolbar rectangle.
pub fn toolbar_geom(canvas: Rect) -> Rect {
    let icon_buttons = STILL_TOOLS.len() as f32 + 3.0; // undo, redo, layers
    let gaps = icon_buttons; // total buttons = icon_buttons + CSV => gaps - 1
    let (button, gap, export_w) = toolbar_metrics(canvas);
    let w = icon_buttons * button + export_w + gaps * gap + 12.0;
    let w = w.min((canvas.width() - 16.0).max(120.0));
    Rect::from_min_size(
        pos2(canvas.center().x - w * 0.5, canvas.bottom() - 12.0 - TOOLBAR_H),
        vec2(w, TOOLBAR_H),
    )
}

/// Trace HUD rectangle (34 px tall) 8 px above the toolbar.
pub fn trace_hud_geom(canvas: Rect) -> Rect {
    let bar = toolbar_geom(canvas);
    let w = 215.0_f32.min((canvas.width() - 16.0).max(160.0));
    let h = 34.0;
    Rect::from_center_size(
        pos2(canvas.center().x, bar.top() - 8.0 - h * 0.5),
        vec2(w, h),
    )
}

/// Trace swatch popover rectangle (above the Trace HUD).
pub fn trace_swatch_popover_geom(canvas: Rect) -> Rect {
    let hud = trace_hud_geom(canvas);
    let w = 180.0_f32.min((canvas.width() - 16.0).max(160.0));
    let h = 38.0;
    let x = hud
        .left()
        .min(canvas.right() - 4.0 - w)
        .max(canvas.left() + 4.0);
    Rect::from_min_size(pos2(x, hud.top() - 6.0 - h), vec2(w, h))
}

/// Layers popover rectangle, anchored above the toolbar (or above the Trace
/// HUD when Trace is armed so they never overlap).
pub fn layers_panel_geom(canvas: Rect, trace_armed: bool) -> Rect {
    let base_top = if trace_armed {
        trace_hud_geom(canvas).top()
    } else {
        toolbar_geom(canvas).top()
    };
    let w = 340.0_f32.min((canvas.width() - 24.0).max(180.0));
    let h = 250.0_f32.min((base_top - canvas.top() - 16.0).max(120.0));
    let y = (base_top - 8.0 - h).max(canvas.top() + 8.0);
    Rect::from_min_size(pos2(canvas.center().x - w * 0.5, y), vec2(w, h))
}

/// Selected-annotation editor card, top-left of the canvas (sized to fit the
/// label/badge fields or the Trace ink swatch row).
pub fn editor_geom(canvas: Rect) -> Rect {
    Rect::from_min_size(
        pos2(canvas.left() + 12.0, canvas.top() + 12.0),
        vec2(300.0_f32.min((canvas.width() - 24.0).max(160.0)), 176.0),
    )
}

/// Blocking rects for floating UI inside the canvas (toolbar, Trace HUD +
/// swatch popover, layers panel, selected-mark editor). Zoom cluster is added
/// by `view_canvas`.
pub fn overlay_blocks(canvas: Rect, markup: &StillMarkup) -> Vec<Rect> {
    let mut blocks = vec![toolbar_geom(canvas).expand(3.0)];
    let trace_armed = markup.tool == Tool::Trace;
    if trace_armed {
        blocks.push(trace_hud_geom(canvas).expand(3.0));
        if markup.trace.swatch_open {
            blocks.push(trace_swatch_popover_geom(canvas).expand(3.0));
        }
    }
    if markup.layers_open {
        blocks.push(layers_panel_geom(canvas, trace_armed).expand(3.0));
    }
    if markup.selected.is_some() && markup.tool == Tool::Select {
        blocks.push(editor_geom(canvas).expand(3.0));
    }
    blocks
}

// ---------------------------------------------------------------------------
// Canvas input
// ---------------------------------------------------------------------------

/// Result of routing one frame of canvas pointer input to the markup state.
#[derive(Clone, Copy, Debug, Default)]
pub struct StillInput {
    /// Primary-button drag was used by a draw tool (the canvas must not pan).
    pub drag_consumed: bool,
    /// Double-click opened an editor/annotation (the canvas must not fit).
    pub double_click_consumed: bool,
}

/// Route clicks / drags / double-clicks on the viewer canvas to `markup`.
/// Points outside the image or over `overlay_blocks` are ignored.
pub fn canvas_input(
    response: &Response,
    pointer: Option<Pos2>,
    tr: &StillTransform,
    markup: &mut StillMarkup,
    overlay_blocks: &[Rect],
    pixels: Option<&[u8]>,
) -> StillInput {
    let mut out = StillInput::default();
    let over_ui = pointer
        .map(|p| overlay_blocks.iter().any(|r| r.contains(p)))
        .unwrap_or(false);
    let inside = pointer.map(|p| tr.img_rect().contains(p)).unwrap_or(false);
    let draw_tool = markup.tool.uses_drag();

    // Continue hover (Idle Trace tool): nearest visible/unlocked endpoint.
    if markup.tool == Tool::Trace {
        let p_img = pointer
            .filter(|p| tr.img_rect().contains(*p))
            .map(|p| tr.screen_to_full(p));
        markup.update_trace_hover(p_img, tr.screen_len_to_full(8.0).max(0.01));
    } else {
        markup.trace_hover = None;
    }

    if draw_tool {
        if response.drag_started_by(PointerButton::Primary) && !over_ui {
            if let Some(pos) = response.interact_pointer_pos() {
                if tr.img_rect().contains(pos) {
                    let p = tr.screen_to_full_clamped(pos);
                    markup.begin_drag(p);
                }
            }
        }
        if response.dragged_by(PointerButton::Primary) && markup.pending_is_drag() {
            out.drag_consumed = true;
            if let Some(pos) = response.interact_pointer_pos() {
                let p = tr.screen_to_full_clamped(pos);
                markup.drag_to(p);
            }
        }
        if response.drag_stopped_by(PointerButton::Primary) && markup.pending_is_drag() {
            let min = tr.screen_len_to_full(4.0).max(0.5);
            markup.finish_drag(min);
            out.drag_consumed = true;
        }
    }

    // Select mode: dragging a vertex of the selected editable trace moves
    // that point and consumes the drag so the viewer does not pan.
    if markup.tool == Tool::Select && markup.text_entry.is_none() {
        if response.drag_started_by(PointerButton::Primary) && !over_ui {
            if let Some(pos) = response.interact_pointer_pos() {
                if tr.img_rect().contains(pos) {
                    if let Some(i) =
                        markup.trace_vertex_at_screen(pos, |p| tr.full_to_screen(p), 10.0)
                    {
                        markup.trace_drag_start(i);
                    }
                }
            }
        }
        if response.dragged_by(PointerButton::Primary) && markup.trace_drag.is_some() {
            out.drag_consumed = true;
            if let Some(pos) = response.interact_pointer_pos() {
                let p = tr.screen_to_full_clamped(pos);
                markup.trace_drag_update(p);
            }
        }
        if response.drag_stopped_by(PointerButton::Primary) && markup.trace_drag.is_some() {
            markup.trace_drag_finish();
            out.drag_consumed = true;
        }
    }

    if response.double_clicked() {
        if markup.tool == Tool::Trace {
            // Finishes the open path (never fit-views, never adds a duplicate
            // vertex); with no open path the double-click is ignored.
            if !over_ui {
                if let Some(pos) = response.interact_pointer_pos() {
                    if tr.img_rect().contains(pos) {
                        markup.finish_trace_path();
                    }
                }
            }
            out.double_click_consumed = true;
        } else if markup.tool == Tool::AutoTrace {
            // Auto trace is click-to-detect: the first click already traced,
            // the second click of a double-click is ignored and never fits.
            out.double_click_consumed = true;
        } else if !over_ui && markup.tool == Tool::Select {
            if let Some(pos) = response.interact_pointer_pos() {
                if tr.img_rect().contains(pos) {
                    let p = tr.screen_to_full_clamped(pos);
                    let tol = tr.screen_len_to_full(10.0).max(0.01);
                    if markup.double_click_edit(p, tol) {
                        out.double_click_consumed = true;
                    }
                }
            }
        }
    } else if response.clicked() && !over_ui {
        if let Some(pos) = response.interact_pointer_pos() {
            if markup.text_entry.is_some() {
                // An open inline label swallows the first click (commits it).
                markup.commit_text_entry();
            } else if !tr.img_rect().contains(pos) {
                if markup.tool == Tool::Select {
                    markup.clear_selection();
                }
            } else {
                let p = tr.screen_to_full_clamped(pos);
                match markup.tool {
                    Tool::Select => {
                        // A click on a vertex of the selected editable trace
                        // selects that point and keeps the selection; any
                        // other click clears the vertex and does the normal
                        // body hit-test / selection clear.
                        if !markup.pick_selected_trace_vertex(pos, |q| tr.full_to_screen(q), 10.0)
                        {
                            let tol = tr.screen_len_to_full(10.0).max(0.01);
                            markup.click_select(p, tol);
                        }
                    }
                    Tool::Callout => {
                        markup.add_callout_at(p, tr.screen_scale());
                    }
                    Tool::Text => {
                        markup.add_text_at(p);
                    }
                    Tool::Pin => {
                        markup.add_pin_at(p);
                    }
                    Tool::Trace => {
                        let (shift, alt) =
                            response.ctx.input(|i| (i.modifiers.shift, i.modifiers.alt));
                        let min = tr.screen_len_to_full(4.0).max(0.001);
                        let _ = markup.trace_click_path(p, min, tr.full_dims, shift, alt);
                    }
                    Tool::AutoTrace => {
                        markup.auto_trace_at(p, pixels, tr.preview_dims, tr.preview_scale());
                    }
                    Tool::Highlight | Tool::Arrow | Tool::QuickCaliper => {}
                }
            }
        }
    }
    let _ = inside;
    out
}

// ---------------------------------------------------------------------------
// Painting
// ---------------------------------------------------------------------------

/// Paint all visible annotations (plus the selected outline) above the still
/// image, using the same look as the live canvas.
pub fn paint_annotations(painter: &Painter, tr: &StillTransform, markup: &StillMarkup) {
    let sx = tr.full_scale()[0];
    let sy = tr.full_scale()[1];
    for a in markup.doc.visible_annotations() {
        let ink = ink_color(a);
        let selected = markup.selected == Some(a.id);

        if selected {
            if let Some(b) = annotation_bounds(a) {
                let r = tr.full_rect_to_screen(b).expand(7.0);
                painter.rect_filled(r, CornerRadius::same(4), alpha(ACCENT, 16));
                painter.rect_stroke(
                    r,
                    CornerRadius::same(4),
                    Stroke::new(1.6, ACCENT),
                    StrokeKind::Outside,
                );
            }
        }

        match &a.kind {
            AnnotationKind::Callout {
                anchor,
                label_offset,
            } => {
                let anchor_px = tr.full_to_screen(*anchor);
                let label_img = [anchor[0] + label_offset[0], anchor[1] + label_offset[1]];
                let label_pos = tr.full_to_screen(label_img);
                let label = a.text.as_deref().unwrap_or("").trim();

                if !label.is_empty() {
                    painter.line_segment([anchor_px, label_pos], Stroke::new(4.0, keyline()));
                    painter.line_segment([anchor_px, label_pos], Stroke::new(1.6, ink));
                    let galley = painter.layout(
                        label.to_owned(),
                        FontId::new(12.0, FontFamily::Proportional),
                        ink,
                        280.0,
                    );
                    let pad = vec2(7.0, 4.0);
                    let chip = Rect::from_center_size(label_pos, galley.size() + pad * 2.0);
                    painter.rect_filled(chip, CornerRadius::same(5), alpha(CHIP_BG, 228));
                    painter.rect_stroke(
                        chip,
                        CornerRadius::same(5),
                        Stroke::new(3.0, keyline()),
                        StrokeKind::Outside,
                    );
                    painter.rect_stroke(
                        chip,
                        CornerRadius::same(5),
                        Stroke::new(1.0, if selected { ACCENT } else { alpha(ink, 210) }),
                        StrokeKind::Inside,
                    );
                    painter.galley(pos2(chip.left() + pad.x, chip.top() + pad.y), galley, ink);
                }

                painter.circle_filled(anchor_px, 11.5, keyline());
                painter.circle_filled(anchor_px, 9.0, ink);
                if selected {
                    painter.circle_stroke(anchor_px, 13.0, Stroke::new(1.6, ACCENT));
                }
                match a.badge {
                    Some(n) => {
                        painter.text(
                            anchor_px,
                            Align2::CENTER_CENTER,
                            n.to_string(),
                            FontId::new(10.5, FontFamily::Proportional),
                            CHIP_BG,
                        );
                    }
                    None => {
                        painter.circle_filled(anchor_px, 2.6, CHIP_BG);
                    }
                }
            }
            AnnotationKind::Text { pos } => {
                let at = tr.full_to_screen(*pos);
                let label = a.text.as_deref().unwrap_or("");
                if label.trim().is_empty() {
                    let r = Rect::from_min_size(at, vec2(54.0, 22.0));
                    painter.rect_stroke(
                        r,
                        CornerRadius::same(4),
                        Stroke::new(1.0, alpha(ink, 150)),
                        StrokeKind::Inside,
                    );
                } else {
                    let galley = painter.layout(
                        label.to_owned(),
                        FontId::new(12.5, FontFamily::Proportional),
                        ink,
                        300.0,
                    );
                    let pad = vec2(7.0, 4.0);
                    let chip = Rect::from_min_size(at, galley.size() + pad * 2.0);
                    painter.rect_filled(chip, CornerRadius::same(5), alpha(CHIP_BG, 220));
                    painter.rect_stroke(
                        chip,
                        CornerRadius::same(5),
                        Stroke::new(3.0, keyline()),
                        StrokeKind::Outside,
                    );
                    painter.rect_stroke(
                        chip,
                        CornerRadius::same(5),
                        Stroke::new(1.0, if selected { ACCENT } else { alpha(ink, 185) }),
                        StrokeKind::Inside,
                    );
                    painter.galley(pos2(chip.left() + pad.x, chip.top() + pad.y), galley, ink);
                }
            }
            AnnotationKind::HighlightRect { rect } => {
                let r = tr.full_rect_to_screen(*rect);
                painter.rect_filled(r, CornerRadius::same(2), alpha(ink, 31));
                painter.rect_stroke(
                    r,
                    CornerRadius::same(2),
                    Stroke::new(4.2, keyline()),
                    StrokeKind::Middle,
                );
                painter.rect_stroke(
                    r,
                    CornerRadius::same(2),
                    Stroke::new(2.0, ink),
                    StrokeKind::Middle,
                );
            }
            AnnotationKind::HighlightEllipse { center, radii } => {
                let c = tr.full_to_screen(*center);
                let rx = radii[0].abs() * sx;
                let ry = radii[1].abs() * sy;
                if rx > 0.5 && ry > 0.5 {
                    let pts: Vec<Pos2> = (0..48)
                        .map(|i| {
                            let t = std::f32::consts::TAU * i as f32 / 48.0;
                            pos2(c.x + rx * t.cos(), c.y + ry * t.sin())
                        })
                        .collect();
                    painter.add(egui::Shape::convex_polygon(
                        pts.clone(),
                        alpha(ink, 31),
                        Stroke::new(4.2, keyline()),
                    ));
                    painter.add(egui::Shape::closed_line(pts, Stroke::new(2.0, ink)));
                }
            }
            AnnotationKind::Arrow { from, to } => {
                let a_px = tr.full_to_screen(*from);
                let b_px = tr.full_to_screen(*to);
                let d = b_px - a_px;
                let len = d.length();
                painter.line_segment([a_px, b_px], Stroke::new(4.4, keyline()));
                painter.line_segment([a_px, b_px], Stroke::new(2.2, ink));
                if len > 1.0 {
                    let dir = d / len;
                    let perp = vec2(-dir.y, dir.x);
                    let head = 13.0_f32.min(len * 0.6);
                    let half = 5.5_f32.min(head * 0.6);
                    let base = b_px - dir * head;
                    let tri = vec![b_px, base + perp * half, base - perp * half];
                    painter.add(egui::Shape::convex_polygon(
                        tri,
                        ink,
                        Stroke::new(2.4, keyline()),
                    ));
                }
            }
            AnnotationKind::Pin { pos } => {
                let c = tr.full_to_screen(*pos);
                let r = 7.5;
                let diamond = |rr: f32| {
                    vec![
                        pos2(c.x, c.y - rr),
                        pos2(c.x + rr, c.y),
                        pos2(c.x, c.y + rr),
                        pos2(c.x - rr, c.y),
                    ]
                };
                painter.add(egui::Shape::convex_polygon(
                    diamond(r + 2.6),
                    keyline(),
                    Stroke::NONE,
                ));
                painter.add(egui::Shape::convex_polygon(
                    diamond(r),
                    ink,
                    Stroke::new(1.2, keyline()),
                ));
                painter.circle_stroke(c, r + 6.5, Stroke::new(1.0, alpha(ink, 110)));
                painter.circle_filled(c, 1.8, CHIP_BG);
            }
            AnnotationKind::Trace { points } => {
                if points.len() >= 2 {
                    let pts: Vec<Pos2> = points.iter().map(|p| tr.full_to_screen(*p)).collect();
                    painter.add(egui::Shape::line(pts.clone(), Stroke::new(4.2, keyline())));
                    painter.add(egui::Shape::line(pts.clone(), Stroke::new(2.0, ink)));
                    for p in &pts {
                        painter.circle_filled(*p, 1.6, ink);
                    }
                } else if let Some(p) = points.first() {
                    painter.circle_filled(tr.full_to_screen(*p), 2.5, ink);
                }
            }
        }
    }

    // Vertex edit handles for the selected editable Trace (Select tool).
    if markup.tool == Tool::Select {
        if let Some((id, points)) = markup.selected_editable_trace() {
            let ink = markup
                .doc
                .annotation(id)
                .map(ink_color)
                .unwrap_or(ACCENT);
            paint_trace_vertex_handles(
                painter,
                &points,
                |p| tr.full_to_screen(p),
                markup.selected_trace_vertex,
                ink,
            );
        }
    }
}

/// Paint the in-progress drag gesture / open Trace path + rubber-band preview
/// and the Continue endpoint halo.
pub fn paint_pending(
    painter: &Painter,
    tr: &StillTransform,
    markup: &StillMarkup,
    pointer_screen: Option<Pos2>,
    shift: bool,
) {
    let active_ink = markup
        .doc
        .active_layer_id
        .and_then(|id| markup.doc.layer(id))
        .map(|l| Color32::from_rgb(l.color[0], l.color[1], l.color[2]))
        .unwrap_or(Color32::from_rgb(0xF4, 0xF1, 0xEA));
    match &markup.pending {
        CanvasPending::None => {
            if markup.tool == Tool::Trace {
                if let Some(hit) = &markup.trace_hover {
                    let c = tr.full_to_screen(hit.endpoint);
                    let ink = Color32::from_rgb(hit.color[0], hit.color[1], hit.color[2]);
                    painter.circle_filled(c, 9.0, alpha(ink, 42));
                    painter.circle_stroke(c, 9.0, Stroke::new(2.0, alpha(ink, 235)));
                }
            }
        }
        CanvasPending::DragRect { start, current } => {
            let r = tr.full_rect_to_screen([
                start[0].min(current[0]),
                start[1].min(current[1]),
                (current[0] - start[0]).abs(),
                (current[1] - start[1]).abs(),
            ]);
            painter.rect_filled(r, CornerRadius::same(2), alpha(active_ink, 31));
            painter.rect_stroke(
                r,
                CornerRadius::same(2),
                Stroke::new(1.6, cyan()),
                StrokeKind::Middle,
            );
        }
        CanvasPending::DragArrow { start, current } => {
            let a = tr.full_to_screen(*start);
            let b = tr.full_to_screen(*current);
            painter.line_segment([a, b], Stroke::new(4.0, keyline()));
            painter.line_segment([a, b], Stroke::new(1.8, cyan()));
            for pt in [a, b] {
                painter.circle_filled(pt, 3.2, cyan());
            }
        }
        CanvasPending::PathOpen {
            points,
            color,
            continue_id: _,
        } => {
            let ink = Color32::from_rgb(color[0], color[1], color[2]);
            let snap = markup.trace.snap;
            let dims = tr.full_dims;
            if points.len() >= 2 {
                let pts: Vec<Pos2> =
                    points.iter().map(|p| tr.full_to_screen(*p)).collect();
                painter.add(egui::Shape::line(pts.clone(), Stroke::new(4.2, keyline())));
                painter.add(egui::Shape::line(pts, Stroke::new(2.0, ink)));
            }
            for p in points {
                let sp = tr.full_to_screen(*p);
                painter.circle_filled(sp, 2.6, keyline());
                painter.circle_filled(sp, 1.7, ink);
            }
            if let (Some(ptr), Some(last)) = (pointer_screen, points.last().copied()) {
                let pointer_img = tr.screen_to_full_clamped(ptr);
                let preview = snap_trace_point(last, pointer_img, snap, shift, dims);
                let free = shift || snap == TraceSnap::Free;
                if distance_px_full(last, preview) > 1e-4 {
                    let a = tr.full_to_screen(last);
                    let b = tr.full_to_screen(preview);
                    painter.line_segment([a, b], Stroke::new(4.2, alpha(keyline(), 98)));
                    painter.line_segment([a, b], Stroke::new(2.0, alpha(ink, 166)));
                }
                let end = tr.full_to_screen(preview);
                painter.circle_filled(end, 3.0, alpha(ink, 180));
                let ring = if free {
                    alpha(Color32::from_rgb(0xA3, 0xA9, 0xB0), 190)
                } else {
                    ACCENT
                };
                painter.circle_stroke(end, 6.0, Stroke::new(1.8, ring));
                let mode_eff = if shift { TraceSnap::Free } else { snap };
                let min_len = tr.screen_len_to_full(4.0);
                if let Some(text) = segment_readout(
                    last,
                    preview,
                    mode_eff,
                    None,
                    om_measure::LengthUnit::Millimeters,
                    min_len,
                ) {
                    paint_readout_chip(painter, ptr, &text, ink);
                }
            }
        }
        _ => {}
    }
}

/// Euclidean length in full image pixels.
fn distance_px_full(a: [f32; 2], b: [f32; 2]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt()
}

/// Hint chip above the toolbar (or above the Trace HUD when Trace is armed).
pub fn paint_hint(painter: &Painter, canvas: Rect, markup: &StillMarkup) {
    if markup.tool == Tool::Select {
        return;
    }
    if markup.tool == Tool::Trace && markup.trace.swatch_open {
        return;
    }
    let bar = toolbar_geom(canvas);
    let trace_armed = markup.tool == Tool::Trace;
    let open_trace = matches!(markup.pending, CanvasPending::PathOpen { .. });
    let text = if trace_armed && !open_trace && markup.trace_hover.is_some() {
        "Click to continue · Alt starts new".to_string()
    } else {
        markup.tool.hint().to_string()
    };
    let color = Color32::from_rgb(0xFF, 0xD4, 0x47);
    let max_w = (canvas.width() - 56.0).clamp(160.0, 520.0);
    let galley = painter.layout(text, FontId::new(11.0, FontFamily::Proportional), color, max_w);
    let size = galley.size() + vec2(24.0, 12.0);
    let above = if trace_armed {
        trace_hud_geom(canvas).top() - 8.0
    } else {
        bar.top() - 8.0
    };
    let chip = Rect::from_center_size(pos2(canvas.center().x, above - size.y * 0.5), size);
    painter.rect_filled(chip, CornerRadius::same(10), alpha(CHIP_BG, 238));
    painter.rect_stroke(
        chip,
        CornerRadius::same(10),
        Stroke::new(1.0, alpha(color, 150)),
        StrokeKind::Inside,
    );
    painter.galley(pos2(chip.left() + 12.0, chip.top() + 6.0), galley, color);
}

// ---------------------------------------------------------------------------
// Toolbar
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default)]
pub struct StillToolbarEvents {
    pub export_csv: bool,
}

fn small_text_button(ui: &mut Ui, p: &Palette, label: &str, tip: &str) -> Response {
    ui.add(
        Button::new(RichText::new(label).size(10.0).color(p.text_dim))
            .fill(p.raised)
            .stroke(Stroke::new(1.0, p.line_soft))
            .corner_radius(5)
            .min_size(vec2(0.0, 20.0)),
    )
    .on_hover_text(tip)
}

fn icon_button_enabled(
    ui: &mut Ui,
    p: &Palette,
    icon: Icon,
    tip: &str,
    active: bool,
    enabled: bool,
    size: Vec2,
) -> Response {
    if enabled {
        widgets::icon_button(ui, p, icon, tip, active, size)
    } else {
        let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
        let icon_rect = Rect::from_center_size(
            rect.center(),
            Vec2::splat((size.x.min(size.y) * 0.6).clamp(10.0, 18.0)),
        );
        icons::paint(ui.painter(), icon_rect, icon, alpha(p.text_faint, 100), 1.5);
        resp.on_hover_text(tip)
    }
}

/// Bottom-centre floating markup toolbar. Tool/layer/undo edits are applied to
/// `markup` directly; CSV export is reported to the caller.
pub fn ui_toolbar(
    ui: &mut Ui,
    p: &Palette,
    canvas: Rect,
    markup: &mut StillMarkup,
) -> StillToolbarEvents {
    let mut ev = StillToolbarEvents::default();
    let bar_rect = toolbar_geom(canvas);
    let (button_w, gap, export_w) = toolbar_metrics(canvas);
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(bar_rect)
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            Frame::new()
                .fill(alpha(CHIP_BG, 240))
                .stroke(Stroke::new(1.0, alpha(Color32::from_white_alpha(255), 30)))
                .corner_radius(10)
                .inner_margin(Margin::symmetric(6, 4))
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing = vec2(gap, 0.0);
                    for tool in STILL_TOOLS {
                        let active = markup.tool == tool;
                        let tip = format!(
                            "{} ({}) — {}",
                            tool.label(),
                            tool.shortcut(),
                            tool.hint()
                        );
                        if widgets::icon_button(
                            ui,
                            p,
                            tool_icon(tool),
                            &tip,
                            active,
                            vec2(button_w, 28.0),
                        )
                        .clicked()
                        {
                            markup.set_tool(tool);
                        }
                    }
                    let can_undo = markup.doc.can_undo();
                    if icon_button_enabled(
                        ui,
                        p,
                        Icon::Undo,
                        if can_undo { "Undo (⌘Z)" } else { "Nothing to undo" },
                        false,
                        can_undo,
                        vec2(button_w, 28.0),
                    )
                    .clicked()
                    {
                        markup.undo();
                    }
                    let can_redo = markup.doc.can_redo();
                    if icon_button_enabled(
                        ui,
                        p,
                        Icon::Redo,
                        if can_redo {
                            "Redo (⇧⌘Z)"
                        } else {
                            "Nothing to redo"
                        },
                        false,
                        can_redo,
                        vec2(button_w, 28.0),
                    )
                    .clicked()
                    {
                        markup.redo();
                    }
                    if widgets::icon_button(
                        ui,
                        p,
                        Icon::Layers,
                        "Layers & markups",
                        markup.layers_open,
                        vec2(button_w, 28.0),
                    )
                    .clicked()
                    {
                        markup.layers_open = !markup.layers_open;
                    }
                    let csv = ui
                        .add_sized(
                            [export_w, 28.0],
                            Button::new(RichText::new("CSV").size(10.0).color(p.text_dim))
                                .fill(Color32::TRANSPARENT)
                                .stroke(Stroke::NONE)
                                .corner_radius(6),
                        )
                        .on_hover_text("Export markings CSV…");
                    if csv.clicked() {
                        ev.export_csv = true;
                    }
                });
        },
    );
    ev
}

// ---------------------------------------------------------------------------
// Trace HUD + swatch popover
// ---------------------------------------------------------------------------

/// Trace HUD above the toolbar: color swatch button + `45° | 90° | Free`
/// segmented control, plus the swatch popover when open.
pub fn ui_trace_hud(ui: &mut Ui, canvas: Rect, markup: &mut StillMarkup) {
    if markup.tool != Tool::Trace {
        return;
    }
    let dp = Palette::dark();
    let hud = trace_hud_geom(canvas);
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(hud)
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            Frame::new()
                .fill(alpha(CHIP_BG, 242))
                .stroke(Stroke::new(1.0, alpha(ACCENT, 110)))
                .corner_radius(10)
                .inner_margin(Margin::symmetric(8, 3))
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing = vec2(6.0, 0.0);
                    let cur = markup.trace_hud_color();
                    let c = Color32::from_rgb(cur[0], cur[1], cur[2]);
                    let (rect, resp) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::click());
                    let hovered = resp.hovered();
                    let sw = Rect::from_center_size(rect.center(), Vec2::splat(16.0));
                    ui.painter().rect_filled(sw, CornerRadius::same(4), c);
                    ui.painter().rect_stroke(
                        sw,
                        CornerRadius::same(4),
                        Stroke::new(
                            1.0,
                            if hovered {
                                ACCENT
                            } else {
                                alpha(Color32::from_white_alpha(255), 90)
                            },
                        ),
                        StrokeKind::Inside,
                    );
                    if resp.on_hover_text("Path color — click to choose").clicked() {
                        markup.trace.swatch_open = !markup.trace.swatch_open;
                    }
                    let (dr, _) = ui.allocate_exact_size(vec2(1.0, 18.0), Sense::hover());
                    ui.painter()
                        .rect_filled(dr, 0.0, alpha(Color32::from_white_alpha(255), 36));
                    let mut snap = markup.trace.snap;
                    if widgets::segmented(ui, &dp, &mut snap, &TraceSnap::ALL) {
                        markup.trace.snap = snap;
                    }
                });
        },
    );

    // Swatch popover above the HUD.
    if markup.trace.swatch_open {
        let pop = trace_swatch_popover_geom(canvas);
        let cur = markup.trace_hud_color();
        let mut picked: Option<[u8; 3]> = None;
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(pop)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                Frame::new()
                    .fill(alpha(CHIP_BG, 246))
                    .stroke(Stroke::new(1.0, alpha(ACCENT, 120)))
                    .corner_radius(9)
                    .inner_margin(Margin::symmetric(8, 7))
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
                        for (i, rgb) in TRACE_PALETTE.iter().enumerate() {
                            let (rect, resp) =
                                ui.allocate_exact_size(Vec2::splat(20.0), Sense::click());
                            let col = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
                            ui.painter().rect_filled(rect, CornerRadius::same(5), col);
                            ui.painter().rect_stroke(
                                rect,
                                CornerRadius::same(5),
                                Stroke::new(1.0, alpha(Color32::from_white_alpha(255), 70)),
                                StrokeKind::Inside,
                            );
                            if *rgb == cur {
                                ui.painter().rect_stroke(
                                    rect.expand(2.0),
                                    CornerRadius::same(6),
                                    Stroke::new(1.8, ACCENT),
                                    StrokeKind::Outside,
                                );
                                icons::paint(
                                    ui.painter(),
                                    Rect::from_center_size(rect.center(), Vec2::splat(11.0)),
                                    Icon::Check,
                                    CHIP_BG,
                                    2.0,
                                );
                            }
                            let tip = format!(
                                "{} · {}",
                                TRACE_PALETTE_NAMES[i],
                                trace_ink_hex(*rgb)
                            );
                            if resp.on_hover_text(tip).clicked() {
                                picked = Some(*rgb);
                            }
                        }
                    });
            },
        );
        if let Some(rgb) = picked {
            markup.pick_trace_color(rgb);
        }
    }
}

// ---------------------------------------------------------------------------
// Layers panel
// ---------------------------------------------------------------------------

/// Layers & markups popover: active layer, ink swatch, visibility/lock toggles,
/// annotation count, new/remove layer and restart badges.
pub fn ui_layers_panel(ui: &mut Ui, p: &Palette, canvas: Rect, markup: &mut StillMarkup) {
    if !markup.layers_open {
        return;
    }
    let rect = layers_panel_geom(canvas, markup.tool == Tool::Trace);
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::top_down(Align::Min)),
        |ui| {
            Frame::new()
                .fill(alpha(CHIP_BG, 246))
                .stroke(Stroke::new(1.0, alpha(p.accent, 120)))
                .corner_radius(10)
                .inner_margin(Margin::same(8))
                .show(ui, |ui| {
                    ui.set_width((rect.width() - 16.0).max(120.0));
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Layers & markups")
                                .size(11.5)
                                .strong()
                                .color(CANVAS_TEXT),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing = vec2(4.0, 0.0);
                            if small_text_button(ui, p, "+ New layer", "Add a layer (auto-named Markings N)")
                                .clicked()
                            {
                                markup.new_layer();
                            }
                            if small_text_button(
                                ui,
                                p,
                                "Restart badges",
                                "Next numbered callout starts at #1 again",
                            )
                            .clicked()
                            {
                                markup.reset_badges();
                            }
                        });
                    });
                    ui.add_space(4.0);
                    // Background plate row (non-removable, like the live dock).
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(vec2(12.0, 16.0), Sense::hover());
                        icons::paint(
                            ui.painter(),
                            Rect::from_center_size(r.center(), vec2(13.0, 13.0)),
                            Icon::Camera,
                            p.text_dim,
                            1.4,
                        );
                        ui.label(RichText::new("Background").size(11.0).color(p.text));
                        ui.label(
                            RichText::new("Still image · locked")
                                .size(9.5)
                                .color(p.text_faint),
                        );
                    });

                    let layers: Vec<(u64, String, bool, bool, [u8; 3], usize)> = markup
                        .doc
                        .layers
                        .iter()
                        .map(|l| {
                            (
                                l.id,
                                l.name.clone(),
                                l.visible,
                                l.locked,
                                l.color,
                                l.annotations.len(),
                            )
                        })
                        .collect();
                    let active = markup.doc.active_layer_id;
                    let mut make_active: Option<u64> = None;
                    let mut set_visible: Option<(u64, bool)> = None;
                    let mut set_locked: Option<(u64, bool)> = None;
                    let mut remove: Option<u64> = None;

                    if layers.is_empty() {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new("No layers yet — placing a mark creates “Markings 1” automatically.")
                                .size(9.5)
                                .color(p.text_faint),
                        );
                    }
                    egui::ScrollArea::vertical()
                        .id_salt("om_still_layers_scroll")
                        .max_height((rect.height() - 108.0).max(48.0))
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for (id, name, visible, locked, color, count) in &layers {
                                let is_active = Some(*id) == active;
                                let ink = Color32::from_rgb(color[0], color[1], color[2]);
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing = vec2(4.0, 0.0);
                                    let (r, _) =
                                        ui.allocate_exact_size(vec2(10.0, 14.0), Sense::hover());
                                    if is_active {
                                        ui.painter().circle_filled(r.center(), 3.0, p.accent);
                                    } else {
                                        ui.painter().circle_stroke(
                                            r.center(),
                                            2.4,
                                            Stroke::new(1.0, p.text_faint),
                                        );
                                    }
                                    let (sw, _) =
                                        ui.allocate_exact_size(vec2(11.0, 11.0), Sense::hover());
                                    ui.painter().rect_filled(sw, CornerRadius::same(3), ink);
                                    ui.painter().rect_stroke(
                                        sw,
                                        CornerRadius::same(3),
                                        Stroke::new(1.0, alpha(Color32::BLACK, 120)),
                                        StrokeKind::Inside,
                                    );
                                    let text = if is_active {
                                        RichText::new(name.as_str())
                                            .size(11.0)
                                            .strong()
                                            .color(CANVAS_TEXT)
                                    } else {
                                        RichText::new(name.as_str())
                                            .size(11.0)
                                            .color(p.text_dim)
                                    };
                                    if ui.selectable_label(false, text).clicked() {
                                        make_active = Some(*id);
                                    }
                                    ui.label(
                                        RichText::new(format!("{count}"))
                                            .size(9.5)
                                            .color(p.text_faint),
                                    );
                                    ui.with_layout(
                                        Layout::right_to_left(Align::Center),
                                        |ui| {
                                            ui.spacing_mut().item_spacing = vec2(1.0, 0.0);
                                            if widgets::icon_button(
                                                ui,
                                                p,
                                                Icon::Close,
                                                "Remove layer",
                                                false,
                                                vec2(20.0, 20.0),
                                            )
                                            .clicked()
                                            {
                                                remove = Some(*id);
                                            }
                                            if widgets::icon_toggle(
                                                ui,
                                                p,
                                                Icon::Lock,
                                                if *locked {
                                                    "Unlock layer"
                                                } else {
                                                    "Lock layer (advisory)"
                                                },
                                                *locked,
                                                vec2(22.0, 20.0),
                                            )
                                            .clicked()
                                            {
                                                set_locked = Some((*id, !*locked));
                                            }
                                            if widgets::icon_toggle(
                                                ui,
                                                p,
                                                Icon::Eye,
                                                if *visible { "Hide layer" } else { "Show layer" },
                                                *visible,
                                                vec2(22.0, 20.0),
                                            )
                                            .clicked()
                                            {
                                                set_visible = Some((*id, !*visible));
                                            }
                                        },
                                    );
                                });
                            }
                        });

                    if let Some(id) = make_active {
                        markup.set_active_layer(id);
                    }
                    if let Some((id, v)) = set_visible {
                        markup.set_layer_visible(id, v);
                    }
                    if let Some((id, l)) = set_locked {
                        markup.set_layer_locked(id, l);
                    }
                    if let Some(id) = remove {
                        markup.remove_layer(id);
                    }
                });
        },
    );
}

// ---------------------------------------------------------------------------
// Selected annotation editor
// ---------------------------------------------------------------------------

/// Compact top-left card for the selected annotation: edit label text and
/// badge number (callout), apply, or delete.
pub fn ui_selection_editor(ui: &mut Ui, p: &Palette, canvas: Rect, markup: &mut StillMarkup) {
    if markup.tool != Tool::Select {
        return;
    }
    let Some(id) = markup.selected else {
        return;
    };
    markup.ensure_edit_buffers();
    let Some(ann) = markup.doc.annotation(id).cloned() else {
        return;
    };
    let rect = editor_geom(canvas);
    let mut text = markup.edit_text.clone();
    let mut badge = markup.edit_badge.clone();
    let mut apply = false;
    let mut delete = false;
    let mut picked_color: Option<[u8; 3]> = None;
    let mut trim_start = false;
    let mut trim_end = false;
    let is_callout = matches!(ann.kind, AnnotationKind::Callout { .. });
    let supports_text = ann.kind.supports_text();
    let is_trace = matches!(ann.kind, AnnotationKind::Trace { .. });

    ui.scope_builder(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::top_down(Align::Min)),
        |ui| {
            Frame::new()
                .fill(alpha(CHIP_BG, 242))
                .stroke(Stroke::new(1.0, alpha(ACCENT, 150)))
                .corner_radius(10)
                .inner_margin(Margin::same(9))
                .show(ui, |ui| {
                    ui.set_width((rect.width() - 18.0).max(120.0));
                    ui.horizontal(|ui| {
                        let title = match ann.badge {
                            Some(b) if is_callout => {
                                format!("Selected · {} #{}", ann.type_name(), b)
                            }
                            _ => format!("Selected · {}", ann.type_name()),
                        };
                        ui.label(RichText::new(title).size(10.5).strong().color(CANVAS_TEXT));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let del_tip = if is_trace && markup.selected_trace_vertex.is_some() {
                                "Remove selected point (Del)"
                            } else {
                                "Delete selected mark (Del)"
                            };
                            if small_text_button(ui, p, "Delete", del_tip).clicked() {
                                delete = true;
                            }
                        });
                    });
                    ui.add_space(2.0);
                    if is_trace {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing = vec2(5.0, 0.0);
                            ui.label(RichText::new("Ink").size(10.0).color(p.text_dim));
                            for (i, rgb) in TRACE_PALETTE.iter().enumerate() {
                                let (rect, resp) =
                                    ui.allocate_exact_size(Vec2::splat(16.0), Sense::click());
                                let col = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
                                ui.painter().rect_filled(rect, CornerRadius::same(4), col);
                                ui.painter().rect_stroke(
                                    rect,
                                    CornerRadius::same(4),
                                    Stroke::new(1.0, alpha(Color32::from_white_alpha(255), 60)),
                                    StrokeKind::Inside,
                                );
                                if ann.color == *rgb {
                                    ui.painter().rect_stroke(
                                        rect.expand(2.0),
                                        CornerRadius::same(5),
                                        Stroke::new(1.6, ACCENT),
                                        StrokeKind::Outside,
                                    );
                                }
                                let tip = format!(
                                    "{} · {}",
                                    TRACE_PALETTE_NAMES[i],
                                    trace_ink_hex(*rgb)
                                );
                                if resp.on_hover_text(tip).clicked() {
                                    picked_color = Some(*rgb);
                                }
                            }
                        });
                        ui.add_space(4.0);
                        let points_len = match &ann.kind {
                            AnnotationKind::Trace { points } => points.len(),
                            _ => 0,
                        };
                        let locked = markup
                            .doc
                            .layer(ann.layer_id)
                            .map(|l| l.locked)
                            .unwrap_or(false);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing = vec2(5.0, 0.0);
                            ui.label(
                                RichText::new(format!("Points: {points_len}"))
                                    .size(10.0)
                                    .color(p.text_dim),
                            );
                            ui.add_space(4.0);
                            let start_tip = if points_len <= 2 {
                                "Remove the first point (trim trace start; removes a 2-point trace)"
                            } else {
                                "Remove the first point (trim trace start)"
                            };
                            let end_tip = if points_len <= 2 {
                                "Remove the last point (trim trace end; removes a 2-point trace)"
                            } else {
                                "Remove the last point (trim trace end)"
                            };
                            let start_btn = ui
                                .add_enabled(
                                    !locked,
                                    Button::new(RichText::new("− Start").size(10.0).color(p.text_dim))
                                        .fill(p.raised)
                                        .stroke(Stroke::new(1.0, p.line_soft))
                                        .corner_radius(5)
                                        .min_size(vec2(0.0, 20.0)),
                                )
                                .on_hover_text(start_tip)
                                .on_disabled_hover_text("Layer is locked");
                            if start_btn.clicked() {
                                trim_start = true;
                            }
                            let end_btn = ui
                                .add_enabled(
                                    !locked,
                                    Button::new(RichText::new("− End").size(10.0).color(p.text_dim))
                                        .fill(p.raised)
                                        .stroke(Stroke::new(1.0, p.line_soft))
                                        .corner_radius(5)
                                        .min_size(vec2(0.0, 20.0)),
                                )
                                .on_hover_text(end_tip)
                                .on_disabled_hover_text("Layer is locked");
                            if end_btn.clicked() {
                                trim_end = true;
                            }
                        });
                        if let Some(v) = markup.selected_trace_vertex {
                            if v < points_len {
                                ui.label(
                                    RichText::new(format!(
                                        "Point {} of {points_len} selected · Delete removes it",
                                        v + 1
                                    ))
                                    .size(9.5)
                                    .color(p.text_dim),
                                );
                            }
                        }
                        ui.label(
                            RichText::new("Drag any point on the canvas to move it")
                                .size(9.5)
                                .color(p.text_faint),
                        );
                        ui.add_space(2.0);
                    }
                    if supports_text {
                        let resp = ui.add(
                            TextEdit::singleline(&mut text)
                                .id(egui::Id::unique(("om_still_edit_text", id)))
                                .desired_width(f32::INFINITY)
                                .hint_text("Label")
                                .font(FontId::new(11.5, FontFamily::Proportional))
                                .text_color(CANVAS_TEXT),
                        );
                        if resp.lost_focus() {
                            apply = true;
                        }
                    }
                    if !is_trace {
                        ui.horizontal(|ui| {
                            if is_callout {
                                ui.label(RichText::new("Badge").size(10.0).color(p.text_dim));
                                let brep = ui.add(
                                    TextEdit::singleline(&mut badge)
                                        .id(egui::Id::unique(("om_still_edit_badge", id)))
                                        .desired_width(48.0)
                                        .font(FontId::new(11.0, FontFamily::Proportional))
                                        .text_color(CANVAS_TEXT),
                                );
                                if brep.lost_focus() {
                                    apply = true;
                                }
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if small_text_button(ui, p, "Apply", "Apply label/badge edits (Enter)")
                                    .clicked()
                                {
                                    apply = true;
                                }
                            });
                        });
                    }
                });
        },
    );

    markup.edit_text = text;
    markup.edit_badge = badge;
    if let Some(rgb) = picked_color {
        markup.recolor_selected(rgb);
    }
    if trim_start {
        markup.trim_selected_trace_start();
    } else if trim_end {
        markup.trim_selected_trace_end();
    } else if delete {
        markup.delete_selected();
    } else if apply {
        markup.apply_edit_buffers();
    }
}

// ---------------------------------------------------------------------------
// Inline label editor (callout / text)
// ---------------------------------------------------------------------------

/// Floating inline label editor anchored next to the callout/text annotation,
/// matching the live canvas behavior (Enter commits, Esc ends/returns Select).
pub fn ui_text_entry(
    ctx: &Context,
    tr: &StillTransform,
    canvas: Rect,
    markup: &mut StillMarkup,
) {
    let Some(entry) = markup.text_entry.clone() else {
        return;
    };
    let Some(ann) = markup.doc.annotation(entry.annotation_id).cloned() else {
        markup.text_entry = None;
        return;
    };
    let anchor_pos = match &ann.kind {
        AnnotationKind::Callout {
            anchor,
            label_offset,
        } => tr.full_to_screen([anchor[0] + label_offset[0], anchor[1] + label_offset[1]]),
        AnnotationKind::Text { pos } => tr.full_to_screen(*pos),
        _ => return,
    };
    let x = anchor_pos.x.clamp(
        canvas.left() + 100.0,
        (canvas.right() - 100.0).max(canvas.left() + 100.0),
    );
    let y = anchor_pos.y.clamp(
        canvas.top() + 18.0,
        (canvas.bottom() - 18.0).max(canvas.top() + 18.0),
    );

    let mut buffer = entry.buffer.clone();
    let mut commit = false;
    let mut cancel = false;
    let label = if entry.chain {
        format!("#{} label — Enter next · Esc end", ann.badge.unwrap_or(0))
    } else if markup.tool == Tool::Select {
        "Edit label — Enter commits · Esc ends".to_string()
    } else {
        "Text — Enter commits · Esc ends".to_string()
    };

    egui::Area::new(egui::Id::unique("om_still_inline_label"))
        .order(Order::Foreground)
        .fixed_pos(pos2(x - 88.0, y - 16.0))
        .show(ctx, |ui| {
            Frame::new()
                .fill(alpha(CHIP_BG, 245))
                .stroke(Stroke::new(1.0, alpha(ACCENT, 180)))
                .corner_radius(8)
                .inner_margin(Margin::symmetric(8, 6))
                .show(ui, |ui| {
                    ui.set_width(176.0);
                    ui.label(
                        RichText::new(label)
                            .size(9.5)
                            .color(Color32::from_rgb(0xA3, 0xA9, 0xB0)),
                    );
                    let resp = ui.add(
                        TextEdit::singleline(&mut buffer)
                            .id(egui::Id::unique("om_still_inline_label_edit"))
                            .desired_width(164.0)
                            .hint_text("Label (optional)")
                            .font(FontId::new(12.5, FontFamily::Proportional))
                            .text_color(CANVAS_TEXT),
                    );
                    if entry.first_frame {
                        resp.request_focus();
                    } else {
                        let enter = ctx.input(|i| i.key_pressed(Key::Enter));
                        let esc = ctx.input(|i| i.key_pressed(Key::Escape));
                        if resp.has_focus() && esc {
                            cancel = true;
                        } else if resp.lost_focus() && enter {
                            commit = true;
                        } else if resp.lost_focus() {
                            // Clicked elsewhere: keep what was typed.
                            commit = true;
                        }
                    }
                });
        });

    if let Some(e) = markup.text_entry.as_mut() {
        e.first_frame = false;
        if e.buffer != buffer {
            e.buffer = buffer;
        }
    }
    if commit || cancel {
        // Esc commits the typed label and ends the chain / returns to Select.
        markup.commit_text_entry();
        if cancel {
            markup.tool = Tool::Select;
            markup.pending = CanvasPending::None;
        }
    }
}

/// Render all floating markup UI for a still viewer canvas: hint chip, toolbar,
/// layers panel, selected-mark editor and the inline label editor. Returns the
/// toolbar events (CSV export) for the caller to handle with app state.
#[allow(clippy::too_many_arguments)]
pub fn ui_still_overlay(
    ui: &mut Ui,
    p: &Palette,
    canvas: Rect,
    preview_dims: [u32; 2],
    full_dims: [u32; 2],
    zoom: f32,
    pan_x: f32,
    pan_y: f32,
    markup: &mut StillMarkup,
) -> StillToolbarEvents {
    let tr = StillTransform::new(
        canvas,
        vec2(pan_x, pan_y),
        preview_dims,
        full_dims,
        zoom,
    );
    let ctx = ui.ctx().clone();
    let painter = ui.painter_at(canvas);
    paint_hint(&painter, canvas, markup);
    let events = ui_toolbar(ui, p, canvas, markup);
    ui_trace_hud(ui, canvas, markup);
    ui_layers_panel(ui, p, canvas, markup);
    ui_selection_editor(ui, p, canvas, markup);
    ui_text_entry(&ctx, &tr, canvas, markup);
    // The overlay widgets were placed with explicit rects; leave the parent
    // layout cursor at the canvas bottom so the caption stays below the canvas
    // instead of drifting up into the floating toolbar/HUD.
    ui.advance_cursor_after_rect(canvas);
    events
}
