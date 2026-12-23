//! The editor's shared row layout: a fixed label column, then the row's
//! control.
//!
//! # Responsibilities
//!
//! - [`label_column_width`]: the Inspector's label column, a share of the
//!   panel's width, so every field's control starts at one x however long its
//!   label is, and a wider panel gives the labels more room.
//! - [`ROW_LABEL_WIDTH`] and [`WIDE_ROW_LABEL_WIDTH`]: the fixed columns of the
//!   tabs whose labels do not scale with the panel, the same in every tab that
//!   uses them.
//! - [`row`] and [`row_in`]: one label and the control beside it, the default
//!   way a field is drawn.
//! - [`label_cell`] and [`label_cell_in`]: the label alone, for a row whose
//!   control is a nested run the tab builds by hand.
//! - [`label_gap`]: the rest of the space after that label cell, which a tab
//!   drawing such a row adds itself.
//! - [`value_row`] and [`value_row_in`]: a read-only row whose control is the
//!   value in monospace text.
//! - [`control_column`]: the column a row's control is drawn in, which never
//!   lets the control widen the row past the panel's edge.
//! - [`control_layout`]: the layout a control column and its field slots draw
//!   their content with, which keeps that content at the column's left edge.
//!
//! # Design
//!
//! A row is a layout, never a fill: no row paints a background, so the panel's
//! own surface shows through and rows are never striped.
//!
//! The label cell has a fixed width and starts its text at the cell's left
//! edge. That keeps a panel's labels in one column, and a label too long for
//! its column is cut off inside it instead of pushing its neighbours aside.
//!
//! A row leaves at least [`ROW_LABEL_GAP`] points between the label and its
//! control, whatever item spacing the panel uses. Rows place standard widgets
//! at their usual heights.
//!
//! A control's content starts at the left edge of the column whatever widget
//! draws it: a control that fills the column, such as a stretched drag value,
//! keeps its text and number at the left instead of centring them.
//!
//! The Inspector's rows - component fields and asset settings alike - take
//! the proportional column, so its controls form one column. The tabs that
//! list whole setting names (Preferences, Systems, Statistics) keep the fixed
//! wide one ([`WIDE_ROW_LABEL_WIDTH`]).
//!
//! The globs below spell absolute paths on purpose: a generated patch crate
//! replays this file's top-level `use` lines, and a `super::`-relative glob
//! would have nothing to point at there.

// Current crate
// Unused in this build, but kept on purpose: a generated patch replays this
// file's opening, and any shell sibling its body names resolves through this
// glob.
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
#[allow(unused_imports)]
use pill_editor_shell::shell::*;

/// The fixed label column of the tabs that name fields without scaling with
/// the panel.
pub const ROW_LABEL_WIDTH: f32 = 80.0;

/// The narrowest the Inspector's label column gets, in points. A narrowing
/// panel takes its room from the fields, never from the labels below this.
pub const LABEL_COLUMN_MIN_WIDTH: f32 = 100.0;

/// The narrowest a field's control gets, in points, once the panel has no
/// room left beyond the label column. The control is squashed down to this and
/// its content cropped inside it.
pub const CONTROL_MIN_WIDTH: f32 = 16.0;

/// The share of a panel's width the Inspector's label column takes. The rest
/// is the control column, where every field's control starts at one x.
pub const LABEL_COLUMN_FRACTION: f32 = 0.3;

/// The widest the Inspector's label column grows, in points, so a very wide
/// panel gives the extra room to the controls rather than to the labels.
pub const LABEL_COLUMN_MAX_WIDTH: f32 = 200.0;

/// The width in points of a row's label column where labels are whole setting
/// names instead of fields: the Preferences, Systems and Statistics tabs and
/// the Inspector's asset-settings rows. The wide column fits their longest
/// label and still leaves the narrow Preferences panel room for its controls.
pub const WIDE_ROW_LABEL_WIDTH: f32 = 140.0;

/// The height in points of every row: its label cell and the slot its control
/// is centred in. It is a few points taller than a standard control, so every
/// field has the same room above and below it and none is cut at its edge.
pub const ROW_HEIGHT: f32 = 24.0;

