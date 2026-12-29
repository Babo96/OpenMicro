//! Camera popout: a second native OS window (egui immediate viewport) that
//! mirrors the live camera canvas, fully interactive and sharing the same
//! `MarkingState` document, selection, tool and frozen camera frame with the
//! main window. Only the view transform (zoom/pan/fit) and DPI are per-window.
//!
//! The popout is rendered from the root `App::ui` each pass while
//! `popout_open` is set. Around the render `self.canvas` and `self.popout_canvas`
//! are swapped (and `self.ppp` is saved/restored) so every existing canvas,
//! zoom, fit and pan routine operates on the popout's own `CanvasState`.

use eframe::egui::{
    CentralPanel, Context, Frame, Key, Margin, Modifiers, ViewportBuilder, ViewportCommand,
    ViewportId,
};

use crate::app::{CanvasState, OpenMicroApp};
use crate::marking::{CanvasTarget, Tool};
use crate::widgets;

/// Title of the popout window.
pub const POPOUT_TITLE: &str = "OpenMicro — Camera";
/// Window title suffix / stable id hash; the viewport id is stable across
/// close/reopen so the OS window is recreated cleanly.
pub const POPOUT_VIEWPORT_HASH: &str = "openmicro-camera-popout";

/// Stable viewport id of the popout (never the root viewport).
pub fn popout_viewport_id() -> ViewportId {
    ViewportId::from_hash_of(POPOUT_VIEWPORT_HASH)
}

/// Swap the main and popout view transforms. Called twice around a popout
/// render: first swap puts the active transform in `self.canvas` (which the
/// canvas code mutates), second swap restores the main view and stores the
/// popout's updated view in `popout_canvas`.
pub fn swap_canvas(main: &mut CanvasState, popout: &mut CanvasState) {
    std::mem::swap(main, popout);
}

/// State transition for opening the popout: a fresh view transform (fit mode,
/// so the popout fits its own size/DPI), open flag set, fullscreen cleared.
pub fn open_popout_state(open: &mut bool, fullscreen: &mut bool, canvas: &mut CanvasState) {
    *canvas = CanvasState::default();
    *open = true;
    *fullscreen = false;
}

/// State transition for closing the popout (window close button, top-bar
/// toggle, or shortcut). The viewport is removed on the next pass because
/// `show_viewport_immediate` is no longer called.
pub fn close_popout_state(open: &mut bool, fullscreen: &mut bool) {
    *open = false;
    *fullscreen = false;
}

/// Every action the popout's keyboard shortcuts can trigger (the camera-canvas
/// subset of the main window's shortcuts, operating on the shared state).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PopoutAction {
    Freeze,
    Snap,
    Record,
    Fit,
    Zoom100,
    ZoomIn,
    ZoomOut,
    CycleZoom,
    Escape,
    SelectTool,
    Tool(Tool),
    ToggleCalibration,
    PinLast,
    Delete,
    Undo,
    Redo,
    CycleTraceSnap,
    FinishTrace,
    ToggleFullscreen,
}

/// Pure shortcut mapping for the popout window: `Key` + modifiers → action.
/// Mirrors the main camera-canvas bindings without the Library/panel routing.
pub fn popout_shortcut(key: Key, modifiers: Modifiers) -> Option<PopoutAction> {
    // Undo / redo: Cmd+Z, Shift+Cmd+Z, Ctrl+Z / Ctrl+Shift+Z, Ctrl+Y.
    if modifiers.command || modifiers.ctrl || modifiers.mac_cmd {
        return match key {
            Key::Z if modifiers.shift => Some(PopoutAction::Redo),
            Key::Z => Some(PopoutAction::Undo),
            Key::Y => Some(PopoutAction::Redo),
            _ => None,
        };
    }
    if modifiers.alt || modifiers.shift {
        return None;
    }
    Some(match key {
        Key::Space => PopoutAction::Freeze,
        Key::F8 => PopoutAction::Snap,
        Key::F9 => PopoutAction::Record,
        Key::F => PopoutAction::Fit,
        Key::Num1 => PopoutAction::Zoom100,
        Key::Plus | Key::Equals => PopoutAction::ZoomIn,
        Key::Minus => PopoutAction::ZoomOut,
        Key::Z => PopoutAction::CycleZoom,
        Key::Escape => PopoutAction::Escape,
        Key::V => PopoutAction::SelectTool,
        Key::N => PopoutAction::Tool(Tool::Callout),
        Key::T => PopoutAction::Tool(Tool::Text),
        Key::B => PopoutAction::Tool(Tool::Highlight),
        Key::A => PopoutAction::Tool(Tool::Arrow),
        Key::P => PopoutAction::Tool(Tool::Pin),
        Key::G => PopoutAction::Tool(Tool::Trace),
        Key::D => PopoutAction::Tool(Tool::AutoTrace),
        Key::M => PopoutAction::Tool(Tool::QuickCaliper),
        Key::C => PopoutAction::ToggleCalibration,
        Key::K => PopoutAction::PinLast,
        Key::Delete | Key::Backspace => PopoutAction::Delete,
        Key::Q => PopoutAction::CycleTraceSnap,
        Key::Enter => PopoutAction::FinishTrace,
        Key::F11 => PopoutAction::ToggleFullscreen,
        _ => return None,
    })
}

