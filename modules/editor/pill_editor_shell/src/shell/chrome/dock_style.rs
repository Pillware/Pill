//! The dock's tab strip, tab faces and separators, built from the theme's
//! palette and its `editor.dock` tokens.
//!
//! # Responsibilities
//!
//! - [`build_dock_style`]: the `egui_dock` style the shell's `DockArea` draws
//!   with.
//! - [`raised_tab_corners`], [`build_raised_tab_face`] and
//!   [`build_flat_tab_face`]: the two tab faces the style is made of.
//!
//! The functions live in the shell so an edit to how the strip is built from
//! the tokens patches into a running editor. `build_dock_style` is a
//! `#[pill_hot_fn]`, and the shell builds the style again every frame.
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

/// Builds the `egui_dock` styling for the shell's `DockArea`.
///
/// It starts from `egui_style` and changes it to the editor's look. The active
/// tab is a raised block in the panel body's colour with rounded top corners,
/// joined to its panel. A hovered tab takes the same block with the normal
/// text, and inactive tabs have no fill, no border and muted text. The tab
/// strip is a darker band and panel boundaries are thin separators, all
/// coloured from `palette`; only an inactive tab's fill is transparent.
#[pill_hot_fn]
pub fn build_dock_style(
    egui_style: &egui::Style,
    palette: &style::Palette,
) -> pill_editor_core::egui_dock::Style {
    let dock_metrics = style::editor_tokens().dock;
    let mut dock_style = pill_editor_core::egui_dock::Style::from_egui(egui_style);
    dock_style.main_surface_border_stroke = egui::Stroke::NONE;
    dock_style.dock_area_padding = None;
    // The tab strip is a darker band under raised tab blocks. Its top margin
    // leaves an empty band above the tabs; there is no bottom margin, so the
    // active block's bottom edge meets the panel body it joins. The strip
    // draws no line under the tabs. The band's own colour separates it from
    // the panel body.
    dock_style.tab_bar.bg_fill = palette.frame;
    dock_style.tab_bar.height = dock_metrics.tab_height + f32::from(dock_metrics.tab_top_margin);
    dock_style.tab_bar.corner_radius = egui::CornerRadius::ZERO;
    dock_style.tab_bar.hline_color = egui::Color32::TRANSPARENT;
    dock_style.tab_bar.inner_margin = egui::Margin {
        left: dock_metrics.strip_side_padding,
        right: dock_metrics.strip_side_padding,
        top: dock_metrics.tab_top_margin,
        bottom: 0,
    };
    // Tabs that do not fit scroll with the wheel over the strip, and the bar
    // the dock would draw under them is hidden, so the strip keeps its height.
    dock_style.tab_bar.show_scroll_bar_on_overflow = false;
    // Only the active tab of the focused group is bright. The active tab of
    // every other group keeps the block with the normal text.
    dock_style.tab.active = build_raised_tab_face(palette.panel, palette.text);
    dock_style.tab.focused = build_raised_tab_face(palette.panel, palette.text_strong);
    dock_style.tab.active_with_kb_focus = build_raised_tab_face(palette.panel, palette.text_strong);
    dock_style.tab.inactive = build_flat_tab_face(egui::Color32::TRANSPARENT, palette.text_muted);
    dock_style.tab.inactive_with_kb_focus =
        build_flat_tab_face(egui::Color32::TRANSPARENT, palette.text_muted);
    // A hovered tab takes the active tab's block with the normal text.
    dock_style.tab.hovered = build_raised_tab_face(palette.panel, palette.text);
    dock_style.tab.focused_with_kb_focus =
        build_raised_tab_face(palette.panel_raised, palette.text);
    // The active tab joins its body, so the dock draws no line below it.
    dock_style.tab.hline_below_active_tab_name = false;
    // Tabs sit close together. The raised block marks the active or hovered
    // tab, and the inactive tabs need only a small gap between them.
    dock_style.tab.spacing = dock_metrics.tab_gap;
    dock_style.tab.tab_body.bg_fill = palette.panel;
    dock_style.tab.tab_body.inner_margin = egui::Margin::same(dock_metrics.tab_body_padding);
    dock_style.tab.tab_body.corner_radius = egui::CornerRadius::ZERO;
    dock_style.tab.tab_body.stroke = egui::Stroke::NONE;
    // Panel boundaries: one thin line, with a grab band several times its
    // width so the splitter is easy to catch. The line brightens while the
    // pointer is over it or it is dragged, blending towards the muted text
    // and text colours instead of using a second pair of literal values.
    dock_style.separator.width = dock_metrics.separator_width;
    dock_style.separator.extra_interact_width = dock_metrics.separator_grab_width;
    dock_style.separator.color_idle = palette.line;
    dock_style.separator.color_hovered = palette
        .line
        .lerp_to_gamma(palette.text_muted, dock_metrics.separator_hover_blend);
    dock_style.separator.color_dragged = palette
        .line
        .lerp_to_gamma(palette.text, dock_metrics.separator_drag_blend);
    // The drag-and-drop preview uses the selection tint.
    dock_style.overlay.selection_color = palette.selection;
    // The tab-strip and window buttons: muted, brighter on hover.
    let buttons = &mut dock_style.buttons;
    buttons.add_tab_align = pill_editor_core::egui_dock::TabAddAlign::Left;
    for (color, active) in [
        (
            &mut buttons.close_tab_color,
            &mut buttons.close_tab_active_color,
        ),
        (
            &mut buttons.add_tab_color,
            &mut buttons.add_tab_active_color,
        ),
        (
            &mut buttons.close_all_tabs_color,
            &mut buttons.close_all_tabs_active_color,
        ),
        (
            &mut buttons.collapse_tabs_color,
            &mut buttons.collapse_tabs_active_color,
        ),
        (
            &mut buttons.minimize_window_color,
            &mut buttons.minimize_window_active_color,
        ),
    ] {
        *color = palette.text_muted;
        *active = palette.text_strong;
    }
    dock_style
}

