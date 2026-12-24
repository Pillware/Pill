//! The viewport toolbar that floats over a scene viewport.
//!
//! # Responsibilities
//!
//! - `viewport_toolbar`: the toolbar of one scene viewport. Its left group
//!   holds the three built-in tools, the space toggle, the two snapping
//!   toggles with their step popups and the editor-tool-mode toggle; its right
//!   group holds the visibility and Viewport popups. The groups float over the
//!   scene and the gaps between them stay scene.
//! - [`draw_toolbar_popup`]: the popup one group's arrow or button opens.
//! - The group and cell geometry ([`build_toolbar_group`],
//!   [`measure_group_width`]): one row of equal-height cells inside a rounded
//!   group.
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
use pill_editor_core::hooks::FieldEditPhase;
use pill_editor_core::popup;
use pill_editor_core::tools::BuiltinTool;
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
use pill_editor_shell::shell::*;

// =============================================================================
// Geometry
// =============================================================================

/// The gap between a group and the viewport's edges, in points.
pub const TOOLBAR_MARGIN: f32 = 8.0;

/// The inset between a group's edge and its cells, in points.
pub const TOOLBAR_GROUP_PADDING: f32 = 4.0;

/// The gap between two cells inside one group, in points.
pub const TOOLBAR_ITEM_GAP: f32 = 2.0;

/// The height of one toolbar cell, in points.
pub const TOOLBAR_ITEM_HEIGHT: f32 = 24.0;

/// The width of one icon button cell, in points.
pub const TOOLBAR_BUTTON_WIDTH: f32 = 24.0;

/// The width of a step popup's arrow cell, in points.
pub const TOOLBAR_ARROW_WIDTH: f32 = 16.0;

/// The width a popup opens at, in points.
pub const TOOLBAR_POPUP_WIDTH: f32 = 190.0;

/// The gap between the toolbar and the navigation gizmo under it, in points.
pub const NAVIGATION_GIZMO_GAP: f32 = 8.0;

/// Returns how far below the viewport's top edge the navigation gizmo starts:
/// the toolbar's margin, its height and the gap under it, so the gizmo sits
/// below the toolbar's right group and never under it.
pub fn measure_navigation_top_inset() -> f32 {
    TOOLBAR_MARGIN + TOOLBAR_ITEM_HEIGHT + 2.0 * TOOLBAR_GROUP_PADDING + NAVIGATION_GIZMO_GAP
}

/// One cell the toolbar draws: its name, and its rectangle inside the group.
pub struct ToolbarCell<'a> {
    /// The cell's name, which is what the rect and click logs report it
    /// under.
    pub name: &'a str,
    /// The cell's rectangle, in logical points.
    pub rect: egui::Rect,
}

/// Returns the width one group of cells needs, padding and gaps included.
pub fn measure_group_width(widths: &[f32]) -> f32 {
    let cell_width: f32 = widths.iter().sum();
    let cell_gap = TOOLBAR_ITEM_GAP * widths.len().saturating_sub(1) as f32;
    cell_width + cell_gap + 2.0 * TOOLBAR_GROUP_PADDING
}

