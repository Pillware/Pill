//! The viewport toolbar that floats over a scene viewport.
//!
//! # Responsibilities
//!
//! - [`draw_viewport_toolbar`]: the toolbar of one scene viewport, drawn as
//!   pills of joined cells. The left side holds one pill for the three built-in
//!   tools, one for the transform space, one for each snapping toggle with its
//!   step popup, one for the component-tool toggle with its picker, and one for
//!   the modules' placed commands. A placed command shows its published
//!   tooltip or its title. The right side holds the viewport popup, which
//!   carries the gizmos switch and the viewport's field of view, background
//!   colour, grid colour and grid line width. The pills float over the scene,
//!   and the gaps between them still belong to the scene.
//! - [`describe_toolbar_cell`]: the tooltip each built-in icon-only button
//!   shows: what the button does, a toggle's state, or what its popup holds.
//! - [`draw_toolbar_popup`]: the popup one pill's arrow or button opens.
//! - The pill and cell geometry ([`build_toolbar_pill`],
//!   [`build_toolbar_side`]): cells of one height that touch each other, wider
//!   at a pill's rounded ends, and a circle for a pill of one cell.
//! - [`draw_toolbar_combo_button`]: the two snapping toggles, each drawn as a
//!   combo button over its toggle cell and its step chevron cell.
//!
//! # Design
//!
//! The globs below are absolute paths. A generated patch crate replays this
//! file's top-level `use` lines, so a `super::`-relative glob would not
//! resolve there.
//!
//! The toolbar draws inside the Scene tab's own ui. Each pill's rectangle is
//! added to the frame's overlay regions, and the gaps between pills are not.
//! So a press on a pill belongs to the UI, and a press on a gap still reaches
//! the scene. Each side's bounds and its cells are logged once per placement,
//! and every click logs the cell that took it. The scripted suite reads these
//! records to find the cells and check the clicks.

// Current crate
use pill_editor_core::combo_button::{self, ComboButton, ComboButtonResponse};
use pill_editor_core::hooks::FieldEditPhase;
use pill_editor_core::popup;
use pill_editor_core::tools::BuiltinTool;
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
use pill_editor_shell::shell::*;

// =============================================================================
// Geometry
// =============================================================================

/// The chevron cells, each drawn as the right half of a combo button whose
/// left half is the toggle cell before it.
pub const COMBO_ARROW_CELLS: [&str; 2] = ["snap_translation_and_scale_steps", "snap_angle_steps"];

/// The chevron cell that opens the component tool picker.
pub const TOOL_PICKER_CELL: &str = "editor_tool_picker";

/// Returns the top inset the navigation gizmo uses to start below the
/// viewport toolbar on the right: the toolbar's margin, its height and the gap
/// under it.
pub fn measure_navigation_top_inset() -> f32 {
    let toolbar_metrics = style::editor_tokens().toolbar;
    toolbar_metrics.margin + toolbar_metrics.item_height + toolbar_metrics.navigation_gizmo_gap
}

/// One cell the toolbar draws, holding its name, its rectangle, its corner
/// rounding and its icon's horizontal offset.
pub struct ToolbarCell<'a> {
    /// The cell's name, reported as `item` in the cell rectangle and click log
    /// entries.
    pub name: &'a str,
    /// The cell's rectangle, in logical points.
    pub rect: egui::Rect,
    /// The cell's corner rounding: round at the pill's ends, square where
    /// cells meet.
    pub corner_radius: egui::CornerRadius,
}

/// One pill of the toolbar: its rectangle and its cells, left to right.
pub struct ToolbarPill<'a> {
    /// The pill's rectangle, in logical points.
    pub rect: egui::Rect,
    /// The cells, which touch each other and fill the pill.
    pub cells: Vec<ToolbarCell<'a>>,
}

/// Returns the width of the cell called `cell_name`. A pill's end cells, marked
/// by `is_first` or `is_last`, are wider; the chevron cells take the chevron
/// width. A pill's only cell is as wide as it is tall, so the pill is a circle.
pub fn measure_cell_width(cell_name: &str, is_first: bool, is_last: bool) -> f32 {
    let toolbar_metrics = style::editor_tokens().toolbar;
    let is_chevron = COMBO_ARROW_CELLS.contains(&cell_name) || cell_name == TOOL_PICKER_CELL;
    match (is_chevron, is_first, is_last) {
        (_, true, true) | (false, false, false) => toolbar_metrics.button_width,
        (true, _, _) => toolbar_metrics.arrow_width,
        (false, _, _) => toolbar_metrics.end_button_width,
    }
}

/// Builds one pill at `pill_origin` from its cells' names: the cells run left
/// to right with no space between or around them.
pub fn build_toolbar_pill<'a>(pill_origin: egui::Pos2, cell_names: &[&'a str]) -> ToolbarPill<'a> {
    let editor_tokens = style::editor_tokens();
    let toolbar_metrics = editor_tokens.toolbar;
    let end_radius = editor_tokens.scene.overlay_corner_radius;
    let mut cells = Vec::with_capacity(cell_names.len());
    let mut cell_left = pill_origin.x;
    for (cell_index, cell_name) in cell_names.iter().enumerate() {
        let is_first = cell_index == 0;
        let is_last = cell_index + 1 == cell_names.len();
        let left_radius = if is_first { end_radius } else { 0 };
        let right_radius = if is_last { end_radius } else { 0 };
        let cell_width = measure_cell_width(cell_name, is_first, is_last);
        cells.push(ToolbarCell {
            name: cell_name,
            rect: egui::Rect::from_min_size(
                egui::pos2(cell_left, pill_origin.y),
                egui::vec2(cell_width, toolbar_metrics.item_height),
            ),
            corner_radius: egui::CornerRadius {
                nw: left_radius,
                sw: left_radius,
                ne: right_radius,
                se: right_radius,
            },
        });
        cell_left += cell_width;
    }
    ToolbarPill {
        rect: egui::Rect::from_min_max(
            pill_origin,
            egui::pos2(cell_left, pill_origin.y + toolbar_metrics.item_height),
        ),
        cells,
    }
}

/// Builds one side of the toolbar from `side_origin`: a pill for each entry of
/// `pill_cell_names`, `editor.toolbar.pill_gap` apart.
pub fn build_toolbar_side<'a>(
    side_origin: egui::Pos2,
    pill_cell_names: &[Vec<&'a str>],
) -> Vec<ToolbarPill<'a>> {
    let pill_gap = style::editor_tokens().toolbar.pill_gap;
    let mut pill_origin = side_origin;
    let mut pills = Vec::with_capacity(pill_cell_names.len());
    for cell_names in pill_cell_names {
        let pill = build_toolbar_pill(pill_origin, cell_names);
        pill_origin.x = pill.rect.right() + pill_gap;
        pills.push(pill);
    }
    pills
}

