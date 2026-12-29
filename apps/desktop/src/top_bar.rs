//! Title bar, instrument strip and status bar.

use eframe::egui::{
    self, pos2, vec2, Align, Align2, Button, Color32, ComboBox, CornerRadius, FontFamily, FontId,
    Frame, Layout, Margin, Panel, Painter, Rect, Response, RichText, Sense, Stroke, StrokeKind, Ui,
    Vec2,
};

use crate::app::{OpenMicroApp, Preset, Workspace};
use crate::icons::{self, Icon};
use crate::recording;
use crate::session::{format_fps, SessionStatus};
use crate::theme::{self, alpha, overlay, Palette};
use crate::widgets::{self, ToastKind};

impl OpenMicroApp {
    // -----------------------------------------------------------------------
    // Title / mode bar
    // -----------------------------------------------------------------------

    pub fn ui_title_bar(&mut self, ui: &mut Ui) {
        let p = self.palette();
        Panel::top("om_title_bar")
            .exact_size(44.0)
            .frame(
                Frame::new()
                    .fill(p.window)
                    .inner_margin(Margin::symmetric(12, 0)),
            )
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing = vec2(8.0, 0.0);

                    // Brand mark + wordmark
                    let (mark_rect, _) =
                        ui.allocate_exact_size(vec2(24.0, 24.0), Sense::hover());
                    paint_brand(ui.painter(), mark_rect, &p);
                    ui.label(RichText::new("OpenMicro").size(15.5).strong().color(p.text));
                    ui.add_space(4.0);
                    theme::vline(ui, &p, 20.0);

                    // Workspace switch: Live | Analysis
                    let mut ws = self.workspace;
                    if widgets::segmented(ui, &p, &mut ws, &Workspace::ALL) {
                        self.set_workspace(ws);
                    }
                    ui.add_space(2.0);

                    // Preset chip dropdown
                    let modified = self.preset_touched;
                    let chip_label = if modified {
                        format!("{} · modified", self.preset.label())
                    } else {
                        self.preset.label().to_string()
                    };
                    let chip_resp = preset_chip(ui, &p, self.preset, &chip_label, modified);
                    let mut chosen: Option<Preset> = None;
                    let current_preset = self.preset;
                    egui::Popup::menu(&chip_resp)
                        .id(egui::Id::unique("om_preset_menu"))
                        .show(|ui| {
                            ui.set_min_width(380.0);
                            ui.label(
                                RichText::new("TASK PRESETS")
                                    .size(10.0)
                                    .strong()
                                    .color(p.text_faint),
                            );
                            ui.label(
                                RichText::new("Starting configurations, not modes — every control stays editable.")
                                    .size(11.0)
                                    .color(p.text_faint),
                            );
                            ui.add_space(4.0);
                            for preset in Preset::ALL {
                                let selected = preset == current_preset;
                                let (fg, fill) = if selected {
                                    (p.text, p.selected)
                                } else {
                                    (p.text, p.raised)
                                };
                                let text = format!("{}  ·  {}", preset.label(), preset.description());
                                let btn = Button::new(RichText::new(text).size(12.0).color(fg))
                                    .fill(fill)
                                    .stroke(Stroke::new(
                                        1.0,
                                        if selected { p.accent } else { p.line_soft },
                                    ))
                                    .corner_radius(6)
                                    .min_size(vec2(ui.available_width(), 28.0));
                                if ui.add(btn).clicked() {
                                    chosen = Some(preset);
                                }
                            }
                            ui.add_space(2.0);
                            ui.label(
                                RichText::new("Solder hides panels and dock · others restore them")
                                    .size(10.5)
                                    .color(p.text_faint),
                            );
                        });
                    if let Some(preset) = chosen {
                        self.apply_preset(preset);
                    }
                    if modified {
                        let tip = "Reset this preset's starting values";
                        if widgets::icon_button(ui, &p, Icon::Reset, tip, false, vec2(26.0, 26.0))
                            .clicked()
                        {
                            let current = self.preset;
                            self.apply_preset(current);
                        }
                    }

                    // Right-aligned cluster: quick actions, panel toggles, theme, settings
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
                        let theme_tip = if self.dark {
                            "Switch to light theme"
                        } else {
                            "Switch to dark theme"
                        };
                        if widgets::icon_button(ui, &p, Icon::Contrast, theme_tip, false, vec2(28.0, 28.0))
                            .clicked()
                        {
                            self.toggle_theme(ui.ctx());
                        }
                        let settings_open = self.settings_ui.open;
                        if widgets::icon_button(
                            ui,
                            &p,
                            Icon::Settings,
                            "Settings — library folder, shortcuts",
                            settings_open,
                            vec2(28.0, 28.0),
                        )
                        .clicked()
                        {
                            if settings_open {
                                self.close_settings_window();
                            } else {
                                self.open_settings_window();
                            }
                        }
                        // Pop out the camera canvas into a second native
                        // presentation window (mirrored, fully editable).
                        let popout_tip = if self.popout_open {
                            "Close camera popout"
                        } else {
                            "Pop out camera — presentation window (mirrored, editable)"
                        };
                        if widgets::icon_toggle(
                            ui,
                            &p,
                            Icon::PopOut,
                            popout_tip,
                            self.popout_open,
                            vec2(28.0, 28.0),
                        )
                        .clicked()
                        {
                            self.toggle_camera_popout();
                            ui.ctx().request_repaint();
                        }
                        theme::vline(ui, &p, 20.0);

                        // Panel toggles (inspector, dock, left panel)
                        let left_on = self.show_left && !self.is_solder();
                        let insp_on = self.show_inspector && !self.is_solder();
                        let dock_on = self.show_dock && !self.is_solder();
                        if widgets::icon_toggle(ui, &p, Icon::PanelRight, "Toggle inspector", insp_on, vec2(28.0, 28.0)).clicked() {
                            self.toggle_inspector();
                        }
                        if widgets::icon_toggle(ui, &p, Icon::PanelBottom, "Toggle bottom dock", dock_on, vec2(28.0, 28.0)).clicked() {
                            self.toggle_dock();
                        }
                        if widgets::icon_toggle(ui, &p, Icon::PanelLeft, "Toggle left panel", left_on, vec2(28.0, 28.0)).clicked() {
                            self.toggle_left_panel();
                        }
                        theme::vline(ui, &p, 20.0);

                        // Quick actions hint (palette arrives in a later milestone)
                        let modifier = if cfg!(target_os = "macos") { "⌘K" } else { "Ctrl K" };
                        let qa = quick_actions_hint(ui, &p, modifier);
                        if qa.clicked() {
                            self.toast(
                                ToastKind::Info,
                                "Quick actions palette — coming soon",
                                Some(format!("{modifier} will search every command and setting.")),
                            );
                        }
                    });
                });
            });
    }

    // -----------------------------------------------------------------------
    // Instrument strip
    // -----------------------------------------------------------------------

    pub fn ui_instrument_strip(&mut self, ui: &mut Ui) {
        let p = self.palette();
        let solder = self.is_solder();
        Panel::top("om_instrument_strip")
            .exact_size(48.0)
            .frame(
                Frame::new()
                    .fill(p.panel)
                    .inner_margin(Margin::symmetric(12, 0)),
            )
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing = vec2(6.0, 0.0);

                    if !solder {
                        // Camera picker
                        let cameras = self.session.cameras.clone();
                        let mut cam_idx = self.session.camera_index;
                        let cam_name = cameras
                            .get(cam_idx)
                            .map(|c| c.name.clone())
                            .unwrap_or_else(|| "No camera".to_string());
                        ComboBox::from_id_salt("om_camera_picker")
                            .width(190.0)
                            .selected_text(RichText::new(cam_name).size(12.5).color(p.text))
                            .show_ui(ui, |ui| {
                                for (i, cam) in cameras.iter().enumerate() {
                                    ui.selectable_value(&mut cam_idx, i, cam.name.as_str());
                                }
                            });
                        if cam_idx != self.session.camera_index {
                            self.open_camera(cam_idx);
                        }

                        // Format picker
                        let formats = self.session.formats.clone();
                        let mut fmt_idx = self.session.format_index;
                        let fmt_text = formats
                            .get(fmt_idx)
                            .map(|f| format!("{}×{} @ {} fps", f.width, f.height, format_fps(f.max_fps)))
                            .unwrap_or_else(|| "No format".to_string());
                        ComboBox::from_id_salt("om_format_picker")
                            .width(148.0)
                            .selected_text(RichText::new(fmt_text).size(12.0).monospace().color(p.text))
                            .show_ui(ui, |ui| {
                                for (i, f) in formats.iter().enumerate() {
                                    let label = format!(
                                        "{}×{} @ {} fps  ·  {}",
                                        f.width,
                                        f.height,
                                        format_fps(f.max_fps),
                                        f.pixel_format.as_str().to_uppercase()
                                    );
                                    ui.selectable_value(&mut fmt_idx, i, label);
                                }
                            });
                        if fmt_idx != self.session.format_index {
                            self.change_format(fmt_idx);
                        }
                        ui.add_space(2.0);
                        theme::vline(ui, &p, 22.0);
                        ui.add_space(2.0);
                    }

                    // Capture cluster
                    let freeze_label = if self.frozen { "Unfreeze" } else { "Freeze" };
                    let freeze_icon = if self.frozen { Icon::Play } else { Icon::Freeze };
                    if widgets::action_button(
                        ui,
                        &p,
                        freeze_icon,
                        freeze_label,
                        Some("Space"),
                        self.frozen,
                        false,
                        true,
                        106.0,
                    )
                    .clicked()
                    {
                        self.toggle_freeze();
                    }
                    if widgets::action_button(
                        ui,
                        &p,
                        Icon::Snap,
                        "Snap",
                        Some("F8"),
                        false,
                        true,
                        true,
                        82.0,
                    )
                    .clicked()
                    {
                        self.do_snap();
                    }
                    let recording = self.session.recording().filter(|r| r.active).cloned();
                    if widgets::action_button(
                        ui,
                        &p,
                        Icon::Record,
                        if recording.is_some() { "Stop" } else { "Record" },
                        Some("F9"),
                        recording.is_some(),
                        false,
                        true,
                        96.0,
                    )
                    .clicked()
                    {
                        self.toggle_record();
                    }
                    if let Some(rec) = &recording {
                        rec_pill(ui, self.rec_elapsed(), &recording::encoder_tag(&rec.info));
                    }
                    if !solder
                        && widgets::action_button(
                            ui,
                            &p,
                            Icon::Reset,
                            "Reset layout",
                            None,
                            false,
                            false,
                            true,
                            124.0,
                        )
                        .clicked()
                    {
                        self.reset_layout();
                    }

                    // Right side: status + (in Solder) the locked-look chip
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
                        let backend = capitalize(&self.session.backend_name);
                        let summary = format!("{} · {}", backend, self.session.format_summary());
                        ui.label(RichText::new(summary).size(11.0).monospace().color(p.text_dim));
                        if solder {
                            theme::vline(ui, &p, 20.0);
                            let lock_chip = theme::chip_outline(
                                ui,
                                "Locked · exposure & WB",
                                p.exposure,
                                alpha(p.exposure, 130),
                            );
                            let _ = lock_chip.on_hover_text(
                                "Solder preset keeps the look steady while the iron moves (preview setting).",
                            );
                        }
                    });
                });
            });
    }

    // -----------------------------------------------------------------------
    // Status bar
    // -----------------------------------------------------------------------

    pub fn ui_status_bar(&mut self, ui: &mut Ui) {
        let p = self.palette();
        Panel::bottom("om_status_bar")
            .exact_size(26.0)
            .frame(
                Frame::new()
                    .fill(p.window)
                    .inner_margin(Margin::symmetric(12, 0)),
            )
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing = vec2(8.0, 0.0);

                    // Camera state
                    let (dot_color, status_text) = match &self.session.status {
                        SessionStatus::Live => (
                            overlay::SUCCESS,
                            if self.frozen { "Frozen" } else { "Camera live" }.to_string(),
                        ),
                        SessionStatus::NoFrames => (overlay::WARNING, "No frames".to_string()),
                        SessionStatus::Closed => (p.text_faint, "Stopped".to_string()),
                        SessionStatus::Error(e) => (overlay::DANGER, format!("Error — {e}")),
                    };
                    let (dot_rect, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
                    ui.painter().circle_filled(dot_rect.center(), 3.2, dot_color);
                    ui.label(RichText::new(status_text).size(11.5).color(p.text_dim));
                    status_sep(ui, &p);

                    // Format + measured fps
                    ui.label(
                        RichText::new(self.session.format_label())
                            .size(11.0)
                            .monospace()
                            .color(p.text_dim),
                    );
                    status_sep(ui, &p);
                    let fps_color = if self.session.fps > 0.0 { p.text_dim } else { p.text_faint };
                    ui.label(
                        RichText::new(format!("measured {}", self.measured_fps_text()))
                            .size(11.0)
                            .monospace()
                            .color(fps_color),
                    );
                    if let Some(rec) = self.session.recording() {
                        status_sep(ui, &p);
                        let (rec_rect, _) =
                            ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
                        ui.painter()
                            .circle_filled(rec_rect.center(), 3.2, overlay::DANGER);
                        ui.label(
                            RichText::new(format!(
                                "Rec: {}",
                                recording::encoder_long(&rec.info)
                            ))
                            .size(11.0)
                            .monospace()
                            .color(overlay::DANGER),
                        );
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
                        let hint = "Space Freeze · F7 Board Scan · F8 Snap · F9 Record · M Caliper · N Callout · C Calibrate · Tab Hide UI";
                        ui.label(RichText::new(hint).size(10.5).color(p.text_faint));
                        status_sep(ui, &p);

                        // Calibration chip: clickable, dot + text (never colour alone)
                        let (cal_text, calibrated) = self.mark.calibration_chip();
                        let cal_fg = if calibrated { p.success } else { p.warning };
                        if calibration_chip(ui, &p, &cal_text, cal_fg, self.mark.calib_window)
                            .clicked()
                        {
                            self.toggle_calibration_window();
                        }
                        status_sep(ui, &p);
                        ui.label(
                            RichText::new(format!("Zoom {}", self.zoom_text()))
                                .size(11.0)
                                .monospace()
                                .color(p.text_dim),
                        );
                    });
                });
            });
    }

    // -----------------------------------------------------------------------
    // Chrome toggles (title bar)
    // -----------------------------------------------------------------------

    fn leave_solder_if_needed(&mut self) {
        if self.is_solder() {
            self.apply_preset(Preset::InspectPcb);
        }
    }

    fn toggle_left_panel(&mut self) {
        self.leave_solder_if_needed();
        self.show_left = !self.show_left;
        if self.show_left && self.is_solder() {
            self.show_left = true;
        }
    }

    fn toggle_dock(&mut self) {
        self.leave_solder_if_needed();
        self.show_dock = !self.show_dock;
    }

    fn toggle_inspector(&mut self) {
        self.leave_solder_if_needed();
        self.show_inspector = !self.show_inspector;
    }
}

