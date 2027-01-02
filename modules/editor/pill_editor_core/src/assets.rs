//! The Assets pipeline: the state the create and rename dialogs edit, and the
//! recorded file batches the menus, the dialogs and the scripted channel
//! queue.
//!
//! # Responsibilities
//!
//! - [`AssetDialog`]: the state the create and rename dialogs edit while one
//!   is open, owned by the session so it survives shell reloads.
//! - The open, submit and cancel helpers every entry point shares - the
//!   menus, the dialog windows and the scripted channel - so each action
//!   takes one path and logs one token set.
//! - The enablement predicates [`can_delete_selected_asset`] and
//!   [`can_write_selected_asset_meta`], and the acting functions
//!   [`delete_selected_asset`] and [`write_selected_asset_meta`] that ask them
//!   the same question.
//! - The file actions that queue one recorded [`EditorCommand`] batch each:
//!   [`queue_delete`], [`queue_write_meta`] and [`queue_move`].
//! - [`resolve_project_reveal_target`] and [`resolve_reveal_target`]: the
//!   absolute path a "show in the file manager" request opens, refused when it
//!   would leave the root.
//!
//! # Design
//!
//! The dialogs are egui windows drawn by the shell. File edits are
//! [`EditorCommand`](crate::EditorCommand)'s asset commands: this module
//! queues them in [`PendingEditorCommands`], and the frame boundary applies
//! them and records them in the undo history. Nothing here changes the world
//! directly. A reveal is the only action that is not a command: it asks the
//! executable to open a folder, so the shell puts the path in the same queue
//! as a plain request.

// Standard library
use std::path::{Path, PathBuf};

// External crates
use pill_core::telemetry::telemetry_target;

// Current crate
use crate::browser;
use crate::commands::PendingEditorCommands;
use crate::editor_state::{AssetListing, EditorCommand, EditorSelection, StandaloneAssetType};

// =============================================================================
// Types
// =============================================================================

/// The asset dialog that is open, if any.
///
/// The create variant holds the type, folder and name the dialog will write,
/// plus the answer to a file of that name already existing. The rename
/// variant holds the current path and the typed name. The state lives in
/// [`crate::session::EditorShellState::asset_dialog`], so a shell reload keeps
/// an open dialog exactly as it was.
#[derive(Clone, Debug, PartialEq)]
pub enum AssetDialog {
    /// The create dialog: a standalone type, a name and the destination
    /// folder (relative to the asset directory; empty for its root).
    Create {
        /// The destination folder, `/`-separated; empty for the root.
        folder: String,
        /// The chosen standalone type's registered name; empty until one is
        /// chosen.
        type_name: String,
        /// The typed name; the type's naming rules add the extension.
        name: String,
        /// What confirming writes.
        kind: CreateKind,
        /// The answer to a file of that name already existing: `Some(true)`
        /// keeps that file's guid, `Some(false)` writes a fresh one, and
        /// `None` means the person has not answered yet.
        overwrite: Option<bool>,
    },
    /// The rename dialog: the path being renamed and the typed new name.
    Rename {
        /// The asset's current path, as the listing reported it: relative to
        /// the project's asset directory for a project row. The recorded move
        /// resolves the new path below that directory.
        from: String,
        /// The typed new name; the file keeps its extension.
        name: String,
    },
}

/// What a create dialog writes when it is confirmed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CreateKind {
    /// A standalone asset's default document.
    Asset,
    /// An empty scene: the world is cleared and its empty document written.
    EmptyScene,
    /// The current world, written as a new scene (Save Scene As).
    SaveWorld,
}

// =============================================================================
// Free Functions
// =============================================================================

/// Returns the selected asset's listing row, or `None` when no asset is
/// selected or the snapshot no longer lists it.
pub fn find_selected_row<'a>(
    selection: &EditorSelection,
    assets: &'a [AssetListing],
) -> Option<&'a AssetListing> {
    let selected_asset_key = selection.asset_path()?;
    assets.iter().find(|row| row.key() == selected_asset_key)
}

/// Returns whether `asset_key` names an extension's resource tree: the
/// extensions root itself, one module's root row, or anything below them.
///
/// An extension's resources are listed and inspected, never written. The
/// create dialog and a folder's menu ask this before they offer to create
/// something there. Delete and the `.meta` write ask the row's own `read_only`
/// flag for the same reason. Everything under the root counts as read-only
/// whatever rows the listing happens to hold, so a module that has just loaded
/// or unloaded still never offers a write.
pub fn is_read_only_key(assets: &[AssetListing], asset_key: &str) -> bool {
    if crate::browser::find_root_of_folder(asset_key).read_only {
        return true;
    }
    assets
        .iter()
        .filter(|row| row.read_only)
        .map(AssetListing::key)
        .any(|read_only_key| {
            read_only_key == asset_key || asset_key.starts_with(&format!("{read_only_key}/"))
        })
}

/// Opens the create dialog with the first registered standalone type
/// selected.
///
/// The target folder follows the selection: a selected folder is the target, a
/// selected file's folder is, and with nothing selected it is the root. A
/// target inside a module's read-only resource tree is refused with a warning,
/// and the dialog stays closed.
pub fn open_create_dialog(
    dialog: &mut Option<AssetDialog>,
    selection: &EditorSelection,
    assets: &[AssetListing],
    standalone_types: &[StandaloneAssetType],
) {
    // Step 1: work out the target folder from the selection.
    let folder = match assets
        .iter()
        .find(|row| Some(row.key().as_str()) == selection.asset_path())
    {
        Some(row) if browser::is_folder(row) => row.key(),
        Some(row) => browser::split_parent_folder(&row.key()).to_string(),
        None => String::new(),
    };
    // Step 2: refuse a target inside a module's resources, because the create
    // would be refused when it runs.
    if is_read_only_key(assets, &folder) {
        pill_core::warn!(
            target: telemetry_target::EDITOR,
            folder,
            "create refused: a module's resources are read-only"
        );
        return;
    }
    // Step 3: seed the dialog and report that it opened.
    let type_name = standalone_types
        .first()
        .map(|standalone_type| standalone_type.type_name.clone())
        .unwrap_or_default();
    *dialog = Some(AssetDialog::Create {
        folder: folder.clone(),
        type_name,
        name: String::new(),
        kind: CreateKind::Asset,
        overwrite: None,
    });
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        dialog = "create",
        folder = folder.as_str(),
        "asset dialog opened"
    );
}