/// Returns the rounded top corners of a raised dock tab: the top two rounded,
/// the bottom two square so the block joins its panel body.
pub fn raised_tab_corners() -> egui::CornerRadius {
    let dock_metrics = style::editor_tokens().dock;
    egui::CornerRadius {
        nw: dock_metrics.tab_corner_radius,
        ne: dock_metrics.tab_corner_radius,
        sw: 0,
        se: 0,
    }
}

/// Builds one raised `egui_dock` tab face: a filled block with rounded top
/// corners and no outline.
pub fn build_raised_tab_face(
    bg_fill: egui::Color32,
    text_color: egui::Color32,
) -> pill_editor_core::egui_dock::TabInteractionStyle {
    pill_editor_core::egui_dock::TabInteractionStyle {
        bg_fill,
        text_color,
        corner_radius: raised_tab_corners(),
        outline_color: egui::Color32::TRANSPARENT,
    }
}

/// Builds one flat `egui_dock` tab face: square corners and no outline. With
/// the transparent fill the callers pass, the text colour alone separates the
/// states.
pub fn build_flat_tab_face(
    bg_fill: egui::Color32,
    text_color: egui::Color32,
) -> pill_editor_core::egui_dock::TabInteractionStyle {
    pill_editor_core::egui_dock::TabInteractionStyle {
        bg_fill,
        text_color,
        corner_radius: egui::CornerRadius::ZERO,
        outline_color: egui::Color32::TRANSPARENT,
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dock_style_reads_the_palette_roles() {
        let palette = style::palette();
        let dock_style = build_dock_style(&egui::Style::default(), &palette);
        assert_eq!(dock_style.tab_bar.bg_fill, palette.frame);
        assert_eq!(
            dock_style.tab_bar.hline_color,
            egui::Color32::TRANSPARENT,
            "the tab strip draws no line along its bottom edge"
        );
        assert_eq!(
            dock_style.tab_bar.height, 34.0,
            "a 29 point tab under a 5 point band"
        );
        assert_eq!(
            dock_style.tab_bar.inner_margin.top, 5,
            "the strip leaves an empty band above the tabs"
        );
        assert_eq!(
            dock_style.tab_bar.inner_margin.bottom, 0,
            "a tab reaches the strip's bottom edge, so the active block meets its body"
        );
        assert!(
            !dock_style.tab_bar.show_scroll_bar_on_overflow,
            "the tab bar hides its scroll bar; the wheel still scrolls the tabs"
        );
        assert!(
            !dock_style.tab.hline_below_active_tab_name,
            "the active tab joins its body with no line along its top edge"
        );
        assert_eq!(dock_style.tab.active.bg_fill, palette.panel);
        assert_eq!(dock_style.tab.active.text_color, palette.text);
        assert_eq!(dock_style.tab.focused.bg_fill, palette.panel);
        assert_eq!(dock_style.tab.focused.text_color, palette.text_strong);
        assert_eq!(dock_style.tab.inactive.bg_fill, egui::Color32::TRANSPARENT);
        assert_eq!(dock_style.tab.inactive.text_color, palette.text_muted);
        assert_eq!(dock_style.tab.hovered.bg_fill, palette.panel);
        assert_eq!(dock_style.tab.hovered.text_color, palette.text);
        assert_eq!(dock_style.tab.tab_body.bg_fill, palette.panel);
        assert_eq!(dock_style.separator.color_idle, palette.line);
        assert_ne!(dock_style.separator.color_hovered, palette.line);
    }

    #[test]
    fn a_raised_dock_tab_rounds_only_its_top_corners() {
        let palette = style::palette();
        let dock_metrics = style::editor_tokens().dock;
        let dock_style = build_dock_style(&egui::Style::default(), &palette);
        let raised = raised_tab_corners();
        assert_eq!(raised.nw, dock_metrics.tab_corner_radius);
        assert_eq!(raised.ne, dock_metrics.tab_corner_radius);
        assert_eq!(raised.sw, 0);
        assert_eq!(raised.se, 0);
        for face in [
            &dock_style.tab.active,
            &dock_style.tab.focused,
            &dock_style.tab.active_with_kb_focus,
            &dock_style.tab.hovered,
            &dock_style.tab.focused_with_kb_focus,
        ] {
            assert_eq!(face.corner_radius, raised);
            assert_eq!(
                face.outline_color,
                egui::Color32::TRANSPARENT,
                "the block's fill alone separates the tab from the strip"
            );
        }
        assert_eq!(dock_style.tab.spacing, 2.0, "tabs sit 2 points apart");
    }
}