// ---------------------------------------------------------------------------
// Small painted pieces
// ---------------------------------------------------------------------------

/// Aperture/lens brand mark: accent ring, centre dot and four reticle ticks.
fn paint_brand(painter: &Painter, rect: Rect, p: &Palette) {
    let c = rect.center();
    painter.circle_stroke(c, 8.0, Stroke::new(1.6, p.accent));
    painter.circle_filled(c, 2.7, p.accent);
    for (dx, dy) in [(1.0_f32, 1.0_f32), (1.0, -1.0), (-1.0, 1.0), (-1.0, -1.0)] {
        let dir = vec2(dx, dy).normalized();
        painter.line_segment(
            [c + dir * 9.2, c + dir * 11.6],
            Stroke::new(1.4, alpha(p.accent, 170)),
        );
    }
}

/// Preset chip: pill with a coloured preset dot, label and chevron.
fn preset_chip(ui: &mut Ui, p: &Palette, preset: Preset, label: &str, modified: bool) -> Response {
    let font = FontId::new(12.0, FontFamily::Proportional);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), p.text);
    let width = galley.size().x + 50.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 28.0), Sense::click());
    let hovered = resp.hovered();
    let bg = if hovered { p.hover } else { p.raised };
    let border = if modified {
        alpha(p.warning, 150)
    } else if hovered {
        p.text_faint
    } else {
        p.line
    };
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(14), bg);
    painter.rect_stroke(
        rect,
        CornerRadius::same(14),
        Stroke::new(1.0, border),
        StrokeKind::Inside,
    );
    painter.circle_filled(
        pos2(rect.left() + 14.0, rect.center().y),
        3.2,
        preset.ink(p),
    );
    let galley = if hovered {
        ui.painter().layout_no_wrap(label.to_owned(), font, p.text)
    } else {
        galley
    };
    painter.galley(
        pos2(
            rect.left() + 23.0,
            rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        p.text,
    );
    let chev = Rect::from_center_size(pos2(rect.right() - 14.0, rect.center().y), Vec2::splat(12.0));
    icons::paint(painter, chev, Icon::ChevronDown, p.text_dim, 1.5);
    resp
}