/// Opens the create dialog for a scene, with the scene type already chosen.
///
/// It is the same window a material or a pass is created in, and the target
/// folder follows the selection the same way. `create_kind` says what
/// confirming writes: an empty scene (the File menu's New Scene) or the current
/// world (Save Scene As). Neither touches the world until the queued step runs,
/// so cancelling leaves the open scene as it was.
///
/// A project with no scene type registered gets a warning and no dialog.
pub fn open_create_scene_dialog(
    dialog: &mut Option<AssetDialog>,
    selection: &EditorSelection,
    assets: &[AssetListing],
    standalone_types: &[StandaloneAssetType],
    create_kind: CreateKind,
) {
    let Some(scene_type) = standalone_types
        .iter()
        .find(|standalone_type| standalone_type.extension.eq_ignore_ascii_case("scene"))
    else {
        pill_core::warn!(
            target: telemetry_target::EDITOR,
            "no scene type is registered"
        );
        return;
    };
    open_create_dialog(dialog, selection, assets, standalone_types);
    if let Some(AssetDialog::Create {
        type_name,
        kind: chosen_kind,
        ..
    }) = dialog.as_mut()
    {
        *type_name = scene_type.type_name.clone();
        *chosen_kind = create_kind;
    }
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        dialog = "create scene",
        "asset dialog opened"
    );
}

/// Returns the path a create would write when a file is already there, so the
/// dialog can ask before it replaces one.
///
/// `None` when the dialog is not a create, when its type is missing, when the
/// name is missing or fails the type's naming rules, or when nothing is in the
/// way. Only the project's own tree is compared, because that is where the
/// create writes.
pub fn find_create_collision(
    dialog: &AssetDialog,
    standalone_types: &[StandaloneAssetType],
    assets: &[AssetListing],
) -> Option<String> {
    let AssetDialog::Create {
        folder,
        type_name,
        name,
        ..
    } = dialog
    else {
        return None;
    };
    if name.trim().is_empty() {
        return None;
    }
    let extension = standalone_types
        .iter()
        .find(|standalone_type| standalone_type.type_name == *type_name)
        .map(|standalone_type| standalone_type.extension.clone())?;
    let file_name = pill_engine::asset_metadata::standalone_file_name(name, &extension).ok()?;
    let target_path = if folder.is_empty() {
        file_name
    } else {
        format!("{folder}/{file_name}")
    };
    assets
        .iter()
        .any(|row| row.path == target_path && row.root.is_empty())
        .then_some(target_path)
}

/// Opens the rename dialog for the selected file, with the file's stem already
/// in the name field.
///
/// A folder, or a selection that names no file, gets a warning and no dialog.
pub fn open_rename_dialog(
    dialog: &mut Option<AssetDialog>,
    selection: &EditorSelection,
    assets: &[AssetListing],
) {
    let Some(row) = find_selected_row(selection, assets).filter(|row| !browser::is_folder(row))
    else {
        pill_core::warn!(
            target: telemetry_target::EDITOR,
            "rename asset needs a selected file"
        );
        return;
    };
    let file_name = browser::split_file_name(&row.path);
    let file_stem = file_name.split('.').next().unwrap_or(file_name);
    *dialog = Some(AssetDialog::Rename {
        from: row.path.clone(),
        name: file_stem.to_string(),
    });
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        dialog = "rename",
        from = row.path.as_str(),
        "asset dialog opened"
    );
}

/// Runs the create dialog's submit button: queues the recorded step and closes
/// the dialog.
///
/// A missing type or name warns and leaves the dialog open. What the step is
/// depends on what the dialog was opened for: a standalone asset's default
/// document, a new empty scene, or the current world saved as a scene. Every
/// kind queues commands, so the world and the files change only when they run.
pub fn submit_create_dialog(
    dialog: &mut Option<AssetDialog>,
    pending: &mut PendingEditorCommands,
) -> bool {
    // Step 1: the dialog must exist and name a type and a file.
    let Some(AssetDialog::Create {
        folder,
        type_name,
        name,
        kind,
        overwrite,
    }) = dialog.as_ref()
    else {
        pill_core::warn!(
            target: telemetry_target::EDITOR,
            "create asset without its dialog"
        );
        return false;
    };
    if type_name.is_empty() || name.trim().is_empty() {
        pill_core::warn!(
            target: telemetry_target::EDITOR,
            "create asset needs a type and a name"
        );
        return false;
    }
    // Step 2: queue the recorded step the dialog was opened for.
    let folder = folder.clone();
    let type_name = type_name.clone();
    let name = name.clone();
    let kind = *kind;
    let overwrite = *overwrite;
    if kind == CreateKind::Asset {
        pending.push_recorded(
            vec![EditorCommand::CreateStandaloneAsset {
                type_name: type_name.clone(),
                folder,
                name: name.clone(),
                overwrite,
            }],
            format!("create asset {name}"),
            None,
        );
    } else {
        let scene_file_path = build_scene_path(&folder, &name);
        let (commands, history_label) = match kind {
            CreateKind::EmptyScene => (
                vec![
                    EditorCommand::SceneNew,
                    EditorCommand::SceneSaveAs {
                        path: scene_file_path,
                    },
                ],
                format!("create scene {name}"),
            ),
            CreateKind::SaveWorld => (
                vec![EditorCommand::SceneSaveAs {
                    path: scene_file_path,
                }],
                format!("save scene as {name}"),
            ),
            CreateKind::Asset => unreachable!("handled above"),
        };
        pending.push_recorded(commands, history_label, None);
    }
    // Step 3: report the command and close the dialog.
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        type_name = type_name.as_str(),
        name = name.as_str(),
        "asset create queued"
    );
    close_dialog(dialog, "create");
    true
}

