//! Loading and saving the dock layout, with a schema version.
//!
//! # Responsibilities
//!
//! - Load the saved dock, falling back to the default for a document this
//!   build cannot read.
//! - Write without destroying the previous file when a save goes wrong.
//! - Own [`layout_directory`], where the editor's state files live.
//!
//! # Design
//!
//! The document is the whole [`EditorDock`] with a schema version field.
//! Loading upgrades a document the migration list has an entry for and
//! replaces every other one with the default layout, so a stale or unreadable
//! file never stops the editor from opening. Writes go through
//! [`crate::editor_files::write_bytes`], which stages a temporary file and
//! renames it over the target.

// Standard library
use std::io;
use std::path::{Path, PathBuf};

// External crates
use pill_core::error::EngineMessage;
use pill_core::telemetry::telemetry_target;
use thiserror::Error;

// Current crate
use super::EditorDock;
use crate::error::LayoutPersistenceError;

// =============================================================================
// Constants
// =============================================================================

/// The schema of the dock-layout document this build writes and accepts.
///
/// Raise it whenever the tab set changes, or whenever the document carries
/// something new beside the dock tree: `EditorPanel` is written into the
/// document, so a reader has to understand the tab values, the `panel_ids`
/// list and the `popouts` list.
///
/// A document that `migrate` has a rule for is upgraded in place and written
/// back with this version. Any other one - older than the oldest rule, or
/// newer than this build - is replaced by the default layout, with one log
/// line.
pub const LAYOUT_SCHEMA_VERSION: u32 = 16;

/// The application directory inside the per-user state directory.
const APPLICATION_DIRECTORY_NAME: &str = "RustHybridEcs";

/// The dock document's file name in the layout directory.
const LAYOUT_FILE_NAME: &str = "editor_egui_layout.yaml";

// =============================================================================
// Types
// =============================================================================

/// A saved dock document the layout model refuses.
///
/// [`LayoutPersistenceError`] keeps this type as the source of its `Validation`
/// variant, and that error's namespace is `editor::layout`, so the type lives
/// here with the layout code.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum LayoutError {
    /// The document carries a schema version this build does not write.
    #[error("invalid dock layout: UnsupportedVersion({0})")]
    UnsupportedVersion(u32),
}

// =============================================================================
// Free Functions
// =============================================================================

/// Load the saved dock, falling back to the default on any invalid document.
pub fn load_or_default() -> EditorDock {
    load_from_path(&layout_directory().join(LAYOUT_FILE_NAME))
}

/// Load the dock document at `layout_path`, falling back to the default on any
/// document this build cannot read.
///
/// An older document that [`migrate`] has a rule for is upgraded and saved
/// before it is returned. The save goes through [`save`], so it writes the
/// per-user layout file, whatever `layout_path` is. Any other document this
/// build cannot use - a schema it does not know, a file that cannot be read or
/// does not parse - is replaced by the default layout, so the editor always
/// opens. A missing file gives the default layout too, without a log line.
///
/// A replacement is logged once, at info, as `[editor] layout reset`, with the
/// reason in its own field: the message is the stable token a suite can match,
/// and the reason is what a person reads.
fn load_from_path(layout_path: &Path) -> EditorDock {
    match crate::editor_files::read_yaml::<EditorDock>(layout_path) {
        Ok(Some(dock)) if dock.is_current() => dock,
        Ok(Some(mut dock)) => match migrate(&mut dock) {
            Some(previous_schema_version) => {
                // A document this build can upgrade in place: keep the layout
                // the user arranged and write it back with the current version.
                save(&dock);
                pill_core::info!(
                    target: telemetry_target::EDITOR,
                    path = %layout_path.display(),
                    from = previous_schema_version,
                    to = LAYOUT_SCHEMA_VERSION,
                    "layout migrated"
                );
                dock
            }
            None => {
                log_layout_reset(
                    layout_path,
                    &format!(
                        "schema {} where this build writes {}",
                        dock.schema_version(),
                        LAYOUT_SCHEMA_VERSION
                    ),
                );
                EditorDock::new()
            }
        },
        Ok(None) => EditorDock::new(),
        Err(error) => {
            log_layout_reset(
                layout_path,
                &format!("unreadable document: {}", error.message()),
            );
            EditorDock::new()
        }
    }
}

