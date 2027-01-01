//! The shell's claim on egui's shared contexts.
//!
//! # Responsibilities
//!
//! - [`claim_shell_context`]: the per-generation wrapper `run_frame` calls
//!   before its pass. It applies the once-per-generation rule kept in this
//!   file, and gets the actual clearing from the session that owns the
//!   contexts.
//!
//! # Design
//!
//! The egui `Context` lives in the session, a world resource defined by the
//! shared model crate, and the frontend that keeps the world never unloads.
//! So the context survives a shell reload. egui's `Memory::data` map can still
//! hold values the previous generation created: a scroll position, a text
//! editor's cursor, the dock's own saved state. Each such value carries drop
//! code and a vtable from the generation that created it. After a reload
//! those point into an image that is no longer loaded, so touching the value
//! is a use-after-unmap.
//!
//! The first frame of every generation therefore clears every context the
//! session owns, the main one and each popped-out window's
//! ([`EditorShellState::claim_contexts`](pill_editor_core::session::EditorShellState::claim_contexts)).
//! Widget-local state that egui keeps in that map goes with it. Losing it is
//! acceptable, because keeping such state is not worth the risk of reading a
//! pointer into an unloaded image. Long-lived UI state lives in the session
//! itself, which is what makes it safe across generations.
//!
//! The "already claimed" flag is a `static` of this crate, and a static lives
//! in the module's own image. Every generation therefore starts unclaimed,
//! and later frames of the same generation do nothing. That is also why the
//! flag cannot move to the model with the clearing: the model outlives the
//! shell generation, so a flag stored there would still be set after a reload.

// Standard library
use std::sync::atomic::{AtomicBool, Ordering};

// Current crate
// A patch crate replays this file's opening `use` lines, so a patched body
// that calls a sibling in the shell module finds it through these globs.
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
#[allow(unused_imports)]
use pill_editor_shell::shell::*;

// =============================================================================
// Constants
// =============================================================================

/// Whether this shell generation has cleared egui's temporary data yet.
///
/// The flag lives in the module's own image, so a reloaded shell always
/// starts from `false`. That is what makes the claim run exactly once per
/// generation.
static CONTEXT_CLAIMED: AtomicBool = AtomicBool::new(false);

// =============================================================================
// Free Functions
// =============================================================================

/// Claims every egui context the session owns for this shell generation.
///
/// `run_frame` calls it before the egui pass, so no value the previous
/// generation left behind is still there when the new generation first
/// draws. Returns what was cleared on that first frame, and `None` on every
/// later frame of the generation.
pub fn claim_shell_context(
    session: &mut pill_editor_core::session::EditorShellState,
) -> Option<pill_editor_core::session::ContextClaim> {
    if CONTEXT_CLAIMED.swap(true, Ordering::AcqRel) {
        return None;
    }
    let context_claim = session.claim_contexts();
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        entries = context_claim.main_entry_count,
        windows = session.popout_contexts.len(),
        cleared = context_claim.cleared_popout_window_count,
        "shell context claimed"
    );
    Some(context_claim)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// A value a previous generation could have left in the map. It is
    /// defined here so its drop code belongs to this test's image.
    #[derive(Clone)]
    struct StaleRow;

    /// The first claim of a generation drops what the previous one left in
    /// the main context and in every popped-out window's context.
    #[test]
    fn a_previous_generations_value_is_cleared_from_every_context() {
        let mut session = pill_editor_core::session::EditorShellState::new();
        let main_context = session.egui_context.clone();
        let popout_context = egui::Context::default();
        session
            .popout_contexts
            .insert(EditorPanel::Inspector, popout_context.clone());
        let main_entry_count_before_claim = main_context.memory(|memory| memory.data.len());
        let id = egui::Id::new("stale-row");
        for stale_context in [&main_context, &popout_context] {
            // Store a value the way a previous generation would have.
            stale_context.memory_mut(|memory| {
                // egui-state-ok: the previous generation's value
                memory.data.insert_temp(id, StaleRow);
            });
        }

        let context_claim = session.claim_contexts();
        assert_eq!(
            context_claim.main_entry_count,
            main_entry_count_before_claim + 1,
            "the main context held the previous generation's value"
        );
        assert_eq!(
            context_claim.cleared_popout_window_count, 1,
            "the popped-out context held the previous generation's value"
        );
        for cleared_context in [&main_context, &popout_context] {
            assert_eq!(
                cleared_context.memory(|memory| memory.data.count::<StaleRow>()),
                0,
                "the previous generation's value is gone"
            );
        }
    }

    /// A fresh session reports nothing to clear, and its context is empty
    /// once the claim has run.
    #[test]
    fn claiming_a_fresh_session_clears_nothing() {
        let mut session = pill_editor_core::session::EditorShellState::new();
        let main_context = session.egui_context.clone();
        let entry_count_before_claim = main_context.memory(|memory| memory.data.len());
        let context_claim = session.claim_contexts();
        assert_eq!(
            context_claim.main_entry_count, entry_count_before_claim,
            "the claim reports the entries the main context held"
        );
        assert_eq!(
            context_claim.cleared_popout_window_count, 0,
            "a fresh session has no popped-out windows to clear"
        );
        assert!(main_context.memory(|memory| memory.data.is_empty()));
    }
}
