//! # Responsibilities
//! - Notices when a surface's passes change, and keeps the new document for the engine capture.
//! - Keeps one full document per graph, once the graph has stayed the same long enough.

// Standard library
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

// External crates
use pill_renderer_api::RenderGraphChange;

// Current crate
use super::capture::DrawnSurface;
use super::*;

/// Drawn frames a graph must stay unchanged before its full document is kept. Longer than the GPU
/// times take to arrive, so the document carries times of the same graph.
const DETAIL_STABLE_FRAME_COUNT: u32 = 30;

/// The surface documents a capture has not taken yet, and the graph each surface drew last.
#[derive(Default)]
pub(super) struct RenderGraphChanges {
    entries: Vec<RenderGraphChange>,
    surfaces: BTreeMap<u32, SurfaceGraph>,
}

/// The graph one surface drew last.
struct SurfaceGraph {
    /// What [`compute_graph_signature`] returned for it.
    signature: u64,
    /// The capture frame that drew it first.
    change_frame: u64,
    /// How many drawn frames in a row had it.
    stable_frame_count: u32,
    is_detail_recorded: bool,
}

impl SurfaceGraph {
    /// The frame a full document belongs to, when the graph is stable and has none yet.
    fn due_detail_frame(&self, stable_frame_count: u32) -> Option<u64> {
        let is_due = !self.is_detail_recorded && stable_frame_count >= DETAIL_STABLE_FRAME_COUNT;
        is_due.then_some(self.change_frame)
    }
}

impl RenderGraphChanges {
    /// Counts one drawn frame and returns whether the surface's graph differs from its last one.
    fn note_signature(&mut self, surface: u32, signature: u64, frame: u64) -> bool {
        if let Some(graph) = self.surfaces.get_mut(&surface) {
            if graph.signature == signature {
                graph.stable_frame_count = graph.stable_frame_count.saturating_add(1);
                return false;
            }
        }
        let graph = SurfaceGraph {
            signature,
            change_frame: frame,
            stable_frame_count: 1,
            is_detail_recorded: false,
        };
        self.surfaces.insert(surface, graph);
        true
    }

    /// Whether the frame about to be drawn must note what a full document of the surface holds.
    pub(super) fn wants_detail(&self, surface: u32) -> bool {
        let graph = self.surfaces.get(&surface);
        graph.is_some_and(|graph| {
            let stable_frame_count = graph.stable_frame_count.saturating_add(1);
            graph.due_detail_frame(stable_frame_count).is_some()
        })
    }

    /// The frame the surface's full document belongs to, returned once per graph.
    fn take_due_detail(&mut self, surface: u32) -> Option<u64> {
        let graph = self.surfaces.get_mut(&surface)?;
        let change_frame = graph.due_detail_frame(graph.stable_frame_count)?;
        graph.is_detail_recorded = true;
        Some(change_frame)
    }

    /// Takes the documents recorded since the last take.
    pub(super) fn take(&mut self) -> Vec<RenderGraphChange> {
        std::mem::take(&mut self.entries)
    }

    /// Drops the documents of a frame whose capture did not take them.
    pub(super) fn clear(&mut self) {
        self.entries.clear();
    }