/// Upgrade an older document in place, returning the version it came from;
/// `None` when this build has no rule for that version.
///
/// Each entry in `TAB_ADDITIONS` names the newest schema that still lacks a
/// tab, the tab the new one is placed beside, and the tab itself. A document
/// several versions old gets every missing tab in one pass, in tab-strip
/// order, and no tab the user arranged moves.
fn migrate(dock: &mut EditorDock) -> Option<u32> {
    const TAB_ADDITIONS: [(u32, super::EditorPanel, super::EditorPanel); 6] = [
        (7, super::EditorPanel::Assets, super::EditorPanel::Console),
        (8, super::EditorPanel::Console, super::EditorPanel::Problems),
        (
            9,
            super::EditorPanel::Problems,
            super::EditorPanel::Statistics,
        ),
        (
            14,
            super::EditorPanel::Preferences,
            super::EditorPanel::ProjectSettings,
        ),
        (
            14,
            super::EditorPanel::Statistics,
            super::EditorPanel::EditorUiDebugger,
        ),
        (
            15,
            super::EditorPanel::EditorUiDebugger,
            super::EditorPanel::WidgetsGallery,
        ),
    ];
    let previous_schema_version = dock.schema_version();
    if !(7..LAYOUT_SCHEMA_VERSION).contains(&previous_schema_version) {
        return None;
    }
    for (version, anchor_tab, tab) in TAB_ADDITIONS {
        if previous_schema_version <= version && !dock.contains(tab) {
            append_tab_beside(dock, anchor_tab, tab);
        }
    }
    dock.set_schema_version(LAYOUT_SCHEMA_VERSION);
    Some(previous_schema_version)
}

/// Append `tab` to the leaf that holds `anchor_tab` (the tab group it is
/// docked in), or to the focused leaf when the anchor is not docked, so an
/// unusual layout keeps the rest of its tabs.
fn append_tab_beside(
    dock: &mut EditorDock,
    anchor_tab: super::EditorPanel,
    tab: super::EditorPanel,
) {
    let leaf_path = dock
        .state_mut()
        .find_tab(&anchor_tab)
        .map(|tab_path| tab_path.node_path());
    match leaf_path {
        Some(leaf_path) => {
            if let Ok(node) = dock.state_mut().leaf_mut(leaf_path) {
                node.append_tab(tab);
            }
        }
        None => dock.state_mut().push_to_focused_leaf(tab),
    }
}

/// Log that the default layout replaced the document at `layout_path`, and the
/// `reason` it did.
fn log_layout_reset(layout_path: &Path, reason: &str) {
    pill_core::info!(
        target: telemetry_target::EDITOR,
        path = %layout_path.display(),
        reason,
        "layout reset"
    );
}

/// Save `dock` to the layout directory.
///
/// A failed write leaves the previous document untouched and is logged as a
/// warning, since the caller has nothing to do about it.
pub fn save(dock: &EditorDock) {
    let layout_path = layout_directory().join(LAYOUT_FILE_NAME);
    if let Err(error) = save_to_path(dock, layout_path) {
        pill_core::warn!(
            target: telemetry_target::EDITOR,
            "Cannot save dock layout: {}",
            error.to_plain_message()
        );
    }
}

/// Write `dock` as a YAML document at `layout_path`, replacing the file there.
///
/// The document is written from [`EditorDock::with_finite_geometry`]. A dock
/// that was never laid out holds infinite placeholder rectangles, which a saved
/// document cannot be read back with. That method replaces them with zeros, and
/// the next show recomputes them.
///
/// # Errors
///
/// [`LayoutPersistenceError::Serialization`] when the dock cannot be turned
/// into YAML, and [`LayoutPersistenceError::Filesystem`] when the directory,
/// the temporary file or the target cannot be written.
fn save_to_path(dock: &EditorDock, layout_path: PathBuf) -> Result<(), LayoutPersistenceError> {
    crate::editor_files::write_yaml(&layout_path, &dock.with_finite_geometry()).map_err(|error| {
        match error {
            crate::editor_files::FileError::Serialize { message, .. } => {
                LayoutPersistenceError::Serialization { detail: message }
            }
            crate::editor_files::FileError::Write { path, source } => {
                LayoutPersistenceError::Filesystem { path, source }
            }
            other_file_error => LayoutPersistenceError::Filesystem {
                path: layout_path.display().to_string(),
                source: io::Error::other(other_file_error.message()),
            },
        }
    })
}

/// The directory the editor keeps its state files in: the dock layout, the
/// preferences (which also hold the gizmo settings), the keybindings and the
/// recovery snapshot.
pub fn layout_directory() -> PathBuf {
    editor_state_directory().join(APPLICATION_DIRECTORY_NAME)
}

