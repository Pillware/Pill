//! The steps around a shell pass: claiming the egui contexts before the pass,
//! then applying the pass's deferred requests and returning the frame it
//! produced.
//!
//! # Responsibilities
//!
//! - [`claim`]: the generation's claim on the shared egui contexts.
//! - [`settle`]: the requests a pass deferred and the frame it produced.

// Current crate
// Unused in this build, but kept on purpose: a generated patch replays this
// file's opening, so a patched body that calls a shell sibling finds it
// through these globs.
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
#[allow(unused_imports)]
use pill_editor_shell::shell::*;

/// The [`claim`] module: the generation's claim on the shared egui contexts.
pub mod claim;

pub use claim::claim_shell_context;

/// The [`settle`] module: the stage after a shell pass - the requests the
/// pass deferred and the frame it produced.
pub mod settle;

pub use settle::settle_pass;
pub use settle::FrameRequests;
