//! The Preferences tab: the editor-wide preference rows and the project's
//! gizmo rows.
//!
//! # Responsibilities
//!
//! - `preferences_panel`: draws the Editor, Project and Gizmos sections: the
//!   editor-wide rows, then the project's name, its remembered and active
//!   gizmo settings and the buttons that change the gizmo, then the component
//!   gizmo switches. Each row is the shared stored-value control its field's kind asks
//!   for; a committed change writes its key at once, and a reset removes it.
//! - `gizmo_mode_label` and `gizmo_space_label`: the lowercase names the gizmo
//!   rows show for a mode and for a space.
//!
//! # Design
//!
//! The globs below are absolute paths. A generated patch crate copies this
//! file's top-level `use` lines into a crate of its own, where a `super::`
//! path would have nothing to point at.

// Current crate
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
use pill_editor_shell::shell::*;

/// The section key of the Preferences tab's editor-wide rows.
pub const PREFERENCES_EDITOR_SECTION: &str = "preferences.editor";

/// The section key of the Preferences tab's project rows.
pub const PREFERENCES_PROJECT_SECTION: &str = "preferences.project";

/// The section key of the Preferences tab's component gizmo switches.
pub const PREFERENCES_GIZMOS_SECTION: &str = "preferences.gizmos";

/// Draws the Preferences tab as three collapsible sections: the editor-wide
/// rows, then the project's name, its remembered and active gizmo settings and
/// the buttons that change the gizmo, then one switch per component gizmo.
/// `sections` keeps which of them are folded.
///
/// Each editor-wide row shows the file's value, or its field's fallback when
/// the file has none, in the control its kind asks for. A change is written
/// when it commits (a drag writes once, on release) as a `SetPreferences`
/// batch holding that one key, and the row's reset writes blank text, which
/// removes the key. The gizmo buttons queue the same `SetGizmoTool` commands
/// the shortcuts, the menus and the scripted channel queue.
#[pill_hot_fn]
pub fn preferences_panel(
    ui: &mut egui::Ui,
    snapshot: &EditorSnapshot,
    pending: &mut PendingEditorCommands,
    sections: &mut section::SectionSession,
) {
    let view = &snapshot.preferences;
    egui::ScrollArea::vertical().show(ui, |ui| {
        // Step 1: The editor-wide rows.
        section::draw_section(
            ui,
            sections,
            PREFERENCES_EDITOR_SECTION,
            "Editor",
            Some(icons::Icon::Gear),
            &mut |ui| {
                ui.label(
                    egui::RichText::new(
                        "Preferences file: a change is saved at once; reset puts the default back.",
                    )
                    .weak(),
                );
                for field in preferences::PREFERENCE_FIELDS {
                    let mut row_edit = None;
                    row(ui, field.label, Some(field.label), &mut |ui| {
                        row_edit = value_field::draw_stored_value_row(
                            ui,
                            egui::Id::new(("pill_editor_shell.preference", field.key)),
                            &field.kind,
                            view.text(field.key),
                            view.is_stored(field.key),
                            "Remove the value from the preferences file, so the default applies.",
                        );
                    });
                    // Step 2: Write the committed change, or remove the key on a
                    // reset.
                    let Some(committed_edit) = row_edit else {
                        continue;
                    };
                    let written_text = match committed_edit {
                        value_field::StoredValueEdit::Write(text) => text,
                        value_field::StoredValueEdit::Reset => String::new(),
                    };
                    pill_core::info!(
                        target: telemetry_target::EDITOR,
                        key = field.key,
                        value = written_text.as_str(),
                        "preference applied"
                    );
                    pending.push(vec![EditorCommand::SetPreferences {
                        values: vec![(field.key.to_string(), written_text)],
                    }]);
                }
            },
        );
        // Step 3: The project's name and remembered gizmo, the active gizmo,
        // then the buttons that change it.
        section::draw_section(
            ui,
            sections,
            PREFERENCES_PROJECT_SECTION,
            "Project",
            Some(icons::Icon::FolderOpen),
            &mut |ui| {
                value_row(
                    ui,
                    "project",
                    view.project.as_deref().unwrap_or("(unknown)"),
                );
                if view.project_remembered {
                    value_row(
                        ui,
                        "remembered mode",
                        view.project_gizmo.mode.map_or("(unset)", gizmo_mode_label),
                    );
                    value_row(
                        ui,
                        "remembered space",
                        view.project_gizmo
                            .space
                            .map_or("(unset)", gizmo_space_label),
                    );
                    value_row(
                        ui,
                        "remembered snap",
                        &view
                            .project_gizmo
                            .snap
                            .map_or("(unset)".to_string(), |snap| snap.to_string()),
                    );
                } else {
                    row(ui, "remembered", None, &mut |ui| {
                        ui.weak("none yet - a tool choice is remembered per project.");
                    });
                }
                value_row(ui, "active mode", gizmo_mode_label(snapshot.gizmo.mode));
                value_row(ui, "active space", gizmo_space_label(snapshot.gizmo.space));
                value_row(ui, "active snap", &snapshot.gizmo.snap.to_string());
                row(ui, "gizmo", None, &mut |ui| {
                    let toolbox_state = toolbox::ToolboxState {
                        gizmo: snapshot.gizmo,
                        grid: snapshot.grid_enabled,
                        gizmos: snapshot.gizmos_enabled,
                        frame: snapshot.gizmo_frame.as_deref(),
                        component_tools: &snapshot.component_tools,
                    };
                    for tool_item in toolbox::TOOL_ROWS {
                        let tool_button = icons::IconButton::new(
                            tool_item.icon(&toolbox_state),
                            tool_item.label(&toolbox_state),
                        )
                        .active(tool_item.active(&toolbox_state));
                        if icons::add_icon_button(ui, tool_button).clicked() {
                            pending.push(vec![tool_item.command(&toolbox_state)]);
                        }
                    }
                    // The row is narrow, so the spaces show their short names here
                    // instead of the long labels the viewport menu uses.
                    for space_row in toolbox::SPACE_ROWS {
                        let space_button = icons::IconButton::new(space_row.icon, space_row.short)
                            .active(snapshot.gizmo.space == space_row.space);
                        if icons::add_icon_button(ui, space_button).clicked() {
                            pending.push(vec![toolbox::space_command(space_row.space)]);
                        }
                    }
                    let snap_button = icons::IconButton::new(
                        toolbox::ToolboxItem::Snap.icon(&toolbox_state),
                        toolbox::ToolboxItem::Snap.label(&toolbox_state),
                    )
                    .active(toolbox::ToolboxItem::Snap.active(&toolbox_state));
                    if icons::add_icon_button(ui, snap_button).clicked() {
                        pending.push(vec![toolbox::ToolboxItem::Snap.command(&toolbox_state)]);
                    }
                });
            },
        );
        // Step 4: One switch per registered component gizmo. The choice is a
        // preference, so the executable writes it to the file and applies it
        // again after a reload.
        section::draw_section(
            ui,
            sections,
            PREFERENCES_GIZMOS_SECTION,
            "Gizmos",
            Some(icons::Icon::ArrowsOutCardinal),
            &mut |ui| {
                value_row(
                    ui,
                    "gizmos",
                    if snapshot.gizmos_enabled { "on" } else { "off" },
                );
                if snapshot.gizmo_types.is_empty() {
                    row(ui, "types", None, &mut |ui| {
                        ui.weak("none - no loaded module declares a component gizmo.");
                    });
                    return;
                }
                for gizmo_type in &snapshot.gizmo_types {
                    row(ui, &gizmo_type.type_name, None, &mut |ui| {
                        let mut visible = gizmo_type.visible;
                        if value_field::draw_bool_field(ui, &mut visible).is_some() {
                            pending.push(vec![EditorCommand::SetGizmoTypeVisible {
                                type_name: gizmo_type.type_name.clone(),
                                visible,
                            }]);
                            pill_core::info!(
                                target: telemetry_target::EDITOR,
                                gizmo_type = gizmo_type.type_name.as_str(),
                                visible,
                                "gizmo type row"
                            );
                        }
                    });
                }
            },
        );
    });
}

