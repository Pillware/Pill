//! The context menus the tabs open.
//!
//! # Responsibilities
//!
//! - [`open_context_menu`] and [`log_context_menu`]: open a panel's context
//!   menu and claim its rectangle, so a click on it never reaches the scene
//!   behind it.
//! - The scene viewport's menu: the active tool's element rows, the gizmo
//!   tools, snapping, the two spaces, the scene grid and the G-Buffer debug
//!   channels.
//! - The Inspector's component menu: remove one component, or add any addable
//!   one the entity does not carry.
//!
//! Both imports below use absolute paths, so a patch crate can resolve them
//! too.

// Current crate
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
use pill_editor_shell::shell::*;

// =============================================================================
// Free Functions
// =============================================================================

/// Logs a context menu opening as `[editor] context menu`, with `area` set to
/// the name given, so a suite can tell which menu a right-click opened.
///
/// Public because the dock's tab bar logs through it directly: its tab hook
/// reports a right-click without opening the menu through
/// [`open_context_menu`].
pub fn log_context_menu(area: &str) {
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        area,
        "context menu"
    );
}

/// Opens a panel's context menu on a secondary click.
///
/// The click is logged once with `area`, so a suite can see which menu opened,
/// and `draw_menu_contents` builds the items. While the menu is open, its
/// rectangle joins the frame's overlay regions.
///
/// Every panel that has a menu goes through here - the scene viewport, the
/// Entities rows and strip, the Inspector's headings and strip, the Assets
/// rows, tiles and strip, the Console rows - so no panel can forget to mark
/// its menu. The dock's tab bar is the exception: it logs through
/// [`log_context_menu`] and marks the menu it draws itself. The menu and its
/// submenus use the editor's menu style.
pub fn open_context_menu(
    area: &str,
    trigger_response: &egui::Response,
    overlay_regions: &mut Vec<ShellRect>,
    draw_menu_contents: &mut dyn FnMut(&mut egui::Ui),
) {
    // Step 1: log the click that opened the menu, then let
    // `draw_menu_contents` build the items.
    if trigger_response.secondary_clicked() {
        log_context_menu(area);
    }
    let context_menu_response = egui::Popup::context_menu(trigger_response)
        .style(style::apply_editor_menu_style)
        .show(|ui| draw_menu_contents(ui));
    // Step 2: claim the open menu's rectangle for the UI.
    mark_menu_region(context_menu_response, overlay_regions);
}

/// Draws the component menu. When `current_component_type_name` names the
/// component whose heading opened the menu, the menu shows a Remove row that
/// detaches it. The Add Component submenu lists every registered component
/// marked addable that the entity does not carry. Both picks go through the
/// shared `inspector` builders and are labelled `add {short}` or
/// `remove {short}`. Commands that modules placed in this component's menu come
/// last, with the entity and component as their target.
pub fn draw_component_menu_items(
    ui: &mut egui::Ui,
    snapshot: &EditorSnapshot,
    detail: &EntityDetail,
    current_component_type_name: Option<&str>,
    pending: &mut PendingEditorCommands,
    placements: &mut PlacementHost<'_>,
) {
    // Step 1: the Remove row, when the menu was opened on a component heading.
    if let Some(component) = current_component_type_name {
        let row_label = format!(
            "Remove {}",
            labels::format_display_label(inspector::format_component_label(component))
        );
        let menu_row = MenuRow::new(&row_label)
            .with_icon(icons::Icon::MinusCircle)
            .with_destructive_look();
        if add_menu_row(ui, menu_row).clicked() {
            let (command, component_remove_label) =
                inspector::build_component_remove(detail.entity, component);
            pending.push_recorded(vec![command], component_remove_label, None);
            ui.close();
        }
        add_menu_separator(ui);
    }
    // Step 2: the Add Component submenu.
    add_submenu_row(
        ui,
        MenuRow::new("Add Component").with_icon(icons::Icon::PlusCircle),
        &mut |ui| {
            // This is the same list the Inspector's Add popup shows. Both call
            // `addable_component_type_names`, so a single rule decides what can
            // be added. The menu and the popup cannot disagree about a
            // component the entity already carries.
            for type_name in addable_component_type_names(snapshot, detail) {
                let component_label =
                    labels::format_display_label(inspector::format_component_label(type_name));
                let menu_row = MenuRow::new(&component_label).with_icon(
                    editor_icons::resolve_component_icon(&snapshot.icons, type_name),
                );
                if add_menu_row(ui, menu_row).clicked() {
                    let (command, component_add_label) =
                        inspector::build_component_add(detail.entity, type_name);
                    pending.push_recorded(vec![command], component_add_label, None);
                    ui.close();
                }
            }
        },
    );
    // Step 3: the commands modules placed in this component's menu.
    if let Some(component) = current_component_type_name {
        let target = CommandTarget::Entity {
            entity: detail.entity,
            component: Some(component.to_string()),
        };
        let slot = UiSlot::component_context_menu(component);
        placements.draw_menu_section(ui, &slot, &target, &|slot| {
            matches!(slot, UiSlot::ComponentContextMenu { .. }) && slot.matches_component(component)
        });
    }
}

