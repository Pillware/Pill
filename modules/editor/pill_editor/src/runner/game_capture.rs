//! Game input capture: the Game view taking the keyboard and mouse while a
//! session plays.
//!
//! # Responsibilities
//!
//! - Holds the capture flag: a left press in the game child window during a
//!   playing, unpaused session gives the game the keyboard and mouse.
//! - Decides which editor shortcuts still run while the game holds the input:
//!   the release command, and Play/Pause on a chord with a modifier.
//! - Ends capture: the release command, Stop, Pause, a window losing focus and
//!   a module or project reload all hand the input back to the editor.
//! - Applies the game's [`CursorRequest`] to the game view's window after the
//!   frame while captured, and puts a free, visible cursor back on release.
//!
//! # Design
//!
//! Keys follow the OS focus, and the keymap sees every window's key press
//! through [`EditorWindow::run_gizmo_shortcut`](super::transform_gizmo), so
//! the filter lives where a chord resolves. The state is the executable's: the
//! capture flag, the game's window, the routing of its events and the cursor
//! are all owned here, so only the release-key hint goes to the shell and only
//! the game's [`CursorRequest`] is read from the engine.

// External crates
use pill_core::telemetry::telemetry_target;
use pill_core::{debug, warn};
use pill_editor_core::boundary::ShellGameCapture;
use pill_editor_core::commands::CommandRegistry;
use pill_engine_core::input::{ButtonState, Modifiers as EngineModifiers, MouseButton};
use pill_engine_core::{CursorMode, CursorRequest, InputEvent, RunMode};
use winit::window::CursorGrabMode;

// Current crate
use super::editor_window::EditorWindow;

// =============================================================================
// Shortcut Filter
// =============================================================================

/// Returns whether `command_id` runs while the game holds the input.
///
/// The release command always runs, so the input can always be taken back. Play
/// and Pause run only on a chord carrying a modifier: the game keeps every
/// plain key, and a bare pause key such as Blender's Space belongs to the game.
/// Every other shortcut, Step and the tool keys included, goes to the game.
/// The filter reads the command the registry resolved, so a keybindings
/// override that moves Pause to a bare key sends that chord to the game too.
pub(super) fn is_editor_shortcut_kept(command_id: &str, modifiers: EngineModifiers) -> bool {
    if command_id == "editor.game_input_release" {
        return true;
    }
    let carries_modifier = modifiers.control || modifiers.alt || modifiers.shift;
    carries_modifier && matches!(command_id, "editor.play_toggle" | "editor.pause_toggle")
}

/// Returns the cursor the game view has to hold: the game's request while the
/// input is captured, and a free, visible cursor otherwise. A session that
/// asked for nothing confines the cursor and keeps it visible.
pub(super) fn resolve_game_cursor(
    game_input_captured: bool,
    cursor_request: Option<CursorRequest>,
) -> CursorRequest {
    if game_input_captured {
        cursor_request.unwrap_or_default()
    } else {
        CursorRequest {
            mode: CursorMode::Free,
            visible: true,
        }
    }
}

/// Translates the engine's cursor mode into the window's grab mode.
pub(super) fn to_grab_mode(cursor_mode: CursorMode) -> CursorGrabMode {
    match cursor_mode {
        CursorMode::Free => CursorGrabMode::None,
        CursorMode::Confined => CursorGrabMode::Confined,
        CursorMode::Locked => CursorGrabMode::Locked,
    }
}

/// Writes the cursor mode as the logs spell it.
pub(super) fn cursor_mode_log_name(cursor_mode: CursorMode) -> &'static str {
    match cursor_mode {
        CursorMode::Free => "free",
        CursorMode::Confined => "confined",
        CursorMode::Locked => "locked",
    }
}

// =============================================================================
// Capture State
// =============================================================================

