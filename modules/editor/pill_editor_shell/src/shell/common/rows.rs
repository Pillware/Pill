//! The editor's shared row layout: a fixed label column, then the row's
//! control.
//!
//! # Responsibilities
//!
//! - [`label_column_width`]: the label column the panels share. It is the
//!   width the panel's widest label needs, capped by a share of the panel's
//!   width, so every field's control starts at one x however long its label
//!   is.
//! - [`begin_panel_rows`] and [`end_panel_rows`]: the per-panel scope that
//!   measures a panel's labels and remembers the column for the next pass.
//! - [`compute_label_column_width`] and [`clamp_label_column_width`]: the one
//!   place the fit, the minimum and the share of the panel are decided.
//! - `editor.metrics.row_label_width`: the fixed label column of a list that
//!   does not scale with its panel, the editor UI debugger's entries.
//! - [`draw_row`] and [`draw_row_in`]: one label and the control beside it,
//!   the default way a field is drawn; [`draw_read_only_row`] is the same row
//!   for a value nobody can edit.
//! - [`draw_caption`]: a line of small muted text above the rows it explains.
//! - [`draw_label_cell`]: the label alone, for a row whose control is several
//!   nested rows the tab builds itself; [`draw_attributed_label_cell`] draws
//!   the same cell at an explicit column width.
//! - [`add_label_gap`]: the rest of the space after that label cell, which a
//!   tab drawing such a row adds itself.
//! - [`draw_value_row`]: a read-only row whose control is the value in
//!   monospace text.
//! - [`draw_control_column`]: the column a row's control is drawn in, which
//!   never lets the control widen the row past the panel's edge.
//! - [`control_layout`]: the layout a control column and its field slots draw
//!   their content with, which keeps that content at the column's left edge.
//!
//! # Design
//!
//! A row only lays out its widgets; it never paints a background, so the
//! panel's own surface shows through and rows are never striped.
//!
//! The label cell has a fixed width and starts its text at the cell's left
//! edge. That keeps a panel's labels in one column, and a label too long for
//! its column is cut off inside it with an ellipsis instead of pushing its
//! neighbours aside.
//!
//! Inside a panel scope the column fits that panel's labels: it is as wide as
//! the widest label the panel drew on its previous pass needs. It is never
//! narrower than `editor.metrics.label_column_min_width` and never wider than
//! `editor.metrics.label_column_max_fraction` of the panel, so the controls
//! keep the rest. The measurement is kept per panel across passes and changes
//! only when the widest label does, so scrolling a panel never makes its
//! column jump. A panel narrower than both bounds keeps the minimum and cuts
//! its label. Rows drawn outside a scope fall back to
//! `editor.metrics.label_column_fraction` of the width the row has left,
//! between the same minimum and `editor.metrics.label_column_max_width`.
//!
//! A row leaves at least `editor.metrics.row_label_gap` points between the label and its
//! control, whatever item spacing the panel uses. Rows place standard widgets
//! at their usual heights.
//!
//! A control's content starts at the left edge of the column whatever widget
//! draws it: a control that fills the column, such as a stretched drag value,
//! keeps its text and number at the left instead of centring them.
//!
//! Every panel that names a value - the Inspector's component fields and asset
//! settings, Preferences, Project Settings and Statistics - takes the
//! proportional column through [`draw_row`] and [`draw_value_row`], so a label
//! and its control sit at the same places in each of them. Only the editor UI
//! debugger's entry list keeps the fixed `editor.metrics.row_label_width`.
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

/// How much the widest label a panel draws may differ from the previous pass's
/// widest before the column is fitted again, in points: sub-pixel rounding of
/// the same text is not a change.
const WIDEST_LABEL_TOLERANCE: f32 = 0.01;

/// The egui-memory id the drawing panel's [`PanelRowScope`] is kept under.
const PANEL_ROW_SCOPE_ID: &str = "pill_editor_shell.rows.panel_scope";

