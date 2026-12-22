//! Recorded wrappers for the egui widgets the shell draws directly.
//!
//! # Responsibilities
//!
//! - [`record_response`]: record one widget the shell drew straight from egui,
//!   under the shell line that drew it, so the editor UI debugger can pin it.
//!
//! # Design
//!
//! A widget drawn straight from egui has no shared shell helper, so the pinned
//! element names the calling line and no helper. The wrapper takes the
//! response the widget already returned and hands it back unchanged: the
//! widget, its layout and its interaction stay exactly what the shell draws,
//! and the recorder sees it only while the debugger is on.

// Current crate
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
#[allow(unused_imports)]
use pill_editor_shell::shell::*;

/// Records `response` as a widget of `role` drawn by the calling shell line,
/// and hands the response back.
///
/// `label` is the text the widget shows, when it shows one; the debugger's
/// entry list and tab print it beside the role.
#[track_caller]
pub fn record_response(
    role: ElementRole,
    label: Option<&str>,
    response: egui::Response,
) -> egui::Response {
    record_widget(role, label, response.rect, std::panic::Location::caller());
    response
}
