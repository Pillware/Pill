//! The editor's open scene: which `.scene` the world came from, whether it
//! changed since the last save, and the file operations behind New, Open, Save
//! and Save As.
//!
//! # Responsibilities
//!
//! - [`SceneSession`]: the open scene's path and guid, and whether the world
//!   differs from that file. A world resource, so reloading the editor shell
//!   keeps the open document.
//! - [`start_new_scene`], [`open_scene`], [`write_scene`]: the scene commands
//!   behind New, Open and Save. Open and Save go through the engine's
//!   [`import_scene_document`], [`load_scene`] and [`save_scene`].
//!
//! # Design
//!
//! The engine owns serialization; this module owns the document's *identity* -
//! the path it was read from and the guid written into it. Save needs that
//! identity, and the scene title is built from it. Opening or starting a new
//! scene replaces the world, so the command history and the selection go with
//! it. The history's steps and the selection both name entities that the
//! previous document owned.

// Standard library
use std::path::{Path, PathBuf};

// External crates
use pill_core::telemetry::telemetry_target;
use pill_engine::{
    import_scene_document, load_scene, render_standalone, save_scene, scene_database, AssetGuid,
    AssetManager, Engine, ImportRegistry, Resource, Scene, SceneLoad, World,
};

// Current crate
use crate::browser;
use crate::editor_state::{EditorCommand, EditorSelection};
use crate::hooks::HookNotices;
use crate::inspector::shorten_type_name;
use crate::notices::Notification;
use crate::play_session::EditorPlaySession;
use crate::scene_file::{has_foreign_content, SceneFileWatch};
use crate::scene_revision::SceneRevisionTracker;

// =============================================================================
// Constants
// =============================================================================

/// How many broken references the notification about an opened scene names. The
/// log names all of them.
const REFERENCES_IN_NOTIFICATION: usize = 3;

// =============================================================================
// Types
// =============================================================================

/// Which `.scene` file the editor's world came from: its path and its guid.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct OpenScene {
    /// The scene's path below the asset directory, `/`-separated.
    pub path: String,
    /// The guid written into the file; Save keeps it, so references to the
    /// scene from other data stay valid.
    pub guid: AssetGuid,
}

/// The editor's document state: the scene file that is open, and which state of
/// it the world shows.
#[derive(Clone, Default)]
pub struct SceneSession {
    /// The scene file the world came from, or `None` when no file backs it
    /// (a new scene).
    pub open_scene: Option<OpenScene>,
    /// The state the world shows and the state the file holds, which the
    /// unsaved marker compares.
    pub scene_revisions: SceneRevisionTracker,
    /// Whether the scene's file changed since the editor read or wrote it.
    pub file_watch: SceneFileWatch,
}

/// What a save does when the scene's file changed outside the editor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangedFilePolicy {
    /// Write nothing and ask the person.
    Ask,
    /// Replace the file, because the person chose to.
    Replace,
}

impl Resource for SceneSession {
    /// Infrastructure, not game state: Play leaves this value alone and
    /// Stop does not restore it.
    fn play_state() -> pill_engine::resource::PlayState {
        pill_engine::resource::PlayState::Keep
    }
}

impl SceneSession {
    /// Register the resource, and keep the value already in the world, so a
    /// reload does not reset the open scene.
    pub fn ensure(world: &mut World) {
        crate::commands::ensure_resource::<SceneSession>(world);
    }

    /// Whether the world differs from the scene's file: it was edited since the
    /// last save, or the file was changed or deleted outside the editor.
    #[must_use]
    pub fn is_unsaved(&self) -> bool {
        self.scene_revisions.is_unsaved() || self.file_watch.change().is_some()
    }

    /// The open scene's name as a person reads it: the file name without its
    /// extension, or `None` when no scene file is open.
    #[must_use]
    pub fn scene_name(&self) -> Option<String> {
        let file_name = browser::split_file_name(&self.open_scene.as_ref()?.path);
        let name = file_name
            .rsplit_once('.')
            .map_or(file_name, |(stem, _extension)| stem);
        Some(name.to_string())
    }

