//! The context menus the tabs open.
//!
//! # Responsibilities
//!
//! - [`context_menu`] and [`log_context_menu`]: open a panel's context menu and
//!   claim its rectangle, so a click on it never reaches the scene behind it.
//! - The scene viewport's menu: the gizmo tools, snapping, the two spaces
//!   and the scene grid.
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
/// Public because the dock's tab bar logs through it directly: the dock
/// reports a tab right-click from a hook that carries no [`context_menu`]
/// response.
pub fn log_context_menu(area: &str) {
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        area,
        "context menu"
    );
}

/// Opens a panel's context menu on a secondary click.
///
/// The area is logged once per click, so a suite can see whose menu opened,
/// and `contents` builds the items. While the menu is open, its rectangle joins
/// the frame's overlay regions.
///
/// Every panel that has a menu goes through here - the scene viewport, the
/// Entities rows and strip, the Inspector's headings and strip, the Assets
/// rows, tiles and strip - so no panel can forget to mark its menu. The dock's
/// tab bar is the exception: it logs through [`log_context_menu`] and marks the
/// menu it draws itself. The menu and its submenus are drawn with the editor's
/// menu style.
pub fn context_menu(
    area: &str,
    response: &egui::Response,
    regions: &mut Vec<ShellRect>,
    contents: &mut dyn FnMut(&mut egui::Ui),
) {
    // Step 1: log the click that opened the menu, then let the surface build
    // the items.
    if response.secondary_clicked() {
        log_context_menu(area);
    }
    let opened = egui::Popup::context_menu(response)
        .style(style::apply_editor_menu_style)
        .show(|ui| contents(ui));
    // Step 2: claim the open menu's rectangle for the UI.
    mark_menu_region(opened, regions);
}

