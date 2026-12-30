//! The Preferences tab: the editor-wide preference rows and the project's
//! gizmo rows.
//!
//! # Responsibilities
//!
//! - `preferences_panel`: draws the Editor, Project and Gizmos sections. The
//!   Editor section has one row per editor-wide preference, in the shared
//!   stored-value control its field's kind asks for: a committed change
//!   writes its key at once, and a reset removes it. The Project section
//!   shows the project's name, its remembered and active gizmo settings and
//!   the buttons that change the gizmo. The Gizmos section has one switch
//!   per registered component gizmo.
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
/// `section_session` keeps which of them are folded.
///
/// Each editor-wide row shows the file's value, or its field's fallback when
/// the file has none, in the control its kind asks for. A change is written
/// when it commits (a drag writes once, on release) as a `SetPreferences`
/// batch holding that one key, and the row's reset writes blank text, which
/// removes the key. The gizmo buttons queue the same `SetGizmoSettings` commands
/// the shortcuts, the menus and the scripted channel queue.
#[pill_hot_fn]
pub fn draw_preferences_panel(
    ui: &mut egui::Ui,
    editor_snapshot: &EditorSnapshot,
    pending_editor_commands: &mut PendingEditorCommands,
    section_session: &mut section::SectionSession,
) {
    let preferences_view = &editor_snapshot.preferences;
    egui::ScrollArea::vertical().show(ui, |ui| {
        // Step 1: The editor-wide rows.
        section::draw_section(
            ui,
            section_session,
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
                    let label_tooltip = if field.needs_restart {
                        format!("{} (takes effect after a restart)", field.label)
                    } else {
                        field.label.to_owned()
                    };
                    draw_row(ui, field.label, Some(&label_tooltip), &mut |ui| {
                        row_edit = value_field::draw_stored_value_row(
                            ui,
                            egui::Id::new(("pill_editor_shell.preference", field.key)),
                            &field.kind,
                            preferences_view.find_row_text(field.key),
                            preferences_view.is_stored(field.key),
                            "Remove the value from the preferences file, so the default applies.",
                            field.needs_restart.then(|| tag::Tag::new("Restart")),
                        );
                    });
                    // Step 2: Preview the value while a drag is held, write the
                    // committed change, or remove the key on a reset.
                    let Some(row_edit) = row_edit else {
                        continue;
                    };
                    match row_edit {
                        value_field::StoredValueEdit::Preview(text) => {
                            pending_editor_commands
                                .push_preference_preview(field.key.to_string(), text);
                        }
                        value_field::StoredValueEdit::Write(text) => {
                            pill_core::debug!(
                                target: telemetry_target::EDITOR,
                                key = field.key,
                                value = text.as_str(),
                                "preference applied"
                            );
                            pending_editor_commands.push(vec![EditorCommand::SetPreferences {
                                values: vec![(field.key.to_string(), text)],
                            }]);
                        }
                        value_field::StoredValueEdit::Reset => {
                            pill_core::debug!(
                                target: telemetry_target::EDITOR,
                                key = field.key,
                                value = "",
                                "preference applied"
                            );
                            pending_editor_commands.push(vec![EditorCommand::SetPreferences {
                                values: vec![(field.key.to_string(), String::new())],
                            }]);
                        }
                    }
                }
            },
        );
        // Step 3: The project's name and remembered gizmo, the active gizmo,
        // then the buttons that change it.
        section::draw_section(
            ui,
            section_session,
            PREFERENCES_PROJECT_SECTION,
            "Project",
            Some(icons::Icon::FolderOpen),
            &mut |ui| {
                draw_value_row(
                    ui,
                    "project",
                    preferences_view
                        .project_name
                        .as_deref()
                        .unwrap_or("(unknown)"),
                );
                if preferences_view.project_remembered {
                    draw_value_row(
                        ui,
                        "remembered mode",
                        preferences_view
                            .project_gizmo_preferences
                            .mode
                            .map_or("(unset)", gizmo_mode_label),
                    );
                    draw_value_row(
                        ui,
                        "remembered space",
                        preferences_view
                            .project_gizmo_preferences
                            .space
                            .map_or("(unset)", gizmo_space_label),
                    );
                    draw_value_row(
                        ui,
                        "remembered grid snap",
                        &format_snap_flag(preferences_view.project_gizmo_preferences.snap_grid),
                    );
                    draw_value_row(
                        ui,
                        "remembered angle snap",
                        &format_snap_flag(preferences_view.project_gizmo_preferences.snap_angle),
                    );
                } else {
                    draw_row(ui, "remembered", None, &mut |ui| {
                        ui.weak("none yet - a tool choice is remembered per project.");
                    });
                }
                draw_value_row(
                    ui,
                    "active mode",
                    gizmo_mode_label(editor_snapshot.gizmo.mode),
                );
                draw_value_row(
                    ui,
                    "active space",
                    gizmo_space_label(editor_snapshot.gizmo.space),
                );
                draw_value_row(
                    ui,
                    "active grid snap",
                    &editor_snapshot.gizmo.snap_grid.to_string(),
                );
                draw_value_row(
                    ui,
                    "active angle snap",
                    &editor_snapshot.gizmo.snap_angle.to_string(),
                );
                draw_row(ui, "gizmo", None, &mut |ui| {
                    let controls_state = gizmo_controls::GizmoControlsState {
                        gizmo_settings: editor_snapshot.gizmo,
                        is_grid_visible: editor_snapshot.viewport.is_grid_visible(),
                        grid_colour: editor_snapshot.viewport.grid_colour,
                        tool_frame_name: editor_snapshot.gizmo_frame.as_deref(),
                        component_tools: &editor_snapshot.component_tools,
                    };
                    for tool_row in gizmo_controls::TOOL_ROWS {
                        let tool_button = icons::IconButton::new(
                            tool_row.icon(&controls_state),
                            tool_row.label(&controls_state),
                        )
                        .active(tool_row.is_active(&controls_state));
                        if icons::add_icon_button(ui, tool_button).clicked() {
                            pending_editor_commands
                                .push(vec![tool_row.build_command(&controls_state)]);
                        }
                    }
                    // The row is narrow, so the spaces show their short names here
                    // instead of the long labels the viewport menu uses.
                    for space_row in gizmo_controls::SPACE_ROWS {
                        let space_button =
                            icons::IconButton::new(space_row.icon, space_row.short_label)
                                .active(editor_snapshot.gizmo.space == space_row.space);
                        if icons::add_icon_button(ui, space_button).clicked() {
                            pending_editor_commands
                                .push(vec![gizmo_controls::build_space_command(space_row.space)]);
                        }
                    }
                    let snap_button = icons::IconButton::new(
                        gizmo_controls::GizmoControl::Snap.icon(&controls_state),
                        gizmo_controls::GizmoControl::Snap.label(&controls_state),
                    )
                    .active(gizmo_controls::GizmoControl::Snap.is_active(&controls_state));
                    if icons::add_icon_button(ui, snap_button).clicked() {
                        pending_editor_commands.push(vec![
                            gizmo_controls::GizmoControl::Snap.build_command(&controls_state)
                        ]);
                    }
                });
            },
        );
        // Step 4: One switch per registered component gizmo. The choice is a
        // preference, so the executable writes it to the file and applies it
        // again after a reload.
        section::draw_section(
            ui,
            section_session,
            PREFERENCES_GIZMOS_SECTION,
            "Gizmos",
            Some(icons::Icon::ArrowsOutCardinal),
            &mut |ui| {
                draw_value_row(
                    ui,
                    "gizmos",
                    if editor_snapshot.gizmos_enabled {
                        "on"
                    } else {
                        "off"
                    },
                );
                if editor_snapshot.gizmo_types.is_empty() {
                    draw_row(ui, "types", None, &mut |ui| {
                        ui.weak("none - no loaded module declares a component gizmo.");
                    });
                    return;
                }
                for gizmo_type in &editor_snapshot.gizmo_types {
                    draw_row(ui, &gizmo_type.type_name, None, &mut |ui| {
                        let mut visible = gizmo_type.visible;
                        if switch::add_switch(ui, &mut visible).changed() {
                            pending_editor_commands.push(vec![
                                EditorCommand::SetGizmoTypeVisible {
                                    type_name: gizmo_type.type_name.clone(),
                                    visible,
                                },
                            ]);
                            pill_core::debug!(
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

/// Returns the text a remembered snapping flag shows: its value, or `(unset)`
/// when the preferences file never saved it.
pub fn format_snap_flag(snap_state: Option<bool>) -> String {
    match snap_state {
        Some(snap_value) => snap_value.to_string(),
        None => "(unset)".to_string(),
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
        let editor_snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        let mut pending_editor_commands = PendingEditorCommands::default();
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        run_pass_with(&egui_context, Vec::new(), &mut |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.set_max_width(420.0);
                draw_preferences_panel(
                    ui,
                    &editor_snapshot,
                    &mut pending_editor_commands,
                    &mut section::SectionSession::default(),
                );
            });
        });
        assert!(
            pending_editor_commands.batches.is_empty(),
            "drawing queues nothing"
        );
    }

    /// A Preferences tab draws every row of the tab in one label column, fitted
    /// to the widest label the tab drew, so the controls keep the rest of a
    /// wide panel.
    #[test]
    fn a_wide_preferences_panel_fits_its_labels() {
        let row_metrics = style::editor_metrics();
        const PANEL_WIDTH: f32 = 900.0;
        let engine = Engine::new();
        let editor_snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        let mut pending_editor_commands = PendingEditorCommands::default();
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut draw_tab = |egui_context: &egui::Context| {
            run_pass_with(egui_context, Vec::new(), &mut |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.set_max_width(PANEL_WIDTH);
                    begin_panel_rows(ui, "preferences_test");
                    draw_preferences_panel(
                        ui,
                        &editor_snapshot,
                        &mut pending_editor_commands,
                        &mut section::SectionSession::default(),
                    );
                    end_panel_rows(ui);
                });
            });
        };
        draw_tab(&egui_context);
        let mut editor_ui_debugger = EditorUiDebugger::default();
        editor_ui_debugger.set_enabled(true);
        begin_pass(&editor_ui_debugger);
        draw_tab(&egui_context);
        end_pass(&mut editor_ui_debugger);

        let recorded_labels: Vec<(&str, egui::Rect)> = editor_ui_debugger
            .elements
            .iter()
            .filter(|recorded| recorded.role == ElementRole::LabelCell)
            .filter_map(|recorded| {
                recorded
                    .label
                    .as_deref()
                    .map(|label| (label, recorded.rect))
            })
            .collect();
        assert!(!recorded_labels.is_empty(), "the tab drew no label cell");
        let label_column_width = recorded_labels[0].1.width();
        for (label, rect) in &recorded_labels {
            assert!(
                (rect.width() - label_column_width).abs() < 0.01,
                "the row {label:?} drew a {}-point label column, the tab's first row {label_column_width}",
                rect.width()
            );
        }
        let widest_label_width = recorded_labels
            .iter()
            .map(|(label, _)| measure_label_text_width(&egui_context, label))
            .fold(0.0_f32, f32::max);
        assert!(
            label_column_width >= widest_label_width + row_metrics.row_label_padding_left,
            "the widest label does not fit the column: {widest_label_width} in {label_column_width}"
        );
        assert!(
            label_column_width <= PANEL_WIDTH * row_metrics.label_column_max_fraction + 0.5,
            "the label column takes {label_column_width} of a {PANEL_WIDTH}-point panel"
        );
        assert!(
            label_column_width < row_metrics.label_column_max_width,
            "the column takes the {}-point cap instead of fitting the tab's labels: {label_column_width}",
            row_metrics.label_column_max_width
        );
    }

    /// The width the editor theme lays `label` out at, in points.
    fn measure_label_text_width(egui_context: &egui::Context, label: &str) -> f32 {
        let mut text_width = 0.0;
        run_pass_with(egui_context, Vec::new(), &mut |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let font = ui.style().text_styles[&egui::TextStyle::Body].clone();
                text_width = ui
                    .painter()
                    .layout_no_wrap(label.to_owned(), font, style::text_muted())
                    .size()
                    .x;
            });
        });
        text_width
    }
}