    /// The open scene's display name: the scene's file name, or `untitled`,
    /// with ` *` appended while the scene has unsaved edits.
    #[must_use]
    pub fn scene_title(&self) -> String {
        let display_name = match &self.open_scene {
            Some(open) => browser::split_file_name(&open.path).to_string(),
            None => "untitled".to_string(),
        };
        if self.is_unsaved() {
            format!("{display_name} *")
        } else {
            display_name
        }
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// The scene's revision tracker, or `None` in a world without a scene session.
pub(crate) fn scene_revisions_mut(world: &mut World) -> Option<&mut SceneRevisionTracker> {
    world
        .get_resource_mut::<SceneSession>()
        .map(|session| &mut session.scene_revisions)
}

/// The revision the world shows now, or zero in a world without a scene
/// session.
pub(crate) fn read_current_revision(world: &World) -> u64 {
    world
        .get_resource::<SceneSession>()
        .map_or(0, |session| session.scene_revisions.current_revision())
}

/// Records a scene change that no command made and no undo step reverses, such
/// as a hot reload that reset component values. The scene then counts as
/// unsaved until the next save.
///
/// During Play the change is also recorded for the scene Stop brings back,
/// because a reload changes that scene's held copy too.
pub fn record_irreversible_scene_change(world: &mut World) {
    if let Some(scene_revisions) = scene_revisions_mut(world) {
        scene_revisions.record_irreversible_change();
    }
    if let Some(play_session) = world.get_resource_mut::<EditorPlaySession>() {
        play_session.record_irreversible_scene_change();
    }
}

/// Start an empty scene: every entity is removed, no file is open, and the
/// selection and history are cleared.
///
/// Returns how many entities were removed.
pub fn start_new_scene(engine: &mut Engine) -> usize {
    let removed_entity_count = clear_world(engine.world_mut());
    let world = engine.world_mut();
    if let Some(session) = world.get_resource_mut::<SceneSession>() {
        session.open_scene = None;
        session.file_watch = SceneFileWatch::default();
        session.scene_revisions.mark_saved();
    }
    reset_document_state(world);
    removed_entity_count
}

/// Open the scene at `path`, replacing the world's entities.
///
/// The path is below the asset directory; the file's own guid is kept, so
/// saving writes it back unchanged. The world is left as it was when the file
/// cannot be imported or carries no guid.
///
/// # Errors
///
/// Returns an error when the file cannot be imported: it is not a scene file,
/// no asset types are registered, or it fails to load. It also fails when the
/// file carries no guid.
pub fn open_scene(engine: &mut Engine, path: &str) -> Result<SceneLoad, String> {
    // Step 1: Read the document and its guid, before the world is touched.
    let (document, guid) = import_scene_document(engine, path)?;
    // A standalone scene carries its guid in the file's own header; the editor
    // needs it to save the file back under the same identity.
    let guid = guid.ok_or_else(|| format!("the scene file `{path}` carries no guid"))?;
    let file_watch = SceneFileWatch::from_content_hash(read_loaded_content_hash(engine, guid));
    // Step 2: Replace the world.
    let asset_database = scene_database(engine);
    clear_world(engine.world_mut());
    let scene_load = load_scene(engine, &asset_database, &document);
    // Step 3: Record the scene as the open document.
    let world = engine.world_mut();
    if let Some(session) = world.get_resource_mut::<SceneSession>() {
        session.open_scene = Some(OpenScene {
            path: path.to_string(),
            guid,
        });
        session.file_watch = file_watch;
        session.scene_revisions.mark_saved();
    }
    reset_document_state(world);
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        path,
        guid = %guid,
        entities = scene_load.entities,
        components = scene_load.components,
        unknown_components = scene_load.unknown_components.len(),
        unresolved_references = scene_load.unresolved_references.len(),
        "scene opened"
    );
    report_load_losses(world, path, &scene_load);
    Ok(scene_load)
}

/// Logs what the load of `scene_name` lost, and queues a notification that
/// names the first entity references it could not restore.
pub(crate) fn report_load_losses(world: &mut World, scene_name: &str, scene_load: &SceneLoad) {
    scene_load.log_losses(scene_name);
    let unresolved_references = &scene_load.unresolved_references;
    if unresolved_references.is_empty() {
        return;
    }
    let mut reference_descriptions: Vec<String> = unresolved_references
        .iter()
        .take(REFERENCES_IN_NOTIFICATION)
        .map(|reference| {
            format!(
                "{}.{} on entity {}",
                shorten_type_name(&reference.component),
                reference.field,
                reference.entity_id
            )
        })
        .collect();
    if unresolved_references.len() > REFERENCES_IN_NOTIFICATION {
        reference_descriptions.push(format!(
            "and {} more, listed in the Console",
            unresolved_references.len() - REFERENCES_IN_NOTIFICATION
        ));
    }
    crate::commands::ensure_resource::<HookNotices>(world).push(
        Notification::warning(format!("Broken entity references in {scene_name}")).with_detail(
            format!(
                "The entities they name could not be found: {}.",
                reference_descriptions.join(", ")
            ),
        ),
    );
}

/// Write the world to the open scene, or to `save_as_path` for a save-as.
///
/// Saving to the open scene keeps its guid; a save-as writes a fresh one
/// unless the target file already exists, in which case its guid is kept so
/// anything referencing it still resolves.
///
/// The file is read back after writing, so the loaded scene asset matches what
/// is on disk, and a file the engine cannot read is reported here instead of at
/// the next open.
///
/// When the open scene's file changed outside the editor, `changed_file_policy`
/// decides whether it is replaced. Asking sets the question in the session's
/// [`SceneFileWatch`] and writes nothing.
///
/// # Errors
///
/// Returns an error when the open scene's file changed outside the editor and
/// the person has to be asked first, when no asset types are registered, when no scene is open
/// and `save_as_path` is `None`, when no asset directory is mounted, or when
/// the engine has no [`AssetManager`].
///
/// It also fails when the document cannot be rendered or written, or when the
/// written file does not read back with the guid chosen for it.
pub fn write_scene(
    engine: &mut Engine,
    save_as_path: Option<&str>,
    changed_file_policy: ChangedFilePolicy,
) -> Result<OpenScene, String> {
    // Step 1: Find the open scene and the file to write.
    let import_registry = engine
        .world()
        .get_resource::<ImportRegistry>()
        .cloned()
        .ok_or_else(|| "no asset types are registered".to_string())?;
    let open_scene = engine
        .world()
        .get_resource::<SceneSession>()
        .and_then(|session| session.open_scene.clone());
    let target = save_as_path
        .map(str::to_string)
        .or_else(|| open_scene.as_ref().map(|open| open.path.clone()))
        .ok_or_else(|| "no scene is open; use Save Scene As".to_string())?;
    let asset_directory = pill_engine::asset_store::mounted_directory()
        .ok_or("no asset directory is mounted".to_owned())?;
    let scene_file_path = asset_directory.join(&target);
    let is_open_scene_target = open_scene.as_ref().is_some_and(|open| open.path == target);
    if is_open_scene_target && changed_file_policy == ChangedFilePolicy::Ask {
        refuse_changed_file(engine, &target, &scene_file_path)?;
    }

    // Step 2: Build the document and report what the file cannot hold.
    let (document, save_report) = {
        let world = engine.world();
        let assets = world
            .get_resource::<AssetManager>()
            .ok_or_else(|| "the engine has no AssetManager".to_string())?;
        save_scene(world, assets, &import_registry, None)
    };
    // Some fields cannot be written to the file: a list whose elements own data
    // of their own, a float that is NaN or infinite, and a handle to an asset
    // with no guid (game code created it instead of loading a file). Each one
    // is a loss the author has to see, so it is logged. The save still goes
    // ahead: refusing would stop a project that builds its meshes in code from
    // saving a scene.
    if !save_report.skipped_fields.is_empty() {
        pill_core::warn!(
            target: telemetry_target::EDITOR,
            count = save_report.skipped_fields.len(),
            fields = save_report.skipped_fields.join(", ").as_str(),
            "scene fields not written"
        );
    }
    // A component the field layer cannot reach is left out of the file, so
    // reopening the scene brings the entity back without it. Here too the save
    // goes ahead, and the author is told which components were dropped.
    if !save_report.skipped_components.is_empty() {
        pill_core::warn!(
            target: telemetry_target::EDITOR,
            count = save_report.skipped_components.len(),
            components = save_report.skipped_components.join(", ").as_str(),
            "scene components not written"
        );
    }

    // Step 3: Choose the guid and write the file.
    let guid = match (open_scene.as_ref(), save_as_path) {
        // Save to the open scene: keep its guid.
        (Some(open), None) => open.guid,
        // Save As onto an existing scene file: keep the guid that file holds.
        _ if scene_file_path.is_file() => match read_existing_guid(engine, &target) {
            Some(guid) => guid,
            None => generate_scene_guid()?,
        },
        _ => generate_scene_guid()?,
    };
    let bytes = render_standalone::<Scene>(guid, &document)
        .map_err(|error| format!("the scene cannot be rendered: {error}"))?;
    crate::editor_files::write_bytes(&scene_file_path, &bytes).map_err(|error| error.message())?;

    // Step 4: Read the file back and record it as the open scene. A file the
    // engine cannot read fails here rather than at the next open.
    let reimported_scene = {
        let assets = engine
            .world_mut()
            .get_resource_mut::<AssetManager>()
            .ok_or_else(|| "the engine has no AssetManager".to_string())?;
        assets
            .reimport_standalone::<Scene>(Path::new(&target))
            .map_err(|error| format!("`{target}` was written but did not load back: {error}"))?
    };
    if reimported_scene.guid != Some(guid) {
        return Err(format!(
            "`{target}` was written with guid {guid} but reads back as {}",
            reimported_scene
                .guid
                .map_or_else(|| "none".to_owned(), |guid| guid.to_string())
        ));
    }
    let saved_scene = OpenScene { path: target, guid };
    let file_watch = SceneFileWatch::from_content_hash(read_loaded_content_hash(engine, guid));
    let world = engine.world_mut();
    if let Some(session) = world.get_resource_mut::<SceneSession>() {
        session.open_scene = Some(saved_scene.clone());
        session.file_watch = file_watch;
        session.scene_revisions.mark_saved();
    }
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        path = saved_scene.path.as_str(),
        guid = %saved_scene.guid,
        entities = document.entities.len(),
        components = save_report.components,
        "scene saved"
    );
    Ok(saved_scene)
}

