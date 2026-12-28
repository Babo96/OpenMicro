//! Placeholder panels for rail tabs and the Analysis workspace. These show the
//! intended structure with disabled content so later lanes can drop real
//! implementations in without moving the layout around.

use eframe::egui::{self, pos2, vec2, Align, Align2, FontFamily, FontId, Layout, RichText, Sense, Ui};

use crate::app::OpenMicroApp;
use crate::icons::{self, Icon};
use crate::theme::{self, alpha, Palette};
use crate::widgets;

impl OpenMicroApp {
    /// Layers rail tab: background + overlay layers (marking/measure counts are live).
    pub fn ui_layers_placeholder(&mut self, ui: &mut Ui) {
        let p = self.palette();
        ui.add_space(4.0);
        theme::section_label(ui, &p, "Layers");
        ui.add_space(2.0);
        let calipers = self.calipers.len();
        layer_row(ui, &p, Icon::Camera, "Background", "Camera live · locked", true, p.text_dim);
        layer_row(ui, &p, Icon::Callout, "Markings", "0 objects · tools in M2", true, p.text_dim);
        layer_row(
            ui,
            &p,
            Icon::Caliper,
            "Measurements",
            &format!("{calipers} caliper{} · px", if calipers == 1 { "" } else { "s" }),
            true,
            p.text_dim,
        );
        ui.add_space(10.0);
        ui.label(
            RichText::new("Layers are ordered top to bottom. Eye/lock toggles, reordering and per-net layers arrive with the annotation milestone.")
                .size(11.0)
                .color(p.text_faint),
        );
    }

    /// Measurements rail tab: quick summary of the calipers on the canvas.
    pub fn ui_measures_placeholder(&mut self, ui: &mut Ui) {
        let p = self.palette();
        ui.add_space(4.0);
        theme::section_label(ui, &p, "Measurements");
        ui.add_space(2.0);
        if self.calipers.is_empty() {
            theme::card(&p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("No measurements yet").size(12.5).color(p.text_dim));
                ui.add_space(2.0);
                ui.label(
                    RichText::new("Pick Quick Caliper (M) in the floating toolbar, then click two points on the image. Values read in pixels until calibration is set.")
                        .size(11.0)
                        .color(p.text_faint),
                );
            });
            return;
        }
        let rows: Vec<(usize, f32)> = self
            .calipers
            .iter()
            .enumerate()
            .map(|(i, c)| (i + 1, c.length_px()))
            .collect();
        theme::card(&p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            for (n, len) in &rows {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("#{n}")).size(11.5).monospace().color(p.text_faint));
                    ui.label(RichText::new("Distance").size(12.0).color(p.text_dim));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("{len:.1} px"))
                                .size(12.0)
                                .monospace()
                                .color(p.text),
                        );
                    });
                });
            }
        });
        ui.add_space(8.0);
        ui.label(
            RichText::new("Full geometry, tolerance verdicts and calibrated units live in the Measurements dock.")
                .size(11.0)
                .color(p.text_faint),
        );
    }

    /// History rail tab: undo/redo is not wired yet.
    pub fn ui_history_placeholder(&mut self, ui: &mut Ui) {
        let p = self.palette();
        ui.add_space(4.0);
        theme::card(&p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("History — coming soon").size(12.5).strong().color(p.text));
            ui.add_space(2.0);
            ui.label(
                RichText::new("Every snap, measurement edit and processing apply will be listed here with true undo/redo and copy-to-new-document.")
                    .size(11.0)
                    .color(p.text_faint),
            );
        });
        ui.add_space(10.0);
        for text in ["No history yet", "Undo ⌘Z · Redo ⇧⌘Z"] {
            let color = p.text_faint;
            ui.label(RichText::new(text).size(11.0).color(color));
        }
    }

    /// Right inspector in the Analysis workspace: preview of an EDF operator panel.
    pub fn ui_process_placeholder(&mut self, ui: &mut Ui) {
        let p = self.palette();
        ui.add_space(4.0);
        theme::section_label(ui, &p, "Operator");
        ui.add_space(2.0);
        theme::card(&p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new("EDF").size(13.0).strong().color(p.text));
                ui.label(
                    RichText::new("Extended Depth of Field")
                        .size(11.0)
                        .color(p.text_dim),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    theme::chip(ui, "soon", p.text_faint, p.hover);
                });
            });
            ui.add_space(2.0);
            ui.label(
                RichText::new("Focus stacking: merge frames taken at different focus distances into one sharp composite. The operator panel becomes live with the om-image staging milestone.")
                    .size(11.0)
                    .color(p.text_faint),
            );
        });
        ui.add_space(12.0);
        theme::section_label(ui, &p, "Inputs");
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Frames").size(11.5).color(p.text_dim));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new("12 frames (placeholder)").size(11.0).monospace().color(p.text_faint));
            });
        });
        ui.horizontal(|ui| {
            ui.label(RichText::new("Method").size(11.5).color(p.text_dim));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new("Depth map · pyramid").size(11.0).monospace().color(p.text_faint));
            });
        });
        ui.add_space(12.0);
        theme::section_label(ui, &p, "Parameters");
        ui.add_space(2.0);
        widgets::disabled_slider_row(ui, &p, "Alignment", 0.8);
        widgets::disabled_slider_row(ui, &p, "Depth contrast", 0.55);
        widgets::disabled_slider_row(ui, &p, "Edge feather", 0.3);
        ui.add_space(12.0);
        let w = (ui.available_width() - 12.0) / 3.0;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 0.0);
            let _ = widgets::action_button(ui, &p, Icon::Play, "Preview", None, false, false, false, w);
            let _ = widgets::action_button(ui, &p, Icon::Close, "Cancel", None, false, true, false, w);
            let _ = widgets::action_button(ui, &p, Icon::Check, "Apply", None, false, false, false, w);
        });
        ui.add_space(8.0);
        ui.label(
            RichText::new("Analysis mode is a placeholder workspace: Library on the left, active operator here, live preview on the canvas.")
                .size(11.0)
                .color(p.text_faint),
        );
    }
}

/// One layer row: icon, name, subtitle and an eye glyph.
fn layer_row(
    ui: &mut Ui,
    p: &Palette,
    icon: Icon,
    name: &str,
    subtitle: &str,
    visible: bool,
    color: egui::Color32,
) {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::hover());
    let hovered = resp.hovered();
    if hovered {
        ui.painter().rect_filled(rect, egui::CornerRadius::same(6), p.hover);
    }
    let painter = ui.painter();
    icons::paint(
        painter,
        egui::Rect::from_min_size(pos2(rect.left() + 8.0, rect.top() + 10.0), vec2(18.0, 18.0)),
        icon,
        if hovered { p.text } else { p.text_dim },
        1.5,
    );
    painter.text(
        pos2(rect.left() + 34.0, rect.top() + 9.0),
        Align2::LEFT_TOP,
        name,
        FontId::new(12.5, FontFamily::Proportional),
        p.text,
    );
    painter.text(
        pos2(rect.left() + 34.0, rect.top() + 25.0),
        Align2::LEFT_TOP,
        subtitle,
        FontId::new(10.5, FontFamily::Proportional),
        color,
    );
    icons::paint(
        painter,
        egui::Rect::from_min_size(pos2(rect.right() - 28.0, rect.top() + 12.0), vec2(16.0, 16.0)),
        Icon::Eye,
        if visible { p.text_dim } else { alpha(p.text_faint, 110) },
        1.4,
    );
}
