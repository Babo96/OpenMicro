//! Left icon rail, context panel (Capture panel + placeholders) and right inspector.

use eframe::egui::{
    self, pos2, vec2, Align, Align2, Button, ComboBox, CornerRadius, DragValue, FontFamily, FontId,
    Frame, Label, Layout, Margin, Panel, RichText, ScrollArea, Sense, Slider, Stroke, Ui, Vec2,
};
use om_core::controls::{Control, ControlKind, ControlSource, ControlValue};

use crate::app::{OpenMicroApp, RailTab, Tool, Workspace};
use crate::icons::{self, Icon};
use crate::session::{format_fps, SessionStatus};
use crate::theme::{self, overlay, Palette};
use crate::widgets::{self, ToastKind};

impl OpenMicroApp {
    // -----------------------------------------------------------------------
    // Left icon rail
    // -----------------------------------------------------------------------

    pub fn ui_left_rail(&mut self, ui: &mut Ui) {
        let p = self.palette();
        Panel::left("om_rail")
            .exact_size(50.0)
            .resizable(false)
            .frame(
                Frame::new()
                    .fill(p.window)
                    .inner_margin(Margin::symmetric(3, 8)),
            )
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, 4.0);
                ui.vertical_centered(|ui| {
                    for tab in RailTab::ALL {
                        let active = self.rail_tab == tab && self.workspace == Workspace::Live;
                        let (icon, tip) = rail_tab_icon(tab);
                        let (rect, resp) = ui.allocate_exact_size(vec2(44.0, 46.0), Sense::click());
                        let hovered = resp.hovered();
                        let painter = ui.painter();
                        if active {
                            painter.rect_filled(rect, CornerRadius::same(8), p.raised);
                            let bar = egui::Rect::from_min_size(
                                pos2(rect.left(), rect.top() + 11.0),
                                vec2(2.5, 24.0),
                            );
                            painter.rect_filled(bar, CornerRadius::same(1), p.accent);
                        } else if hovered {
                            painter.rect_filled(rect, CornerRadius::same(8), p.hover);
                        }
                        let icon_color = if active {
                            p.accent
                        } else if hovered {
                            p.text
                        } else {
                            p.text_dim
                        };
                        icons::paint(
                            painter,
                            egui::Rect::from_center_size(
                                pos2(rect.center().x, rect.top() + 18.0),
                                Vec2::splat(20.0),
                            ),
                            icon,
                            icon_color,
                            1.6,
                        );
                        painter.text(
                            pos2(rect.center().x, rect.bottom() - 9.0),
                            Align2::CENTER_CENTER,
                            tab.label(),
                            FontId::new(9.5, FontFamily::Proportional),
                            if active { p.text } else { p.text_faint },
                        );
                        if resp.on_hover_text(tip).clicked() {
                            self.rail_tab = tab;
                            self.workspace = Workspace::Live;
                            self.show_left = true;
                        }
                    }
                });
            });
    }

    // -----------------------------------------------------------------------
    // Context panel (left, 312px)
    // -----------------------------------------------------------------------

    pub fn ui_context_panel(&mut self, ui: &mut Ui) {
        let p = self.palette();
        let title = if self.workspace == Workspace::Analysis {
            "Library"
        } else {
            self.rail_tab.title()
        };
        Panel::left("om_context")
            .exact_size(312.0)
            .resizable(false)
            .frame(Frame::new().fill(p.panel).inner_margin(Margin::same(0)))
            .show(ui, |ui| {
                Frame::new()
                    .inner_margin(Margin {
                        left: 14,
                        right: 10,
                        top: 10,
                        bottom: 4,
                    })
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(title).size(15.0).strong().color(p.text));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if widgets::icon_button(
                                    ui,
                                    &p,
                                    Icon::PanelLeft,
                                    "Collapse panel",
                                    false,
                                    vec2(26.0, 24.0),
                                )
                                .clicked()
                                {
                                    self.show_left = false;
                                }
                            });
                        });
                    });
                ScrollArea::vertical()
                    .id_salt("om_context_scroll")
                    .auto_shrink([false; 2])
                    .show(ui, |ui| {
                        Frame::new()
                            .inner_margin(Margin {
                                left: 14,
                                right: 14,
                                top: 4,
                                bottom: 16,
                            })
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                if self.workspace == Workspace::Analysis {
                                    self.ui_library_placeholder(ui);
                                } else {
                                    match self.rail_tab {
                                        RailTab::Capture => self.ui_capture_panel(ui),
                                        RailTab::Library => self.ui_library_placeholder(ui),
                                        RailTab::Layers => self.ui_layers_placeholder(ui),
                                        RailTab::Measures => self.ui_measures_placeholder(ui),
                                        RailTab::History => self.ui_history_placeholder(ui),
                                    }
                                }
                            });
                    });
            });
    }

    // -----------------------------------------------------------------------
    // Capture panel
    // -----------------------------------------------------------------------

    fn ui_capture_panel(&mut self, ui: &mut Ui) {
        let p = self.palette();
        ui.add_space(4.0);

        // ---- Camera card ---------------------------------------------------
        theme::section_label(ui, &p, "Camera");
        ui.add_space(2.0);
        let status = self.session.status.clone();
        let backend = self.session.backend_name.to_uppercase();
        theme::card(&p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(self.session.camera_name())
                        .size(13.0)
                        .strong()
                        .color(p.text),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    theme::chip(ui, &backend, p.text_dim, p.selected)
                        .on_hover_text("Capture backend providing this device");
                });
            });
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                let (dot, text, color) = match &status {
                    SessionStatus::Live => (overlay::SUCCESS, "Streaming".to_string(), p.text_dim),
                    SessionStatus::NoFrames => (overlay::WARNING, "No frames".to_string(), p.warning),
                    SessionStatus::Closed => (p.text_faint, "Stopped".to_string(), p.text_faint),
                    SessionStatus::Error(e) => {
                        (overlay::DANGER, format!("Error: {e}"), p.danger)
                    }
                };
                let (r, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
                ui.painter().circle_filled(r.center(), 3.0, dot);
                ui.label(RichText::new(text).size(11.5).color(color));
            });
            ui.label(
                RichText::new(self.session.format_label())
                    .size(11.0)
                    .monospace()
                    .color(p.text_faint),
            );
            if let Some(err) = self.session.last_error.clone() {
                ui.label(RichText::new(err).size(11.0).color(p.danger));
            }
            ui.add_space(4.0);
            let rescan = Button::new(RichText::new("Rescan cameras").size(11.0).color(p.text_dim))
                .fill(p.panel)
                .stroke(Stroke::new(1.0, p.line))
                .corner_radius(5)
                .min_size(vec2(0.0, 22.0));
            if ui.add(rescan).clicked() {
                let n = self.session.rescan();
                self.toast(
                    ToastKind::Info,
                    format!("{n} camera{} found", if n == 1 { "" } else { "s" }),
                    None,
                );
            }
        });

        // ---- Capture -------------------------------------------------------
        ui.add_space(12.0);
        theme::section_label(ui, &p, "Capture");
        ui.add_space(2.0);
        let gap = 6.0;
        let col_w = ((ui.available_width() - gap) * 0.5).floor();
        ui.spacing_mut().item_spacing = vec2(gap, gap);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = vec2(gap, gap);
            if widgets::action_button(ui, &p, Icon::Snap, "Snap", Some("F8"), false, true, true, col_w)
                .clicked()
            {
                self.do_snap();
            }
            if widgets::action_button(
                ui,
                &p,
                if self.frozen { Icon::Play } else { Icon::Freeze },
                if self.frozen { "Unfreeze" } else { "Freeze" },
                Some("Space"),
                self.frozen,
                false,
                true,
                col_w,
            )
            .clicked()
            {
                self.toggle_freeze();
            }
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = vec2(gap, gap);
            if widgets::action_button(
                ui,
                &p,
                Icon::Record,
                if self.recording { "Stop rec" } else { "Record" },
                Some("F9"),
                self.recording,
                false,
                true,
                col_w,
            )
            .clicked()
            {
                self.toggle_record();
            }
            let _ = widgets::action_button(
                ui,
                &p,
                Icon::History,
                "Time-lapse",
                None,
                false,
                false,
                false,
                col_w,
            );
        });
        if let Some(path) = self.last_snap.clone() {
            ui.add_space(6.0);
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            ui.horizontal(|ui| {
                ui.label(RichText::new("Last snap").size(10.5).color(p.text_faint));
                ui.add(
                    Label::new(
                        RichText::new(name)
                            .size(10.5)
                            .monospace()
                            .color(p.text_dim),
                    )
                    .truncate(),
                );
            })
            .response
            .on_hover_text(path.display().to_string());
        }

        // ---- Live format ---------------------------------------------------
        ui.add_space(12.0);
        theme::section_label(ui, &p, "Live format");
        ui.add_space(2.0);
        let formats = self.session.formats.clone();
        let mut fmt_idx = self.session.format_index;
        let fmt_text = formats
            .get(fmt_idx)
            .map(format_option_label)
            .unwrap_or_else(|| "No format".into());
        ComboBox::from_id_salt("om_capture_format")
            .width(ui.available_width() - 4.0)
            .selected_text(RichText::new(fmt_text).size(12.0).color(p.text))
            .show_ui(ui, |ui| {
                for (i, f) in formats.iter().enumerate() {
                    ui.selectable_value(&mut fmt_idx, i, format_option_label(f));
                }
            });
        if fmt_idx != self.session.format_index {
            self.change_format(fmt_idx);
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Snap format").size(11.5).color(p.text_dim));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                theme::chip(ui, "soon", p.text_faint, p.hover);
                ui.label(
                    RichText::new("PNG · same as live")
                        .size(11.0)
                        .monospace()
                        .color(p.text_faint),
                );
            });
        });

        // ---- Image adjustments (hardware controls) -------------------------
        ui.add_space(12.0);
        theme::section_label(ui, &p, "Image adjustments");
        ui.add_space(2.0);
        self.ui_controls(ui);

        // ---- Software adjustments (applied after capture) ------------------
        ui.add_space(12.0);
        theme::section_label(ui, &p, "Software adjustments — applied after capture");
        ui.add_space(2.0);
        self.ui_software_adjustments(ui);
    }

    /// Software image adjustments bound directly to `session.adjustments`.
    /// The next processed frame reflects any edit; the section is always visible.
    fn ui_software_adjustments(&mut self, ui: &mut Ui) {
        let p = self.palette();
        let defaults = om_image::ImageAdjustments::default();
        let mut adj = self.session.adjustments;
        let mut changed = false;
        let modified = !adj.is_identity();

        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Not inside the camera — applied in the pipeline.")
                    .size(11.0)
                    .color(p.text_faint),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if modified {
                    let reset = Button::new(RichText::new("Reset all").size(11.0).color(p.text_dim))
                        .fill(p.panel)
                        .stroke(Stroke::new(1.0, p.line))
                        .corner_radius(5)
                        .min_size(vec2(0.0, 22.0));
                    if ui.add(reset).clicked() {
                        adj = defaults;
                        changed = true;
                    }
                }
            });
        });
        ui.add_space(4.0);

        changed |= adjustment_slider_row(
            ui, &p, "Brightness", &mut adj.brightness, -100.0..=100.0,
            defaults.brightness, 1.0, 0,
        );
        changed |= adjustment_slider_row(
            ui, &p, "Contrast", &mut adj.contrast, -100.0..=100.0,
            defaults.contrast, 1.0, 0,
        );
        changed |= adjustment_slider_row(
            ui, &p, "Saturation", &mut adj.saturation, 0.0..=200.0,
            defaults.saturation, 1.0, 0,
        );
        changed |= adjustment_slider_row(
            ui, &p, "Hue", &mut adj.hue_deg, -180.0..=180.0,
            defaults.hue_deg, 1.0, 0,
        );
        changed |= adjustment_slider_row(
            ui, &p, "Gamma", &mut adj.gamma, 0.1..=3.0,
            defaults.gamma, 0.01, 2,
        );
        changed |= adjustment_slider_row(
            ui, &p, "Temperature", &mut adj.temperature, -100.0..=100.0,
            defaults.temperature, 1.0, 0,
        );
        changed |= adjustment_slider_row(
            ui, &p, "Tint", &mut adj.tint, -100.0..=100.0,
            defaults.tint, 1.0, 0,
        );
        changed |= adjustment_slider_row(
            ui, &p, "Sharpness", &mut adj.sharpness, 0.0..=100.0,
            defaults.sharpness, 1.0, 0,
        );
        changed |= adjustment_bool_row(ui, &p, "Invert", &mut adj.invert, defaults.invert);
        changed |= adjustment_bool_row(ui, &p, "Grayscale", &mut adj.grayscale, defaults.grayscale);

        if changed {
            self.session.adjustments = adj;
        }
    }

    /// Render the device's controls grouped by `control.group`, skipping nothing:
    /// every Control kind is capability-driven (integer, menu, bool, button).
    fn ui_controls(&mut self, ui: &mut Ui) {
        let p = self.palette();
        let controls = self.session.controls.clone();
        if controls.is_empty() {
            ui.label(
                RichText::new("This camera exposes no hardware controls.")
                    .size(11.5)
                    .color(p.text_faint),
            );
            return;
        }
        let mut groups: Vec<String> = Vec::new();
        for c in &controls {
            if !groups.contains(&c.group) {
                groups.push(c.group.clone());
            }
        }
        for group in groups {
            ui.add_space(4.0);
            ui.label(
                RichText::new(group.to_uppercase())
                    .size(9.5)
                    .strong()
                    .color(p.text_faint),
            );
            for (index, ctrl) in controls
                .iter()
                .enumerate()
                .filter(|(_, c)| c.group == group)
            {
                self.ui_control_row(ui, index, ctrl);
            }
        }
    }

    fn ui_control_row(&mut self, ui: &mut Ui, index: usize, ctrl: &Control) {
        let p = self.palette();
        let default = ctrl.kind.default_value();
        let modified = ctrl.current != default;
        let selected = self.selected_control.as_deref() == Some(ctrl.id.as_str());

        // Label row: name, reset (only when changed), HW/SW source badge.
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = vec2(4.0, 0.0);
            ui.label(
                RichText::new(&ctrl.label)
                    .size(12.5)
                    .color(if selected { p.text } else { p.text_dim }),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing = vec2(4.0, 0.0);
                if modified
                    && widgets::icon_button(ui, &p, Icon::Reset, "Reset to default", false, vec2(20.0, 20.0))
                        .clicked()
                {
                    self.apply_control(index, default.clone());
                }
                let (text, fg, bg, tip) = match ctrl.source {
                    ControlSource::Hardware => (
                        "HW",
                        p.text_dim,
                        p.selected,
                        "Hardware control — applied inside the camera",
                    ),
                    ControlSource::Software => (
                        "SW",
                        p.accent,
                        p.accent_soft,
                        "Software control — applied after capture",
                    ),
                };
                theme::chip(ui, text, fg, bg).on_hover_text(tip);
            });
        });

        // Editor row, capability-driven by ControlKind.
        match &ctrl.kind {
            ControlKind::Integer { min, max, step, .. } => {
                let original = ctrl.current.as_i64().unwrap_or(*min);
                let mut value = original;
                let step = (*step).max(1);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
                    let field_w = 46.0;
                    let slider_w = (ui.available_width() - field_w - 12.0).max(60.0);
                    ui.spacing_mut().slider_width = slider_w;
                    let _ = ui.add(
                        Slider::new(&mut value, *min..=*max)
                            .step_by(step as f64)
                            .show_value(false)
                            .trailing_fill(true),
                    );
                    ui.add_sized(
                        [field_w, 22.0],
                        DragValue::new(&mut value)
                            .range(*min..=*max)
                            .speed(step as f64)
                            .fixed_decimals(0),
                    );
                });
                if value != original {
                    let clamped = ctrl.kind.clamp(ControlValue::Int(value));
                    self.apply_control(index, clamped);
                }
            }
            ControlKind::Menu { options, .. } => {
                let original = ctrl
                    .current
                    .as_i64()
                    .unwrap_or_else(|| options.first().map(|o| o.value).unwrap_or(0));
                let mut value = original;
                let label = options
                    .iter()
                    .find(|o| o.value == value)
                    .map(|o| o.label.clone())
                    .unwrap_or_else(|| "—".into());
                ComboBox::from_id_salt(("om_ctrl_menu", index))
                    .width(ui.available_width() - 4.0)
                    .selected_text(RichText::new(label).size(12.0).color(p.text))
                    .show_ui(ui, |ui| {
                        for opt in options {
                            ui.selectable_value(&mut value, opt.value, opt.label.as_str());
                        }
                    });
                if value != original {
                    self.apply_control(index, ControlValue::Int(value));
                }
            }
            ControlKind::Boolean { .. } => {
                let original = ctrl.current.as_bool().unwrap_or(false);
                let mut value = original;
                if ui
                    .checkbox(&mut value, RichText::new("Enabled").size(12.0).color(p.text_dim))
                    .changed()
                    && value != original
                {
                    self.apply_control(index, ControlValue::Bool(value));
                }
            }
            ControlKind::Button => {
                if widgets::action_button(
                    ui,
                    &p,
                    Icon::Play,
                    "Trigger",
                    None,
                    false,
                    false,
                    ctrl.writable,
                    ui.available_width(),
                )
                .clicked()
                {
                    self.apply_control(index, ControlValue::None);
                }
            }
        }
        ui.add_space(8.0);
    }

    // -----------------------------------------------------------------------
    // Right inspector
    // -----------------------------------------------------------------------

    pub fn ui_inspector(&mut self, ui: &mut Ui) {
        let p = self.palette();
        let title = if self.workspace == Workspace::Analysis {
            "Process"
        } else {
            "Inspector"
        };
        Panel::right("om_inspector")
            .exact_size(304.0)
            .resizable(false)
            .frame(Frame::new().fill(p.panel).inner_margin(Margin::same(0)))
            .show(ui, |ui| {
                Frame::new()
                    .inner_margin(Margin {
                        left: 14,
                        right: 10,
                        top: 10,
                        bottom: 4,
                    })
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(title).size(15.0).strong().color(p.text));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if widgets::icon_button(
                                    ui,
                                    &p,
                                    Icon::PanelRight,
                                    "Collapse inspector",
                                    false,
                                    vec2(26.0, 24.0),
                                )
                                .clicked()
                                {
                                    self.show_inspector = false;
                                }
                            });
                        });
                    });
                ScrollArea::vertical()
                    .id_salt("om_inspector_scroll")
                    .auto_shrink([false; 2])
                    .show(ui, |ui| {
                        Frame::new()
                            .inner_margin(Margin {
                                left: 14,
                                right: 14,
                                top: 4,
                                bottom: 16,
                            })
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                if self.workspace == Workspace::Analysis {
                                    self.ui_process_placeholder(ui);
                                } else {
                                    self.ui_inspector_content(ui);
                                }
                            });
                    });
            });
    }

    fn ui_inspector_content(&mut self, ui: &mut Ui) {
        let p = self.palette();

        // ---- Session card --------------------------------------------------
        theme::section_label(ui, &p, "Session");
        ui.add_space(2.0);
        theme::card(&p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            kv_row(ui, &p, "Application", concat!("OpenMicro ", env!("CARGO_PKG_VERSION")));
            kv_row(ui, &p, "Camera", &self.session.camera_name());
            kv_row(ui, &p, "Backend", &self.session.backend_name);
            kv_row(
                ui,
                &p,
                "Controls",
                &format!(
                    "{} · {}",
                    self.session.controls.len(),
                    if self.session.has_uvc_transport() {
                        "UVC link"
                    } else {
                        "device only"
                    }
                ),
            );
            kv_row(
                ui,
                &p,
                "Live format",
                &self.session.format_summary(),
            );
            kv_row(ui, &p, "Measured", &self.measured_fps_text());
            kv_row(
                ui,
                &p,
                "Frames",
                &format!(
                    "{} recv · {} skipped",
                    self.session.frames_received, self.session.frames_skipped
                ),
            );
            kv_row(ui, &p, "State", &self.session.status.label());
            kv_row(ui, &p, "Uptime", &format!("{:.0}s", self.session.uptime().as_secs_f32()));
        });

        // ---- Selected control / nothing selected ---------------------------
        ui.add_space(12.0);
        theme::section_label(ui, &p, "Selected control");
        ui.add_space(2.0);
        let selected = self
            .selected_control
            .as_deref()
            .and_then(|id| self.session.control_by_id(id))
            .cloned();
        theme::card(&p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            if let Some(ctrl) = selected {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&ctrl.label).size(13.0).strong().color(p.text));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let (text, fg, bg) = match ctrl.source {
                            ControlSource::Hardware => ("HW", p.text_dim, p.selected),
                            ControlSource::Software => ("SW", p.accent, p.accent_soft),
                        };
                        theme::chip(ui, text, fg, bg);
                    });
                });
                ui.label(
                    RichText::new(format!("id: {}", ctrl.id))
                        .size(10.5)
                        .monospace()
                        .color(p.text_faint),
                );
                ui.add_space(6.0);
                ui.label(
                    RichText::new(control_value_text(&ctrl, &ctrl.current))
                        .size(20.0)
                        .monospace()
                        .strong()
                        .color(p.accent),
                );
                ui.add_space(4.0);
                kv_row(ui, &p, "Group", &ctrl.group);
                kv_row(ui, &p, "Default", &control_value_text(&ctrl, &ctrl.kind.default_value()));
                kv_row(ui, &p, "Range", &control_range_text(&ctrl));
                kv_row(
                    ui,
                    &p,
                    "Access",
                    &format!(
                        "{}{}",
                        if ctrl.readable { "read" } else { "" },
                        if ctrl.writable { " / write" } else { "" }
                    ),
                );
                kv_row(
                    ui,
                    &p,
                    "Applied",
                    match ctrl.source {
                        ControlSource::Hardware => "in the camera",
                        ControlSource::Software => "after capture (pipeline)",
                    },
                );
            } else {
                ui.label(RichText::new("Nothing selected").size(12.5).color(p.text_dim));
                ui.add_space(2.0);
                ui.label(
                    RichText::new("Adjust a camera control in the Capture panel to inspect its range and source here.")
                        .size(11.0)
                        .color(p.text_faint),
                );
            }
        });

        // ---- Active tool ---------------------------------------------------
        ui.add_space(12.0);
        theme::section_label(ui, &p, "Active tool");
        ui.add_space(2.0);
        theme::card(&p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::hover());
                icons::paint(
                    ui.painter(),
                    egui::Rect::from_center_size(r.center(), Vec2::splat(16.0)),
                    tool_icon(self.tool),
                    if self.tool == Tool::Select { p.text_dim } else { p.measurement },
                    1.5,
                );
                ui.label(
                    RichText::new(self.tool.label())
                        .size(12.5)
                        .strong()
                        .color(p.text),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    theme::keycap(ui, &p, self.tool.shortcut());
                });
            });
            ui.add_space(2.0);
            ui.label(RichText::new(self.tool.hint()).size(11.0).color(p.text_faint));
            if !self.calipers.is_empty() {
                ui.add_space(4.0);
                kv_row(
                    ui,
                    &p,
                    "Calipers on canvas",
                    &format!("{}", self.calipers.len()),
                );
            }
            if !self.tool.paints_calipers() && self.tool != Tool::Select {
                ui.add_space(2.0);
                ui.label(
                    RichText::new("Geometry for this tool is a placeholder until the marking milestone (M2).")
                        .size(11.0)
                        .color(p.text_faint),
                );
            }
        });

        // ---- Calibration ---------------------------------------------------
        ui.add_space(12.0);
        theme::section_label(ui, &p, "Calibration");
        ui.add_space(2.0);
        theme::card(&p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
                ui.painter().circle_filled(r.center(), 3.2, p.warning);
                ui.label(
                    RichText::new("Uncalibrated · px")
                        .size(12.5)
                        .strong()
                        .color(p.text),
                );
            });
            ui.add_space(2.0);
            ui.label(
                RichText::new("Measurements read in pixels. Set a stage micrometer or a known pin pitch (2.54 mm) to switch to µm — calibration wizards are coming.")
                    .size(11.0)
                    .color(p.text_faint),
            );
        });

        // ---- Shortcuts -----------------------------------------------------
        ui.add_space(12.0);
        theme::section_label(ui, &p, "Keyboard");
        ui.add_space(2.0);
        theme::card(&p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            for (key, action) in [
                ("Space", "Freeze / unfreeze"),
                ("F8", "Snap PNG"),
                ("F9", "Record (preview)"),
                ("F / 1", "Fit / 100%"),
                ("+ / −", "Zoom in / out"),
                ("Z", "Cycle zoom presets"),
                ("M / V", "Quick caliper / Select"),
                ("N / B", "Callout / Highlight"),
                ("Tab", "Hide interface"),
                ("Esc", "Cancel tool"),
            ] {
                ui.horizontal(|ui| {
                    theme::keycap(ui, &p, key);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(action).size(11.0).color(p.text_dim));
                    });
                });
            }
        });
    }

    // -----------------------------------------------------------------------
    // Placeholder panels (rail tabs + Analysis workspace)
    // -----------------------------------------------------------------------

    fn ui_library_placeholder(&mut self, ui: &mut Ui) {
        let p = self.palette();
        ui.add_space(4.0);
        theme::card(&p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("Library — coming soon").size(12.5).strong().color(p.text));
            ui.add_space(2.0);
            ui.label(
                RichText::new("A folder tree and session-grouped thumbnail grid will browse snaps and opened files here, with multi-select feeding Stitch / EDF / HDR.")
                    .size(11.0)
                    .color(p.text_faint),
            );
        });
        ui.add_space(10.0);
        ui.label(
            RichText::new(format!("Snaps folder · {}", crate::session::CameraSession::snap_dir().display()))
                .size(10.5)
                .monospace()
                .color(p.text_faint),
        );
        ui.add_space(4.0);
        if let Some(path) = self.last_snap.clone() {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            theme::card(&p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("Latest snap").size(10.0).strong().color(p.text_faint));
                ui.label(RichText::new(name).size(12.0).monospace().color(p.text_dim));
            });
        } else {
            ui.label(
                RichText::new("No snaps yet — press F8 to capture the current frame.")
                    .size(11.0)
                    .color(p.text_faint),
            );
        }
    }
}


