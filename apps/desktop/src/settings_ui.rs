//! Settings window: configure the Library folder (a host filesystem path).
//!
//! Persisted via `settings.rs`; applying rescans the Library immediately and
//! updates the active library root used by snaps, board exports and recordings.

use std::path::{Path, PathBuf};

use eframe::egui::{self, Align, Context, FontFamily, FontId, Layout, RichText};

use crate::app::OpenMicroApp;
use crate::icons::Icon;
use crate::library_ui::{lib_button, BtnKind};
use crate::theme;
use crate::widgets::ToastKind;

/// Transient UI state of the Settings window (draft text field, errors).
pub struct SettingsUiState {
    pub open: bool,
    /// Text currently in the "Library folder" field.
    pub draft_root: String,
    /// Validation / save error shown inline.
    pub error: Option<String>,
    /// Non-existent folder from the last Apply; offers "Create folder & apply".
    pub missing: Option<PathBuf>,
}

impl Default for SettingsUiState {
    fn default() -> Self {
        Self {
            open: false,
            draft_root: String::new(),
            error: None,
            missing: None,
        }
    }
}

impl OpenMicroApp {
    /// Open the Settings window with the persisted library folder pre-filled.
    pub fn open_settings_window(&mut self) {
        self.settings_ui.open = true;
        self.settings_ui.error = None;
        self.settings_ui.missing = None;
        let current = self
            .settings
            .library_root
            .clone()
            .unwrap_or_else(crate::library::default_library_root);
        self.settings_ui.draft_root = current.display().to_string();
    }

    /// Close the Settings window without applying anything.
    pub fn close_settings_window(&mut self) {
        self.settings_ui.open = false;
        self.settings_ui.error = None;
        self.settings_ui.missing = None;
    }

    /// Validate + persist the draft library folder, update the active root and
    /// rescan the Library immediately. On a missing folder the error is shown
    /// inline together with a "Create folder & apply" offer; a path that is
    /// not a folder or a failed save keeps the window open with an error.
    pub fn apply_settings_draft(&mut self) {
        let default_root = crate::library::default_library_root();
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let parsed = match crate::settings::normalize_library_root(
            &self.settings_ui.draft_root,
            &default_root,
            home.as_deref(),
        ) {
            Ok(parsed) => parsed,
            Err(e) => {
                self.settings_ui.error = Some(e);
                self.settings_ui.missing = None;
                return;
            }
        };
        if let Some(p) = &parsed {
            if !p.exists() {
                self.settings_ui.error =
                    Some(format!("That folder does not exist yet: {}", p.display()));
                self.settings_ui.missing = Some(p.clone());
                return;
            }
            if !p.is_dir() {
                self.settings_ui.error =
                    Some(format!("That path is not a folder: {}", p.display()));
                self.settings_ui.missing = None;
                return;
            }
        }
        let mut new_settings = self.settings.clone();
        new_settings.library_root = parsed;
        if let Err(e) = crate::settings::save_settings(&self.settings_path, &new_settings) {
            self.settings_ui.error = Some(format!("Could not save settings: {e}"));
            self.settings_ui.missing = None;
            return;
        }
        self.settings = new_settings;
        let active = crate::library::init_active_library_root(&self.settings);
        self.library_ui.clear_thumbnails();
        let changed = self.library.set_root(&active);
        self.settings_ui.open = false;
        self.settings_ui.error = None;
        self.settings_ui.missing = None;
        self.settings_ui.draft_root = active.display().to_string();
        let detail = if crate::library::env_library_override().is_some() {
            format!(
                "Saved. OPENMICRO_LIBRARY_DIR is set and overrides it — active folder: {}",
                active.display()
            )
        } else {
            format!("Library root · {}", active.display())
        };
        self.toast(
            ToastKind::Success,
            if changed {
                "Library folder updated"
            } else {
                "Settings saved"
            },
            Some(detail),
        );
    }

