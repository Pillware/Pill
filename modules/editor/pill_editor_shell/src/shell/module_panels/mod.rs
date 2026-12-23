//! The panels modules register, and the windows they ask the shell for.
//!
//! # Responsibilities
//!
//! - [`panel_windows`]: the windows and modals module panels ask the shell for.
//! - [`demo_panel`]: the shell module's own editor panel, the reference a
//!   module's panel is written against.
//! - [`spline_tool`]: the Spline Tool panel and its re-seed modal.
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

/// The [`panel_windows`] module: the windows and modals module panels ask the
/// shell for.
pub mod panel_windows;

pub use panel_windows::{
    panel_windows, PanelFeed, PANEL_MODAL_APPLY_BUTTON, PANEL_MODAL_BUTTONS,
    PANEL_MODAL_CANCEL_BUTTON,
};

/// The [`demo_panel`] module: the shell module's own editor panel, the reference
/// a module's panel is written against.
pub mod demo_panel;

pub use demo_panel::demo_panel;

/// The [`spline_tool`] module: the Spline Tool panel and its re-seed modal.
pub mod spline_tool;

pub use spline_tool::{
    reseed_command, reseed_window, spline_tool_panel, Reseed, RESEED_POINTS, RESEED_WINDOW,
    SPLINE_COMPONENT, SPLINE_PANEL_ID,
};