/// One panel's row scope while its pass draws: the column its rows draw their
/// labels in, the widest label it drew so far on this pass, and the widest
/// label it drew on its previous pass. [`begin_panel_rows`] puts it in egui's
/// memory and [`end_panel_rows`] takes it out again.
#[derive(Clone, Copy, Debug)]
struct PanelRowScope {
    /// The id the panel's widest label is kept under from one pass to the
    /// next.
    widest_label_text_width_id: egui::Id,
    /// The label column every row of the panel draws with.
    label_column_width: f32,
    /// The width of the widest label text the panel drew so far on this pass,
    /// in points.
    widest_label_text_width: f32,
    /// The width of the widest label text the panel drew on its previous
    /// pass, in points.
    previous_widest_label_text_width: f32,
}

/// Holds `requested_label_column_width` inside the column's bounds for a panel
/// `panel_width` points wide: at least `editor.metrics.label_column_min_width`, at
/// most `editor.metrics.label_column_max_fraction` of the panel so the controls keep the
/// rest, and at most the panel less `editor.metrics.control_min_width`. A panel too
/// narrow for both keeps the minimum.
pub fn clamp_label_column_width(requested_label_column_width: f32, panel_width: f32) -> f32 {
    let row_metrics = style::editor_metrics();
    let cap = (panel_width * row_metrics.label_column_max_fraction)
        .min(panel_width - row_metrics.control_min_width)
        .max(row_metrics.label_column_min_width);
    requested_label_column_width.clamp(row_metrics.label_column_min_width, cap)
}

/// The width a label column needs to fit a label `label_text_width` points
/// wide in a panel `panel_width` points wide: the label with its cell's left
/// padding and the gap before its control, held inside
/// [`clamp_label_column_width`]'s bounds. A panel too narrow for both keeps the
/// minimum and cuts the label with an ellipsis.
pub fn compute_label_column_width(label_text_width: f32, panel_width: f32) -> f32 {
    let row_metrics = style::editor_metrics();
    clamp_label_column_width(
        label_text_width + row_metrics.row_label_padding_left + row_metrics.row_label_gap,
        panel_width,
    )
}

/// Begins the row scope of the panel `panel_key` names: until
/// [`end_panel_rows`] every [`label_column_width`] call answers the column
/// fitted to that panel's labels, whatever `ui` its rows draw in.
///
/// The column is sized from the widest label the panel drew on its previous
/// pass, kept in egui's memory under `panel_key`, and is capped by the width
/// the panel has now. A panel that has not drawn a label yet starts at the
/// minimum and fits its labels on the next pass.
pub fn begin_panel_rows(ui: &egui::Ui, panel_key: &str) {
    let widest_label_text_width_id =
        egui::Id::new(("pill_editor_shell.rows.widest_label", panel_key));
    let previous_widest_label_text_width = ui
        .data(|memory_data| memory_data.get_temp::<f32>(widest_label_text_width_id))
        .unwrap_or(0.0);
    let panel_width = ui.available_width();
    let label_column_width =
        compute_label_column_width(previous_widest_label_text_width, panel_width);
    let scope = PanelRowScope {
        widest_label_text_width_id,
        label_column_width,
        widest_label_text_width: 0.0,
        previous_widest_label_text_width,
    };
    ui.data_mut(|memory_data| {
        memory_data.insert_temp(egui::Id::new(PANEL_ROW_SCOPE_ID), scope);
    });
}

/// Ends the panel's row scope: a widest label that changed since the previous
/// pass is kept for the next one, and the panel asks for a repaint so the next
/// pass draws the new column without waiting for the user to do anything.
///
/// A pass that drew no label at all - a panel with nothing to show - keeps the
/// column it last had instead of re-fitting, so the panel does not shrink and
/// grow again when its rows come back.
pub fn end_panel_rows(ui: &egui::Ui) {
    let scope_id = egui::Id::new(PANEL_ROW_SCOPE_ID);
    let Some(scope) = ui.data(|memory_data| memory_data.get_temp::<PanelRowScope>(scope_id)) else {
        return;
    };
    ui.data_mut(|memory_data| memory_data.remove::<PanelRowScope>(scope_id));
    if scope.widest_label_text_width <= 0.0
        || (scope.widest_label_text_width - scope.previous_widest_label_text_width).abs()
            <= WIDEST_LABEL_TOLERANCE
    {
        return;
    }
    ui.data_mut(|memory_data| {
        memory_data.insert_temp(
            scope.widest_label_text_width_id,
            scope.widest_label_text_width,
        );
    });
    ui.ctx().request_repaint();
}

