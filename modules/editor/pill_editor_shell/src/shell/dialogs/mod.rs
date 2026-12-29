//! The editor's modal dialogs: the generic prompt every editor dialog is
//! built on.
//!
//! # Responsibilities
//!
//! - [`prompt`]: the modal prompt every editor prompt is built from - a title,
//!   a body the caller draws, and a row of answers.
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
