//! The recovery copy of a scene with unsaved edits, and the offer to open it
//! after a run that did not end cleanly.
//!
//! # Responsibilities
//!
//! - [`SceneRecovery`]: where the copy lives, which state of the scene it
//!   holds, and the copy a previous run left behind.
//! - [`autosave_scene`]: writes the copy when the scene changed since the last
//!   write, and deletes it once the scene is saved.
//! - [`recover_scene`] / [`discard_recovery`]: the two answers to the offer.
//! - [`finish_scene_recovery`]: deletes the copy when the editor quits.
//!
//! # Design
//!
//! The copy holds the same document a save writes, built by the same writer. It
//! is stored with the editor's other state and never in the project, so it is
//! not an asset, and the scene's own file is never written. The file's name
//! contains a hash of the asset directory, so each project has its own copy.
//!
//! The copy also keeps the hash of the scene file's content. A recovered scene
//! hands that hash to its [`SceneFileWatch`], so a file that changed since the
//! crash is noticed like any other outside edit and a save asks first.
//!
//! No copy is written while an offer waits for its answer, because the write
//! would replace the very copy that is offered. None is written during Play
//! either: the world is the game's then, and the copy from before Play stays.

// Standard library
use std::path::PathBuf;
use std::sync::Arc;

// External crates
use pill_core::telemetry::telemetry_target;
use pill_engine::{
    hash_file_content, load_scene, save_scene, scene_database, AssetManager, Engine,
    ImportRegistry, Resource, RunMode, SceneDocument, World,
};
use serde::{Deserialize, Serialize};

// Current crate
use crate::browser;
use crate::scene_file::SceneFileWatch;
use crate::scene_revision::SceneRevisionTracker;
use crate::scene_workflow::{
    clear_world, report_load_losses, reset_document_state, OpenScene, SceneSession,
};

// =============================================================================
// Constants
// =============================================================================

/// The version of the recovery copy. A copy with any other version is ignored.
const SCENE_RECOVERY_VERSION: u32 = 1;

// =============================================================================
// Types
// =============================================================================

/// The recovery copy as its file holds it.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct SceneRecoveryDocument {
    /// The copy's version ([`SCENE_RECOVERY_VERSION`]).
    version: u32,
    /// The scene file that was open, or `None` for a scene never saved.
    open_scene: Option<OpenScene>,
    /// The hash of the content that file had when the editor last read or
    /// wrote it.
    file_content_hash: Option<u64>,
    /// The scene with its unsaved edits.
    scene: SceneDocument,
}

/// What the person is told about a scene they can recover.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SceneRecoveryOffer {
    /// The scene's file name, or `untitled` for a scene never saved.
    pub scene_name: String,
    /// Whether the scene's file is gone or changed since the copy was written.
    pub is_file_changed: bool,
}

/// The state of the scene that a recovery copy holds.
#[derive(Clone, Debug, PartialEq, Eq)]
struct CopiedSceneState {
    /// The scene file that was open.
    open_scene: Option<OpenScene>,
    /// The revision the world showed.
    scene_revisions: SceneRevisionTracker,
}

/// Keeps the recovery copy current, and holds the one a previous run left.
#[derive(Clone, Debug, Default)]
pub struct SceneRecovery {
    /// The directory the copy is written to, or `None` when this editor keeps
    /// no copy.
    directory: Option<PathBuf>,
    /// The state the copy holds, when this run wrote one.
    copied_state: Option<CopiedSceneState>,
    /// The copy a previous run left, until the person answers the offer.
    offered_copy: Option<Arc<SceneRecoveryDocument>>,
    /// What the person is told about [`Self::offered_copy`].
    offer: Option<SceneRecoveryOffer>,
}

impl Resource for SceneRecovery {
    /// Editor state, not game state: Play leaves this value alone and Stop
    /// does not restore it.
    fn play_state() -> pill_engine::resource::PlayState {
        pill_engine::resource::PlayState::Keep
    }
}

impl SceneRecovery {
    /// The offer that waits for the person's answer.
    #[must_use]
    pub fn offer(&self) -> Option<&SceneRecoveryOffer> {
        self.offer.as_ref()
    }

