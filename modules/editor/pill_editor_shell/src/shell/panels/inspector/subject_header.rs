//! The Inspector's top header: the selected subject's icon on a tile, its name
//! and a second line under the name.
//!
//! # Responsibilities
//!
//! - [`draw_subject_header`]: draws the row an entity and an asset share, and
//!   reports what it placed.
//! - [`SubjectHeader`]: what one header shows.
//! - [`draw_second_line_text`]: the muted, cut text of the second line.
//! - [`format_component_count`]: an entity's second line.
//!
//! The globs below are absolute paths, so a patch crate resolves them too.

// Current crate
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
use pill_editor_shell::shell::*;

// =============================================================================
// Types
// =============================================================================

/// What the Inspector's top header shows.
#[derive(Clone, Copy, Debug)]
pub struct SubjectHeader<'a> {
    /// The icon on the tile.
    pub icon: icons::Icon,
    /// The subject's name.
    pub name: &'a str,
    /// The text shown while the pointer rests on the name.
    pub name_tooltip: Option<&'a str>,
    /// The height of the line under the name, in points.
    pub second_line_height: f32,
}

/// Where [`draw_subject_header`] put the header's parts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SubjectHeaderPlacement {
    /// The rounded tile behind the icon.
    pub tile_rect: egui::Rect,
    /// The icon's side, in points.
    pub icon_size: f32,
    /// The name's text.
    pub name_rect: egui::Rect,
    /// The name's text size, in points.
    pub name_text_size: f32,
}

// =============================================================================
// Free Functions
// =============================================================================

/// Draws the Inspector's top header across the panel: the icon tile at the
/// left, the name with a second line under it, and the subject's buttons at
/// the right.
///
/// `draw_second_line` fills the line under the name from its left edge, and
/// `draw_actions` adds the buttons from the right edge inwards. The name and
/// the second line get the width the buttons leave, so a long name is cut
/// instead of pushing a button out of the panel. The name takes the theme's
/// `entity_name` text style.
pub fn draw_subject_header(
    ui: &mut egui::Ui,
    header: SubjectHeader<'_>,
    draw_second_line: &mut dyn FnMut(&mut egui::Ui),
    draw_actions: &mut dyn FnMut(&mut egui::Ui),
) -> SubjectHeaderPlacement {
    let header_metrics = style::editor_tokens().inspector_header;

    // Step 1: reserve the row, tall enough for the tile and for both lines.
    let lines_height =
        header_metrics.name_line_height + header_metrics.line_gap + header.second_line_height;
    let content_height = lines_height.max(header_metrics.tile_size);
    let (row_rect, _) = ui.allocate_exact_size(
        egui::vec2(
            ui.available_width(),
            header_metrics.top_padding + content_height + header_metrics.bottom_padding,
        ),
        egui::Sense::hover(),
    );
    let content_rect = egui::Rect::from_min_max(
        row_rect.min + egui::vec2(header_metrics.side_padding, header_metrics.top_padding),
        row_rect.max - egui::vec2(header_metrics.side_padding, header_metrics.bottom_padding),
    );

    // Step 2: the tile with the icon in its middle.
    let tile_rect = egui::Rect::from_min_size(
        egui::pos2(
            content_rect.left(),
            content_rect.center().y - header_metrics.tile_size / 2.0,
        ),
        egui::Vec2::splat(header_metrics.tile_size),
    );
    ui.painter().rect(
        tile_rect,
        header_metrics.tile_corner_radius,
        style::control(),
        egui::Stroke::new(header_metrics.tile_border_width, style::line()),
        egui::StrokeKind::Inside,
    );
    let icon_rect = egui::Rect::from_center_size(
        tile_rect.center(),
        egui::Vec2::splat(header_metrics.tile_icon_size),
    );
    icons::paint_duotone(ui.painter(), icon_rect, header.icon, style::text());

    // Step 3: the buttons, which decide how much width the text gets.
    let beside_tile_rect = content_rect.with_min_x(tile_rect.right() + header_metrics.tile_gap);
    let mut actions_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(beside_tile_rect)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    draw_actions(&mut actions_ui);
    let actions_rect = actions_ui.min_rect();
    let text_right = if actions_rect.width() > 0.0 {
        actions_rect.left() - header_metrics.tile_gap
    } else {
        beside_tile_rect.right()
    };

    // Step 4: the two lines, centred in the row as one block.
    let line_layout = egui::Layout::left_to_right(egui::Align::Center);
    let name_line_rect = egui::Rect::from_min_max(
        egui::pos2(
            beside_tile_rect.left(),
            content_rect.center().y - lines_height / 2.0,
        ),
        egui::pos2(
            text_right.max(beside_tile_rect.left()),
            content_rect.center().y - lines_height / 2.0 + header_metrics.name_line_height,
        ),
    );
    let name_text_style =
        style::resolve_named_text_style(ui.style(), style::ENTITY_NAME_TEXT_STYLE);
    let name_text_size = name_text_style.resolve(ui.style()).size;
    let mut name_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(name_line_rect)
            .layout(line_layout),
    );
    let mut name_response = name_ui.add(
        egui::Label::new(
            egui::RichText::new(header.name)
                .text_style(name_text_style)
                .strong(),
        )
        .truncate()
        // egui shows a cut label's text by itself, which would open a second
        // tooltip beside the header's own.
        .show_tooltip_when_elided(header.name_tooltip.is_none()),
    );
    if let Some(name_tooltip) = header.name_tooltip {
        name_response = tooltip::on_hover_text(name_response, name_tooltip);
    }
    let second_line_top = name_line_rect.bottom() + header_metrics.line_gap;
    let mut second_line_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(egui::Rect::from_min_max(
                egui::pos2(name_line_rect.left(), second_line_top),
                egui::pos2(
                    name_line_rect.right(),
                    second_line_top + header.second_line_height,
                ),
            ))
            .layout(line_layout),
    );
    draw_second_line(&mut second_line_ui);

    SubjectHeaderPlacement {
        tile_rect,
        icon_size: icon_rect.width(),
        name_rect: name_response.rect,
        name_text_size,
    }
}

