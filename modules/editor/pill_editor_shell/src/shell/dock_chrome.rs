//! The dock's own chrome: the tab icons, the active tab's accent line and the
//! move that redocks a floating surface's tabs.
//!
//! # Responsibilities
//!
//! - [`tab_icon`]: the icon a dock tab draws beside its title.
//! - [`paint_active_tab_underline`]: the accent line under the active tab's
//!   name, which the dock does not draw itself.
//! - [`apply_tab_redock`]: puts a floating surface's tabs back into the dock.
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

// =============================================================================
// Free Functions
// =============================================================================

/// Returns the icon a dock tab draws beside its title: the view or panel the
/// tab shows.
pub fn tab_icon(tab: EditorTab) -> icons::Icon {
    match tab {
        EditorTab::Scene(0) => icons::Icon::Cube,
        EditorTab::Scene(_) => icons::Icon::CubeTransparent,
        EditorTab::Game => icons::Icon::MonitorPlay,
        EditorTab::Entities => icons::Icon::TreeStructure,
        EditorTab::Systems => icons::Icon::Gear,
        EditorTab::Inspector => icons::Icon::SlidersHorizontal,
        EditorTab::Assets => icons::Icon::FolderOpen,
        // The icon set has no terminal glyph, so the Console tab uses the
        // code brackets: the closest mark to a command prompt the set has.
        EditorTab::Console => icons::Icon::Code,
        EditorTab::Problems => icons::Icon::XCircle,
        EditorTab::Statistics => icons::Icon::Gear,
        EditorTab::Preferences => icons::Icon::Faders,
        EditorTab::ProjectSettings => icons::Icon::Gear,
        // A pin marks the element the debugger picked, so the tab carries the
        // map pin.
        EditorTab::EditorUiDebugger => icons::Icon::MapPin,
        // A module panel belongs to somebody else. The set has no puzzle-piece
        // glyph for an extension, so the panel uses the four-cell grid.
        EditorTab::Module(_) => icons::Icon::GridFour,
    }
}

/// Paints the accent underline under the active tab's name.
///
/// The dock draws its separator line under every inactive tab and skips the
/// active one, so the accent that marks the selected tab is left to the shell.
/// This line sits where the dock's own line would: the last pixel of the tab
/// button.
///
/// Public because [`tab_button`]'s generated hot patch reaches it through the
/// package path.
pub fn paint_active_tab_underline(response: &egui::Response) {
    let pixel = response.ctx.pixels_per_point().recip();
    response.ctx.layer_painter(response.layer_id).hline(
        response.rect.x_range(),
        response.rect.bottom() - pixel,
        (pixel, style::accent()),
    );
}

/// Brings a floating surface's tabs back into the dock: the Redock item of a
/// tab menu, run after the pass that asked.
///
/// Public because [`settle_pass`]'s generated hot patch calls it through the
/// package path.
pub fn apply_tab_redock(dock: &mut DockState<EditorTab>, surface: SurfaceIndex) {
    // Step 1: collect the tabs the floating surface holds.
    let tabs: Vec<EditorTab> = dock
        .iter_all_tabs()
        .filter(|(path, _)| path.surface == surface)
        .map(|(_, tab)| *tab)
        .collect();
    if tabs.is_empty() {
        return;
    }
    // Step 2: drop the empty surface and add each tab back to the dock's first
    // leaf.
    dock.remove_surface(surface);
    for tab in &tabs {
        dock.push_to_first_leaf(*tab);
    }
    pill_core::info!(
        target: telemetry_target::EDITOR,
        count = tabs.len(),
        "tabs redocked"
    );
}
