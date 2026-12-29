//! Canvas side of the marking / measurement workflow: pointer interaction,
//! overlay painting (annotations, calipers, pending gestures) and the inline
//! label editor.

use eframe::egui::{
    self, pos2, vec2, Align2, Color32, CornerRadius, FontFamily, FontId, Frame, Key, Margin, Order,
    Painter, PointerButton, Pos2, Rect, Response, Stroke, StrokeKind, TextEdit, Vec2,
};

use om_annotate::AnnotationKind;
use om_core::frame::PixelFormat;
use om_measure::{distance_px, MeasurementKind, Verdict};

use crate::app::OpenMicroApp;
use crate::icons::{self, Icon};
use crate::marking::{
    annotation_bounds, default_callout_offset, detect_live_auto_trace, format_px_value,
    hit_annotation, hit_measurement, ink_color, paint_trace_vertex_handles, segment_readout,
    snap_trace_point, verdict_color, verdict_text, CanvasPending, CanvasTarget, LiveAutoTraceError,
    Tool, TraceSnap, ViewTransform, ACCENT,
};
use crate::theme::alpha;
use crate::widgets::{self, ToastKind};

const CHIP_BG: Color32 = Color32::from_rgb(0x15, 0x17, 0x1A);
const CANVAS_TEXT: Color32 = Color32::from_rgb(0xEC, 0xEE, 0xF0);

fn keyline() -> Color32 {
    Color32::from_black_alpha(150)
}

fn cyan() -> Color32 {
    Color32::from_rgb(0x5A, 0xD1, 0xE6)
}

fn pass_green() -> Color32 {
    Color32::from_rgb(0x6F, 0xDD, 0x9A)
}

impl OpenMicroApp {
    // -----------------------------------------------------------------------
    // Pointer input
    // -----------------------------------------------------------------------

