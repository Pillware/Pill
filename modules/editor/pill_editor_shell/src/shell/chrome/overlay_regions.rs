//! The rectangles the frame reports as the UI's, so a press on them is never
//! a scene pick.
//!
//! # Responsibilities
//!
//! - [`claim_overlay_region`]: adds one floating surface's rectangle to the
//!   frame's overlay regions.
//! - [`mark_menu_region`]: adds an open context menu's rectangle.
//! - [`empty_strip_size`]: the size of the empty strip under a panel's rows,
//!   where its menu opens away from any row.
//!
//! The floating popup a picker or a dropdown opens is the core's
//! [`pill_editor_core::popup::draw_floating_popup`], re-exported here for the
//! shell's callers.
//!
//! The globs below are absolute paths, so a patch crate resolves them too.

// Current crate
// Unused here on purpose. A patch crate repeats this file's opening lines, so
// the glob must be present for a patched body that names a sibling in the
// shell.
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
#[allow(unused_imports)]
use pill_editor_shell::shell::*;

pub use pill_editor_core::popup::{draw_floating_popup, FloatingPopup};

// =============================================================================
// Free Functions
// =============================================================================

/// Returns the size of the empty strip under a panel's rows, where the panel's
/// own context menu opens away from any row.
pub fn empty_strip_size(ui: &egui::Ui) -> egui::Vec2 {
    egui::Vec2::new(
        ui.available_width(),
        style::editor_metrics().empty_area_height,
    )
}

/// Claims one floating surface's rectangle for the UI.
///
/// The create and rename dialog, the About window and an open menu push their
/// rectangle through here. A picker popup under a field pushes its rectangle
/// into the same overlay list, so a press inside any of them is the UI's and
/// never a scene pick. The conversion is [`ShellRect::from_rect`].
pub fn claim_overlay_region(rect: egui::Rect, regions: &mut Vec<ShellRect>) {
    regions.push(ShellRect::from_rect(rect));
}

/// Adds an open context menu's rectangle to the frame's overlay regions.
///
/// A menu floats over whatever it was opened on, and a menu near the screen
/// edge can hang over a scene viewport, so a click inside it must never reach
/// the scene behind it. `opened_menu` is `None` on the frames the menu is
/// closed.
///
/// Public like every helper the shell re-exports, so a patch crate reaches it
/// through the package path.
pub fn mark_menu_region(
    opened_menu: Option<egui::InnerResponse<()>>,
    regions: &mut Vec<ShellRect>,
) {
    if let Some(menu) = opened_menu {
        claim_overlay_region(menu.response.rect, regions);
    }
}