/// Clickable "Quick actions" hint with a keycap.
fn quick_actions_hint(ui: &mut Ui, p: &Palette, modifier: &str) -> Response {
    let font = FontId::new(11.5, FontFamily::Proportional);
    let galley = ui
        .painter()
        .layout_no_wrap("Quick actions".to_owned(), font, p.text_dim);
    let key_font = FontId::new(9.5, FontFamily::Monospace);
    let key = ui
        .painter()
        .layout_no_wrap(modifier.to_owned(), key_font, p.text_dim);
    let key_w = (key.size().x + 10.0).max(20.0);
    let width = key_w + 6.0 + galley.size().x + 16.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 26.0), Sense::click());
    let hovered = resp.hovered();
    let painter = ui.painter();
    if hovered {
        painter.rect_filled(rect, CornerRadius::same(6), p.hover);
    }
    let key_rect = Rect::from_min_size(
        pos2(rect.left() + 8.0, rect.center().y - 8.0),
        vec2(key_w, 16.0),
    );
    painter.rect_filled(key_rect, CornerRadius::same(4), p.raised);
    painter.rect_stroke(
        key_rect,
        CornerRadius::same(4),
        Stroke::new(1.0, p.line),
        StrokeKind::Inside,
    );
    painter.text(
        key_rect.center(),
        Align2::CENTER_CENTER,
        modifier,
        FontId::new(9.5, FontFamily::Monospace),
        p.text_dim,
    );
    painter.text(
        pos2(key_rect.right() + 6.0, rect.center().y),
        Align2::LEFT_CENTER,
        "Quick actions",
        FontId::new(11.5, FontFamily::Proportional),
        if hovered { p.text } else { p.text_dim },
    );
    resp
}

