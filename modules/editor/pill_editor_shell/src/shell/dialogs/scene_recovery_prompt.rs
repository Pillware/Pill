//! The prompt that offers the unsaved scene a previous run left behind.
//!
//! # Responsibilities
//!
//! - [`draw_scene_recovery_prompt`]: draws the offer the snapshot carries, and
//!   queues the command that carries out the answer.
//!
//! The globs below are absolute paths, so a patch crate resolves them too.

// External crates
use pill_editor_core::editor_state::EditorCommand;

// Current crate
// Unused in this build on purpose: a patch crate replays this file's opening
// `use` lines, and the file's own public items resolve through this glob
// there.
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
#[allow(unused_imports)]
use pill_editor_shell::shell::*;

// =============================================================================
// Free Functions
// =============================================================================

/// Draws the offer to recover an unsaved scene, when the snapshot carries one,
/// and queues the command its answer stands for.
///
/// Escape answers nothing: one answer replaces the open scene and the other
/// deletes the recovered edits, so the person has to pick a button.
pub fn draw_scene_recovery_prompt(
    egui_context: &egui::Context,
    snapshot: &EditorSnapshot,
    pending: &mut PendingEditorCommands,
) {
    let Some(offer) = &snapshot.scene_recovery_offer else {
        return;
    };
    let buttons = [
        PromptButton::new("Recover"),
        PromptButton::new_destructive("Discard Edits"),
    ];
    let commands = [
        EditorCommand::SceneRecover,
        EditorCommand::SceneDiscardRecovery,
    ];
    let prompt = Prompt::new(
        egui::Id::new("pill_editor_shell.scene_recovery_prompt"),
        "Recover Unsaved Scene",
        style::editor_tokens().prompts.width,
        &buttons,
    )
    .with_enter(0);
    let answer_index = draw_prompt_window(egui_context, &prompt, &mut |ui| {
        ui.label(format!(
            "The editor did not close normally, and {} had unsaved edits.",
            offer.scene_name
        ));
        ui.label("Recovering opens them as an unsaved scene. The scene file is not touched.");
        if offer.is_file_changed {
            ui.label(
                egui::RichText::new("The scene file changed since these edits were made.")
                    .color(style::warning()),
            );
        }
    });
    if let Some(answer_index) = answer_index {
        pill_core::info!(
            target: telemetry_target::EDITOR,
            answer = buttons[answer_index].label,
            "scene recovery prompt answered"
        );
        pending.push(vec![commands[answer_index].clone()]);
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::test_support::*;
    use pill_editor_core::scene_recovery::SceneRecoveryOffer;

    /// Enter recovers, Escape answers nothing, and without an offer no prompt is
    /// drawn.
    #[test]
    fn only_a_chosen_answer_is_queued() {
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let offer = SceneRecoveryOffer {
            scene_name: "level.scene".to_string(),
            is_file_changed: true,
        };
        for (offer, key, expected_commands) in [
            (
                Some(offer.clone()),
                egui::Key::Enter,
                vec![EditorCommand::SceneRecover],
            ),
            (Some(offer), egui::Key::Escape, Vec::new()),
            (None, egui::Key::Enter, Vec::new()),
        ] {
            let mut snapshot = EditorSnapshot::capture_engine_tiers(&pill_engine::Engine::new(), 0);
            snapshot.scene_recovery_offer = offer;
            let mut pending = PendingEditorCommands::default();
            run_pass_with(&egui_context, vec![key_press_event(key)], &mut |ui| {
                draw_scene_recovery_prompt(ui.ctx(), &snapshot, &mut pending);
            });
            let queued_commands: Vec<EditorCommand> = pending
                .batches
                .into_iter()
                .flat_map(|batch| batch.commands)
                .collect();
            assert_eq!(queued_commands, expected_commands);
        }
    }
}