/// Returns the rectangle around all of a side's pills, gaps included.
pub fn measure_side_bounds(pills: &[ToolbarPill<'_>]) -> egui::Rect {
    pills.iter().fold(egui::Rect::NOTHING, |side_bounds, pill| {
        side_bounds.union(pill.rect)
    })
}

/// Returns the rectangle of the cell called `cell_name`, when one of the pills
/// drew it.
pub fn find_cell_rect(pills: &[ToolbarPill<'_>], cell_name: &str) -> Option<egui::Rect> {
    pills
        .iter()
        .flat_map(|pill| &pill.cells)
        .find(|cell| cell.name == cell_name)
        .map(|cell| cell.rect)
}

/// Returns the rectangle of the pill that holds the cell called `cell_name`,
/// which is what a popup the cell opens hangs from.
pub fn find_pill_rect(pills: &[ToolbarPill<'_>], cell_name: &str) -> Option<egui::Rect> {
    pills
        .iter()
        .find(|pill| pill.cells.iter().any(|cell| cell.name == cell_name))
        .map(|pill| pill.rect)
}

/// Returns the left side's pills as their cells' names, in order: the three
/// built-in tools, the space toggle, each snapping toggle with its step
/// chevron, then the component tools and the modules' commands.
///
/// The component-tool pill is there when `show_tool_toggle` is set, with its
/// picker when `show_tool_picker` is set too. The last pill holds
/// `placed_cell_names` and is left out when that list is empty.
pub fn build_left_pill_layout<'a>(
    show_tool_toggle: bool,
    show_tool_picker: bool,
    placed_cell_names: &[&'a str],
) -> Vec<Vec<&'a str>> {
    let mut pill_cell_names: Vec<Vec<&'a str>> = vec![
        vec!["translate", "rotate", "scale"],
        vec!["space"],
        vec![
            "snap_translation_and_scale",
            "snap_translation_and_scale_steps",
        ],
        vec!["snap_angle", "snap_angle_steps"],
    ];
    if show_tool_toggle {
        let mut tool_cells = vec!["editor_tool"];
        if show_tool_picker {
            tool_cells.push(TOOL_PICKER_CELL);
        }
        pill_cell_names.push(tool_cells);
    }
    if !placed_cell_names.is_empty() {
        pill_cell_names.push(placed_cell_names.to_vec());
    }
    pill_cell_names
}

/// Returns the right side's pills as their cells' names: the viewport popup's
/// anchor.
pub fn build_right_pill_layout() -> Vec<Vec<&'static str>> {
    vec![vec!["viewport"]]
}

// =============================================================================
// Shared helpers
// =============================================================================

/// Paints one pill's background, under its cells.
pub fn paint_pill_background(egui_ui: &egui::Ui, pill: &ToolbarPill<'_>) {
    egui_ui.painter().rect_filled(
        pill.rect,
        egui::CornerRadius::same(style::editor_tokens().scene.overlay_corner_radius),
        style::overlay(),
    );
}

/// Paints one pill's outline and the line between each two of its cells, over
/// the cells' own fills.
pub fn paint_pill_lines(egui_ui: &egui::Ui, pill: &ToolbarPill<'_>) {
    let editor_tokens = style::editor_tokens();
    let line_stroke = egui::Stroke::new(editor_tokens.toolbar.line_width, style::overlay_border());
    for cell in pill.cells.iter().skip(1) {
        egui_ui.painter().vline(
            cell.rect.left() + line_stroke.width * 0.5,
            cell.rect.y_range().shrink(line_stroke.width),
            line_stroke,
        );
    }
    egui_ui.painter().rect_stroke(
        pill.rect,
        egui::CornerRadius::same(editor_tokens.scene.overlay_corner_radius),
        line_stroke,
        egui::StrokeKind::Inside,
    );
}

/// Draws one toolbar button filling `cell`, with `cell_tooltip` shown while
/// the pointer rests on it, and returns its response.
///
/// The buttons show only an icon, so the tooltip is the only place that says
/// what a button does.
pub fn draw_toolbar_button(
    egui_ui: &mut egui::Ui,
    cell: &ToolbarCell<'_>,
    button: icons::IconButton<'_>,
    cell_tooltip: &str,
) -> egui::Response {
    egui_ui
        .scope_builder(egui::UiBuilder::new().max_rect(cell.rect), |button_ui| {
            let response = icons::add_icon_button(
                button_ui,
                button
                    .hover_fill(style::overlay_hover())
                    .rest_color(style::text())
                    .corner_radius(cell.corner_radius)
                    .fixed_size(cell.rect.size()),
            );
            tooltip::on_hover_text(response, cell_tooltip)
        })
        .inner
}

/// Draws one combo button filling `combo_rect`, which covers the toggle cell
/// and its chevron cell together. `main_tooltip` shows on the toggle half and
/// `arrow_tooltip` on the chevron half. Returns both halves' responses.
pub fn draw_toolbar_combo_button(
    egui_ui: &mut egui::Ui,
    combo_rect: egui::Rect,
    combo: ComboButton<'_>,
    main_tooltip: &str,
    arrow_tooltip: &str,
) -> ComboButtonResponse {
    egui_ui
        .scope_builder(egui::UiBuilder::new().max_rect(combo_rect), |combo_ui| {
            let response = combo_button::add_combo_button(
                combo_ui,
                combo
                    .hover_fill(style::overlay_hover())
                    .fixed_size(combo_rect.size()),
            );
            ComboButtonResponse {
                main_response: tooltip::on_hover_text(response.main_response, main_tooltip),
                arrow_response: tooltip::on_hover_text(response.arrow_response, arrow_tooltip),
            }
        })
        .inner
}

/// Returns the tooltip of the built-in cell called `cell_name`: what the
/// button does and, for a toggle, the state it is in.
///
/// `active_tool_label` is the label of the active component tool, or `None`
/// when a built-in tool or no tool is active. A cell name the toolbar does
/// not draw answers with the name itself.
pub fn describe_toolbar_cell(
    cell_name: &str,
    toolbox_state: &gizmo_controls::GizmoControlsState<'_>,
    active_tool_label: Option<&str>,
) -> String {
    let describe_switch = |is_on: bool| if is_on { "on" } else { "off" };
    match cell_name {
        "translate" => gizmo_controls::GizmoControl::Translate
            .label(toolbox_state)
            .to_owned(),
        "rotate" => gizmo_controls::GizmoControl::Rotate
            .label(toolbox_state)
            .to_owned(),
        "scale" => gizmo_controls::GizmoControl::Scale
            .label(toolbox_state)
            .to_owned(),
        "space" => format!(
            "Transform space: {}",
            gizmo_controls::GizmoControl::Space.label(toolbox_state)
        ),
        "snap_translation_and_scale" => format!(
            "Translation and scale snapping: {}",
            describe_switch(toolbox_state.gizmo_settings.snap_translation_and_scale)
        ),
        "snap_translation_and_scale_steps" => "Translation and scale snapping steps".to_owned(),
        "snap_angle" => format!(
            "Angle snapping for rotate: {}",
            describe_switch(toolbox_state.gizmo_settings.snap_angle)
        ),
        "snap_angle_steps" => "Angle snapping step".to_owned(),
        "editor_tool" => match active_tool_label {
            Some(tool_label) => format!("Leave the {tool_label} tool"),
            None => match toolbox_state.component_tools.first() {
                Some(first_tool) => format!("Enter the {} tool", first_tool.label),
                None => "Component tool".to_owned(),
            },
        },
        TOOL_PICKER_CELL => "Choose a component tool".to_owned(),
        "viewport" => "Viewport settings".to_owned(),
        other => other.to_owned(),
    }
}

/// Logs one toolbar click, naming the cell that took it.
pub fn log_toolbar_click(view: usize, cell_name: &str) {
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        view,
        item = cell_name,
        "viewport toolbar click"
    );
}

/// Reports one toolbar cell's rectangle in the log once per placement.
pub fn log_toolbar_cell(
    viewer: &mut EditorPanelViewer<'_>,
    view: usize,
    cell_name: &str,
    cell_rect: egui::Rect,
) {
    if viewer
        .viewport_toolbar
        .remember_logged_item(view, cell_name, cell_rect)
    {
        pill_core::debug!(
            target: telemetry_target::EDITOR,
            view,
            item = cell_name,
            x = cell_rect.min.x,
            y = cell_rect.min.y,
            width = cell_rect.width(),
            height = cell_rect.height(),
            "viewport toolbar item"
        );
    }
}