/// REC pill shown beside the Record button while recording:
/// red dot + `REC mm:ss · H264 HW` (codec + hardware/software encoder).
fn rec_pill(ui: &mut Ui, secs: f32, encoder: &str) {
    let text = format!("REC {} · {}", recording::format_elapsed(secs as f64), encoder);
    let font = FontId::new(10.0, FontFamily::Monospace);
    let galley = ui
        .painter()
        .layout_no_wrap(text, font, overlay::DANGER);
    let width = galley.size().x + 28.0;
    let (rect, _) = ui.allocate_exact_size(vec2(width, 22.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(11), alpha(overlay::DANGER, 28));
    painter.rect_stroke(
        rect,
        CornerRadius::same(11),
        Stroke::new(1.0, alpha(overlay::DANGER, 150)),
        StrokeKind::Inside,
    );
    painter.circle_filled(pos2(rect.left() + 11.0, rect.center().y), 3.2, overlay::DANGER);
    painter.galley(
        pos2(rect.left() + 19.0, rect.center().y - galley.size().y * 0.5),
        galley,
        overlay::DANGER,
    );
}

/// Clickable calibration chip: status dot + text, tinted by calibration state.
fn calibration_chip(ui: &mut Ui, p: &Palette, text: &str, fg: Color32, active: bool) -> Response {
    let galley = ui.painter().layout_no_wrap(
        text.to_owned(),
        FontId::new(11.0, FontFamily::Proportional),
        fg,
    );
    let w = galley.size().x + 19.0 + 10.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 20.0), Sense::click());
    let hovered = resp.hovered();
    let bg = if active {
        alpha(fg, 36)
    } else if hovered {
        alpha(fg, 24)
    } else {
        alpha(fg, 12)
    };
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(10), bg);
    painter.rect_stroke(
        rect,
        CornerRadius::same(10),
        Stroke::new(1.0, alpha(fg, if active || hovered { 180 } else { 90 })),
        StrokeKind::Inside,
    );
    painter.circle_filled(pos2(rect.left() + 11.0, rect.center().y), 3.0, fg);
    painter.galley(
        pos2(rect.left() + 19.0, rect.center().y - galley.size().y * 0.5),
        galley,
        fg,
    );
    let _ = p;
    resp.on_hover_text("Calibration — click to pick two points on a known length (C)")
}

fn status_sep(ui: &mut Ui, p: &Palette) {
    let (rect, _) = ui.allocate_exact_size(vec2(7.0, 14.0), Sense::hover());
    let x = rect.center().x;
    ui.painter().line_segment(
        [pos2(x, rect.top()), pos2(x, rect.bottom())],
        Stroke::new(1.0, p.line),
    );
}

fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}
