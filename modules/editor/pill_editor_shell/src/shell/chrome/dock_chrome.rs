//! The dock's own chrome: the tab icons, the focused tab's accent line and the
//! move that redocks a floating surface's tabs.
//!
//! # Responsibilities
//!
//! - [`panel_icon`]: the icon a dock tab draws beside its title.
//! - [`build_panel_accent_rect`] and [`build_panel_accent_corners`]: the
//!   accent cap along the tab's top edge and the rounded top corners it
//!   follows.
//! - [`paint_panel_accent_line`]: the accent line on the focused tab's top
//!   edge, which the dock does not draw itself, drawn only while
//!   [`PANEL_ACCENT_LINE_ENABLED`] is on.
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
// Constants
// =============================================================================

/// Whether the focused group's active tab draws the accent line along its top
/// edge. While it is off, the raised block and the text colour alone mark the
/// active tab; [`paint_panel_accent_line`] itself still works when called.
pub const PANEL_ACCENT_LINE_ENABLED: bool = false;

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

/// Returns the accent cap along the active tab's top edge: the tab's whole
/// width and as tall as the accent line is wide.
pub fn build_panel_accent_rect(tab_rect: egui::Rect, line_width: f32) -> egui::Rect {
    egui::Rect::from_min_size(tab_rect.min, egui::vec2(tab_rect.width(), line_width))
}

/// Returns the top corner radius of a raised dock tab for `radius`: the top
/// two corners rounded, the bottom two square.
pub fn build_panel_accent_corners(radius: u8) -> egui::CornerRadius {
    egui::CornerRadius {
        nw: radius,
        ne: radius,
        sw: 0,
        se: 0,
    }
}

/// Paints the theme's accent line along the focused tab's top edge.
///
/// The active tab is a raised block that joins its panel body; the dock draws
/// one line colour for every tab, so the accent that marks the focused group's
/// active tab is left to the shell. The line takes the theme's accent colour
/// and underline width, and its top corners follow the block's radius.
///
/// Public because [`panel_button`]'s generated hot patch reaches it through the
/// package path.
pub fn paint_panel_accent_line(response: &egui::Response) {
    let accent_rect = build_panel_accent_rect(response.rect, style::tab_underline_width());
    response.ctx.layer_painter(response.layer_id).rect_filled(
        accent_rect,
        build_panel_accent_corners(style::DOCK_TAB_CORNER_RADIUS),
        style::accent(),
    );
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

    /// The accent cap spans the tab's whole width and sits on its top edge.
    #[test]
    fn the_panel_accent_line_sits_on_the_tabs_top_edge() {
        let tab_rect = egui::Rect::from_min_size(egui::pos2(40.0, 20.0), egui::vec2(120.0, 30.0));
        let accent_rect = build_panel_accent_rect(tab_rect, 2.0);
        assert_eq!(accent_rect.left(), tab_rect.left());
        assert_eq!(accent_rect.right(), tab_rect.right());
        assert_eq!(accent_rect.top(), tab_rect.top());
        assert_eq!(accent_rect.height(), 2.0);
    }

    /// The painted line takes the theme's accent colour and underline width,
    /// and its top corners follow the raised block's radius.
    #[test]
    fn painting_the_accent_line_fills_the_tabs_top_edge_in_the_accent() {
        let egui_context = egui::Context::default();
        let tab_rect = egui::Rect::from_min_size(egui::pos2(40.0, 20.0), egui::vec2(120.0, 30.0));
        let mut frame_output = egui_context.run_ui(egui::RawInput::default(), |ui| {
            let response =
                ui.interact(tab_rect, ui.id().with("tab"), egui::Sense::click_and_drag());
            paint_panel_accent_line(&response);
        });
        frame_output.textures_delta.clear();
        let accent_fills: Vec<&egui::epaint::RectShape> = frame_output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Rect(rect) if rect.fill == style::accent() => Some(rect),
                _ => None,
            })
            .collect();
        assert_eq!(accent_fills.len(), 1, "one accent fill covers the tab");
        let accent = accent_fills[0];
        assert_eq!(
            accent.rect,
            build_panel_accent_rect(tab_rect, style::tab_underline_width())
        );
        assert_eq!(
            accent.corner_radius,
            build_panel_accent_corners(style::DOCK_TAB_CORNER_RADIUS)
        );
    }
}
