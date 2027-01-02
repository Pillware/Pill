//! Watches folders for file changes and asks the main thread to reload, and
//! holds the worker thread that every host watcher is built on.
//!
//! # Responsibilities
//!
//! - Spawn the worker thread that runs a platform file watcher and groups a
//!   burst of events into one batch.
//! - Decide which file events and paths count as a source edit, so only a
//!   real edit starts a reload.
//! - Add one to a reload counter when an edit arrives. The main thread
//!   reloads when it sees a count it has not handled yet.
//! - Record when each signal fired, so the frame loop can time a reload from
//!   the save that caused it.
//! - Report which files changed, so a reload can be traced back to a save.
//! - Let `notify`, the file-watching crate, handle the differences between the
//!   platforms' notifications.
//!
//! # Design
//!
//! The watcher runs on its own thread, so watching never blocks the main
//! loop. Several notifications for one save become one signal: the worker
//! waits for the burst of events to stop, collects the paths it saw and
//! reports them. On every frame, the main thread compares the counter with the
//! last value it handled, so a save that arrives during a reload is never
//! lost.

// Standard library
use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

// External crates
use notify::event::EventKind;
use notify::{Config, Event, RecommendedWatcher, RecursiveMode, Watcher};
use pill_core::error::WatcherError;
use pill_core::platform::Instant;
use pill_core::telemetry::telemetry_target;
use pill_core::{debug, info, warn};

// =============================================================================
// Constants
// =============================================================================

/// How long file events are collected before they are reported as one change.
///
/// The wait is always spent: every edit sleeps for this long before any work
/// starts. It exists because one save produces several notifications - the
/// editor writes, renames and touches file metadata - and without the wait
/// each one would start its own rebuild. A burst of them lasts a few
/// milliseconds, so this wait only has to be longer than that, and it is far
/// below what a developer would notice. The project's `host.watch_debounce_ms`
/// setting replaces it when an editor's save pattern needs more time.
const DEFAULT_DEBOUNCE_MILLISECONDS: u64 = 60;

/// The debounce wait this run uses, in milliseconds. The host sets it from the
/// project's settings before any watcher starts.
static DEBOUNCE_MILLISECONDS: AtomicU64 = AtomicU64::new(DEFAULT_DEBOUNCE_MILLISECONDS);

/// Names of build output directories, which are skipped at the top of a
/// watched tree.
const IGNORED_DIRECTORY_NAMES: [&str; 3] = ["target", "bin", "obj"];

/// Suffixes editors use for temporary and swap files written around saves.
const EDITOR_TEMPORARY_FILE_SUFFIXES: [&str; 3] = ["~", ".swp", ".swx"];

/// A file whose name starts with this is hidden, and never holds source code.
const HIDDEN_FILE_PREFIX: &str = ".";

/// Maximum number of changed paths printed per reload report.
const REPORTED_PATH_LIMIT: usize = 5;

/// How many recent triggers [`TriggerLog`] keeps for the frame loop.
///
/// The frame loop takes the trigger for each generation it acts on, so this
/// only has to cover signals that a newer signal replaced before they were
/// read.
const TRIGGER_LOG_CAPACITY: usize = 16;

// =============================================================================
// Types
// =============================================================================

/// The two strings a watcher supplies about itself: its thread name and the
/// message it logs when the backend reports an error.
///
/// Two plain `&str` parameters would compile in either order, and a swapped
/// pair would name the worker thread after the error message and log the
/// thread name as the failure. One struct makes every call site read in the
/// right order.
pub(crate) struct WatcherLabels {
    /// Name given to the watcher's worker thread, visible in a debugger, a panic
    /// message and the backend's own diagnostics.
    pub(crate) thread_name: &'static str,
    /// Message logged when the backend hands the callback an error.
    pub(crate) callback_error_message: &'static str,
}