/// Refuses a save whose target changed outside the editor, and asks the person
/// what to do with it.
///
/// # Errors
///
/// Returns the refusal when the file at `scene_file_path` holds content the
/// editor did not read or write.
fn refuse_changed_file(
    engine: &mut Engine,
    scene_path: &str,
    scene_file_path: &Path,
) -> Result<(), String> {
    let Some(session) = engine.world_mut().get_resource_mut::<SceneSession>() else {
        return Ok(());
    };
    if !has_foreign_content(&session.file_watch, scene_file_path) {
        return Ok(());
    }
    session.file_watch.ask_before_replacing();
    Err(format!(
        "`{scene_path}` changed outside the editor; replace it or reload it first"
    ))
}

/// The hash of the file content the loaded scene `guid` was built from.
fn read_loaded_content_hash(engine: &Engine, guid: AssetGuid) -> Option<u64> {
    engine
        .world()
        .get_resource::<AssetManager>()?
        .find_standalone_content_hash(guid)
}

/// The guid the scene file at `scene_path` already carries, or `None` when it
/// cannot be read.
fn read_existing_guid(engine: &mut Engine, scene_path: &str) -> Option<AssetGuid> {
    let assets = engine.world_mut().get_resource_mut::<AssetManager>()?;
    assets
        .import_standalone_asset::<Scene>(Path::new(scene_path))
        .ok()
        .and_then(|imported| imported.guid)
}

