//! The viewport toolbar that floats over a scene viewport.
//!
//! # Responsibilities
//!
//! - `viewport_toolbar`: the toolbar of one scene viewport. Its left group
//!   holds the three built-in tools, the space toggle, the two snapping
//!   toggles with their step popups and the editor-tool-mode toggle; its right
//!   group holds the viewport popup, which carries the gizmos switch and the
//!   viewport's field of view, background colour, grid colour and grid line
//!   width. The groups float
//!   over the scene and the gaps between them stay scene.
//! - [`describe_toolbar_cell`]: the tooltip each icon-only button shows - the
//!   tool's name, a toggle's state, what a popup holds. A module's placed
//!   command shows its published tooltip or its title.
//! - [`draw_toolbar_popup`]: the popup one group's arrow or button opens.
//! - The group and cell geometry ([`build_toolbar_group`],
//!   [`measure_group_width`]): one row of equal-height cells inside a rounded
//!   group, with no gap before a combo button's chevron cell
//!   ([`COMBO_ARROW_CELLS`]).
//! - [`draw_toolbar_combo_button`]: the two snapping toggles, each drawn as a
//!   combo button over its toggle cell and its step chevron cell.
//!
//! # Design
//!
//! The globs below are absolute paths. A generated patch crate replays this
//! file's top-level `use` lines, so a `super::`-relative glob would not
//! resolve there.
//!
//! The toolbar draws inside the Scene tab's own ui. Each group's rectangle
//! joins the frame's overlay regions and the gaps between groups do not, so a
//! press on a group belongs to the UI and a press on a gap still reaches the
//! scene. The groups and their cells are logged once per placement, and every
//! click logs the cell that took it, which is what the scripted suite clicks.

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

/// The chevron cells drawn as the right half of a combo button: no gap
/// separates each from the toggle cell before it.
pub const COMBO_ARROW_CELLS: [&str; 2] = ["snap_grid_steps", "snap_angle_steps"];

/// Returns how far below the viewport's top edge the navigation gizmo starts:
/// the toolbar's margin, its height and the gap under it, so the gizmo sits
/// below the toolbar's right group and never under it.
pub fn measure_navigation_top_inset() -> f32 {
    let toolbar_metrics = style::editor_tokens().toolbar;
    toolbar_metrics.margin
        + toolbar_metrics.item_height
        + 2.0 * toolbar_metrics.group_padding
        + toolbar_metrics.navigation_gizmo_gap
}

/// One cell the toolbar draws: its name, and its rectangle inside the group.
pub struct ToolbarCell<'a> {
    /// The cell's name, which is what the rect and click logs report it
    /// under.
    pub name: &'a str,
    /// The cell's rectangle, in logical points.
    pub rect: egui::Rect,
}

/// Returns the gap the cell called `cell_name` leaves before itself when it is
/// not a group's first cell: none for a combo button's chevron cell
/// ([`COMBO_ARROW_CELLS`]), `editor.toolbar.item_gap` otherwise.
pub fn measure_gap_before(cell_name: &str) -> f32 {
    let toolbar_metrics = style::editor_tokens().toolbar;
    if COMBO_ARROW_CELLS.contains(&cell_name) {
        0.0
    } else {
        toolbar_metrics.item_gap
    }
}

/// Returns the width one group of cells needs, padding and gaps included.
pub fn measure_group_width(cells: &[(&str, f32)]) -> f32 {
    let toolbar_metrics = style::editor_tokens().toolbar;
    let cell_width: f32 = cells.iter().map(|(_, width)| *width).sum();
    let cell_gap: f32 = cells
        .iter()
        .skip(1)
        .map(|(name, _)| measure_gap_before(name))
        .sum();
    cell_width + cell_gap + 2.0 * toolbar_metrics.group_padding
}

