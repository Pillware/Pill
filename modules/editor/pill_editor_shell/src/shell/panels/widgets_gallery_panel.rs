//! The Widgets Gallery tab: every shared editor widget shown live and in its
//! fixed states.
//!
//! # Responsibilities
//!
//! - [`draw_widgets_gallery_panel`]: the gallery tab body: one block per
//!   entry of [`widgets_gallery::WIDGETS_GALLERY_ENTRIES`], its live widget
//!   and one row of fixed preview cells per state.
//! - [`log_widgets_gallery_cell`]: the `widgets gallery cell` debug line, once
//!   per placement, like the viewport toolbar's cells.
//!
//! # Design
//!
//! The content table and the preview states live in `pill_editor_core`; this
//! module draws the cells through the widgets' own paint code and the shell's
//! row helpers, so a restyle shows in every cell at once. The tab draws inside
//! the dock's scroll area and the tab's row scope, the same as every other tab
//! body. Its live values and the logged placements live in
//! [`WidgetsGallerySession`], a field of `EditorShellState`, so a shell reload
//! keeps what the person typed.
//!
//! The globs below are absolute paths, so a patch crate resolves them too.

// Current crate
// A patch crate repeats this file's top-level `use` lines, so a name the body
// takes from a sibling module still resolves in the patch crate.
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
#[allow(unused_imports)]
use pill_editor_shell::shell::*;

// =============================================================================
// Constants
// =============================================================================

/// The heading the tab opens with.
pub const WIDGETS_GALLERY_HEADING: &str = "Widgets Gallery";

/// The line under the heading: what the tab is for.
pub const WIDGETS_GALLERY_SUBTITLE: &str =
    "Every shared editor widget, live and in its fixed states.";

/// The options the choice field previews.
pub const CHOICE_OPTIONS: &[&str] = &["Option", "Other"];

/// The text the read-only field previews.
pub const READ_ONLY_TEXT: &str = "Read-only value";

/// The text the reference field previews.
pub const REFERENCE_TEXT: &str = "materials/cube.material";

/// The title the section header previews.
pub const SECTION_TITLE: &str = "Section";

/// The label the menu row previews.
pub const MENU_ROW_LABEL: &str = "Menu Row";

/// The shortcut the menu row previews.
pub const MENU_ROW_SHORTCUT: &str = "Ctrl+M";

/// The label the shell's rows preview.
pub const ROW_LABEL: &str = "Label";

/// The value the shell's read-only row previews.
pub const ROW_VALUE: &str = "Value";

// =============================================================================
// Free Functions
// =============================================================================

/// Draws the Widgets Gallery tab.
#[pill_hot_fn]
pub fn draw_widgets_gallery_panel(ui: &mut egui::Ui, session: &mut WidgetsGallerySession) {
    session.begin_pass();
    let gallery_metrics = style::editor_tokens().widgets_gallery;
    let cell_size = egui::vec2(gallery_metrics.cell_width, gallery_metrics.cell_height);
    ui.heading(WIDGETS_GALLERY_HEADING);
    ui.label(egui::RichText::new(WIDGETS_GALLERY_SUBTITLE).weak());
    for gallery_entry in widgets_gallery::WIDGETS_GALLERY_ENTRIES {
        ui.add_space(gallery_metrics.block_gap);
        ui.strong(gallery_entry.title);
        ui.add_space(gallery_metrics.row_gap);
        draw_cell_row(ui, "live", cell_size, &mut |row_ui, cell_rect| {
            draw_live_cell(row_ui, cell_rect, gallery_entry.widget_name, session);
        });
        for preview_state in gallery_entry.states {
            draw_cell_row(
                ui,
                preview_state.wire_name(),
                cell_size,
                &mut |row_ui, cell_rect| {
                    draw_preview_cell(
                        row_ui,
                        cell_rect,
                        gallery_entry.widget_name,
                        *preview_state,
                        session,
                        cell_size,
                    );
                    log_widgets_gallery_cell(
                        session,
                        gallery_entry.widget_name,
                        preview_state.wire_name(),
                        cell_rect,
                    );
                },
            );
        }
    }
}

