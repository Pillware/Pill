//! Tests for the recovery copy of a scene with unsaved edits.
//!
//! # Responsibilities
//!
//! - Write the copy in one engine, start a second one over the same
//!   directories the way a run after a crash does, and check both answers.

// Standard library
use std::path::PathBuf;

// External crates
use pill_engine::{Engine, RunMode, Scene};

// Current crate
use super::{
    autosave_scene, finish_scene_recovery, start_scene_recovery, SceneRecovery, SceneRecoveryOffer,
};
use crate::commands::ensure_command_resources;
use crate::editor_state::EditorCommand;
use crate::scene_workflow::{open_scene, write_scene, ChangedFilePolicy, SceneSession};

// =============================================================================
// Fixtures
// =============================================================================

/// The path the tests save the scene under.
const SCENE_PATH: &str = "level.scene";

/// One project's asset directory and the editor's state directory, which
/// outlive the engines the tests start over them.
struct EditorDirectories {
    /// The directory both others are in.
    root_directory: PathBuf,
    /// The mounted asset directory.
    asset_directory: PathBuf,
    /// The directory the recovery copy is written to.
    state_directory: PathBuf,
    /// Held for the whole test, because the mounted directory is one global.
    _directory_guard: std::sync::MutexGuard<'static, ()>,
}

impl EditorDirectories {
    /// Creates empty directories and mounts the asset directory.
    fn new(scenario_name: &str) -> Self {
        let directory_guard = crate::test_support::lock_asset_mount();
        let root_directory = std::env::temp_dir().join(format!(
            "pill-editor-scene-recovery-{scenario_name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root_directory);
        let asset_directory = root_directory.join("res");
        std::fs::create_dir_all(&asset_directory).expect("the directory is created");
        pill_engine::asset_store::mount_directory(&asset_directory);
        Self {
            state_directory: root_directory.join("state"),
            asset_directory,
            root_directory,
            _directory_guard: directory_guard,
        }
    }

    /// Starts an editor world the way a new run does.
    fn start_run(&self) -> Engine {
        let mut engine = Engine::new();
        engine.set_run_mode(RunMode::Editing);
        let world = engine.world_mut();
        world.register_standalone_asset::<Scene>();
        ensure_command_resources(world);
        start_scene_recovery(world, self.state_directory.clone());
        engine
    }

    /// Starts a run, saves an empty scene and adds one unsaved entity to it.
    fn start_run_with_unsaved_edit(&self) -> Engine {
        let mut engine = self.start_run();
        write_scene(&mut engine, Some(SCENE_PATH), ChangedFilePolicy::Ask)
            .expect("the scene saves");
        add_entity(&mut engine);
        engine
    }

    /// How many files the state directory holds.
    fn count_state_files(&self) -> usize {
        std::fs::read_dir(&self.state_directory).map_or(0, Iterator::count)
    }

    /// The scene file's text.
    fn read_scene_file(&self) -> String {
        std::fs::read_to_string(self.asset_directory.join(SCENE_PATH)).expect("the scene reads")
    }
}

impl Drop for EditorDirectories {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root_directory);
    }
}

/// Adds one entity through a command.
fn add_entity(engine: &mut Engine) {
    apply(
        engine,
        EditorCommand::CreateEntity {
            components: Vec::new(),
            placeholder: None,
        },
    );
}

/// Applies one command that has to succeed.
fn apply(engine: &mut Engine, command: EditorCommand) {
    let outcome = EditorCommand::apply_recorded(engine, &[command]);
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
}

/// What the run offers to recover.
fn read_offer(engine: &Engine) -> Option<SceneRecoveryOffer> {
    engine
        .world()
        .get_resource::<SceneRecovery>()?
        .offer()
        .cloned()
}

/// The scene session.
fn read_session(engine: &Engine) -> &SceneSession {
    engine
        .world()
        .get_resource::<SceneSession>()
        .expect("the session exists")
}

/// How many entities the world holds.
fn count_entities(engine: &Engine) -> usize {
    engine.world().entity_rows().len()
}

// =============================================================================
// The answers
// =============================================================================

