//! The recovery document: editor state a run saves as it goes, so the next
//! run can bring it back after an abrupt exit.
//!
//! # Responsibilities
//!
//! - [`RecoveryDocument`]: the dock, the selection and the version stamp,
//!   saved as a YAML document beside the layout file.
//! - [`write`] / [`read`] / [`remove`]: the three operations the editor
//!   executable calls on that file.
//!
//! # Design
//!
//! The layout file is saved when the editor quits cleanly, and it holds the
//! arrangement the person kept. The recovery file is written while the editor
//! runs and is deleted on a clean exit, so finding it at startup means the
//! last run did not finish. The editor then restores that document, so the
//! person gets back the arrangement they had instead of the default one.
//!
//! The selection is stored as text: entity display handles (`3v0`), the
//! selected asset's project-relative path and the selected resource's stable
//! name. No runtime handle or type id is written, because the document
//! outlives the process that wrote it. The clipboard payload
//! ([`crate::clipboard`]) follows the same rule.

// Standard library
use std::path::Path;

// External crates
use pill_core::telemetry::telemetry_target;
use serde::{Deserialize, Serialize};

// Current crate
use crate::editor_state::EditorSelection;
use crate::layout::EditorDock;

/// The recovery document's version. A document that carries any other version
/// is ignored instead of being partly applied.
pub const RECOVERY_VERSION: u32 = 1;

/// The recovery document's file name, in the same folder as the layout
/// document.
pub const RECOVERY_FILE_NAME: &str = "editor_egui_recovery.yaml";

/// The editor state a run saves as it goes, so the next run can restore it
/// after an abrupt exit.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RecoveryDocument {
    /// The document's version ([`RECOVERY_VERSION`]).
    pub version: u32,
    /// The dock as it stood at the last autosave.
    pub dock: EditorDock,
    /// The selected entities' display handles, in selection order.
    pub entities: Vec<String>,
    /// The selected asset's project-relative path, when one was selected.
    pub asset: Option<String>,
    /// The selected resource's stable name, when one was selected.
    pub resource: Option<String>,
}

impl RecoveryDocument {
    /// Builds the document for the current state.
    ///
    /// The dock's placeholder geometry is made finite first: a node the frame
    /// has not laid out yet holds rectangles with non-finite floats, which
    /// would be written as YAML's `.nan` and read back as a float the layout
    /// cannot use. The layout document is written the same way.
    pub fn capture(dock: &EditorDock, selection: &EditorSelection) -> Self {
        Self {
            version: RECOVERY_VERSION,
            dock: dock.with_finite_geometry(),
            entities: selection
                .entities()
                .iter()
                .map(|entity| entity.to_string())
                .collect(),
            asset: selection.asset_path().map(str::to_string),
            resource: selection.resource_name().map(str::to_string),
        }
    }

    /// Whether this document's version is the one this build writes.
    pub fn is_current(&self) -> bool {
        self.version == RECOVERY_VERSION
    }
}

/// The recovery document's path: the layout directory, beside the layout
/// document.
pub fn recovery_path() -> std::path::PathBuf {
    crate::layout::layout_directory().join(RECOVERY_FILE_NAME)
}

/// Writes the document, replacing the previous one.
///
/// Returns whether it was written. A failure is logged and the editor keeps
/// running, because losing recoverability must not stop the editor.
pub fn write(document: &RecoveryDocument) -> bool {
    let document_path = recovery_path();
    let write_outcome =
        crate::editor_files::write_yaml(&document_path, document).map_err(|error| error.message());
    match write_outcome {
        Ok(()) => true,
        Err(message) => {
            pill_core::warn!(
                target: telemetry_target::EDITOR,
                reason = message.as_str(),
                "recovery write failed"
            );
            false
        }
    }
}

/// Reads the document a previous run left behind.
///
/// `None` when there is no document (a clean exit leaves none), or when this
/// build cannot use the one it finds. A document that does not parse, that
/// cannot be read, or that carries another version, is deleted so the next run
/// does not read it again.
pub fn read() -> Option<RecoveryDocument> {
    read_from_path(&recovery_path())
}

/// Reads the recovery document at `document_path`, deleting one this build
/// cannot use.
fn read_from_path(document_path: &Path) -> Option<RecoveryDocument> {
    match crate::editor_files::read_yaml::<RecoveryDocument>(document_path) {
        Ok(Some(document)) if document.is_current() => Some(document),
        Ok(Some(document)) => {
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                version = document.version,
                "recovery document ignored"
            );
            let _ = crate::editor_files::remove(document_path);
            None
        }
        Ok(None) => None,
        Err(error) => {
            let reason = error.message();
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                reason = reason.as_str(),
                "recovery document ignored"
            );
            let _ = crate::editor_files::remove(document_path);
            None
        }
    }
}

/// Removes the document. The run it described is ending cleanly, so there is
/// nothing left to recover.
pub fn remove() {
    let document_path = recovery_path();
    if !document_path.exists() {
        return;
    }
    match crate::editor_files::remove(&document_path) {
        Ok(()) => pill_core::debug!(
            target: telemetry_target::EDITOR,
            "recovery document removed"
        ),
        Err(error) => {
            let reason = error.message();
            pill_core::warn!(
                target: telemetry_target::EDITOR,
                reason = reason.as_str(),
                "recovery document could not be removed"
            );
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn create_scratch_directory(test_label: &str) -> std::path::PathBuf {
        let directory = std::env::temp_dir().join(format!(
            "pill-recovery-test-{test_label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&directory).expect("the scratch directory");
        directory
    }

    fn build_recovery_document(version: u32) -> RecoveryDocument {
        RecoveryDocument {
            version,
            dock: EditorDock::new().with_finite_geometry(),
            entities: Vec::new(),
            asset: None,
            resource: None,
        }
    }

    #[test]
    fn a_missing_document_is_absent() {
        let directory = create_scratch_directory("missing");
        let document_path = directory.join(RECOVERY_FILE_NAME);

        assert!(read_from_path(&document_path).is_none());
        assert!(!document_path.exists());
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_current_document_reads_back() {
        let directory = create_scratch_directory("current");
        let document_path = directory.join(RECOVERY_FILE_NAME);
        crate::editor_files::write_yaml(&document_path, &build_recovery_document(RECOVERY_VERSION))
            .expect("the recovery document writes");

        assert!(read_from_path(&document_path).is_some_and(|document| document.is_current()));
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_stale_or_unreadable_document_is_deleted() {
        let directory = create_scratch_directory("stale");
        let stale_path = directory.join("stale.yaml");
        crate::editor_files::write_yaml(
            &stale_path,
            &build_recovery_document(RECOVERY_VERSION + 1),
        )
        .expect("the stale document writes");
        assert!(read_from_path(&stale_path).is_none());
        assert!(!stale_path.exists(), "the stale document is deleted");

        let unreadable_path = directory.join("unreadable.yaml");
        std::fs::write(&unreadable_path, "version: [1\n").expect("the broken document writes");
        assert!(read_from_path(&unreadable_path).is_none());
        assert!(
            !unreadable_path.exists(),
            "the unreadable document is deleted"
        );
        let _ = std::fs::remove_dir_all(&directory);
    }
}