/// What one debounce window produced: when its signal fired, and how long the
/// save had waited before that.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SourceTrigger {
    /// The generation this trigger recorded. The frame loop compares it with
    /// its own counter.
    pub(crate) generation: u64,
    /// The instant the signal was recorded, on the engine's monotonic clock.
    pub(crate) fired_at: Instant,
    /// Milliseconds from the newest edited file's modification time to the
    /// signal, including the debounce wait. `NaN` when no timestamp could be
    /// read, or when the file's time is later than the current time.
    pub(crate) detection_delay_ms: f64,
}

/// The most recent triggers recorded by the project's own watchers.
///
/// This is what lets the frame loop time a reload from the save that caused
/// it: the signal's instant marks the end of the wait, and the delay from the
/// file's modification time marks the start. Only the project module's watcher
/// and the project editor's watcher record here. The module and renderer
/// watchers pass `None`, because nothing times a reload from their signals.
pub(crate) struct TriggerLog {
    /// Newest last. Behind a `Mutex` because the watcher thread writes while
    /// the frame thread reads.
    triggers: Mutex<Vec<SourceTrigger>>,
}

impl TriggerLog {
    /// An empty log.
    pub(crate) fn new() -> Self {
        Self {
            triggers: Mutex::new(Vec::new()),
        }
    }

    /// Records one fired trigger, dropping the oldest when the log is full.
    fn record(&self, trigger: SourceTrigger) {
        let mut triggers = self
            .triggers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if triggers.len() >= TRIGGER_LOG_CAPACITY {
            triggers.remove(0);
        }
        triggers.push(trigger);
    }