    /// Takes the offered copy, which answers the offer.
    fn take_offered_copy(&mut self) -> Option<Arc<SceneRecoveryDocument>> {
        self.offer = None;
        self.offered_copy.take()
    }

    /// The recovery copy's path for the mounted project, or `None` when this
    /// editor keeps no copy.
    fn copy_path(&self) -> Option<PathBuf> {
        let asset_directory = pill_engine::asset_store::mounted_directory()?;
        let project_hash = hash_file_content(asset_directory.to_string_lossy().as_bytes());
        Some(self.directory.as_ref()?.join(format!(
            "editor_egui_recovery_scene_{project_hash:016x}.yaml"
        )))
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Starts keeping a recovery copy in `directory`, and offers the copy an
/// earlier run left there for the mounted project.
///
/// A copy this build cannot read is reported and left alone, so the build that
/// wrote it can still offer it.
pub fn start_scene_recovery(world: &mut World, directory: PathBuf) {
    let mut scene_recovery = SceneRecovery {
        directory: Some(directory),
        ..SceneRecovery::default()
    };
    if let Some(copy_path) = scene_recovery.copy_path() {
        match crate::editor_files::read_yaml::<SceneRecoveryDocument>(&copy_path) {
            Ok(Some(copy)) if copy.version == SCENE_RECOVERY_VERSION => {
                let offer = describe_copy(&copy);
                pill_core::info!(
                    target: telemetry_target::EDITOR,
                    scene = offer.scene_name.as_str(),
                    entities = copy.scene.entities.len(),
                    file_changed = offer.is_file_changed,
                    "unsaved scene offered for recovery"
                );
                scene_recovery.offer = Some(offer);
                scene_recovery.offered_copy = Some(Arc::new(copy));
            }
            Ok(None) => {}
            Ok(Some(copy)) => warn_unreadable_copy(&format!("its version is {}", copy.version)),
            Err(error) => warn_unreadable_copy(&error.message()),
        }
    }
    world.insert_resource(scene_recovery);
}

/// Reports a recovery copy this build cannot offer.
fn warn_unreadable_copy(reason: &str) {
    pill_core::warn!(
        target: telemetry_target::EDITOR,
        reason,
        "scene recovery copy ignored"
    );
}

/// Builds the offer for `copy`, comparing the scene's file with the content the
/// copy started from.
fn describe_copy(copy: &SceneRecoveryDocument) -> SceneRecoveryOffer {
    let Some(open_scene) = &copy.open_scene else {
        return SceneRecoveryOffer {
            scene_name: "untitled".to_string(),
            is_file_changed: false,
        };
    };
    let file_content_hash = pill_engine::asset_store::mounted_directory()
        .and_then(|asset_directory| std::fs::read(asset_directory.join(&open_scene.path)).ok())
        .map(|bytes| hash_file_content(&bytes));
    SceneRecoveryOffer {
        scene_name: browser::split_file_name(&open_scene.path).to_string(),
        is_file_changed: file_content_hash != copy.file_content_hash,
    }
}

/// Brings the recovery copy up to date with the scene.
///
/// A scene with unsaved edits is written when it changed since the last write,
/// and a saved scene needs no copy, so the copy is deleted. Nothing happens
/// during Play or while an offer waits for its answer.
pub fn autosave_scene(engine: &mut Engine) {
    // Step 1: Compare the scene with the state the copy holds.
    if engine.run_mode() == RunMode::Playing {
        return;
    }
    let world = engine.world();
    let (Some(scene_recovery), Some(session)) = (
        world.get_resource::<SceneRecovery>(),
        world.get_resource::<SceneSession>(),
    ) else {
        return;
    };
    let Some(copy_path) = scene_recovery.copy_path() else {
        return;
    };
    if scene_recovery.offered_copy.is_some() {
        return;
    }
    let scene_state = session.is_unsaved().then(|| CopiedSceneState {
        open_scene: session.open_scene.clone(),
        scene_revisions: session.scene_revisions,
    });
    if scene_state == scene_recovery.copied_state {
        return;
    }

    // Step 2: Write the copy, or delete it when the scene is saved.
    if scene_state.is_some() {
        let (Some(import_registry), Some(assets)) = (
            world.get_resource::<ImportRegistry>(),
            world.get_resource::<AssetManager>(),
        ) else {
            return;
        };
        let (scene, _) = save_scene(world, assets, import_registry, None);
        let copy = SceneRecoveryDocument {
            version: SCENE_RECOVERY_VERSION,
            open_scene: session.open_scene.clone(),
            file_content_hash: session.file_watch.known_content_hash(),
            scene,
        };
        match crate::editor_files::write_yaml(&copy_path, &copy) {
            Ok(()) => pill_core::debug!(
                target: telemetry_target::EDITOR,
                entities = copy.scene.entities.len(),
                "scene recovery copy written"
            ),
            Err(error) => pill_core::warn!(
                target: telemetry_target::EDITOR,
                reason = error.message().as_str(),
                "scene recovery copy failed"
            ),
        }
    } else {
        remove_copy(&copy_path);
    }

    // Step 3: Remember the state either way. A failed write is tried again at
    // the next edit, not at every check.
    if let Some(scene_recovery) = engine.world_mut().get_resource_mut::<SceneRecovery>() {
        scene_recovery.copied_state = scene_state;
    }
}

/// Opens the offered copy in place of the world's entities, as an unsaved
/// scene. The scene's own file is not touched.
///
/// # Errors
///
/// Returns an error when no copy is offered.
pub fn recover_scene(engine: &mut Engine) -> Result<(), String> {
    // Step 1: Take the copy. Its file stays until the next autosave replaces
    // it, so a crash before then loses nothing.
    let copy = engine
        .world_mut()
        .get_resource_mut::<SceneRecovery>()
        .and_then(SceneRecovery::take_offered_copy)
        .ok_or_else(|| "no scene is offered for recovery".to_string())?;
    // Step 2: Replace the world.
    let asset_database = scene_database(engine);
    clear_world(engine.world_mut());
    let scene_load = load_scene(engine, &asset_database, &copy.scene);
    let scene_name = describe_copy(&copy).scene_name;
    // Step 3: Record the scene as the open document, with edits no undo step
    // reverses.
    let world = engine.world_mut();
    if let Some(session) = world.get_resource_mut::<SceneSession>() {
        session.open_scene.clone_from(&copy.open_scene);
        session.file_watch = SceneFileWatch::from_content_hash(copy.file_content_hash);
        session.scene_revisions.mark_saved();
        session.scene_revisions.record_irreversible_change();
    }
    reset_document_state(world);
    pill_core::info!(
        target: telemetry_target::EDITOR,
        scene = scene_name.as_str(),
        entities = scene_load.entities,
        components = scene_load.components,
        "unsaved scene recovered"
    );
    report_load_losses(world, &scene_name, &scene_load);
    Ok(())
}

/// Declines the offer and deletes the copy. The world and the scene's file stay
/// as they are.
///
/// # Errors
///
/// Returns an error when no copy is offered.
pub fn discard_recovery(world: &mut World) -> Result<(), String> {
    let scene_recovery = world
        .get_resource_mut::<SceneRecovery>()
        .ok_or_else(|| "this editor keeps no recovery copy".to_string())?;
    scene_recovery
        .take_offered_copy()
        .ok_or_else(|| "no scene is offered for recovery".to_string())?;
    if let Some(copy_path) = scene_recovery.copy_path() {
        remove_copy(&copy_path);
    }
    pill_core::info!(
        target: telemetry_target::EDITOR,
        "scene recovery discarded"
    );
    Ok(())
}

/// Deletes the copy when the editor quits on purpose. A copy whose offer was
/// not answered stays, so the next run offers it again.
pub fn finish_scene_recovery(world: &World) {
    let Some(scene_recovery) = world.get_resource::<SceneRecovery>() else {
        return;
    };
    if scene_recovery.offered_copy.is_some() || scene_recovery.copied_state.is_none() {
        return;
    }
    if let Some(copy_path) = scene_recovery.copy_path() {
        remove_copy(&copy_path);
    }
}

/// Deletes the copy at `copy_path`, and reports a failure.
fn remove_copy(copy_path: &std::path::Path) {
    if let Err(error) = crate::editor_files::remove(copy_path) {
        pill_core::warn!(
            target: telemetry_target::EDITOR,
            reason = error.message().as_str(),
            "scene recovery copy could not be removed"
        );
    }
}

#[cfg(test)]
mod scene_recovery_tests;