/// One software adjustment row: label + reset (when changed) + SW chip, then a
/// slider with an editable numeric field. Returns true when the value changed.
#[allow(clippy::too_many_arguments)]
fn adjustment_slider_row(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    default: f32,
    step: f64,
    decimals: usize,
) -> bool {
    let mut changed = false;
    let modified = (*value - default).abs() > 1e-6;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = vec2(4.0, 0.0);
        ui.label(
            RichText::new(label)
                .size(12.5)
                .color(if modified { p.text } else { p.text_dim }),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing = vec2(4.0, 0.0);
            if modified
                && widgets::icon_button(
                    ui,
                    p,
                    Icon::Reset,
                    "Reset to default",
                    false,
                    vec2(20.0, 20.0),
                )
                .clicked()
            {
                *value = default;
                changed = true;
            }
            theme::chip(ui, "SW", p.accent, p.accent_soft)
                .on_hover_text("Software control — applied after capture");
        });
    });
    let original = *value;
    let (min, max) = (*range.start(), *range.end());
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
        let field_w = 46.0;
        let slider_w = (ui.available_width() - field_w - 12.0).max(60.0);
        ui.spacing_mut().slider_width = slider_w;
        let _ = ui.add(
            Slider::new(value, min..=max)
                .step_by(step)
                .show_value(false)
                .trailing_fill(true),
        );
        ui.add_sized(
            [field_w, 22.0],
            DragValue::new(value)
                .range(min..=max)
                .speed(step)
                .fixed_decimals(decimals),
        );
    });
    if (*value - original).abs() > 0.0 {
        changed = true;
    }
    ui.add_space(8.0);
    changed
}

