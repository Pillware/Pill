//! Which state of the open scene the world shows, and which state the scene
//! file holds.
//!
//! # Responsibilities
//!
//! - [`SceneRevisionTracker`]: numbers every state an edit produces and
//!   remembers the one that was saved, so the unsaved marker is a comparison
//!   rather than a flag.
//! - [`SceneRevisionStep`]: the two states an undo step moves between.
//!
//! # Design
//!
//! Every scene edit produces a revision number no earlier state had. An undo
//! step remembers the revision before and after its edit, so undoing it brings
//! the earlier number back, and the scene is saved again exactly when the
//! number is the saved one.
//!
//! A change without an undo step cannot be reversed by the steps before it, so
//! no undo may reach a state that was saved before the change. Such a change
//! starts a new era. The saved state keeps the era it was saved in, and two
//! states are equal only when both the era and the revision are.

// =============================================================================
// Types
// =============================================================================

/// The revisions one undo step moves the scene between.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SceneRevisionStep {
    /// The revision before the edit, which undoing the step brings back.
    pub before: u64,
    /// The revision the edit produced, which redoing the step brings back.
    pub after: u64,
}

impl SceneRevisionStep {
    /// The same step walked the other way.
    #[must_use]
    pub fn to_reversed(self) -> Self {
        Self {
            before: self.after,
            after: self.before,
        }
    }
}

/// One state of the open scene.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct SceneState {
    /// The number the edit that produced this state was given.
    revision: u64,
    /// How many changes without an undo step came before this state.
    era: u64,
}

/// Tells whether the open scene differs from what was last saved or opened.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SceneRevisionTracker {
    /// The state the world shows.
    current_state: SceneState,
    /// The state the scene file holds.
    saved_state: SceneState,
    /// The highest revision handed out, so a new one is never a repeat.
    newest_revision: u64,
    /// How often the scene was saved, opened or started. A play session
    /// compares it to learn whether the file changed while the game ran.
    save_count: u64,
}

impl SceneRevisionTracker {
    /// Whether the world differs from what was last saved or opened.
    #[must_use]
    pub fn is_unsaved(&self) -> bool {
        self.current_state != self.saved_state
    }

    /// The revision the world shows, which a batch reads before it applies.
    #[must_use]
    pub fn current_revision(&self) -> u64 {
        self.current_state.revision
    }

    /// Records that one edit changed the scene.
    pub fn record_edit(&mut self) {
        self.newest_revision += 1;
        self.current_state.revision = self.newest_revision;
    }

    /// Records that the scene file and the world hold the same state.
    pub fn mark_saved(&mut self) {
        self.saved_state = self.current_state;
        self.save_count += 1;
    }

    /// Settles a batch that changed the scene and recorded no undo step.
    ///
    /// `revision_before` is the revision before the batch. The older undo steps
    /// still connect to it, so it becomes the current one again in a new era.
    /// A batch that saved the scene after its last edit stays saved.
    pub fn settle_unrecorded_change(&mut self, revision_before: u64) {
        let is_saved = !self.is_unsaved();
        self.current_state = SceneState {
            revision: revision_before,
            era: self.current_state.era + 1,
        };
        if is_saved {
            self.saved_state = self.current_state;
        }
    }

    /// Records a change that no command made and no undo step reverses, such as
    /// a hot reload that resets component values.
    pub fn record_irreversible_change(&mut self) {
        self.current_state.era += 1;
    }

    /// Settles an undo or a redo whose commands all applied.
    ///
    /// `revision_before_replay` is the revision the replay started from. When it
    /// is not the one `replayed_step` starts at, another edit was applied in
    /// between, so the state is none the step knows and stays unsaved.
    pub fn settle_replay(&mut self, replayed_step: SceneRevisionStep, revision_before_replay: u64) {
        if revision_before_replay == replayed_step.before {
            self.current_state.revision = replayed_step.after;
        } else {
            self.settle_unrecorded_change(replayed_step.after);
        }
    }