/// Draws `text` as the header's second line: small, muted and cut with an
/// ellipsis when it does not fit `width` points.
pub fn draw_second_line_text(ui: &mut egui::Ui, text: &str, width: f32) -> egui::Response {
    let text_size = style::editor_tokens()
        .inspector_header
        .second_line_text_size;
    ui.scope(|ui| {
        ui.set_max_width(width.max(0.0));
        ui.add(
            egui::Label::new(
                egui::RichText::new(text)
                    .size(text_size)
                    .color(style::text_muted()),
            )
            .truncate(),
        )
    })
    .inner
}

/// Returns how many components an entity carries, in words: `1 component`,
/// `2 components`.
pub fn format_component_count(component_count: usize) -> String {
    if component_count == 1 {
        "1 component".to_string()
    } else {
        format!("{component_count} components")
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::test_support::*;

    /// Draws a header `panel_width` points wide with one 28 pt button, and
    /// returns the panel's rectangle, the button's and the header's placement.
    fn draw_header_in_panel(
        panel_width: f32,
        name: &str,
    ) -> (egui::Rect, egui::Rect, SubjectHeaderPlacement) {
        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let mut drawn = None;
        run_pass_with(&egui_context, Vec::new(), &mut |ui| {
            let panel_rect =
                egui::Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(panel_width, 200.0));
            let mut panel_ui = ui.new_child(egui::UiBuilder::new().max_rect(panel_rect));
            let mut button_rect = egui::Rect::NOTHING;
            let placement = draw_subject_header(
                &mut panel_ui,
                SubjectHeader {
                    icon: icons::Icon::Circle,
                    name,
                    name_tooltip: None,
                    second_line_height: 15.0,
                },
                &mut |ui| {
                    draw_second_line_text(ui, "2 components", ui.available_width());
                },
                &mut |ui| {
                    button_rect = ui
                        .allocate_exact_size(egui::Vec2::splat(28.0), egui::Sense::click())
                        .0;
                },
            );
            drawn = Some((panel_rect, button_rect, placement));
        });
        drawn.expect("the pass drew the header")
    }

    #[test]
    fn the_component_count_is_singular_for_one() {
        assert_eq!(format_component_count(0), "0 components");
        assert_eq!(format_component_count(1), "1 component");
        assert_eq!(format_component_count(2), "2 components");
    }

    #[test]
    fn the_tile_is_thirty_points_and_starts_the_row() {
        let (panel_rect, _, placement) = draw_header_in_panel(280.0, "entity 1v0");
        assert_eq!(placement.tile_rect.size(), egui::Vec2::splat(30.0));
        assert_eq!(placement.tile_rect.left(), panel_rect.left() + 2.0);
        assert!(placement.icon_size < placement.tile_rect.width());
        assert!(placement.name_rect.left() >= placement.tile_rect.right() + 10.0);
    }

    /// A name longer than the panel is cut before the button, which keeps its
    /// place at the right edge.
    #[test]
    fn a_long_name_stops_before_the_button() {
        let (panel_rect, button_rect, placement) =
            draw_header_in_panel(180.0, "a_material_with_a_very_long_file_name.material");
        assert_eq!(button_rect.right(), panel_rect.right() - 2.0);
        assert!(
            placement.name_rect.right() <= button_rect.left(),
            "the name {:?} runs into the button {button_rect:?}",
            placement.name_rect
        );
    }
}