/// Draws the scene viewport's context menu: the active tool's element rows,
/// the three transform tools, snapping, the two spaces, the scene grid and the
/// G-Buffer debug channels. A row shows as active when the snapshot's settings
/// say so. A click queues a `SetGizmoSettings` edit for a tool, a space or
/// snapping, and a `SetEditorSettings` edit for the grid, which writes the grid
/// colour's alpha.
#[pill_hot_fn]
pub fn draw_scene_context_menu(viewer: &mut EditorPanelViewer<'_>, ui: &mut egui::Ui) {
    let gizmo_settings = viewer.snapshot.gizmo;
    let controls = gizmo_controls::GizmoControlsState {
        gizmo_settings,
        is_grid_visible: viewer.snapshot.viewport.is_grid_visible(),
        grid_colour: viewer.snapshot.viewport.grid_colour,
        tool_frame_name: viewer.snapshot.gizmo_frame.as_deref(),
        component_tools: &viewer.snapshot.component_tools,
    };
    let pending = &mut *viewer.pending_editor_commands;
    let commands = &viewer.snapshot.commands;
    let element_menu = viewer.snapshot.element_menu.clone();
    let response = ui.allocate_response(ui.available_size_before_wrap(), egui::Sense::click());
    open_context_menu("scene", &response, &mut viewer.overlay_regions, &mut |ui| {
        // Step 0: the rows the active tool adds for the element selection,
        // before the editor's own rows: they act on the elements the menu was
        // opened over. A row queues the same `RunElementMenu` request the
        // scripted channel's `element menu` does, and the frame boundary asks
        // the tool what it means.
        if !element_menu.is_empty() {
            for entry in &element_menu {
                // The circled plus is the editor's "add something" icon,
                // which reads correctly for the tool rows a suite drives. A
                // tool that wants its own icon would need the menu to report
                // one.
                let menu_row = MenuRow::new(&entry.label).with_icon(icons::Icon::PlusCircle);
                if add_menu_row(ui, menu_row).clicked() {
                    pending.push_recorded(
                        vec![EditorCommand::RunElementMenu {
                            item: entry.id.clone(),
                        }],
                        format!("tool {}", entry.id),
                        None,
                    );
                    ui.close();
                }
            }
            add_menu_separator(ui);
        }
        // Step 1: the three tool rows. They come from the shared control list,
        // so a row here and the Editor Settings tab's button share their active
        // state and the command a click queues. Each label comes from
        // `menu_label`, which holds the menu's own wording where it differs.
        let draw_control_row =
            |ui: &mut egui::Ui,
             pending: &mut PendingEditorCommands,
             control: gizmo_controls::GizmoControl| {
                let menu_row = MenuRow::new(control.menu_label(&controls))
                    .with_check(control.is_active(&controls))
                    .with_shortcut(find_command_shortcut(commands, control.command_id()));
                if add_menu_row(ui, menu_row).clicked() {
                    pending.push(vec![control.build_command(&controls)]);
                    ui.close();
                }
            };
        for control in gizmo_controls::TOOL_ROWS {
            draw_control_row(ui, pending, control);
        }
        add_menu_separator(ui);
        // Step 2: the snapping row.
        draw_control_row(ui, pending, gizmo_controls::GizmoControl::Snap);
        // Step 3: the two space rows.
        for row in gizmo_controls::SPACE_ROWS {
            let menu_row =
                MenuRow::new(row.menu_label).with_check(gizmo_settings.space == row.space);
            if add_menu_row(ui, menu_row).clicked() {
                pending.push(vec![gizmo_controls::build_space_command(row.space)]);
                ui.close();
            }
        }
        add_menu_separator(ui);
        // Step 4: the scene grid's switch.
        draw_control_row(ui, pending, gizmo_controls::GizmoControl::Grid);
        add_menu_separator(ui);
        // Step 5: the G-buffer debug channel submenu. The editor's scene
        // views show one channel at a time; Off returns the normal picture.
        add_submenu_row(ui, MenuRow::new("G-Buffer"), &mut |ui| {
            let mut draw_view_choice_row =
                |ui: &mut egui::Ui,
                 label: &str,
                 view: Option<pill_editor_core::GBufferDebugView>| {
                    if add_menu_row(ui, MenuRow::new(label)).clicked() {
                        pending.push(vec![EditorCommand::SetGBufferDebugView { view }]);
                        ui.close();
                    }
                };
            draw_view_choice_row(ui, "Off", None);
            for view in pill_editor_core::GBufferDebugView::ALL {
                let row_label = labels::format_display_label(view.name());
                draw_view_choice_row(ui, &row_label, Some(view));
            }
        });
    });
}