    /// Takes the trigger recorded for `generation`, if it is still in the log.
    ///
    /// The trigger is removed rather than copied, so one signal is counted
    /// against exactly one reload: the reload that handled its generation.
    pub(crate) fn take(&self, generation: u64) -> Option<SourceTrigger> {
        let mut triggers = self
            .triggers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let trigger_index = triggers
            .iter()
            .position(|entry| entry.generation == generation)?;
        Some(triggers.remove(trigger_index))
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Returns how long a burst of file events is collected into one signal.
pub(crate) fn debounce_duration() -> Duration {
    Duration::from_millis(DEBOUNCE_MILLISECONDS.load(Ordering::Relaxed))
}

/// Sets how long every watcher collects a burst of file events, from the
/// project's `host.watch_debounce_ms`. The host calls it once at startup,
/// before the first watcher starts.
pub(crate) fn set_debounce_milliseconds(milliseconds: u64) {
    DEBOUNCE_MILLISECONDS.store(milliseconds, Ordering::Relaxed);
}

/// Whether an event kind is a source change worth rebuilding for.
///
/// Content changes, file creations and file deletions all matter. A rename
/// arrives as a remove/create pair or as a name modification, depending on the
/// platform, so the same three kinds cover it. Every `Modify` kind counts,
/// metadata-only included, because an editor's save can arrive as one. Access
/// notifications never do.
pub(crate) fn is_relevant_event(kind: &EventKind) -> bool {
    matches!(
        kind,
        EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_)
    )
}

/// Whether a changed absolute path should start a rebuild.
///
/// The path and the watch root are both turned into their real paths first, so
/// a symlinked directory cannot let events in from outside the watched tree.
/// The remaining rules then run on the relative path. A deleted path is
/// resolved through its nearest ancestor that still exists (see
/// [`canonicalize_through_existing_ancestor`]), because a file that was just
/// removed cannot be resolved at all.
fn is_relevant_absolute_path(path: &Path, watch_root: &Path) -> bool {
    let Ok(canonical_root) = watch_root.canonicalize() else {
        return false;
    };
    let Some(canonical_path) = canonicalize_through_existing_ancestor(path) else {
        return false;
    };
    if !canonical_path.starts_with(&canonical_root) {
        return false;
    }
    // The `starts_with` check above already verified the prefix, so this
    // strip cannot fail.
    let relative_path = canonical_path.strip_prefix(&canonical_root).unwrap();
    is_relevant_relative_path(relative_path)
}

/// Resolves a path that may no longer exist.
///
/// `Path::canonicalize` needs every part of the path to exist, and a file that
/// was just deleted cannot meet that. This walks up through the path's
/// ancestors to the first one that resolves, then adds the missing components
/// back as plain names. A path that still exists resolves exactly as
/// `canonicalize` would, and a removed one still resolves to the place it used
/// to occupy. A `..` among the missing components is refused: the walk up
/// already resolved the directory, and a component that climbed back out of it
/// would hand the watch-root check a path it would then trust.
fn canonicalize_through_existing_ancestor(path: &Path) -> Option<PathBuf> {
    let mut missing_tail: Vec<&OsStr> = Vec::new();
    for ancestor in path.ancestors() {
        if let Ok(mut resolved) = ancestor.canonicalize() {
            for component in missing_tail.iter().rev() {
                if *component == OsStr::new("..") {
                    return None;
                }
                resolved.push(component);
            }
            return Some(resolved);
        }
        if let Some(name) = ancestor.file_name() {
            missing_tail.push(name);
        }
    }
    None
}

/// Whether a path relative to the watch root should start a rebuild.
///
/// A build output directory is ignored only at the top of the watch tree;
/// deeper directories may legitimately use the same names. Hidden files and
/// directories, and editor temporary files, are excluded at any depth.
fn is_relevant_relative_path(relative_path: &Path) -> bool {
    // Build output names are ignored only at the top of the watched tree: a
    // `target/` folder directly under it is compiler output, while a nested
    // `src/target_logic/` folder is source.
    if let Some(first) = relative_path.components().next() {
        if let Some(name) = first.as_os_str().to_str() {
            if IGNORED_DIRECTORY_NAMES.contains(&name) {
                return false;
            }
        }
    }

    // Hidden entries are excluded at any depth.
    for component in relative_path.components() {
        if let Some(name) = component.as_os_str().to_str() {
            if name.starts_with(HIDDEN_FILE_PREFIX) {
                return false;
            }
        }
    }

    // Editor temporary files appear and disappear around every save and
    // would otherwise start a rebuild of half-written content. A file name
    // that is not valid UTF-8 counts as relevant: it cannot match any ignore
    // suffix, and dropping it would stop hot reload with nothing logged.
    match relative_path.file_name().and_then(|name| name.to_str()) {
        Some(name) => !EDITOR_TEMPORARY_FILE_SUFFIXES
            .iter()
            .any(|suffix| name.ends_with(suffix)),
        None => true,
    }
}

/// Starts a file watcher and the worker thread that groups its events, the
/// machinery the source, asset and shader watchers share.
///
/// `root` is the folder to watch, recursively. The callback keeps the paths
/// that `accepts_path` allows from the events that `accepts_event` allows and
/// sends them to the worker. The worker waits for the burst of events to stop,
/// collects the paths it saw and hands them to `on_settled_burst`, which
/// returns whether the worker should keep running. The watcher moves into the
/// worker, so its OS handles stay registered for exactly as long as the worker
/// lives. `labels` names the worker thread and carries the message logged when
/// the backend passes the callback an error. The callback must never panic,
/// because some backends run it on their own threads.
///
/// # Errors
///
/// Returns [`WatcherError::CreationFailed`] when the platform watcher or the
/// worker thread cannot be created, and
/// [`WatcherError::RegistrationFailed`] when `root` cannot be watched.
pub(crate) fn spawn_settled_watcher<F>(
    root: PathBuf,
    labels: WatcherLabels,
    accepts_event: impl Fn(&EventKind) -> bool + Send + 'static,
    accepts_path: impl Fn(&Path) -> bool + Send + 'static,
    mut on_settled_burst: F,
) -> Result<(), WatcherError>
where
    F: FnMut(&Path, Vec<PathBuf>) -> bool + Send + 'static,
{
    // Step 1: Create the watcher whose callback filters events and forwards
    // the accepted paths to the worker.
    let (path_sender, path_receiver) = std::sync::mpsc::channel::<PathBuf>();
    let mut watcher = RecommendedWatcher::new(
        move |result: Result<Event, notify::Error>| match result {
            Ok(event) => {
                if accepts_event(&event.kind) {
                    for path in event.paths {
                        if accepts_path(&path) {
                            // A failed send only means the worker has stopped,
                            // and the callback can do nothing about it.
                            let _ = path_sender.send(path);
                        }
                    }
                }
            }
            // Never panic inside the callback: some backends run it on their
            // own threads. Log the error and carry on.
            Err(error) => {
                warn!(
                    target: telemetry_target::HOT_RELOAD,
                    error = %error,
                    "{}",
                    labels.callback_error_message
                );
            }
        },
        Config::default(),
    )
    .map_err(|source| WatcherError::CreationFailed {
        source: Box::new(source),
    })?;

    // Step 2: Register the watch as recursive, which covers the whole tree
    // without every caller listing its own directories.
    watcher
        .watch(&root, RecursiveMode::Recursive)
        .map_err(|source| WatcherError::RegistrationFailed {
            path: root.display().to_string(),
            source: Box::new(source),
        })?;

    // Step 3: Spawn the worker thread and hand the watcher over to it.
    std::thread::Builder::new()
        .name(labels.thread_name.to_owned())
        .spawn(move || {
            // RecommendedWatcher unregisters its OS handles when dropped.
            // Move it into the worker even though the loop never calls it
            // directly, keeping those handles alive for exactly as long as
            // the worker lives.
            let _watcher = watcher;
            while let Ok(first_path) = path_receiver.recv() {
                // One save can produce several notifications for the same
                // file, so wait for the burst to stop before collecting it.
                std::thread::sleep(debounce_duration());
                let mut touched_paths = vec![first_path];
                touched_paths.extend(path_receiver.try_iter());
                if !on_settled_burst(&root, touched_paths) {
                    // The callback asked the worker to stop, so it ends.
                    return;
                }
            }
        })
        .map_err(|source| WatcherError::CreationFailed {
            source: Box::new(source),
        })?;
    Ok(())
}

/// Starts a background thread that watches the configured source folder and
/// asks for a reload when a file in it changes.
///
/// `watch_directory` is relative to `workspace_root`. Each change adds one to
/// `reload_generation`, and the main loop starts a reload when it sees the new
/// value. If `triggers` is given, each change is also recorded there with its
/// timing, so the reload can be timed from the moment the file was saved.
///
/// # Errors
///
/// Returns [`WatcherError::WatchDirectoryMissing`] when the combined watch path
/// does not exist. Otherwise it returns the failures
/// [`spawn_settled_watcher`] reports: the watcher or the worker thread could
/// not be created, or the watch could not be registered.
pub(crate) fn spawn_source_watcher(
    workspace_root: PathBuf,
    module_name: &str,
    watch_directory: &str,
    reload_generation: Arc<AtomicU64>,
    triggers: Option<Arc<TriggerLog>>,
) -> Result<(), WatcherError> {
    // Step 1: Build the full path to the watched folder and check that it
    // exists. Watch paths are configured relative to the workspace root, so
    // the same configuration works whatever the process's current directory
    // is.
    let watch_path = workspace_root.join(watch_directory);

    // Fail during host setup rather than run the whole session without hot
    // reload when a module configuration names a source path that no longer
    // exists.
    if !watch_path.exists() {
        return Err(WatcherError::WatchDirectoryMissing {
            path: watch_path.display().to_string(),
        });
    }

    debug!(
        target: telemetry_target::HOT_RELOAD,
        module = module_name,
        // The configured form, relative to the workspace: shorter than the
        // joined absolute path, and with one kind of separator.
        watch_directory = %watch_directory.replace('\\', "/"),
        "watching for source changes"
    );

    // Step 2: Start the shared watcher worker with the two filters this
    // watcher needs (paths under the watched folder, relative paths that
    // matter) and the closure that runs once per group of changes: it builds
    // the list of paths, logs the change, adds one to the reload counter and
    // records the trigger.
    let accept_root = watch_path.clone();
    let report_root = watch_path.clone();
    spawn_settled_watcher(
        watch_path,
        WatcherLabels {
            thread_name: "pill source watcher",
            callback_error_message: "file watcher error",
        },
        is_relevant_event,
        move |path| is_relevant_absolute_path(path, &accept_root),
        move |_root, touched_paths| {
            // A save can produce several notifications for the same file, so
            // duplicates are removed before they are reported.
            let changed_paths: HashSet<PathBuf> = touched_paths.into_iter().collect();

            // Build the short list of changed paths for the console log. Paths
            // are printed relative to the watched folder.
            let mut changed_path_report: String = changed_paths
                .iter()
                .take(REPORTED_PATH_LIMIT)
                .map(|path| {
                    path.strip_prefix(&report_root)
                        .unwrap_or(path)
                        .display()
                        .to_string()
                })
                .collect::<Vec<_>>()
                .join(", ");
            if changed_paths.len() > REPORTED_PATH_LIMIT {
                changed_path_report.push_str(&format!(
                    " (+{} more)",
                    changed_paths.len() - REPORTED_PATH_LIMIT
                ));
            }
            // Measure how long it took this thread to notice the change: the
            // time since the newest changed file was last modified. When a save
            // takes long to show up in the running game, this wait is usually
            // the cause, not the reload that follows it, so it is logged at
            // INFO.
            //
            // This time always includes the debounce wait above, so a normal
            // value is a little above that wait, not zero.
            let detection_delay_ms = changed_paths
                .iter()
                .filter_map(|path| std::fs::metadata(path).ok())
                .filter_map(|metadata| metadata.modified().ok())
                .max()
                .and_then(|modified| SystemTime::now().duration_since(modified).ok())
                .map(|elapsed| elapsed.as_secs_f64() * 1000.0)
                .unwrap_or(f64::NAN);
            info!(
                target: telemetry_target::HOT_RELOAD,
                changed_paths = %changed_path_report,
                detection_delay_ms = format!("{detection_delay_ms:.0}").as_str(),
                debounce_ms = debounce_duration().as_millis() as u64,
                "source code change detected"
            );

            // Ask for a reload by adding one to the counter. The main loop
            // compares it with the last value it handled, so no change gets
            // lost even if several arrive before it checks. `Release` makes
            // sure the main loop, which reads with `Acquire`, also sees
            // everything this thread wrote before the update.
            let generation = reload_generation.fetch_add(1, Ordering::Release) + 1;
            // Store the signal's instant next to the counter, so the frame
            // loop can count the reload it starts as caused by this save
            // rather than by the frame that noticed the save.
            if let Some(trigger_log) = triggers.as_ref() {
                trigger_log.record(SourceTrigger {
                    generation,
                    fired_at: Instant::now(),
                    detection_delay_ms,
                });
            }
            true
        },
    )?;

    Ok(())
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    // External crates
    use notify::event::{
        AccessKind, AccessMode, CreateKind, DataChange, ModifyKind, RemoveKind, RenameMode,
    };

    /// Checks that content, creation and removal events count as a source
    /// change, while access and other events do not.
    #[test]
    fn relevant_events_cover_changes_and_exclude_noise() {
        assert!(is_relevant_event(&EventKind::Create(CreateKind::File)));
        assert!(is_relevant_event(&EventKind::Modify(ModifyKind::Data(
            DataChange::Any
        ))));
        // A rename arrives as a name modification on some platforms.
        assert!(is_relevant_event(&EventKind::Modify(ModifyKind::Name(
            RenameMode::Both
        ))));
        assert!(is_relevant_event(&EventKind::Remove(RemoveKind::File)));
        assert!(!is_relevant_event(&EventKind::Access(AccessKind::Close(
            AccessMode::Read
        ))));
        assert!(!is_relevant_event(&EventKind::Other));
    }

    /// Checks that a build output directory is skipped only at the top of the
    /// watch tree, while a deeper source directory with the same name still
    /// counts.
    #[test]
    fn build_output_directories_are_filtered_only_at_the_watch_root() {
        assert!(!is_relevant_relative_path(Path::new(
            "target/debug/libproject.so"
        )));
        assert!(!is_relevant_relative_path(Path::new(
            "bin/Release/project_cs.dll"
        )));
        assert!(!is_relevant_relative_path(Path::new(
            "obj/x64/project.cache"
        )));
        // A deeper directory may legitimately use one of these names.
        assert!(is_relevant_relative_path(Path::new(
            "src/target_logic/module.rs"
        )));
        assert!(is_relevant_relative_path(Path::new("scripts/bin/run.rs")));
        assert!(is_relevant_relative_path(Path::new("src/main.rs")));
        assert!(is_relevant_relative_path(Path::new("Bird.cs")));
    }

    /// Checks that a hidden file or directory is skipped at any depth.
    #[test]
    fn hidden_files_and_directories_are_filtered_out() {
        assert!(!is_relevant_relative_path(Path::new(".hidden_file")));
        assert!(!is_relevant_relative_path(Path::new(
            "src/.hidden_dir/file.rs"
        )));
    }

    /// Checks that an editor's temporary and swap files never start a rebuild.
    #[test]
    fn editor_temporary_and_swap_files_are_filtered_out() {
        assert!(!is_relevant_relative_path(Path::new("src/main.rs~")));
        assert!(!is_relevant_relative_path(Path::new("src/.main.rs.swp")));
        assert!(!is_relevant_relative_path(Path::new("src/main.rs.swx")));
    }

    /// Checks that deleting a source file inside the watched tree still counts
    /// as a change, which a plain `canonicalize` cannot express, and that
    /// deleting editor noise or a file outside the root does not.
    #[test]
    fn deleted_source_files_stay_relevant() {
        let scratch_root =
            std::env::temp_dir().join(format!("pill_watcher_delete_{}", std::process::id()));
        let watch_root = scratch_root.join("watch");
        std::fs::create_dir_all(watch_root.join("src")).unwrap();

        let deleted_source_path = watch_root.join("src").join("project.rs");
        std::fs::write(&deleted_source_path, "// test").unwrap();
        std::fs::remove_file(&deleted_source_path).unwrap();
        assert!(
            is_relevant_absolute_path(&deleted_source_path, &watch_root),
            "a removed source file must still be relevant"
        );

        let outside_source_path = scratch_root.join("outside.rs");
        assert!(!is_relevant_absolute_path(
            &outside_source_path,
            &watch_root
        ));

        let editor_noise_path = watch_root.join("src").join("main.rs.swx");
        assert!(!is_relevant_absolute_path(&editor_noise_path, &watch_root));

        let _ = std::fs::remove_dir_all(&scratch_root);
    }

    /// Checks that a file outside the watch root is rejected and one inside it
    /// is accepted. Both sides are resolved to their real paths before the
    /// comparison, which is also what stops a symlink from leading out of the
    /// tree.
    #[test]
    fn paths_outside_the_watch_root_are_filtered_out() {
        let scratch_root =
            std::env::temp_dir().join(format!("pill_watcher_test_{}", std::process::id()));
        let watch_root = scratch_root.join("watch");
        let outside_directory = scratch_root.join("outside");
        std::fs::create_dir_all(&watch_root).unwrap();
        std::fs::create_dir_all(&outside_directory).unwrap();

        let outside_file = outside_directory.join("project.rs");
        std::fs::write(&outside_file, "// test").unwrap();
        assert!(!is_relevant_absolute_path(&outside_file, &watch_root));

        let inside_file = watch_root.join("main.rs");
        std::fs::write(&inside_file, "// test").unwrap();
        assert!(is_relevant_absolute_path(&inside_file, &watch_root));

        let _ = std::fs::remove_dir_all(&scratch_root);
    }

    /// Checks that the trigger log hands each generation back exactly once,
    /// and that it stays within its bound when nobody reads it.
    #[test]
    fn trigger_log_takes_each_generation_once_and_stays_bounded() {
        let log = TriggerLog::new();
        log.record(SourceTrigger {
            generation: 1,
            fired_at: Instant::now(),
            detection_delay_ms: 5.0,
        });
        let taken_trigger = log.take(1).expect("the recorded trigger is handed back");
        assert_eq!(taken_trigger.generation, 1);
        assert_eq!(taken_trigger.detection_delay_ms, 5.0);
        assert!(
            log.take(1).is_none(),
            "a taken generation cannot be taken twice"
        );

        for generation in 2..=(TRIGGER_LOG_CAPACITY as u64 + 4) {
            log.record(SourceTrigger {
                generation,
                fired_at: Instant::now(),
                detection_delay_ms: f64::NAN,
            });
        }
        assert!(
            log.take(2).is_none(),
            "entries beyond the bound are evicted oldest first"
        );
        assert!(log.take(TRIGGER_LOG_CAPACITY as u64 + 4).is_some());
    }

    /// Checks that a file name that is not valid UTF-8 still counts, instead of
    /// being dropped silently. Unix-only, because a non-UTF-8 `OsStr` cannot be
    /// built through stable APIs on Windows.
    #[cfg(unix)]
    #[test]
    fn non_utf8_file_names_stay_relevant() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        assert!(is_relevant_relative_path(Path::new(OsStr::from_bytes(
            b"src/caf\xe9.rs"
        ))));
    }