/// Boolean software adjustment row (Invert / Grayscale). Returns true on change.
fn adjustment_bool_row(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    value: &mut bool,
    default: bool,
) -> bool {
    let mut changed = false;
    let modified = *value != default;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = vec2(4.0, 0.0);
        ui.label(
            RichText::new(label)
                .size(12.5)
                .color(if modified { p.text } else { p.text_dim }),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing = vec2(4.0, 0.0);
            if modified
                && widgets::icon_button(
                    ui,
                    p,
                    Icon::Reset,
                    "Reset to default",
                    false,
                    vec2(20.0, 20.0),
                )
                .clicked()
            {
                *value = default;
                changed = true;
            }
            theme::chip(ui, "SW", p.accent, p.accent_soft)
                .on_hover_text("Software control — applied after capture");
        });
    });
    let original = *value;
    if ui
        .checkbox(value, RichText::new("Enabled").size(12.0).color(p.text_dim))
        .changed()
        && *value != original
    {
        changed = true;
    }
    ui.add_space(8.0);
    changed
}

fn format_option_label(f: &om_core::camera::VideoFormat) -> String {
    format!(
        "{}×{} @ {} fps · {}",
        f.width,
        f.height,
        format_fps(f.max_fps),
        f.pixel_format.as_str().to_uppercase()
    )
}

