//! The editor's modal dialogs: the generic prompt every editor prompt is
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
// Unused in this build, but kept on purpose. A generated patch replays this
// file's opening `use` lines, and any shell sibling the patched body names
// resolves through these globs.
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
#[allow(unused_imports)]
use pill_editor_shell::shell::*;

/// The [`prompt`] module: the modal prompt every editor prompt is built from -
/// a title, a body the caller draws, and a row of answers.
pub mod prompt;

pub use prompt::{draw_prompt_buttons, draw_prompt_window, Prompt, PromptButton};