/// Draws the component menu. When `current` names the heading's component, a
/// Remove row detaches it. The Add Component submenu lists every registered
/// component marked addable that the entity does not carry. Both picks go
/// through the shared `inspector` builders and are labelled `add {short}` /
/// `remove {short}`. The commands modules placed in this component's menu come
/// last, with the entity and component as their target.
pub fn component_menu_items(
    ui: &mut egui::Ui,
    snapshot: &EditorSnapshot,
    detail: &EntityDetail,
    current: Option<&str>,
    pending: &mut PendingEditorCommands,
    placements: &mut PlacementHost<'_>,
) {
    // Step 1: the Remove row, when the menu was opened on a component heading.
    if let Some(component) = current {
        let label = format!("Remove {}", inspector::short_component_name(component));
        if icons::add_icon_button(ui, icons::IconButton::new(icons::Icon::MinusCircle, &label))
            .clicked()
        {
            let (command, label) = inspector::component_remove(detail.entity, component);
            pending.push_recorded(vec![command], label, None);
            ui.close();
        }
        ui.separator();
    }
    // Step 2: the Add Component submenu.
    ui.menu_button(
        icons::rich(icons::Icon::PlusCircle, "Add Component"),
        |ui| {
            // This is the same list the Inspector's Add popup shows. Both call
            // `addable_components`, so a single rule decides what can be added.
            // The menu and the popup cannot disagree about a component the
            // entity already carries.
            for type_name in addable_components(snapshot, detail) {
                let short = inspector::short_component_name(type_name);
                if icons::add_icon_button(
                    ui,
                    icons::IconButton::new(icons::Icon::PlusCircle, short),
                )
                .clicked()
                {
                    let (command, label) = inspector::component_add(detail.entity, type_name);
                    pending.push_recorded(vec![command], label, None);
                    ui.close();
                }
            }
        },
    );
    // Step 3: the commands modules placed in this component's menu.
    if let Some(component) = current {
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

/// Draws the scene viewport's context menu: the three transform tools,
/// snapping, the two spaces and the scene grid. A row shows as active when the
/// snapshot's settings say so. A click queues a `SetGizmoTool` edit for a tool,
/// a space or snapping, and a `SetPreferences` edit for the grid, which writes
/// the grid colour's alpha.
#[pill_hot_fn]
pub fn scene_context_menu(viewer: &mut EditorPanelViewer<'_>, ui: &mut egui::Ui) {
    let settings = viewer.snapshot.gizmo;
    let controls = gizmo_controls::GizmoControlsState {
        gizmo: settings,
        grid: viewer.snapshot.viewport.is_grid_visible(),
        grid_colour: viewer.snapshot.viewport.grid_colour,
        frame: viewer.snapshot.gizmo_frame.as_deref(),
        component_tools: &viewer.snapshot.component_tools,
    };
    let pending = &mut viewer.pending;
    let element_menu = viewer.snapshot.element_menu.clone();
    let response = ui.allocate_response(ui.available_size_before_wrap(), egui::Sense::click());
    context_menu("scene", &response, &mut viewer.overlay_regions, &mut |ui| {
        // Step 0: the rows the active tool adds for the element selection,
        // before the editor's own rows: they act on the elements the menu was
        // opened over. A row queues the same `RunElementMenu` request the
        // scripted channel's `element menu` does, and the frame boundary asks
        // the tool what it means.
        if !element_menu.is_empty() {
            for entry in &element_menu {
                // The circled plus is the editor's "add something" mark, which
                // reads correctly for the tool rows a suite drives; a tool
                // that wants its own face can grow one when the menu reports
                // icons.
                if icons::add_icon_button(
                    ui,
                    icons::IconButton::new(icons::Icon::PlusCircle, &entry.label),
                )
                .clicked()
                {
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
            ui.separator();
        }
        // Step 1: the three tool rows. They come from the shared control list,
        // so a row here and on the panel share their icon, their active state
        // and the command a click queues. Each label comes from `menu_label`,
        // which holds the menu's own wording where it differs.
        for control in gizmo_controls::TOOL_ROWS {
            let button =
                icons::IconButton::new(control.icon(&controls), control.menu_label(&controls))
                    .active(control.active(&controls));
            if icons::add_icon_button(ui, button).clicked() {
                pending.push(vec![control.command(&controls)]);
                ui.close();
            }
        }
        ui.separator();
        // Step 2: the snapping row.
        let snapping = icons::IconButton::new(
            gizmo_controls::GizmoControl::Snap.icon(&controls),
            gizmo_controls::GizmoControl::Snap.menu_label(&controls),
        )
        .active(gizmo_controls::GizmoControl::Snap.active(&controls));
        if icons::add_icon_button(ui, snapping).clicked() {
            pending.push(vec![gizmo_controls::GizmoControl::Snap.command(&controls)]);
            ui.close();
        }
        // Step 3: the two space rows.
        for row in gizmo_controls::SPACE_ROWS {
            let button =
                icons::IconButton::new(row.icon, row.menu).active(settings.space == row.space);
            if icons::add_icon_button(ui, button).clicked() {
                pending.push(vec![gizmo_controls::space_command(row.space)]);
                ui.close();
            }
        }
        ui.separator();
        // Step 4: the scene grid's switch.
        let grid = icons::IconButton::new(
            gizmo_controls::GizmoControl::Grid.icon(&controls),
            gizmo_controls::GizmoControl::Grid.menu_label(&controls),
        )
        .active(gizmo_controls::GizmoControl::Grid.active(&controls));
        if icons::add_icon_button(ui, grid).clicked() {
            pending.push(vec![gizmo_controls::GizmoControl::Grid.command(&controls)]);
            ui.close();
        }
        ui.separator();
        // Step 5: the G-buffer debug channel submenu. The editor's scene
        // views show one channel at a time; Off returns the normal picture.
        ui.menu_button("G-Buffer", |ui| {
            let mut choose =
                |ui: &mut egui::Ui,
                 label: &str,
                 view: Option<pill_editor_core::GBufferDebugView>| {
                    if widgets::record_response(ElementRole::Button, Some(label), ui.button(label))
                        .clicked()
                    {
                        pending.push(vec![EditorCommand::SetGBufferDebugView { view }]);
                        ui.close();
                    }
                };
            choose(ui, "Off", None);
            for view in pill_editor_core::GBufferDebugView::ALL {
                choose(ui, view.name(), Some(view));
            }
        });
    });
}
