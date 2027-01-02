//! The editor's dialogs: the window every one of them is drawn in, the prompt
//! every question is built on, and the prompts of the shell itself.
//!
//! # Responsibilities
//!
//! - [`dialog_window`]: the title strip, close button and body every dialog is
//!   drawn with.
//! - [`prompt`]: the modal prompt every editor prompt is built from - a title,
//!   a body the caller draws, and a row of answers.
//! - [`factory_reset`]: the question before the editor's settings are reset.
//! - [`scene_file_prompt`]: what to do when the open scene's file changed
//!   outside the editor.
//! - [`scene_recovery_prompt`]: whether to open the unsaved scene a previous run
//!   left behind.

// Current crate
// Unused in this build, but kept on purpose. A generated patch replays this
// file's opening `use` lines, and any shell sibling the patched body names
// resolves through these globs.
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
#[allow(unused_imports)]
use pill_editor_shell::shell::*;

/// The [`dialog_window`] module: the title strip, close button and body every
/// dialog is drawn with.
pub mod dialog_window;

pub use dialog_window::{
    draw_dialog_contents, draw_dialog_title_strip, draw_dialog_window, DialogWindow,
};

/// The [`factory_reset`] module: the question before the editor's settings are
/// reset.
pub mod factory_reset;

pub use factory_reset::{
    draw_factory_reset_prompt, FACTORY_RESET_BUTTONS, FACTORY_RESET_CANCEL_BUTTON_INDEX,
    FACTORY_RESET_CONFIRM_BUTTON_INDEX,
};

/// The [`prompt`] module: the modal prompt every editor prompt is built from -
/// a title, a body the caller draws, and a row of answers.
pub mod prompt;
/// The [`scene_file_prompt`] module: what to do when the open scene's file
/// changed outside the editor.
pub mod scene_file_prompt;
/// The [`scene_recovery_prompt`] module: whether to open the unsaved scene a
/// previous run left behind.
pub mod scene_recovery_prompt;

pub use prompt::{draw_prompt_buttons, draw_prompt_window, Prompt, PromptButton};
pub use scene_file_prompt::draw_scene_file_prompt;
pub use scene_recovery_prompt::draw_scene_recovery_prompt;