/// The per-user directory that editor state belongs in.
///
/// Windows: `%LOCALAPPDATA%`, or the temp directory when it is not set.
/// Elsewhere: `$XDG_STATE_HOME`, then `~/.local/state` when that is unset (as
/// the XDG base directory spec says), then the temp directory when `$HOME` is
/// unset too.
///
/// A browser has no environment and no filesystem, so this function is
/// compiled out there. The web build returns a fixed relative directory
/// instead, and every load there falls back to the default dock.
#[cfg(not(target_arch = "wasm32"))]
fn editor_state_directory() -> PathBuf {
    if cfg!(windows) {
        if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
            return PathBuf::from(local_app_data);
        }
    } else {
        if let Some(state_home) = std::env::var_os("XDG_STATE_HOME").filter(|path| !path.is_empty())
        {
            return PathBuf::from(state_home);
        }
        if let Some(home) = std::env::var_os("HOME").filter(|path| !path.is_empty()) {
            return PathBuf::from(home).join(".local").join("state");
        }
    }
    std::env::temp_dir()
}

/// The web posture's editor state directory; see the native function above.
#[cfg(target_arch = "wasm32")]
fn editor_state_directory() -> PathBuf {
    PathBuf::from("editor-state")
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::EditorPanel;

    /// A dock-layout document saved by `egui_dock` 0.17, whose node model
    /// differs from this build's: a real saved file, not a hand-written
    /// sketch. Its schema is 6, older than the oldest upgrade rule.
    const V6_LAYOUT: &str = include_str!("fixtures/layout_v6.yaml");

    /// A directory of this test's own under the temp directory.
    fn create_scratch_directory(test_label: &str) -> PathBuf {
        let directory = std::env::temp_dir().join(format!("pill_layout_test_{test_label}"));
        std::fs::create_dir_all(&directory).expect("the temp directory is writable");
        directory
    }

    #[test]
    fn a_missing_layout_loads_the_default_without_creating_a_file() {
        let directory = create_scratch_directory("missing");
        let layout_path = directory.join(LAYOUT_FILE_NAME);

        let dock = load_from_path(&layout_path);

        assert!(dock.is_current());
        assert!(!layout_path.exists(), "a missing layout stays missing");
        std::fs::remove_dir_all(&directory).ok();
    }

    #[test]
    fn an_unreadable_layout_is_replaced_by_the_default() {
        let directory = create_scratch_directory("unreadable");
        let layout_path = directory.join(LAYOUT_FILE_NAME);
        std::fs::create_dir_all(&layout_path).expect("the layout path becomes a directory");

        let dock = load_from_path(&layout_path);

        assert!(dock.is_current());
        assert!(
            layout_path.is_dir(),
            "the unreadable path is left as it was"
        );
        std::fs::remove_dir_all(&directory).ok();
    }

    #[test]
    fn a_stored_v6_document_is_replaced_by_the_default_layout() {
        // The two node models differ, so the document may fail to parse, or
        // may parse and then fail the schema check. Either way it must never
        // be taken for this build's own file.
        if let Ok(dock) = crate::editor_files::parse_yaml::<EditorDock>(V6_LAYOUT.as_bytes()) {
            assert_eq!(dock.schema_version(), 6);
            assert!(!dock.is_current());
        }
        let directory = create_scratch_directory("v6");
        let layout_path = directory.join(LAYOUT_FILE_NAME);
        std::fs::write(&layout_path, V6_LAYOUT).expect("the fixture writes");

        let dock = load_from_path(&layout_path);

        assert!(dock.is_current());
        // The default layout holds one scene view and no widgets gallery;
        // Window > New Scene View adds the other views, so only the first is
        // expected here.
        for tab in EditorPanel::ALL
            .into_iter()
            .filter(|tab| tab.scene_view_index().unwrap_or(0) == 0)
            .filter(|tab| *tab != EditorPanel::WidgetsGallery)
        {
            assert!(dock.contains(tab), "{tab:?} is missing from the default");
        }
        std::fs::remove_dir_all(&directory).ok();
    }

    #[test]
    fn a_layout_written_by_this_build_loads_back_unchanged() {
        let directory = create_scratch_directory("round_trip");
        let layout_path = directory.join(LAYOUT_FILE_NAME);
        // A dock that differs from the default, so a load that fell back to
        // `EditorDock::new()` could not pass this test.
        let mut saved_dock = EditorDock::new();
        saved_dock.pop_out(EditorPanel::Console);
        save_to_path(&saved_dock, layout_path.clone()).expect("the layout saves");

        let loaded_dock = load_from_path(&layout_path);

        assert_eq!(loaded_dock.schema_version(), LAYOUT_SCHEMA_VERSION);
        assert!(
            loaded_dock.is_popped_out(EditorPanel::Console),
            "the loaded layout lost the popped-out tab"
        );
        for tab in EditorPanel::ALL {
            assert_eq!(
                saved_dock.state().find_tab(&tab),
                loaded_dock.state().find_tab(&tab),
                "{tab:?} moved between the file and the load"
            );
        }
        std::fs::remove_dir_all(&directory).ok();
    }

    /// Saving twice replaces the first document: the shared state-file writer
    /// renames its temporary file over the target, so no `.bak` file is left
    /// beside the layout.
    #[test]
    fn a_second_save_replaces_the_first_layout() {
        let directory = create_scratch_directory("second_save");
        let layout_path = directory.join(LAYOUT_FILE_NAME);
        save_to_path(&EditorDock::new(), layout_path.clone()).expect("the first save");
        let mut popped_out_dock = EditorDock::new();
        popped_out_dock.pop_out(EditorPanel::Console);
        save_to_path(&popped_out_dock, layout_path.clone()).expect("the second save");

        let loaded_dock = load_from_path(&layout_path);

        assert!(
            loaded_dock.is_popped_out(EditorPanel::Console),
            "the second save did not land"
        );
        assert!(
            !layout_path.with_extension("yaml.bak").exists(),
            "the writer kept a backup file"
        );
        std::fs::remove_dir_all(&directory).ok();
    }

    #[test]
    fn a_document_from_a_newer_schema_is_replaced_too() {
        let directory = create_scratch_directory("newer");
        let layout_path = directory.join(LAYOUT_FILE_NAME);
        let mut document: serde_json::Value =
            serde_json::to_value(EditorDock::new()).expect("the dock serializes to a value");
        document["schema_version"] = serde_json::Value::from(LAYOUT_SCHEMA_VERSION + 1);
        std::fs::write(
            &layout_path,
            pill_engine::asset_document::render(&document).expect("the document renders"),
        )
        .expect("the document writes");

        let dock = load_from_path(&layout_path);

        assert!(dock.is_current());
        // The default layout holds one scene view and no widgets gallery;
        // Window > New Scene View adds the other views, so only the first is
        // expected here.
        for tab in EditorPanel::ALL
            .into_iter()
            .filter(|tab| tab.scene_view_index().unwrap_or(0) == 0)
            .filter(|tab| *tab != EditorPanel::WidgetsGallery)
        {
            assert!(dock.contains(tab), "{tab:?} is missing from the default");
        }
        std::fs::remove_dir_all(&directory).ok();
    }

    /// Removes the editor UI debugger tab from a serialized dock document, the
    /// way a schema-14 document lacks it.
    fn strip_debugger_panel(dock: &EditorDock) -> serde_json::Value {
        fn strip_panel(document_part: &mut serde_json::Value) {
            match document_part {
                serde_json::Value::Array(nodes) => {
                    for node in nodes {
                        strip_panel(node);
                    }
                }
                serde_json::Value::Object(fields) => {
                    if let Some(serde_json::Value::Array(tabs)) = fields.get_mut("tabs") {
                        tabs.retain(|tab| tab.as_str() != Some("EditorUiDebugger"));
                    }
                    for field in fields.values_mut() {
                        strip_panel(field);
                    }
                }
                _ => {}
            }
        }
        let mut document = serde_json::to_value(dock.with_finite_geometry())
            .expect("the dock serializes to a value");
        strip_panel(&mut document);
        document
    }

    /// A schema-14 document has no editor UI debugger tab: the migration adds
    /// it beside the Statistics tab and writes the document back current.
    #[test]
    fn a_schema_14_document_gains_the_editor_ui_debugger_beside_statistics() {
        let directory = create_scratch_directory("debugger_tab");
        let layout_path = directory.join(LAYOUT_FILE_NAME);
        let mut document = strip_debugger_panel(&EditorDock::new());
        document["schema_version"] = serde_json::Value::from(14);
        std::fs::write(
            &layout_path,
            pill_engine::asset_document::render(&document).expect("the document renders"),
        )
        .expect("the document writes");

        assert!(
            load_from_path(&layout_path).is_current(),
            "the migrated document is this build's"
        );
        assert!(
            load_from_path(&layout_path).contains(EditorPanel::EditorUiDebugger),
            "the migration did not add the editor UI debugger tab"
        );
        assert_eq!(
            load_from_path(&layout_path)
                .state()
                .find_tab(&EditorPanel::Statistics)
                .map(|tab_path| tab_path.node_path()),
            load_from_path(&layout_path)
                .state()
                .find_tab(&EditorPanel::EditorUiDebugger)
                .map(|tab_path| tab_path.node_path()),
            "the debugger tab did not join the Statistics tab's leaf"
        );
        std::fs::remove_dir_all(&directory).ok();
    }

    /// Removes the named tabs from a serialized dock document, the way an
    /// older schema lacks them.
    fn strip_tabs(dock: &EditorDock, tab_names: &[&str]) -> serde_json::Value {
        fn strip_panel(document_part: &mut serde_json::Value, tab_names: &[&str]) {
            match document_part {
                serde_json::Value::Array(nodes) => {
                    for node in nodes {
                        strip_panel(node, tab_names);
                    }
                }
                serde_json::Value::Object(fields) => {
                    if let Some(serde_json::Value::Array(tabs)) = fields.get_mut("tabs") {
                        tabs.retain(|tab| {
                            !tab.as_str()
                                .is_some_and(|tab_name| tab_names.contains(&tab_name))
                        });
                    }
                    for field in fields.values_mut() {
                        strip_panel(field, tab_names);
                    }
                }
                _ => {}
            }
        }
        let mut document = serde_json::to_value(dock.with_finite_geometry())
            .expect("the dock serializes to a value");
        strip_panel(&mut document, tab_names);
        document
    }

    /// A schema-15 document has no widgets gallery tab: the migration adds it
    /// beside the editor UI debugger and writes the document back current.
    #[test]
    fn a_schema_15_document_gains_the_widgets_gallery_beside_the_ui_debugger() {
        let directory = create_scratch_directory("gallery_tab");
        let layout_path = directory.join(LAYOUT_FILE_NAME);
        let mut document = strip_tabs(&EditorDock::new(), &["WidgetsGallery"]);
        document["schema_version"] = serde_json::Value::from(15);
        std::fs::write(
            &layout_path,
            pill_engine::asset_document::render(&document).expect("the document renders"),
        )
        .expect("the document writes");

        let loaded_dock = load_from_path(&layout_path);
        assert!(
            loaded_dock.is_current(),
            "the migrated document is this build's"
        );
        assert!(
            loaded_dock.contains(EditorPanel::WidgetsGallery),
            "the migration did not add the widgets gallery tab"
        );
        assert_eq!(
            loaded_dock
                .state()
                .find_tab(&EditorPanel::EditorUiDebugger)
                .map(|tab_path| tab_path.node_path()),
            loaded_dock
                .state()
                .find_tab(&EditorPanel::WidgetsGallery)
                .map(|tab_path| tab_path.node_path()),
            "the gallery tab did not join the editor UI debugger's leaf"
        );
        std::fs::remove_dir_all(&directory).ok();
    }

    /// A schema-14 document lacks both the editor UI debugger and the widgets
    /// gallery: one migration pass adds both, each beside the tab it names.
    #[test]
    fn a_schema_14_document_gains_the_debugger_and_the_gallery_in_one_pass() {
        let directory = create_scratch_directory("debugger_and_gallery");
        let layout_path = directory.join(LAYOUT_FILE_NAME);
        let mut document = strip_tabs(&EditorDock::new(), &["EditorUiDebugger", "WidgetsGallery"]);
        document["schema_version"] = serde_json::Value::from(14);
        std::fs::write(
            &layout_path,
            pill_engine::asset_document::render(&document).expect("the document renders"),
        )
        .expect("the document writes");

        let loaded_dock = load_from_path(&layout_path);
        assert!(
            loaded_dock.is_current(),
            "the migrated document is this build's"
        );
        assert!(loaded_dock.contains(EditorPanel::EditorUiDebugger));
        assert!(loaded_dock.contains(EditorPanel::WidgetsGallery));
        assert_eq!(
            loaded_dock
                .state()
                .find_tab(&EditorPanel::Statistics)
                .map(|tab_path| tab_path.node_path()),
            loaded_dock
                .state()
                .find_tab(&EditorPanel::WidgetsGallery)
                .map(|tab_path| tab_path.node_path()),
            "the gallery tab did not join the Statistics tab's leaf"
        );
        std::fs::remove_dir_all(&directory).ok();
    }
}