/// The least space in points a row keeps between its label and its control:
/// a little more than the panel's own item spacing, so the label reads as
/// naming the control beside it without drifting away from it.
pub const ROW_LABEL_GAP: f32 = 8.0;

/// Space before a row's label text, inside its label cell, in points.
pub const ROW_LABEL_PADDING_LEFT: f32 = 6.0;

/// The label column of a panel `ui` lays out: [`LABEL_COLUMN_FRACTION`] of
/// the width it has left, between [`LABEL_COLUMN_MIN_WIDTH`] and
/// [`LABEL_COLUMN_MAX_WIDTH`]. Rows read it before they place anything, so
/// every row of one panel gets the same column. Below the minimum the column
/// stays put and the fields take the squeeze.
pub fn label_column_width(ui: &egui::Ui) -> f32 {
    (ui.available_width() * LABEL_COLUMN_FRACTION)
        .clamp(LABEL_COLUMN_MIN_WIDTH, LABEL_COLUMN_MAX_WIDTH)
}

/// Draws one row's label in the panel's label column
/// ([`label_column_width`]), left-aligned and cut off at its edge. `tooltip`
/// is shown while the pointer rests on it.
#[track_caller]
pub fn label_cell(ui: &mut egui::Ui, label: &str, tooltip: Option<&str>) -> egui::Response {
    let width = label_column_width(ui);
    draw_label_cell(
        ui,
        width,
        label,
        tooltip,
        std::panic::Location::caller(),
        HelperOrigin::new("label_cell", file!(), line!()),
    )
}

/// Draws one row's label in a label column `label_column_width` points wide.
///
/// The cell takes its own rectangle and the label is laid out from that
/// rectangle's left edge. A label given a fixed-size slot by the row itself
/// would be centered in it, so a short name would drift away from the column
/// it belongs to.
#[track_caller]
pub fn label_cell_in(
    ui: &mut egui::Ui,
    label_column_width: f32,
    label: &str,
    tooltip: Option<&str>,
) -> egui::Response {
    draw_label_cell(
        ui,
        label_column_width,
        label,
        tooltip,
        std::panic::Location::caller(),
        HelperOrigin::new("label_cell_in", file!(), line!()),
    )
}

/// Draws and records one label cell, attributed to `caller` and `drawn_by`.
///
/// The row helpers pass the caller they captured before entering their layout
/// closure: a closure does not inherit `#[track_caller]`, so a helper called
/// inside one would otherwise name the closure's line in this file.
pub fn draw_label_cell(
    ui: &mut egui::Ui,
    label_column_width: f32,
    label: &str,
    tooltip: Option<&str>,
    caller: &'static std::panic::Location<'static>,
    drawn_by: HelperOrigin,
) -> egui::Response {
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(label_column_width, ROW_HEIGHT),
        egui::Sense::hover(),
    );
    record_element(ElementRole::LabelCell, Some(label), rect, caller, drawn_by);
    let text_rect = rect.with_min_x((rect.min.x + ROW_LABEL_PADDING_LEFT).min(rect.max.x));
    let mut label_response = ui
        .new_child(
            egui::UiBuilder::new()
                .max_rect(text_rect)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        )
        .add(egui::Label::new(egui::RichText::new(label).color(style::text_muted())).truncate());
    if let Some(tooltip) = tooltip {
        label_response = kit::tooltip::on_hover_text(label_response, tooltip);
    }
    label_response
}

/// Adds the rest of the gap after a label cell, so the label and its control
/// stand at least [`ROW_LABEL_GAP`] points apart. egui already adds its item
/// spacing between the two widgets, so this adds only the part still missing.
pub fn label_gap(ui: &mut egui::Ui) {
    let spacing = ui.spacing().item_spacing.x;
    ui.add_space((ROW_LABEL_GAP - spacing).max(0.0));
}

