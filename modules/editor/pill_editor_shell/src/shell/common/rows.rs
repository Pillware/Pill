//! The editor's shared row layout: a fixed label column, then the row's
//! control.
//!
//! # Responsibilities
//!
//! - [`label_column_width`]: the panels' label column, the width the panel's
//!   widest label needs, capped by a share of the panel's width, so every
//!   field's control starts at one x however long its label is.
//! - [`begin_panel_rows`] and [`end_panel_rows`]: the per-panel scope that
//!   measures a panel's labels and remembers the column for the next pass.
//! - [`draw_label_column_divider`]: the draggable divider between the label
//!   column and the controls, which sets a panel's remembered width.
//! - [`compute_label_column_width`] and [`clamp_label_column_width`]: the one
//!   place the fit, the minimum and the share of the panel are decided.
//! - [`ROW_LABEL_WIDTH`]: the fixed label column of a list that does not
//!   scale with its panel, the editor UI debugger's entries.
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
//! its column is cut off inside it with an ellipsis instead of pushing its
//! neighbours aside.
//!
//! Inside a panel scope the column fits that panel's labels: it is as wide as
//! the widest label the panel drew on its previous pass needs, no narrower
//! than [`LABEL_COLUMN_MIN_WIDTH`] and no wider than
//! [`LABEL_COLUMN_MAX_FRACTION`] of the panel, so the controls keep the rest.
//! The measurement is kept per panel across passes and changes only when the
//! widest label does, so scrolling a panel never makes its column jump. A
//! panel narrower than both bounds keeps the minimum and cuts its label, which
//! keeps its full text in the tooltip. Rows drawn outside a scope fall back to
//! [`LABEL_COLUMN_FRACTION`] of the width the row has left, between the same
//! minimum and [`LABEL_COLUMN_MAX_WIDTH`].
//!
//! A row leaves at least [`ROW_LABEL_GAP`] points between the label and its
//! control, whatever item spacing the panel uses. Rows place standard widgets
//! at their usual heights.
//!
//! A panel that drew rows shows a divider between its label column and its
//! controls ([`draw_label_column_divider`]). Dragging it remembers the width
//! in the session for that panel, held inside the same bounds as the fit;
//! double-clicking it drops the remembered width so the panel fits its labels
//! again. A panel that drew no row shows no divider.
//!
//! A control's content starts at the left edge of the column whatever widget
//! draws it: a control that fills the column, such as a stretched drag value,
//! keeps its text and number at the left instead of centring them.
//!
//! Every panel that names a value - the Inspector's component fields and asset
//! settings, Preferences, Project Settings, Systems and Statistics - takes the
//! proportional column through [`row`] and [`value_row`], so a label and its
//! control sit at the same places in each of them. Only the editor UI
//! debugger's entry list keeps the fixed [`ROW_LABEL_WIDTH`].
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

/// The fixed label column of a list that does not scale with its panel: the
/// editor UI debugger's entries, where the label is a widget's role.
pub const ROW_LABEL_WIDTH: f32 = 80.0;

/// The narrowest the Inspector's label column gets, in points. A narrowing
/// panel takes its room from the fields, never from the labels below this.
pub const LABEL_COLUMN_MIN_WIDTH: f32 = 100.0;

/// The narrowest a field's control gets, in points, once the panel has no
/// room left beyond the label column. The control is squashed down to this and
/// its content cropped inside it.
pub const CONTROL_MIN_WIDTH: f32 = 16.0;

/// The share of a panel's width the Inspector's label column takes when no
/// panel scope measures its labels. The rest is the control column, where
/// every field's control starts at one x.
pub const LABEL_COLUMN_FRACTION: f32 = 0.3;

/// The widest the label column grows without a panel scope, in points, so a
/// very wide panel gives the extra room to the controls rather than to the
/// labels.
pub const LABEL_COLUMN_MAX_WIDTH: f32 = 200.0;

/// The share of its panel a fitted label column may take, beside its panel
/// scope: the controls always keep the rest.
pub const LABEL_COLUMN_MAX_FRACTION: f32 = 0.6;