    /// A save inside a subdirectory of the watched tree has to start a reload,
    /// not only a save beside the watch root: the editor shell keeps its tab
    /// sources one directory down, in
    /// `modules/editor/pill_editor_shell/src/shell/panels/entities_panel.rs`, and the
    /// editor's own suite waits for a live patch of them.
    #[test]
    fn a_save_in_a_subdirectory_reaches_the_trigger() {
        use std::sync::atomic::AtomicU64;
        use std::sync::Arc;
        // `Instant` is the module's `pill_core::platform::Instant`: the workspace
        // bans `std::time::Instant` outside the platform layer, and a test is no
        // exception.
        use std::time::Duration;

        let root =
            std::env::temp_dir().join(format!("pill-watcher-recursive-{}", std::process::id()));
        let nested_directory = root.join("shell");
        std::fs::create_dir_all(&nested_directory).expect("the temporary tree is creatable");
        let source_path = nested_directory.join("entities_panel.rs");
        std::fs::write(&source_path, "fn tab() {}\n").expect("the source file is writable");

        let generation = Arc::new(AtomicU64::new(0));
        let worker_generation = Arc::clone(&generation);
        let accept_root = root.clone();
        spawn_settled_watcher(
            root.clone(),
            WatcherLabels {
                thread_name: "recursive-probe",
                callback_error_message: "file watcher error",
            },
            is_relevant_event,
            move |path| is_relevant_absolute_path(path, &accept_root),
            move |_root, _paths| {
                worker_generation.fetch_add(1, Ordering::Release);
                true
            },
        )
        .expect("the watcher starts over an existing tree");

        // A save reaches the watcher through the platform's own notification
        // queue, so the assertion polls instead of asserting once.
        std::fs::write(&source_path, "fn tab() { /* edited */ }\n")
            .expect("the source file is writable");
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if generation.load(Ordering::Acquire) > 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let fired_generation = generation.load(Ordering::Acquire);
        let _ = std::fs::remove_dir_all(&root);
        assert!(
            fired_generation > 0,
            "a save in a subdirectory of the watched tree has to start a reload"
        );
    }
}