/// A fresh guid for a scene file that does not exist yet.
///
/// # Errors
///
/// Returns an error when the platform random source cannot produce one.
fn generate_scene_guid() -> Result<AssetGuid, String> {
    AssetGuid::random().map_err(|error| format!("no random source for a scene guid: {error}"))
}

/// Destroy every entity and return how many there were. A destroy that fails
/// is ignored.
pub(crate) fn clear_world(world: &mut World) -> usize {
    let entities: Vec<_> = world
        .entity_rows()
        .into_iter()
        .map(|row| row.entity)
        .collect();
    for entity in &entities {
        let _ = world.destroy_entity(*entity);
    }
    entities.len()
}

/// Forget the selection and the recorded history. Both name entities that
/// belonged to the document this scene replaced.
pub(crate) fn reset_document_state(world: &mut World) {
    if let Some(selection) = world.get_resource_mut::<EditorSelection>() {
        *selection = EditorSelection::default();
    }
    if let Some(history) = world.get_resource_mut::<crate::history::CommandHistory>() {
        history.clear();
    }
}

/// Whether `command` changes which scene document is open. The scene commands
/// are not undoable edits and never mark it unsaved.
#[must_use]
pub fn is_document_command(command: &EditorCommand) -> bool {
    matches!(
        command,
        EditorCommand::SceneNew
            | EditorCommand::SceneOpen { .. }
            | EditorCommand::SceneSave
            | EditorCommand::SceneReplaceFile
            | EditorCommand::SceneKeepOpen
            | EditorCommand::SceneRecover
            | EditorCommand::SceneDiscardRecovery
            | EditorCommand::SceneSaveAs { .. }
    )
}

/// Add the `.scene` extension to `requested_name` when it has none.
///
/// Surrounding spaces are trimmed, and the extension is matched in any letter
/// case, so `My Scene.SCENE` is left alone.
#[must_use]
pub fn build_scene_file_name(requested_name: &str) -> String {
    let trimmed = requested_name.trim();
    if trimmed.to_ascii_lowercase().ends_with(".scene") {
        trimmed.to_string()
    } else {
        format!("{trimmed}.scene")
    }
}

/// The path a Save As defaults to: the open scene's path, or
/// `scenes/untitled.scene` when no scene file is open.
#[must_use]
pub fn compute_default_save_path(scene_session: &SceneSession) -> String {
    match &scene_session.open_scene {
        Some(open) => open.path.clone(),
        None => PathBuf::from("scenes")
            .join(build_scene_file_name("untitled"))
            .to_string_lossy()
            .replace('\\', "/"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The name drops the folders and the extension and never carries the
    /// unsaved marker, and a session with no file has none.
    #[test]
    fn a_scene_is_named_after_its_file() {
        let mut session = SceneSession::default();
        assert_eq!(session.scene_name(), None);
        session.open_scene = Some(OpenScene {
            path: "scenes/first.level.scene".to_string(),
            guid: AssetGuid::random().unwrap(),
        });
        session.scene_revisions.record_edit();
        assert_eq!(session.scene_name().as_deref(), Some("first.level"));
    }
}

#[cfg(test)]
mod scene_workflow_tests;
