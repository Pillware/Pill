//! The Project Settings tab: every setting the project and its modules
//! declare, with where each value comes from.
//!
//! # Responsibilities
//!
//! - `project_settings_panel`: draws the picker of the layer an edit writes
//!   to, the Build targets section, then one collapsible section per entry -
//!   the modules the project lists, then `engine`, `host` and `editor` - with
//!   one row per setting: its name, its provenance glyph with a tooltip, and
//!   its value in effect in the shared value control.
//! - `resolve_setting_value_kind`: the control a setting's kind is edited with.
//! - A row's commands: a committed change writes the value to the picked
//!   layer, and its reset removes the key from that layer's file.
//!
//! # Design
//!
//! The values and their sources come from the executable, which resolves them
//! against the schemas the host and the loaded modules declare; the tab only
//! draws them and queues writes. A row shows the value in effect; the value
//! being dragged, or just written, stays on screen only until the file is read
//! again (see `pill_editor_core::value_field`).
//!
//! The globs below are absolute paths. A generated patch crate copies this
//! file's top-level `use` lines into a crate of its own, where a `super::`
//! path would have nothing to point at.

// Current crate
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
use pill_editor_shell::shell::*;

/// The section key of the Project Settings tab's build targets.
pub const PROJECT_SETTINGS_TARGETS_SECTION: &str = "project_settings.build_targets";

/// Draws the Project Settings tab: the layer picker, the Build targets section,
/// the glyph legend, then one collapsible section per entry. `sections` keeps
/// which of them are folded.
#[pill_hot_fn]
pub fn project_settings_panel(
    ui: &mut egui::Ui,
    snapshot: &EditorSnapshot,
    pending: &mut PendingEditorCommands,
    sections: &mut section::SectionSession,
) {
    let icon_metrics = style::icon_metrics();
    let view = &snapshot.project_settings;
    let Some(directory) = view.directory.clone() else {
        ui.vertical_centered(|ui| {
            ui.add_space(style::metrics().empty_message_top);
            ui.strong("No project is open");
            ui.weak("A project's settings are listed once the editor runs one.");
        });
        return;
    };
    egui::ScrollArea::vertical().show(ui, |ui| {
        ui.heading("Project settings");
        ui.label(
            egui::RichText::new(
                "An edit writes the layer picked below, in the project file or in the local override that never commits.",
            )
            .weak(),
        );
        if let Some(refusal) = view.refusal.as_deref() {
            ui.colored_label(ui.visuals().error_fg_color, refusal);
        }
        // Step 1: the layer an edit lands in, picked once for every row.
        let layer = layer_picker(ui, view, directory.as_str());
        // Step 3: the targets the picked file holds, and the controls that add,
        // rename, delete and point one at an embedded device config.
        build_targets_section(ui, view, &layer, directory.as_str(), pending, sections);
        // Step 4: what each glyph means, once, above the rows that use them.
        ui.horizontal_wrapped(|ui| {
            for provenance in [
                project_settings::SettingProvenance::Default,
                project_settings::SettingProvenance::Project,
                project_settings::SettingProvenance::Local,
                project_settings::SettingProvenance::Environment,
                // An embedded device config's and a target's own values carry the name that set
                // them, so these two stand for every row of their kind.
                project_settings::SettingProvenance::EmbeddedDevice("the embedded device".to_string()),
                project_settings::SettingProvenance::Target("the target".to_string()),
            ] {
                ui.label(egui::RichText::new(provenance.icon()).weak());
                kit::tooltip::on_hover_text(
                    ui.label(
                        egui::RichText::new(provenance.glyph().glyph().to_string())
                            .family(egui::FontFamily::Name(icons::FAMILY.into()))
                            .size(icon_metrics.setting),
                    ),
                    provenance.tooltip(pill_engine::ApplyTiming::Startup),
                );
            }
        });
        // Step 5: one section per entry, in the view's own order.
        for entry in view.entries() {
            let off_note = entry_is_off(view, entry).then_some("(off)");
            section::draw_section_with_note(
                ui,
                sections,
                &format!("project_settings.{entry}"),
                entry,
                off_note,
                None,
                &mut |ui| {
                    for row in view.rows_for(entry) {
                        project_setting_row(ui, row, directory.as_str(), &layer, pending);
                    }
                },
            );
        }
    });
}