/// Returns the path a scene create writes: the dialog's folder plus the typed
/// name with the scene extension.
fn build_scene_path(folder_path: &str, name: &str) -> String {
    let file_name = crate::scene_workflow::build_scene_file_name(name);
    if folder_path.is_empty() {
        file_name
    } else {
        format!("{folder_path}/{file_name}")
    }
}

/// Runs the rename dialog's submit button: builds the new path from the typed
/// name, queues the recorded move and closes the dialog.
///
/// The file's extension is added unless the typed name already ends with it, in
/// any letter case. An empty name, or one containing a path separator, warns
/// and leaves the dialog open.
pub fn submit_rename_dialog(
    dialog: &mut Option<AssetDialog>,
    pending: &mut PendingEditorCommands,
) -> bool {
    // Step 1: the dialog must exist and name something.
    let Some(AssetDialog::Rename { from, name }) = dialog.as_ref() else {
        pill_core::warn!(
            target: telemetry_target::EDITOR,
            "rename asset without its dialog"
        );
        return false;
    };
    let source_path = from.clone();
    let typed_name = name.trim().to_string();
    if source_path.is_empty() || typed_name.is_empty() {
        pill_core::warn!(
            target: telemetry_target::EDITOR,
            "rename asset needs a name"
        );
        return false;
    }
    if typed_name.contains(['/', '\\']) {
        pill_core::warn!(
            target: telemetry_target::EDITOR,
            name = typed_name.as_str(),
            "rename asset refuses a path separator"
        );
        return false;
    }
    // Step 2: work out the new file name and the path it moves to.
    let file_name = browser::split_file_name(&source_path);
    let extension = file_name
        .split_once('.')
        .map(|(_, extension)| extension.to_owned());
    let new_file_name = match &extension {
        Some(extension)
            if !typed_name
                .to_ascii_lowercase()
                .ends_with(&extension.to_ascii_lowercase()) =>
        {
            format!("{typed_name}.{extension}")
        }
        _ => typed_name.clone(),
    };
    let folder = browser::split_parent_folder(&source_path);
    let destination_path = if folder.is_empty() {
        new_file_name.clone()
    } else {
        format!("{folder}/{new_file_name}")
    };
    // Step 3: queue the move, report it and close the dialog.
    pending.push_recorded(
        vec![EditorCommand::MoveAssetFile {
            from: source_path.clone(),
            to: destination_path.clone(),
        }],
        format!("rename asset {new_file_name}"),
        None,
    );
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        from = source_path.as_str(),
        to = destination_path.as_str(),
        "asset rename queued"
    );
    close_dialog(dialog, "rename");
    true
}

/// Closes the open dialog, create or rename, and returns whether one was open.
pub fn cancel_dialog(dialog: &mut Option<AssetDialog>) -> bool {
    let Some(open_dialog) = dialog.as_ref() else {
        return false;
    };
    let dialog_kind = match open_dialog {
        AssetDialog::Create { .. } => "create",
        AssetDialog::Rename { .. } => "rename",
    };
    *dialog = None;
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        dialog = dialog_kind,
        "asset dialog closed"
    );
    true
}

/// Queues the recorded delete of `asset_path`: the file and its `.meta`
/// sidecar.
pub fn queue_delete(pending: &mut PendingEditorCommands, asset_path: &str) {
    pending.push_recorded(
        vec![EditorCommand::DeleteAssetFile {
            path: asset_path.to_string(),
        }],
        format!("delete asset {asset_path}"),
        None,
    );
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        path = asset_path,
        "asset delete queued"
    );
}

/// Queues the recorded `.meta` write for `asset_path`, which gives a sourced
/// file the sidecar it is missing.
pub fn queue_write_meta(pending: &mut PendingEditorCommands, asset_path: &str) {
    pending.push_recorded(
        vec![EditorCommand::WriteAssetMeta {
            path: asset_path.to_string(),
        }],
        format!("write meta {asset_path}"),
        None,
    );
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        path = asset_path,
        "asset meta queued"
    );
}

/// Queues the recorded move of `source_path` to `destination_path`.
///
/// The `.meta` sidecar travels with the file, so the loaded asset keeps its
/// handle and guid.
pub fn queue_move(pending: &mut PendingEditorCommands, source_path: &str, destination_path: &str) {
    pending.push_recorded(
        vec![EditorCommand::MoveAssetFile {
            from: source_path.to_string(),
            to: destination_path.to_string(),
        }],
        format!("move asset {source_path}"),
        None,
    );
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        from = source_path,
        to = destination_path,
        "asset move queued"
    );
}

/// Returns whether the row is a file a `.meta` sidecar can be written for,
/// ignoring whether its tree is read-only.
///
/// A folder has no sidecar, a standalone asset carries its own header, and a
/// file that already has a sidecar needs no second one. This is the per-row
/// half of [`can_write_selected_asset_meta`] and of
/// [`write_selected_asset_meta`]'s refusal.
fn takes_meta_write(row: &AssetListing) -> bool {
    !browser::is_folder(row) && !row.standalone && !row.has_meta
}

/// Returns whether the File menu's Write Asset Meta row can act on the
/// selection: a sourced file without a sidecar, in a tree this editor may
/// write.
///
/// The menu row and [`write_selected_asset_meta`] read this one answer, so a
/// row the menu enables is never a write that function refuses.
pub fn can_write_selected_asset_meta(selection: &EditorSelection, assets: &[AssetListing]) -> bool {
    find_selected_row(selection, assets).is_some_and(|row| takes_meta_write(row) && !row.read_only)
}