/// Draws one labelled number field a toolbar popup edits. It returns the text
/// to write on every frame a drag changes the number and when the field
/// commits.
///
/// Every popup field is one row of the shared row layout ([`draw_row`]): the
/// label sits in the tab's label column, painted as capitalized words, and the
/// control sits in the column beside it, the way the panels draw their fields.
/// A popup opened from a tab draws inside that tab's row scope, so its rows
/// share the tab's fitted column. `label` itself keys the draft.
///
/// While a drag runs, the number is kept as a draft in egui's memory, keyed by
/// the popup and `label`. The editor settings file sends the stored text back a
/// frame or more after a write. If a drag started from that stored text on
/// every frame, each frame's movement would be lost and the number would never
/// move.
pub fn draw_popup_number_field(
    popup_ui: &mut egui::Ui,
    label: &str,
    stored_text: &str,
    number_bounds: (f64, f64),
) -> Option<String> {
    let draft_id = popup_ui.id().with(("popup_number_draft", label));
    let draft_number = popup_ui.data(|memory_data| memory_data.get_temp::<f64>(draft_id));
    let mut number =
        draft_number.unwrap_or_else(|| stored_text.trim().parse::<f64>().unwrap_or_default());
    let shape = value_field::NumberShape::FRACTIONAL
        .with_bounds(Some(number_bounds.0), Some(number_bounds.1));
    let mut phase = None;
    draw_row(popup_ui, label, None, &mut |control_ui| {
        phase = value_field::draw_number_field(control_ui, &mut number, &shape);
    });
    match phase {
        Some(FieldEditPhase::Interactive) => {
            popup_ui.data_mut(|memory_data| memory_data.insert_temp(draft_id, number));
            Some(format!("{number}"))
        }
        Some(FieldEditPhase::Committed) => {
            popup_ui.data_mut(|memory_data| memory_data.remove::<f64>(draft_id));
            Some(format!("{number}"))
        }
        None => None,
    }
}

/// Draws one labelled four-channel colour field a toolbar popup edits, as one
/// row of the shared row layout ([`draw_row`]). Returns the colour to write
/// when the field changed and the picker popup's rectangle while it is open.
pub fn draw_popup_color_field(
    popup_ui: &mut egui::Ui,
    field_id: egui::Id,
    label: &str,
    stored_channels: [f32; 4],
) -> (Option<[f32; 4]>, Option<egui::Rect>) {
    let mut channels = stored_channels;
    let mut is_changed = false;
    let mut picker_rect = None;
    draw_row(popup_ui, label, None, &mut |control_ui| {
        let response = value_field::draw_color_field(control_ui, field_id, &mut channels, 4);
        is_changed = response.is_changed;
        picker_rect = response.picker_rect;
    });
    (is_changed.then_some(channels), picker_rect)
}

/// Draws one labelled checkbox a toolbar popup edits, as one row of the shared
/// row layout ([`draw_row`]): the label in the label column and the box in the
/// control column, the way the panels draw a switch. It returns the state to
/// write when the box was toggled, plus the checkbox's own rectangle so the
/// caller can log it.
pub fn draw_popup_checkbox_row(
    popup_ui: &mut egui::Ui,
    label: &str,
    checked: bool,
) -> (Option<bool>, egui::Rect) {
    let mut is_box_checked = checked;
    let mut phase = None;
    let mut checkbox_rect = egui::Rect::NOTHING;
    draw_row(popup_ui, label, None, &mut |control_ui| {
        let column = control_ui.max_rect();
        phase = value_field::draw_bool_field(control_ui, &mut is_box_checked);
        // The control column starts at its left edge and centres its content
        // vertically, so the checkbox is a square of `interact_size.y` there.
        let side = control_ui.spacing().interact_size.y;
        checkbox_rect = egui::Rect::from_min_size(
            egui::pos2(column.left(), column.center().y - side * 0.5),
            egui::vec2(side, side),
        );
    });
    (phase.map(|_| is_box_checked), checkbox_rect)
}

// =============================================================================
// The toolbar
// =============================================================================