/// Returns one group's rectangle and its cells' rectangles from `origin`:
/// the cells run left to right with the gap between them, inside the group's
/// padding.
pub fn build_toolbar_group<'a>(
    origin: egui::Pos2,
    cells: &[(&'a str, f32)],
) -> (egui::Rect, Vec<ToolbarCell<'a>>) {
    let mut placed_cells = Vec::with_capacity(cells.len());
    let mut cursor_x = origin.x + TOOLBAR_GROUP_PADDING;
    for (name, width) in cells {
        let rect = egui::Rect::from_min_size(
            egui::pos2(cursor_x, origin.y + TOOLBAR_GROUP_PADDING),
            egui::vec2(*width, TOOLBAR_ITEM_HEIGHT),
        );
        placed_cells.push(ToolbarCell { name, rect });
        cursor_x += width + TOOLBAR_ITEM_GAP;
    }
    let group_height = TOOLBAR_ITEM_HEIGHT + 2.0 * TOOLBAR_GROUP_PADDING;
    let group_width = 2.0 * TOOLBAR_GROUP_PADDING
        + cells.iter().map(|(_, width)| *width).sum::<f32>()
        + TOOLBAR_ITEM_GAP * cells.len().saturating_sub(1) as f32;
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
    let mut left_cell_widths: Vec<(&'static str, f32)> = vec![
        ("translate", TOOLBAR_BUTTON_WIDTH),
        ("rotate", TOOLBAR_BUTTON_WIDTH),
        ("scale", TOOLBAR_BUTTON_WIDTH),
        ("space", TOOLBAR_BUTTON_WIDTH),
        ("snap_grid", TOOLBAR_BUTTON_WIDTH),
        ("snap_grid_steps", TOOLBAR_ARROW_WIDTH),
        ("snap_angle", TOOLBAR_BUTTON_WIDTH),
        ("snap_angle_steps", TOOLBAR_ARROW_WIDTH),
    ];
    if show_tool_toggle {
        left_cell_widths.push(("editor_tool", TOOLBAR_BUTTON_WIDTH));
        if show_tool_picker {
            left_cell_widths.push(("editor_tool_picker", TOOLBAR_ARROW_WIDTH));
        }
    }
    left_cell_widths
}

/// Returns the right group's cells and widths: the visibility and Viewport
/// popups' anchors.
pub fn build_right_cell_layout() -> Vec<(&'static str, f32)> {
    vec![
        ("visibility", TOOLBAR_BUTTON_WIDTH),
        ("viewport", TOOLBAR_BUTTON_WIDTH),
    ]
}

// =============================================================================
// Shared helpers
// =============================================================================

/// Draws one toolbar button at `cell_rect` and returns its response.
pub fn draw_toolbar_button(
    egui_ui: &mut egui::Ui,
    cell_rect: egui::Rect,
    button: icons::IconButton<'_>,
) -> egui::Response {
    egui_ui
        .scope_builder(egui::UiBuilder::new().max_rect(cell_rect), |button_ui| {
            icons::add_icon_button(button_ui, button.fixed_size(cell_rect.size()))
        })
        .inner
}

/// Logs one toolbar click, naming the cell that took it.
pub fn log_toolbar_click(view: usize, cell_name: &str) {
    pill_core::info!(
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
/// to write when the field commits.
pub fn draw_popup_number_field(
    popup_ui: &mut egui::Ui,
    label: &str,
    stored_text: &str,
    bounds: (f64, f64),
) -> Option<String> {
    let mut number = stored_text.trim().parse::<f64>().unwrap_or_default();
    let shape = value_field::NumberShape::FRACTIONAL.with_bounds(Some(bounds.0), Some(bounds.1));
    let phase = popup_ui
        .horizontal(|row_ui| {
            row_ui.label(label);
            value_field::draw_number_field(row_ui, &mut number, &shape)
        })
        .inner;
    match phase {
        Some(FieldEditPhase::Committed) => Some(format!("{number}")),
        _ => None,
    }
}

/// Draws one labelled four-channel colour field a toolbar popup edits,
/// answering the colour to write when the field changed and the picker
/// popup's rectangle while it is open.
pub fn draw_popup_color_field(
    popup_ui: &mut egui::Ui,
    field_id: egui::Id,
    label: &str,
    stored_channels: [f32; 4],
) -> (Option<[f32; 4]>, Option<egui::Rect>) {
    let mut channels = stored_channels;
    let response = popup_ui
        .horizontal(|row_ui| {
            row_ui.label(label);
            value_field::draw_color_field(row_ui, field_id, &mut channels, 4)
        })
        .inner;
    let changed_channels = response.is_changed.then_some(channels);
    (changed_channels, response.picker_rect)
}

/// Draws one labelled checkbox row a toolbar popup edits, answering the state
/// to write when the box was toggled and the checkbox's own rectangle so the
/// caller can report it.
pub fn draw_popup_checkbox_row(
    popup_ui: &mut egui::Ui,
    label: &str,
    checked: bool,
) -> (Option<bool>, egui::Rect) {
    let mut box_state = checked;
    let row_response = popup_ui.horizontal(|row_ui| {
        let edit = value_field::draw_bool_field(row_ui, &mut box_state);
        let side = row_ui.spacing().interact_size.y;
        row_ui.label(label);
        (edit, side)
    });
    let (phase, checkbox_side) = row_response.inner;
    let row_rect = row_response.response.rect;
    let checkbox_rect =
        egui::Rect::from_min_size(row_rect.min, egui::vec2(checkbox_side, row_rect.height()));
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
    // Step 1: Read the settings the controls show.
    let viewport_bounds = egui_ui.max_rect();
    let snapshot = viewer.snapshot;
    let gizmo = snapshot.gizmo;
    let toolbox_state = gizmo_controls::GizmoControlsState {
        gizmo,
        grid: snapshot.viewport.is_grid_visible(),
        grid_colour: snapshot.viewport.grid_colour,
        gizmos: snapshot.gizmos_enabled,
        frame: snapshot.gizmo_frame.as_deref(),
        component_tools: &snapshot.component_tools,
    };
    let component_tool_active = snapshot
        .active_tool
        .as_deref()
        .is_some_and(|tool_name| BuiltinTool::from_name(tool_name).is_none());
    let offered_tools = &snapshot.component_tools;
    let show_tool_toggle = component_tool_active || !offered_tools.is_empty();
    // Step 2: Lay the left group's cells out and the right group's from the
    // viewport's right edge.
    let command_target = CommandTarget::View(view as u8);
    let placed_commands =
        collect_viewport_toolbar_rows(&snapshot.commands, viewer.command_states, &command_target);
    let mut left_cell_widths: Vec<(&str, f32)> =
        build_left_cell_layout(show_tool_toggle, offered_tools.len() > 1);
    for placed_command in &placed_commands {
        left_cell_widths.push((placed_command.id.as_str(), TOOLBAR_BUTTON_WIDTH));
    }
    let left_origin = egui::pos2(
        viewport_bounds.left() + TOOLBAR_MARGIN,
        viewport_bounds.top() + TOOLBAR_MARGIN,
    );
    let (left_group, left_cells) = build_toolbar_group(left_origin, &left_cell_widths);
    let right_cell_widths = build_right_cell_layout();
    let right_cell_sizes: Vec<f32> = right_cell_widths.iter().map(|(_, width)| *width).collect();
    let right_group_width = measure_group_width(&right_cell_sizes);
    let right_origin = egui::pos2(
        viewport_bounds.right() - TOOLBAR_MARGIN - right_group_width,
        viewport_bounds.top() + TOOLBAR_MARGIN,
    );
    let (right_group, right_cells) = build_toolbar_group(right_origin, &right_cell_widths);
    // Step 3: Paint the two group backgrounds and report their rectangles:
    // the groups are overlay regions, the gap between them is not.
    for (group_name, group_bounds) in [("left", left_group), ("right", right_group)] {
        egui_ui.painter().rect(
            group_bounds,
            egui::CornerRadius::same(5),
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
            let checked = published
                .and_then(|published_state| published_state.checked)
                .unwrap_or(false);
            let placed_icon = placed_command.icon.unwrap_or(icons::Icon::PencilSimple);
            let placed_button = icons::IconButton::new(placed_icon, "").active(checked);
            if draw_toolbar_button(egui_ui, cell_rect, placed_button).clicked() {
                viewer.requests.invocations.push(CommandInvocation {
                    id: placed_command.id.clone(),
                    target: command_target.clone(),
                });
                log_toolbar_click(view, cell.name);
            }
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
            "snap_grid" => icons::IconButton::new(icons::Icon::Magnet, "").active(gizmo.snap_grid),
            "snap_grid_steps" => icons::IconButton::new(icons::Icon::CaretDown, ""),
            "snap_angle" => {
                icons::IconButton::new(icons::Icon::ArrowArcLeft, "").active(gizmo.snap_angle)
            }
            "snap_angle_steps" => icons::IconButton::new(icons::Icon::CaretDown, ""),
            "editor_tool" => {
                icons::IconButton::new(icons::Icon::PencilSimple, "").active(component_tool_active)
            }
            "editor_tool_picker" => icons::IconButton::new(icons::Icon::CaretDown, ""),
            _ => continue,
        };
        let response = draw_toolbar_button(egui_ui, cell_rect, button);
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
            "snap_grid" => {
                viewer.pending.push(vec![EditorCommand::SetGizmoTool {
                    mode: None,
                    space: None,
                    snap_grid: Some(!gizmo.snap_grid),
                    snap_angle: None,
                }]);
                log_toolbar_click(view, cell.name);
            }
            "snap_angle" => {
                viewer.pending.push(vec![EditorCommand::SetGizmoTool {
                    mode: None,
                    space: None,
                    snap_grid: None,
                    snap_angle: Some(!gizmo.snap_angle),
                }]);
                log_toolbar_click(view, cell.name);
            }
            "snap_grid_steps" => {
                toggle_toolbar_popup(viewer, view, ViewportToolbarPopup::GridSnapSteps);
                log_toolbar_click(view, cell.name);
            }
            "snap_angle_steps" => {
                toggle_toolbar_popup(viewer, view, ViewportToolbarPopup::AngleSnapSteps);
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
    // Step 5: Draw the right group's cells: the visibility and Viewport
    // popups' anchors.
    for right_cell in &right_cells {
        let right_cell_rect = right_cell.rect;
        log_toolbar_cell(viewer, view, right_cell.name, right_cell_rect);
        let (right_button, right_popup) = match right_cell.name {
            "visibility" => (
                icons::IconButton::new(icons::Icon::Eye, "").active(
                    viewer.viewport_toolbar.get_popup(view)
                        == Some(ViewportToolbarPopup::Visibility),
                ),
                ViewportToolbarPopup::Visibility,
            ),
            "viewport" => (
                icons::IconButton::new(icons::Icon::Perspective, "").active(
                    viewer.viewport_toolbar.get_popup(view) == Some(ViewportToolbarPopup::Viewport),
                ),
                ViewportToolbarPopup::Viewport,
            ),
            _ => continue,
        };
        if draw_toolbar_button(egui_ui, right_cell_rect, right_button).clicked() {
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
            ViewportToolbarPopup::Visibility => find_cell(&right_cells, "visibility"),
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
                TOOLBAR_POPUP_WIDTH,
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
                TOOLBAR_POPUP_WIDTH,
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
                TOOLBAR_POPUP_WIDTH,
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
        ViewportToolbarPopup::Visibility => {
            let mut toggled_gizmos: Option<bool> = None;
            let mut checkbox_bounds: Option<egui::Rect> = None;
            let visibility_floating = popup::draw_floating_popup(
                egui_ui,
                popup_id,
                anchor,
                TOOLBAR_POPUP_WIDTH,
                &mut viewer.overlay_regions,
                &mut |popup_ui, _nested_popups| {
                    let (toggled_gizmos_state, checkbox_rect) =
                        draw_popup_checkbox_row(popup_ui, "gizmos", snapshot.gizmos_enabled);
                    toggled_gizmos = toggled_gizmos_state;
                    checkbox_bounds = Some(checkbox_rect);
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
            visibility_floating
        }
        ViewportToolbarPopup::Viewport => {
            let fov_text = format!("{}", snapshot.viewport.fov);
            popup::draw_floating_popup(
                egui_ui,
                popup_id,
                anchor,
                TOOLBAR_POPUP_WIDTH,
                &mut viewer.overlay_regions,
                &mut |popup_ui, nested_popups| {
                    if let Some(text) =
                        draw_popup_number_field(popup_ui, "fov", &fov_text, (10.0, 120.0))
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
                },
            )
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
                        label_columns: &mut LabelColumnSession::default(),
                        navigation: &mut NavigationSession::default(),
                        sections: &mut section::SectionSession::default(),
                        browser: &mut ProjectBrowser::default(),
                        inspector: &mut InspectorSession::default(),
                        reveal: &mut RevealSession::default(),
                        scene_rects: Vec::new(),
                        game_rect: None,
                        overlay_regions: Vec::new(),
                        frames_per_second: 60.0,
                        accent_panel: None,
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
                        unsaved_asset_paths: &[],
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
        let show_tool_toggle = !snapshot.component_tools.is_empty()
            || snapshot
                .active_tool
                .as_deref()
                .is_some_and(|tool_name| BuiltinTool::from_name(tool_name).is_none());
        let left_cell_widths =
            build_left_cell_layout(show_tool_toggle, snapshot.component_tools.len() > 1);
        let origin = egui::pos2(
            viewport_bounds().left() + TOOLBAR_MARGIN,
            viewport_bounds().top() + TOOLBAR_MARGIN,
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
        let mut snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0, &[], Vec::new());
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
        let snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0, &[], Vec::new());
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

    #[test]
    fn the_snapping_toggles_queue_their_own_flag() {
        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let engine = pill_engine::Engine::new();
        let snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0, &[], Vec::new());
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
        let snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0, &[], Vec::new());
        let mut session = ViewportToolbarSession::default();
        session.set_popup(0, Some(ViewportToolbarPopup::Viewport));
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
}