const POPOUT_PLAIN_KEYS: &[Key] = &[
    Key::Space,
    Key::F8,
    Key::F9,
    Key::F,
    Key::Num1,
    Key::Plus,
    Key::Equals,
    Key::Minus,
    Key::Z,
    Key::Escape,
    Key::V,
    Key::N,
    Key::T,
    Key::B,
    Key::A,
    Key::P,
    Key::G,
    Key::D,
    Key::M,
    Key::C,
    Key::K,
    Key::Delete,
    Key::Backspace,
    Key::Q,
    Key::Enter,
    Key::F11,
];

impl OpenMicroApp {
    /// Toggle the camera popout window. Opening resets the popout's own view
    /// transform to Fit; closing commits a popout-owned inline label and hands
    /// ownership back to the main window.
    pub fn toggle_camera_popout(&mut self) {
        if self.popout_open {
            self.finish_popout_close();
        } else {
            open_popout_state(
                &mut self.popout_open,
                &mut self.popout_fullscreen,
                &mut self.popout_canvas,
            );
        }
    }

    /// Shared close cleanup (top-bar toggle, OS close button): commit an inline
    /// text entry owned by the popout so the main window never shows a stale
    /// editor, reset ownership, and clear the window flags. The calibration
    /// window / markings / selection live in shared state and stay as-is (the
    /// calibration window keeps rendering in the main window if it was open).
    fn finish_popout_close(&mut self) {
        self.mark.release_text_entry_from(CanvasTarget::Popout);
        close_popout_state(&mut self.popout_open, &mut self.popout_fullscreen);
    }

    /// Render the popout viewport for this pass (call only while
    /// `self.popout_open`, from the root `App::ui`).
    pub fn ui_camera_popout(&mut self, ctx: &Context) {
        if !self.popout_open {
            return;
        }
        let builder = ViewportBuilder::default()
            .with_title(POPOUT_TITLE)
            .with_inner_size([1120.0, 700.0])
            .with_min_inner_size([420.0, 280.0])
            .with_app_id("dev.openmicro.camera");

        // Temporarily lend the popout its own view transform; restore the
        // main view (and main DPI) before returning to the root pass.
        let main_ppp = self.ppp;
        swap_canvas(&mut self.canvas, &mut self.popout_canvas);
        let mut close_requested = false;
        ctx.show_viewport_immediate(popout_viewport_id(), builder, |ui, _class| {
            let vctx = ui.ctx().clone();
            // Keyboard shortcuts for the popout's own input state (never the
            // root `handle_shortcuts`, which routes to Library/panel actions).
            self.handle_popout_shortcuts(&vctx);

            let p = self.palette();
            CentralPanel::default()
                .frame(Frame::new().fill(p.canvas).inner_margin(Margin::same(0)))
                .show(ui, |ui| {
                    self.ui_canvas_for(ui, CanvasTarget::Popout);
                });
            // Calibration window (shared state, per-viewport ids/position).
            self.ui_calibration_window(&vctx, CanvasTarget::Popout);
            // Shared toasts, lifted above the floating marking palette / HUD.
            let now = self.time;
            widgets::show_toasts(&vctx, &p, &mut self.toasts, now, 56.0);

            // OS window close button: clean up after the viewport pass.
            if vctx.input(|i| i.viewport().close_requested()) {
                close_requested = true;
            }
        });
        self.ppp = main_ppp;
        swap_canvas(&mut self.canvas, &mut self.popout_canvas);
        if close_requested {
            self.finish_popout_close();
            ctx.request_repaint();
        }
    }

