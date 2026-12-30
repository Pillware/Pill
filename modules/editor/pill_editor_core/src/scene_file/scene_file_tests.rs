//! Tests for noticing that the open scene's file changed outside the editor.
//!
//! # Responsibilities
//!
//! - Save, open, edit, delete and move a real scene file, and check what the
//!   watch reports, what a save does and when the scene counts as unsaved.

// Standard library
use std::path::PathBuf;

// External crates
use pill_engine::{AssetDatabase, Engine, ImportRegistry, RunMode, Scene};

// Current crate
use super::{watch_open_scene_file, SceneFileChange, SceneFileQuestion, CHECK_INTERVAL_MILLIS};
use crate::commands::ensure_command_resources;
use crate::editor_state::{ComponentSeed, EditorCommand};
use crate::notices::Notification;
use crate::scene_workflow::{open_scene, write_scene, ChangedFilePolicy, SceneSession};

// =============================================================================
// Fixtures
// =============================================================================

/// The path the tests save the scene under.
const SCENE_PATH: &str = "level.scene";

/// An editor world with one saved scene in a directory of its own.
struct SceneOnDisk {
    /// The engine the scene is open in.
    engine: Engine,
    /// The mounted asset directory.
    asset_directory: PathBuf,
    /// The clock the checks run on.
    now_millis: u64,
    /// Held for the whole test, because the mounted directory is one global.
    _directory_guard: std::sync::MutexGuard<'static, ()>,
}

impl SceneOnDisk {
    /// Mounts a fresh directory and saves an empty scene into it.
    fn new(scenario_name: &str) -> Self {
        let directory_guard = crate::test_support::lock_asset_mount();
        let asset_directory = std::env::temp_dir().join(format!(
            "pill-editor-scene-file-{scenario_name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&asset_directory);
        std::fs::create_dir_all(&asset_directory).expect("the directory is created");
        pill_engine::asset_store::mount_directory(&asset_directory);
        let mut engine = Engine::new();
        engine.set_run_mode(RunMode::Editing);
        let world = engine.world_mut();
        world.register_standalone_asset::<Scene>();
        ensure_command_resources(world);
        SceneSession::ensure(world);
        write_scene(&mut engine, Some(SCENE_PATH), ChangedFilePolicy::Ask)
            .expect("the scene saves");
        let mut scene_on_disk = Self {
            engine,
            asset_directory,
            now_millis: 0,
            _directory_guard: directory_guard,
        };
        assert!(scene_on_disk.check_until_settled().is_none());
        scene_on_disk
    }

    /// Runs enough checks for a change to be noticed, and returns the first
    /// notification they raise.
    fn check_until_settled(&mut self) -> Option<Notification> {
        let mut first_notification = None;
        for _ in 0..3 {
            self.now_millis += CHECK_INTERVAL_MILLIS;
            let notification = watch_open_scene_file(&mut self.engine, self.now_millis);
            first_notification = first_notification.or(notification);
        }
        first_notification
    }

    /// The scene file's text.
    fn read_file(&self) -> String {
        std::fs::read_to_string(self.asset_directory.join(SCENE_PATH)).expect("the scene reads")
    }

    /// Changes the scene file the way another program would, and returns its
    /// new text.
    fn edit_file(&self) -> String {
        let edited_text = format!("{}\n", self.read_file());
        std::fs::write(self.asset_directory.join(SCENE_PATH), &edited_text)
            .expect("the scene is edited");
        edited_text
    }

    /// Adds an entity through a command, so the scene has an unsaved edit.
    fn edit_scene(&mut self) {
        let command = EditorCommand::CreateEntity {
            components: Vec::<ComponentSeed>::new(),
            placeholder: None,
        };
        EditorCommand::apply_recorded(&mut self.engine, &[command]);
        assert!(self.session().scene_revisions.is_unsaved());
    }

    /// The scene session.
    fn session(&self) -> &SceneSession {
        self.engine
            .world()
            .get_resource::<SceneSession>()
            .expect("the session exists")
    }

    /// Applies one command and returns whether it succeeded.
    fn apply(&mut self, command: EditorCommand) -> bool {
        EditorCommand::apply_recorded(&mut self.engine, &[command])
            .failures
            .is_empty()
    }
}

impl Drop for SceneOnDisk {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.asset_directory);
    }
}

// =============================================================================
// Edits
// =============================================================================

/// The editor's own save is not a change, and the loaded scene already has the
/// written content, so a file watcher has nothing to read again.
#[test]
fn a_save_is_not_a_change() {
    let mut scene_on_disk = SceneOnDisk::new("own-save");
    scene_on_disk.edit_scene();
    assert!(scene_on_disk.apply(EditorCommand::SceneSave));

    assert!(scene_on_disk.check_until_settled().is_none());
    assert_eq!(scene_on_disk.session().file_watch.change(), None);
    assert!(!scene_on_disk.session().is_unsaved());
    let world = scene_on_disk.engine.world();
    let import_registry = world.get_resource::<ImportRegistry>().unwrap();
    let assets = world.get_resource::<pill_engine::AssetManager>().unwrap();
    assert!(import_registry.is_file_content_loaded(assets, SCENE_PATH.as_ref()));
}