/// Draws the viewport toolbar over one scene viewport and handles its clicks.
#[pill_hot_fn]
pub fn draw_viewport_toolbar(
    viewer: &mut EditorPanelViewer<'_>,
    egui_ui: &mut egui::Ui,
    view: usize,
) {
    let toolbar_metrics = style::editor_tokens().toolbar;
    // Step 1: Read the settings the controls show.
    // The view's picture fills the tab, padding included, so the toolbar's
    // margin starts at the tab's edge.
    let tab_padding = f32::from(style::editor_tokens().dock.tab_body_padding);
    let viewport_bounds = egui_ui.max_rect().expand(tab_padding);
    let snapshot = viewer.snapshot;
    let gizmo = snapshot.gizmo;
    let toolbox_state = gizmo_controls::GizmoControlsState {
        gizmo_settings: gizmo,
        is_grid_visible: snapshot.viewport.is_grid_visible(),
        grid_colour: snapshot.viewport.grid_colour,
        tool_frame_name: snapshot.gizmo_frame.as_deref(),
        component_tools: &snapshot.component_tools,
    };
    let component_tool_active = snapshot
        .active_tool
        .as_deref()
        .is_some_and(|tool_name| BuiltinTool::from_name(tool_name).is_none());
    let offered_tools = &snapshot.component_tools;
    let show_tool_toggle = component_tool_active || !offered_tools.is_empty();
    // The active component tool's label names it in the toggle's tooltip. A
    // tool the selection no longer offers stays active and has no offered row
    // to take a label from, so its registered name is used instead.
    let active_tool_label: Option<&str> = if component_tool_active {
        offered_tools
            .iter()
            .find(|offered_tool| offered_tool.active)
            .map(|offered_tool| offered_tool.label.as_str())
            .or(snapshot.active_tool.as_deref())
    } else {
        None
    };
    // Step 2: Lay out the left side's pills from the viewport's left edge and
    // the right side's from its right edge.
    let command_target = CommandTarget::View(view as u8);
    let placed_commands =
        collect_viewport_toolbar_rows(&snapshot.commands, viewer.command_states, &command_target);
    let placed_cell_names: Vec<&str> = placed_commands
        .iter()
        .map(|placed_command| placed_command.id.as_str())
        .collect();
    let left_origin = viewport_bounds.left_top() + egui::Vec2::splat(toolbar_metrics.margin);
    let left_pills = build_toolbar_side(
        left_origin,
        &build_left_pill_layout(
            show_tool_toggle,
            offered_tools.len() > 1,
            &placed_cell_names,
        ),
    );
    let right_pill_layout = build_right_pill_layout();
    let right_width =
        measure_side_bounds(&build_toolbar_side(egui::Pos2::ZERO, &right_pill_layout)).width();
    let right_origin = egui::pos2(
        viewport_bounds.right() - toolbar_metrics.margin - right_width,
        left_origin.y,
    );
    let right_pills = build_toolbar_side(right_origin, &right_pill_layout);
    // Step 3: Paint the pills' backgrounds and add their rectangles to the
    // overlay regions. The gaps between pills are not added. The log names one
    // rectangle for each side, around all of its pills.
    for (side_name, side_pills) in [("left", &left_pills), ("right", &right_pills)] {
        for pill in side_pills {
            paint_pill_background(egui_ui, pill);
            viewer.overlay_regions.push(ShellRect::from_rect(pill.rect));
        }
        let side_bounds = measure_side_bounds(side_pills);
        if viewer
            .viewport_toolbar
            .remember_logged_group(view, side_name, side_bounds)
        {
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                view,
                group = side_name,
                x = side_bounds.min.x,
                y = side_bounds.min.y,
                width = side_bounds.width(),
                height = side_bounds.height(),
                "viewport toolbar rect"
            );
        }
    }
    // Step 4: Draw the left side's cells and queue what each click asks for.
    for cell in left_pills.iter().flat_map(|pill| &pill.cells) {
        let cell_rect = cell.rect;
        log_toolbar_cell(viewer, view, cell.name, cell_rect);
        if let Some(placed_command) = placed_commands
            .iter()
            .find(|placed_command| placed_command.id == cell.name)
        {
            let published_state = viewer
                .command_states
                .find_state(&placed_command.id, &command_target);
            let checked = is_placed_command_checked(published_state);
            let placed_icon = placed_command.icon.unwrap_or(icons::Icon::PencilSimple);
            let placed_button = icons::IconButton::new(placed_icon, "")
                .active(checked)
                .icon_size(style::icon_metrics().toolbar);
            let placed_tooltip =
                format_placed_command_tooltip(published_state, &placed_command.title);
            if draw_toolbar_button(egui_ui, cell, placed_button, &placed_tooltip).clicked() {
                push_placed_invocation(
                    &mut viewer.shell_requests.invocations,
                    &placed_command.id,
                    &command_target,
                );
                log_toolbar_click(view, cell.name);
            }
            continue;
        }
        // Each snapping toggle and its step chevron draw as one combo button
        // over their two joined cells. The chevron cell itself draws nothing.
        let snapping_combo = match cell.name {
            "snap_translation_and_scale" => Some((
                "snap_translation_and_scale_steps",
                icons::Icon::Magnet,
                gizmo.snap_translation_and_scale,
                ViewportToolbarPopup::TranslationAndScaleSnapSteps,
            )),
            "snap_angle" => Some((
                "snap_angle_steps",
                icons::Icon::Angle,
                gizmo.snap_angle,
                ViewportToolbarPopup::AngleSnapSteps,
            )),
            _ => None,
        };
        if let Some((arrow_cell_name, snap_icon, is_snap_on, step_popup)) = snapping_combo {
            let snap_icon_offset = if cell.name == "snap_angle" {
                egui::vec2(0.0, -toolbar_metrics.angle_icon_shift_up)
            } else {
                egui::Vec2::ZERO
            };
            let arrow_rect = find_cell_rect(&left_pills, arrow_cell_name).unwrap_or(cell_rect);
            let is_popup_open = viewer.viewport_toolbar.get_popup(view) == Some(step_popup);
            let mut combo = ComboButton::new(
                icons::IconButton::new(snap_icon, "")
                    .active(is_snap_on)
                    .rest_color(style::text())
                    .with_icon_offset(snap_icon_offset)
                    .icon_size(style::icon_metrics().toolbar),
            )
            .outer_corner_radius(egui::CornerRadius::same(
                style::editor_tokens().scene.overlay_corner_radius,
            ))
            .arrow_width(arrow_rect.width())
            .arrow_active(is_snap_on || is_popup_open);
            // The chevron shares its toggle's tint while the toggle is on, and
            // uses the open-overlay fill while its popup is open.
            if is_popup_open {
                combo = combo.select_arrow_active_fill(style::overlay_open());
            }
            let main_tooltip = describe_toolbar_cell(cell.name, &toolbox_state, active_tool_label);
            let arrow_tooltip =
                describe_toolbar_cell(arrow_cell_name, &toolbox_state, active_tool_label);
            let combo_response = draw_toolbar_combo_button(
                egui_ui,
                cell_rect.union(arrow_rect),
                combo,
                &main_tooltip,
                &arrow_tooltip,
            );
            if combo_response.main_response.clicked() {
                let is_translation_and_scale_toggle = cell.name == "snap_translation_and_scale";
                viewer
                    .pending_editor_commands
                    .push(vec![EditorCommand::SetGizmoSettings {
                        mode: None,
                        space: None,
                        snap_translation_and_scale: is_translation_and_scale_toggle
                            .then_some(!is_snap_on),
                        snap_angle: (!is_translation_and_scale_toggle).then_some(!is_snap_on),
                    }]);
                log_toolbar_click(view, cell.name);
            }
            if combo_response.arrow_response.clicked() {
                toggle_toolbar_popup(viewer, view, step_popup);
                log_toolbar_click(view, arrow_cell_name);
            }
            continue;
        }
        if COMBO_ARROW_CELLS.contains(&cell.name) {
            continue;
        }
        let button = match cell.name {
            "translate" => icons::IconButton::new(
                gizmo_controls::GizmoControl::Translate.icon(&toolbox_state),
                "",
            )
            .active(!component_tool_active && gizmo.mode == GizmoMode::Translate),
            "rotate" => icons::IconButton::new(
                gizmo_controls::GizmoControl::Rotate.icon(&toolbox_state),
                "",
            )
            .active(!component_tool_active && gizmo.mode == GizmoMode::Rotate),
            "scale" => {
                icons::IconButton::new(gizmo_controls::GizmoControl::Scale.icon(&toolbox_state), "")
                    .active(!component_tool_active && gizmo.mode == GizmoMode::Scale)
                    .with_icon_offset(egui::vec2(-toolbar_metrics.scale_icon_shift_left, 0.0))
            }
            "space" => {
                icons::IconButton::new(gizmo_controls::GizmoControl::Space.icon(&toolbox_state), "")
                    .active(gizmo.space == GizmoSpace::Local || snapshot.gizmo_frame.is_some())
            }
            "editor_tool" => {
                icons::IconButton::new(icons::Icon::PencilSimple, "").active(component_tool_active)
            }
            TOOL_PICKER_CELL => icons::IconButton::new(icons::Icon::CaretDown, "")
                .active(
                    viewer.viewport_toolbar.get_popup(view)
                        == Some(ViewportToolbarPopup::ToolPicker),
                )
                .active_fill(style::overlay_open()),
            _ => continue,
        };
        // The picker cell is a chevron and takes the chevron's size. Every
        // other cell's icon takes the toolbar's icon size.
        let icon_metrics = style::icon_metrics();
        let cell_icon_size = if cell.name == TOOL_PICKER_CELL {
            icon_metrics.combo_chevron
        } else {
            icon_metrics.toolbar
        };
        let cell_tooltip = describe_toolbar_cell(cell.name, &toolbox_state, active_tool_label);
        let response = draw_toolbar_button(
            egui_ui,
            cell,
            button.icon_size(cell_icon_size),
            &cell_tooltip,
        );
        if !response.clicked() {
            continue;
        }
        match cell.name {
            "translate" => {
                viewer
                    .pending_editor_commands
                    .push(vec![gizmo_controls::build_mode_command(
                        GizmoMode::Translate,
                    )]);
                log_toolbar_click(view, cell.name);
            }
            "rotate" => {
                viewer
                    .pending_editor_commands
                    .push(vec![gizmo_controls::build_mode_command(GizmoMode::Rotate)]);
                log_toolbar_click(view, cell.name);
            }
            "scale" => {
                viewer
                    .pending_editor_commands
                    .push(vec![gizmo_controls::build_mode_command(GizmoMode::Scale)]);
                log_toolbar_click(view, cell.name);
            }
            "space" => {
                viewer
                    .pending_editor_commands
                    .push(vec![EditorCommand::CycleGizmoSpace]);
                log_toolbar_click(view, cell.name);
            }
            "editor_tool" => {
                if component_tool_active {
                    let return_mode = snapshot.last_builtin_mode.unwrap_or(GizmoMode::Translate);
                    viewer
                        .pending_editor_commands
                        .push(vec![gizmo_controls::build_mode_command(return_mode)]);
                } else if let Some(first_tool) = offered_tools.first() {
                    viewer
                        .pending_editor_commands
                        .push(vec![EditorCommand::SetTool {
                            tool: Some(first_tool.name.clone()),
                        }]);
                }
                log_toolbar_click(view, cell.name);
            }
            TOOL_PICKER_CELL => {
                toggle_toolbar_popup(viewer, view, ViewportToolbarPopup::ToolPicker);
                log_toolbar_click(view, cell.name);
            }
            _ => {}
        }
    }
    // Step 5: Draw the right side's cell: the viewport popup's anchor.
    for right_cell in right_pills.iter().flat_map(|pill| &pill.cells) {
        log_toolbar_cell(viewer, view, right_cell.name, right_cell.rect);
        let (right_button, right_popup) = match right_cell.name {
            "viewport" => (
                icons::IconButton::new(icons::Icon::Eye, "")
                    .active(
                        viewer.viewport_toolbar.get_popup(view)
                            == Some(ViewportToolbarPopup::Viewport),
                    )
                    .active_fill(style::overlay_open())
                    .icon_size(style::icon_metrics().toolbar),
                ViewportToolbarPopup::Viewport,
            ),
            _ => continue,
        };
        let cell_tooltip =
            describe_toolbar_cell(right_cell.name, &toolbox_state, active_tool_label);
        if draw_toolbar_button(egui_ui, right_cell, right_button, &cell_tooltip).clicked() {
            toggle_toolbar_popup(viewer, view, right_popup);
            log_toolbar_click(view, right_cell.name);
        }
    }
    // Step 6: Paint the pills' lines, over the fills of their cells.
    for pill in left_pills.iter().chain(&right_pills) {
        paint_pill_lines(egui_ui, pill);
    }
    // Step 7: Draw the popup this view has open, under the pill of the cell that
    // opened it.
    if let Some(open_popup) = viewer.viewport_toolbar.get_popup(view) {
        let anchor = match open_popup {
            ViewportToolbarPopup::TranslationAndScaleSnapSteps => {
                find_pill_rect(&left_pills, "snap_translation_and_scale_steps")
            }
            ViewportToolbarPopup::AngleSnapSteps => find_pill_rect(&left_pills, "snap_angle_steps"),
            ViewportToolbarPopup::ToolPicker => find_pill_rect(&left_pills, TOOL_PICKER_CELL),
            ViewportToolbarPopup::Viewport => find_pill_rect(&right_pills, "viewport"),
        };
        match anchor {
            Some(anchor_bounds) => {
                draw_toolbar_popup(viewer, egui_ui, view, open_popup, anchor_bounds)
            }
            None => viewer.viewport_toolbar.set_popup(view, None),
        }
    }
}