    /// Marks this tracker, held aside during a play session, as unsaved when
    /// `live_tracker` shows that the session wrote or replaced the scene file.
    pub fn follow_play_session(&mut self, live_tracker: &SceneRevisionTracker) {
        if live_tracker.save_count != self.save_count {
            self.record_irreversible_change();
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// Applies one recorded edit and returns the step the history would keep.
    fn apply_recorded_edit(tracker: &mut SceneRevisionTracker) -> SceneRevisionStep {
        let before = tracker.current_revision();
        tracker.record_edit();
        SceneRevisionStep {
            before,
            after: tracker.current_revision(),
        }
    }

    /// Replays a step the way the drain does: the commands run as edits first.
    fn replay_step(tracker: &mut SceneRevisionTracker, replayed_step: SceneRevisionStep) {
        let revision_before_replay = tracker.current_revision();
        tracker.record_edit();
        tracker.settle_replay(replayed_step, revision_before_replay);
    }

    #[test]
    fn undo_to_the_save_is_saved_and_redo_is_not() {
        let mut tracker = SceneRevisionTracker::default();
        let step = apply_recorded_edit(&mut tracker);
        assert!(tracker.is_unsaved());
        replay_step(&mut tracker, step.to_reversed());
        assert!(!tracker.is_unsaved());
        replay_step(&mut tracker, step);
        assert!(tracker.is_unsaved());
        tracker.mark_saved();
        replay_step(&mut tracker, step.to_reversed());
        assert!(tracker.is_unsaved(), "the save was one step later");
    }

    /// A save point that a change without an undo step separated from the
    /// history stays out of reach until the next save.
    #[test]
    fn an_unrecorded_change_puts_the_save_out_of_reach() {
        let mut tracker = SceneRevisionTracker::default();
        let step = apply_recorded_edit(&mut tracker);
        let revision_before = tracker.current_revision();
        tracker.record_edit();
        tracker.settle_unrecorded_change(revision_before);
        replay_step(&mut tracker, step.to_reversed());
        assert!(tracker.is_unsaved(), "the unrecorded change is still there");
        // A save after the change is reachable through the older steps again.
        replay_step(&mut tracker, step);
        tracker.mark_saved();
        replay_step(&mut tracker, step.to_reversed());
        assert!(tracker.is_unsaved());
        replay_step(&mut tracker, step);
        assert!(!tracker.is_unsaved());
    }

    /// Undoing back to the save after a change nothing reverses, such as a
    /// reload that reset values, does not make the scene saved again.
    #[test]
    fn an_undo_does_not_clear_an_irreversible_change() {
        let mut tracker = SceneRevisionTracker::default();
        let step = apply_recorded_edit(&mut tracker);
        tracker.record_irreversible_change();
        replay_step(&mut tracker, step.to_reversed());
        assert!(tracker.is_unsaved());
        tracker.mark_saved();
        assert!(!tracker.is_unsaved());
    }

    /// An edit applied between queueing an undo and applying it must not let
    /// the undo claim the saved state.
    #[test]
    fn a_replay_that_starts_elsewhere_stays_unsaved() {
        let mut tracker = SceneRevisionTracker::default();
        let step = apply_recorded_edit(&mut tracker);
        tracker.record_edit();
        replay_step(&mut tracker, step.to_reversed());
        assert!(tracker.is_unsaved());
    }

    #[test]
    fn a_save_during_play_leaves_the_edit_world_unsaved() {
        let mut held_tracker = SceneRevisionTracker::default();
        let mut live_tracker = held_tracker;
        held_tracker.follow_play_session(&live_tracker);
        assert!(!held_tracker.is_unsaved());
        live_tracker.mark_saved();
        held_tracker.follow_play_session(&live_tracker);
        assert!(held_tracker.is_unsaved());
    }
}
