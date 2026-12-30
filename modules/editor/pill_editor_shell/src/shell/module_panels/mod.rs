//! The panels that modules register, and the windows they ask the shell for.
//!
//! # Responsibilities
//!
//! - [`panel_windows`]: the windows and modals module panels ask the shell for.
//! - [`demo_panel`]: the shell module's own editor panel, the reference a
//!   module's panel is written against.
//! - [`spline_tool`]: the Spline Tool panel and its re-seed modal.

// Current crate
// Unused in this build, but kept on purpose. A generated patch replays this
// file's opening lines, and any shell sibling its body names resolves through
// this glob.
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
#[allow(unused_imports)]
use pill_editor_shell::shell::*;

/// The [`panel_windows`] module: the windows and modals module panels ask the
/// shell for.
pub mod panel_windows;

pub use panel_windows::{
    draw_panel_windows, PanelFeed, PANEL_MODAL_APPLY_BUTTON_INDEX, PANEL_MODAL_BUTTONS,
    PANEL_MODAL_CANCEL_BUTTON_INDEX,
};

/// The [`demo_panel`] module: the shell module's own editor panel, the reference
/// a module's panel is written against.
pub mod demo_panel;

pub use demo_panel::draw_demo_panel;

/// The [`spline_tool`] module: the Spline Tool panel and its re-seed modal.
pub mod spline_tool;

pub use spline_tool::{
    build_reseed_window_request, build_reseed_write, draw_spline_tool_panel, ReseedWrite,
    RESEED_POINT_COUNT, RESEED_WINDOW_ID, SPLINE_COMPONENT, SPLINE_PANEL_ID,
};