/// Draws one gallery row: its `row_label` in the panel's label column, then
/// the cell `draw_cell` fills, so every cell of the gallery sits in one column.
pub fn draw_cell_row(
    ui: &mut egui::Ui,
    row_label: &str,
    cell_size: egui::Vec2,
    draw_cell: &mut dyn FnMut(&mut egui::Ui, egui::Rect),
) {
    ui.horizontal(|row_ui| {
        rows::draw_label_cell(row_ui, row_label, None);
        let cell_rect = allocate_cell_rect(row_ui, cell_size);
        draw_cell(row_ui, cell_rect);
    });
}

/// Reports one gallery cell's rectangle in the log once per placement.
pub fn log_widgets_gallery_cell(
    session: &mut WidgetsGallerySession,
    widget_name: &str,
    preview_state: &str,
    cell_rect: egui::Rect,
) {
    if let Some(reported_rect) = session.remember_logged_cell(widget_name, preview_state, cell_rect)
    {
        session.newly_logged_cells.push((
            widget_name.to_string(),
            preview_state.to_string(),
            reported_rect,
        ));
        pill_core::debug!(
            target: telemetry_target::EDITOR,
            widget = widget_name,
            state = preview_state,
            x = reported_rect.min.x,
            y = reported_rect.min.y,
            width = reported_rect.width(),
            height = reported_rect.height(),
            "widgets gallery cell"
        );
    }
}

/// Reserves one cell of `cell_size` in the gallery's row and answers its
/// rectangle.
pub fn allocate_cell_rect(ui: &mut egui::Ui, cell_size: egui::Vec2) -> egui::Rect {
    ui.allocate_exact_size(cell_size, egui::Sense::hover()).0
}