/// Draws the layer picker and returns the layer an edit lands in.
///
/// The choice lives in egui's temporary memory under the project's own
/// directory, like a row's edited text: a different project starts at its own
/// first layer, and switching tabs drops the choice back to it.
pub fn layer_picker(
    ui: &mut egui::Ui,
    view: &project_settings::ProjectSettingsView,
    directory: &str,
) -> project_settings::SettingsLayerChoice {
    let project_layer =
        project_settings::SettingsLayerChoice::base(project_settings::SettingsFile::Project);
    let selected_id = egui::Id::new(("project_settings_layer", directory));
    let mut selected = ui.data_mut(|data| data.get_temp_mut_or(selected_id, 0usize).to_owned());
    let mut picked = view.layers.get(selected).cloned().unwrap_or(project_layer);
    ui.horizontal(|ui| {
        ui.label("Layer");
        // The picker's button is a field and its list's rows are menu rows.
        style::draw_in_field_style(ui, |ui| {
            egui::ComboBox::from_id_salt(("project_settings_layer_combo", directory))
                .selected_text(picked.picker_label())
                .show_ui(ui, |ui| {
                    style::draw_in_menu_row_style(ui, |ui| {
                        for (index, layer) in view.layers.iter().enumerate() {
                            let layer_label = layer.picker_label();
                            if widgets::record_response(
                                ElementRole::ListRow,
                                Some(layer_label.as_str()),
                                ui.selectable_label(index == selected, layer_label.as_str()),
                            )
                            .clicked()
                            {
                                selected = index;
                                picked = layer.clone();
                            }
                        }
                    });
                });
        });
        ui.weak(format!(
            "An edit writes {} in {}.",
            picked.block_text(),
            picked.file.name()
        ));
    });
    ui.data_mut(|data| data.insert_temp(selected_id, selected));
    picked
}

/// Draws the Build targets section, folded or open as `sections` keeps it,
/// whose body lists the build targets the picked file holds, one block per
/// frontend: one
/// row per target with its embedded device config picker and its rename and delete controls,
/// then a name field that adds another.
///
/// Every control queues a command against the picked layer's file, so the same
/// project file and local override can be edited from here and each edit is a
/// step of its own.
pub fn build_targets_section(
    ui: &mut egui::Ui,
    view: &project_settings::ProjectSettingsView,
    layer: &project_settings::SettingsLayerChoice,
    directory: &str,
    pending: &mut PendingEditorCommands,
    sections: &mut section::SectionSession,
) {
    section::draw_section(
        ui,
        sections,
        PROJECT_SETTINGS_TARGETS_SECTION,
        "Build targets",
        None,
        &mut |ui| draw_build_targets(ui, view, layer, directory, pending),
    );
}

/// Draws the Build targets section's body: per frontend, one row per target
/// and the name field that adds another.
pub fn draw_build_targets(
    ui: &mut egui::Ui,
    view: &project_settings::ProjectSettingsView,
    layer: &project_settings::SettingsLayerChoice,
    directory: &str,
    pending: &mut PendingEditorCommands,
) {
    ui.weak(format!(
        "Add, rename, delete and point a target at an embedded device config, in {}.",
        layer.file.name()
    ));
    for frontend in pill_engine::settings::Frontend::ALL {
        let name = frontend.as_str();
        let targets: Vec<String> = view
            .targets(layer.file, name)
            .into_iter()
            .map(str::to_string)
            .collect();
        ui.horizontal(|ui| {
            ui.label(name);
            if targets.is_empty() {
                ui.weak("no named target");
            }
        });
        for target in targets {
            build_target_row(ui, view, layer, directory, name, target.as_str(), pending);
        }
        add_target_row(ui, layer, directory, name, pending);
    }
}