impl EditorWindow {
    /// Gives the game the keyboard and mouse after a press inside its window.
    ///
    /// Only a left press in the game window, while a session plays and is not
    /// paused, starts a capture; a press over the shell's own chips does not.
    /// The press that starts it still reaches the game.
    pub(super) fn capture_game_input_on_press(
        &mut self,
        input_event: &InputEvent,
        is_game_window: bool,
        pointer_over_ui: bool,
    ) {
        if self.game_input_captured || !is_game_window || pointer_over_ui {
            return;
        }
        let is_left_press = matches!(
            input_event,
            InputEvent::MouseButton {
                button: MouseButton::Left,
                state: ButtonState::Pressed,
            }
        );
        if !is_left_press {
            return;
        }
        if !self.game_accepts_capture() {
            return;
        }
        self.enter_game_capture("click");
    }

    /// Whether a session is playing and its systems are running, the state a
    /// click may start a capture from.
    fn game_accepts_capture(&self) -> bool {
        let engine = self.host.host().engine();
        engine.run_mode() == RunMode::Playing && !engine.systems_paused()
    }

    /// Gives the game the keyboard and mouse, and the cursor it asked for.
    pub(super) fn enter_game_capture(&mut self, via: &str) {
        if self.game_input_captured {
            return;
        }
        self.game_input_captured = true;
        debug!(
            target: telemetry_target::EDITOR,
            via,
            "game input captured"
        );
        self.apply_game_cursor();
    }

    /// Hands the keyboard and mouse back to the editor, and frees the cursor.
    pub(super) fn release_game_input(&mut self, reason: &str) {
        if !self.game_input_captured {
            return;
        }
        self.game_input_captured = false;
        debug!(
            target: telemetry_target::EDITOR,
            reason,
            "game input released"
        );
        self.apply_game_cursor();
    }

    /// Applies the cursor the game asked for to the game view's window, and a
    /// free, visible cursor when nothing is captured.
    ///
    /// The request is the world's [`CursorRequest`]. It is applied when a
    /// capture starts or ends, and again after each frame runs, so a change
    /// the session makes during the frame reaches the window then. A session
    /// that asked for nothing is confined and kept visible. The record holds
    /// what the window accepted, not what was asked for, so a refused grab
    /// reports `free`. A call that asks for the cursor already applied makes
    /// no window call.
    pub(super) fn apply_game_cursor(&mut self) {
        let cursor_request = if self.game_input_captured {
            self.host
                .host()
                .engine()
                .world()
                .get_resource::<CursorRequest>()
                .copied()
        } else {
            None
        };
        let game_cursor = resolve_game_cursor(self.game_input_captured, cursor_request);
        if game_cursor == self.applied_game_cursor {
            return;
        }
        let Some(game_surface) = &self.game_surface else {
            return;
        };
        let applied_cursor_mode = match game_surface
            .window
            .set_cursor_grab(to_grab_mode(game_cursor.mode))
        {
            Ok(()) => game_cursor.mode,
            Err(error) => {
                warn!(
                    target: telemetry_target::EDITOR,
                    mode = cursor_mode_log_name(game_cursor.mode),
                    %error,
                    "game cursor grab refused"
                );
                CursorMode::Free
            }
        };
        game_surface.window.set_cursor_visible(game_cursor.visible);
        self.applied_game_cursor = CursorRequest {
            mode: applied_cursor_mode,
            visible: game_cursor.visible,
        };
        debug!(
            target: telemetry_target::EDITOR,
            mode = cursor_mode_log_name(applied_cursor_mode),
            visible = game_cursor.visible,
            "game cursor"
        );
    }

    /// Publishes the hint the Game view shows while the game holds the input:
    /// the key that releases it, as the keymap currently spells it.
    pub(super) fn shell_game_capture(&self) -> Option<ShellGameCapture> {
        if !self.game_input_captured {
            return None;
        }
        let world = self.host.host().engine().world();
        let release_key = world
            .get_resource::<CommandRegistry>()
            .and_then(|registry| {
                registry
                    .effective_chords("editor.game_input_release")
                    .first()
                    .copied()
            })
            .map(|chord| chord.to_string())
            .unwrap_or_else(|| "f1".to_string());
        Some(ShellGameCapture { release_key })
    }