/// Returns one group's rectangle and its cells' rectangles from `origin`:
/// the cells run left to right inside the group's padding, each after the gap
/// [`measure_gap_before`] gives it.
pub fn build_toolbar_group<'a>(
    origin: egui::Pos2,
    cells: &[(&'a str, f32)],
) -> (egui::Rect, Vec<ToolbarCell<'a>>) {
    let toolbar_metrics = style::editor_tokens().toolbar;
    let mut placed_cells = Vec::with_capacity(cells.len());
    let mut cursor_x = origin.x + toolbar_metrics.group_padding;
    for (cell_index, (name, width)) in cells.iter().enumerate() {
        if cell_index > 0 {
            cursor_x += measure_gap_before(name);
        }
        let rect = egui::Rect::from_min_size(
            egui::pos2(cursor_x, origin.y + toolbar_metrics.group_padding),
            egui::vec2(*width, toolbar_metrics.item_height),
        );
        placed_cells.push(ToolbarCell { name, rect });
        cursor_x += width;
    }
    let group_height = toolbar_metrics.item_height + 2.0 * toolbar_metrics.group_padding;
    let group_width = measure_group_width(cells);
    (
        egui::Rect::from_min_size(origin, egui::vec2(group_width, group_height)),
        placed_cells,
    )
}

/// Returns the rectangle of the cell called `cell_name`, when the group drew
/// one.
pub fn find_cell(cells: &[ToolbarCell<'_>], cell_name: &str) -> Option<egui::Rect> {
    cells
        .iter()
        .find(|cell| cell.name == cell_name)
        .map(|cell| cell.rect)
}

/// Returns the left group's cells and widths: the three built-in tools, the
/// space toggle, the two snapping toggles with their step arrows, then the
/// editor-tool-mode toggle - and its picker arrow - when `show_tool_toggle` is
/// set and `show_tool_picker` names more than one offered tool.
pub fn build_left_cell_layout(
    show_tool_toggle: bool,
    show_tool_picker: bool,
) -> Vec<(&'static str, f32)> {
    let toolbar_metrics = style::editor_tokens().toolbar;
    let mut left_cell_widths: Vec<(&'static str, f32)> = vec![
        ("translate", toolbar_metrics.button_width),
        ("rotate", toolbar_metrics.button_width),
        ("scale", toolbar_metrics.button_width),
        ("space", toolbar_metrics.button_width),
        ("snap_grid", toolbar_metrics.button_width),
        ("snap_grid_steps", toolbar_metrics.arrow_width),
        ("snap_angle", toolbar_metrics.button_width),
        ("snap_angle_steps", toolbar_metrics.arrow_width),
    ];
    if show_tool_toggle {
        left_cell_widths.push(("editor_tool", toolbar_metrics.button_width));
        if show_tool_picker {
            left_cell_widths.push(("editor_tool_picker", toolbar_metrics.arrow_width));
        }
    }
    left_cell_widths
}

/// Returns the right group's cells and widths: the viewport popup's anchor.
pub fn build_right_cell_layout() -> Vec<(&'static str, f32)> {
    let toolbar_metrics = style::editor_tokens().toolbar;
    vec![("viewport", toolbar_metrics.button_width)]
}

// =============================================================================
// Shared helpers
// =============================================================================

/// Draws one toolbar button at `cell_rect`, with `cell_tooltip` shown while
/// the pointer rests on it, and returns its response.
///
/// The buttons show only an icon, so the tooltip is where a reader learns
/// what a button does.
pub fn draw_toolbar_button(
    egui_ui: &mut egui::Ui,
    cell_rect: egui::Rect,
    button: icons::IconButton<'_>,
    cell_tooltip: &str,
) -> egui::Response {
    egui_ui
        .scope_builder(egui::UiBuilder::new().max_rect(cell_rect), |button_ui| {
            let response = icons::add_icon_button(
                button_ui,
                button
                    .hover_fill(style::overlay_hover())
                    .fixed_size(cell_rect.size()),
            );
            kit::tooltip::on_hover_text(response, cell_tooltip)
        })
        .inner
}

/// Draws one combo button filling `combo_rect`, the toggle cell and its
/// chevron cell together, with `main_tooltip` on the toggle half and
/// `arrow_tooltip` on the chevron half, and returns both halves' responses.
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
                    .arrow_active_fill(style::overlay_open())
                    .fixed_size(combo_rect.size()),
            );
            ComboButtonResponse {
                main: kit::tooltip::on_hover_text(response.main, main_tooltip),
                arrow: kit::tooltip::on_hover_text(response.arrow, arrow_tooltip),
            }
        })
        .inner
}