/// Draws one label-and-control row in the panel's label column
/// ([`label_column_width`]): `label` on the left, then whatever `draw_control`
/// draws in the control column, which runs to the panel's right edge.
#[track_caller]
pub fn row(
    ui: &mut egui::Ui,
    label: &str,
    tooltip: Option<&str>,
    draw_control: &mut dyn FnMut(&mut egui::Ui),
) {
    let width = label_column_width(ui);
    draw_row_in(
        ui,
        width,
        label,
        tooltip,
        draw_control,
        std::panic::Location::caller(),
        HelperOrigin::new("row", file!(), line!()),
    );
}

/// Draws one label-and-control row whose label column is `label_column_width`
/// points wide.
///
/// The row is a container for the UI debugger: its label cell and control
/// column are recorded inside it, so a picked element climbs to the row.
#[track_caller]
pub fn row_in(
    ui: &mut egui::Ui,
    label_column_width: f32,
    label: &str,
    tooltip: Option<&str>,
    draw_control: &mut dyn FnMut(&mut egui::Ui),
) {
    draw_row_in(
        ui,
        label_column_width,
        label,
        tooltip,
        draw_control,
        std::panic::Location::caller(),
        HelperOrigin::new("row_in", file!(), line!()),
    );
}

/// Draws one row whose call site `caller` and drawing helper [`HelperOrigin`]
/// are already captured, and records the row, its label cell and its control
/// column as drawn by that helper.
pub fn draw_row_in(
    ui: &mut egui::Ui,
    label_column_width: f32,
    label: &str,
    tooltip: Option<&str>,
    draw_control: &mut dyn FnMut(&mut egui::Ui),
    caller: &'static std::panic::Location<'static>,
    drawn_by: HelperOrigin,
) {
    let row_container = begin_container(|| {
        RecordedContainer::new(
            ElementRole::Row,
            label.to_string(),
            Some(SourceLocation::from_caller(caller)),
            Some(drawn_by),
        )
    });
    let response = ui.horizontal(|ui| {
        draw_label_cell(ui, label_column_width, label, tooltip, caller, drawn_by);
        label_gap(ui);
        draw_control_column(ui, draw_control, caller, drawn_by);
    });
    end_container(row_container, response.response.rect);
}

/// The layout a row's control column and its field slots draw their content
/// with: left to right, centred in the row's height, and aligned to the left
/// along the row.
///
/// egui's own horizontal layout centres a widget's content inside the space
/// the widget was given, so a control that fills its column - a stretched
/// drag value - would draw its text in the middle. The control column keeps
/// that content at the column's left edge.
pub fn control_layout() -> egui::Layout {
    egui::Layout::left_to_right(egui::Align::Center).with_main_align(egui::Align::Min)
}

/// Draws a row's control in a column exactly as wide as the room left in the
/// row, and claims exactly that width.
///
/// The control's content stays at the column's left edge, whatever widget
/// draws it ([`control_layout`]). A control laid out wider than the column is
/// cut at the column's edge, but it never widens the row: a row that grew
/// would widen the whole panel, every row after it would be laid out to the
/// wider width, and the panel's own edge would cut them all. The column is as
/// tall as its control, and at least [`ROW_HEIGHT`].
#[track_caller]
pub fn control_column(ui: &mut egui::Ui, draw_control: &mut dyn FnMut(&mut egui::Ui)) {
    draw_control_column(
        ui,
        draw_control,
        std::panic::Location::caller(),
        HelperOrigin::new("control_column", file!(), line!()),
    );
}

/// Draws and records one control column, attributed to `caller` and `drawn_by`.
pub fn draw_control_column(
    ui: &mut egui::Ui,
    draw_control: &mut dyn FnMut(&mut egui::Ui),
    caller: &'static std::panic::Location<'static>,
    drawn_by: HelperOrigin,
) {
    let width = ui.available_width().max(0.0);
    // The control is centred in one row's height; a taller one (a text box of
    // several lines) grows the column downwards. Only the sides are clipped.
    let column_rect = egui::Rect::from_min_size(ui.cursor().min, egui::vec2(width, ROW_HEIGHT));
    let mut control = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(column_rect)
            .layout(control_layout()),
    );
    let parent_clip = ui.clip_rect();
    control.set_clip_rect(egui::Rect::from_x_y_ranges(
        column_rect.x_range().intersection(parent_clip.x_range()),
        parent_clip.y_range(),
    ));
    draw_control(&mut control);
    let height: f32 = control.min_rect().height().max(ROW_HEIGHT);
    let (allocated_rect, _) =
        ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    record_element(
        ElementRole::ControlColumn,
        None,
        allocated_rect,
        caller,
        drawn_by,
    );
}