    /// Process canvas clicks/drags for the active tool. Returns `true` when the
    /// primary-button drag belongs to a draw tool (so the canvas must not pan).
    pub fn canvas_tool_input(
        &mut self,
        response: &Response,
        tr: ViewTransform,
        dims: [u32; 2],
        pointer: Option<Pos2>,
        target: CanvasTarget,
    ) -> bool {
        let over_ui = pointer
            .map(|p| {
                self.mark.overlay_blocks.iter().any(|r| r.contains(p))
                    || self
                        .mark
                        .calib_window_rect(target)
                        .map(|r| r.contains(p))
                        .unwrap_or(false)
            })
            .unwrap_or(false);
        let mut consumed = false;
        let (shift, alt) = response
            .ctx
            .input(|i| (i.modifiers.shift, i.modifiers.alt));

        // Continue hover (Idle Trace tool): nearest visible/unlocked endpoint.
        if self.mark.tool == Tool::Trace && !over_ui && !self.mark.calib_picking {
            let p_img = pointer
                .filter(|p| tr.img_rect.contains(*p))
                .map(|p| tr.screen_to_image(p));
            let tol = tr.screen_len_to_image(8.0).max(0.01);
            self.mark.update_trace_hover(p_img, tol);
        } else {
            self.mark.trace_hover = None;
        }

        let draw_tool = self.mark.tool.uses_drag() && !self.mark.calib_picking;
        if draw_tool {
            if response.drag_started_by(PointerButton::Primary) && !over_ui {
                if let Some(pos) = response.interact_pointer_pos() {
                    let p = tr.screen_to_image_clamped(pos, dims);
                    self.mark.pending = match self.mark.tool {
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
            }
            if response.dragged_by(PointerButton::Primary)
                && matches!(
                    self.mark.pending,
                    CanvasPending::DragRect { .. } | CanvasPending::DragArrow { .. }
                )
            {
                consumed = true;
                if let Some(pos) = response.interact_pointer_pos() {
                    let p = tr.screen_to_image_clamped(pos, dims);
                    match &mut self.mark.pending {
                        CanvasPending::DragRect { current, .. }
                        | CanvasPending::DragArrow { current, .. } => *current = p,
                        _ => {}
                    }
                }
            }
            if response.drag_stopped_by(PointerButton::Primary)
                && matches!(
                    self.mark.pending,
                    CanvasPending::DragRect { .. } | CanvasPending::DragArrow { .. }
                )
            {
                self.finish_pending_drag(tr, dims);
                consumed = true;
            }
        }

        // Select mode: dragging a vertex of the selected editable trace moves
        // that point (and consumes the drag so the canvas does not pan).
        if self.mark.tool == Tool::Select && !self.mark.calib_picking {
            if response.drag_started_by(PointerButton::Primary) && !over_ui {
                if let Some(pos) = response.interact_pointer_pos() {
                    if tr.img_rect.contains(pos) {
                        if let Some(i) = self.mark.trace_vertex_at_screen(
                            pos,
                            |p| tr.image_to_screen(p),
                            10.0,
                        ) {
                            self.mark.trace_drag_start(i);
                        }
                    }
                }
            }
            if response.dragged_by(PointerButton::Primary) && self.mark.trace_drag.is_some() {
                consumed = true;
                if let Some(pos) = response.interact_pointer_pos() {
                    let p = tr.screen_to_image_clamped(pos, dims);
                    self.mark.trace_drag_update(p);
                }
            }
            if response.drag_stopped_by(PointerButton::Primary) && self.mark.trace_drag.is_some() {
                self.mark.trace_drag_finish();
                consumed = true;
            }
        }

        // Double-click while Trace is armed finishes the open path (never adds a
        // duplicate vertex); Auto trace consumes it so the second click of a
        // double-click never adds a duplicate or triggers another action.
        if response.double_clicked()
            && matches!(self.mark.tool, Tool::Trace | Tool::AutoTrace)
        {
            if self.mark.tool == Tool::Trace && !over_ui {
                if let Some(pos) = response.interact_pointer_pos() {
                    if tr.img_rect.contains(pos) {
                        self.mark.finish_trace_path();
                    }
                }
            }
            consumed = true;
        } else if response.clicked() {
            if let Some(pos) = response.interact_pointer_pos() {
                if !over_ui {
                    self.canvas_click_at(pos, tr, dims, shift, alt, target);
                }
            }
        }
        consumed
    }

    fn finish_pending_drag(&mut self, tr: ViewTransform, dims: [u32; 2]) {
        let pending = std::mem::take(&mut self.mark.pending);
        let min = tr.screen_len_to_image(4.0).max(0.5);
        match pending {
            CanvasPending::DragRect { start, current } => {
                let x = start[0].min(current[0]);
                let y = start[1].min(current[1]);
                let w = (current[0] - start[0]).abs();
                let h = (current[1] - start[1]).abs();
                if w >= min && h >= min {
                    let id = self.mark.annotations.add_highlight_rect([x, y, w, h]);
                    self.mark.select_annotation(id);
                }
            }
            CanvasPending::DragArrow { start, current } => {
                if distance_px(start, current) >= f64::from(min) {
                    let id = self.mark.annotations.add_arrow(start, current);
                    self.mark.select_annotation(id);
                }
            }
            other => {
                // Nothing else should be pending here; keep calibration picks.
                if matches!(other, CanvasPending::CalibrationFirst { .. }) {
                    self.mark.pending = other;
                }
            }
        }
        let _ = dims;
    }

    /// A plain click on the canvas at screen position `pos`.
    pub fn canvas_click_at(
        &mut self,
        pos: Pos2,
        tr: ViewTransform,
        dims: [u32; 2],
        shift: bool,
        alt: bool,
        target: CanvasTarget,
    ) {
        let p = tr.screen_to_image_clamped(pos, dims);
        let inside = tr.img_rect.contains(pos);

        // An open inline label swallows the first click (commits it).
        if self.mark.text_entry.is_some() {
            self.mark.commit_text_entry();
            return;
        }

        // Calibration wizard: two clicks pick the known length.
        if self.mark.calib_picking {
            if inside {
                self.calibration_pick(p);
            }
            return;
        }

        match self.mark.tool {
            Tool::Select => {
                if !inside {
                    self.mark.clear_selection();
                    return;
                }
                // Clicking a vertex of the selected editable trace selects
                // that point without clearing the selection; clicking
                // anywhere else clears the vertex selection and continues
                // with normal body hit-testing.
                if self
                    .mark
                    .pick_selected_trace_vertex(pos, |p| tr.image_to_screen(p), 10.0)
                {
                    return;
                }
                let tol = tr.screen_len_to_image(10.0).max(0.01);
                if let Some(id) = self
                    .mark
                    .annotations
                    .visible_annotations()
                    .filter(|a| hit_annotation(a, p, tol))
                    .map(|a| a.id)
                    .last()
                {
                    self.mark.select_annotation(id);
                    return;
                }
                if let Some(id) = self
                    .mark
                    .measurements
                    .measurements
                    .iter()
                    .filter(|m| hit_measurement(m, p, tol))
                    .map(|m| m.id)
                    .last()
                {
                    self.mark.select_measurement(id);
                    return;
                }
                self.mark.clear_selection();
            }
            Tool::Callout => {
                if !inside {
                    return;
                }
                let offset = default_callout_offset(tr.scale);
                let id = self.mark.annotations.add_callout(p, "", offset);
                self.mark.select_annotation(id);
                // Chain: after Enter the Callout tool stays armed for the next badge.
                self.mark.open_text_entry(id, true, target);
            }
            Tool::Text => {
                if !inside {
                    return;
                }
                let id = self.mark.annotations.add_text(p, "");
                self.mark.select_annotation(id);
                self.mark.open_text_entry(id, false, target);
            }
            Tool::Pin => {
                if !inside {
                    return;
                }
                let id = self.mark.annotations.add_pin(p);
                self.mark.select_annotation(id);
            }
            Tool::QuickCaliper => {
                if !inside {
                    return;
                }
                match self.mark.pending {
                    CanvasPending::CaliperFirst { p1 } => {
                        self.mark.pending = CanvasPending::None;
                        if let Some(id) = self.mark.commit_caliper(p1, p) {
                            tracing::debug!("caliper measurement #{id} committed");
                        }
                    }
                    _ => self.mark.pending = CanvasPending::CaliperFirst { p1: p },
                }
            }
            // Drag tools create nothing on a plain click.
            Tool::Highlight | Tool::Arrow => {}
            Tool::Trace => {
                if !inside {
                    return;
                }
                // While a Trace path is open, primary drags never pan (handled
                // in the canvas) and clicks only commit vertices here.
                let min = tr.screen_len_to_image(4.0).max(0.001);
                let _ = self.mark.trace_click_path(p, min, dims, shift, alt);
            }
            Tool::AutoTrace => {
                if !inside {
                    return;
                }
                let frame = self
                    .session
                    .displayed
                    .as_ref()
                    .filter(|f| f.format == PixelFormat::Rgba8)
                    .map(|f| (f.data.as_ref(), f.width, f.height));
                match detect_live_auto_trace(self.frozen, frame, p) {
                    Ok(found) => {
                        let segments = found.points.len().saturating_sub(1);
                        match self.mark.add_auto_trace(found.points) {
                            Some(_) => self.toast(
                                ToastKind::Success,
                                "Trace detected",
                                Some(format!(
                                    "{segments} segments · {:.0} px",
                                    found.length_px
                                )),
                            ),
                            None => self.toast(
                                ToastKind::Warning,
                                "No trace detected",
                                Some("Click on the centre of a copper trace".to_string()),
                            ),
                        }
                    }
                    Err(LiveAutoTraceError::Unfrozen) => self.toast(
                        ToastKind::Info,
                        "Freeze the live view to auto-trace",
                        Some("Press Space to freeze the frame, then click a trace.".to_string()),
                    ),
                    Err(LiveAutoTraceError::NoFrame) => self.toast(
                        ToastKind::Warning,
                        "No still frame available",
                        Some("Wait for the camera or freeze a frame.".to_string()),
                    ),
                    Err(LiveAutoTraceError::Detect(e)) => self.toast(
                        ToastKind::Warning,
                        "No trace detected",
                        Some(e.message().to_string()),
                    ),
                }
            }
        }
    }

    fn calibration_pick(&mut self, p: [f32; 2]) {
        match self.mark.pending {
            CanvasPending::CalibrationFirst { p1 } => {
                match self.mark.apply_two_point_calibration(p1, p) {
                    Ok(cal) => {
                        self.mark.pending = CanvasPending::None;
                        self.mark.calib_picking = false;
                        self.mark.calib_error = None;
                        self.calibration_applied(&cal);
                    }
                    Err(e) => {
                        // Keep pick mode armed so the user can simply click again.
                        self.mark.pending = CanvasPending::None;
                        self.mark.calib_error = Some(e);
                    }
                }
            }
            _ => {
                self.mark.pending = CanvasPending::CalibrationFirst { p1: p };
                self.mark.calib_error = None;
            }
        }
    }

    // -----------------------------------------------------------------------
    // Overlay painting
    // -----------------------------------------------------------------------

    /// Draw every visible annotation above the image using the view transform.
    pub fn paint_annotations(&self, painter: &Painter, tr: ViewTransform) {
        for ann in self.mark.annotations.visible_annotations() {
            let ink = ink_color(ann);
            let selected = self.mark.selected_annotation == Some(ann.id);
            let a = ann;

            // Selection outline (bounding box in screen space).
            if selected {
                if let Some(b) = annotation_bounds(a) {
                    let r = tr.image_rect_to_screen(b).expand(7.0);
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
                    let anchor_px = tr.image_to_screen(*anchor);
                    let label_img = [anchor[0] + label_offset[0], anchor[1] + label_offset[1]];
                    let label_pos = tr.image_to_screen(label_img);
                    let label = a.text.as_deref().unwrap_or("").trim();

                    // Leader line + label chip.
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

                    // Numbered badge: 18px ink circle with a dark digit.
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
                    let at = tr.image_to_screen(*pos);
                    let label = a.text.as_deref().unwrap_or("");
                    if label.trim().is_empty() {
                        // Empty text object: draw a dashed placeholder box.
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
                    let r = tr.image_rect_to_screen(*rect);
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
                    let c = tr.image_to_screen(*center);
                    let rx = radii[0].abs() * tr.scale;
                    let ry = radii[1].abs() * tr.scale;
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
                    let a_px = tr.image_to_screen(*from);
                    let b_px = tr.image_to_screen(*to);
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
                            tri.clone(),
                            ink,
                            Stroke::new(2.4, keyline()),
                        ));
                    }
                }
                AnnotationKind::Pin { pos } => {
                    let c = tr.image_to_screen(*pos);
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
                        let pts: Vec<Pos2> =
                            points.iter().map(|p| tr.image_to_screen(*p)).collect();
                        painter.add(egui::Shape::line(pts.clone(), Stroke::new(4.2, keyline())));
                        painter.add(egui::Shape::line(pts.clone(), Stroke::new(2.0, ink)));
                        for p in &pts {
                            painter.circle_filled(*p, 1.6, ink);
                        }
                    } else if let Some(p) = points.first() {
                        painter.circle_filled(tr.image_to_screen(*p), 2.5, ink);
                    }
                }
            }
        }