    /// Popout keyboard shortcuts. Runs on the popout viewport's own input
    /// state, so it never double-fires with the main window's
    /// `handle_shortcuts`. Main-only modal windows (Settings, two-sided
    /// alignment, focus stacking) do not suppress these; instead any text
    /// field focused in the popout (inline label editor, calibration window)
    /// keeps the keys via `egui_wants_keyboard_input`.
    pub fn handle_popout_shortcuts(&mut self, ctx: &Context) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        // Undo / redo (same modifier bindings as the main window).
        let (undo, redo) = ctx.input_mut(|i| {
            let redo = i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z)
                | i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::Z)
                | i.consume_key(Modifiers::COMMAND, Key::Y)
                | i.consume_key(Modifiers::CTRL, Key::Y);
            let undo = i.consume_key(Modifiers::COMMAND, Key::Z)
                | i.consume_key(Modifiers::CTRL, Key::Z);
            (undo, redo)
        });
        if redo {
            self.redo_marking();
        } else if undo {
            self.undo_marking();
        }

        let pressed: Vec<Key> = ctx.input_mut(|i| {
            POPOUT_PLAIN_KEYS
                .iter()
                .copied()
                .filter(|k| i.consume_key(Modifiers::NONE, *k))
                .collect()
        });
        for key in pressed {
            if let Some(action) = popout_shortcut(key, Modifiers::NONE) {
                self.apply_popout_action(action, ctx);
            }
        }
    }

    fn apply_popout_action(&mut self, action: PopoutAction, ctx: &Context) {
        match action {
            PopoutAction::Freeze => self.toggle_freeze(),
            PopoutAction::Snap => self.do_snap(),
            PopoutAction::Record => self.toggle_record(),
            PopoutAction::Fit => self.fit_view(),
            PopoutAction::Zoom100 => self.zoom_to_100(),
            PopoutAction::ZoomIn => self.zoom_by(1.25, None),
            PopoutAction::ZoomOut => self.zoom_by(0.8, None),
            PopoutAction::CycleZoom => self.cycle_zoom(),
            PopoutAction::Escape => {
                // Never closes the popout; leaves Board Scan Preview mode first,
                // otherwise commits/cancels/escapes like the main canvas.
                if self.board_scan.mode_active && self.board_scan.preview_mode {
                    self.board_scan.set_preview_mode(false);
                    self.reset_canvas_for_board_mode();
                } else {
                    self.mark.escape();
                }
            }
            PopoutAction::SelectTool => self.cancel_tool(),
            PopoutAction::Tool(tool) => self.set_tool(tool),
            PopoutAction::ToggleCalibration => self.toggle_calibration_window(),
            PopoutAction::PinLast => self.pin_last_measurement(),
            PopoutAction::Delete => self.delete_selected_marking(),
            PopoutAction::Undo => self.undo_marking(),
            PopoutAction::Redo => self.redo_marking(),
            PopoutAction::CycleTraceSnap => {
                if self.mark.tool == Tool::Trace && self.mark.text_entry.is_none() {
                    self.mark.trace.cycle_snap();
                }
            }
            PopoutAction::FinishTrace => {
                if self.mark.trace_path_open() {
                    self.mark.finish_trace_path();
                }
            }
            PopoutAction::ToggleFullscreen => {
                self.popout_fullscreen = !self.popout_fullscreen;
                // Targets the popout: this runs inside its viewport pass.
                ctx.send_viewport_cmd(ViewportCommand::Fullscreen(self.popout_fullscreen));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{self, vec2, Modifiers};

    #[test]
    fn shortcut_maps_every_tool_key() {
        let cases = [
            (Key::V, PopoutAction::SelectTool),
            (Key::N, PopoutAction::Tool(Tool::Callout)),
            (Key::T, PopoutAction::Tool(Tool::Text)),
            (Key::B, PopoutAction::Tool(Tool::Highlight)),
            (Key::A, PopoutAction::Tool(Tool::Arrow)),
            (Key::P, PopoutAction::Tool(Tool::Pin)),
            (Key::G, PopoutAction::Tool(Tool::Trace)),
            (Key::D, PopoutAction::Tool(Tool::AutoTrace)),
            (Key::M, PopoutAction::Tool(Tool::QuickCaliper)),
        ];
        for (key, action) in cases {
            assert_eq!(popout_shortcut(key, Modifiers::NONE), Some(action), "{key:?}");
        }
    }

    #[test]
    fn shortcut_maps_zoom_freeze_and_misc_keys() {
        let cases = [
            (Key::Space, PopoutAction::Freeze),
            (Key::F8, PopoutAction::Snap),
            (Key::F9, PopoutAction::Record),
            (Key::F, PopoutAction::Fit),
            (Key::Num1, PopoutAction::Zoom100),
            (Key::Plus, PopoutAction::ZoomIn),
            (Key::Equals, PopoutAction::ZoomIn),
            (Key::Minus, PopoutAction::ZoomOut),
            (Key::Z, PopoutAction::CycleZoom),
            (Key::Escape, PopoutAction::Escape),
            (Key::C, PopoutAction::ToggleCalibration),
            (Key::K, PopoutAction::PinLast),
            (Key::Delete, PopoutAction::Delete),
            (Key::Backspace, PopoutAction::Delete),
            (Key::Q, PopoutAction::CycleTraceSnap),
            (Key::Enter, PopoutAction::FinishTrace),
            (Key::F11, PopoutAction::ToggleFullscreen),
        ];
        for (key, action) in cases {
            assert_eq!(popout_shortcut(key, Modifiers::NONE), Some(action), "{key:?}");
        }
    }

    #[test]
    fn shortcut_maps_undo_redo_with_modifiers_only() {
        let cmd = Modifiers::COMMAND;
        let ctrl = Modifiers::CTRL;
        let shift = Modifiers::SHIFT;
        assert_eq!(popout_shortcut(Key::Z, cmd), Some(PopoutAction::Undo));
        assert_eq!(popout_shortcut(Key::Z, ctrl), Some(PopoutAction::Undo));
        assert_eq!(popout_shortcut(Key::Z, cmd | shift), Some(PopoutAction::Redo));
        assert_eq!(popout_shortcut(Key::Z, ctrl | shift), Some(PopoutAction::Redo));
        assert_eq!(popout_shortcut(Key::Y, cmd), Some(PopoutAction::Redo));
        assert_eq!(popout_shortcut(Key::Y, ctrl), Some(PopoutAction::Redo));
        // Unmodified Z is the zoom cycle, not undo.
        assert_eq!(popout_shortcut(Key::Z, Modifiers::NONE), Some(PopoutAction::CycleZoom));
        // Other modified keys are left to the focused widget / OS.
        assert_eq!(popout_shortcut(Key::A, cmd), None);
        assert_eq!(popout_shortcut(Key::N, ctrl), None);
        assert_eq!(popout_shortcut(Key::C, cmd | shift), None);
        assert_eq!(popout_shortcut(Key::Tab, Modifiers::NONE), None);
        assert_eq!(popout_shortcut(Key::F7, Modifiers::NONE), None);
    }

    #[test]
    fn canvas_swap_preserves_main_view_across_popout_render() {
        let mut main = CanvasState {
            zoom: 7.5,
            pan: vec2(42.0, -18.0),
            fit_zoom: 1.0,
            fit_requested: false,
            fit_active: false,
            last_dims: [1920, 1080],
            last_rect: egui::Rect::from_min_size(egui::pos2(0.0, 0.0), vec2(900.0, 600.0)),
        };
        let main_before = main.clone();
        let mut popout = CanvasState::default();

        // Enter popout render: the popout view transform is now the active one.
        swap_canvas(&mut main, &mut popout);
        assert!(main.fit_active && main.fit_requested);
        // Simulate popout canvas interactions (fit to its own rect, zoom in).
        main.last_rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), vec2(1120.0, 700.0));
        main.zoom = 2.25;
        main.pan = vec2(-10.0, 6.0);
        main.fit_requested = false;
        main.fit_active = false;
        // Exit popout render: main view restored, popout view stored separately.
        swap_canvas(&mut main, &mut popout);

        assert_eq!(main.zoom, main_before.zoom);
        assert_eq!(main.pan, main_before.pan);
        assert_eq!(main.last_dims, main_before.last_dims);
        assert_eq!(main.last_rect, main_before.last_rect);
        assert_eq!(main.fit_requested, main_before.fit_requested);
        assert_eq!(main.fit_active, main_before.fit_active);
        assert_eq!(popout.zoom, 2.25);
        assert_eq!(popout.pan, vec2(-10.0, 6.0));
        assert_eq!(popout.last_rect.width(), 1120.0);
    }

    #[test]
    fn open_close_transitions_reset_popout_canvas_and_flags() {
        let mut open = false;
        let mut fullscreen = true;
        let mut canvas = CanvasState {
            zoom: 9.0,
            pan: vec2(5.0, 5.0),
            fit_zoom: 9.0,
            fit_requested: false,
            fit_active: false,
            last_dims: [640, 480],
            last_rect: egui::Rect::from_min_size(egui::pos2(1.0, 2.0), vec2(300.0, 200.0)),
        };
        open_popout_state(&mut open, &mut fullscreen, &mut canvas);
        assert!(open);
        assert!(!fullscreen);
        let fresh = canvas.clone();
        assert!(fresh.fit_requested && fresh.fit_active);
        assert_eq!(fresh.zoom, 1.0);
        assert_eq!(fresh.pan, vec2(0.0, 0.0));
        assert_eq!(fresh.last_dims, [0, 0]);
        assert_eq!(fresh.last_rect, egui::Rect::NOTHING);

        // Closing clears both flags; reopening resets the view transform again.
        fullscreen = true;
        close_popout_state(&mut open, &mut fullscreen);
        assert!(!open);
        assert!(!fullscreen);
        canvas.zoom = 4.0;
        open_popout_state(&mut open, &mut fullscreen, &mut canvas);
        assert!(open);
        assert!(canvas.fit_requested && canvas.fit_active);
        assert_eq!(canvas.zoom, 1.0);
    }
}