/// Draws one target: its name, its embedded device config when it is an embedded device target, and the
/// controls that rename and delete it.
pub fn build_target_row(
    ui: &mut egui::Ui,
    view: &project_settings::ProjectSettingsView,
    layer: &project_settings::SettingsLayerChoice,
    directory: &str,
    frontend: &str,
    target: &str,
    pending: &mut PendingEditorCommands,
) {
    let local = layer.file == project_settings::SettingsFile::Local;
    ui.horizontal(|ui| {
        ui.label(format!("  {target}"));
        if frontend == pill_engine::settings::Frontend::EmbeddedDevice.as_str() {
            let current = view
                .target_layer(layer.file, frontend, target)
                .and_then(|layer| layer.embedded_device.clone());
            let mut chosen = current.clone();
            // The picker's button is a field and its list's rows are menu rows.
            style::draw_in_field_style(ui, |ui| {
                egui::ComboBox::from_id_salt((
                    "target_embedded_device_config",
                    directory,
                    layer.file.name(),
                    frontend,
                    target,
                ))
                .selected_text(
                    current
                        .clone()
                        .unwrap_or_else(|| "no embedded device config".to_string()),
                )
                .show_ui(ui, |ui| {
                    style::draw_in_menu_row_style(ui, |ui| {
                        if widgets::record_response(
                            ElementRole::ListRow,
                            Some("no embedded device config"),
                            ui.selectable_label(current.is_none(), "no embedded device config"),
                        )
                        .clicked()
                        {
                            chosen = None;
                        }
                        for embedded_device in &view.embedded_device_configs {
                            if widgets::record_response(
                                ElementRole::ListRow,
                                Some(embedded_device.as_str()),
                                ui.selectable_label(
                                    current.as_deref() == Some(embedded_device.as_str()),
                                    embedded_device,
                                ),
                            )
                            .clicked()
                            {
                                chosen = Some(embedded_device.clone());
                            }
                        }
                    });
                });
            });
            if chosen != current {
                pending.push(vec![EditorCommand::SetBuildTargetEmbeddedDeviceConfig {
                    directory: directory.to_string(),
                    local,
                    frontend: frontend.to_string(),
                    name: target.to_string(),
                    embedded_device: chosen.clone(),
                }]);
            }
            if view.embedded_device_configs.is_empty() {
                ui.weak("no embedded device config folder");
            }
        }
        // The rename buffer starts at the target's own name, so an untouched
        // field asks for nothing.
        let buffer_id = egui::Id::new((
            "target_rename",
            directory,
            layer.file.name(),
            frontend,
            target,
        ));
        let mut buffer =
            ui.data_mut(|data| data.get_temp_mut_or(buffer_id, target.to_string()).clone());
        let rename_field = style::draw_field_text_edit(
            ui,
            egui::TextEdit::singleline(&mut buffer)
                .desired_width(style::metrics().short_text_field_width),
        );
        widgets::record_response(ElementRole::TextField, Some("target name"), rename_field);
        if kit::tooltip::on_hover_text(
            widgets::record_response(
                ElementRole::Button,
                Some("rename"),
                ui.add_enabled(buffer != target, egui::Button::new("rename").small()),
            ),
            "Rename this target, keeping everything inside it.",
        )
        .clicked()
        {
            pending.push(vec![EditorCommand::RenameBuildTarget {
                directory: directory.to_string(),
                local,
                frontend: frontend.to_string(),
                from: target.to_string(),
                to: buffer.clone(),
            }]);
            ui.data_mut(|data| data.remove::<String>(buffer_id));
            return;
        }
        ui.data_mut(|data| data.insert_temp(buffer_id, buffer));
        if kit::tooltip::on_hover_text(
            widgets::record_response(
                ElementRole::Button,
                Some("delete"),
                ui.small_button("delete"),
            ),
            "Delete this target, with the comment above it.",
        )
        .clicked()
        {
            pending.push(vec![EditorCommand::DeleteBuildTarget {
                directory: directory.to_string(),
                local,
                frontend: frontend.to_string(),
                name: target.to_string(),
            }]);
        }
    });
}

/// Draws the name field that adds a target to `frontend`.
pub fn add_target_row(
    ui: &mut egui::Ui,
    layer: &project_settings::SettingsLayerChoice,
    directory: &str,
    frontend: &str,
    pending: &mut PendingEditorCommands,
) {
    let buffer_id = egui::Id::new(("target_add", directory, layer.file.name(), frontend));
    ui.horizontal(|ui| {
        ui.label("  new");
        let mut buffer = ui.data_mut(|data| data.get_temp_mut_or_default::<String>(buffer_id).clone());
        let add_field = style::draw_field_text_edit(
            ui,
            egui::TextEdit::singleline(&mut buffer)
                .desired_width(style::metrics().short_text_field_width),
        );
        widgets::record_response(ElementRole::TextField, Some("new target"), add_field);
        if kit::tooltip::on_hover_text(
            widgets::record_response(
                ElementRole::Button,
                Some("add"),
                ui.add_enabled(!buffer.trim().is_empty(), egui::Button::new("add").small()),
            ),
            "Add a target with nothing in it: it uses the frontend's shared settings until a row writes into it.",
        )
        .clicked()
        {
            pending.push(vec![EditorCommand::AddBuildTarget {
                directory: directory.to_string(),
                local: layer.file == project_settings::SettingsFile::Local,
                frontend: frontend.to_string(),
                name: buffer.trim().to_string(),
            }]);
            buffer.clear();
        }
        ui.data_mut(|data| data.insert_temp(buffer_id, buffer));
    });
}