fn rail_tab_icon(tab: RailTab) -> (Icon, &'static str) {
    match tab {
        RailTab::Capture => (Icon::Camera, "Capture — camera, capture & image adjustments"),
        RailTab::Library => (Icon::Library, "Library — snaps and folders"),
        RailTab::Layers => (Icon::Layers, "Layers — background, markings and measurements"),
        RailTab::Measures => (Icon::Measure, "Measurements — calipers and geometry"),
        RailTab::History => (Icon::History, "History — undo stack"),
    }
}

fn tool_icon(tool: Tool) -> Icon {
    match tool {
        Tool::Select => Icon::Cursor,
        Tool::Callout => Icon::Callout,
        Tool::Highlight => Icon::Highlight,
        Tool::Measure => Icon::Measure,
        Tool::QuickCaliper => Icon::Caliper,
    }
}

/// Label + right-aligned monospace value row used in cards.
pub fn kv_row(ui: &mut Ui, p: &Palette, key: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 0.0);
        ui.label(RichText::new(key).size(11.5).color(p.text_faint));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add(
                Label::new(
                    RichText::new(value)
                        .size(11.5)
                        .monospace()
                        .color(p.text_dim),
                )
                .truncate(),
            );
        });
    });
}

/// Human readable current value of a control (menu option label, number, on/off).
fn control_value_text(ctrl: &Control, value: &ControlValue) -> String {
    match (&ctrl.kind, value) {
        (ControlKind::Menu { options, .. }, ControlValue::Int(v)) => options
            .iter()
            .find(|o| o.value == *v)
            .map(|o| o.label.clone())
            .unwrap_or_else(|| v.to_string()),
        (_, ControlValue::Int(v)) => v.to_string(),
        (_, ControlValue::Bool(b)) => if *b { "On".into() } else { "Off".into() },
        _ => "—".into(),
    }
}

fn control_range_text(ctrl: &Control) -> String {
    match &ctrl.kind {
        ControlKind::Integer { min, max, step, .. } => format!("{min} – {max} · step {step}"),
        ControlKind::Menu { options, .. } => {
            let names: Vec<&str> = options.iter().map(|o| o.label.as_str()).collect();
            names.join(" / ")
        }
        ControlKind::Boolean { .. } => "Off / On".into(),
        ControlKind::Button => "action".into(),
    }
}

