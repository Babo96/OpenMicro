//! Placeholder panels for rail tabs and the Analysis workspace. These show the
//! intended structure with disabled content so later lanes can drop real
//! implementations in without moving the layout around.

use eframe::egui::{self, vec2, Align, Layout, RichText, Sense, Ui};

use crate::app::OpenMicroApp;
use crate::icons::{self, Icon};
use crate::theme;
use crate::widgets;

impl OpenMicroApp {
    /// Layers rail tab: background plate, marking layers and measurement count.
    pub fn ui_layers_placeholder(&mut self, ui: &mut Ui) {
        let p = self.palette();
        ui.add_space(4.0);
        theme::section_label(ui, &p, "Layers");
        ui.add_space(2.0);
        let layers: Vec<(String, usize, [u8; 3], bool, bool)> = self
            .mark
            .annotations
            .layers
            .iter()
            .map(|l| (l.name.clone(), l.annotations.len(), l.color, l.visible, l.locked))
            .collect();
        theme::card(&p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                icons::paint(ui.painter(), egui::Rect::from_center_size(r.center(), vec2(14.0, 14.0)), Icon::Camera, p.text_dim, 1.4);
                ui.label(RichText::new("Background").size(12.0).color(p.text));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new("Camera live · locked").size(10.5).color(p.text_faint));
                });
            });
            for (name, count, color, visible, locked) in &layers {
                ui.horizontal(|ui| {
                    let (sw, _) = ui.allocate_exact_size(vec2(12.0, 12.0), Sense::hover());
                    ui.painter().rect_filled(sw, egui::CornerRadius::same(3), egui::Color32::from_rgb(color[0], color[1], color[2]));
                    ui.label(RichText::new(name).size(12.0).color(if *visible { p.text_dim } else { p.text_faint }));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!(
                                "{count} mark{} · {}{}",
                                if *count == 1 { "" } else { "s" },
                                if *visible { "visible" } else { "hidden" },
                                if *locked { " · locked" } else { "" }
                            ))
                            .size(10.5)
                            .color(p.text_faint),
                        );
                    });
                });
            }
            let n = self.mark.measurements.len();
            let pinned = self.mark.pinned.len();
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                icons::paint(ui.painter(), egui::Rect::from_center_size(r.center(), vec2(14.0, 14.0)), Icon::Caliper, p.text_dim, 1.4);
                ui.label(RichText::new("Measurements").size(12.0).color(p.text_dim));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!(
                            "{n} caliper{} · {pinned} pinned",
                            if n == 1 { "" } else { "s" }
                        ))
                        .size(10.5)
                        .color(p.text_faint),
                    );
                });
            });
        });
        ui.add_space(10.0);
        ui.label(
            RichText::new("New layers and eye/lock toggles live in the Layers dock tab. New markings go on the active layer.")
                .size(11.0)
                .color(p.text_faint),
        );
    }

    /// Measurements rail tab: quick summary of the evaluated measurements.
    pub fn ui_measures_placeholder(&mut self, ui: &mut Ui) {
        let p = self.palette();
        ui.add_space(4.0);
        theme::section_label(ui, &p, "Measurements");
        ui.add_space(2.0);
        if self.mark.measurements.is_empty() {
            theme::card(&p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("No measurements yet").size(12.5).color(p.text_dim));
                ui.add_space(2.0);
                ui.label(
                    RichText::new("Pick Quick Caliper (M), choose Distance / Width / Diameter, then click two points on the image. Values read in pixels until calibration is set.")
                        .size(11.0)
                        .color(p.text_faint),
                );
            });
            return;
        }
        let rows: Vec<(u64, String, String, f32, bool)> = self
            .mark
            .measurements
            .measurements
            .iter()
            .map(|m| {
                let ev = self.mark.evaluated(m);
                let label = m
                    .label
                    .clone()
                    .unwrap_or_else(|| m.kind.type_name().replace('_', " "));
                (m.id, label, ev.value_display, ev.value_native as f32, self.mark.is_pinned(m.id))
            })
            .collect();
        let selected = self.mark.selected_measurement;
        let mut clicked: Option<u64> = None;
        theme::card(&p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            for (id, label, value, _, pinned) in &rows {
                let text = format!("#{id}  {label}");
                let resp = ui.selectable_label(selected == Some(*id), RichText::new(text).size(12.0).color(if selected == Some(*id) { p.text } else { p.text_dim }));
                if resp.clicked() {
                    clicked = Some(*id);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(value).size(12.0).monospace().color(p.text));
                    if *pinned {
                        ui.label(RichText::new("pinned").size(9.5).color(p.accent));
                    }
                });
                ui.separator();
            }
        });
        if let Some(id) = clicked {
            self.mark.select_measurement(id);
            self.mark.buffer_for = None;
        }
        ui.add_space(8.0);
        ui.label(
            RichText::new("Tolerance verdicts, pin toggles and CSV export live in the Measurements dock.")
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
