//! The rectangles the frame reports as the UI's, so a press on them is never
//! a scene pick.
//!
//! # Responsibilities
//!
//! - [`claim_pointer`]: adds one floating surface's rectangle to the frame's
//!   overlay regions.
//! - [`mark_menu_region`]: adds an open context menu's rectangle.
//! - [`empty_area`]: the empty strip under a panel's rows, where its menu
//!   opens away from any row.
//!
//! The floating popup a picker or a dropdown opens is the core's
//! [`pill_editor_core::popup::draw_floating_popup`], re-exported here for the
//! shell's callers.
//!
//! The globs below are absolute paths, so a patch crate resolves them too.

// Current crate
// Unused here on purpose: a patch crate repeats this file's opening lines, so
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
pub fn empty_area(ui: &egui::Ui) -> egui::Vec2 {
    egui::Vec2::new(ui.available_width(), 32.0)
}

/// Claims one floating surface's rectangle for the UI.
///
/// The create and rename dialog, the About window, a picker popup under a
/// field and an open menu push their rectangle through here, so a press inside
/// them is the UI's and never a scene pick. One helper keeps the conversion
/// from an egui rectangle to a [`ShellRect`] in one place.
pub fn claim_pointer(rect: egui::Rect, regions: &mut Vec<ShellRect>) {
    regions.push(ShellRect {
        x: rect.min.x,
        y: rect.min.y,
        width: rect.width(),
        height: rect.height(),
    });
}

/// Adds an open context menu's rectangle to the frame's overlay regions.
///
/// A menu floats over whatever it was opened on, and a menu near the screen
/// edge can hang over a scene viewport, so a click inside it must never reach
/// the scene behind it. `opened` is `None` on the frames the menu is closed.
///
/// Public like every helper the shell re-exports, so a patch crate reaches it
/// through the package path.
pub fn mark_menu_region(opened: Option<egui::InnerResponse<()>>, regions: &mut Vec<ShellRect>) {
    if let Some(menu) = opened {
        claim_pointer(menu.response.rect, regions);
    }
}
