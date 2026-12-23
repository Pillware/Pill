//! The editor's modal dialogs: the generic prompt and the quit prompt built
//! on it.
//!
//! # Responsibilities
//!
//! - [`prompt`]: the modal prompt every editor prompt is built from - a title,
//!   a body the caller draws, and a row of answers.
//! - [`quit_prompt`]: the prompt shown while unsaved module work holds a quit
//!   back.
//!
//! # Design
//!

// Current crate
// Unused in this build, but kept on purpose: a generated patch replays this
// file's opening, and any shell sibling its body names resolves through this
// glob.
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
#[allow(unused_imports)]
use pill_editor_shell::shell::*;

/// The [`prompt`] module: the modal prompt every editor prompt is built from -
/// a title, a body the caller draws, and a row of answers.
pub mod prompt;

pub use prompt::{prompt_buttons, prompt_window, Prompt, PromptButton};

/// The [`quit_prompt`] module: the prompt shown while unsaved module work
/// holds a quit back.
pub mod quit_prompt;

pub use quit_prompt::{
    quit_prompt_window, unsaved_items_body, QUIT_PROMPT_ANSWERS, QUIT_PROMPT_BUTTONS,
    QUIT_PROMPT_ENTER_BUTTON, QUIT_PROMPT_ESCAPE_BUTTON, QUIT_PROMPT_ITEMS_SHOWN,
    QUIT_PROMPT_WIDTH,
};