/// A run that ended with unsaved edits offers them to the next one, which opens
/// them as an unsaved scene under the same file and leaves the file alone.
#[test]
fn a_recovered_scene_is_open_and_unsaved() {
    let directories = EditorDirectories::new("recover");
    let mut crashed_run = directories.start_run_with_unsaved_edit();
    autosave_scene(&mut crashed_run);
    let saved_text = directories.read_scene_file();

    let mut engine = directories.start_run();
    assert_eq!(
        read_offer(&engine),
        Some(SceneRecoveryOffer {
            scene_name: SCENE_PATH.to_string(),
            is_file_changed: false,
        })
    );
    // An unanswered offer survives an edit and a clean exit.
    add_entity(&mut engine);
    autosave_scene(&mut engine);
    finish_scene_recovery(engine.world());
    assert_eq!(directories.count_state_files(), 1);

    apply(&mut engine, EditorCommand::SceneRecover);
    assert_eq!(read_offer(&engine), None);
    assert_eq!(count_entities(&engine), 1);
    let session = read_session(&engine);
    assert!(session.is_unsaved());
    assert_eq!(session.scene_name().as_deref(), Some("level"));
    assert_eq!(directories.read_scene_file(), saved_text);

    // The recovered edits stay covered until they are saved.
    autosave_scene(&mut engine);
    assert_eq!(directories.count_state_files(), 1);
    apply(&mut engine, EditorCommand::SceneSave);
    assert_ne!(directories.read_scene_file(), saved_text);
    autosave_scene(&mut engine);
    assert_eq!(directories.count_state_files(), 0);
}

/// Declining deletes the copy and changes neither the file nor what a later
/// Open shows.
#[test]
fn a_declined_scene_stays_as_last_saved() {
    let directories = EditorDirectories::new("decline");
    let mut crashed_run = directories.start_run_with_unsaved_edit();
    autosave_scene(&mut crashed_run);
    let saved_text = directories.read_scene_file();

    let mut engine = directories.start_run();
    apply(&mut engine, EditorCommand::SceneDiscardRecovery);
    assert_eq!(read_offer(&engine), None);
    assert_eq!(directories.count_state_files(), 0);
    assert_eq!(count_entities(&engine), 0);
    assert_eq!(directories.read_scene_file(), saved_text);
    open_scene(&mut engine, SCENE_PATH).expect("the scene opens");
    assert_eq!(count_entities(&engine), 0);
    assert!(!read_session(&engine).is_unsaved());

    assert_eq!(read_offer(&directories.start_run()), None);
}

/// A scene file that changed after the crash is named in the offer, and a save
/// of the recovered scene asks before it replaces the file.
#[test]
fn a_file_that_changed_since_the_crash_is_not_overwritten() {
    let directories = EditorDirectories::new("changed-file");
    let mut crashed_run = directories.start_run_with_unsaved_edit();
    autosave_scene(&mut crashed_run);
    let changed_text = format!("{}\n", directories.read_scene_file());
    std::fs::write(directories.asset_directory.join(SCENE_PATH), &changed_text).unwrap();

    let mut engine = directories.start_run();
    assert!(read_offer(&engine).is_some_and(|offer| offer.is_file_changed));
    apply(&mut engine, EditorCommand::SceneRecover);
    let save_outcome = EditorCommand::apply_recorded(&mut engine, &[EditorCommand::SceneSave]);
    assert_eq!(save_outcome.failures.len(), 1);
    assert_eq!(directories.read_scene_file(), changed_text);
}

// =============================================================================
// When the copy is written
// =============================================================================

/// The copy is written once per change and never during Play, and a clean exit
/// deletes it.
#[test]
fn the_copy_follows_the_unsaved_state() {
    let directories = EditorDirectories::new("autosave");
    let mut engine = directories.start_run();
    autosave_scene(&mut engine);
    assert_eq!(directories.count_state_files(), 0, "nothing is unsaved yet");

    // A copy that is already current is not written again.
    write_scene(&mut engine, Some(SCENE_PATH), ChangedFilePolicy::Ask).unwrap();
    add_entity(&mut engine);
    autosave_scene(&mut engine);
    assert_eq!(directories.count_state_files(), 1);
    std::fs::remove_dir_all(&directories.state_directory).unwrap();
    autosave_scene(&mut engine);
    assert_eq!(directories.count_state_files(), 0);

    // The game's world is never copied.
    engine.set_run_mode(RunMode::Playing);
    add_entity(&mut engine);
    autosave_scene(&mut engine);
    assert_eq!(directories.count_state_files(), 0);

    engine.set_run_mode(RunMode::Editing);
    autosave_scene(&mut engine);
    assert_eq!(directories.count_state_files(), 1);
    finish_scene_recovery(engine.world());
    assert_eq!(directories.count_state_files(), 0);
}

/// Another project's copy is not offered.
#[test]
fn each_project_has_its_own_copy() {
    let directories = EditorDirectories::new("projects");
    let mut crashed_run = directories.start_run_with_unsaved_edit();
    autosave_scene(&mut crashed_run);

    let other_asset_directory = directories.root_directory.join("other_res");
    std::fs::create_dir_all(&other_asset_directory).unwrap();
    pill_engine::asset_store::mount_directory(&other_asset_directory);
    assert_eq!(read_offer(&directories.start_run()), None);
    pill_engine::asset_store::mount_directory(&directories.asset_directory);
    assert!(read_offer(&directories.start_run()).is_some());
}
