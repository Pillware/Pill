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
//! The egui `Context` lives in the session, a world resource whose type the
//! shared model crate defines, and the frontend that keeps the world never
//! unloads. So the context survives a shell reload. egui's `Memory::data` map
//! can still hold values the previous generation created: a scroll position,
//! a text editor's cursor, the dock's own saved state. Such a value also
//! carries drop code and a vtable from the generation that created it. After
//! a reload those point into an image that is no longer loaded, so touching
//! the value is a use-after-unmap.
//!
//! The first frame of every generation therefore clears every context the
//! session owns, main and popped-out alike
//! ([`EditorShellState::claim_generation`](pill_editor_core::session::EditorShellState::claim_generation)).
//! Widget-local state that egui keeps in that map goes with it. That loss is
//! acceptable, because keeping such state is not worth the risk of reading a
//! pointer into an unloaded image. Long-lived UI state lives in the session
//! itself, a world resource the shared model crate defines, which is what
//! makes it safe across generations.
//!
//! The "already claimed" flag is a `static` of this crate, and a static lives
//! in the module's own image. Every generation therefore starts unclaimed,
//! and later frames of the same generation do nothing. That is also why the
//! flag cannot move to the model with the clearing: the model outlives the
//! generation whose claim it would be.

// Standard library
use std::sync::atomic::{AtomicBool, Ordering};

// Current crate
// Deliberately unused in this build. A patch crate replays this file's
// opening `use` lines, so a patched body that calls a sibling in the shell
// module finds it through this glob.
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
    let context_claim = session.claim_generation();
    pill_core::info!(
        target: telemetry_target::EDITOR,
        entries = context_claim.main_entries,
        windows = session.popout_contexts.len(),
        cleared = context_claim.popout_windows,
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
        let main_context = session.context.clone();
        let popout_context = egui::Context::default();
        session
            .popout_contexts
            .insert(EditorPanel::Inspector, popout_context.clone());
        let main_entries_before = main_context.memory(|memory| memory.data.len());
        let id = egui::Id::new("stale-row");
        for stale_context in [&main_context, &popout_context] {
            // Store a value the way a previous generation would have.
            stale_context.memory_mut(|memory| {
                // egui-state-ok: the previous generation's value
                memory.data.insert_temp(id, StaleRow);
            });
        }

        let claimed = session.claim_generation();
        assert_eq!(
            claimed.main_entries,
            main_entries_before + 1,
            "the main context held the previous generation's value"
        );
        assert_eq!(
            claimed.popout_windows, 1,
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
        let main_context = session.context.clone();
        let entry_count_before_claim = main_context.memory(|memory| memory.data.len());
        let claimed = session.claim_generation();
        assert_eq!(
            claimed.main_entries, entry_count_before_claim,
            "the claim reports the entries the main context held"
        );
        assert_eq!(
            claimed.popout_windows, 0,
            "a fresh session has no popped-out windows to clear"
        );
        assert!(main_context.memory(|memory| memory.data.is_empty()));
    }
}