        // Vertex edit handles for the selected editable Trace (Select tool).
        if self.mark.tool == Tool::Select && !self.mark.calib_picking {
            if let Some((id, points)) = self.mark.selected_editable_trace() {
                let ink = self
                    .mark
                    .annotations
                    .annotation(id)
                    .map(ink_color)
                    .unwrap_or(ACCENT);
                paint_trace_vertex_handles(
                    painter,
                    &points,
                    |p| tr.image_to_screen(p),
                    self.mark.selected_trace_vertex,
                    ink,
                );
            }
        }
    }

    /// Draw all measurements as calibrated calipers with HUD value chips.
    pub fn paint_measurements(&self, painter: &Painter, tr: ViewTransform) {
        let live_dashed = !self.frozen;

        // Non-selected first so the selected caliper + chip draw on top.
        let mut order: Vec<&om_measure::Measurement> =
            self.mark.measurements.measurements.iter().collect();
        order.sort_by_key(|m| self.mark.selected_measurement == Some(m.id));

        for m in order {
            let ev = self.mark.evaluated(m);
            let pinned = self.mark.is_pinned(m.id);
            let selected = self.mark.selected_measurement == Some(m.id);
            let color = if selected { ACCENT } else { cyan() };

            match &m.kind {
                MeasurementKind::Distance { p1, p2 }
                | MeasurementKind::Width { p1, p2 }
                | MeasurementKind::Diameter { p1, p2 }
                | MeasurementKind::LineProfile { p1, p2 } => {
                    let a = tr.image_to_screen(*p1);
                    let b = tr.image_to_screen(*p2);
                    draw_caliper_line(painter, a, b, color, live_dashed, false);
                    let center = chip_center(a, b);
                    paint_value_chip(
                        painter,
                        center,
                        &ev.value_display,
                        ev.verdict,
                        color,
                        pinned,
                        selected,
                        false,
                    );
                }
                MeasurementKind::Angle { p1, vertex, p2 } => {
                    let a = tr.image_to_screen(*p1);
                    let v = tr.image_to_screen(*vertex);
                    let b = tr.image_to_screen(*p2);
                    draw_caliper_line(painter, v, a, color, live_dashed, true);
                    draw_caliper_line(painter, v, b, color, live_dashed, true);
                    // Small arc between the arms.
                    let r = 26.0_f32
                        .min((a - v).length() * 0.4)
                        .min((b - v).length() * 0.4);
                    if r > 4.0 {
                        let a1 = (a - v).angle();
                        let a2 = (b - v).angle();
                        let mut delta = a2 - a1;
                        while delta > std::f32::consts::PI {
                            delta -= std::f32::consts::TAU;
                        }
                        while delta < -std::f32::consts::PI {
                            delta += std::f32::consts::TAU;
                        }
                        let pts: Vec<Pos2> = (0..=16)
                            .map(|i| {
                                let ang = a1 + delta * i as f32 / 16.0;
                                pos2(v.x + r * ang.cos(), v.y + r * ang.sin())
                            })
                            .collect();
                        painter.add(egui::Shape::line(pts.clone(), Stroke::new(3.6, keyline())));
                        painter.add(egui::Shape::line(pts, Stroke::new(1.6, color)));
                    }
                    let dir = (a - v).normalized() + (b - v).normalized();
                    let dir = if dir.length() > 0.01 {
                        dir.normalized()
                    } else {
                        vec2(0.0, -1.0)
                    };
                    let center = v + dir * 44.0;
                    paint_value_chip(
                        painter,
                        center,
                        &ev.value_display,
                        ev.verdict,
                        color,
                        pinned,
                        selected,
                        false,
                    );
                }
                MeasurementKind::Point { p } => {
                    let c = tr.image_to_screen(*p);
                    painter.circle_stroke(c, 6.0, Stroke::new(3.6, keyline()));
                    painter.circle_stroke(c, 6.0, Stroke::new(1.6, color));
                    painter.line_segment(
                        [c - vec2(3.5, 0.0), c + vec2(3.5, 0.0)],
                        Stroke::new(1.4, color),
                    );
                    painter.line_segment(
                        [c - vec2(0.0, 3.5), c + vec2(0.0, 3.5)],
                        Stroke::new(1.4, color),
                    );
                }
            }
        }
    }

    /// Rubber bands and in-progress markers for the active gesture.
    pub fn paint_pending(
        &self,
        painter: &Painter,
        tr: ViewTransform,
        pointer: Option<Pos2>,
        dims: [u32; 2],
        shift: bool,
    ) {
        let ptr_img = pointer.map(|p| tr.screen_to_image(p));
        match &self.mark.pending {
            CanvasPending::None => {
                // Continue hover halo around a visible unlocked trace endpoint.
                if self.mark.tool == Tool::Trace {
                    if let Some(hit) = &self.mark.trace_hover {
                        let c = tr.image_to_screen(hit.endpoint);
                        let ink = Color32::from_rgb(hit.color[0], hit.color[1], hit.color[2]);
                        painter.circle_filled(c, 9.0, alpha(ink, 42));
                        painter.circle_stroke(c, 9.0, Stroke::new(2.0, alpha(ink, 235)));
                    }
                }
            }
            CanvasPending::DragRect { start, current } => {
                let r = tr.image_rect_to_screen([
                    start[0].min(current[0]),
                    start[1].min(current[1]),
                    (current[0] - start[0]).abs(),
                    (current[1] - start[1]).abs(),
                ]);
                let ink = self.active_ink();
                painter.rect_filled(r, CornerRadius::same(2), alpha(ink, 31));
                painter.rect_stroke(
                    r,
                    CornerRadius::same(2),
                    Stroke::new(1.6, cyan()),
                    StrokeKind::Middle,
                );
                let w = (current[0] - start[0]).abs();
                let h = (current[1] - start[1]).abs();
                paint_value_chip(
                    painter,
                    r.center() - vec2(0.0, 0.0),
                    &format!("{w:.0} × {h:.0} px"),
                    Verdict::Unset,
                    cyan(),
                    false,
                    false,
                    true,
                );
            }
            CanvasPending::DragArrow { start, current } => {
                let a = tr.image_to_screen(*start);
                let b = tr.image_to_screen(*current);
                draw_caliper_line(painter, a, b, cyan(), true, true);
            }
            CanvasPending::PathOpen {
                points,
                color,
                continue_id: _,
            } => {
                let ink = Color32::from_rgb(color[0], color[1], color[2]);
                let snap = self.mark.trace.snap;
                // Committed open legs + vertex markers.
                if points.len() >= 2 {
                    let pts: Vec<Pos2> =
                        points.iter().map(|p| tr.image_to_screen(*p)).collect();
                    painter.add(egui::Shape::line(pts, Stroke::new(4.2, keyline())));
                    let pts: Vec<Pos2> = points.iter().map(|p| tr.image_to_screen(*p)).collect();
                    painter.add(egui::Shape::line(pts, Stroke::new(2.0, ink)));
                }
                for p in points {
                    let sp = tr.image_to_screen(*p);
                    painter.circle_filled(sp, 2.6, keyline());
                    painter.circle_filled(sp, 1.7, ink);
                }
                // Rubber-band preview of the current snapped leg.
                if let (Some(ptr), Some(last)) = (pointer, points.last().copied()) {
                    let pointer_img = tr.screen_to_image_clamped(ptr, dims);
                    let preview = snap_trace_point(last, pointer_img, snap, shift, dims);
                    let free = shift || snap == TraceSnap::Free;
                    if distance_px(last, preview) > 1e-4 {
                        let a = tr.image_to_screen(last);
                        let b = tr.image_to_screen(preview);
                        painter.line_segment(
                            [a, b],
                            Stroke::new(4.2, alpha(keyline(), 98)),
                        );
                        painter.line_segment([a, b], Stroke::new(2.0, alpha(ink, 166)));
                    }
                    let end = tr.image_to_screen(preview);
                    painter.circle_filled(end, 3.0, alpha(ink, 180));
                    let ring = if free {
                        alpha(Color32::from_rgb(0xA3, 0xA9, 0xB0), 190)
                    } else {
                        ACCENT
                    };
                    painter.circle_stroke(end, 6.0, Stroke::new(1.8, ring));
                    let mode_eff = if shift { TraceSnap::Free } else { snap };
                    let min_len = tr.screen_len_to_image(4.0);
                    if let Some(text) = segment_readout(
                        last,
                        preview,
                        mode_eff,
                        self.mark.calibration.as_ref(),
                        self.mark.display_unit,
                        min_len,
                    ) {
                        paint_readout_chip(painter, ptr, &text, ink);
                    }
                }
            }
            CanvasPending::CaliperFirst { p1 } => {
                let a = tr.image_to_screen(*p1);
                painter.circle_filled(a, 5.2, alpha(Color32::from_black_alpha(255), 150));
                painter.circle_filled(a, 3.4, cyan());
                painter.circle_stroke(a, 8.0, Stroke::new(1.2, alpha(cyan(), 170)));
                if let (Some(ptr), Some(pi)) = (pointer, ptr_img) {
                    draw_caliper_line(painter, a, ptr, cyan(), true, false);
                    let px = distance_px(*p1, pi);
                    let text =
                        format_px_value(px, self.mark.calibration.as_ref(), self.mark.display_unit);
                    paint_value_chip(
                        painter,
                        chip_center(a, ptr),
                        &text,
                        Verdict::Unset,
                        cyan(),
                        false,
                        false,
                        true,
                    );
                }
            }
            CanvasPending::CalibrationFirst { p1 } => {
                let a = tr.image_to_screen(*p1);
                let green = pass_green();
                painter.circle_filled(a, 5.4, alpha(Color32::from_black_alpha(255), 160));
                painter.circle_filled(a, 3.6, green);
                painter.circle_stroke(a, 8.4, Stroke::new(1.2, alpha(green, 180)));
                if let (Some(ptr), Some(pi)) = (pointer, ptr_img) {
                    draw_caliper_line(painter, a, ptr, green, true, false);
                    let px = distance_px(*p1, pi);
                    let text = format!(
                        "{} {} · {:.1} px",
                        self.mark.calib_known.trim(),
                        self.mark.calib_unit.symbol(),
                        px
                    );
                    paint_value_chip(
                        painter,
                        chip_center(a, ptr),
                        &text,
                        Verdict::Unset,
                        green,
                        false,
                        false,
                        true,
                    );
                }
            }
        }
    }

    /// Ink of the active layer (preview colour for in-progress geometry).
    fn active_ink(&self) -> Color32 {
        self.mark
            .annotations
            .active_layer_id
            .and_then(|id| self.mark.annotations.layer(id))
            .map(|l| Color32::from_rgb(l.color[0], l.color[1], l.color[2]))
            .unwrap_or(Color32::from_rgb(0xF4, 0xF1, 0xEA))
    }

    /// Inline label editor anchored next to the callout/text being placed.
    /// Only the viewport that owns the entry (`text_entry_view`) renders and
    /// focuses the floating editor; the other viewport still paints the live
    /// text preview from the shared document.
    pub fn ui_text_entry(
        &mut self,
        ctx: &egui::Context,
        tr: ViewTransform,
        canvas: Rect,
        target: CanvasTarget,
    ) {
        if self.mark.text_entry_view != target {
            return;
        }
        let Some(entry) = self.mark.text_entry.clone() else {
            return;
        };
        let Some(ann) = self
            .mark
            .annotations
            .annotation(entry.annotation_id)
            .cloned()
        else {
            self.mark.text_entry = None;
            return;
        };
        let anchor_pos = match &ann.kind {
            AnnotationKind::Callout {
                anchor,
                label_offset,
            } => tr.image_to_screen([anchor[0] + label_offset[0], anchor[1] + label_offset[1]]),
            AnnotationKind::Text { pos } => tr.image_to_screen(*pos),
            _ => return,
        };
        // Keep the field inside the canvas.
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
        } else {
            "Text — Enter commits · Esc ends".to_string()
        };

        egui::Area::new(egui::Id::unique("om_inline_label"))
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
                            egui::RichText::new(label)
                                .size(9.5)
                                .color(Color32::from_rgb(0xA3, 0xA9, 0xB0)),
                        );
                        let resp = ui.add(
                            TextEdit::singleline(&mut buffer)
                                .id(egui::Id::unique("om_inline_label_edit"))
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

        if let Some(e) = self.mark.text_entry.as_mut() {
            e.first_frame = false;
            if e.buffer != buffer {
                e.buffer = buffer.clone();
                // Live preview: reflect typing in the annotation's text.
                if !commit && !cancel {
                    if let Some(a) = self
                        .mark
                        .annotations
                        .layers
                        .iter_mut()
                        .flat_map(|l| l.annotations.iter_mut())
                        .find(|a| a.id == entry.annotation_id)
                    {
                        a.text = Some(buffer.trim().to_string());
                    }
                }
            }
        }
        if commit || cancel {
            // commit_text_entry writes the buffer through the undo-aware API.
            self.mark.commit_text_entry();
            if cancel {
                self.mark.tool = Tool::Select;
                self.mark.pending = CanvasPending::None;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Painted helpers
// ---------------------------------------------------------------------------

/// Trace readout chip: small dark pill placed 14 px up-right of the cursor,
/// clamped to the canvas. Returns the painted rectangle.
pub fn paint_readout_chip(painter: &Painter, cursor: Pos2, text: &str, color: Color32) -> Rect {
    let galley = painter.layout_no_wrap(
        text.to_owned(),
        FontId::new(10.5, FontFamily::Monospace),
        color,
    );
    let size = galley.size() + vec2(12.0, 8.0);
    let clip = painter.clip_rect();
    let mut min = pos2(cursor.x + 14.0, cursor.y - 14.0 - size.y);
    min.x = min.x.clamp(clip.left() + 4.0, (clip.right() - size.x - 4.0).max(clip.left() + 4.0));
    min.y = min.y.clamp(clip.top() + 4.0, (clip.bottom() - size.y - 4.0).max(clip.top() + 4.0));
    let rect = Rect::from_min_size(min, size);
    painter.rect_filled(rect, CornerRadius::same(5), alpha(CHIP_BG, 238));
    painter.rect_stroke(
        rect,
        CornerRadius::same(5),
        Stroke::new(1.0, alpha(color, 170)),
        StrokeKind::Inside,
    );
    painter.galley(pos2(rect.left() + 6.0, rect.top() + 4.0), galley, color);
    rect
}

/// Midpoint chip anchor, offset perpendicular to the line (preferring "above").
fn chip_center(a: Pos2, b: Pos2) -> Pos2 {
    let mid = a + (b - a) * 0.5;
    let dir = (b - a).normalized();
    if !dir.x.is_finite() || !dir.y.is_finite() {
        return mid;
    }
    let mut perp = vec2(-dir.y, dir.x);
    if perp.y > 0.0 {
        perp = -perp;
    }
    mid + perp * 18.0
}

fn draw_caliper_line(
    painter: &Painter,
    a: Pos2,
    b: Pos2,
    color: Color32,
    dashed: bool,
    pending: bool,
) {
    painter.line_segment([a, b], Stroke::new(4.4, keyline()));
    let main = Stroke::new(1.8, color);
    if dashed {
        widgets::dashed_line(painter, a, b, 7.0, 5.0, main);
    } else {
        painter.line_segment([a, b], main);
    }
    for pt in [a, b] {
        painter.circle_filled(pt, 5.2, alpha(Color32::from_black_alpha(255), 150));
        painter.circle_filled(pt, 3.4, color);
        if pending {
            painter.circle_stroke(pt, 6.4, Stroke::new(1.0, alpha(color, 150)));
        }
    }
}

/// HUD chip with value + unit, optional verdict (`✓ PASS` / `✕ FAIL`) and pin.
#[allow(clippy::too_many_arguments)]
fn paint_value_chip(
    painter: &Painter,
    center: Pos2,
    value: &str,
    verdict: Verdict,
    color: Color32,
    pinned: bool,
    selected: bool,
    pending: bool,
) -> Rect {
    let value_g = painter.layout_no_wrap(
        value.to_owned(),
        FontId::new(10.5, FontFamily::Monospace),
        color,
    );
    let verdict_info = verdict_color(verdict).map(|c| {
        let text = verdict_text(verdict);
        (
            c,
            verdict,
            painter.layout_no_wrap(
                text.to_owned(),
                FontId::new(9.5, FontFamily::Proportional),
                c,
            ),
        )
    });
    let pad_x = 6.0;
    let gap = 5.0;
    let mut w = pad_x * 2.0 + value_g.size().x;
    if let Some((_, _, vg)) = &verdict_info {
        w += gap + 1.0 + gap + 11.0 + 3.0 + vg.size().x;
    }
    if pinned {
        w += gap + 10.0;
    }
    let h = 20.0;
    let clip = painter.clip_rect();
    let half = w * 0.5 + 4.0;
    let cx = center.x.clamp(
        clip.left() + half,
        (clip.right() - half).max(clip.left() + half),
    );
    let cy = center.y.clamp(
        clip.top() + h * 0.5 + 4.0,
        (clip.bottom() - h * 0.5 - 4.0).max(clip.top() + h * 0.5 + 4.0),
    );
    let rect = Rect::from_center_size(pos2(cx, cy), vec2(w, h));
    painter.rect_filled(rect, CornerRadius::same(5), alpha(CHIP_BG, 238));
    let border = if selected {
        ACCENT
    } else {
        alpha(color, if pending { 110 } else { 170 })
    };
    painter.rect_stroke(
        rect,
        CornerRadius::same(5),
        Stroke::new(if selected { 1.5 } else { 1.0 }, border),
        StrokeKind::Inside,
    );
    let ty = rect.center().y;
    let mut x = rect.left() + pad_x;
    let vg_size = value_g.size();
    painter.galley(pos2(x, ty - vg_size.y * 0.5), value_g, color);
    x += vg_size.x;
    if let Some((vc, verdict, vg)) = verdict_info {
        let vs = vg.size();
        x += gap;
        painter.line_segment(
            [pos2(x, ty - 5.0), pos2(x, ty + 5.0)],
            Stroke::new(1.0, alpha(Color32::from_white_alpha(255), 40)),
        );
        x += 1.0 + gap;
        icons::paint(
            painter,
            Rect::from_center_size(pos2(x + 5.5, ty), Vec2::splat(11.0)),
            if verdict == Verdict::Pass {
                Icon::Check
            } else {
                Icon::Close
            },
            vc,
            1.9,
        );
        x += 11.0 + 3.0;
        painter.galley(pos2(x, ty - vs.y * 0.5), vg, vc);
        x += vs.x;
    }
    if pinned {
        x += gap;
        icons::paint(
            painter,
            Rect::from_center_size(pos2(x + 5.0, ty), Vec2::splat(11.0)),
            Icon::Pin,
            color,
            1.5,
        );
    }
    rect
}