/// Returns the tooltip of the built-in cell called `cell_name`: what the
/// button does, and for a toggle the state it is in.
///
/// `active_tool_label` is the label of the component tool that is active, or
/// `None` while a built-in tool is. A cell name the toolbar does not draw
/// answers with the name itself.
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
            "Transform space: {} (click to switch)",
            gizmo_controls::GizmoControl::Space.label(toolbox_state)
        ),
        "snap_grid" => format!(
            "Grid snapping for move and scale: {}",
            describe_switch(toolbox_state.gizmo.snap_grid)
        ),
        "snap_grid_steps" => "Grid snapping steps".to_owned(),
        "snap_angle" => format!(
            "Angle snapping for rotate: {}",
            describe_switch(toolbox_state.gizmo.snap_angle)
        ),
        "snap_angle_steps" => "Angle snapping step".to_owned(),
        "editor_tool" => match active_tool_label {
            Some(tool_label) => format!("Leave the {tool_label} tool"),
            None => match toolbox_state.component_tools.first() {
                Some(first_tool) => format!("Enter the {} tool", first_tool.label),
                None => "Component tool".to_owned(),
            },
        },
        "editor_tool_picker" => "Choose a component tool".to_owned(),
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

/// Draws one labelled number field a toolbar popup edits, answering the text
/// to write on every frame a drag changes the number and when the field
/// commits.
///
/// Every popup field is one row of the shared row layout ([`row`]): the label
/// in the tab's label column, painted as capitalized words, and the control in
/// the column beside it, the way the panels draw their fields. A popup opened
/// from a tab is inside that tab's row scope, so its rows share the tab's
/// fitted column. `label` itself keys the draft.
///
/// While a drag runs, the number is kept as a draft in egui's memory, keyed by
/// the popup and `label`. The stored text comes back from the preferences file
/// a frame or more after a write, so a drag that started from it on every
/// frame would lose each frame's movement and never move the number.
pub fn draw_popup_number_field(
    popup_ui: &mut egui::Ui,
    label: &str,
    stored_text: &str,
    bounds: (f64, f64),
) -> Option<String> {
    let draft_id = popup_ui.id().with(("popup_number_draft", label));
    let draft_number = popup_ui.data(|memory_data| memory_data.get_temp::<f64>(draft_id));
    let mut number =
        draft_number.unwrap_or_else(|| stored_text.trim().parse::<f64>().unwrap_or_default());
    let shape = value_field::NumberShape::FRACTIONAL.with_bounds(Some(bounds.0), Some(bounds.1));
    let mut phase = None;
    row(popup_ui, label, None, &mut |control_ui| {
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
/// row of the shared row layout ([`row`]), answering the colour to write when
/// the field changed and the picker popup's rectangle while it is open.
pub fn draw_popup_color_field(
    popup_ui: &mut egui::Ui,
    field_id: egui::Id,
    label: &str,
    stored_channels: [f32; 4],
) -> (Option<[f32; 4]>, Option<egui::Rect>) {
    let mut channels = stored_channels;
    let mut is_changed = false;
    let mut picker_rect = None;
    row(popup_ui, label, None, &mut |control_ui| {
        let response = value_field::draw_color_field(control_ui, field_id, &mut channels, 4);
        is_changed = response.is_changed;
        picker_rect = response.picker_rect;
    });
    (is_changed.then_some(channels), picker_rect)
}

/// Draws one labelled checkbox a toolbar popup edits, as one row of the shared
/// row layout ([`row`]): the label in the label column and the box in the
/// control column, the way the panels draw a switch. It answers the state to
/// write when the box was toggled and the checkbox's own rectangle so the
/// caller can report it.
pub fn draw_popup_checkbox_row(
    popup_ui: &mut egui::Ui,
    label: &str,
    checked: bool,
) -> (Option<bool>, egui::Rect) {
    let mut box_state = checked;
    let mut phase = None;
    let mut checkbox_rect = egui::Rect::NOTHING;
    row(popup_ui, label, None, &mut |control_ui| {
        let column = control_ui.max_rect();
        phase = value_field::draw_bool_field(control_ui, &mut box_state);
        // The control column centres its content in the row's height from its
        // left edge, so the box is one interact height square there.
        let side = control_ui.spacing().interact_size.y;
        checkbox_rect = egui::Rect::from_min_size(
            egui::pos2(column.left(), column.center().y - side * 0.5),
            egui::vec2(side, side),
        );
    });
    (phase.map(|_| box_state), checkbox_rect)
}

// =============================================================================
// The toolbar
// =============================================================================

/// Draws the viewport toolbar over one scene viewport and handles the clicks
/// it takes.
#[pill_hot_fn]
pub fn draw_viewport_toolbar(
    viewer: &mut EditorPanelViewer<'_>,
    egui_ui: &mut egui::Ui,
    view: usize,
) {
    let toolbar_metrics = style::editor_tokens().toolbar;
    // Step 1: Read the settings the controls show.
    let viewport_bounds = egui_ui.max_rect();
    let snapshot = viewer.snapshot;
    let gizmo = snapshot.gizmo;
    let toolbox_state = gizmo_controls::GizmoControlsState {
        gizmo,
        grid: snapshot.viewport.is_grid_visible(),
        grid_colour: snapshot.viewport.grid_colour,
        frame: snapshot.gizmo_frame.as_deref(),
        component_tools: &snapshot.component_tools,
    };
    let component_tool_active = snapshot
        .active_tool
        .as_deref()
        .is_some_and(|tool_name| BuiltinTool::from_name(tool_name).is_none());
    let offered_tools = &snapshot.component_tools;
    let show_tool_toggle = component_tool_active || !offered_tools.is_empty();
    // The active component tool's label names it in the toggle's tooltip. A
    // tool the selection no longer offers keeps running, so its registered
    // name stands in for the label it has no row for.
    let active_tool_label: Option<&str> = if component_tool_active {
        offered_tools
            .iter()
            .find(|offered_tool| offered_tool.active)
            .map(|offered_tool| offered_tool.label.as_str())
            .or(snapshot.active_tool.as_deref())
    } else {
        None
    };
    // Step 2: Lay the left group's cells out and the right group's from the
    // viewport's right edge.
    let command_target = CommandTarget::View(view as u8);
    let placed_commands =
        collect_viewport_toolbar_rows(&snapshot.commands, viewer.command_states, &command_target);
    let mut left_cell_widths: Vec<(&str, f32)> =
        build_left_cell_layout(show_tool_toggle, offered_tools.len() > 1);
    for placed_command in &placed_commands {
        left_cell_widths.push((placed_command.id.as_str(), toolbar_metrics.button_width));
    }
    let left_origin = egui::pos2(
        viewport_bounds.left() + toolbar_metrics.margin,
        viewport_bounds.top() + toolbar_metrics.margin,
    );
    let (left_group, left_cells) = build_toolbar_group(left_origin, &left_cell_widths);
    let right_cell_widths = build_right_cell_layout();
    let right_group_width = measure_group_width(&right_cell_widths);
    let right_origin = egui::pos2(
        viewport_bounds.right() - toolbar_metrics.margin - right_group_width,
        viewport_bounds.top() + toolbar_metrics.margin,
    );
    let (right_group, right_cells) = build_toolbar_group(right_origin, &right_cell_widths);
    // Step 3: Paint the two group backgrounds and report their rectangles:
    // the groups are overlay regions, the gap between them is not.
    for (group_name, group_bounds) in [("left", left_group), ("right", right_group)] {
        egui_ui.painter().rect(
            group_bounds,
            egui::CornerRadius::same(style::editor_tokens().scene.overlay_corner_radius),
            style::overlay(),
            egui::Stroke::new(1.0, style::overlay_border()),
            egui::StrokeKind::Inside,
        );
        viewer
            .overlay_regions
            .push(ShellRect::from_rect(group_bounds));
        if viewer
            .viewport_toolbar
            .remember_logged_group(view, group_name, group_bounds)
        {
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                view,
                group = group_name,
                x = group_bounds.min.x,
                y = group_bounds.min.y,
                width = group_bounds.width(),
                height = group_bounds.height(),
                "viewport toolbar rect"
            );
        }
    }
    // Step 4: Draw the left group's cells and queue what each click asks for.
    for cell in &left_cells {
        let cell_rect = cell.rect;
        log_toolbar_cell(viewer, view, cell.name, cell_rect);
        if let Some(placed_command) = placed_commands
            .iter()
            .find(|placed_command| placed_command.id == cell.name)
        {
            let published = viewer
                .command_states
                .state(&placed_command.id, &command_target);
            let checked = is_placed_command_checked(published);
            let placed_icon = placed_command.icon.unwrap_or(icons::Icon::PencilSimple);
            let placed_button = icons::IconButton::new(placed_icon, "")
                .active(checked)
                .icon_size(style::icon_metrics().toolbar);
            let placed_tooltip = format_placed_command_tooltip(published, &placed_command.title);
            if draw_toolbar_button(egui_ui, cell_rect, placed_button, &placed_tooltip).clicked() {
                push_placed_invocation(
                    &mut viewer.requests.invocations,
                    &placed_command.id,
                    &command_target,
                );
                log_toolbar_click(view, cell.name);
            }
            continue;
        }
        // Each snapping toggle and its step chevron draw as one combo button
        // over their two joined cells; the chevron cell itself draws nothing.
        let snapping_combo = match cell.name {
            "snap_grid" => Some((
                "snap_grid_steps",
                icons::Icon::Magnet,
                gizmo.snap_grid,
                ViewportToolbarPopup::GridSnapSteps,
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
            let arrow_rect = find_cell(&left_cells, arrow_cell_name).unwrap_or(cell_rect);
            let combo = ComboButton::new(
                icons::IconButton::new(snap_icon, "")
                    .active(is_snap_on)
                    .icon_size(style::icon_metrics().toolbar),
            )
            .arrow_width(arrow_rect.width())
            .arrow_active(viewer.viewport_toolbar.get_popup(view) == Some(step_popup));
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
            if combo_response.main.clicked() {
                let is_grid_toggle = cell.name == "snap_grid";
                viewer.pending.push(vec![EditorCommand::SetGizmoTool {
                    mode: None,
                    space: None,
                    snap_grid: is_grid_toggle.then_some(!is_snap_on),
                    snap_angle: (!is_grid_toggle).then_some(!is_snap_on),
                }]);
                log_toolbar_click(view, cell.name);
            }
            if combo_response.arrow.clicked() {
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
            }
            "space" => {
                icons::IconButton::new(gizmo_controls::GizmoControl::Space.icon(&toolbox_state), "")
                    .active(gizmo.space == GizmoSpace::Local || snapshot.gizmo_frame.is_some())
            }
            "editor_tool" => {
                icons::IconButton::new(icons::Icon::PencilSimple, "").active(component_tool_active)
            }
            "editor_tool_picker" => icons::IconButton::new(icons::Icon::CaretDown, "")
                .active(
                    viewer.viewport_toolbar.get_popup(view)
                        == Some(ViewportToolbarPopup::ToolPicker),
                )
                .active_fill(style::overlay_open()),
            _ => continue,
        };
        // The picker cell is a chevron and takes the chevron's size; every
        // other cell's icon is the toolbar's.
        let icon_metrics = style::icon_metrics();
        let cell_icon_size = if cell.name == "editor_tool_picker" {
            icon_metrics.combo_chevron
        } else {
            icon_metrics.toolbar
        };
        let cell_tooltip = describe_toolbar_cell(cell.name, &toolbox_state, active_tool_label);
        let response = draw_toolbar_button(
            egui_ui,
            cell_rect,
            button.icon_size(cell_icon_size),
            &cell_tooltip,
        );
        if !response.clicked() {
            continue;
        }
        match cell.name {
            "translate" => {
                viewer
                    .pending
                    .push(vec![gizmo_controls::mode_command(GizmoMode::Translate)]);
                log_toolbar_click(view, cell.name);
            }
            "rotate" => {
                viewer
                    .pending
                    .push(vec![gizmo_controls::mode_command(GizmoMode::Rotate)]);
                log_toolbar_click(view, cell.name);
            }
            "scale" => {
                viewer
                    .pending
                    .push(vec![gizmo_controls::mode_command(GizmoMode::Scale)]);
                log_toolbar_click(view, cell.name);
            }
            "space" => {
                viewer.pending.push(vec![EditorCommand::CycleGizmoSpace]);
                log_toolbar_click(view, cell.name);
            }
            "editor_tool" => {
                if component_tool_active {
                    let return_mode = snapshot.last_builtin_mode.unwrap_or(GizmoMode::Translate);
                    viewer
                        .pending
                        .push(vec![gizmo_controls::mode_command(return_mode)]);
                } else if let Some(first_tool) = offered_tools.first() {
                    viewer.pending.push(vec![EditorCommand::SetTool {
                        tool: Some(first_tool.name.clone()),
                    }]);
                }
                log_toolbar_click(view, cell.name);
            }
            "editor_tool_picker" => {
                toggle_toolbar_popup(viewer, view, ViewportToolbarPopup::ToolPicker);
                log_toolbar_click(view, cell.name);
            }
            _ => {}
        }
    }
    // Step 5: Draw the right group's cell: the viewport popup's anchor.
    for right_cell in &right_cells {
        let right_cell_rect = right_cell.rect;
        log_toolbar_cell(viewer, view, right_cell.name, right_cell_rect);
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
        if draw_toolbar_button(egui_ui, right_cell_rect, right_button, &cell_tooltip).clicked() {
            toggle_toolbar_popup(viewer, view, right_popup);
            log_toolbar_click(view, right_cell.name);
        }
    }
    // Step 6: Draw the view of any popup this view has open, under the cell
    // that opened it.
    if let Some(open_popup) = viewer.viewport_toolbar.get_popup(view) {
        let anchor = match open_popup {
            ViewportToolbarPopup::GridSnapSteps => find_cell(&left_cells, "snap_grid_steps"),
            ViewportToolbarPopup::AngleSnapSteps => find_cell(&left_cells, "snap_angle_steps"),
            ViewportToolbarPopup::ToolPicker => find_cell(&left_cells, "editor_tool_picker"),
            ViewportToolbarPopup::Viewport => find_cell(&right_cells, "viewport"),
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
    let mut preference_writes: Vec<(String, String)> = Vec::new();
    let floating = match popup {
        ViewportToolbarPopup::GridSnapSteps => {
            let translate_text = snapshot.preferences.text("snapping_steps.translation");
            let scale_text = snapshot.preferences.text("snapping_steps.scale");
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
                        preference_writes.push(("snapping_steps.translation".to_string(), text));
                    }
                    if let Some(text) =
                        draw_popup_number_field(popup_ui, "scale step", scale_text, (0.0, 100.0))
                    {
                        preference_writes.push(("snapping_steps.scale".to_string(), text));
                    }
                },
            )
        }
        ViewportToolbarPopup::AngleSnapSteps => {
            let rotate_text = snapshot.preferences.text("snapping_steps.rotation_degrees");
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
                        preference_writes
                            .push(("snapping_steps.rotation_degrees".to_string(), text));
                    }
                },
            )
        }
        ViewportToolbarPopup::ToolPicker => {
            let offered_tools = &snapshot.component_tools;
            let mut picked_tool: Option<String> = None;
            let tool_floating = popup::draw_floating_popup(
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
                viewer.pending.push(vec![EditorCommand::SetTool {
                    tool: Some(tool_name),
                }]);
                log_toolbar_click(view, "editor_tool_picker");
                viewer.viewport_toolbar.set_popup(view, None);
            }
            tool_floating
        }
        ViewportToolbarPopup::Viewport => {
            let mut toggled_gizmos: Option<bool> = None;
            let mut checkbox_bounds: Option<egui::Rect> = None;
            let fov_text = format!("{}", snapshot.viewport.fov);
            let grid_line_width_text = format!("{}", snapshot.viewport.grid_line_width);
            let fov_bounds = (
                f64::from(preferences::VIEWPORT_FOV_RANGE.0),
                f64::from(preferences::VIEWPORT_FOV_RANGE.1),
            );
            let grid_line_width_bounds = (
                f64::from(preferences::VIEWPORT_GRID_LINE_WIDTH_RANGE.0),
                f64::from(preferences::VIEWPORT_GRID_LINE_WIDTH_RANGE.1),
            );
            let viewport_floating = popup::draw_floating_popup(
                egui_ui,
                popup_id,
                anchor,
                toolbar_metrics.viewport_popup_width,
                &mut viewer.overlay_regions,
                &mut |popup_ui, nested_popups| {
                    // Step 1: what the viewport draws over the scene.
                    let (toggled_gizmos_state, checkbox_rect) =
                        draw_popup_checkbox_row(popup_ui, "gizmos", snapshot.gizmos_enabled);
                    toggled_gizmos = toggled_gizmos_state;
                    checkbox_bounds = Some(checkbox_rect);
                    popup_ui.separator();
                    // Step 2: the viewport's camera and colours. A colour
                    // field's open picker is a nested popup, so a press in it
                    // does not count as a press outside this popup.
                    if let Some(text) =
                        draw_popup_number_field(popup_ui, "FOV", &fov_text, fov_bounds)
                    {
                        preference_writes.push((preferences::VIEWPORT_FOV_KEY.to_string(), text));
                    }
                    let (background_change, background_picker) = draw_popup_color_field(
                        popup_ui,
                        popup_id.with("background"),
                        "background",
                        snapshot.viewport.background,
                    );
                    if let Some(background) = background_change {
                        preference_writes.push((
                            preferences::VIEWPORT_BACKGROUND_KEY.to_string(),
                            preferences::format_preference_color(&background),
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
                        preference_writes.push((
                            preferences::VIEWPORT_GRID_COLOUR_KEY.to_string(),
                            preferences::format_preference_color(&grid_colour),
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
                        preference_writes
                            .push((preferences::VIEWPORT_GRID_LINE_WIDTH_KEY.to_string(), text));
                    }
                },
            );
            if let Some(checkbox_rect) = checkbox_bounds {
                log_toolbar_cell(viewer, view, "gizmos", checkbox_rect);
            }
            if let Some(enabled) = toggled_gizmos {
                viewer
                    .pending
                    .push(vec![EditorCommand::SetGizmos { enabled }]);
                log_toolbar_click(view, "gizmos");
            }
            viewport_floating
        }
    };
    if !preference_writes.is_empty() {
        viewer.pending.push(vec![EditorCommand::SetPreferences {
            values: preference_writes,
        }]);
    }
    if floating.pressed_outside {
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

    /// The viewport rectangle every toolbar test draws over.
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
                egui::UiBuilder::new().max_rect(viewport_bounds()),
                |toolbar_ui| {
                    let mut viewer = EditorPanelViewer {
                        snapshot,
                        selection: &mut EditorSelection::default(),
                        ui_debugger: &mut EditorUiDebugger::default(),
                        asset_dialog: &mut None,
                        hot_badge: None,
                        pressed_badge: None,
                        pending,
                        viewport_toolbar: session,
                        navigation: &mut NavigationSession::default(),
                        sections: &mut section::SectionSession::default(),
                        browser: &mut ProjectBrowser::default(),
                        inspector: &mut InspectorSession::default(),
                        reveal: &mut RevealSession::default(),
                        scene_rects: Vec::new(),
                        game_rect: None,
                        overlay_regions: Vec::new(),
                        frames_per_second: 60.0,
                        deferred: &mut FrameRequests::default(),
                        console_filters: &mut ConsoleFilterSettings::default(),
                        console_session: &mut ConsoleSession::default(),
                        requests: &mut ShellRequests::default(),
                        stats: &mut StatisticsSession::default(),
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

    /// A left-button click at `position`, as one egui pass sees it.
    fn build_click_events(position: egui::Pos2) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(position),
            egui::Event::PointerButton {
                pos: position,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos: position,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    }

    /// The left group's cells for `snapshot`, as the toolbar lays them out.
    fn build_left_cells_for(snapshot: &EditorSnapshot) -> Vec<ToolbarCell<'_>> {
        let toolbar_metrics = style::editor_tokens().toolbar;
        let show_tool_toggle = !snapshot.component_tools.is_empty()
            || snapshot
                .active_tool
                .as_deref()
                .is_some_and(|tool_name| BuiltinTool::from_name(tool_name).is_none());
        let left_cell_widths =
            build_left_cell_layout(show_tool_toggle, snapshot.component_tools.len() > 1);
        let origin = egui::pos2(
            viewport_bounds().left() + toolbar_metrics.margin,
            viewport_bounds().top() + toolbar_metrics.margin,
        );
        build_toolbar_group(origin, &left_cell_widths).1
    }

    /// Clicks the centre of the left group's cell called `cell_name` after a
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
        let toolbar_cells = build_left_cells_for(snapshot);
        let cell_center = find_cell(&toolbar_cells, cell_name)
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

    #[test]
    fn the_toolbar_groups_are_overlay_regions_and_the_gap_is_not() {
        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let engine = pill_engine::Engine::new();
        let snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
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
        assert_eq!(
            regions.len(),
            2,
            "the two groups are the toolbar's only overlay regions"
        );
        let left_group = regions[0];
        let right_group = regions[1];
        assert!(
            left_group.x + left_group.width < right_group.x,
            "the right group sits at the viewport's right edge, clear of the left group"
        );
        assert!(
            right_group.x + right_group.width <= 1432.0,
            "the right group keeps its margin from the viewport's edge"
        );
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
        let mut cell_names: Vec<&str> = build_left_cell_layout(true, true)
            .into_iter()
            .map(|(cell_name, _)| cell_name)
            .collect();
        cell_names.extend(
            build_right_cell_layout()
                .into_iter()
                .map(|(cell_name, _)| cell_name),
        );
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
        assert!(describe_toolbar_cell("snap_grid", &toolbox_state, None).ends_with(": off"));
        toolbox_state.gizmo.snap_grid = true;
        assert!(describe_toolbar_cell("snap_grid", &toolbox_state, None).ends_with(": on"));
        assert!(describe_toolbar_cell("snap_angle", &toolbox_state, None).ends_with(": off"));
    }

    #[test]
    fn the_snapping_toggles_queue_their_own_flag() {
        let egui_context = egui::Context::default();
        style::apply(&egui_context);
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
                "snap_grid"
            ),
            vec![EditorCommand::SetGizmoTool {
                mode: None,
                space: None,
                snap_grid: Some(true),
                snap_angle: None,
            }],
            "the grid toggle turns only the grid flag"
        );
        assert_eq!(
            run_left_cell_click(
                &egui_context,
                &snapshot,
                &mut session,
                &mut pending,
                "snap_angle"
            ),
            vec![EditorCommand::SetGizmoTool {
                mode: None,
                space: None,
                snap_grid: None,
                snap_angle: Some(true),
            }],
            "the angle toggle turns only the angle flag"
        );
    }

    /// Each snapping toggle's step chevron sits against the toggle's right
    /// edge, while every other pair of cells keeps the toolbar's gap.
    #[test]
    fn the_snapping_chevrons_join_their_toggles() {
        let toolbar_metrics = style::editor_tokens().toolbar;
        let engine = pill_engine::Engine::new();
        let snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        let toolbar_cells = build_left_cells_for(&snapshot);
        for (toggle_name, arrow_name) in [
            ("snap_grid", "snap_grid_steps"),
            ("snap_angle", "snap_angle_steps"),
        ] {
            let toggle_rect = find_cell(&toolbar_cells, toggle_name).expect("the toggle drew");
            let arrow_rect = find_cell(&toolbar_cells, arrow_name).expect("the chevron drew");
            assert_eq!(
                toggle_rect.right(),
                arrow_rect.left(),
                "{arrow_name} touches {toggle_name}"
            );
        }
        let space_rect = find_cell(&toolbar_cells, "space").expect("the space cell drew");
        let snap_grid_rect = find_cell(&toolbar_cells, "snap_grid").expect("the toggle drew");
        assert_eq!(
            snap_grid_rect.left() - space_rect.right(),
            toolbar_metrics.item_gap
        );
    }

    /// A click on a snapping toggle's chevron opens that toggle's step popup
    /// and queues no command.
    #[test]
    fn a_snapping_chevron_opens_its_step_popup() {
        let egui_context = egui::Context::default();
        style::apply(&egui_context);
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
        style::apply(&egui_context);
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
            vec![EditorCommand::SetGizmoTool {
                mode: Some(GizmoMode::Rotate),
                space: None,
                snap_grid: None,
                snap_angle: None,
            }],
            "leaving goes back to the last built-in tool"
        );
    }

    #[test]
    fn the_tool_mode_toggle_appears_only_when_a_component_tool_is_offered() {
        let egui_context = egui::Context::default();
        style::apply(&egui_context);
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
        let plain_width = regions[0].width;
        snapshot.component_tools = offered_tool_snapshot().component_tools;
        run_toolbar_pass(
            &egui_context,
            Vec::new(),
            &snapshot,
            &mut session,
            &mut pending,
            &mut regions,
        );
        assert!(
            regions[0].width > plain_width,
            "the toggle's cell joins the left group when a component tool is offered"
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
        assert!(
            regions[0].width > plain_width,
            "an active component tool keeps the toggle so it can be left"
        );
    }

    #[test]
    fn the_viewport_popup_stays_open_across_an_inside_press() {
        let egui_context = egui::Context::default();
        style::apply(&egui_context);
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
        assert_eq!(regions.len(), 3, "the popup claims its own overlay region");
        let popup_region = regions[2];
        let inside_press = egui::pos2(
            popup_region.x + popup_region.width * 0.5,
            popup_region.y + 10.0,
        );
        run_toolbar_pass(
            &egui_context,
            build_click_events(inside_press),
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

    /// A drag on a popup number field keeps moving the number from frame to
    /// frame while the stored text, which comes back from the preferences
    /// file later, still holds the value the drag started from. The release
    /// writes the final number once more.
    #[test]
    fn a_popup_number_drag_moves_on_every_frame() {
        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let (row_rect, _) = draw_fov_field_pass(&egui_context, Vec::new());
        let drag_start = egui::pos2(row_rect.max.x - 10.0, row_rect.center().y);
        draw_fov_field_pass(
            &egui_context,
            vec![
                egui::Event::PointerMoved(drag_start),
                egui::Event::PointerButton {
                    pos: drag_start,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        let mut dragged_numbers = Vec::new();
        for step in 1..=4 {
            let pointer = drag_start + egui::vec2(20.0 * step as f32, 0.0);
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
        let release_pointer = drag_start + egui::vec2(80.0, 0.0);
        let (_, written_text) = draw_fov_field_pass(
            &egui_context,
            vec![egui::Event::PointerButton {
                pos: release_pointer,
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