/// Runs `draw_cell` inside a child ui laid out over `cell_rect`.
pub fn draw_cell_in(
    ui: &mut egui::Ui,
    cell_rect: egui::Rect,
    draw_cell: &mut dyn FnMut(&mut egui::Ui),
) {
    let mut cell_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(cell_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    draw_cell(&mut cell_ui);
}

/// Draws one entry's live cell: the real widget, editing the gallery's own
/// session values.
pub fn draw_live_cell(
    ui: &mut egui::Ui,
    cell_rect: egui::Rect,
    widget: &str,
    session: &mut WidgetsGallerySession,
) {
    draw_cell_in(ui, cell_rect, &mut |cell_ui| match widget {
        "field" | "text_field" => {
            value_field::draw_text_field(
                cell_ui,
                egui::Id::new(("widgets_gallery.live", widget)),
                &mut session.field_text,
                None,
            );
        }
        "switch" => {
            switch::add_switch(cell_ui, &mut session.switch_is_on);
        }
        "check_box" => {
            value_field::draw_bool_field(cell_ui, &mut session.is_checked);
        }
        "number_field" => {
            value_field::draw_number_field(cell_ui, &mut session.number, &number_shape());
        }
        "slider" => {
            slider::add_value_slider(
                cell_ui,
                slider::ValueSlider::new(&mut session.slider_value, 0.0..=1.0),
            );
        }
        "colour_field" => {
            value_field::draw_color_field(
                cell_ui,
                egui::Id::new("widgets_gallery.live.colour_field"),
                &mut session.color_channels,
                3,
            );
        }
        "choice_field" => {
            let selected_index = select_choice_index(session);
            if let Some(picked_index) = value_field::draw_choice_field(
                cell_ui,
                egui::Id::new("widgets_gallery.live.choice_field"),
                CHOICE_OPTIONS[selected_index],
                CHOICE_OPTIONS,
                Some(selected_index),
            ) {
                session.choice_index = picked_index;
            }
        }
        "popup" => draw_popup_cell(cell_ui, widget, PreviewState::Idle, cell_rect.size()),
        "floating_panel" => {
            draw_floating_panel_cell(
                cell_ui,
                cell_rect.size(),
                &mut session.panel_session,
                select_floating_panel_cell_key(widget, None),
            );
        }
        other => draw_preview_widget(cell_ui, other, PreviewState::Idle, session),
    });
}

/// Draws one preview cell: the entry's widget in the fixed `preview_state`.
pub fn draw_preview_cell(
    ui: &mut egui::Ui,
    cell_rect: egui::Rect,
    widget: &str,
    preview_state: PreviewState,
    session: &mut WidgetsGallerySession,
    cell_size: egui::Vec2,
) {
    draw_cell_in(ui, cell_rect, &mut |cell_ui| match widget {
        "popup" => draw_popup_cell(cell_ui, widget, preview_state, cell_size),
        "floating_panel" => {
            draw_floating_panel_cell(
                cell_ui,
                cell_size,
                &mut session.panel_session,
                select_floating_panel_cell_key(widget, Some(preview_state)),
            );
        }
        _ => draw_preview_widget(cell_ui, widget, preview_state, session),
    });
}

/// The number field's shape: a fractional drag value with the X axis tab.
pub fn number_shape() -> value_field::NumberShape {
    value_field::NumberShape::FRACTIONAL.with_axis_tab(Some(0))
}

/// The gallery's picked choice index, kept inside the options it lists.
pub fn select_choice_index(session: &WidgetsGallerySession) -> usize {
    session.choice_index.min(CHOICE_OPTIONS.len() - 1)
}

/// Draws one widget in the fixed `preview_state` inside `cell_ui`.
pub fn draw_preview_widget(
    cell_ui: &mut egui::Ui,
    widget: &str,
    preview_state: PreviewState,
    session: &mut WidgetsGallerySession,
) {
    let cell_id = egui::Id::new(("widgets_gallery.cell", widget, preview_state.wire_name()));
    match widget {
        "field" | "text_field" => {
            let mut preview_text = session.field_text.clone();
            value_field::draw_text_field_in_state(
                cell_ui,
                cell_id,
                &mut preview_text,
                None,
                preview_state,
            );
        }
        "switch" => {
            let mut is_on = false;
            switch::add_switch_in_state(cell_ui, &mut is_on, preview_state);
        }
        "tag" => {
            tag::add_tag(
                cell_ui,
                tag::Tag::new("Play")
                    .with_look(tag::TagLook::Play)
                    .with_preview_state(preview_state),
            );
        }
        "combo_button" => {
            combo_button::add_combo_button(
                cell_ui,
                combo_button::ComboButton::new(icons::IconButton::new(icons::Icon::Magnet, "Snap"))
                    .with_preview_state(preview_state),
            );
        }
        "icon_button" => {
            icons::add_icon_button(
                cell_ui,
                icons::IconButton::new(icons::Icon::Magnet, "").with_preview_state(preview_state),
            );
        }
        "slider" => {
            let mut preview_slider_value = session.slider_value;
            slider::add_value_slider(
                cell_ui,
                slider::ValueSlider::new(&mut preview_slider_value, 0.0..=1.0)
                    .with_preview_state(preview_state),
            );
        }
        "colour_field" => {
            let mut channels = session.color_channels;
            value_field::draw_color_field_in_state(
                cell_ui,
                cell_id,
                &mut channels,
                3,
                preview_state,
            );
        }
        "number_field" => {
            let mut number = session.number;
            value_field::draw_number_field_in_state(
                cell_ui,
                &mut number,
                &number_shape(),
                preview_state,
            );
        }
        "check_box" => {
            let mut is_checked = session.is_checked;
            value_field::draw_bool_field_in_state(cell_ui, &mut is_checked, preview_state);
        }
        "choice_field" => {
            let selected_index = select_choice_index(session);
            value_field::draw_choice_field_in_state(
                cell_ui,
                cell_id,
                CHOICE_OPTIONS[selected_index],
                CHOICE_OPTIONS,
                Some(selected_index),
                preview_state,
            );
        }
        "read_only_field" => {
            value_field::draw_read_only_field_in_state(cell_ui, READ_ONLY_TEXT, preview_state);
        }
        "reference_field" => {
            let mut reference_picker = reference_field::ReferencePickerState::default();
            let mut overlay_regions = Vec::new();
            let candidates: &[reference_field::ReferenceCandidate<()>] = &[];
            reference_field::draw_reference_field_in_state(
                cell_ui,
                reference_field::ReferenceField {
                    field_id: cell_id,
                    field_key: "widgets_gallery.reference",
                    displayed_value: reference_field::ReferenceValue {
                        text: REFERENCE_TEXT,
                        icon: icons::Icon::Sphere,
                        is_muted: false,
                        is_set: true,
                        is_clearable: false,
                        row_height: style::editor_tokens().field.height,
                        focus_key: None,
                    },
                    focus_icon: icons::Icon::FileMagnifyingGlass,
                    search_hint: "Search assets",
                    has_none_row: true,
                    candidates,
                    side_button: None,
                    drop_handler: None,
                },
                &mut reference_picker,
                &mut overlay_regions,
                preview_state,
            );
        }
        "section_header" => {
            section::draw_section_header_in_state(
                cell_ui,
                "widgets_gallery.section",
                SECTION_TITLE,
                preview_state,
            );
        }
        "menu_row" => {
            add_menu_row(
                cell_ui,
                MenuRow::new(MENU_ROW_LABEL)
                    .with_shortcut(Some(MENU_ROW_SHORTCUT))
                    .with_preview_state(preview_state),
            );
        }
        "tooltip" => {
            let response = icons::add_icon_button(
                cell_ui,
                icons::IconButton::new(icons::Icon::Info, "").with_preview_state(preview_state),
            );
            tooltip::on_hover_text(response, "Tooltip");
        }
        "outline" => {
            let (_, field_rect) = cell_ui.allocate_space(cell_ui.available_size());
            let field_metrics = style::editor_tokens().field;
            if preview_state == PreviewState::Invalid {
                outline::paint_dashed_outline_in_state(
                    cell_ui.painter(),
                    field_rect,
                    f32::from(field_metrics.corner_radius),
                    egui::Stroke::new(field_metrics.border_width, style::control_hover()),
                    preview_state,
                );
            } else {
                outline::paint_drop_border_in_state(cell_ui, field_rect, preview_state);
            }
        }
        "field_row" => {
            let mut row_text = session.field_text.clone();
            rows::draw_row(cell_ui, ROW_LABEL, None, &mut |row_ui| {
                value_field::draw_text_field_in_state(
                    row_ui,
                    cell_id.with("field_row"),
                    &mut row_text,
                    None,
                    preview_state,
                );
            });
        }
        "vector_row" => {
            let mut row_number = session.number;
            rows::draw_row(cell_ui, ROW_LABEL, None, &mut |row_ui| {
                value_field::draw_number_field_in_state(
                    row_ui,
                    &mut row_number,
                    &number_shape(),
                    preview_state,
                );
            });
        }
        "header_row" => {
            section::draw_section_header_in_state(
                cell_ui,
                "widgets_gallery.header_row",
                SECTION_TITLE,
                preview_state,
            );
        }
        "space_row" => {
            cell_ui.label("Space");
        }
        "read_only_row" => {
            rows::draw_value_row(cell_ui, ROW_LABEL, ROW_VALUE);
        }
        other => {
            cell_ui.label(other);
        }
    }
}

/// Draws the popup entry's cell: a floating popup under a small anchor.
pub fn draw_popup_cell(
    cell_ui: &mut egui::Ui,
    widget: &str,
    preview_state: PreviewState,
    cell_size: egui::Vec2,
) {
    let (_, anchor) = cell_ui.allocate_space(cell_ui.available_size());
    let mut overlay_regions = Vec::new();
    popup::draw_floating_popup(
        cell_ui,
        egui::Id::new(("widgets_gallery.cell", widget, preview_state.wire_name())),
        anchor,
        cell_size.x,
        &mut overlay_regions,
        &mut |popup_ui, _nested_popups| {
            popup_ui.label("Popup");
        },
    );
}

/// Selects the floating panel session key of the gallery cell that shows
/// `widget` in `preview_state`; `preview_state` is `None` for the widget's live
/// cell. One key per cell keeps each cell's panel origin apart, so the panel
/// logs its rectangle once per placement rather than once per cell.
pub fn select_floating_panel_cell_key(widget: &str, preview_state: Option<PreviewState>) -> usize {
    let widget_index = widgets_gallery::WIDGETS_GALLERY_ENTRIES
        .iter()
        .position(|gallery_entry| gallery_entry.widget_name == widget)
        .unwrap_or_default();
    let state_index = preview_state
        .and_then(|shown_state| {
            PreviewState::ALL
                .iter()
                .position(|known| *known == shown_state)
        })
        .unwrap_or(PreviewState::ALL.len());
    widget_index * (PreviewState::ALL.len() + 1) + state_index
}

/// Draws the floating panel entry's cell: a one-row floating panel.
pub fn draw_floating_panel_cell(
    cell_ui: &mut egui::Ui,
    cell_size: egui::Vec2,
    panel_session: &mut floating_panel::FloatingPanelSession,
    panel_key: usize,
) {
    let mut overlay_regions = Vec::new();
    let mut draw_row = |row_ui: &mut egui::Ui| Some(row_ui.label(ROW_LABEL).rect);
    let mut rows = [floating_panel::FloatingPanelRow {
        name: "row",
        draw: &mut draw_row,
    }];
    floating_panel::draw_floating_panel(
        cell_ui,
        &floating_panel::FloatingPanel {
            key: panel_key,
            title: "Panel",
            width: cell_size.x,
        },
        &mut rows,
        panel_session,
        &mut overlay_regions,
    );
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::test_support::*;

    /// Runs one gallery pass over a `screen_size` screen, scrolled down by
    /// `scroll_offset`, with `session`.
    fn draw_gallery_pass(
        egui_context: &egui::Context,
        screen_size: egui::Vec2,
        scroll_offset: f32,
        session: &mut WidgetsGallerySession,
    ) {
        let mut frame_output = egui_context.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, screen_size)),
                ..egui::RawInput::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .vertical_scroll_offset(scroll_offset)
                        .show(ui, |ui| {
                            rows::begin_panel_rows(ui, "widgets_gallery");
                            draw_widgets_gallery_panel(ui, session);
                            rows::end_panel_rows(ui);
                        });
                });
            },
        );
        frame_output.textures_delta.clear();
    }

    #[test]
    fn the_gallery_tab_names_itself() {
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut session = WidgetsGallerySession::default();
        let mut frame_output = egui_context.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                draw_widgets_gallery_panel(ui, &mut session);
            });
        });
        frame_output.textures_delta.clear();
        let painted_texts = collect_painted_texts(&frame_output.shapes);
        assert!(
            painted_texts
                .iter()
                .any(|(text, _)| text == WIDGETS_GALLERY_HEADING),
            "the gallery tab did not draw its heading: {painted_texts:?}"
        );
        assert!(
            painted_texts
                .iter()
                .any(|(text, _)| text == WIDGETS_GALLERY_SUBTITLE),
            "the gallery tab did not draw its subtitle: {painted_texts:?}"
        );
    }

    /// One pass logs one cell per entry and state with a non-empty rectangle,
    /// a second identical pass logs nothing new, and a scrolled layout logs
    /// the moved cells again.
    #[test]
    fn the_gallery_logs_each_cell_once_per_placement() {
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut session = WidgetsGallerySession::default();
        let expected_cell_count: usize = widgets_gallery::WIDGETS_GALLERY_ENTRIES
            .iter()
            .map(|gallery_entry| gallery_entry.states.len())
            .sum();
        let screen_size = egui::vec2(1280.0, 720.0);
        draw_gallery_pass(&egui_context, screen_size, 0.0, &mut session);
        assert_eq!(
            session.newly_logged_cells.len(),
            expected_cell_count,
            "one pass logged the wrong number of cells"
        );
        for (widget, state, cell_rect) in &session.newly_logged_cells {
            assert!(!widget.is_empty(), "a logged cell names no widget");
            assert!(!state.is_empty(), "a logged cell names no state");
            assert!(
                cell_rect.width() > 0.0 && cell_rect.height() > 0.0,
                "{widget}/{state} logged an empty rectangle: {cell_rect:?}"
            );
        }
        let mut seen_cell_keys = Vec::new();
        for (widget, state, _) in &session.newly_logged_cells {
            let key = (widget.as_str(), state.as_str());
            assert!(
                !seen_cell_keys.contains(&key),
                "{key:?} is logged twice in one pass"
            );
            seen_cell_keys.push(key);
        }
        draw_gallery_pass(&egui_context, screen_size, 0.0, &mut session);
        assert!(
            session.newly_logged_cells.is_empty(),
            "a second identical pass logged cells again: {:?}",
            session.newly_logged_cells
        );
        draw_gallery_pass(&egui_context, screen_size, 120.0, &mut session);
        assert!(
            !session.newly_logged_cells.is_empty(),
            "a scrolled layout did not log the moved cells"
        );
    }
}