/// Draws one read-only row: the label, then `value` in monospace text.
#[track_caller]
pub fn value_row(ui: &mut egui::Ui, label: &str, value: &str) {
    let width = label_column_width(ui);
    draw_value_row(
        ui,
        width,
        label,
        value,
        std::panic::Location::caller(),
        HelperOrigin::new("value_row", file!(), line!()),
    );
}

/// Draws one read-only row whose label column is `label_column_width` points
/// wide.
#[track_caller]
pub fn value_row_in(ui: &mut egui::Ui, label_column_width: f32, label: &str, value: &str) {
    draw_value_row(
        ui,
        label_column_width,
        label,
        value,
        std::panic::Location::caller(),
        HelperOrigin::new("value_row_in", file!(), line!()),
    );
}

/// Draws one read-only row whose call site `caller` and drawing helper
/// [`HelperOrigin`] are already captured.
pub fn draw_value_row(
    ui: &mut egui::Ui,
    label_column_width: f32,
    label: &str,
    text: &str,
    caller: &'static std::panic::Location<'static>,
    drawn_by: HelperOrigin,
) {
    draw_row_in(
        ui,
        label_column_width,
        label,
        None,
        &mut |ui| {
            ui.monospace(text);
        },
        caller,
        drawn_by,
    );
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::test_support::*;

    /// A row's label column has a fixed width, and the label is laid out from the
    /// column's left edge, so the control begins at the same x whatever the label
    /// says. A centred label would move with its own length. The control keeps the
    /// row's own gap from the column.
    #[test]
    fn a_row_left_aligns_its_label_and_keeps_the_gap() {
        let context = egui::Context::default();
        style::apply(&context);
        // The control's offset from the row's left edge, for one label.
        let measure = |label: &str| -> f32 {
            let mut offset = 0.0;
            run_pass(&context, &mut |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.allocate_ui(egui::vec2(520.0, 120.0), |ui| {
                        let row_left = ui.cursor().left();
                        row_in(ui, WIDE_ROW_LABEL_WIDTH, label, None, &mut |ui| {
                            let response = ui.add_sized(
                                egui::vec2(80.0, ROW_HEIGHT),
                                egui::Button::new("control"),
                            );
                            offset = response.rect.left() - row_left;
                        });
                    });
                });
            });
            offset
        };
        let short_label_offset = measure("a");
        let long_label_offset = measure("a label long enough to fill its column");
        assert_eq!(
            short_label_offset, long_label_offset,
            "the control sits at one x whatever the label says"
        );
        assert!(
            short_label_offset >= WIDE_ROW_LABEL_WIDTH + ROW_LABEL_GAP - 0.5,
            "the control starts past the label column and its gap, got {short_label_offset}"
        );
    }

    /// The label column is a share of the panel's width within its bounds, so
    /// every row of one panel starts its control at the same x.
    #[test]
    fn the_label_column_scales_with_the_panel_within_its_bounds() {
        let context = egui::Context::default();
        let mut widths = Vec::new();
        for panel_width in [150.0_f32, 360.0, 2000.0] {
            run_pass(&context, &mut |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.allocate_ui(egui::vec2(panel_width, 40.0), |ui| {
                        widths.push(label_column_width(ui));
                    });
                });
            });
        }
        assert_eq!(
            widths[0], LABEL_COLUMN_MIN_WIDTH,
            "a narrow panel keeps the narrowest column; the fields take the squeeze"
        );
        assert!(
            (widths[1] - 360.0 * LABEL_COLUMN_FRACTION).abs() < 20.0,
            "a common panel gives its share: {widths:?}"
        );
        assert_eq!(
            widths[2], LABEL_COLUMN_MAX_WIDTH,
            "a wide panel stops at the cap"
        );
    }

    /// The row helpers record the elements they draw, each carrying the line of
    /// the test that called the helper and the row as its parent container.
    #[test]
    fn the_row_helpers_record_their_elements_inside_the_row() {
        let mut debugger = EditorUiDebugger::default();
        debugger.set_enabled(true);
        let egui_context = egui::Context::default();
        begin_pass(&debugger);
        let row_line = line!() + 2;
        run_pass(&egui_context, &mut |ui| {
            rows::row(ui, "Strength", None, &mut |control| {
                control.label("7");
            });
        });
        end_pass(&mut debugger);

        let recorded = &debugger.elements;
        assert_eq!(recorded.len(), 2, "the label cell and the control column");
        assert_eq!(recorded[0].role, ElementRole::LabelCell);
        assert_eq!(recorded[0].label.as_deref(), Some("Strength"));
        assert_eq!(recorded[0].source.line, row_line);
        assert_eq!(
            recorded[0].drawn_by.map(|origin| origin.name),
            Some("row"),
            "the label cell names the helper that drew it"
        );
        assert_eq!(recorded[1].role, ElementRole::ControlColumn);
        assert_eq!(recorded[1].source.line, row_line);
        assert_eq!(recorded[1].drawn_by.map(|origin| origin.name), Some("row"));
        let row_parent = recorded[0].parents.first().expect("the row is the parent");
        assert_eq!(row_parent.role, ElementRole::Row);
        assert_eq!(row_parent.name, "Strength");
        assert_eq!(
            row_parent.drawn_by.map(|origin| origin.name),
            Some("row"),
            "the row names the helper that opened it"
        );
        assert_ne!(
            row_parent.rect,
            egui::Rect::NOTHING,
            "the row's rect is filled in"
        );
        assert!(row_parent.rect.contains_rect(recorded[0].rect));
        assert!(row_parent.rect.contains_rect(recorded[1].rect));
    }

    /// A control that fills its column keeps its content at the column's left
    /// edge: a stretched drag value's number starts at the field's left instead
    /// of sitting centred in it.
    #[test]
    fn a_row_control_keeps_its_content_at_the_columns_left_edge() {
        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let mut distance = 42.0f32;
        let mut field_rect = egui::Rect::NOTHING;
        let mut frame_output = egui_context.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.allocate_ui(egui::vec2(400.0, 60.0), |ui| {
                    row_in(ui, 100.0, "Distance", None, &mut |control_ui| {
                        field_rect =
                            stretched_drag_value(control_ui, egui::DragValue::new(&mut distance))
                                .rect;
                    });
                });
            });
        });
        frame_output.textures_delta.clear();
        let painted_text_rects = collect_painted_text_rects(&frame_output.shapes);
        let number_rect = painted_text_rects
            .into_iter()
            .find(|rect| {
                field_rect.x_range().contains(rect.center().x)
                    && field_rect.y_range().contains(rect.center().y)
            })
            .expect("the drag value paints its number inside its field");
        let left_gap = number_rect.left() - field_rect.left();
        let right_gap = field_rect.right() - number_rect.right();
        assert!(
            left_gap < 24.0,
            "the number starts {left_gap} points from the field's left edge, in a {field_rect:?} field"
        );
        assert!(
            right_gap > left_gap * 4.0,
            "the number sits left in the field: {left_gap} points on the left, {right_gap} on the right"
        );
    }

    /// While the debugger is off the helpers record nothing at all.
    #[test]
    fn nothing_is_recorded_while_the_debugger_is_off() {
        let mut debugger = EditorUiDebugger::default();
        let egui_context = egui::Context::default();
        begin_pass(&debugger);
        run_pass(&egui_context, &mut |ui| {
            rows::row(ui, "Strength", None, &mut |control| {
                control.label("7");
            });
            rows::value_row(ui, "Speed", "1.0");
        });
        end_pass(&mut debugger);

        assert!(debugger.elements.is_empty());
    }
}
