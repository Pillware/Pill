//! The prompt that asks what to do when the open scene's file changed outside
//! the editor.
//!
//! # Responsibilities
//!
//! - [`draw_scene_file_prompt`]: draws the question the snapshot carries, and
//!   queues the command that carries out the answer.
//!
//! The globs below are absolute paths, so a patch crate resolves them too.

// External crates
use pill_editor_core::editor_state::EditorCommand;
use pill_editor_core::scene_file::SceneFileQuestion;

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

/// Draws the open question about the scene's file, when the snapshot carries
/// one, and queues the command its answer stands for.
///
/// The question stays open until that command is applied, so the prompt is
/// drawn from the scene session's state and never holds any of its own.
pub fn draw_scene_file_prompt(
    egui_context: &egui::Context,
    snapshot: &EditorSnapshot,
    pending: &mut PendingEditorCommands,
) {
    let Some(question) = snapshot.scene_file_question else {
        return;
    };
    let scene_path = snapshot.scene_save_path.as_str();
    let reload_command = EditorCommand::SceneOpen {
        path: scene_path.to_string(),
    };
    // Each question lists its commands in the order of its buttons.
    let (buttons, commands, explanation) = match question {
        SceneFileQuestion::ReloadOrKeep => (
            vec![
                PromptButton::new("Reload"),
                PromptButton::new("Keep Open Scene"),
            ],
            vec![reload_command, EditorCommand::SceneKeepOpen],
            "Reload it, or keep the scene that is open. The file is not touched either way.",
        ),
        SceneFileQuestion::ReplaceOrReload => (
            vec![
                PromptButton::new_destructive("Replace File"),
                PromptButton::new_destructive("Reload and Lose Edits"),
                PromptButton::new("Cancel"),
            ],
            vec![
                EditorCommand::SceneReplaceFile,
                reload_command,
                EditorCommand::SceneKeepOpen,
            ],
            "Replacing it loses the changes in the file. Reloading it loses your unsaved edits.",
        ),
    };
    let prompt = Prompt::new(
        egui::Id::new("pill_editor_shell.scene_file_prompt"),
        "Scene File Changed",
        style::editor_tokens().prompts.width,
        &buttons,
    )
    .with_escape(buttons.len() - 1);
    let answer_index = draw_prompt_window(egui_context, &prompt, &mut |ui| {
        ui.label(format!("{scene_path} was changed outside the editor."));
        ui.label(explanation);
    });
    if let Some(answer_index) = answer_index {
        pill_core::info!(
            target: telemetry_target::EDITOR,
            answer = buttons[answer_index].label,
            "scene file prompt answered"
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

    /// Escape keeps the open scene for both questions, and a frame without an
    /// answer or without a question queues nothing.
    #[test]
    fn escape_never_loses_work() {
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let escape = || vec![key_press_event(egui::Key::Escape)];
        for (question, events, expected_batch_count) in [
            (Some(SceneFileQuestion::ReloadOrKeep), escape(), 1),
            (Some(SceneFileQuestion::ReplaceOrReload), escape(), 1),
            (Some(SceneFileQuestion::ReplaceOrReload), Vec::new(), 0),
            (None, escape(), 0),
        ] {
            let mut snapshot = EditorSnapshot::capture_engine_tiers(&pill_engine::Engine::new(), 0);
            snapshot.scene_file_question = question;
            let mut pending = PendingEditorCommands::default();
            run_pass_with(&egui_context, events, &mut |ui| {
                draw_scene_file_prompt(ui.ctx(), &snapshot, &mut pending);
            });
            assert_eq!(pending.batches.len(), expected_batch_count, "{question:?}");
            assert!(pending
                .batches
                .iter()
                .all(|batch| batch.commands == vec![EditorCommand::SceneKeepOpen]));
        }
    }
}
