//! Non-modal calibration window: pin-pitch presets, custom known length, unit
//! selection, two-point picking and display-unit selection.

use eframe::egui::{self, Context, RichText, Stroke};
use om_measure::LengthUnit;

use crate::app::OpenMicroApp;
use crate::marking::{CanvasPending, CanvasTarget, Tool};
use crate::theme::{self, alpha};
use crate::widgets::ToastKind;

/// Pin-pitch presets from docs/ui-design.md §8.3.
const PRESETS: [(&str, &str); 3] = [
    ("Pin pitch 2.54 mm", "2.54"),
    ("Pin pitch 1.27 mm", "1.27"),
    ("Pin pitch 0.5 mm", "0.5"),
];

/// Widget id for the calibration window in `target`'s viewport. The window can
/// be shown in both the main window and the popout; per-target ids keep the
/// egui widget/text-edit state of the two instances independent.
fn calib_id(base: &str, target: CanvasTarget) -> egui::Id {
    egui::Id::unique((base, target))
}

impl OpenMicroApp {
    pub fn ui_calibration_window(&mut self, ctx: &Context, target: CanvasTarget) {
        if !self.mark.calib_window {
            self.mark.set_calib_window_rect(target, None);
            return;
        }
        let p = self.palette();
        let mut open = true;
        let resp = egui::Window::new("Calibration")
            .id(calib_id("om_calibration_window", target))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(316.0)
            .show(ctx, |ui| {
                ui.set_min_width(300.0);

                // ---- Current state ---------------------------------------
                let (chip, calibrated) = self.mark.calibration_chip();
                let (fg, bg) = if calibrated {
                    (p.success, alpha(p.success, 28))
                } else {
                    (p.warning, alpha(p.warning, 26))
                };
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
                    ui.painter().circle_filled(r.center(), 3.2, fg);
                    theme::chip(ui, &chip, fg, bg);
                });
                if let Some(note) = self
                    .mark
                    .calibration
                    .as_ref()
                    .and_then(|c| c.note.clone())
                    .filter(|n| !n.trim().is_empty())
                {
                    ui.label(RichText::new(format!("Note: {note}")).size(10.5).color(p.text_faint));
                }
                ui.add_space(8.0);

                // ---- Known length ----------------------------------------
                theme::section_label(ui, &p, "Known length");
                ui.add_space(2.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
                    for (label, mm) in PRESETS {
                        let active = self.mark.calib_unit == LengthUnit::Millimeters
                            && self.mark.calib_known.trim() == mm;
                        let btn = egui::Button::new(
                            RichText::new(label)
                                .size(11.5)
                                .color(if active { p.accent_ink } else { p.text }),
                        )
                        .fill(if active { p.accent } else { p.raised })
                        .stroke(Stroke::new(1.0, if active { p.accent } else { p.line }))
                        .corner_radius(5);
                        if ui.add(btn).clicked() {
                            self.mark.calib_known = mm.to_string();
                            self.mark.calib_unit = LengthUnit::Millimeters;
                            self.mark.calib_error = None;
                        }
                    }
                });
                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Custom").size(11.5).color(p.text_dim));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.mark.calib_known)
                            .id(calib_id("om_calib_known", target))
                            .desired_width(72.0)
                            .hint_text("length"),
                    );
                    let unit = self.mark.calib_unit;
                    let mut chosen = unit;
                    egui::ComboBox::from_id_salt(calib_id("om_calib_unit", target))
                        .width(62.0)
                        .selected_text(unit.symbol())
                        .show_ui(ui, |ui| {
                            for u in LengthUnit::ALL {
                                ui.selectable_value(&mut chosen, u, u.symbol());
                            }
                        });
                    if chosen != unit {
                        self.mark.calib_unit = chosen;
                        self.mark.calib_error = None;
                    }
                });
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Note").size(11.5).color(p.text_dim));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.mark.calib_note)
                            .id(calib_id("om_calib_note", target))
                            .desired_width(196.0)
                            .hint_text("reference, zoom, objective…"),
                    );
                });
                ui.add_space(6.0);

                // ---- Pick two points -------------------------------------
                let picking = self.mark.calib_picking;
                if picking {
                    let first_done = matches!(self.mark.pending, CanvasPending::CalibrationFirst { .. });
                    let hint = if first_done {
                        "Now click the second point on the canvas…"
                    } else {
                        "Click the first point on the canvas…"
                    };
                    ui.label(RichText::new(hint).size(11.5).strong().color(p.accent));
                    ui.add_space(2.0);
                    if ui.button("Cancel picking (Esc)").clicked() {
                        self.mark.calib_picking = false;
                        self.mark.pending = CanvasPending::None;
                    }
                } else {
                    let pick = egui::Button::new(
                        RichText::new("Pick two points on the image")
                            .size(12.0)
                            .strong()
                            .color(p.accent_ink),
                    )
                    .fill(p.accent)
                    .stroke(Stroke::NONE)
                    .corner_radius(6)
                    .min_size(egui::vec2(ui.available_width().min(300.0), 28.0));
                    if ui.add(pick).clicked() {
                        match self.mark.known_length_um() {
                            Ok(_) => {
                                self.mark.commit_text_entry();
                                self.mark.calib_picking = true;
                                self.mark.pending = CanvasPending::None;
                                self.mark.tool = Tool::Select;
                                self.mark.calib_error = None;
                            }
                            Err(e) => self.mark.calib_error = Some(e),
                        }
                    }
                }
                if let Some(err) = self.mark.calib_error.clone() {
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new(format!("! {err}"))
                            .size(11.0)
                            .color(p.danger),
                    );
                }
                ui.add_space(6.0);
                ui.separator();
                ui.add_space(2.0);

                // ---- Display unit + clear --------------------------------
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Display unit").size(11.5).color(p.text_dim));
                    let unit = self.mark.display_unit;
                    let mut chosen = unit;
                    egui::ComboBox::from_id_salt(calib_id("om_calib_display_unit", target))
                        .width(70.0)
                        .selected_text(unit.symbol())
                        .show_ui(ui, |ui| {
                            for u in LengthUnit::ALL {
                                ui.selectable_value(&mut chosen, u, u.symbol());
                            }
                        });
                    if chosen != unit {
                        self.mark.set_display_unit(chosen);
                        self.mark.buffer_for = None;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let enabled = self.mark.calibration.is_some();
                        let btn = egui::Button::new(
                            RichText::new("Clear calibration")
                                .size(11.5)
                                .color(if enabled { p.text } else { p.text_faint }),
                        )
                        .fill(p.raised)
                        .stroke(Stroke::new(1.0, p.line))
                        .corner_radius(5);
                        if ui.add_enabled(enabled, btn).clicked() {
                            self.mark.set_calibration(None);
                            self.mark.calib_error = None;
                            self.toast(
                                ToastKind::Info,
                                "Calibration cleared",
                                Some("Measurements read in pixels again.".into()),
                            );
                        }
                    });
                });
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Lengths are stored in µm; the display unit only changes how values are shown. Changing zoom or objective? Re-check calibration.")
                        .size(10.5)
                        .color(p.text_faint),
                );
            });
        if let Some(r) = resp {
            self.mark
                .set_calib_window_rect(target, Some(r.response.rect));
        } else {
            self.mark.set_calib_window_rect(target, None);
        }
        if !open {
            self.mark.calib_window = false;
            self.mark.clear_calib_window_rects();
            if self.mark.calib_picking {
                self.mark.calib_picking = false;
                if matches!(self.mark.pending, CanvasPending::CalibrationFirst { .. }) {
                    self.mark.pending = CanvasPending::None;
                }
            }
        }
    }
}