/// Draws one setting's row: its name, then its provenance glyph and its value
/// in the shared stored-value control its kind asks for, with a reset.
///
/// A committed change writes the value into the picked layer, and the reset
/// removes the key from that layer's file. A value only the embedded device
/// config may state is shown, not edited: a file that wrote it would invent
/// hardware.
pub fn project_setting_row(
    ui: &mut egui::Ui,
    row: &project_settings::ProjectSettingRow,
    directory: &str,
    layer: &project_settings::SettingsLayerChoice,
    pending: &mut PendingEditorCommands,
) {
    let icon_metrics = style::icon_metrics();
    let kind = resolve_setting_value_kind(row);
    let mut edit = None;
    let tooltip = row.tooltip();
    pill_editor_shell::shell::row(ui, row.label(), Some(tooltip.as_str()), &mut |ui| {
        kit::tooltip::on_hover_text(
            ui.label(
                egui::RichText::new(row.provenance.glyph().glyph().to_string())
                    .family(egui::FontFamily::Name(icons::FAMILY.into()))
                    .size(icon_metrics.setting),
            ),
            tooltip.as_str(),
        );
        if row.embedded_device_only {
            ui.label(row.effective_text.as_str());
            ui.weak("embedded device only");
            return;
        }
        edit = value_field::draw_stored_value_row(
            ui,
            egui::Id::new(("pill_editor_shell.project_setting", row.full_path.as_str())),
            &kind,
            row.effective_text.as_str(),
            row.project_text.is_some() || row.local_text.is_some(),
            &format!(
                "Remove the key from {} in {}.",
                layer.block_text(),
                layer.file.name()
            ),
        );
    });
    match edit {
        Some(value_field::StoredValueEdit::Write(text)) => {
            queue_write(pending, row, directory, text.as_str(), layer);
        }
        Some(value_field::StoredValueEdit::Reset) => {
            pending.push(vec![EditorCommand::ResetProjectSetting {
                directory: directory.to_string(),
                write_path: layer.write_path(row.full_path.as_str()),
                local: Some(layer.file == project_settings::SettingsFile::Local),
            }]);
        }
        // Project settings have no live preview; a held drag only shows its
        // draft in the control until release writes it.
        Some(value_field::StoredValueEdit::Preview(_)) | None => {}
    }
}

/// Returns the control a setting's value is edited with: a checkbox for a
/// switch, a number kept inside the declared bounds, and a text field for
/// text, lists and tables, which are written as their text.
pub fn resolve_setting_value_kind(
    row: &project_settings::ProjectSettingRow,
) -> value_field::ValueKind {
    use value_field::{NumberShape, ValueKind};
    match row.kind {
        pill_engine::SettingKind::Bool => ValueKind::Bool,
        pill_engine::SettingKind::Integer => {
            ValueKind::Number(NumberShape::WHOLE.with_bounds(row.minimum, row.maximum))
        }
        pill_engine::SettingKind::Float => {
            ValueKind::Number(NumberShape::FRACTIONAL.with_bounds(row.minimum, row.maximum))
        }
        pill_engine::SettingKind::Text
        | pill_engine::SettingKind::List
        | pill_engine::SettingKind::Table => ValueKind::Text,
    }
}

/// Queues one write into the chosen layer, and reports what it will do in the
/// log.
pub fn queue_write(
    pending: &mut PendingEditorCommands,
    row: &project_settings::ProjectSettingRow,
    directory: &str,
    value: &str,
    layer: &project_settings::SettingsLayerChoice,
) {
    pending.push(vec![EditorCommand::SetProjectSetting {
        directory: directory.to_string(),
        write_path: layer.write_path(row.full_path.as_str()),
        value: value.to_string(),
        local: layer.file == project_settings::SettingsFile::Local,
    }]);
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        setting = row.full_path.as_str(),
        layer = layer.picker_label().as_str(),
        "project setting edit queued"
    );
}

/// Whether the entry's own `enabled` row reads off, which is what the section
/// header's `(off)` note marks.
pub fn entry_is_off(view: &project_settings::ProjectSettingsView, entry: &str) -> bool {
    view.rows_for(entry)
        .find(|row| row.path == pill_engine::ENABLED_KEY)
        .is_some_and(|row| row.effective_text == "off" || row.effective_text == "false")
}