/// Opens `popup` in `view`, or closes it when it is the one already open.
pub fn toggle_toolbar_popup(
    viewer: &mut EditorPanelViewer<'_>,
    view: usize,
    popup: ViewportToolbarPopup,
) {
    let next_popup = if viewer.viewport_toolbar.get_popup(view) == Some(popup) {
        None
    } else {
        Some(popup)
    };
    viewer.viewport_toolbar.set_popup(view, next_popup);
}

/// Draws the popup `popup` open under `anchor`, queues what its controls
/// wrote and closes it on a press away from it.
pub fn draw_toolbar_popup(
    viewer: &mut EditorPanelViewer<'_>,
    egui_ui: &mut egui::Ui,
    view: usize,
    popup: ViewportToolbarPopup,
    anchor: egui::Rect,
) {
    let toolbar_metrics = style::editor_tokens().toolbar;
    let popup_id = egui::Id::new(("viewport-toolbar-popup", view));
    let snapshot = viewer.snapshot;
    let mut editor_setting_writes: Vec<(String, String)> = Vec::new();
    let floating_popup = match popup {
        ViewportToolbarPopup::TranslationAndScaleSnapSteps => {
            let translate_text = snapshot
                .editor_settings
                .find_row_text("snapping_steps.translation");
            let scale_text = snapshot
                .editor_settings
                .find_row_text("snapping_steps.scale");
            popup::draw_floating_popup(
                egui_ui,
                popup_id,
                anchor,
                toolbar_metrics.popup_width,
                &mut viewer.overlay_regions,
                &mut |popup_ui, _nested_popups| {
                    if let Some(text) = draw_popup_number_field(
                        popup_ui,
                        "translate step",
                        translate_text,
                        (0.0, 100.0),
                    ) {
                        editor_setting_writes
                            .push(("snapping_steps.translation".to_string(), text));
                    }
                    if let Some(text) =
                        draw_popup_number_field(popup_ui, "scale step", scale_text, (0.0, 100.0))
                    {
                        editor_setting_writes.push(("snapping_steps.scale".to_string(), text));
                    }
                },
            )
        }
        ViewportToolbarPopup::AngleSnapSteps => {
            let rotate_text = snapshot
                .editor_settings
                .find_row_text("snapping_steps.rotation_degrees");
            popup::draw_floating_popup(
                egui_ui,
                popup_id,
                anchor,
                toolbar_metrics.popup_width,
                &mut viewer.overlay_regions,
                &mut |popup_ui, _nested_popups| {
                    if let Some(text) = draw_popup_number_field(
                        popup_ui,
                        "rotate degrees",
                        rotate_text,
                        (0.0, 360.0),
                    ) {
                        editor_setting_writes
                            .push(("snapping_steps.rotation_degrees".to_string(), text));
                    }
                },
            )
        }
        ViewportToolbarPopup::ToolPicker => {
            let offered_tools = &snapshot.component_tools;
            let mut picked_tool: Option<String> = None;
            let tool_picker_floating_popup = popup::draw_floating_popup(
                egui_ui,
                popup_id,
                anchor,
                toolbar_metrics.popup_width,
                &mut viewer.overlay_regions,
                &mut |popup_ui, _nested_popups| {
                    for tool_row in offered_tools {
                        let button = icons::IconButton::new(
                            icons::Icon::PencilSimple,
                            tool_row.label.as_str(),
                        )
                        .active(tool_row.active);
                        if icons::add_icon_button(popup_ui, button).clicked() {
                            picked_tool = Some(tool_row.name.clone());
                        }
                    }
                },
            );
            if let Some(tool_name) = picked_tool {
                viewer
                    .pending_editor_commands
                    .push(vec![EditorCommand::SetTool {
                        tool: Some(tool_name),
                    }]);
                log_toolbar_click(view, TOOL_PICKER_CELL);
                viewer.viewport_toolbar.set_popup(view, None);
            }
            tool_picker_floating_popup
        }
        ViewportToolbarPopup::Viewport => {
            let mut gizmos_change: Option<bool> = None;
            let mut checkbox_bounds: Option<egui::Rect> = None;
            let fov_text = format!("{}", snapshot.viewport.fov);
            let grid_line_width_text = format!("{}", snapshot.viewport.grid_line_width);
            let fov_bounds = (
                f64::from(editor_settings::VIEWPORT_FOV_RANGE.0),
                f64::from(editor_settings::VIEWPORT_FOV_RANGE.1),
            );
            let grid_line_width_bounds = (
                f64::from(editor_settings::VIEWPORT_GRID_LINE_WIDTH_RANGE.0),
                f64::from(editor_settings::VIEWPORT_GRID_LINE_WIDTH_RANGE.1),
            );
            let viewport_floating_popup = popup::draw_floating_popup(
                egui_ui,
                popup_id,
                anchor,
                toolbar_metrics.viewport_popup_width,
                &mut viewer.overlay_regions,
                &mut |popup_ui, nested_popups| {
                    // Step 1: what the viewport draws over the scene.
                    let (toggled_gizmos_state, checkbox_rect) =
                        draw_popup_checkbox_row(popup_ui, "gizmos", snapshot.gizmos_enabled);
                    gizmos_change = toggled_gizmos_state;
                    // egui lays a new popup out once, hidden, to measure it. The
                    // popup then moves, so that pass's rectangle is not where
                    // a click would reach the box.
                    if !popup_ui.is_sizing_pass() {
                        checkbox_bounds = Some(checkbox_rect);
                    }
                    popup_ui.separator();
                    // Step 2: the viewport's camera and colours. A colour
                    // field's open picker is a nested popup, so a press in it
                    // does not count as a press outside this popup.
                    if let Some(text) =
                        draw_popup_number_field(popup_ui, "FOV", &fov_text, fov_bounds)
                    {
                        editor_setting_writes
                            .push((editor_settings::VIEWPORT_FOV_KEY.to_string(), text));
                    }
                    let (background_change, background_picker) = draw_popup_color_field(
                        popup_ui,
                        popup_id.with("background"),
                        "background",
                        snapshot.viewport.background,
                    );
                    if let Some(background) = background_change {
                        editor_setting_writes.push((
                            editor_settings::VIEWPORT_BACKGROUND_KEY.to_string(),
                            editor_settings::format_setting_color(&background),
                        ));
                    }
                    if let Some(background_picker_rect) = background_picker {
                        nested_popups.push(background_picker_rect);
                    }
                    let (grid_change, grid_picker) = draw_popup_color_field(
                        popup_ui,
                        popup_id.with("grid"),
                        "grid",
                        snapshot.viewport.grid_colour,
                    );
                    if let Some(grid_colour) = grid_change {
                        editor_setting_writes.push((
                            editor_settings::VIEWPORT_GRID_COLOUR_KEY.to_string(),
                            editor_settings::format_setting_color(&grid_colour),
                        ));
                    }
                    if let Some(grid_picker_rect) = grid_picker {
                        nested_popups.push(grid_picker_rect);
                    }
                    if let Some(text) = draw_popup_number_field(
                        popup_ui,
                        "grid width",
                        &grid_line_width_text,
                        grid_line_width_bounds,
                    ) {
                        editor_setting_writes.push((
                            editor_settings::VIEWPORT_GRID_LINE_WIDTH_KEY.to_string(),
                            text,
                        ));
                    }
                },
            );
            if let Some(checkbox_rect) = checkbox_bounds {
                log_toolbar_cell(viewer, view, "gizmos", checkbox_rect);
            }
            if let Some(enabled) = gizmos_change {
                viewer
                    .pending_editor_commands
                    .push(vec![EditorCommand::SetGizmos { enabled }]);
                log_toolbar_click(view, "gizmos");
            }
            viewport_floating_popup
        }
    };
    if !editor_setting_writes.is_empty() {
        viewer
            .pending_editor_commands
            .push(vec![EditorCommand::SetEditorSettings {
                values: editor_setting_writes,
            }]);
    }
    if floating_popup.pressed_outside {
        viewer.viewport_toolbar.set_popup(view, None);
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::test_support::run_pass_with;
    use pill_editor_core::editor_state::ComponentToolRow;

    /// The viewport rectangle every toolbar test draws over: the whole tab body,
    /// its padding included.
    fn viewport_bounds() -> egui::Rect {
        egui::Rect::from_min_size(egui::Pos2::new(40.0, 40.0), egui::vec2(900.0, 600.0))
    }

    /// Runs one toolbar pass over [`viewport_bounds`] and replaces `regions`
    /// with the overlay regions the pass reported.
    fn run_toolbar_pass(
        egui_context: &egui::Context,
        events: Vec<egui::Event>,
        snapshot: &EditorSnapshot,
        session: &mut ViewportToolbarSession,
        pending: &mut PendingEditorCommands,
        regions: &mut Vec<ShellRect>,
    ) {
        let raw_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1400.0, 900.0),
            )),
            events,
            ..Default::default()
        };
        let mut frame_output = egui_context.run_ui(raw_input, |ui| {
            ui.scope_builder(
                egui::UiBuilder::new().max_rect(
                    viewport_bounds()
                        .shrink(f32::from(style::editor_tokens().dock.tab_body_padding)),
                ),
                |toolbar_ui| {
                    let mut viewer = EditorPanelViewer {
                        unfocused_front_tabs: Vec::new(),
                        snapshot,
                        selection: &mut EditorSelection::default(),
                        ui_debugger: &mut EditorUiDebugger::default(),
                        asset_dialog: &mut None,
                        hot_badge: None,
                        pressed_badge: None,
                        pending_editor_commands: pending,
                        viewport_toolbar: session,
                        navigation: &mut NavigationSession::default(),
                        sections: &mut section::SectionSession::default(),
                        browser: &mut ProjectBrowser::default(),
                        inspector: &mut InspectorSession::default(),
                        reveal: &mut RevealSession::default(),
                        widgets_gallery: &mut WidgetsGallerySession::default(),
                        scene_rects: Vec::new(),
                        game_rect: None,
                        overlay_regions: Vec::new(),
                        frames_per_second: 60.0,
                        deferred_frame_requests: &mut FrameRequests::default(),
                        console_filters: &mut ConsoleFilterSettings::default(),
                        console_session: &mut ConsoleSession::default(),
                        shell_requests: &mut ShellRequests::default(),
                        statistics_session: &mut StatisticsSession::default(),
                        panels: &PanelRegistry::default(),
                        panel_budget: &mut PanelBudget::default(),
                        panel_commands: &mut Vec::new(),
                        command_states: &pill_editor_core::placements::CommandStates::default(),
                        command_draws: &pill_editor_core::placements::CommandDraws::default(),
                        panel_entities: &[],
                        panel_detail: None,
                        panel_answer: None,
                        panel_window_requests: &mut Vec::new(),
                        pending_panel_window: None,
                        pending_panel_window_used: false,
                        clipboard: &mut pill_editor_core::clipboard::EditorClipboard::default(),
                        previews: &mut pill_editor_core::session::PreviewStates::default(),
                        badges: &[],
                        marquee: None,
                        gizmo_label: None,
                        game_capture: None,
                    };
                    draw_viewport_toolbar(&mut viewer, toolbar_ui, 0);
                    *regions = std::mem::take(&mut viewer.overlay_regions);
                },
            );
        });
        frame_output.textures_delta.clear();
    }

    /// A left-button click at `click_position`, as one egui pass sees it.
    fn build_click_events(click_position: egui::Pos2) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(click_position),
            egui::Event::PointerButton {
                pos: click_position,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos: click_position,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    }

    /// The left side's pills for `snapshot`, as the toolbar lays them out.
    fn build_left_pills_for(snapshot: &EditorSnapshot) -> Vec<ToolbarPill<'_>> {
        let toolbar_metrics = style::editor_tokens().toolbar;
        let show_tool_toggle = !snapshot.component_tools.is_empty()
            || snapshot
                .active_tool
                .as_deref()
                .is_some_and(|tool_name| BuiltinTool::from_name(tool_name).is_none());
        build_toolbar_side(
            viewport_bounds().left_top() + egui::Vec2::splat(toolbar_metrics.margin),
            &build_left_pill_layout(show_tool_toggle, snapshot.component_tools.len() > 1, &[]),
        )
    }

    /// Clicks the centre of the left side's cell called `cell_name` after a
    /// warm-up pass, and returns the commands the click queued.
    fn run_left_cell_click(
        egui_context: &egui::Context,
        snapshot: &EditorSnapshot,
        session: &mut ViewportToolbarSession,
        pending: &mut PendingEditorCommands,
        cell_name: &str,
    ) -> Vec<EditorCommand> {
        let mut regions = Vec::new();
        run_toolbar_pass(
            egui_context,
            Vec::new(),
            snapshot,
            session,
            pending,
            &mut regions,
        );
        let left_pills = build_left_pills_for(snapshot);
        let cell_center = find_cell_rect(&left_pills, cell_name)
            .unwrap_or_else(|| panic!("the {cell_name} cell drew"))
            .center();
        pending.batches.clear();
        run_toolbar_pass(
            egui_context,
            build_click_events(cell_center),
            snapshot,
            session,
            pending,
            &mut regions,
        );
        pending
            .batches
            .drain(..)
            .flat_map(|batch| batch.commands)
            .collect()
    }

    /// A snapshot of a fresh engine with one component tool offered.
    fn offered_tool_snapshot() -> EditorSnapshot {
        let engine = pill_engine::Engine::new();
        let mut snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        snapshot.component_tools = vec![ComponentToolRow {
            name: "probe".to_string(),
            label: "Probe".to_string(),
            active: false,
        }];
        snapshot
    }

    /// Every pill keeps presses from the scene and no gap between two pills
    /// does, so a click there still picks.
    #[test]
    fn the_pills_are_overlay_regions_and_the_gaps_are_not() {
        let toolbar_metrics = style::editor_tokens().toolbar;
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let engine = pill_engine::Engine::new();
        let snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        let mut regions = Vec::new();
        run_toolbar_pass(
            &egui_context,
            Vec::new(),
            &snapshot,
            &mut ViewportToolbarSession::default(),
            &mut PendingEditorCommands::default(),
            &mut regions,
        );
        assert_eq!(regions.len(), 5, "four pills on the left, one on the right");
        for neighbours in regions[..4].windows(2) {
            assert_eq!(
                neighbours[1].x - (neighbours[0].x + neighbours[0].width),
                toolbar_metrics.pill_gap,
                "no region covers the gap between two pills"
            );
        }
        for region in &regions {
            assert_eq!(region.y, viewport_bounds().top() + toolbar_metrics.margin);
            assert_eq!(region.height, toolbar_metrics.item_height);
        }
        assert_eq!(
            regions[0].x,
            viewport_bounds().left() + toolbar_metrics.margin
        );
        let right_pill = regions[4];
        assert!(regions[3].x + regions[3].width < right_pill.x);
        assert_eq!(
            right_pill.x + right_pill.width,
            viewport_bounds().right() - toolbar_metrics.margin
        );
    }

    /// A pill's end cells are wider and round on the outside, and its only cell
    /// is a circle.
    #[test]
    fn a_cell_takes_its_width_and_corners_from_its_place_in_the_pill() {
        let editor_tokens = style::editor_tokens();
        let toolbar_metrics = editor_tokens.toolbar;
        let end_radius = editor_tokens.scene.overlay_corner_radius;
        let tools_pill = build_toolbar_pill(egui::Pos2::ZERO, &["translate", "rotate", "scale"]);
        let tool_widths: Vec<f32> = tools_pill
            .cells
            .iter()
            .map(|cell| cell.rect.width())
            .collect();
        assert_eq!(
            tool_widths,
            [
                toolbar_metrics.end_button_width,
                toolbar_metrics.button_width,
                toolbar_metrics.end_button_width
            ]
        );
        assert_eq!(tools_pill.rect.width(), tool_widths.iter().sum::<f32>());
        assert_eq!(tools_pill.cells[0].corner_radius.nw, end_radius);
        assert_eq!(tools_pill.cells[0].corner_radius.ne, 0);
        assert_eq!(tools_pill.cells[1].corner_radius, egui::CornerRadius::ZERO);
        assert_eq!(tools_pill.cells[2].corner_radius.se, end_radius);

        let space_pill = build_toolbar_pill(egui::Pos2::ZERO, &["space"]);
        assert_eq!(space_pill.rect.width(), space_pill.rect.height());
        assert_eq!(
            space_pill.cells[0].corner_radius,
            egui::CornerRadius::same(end_radius)
        );
        assert_eq!(
            f32::from(end_radius),
            (space_pill.rect.height() * 0.5).ceil()
        );
    }

    /// The component tools and the modules' commands each add a pill of their
    /// own, and only when there is something to show in it.
    #[test]
    fn component_tools_and_placed_commands_get_their_own_pills() {
        let toolbar_metrics = style::editor_tokens().toolbar;
        assert_eq!(build_left_pill_layout(false, false, &[]).len(), 4);
        let pill_cell_names = build_left_pill_layout(true, true, &["probe.command"]);
        assert_eq!(
            pill_cell_names[4..],
            [vec!["editor_tool", TOOL_PICKER_CELL], vec!["probe.command"]]
        );
        let tool_pill = build_toolbar_pill(egui::Pos2::ZERO, &pill_cell_names[4]);
        assert_eq!(tool_pill.cells[1].rect.width(), toolbar_metrics.arrow_width);
    }

    /// Every built-in cell and popup anchor answers with words of its own
    /// rather than its log name, and the tool toggle names the tool it enters
    /// or leaves.
    #[test]
    fn every_toolbar_cell_has_its_own_tooltip() {
        let component_tools = vec![ComponentToolRow {
            name: "spline".to_owned(),
            label: "Spline".to_owned(),
            active: false,
        }];
        let toolbox_state = gizmo_controls::GizmoControlsState {
            component_tools: &component_tools,
            ..Default::default()
        };
        let mut cell_names: Vec<&str> = build_left_pill_layout(true, true, &[]).concat();
        cell_names.extend(build_right_pill_layout().concat());
        for cell_name in cell_names {
            let cell_tooltip = describe_toolbar_cell(cell_name, &toolbox_state, None);
            assert_ne!(
                cell_tooltip, cell_name,
                "the `{cell_name}` cell has a tooltip of its own"
            );
        }
        assert_eq!(
            describe_toolbar_cell("editor_tool", &toolbox_state, None),
            "Enter the Spline tool"
        );
        assert_eq!(
            describe_toolbar_cell("editor_tool", &toolbox_state, Some("Spline")),
            "Leave the Spline tool"
        );
    }

    /// A snapping toggle's tooltip says whether it is on, so the icon-only
    /// button still tells its state in words.
    #[test]
    fn a_snapping_tooltip_names_its_state() {
        let mut toolbox_state = gizmo_controls::GizmoControlsState::default();
        assert!(
            describe_toolbar_cell("snap_translation_and_scale", &toolbox_state, None)
                .ends_with(": off")
        );
        toolbox_state.gizmo_settings.snap_translation_and_scale = true;
        assert!(
            describe_toolbar_cell("snap_translation_and_scale", &toolbox_state, None)
                .ends_with(": on")
        );
        assert!(describe_toolbar_cell("snap_angle", &toolbox_state, None).ends_with(": off"));
    }

    #[test]
    fn the_snapping_toggles_queue_their_own_flag() {
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let engine = pill_engine::Engine::new();
        let snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        let mut session = ViewportToolbarSession::default();
        let mut pending = PendingEditorCommands::default();
        assert_eq!(
            run_left_cell_click(
                &egui_context,
                &snapshot,
                &mut session,
                &mut pending,
                "snap_translation_and_scale"
            ),
            vec![EditorCommand::SetGizmoSettings {
                mode: None,
                space: None,
                snap_translation_and_scale: Some(true),
                snap_angle: None,
            }],
            "the toggle turns only its own flag"
        );
        assert_eq!(
            run_left_cell_click(
                &egui_context,
                &snapshot,
                &mut session,
                &mut pending,
                "snap_angle"
            ),
            vec![EditorCommand::SetGizmoSettings {
                mode: None,
                space: None,
                snap_translation_and_scale: None,
                snap_angle: Some(true),
            }],
            "the angle toggle turns only the angle flag"
        );
    }

    /// Each snapping toggle's step chevron sits against the toggle's right
    /// edge, in the same pill as the toggle.
    #[test]
    fn the_snapping_chevrons_join_their_toggles() {
        let toolbar_metrics = style::editor_tokens().toolbar;
        let engine = pill_engine::Engine::new();
        let snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        let left_pills = build_left_pills_for(&snapshot);
        for (toggle_name, arrow_name) in [
            (
                "snap_translation_and_scale",
                "snap_translation_and_scale_steps",
            ),
            ("snap_angle", "snap_angle_steps"),
        ] {
            let toggle_rect = find_cell_rect(&left_pills, toggle_name).expect("the toggle drew");
            let arrow_rect = find_cell_rect(&left_pills, arrow_name).expect("the chevron drew");
            assert_eq!(
                toggle_rect.right(),
                arrow_rect.left(),
                "{arrow_name} touches {toggle_name}"
            );
        }
        let space_rect = find_cell_rect(&left_pills, "space").expect("the space cell drew");
        let snap_translation_and_scale_rect =
            find_cell_rect(&left_pills, "snap_translation_and_scale").expect("the toggle drew");
        assert_eq!(
            snap_translation_and_scale_rect.left() - space_rect.right(),
            toolbar_metrics.pill_gap
        );
    }

    /// A click on a snapping toggle's chevron opens that toggle's step popup
    /// and queues no command.
    #[test]
    fn a_snapping_chevron_opens_its_step_popup() {
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let engine = pill_engine::Engine::new();
        let snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        let mut session = ViewportToolbarSession::default();
        let mut pending = PendingEditorCommands::default();
        let queued_commands = run_left_cell_click(
            &egui_context,
            &snapshot,
            &mut session,
            &mut pending,
            "snap_angle_steps",
        );
        assert!(queued_commands.is_empty(), "the chevron queues nothing");
        assert_eq!(
            session.get_popup(0),
            Some(ViewportToolbarPopup::AngleSnapSteps)
        );
    }

    #[test]
    fn the_tool_mode_toggle_enters_and_leaves_the_component_tool() {
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut snapshot = offered_tool_snapshot();
        snapshot.last_builtin_mode = Some(GizmoMode::Rotate);
        let mut session = ViewportToolbarSession::default();
        let mut pending = PendingEditorCommands::default();
        assert_eq!(
            run_left_cell_click(
                &egui_context,
                &snapshot,
                &mut session,
                &mut pending,
                "editor_tool"
            ),
            vec![EditorCommand::SetTool {
                tool: Some("probe".to_string()),
            }],
            "the toggle enters the first offered component tool"
        );
        snapshot.active_tool = Some("probe".to_string());
        snapshot.component_tools[0].active = true;
        assert_eq!(
            run_left_cell_click(
                &egui_context,
                &snapshot,
                &mut session,
                &mut pending,
                "editor_tool"
            ),
            vec![EditorCommand::SetGizmoSettings {
                mode: Some(GizmoMode::Rotate),
                space: None,
                snap_translation_and_scale: None,
                snap_angle: None,
            }],
            "leaving goes back to the last built-in tool"
        );
    }

    #[test]
    fn the_tool_mode_toggle_appears_only_when_a_component_tool_is_offered() {
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut snapshot = offered_tool_snapshot();
        snapshot.component_tools.clear();
        snapshot.active_tool = None;
        let mut session = ViewportToolbarSession::default();
        let mut pending = PendingEditorCommands::default();
        let mut regions = Vec::new();
        run_toolbar_pass(
            &egui_context,
            Vec::new(),
            &snapshot,
            &mut session,
            &mut pending,
            &mut regions,
        );
        assert_eq!(regions.len(), 5, "no component tool is offered");
        snapshot.component_tools = offered_tool_snapshot().component_tools;
        run_toolbar_pass(
            &egui_context,
            Vec::new(),
            &snapshot,
            &mut session,
            &mut pending,
            &mut regions,
        );
        assert_eq!(
            regions.len(),
            6,
            "the toggle's pill joins the left side when a component tool is offered"
        );
        snapshot.component_tools.clear();
        snapshot.active_tool = Some("probe".to_string());
        run_toolbar_pass(
            &egui_context,
            Vec::new(),
            &snapshot,
            &mut session,
            &mut pending,
            &mut regions,
        );
        assert_eq!(
            regions.len(),
            6,
            "an active component tool keeps the toggle so it can be left"
        );
    }

    #[test]
    fn the_viewport_popup_stays_open_across_an_inside_press() {
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let engine = pill_engine::Engine::new();
        let snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        let mut session = ViewportToolbarSession::default();
        session.set_popup(0, Some(ViewportToolbarPopup::Viewport));
        let mut pending = PendingEditorCommands::default();
        let mut regions = Vec::new();
        // Two passes: on its first frame egui sizes a new popup area before it
        // places it, so the rectangle the press aims at is the second frame's.
        for _ in 0..2 {
            run_toolbar_pass(
                &egui_context,
                Vec::new(),
                &snapshot,
                &mut session,
                &mut pending,
                &mut regions,
            );
        }
        assert_eq!(regions.len(), 6, "the popup claims its own overlay region");
        let popup_region = regions[5];
        let inside_press_position = egui::pos2(
            popup_region.x + popup_region.width * 0.5,
            popup_region.y + 10.0,
        );
        run_toolbar_pass(
            &egui_context,
            build_click_events(inside_press_position),
            &snapshot,
            &mut session,
            &mut pending,
            &mut regions,
        );
        assert_eq!(
            session.get_popup(0),
            Some(ViewportToolbarPopup::Viewport),
            "a press inside keeps the popup open"
        );
        run_toolbar_pass(
            &egui_context,
            build_click_events(egui::pos2(1380.0, 880.0)),
            &snapshot,
            &mut session,
            &mut pending,
            &mut regions,
        );
        assert_eq!(
            session.get_popup(0),
            None,
            "a press away from the popup closes it"
        );
    }

    /// Draws the fov field once with `events`, answering the field row's
    /// rectangle and the text the field asked to write, if any.
    fn draw_fov_field_pass(
        egui_context: &egui::Context,
        events: Vec<egui::Event>,
    ) -> (egui::Rect, Option<String>) {
        let mut row_rect = egui::Rect::NOTHING;
        let mut written_text = None;
        run_pass_with(egui_context, events, &mut |ui| {
            written_text = draw_popup_number_field(ui, "fov", "60", (10.0, 120.0));
            row_rect = ui.min_rect();
        });
        (row_rect, written_text)
    }

    /// A drag on a popup number field moves the number on every frame, even
    /// though the stored text still holds the value the drag started from.
    /// The editor settings file sends that stored text back later. Releasing the
    /// drag writes the final number once more.
    #[test]
    fn a_popup_number_drag_moves_on_every_frame() {
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let (row_rect, _) = draw_fov_field_pass(&egui_context, Vec::new());
        let drag_start_position = egui::pos2(row_rect.max.x - 10.0, row_rect.center().y);
        draw_fov_field_pass(
            &egui_context,
            vec![
                egui::Event::PointerMoved(drag_start_position),
                egui::Event::PointerButton {
                    pos: drag_start_position,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        let mut dragged_numbers = Vec::new();
        for step in 1..=4 {
            let pointer = drag_start_position + egui::vec2(20.0 * step as f32, 0.0);
            let (_, written_text) =
                draw_fov_field_pass(&egui_context, vec![egui::Event::PointerMoved(pointer)]);
            if let Some(text) = written_text {
                dragged_numbers.push(text.parse::<f64>().expect("a written number"));
            }
        }
        assert!(
            dragged_numbers.len() >= 2,
            "the drag writes on the frames it moves the number: {dragged_numbers:?}"
        );
        assert!(
            dragged_numbers.windows(2).all(|pair| pair[1] > pair[0]),
            "each frame moves on from the last one, not from the stored 60: {dragged_numbers:?}"
        );
        let release_pointer_position = drag_start_position + egui::vec2(80.0, 0.0);
        let (_, written_text) = draw_fov_field_pass(
            &egui_context,
            vec![egui::Event::PointerButton {
                pos: release_pointer_position,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        let released_number = written_text
            .expect("the release commits the number")
            .parse::<f64>()
            .expect("a written number");
        assert_eq!(Some(&released_number), dragged_numbers.last());
    }
}