/// The height in points of every row: its label cell and the slot its control
/// is centred in. It is a few points taller than a standard control, so every
/// field has the same room above and below it and none is cut at its edge.
pub const ROW_HEIGHT: f32 = 26.0;

/// Whether the panels draw the draggable label-column divider. While it is
/// off, every panel fits its label column to its labels and a width dragged
/// earlier is ignored, because without the divider there is no double click
/// to drop it. [`draw_label_column_divider`] itself still works when called.
pub const LABEL_DIVIDER_ENABLED: bool = false;

/// How wide the divider's grab strip is, in points, centred on the label
/// column's right edge.
pub const LABEL_DIVIDER_HIT_WIDTH: f32 = 8.0;

/// How wide the divider's painted line is, in points.
pub const LABEL_DIVIDER_LINE_WIDTH: f32 = 1.0;

/// The least space in points a row keeps between its label and its control:
/// a little more than the panel's own item spacing, so the label reads as
/// naming the control beside it without drifting away from it.
pub const ROW_LABEL_GAP: f32 = 8.0;

/// Space before a row's label text, inside its label cell, in points.
pub const ROW_LABEL_PADDING_LEFT: f32 = 6.0;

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
    widest_id: egui::Id,
    /// The label column every row of the panel draws with.
    column_width: f32,
    /// The widest label text the panel drew so far on this pass.
    widest_label: f32,
    /// The widest label text the panel drew on its previous pass.
    previous_widest: f32,
    /// Whether the panel drew any label cell on this pass.
    drew_rows: bool,
}

/// Holds a label column width `requested` inside the column's bounds for a
/// panel `panel_width` points wide: at least [`LABEL_COLUMN_MIN_WIDTH`], at
/// most [`LABEL_COLUMN_MAX_FRACTION`] of the panel so the controls keep the
/// other 40%, and at most the panel less [`CONTROL_MIN_WIDTH`]. A panel too
/// narrow for both keeps the minimum.
pub fn clamp_label_column_width(requested: f32, panel_width: f32) -> f32 {
    let cap = (panel_width * LABEL_COLUMN_MAX_FRACTION)
        .min(panel_width - CONTROL_MIN_WIDTH)
        .max(LABEL_COLUMN_MIN_WIDTH);
    requested.clamp(LABEL_COLUMN_MIN_WIDTH, cap)
}