    /// Draw the Settings window (no-op when closed).
    pub fn ui_settings_window(&mut self, ctx: &Context) {
        if !self.settings_ui.open {
            return;
        }
        let p = self.palette();
        let default_root = crate::library::default_library_root();
        let active_now = crate::library::library_root();
        let env_override = crate::library::env_library_override();
        let mut open = true;
        let mut browse = false;
        let mut use_default = false;
        let mut apply = false;
        let mut cancel = false;
        let mut create_missing = false;

        egui::Window::new("Settings")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(560.0)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_width(530.0);
                theme::section_label(ui, &p, "Library");
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Library folder")
                        .size(12.5)
                        .strong()
                        .color(p.text),
                );
                ui.add(
                    egui::Label::new(
                        RichText::new("Snaps, finished board sides, alignment exports and recordings are saved to this folder, and the Library browses it.")
                            .size(11.0)
                            .color(p.text_dim),
                    )
                    .wrap(),
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(6.0, 0.0);
                    let field_w = (ui.available_width() - 92.0).max(160.0);
                    ui.add_sized(
                        egui::vec2(field_w, 28.0),
                        egui::TextEdit::singleline(&mut self.settings_ui.draft_root)
                            .hint_text("Folder path (empty = default)")
                            .font(FontId::new(12.0, FontFamily::Monospace)),
                    );
                    if lib_button(ui, &p, None, "Browse…", BtnKind::Normal, true, 28.0, 0.0)
                        .on_hover_text("Pick an existing folder")
                        .clicked()
                    {
                        browse = true;
                    }
                });
                ui.add_space(6.0);
                let default_text = format!("Default · {}", default_root.display());
                ui.add(
                    egui::Label::new(
                        RichText::new(&default_text)
                            .size(10.5)
                            .monospace()
                            .color(p.text_faint),
                    )
                    .truncate(),
                )
                .on_hover_text(&default_text);
                let active_text = format!("Active now · {}", active_now.display());
                ui.add(
                    egui::Label::new(
                        RichText::new(&active_text)
                            .size(10.5)
                            .monospace()
                            .color(p.text_dim),
                    )
                    .truncate(),
                )
                .on_hover_text(&active_text);
                if let Some(env) = &env_override {
                    ui.add_space(4.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!(
                                "OPENMICRO_LIBRARY_DIR={} is set and currently overrides this setting.",
                                env.display()
                            ))
                            .size(10.5)
                            .color(p.warning),
                        )
                        .wrap(),
                    );
                }
                ui.add_space(8.0);
                if let Some(err) = self.settings_ui.error.clone() {
                    ui.add(
                        egui::Label::new(RichText::new(format!("! {err}")).size(11.5).color(p.warning))
                            .wrap(),
                    );
                    ui.add_space(4.0);
                }
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(6.0, 0.0);
                    if lib_button(
                        ui,
                        &p,
                        None,
                        "Use default",
                        BtnKind::Normal,
                        true,
                        28.0,
                        0.0,
                    )
                    .on_hover_text(format!("Use {}", default_root.display()))
                    .clicked()
                    {
                        use_default = true;
                    }
                    if self.settings_ui.missing.is_some()
                        && lib_button(
                            ui,
                            &p,
                            Some(Icon::Plus),
                            "Create folder & apply",
                            BtnKind::Accent,
                            true,
                            28.0,
                            0.0,
                        )
                        .clicked()
                    {
                        create_missing = true;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if lib_button(ui, &p, None, "Cancel", BtnKind::Normal, true, 28.0, 0.0)
                            .clicked()
                        {
                            cancel = true;
                        }
                        if lib_button(
                            ui,
                            &p,
                            Some(Icon::Check),
                            "Apply",
                            BtnKind::Accent,
                            true,
                            28.0,
                            0.0,
                        )
                        .clicked()
                        {
                            apply = true;
                        }
                    });
                });
                ui.add_space(8.0);
                ui.separator();
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Settings file").size(10.5).color(p.text_faint));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let sp = self.settings_path.display().to_string();
                        ui.add(
                            egui::Label::new(
                                RichText::new(&sp)
                                    .size(10.0)
                                    .monospace()
                                    .color(p.text_faint),
                            )
                            .truncate(),
                        )
                        .on_hover_text(&sp);
                    });
                });
                ui.label(
                    RichText::new("Apply saves immediately and rescans the Library. Cancel closes without changes.")
                        .size(10.5)
                        .color(p.text_faint),
                );
            });

        if use_default {
            self.settings_ui.draft_root = default_root.display().to_string();
            self.settings_ui.error = None;
            self.settings_ui.missing = None;
        }
        if browse {
            let draft = self.settings_ui.draft_root.trim().to_string();
            let draft_path = PathBuf::from(&draft);
            let start = if draft_path.is_dir() {
                draft_path
            } else if active_now.is_dir() {
                active_now.clone()
            } else {
                default_root
                    .ancestors()
                    .find(|p| p.is_dir())
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| default_root.clone())
            };
            if let Some(folder) = rfd::FileDialog::new()
                .set_title("Choose library folder")
                .set_directory(&start)
                .pick_folder()
            {
                self.settings_ui.draft_root = folder.display().to_string();
                self.settings_ui.error = None;
                self.settings_ui.missing = None;
            }
        }
        if create_missing {
            if let Some(path) = self.settings_ui.missing.clone() {
                match std::fs::create_dir_all(&path) {
                    Ok(()) => {
                        self.settings_ui.missing = None;
                        self.settings_ui.error = None;
                        self.apply_settings_draft();
                    }
                    Err(e) => {
                        self.settings_ui.error =
                            Some(format!("Could not create {}: {e}", path.display()));
                    }
                }
            }
        }
        if apply {
            self.apply_settings_draft();
        }
        if cancel || !open {
            self.close_settings_window();
        }
    }
}
