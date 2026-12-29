//! The dock's own chrome: the tab icons and the move that redocks a floating
//! surface's tabs.
//!
//! # Responsibilities
//!
//! - [`panel_icon`]: the icon a dock tab draws beside its title.
//! - [`apply_panel_redock`]: puts a floating surface's tabs back into the dock.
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
pub fn panel_icon(tab: EditorPanel) -> icons::Icon {
    match tab {
        // Every scene view shows the same grid, so they share one icon.
        EditorPanel::Scene(_) => icons::Icon::GridFour,
        EditorPanel::Game => icons::Icon::MonitorPlay,
        EditorPanel::Entities => icons::Icon::TreeStructure,
        EditorPanel::Systems => icons::Icon::Gear,
        EditorPanel::Inspector => icons::Icon::SlidersHorizontal,
        EditorPanel::Assets => icons::Icon::FolderOpen,
        // The icon set has no terminal glyph, so the Console tab uses the
        // code brackets: the closest mark to a command prompt the set has.
        EditorPanel::Console => icons::Icon::Code,
        EditorPanel::Problems => icons::Icon::XCircle,
        EditorPanel::Statistics => icons::Icon::Gear,
        EditorPanel::Preferences => icons::Icon::Faders,
        EditorPanel::ProjectSettings => icons::Icon::Gear,
        // A pin marks the element the debugger picked, so the tab carries the
        // map pin.
        EditorPanel::EditorUiDebugger => icons::Icon::MapPin,
        // A module panel belongs to somebody else. The set has no puzzle-piece
        // glyph for an extension, so the panel uses the four-cell grid.
        EditorPanel::Module(_) => icons::Icon::GridFour,
    }
}

/// Brings a floating surface's tabs back into the dock: the Redock item of a
/// tab menu, run after the pass that asked.
///
/// Public because [`settle_pass`]'s generated hot patch calls it through the
/// package path.
pub fn apply_panel_redock(dock: &mut DockState<EditorPanel>, surface: SurfaceIndex) {
    // Step 1: collect the tabs the floating surface holds.
    let tabs: Vec<EditorPanel> = dock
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
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        count = tabs.len(),
        "panels redocked"
    );
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// Every scene view's tab shows the same grid icon, whatever its index.
    #[test]
    fn every_scene_tab_shows_the_grid_icon() {
        for view_index in 0..4 {
            assert_eq!(
                panel_icon(EditorPanel::Scene(view_index)),
                icons::Icon::GridFour
            );
        }
    }
}
