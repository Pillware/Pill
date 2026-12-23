//! The frame pass's before and after: the claim on the egui context and the
//! settle stage that follows a pass.
//!
//! # Responsibilities
//!
//! - [`claim`]: the generation's claim on the shared egui contexts.
//! - [`settle`]: the requests a pass deferred and the frame it produced.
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

/// The [`claim`] module: the generation's claim on the shared egui context.
pub mod claim;

pub use claim::claim_context_once;
pub use claim::claim_shell_context;

/// The [`settle`] module: the stage after a shell pass - the requests the
/// pass deferred and the frame it produced.
pub mod settle;

pub use settle::settle_pass;
pub use settle::FrameRequests;