    /// Forgets a detached surface, so one that reuses its id is recorded again.
    pub(super) fn remove_surface(&mut self, surface: u32) {
        self.surfaces.remove(&surface);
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

/// Whether a running capture wants full graph documents.
fn is_detail_selected() -> bool {
    pill_core::capture::any_sink_selects_channel("gpu_render_graph_detail")
}

impl Renderer {
    /// Whether the surface's next frame notes every detail a captured document holds.
    pub(super) fn captures_surface(&self, surface: u32) -> bool {
        self.state.render_graph_capture_frames_remaining > 0
            || (is_detail_selected() && self.state.render_graph_changes.wants_detail(surface))
    }

    /// Keeps the document of every drawn surface whose graph changed or became stable, while a
    /// capture wants them. `is_requested` is whether the frame also answers a requested capture,
    /// which still needs its details afterwards.
    pub(super) fn record_graph_changes(&mut self, is_requested: bool) {
        if !pill_core::capture::any_sink_selects_render_graph() {
            // A later capture starts without documents, so it gets every graph again.
            self.state.render_graph_changes.surfaces.clear();
            return;
        }
        let wants_structure = pill_core::capture::any_sink_selects_channel("gpu_render_graph");
        let wants_detail = is_detail_selected();
        let current_frame = pill_core::capture::frame_index();
        let mut due_documents: Vec<(u32, Option<u64>)> = Vec::new();
        let changes = &mut self.state.render_graph_changes;
        for (surface, drawn) in &self.drawn_surfaces {
            let signature = compute_graph_signature(drawn);
            if changes.note_signature(*surface, signature, current_frame) {
                if wants_structure {
                    due_documents.push((*surface, None));
                }
            } else if wants_detail && drawn.context.is_some() {
                let detail_frame = changes.take_due_detail(*surface);
                due_documents.extend(detail_frame.map(|frame| (*surface, Some(frame))));
            }
        }
        for (surface, frame) in due_documents {
            if let Some(graph_json) = self.surface_document(surface) {
                let change = RenderGraphChange {
                    frame,
                    surface,
                    graph_json,
                };
                self.state.render_graph_changes.entries.push(change);
            }
        }
        if !is_requested {
            // The details were noted for the documents above, and nobody requested a capture.
            for drawn in self.drawn_surfaces.values_mut() {
                drawn.forget_details();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A document to queue in the tests.
    fn build_change(surface: u32) -> RenderGraphChange {
        RenderGraphChange {
            frame: None,
            surface,
            graph_json: "{}".to_owned(),
        }
    }

    #[test]
    fn only_a_changed_graph_is_noted_as_new() {
        let mut changes = RenderGraphChanges::default();
        assert!(changes.note_signature(3, 1, 0), "the first graph is new");
        assert!(!changes.note_signature(3, 1, 1), "the same graph is not");
        assert!(changes.note_signature(4, 1, 1), "each surface has its own");
        assert!(changes.note_signature(3, 2, 2), "a different graph is new");
        changes.remove_surface(3);
        assert!(
            changes.note_signature(3, 2, 3),
            "a detached surface is forgotten"
        );
    }

    #[test]
    fn a_document_is_taken_once_or_dropped() {
        let mut changes = RenderGraphChanges::default();
        changes.entries.push(build_change(3));
        assert_eq!(changes.take(), vec![build_change(3)]);
        assert!(changes.take().is_empty(), "taking empties the list");
        changes.entries.push(build_change(3));
        changes.clear();
        assert!(
            changes.take().is_empty(),
            "a later frame drops an untaken document"
        );
    }

    #[test]
    fn a_stable_graph_gets_one_detail_at_its_change_frame() {
        let mut changes = RenderGraphChanges::default();
        changes.note_signature(7, 1, 3);
        let change_frame = 10;
        let last_frame = change_frame + u64::from(DETAIL_STABLE_FRAME_COUNT) - 1;
        for frame in change_frame..last_frame {
            assert!(!changes.wants_detail(7), "too early before frame {frame}");
            changes.note_signature(7, 2, frame);
            assert_eq!(changes.take_due_detail(7), None, "too early at {frame}");
        }
        assert!(changes.wants_detail(7), "the next frame notes the details");
        changes.note_signature(7, 2, last_frame);
        assert_eq!(changes.take_due_detail(7), Some(change_frame));
        assert!(!changes.wants_detail(7), "one document per graph");
        assert_eq!(changes.take_due_detail(7), None);
    }

    #[test]
    fn a_graph_that_keeps_changing_gets_no_detail() {
        let mut changes = RenderGraphChanges::default();
        for frame in 0..100 {
            changes.note_signature(1, frame / 10, frame);
            assert_eq!(changes.take_due_detail(1), None, "captured at {frame}");
        }
    }

    #[test]
    fn the_detail_wait_outlives_the_gpu_time_delay() {
        assert!(DETAIL_STABLE_FRAME_COUNT as usize > crate::gpu::profiler::FRAMES_IN_FLIGHT);
    }
}
