//! The one row every editor menu draws: a leading slot, the label and, at the
//! right end, the command's shortcut or a submenu's chevron.
//!
//! # Responsibilities
//!
//! - [`MenuRow`] and [`add_menu_row`]: one clickable row, with an icon or a
//!   check in its slot, and its look when disabled or destructive.
//! - [`add_submenu_row`]: a row that opens a menu of its own beside it.
//! - [`add_menu_separator`]: the inset line between two groups of rows.
//!
//! # Design
//!
//! Every row keeps the slot, filled or not, so the labels of a menu line up. A
//! row is painted here rather than by an egui button, because a button has no
//! slot of a fixed width and no second text in its own colour. The colours,
//! corners and row height come from the same `editor.menu_row` tokens the menu
//! style uses.

// Standard library
use std::panic::Location;
use std::sync::Arc;

// External crates
use egui::containers::menu::{is_in_menu, MenuState, SubMenu};
use egui::{
    pos2, vec2, Color32, FontId, Galley, Popup, Rect, Response, Sense, Stroke, TextStyle, Ui,
    WidgetInfo, WidgetType,
};

// Current crate
use crate::icons::{paint_duotone, Icon};
use crate::preview::{apply_preview_state, PreviewState};
use crate::style;
use crate::ui_debugger::{record_element, ElementRole, HelperOrigin};

// =============================================================================
// Types
// =============================================================================

/// One menu row, as a caller describes it to [`add_menu_row`].
#[derive(Clone, Copy, Debug)]
pub struct MenuRow<'a> {
    /// The row's words.
    label: &'a str,
    /// The icon in the leading slot; an empty slot keeps its width.
    slot_icon: Option<Icon>,
    /// Whether the slot holds the check of a toggled row.
    is_checked: bool,
    /// The keys that run the same command, as the person reads them.
    shortcut: Option<&'a str>,
    /// Whether a click does anything.
    is_enabled: bool,
    /// Whether the row removes something, which draws its label in red.
    is_destructive: bool,
    /// A fixed preview state the widgets gallery draws the row in instead of
    /// the pointer's state.
    preview_state: Option<PreviewState>,
}

impl<'a> MenuRow<'a> {
    /// Creates an enabled row that shows `label` and nothing else.
    pub fn new(label: &'a str) -> Self {
        Self {
            label,
            slot_icon: None,
            is_checked: false,
            shortcut: None,
            is_enabled: true,
            is_destructive: false,
            preview_state: None,
        }
    }

    /// Draws the row in the fixed `preview_state` instead of from the pointer:
    /// `Hovered` lights the row, `Active` paints its pressed fill and `On`
    /// shows its check.
    pub fn with_preview_state(mut self, preview_state: PreviewState) -> Self {
        self.preview_state = Some(preview_state);
        self
    }

    /// Puts `icon` in the leading slot.
    pub fn with_icon(mut self, icon: Icon) -> Self {
        self.slot_icon = Some(icon);
        self
    }

    /// Shows a check in the leading slot while `is_checked` is true. The check
    /// takes the place of an icon.
    pub fn with_check(mut self, is_checked: bool) -> Self {
        self.is_checked = is_checked;
        self
    }

    /// Shows `shortcut` at the row's right end, when there is one.
    pub fn with_shortcut(mut self, shortcut: Option<&'a str>) -> Self {
        self.shortcut = shortcut;
        self
    }

    /// Greys the row out and takes its reaction to the pointer away while
    /// `is_enabled` is false.
    pub fn with_enabled(mut self, is_enabled: bool) -> Self {
        self.is_enabled = is_enabled;
        self
    }

    /// Draws the label in red, for a row that deletes or removes something.
    pub fn with_destructive_look(mut self) -> Self {
        self.is_destructive = true;
        self
    }

