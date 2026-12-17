//! # Responsibilities
//! - Notices when a surface's passes change, and keeps the new document for the engine capture.

// Standard library
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

// Current crate
use super::capture::DrawnSurface;
use super::*;

/// The surface documents a capture has not taken yet.
#[derive(Default)]
pub(super) struct RenderGraphChanges {
    entries: Vec<(u32, String)>,
    /// What [`compute_graph_signature`] returned for each surface's last document.
    signatures: BTreeMap<u32, u64>,
}

impl RenderGraphChanges {
    /// Whether the surface's graph differs from the last one noted, which this one replaces.
    fn note_signature(&mut self, surface: u32, signature: u64) -> bool {
        self.signatures.insert(surface, signature) != Some(signature)
    }

    /// Takes the documents recorded since the last take.
    pub(super) fn take(&mut self) -> Vec<(u32, String)> {
        std::mem::take(&mut self.entries)
    }

    /// Drops the documents of a frame whose capture did not take them.
    pub(super) fn clear(&mut self) {
        self.entries.clear();
    }

    /// Forgets a detached surface, so one that reuses its id is recorded again.
    pub(super) fn remove_surface(&mut self, surface: u32) {
        self.signatures.remove(&surface);
    }
}

/// Identifies what the surface drew: its size, and which passes ran or were skipped and why.
fn compute_graph_signature(drawn: &DrawnSurface) -> u64 {
    let mut hasher = DefaultHasher::new();
    drawn.size.hash(&mut hasher);
    for pass in &drawn.passes {
        pass.part.pass_name(&pass.name).hash(&mut hasher);
        pass.skipped.hash(&mut hasher);
    }
    hasher.finish()
}

impl Renderer {
    /// Keeps the document of every drawn surface whose graph changed, while a capture wants them.
    pub(super) fn record_graph_changes(&mut self) {
        if !pill_core::capture::any_sink_selects_channel("gpu_render_graph") {
            return;
        }
        let mut changed = Vec::new();
        for (surface, drawn) in &self.drawn_surfaces {
            let signature = compute_graph_signature(drawn);
            if self
                .state
                .render_graph_changes
                .note_signature(*surface, signature)
            {
                changed.push(*surface);
            }
        }
        for surface in changed {
            if let Some(document) = self.surface_document(surface) {
                self.state
                    .render_graph_changes
                    .entries
                    .push((surface, document));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_changed_graph_is_noted_as_new() {
        let mut changes = RenderGraphChanges::default();
        assert!(changes.note_signature(3, 1), "the first graph is new");
        assert!(!changes.note_signature(3, 1), "the same graph is not");
        assert!(changes.note_signature(4, 1), "each surface has its own");
        assert!(changes.note_signature(3, 2), "a different graph is new");
        changes.remove_surface(3);
        assert!(changes.note_signature(3, 2), "a detached surface is forgotten");
    }

    #[test]
    fn a_document_is_taken_once_or_dropped() {
        let mut changes = RenderGraphChanges::default();
        changes.entries.push((3, "{}".to_owned()));
        assert_eq!(changes.take(), vec![(3, "{}".to_owned())]);
        assert!(changes.take().is_empty(), "taking empties the list");
        changes.entries.push((3, "{}".to_owned()));
        changes.clear();
        assert!(changes.take().is_empty(), "a later frame drops an untaken document");
    }
}
