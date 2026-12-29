//! Applies the document command family: the scene document commands and the
//! preferences.
//!
//! # Responsibilities
//!
//! - Apply the scene document commands (new, open, save, save as), clearing
//!   the unsaved marker when one succeeds.
//! - Apply a preferences change as one read-modify-write of the preferences
//!   file.
//!
//! # Design
//!
//! One `match` over the family's own variants, called from
//! [`EditorCommand::apply_one`](super::EditorCommand); a command of another
//! family hits `unreachable!`. Every successful arm answers
//! [`CommandOutcome::plain()`], because none of these commands can be undone.

// External crates
use pill_core::telemetry::telemetry_target;
use pill_engine::Engine;

// Current crate
use super::CommandOutcome;
use super::*;

/// Applies one document command.
///
/// # Errors
///
/// Returns a message naming the command and the reason when:
///
/// - the preferences file cannot be read or written, a key name is empty, or
///   a dotted key's parent already holds a value that is not a JSON object;
/// - a scene cannot be imported, written or read back, or no guid can be read
///   or made for it;
/// - a save finds no open scene, or the engine has no asset directory,
///   registered asset types or `AssetManager` to write with.
///
/// # Panics
///
/// Panics when `command` belongs to another family; `EditorCommand::apply_one`
/// routes only document commands here.
pub(super) fn apply(
    engine: &mut Engine,
    command: &EditorCommand,
) -> Result<CommandOutcome, String> {
    match command {
        EditorCommand::SetPreferences { values } => {
            // Read the whole file, change only the given keys and write it
            // back, so keys another writer owns (the per-project gizmo entry)
            // survive. Blank text removes the key, so its reader goes back to
            // its own default.
            let directory = crate::layout::layout_directory();
            let mut document = crate::preferences::read_document(&directory)
                .map_err(|message| format!("{command:?}: {message}"))?;
            let mut written_key_count = 0usize;
            for (key, text) in values {
                written_key_count += 1;
                if text.trim().is_empty() {
                    crate::preferences::remove_key(&mut document, key);
                    continue;
                }
                crate::preferences::set_key(
                    &mut document,
                    key,
                    crate::preferences::parse_value(text),
                )
                .map_err(|message| format!("{command:?}: {message}"))?;
            }
            crate::preferences::write_document(&directory, &document)
                .map_err(|message| format!("{command:?}: {message}"))?;
            pill_core::info!(
                target: telemetry_target::EDITOR,
                keys = written_key_count,
                "preferences saved"
            );
            Ok(CommandOutcome::plain())
        }

        EditorCommand::SetProjectSetting {
            directory,
            write_path,
            value,
            local,
        } => {
            let root = std::path::Path::new(directory);
            let before = crate::project_settings::file_text(root, *local)
                .map_err(|message| format!("{command:?}: {message}"))?;
            crate::project_settings::write_setting(root, write_path, value, *local)
                .map_err(|message| format!("{command:?}: {message}"))?;
            pill_core::info!(
                target: telemetry_target::EDITOR,
                setting = write_path.as_str(),
                local = *local,
                "project setting written"
            );
            Ok(CommandOutcome::inverse(
                EditorCommand::RestoreSettingsFile {
                    directory: directory.clone(),
                    texts: vec![(*local, before)],
                },
            ))
        }

        EditorCommand::ResetProjectSetting {
            directory,
            write_path,
            local,
        } => {
            let files: Vec<bool> = match local {
                Some(local) => vec![*local],
                None => vec![false, true],
            };
            let root = std::path::Path::new(directory);
            let mut texts: Vec<(bool, Option<String>)> = Vec::new();
            for file in &files {
                let before = crate::project_settings::file_text(root, *file)
                    .map_err(|message| format!("{command:?}: {message}"))?;
                crate::project_settings::remove_setting_from(root, *file, write_path)
                    .map_err(|message| format!("{command:?}: {message}"))?;
                texts.push((*file, before));
            }
            pill_core::info!(
                target: telemetry_target::EDITOR,
                setting = write_path.as_str(),
                local = local.map(|local| if local { "local" } else { "project" }),
                "project setting reset"
            );
            Ok(CommandOutcome::inverse(
                EditorCommand::RestoreSettingsFile {
                    directory: directory.clone(),
                    texts,
                },
            ))
        }

        EditorCommand::AddBuildTarget {
            directory,
            local,
            frontend,
            name,
        } => {
            let root = std::path::Path::new(directory);
            let before = crate::project_settings::file_text(root, *local)
                .map_err(|message| format!("{command:?}: {message}"))?;
            crate::project_settings::edit_file(root, *local, true, |text| {
                crate::project_settings_file::add_target(text, frontend, name)
            })
            .map_err(|message| format!("{command:?}: {message}"))?;
            pill_core::info!(
                target: telemetry_target::EDITOR,
                frontend = frontend.as_str(),
                target = name.as_str(),
                local = *local,
                "build target added"
            );
            Ok(CommandOutcome::inverse(
                EditorCommand::RestoreSettingsFile {
                    directory: directory.clone(),
                    texts: vec![(*local, before)],
                },
            ))
        }

        EditorCommand::RenameBuildTarget {
            directory,
            local,
            frontend,
            from,
            to,
        } => {
            let root = std::path::Path::new(directory);
            let before = crate::project_settings::file_text(root, *local)
                .map_err(|message| format!("{command:?}: {message}"))?;
            crate::project_settings::edit_file(root, *local, true, |text| {
                crate::project_settings_file::rename_target(text, frontend, from, to)
            })
            .map_err(|message| format!("{command:?}: {message}"))?;
            pill_core::info!(
                target: telemetry_target::EDITOR,
                frontend = frontend.as_str(),
                from = from.as_str(),
                to = to.as_str(),
                local = *local,
                "build target renamed"
            );
            Ok(CommandOutcome::inverse(
                EditorCommand::RestoreSettingsFile {
                    directory: directory.clone(),
                    texts: vec![(*local, before)],
                },
            ))
        }

        EditorCommand::DeleteBuildTarget {
            directory,
            local,
            frontend,
            name,
        } => {
            let root = std::path::Path::new(directory);
            let before = crate::project_settings::file_text(root, *local)
                .map_err(|message| format!("{command:?}: {message}"))?;
            crate::project_settings::edit_file(root, *local, true, |text| {
                crate::project_settings_file::delete_target(text, frontend, name)
            })
            .map_err(|message| format!("{command:?}: {message}"))?;
            pill_core::info!(
                target: telemetry_target::EDITOR,
                frontend = frontend.as_str(),
                target = name.as_str(),
                local = *local,
                "build target deleted"
            );
            Ok(CommandOutcome::inverse(
                EditorCommand::RestoreSettingsFile {
                    directory: directory.clone(),
                    texts: vec![(*local, before)],
                },
            ))
        }

        EditorCommand::SetBuildTargetEmbeddedDeviceConfig {
            directory,
            local,
            frontend,
            name,
            embedded_device,
        } => {
            let path =
                crate::project_settings_file::target_embedded_device_config_path(frontend, name);
            let root = std::path::Path::new(directory);
            let before = crate::project_settings::file_text(root, *local)
                .map_err(|message| format!("{command:?}: {message}"))?;
            crate::project_settings::edit_file(root, *local, true, |text| match embedded_device {
                Some(embedded_device) => {
                    crate::project_settings_file::set_setting(text, path.as_str(), embedded_device)
                }
                None => crate::project_settings_file::remove_setting(text, path.as_str()),
            })
            .map_err(|message| format!("{command:?}: {message}"))?;
            pill_core::info!(
                target: telemetry_target::EDITOR,
                frontend = frontend.as_str(),
                target = name.as_str(),
                embedded_device = embedded_device.as_deref().unwrap_or("-"),
                local = *local,
                "build target embedded device config set"
            );
            Ok(CommandOutcome::inverse(
                EditorCommand::RestoreSettingsFile {
                    directory: directory.clone(),
                    texts: vec![(*local, before)],
                },
            ))
        }

        EditorCommand::RestoreSettingsFile { directory, texts } => {
            let root = std::path::Path::new(directory);
            for (local, text) in texts {
                crate::project_settings::restore_file(root, *local, text)
                    .map_err(|message| format!("{command:?}: {message}"))?;
            }
            pill_core::info!(
                target: telemetry_target::EDITOR,
                files = texts.len(),
                "project settings restored"
            );
            Ok(CommandOutcome::plain())
        }

        EditorCommand::SceneNew => {
            let removed_entity_count = crate::scene_workflow::new_scene(engine);
            pill_core::info!(
                target: telemetry_target::EDITOR,
                entities = removed_entity_count,
                "scene new"
            );
            Ok(CommandOutcome::plain())
        }

        EditorCommand::SceneOpen { path } => {
            crate::scene_workflow::open_scene(engine, path)
                .map_err(|error| format!("{command:?}: {error}"))?;
            Ok(CommandOutcome::plain())
        }

        EditorCommand::SceneSave => {
            crate::scene_workflow::write_scene(engine, None)
                .map_err(|error| format!("{command:?}: {error}"))?;
            Ok(CommandOutcome::plain())
        }

        EditorCommand::SceneSaveAs { path } => {
            let path = crate::scene_workflow::scene_file_name(path);
            crate::scene_workflow::write_scene(engine, Some(&path))
                .map_err(|error| format!("{command:?}: {error}"))?;
            Ok(CommandOutcome::plain())
        }

        other => unreachable!("{:?} is not a document command", other.family()),
    }
}