/// Returns the lowercase name of one gizmo mode, as the Preferences tab's rows
/// show it.
pub fn gizmo_mode_label(mode: GizmoMode) -> &'static str {
    match mode {
        GizmoMode::Translate => "translate",
        GizmoMode::Rotate => "rotate",
        GizmoMode::Scale => "scale",
    }
}

/// Returns the lowercase name of one gizmo space, as the Preferences tab's
/// rows show it.
pub fn gizmo_space_label(space: GizmoSpace) -> &'static str {
    match space {
        GizmoSpace::World => "world",
        GizmoSpace::Local => "local",
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::test_support::*;
    use pill_engine::Engine;

    /// Drawing the Preferences tab queues no command: a row writes only when
    /// a change commits.
    #[test]
    fn drawing_the_preferences_tab_queues_nothing() {
        let engine = Engine::new();
        let snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0, &[], Vec::new());
        let mut pending = PendingEditorCommands::default();
        let context = egui::Context::default();
        style::apply(&context);
        run_pass_with(&context, Vec::new(), &mut |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.set_max_width(420.0);
                preferences_panel(
                    ui,
                    &snapshot,
                    &mut pending,
                    &mut section::SectionSession::default(),
                );
            });
        });
        assert!(pending.batches.is_empty(), "drawing queues nothing");
    }
}