/// Without unsaved edits the change is a question. Keeping the scene leaves it
/// unsaved, and a later save still asks before it replaces the file.
#[test]
fn an_edit_to_a_saved_scenes_file_asks_whether_to_reload() {
    let mut scene_on_disk = SceneOnDisk::new("saved-scene");
    let edited_text = scene_on_disk.edit_file();

    scene_on_disk.check_until_settled();
    let file_watch = &scene_on_disk.session().file_watch;
    assert_eq!(file_watch.change(), Some(SceneFileChange::Edited));
    assert_eq!(file_watch.question(), Some(SceneFileQuestion::ReloadOrKeep));

    assert!(scene_on_disk.apply(EditorCommand::SceneKeepOpen));
    scene_on_disk.check_until_settled();
    assert_eq!(scene_on_disk.session().file_watch.question(), None);
    assert!(scene_on_disk.session().is_unsaved());

    assert!(!scene_on_disk.apply(EditorCommand::SceneSave));
    assert_eq!(scene_on_disk.read_file(), edited_text);
    assert_eq!(
        scene_on_disk.session().file_watch.question(),
        Some(SceneFileQuestion::ReplaceOrReload)
    );
}

/// With unsaved edits the change is a notification, and only the answer to the
/// save's question replaces the file.
#[test]
fn a_save_asks_before_it_replaces_an_edited_file() {
    let mut scene_on_disk = SceneOnDisk::new("unsaved-scene");
    scene_on_disk.edit_scene();
    let edited_text = scene_on_disk.edit_file();

    // The save checks the file itself, so it does not depend on the timer.
    assert!(!scene_on_disk.apply(EditorCommand::SceneSave));
    assert_eq!(scene_on_disk.read_file(), edited_text);
    assert!(scene_on_disk.apply(EditorCommand::SceneKeepOpen));
    assert!(scene_on_disk.check_until_settled().is_some());
    assert_eq!(scene_on_disk.session().file_watch.question(), None);

    assert!(scene_on_disk.apply(EditorCommand::SceneReplaceFile));
    assert_ne!(scene_on_disk.read_file(), edited_text);
    assert!(!scene_on_disk.session().is_unsaved());
    assert!(scene_on_disk.check_until_settled().is_none());
}

/// Opening the scene again reads the file as it is now, and the change is
/// settled. A file that gets its old content back is not a change either.
#[test]
fn a_reload_and_a_restored_file_settle_the_change() {
    let mut scene_on_disk = SceneOnDisk::new("reload");
    let saved_text = scene_on_disk.read_file();
    scene_on_disk.edit_scene();
    let entity_count = scene_on_disk.engine.world().entity_rows().len();
    assert_eq!(entity_count, 1);

    scene_on_disk.edit_file();
    scene_on_disk.check_until_settled();
    open_scene(&mut scene_on_disk.engine, SCENE_PATH).expect("the scene opens");
    assert!(scene_on_disk.engine.world().entity_rows().is_empty());
    scene_on_disk.check_until_settled();
    assert!(!scene_on_disk.session().is_unsaved());

    let reloaded_text = scene_on_disk.read_file();
    let scene_file_path = scene_on_disk.asset_directory.join(SCENE_PATH);
    std::fs::write(&scene_file_path, &saved_text).unwrap();
    scene_on_disk.check_until_settled();
    assert!(scene_on_disk.session().is_unsaved());
    std::fs::write(&scene_file_path, &reloaded_text).unwrap();
    scene_on_disk.check_until_settled();
    assert!(!scene_on_disk.session().is_unsaved());
    assert_eq!(scene_on_disk.session().file_watch.question(), None);
}

// =============================================================================
// Deletes and renames
// =============================================================================

/// A deleted file is reported once and leaves the scene unsaved. Save writes
/// the file again, because there is nothing to replace.
#[test]
fn a_deleted_file_is_reported_and_saved_again() {
    let mut scene_on_disk = SceneOnDisk::new("delete");
    let scene_file_path = scene_on_disk.asset_directory.join(SCENE_PATH);
    std::fs::remove_file(&scene_file_path).unwrap();

    assert!(scene_on_disk.check_until_settled().is_some());
    assert!(scene_on_disk.check_until_settled().is_none());
    assert_eq!(
        scene_on_disk.session().file_watch.change(),
        Some(SceneFileChange::Missing)
    );
    assert!(scene_on_disk.session().is_unsaved());

    assert!(scene_on_disk.apply(EditorCommand::SceneSave));
    assert!(scene_file_path.is_file());
    assert!(!scene_on_disk.session().is_unsaved());
}

/// A renamed file is followed through its guid, so the next save writes the
/// new path.
#[test]
fn a_renamed_file_is_followed() {
    let mut scene_on_disk = SceneOnDisk::new("rename");
    let asset_directory = scene_on_disk.asset_directory.clone();
    std::fs::rename(
        asset_directory.join(SCENE_PATH),
        asset_directory.join("renamed.scene"),
    )
    .unwrap();
    // The host's file watcher keeps this index current in the editor.
    let world = scene_on_disk.engine.world_mut();
    let import_registry = world.get_resource::<ImportRegistry>().unwrap().clone();
    let asset_database = AssetDatabase::from_directory(&asset_directory, &import_registry);
    world.insert_resource(asset_database);

    assert!(scene_on_disk.check_until_settled().is_some());
    let open_scene_path = scene_on_disk.session().open_scene.clone().unwrap().path;
    assert_eq!(open_scene_path, "renamed.scene");
    assert!(!scene_on_disk.session().is_unsaved());
}