/// Returns whether a file tile's Delete Asset row can act on the selection: a
/// file, in a tree this editor may write.
pub fn can_delete_selected_asset(selection: &EditorSelection, assets: &[AssetListing]) -> bool {
    find_selected_row(selection, assets)
        .is_some_and(|row| !browser::is_folder(row) && !row.read_only)
}

/// Runs Delete Asset: queues the recorded delete of the selected file and
/// returns whether it queued anything.
///
/// A selection that names no file is refused with a warning, and so is a file
/// in a module's read-only tree. The file tile's menu and the scripted
/// `toolbar delete` line both call this, so one rule covers them.
pub fn delete_selected_asset(
    pending: &mut PendingEditorCommands,
    selection: &EditorSelection,
    assets: &[AssetListing],
) -> bool {
    let Some(row) = find_selected_row(selection, assets).filter(|row| !browser::is_folder(row))
    else {
        pill_core::warn!(
            target: telemetry_target::EDITOR,
            "delete asset needs a selected file"
        );
        return false;
    };
    if !can_delete_selected_asset(selection, assets) {
        // The row is a file, so a read-only tree is the only refusal left.
        pill_core::warn!(
            target: telemetry_target::EDITOR,
            path = row.key().as_str(),
            "delete refused: a module's resources are read-only"
        );
        return false;
    }
    queue_delete(pending, &row.key());
    true
}

/// Runs Write Asset Meta: queues the recorded sidecar write for the selected
/// sourced file and returns whether it queued anything.
///
/// The file must have no sidecar and no standalone header yet, because either
/// one already carries a guid. A selection that names no such file is refused
/// with a warning, and so is a file in a module's read-only tree. The File
/// menu's row and the scripted `toolbar meta` line both call this.
pub fn write_selected_asset_meta(
    pending: &mut PendingEditorCommands,
    selection: &EditorSelection,
    assets: &[AssetListing],
) -> bool {
    let Some(row) = find_selected_row(selection, assets).filter(|row| takes_meta_write(row)) else {
        pill_core::warn!(
            target: telemetry_target::EDITOR,
            "write asset meta needs a sourced file without one"
        );
        return false;
    };
    if !can_write_selected_asset_meta(selection, assets) {
        // The row takes a sidecar, so a read-only tree is the only refusal
        // left.
        pill_core::warn!(
            target: telemetry_target::EDITOR,
            path = row.key().as_str(),
            "meta refused: a module's resources are read-only"
        );
        return false;
    }
    queue_write_meta(pending, &row.key());
    true
}

/// Returns where a file dragged onto `destination_folder_path` goes: its own
/// name below that folder.
///
/// `None` when the file already lives there, so a drop that changes nothing
/// queues no command.
pub fn resolve_drop_destination(
    dragged_asset_path: &str,
    destination_folder_path: &str,
) -> Option<String> {
    let file_name = browser::split_file_name(dragged_asset_path);
    let destination_path = if destination_folder_path.is_empty() {
        file_name.to_string()
    } else {
        format!("{destination_folder_path}/{file_name}")
    };
    (destination_path != dragged_asset_path).then_some(destination_path)
}

/// Returns the absolute path a reveal opens, for a key that may name an
/// extension's resource.
///
/// A key under the extensions root (`extensions/<module>/<path>`) resolves
/// below that module's own directory, because a module's resources do not live
/// under the project's asset directory. Every other key goes to
/// [`resolve_project_reveal_target`]. A module that is no longer loaded is
/// refused with a message, so a stale row never opens a folder of some other
/// tree.
///
/// # Errors
///
/// Returns a message naming the refusal when the module is not loaded, when the
/// path is absolute or climbs out of the module's roots, or when no root holds
/// the file. The executable logs the message instead of opening anything.
pub fn resolve_reveal_target(
    asset_root: &Path,
    module_roots: &[(String, PathBuf)],
    asset_key: &str,
) -> Result<PathBuf, String> {
    // Step 1: a key outside the extensions root is a project path.
    let normalized_key = asset_key.trim().replace('\\', "/");
    let extensions_prefix = format!("{}/", crate::editor_state::EXTENSIONS_ROOT);
    let Some(key_below_extensions) = normalized_key.strip_prefix(extensions_prefix.as_str()) else {
        return resolve_project_reveal_target(asset_root, asset_key);
    };
    let (module_name, path_below_module) = key_below_extensions
        .split_once('/')
        .unwrap_or((key_below_extensions, ""));
    // Step 2: collect the roots of the module the key names. A module may
    // declare several (its `res`, its shader sources, the images it ships),
    // and the listing merges them under the module's name, so the roots are
    // searched for the one that holds the file.
    let module_directories: Vec<&PathBuf> = module_roots
        .iter()
        .filter(|(name, _)| name == module_name)
        .map(|(_, directory)| directory)
        .collect();
    if module_directories.is_empty() {
        return Err(format!("`{asset_key}` names no loaded extension"));
    }
    // Step 3: refuse a path that leaves the roots, then return the root that
    // holds the file.
    let checked_path = check_reveal_path(path_below_module)
        .map_err(|_| format!("`{asset_key}` is not a path inside the extension's root"))?;
    if checked_path.as_os_str().is_empty() {
        return Ok(module_directories[0].clone());
    }
    for directory in module_directories {
        let target_path = directory.join(&checked_path);
        if target_path.exists() {
            return Ok(target_path);
        }
    }
    Err(format!("`{asset_key}` is not on disk"))
}

/// Returns the absolute path a reveal opens, for a project-relative asset
/// path.
///
/// The empty path is the asset root itself, which is the Assets panel's open
/// folder at the top; a nested path is joined below it. A path that climbs out
/// of the root, or one that names nothing on disk, is refused with a message
/// instead of being opened, so a stale row never makes the OS open something
/// else.
///
/// # Errors
///
/// Returns a message naming the refusal when the path is absolute, climbs out
/// of the asset directory, or is not on disk. The executable logs the message
/// instead of opening anything.
pub fn resolve_project_reveal_target(
    asset_root: &Path,
    asset_path: &str,
) -> Result<PathBuf, String> {
    let checked_path = check_reveal_path(asset_path)?;
    let target_path = if checked_path.as_os_str().is_empty() {
        asset_root.to_path_buf()
    } else {
        asset_root.join(&checked_path)
    };
    if !target_path.exists() {
        return Err(format!("`{asset_path}` is not on disk"));
    }
    Ok(target_path)
}

