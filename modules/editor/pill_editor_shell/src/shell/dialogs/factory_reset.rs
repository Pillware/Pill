//! The question `File > Help > Reset Factory Settings` asks before the editor's
//! settings files are put aside.
//!
//! # Responsibilities
//!
//! - [`draw_factory_reset_prompt`]: ask, and queue the reset for the executable
//!   when the person confirms it.
//!
//! The globs below are absolute paths, so a patch crate resolves them too.

// Current crate
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
#[allow(unused_imports)]
use pill_editor_shell::shell::*;

// =============================================================================
// Constants
// =============================================================================

/// The prompt's buttons, the reset before Cancel.
pub const FACTORY_RESET_BUTTONS: [PromptButton<'static>; 2] = [
    PromptButton::new_destructive("Reset"),
    PromptButton::new("Cancel"),
];

/// The reset's index in [`FACTORY_RESET_BUTTONS`]. No key presses it, so a
/// stray Enter resets nothing.
pub const FACTORY_RESET_CONFIRM_BUTTON_INDEX: usize = 0;

/// Cancel's index in [`FACTORY_RESET_BUTTONS`]; Escape presses it.
pub const FACTORY_RESET_CANCEL_BUTTON_INDEX: usize = 1;

// =============================================================================
// Free Functions
// =============================================================================

/// Draws the prompt while `is_open` is set, and closes it on either answer.
///
/// Confirming raises [`ShellRequests::factory_reset_requested`]. The shell
/// cannot reset anything itself: the executable owns the settings files.
pub fn draw_factory_reset_prompt(
    egui_context: &egui::Context,
    is_open: &mut bool,
    shell_requests: &mut ShellRequests,
) {
    if !*is_open {
        return;
    }
    let prompt = Prompt::new(
        egui::Id::new("pill_editor_shell.factory_reset"),
        "Reset Factory Settings",
        style::editor_tokens().menu_bar.factory_reset_prompt_width,
        &FACTORY_RESET_BUTTONS,
    )
    .with_escape(FACTORY_RESET_CANCEL_BUTTON_INDEX);
    let answer_index = draw_prompt_window(egui_context, &prompt, &mut |ui| {
        ui.label(
            "All editor settings and keyboard shortcuts go back to their defaults, in every \
             project. Project settings and the window layout stay as they are.",
        );
        ui.label("The current files are kept beside the new ones, with .bak added to their names.");
    });
    if let Some(button_index) = answer_index {
        *is_open = false;
        shell_requests.factory_reset_requested |=
            button_index == FACTORY_RESET_CONFIRM_BUTTON_INDEX;
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::test_support::*;

    /// Runs the open prompt with `events` and returns whether it stayed open
    /// and whether it asked for the reset.
    #[cfg(test)]
    fn answer_prompt(egui_context: &egui::Context, events: Vec<egui::Event>) -> (bool, bool) {
        let mut is_open = true;
        let mut shell_requests = ShellRequests::default();
        run_pass_with(egui_context, events, &mut |ui| {
            draw_factory_reset_prompt(ui.ctx(), &mut is_open, &mut shell_requests);
        });
        (is_open, shell_requests.factory_reset_requested)
    }

    /// Escape cancels, and Enter neither resets nor closes the prompt.
    #[test]
    fn no_key_confirms_the_factory_reset() {
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        assert_eq!(answer_prompt(&egui_context, Vec::new()), (true, false));
        assert_eq!(
            answer_prompt(&egui_context, vec![key_press_event(egui::Key::Enter)]),
            (true, false)
        );
        assert_eq!(
            answer_prompt(&egui_context, vec![key_press_event(egui::Key::Escape)]),
            (false, false)
        );
    }

    /// A click on the reset button queues the request and closes the prompt.
    #[test]
    fn the_reset_button_queues_the_factory_reset() {
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut is_open = true;
        let mut shell_requests = ShellRequests::default();
        let mut button_rect = egui::Rect::NOTHING;
        // The modal is centred on its size from the pass before, so the button
        // is read from a settled pass.
        for _ in 0..3 {
            let mut editor_ui_debugger = EditorUiDebugger::default();
            editor_ui_debugger.set_enabled(true);
            begin_pass(&editor_ui_debugger);
            run_pass_with(&egui_context, Vec::new(), &mut |ui| {
                draw_factory_reset_prompt(ui.ctx(), &mut is_open, &mut shell_requests);
            });
            end_pass(&mut editor_ui_debugger);
            button_rect = editor_ui_debugger
                .elements
                .iter()
                .find(|recorded| recorded.label.as_deref() == Some("Reset"))
                .expect("the prompt draws its reset button")
                .rect;
        }
        assert_eq!(
            answer_prompt(&egui_context, click_events_at(button_rect.center())),
            (false, true)
        );
    }
}