    /// Ends a capture when the session or the host ends it. Stop and Pause
    /// are noticed here, once each, so every path that stops or pauses (the
    /// toolbar, the menu, a shortcut and the scripted channel) releases the
    /// input.
    pub(super) fn track_game_capture(&mut self) {
        let (run_mode, paused) = {
            let engine = self.host.host().engine();
            (engine.run_mode(), engine.systems_paused())
        };
        let was_paused = self.last_paused;
        self.last_paused = paused;
        if !self.game_input_captured {
            return;
        }
        if run_mode != RunMode::Playing {
            self.release_game_input("stop");
        } else if paused && !was_paused {
            self.release_game_input("pause");
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// A chord with no modifier held: the plain keys belong to the game.
    fn plain_modifiers() -> EngineModifiers {
        EngineModifiers {
            shift: false,
            control: false,
            alt: false,
            super_key: false,
        }
    }

    /// The release command runs without a modifier, so the input can always be
    /// taken back.
    #[test]
    fn the_release_command_is_always_kept() {
        assert!(is_editor_shortcut_kept(
            "editor.game_input_release",
            plain_modifiers()
        ));
    }

    /// Play and Pause stay available while the game holds the input, on a chord
    /// with any modifier; their bare chords go to the game.
    #[test]
    fn play_and_pause_are_kept_only_with_a_modifier() {
        let control = EngineModifiers {
            control: true,
            ..plain_modifiers()
        };
        let control_alt = EngineModifiers {
            control: true,
            alt: true,
            ..plain_modifiers()
        };
        let shift = EngineModifiers {
            shift: true,
            ..plain_modifiers()
        };
        assert!(is_editor_shortcut_kept("editor.play_toggle", control));
        assert!(is_editor_shortcut_kept("editor.pause_toggle", control_alt));
        assert!(is_editor_shortcut_kept("editor.pause_toggle", shift));
        assert!(!is_editor_shortcut_kept(
            "editor.play_toggle",
            plain_modifiers()
        ));
        assert!(!is_editor_shortcut_kept(
            "editor.pause_toggle",
            plain_modifiers()
        ));
    }

    /// Every other shortcut reaches the game while it holds the input, even on
    /// a modified chord.
    #[test]
    fn every_other_shortcut_goes_to_the_game() {
        let control = EngineModifiers {
            control: true,
            ..plain_modifiers()
        };
        for command_id in [
            "editor.step",
            "editor.undo",
            "editor.tool_translate",
            "editor.ui_debugger_toggle",
            "pill_spline_editor.reset_offset",
            "unbound",
        ] {
            assert!(
                !is_editor_shortcut_kept(command_id, control),
                "{command_id} must go to the game"
            );
        }
    }

    /// A capture that asked for nothing confines a visible cursor; a release
    /// puts a free, visible cursor back whatever the game requested.
    #[test]
    fn a_capture_without_a_request_confines_a_visible_cursor() {
        assert_eq!(
            resolve_game_cursor(true, None),
            CursorRequest {
                mode: CursorMode::Confined,
                visible: true,
            }
        );

        let locked_cursor_request = CursorRequest {
            mode: CursorMode::Locked,
            visible: false,
        };
        assert_eq!(
            resolve_game_cursor(true, Some(locked_cursor_request)),
            locked_cursor_request
        );
        assert_eq!(
            resolve_game_cursor(false, Some(locked_cursor_request)),
            CursorRequest {
                mode: CursorMode::Free,
                visible: true,
            }
        );
    }

    /// Each engine cursor mode maps to the window's grab mode of the same name.
    #[test]
    fn every_cursor_mode_maps_to_its_grab_mode() {
        assert_eq!(to_grab_mode(CursorMode::Free), CursorGrabMode::None);
        assert_eq!(to_grab_mode(CursorMode::Confined), CursorGrabMode::Confined);
        assert_eq!(to_grab_mode(CursorMode::Locked), CursorGrabMode::Locked);
    }
}
