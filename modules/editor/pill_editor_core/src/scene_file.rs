//! Whether the open scene's file changed on disk since the editor read or wrote
//! it, and the question that change raises.
//!
//! # Responsibilities
//!
//! - [`SceneFileWatch`]: the content the open scene and its file share, what
//!   happened to the file since, and the question the person has to answer.
//! - [`watch_open_scene_file`]: checks the file on a timer, follows a rename,
//!   and reports an edit or a delete.
//! - [`has_foreign_content`]: the check Save makes right before it writes.
//!
//! # Design
//!
//! The file is compared by a hash of its bytes, so the editor's own write is
//! recognized by what it wrote and not by when it wrote it. The timer reads the
//! file only when its size or its modification time moved. It waits until two
//! checks in a row see the same file, so a program that is still writing, or
//! that replaces the file by deleting and creating it, is not reported half way.
//!
//! A scene without unsaved edits asks at once whether to reload the file. A
//! scene with unsaved edits shows a notification and asks when the person
//! saves, because that is the moment one of the two versions is lost.

// Standard library
use std::path::Path;
use std::time::SystemTime;

// External crates
use pill_core::telemetry::telemetry_target;
use pill_engine::{hash_file_content, AssetDatabase, AssetGuid, Engine, RunMode};

// Current crate
use crate::notices::Notification;
use crate::scene_workflow::SceneSession;

// =============================================================================
// Constants
// =============================================================================

/// The time between two checks of the open scene's file, in milliseconds.
const CHECK_INTERVAL_MILLIS: u64 = 500;

// =============================================================================
// Types
// =============================================================================

/// What happened to the open scene's file outside the editor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SceneFileChange {
    /// The file holds other content than the editor last read or wrote.
    Edited,
    /// The file is gone and no file with the scene's guid was found.
    Missing,
}

/// A question about the open scene's file that waits for the person's answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SceneFileQuestion {
    /// The file changed and the scene has no unsaved edits: reload the file, or
    /// keep the scene that is open.
    ReloadOrKeep,
    /// A save found a file that changed: replace it, or reload it and lose the
    /// unsaved edits.
    ReplaceOrReload,
}

/// What a directory listing says about a file, which is enough to know that its
/// content has to be read again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FileStamp {
    /// No file is at the path.
    Missing,
    /// A file is at the path.
    Present {
        /// When the file was last written, where the platform reports it.
        modified_at: Option<SystemTime>,
        /// The file's size in bytes.
        byte_count: u64,
    },
}

/// Compares the open scene's file with the content the editor last read from it
/// or wrote to it.
#[derive(Clone, Debug, Default)]
pub struct SceneFileWatch {
    /// The hash of the content the editor last read or wrote.
    known_content_hash: Option<u64>,
    /// The stamp the latest check saw.
    latest_stamp: Option<FileStamp>,
    /// The stamp whose content was compared last.
    compared_stamp: Option<FileStamp>,
    /// What happened to the file since, when something did.
    change: Option<SceneFileChange>,
    /// The question that waits for an answer.
    question: Option<SceneFileQuestion>,
    /// When the latest check ran, on the caller's clock.
    checked_at_millis: Option<u64>,
}

impl SceneFileWatch {
    /// A watch for a scene that was just read from or written to a file whose
    /// content hashes to `content_hash`.
    #[must_use]
    pub fn from_content_hash(content_hash: Option<u64>) -> Self {
        Self {
            known_content_hash: content_hash,
            ..Self::default()
        }
    }

    /// The hash of the content the editor last read or wrote.
    #[must_use]
    pub(crate) fn known_content_hash(&self) -> Option<u64> {
        self.known_content_hash
    }

    /// What happened to the file since the editor last read or wrote it.
    #[must_use]
    pub fn change(&self) -> Option<SceneFileChange> {
        self.change
    }

    /// The question that waits for the person's answer.
    #[must_use]
    pub fn question(&self) -> Option<SceneFileQuestion> {
        self.question
    }

    /// Closes the open question and leaves the file and the scene as they are.
    pub fn dismiss_question(&mut self) {
        self.question = None;
    }