/// The width a label column needs to fit a label `label_text_width` points
/// wide in a panel `panel_width` points wide: the label with its cell's left
/// padding and the gap before its control, held inside
/// [`clamp_label_column_width`]'s bounds. A panel too narrow for both keeps the
/// minimum and cuts the label with an ellipsis.
pub fn compute_label_column_width(label_text_width: f32, panel_width: f32) -> f32 {
    clamp_label_column_width(
        label_text_width + ROW_LABEL_PADDING_LEFT + ROW_LABEL_GAP,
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
/// minimum and settles on its next pass. A `dragged_width` from the panel's
/// divider replaces the fit, held inside [`clamp_label_column_width`]'s bounds
/// for the panel's width now.
pub fn begin_panel_rows(ui: &egui::Ui, panel_key: &str, dragged_width: Option<f32>) {
    let widest_id = egui::Id::new(("pill_editor_shell.rows.widest_label", panel_key));
    let previous_widest = ui
        .data(|memory_data| memory_data.get_temp::<f32>(widest_id))
        .unwrap_or(0.0);
    let panel_width = ui.available_width();
    let column_width = match dragged_width {
        Some(width) => clamp_label_column_width(width, panel_width),
        None => compute_label_column_width(previous_widest, panel_width),
    };
    let scope = PanelRowScope {
        widest_id,
        column_width,
        widest_label: 0.0,
        previous_widest,
        drew_rows: false,
    };
    ui.data_mut(|memory_data| {
        memory_data.insert_temp(egui::Id::new(PANEL_ROW_SCOPE_ID), scope);
    });
}

/// Ends the panel's row scope: a widest label that changed since the previous
/// pass is kept for the next one, and the panel asks for the repaint that
/// draws it at the new column, so the column settles without the person doing
/// anything.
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
    if scope.widest_label <= 0.0
        || (scope.widest_label - scope.previous_widest).abs() <= WIDEST_LABEL_TOLERANCE
    {
        return;
    }
    ui.data_mut(|memory_data| {
        memory_data.insert_temp(scope.widest_id, scope.widest_label);
    });
    ui.ctx().request_repaint();
}

/// The label column of a panel `ui` lays out: the fitted column of the panel
/// scope it is drawing in ([`begin_panel_rows`]), or, outside a scope,
/// [`LABEL_COLUMN_FRACTION`] of the width it has left, between
/// [`LABEL_COLUMN_MIN_WIDTH`] and [`LABEL_COLUMN_MAX_WIDTH`]. Rows read it
/// before they place anything, so every row of one panel gets the same
/// column. Below the minimum the column stays put and the fields take the
/// squeeze.
pub fn label_column_width(ui: &egui::Ui) -> f32 {
    if let Some(scope) = ui.data(|memory_data| {
        memory_data.get_temp::<PanelRowScope>(egui::Id::new(PANEL_ROW_SCOPE_ID))
    }) {
        return scope.column_width;
    }
    (ui.available_width() * LABEL_COLUMN_FRACTION)
        .clamp(LABEL_COLUMN_MIN_WIDTH, LABEL_COLUMN_MAX_WIDTH)
}

/// Reports `label` to the active panel scope so the panel's column fits it,
/// measuring the text the label draws as (`label` as the label cell formats it,
/// [`labels::format_display_label`]). Outside a scope it does nothing.
///
/// The row helpers call this for every label they draw; an empty label, and a
/// label no wider than the widest one already seen, costs one read of egui's
/// memory.
pub fn report_label_width(ui: &egui::Ui, label: &str) {
    if label.is_empty() {
        return;
    }
    let scope_id = egui::Id::new(PANEL_ROW_SCOPE_ID);
    let Some(scope) = ui.data(|memory_data| memory_data.get_temp::<PanelRowScope>(scope_id)) else {
        return;
    };
    let font = ui
        .style()
        .text_styles
        .get(&egui::TextStyle::Body)
        .cloned()
        .unwrap_or_else(|| egui::FontId::proportional(12.5));
    let text_width = ui
        .painter()
        .layout_no_wrap(
            labels::format_display_label(label),
            font,
            style::text_muted(),
        )
        .size()
        .x;
    if text_width <= scope.widest_label {
        return;
    }
    let updated_scope = PanelRowScope {
        widest_label: text_width,
        ..scope
    };
    ui.data_mut(|memory_data| {
        memory_data.insert_temp(scope_id, updated_scope);
    });
}

/// Records that the active panel scope drew a row on this pass, so a panel
/// that drew no label cell is known to have no rows to show.
pub fn mark_panel_row(ui: &egui::Ui) {
    let scope_id = egui::Id::new(PANEL_ROW_SCOPE_ID);
    let Some(scope) = ui.data(|memory_data| memory_data.get_temp::<PanelRowScope>(scope_id)) else {
        return;
    };
    if scope.drew_rows {
        return;
    }
    ui.data_mut(|memory_data| {
        memory_data.insert_temp(
            scope_id,
            PanelRowScope {
                drew_rows: true,
                ..scope
            },
        );
    });
}

/// Whether the active panel scope drew any row on this pass: `false` outside
/// a scope.
pub fn has_panel_rows(ui: &egui::Ui) -> bool {
    ui.data(|memory_data| {
        memory_data
            .get_temp::<PanelRowScope>(egui::Id::new(PANEL_ROW_SCOPE_ID))
            .is_some_and(|scope| scope.drew_rows)
    })
}

/// Draws the panel's label-column divider: the draggable line between the
/// label column and the controls, `LABEL_DIVIDER_HIT_WIDTH` points wide for
/// the pointer.
///
/// Dragging it sets the panel's label column width, clamped by
/// [`clamp_label_column_width`] and remembered in `label_columns` for the next
/// pass; double-clicking it drops the remembered width so the panel fits its
/// labels again. The line spans the panel's drawn content and is accented
/// while the pointer is over it or dragging it. A panel that drew no row this
/// pass, and anything outside a panel scope, shows none.
#[track_caller]
pub fn draw_label_column_divider(
    ui: &mut egui::Ui,
    panel_key: &str,
    label_columns: &mut LabelColumnSession,
) {
    if !has_panel_rows(ui) {
        return;
    }
    let content = ui.min_rect();
    let divider_x = content.min.x + label_column_width(ui);
    let strip = egui::Rect::from_min_max(
        egui::pos2(divider_x - LABEL_DIVIDER_HIT_WIDTH * 0.5, content.min.y),
        egui::pos2(divider_x + LABEL_DIVIDER_HIT_WIDTH * 0.5, content.max.y),
    );
    let response = ui.interact(
        strip,
        egui::Id::new(("pill_editor_shell.rows.label_divider", panel_key)),
        egui::Sense::click_and_drag(),
    );
    let hovered_response = response.on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
    let highlighted = hovered_response.hovered() || hovered_response.dragged();
    let line_colour = if highlighted {
        style::accent()
    } else {
        style::overlay_border()
    };
    let line_rect = egui::Rect::from_min_max(
        egui::pos2(divider_x - LABEL_DIVIDER_LINE_WIDTH * 0.5, content.min.y),
        egui::pos2(divider_x + LABEL_DIVIDER_LINE_WIDTH * 0.5, content.max.y),
    );
    ui.painter().rect_filled(line_rect, 0.0, line_colour);
    record_element(
        ElementRole::LabelDivider,
        Some(panel_key),
        strip,
        std::panic::Location::caller(),
        HelperOrigin::new("draw_label_column_divider", file!(), line!()),
    );
    if hovered_response.double_clicked() {
        label_columns.clear_width(panel_key);
        ui.ctx().request_repaint();
        return;
    }
    if hovered_response.dragged() {
        if let Some(pointer) = ui.input(|input| input.pointer.interact_pos()) {
            let width = clamp_label_column_width(pointer.x - content.min.x, content.width());
            label_columns.remember_width(panel_key, width);
            ui.ctx().request_repaint();
        }
    }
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
/// The cell paints `label` as capitalized words
/// ([`labels::format_display_label`]) and records it as given, so the UI
/// debugger and the suites name the row the way its caller does.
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
    report_label_width(ui, label);
    mark_panel_row(ui);
    record_element(ElementRole::LabelCell, Some(label), rect, caller, drawn_by);
    let text_rect = rect.with_min_x((rect.min.x + ROW_LABEL_PADDING_LEFT).min(rect.max.x));
    let mut label_response = ui
        .new_child(
            egui::UiBuilder::new()
                .max_rect(text_rect)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        )
        .add(
            egui::Label::new(
                egui::RichText::new(labels::format_display_label(label)).color(style::text_muted()),
            )
            .truncate(),
        );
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

    /// The width the editor theme lays `label` out at, in points, as the label
    /// cell paints it.
    fn measure_label_text_width(egui_context: &egui::Context, label: &str) -> f32 {
        let mut text_width = 0.0;
        run_pass(egui_context, &mut |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let font = ui.style().text_styles[&egui::TextStyle::Body].clone();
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
        measure_label_text_width(egui_context, label) + ROW_LABEL_PADDING_LEFT + ROW_LABEL_GAP
    }

    /// Runs one pass of a panel `panel_key` `panel_width` points wide that
    /// draws a row per label, and answers the column its rows drew in.
    fn draw_panel_pass(
        egui_context: &egui::Context,
        panel_key: &str,
        panel_width: f32,
        labels: &[&str],
    ) -> f32 {
        draw_panel_pass_dragged(egui_context, panel_key, panel_width, labels, None)
    }

    /// Runs one pass of a panel whose divider was dragged to `dragged_width`,
    /// and answers the column its rows drew in.
    fn draw_panel_pass_dragged(
        egui_context: &egui::Context,
        panel_key: &str,
        panel_width: f32,
        labels: &[&str],
        dragged_width: Option<f32>,
    ) -> f32 {
        let mut column_width = 0.0;
        run_pass(egui_context, &mut |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.allocate_ui(egui::vec2(panel_width, 160.0), |ui| {
                    begin_panel_rows(ui, panel_key, dragged_width);
                    column_width = label_column_width(ui);
                    for label in labels {
                        row(ui, label, None, &mut |control| {
                            control.label("7");
                        });
                    }
                    end_panel_rows(ui);
                });
            });
        });
        column_width
    }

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
                        row_in(ui, ROW_LABEL_WIDTH, label, None, &mut |ui| {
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
            short_label_offset >= ROW_LABEL_WIDTH + ROW_LABEL_GAP - 0.5,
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
                rows::row(ui, "present_mode", None, &mut |control| {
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
        style::apply(&egui_context);
        let mut distance = 42.0f32;
        let mut field_rect = egui::Rect::NOTHING;
        let mut frame_output = egui_context.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.allocate_ui(egui::vec2(400.0, 60.0), |ui| {
                    row_in(ui, 100.0, "Distance", None, &mut |control_ui| {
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
            rows::row(ui, "Strength", None, &mut |control| {
                control.label("7");
            });
            rows::value_row(ui, "Speed", "1.0");
        });
        end_pass(&mut debugger);

        assert!(debugger.elements.is_empty());
    }

    /// A panel's label column fits the widest label the panel drew on its
    /// previous pass: the first pass starts at the minimum, the next one fits.
    #[test]
    fn a_panels_column_fits_the_widest_label_it_drew() {
        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let short = "a";
        let wide = "the widest label in the panel";
        assert_eq!(
            draw_panel_pass(&egui_context, "fit_test", 520.0, &[short, wide]),
            LABEL_COLUMN_MIN_WIDTH,
            "the first pass has no label to fit yet"
        );
        let column_width = draw_panel_pass(&egui_context, "fit_test", 520.0, &[short, wide]);
        let fitted_width = measure_fitted_width(&egui_context, wide);
        assert!(
            (column_width - fitted_width).abs() < 0.5,
            "the column is {column_width}, the widest label needs {fitted_width}"
        );
        assert!(
            column_width >= measure_label_text_width(&egui_context, wide) + ROW_LABEL_PADDING_LEFT,
            "the widest label does not fit its own column"
        );
    }

    /// A label wider than the panel's share stops at 60% of the panel, so the
    /// controls keep the rest.
    #[test]
    fn a_long_label_stops_at_sixty_percent_of_the_panel() {
        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let panel_width = 300.0;
        let long_label = "a label that needs far more room than the panel's share of its own width";
        draw_panel_pass(&egui_context, "cap_test", panel_width, &[long_label]);
        let column_width = draw_panel_pass(&egui_context, "cap_test", panel_width, &[long_label]);
        let share_width = LABEL_COLUMN_MAX_FRACTION * panel_width;
        assert!(
            (column_width - share_width).abs() < 0.5,
            "the column is {column_width}, the panel's share is {share_width}"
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
        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let panel_width = 140.0;
        let long_label = "a label wider than every column this panel could give it";
        assert!(
            LABEL_COLUMN_MAX_FRACTION * panel_width < LABEL_COLUMN_MIN_WIDTH,
            "the panel is not narrow enough for this test"
        );
        draw_panel_pass(&egui_context, "narrow_test", panel_width, &[long_label]);
        assert_eq!(
            draw_panel_pass(&egui_context, "narrow_test", panel_width, &[long_label]),
            LABEL_COLUMN_MIN_WIDTH,
            "the minimum wins in a panel narrower than it"
        );
    }

    /// Every row of a panel draws its label in the panel's one column, at any
    /// depth inside it, and another panel keeps its own.
    #[test]
    fn one_column_serves_every_row_of_a_panel() {
        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let wide = "the widest label in the panel";
        let fitted_width = measure_fitted_width(&egui_context, wide);
        draw_panel_pass(&egui_context, "column_panel", 520.0, &[wide]);
        let mut columns = Vec::new();
        run_pass(&egui_context, &mut |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.allocate_ui(egui::vec2(520.0, 240.0), |ui| {
                    begin_panel_rows(ui, "column_panel", None);
                    columns.push(label_column_width(ui));
                    row(ui, wide, None, &mut |control| {
                        control.label("7");
                    });
                    ui.indent("section", |ui| {
                        columns.push(label_column_width(ui));
                        value_row(ui, "inside a section", "1.0");
                    });
                    ui.allocate_ui(egui::vec2(240.0, 40.0), |ui| {
                        columns.push(label_column_width(ui));
                        row(ui, "a narrower child", None, &mut |control| {
                            control.label("7");
                        });
                    });
                    end_panel_rows(ui);
                    begin_panel_rows(ui, "other_panel", None);
                    columns.push(label_column_width(ui));
                    row(ui, "short", None, &mut |control| {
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
            columns[3], LABEL_COLUMN_MIN_WIDTH,
            "another panel keeps its own column"
        );
    }

    /// The column changes only when the widest label changes: the same labels
    /// keep it, a pass that draws nothing keeps it for the next pass, and only
    /// a narrower widest label shrinks it - one pass later.
    #[test]
    fn the_column_changes_only_when_the_widest_label_changes() {
        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let short = "short";
        let wide = "the widest label in the panel";
        let fitted_width = measure_fitted_width(&egui_context, wide);
        let column_of =
            |labels: &[&str]| draw_panel_pass(&egui_context, "change_test", 520.0, labels);

        assert_eq!(column_of(&[short, wide]), LABEL_COLUMN_MIN_WIDTH);
        assert!((column_of(&[short, wide]) - fitted_width).abs() < 0.5);
        assert!(
            (column_of(&[short, wide]) - fitted_width).abs() < 0.5,
            "the same labels keep the column"
        );
        assert!(
            (column_of(&[]) - fitted_width).abs() < 0.5,
            "a pass with no rows keeps the column"
        );
        assert!(
            (column_of(&[wide]) - fitted_width).abs() < 0.5,
            "the column survives the pass that drew nothing"
        );
        assert!(
            (column_of(&[short]) - fitted_width).abs() < 0.5,
            "a narrower label takes effect on the pass after it was drawn"
        );
        assert_eq!(
            column_of(&[short]),
            LABEL_COLUMN_MIN_WIDTH,
            "the column shrank to the minimum for the short label"
        );
    }

    /// A width a person dragged the divider to replaces the fitted column, and
    /// the fitted column comes back when no dragged width is given.
    #[test]
    fn a_dragged_width_replaces_the_fitted_column() {
        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let panel_width = 520.0;
        let label = "a label long enough to fill";
        let fitted_width = measure_fitted_width(&egui_context, label);
        assert!(
            fitted_width > LABEL_COLUMN_MIN_WIDTH,
            "the label is not long enough for this test"
        );
        let dragged_width = fitted_width + 80.0;
        assert!(
            dragged_width <= panel_width * LABEL_COLUMN_MAX_FRACTION,
            "the dragged width leaves room for the cap"
        );
        let column_width = draw_panel_pass_dragged(
            &egui_context,
            "dragged_panel",
            panel_width,
            &[label],
            Some(dragged_width),
        );
        assert!(
            (column_width - dragged_width).abs() < 0.01,
            "the dragged width {column_width} did not replace the fitted {fitted_width}"
        );
        assert!(
            (draw_panel_pass(&egui_context, "dragged_panel", panel_width, &[label]) - fitted_width)
                .abs()
                < 0.5,
            "without a dragged width the column did not fit to {fitted_width} again"
        );
    }

    /// A dragged width is held inside the column's bounds: the controls keep
    /// their 40% share whatever the drag asks for, and the column never
    /// narrows below its minimum.
    #[test]
    fn a_dragged_width_clamps_to_the_share_and_the_minimum() {
        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        for panel_width in [400.0_f32, 900.0] {
            let cap = panel_width * LABEL_COLUMN_MAX_FRACTION;
            assert_eq!(
                clamp_label_column_width(panel_width * 2.0, panel_width),
                cap,
                "the share caps the column in a {panel_width} wide panel"
            );
            assert_eq!(
                draw_panel_pass_dragged(
                    &egui_context,
                    "capped_panel",
                    panel_width,
                    &["label"],
                    Some(panel_width * 2.0),
                ),
                cap,
            );
        }
        assert_eq!(
            draw_panel_pass_dragged(&egui_context, "capped_panel", 520.0, &["label"], Some(5.0)),
            LABEL_COLUMN_MIN_WIDTH,
            "a drag below the minimum keeps the minimum column"
        );
    }

    /// The dragged width is kept per panel: one panel's drag leaves another
    /// panel's fitted column alone.
    #[test]
    fn a_dragged_width_of_one_panel_leaves_another_fitted() {
        let mut label_columns = LabelColumnSession::default();
        assert_eq!(label_columns.get_width("inspector"), None);
        label_columns.remember_width("inspector", 220.0);
        assert_eq!(label_columns.get_width("inspector"), Some(220.0));
        assert_eq!(label_columns.get_width("preferences"), None);
        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let column_width = draw_panel_pass_dragged(
            &egui_context,
            "inspector",
            520.0,
            &["label"],
            label_columns.get_width("inspector"),
        );
        assert!((column_width - 220.0).abs() < 0.01);
        assert_eq!(
            draw_panel_pass(&egui_context, "preferences", 520.0, &["label"]),
            LABEL_COLUMN_MIN_WIDTH
        );
        label_columns.clear_width("inspector");
        assert_eq!(label_columns.get_width("inspector"), None);
    }

    /// Runs one pass of a panel `panel_key` that draws one row per label and
    /// the divider, with `events`, answering the column it drew in and the
    /// panel content's top-left point.
    fn draw_divider_pass(
        egui_context: &egui::Context,
        panel_key: &str,
        panel_width: f32,
        labels: &[&str],
        label_columns: &mut LabelColumnSession,
        events: Vec<egui::Event>,
    ) -> (f32, egui::Pos2) {
        let mut column_width = 0.0;
        let mut origin = egui::Pos2::ZERO;
        run_pass_with(egui_context, events, &mut |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.allocate_ui(egui::vec2(panel_width, 160.0), |ui| {
                    origin = ui.cursor().min;
                    begin_panel_rows(ui, panel_key, label_columns.get_width(panel_key));
                    column_width = label_column_width(ui);
                    for label in labels {
                        row(ui, label, None, &mut |control| {
                            control.label("7");
                        });
                    }
                    draw_label_column_divider(ui, panel_key, label_columns);
                    end_panel_rows(ui);
                });
            });
        });
        (column_width, origin)
    }

    /// Presses at `from`, moves to `to` and releases, one pass each, drawing
    /// the panel on every pass.
    fn move_divider_pointer(
        egui_context: &egui::Context,
        panel_key: &str,
        panel_width: f32,
        label_columns: &mut LabelColumnSession,
        start_position: egui::Pos2,
        target_position: egui::Pos2,
    ) {
        let pointer_button = |pos: egui::Pos2, pressed: bool| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::default(),
        };
        let labels = ["label"];
        for events in [
            vec![egui::Event::PointerMoved(start_position)],
            vec![
                egui::Event::PointerMoved(start_position),
                pointer_button(start_position, true),
            ],
            vec![egui::Event::PointerMoved(target_position)],
            vec![
                egui::Event::PointerMoved(target_position),
                pointer_button(target_position, false),
            ],
        ] {
            draw_divider_pass(
                egui_context,
                panel_key,
                panel_width,
                &labels,
                label_columns,
                events,
            );
        }
    }

    /// Dragging the divider remembers the panel's label column width, and the
    /// next pass draws its rows in it.
    #[test]
    fn dragging_the_divider_remembers_the_panels_column() {
        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let mut label_columns = LabelColumnSession::default();
        let panel_width = 520.0;
        let (column_width, origin) = draw_divider_pass(
            &egui_context,
            "dragged_panel",
            panel_width,
            &["label"],
            &mut label_columns,
            Vec::new(),
        );
        assert_eq!(column_width, LABEL_COLUMN_MIN_WIDTH);
        let pointer_y = origin.y + 30.0;
        let requested = 240.0;
        move_divider_pointer(
            &egui_context,
            "dragged_panel",
            panel_width,
            &mut label_columns,
            egui::pos2(origin.x + column_width, pointer_y),
            egui::pos2(origin.x + requested, pointer_y),
        );
        let remembered = label_columns
            .get_width("dragged_panel")
            .expect("dragging the divider remembers a width");
        assert!(
            (remembered - requested).abs() < 1.0,
            "the divider was dragged to {requested} and remembered {remembered}"
        );
        let (column_after, _) = draw_divider_pass(
            &egui_context,
            "dragged_panel",
            panel_width,
            &["label"],
            &mut label_columns,
            Vec::new(),
        );
        assert!(
            (column_after - remembered).abs() < 1.0,
            "the next pass drew the column at {column_after}, not {remembered}"
        );
    }

    /// A drag past the cap stops at the share the controls keep, and a double
    /// click on the divider returns the panel to its fitted column.
    #[test]
    fn a_divider_drag_clamps_to_the_share_and_a_double_click_fits_again() {
        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let mut label_columns = LabelColumnSession::default();
        let panel_width = 520.0;
        let (column_width, origin) = draw_divider_pass(
            &egui_context,
            "clamped_panel",
            panel_width,
            &["label"],
            &mut label_columns,
            Vec::new(),
        );
        let pointer_y = origin.y + 30.0;
        move_divider_pointer(
            &egui_context,
            "clamped_panel",
            panel_width,
            &mut label_columns,
            egui::pos2(origin.x + column_width, pointer_y),
            egui::pos2(origin.x + panel_width, pointer_y),
        );
        let cap = panel_width * LABEL_COLUMN_MAX_FRACTION;
        assert_eq!(
            label_columns.get_width("clamped_panel"),
            Some(cap),
            "a drag past the share stops at it"
        );
        let cap_strip = egui::pos2(origin.x + cap, pointer_y);
        for _ in 0..2 {
            draw_divider_pass(
                &egui_context,
                "clamped_panel",
                panel_width,
                &["label"],
                &mut label_columns,
                click_at(cap_strip),
            );
        }
        assert_eq!(
            label_columns.get_width("clamped_panel"),
            None,
            "a double click drops the remembered width"
        );
        let (column_after, _) = draw_divider_pass(
            &egui_context,
            "clamped_panel",
            panel_width,
            &["label"],
            &mut label_columns,
            Vec::new(),
        );
        assert_eq!(
            column_after, LABEL_COLUMN_MIN_WIDTH,
            "the panel fits its labels again"
        );
    }

    /// A panel that drew no row shows no divider: nothing is recorded for it
    /// and a drag where one would be changes nothing.
    #[test]
    fn a_panel_without_rows_shows_no_divider() {
        let mut debugger = EditorUiDebugger::default();
        debugger.set_enabled(true);
        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let mut label_columns = LabelColumnSession::default();
        begin_pass(&debugger);
        run_pass(&egui_context, &mut |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.allocate_ui(egui::vec2(520.0, 160.0), |ui| {
                    begin_panel_rows(ui, "empty_panel", None);
                    draw_label_column_divider(ui, "empty_panel", &mut label_columns);
                    end_panel_rows(ui);
                });
            });
        });
        end_pass(&mut debugger);
        assert!(
            debugger
                .elements
                .iter()
                .all(|recorded| recorded.role != ElementRole::LabelDivider),
            "a panel without rows recorded a divider"
        );
    }

    /// The divider is recorded so the UI debugger can pin it, named for the
    /// panel whose column it divides.
    #[test]
    fn the_divider_is_recorded_for_the_ui_debugger() {
        let mut debugger = EditorUiDebugger::default();
        debugger.set_enabled(true);
        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let mut label_columns = LabelColumnSession::default();
        begin_pass(&debugger);
        run_pass(&egui_context, &mut |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.allocate_ui(egui::vec2(520.0, 160.0), |ui| {
                    begin_panel_rows(ui, "recorded_panel", None);
                    row(ui, "label", None, &mut |control| {
                        control.label("7");
                    });
                    draw_label_column_divider(ui, "recorded_panel", &mut label_columns);
                    end_panel_rows(ui);
                });
            });
        });
        end_pass(&mut debugger);
        let divider = debugger
            .elements
            .iter()
            .find(|recorded| recorded.role == ElementRole::LabelDivider)
            .expect("the divider was recorded");
        assert_eq!(divider.label.as_deref(), Some("recorded_panel"));
        assert_eq!(
            divider.drawn_by.map(|origin| origin.name),
            Some("draw_label_column_divider")
        );
        assert_eq!(divider.role.name(), "label-divider");
    }
}
