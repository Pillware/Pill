//! The editor UI debugger: its picker blocker and overlay geometry, its docked
//! panel, and the pin log.
//!
//! # Responsibilities
//!
//! - [`ui_debugger_overlay`]: the picker blocker, the layout overlay and the
//!   geometry behind the overlay.
//! - [`editor_ui_debugger_panel`]: the debugger's panel: its on/off state, its
//!   picker and the pinned element.
//! - [`log_ui_debugger_pin`]: logs the `ui debugger pinned` line for a click
//!   that pinned an element.

// Current crate
// A generated patch replays this file's opening, and any shell sibling a
// patched body names resolves through these globs.
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
#[allow(unused_imports)]
use pill_editor_shell::shell::*;

/// The [`ui_debugger_overlay`] module: the editor UI debugger's picker
/// blocker, its layout overlay and the geometry behind the overlay.
pub mod ui_debugger_overlay;

pub use ui_debugger_overlay::build_overlay_rects;
pub use ui_debugger_overlay::build_spacing_band;
pub use ui_debugger_overlay::collect_surround_strips;
pub use ui_debugger_overlay::draw_ui_debugger_blocker;
pub use ui_debugger_overlay::find_element_at;
pub use ui_debugger_overlay::find_pick_at;
pub use ui_debugger_overlay::grow_rect;
pub use ui_debugger_overlay::paint_overlay_rect;
pub use ui_debugger_overlay::paint_ui_debugger_overlay;
pub use ui_debugger_overlay::shrink_rect;
pub use ui_debugger_overlay::sync_ui_debugger_hover_callstack;
pub use ui_debugger_overlay::OverlayBand;
pub use ui_debugger_overlay::OverlayRect;

/// The [`editor_ui_debugger_panel`] module: the editor UI debugger's panel:
/// its on/off state, its picker and the pinned element.
pub mod editor_ui_debugger_panel;

pub use editor_ui_debugger_panel::build_debugger_entries;
pub use editor_ui_debugger_panel::draw_editor_ui_debugger_panel;
pub use editor_ui_debugger_panel::draw_source_row;
pub use editor_ui_debugger_panel::format_entry_text;
pub use editor_ui_debugger_panel::log_ui_debugger_state;
pub use editor_ui_debugger_panel::queue_open_location;
pub use editor_ui_debugger_panel::DebuggerEntry;

/// Logs the `ui debugger pinned` line for a click that pinned `recorded_element`.
///
/// The line names the element's role and label, the shell file and line that
/// drew it, the helper that drew it, and how many containers surround it. A
/// test suite waits for this line and reads the pin back from it, so it needs
/// no debugger dump.
pub fn log_ui_debugger_pin(recorded_element: &RecordedElement) {
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        role = recorded_element.role.name(),
        label = recorded_element.label.as_deref().unwrap_or(""),
        file = recorded_element.source.file.as_str(),
        line = recorded_element.source.line,
        parents = recorded_element.parents.len(),
        drawn_by = recorded_element.drawn_by.map_or("", |origin| origin.name),
        "ui debugger pinned"
    );
}