    /// Asks whether a save may replace the changed file.
    pub(crate) fn ask_before_replacing(&mut self) {
        self.change = Some(SceneFileChange::Edited);
        self.question = Some(SceneFileQuestion::ReplaceOrReload);
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Whether the file at `scene_file_path` exists and holds content the editor
/// did not read or write, which a save would destroy.
#[must_use]
pub(crate) fn has_foreign_content(file_watch: &SceneFileWatch, scene_file_path: &Path) -> bool {
    // A file that cannot be read is left to the write, which reports why.
    match (
        file_watch.known_content_hash,
        std::fs::read(scene_file_path),
    ) {
        (Some(known_content_hash), Ok(bytes)) => hash_file_content(&bytes) != known_content_hash,
        _ => false,
    }
}

/// Checks the open scene's file, at most once per [`CHECK_INTERVAL_MILLIS`],
/// and returns the notification a change raises.
///
/// A file that moved is followed to its new path. An edit or a delete is
/// recorded in the scene session's [`SceneFileWatch`], which also makes the
/// scene count as unsaved. Nothing is checked while a game runs, because the
/// scene that comes back at Stop is not in the world then.
pub fn watch_open_scene_file(engine: &mut Engine, now_millis: u64) -> Option<Notification> {
    // Step 1: Find the open scene and decide whether a check is due.
    if engine.run_mode() == RunMode::Playing {
        return None;
    }
    let asset_directory = pill_engine::asset_store::mounted_directory()?;
    let world = engine.world_mut();
    let session = world.get_resource_mut::<SceneSession>()?;
    let open_scene = session.open_scene.clone()?;
    let file_watch = &mut session.file_watch;
    let is_check_due = file_watch
        .checked_at_millis
        .is_none_or(|checked_at| now_millis.saturating_sub(checked_at) >= CHECK_INTERVAL_MILLIS);
    if !is_check_due {
        return None;
    }
    file_watch.checked_at_millis = Some(now_millis);

    // Step 2: Wait until two checks see the same file.
    let scene_file_path = asset_directory.join(&open_scene.path);
    let stamp = read_stamp(&scene_file_path);
    if file_watch.latest_stamp != Some(stamp) {
        file_watch.latest_stamp = Some(stamp);
        return None;
    }

    // Step 3: Compare a file that is there, once per stamp. A missing file is
    // looked for at every check, because the asset database can learn its new
    // path later than this.
    if stamp == FileStamp::Missing {
        return match find_moved_scene(world.get_resource(), &asset_directory, open_scene.guid) {
            Some(moved_path) => follow_moved_scene(world, &open_scene.path, moved_path),
            None => report_missing_scene(world, &open_scene.path),
        };
    }
    if file_watch.compared_stamp == Some(stamp) {
        return None;
    }
    let content_hash = hash_file_content(&std::fs::read(&scene_file_path).ok()?);
    file_watch.compared_stamp = Some(stamp);
    if file_watch
        .known_content_hash
        .is_none_or(|known_content_hash| known_content_hash == content_hash)
    {
        file_watch.known_content_hash = Some(content_hash);
        file_watch.change = None;
        file_watch.question = None;
        return None;
    }

    // Step 4: Report the edit.
    file_watch.change = Some(SceneFileChange::Edited);
    let has_unsaved_edits = session.scene_revisions.is_unsaved();
    if !has_unsaved_edits {
        session.file_watch.question = Some(SceneFileQuestion::ReloadOrKeep);
    }
    pill_core::warn!(
        target: telemetry_target::EDITOR,
        path = open_scene.path.as_str(),
        unsaved_edits = has_unsaved_edits,
        "scene file changed on disk"
    );
    has_unsaved_edits.then(|| {
        Notification::warning("Scene file changed on disk").with_detail(format!(
            "`{}` was changed outside the editor. Save asks before it replaces the file.",
            open_scene.path
        ))
    })
}

/// The stamp of the file at `file_path`.
fn read_stamp(file_path: &Path) -> FileStamp {
    match std::fs::metadata(file_path) {
        Ok(metadata) if metadata.is_file() => FileStamp::Present {
            modified_at: metadata.modified().ok(),
            byte_count: metadata.len(),
        },
        _ => FileStamp::Missing,
    }
}

/// The path of the existing file the asset database knows under `scene_guid`.
fn find_moved_scene(
    asset_database: Option<&AssetDatabase>,
    asset_directory: &Path,
    scene_guid: AssetGuid,
) -> Option<String> {
    let moved_path = asset_database?.by_guid(scene_guid)?.path.clone();
    asset_directory
        .join(&moved_path)
        .is_file()
        .then_some(moved_path)
}

/// Makes `moved_path` the open scene's path, so the next save writes there.
fn follow_moved_scene(
    world: &mut pill_engine::World,
    previous_path: &str,
    moved_path: String,
) -> Option<Notification> {
    let session = world.get_resource_mut::<SceneSession>()?;
    session.open_scene.as_mut()?.path.clone_from(&moved_path);
    // The content at the new path is compared by the checks that follow.
    session.file_watch = SceneFileWatch::from_content_hash(session.file_watch.known_content_hash);
    pill_core::info!(
        target: telemetry_target::EDITOR,
        from = previous_path,
        to = moved_path.as_str(),
        "scene file moved"
    );
    Some(
        Notification::info("Scene file moved")
            .with_detail(format!("The open scene is now `{moved_path}`.")),
    )
}

/// Records that the open scene's file is gone, and reports it once.
fn report_missing_scene(world: &mut pill_engine::World, scene_path: &str) -> Option<Notification> {
    let file_watch = &mut world.get_resource_mut::<SceneSession>()?.file_watch;
    if file_watch.change == Some(SceneFileChange::Missing) {
        return None;
    }
    file_watch.change = Some(SceneFileChange::Missing);
    file_watch.question = None;
    file_watch.compared_stamp = None;
    pill_core::warn!(
        target: telemetry_target::EDITOR,
        path = scene_path,
        "scene file missing"
    );
    Some(
        Notification::warning("Scene file is gone").with_detail(format!(
            "`{scene_path}` was deleted outside the editor. Save writes it again."
        )),
    )
}

#[cfg(test)]
mod scene_file_tests;
