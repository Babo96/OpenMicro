//! Left icon rail, context panel (Capture panel + placeholders) and right inspector.

use eframe::egui::{
    self, pos2, vec2, Align, Align2, Button, ComboBox, CornerRadius, DragValue, FontFamily, FontId,
    Frame, Label, Layout, Margin, Panel, RichText, ScrollArea, Sense, Slider, Stroke, TextEdit, Ui,
    Vec2,
};
use om_annotate::AnnotationKind;
use om_core::controls::{Control, ControlKind, ControlSource, ControlValue};
use om_measure::Verdict;

use crate::app::{OpenMicroApp, RailTab, Workspace};
use crate::dock::{annotation_type_label, measurement_type_label};
use crate::focus_helper::{paint_focus_bars, FocusTrend};
use crate::icons::{self, Icon};
use crate::marking::{
    ink_color, trace_ink_hex, CaliperKind, TolMode, Tool, TRACE_PALETTE, TRACE_PALETTE_NAMES,
};
use crate::recording::{self, RecordOptions};
use crate::session::{format_fps, SessionStatus};
use crate::theme::{self, alpha, overlay, Palette};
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
                            // Visiting the Library leaves Board Scan mode (tiles
                            // are kept); F7 enters it again.
                            if tab == RailTab::Library && self.board_scan.mode_active {
                                self.board_scan.exit_mode();
                            }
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
        } else if self.rail_tab == RailTab::Capture && self.board_scan.mode_active {
            "Board Scan"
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
                                    self.ui_library_panel(ui);
                                } else {
                                    match self.rail_tab {
                                        RailTab::Capture if self.board_scan.mode_active => {
                                            self.ui_board_scan_panel(ui)
                                        }
                                        RailTab::Capture => self.ui_capture_panel(ui),
                                        RailTab::Library => self.ui_library_panel(ui),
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
            let recording = self.session.recording().is_some();
            if widgets::action_button(
                ui,
                &p,
                Icon::Record,
                if recording { "Stop rec" } else { "Record" },
                Some("F9"),
                recording,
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
        if let Some(rec) = self.session.recording() {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
                ui.painter().circle_filled(r.center(), 3.2, overlay::DANGER);
                ui.label(
                    RichText::new(format!(
                        "REC {}",
                        recording::format_elapsed(rec.started_at.elapsed().as_secs_f64())
                    ))
                    .size(11.5)
                    .strong()
                    .monospace()
                    .color(overlay::DANGER),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(recording::encoder_tag(&rec.info))
                            .size(10.5)
                            .monospace()
                            .color(p.text_dim),
                    );
                });
            });
        }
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

        // ---- Focus helper --------------------------------------------------
        ui.add_space(12.0);
        theme::section_label(ui, &p, "Focus helper");
        ui.add_space(2.0);
        self.ui_focus_helper(ui);

        // ---- Focus stacking (EDF) ------------------------------------------
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            theme::section_label(ui, &p, "Focus stacking (EDF)");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let n = self.focus_stack.count();
                if n > 0 {
                    theme::chip(
                        ui,
                        &format!("{n} frame{}", if n == 1 { "" } else { "s" }),
                        p.accent,
                        p.accent_soft,
                    );
                }
            });
        });
        ui.add_space(2.0);
        theme::card(&p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(
                    "Merge captures at different focus planes into one all-in-focus image.",
                )
                .size(11.0)
                .color(p.text_faint),
            );
            ui.add_space(6.0);
            if widgets::action_button(
                ui,
                &p,
                Icon::Layers,
                "Focus stack…",
                Some("F6"),
                self.focus_stack.open,
                false,
                true,
                ui.available_width(),
            )
            .clicked()
            {
                self.focus_stack.open = true;
            }
        });

        // ---- Board Scan (tile stitching + two-sided alignment) -------------
        ui.add_space(12.0);
        theme::section_label(ui, &p, "Board Scan");
        ui.add_space(2.0);
        theme::card(&p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new("Pan across a board and capture overlapping tiles — stitched into one panorama, then align Front ↔ Back.")
                    .size(11.0)
                    .color(p.text_faint),
            );
            ui.add_space(6.0);
            if widgets::action_button(
                ui,
                &p,
                Icon::Layers,
                "Board Scan",
                Some("F7"),
                false,
                false,
                true,
                ui.available_width(),
            )
            .clicked()
            {
                self.toggle_board_scan();
            }
        });

        // ---- Recording (om-encode: hardware-first MP4) ---------------------
        ui.add_space(12.0);
        theme::section_label(ui, &p, "Recording");
        ui.add_space(2.0);
        self.ui_recording_card(ui);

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

        // ---- Orientation (rotation + mirroring) -----------------------------
        ui.add_space(12.0);
        theme::section_label(ui, &p, "Orientation");
        ui.add_space(2.0);
        self.ui_orientation_card(ui);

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

    /// Camera orientation: 0/90/180/270° clockwise rotation plus horizontal /
    /// vertical mirroring, applied to live view, snapshots, metrics and recording.
    fn ui_orientation_card(&mut self, ui: &mut Ui) {
        use om_core::orientation::ImageOrientation;
        let p = self.palette();
        let o = self.session.orientation;
        let locked = self.is_recording()
            || self.board_scan.mode_active
            || self
                .board_scan
                .sides
                .iter()
                .any(|s| s.session.tile_count() > 0);
        theme::card(&p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            // Row 1: rotate in 90° steps.
            ui.horizontal(|ui| {
                ui.label(RichText::new("Rotate").size(11.0).color(p.text_dim));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing = vec2(4.0, 0.0);
                    let bw = ((ui.available_width() - 12.0) / 4.0).max(34.0);
                    for (deg, label) in [(270u16, "270°"), (180, "180°"), (90, "90°"), (0, "0°")] {
                        let active = o.rotation_deg == deg;
                        let text = RichText::new(label)
                            .size(11.0)
                            .monospace()
                            .color(if active { p.accent_ink } else { p.text });
                        let btn = Button::new(text)
                            .fill(if active { p.accent } else { p.raised })
                            .stroke(Stroke::new(1.0, if active { p.accent } else { p.line }))
                            .corner_radius(5)
                            .min_size(vec2(bw, 24.0));
                        if ui
                            .add_enabled(!locked, btn)
                            .on_hover_text(format!("Rotate {deg}° clockwise"))
                            .clicked()
                        {
                            self.set_orientation(o.with_rotation(deg));
                        }
                    }
                });
            });
            ui.add_space(4.0);
            // Row 2: mirror horizontal / vertical.
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = vec2(4.0, 0.0);
                let gap = 4.0;
                let bw = ((ui.available_width() - gap) / 2.0).max(40.0);
                for (on, label, tip, toggle_h) in [
                    (o.mirror_h, "Mirror H", "Mirror left ↔ right (applied before rotation)", true),
                    (o.mirror_v, "Mirror V", "Mirror top ↔ bottom (applied before rotation)", false),
                ] {
                    let text = RichText::new(label).size(11.0).color(if on { p.accent_ink } else { p.text });
                    let btn = Button::new(text)
                        .fill(if on { p.accent } else { p.raised })
                        .stroke(Stroke::new(1.0, if on { p.accent } else { p.line }))
                        .corner_radius(5)
                        .min_size(vec2(bw, 24.0));
                    if ui
                        .add_enabled(!locked, btn)
                        .on_hover_text(tip)
                        .clicked()
                    {
                        if toggle_h {
                            self.toggle_mirror_h();
                        } else {
                            self.toggle_mirror_v();
                        }
                    }
                }
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let label = o.label();
                ui.label(
                    RichText::new(format!("Current: {label}"))
                        .size(10.5)
                        .monospace()
                        .color(if o.is_identity() { p.text_faint } else { p.text_dim }),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let reset = Button::new(
                        RichText::new("Reset")
                            .size(10.5)
                            .color(if o.is_identity() { p.text_faint } else { p.text_dim }),
                    )
                    .fill(p.raised)
                    .stroke(Stroke::new(1.0, p.line))
                    .corner_radius(5);
                    if ui
                        .add_enabled(!locked && !o.is_identity(), reset)
                        .on_hover_text("Back to 0° without mirroring")
                        .clicked()
                    {
                        self.set_orientation(ImageOrientation::IDENTITY);
                    }
                });
            });
            if locked {
                ui.label(
                    RichText::new(if self.is_recording() {
                        "Orientation is locked while recording."
                    } else {
                        "Orientation is locked while Board Scan tiles exist."
                    })
                    .size(10.0)
                    .color(p.warning),
                );
            }
        });
    }

    /// Live focus/sharpness helper (Electroscope-style): 20-sample history
    /// bars scaled to peak-hold, smoothed score, trend and reset-peak button.
    fn ui_focus_helper(&mut self, ui: &mut Ui) {
        let p = self.palette();
        theme::card(&p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let (bars_rect, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::hover());
            paint_focus_bars(
                ui.painter(),
                bars_rect,
                &self.focus,
                p.accent,
                alpha(p.text_faint, 40),
            );
            ui.add_space(4.0);
            let has = self.focus.has_data();
            let score_txt = if has {
                format!("{:.4}", self.focus.smoothed)
            } else {
                "—".to_string()
            };
            let peak_txt = if has {
                format!("{:.4}", self.focus.peak)
            } else {
                "—".to_string()
            };
            let trend = self.focus.trend();
            let trend_col = match trend {
                FocusTrend::Rising => p.success,
                FocusTrend::Falling => p.warning,
                FocusTrend::Steady => p.text_faint,
            };
            ui.horizontal(|ui| {
                ui.label(RichText::new("Score").size(11.0).color(p.text_dim));
                ui.label(
                    RichText::new(score_txt)
                        .size(13.0)
                        .strong()
                        .monospace()
                        .color(p.text),
                );
                ui.label(
                    RichText::new(self.focus.trend_label())
                        .size(10.0)
                        .color(trend_col),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let btn = Button::new(
                        RichText::new("Reset peak")
                            .size(10.5)
                            .color(if has { p.text_dim } else { p.text_faint }),
                    )
                    .fill(p.raised)
                    .stroke(Stroke::new(1.0, p.line))
                    .corner_radius(5);
                    if ui
                        .add_enabled(has, btn)
                        .on_hover_text("Restart the peak-hold reference (bars re-scale around it)")
                        .clicked()
                    {
                        self.focus.reset_peak();
                    }
                    ui.label(
                        RichText::new(format!("peak {peak_txt}"))
                            .size(10.5)
                            .monospace()
                            .color(p.text_faint),
                    );
                });
            });
            ui.label(
                RichText::new(
                    "Turn the focus ring until the bars and score peak — higher is sharper. Relative measure; resets on camera/format change.",
                )
                .size(10.5)
                .color(p.text_faint),
            );
        });
    }

    /// Recording card: live encoder state while recording, plus codec /
    /// acceleration / quality options (locked while a recording is active).
    fn ui_recording_card(&mut self, ui: &mut Ui) {
        let p = self.palette();
        let active = self
            .session
            .recording()
            .filter(|r| r.active)
            .cloned();
        let recording = self.is_recording();
        let mut opts = self.record_opts;
        let stream = self.session.stream.clone();

        theme::card(&p).show(ui, |ui| {
            ui.set_width(ui.available_width());

            if let Some(rec) = &active {
                let (r, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
                ui.painter().circle_filled(r.center(), 3.2, overlay::DANGER);
                let secs = rec.started_at.elapsed().as_secs();
                ui.label(
                    RichText::new(format!(
                        "Recording · {} pushed · {} dropped · {:02}:{:02}",
                        rec.frames_pushed,
                        rec.frames_dropped,
                        secs / 60,
                        secs % 60,
                    ))
                    .size(11.0)
                    .monospace()
                    .color(p.text_dim),
                );
                ui.label(
                    RichText::new(format!(
                        "{} · {}",
                        rec.info.backend,
                        if rec.info.hardware {
                            "hardware encoder"
                        } else {
                            "software encoder"
                        }
                    ))
                    .size(11.0)
                    .color(p.text),
                );
                ui.label(
                    RichText::new(
                        rec.path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                    )
                    .size(10.5)
                    .monospace()
                    .color(p.text_faint),
                );
                ui.add_space(6.0);
            }

            ui.add_enabled_ui(!recording, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Codec").size(11.0).color(p.text_dim));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let mut codec = opts.codec;
                        if widgets::segmented(ui, &p, &mut codec, &RecordOptions::CODECS) {
                            opts.codec = codec;
                        }
                    });
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Acceleration").size(11.0).color(p.text_dim));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let mut accel = opts.acceleration;
                        if widgets::segmented(ui, &p, &mut accel, &RecordOptions::ACCELERATIONS) {
                            opts.acceleration = accel;
                        }
                    });
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Quality").size(11.0).color(p.text_dim));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let mut quality = opts.bitrate_preset;
                        if widgets::segmented(ui, &p, &mut quality, &RecordOptions::BITRATE_PRESETS)
                        {
                            opts.bitrate_preset = quality;
                        }
                    });
                });
            });

            ui.add_space(4.0);
            match &stream {
                Some(s) => {
                    let target_fps = if s.fps > 0.0 { s.fps } else { 30.0 };
                    let bitrate = opts.bitrate_bps(s.width, s.height, target_fps) as f64 / 1_000_000.0;
                    ui.label(
                        RichText::new(format!(
                            "MP4 · {}×{} @ {} fps · ~{:.1} Mbps",
                            s.width,
                            s.height,
                            format_fps(target_fps),
                            bitrate
                        ))
                        .size(11.0)
                        .monospace()
                        .color(p.text_faint),
                    );
                }
                None => {
                    ui.label(
                        RichText::new("No live format — open a camera to record.")
                            .size(11.0)
                            .color(p.text_faint),
                    );
                }
            }
            let hint = if recording {
                "Stop recording (F9) to change codec, acceleration or quality."
            } else {
                match opts.acceleration {
                    om_encode::Acceleration::Auto => {
                        "Auto uses the hardware encoder and falls back to software H.264."
                    }
                    om_encode::Acceleration::HardwareOnly => {
                        "HW requires a hardware encoder (HEVC is hardware-only)."
                    }
                    om_encode::Acceleration::SoftwareOnly => {
                        "SW uses openh264 (H.264 only; HEVC reports an error)."
                    }
                }
            };
            ui.label(RichText::new(hint).size(10.5).color(p.text_faint));
        });

        if opts != self.record_opts {
            self.record_opts = opts;
        }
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
                                } else if self.library_active() {
                                    self.ui_library_inspector(ui);
                                } else {
                                    self.ui_inspector_content(ui);
                                }
                            });
                    });
            });
    }

    // -----------------------------------------------------------------------
    // Marking / measurement inspector editors
    // -----------------------------------------------------------------------

    fn ui_measurement_editor(&mut self, ui: &mut Ui, p: &Palette) {
        let Some(id) = self.mark.selected_measurement else {
            return;
        };
        let Some(m) = self.mark.measurements.get(id).cloned() else {
            self.mark.selected_measurement = None;
            return;
        };
        let is_angle = m.kind.is_angle();
        let unit_label = if is_angle {
            "°"
        } else {
            self.mark.display_unit.symbol()
        };
        let mut delete = false;

        theme::card(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("#{id} · {}", measurement_type_label(&m)))
                        .size(13.0)
                        .strong()
                        .color(p.text),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let pinned = self.mark.is_pinned(id);
                    let tip = if pinned {
                        "Unpin (K)"
                    } else {
                        "Pin — keep visible (K)"
                    };
                    if widgets::icon_button(ui, p, Icon::Pin, tip, pinned, vec2(26.0, 22.0))
                        .clicked()
                    {
                        self.mark.toggle_pin(id);
                    }
                });
            });
            ui.add_space(4.0);
            let ev = self.mark.evaluated(&m);
            kv_row(ui, p, "Value", &ev.value_display);
            kv_row(
                ui,
                p,
                "Raw",
                &format!(
                    "{:.3} {}",
                    ev.value_native,
                    if ev.unit.is_empty() { "—" } else { ev.unit.as_str() }
                ),
            );

            ui.add_space(6.0);
            ui.label(RichText::new("Label").size(10.5).color(p.text_faint));
            let resp = ui.add(
                TextEdit::singleline(&mut self.mark.label_buffer)
                    .id(egui::Id::unique("om_insp_label"))
                    .desired_width(f32::INFINITY)
                    .hint_text("e.g. trace width, pin pitch"),
            );
            if resp.changed() {
                let label = self.mark.label_buffer.trim().to_string();
                if let Some(target) = self.mark.measurements.get_mut(id) {
                    target.label = if label.is_empty() { None } else { Some(label) };
                }
            }

            ui.add_space(6.0);
            ui.label(
                RichText::new(format!("Tolerance ({unit_label})"))
                    .size(10.5)
                    .color(p.text_faint),
            );
            let mut mode = self.mark.tol_mode;
            ComboBox::from_id_salt("om_insp_tol_mode")
                .width(ui.available_width())
                .selected_text(mode.label())
                .show_ui(ui, |ui| {
                    for (m, l) in TolMode::ALL {
                        ui.selectable_value(&mut mode, m, l);
                    }
                });
            if mode != self.mark.tol_mode {
                self.mark.tol_mode = mode;
            }
            match self.mark.tol_mode {
                TolMode::None => {}
                TolMode::PlusMinus => {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Nominal").size(11.0).color(p.text_dim));
                        ui.add(
                            TextEdit::singleline(&mut self.mark.tol_nominal)
                                .id(egui::Id::unique("om_insp_tol_nominal"))
                                .desired_width(64.0),
                        );
                        ui.label(RichText::new("±").size(11.5).color(p.text_dim));
                        ui.add(
                            TextEdit::singleline(&mut self.mark.tol_tol)
                                .id(egui::Id::unique("om_insp_tol_tol"))
                                .desired_width(54.0),
                        );
                        ui.label(RichText::new(unit_label).size(11.0).color(p.text_faint));
                    });
                }
                TolMode::Min | TolMode::Max => {
                    let symbol = if self.mark.tol_mode == TolMode::Min { "≥" } else { "≤" };
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(symbol).size(11.5).color(p.text_dim));
                        ui.add(
                            TextEdit::singleline(&mut self.mark.tol_limit)
                                .id(egui::Id::unique("om_insp_tol_limit"))
                                .desired_width(80.0),
                        );
                        ui.label(RichText::new(unit_label).size(11.0).color(p.text_faint));
                    });
                }
            }

            // Apply the typed tolerance when it parses and preview its verdict.
            let preview = match self.mark.preview_tolerance(&m) {
                Ok(t) => {
                    let tol = if t.is_none() { None } else { Some(t) };
                    if let Some(target) = self.mark.measurements.get_mut(id) {
                        target.tolerance = tol;
                    }
                    let mut probe = m.clone();
                    probe.tolerance = tol;
                    Some(self.mark.evaluated(&probe))
                }
                Err(e) => {
                    // Invalid / incomplete input: no tolerance is in force
                    // until the fields parse.
                    if let Some(target) = self.mark.measurements.get_mut(id) {
                        target.tolerance = None;
                    }
                    ui.label(RichText::new(e).size(10.5).color(p.warning));
                    None
                }
            };
            if let Some(pv) = &preview {
                let (vtext, vcol) = match pv.verdict {
                    Verdict::Pass => ("PASS", p.success),
                    Verdict::Fail => ("FAIL", p.danger),
                    Verdict::Unset => ("No verdict", p.text_faint),
                };
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Verdict").size(11.5).color(p.text_dim));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        theme::chip(ui, vtext, vcol, alpha(vcol, 28));
                    });
                });
                if !is_angle && !pv.calibrated && self.mark.tol_mode != TolMode::None {
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new("A length tolerance needs a calibration to produce a verdict (limits are stored in µm).")
                            .size(10.5)
                            .color(p.warning),
                    );
                }
            }

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let btn = Button::new(RichText::new("Delete measurement").size(11.5).color(p.danger))
                    .fill(p.raised)
                    .stroke(Stroke::new(1.0, alpha(p.danger, 120)))
                    .corner_radius(5);
                if ui.add(btn).clicked() {
                    delete = true;
                }
                ui.label(RichText::new("or Delete key").size(10.0).color(p.text_faint));
            });
        });

        if delete && self.mark.delete_selected() {
            self.toast(ToastKind::Info, "Measurement deleted", None);
        }
    }

    fn ui_annotation_editor(&mut self, ui: &mut Ui, p: &Palette) {
        let Some(id) = self.mark.selected_annotation else {
            return;
        };
        let Some(ann) = self.mark.annotations.annotation(id).cloned() else {
            self.mark.selected_annotation = None;
            return;
        };
        let layer_name = self
            .mark
            .annotations
            .layer(ann.layer_id)
            .map(|l| l.name.clone())
            .unwrap_or_else(|| "—".to_string());
        let ink = ink_color(&ann);
        let is_callout = matches!(ann.kind, AnnotationKind::Callout { .. });
        let is_trace = matches!(ann.kind, AnnotationKind::Trace { .. });
        let mut delete = false;
        let mut picked_color: Option<[u8; 3]> = None;
        let mut trim_start = false;
        let mut trim_end = false;

        theme::card(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let (sw, _) = ui.allocate_exact_size(vec2(13.0, 13.0), Sense::hover());
                ui.painter().rect_filled(sw, CornerRadius::same(3), ink);
                ui.painter().rect_stroke(
                    sw,
                    CornerRadius::same(3),
                    Stroke::new(1.0, p.line),
                    egui::StrokeKind::Inside,
                );
                ui.label(
                    RichText::new(format!("#{id} · {}", annotation_type_label(ann.type_name())))
                        .size(13.0)
                        .strong()
                        .color(p.text),
                );
            });
            ui.add_space(4.0);
            kv_row(ui, p, "Layer", &layer_name);
            if is_trace {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Ink").size(11.0).color(p.text_dim));
                    ui.add_space(4.0);
                    ui.spacing_mut().item_spacing = vec2(5.0, 0.0);
                    for (i, rgb) in TRACE_PALETTE.iter().enumerate() {
                        let (rect, resp) =
                            ui.allocate_exact_size(vec2(18.0, 18.0), Sense::click());
                        let col = egui::Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
                        ui.painter().rect_filled(rect, CornerRadius::same(4), col);
                        ui.painter().rect_stroke(
                            rect,
                            CornerRadius::same(4),
                            Stroke::new(1.0, p.line),
                            egui::StrokeKind::Inside,
                        );
                        if ann.color == *rgb {
                            ui.painter().rect_stroke(
                                rect.expand(2.0),
                                CornerRadius::same(5),
                                Stroke::new(1.6, p.accent),
                                egui::StrokeKind::Outside,
                            );
                        }
                        let tip = format!("{} · {}", TRACE_PALETTE_NAMES[i], trace_ink_hex(*rgb));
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
                let locked = self
                    .mark
                    .annotations
                    .layer(ann.layer_id)
                    .map(|l| l.locked)
                    .unwrap_or(false);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("Points: {points_len}")).size(10.5).color(p.text_dim));
                    ui.add_space(4.0);
                    ui.spacing_mut().item_spacing = vec2(5.0, 0.0);
                    let trim_btn = |label: &str| {
                        Button::new(RichText::new(label).size(10.5).color(p.text_dim))
                            .fill(p.raised)
                            .stroke(Stroke::new(1.0, p.line_soft))
                            .corner_radius(5)
                            .min_size(vec2(0.0, 20.0))
                    };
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
                        .add_enabled(!locked, trim_btn("− Start"))
                        .on_hover_text(start_tip)
                        .on_disabled_hover_text("Layer is locked");
                    if start_btn.clicked() {
                        trim_start = true;
                    }
                    let end_btn = ui
                        .add_enabled(!locked, trim_btn("− End"))
                        .on_hover_text(end_tip)
                        .on_disabled_hover_text("Layer is locked");
                    if end_btn.clicked() {
                        trim_end = true;
                    }
                });
                if let Some(v) = self.mark.selected_trace_vertex {
                    if v < points_len {
                        ui.label(
                            RichText::new(format!(
                                "Point {} of {points_len} selected · Delete removes it",
                                v + 1
                            ))
                            .size(10.0)
                            .color(p.text_dim),
                        );
                    }
                }
                ui.label(
                    RichText::new("Drag any point on the canvas to move it")
                        .size(10.0)
                        .color(p.text_faint),
                );
            }
            if let Some(b) = ann.badge {
                kv_row(ui, p, "Badge", &format!("#{b}"));
            }

            ui.add_space(6.0);
            ui.label(
                RichText::new(if is_callout { "Label" } else { "Text / note" })
                    .size(10.5)
                    .color(p.text_faint),
            );
            let resp = ui.add(
                TextEdit::singleline(&mut self.mark.label_buffer)
                    .id(egui::Id::unique("om_insp_ann_text"))
                    .desired_width(f32::INFINITY)
                    .hint_text(if is_callout { "callout label (badge only when empty)" } else { "text" }),
            );
            if resp.changed() {
                let text = self.mark.label_buffer.trim().to_string();
                self.mark.annotations.update_annotation_text(id, text);
            }

            if is_callout {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Badge #").size(11.0).color(p.text_dim));
                    let resp = ui.add(
                        TextEdit::singleline(&mut self.mark.badge_buffer)
                            .id(egui::Id::unique("om_insp_ann_badge"))
                            .desired_width(52.0)
                            .hint_text("none"),
                    );
                    if resp.changed() {
                        let raw = self.mark.badge_buffer.trim().to_string();
                        let parsed: Option<Option<u32>> = if raw.is_empty() {
                            Some(None)
                        } else {
                            raw.parse::<u32>().ok().filter(|b| *b >= 1).map(Some)
                        };
                        if let Some(badge) = parsed {
                            self.mark.annotations.update_annotation_badge(id, badge);
                        }
                    }
                    ui.label(RichText::new("blank = unnumbered").size(10.0).color(p.text_faint));
                });
            }

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let btn = Button::new(RichText::new("Delete marking").size(11.5).color(p.danger))
                    .fill(p.raised)
                    .stroke(Stroke::new(1.0, alpha(p.danger, 120)))
                    .corner_radius(5);
                if ui.add(btn).clicked() {
                    delete = true;
                }
                ui.label(RichText::new("or Delete key · ⌘Z restores").size(10.0).color(p.text_faint));
            });
        });

        if let Some(rgb) = picked_color {
            self.mark.annotations.update_annotation_style(id, Some(rgb), None);
        }
        if trim_start {
            self.mark.trim_selected_trace_start();
        } else if trim_end {
            self.mark.trim_selected_trace_end();
        } else if delete && self.mark.delete_selected() {
            let still_trace = self.mark.selected_annotation == Some(id);
            if still_trace && is_trace {
                self.toast(ToastKind::Info, "Point removed", Some("⌘Z restores it.".into()));
            } else {
                self.toast(
                    ToastKind::Info,
                    "Marking deleted",
                    Some("⌘Z restores it.".into()),
                );
            }
        }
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

        // ---- Selected marking / measurement --------------------------------
        self.mark.validate_selection();
        if self.mark.selected_measurement.is_some() || self.mark.selected_annotation.is_some() {
            self.mark.ensure_buffers();
            ui.add_space(12.0);
            if self.mark.selected_measurement.is_some() {
                theme::section_label(ui, &p, "Selected measurement");
                ui.add_space(2.0);
                self.ui_measurement_editor(ui, &p);
            } else {
                theme::section_label(ui, &p, "Selected marking");
                ui.add_space(2.0);
                self.ui_annotation_editor(ui, &p);
            }
        }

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
                    tool_icon(self.mark.tool),
                    if self.mark.tool == Tool::Select { p.text_dim } else { p.measurement },
                    1.5,
                );
                ui.label(
                    RichText::new(self.mark.tool.label())
                        .size(12.5)
                        .strong()
                        .color(p.text),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    theme::keycap(ui, &p, self.mark.tool.shortcut());
                });
            });
            ui.add_space(2.0);
            ui.label(RichText::new(self.mark.tool.hint()).size(11.0).color(p.text_faint));
            ui.add_space(4.0);
            kv_row(
                ui,
                &p,
                "Markings",
                &format!(
                    "{} · {} layer{}",
                    self.mark.annotations.annotation_count(),
                    self.mark.annotations.layers.len(),
                    if self.mark.annotations.layers.len() == 1 { "" } else { "s" }
                ),
            );
            kv_row(
                ui,
                &p,
                "Measurements",
                &format!(
                    "{} · {} pinned",
                    self.mark.measurements.len(),
                    self.mark.pinned.len()
                ),
            );
            if self.mark.tool == Tool::QuickCaliper {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Kind").size(11.0).color(p.text_faint));
                    let mut kind = self.mark.caliper_kind;
                    if widgets::segmented(ui, &p, &mut kind, &CaliperKind::ALL) {
                        self.mark.caliper_kind = kind;
                    }
                });
            }
        });

        // ---- Calibration ---------------------------------------------------
        ui.add_space(12.0);
        theme::section_label(ui, &p, "Calibration");
        ui.add_space(2.0);
        theme::card(&p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let (chip, calibrated) = self.mark.calibration_chip();
            let cal_fg = if calibrated { p.success } else { p.warning };
            let chip_resp = ui
                .horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
                    ui.painter().circle_filled(r.center(), 3.2, cal_fg);
                    ui.label(RichText::new(&chip).size(12.5).strong().color(p.text));
                })
                .response;
            let chip_resp = ui
                .interact(
                    chip_resp.rect,
                    ui.make_persistent_id("om_panel_calib_chip"),
                    Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(if calibrated {
                    "Calibration — click to open"
                } else {
                    "Not calibrated — click to open calibration"
                });
            if chip_resp.clicked() {
                self.mark.calib_window = true;
            }
            ui.add_space(2.0);
            ui.label(
                RichText::new(if calibrated {
                    "Measurements and tolerances are evaluated against this scale. Changing zoom or objective? Re-check calibration."
                } else {
                    "Measurements read in pixels. Pick two points on a known length (pin pitch 2.54 / 1.27 / 0.5 mm or a stage micrometer) to switch to µm."
                })
                .size(11.0)
                .color(p.text_faint),
            );
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let btn = Button::new(RichText::new("Calibration…").size(11.5).color(p.text))
                    .fill(p.raised)
                    .stroke(Stroke::new(1.0, p.line))
                    .corner_radius(5);
                if ui.add(btn).clicked() {
                    self.mark.calib_window = true;
                }
                theme::keycap(ui, &p, "C");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let current = self.mark.display_unit;
                    let mut unit = current;
                    ComboBox::from_id_salt("om_insp_unit")
                        .width(58.0)
                        .selected_text(current.symbol())
                        .show_ui(ui, |ui| {
                            for u in om_measure::LengthUnit::ALL {
                                ui.selectable_value(&mut unit, u, u.symbol());
                            }
                        });
                    if unit != current {
                        self.mark.set_display_unit(unit);
                        self.mark.buffer_for = None;
                    }
                    ui.label(RichText::new("Unit").size(11.0).color(p.text_faint));
                });
            });
        });

        // ---- Shortcuts -----------------------------------------------------
        ui.add_space(12.0);
        theme::section_label(ui, &p, "Keyboard");
        ui.add_space(2.0);
        theme::card(&p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            for (key, action) in [
                ("Space", "Freeze / unfreeze"),
                ("F6", "Focus stacking: open / add live frame"),
                ("F7", "Board Scan: capture tile (enters mode)"),
                ("F8", "Snap PNG"),
                ("F9", "Record / stop (MP4, HW-first)"),
                ("F / 1", "Fit / 100%"),
                ("+ / −", "Zoom in / out"),
                ("Z", "Cycle zoom presets"),
                ("M / V", "Quick caliper / Select"),
                ("N / T / B / A", "Callout / Text / Highlight / Arrow"),
                ("P / G", "Pin / Trace"),
                ("C / K", "Calibration / Pin last"),
                ("⌘Z / ⇧⌘Z", "Undo / redo markings"),
                ("Del", "Delete selected marking"),
                ("Tab", "Hide interface"),
                ("Esc", "Cancel drag / pick / tool"),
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
        Tool::Text => Icon::Text,
        Tool::Highlight => Icon::Highlight,
        Tool::Arrow => Icon::Arrow,
        Tool::Pin => Icon::Pin,
        Tool::Trace => Icon::Trace,
        Tool::AutoTrace => Icon::AutoTrace,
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