/// The label column of a panel `ui` lays out: the fitted column of the panel
/// scope it is drawing in ([`begin_panel_rows`]), or, outside a scope,
/// `editor.metrics.label_column_fraction` of the width it has left, between
/// `editor.metrics.label_column_min_width` and
/// `editor.metrics.label_column_max_width`. Rows read it before they place
/// anything, so every row of one panel gets the same column. A panel narrower
/// than the minimum keeps the minimum column and the fields get what is left.
pub fn label_column_width(ui: &egui::Ui) -> f32 {
    let row_metrics = style::editor_metrics();
    if let Some(scope) = ui.data(|memory_data| {
        memory_data.get_temp::<PanelRowScope>(egui::Id::new(PANEL_ROW_SCOPE_ID))
    }) {
        return scope.label_column_width;
    }
    (ui.available_width() * row_metrics.label_column_fraction).clamp(
        row_metrics.label_column_min_width,
        row_metrics.label_column_max_width,
    )
}

/// Reports `label` to the active panel scope so the panel's column fits it.
/// It measures the text the label is painted as (`label` after the label cell
/// formats it, [`labels::format_display_label`]). Outside a scope it does
/// nothing.
///
/// The row helpers call this for every label they draw. An empty label
/// returns before touching egui's memory, and a label no wider than the widest
/// one already seen costs one read of it.
pub fn report_label_width(ui: &egui::Ui, label: &str) {
    if label.is_empty() {
        return;
    }
    let scope_id = egui::Id::new(PANEL_ROW_SCOPE_ID);
    let Some(scope) = ui.data(|memory_data| memory_data.get_temp::<PanelRowScope>(scope_id)) else {
        return;
    };
    // The label is measured in the font the label cell draws it in, so the
    // fitted column matches the label as the cell paints it.
    let label_text_style = style::resolve_named_text_style(ui.style(), style::LABEL_TEXT_STYLE);
    let font = ui
        .style()
        .text_styles
        .get(&label_text_style)
        .cloned()
        .unwrap_or_else(|| {
            egui::FontId::proportional(style::editor_metrics().label_fallback_text_size)
        });
    let text_width = ui
        .painter()
        .layout_no_wrap(
            labels::format_display_label(label),
            font,
            style::text_muted(),
        )
        .size()
        .x;
    if text_width <= scope.widest_label_text_width {
        return;
    }
    let updated_scope = PanelRowScope {
        widest_label_text_width: text_width,
        ..scope
    };
    ui.data_mut(|memory_data| {
        memory_data.insert_temp(scope_id, updated_scope);
    });
}

/// Draws one row's label in the panel's label column
/// ([`label_column_width`]), left-aligned and cut off at its edge. `tooltip`
/// is shown while the pointer rests on it.
#[track_caller]
pub fn draw_label_cell(ui: &mut egui::Ui, label: &str, tooltip: Option<&str>) -> egui::Response {
    let width = label_column_width(ui);
    draw_attributed_label_cell(
        ui,
        width,
        label,
        tooltip,
        std::panic::Location::caller(),
        HelperOrigin::new("label_cell", file!(), line!()),
    )
}

/// Draws and records one label cell, attributed to `caller` and `drawn_by`.
///
/// The cell paints `label` as capitalized words
/// ([`labels::format_display_label`]) and records it as given, so the UI
/// debugger and the suites name the row the way its caller does.
///
/// The row helpers pass the caller they captured before entering their layout
/// closure: a closure does not inherit `#[track_caller]`, so a helper called
/// inside one would otherwise name the closure's line in this file.
pub fn draw_attributed_label_cell(
    ui: &mut egui::Ui,
    label_column_width: f32,
    label: &str,
    tooltip: Option<&str>,
    caller: &'static std::panic::Location<'static>,
    drawn_by: HelperOrigin,
) -> egui::Response {
    let row_metrics = style::editor_metrics();
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(label_column_width, row_metrics.row_height),
        egui::Sense::hover(),
    );
    report_label_width(ui, label);
    record_element(ElementRole::LabelCell, Some(label), rect, caller, drawn_by);
    let text_rect =
        rect.with_min_x((rect.min.x + row_metrics.row_label_padding_left).min(rect.max.x));
    let mut label_response = ui
        .new_child(
            egui::UiBuilder::new()
                .max_rect(text_rect)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        )
        .add(
            egui::Label::new(
                egui::RichText::new(labels::format_display_label(label))
                    .text_style(style::resolve_named_text_style(
                        ui.style(),
                        style::LABEL_TEXT_STYLE,
                    ))
                    .color(style::text_muted()),
            )
            .truncate(),
        );
    if let Some(tooltip) = tooltip {
        label_response = tooltip::on_hover_text(label_response, tooltip);
    }
    label_response
}