/// Returns the path a reveal joins below its root.
///
/// The empty path names the root itself; every other path goes through the
/// engine's containment check, so an absolute path or one that climbs out is
/// refused before it reaches the file system.
fn check_reveal_path(path: &str) -> Result<PathBuf, String> {
    let normalized_path = path.trim().replace('\\', "/");
    if normalized_path.is_empty() {
        return Ok(PathBuf::new());
    }
    pill_engine::asset_metadata::checked_relative(&normalized_path)
}

/// Closes the dialog and logs it under `dialog_kind`.
fn close_dialog(dialog: &mut Option<AssetDialog>, dialog_kind: &str) {
    *dialog = None;
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        dialog = dialog_kind,
        "asset dialog closed"
    );
}

/// Returns the sentence that explains why `row` is refused, or `None` when its
/// guid is its own.
pub fn describe_guid_conflict(row: &AssetListing) -> Option<String> {
    let guid_owner = row.guid_owner.as_deref()?;
    let remedy = if row.standalone {
        "Give this file a guid of its own."
    } else {
        "Delete this file's .meta to give it a guid of its own."
    };
    Some(format!(
        "References cannot find this file, because {guid_owner} has the same guid. {remedy}"
    ))
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor_state::AssetKind;
    use crate::editor_state::EditorSelection;
    use crate::editor_state::EXTENSIONS_ROOT;

    /// A scratch folder of this test's own, with one file in it.
    fn create_scratch_folder(label: &str) -> PathBuf {
        let directory = std::env::temp_dir().join(format!(
            "pill-reveal-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(directory.join("models")).unwrap();
        std::fs::write(directory.join("models/cube.obj"), b"o cube").unwrap();
        directory
    }

    /// A reveal resolves a path below the asset root, refuses a path that
    /// leaves it, and refuses a missing file instead of opening its parent
    /// folder.
    #[test]
    fn a_reveal_resolves_below_the_asset_root_and_refuses_escapes() {
        let asset_root = create_scratch_folder("targets");
        // The empty path is the root itself: the panel's open folder at the top.
        assert_eq!(
            resolve_project_reveal_target(&asset_root, "").unwrap(),
            asset_root
        );
        // A nested file and folder both resolve.
        assert_eq!(
            resolve_project_reveal_target(&asset_root, "models/cube.obj").unwrap(),
            asset_root.join("models/cube.obj")
        );
        assert_eq!(
            resolve_project_reveal_target(&asset_root, "models").unwrap(),
            asset_root.join("models")
        );
        // Backslashes read as separators, the way the panels may hand them over.
        assert_eq!(
            resolve_project_reveal_target(&asset_root, "models\\cube.obj").unwrap(),
            asset_root.join("models/cube.obj")
        );
        // Escapes, absolute paths and missing files are all refusals.
        assert!(resolve_project_reveal_target(&asset_root, "../outside").is_err());
        assert!(resolve_project_reveal_target(&asset_root, "models/../outside").is_err());
        assert!(resolve_project_reveal_target(&asset_root, "models/../../outside").is_err());
        assert!(resolve_project_reveal_target(&asset_root, "/etc").is_err());
        assert!(resolve_project_reveal_target(&asset_root, "C:x").is_err());
        assert!(resolve_project_reveal_target(&asset_root, "models/missing.obj").is_err());
        std::fs::remove_dir_all(&asset_root).ok();
    }

    /// A reveal of an extension's resource finds the module root that holds it
    /// (a module may declare several), and refuses a module that is no longer
    /// loaded.
    #[test]
    fn an_extension_reveal_resolves_below_its_module_root() {
        let asset_root = create_scratch_folder("project");
        let first_module_root = create_scratch_folder("extension_res");
        let second_module_root = create_scratch_folder("extension_sources");
        std::fs::create_dir_all(second_module_root.join("shaders")).unwrap();
        std::fs::write(second_module_root.join("shaders/a.hlsl"), b"// shader").unwrap();
        let module_roots = vec![
            ("pill_demo".to_string(), first_module_root.clone()),
            ("pill_demo".to_string(), second_module_root.clone()),
        ];

        // The second root of the module is the one that holds the shader.
        assert_eq!(
            resolve_reveal_target(
                &asset_root,
                &module_roots,
                "extensions/pill_demo/shaders/a.hlsl"
            )
            .unwrap(),
            second_module_root.join("shaders/a.hlsl")
        );
        // A file below the first root resolves there instead.
        assert_eq!(
            resolve_reveal_target(
                &asset_root,
                &module_roots,
                "extensions/pill_demo/models/cube.obj"
            )
            .unwrap(),
            first_module_root.join("models/cube.obj")
        );
        // The module's own row opens its first root.
        assert_eq!(
            resolve_reveal_target(&asset_root, &module_roots, "extensions/pill_demo").unwrap(),
            first_module_root
        );
        // A project path still resolves below the project's asset directory.
        assert_eq!(
            resolve_reveal_target(&asset_root, &module_roots, "models/cube.obj").unwrap(),
            asset_root.join("models/cube.obj")
        );
        // An unloaded module, an escape and a missing file are refusals.
        let unloaded_module_reveal =
            resolve_reveal_target(&asset_root, &module_roots, "extensions/pill_gone/a.hlsl");
        assert!(unloaded_module_reveal.is_err());
        assert!(resolve_reveal_target(
            &asset_root,
            &module_roots,
            "extensions/pill_demo/../../outside"
        )
        .is_err());
        assert!(resolve_reveal_target(
            &asset_root,
            &module_roots,
            "extensions/pill_demo/missing.hlsl"
        )
        .is_err());
        std::fs::remove_dir_all(&asset_root).ok();
        std::fs::remove_dir_all(&first_module_root).ok();
        std::fs::remove_dir_all(&second_module_root).ok();
    }

    fn build_listing(path: &str, kind: &str, standalone: bool, has_meta: bool) -> AssetListing {
        AssetListing {
            root: String::new(),
            path: path.to_string(),
            read_only: false,
            kind: AssetKind::parse(kind),
            standalone,
            has_meta,
            guid: None,
            guid_owner: None,
        }
    }

    /// A row of a module's read-only resource tree.
    /// Only a refused file is explained, with the path that holds the guid.
    #[test]
    fn a_refused_file_names_the_asset_that_holds_its_guid() {
        let mut copied_row = build_listing("models/copy.obj", "file", false, true);
        assert_eq!(describe_guid_conflict(&copied_row), None);
        copied_row.guid_owner = Some("models/cube.obj".to_string());
        let sourced_description = describe_guid_conflict(&copied_row).unwrap();
        assert!(sourced_description.contains("models/cube.obj"));
        assert!(sourced_description.contains(".meta"));
        copied_row.standalone = true;
        assert!(!describe_guid_conflict(&copied_row)
            .unwrap()
            .contains(".meta"));
    }

    fn build_module_row(root: &str, path: &str, kind: &str) -> AssetListing {
        AssetListing {
            root: root.to_string(),
            path: path.to_string(),
            read_only: true,
            kind: AssetKind::parse(kind),
            standalone: kind == "pill_rendering::Material",
            has_meta: kind == "pill_rendering::Material",
            guid: None,
            guid_owner: None,
        }
    }

    /// The enablement predicates and the acting functions answer the same
    /// question for the same rows: a project file with a sidecar, a sourced
    /// file without one, a module's read-only file, and a folder.
    #[test]
    fn the_asset_predicates_agree_with_the_actions_they_gate() {
        let rows = vec![
            build_listing("shaders/lit.hlsl", "Shader", false, true),
            build_listing("shaders/plain.hlsl", "Shader", false, false),
            build_module_row(
                "pill_rendering",
                "materials/pill.pbr.material",
                "pill_rendering::Material",
            ),
            build_listing("shaders", "folder", false, false),
        ];
        let build_selection = |path: &str| {
            let mut selection = EditorSelection::default();
            selection.select_asset(path.to_string());
            selection
        };
        let mut pending = PendingEditorCommands::default();
        let file_with_sidecar_selection = build_selection("shaders/lit.hlsl");
        assert!(
            !can_write_selected_asset_meta(&file_with_sidecar_selection, &rows),
            "a sidecar is already there"
        );
        assert!(can_delete_selected_asset(
            &file_with_sidecar_selection,
            &rows
        ));
        let file_without_sidecar_selection = build_selection("shaders/plain.hlsl");
        assert!(can_write_selected_asset_meta(
            &file_without_sidecar_selection,
            &rows
        ));
        let module_file_selection =
            build_selection("extensions/pill_rendering/materials/pill.pbr.material");
        assert!(
            !can_write_selected_asset_meta(&module_file_selection, &rows),
            "a module's resources are read-only, so the row must not offer a write"
        );
        assert!(!can_delete_selected_asset(&module_file_selection, &rows));
        let folder_selection = build_selection("shaders");
        assert!(!can_write_selected_asset_meta(&folder_selection, &rows));
        assert!(!can_delete_selected_asset(&folder_selection, &rows));

        // The actions agree with every answer above.
        assert!(delete_selected_asset(
            &mut pending,
            &file_with_sidecar_selection,
            &rows
        ));
        assert!(!write_selected_asset_meta(
            &mut pending,
            &file_with_sidecar_selection,
            &rows
        ));
        assert!(write_selected_asset_meta(
            &mut pending,
            &file_without_sidecar_selection,
            &rows
        ));
        assert!(!delete_selected_asset(
            &mut pending,
            &module_file_selection,
            &rows
        ));
        assert!(!write_selected_asset_meta(
            &mut pending,
            &module_file_selection,
            &rows
        ));
        assert!(!delete_selected_asset(
            &mut pending,
            &folder_selection,
            &rows
        ));
        assert!(!write_selected_asset_meta(
            &mut pending,
            &folder_selection,
            &rows
        ));
    }

    /// Every asset action refuses a folder row, and refuses nothing else just
    /// for being a folder: a file whose type happens to spell `Folder` is a
    /// file. The actions and the panels share one predicate, so these answers
    /// all come from one rule.
    #[test]
    fn every_asset_action_refuses_a_folder_row() {
        let assets = vec![
            build_listing("materials", "folder", false, false),
            build_listing("materials/odd.folder", "demo::Folder", false, false),
        ];
        let build_selection = |path: &str| {
            let mut selection = EditorSelection::default();
            selection.select_asset(path.to_string());
            selection
        };
        let folder_selection = build_selection("materials");
        let folder_typed_file_selection = build_selection("materials/odd.folder");
        let mut dialog = None;
        let mut pending = PendingEditorCommands::default();

        open_rename_dialog(&mut dialog, &folder_selection, &assets);
        assert!(dialog.is_none(), "a folder has no name to rename");
        assert!(!can_delete_selected_asset(&folder_selection, &assets));
        assert!(!can_write_selected_asset_meta(&folder_selection, &assets));
        assert!(!delete_selected_asset(
            &mut pending,
            &folder_selection,
            &assets
        ));
        assert!(!write_selected_asset_meta(
            &mut pending,
            &folder_selection,
            &assets
        ));

        open_rename_dialog(&mut dialog, &folder_typed_file_selection, &assets);
        assert!(
            dialog.is_some(),
            "a type named Folder is not the folder sentinel"
        );
        assert!(can_delete_selected_asset(
            &folder_typed_file_selection,
            &assets
        ));
    }

    /// A module's resource tree is recognised by the extensions root and every
    /// key below it; a project key never is.
    #[test]
    fn a_module_tree_is_read_only() {
        let rows = vec![
            build_module_row("pill_rendering", "", "folder"),
            build_module_row("pill_rendering", "materials", "folder"),
            build_module_row(
                "pill_rendering",
                "materials/pill.pbr.material",
                "pill_rendering::Material",
            ),
            build_listing("textures/rock.png", "Texture", false, true),
            build_listing("pill_rendering", "folder", false, false),
        ];
        assert!(is_read_only_key(&rows, EXTENSIONS_ROOT));
        assert!(is_read_only_key(&rows, "extensions/pill_rendering"));
        assert!(is_read_only_key(
            &rows,
            "extensions/pill_rendering/materials"
        ));
        assert!(is_read_only_key(
            &rows,
            "extensions/pill_rendering/materials/pill.pbr.material"
        ));
        // A project folder of the same name is its own key, not the module's.
        assert!(!is_read_only_key(&rows, "textures/rock.png"));
        assert!(!is_read_only_key(&rows, "textures"));
        assert!(!is_read_only_key(&rows, "pill_rendering"));
    }

    /// A module's resource is found by its key, and neither the delete nor the
    /// meta write queues anything for it.
    #[test]
    fn a_module_resource_is_never_written() {
        let rows = vec![build_module_row(
            "pill_rendering",
            "materials/pill.pbr.material",
            "pill_rendering::Material",
        )];
        let mut selection = EditorSelection::default();
        selection.select_asset("extensions/pill_rendering/materials/pill.pbr.material".to_string());
        assert!(
            find_selected_row(&selection, &rows).is_some(),
            "found by key"
        );

        let mut pending = PendingEditorCommands::default();
        assert!(!delete_selected_asset(&mut pending, &selection, &rows));
        assert!(
            pending.batches.is_empty(),
            "a refused delete queues nothing"
        );
        assert!(!write_selected_asset_meta(&mut pending, &selection, &rows));
        assert!(pending.batches.is_empty());
    }

    fn build_standalone_types() -> Vec<StandaloneAssetType> {
        vec![
            StandaloneAssetType {
                type_name: "pill_rendering::Material".to_string(),
                display_name: "Material".to_string(),
                extension: "material".to_string(),
            },
            StandaloneAssetType {
                type_name: "pill_rendering::RenderPass".to_string(),
                display_name: "Render pass".to_string(),
                extension: "render_pass".to_string(),
            },
        ]
    }

    fn read_pending_batches(
        pending: &PendingEditorCommands,
    ) -> &[crate::commands::PendingCommandBatch] {
        &pending.batches
    }

    #[test]
    fn opening_create_seeds_the_folder_and_first_type() {
        let assets = vec![
            build_listing("textures", "folder", false, false),
            build_listing("textures/rock.png", "texture", false, true),
        ];
        let mut dialog = None;
        let mut selection = EditorSelection::default();
        open_create_dialog(&mut dialog, &selection, &assets, &build_standalone_types());
        // Nothing selected: the root.
        assert_eq!(
            dialog,
            Some(AssetDialog::Create {
                folder: String::new(),
                type_name: "pill_rendering::Material".to_string(),
                name: String::new(),
                kind: CreateKind::Asset,
                overwrite: None,
            })
        );
        // A selected folder is the target.
        selection.select_asset("textures".to_string());
        open_create_dialog(&mut dialog, &selection, &assets, &build_standalone_types());
        match dialog.as_ref() {
            Some(AssetDialog::Create { folder, .. }) => assert_eq!(folder, "textures"),
            other => panic!("expected a create dialog, got {other:?}"),
        }
        // A selected file targets its folder.
        selection.select_asset("textures/rock.png".to_string());
        open_create_dialog(&mut dialog, &selection, &assets, &build_standalone_types());
        match dialog.as_ref() {
            Some(AssetDialog::Create { folder, .. }) => assert_eq!(folder, "textures"),
            other => panic!("expected a create dialog, got {other:?}"),
        }
    }

    #[test]
    fn submitting_create_queues_the_batch_and_closes() {
        let mut dialog = Some(AssetDialog::Create {
            folder: "textures".to_string(),
            type_name: "pill_rendering::Material".to_string(),
            name: "rock".to_string(),
            kind: CreateKind::Asset,
            overwrite: None,
        });
        let mut pending = PendingEditorCommands::default();
        assert!(submit_create_dialog(&mut dialog, &mut pending));
        assert!(dialog.is_none());
        let batch = &read_pending_batches(&pending)[0];
        assert!(batch.is_recorded);
        assert_eq!(batch.history_label, "create asset rock");
        assert_eq!(
            batch.commands,
            vec![EditorCommand::CreateStandaloneAsset {
                type_name: "pill_rendering::Material".to_string(),
                folder: "textures".to_string(),
                name: "rock".to_string(),
                overwrite: None,
            }]
        );
    }

    /// A scene dialog opens on the scene type whatever the first type is, and
    /// refuses to open when no scene type is registered.
    #[test]
    fn a_scene_dialog_needs_the_scene_type_and_chooses_it() {
        let assets = vec![build_listing("scenes", "folder", false, false)];
        let mut selection = EditorSelection::default();
        selection.select_asset("scenes".to_string());
        let mut types_with_scene = build_standalone_types();
        types_with_scene.push(StandaloneAssetType {
            type_name: "pill_engine::Scene".to_string(),
            display_name: "Scene".to_string(),
            extension: "scene".to_string(),
        });
        let mut dialog = None;
        open_create_scene_dialog(
            &mut dialog,
            &selection,
            &assets,
            &types_with_scene,
            CreateKind::SaveWorld,
        );
        assert_eq!(
            dialog,
            Some(AssetDialog::Create {
                folder: "scenes".to_string(),
                type_name: "pill_engine::Scene".to_string(),
                name: String::new(),
                kind: CreateKind::SaveWorld,
                overwrite: None,
            })
        );

        let mut dialog_without_scene_type = None;
        open_create_scene_dialog(
            &mut dialog_without_scene_type,
            &selection,
            &assets,
            &build_standalone_types(),
            CreateKind::EmptyScene,
        );
        assert_eq!(
            dialog_without_scene_type, None,
            "without a scene type the dialog is refused"
        );
    }

    /// A scene create is one recorded step that clears the world and writes it,
    /// and a save-as writes the world to the path the dialog chose.
    #[test]
    fn submitting_a_scene_create_writes_the_chosen_path() {
        let mut dialog = Some(AssetDialog::Create {
            folder: "scenes".to_string(),
            type_name: "pill_engine::Scene".to_string(),
            name: "level two".to_string(),
            kind: CreateKind::EmptyScene,
            overwrite: None,
        });
        let mut pending = PendingEditorCommands::default();
        assert!(submit_create_dialog(&mut dialog, &mut pending));
        let batch = &read_pending_batches(&pending)[0];
        assert_eq!(batch.history_label, "create scene level two");
        assert_eq!(
            batch.commands,
            vec![
                EditorCommand::SceneNew,
                EditorCommand::SceneSaveAs {
                    path: "scenes/level two.scene".to_string()
                },
            ]
        );

        let mut save_as_dialog = Some(AssetDialog::Create {
            folder: String::new(),
            type_name: "pill_engine::Scene".to_string(),
            name: "copy".to_string(),
            kind: CreateKind::SaveWorld,
            overwrite: None,
        });
        let mut save_as_pending = PendingEditorCommands::default();
        assert!(submit_create_dialog(
            &mut save_as_dialog,
            &mut save_as_pending
        ));
        assert_eq!(
            read_pending_batches(&save_as_pending)[0].commands,
            vec![EditorCommand::SceneSaveAs {
                path: "copy.scene".to_string()
            }]
        );
    }

    #[test]
    fn submitting_create_needs_a_name_and_keeps_the_dialog() {
        let mut dialog = Some(AssetDialog::Create {
            folder: String::new(),
            type_name: "pill_rendering::Material".to_string(),
            name: "   ".to_string(),
            kind: CreateKind::Asset,
            overwrite: None,
        });
        let mut pending = PendingEditorCommands::default();
        assert!(!submit_create_dialog(&mut dialog, &mut pending));
        assert!(dialog.is_some());
        assert!(pending.batches.is_empty());
    }

    #[test]
    fn submitting_rename_builds_the_new_path() {
        let mut pending = PendingEditorCommands::default();
        let mut dialog = Some(AssetDialog::Rename {
            from: "textures/rock.png".to_string(),
            name: "stone".to_string(),
        });
        assert!(submit_rename_dialog(&mut dialog, &mut pending));
        assert!(dialog.is_none());
        let batch = &read_pending_batches(&pending)[0];
        assert_eq!(batch.history_label, "rename asset stone.png");
        assert_eq!(
            batch.commands,
            vec![EditorCommand::MoveAssetFile {
                from: "textures/rock.png".to_string(),
                to: "textures/stone.png".to_string(),
            }]
        );
    }

    #[test]
    fn rename_keeps_a_typed_extension_and_refuses_separators() {
        let mut pending = PendingEditorCommands::default();
        let mut dialog = Some(AssetDialog::Rename {
            from: "rock.png".to_string(),
            name: "stone.PNG".to_string(),
        });
        assert!(submit_rename_dialog(&mut dialog, &mut pending));
        assert_eq!(
            read_pending_batches(&pending)[0].commands,
            vec![EditorCommand::MoveAssetFile {
                from: "rock.png".to_string(),
                to: "stone.PNG".to_string(),
            }]
        );
        let mut dialog_with_separator_name = Some(AssetDialog::Rename {
            from: "rock.png".to_string(),
            name: "a/b".to_string(),
        });
        assert!(!submit_rename_dialog(
            &mut dialog_with_separator_name,
            &mut pending
        ));
        assert_eq!(pending.batches.len(), 1);
        assert!(dialog_with_separator_name.is_some());
    }

    #[test]
    fn toolbar_actions_check_the_selection() {
        let assets = vec![
            build_listing("textures", "folder", false, false),
            build_listing("textures/rock.png", "texture", false, true),
            build_listing("sourced.ini", "file", false, false),
        ];
        let mut pending = PendingEditorCommands::default();
        let mut selection = EditorSelection::default();
        // No selection: both refuse.
        assert!(!delete_selected_asset(&mut pending, &selection, &assets));
        assert!(!write_selected_asset_meta(
            &mut pending,
            &selection,
            &assets
        ));
        // A folder refuses the delete.
        selection.select_asset("textures".to_string());
        assert!(!delete_selected_asset(&mut pending, &selection, &assets));
        // A file deletes; a file with a sidecar refuses the meta write.
        selection.select_asset("textures/rock.png".to_string());
        assert!(delete_selected_asset(&mut pending, &selection, &assets));
        assert!(!write_selected_asset_meta(
            &mut pending,
            &selection,
            &assets
        ));
        // A sourced file without a sidecar takes the meta write.
        selection.select_asset("sourced.ini".to_string());
        assert!(write_selected_asset_meta(&mut pending, &selection, &assets));
        let history_labels: Vec<&str> = pending
            .batches
            .iter()
            .map(|batch| batch.history_label.as_str())
            .collect();
        assert_eq!(
            history_labels,
            vec!["delete asset textures/rock.png", "write meta sourced.ini"]
        );
    }

    #[test]
    fn a_drop_destination_refuses_the_same_parent() {
        assert_eq!(
            resolve_drop_destination("rock.png", "textures"),
            Some("textures/rock.png".to_string())
        );
        assert_eq!(
            resolve_drop_destination("textures/rock.png", "textures"),
            None
        );
        assert_eq!(
            resolve_drop_destination("textures/rock.png", "models"),
            Some("models/rock.png".to_string())
        );
    }
}
