//! Applies the document command family: the scene document commands, the
//! editor settings and the project settings files.
//!
//! # Responsibilities
//!
//! - Apply the scene document commands (new, open, save, save as), clearing
//!   the unsaved marker when one succeeds.
//! - Apply an editor settings change as one read-modify-write of the editor settings
//!   file.
//! - Apply the project settings edits (one setting, a reset, and the build
//!   targets), each answering with the `RestoreSettingsFiles` inverse that
//!   puts the edited files back.
//!
//! # Design
//!
//! One `match` over the family's own variants, called from
//! [`EditorCommand::apply_one`](super::EditorCommand); a command of another
//! family hits `unreachable!`. The editor settings and scene commands answer
//! [`CommandOutcome::plain()`], because they cannot be undone; every project
//! settings edit answers with a [`CommandOutcome`] that carries its inverse.

// External crates
use pill_core::telemetry::telemetry_target;
use pill_engine::Engine;

// Current crate
use super::CommandOutcome;
use super::*;
use crate::scene_workflow::ChangedFilePolicy;

/// Applies one document command.
///
/// # Errors
///
/// Returns a message naming the command and the reason when:
///
/// - the editor settings file cannot be read or written, a key name is empty, or
///   a dotted key's parent already holds a value that is not a JSON object;
/// - a project settings file cannot be read, written or removed, or an edit to
///   its text is refused: a malformed setting path, a name that cannot be a
///   key, a target that does not exist or one that already exists;
/// - a scene cannot be imported, written or read back, or no guid can be read
///   or made for it;
/// - a save finds no open scene, or the engine has no asset directory,
///   registered asset types or `AssetManager` to write with;
/// - a save finds that the scene's file changed outside the editor;
/// - a recovery is accepted or declined while no scene is offered.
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
        EditorCommand::SetEditorSettings { values } => {
            // Read the whole file, change only the given keys and write it
            // back, so keys another writer owns (the per-project gizmo entry)
            // survive. Blank text removes the key, so its reader goes back to
            // its own default.
            let layout_directory = crate::layout::layout_directory();
            let mut editor_settings_document =
                crate::editor_settings::read_document(&layout_directory)
                    .map_err(|message| format!("{command:?}: {message}"))?;
            let mut written_key_count = 0usize;
            for (key, text) in values {
                written_key_count += 1;
                if text.trim().is_empty() {
                    crate::editor_settings::remove_key(&mut editor_settings_document, key);
                    continue;
                }
                crate::editor_settings::set_key(
                    &mut editor_settings_document,
                    key,
                    crate::editor_settings::parse_editor_setting_value(text),
                )
                .map_err(|message| format!("{command:?}: {message}"))?;
            }
            crate::editor_settings::write_document(&layout_directory, &editor_settings_document)
                .map_err(|message| format!("{command:?}: {message}"))?;
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                keys = written_key_count,
                "editor settings saved"
            );
            Ok(CommandOutcome::plain())
        }

        EditorCommand::SetProjectSetting {
            directory,
            write_path,
            value,
            local,
        } => {
            let project_directory = std::path::Path::new(directory);
            let previous_file_text =
                crate::project_settings::read_file_if_present(project_directory, *local)
                    .map_err(|message| format!("{command:?}: {message}"))?;
            crate::project_settings::write_setting(project_directory, write_path, value, *local)
                .map_err(|message| format!("{command:?}: {message}"))?;
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                setting = write_path.as_str(),
                local = *local,
                "project setting written"
            );
            Ok(CommandOutcome::with_inverse(
                EditorCommand::RestoreSettingsFiles {
                    directory: directory.clone(),
                    texts: vec![(*local, previous_file_text)],
                },
            ))
        }

        EditorCommand::ResetProjectSetting {
            directory,
            write_path,
            local,
        } => {
            let local_file_flags: Vec<bool> = match local {
                Some(local) => vec![*local],
                None => vec![false, true],
            };
            let project_directory = std::path::Path::new(directory);
            let mut texts: Vec<(bool, Option<String>)> = Vec::new();
            for is_local in &local_file_flags {
                let previous_file_text =
                    crate::project_settings::read_file_if_present(project_directory, *is_local)
                        .map_err(|message| format!("{command:?}: {message}"))?;
                crate::project_settings::remove_setting_from_file(
                    project_directory,
                    *is_local,
                    write_path,
                )
                .map_err(|message| format!("{command:?}: {message}"))?;
                texts.push((*is_local, previous_file_text));
            }
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                setting = write_path.as_str(),
                local = local.map(|local| if local { "local" } else { "project" }),
                "project setting reset"
            );
            Ok(CommandOutcome::with_inverse(
                EditorCommand::RestoreSettingsFiles {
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
            let project_directory = std::path::Path::new(directory);
            let previous_file_text =
                crate::project_settings::read_file_if_present(project_directory, *local)
                    .map_err(|message| format!("{command:?}: {message}"))?;
            crate::project_settings::edit_file(project_directory, *local, true, |text| {
                crate::project_settings_file::add_target(text, frontend, name)
            })
            .map_err(|message| format!("{command:?}: {message}"))?;
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                frontend = frontend.as_str(),
                target = name.as_str(),
                local = *local,
                "build target added"
            );
            Ok(CommandOutcome::with_inverse(
                EditorCommand::RestoreSettingsFiles {
                    directory: directory.clone(),
                    texts: vec![(*local, previous_file_text)],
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
            let project_directory = std::path::Path::new(directory);
            let previous_file_text =
                crate::project_settings::read_file_if_present(project_directory, *local)
                    .map_err(|message| format!("{command:?}: {message}"))?;
            crate::project_settings::edit_file(project_directory, *local, true, |text| {
                crate::project_settings_file::rename_target(text, frontend, from, to)
            })
            .map_err(|message| format!("{command:?}: {message}"))?;
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                frontend = frontend.as_str(),
                from = from.as_str(),
                to = to.as_str(),
                local = *local,
                "build target renamed"
            );
            Ok(CommandOutcome::with_inverse(
                EditorCommand::RestoreSettingsFiles {
                    directory: directory.clone(),
                    texts: vec![(*local, previous_file_text)],
                },
            ))
        }

        EditorCommand::DeleteBuildTarget {
            directory,
            local,
            frontend,
            name,
        } => {
            let project_directory = std::path::Path::new(directory);
            let previous_file_text =
                crate::project_settings::read_file_if_present(project_directory, *local)
                    .map_err(|message| format!("{command:?}: {message}"))?;
            crate::project_settings::edit_file(project_directory, *local, true, |text| {
                crate::project_settings_file::delete_target(text, frontend, name)
            })
            .map_err(|message| format!("{command:?}: {message}"))?;
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                frontend = frontend.as_str(),
                target = name.as_str(),
                local = *local,
                "build target deleted"
            );
            Ok(CommandOutcome::with_inverse(
                EditorCommand::RestoreSettingsFiles {
                    directory: directory.clone(),
                    texts: vec![(*local, previous_file_text)],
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
            let dotted_path =
                crate::project_settings_file::build_target_embedded_device_setting_path(
                    frontend, name,
                );
            let project_directory = std::path::Path::new(directory);
            let previous_file_text =
                crate::project_settings::read_file_if_present(project_directory, *local)
                    .map_err(|message| format!("{command:?}: {message}"))?;
            crate::project_settings::edit_file(project_directory, *local, true, |text| {
                match embedded_device {
                    Some(embedded_device) => crate::project_settings_file::set_setting(
                        text,
                        dotted_path.as_str(),
                        embedded_device,
                    ),
                    None => {
                        crate::project_settings_file::remove_setting(text, dotted_path.as_str())
                    }
                }
            })
            .map_err(|message| format!("{command:?}: {message}"))?;
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                frontend = frontend.as_str(),
                target = name.as_str(),
                embedded_device = embedded_device.as_deref().unwrap_or("-"),
                local = *local,
                "build target embedded device config set"
            );
            Ok(CommandOutcome::with_inverse(
                EditorCommand::RestoreSettingsFiles {
                    directory: directory.clone(),
                    texts: vec![(*local, previous_file_text)],
                },
            ))
        }

        EditorCommand::RestoreSettingsFiles { directory, texts } => {
            let project_directory = std::path::Path::new(directory);
            for (local, text) in texts {
                crate::project_settings::restore_file(project_directory, *local, text)
                    .map_err(|message| format!("{command:?}: {message}"))?;
            }
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                files = texts.len(),
                "project settings restored"
            );
            Ok(CommandOutcome::plain())
        }

        EditorCommand::SceneNew => {
            let removed_entity_count = crate::scene_workflow::start_new_scene(engine);
            pill_core::debug!(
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
            crate::scene_workflow::write_scene(engine, None, ChangedFilePolicy::Ask)
                .map_err(|error| format!("{command:?}: {error}"))?;
            Ok(CommandOutcome::plain())
        }

        EditorCommand::SceneReplaceFile => {
            crate::scene_workflow::write_scene(engine, None, ChangedFilePolicy::Replace)
                .map_err(|error| format!("{command:?}: {error}"))?;
            Ok(CommandOutcome::plain())
        }

        EditorCommand::SceneKeepOpen => {
            if let Some(session) = engine
                .world_mut()
                .get_resource_mut::<crate::scene_workflow::SceneSession>()
            {
                session.file_watch.dismiss_question();
            }
            pill_core::info!(target: telemetry_target::EDITOR, "scene kept open");
            Ok(CommandOutcome::plain())
        }

        EditorCommand::SceneRecover => {
            crate::scene_recovery::recover_scene(engine)
                .map_err(|error| format!("{command:?}: {error}"))?;
            Ok(CommandOutcome::plain())
        }

        EditorCommand::SceneDiscardRecovery => {
            crate::scene_recovery::discard_recovery(engine.world_mut())
                .map_err(|error| format!("{command:?}: {error}"))?;
            Ok(CommandOutcome::plain())
        }

        EditorCommand::SceneSaveAs { path } => {
            let scene_file_name = crate::scene_workflow::build_scene_file_name(path);
            crate::scene_workflow::write_scene(
                engine,
                Some(&scene_file_name),
                ChangedFilePolicy::Ask,
            )
            .map_err(|error| format!("{command:?}: {error}"))?;
            Ok(CommandOutcome::plain())
        }

        other => unreachable!("{:?} is not a document command", other.family()),
    }
}