/// Adds the rest of the gap after a label cell, so the label and its control
/// stand at least `editor.metrics.row_label_gap` points apart. egui already adds its item
/// spacing between the two widgets, so this adds only the part still missing.
pub fn add_label_gap(ui: &mut egui::Ui) {
    let row_metrics = style::editor_metrics();
    let spacing = ui.spacing().item_spacing.x;
    ui.add_space((row_metrics.row_label_gap - spacing).max(0.0));
}

/// Draws one label-and-control row in the panel's label column
/// ([`label_column_width`]): `label` on the left, then whatever `draw_control`
/// draws in the control column, which runs to the panel's right edge.
#[track_caller]
pub fn draw_row(
    ui: &mut egui::Ui,
    label: &str,
    tooltip: Option<&str>,
    draw_control: &mut dyn FnMut(&mut egui::Ui),
) {
    let width = label_column_width(ui);
    draw_attributed_row_in(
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
pub fn draw_row_in(
    ui: &mut egui::Ui,
    label_column_width: f32,
    label: &str,
    tooltip: Option<&str>,
    draw_control: &mut dyn FnMut(&mut egui::Ui),
) {
    draw_attributed_row_in(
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
pub fn draw_attributed_row_in(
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
        draw_attributed_label_cell(ui, label_column_width, label, tooltip, caller, drawn_by);
        add_label_gap(ui);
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
/// cut at the column's edge, but it never widens the row. If a row grew, it
/// would widen the whole panel, every row after it would be laid out to the
/// wider width, and the panel's own edge would cut them all. The column is as
/// tall as its control, and at least `editor.metrics.row_height`.
///
/// Draws and records one control column, attributed to `caller` and `drawn_by`.
pub fn draw_control_column(
    ui: &mut egui::Ui,
    draw_control: &mut dyn FnMut(&mut egui::Ui),
    caller: &'static std::panic::Location<'static>,
    drawn_by: HelperOrigin,
) {
    let row_metrics = style::editor_metrics();
    let control_column_width = ui.available_width().max(0.0);
    // The control is centred in one row's height; a taller one (a text box of
    // several lines) grows the column downwards. Only the sides are clipped.
    let column_rect = egui::Rect::from_min_size(
        ui.cursor().min,
        egui::vec2(control_column_width, row_metrics.row_height),
    );
    let mut control_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(column_rect)
            .layout(control_layout()),
    );
    let parent_clip = ui.clip_rect();
    control_ui.set_clip_rect(egui::Rect::from_x_y_ranges(
        column_rect.x_range().intersection(parent_clip.x_range()),
        parent_clip.y_range(),
    ));
    draw_control(&mut control_ui);
    let height: f32 = control_ui.min_rect().height().max(row_metrics.row_height);
    let (allocated_rect, _) = ui.allocate_exact_size(
        egui::vec2(control_column_width, height),
        egui::Sense::hover(),
    );
    record_element(
        ElementRole::ControlColumn,
        None,
        allocated_rect,
        caller,
        drawn_by,
    );
}

/// Draws one read-only row: the label, then `value_text` in monospace text.
#[track_caller]
pub fn draw_value_row(ui: &mut egui::Ui, label: &str, value_text: &str) {
    let width = label_column_width(ui);
    draw_attributed_value_row(
        ui,
        width,
        label,
        value_text,
        std::panic::Location::caller(),
        HelperOrigin::new("value_row", file!(), line!()),
    );
}

/// Draws one read-only row whose call site `caller` and drawing helper
/// [`HelperOrigin`] are already captured.
pub fn draw_attributed_value_row(
    ui: &mut egui::Ui,
    label_column_width: f32,
    label: &str,
    value_text: &str,
    caller: &'static std::panic::Location<'static>,
    drawn_by: HelperOrigin,
) {
    draw_attributed_row_in(
        ui,
        label_column_width,
        label,
        None,
        &mut |ui| {
            ui.monospace(value_text);
        },
        caller,
        drawn_by,
    );
}

/// Draws one row that only reports a value: the label, then `value_text` in
/// the read-only field ([`value_field::draw_read_only_field`]).
#[track_caller]
pub fn draw_read_only_row(ui: &mut egui::Ui, label: &str, value_text: &str) {
    draw_attributed_row_in(
        ui,
        label_column_width(ui),
        label,
        Some(label),
        &mut |ui| {
            value_field::draw_read_only_field(ui, value_text);
        },
        std::panic::Location::caller(),
        HelperOrigin::new("draw_read_only_row", file!(), line!()),
    );
}

/// Draws a line of small muted text that explains the rows after it. It starts
/// where the rows' labels do and wraps at the panel's edge.
pub fn draw_caption(ui: &mut egui::Ui, caption: &str) {
    let label_padding = style::editor_metrics().row_label_padding_left;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space(label_padding);
        ui.add(
            egui::Label::new(
                egui::RichText::new(caption)
                    .small()
                    .color(style::text_muted()),
            )
            .wrap(),
        );
    });
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::test_support::*;

    /// The width the editor theme lays `label` out at, in points, as the label
    /// cell paints it.
    fn measure_label_text_width(egui_context: &egui::Context, label: &str) -> f32 {
        let mut text_width = 0.0;
        run_pass(egui_context, &mut |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let label_text_style =
                    style::resolve_named_text_style(ui.style(), style::LABEL_TEXT_STYLE);
                let font = ui.style().text_styles[&label_text_style].clone();
                text_width = ui
                    .painter()
                    .layout_no_wrap(
                        labels::format_display_label(label),
                        font,
                        style::text_muted(),
                    )
                    .size()
                    .x;
            });
        });
        text_width
    }

    /// The column a panel's widest `label` needs to fit: its text with the
    /// cell's left padding and the gap before the control.
    fn measure_fitted_width(egui_context: &egui::Context, label: &str) -> f32 {
        let row_metrics = style::editor_metrics();
        measure_label_text_width(egui_context, label)
            + row_metrics.row_label_padding_left
            + row_metrics.row_label_gap
    }

    /// Runs one pass of a panel `panel_key` `panel_width` points wide that
    /// draws a row per label, and answers the column its rows drew in.
    fn draw_panel_pass(
        egui_context: &egui::Context,
        panel_key: &str,
        panel_width: f32,
        labels: &[&str],
    ) -> f32 {
        let mut drawn_column_width = 0.0;
        run_pass(egui_context, &mut |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.allocate_ui(egui::vec2(panel_width, 160.0), |ui| {
                    begin_panel_rows(ui, panel_key);
                    drawn_column_width = label_column_width(ui);
                    for label in labels {
                        draw_row(ui, label, None, &mut |control| {
                            control.label("7");
                        });
                    }
                    end_panel_rows(ui);
                });
            });
        });
        drawn_column_width
    }

    /// A row's label column has a fixed width, and the label is laid out from the
    /// column's left edge, so the control begins at the same x whatever the label
    /// says. A centred label would move with its own length. The control keeps the
    /// row's own gap from the column.
    #[test]
    fn a_row_left_aligns_its_label_and_keeps_the_gap() {
        let row_metrics = style::editor_metrics();
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        // The control's offset from the row's left edge, for one label.
        let measure = |label: &str| -> f32 {
            let mut offset = 0.0;
            run_pass(&egui_context, &mut |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.allocate_ui(egui::vec2(520.0, 120.0), |ui| {
                        let row_left = ui.cursor().left();
                        draw_row_in(ui, row_metrics.row_label_width, label, None, &mut |ui| {
                            let response = ui.add_sized(
                                egui::vec2(80.0, row_metrics.row_height),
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
            short_label_offset >= row_metrics.row_label_width + row_metrics.row_label_gap - 0.5,
            "the control starts past the label column and its gap, got {short_label_offset}"
        );
    }

    /// The label column is a share of the panel's width within its bounds, so
    /// every row of one panel starts its control at the same x.
    #[test]
    fn the_label_column_scales_with_the_panel_within_its_bounds() {
        let row_metrics = style::editor_metrics();
        let egui_context = egui::Context::default();
        let mut widths = Vec::new();
        for panel_width in [150.0_f32, 360.0, 2000.0] {
            run_pass(&egui_context, &mut |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.allocate_ui(egui::vec2(panel_width, 40.0), |ui| {
                        widths.push(label_column_width(ui));
                    });
                });
            });
        }
        assert_eq!(
            widths[0], row_metrics.label_column_min_width,
            "a narrow panel keeps the narrowest column; the fields take the squeeze"
        );
        assert!(
            (widths[1] - 360.0 * row_metrics.label_column_fraction).abs() < 20.0,
            "a common panel gives its share: {widths:?}"
        );
        assert_eq!(
            widths[2], row_metrics.label_column_max_width,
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
            rows::draw_row(ui, "Strength", None, &mut |control| {
                control.label("7");
            });
        });
        end_pass(&mut debugger);

        let recorded_elements = &debugger.elements;
        assert_eq!(
            recorded_elements.len(),
            2,
            "the label cell and the control column"
        );
        assert_eq!(recorded_elements[0].role, ElementRole::LabelCell);
        assert_eq!(recorded_elements[0].label.as_deref(), Some("Strength"));
        assert_eq!(recorded_elements[0].source.line, row_line);
        assert_eq!(
            recorded_elements[0].drawn_by.map(|origin| origin.name),
            Some("row"),
            "the label cell names the helper that drew it"
        );
        assert_eq!(recorded_elements[1].role, ElementRole::ControlColumn);
        assert_eq!(recorded_elements[1].source.line, row_line);
        assert_eq!(
            recorded_elements[1].drawn_by.map(|origin| origin.name),
            Some("row")
        );
        let row_parent = recorded_elements[0]
            .parents
            .first()
            .expect("the row is the parent");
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
        assert!(row_parent.rect.contains_rect(recorded_elements[0].rect));
        assert!(row_parent.rect.contains_rect(recorded_elements[1].rect));
    }

    /// A label cell paints its label as capitalized words and records the name
    /// it was given, so the UI debugger and the suites keep finding the row by
    /// that name.
    #[test]
    fn a_label_cell_paints_capitalized_words_and_records_the_given_name() {
        let mut debugger = EditorUiDebugger::default();
        debugger.set_enabled(true);
        let egui_context = egui::Context::default();
        begin_pass(&debugger);
        let mut frame_output =
            egui_context.run_ui(egui::RawInput::default(), &mut |ui: &mut egui::Ui| {
                rows::draw_row(ui, "present_mode", None, &mut |control| {
                    control.label("7");
                });
            });
        frame_output.textures_delta.clear();
        end_pass(&mut debugger);

        let painted_texts = collect_painted_texts(&frame_output.shapes);
        assert!(
            painted_texts.iter().any(|(text, _)| text == "Present Mode"),
            "the cell paints the formatted label: {painted_texts:?}"
        );
        assert!(
            !painted_texts.iter().any(|(text, _)| text == "present_mode"),
            "the raw name is not painted"
        );
        assert_eq!(debugger.elements[0].role, ElementRole::LabelCell);
        assert_eq!(debugger.elements[0].label.as_deref(), Some("present_mode"));
    }

    /// A control that fills its column keeps its content at the column's left
    /// edge: a stretched drag value's number starts at the field's left instead
    /// of sitting centred in it.
    #[test]
    fn a_row_control_keeps_its_content_at_the_columns_left_edge() {
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut distance = 42.0f32;
        let mut field_rect = egui::Rect::NOTHING;
        let mut frame_output = egui_context.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.allocate_ui(egui::vec2(400.0, 60.0), |ui| {
                    draw_row_in(ui, 100.0, "Distance", None, &mut |control_ui| {
                        field_rect = add_stretched_drag_value(
                            control_ui,
                            egui::DragValue::new(&mut distance),
                        )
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
            rows::draw_row(ui, "Strength", None, &mut |control| {
                control.label("7");
            });
            rows::draw_value_row(ui, "Speed", "1.0");
        });
        end_pass(&mut debugger);

        assert!(debugger.elements.is_empty());
    }

    /// A panel's label column fits the widest label the panel drew on its
    /// previous pass: the first pass starts at the minimum, the next one fits.
    #[test]
    fn a_panels_column_fits_the_widest_label_it_drew() {
        let row_metrics = style::editor_metrics();
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let short_label = "a";
        let wide_label = "the widest label in the panel";
        assert_eq!(
            draw_panel_pass(&egui_context, "fit_test", 520.0, &[short_label, wide_label]),
            row_metrics.label_column_min_width,
            "the first pass has no label to fit yet"
        );
        let drawn_column_width =
            draw_panel_pass(&egui_context, "fit_test", 520.0, &[short_label, wide_label]);
        let fitted_width = measure_fitted_width(&egui_context, wide_label);
        assert!(
            (drawn_column_width - fitted_width).abs() < 0.5,
            "the column is {drawn_column_width}, the widest label needs {fitted_width}"
        );
        assert!(
            drawn_column_width
                >= measure_label_text_width(&egui_context, wide_label)
                    + row_metrics.row_label_padding_left,
            "the widest label does not fit its own column"
        );
    }

    /// A label wider than the panel's share stops at 60% of the panel, so the
    /// controls keep the rest.
    #[test]
    fn a_long_label_stops_at_sixty_percent_of_the_panel() {
        let row_metrics = style::editor_metrics();
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let panel_width = 300.0;
        let long_label = "a label that needs far more room than the panel's share of its own width";
        draw_panel_pass(&egui_context, "cap_test", panel_width, &[long_label]);
        let drawn_column_width =
            draw_panel_pass(&egui_context, "cap_test", panel_width, &[long_label]);
        let share_width = row_metrics.label_column_max_fraction * panel_width;
        assert!(
            (drawn_column_width - share_width).abs() < 0.5,
            "the column is {drawn_column_width}, the panel's share is {share_width}"
        );
        assert!(
            measure_fitted_width(&egui_context, long_label) > share_width,
            "the label is not long enough for this test"
        );
    }

    /// A panel narrower than the minimum label plus a control keeps the
    /// minimum column, and the label is cut inside it.
    #[test]
    fn a_panel_too_narrow_for_the_share_keeps_the_minimum_column() {
        let row_metrics = style::editor_metrics();
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let panel_width = 120.0;
        let long_label = "a label wider than every column this panel could give it";
        assert!(
            row_metrics.label_column_max_fraction * panel_width
                < row_metrics.label_column_min_width,
            "the panel is not narrow enough for this test"
        );
        draw_panel_pass(&egui_context, "narrow_test", panel_width, &[long_label]);
        assert_eq!(
            draw_panel_pass(&egui_context, "narrow_test", panel_width, &[long_label]),
            row_metrics.label_column_min_width,
            "the minimum wins in a panel narrower than it"
        );
    }

    /// Every row of a panel draws its label in the panel's one column, at any
    /// depth inside it, and another panel keeps its own.
    #[test]
    fn one_column_serves_every_row_of_a_panel() {
        let row_metrics = style::editor_metrics();
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let wide_label = "the widest label in the panel";
        let fitted_width = measure_fitted_width(&egui_context, wide_label);
        draw_panel_pass(&egui_context, "column_panel", 520.0, &[wide_label]);
        let mut columns = Vec::new();
        run_pass(&egui_context, &mut |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.allocate_ui(egui::vec2(520.0, 240.0), |ui| {
                    begin_panel_rows(ui, "column_panel");
                    columns.push(label_column_width(ui));
                    draw_row(ui, wide_label, None, &mut |control| {
                        control.label("7");
                    });
                    ui.indent("section", |ui| {
                        columns.push(label_column_width(ui));
                        draw_value_row(ui, "inside a section", "1.0");
                    });
                    ui.allocate_ui(egui::vec2(240.0, 40.0), |ui| {
                        columns.push(label_column_width(ui));
                        draw_row(ui, "a narrower child", None, &mut |control| {
                            control.label("7");
                        });
                    });
                    end_panel_rows(ui);
                    begin_panel_rows(ui, "other_panel");
                    columns.push(label_column_width(ui));
                    draw_row(ui, "short", None, &mut |control| {
                        control.label("7");
                    });
                    end_panel_rows(ui);
                });
            });
        });
        assert!(
            (columns[0] - fitted_width).abs() < 0.5,
            "the panel's column is {}, the widest label needs {fitted_width}",
            columns[0]
        );
        for row_column in &columns[1..3] {
            assert!(
                (row_column - columns[0]).abs() < 0.01,
                "a row of the panel drew in another column: {columns:?}"
            );
        }
        assert_eq!(
            columns[3], row_metrics.label_column_min_width,
            "another panel keeps its own column"
        );
    }

    /// The column changes only when the widest label changes: the same labels
    /// keep it, a pass that draws nothing keeps it for the next pass, and only
    /// a narrower widest label shrinks it - one pass later.
    #[test]
    fn the_column_changes_only_when_the_widest_label_changes() {
        let row_metrics = style::editor_metrics();
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let short_label = "short";
        let wide_label = "the widest label in the panel";
        let fitted_width = measure_fitted_width(&egui_context, wide_label);
        let column_of =
            |labels: &[&str]| draw_panel_pass(&egui_context, "change_test", 520.0, labels);

        assert_eq!(
            column_of(&[short_label, wide_label]),
            row_metrics.label_column_min_width
        );
        assert!((column_of(&[short_label, wide_label]) - fitted_width).abs() < 0.5);
        assert!(
            (column_of(&[short_label, wide_label]) - fitted_width).abs() < 0.5,
            "the same labels keep the column"
        );
        assert!(
            (column_of(&[]) - fitted_width).abs() < 0.5,
            "a pass with no rows keeps the column"
        );
        assert!(
            (column_of(&[wide_label]) - fitted_width).abs() < 0.5,
            "the column survives the pass that drew nothing"
        );
        assert!(
            (column_of(&[short_label]) - fitted_width).abs() < 0.5,
            "a narrower label takes effect on the pass after it was drawn"
        );
        assert_eq!(
            column_of(&[short_label]),
            row_metrics.label_column_min_width,
            "the column shrank to the minimum for the short label"
        );
    }

    /// A value field drawn in a row is the field's height, and the row it
    /// sits in is the row's height.
    #[test]
    fn a_field_in_a_row_keeps_the_field_and_row_heights() {
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let field_id = egui::Id::new("tests.row_field");
        let mut row_rect = egui::Rect::NOTHING;
        let mut field_text = String::from("7");
        run_pass(&egui_context, &mut |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                row_rect = ui
                    .scope(|ui| {
                        draw_row(ui, "value", None, &mut |control| {
                            pill_editor_core::value_field::draw_text_field(
                                control,
                                field_id,
                                &mut field_text,
                                None,
                            );
                        });
                    })
                    .response
                    .rect;
            });
        });
        let field_rect = egui_context
            .read_response(field_id)
            .expect("the field drew")
            .rect;
        assert_eq!(field_rect.height(), style::editor_tokens().field.height);
        assert_eq!(row_rect.height(), style::editor_metrics().row_height);
    }

    /// A row's label paints in the `label` style, at the design board's 12
    /// points, and the fitted column is as wide as that label needs.
    #[test]
    fn a_row_label_draws_at_the_label_size_and_fits_its_column() {
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let label = "a fairly long field label";
        draw_panel_pass(&egui_context, "label_size_test", 400.0, &[label]);
        let mut drawn_column_width = 0.0;
        let mut frame_output = egui_context.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.allocate_ui(egui::vec2(400.0, 160.0), |ui| {
                    begin_panel_rows(ui, "label_size_test");
                    drawn_column_width = label_column_width(ui);
                    draw_row(ui, label, None, &mut |control| {
                        control.label("7");
                    });
                });
            });
        });
        frame_output.textures_delta.clear();
        let mut label_font_size = None;
        visit_painted_shapes(&frame_output.shapes, |shape| {
            let egui::Shape::Text(text) = shape else {
                return;
            };
            if text.galley.text() == labels::format_display_label(label) {
                label_font_size = text
                    .galley
                    .job
                    .sections
                    .first()
                    .map(|section| section.format.font_id.size);
            }
        });
        assert_eq!(label_font_size, Some(12.0), "the label's font size");
        assert_eq!(
            drawn_column_width,
            measure_fitted_width(&egui_context, label),
            "the column fits the label measured in the label style"
        );
    }
}