    /// Returns the label's colour while the row is highlighted or at rest.
    fn select_label_color(&self, is_highlighted: bool) -> Color32 {
        let menu_row = style::editor_tokens().menu_row;
        if !self.is_enabled {
            style::to_egui_color(menu_row.text_disabled)
        } else if self.is_destructive {
            style::danger()
        } else if is_highlighted {
            style::to_egui_color(menu_row.text_hover)
        } else {
            style::to_egui_color(menu_row.text)
        }
    }
}

/// What a row draws at its right end.
enum RowEnd {
    /// Nothing.
    Empty,
    /// A shortcut's text.
    Shortcut(Arc<Galley>),
    /// The chevron of a row that opens a submenu.
    Chevron,
}

impl RowEnd {
    /// The width the end takes, with its distance from the label.
    fn measure_width(&self) -> f32 {
        let menu_row = style::editor_tokens().menu_row;
        match self {
            RowEnd::Empty => 0.0,
            RowEnd::Shortcut(shortcut_galley) => menu_row.shortcut_gap + shortcut_galley.size().x,
            RowEnd::Chevron => menu_row.shortcut_gap + menu_row.chevron_size,
        }
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Adds one menu row as wide as the menu, and records it for the editor UI
/// debugger under its label. A disabled row never reports a click.
#[track_caller]
pub fn add_menu_row(ui: &mut Ui, row: MenuRow<'_>) -> Response {
    let row_end = match row.shortcut {
        Some(shortcut) => RowEnd::Shortcut(ui.painter().layout_no_wrap(
            shortcut.to_owned(),
            FontId::proportional(style::editor_tokens().menu_row.shortcut_text_size),
            style::text_muted(),
        )),
        None => RowEnd::Empty,
    };
    let response = draw_row(ui, row, row_end, false);
    record_element(
        ElementRole::Button,
        Some(row.label),
        response.rect,
        Location::caller(),
        HelperOrigin::new("add_menu_row", file!(), line!()),
    );
    response
}

/// Adds a row that ends in a chevron and opens a menu of its own, whose rows
/// `add_contents` draws. The new menu takes the look of the one it is in.
/// Returns the row's own response.
#[track_caller]
pub fn add_submenu_row(
    ui: &mut Ui,
    row: MenuRow<'_>,
    add_contents: &mut dyn FnMut(&mut Ui),
) -> Response {
    let submenu_id = SubMenu::id_from_widget_id(ui.next_auto_id());
    let is_nested = is_in_menu(ui);
    let is_open =
        is_nested && MenuState::from_ui(ui, |state, _| state.open_item == Some(submenu_id));
    let response = draw_row(ui, row, RowEnd::Chevron, is_open);
    record_element(
        ElementRole::Button,
        Some(row.label),
        response.rect,
        Location::caller(),
        HelperOrigin::new("add_submenu_row", file!(), line!()),
    );
    if is_nested {
        SubMenu::new().show(ui, &response, |ui| add_contents(ui));
    } else {
        // Outside a menu there is no parent to hang a submenu on, so the row
        // opens a menu of its own on a click.
        Popup::menu(&response)
            .style(style::apply_editor_menu_style)
            .show(|ui| add_contents(ui));
    }
    response
}

/// Adds the line that sets two groups of rows apart.
pub fn add_menu_separator(ui: &mut Ui) {
    let menu_row = style::editor_tokens().menu_row;
    let line_width = menu_row.separator_width;
    let separator_height = line_width + 2.0 * menu_row.separator_margin;
    let (separator_rect, _) = ui.allocate_at_least(vec2(0.0, separator_height), Sense::hover());
    let line_x_range = separator_rect.x_range().shrink(menu_row.separator_inset);
    ui.painter().hline(
        line_x_range,
        separator_rect.center().y,
        Stroke::new(line_width, style::line()),
    );
}

/// Draws one row and returns its response. `is_submenu_open` keeps the row lit
/// while the pointer is in the menu it opened.
fn draw_row(ui: &mut Ui, row: MenuRow<'_>, row_end: RowEnd, is_submenu_open: bool) -> Response {
    let menu_row = style::editor_tokens().menu_row;
    // Step 1: Take the row's space. The menu stretches it to its own width.
    let label_galley = ui.painter().layout_no_wrap(
        row.label.to_owned(),
        TextStyle::Button.resolve(ui.style()),
        style::text(),
    );
    let label_offset = menu_row.left_padding + menu_row.slot_size + menu_row.slot_gap;
    let row_width =
        label_offset + label_galley.size().x + row_end.measure_width() + menu_row.right_padding;
    let row_sense = if row.is_enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (row_rect, mut response) =
        ui.allocate_at_least(vec2(row_width, menu_row.height), row_sense);
    if let Some(preview_state) = row.preview_state {
        apply_preview_state(&mut response, preview_state);
    }
    let is_checked = row.is_checked || row.preview_state.is_some_and(PreviewState::is_on);
    response.widget_info(|| {
        WidgetInfo::selected(WidgetType::Button, row.is_enabled, is_checked, row.label)
    });
    // Step 2: Fill the row under the pointer, the focus or an open submenu.
    let is_highlighted =
        row.is_enabled && (response.hovered() || response.has_focus() || is_submenu_open);
    if is_highlighted {
        let fill_color = if response.is_pointer_button_down_on() {
            menu_row.fill_active
        } else {
            menu_row.fill_hover
        };
        ui.painter().rect_filled(
            row_rect,
            egui::CornerRadius::same(menu_row.corner_radius),
            style::to_egui_color(fill_color),
        );
    }
    // Step 3: Draw the slot, then the label.
    let label_color = row.select_label_color(is_highlighted);
    let slot_rect = Rect::from_min_size(
        pos2(
            row_rect.left() + menu_row.left_padding,
            row_rect.center().y - menu_row.slot_size / 2.0,
        ),
        vec2(menu_row.slot_size, menu_row.slot_size),
    );
    if is_checked {
        paint_duotone(ui.painter(), slot_rect, Icon::Check, label_color);
    } else if let Some(slot_icon) = row.slot_icon {
        let is_label_colored = is_highlighted || row.is_destructive || !row.is_enabled;
        let icon_color = if is_label_colored {
            label_color
        } else {
            style::text_muted()
        };
        paint_duotone(ui.painter(), slot_rect, slot_icon, icon_color);
    }
    let label_position = pos2(
        row_rect.left() + label_offset,
        row_rect.center().y - label_galley.size().y / 2.0,
    );
    ui.painter()
        .galley_with_override_text_color(label_position, label_galley, label_color);
    // Step 4: Draw the row's end against its right padding.
    let row_end_right = row_rect.right() - menu_row.right_padding;
    match row_end {
        RowEnd::Empty => {}
        RowEnd::Shortcut(shortcut_galley) => {
            let shortcut_size = shortcut_galley.size();
            let shortcut_position = pos2(
                row_end_right - shortcut_size.x,
                row_rect.center().y - shortcut_size.y / 2.0,
            );
            ui.painter()
                .galley(shortcut_position, shortcut_galley, style::text_muted());
        }
        RowEnd::Chevron => {
            let chevron_center = pos2(
                row_end_right - menu_row.chevron_size / 2.0,
                row_rect.center().y,
            );
            let chevron_rect = Rect::from_center_size(
                chevron_center,
                vec2(menu_row.chevron_size, menu_row.chevron_size),
            );
            paint_duotone(
                ui.painter(),
                chevron_rect,
                Icon::CaretRight,
                style::text_muted(),
            );
        }
    }
    response
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, RawInput};

    /// Runs `add_contents` in one pass over a screen with the editor's style
    /// and returns the texts it painted, each with its rectangle and colour.
    fn draw_rows(
        egui_context: &Context,
        events: Vec<egui::Event>,
        add_contents: &mut dyn FnMut(&mut Ui),
    ) -> Vec<(String, Rect, Color32)> {
        let raw_input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 300.0))),
            events,
            ..RawInput::default()
        };
        let mut frame_output = egui_context.run_ui(raw_input, |ui| add_contents(ui));
        frame_output.textures_delta.clear();
        frame_output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) => Some((
                    text.galley.text().to_owned(),
                    Rect::from_min_size(text.pos, text.galley.size()),
                    text.override_text_color.unwrap_or(text.fallback_color),
                )),
                _ => None,
            })
            .collect()
    }

    /// Creates a context with the editor's style.
    fn build_editor_context() -> Context {
        let egui_context = Context::default();
        style::apply_current_theme(&egui_context);
        egui_context
    }

    /// Returns what was painted for `text`.
    fn find_text(painted_texts: &[(String, Rect, Color32)], text: &str) -> (Rect, Color32) {
        painted_texts
            .iter()
            .find(|(painted_text, _, _)| painted_text == text)
            .map(|(_, rect, color)| (*rect, *color))
            .unwrap_or_else(|| panic!("no {text:?} was painted: {painted_texts:?}"))
    }

    /// A row is as wide as its parts, and a shortcut adds its text and at least
    /// the gap in front of it.
    #[test]
    fn a_shortcut_widens_the_row_and_keeps_its_distance() {
        let egui_context = build_editor_context();
        let menu_row = style::editor_tokens().menu_row;
        let mut row_widths = Vec::new();
        for shortcut in [None, Some("Ctrl+P")] {
            let mut row_rect = Rect::NOTHING;
            let painted_texts = draw_rows(&egui_context, Vec::new(), &mut |ui| {
                // A horizontal layout gives the row the width it asks for.
                ui.horizontal(|ui| {
                    row_rect = add_menu_row(ui, MenuRow::new("Play").with_shortcut(shortcut)).rect;
                });
            });
            let (label_rect, _) = find_text(&painted_texts, "Play");
            assert_eq!(
                label_rect.left() - row_rect.left(),
                menu_row.left_padding + menu_row.slot_size + menu_row.slot_gap
            );
            assert_eq!(row_rect.height(), menu_row.height);
            if let Some(shortcut) = shortcut {
                let (shortcut_rect, shortcut_color) = find_text(&painted_texts, shortcut);
                assert!(shortcut_rect.left() - label_rect.right() >= menu_row.shortcut_gap - 0.5);
                assert_eq!(shortcut_color, style::text_muted());
            }
            row_widths.push(row_rect.width());
        }
        assert!(row_widths[1] >= row_widths[0] + menu_row.shortcut_gap);
    }

    /// The slot holds a check only while the row is on, and the label stays in
    /// place either way.
    #[test]
    fn a_checked_row_draws_a_check_and_keeps_its_label_in_place() {
        let egui_context = build_editor_context();
        let check_glyph = char::from_u32(Icon::Check.codepoint())
            .expect("the check's codepoint is a character")
            .to_string();
        let mut label_lefts = Vec::new();
        for is_checked in [false, true] {
            let painted_texts = draw_rows(&egui_context, Vec::new(), &mut |ui| {
                add_menu_row(ui, MenuRow::new("Grid").with_check(is_checked));
            });
            let has_check = painted_texts
                .iter()
                .any(|(text, _, _)| *text == check_glyph);
            assert_eq!(has_check, is_checked);
            label_lefts.push(find_text(&painted_texts, "Grid").0.left());
        }
        assert_eq!(label_lefts[0], label_lefts[1]);
    }

    /// A destructive row is red, and a disabled one is dim and takes no click.
    #[test]
    fn destructive_and_disabled_rows_have_their_own_look() {
        let egui_context = build_editor_context();
        let painted_texts = draw_rows(&egui_context, Vec::new(), &mut |ui| {
            add_menu_row(ui, MenuRow::new("Delete").with_destructive_look());
            add_menu_row(ui, MenuRow::new("Redock").with_enabled(false));
        });
        assert_eq!(find_text(&painted_texts, "Delete").1, style::danger());
        let disabled_color = style::to_egui_color(style::editor_tokens().menu_row.text_disabled);
        assert_eq!(find_text(&painted_texts, "Redock").1, disabled_color);

        for (is_enabled, expected_click_count) in [(true, 1), (false, 0)] {
            let click_egui_context = build_editor_context();
            let mut click_count = 0;
            let click_position = pos2(30.0, 10.0);
            let click_events = [true, false].map(|pressed| egui::Event::PointerButton {
                pos: click_position,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
            for events in [
                vec![egui::Event::PointerMoved(click_position)],
                click_events.to_vec(),
            ] {
                draw_rows(&click_egui_context, events, &mut |ui| {
                    let row = MenuRow::new("Redock").with_enabled(is_enabled);
                    click_count += usize::from(add_menu_row(ui, row).clicked());
                });
            }
            assert_eq!(click_count, expected_click_count);
        }
    }

    /// The line between two groups stands in from both sides of the menu.
    #[test]
    fn a_separator_is_inset_and_keeps_its_margins() {
        let egui_context = build_editor_context();
        let menu_row = style::editor_tokens().menu_row;
        let mut used_rect = Rect::NOTHING;
        let mut frame_output = egui_context.run_ui(RawInput::default(), |ui| {
            // The layout every menu gives its rows.
            let menu_layout = egui::Layout::top_down_justified(egui::Align::Min);
            ui.with_layout(menu_layout, |ui| {
                ui.set_width(200.0);
                add_menu_separator(ui);
                used_rect = ui.min_rect();
            });
        });
        frame_output.textures_delta.clear();
        let line_points = frame_output
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::LineSegment { points, .. } => Some(*points),
                _ => None,
            })
            .expect("the separator paints a line");
        assert_eq!(
            line_points[0].x,
            used_rect.left() + menu_row.separator_inset
        );
        assert_eq!(
            line_points[1].x,
            used_rect.right() - menu_row.separator_inset
        );
        let expected_height = menu_row.separator_width + 2.0 * menu_row.separator_margin;
        assert!((used_rect.height() - expected_height).abs() < 0.01);
    }

    /// A preview row paints the highlight fill under `Hovered`, the pressed
    /// fill under `Active` and shows its check under `On`; `Idle` stays flat.
    #[test]
    fn the_preview_states_pick_the_menu_row_looks() {
        let egui_context = build_editor_context();
        let menu_row = style::editor_tokens().menu_row;
        let check_glyph = char::from_u32(Icon::Check.codepoint())
            .expect("the check's codepoint is a character")
            .to_string();
        let mut row_rects = Vec::new();
        let mut frame_output = egui_context.run_ui(RawInput::default(), |ui| {
            for preview_state in [
                PreviewState::Idle,
                PreviewState::Hovered,
                PreviewState::Active,
                PreviewState::On,
            ] {
                let row_rect = add_menu_row(
                    ui,
                    MenuRow::new("Grid")
                        .with_icon(Icon::GridFour)
                        .with_preview_state(preview_state),
                )
                .rect;
                row_rects.push((preview_state, row_rect));
            }
        });
        frame_output.textures_delta.clear();
        let find_fill_at = |row_rect: Rect| {
            frame_output
                .shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    egui::Shape::Rect(rect_shape) if rect_shape.rect == row_rect => {
                        Some(rect_shape.fill)
                    }
                    _ => None,
                })
        };
        assert_eq!(
            find_fill_at(row_rects[0].1),
            None,
            "the idle row stays flat"
        );
        assert_eq!(
            find_fill_at(row_rects[1].1),
            Some(style::to_egui_color(menu_row.fill_hover))
        );
        assert_eq!(
            find_fill_at(row_rects[2].1),
            Some(style::to_egui_color(menu_row.fill_active))
        );
        let painted_texts = draw_rows(&egui_context, Vec::new(), &mut |ui| {
            add_menu_row(
                ui,
                MenuRow::new("Grid").with_preview_state(PreviewState::On),
            );
        });
        assert!(
            painted_texts
                .iter()
                .any(|(text, _, _)| *text == check_glyph),
            "the On preview did not show the row's check"
        );
    }
}
