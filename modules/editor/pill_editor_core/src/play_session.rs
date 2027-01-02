//! The editor's half of a play session: the state a game must not touch.
//!
//! # Responsibilities
//!
//! - Define [`EditorPlaySession`]: the resource that keeps the undo history, the
//!   selection and the scene session aside while a game runs, and puts
//!   them back when it stops.
//! - Define [`HeldEditorState`]: the three values a session keeps.
//!
//! # Design
//!
//! At Play the engine copies the world's entities and its game-state resources,
//! and leaves the editor's own `PlayState::Keep` state alone. Keeping that state
//! is right for the shell and the dock: a session must not blank the panels. It
//! is wrong for three values that describe the open document: the steps the
//! game recorded, the selection it changed, and the scene edits it counted. All
//! three describe a world that Stop throws away.
//!
//! So the editor saves these three values itself. The history is taken out of
//! the world, not copied: a `CommandHistory` is the undo stack with its limits,
//! and leaving an empty stack in its place means a play-time edit records
//! somewhere harmless. A step that only changed files is the exception: Stop
//! leaves the files as they are, so it moves to the document's stack. The selection and the scene session are small values, so
//! they are copied.
//!
//! The session resource is `Keep` too, so the engine leaves it alone as well.
//! It belongs to the editor, and the values it holds outlive the session.

// External crates
use pill_engine::resource::PlayState;
use pill_engine::{Resource, World};

// Current crate
use crate::editor_state::EditorSelection;
use crate::history::CommandHistory;
use crate::scene_workflow::SceneSession;

// =============================================================================
// HeldEditorState
// =============================================================================

/// What a play session keeps aside and puts back at Stop.
#[derive(Default)]
pub struct HeldEditorState {
    /// The undo stack as it was before Play. The live stack is empty while the
    /// session runs, so a play-time edit cannot reach the document's history.
    pub history: CommandHistory,
    /// The selection as it was before Play. A game that selects something must
    /// not leave the Inspector pointed at an entity that Stop destroys.
    pub selection: EditorSelection,
    /// The open scene and its unsaved marker as they were before Play.
    pub scene_session: SceneSession,
}

// =============================================================================
// EditorPlaySession
// =============================================================================

/// The editor state a play session holds, if one is running.
#[derive(Default)]
pub struct EditorPlaySession {
    /// The held state; `None` between sessions.
    held_editor_state: Option<HeldEditorState>,
}

impl Resource for EditorPlaySession {
    /// Marks the resource as editor state that the session itself keeps across
    /// Play and Stop, so the engine must not copy or restore it.
    fn play_state() -> PlayState {
        PlayState::Keep
    }
}

impl EditorPlaySession {
    /// Registers the resource, and keeps the value already in the world, so a
    /// reload does not forget a running session's held state.
    pub fn ensure(world: &mut World) {
        crate::commands::ensure_resource::<Self>(world);
    }

    /// Whether a session is holding editor state.
    #[must_use]
    pub fn is_holding(&self) -> bool {
        self.held_editor_state.is_some()
    }

    /// Saves the editor state a game must not change.
    ///
    /// The history is taken out of the world and kept here; the selection and
    /// the scene session are copied. Call it before the engine copies the
    /// world, so the copy a game runs against cannot hold the document's
    /// history.
    pub fn save(world: &mut World) {
        Self::ensure(world);
        let held_history = match world.get_resource_mut::<CommandHistory>() {
            Some(history) => std::mem::take(&mut *history),
            None => CommandHistory::default(),
        };
        let held_selection = world
            .get_resource::<EditorSelection>()
            .cloned()
            .unwrap_or_default();
        let scene_session = world
            .get_resource::<SceneSession>()
            .cloned()
            .unwrap_or_default();
        let Some(session) = world.get_resource_mut::<EditorPlaySession>() else {
            return;
        };
        session.held_editor_state = Some(HeldEditorState {
            history: held_history,
            selection: held_selection,
            scene_session,
        });
    }

    /// Records on the held scene session a change no undo step reverses, which
    /// was made to the scene Stop brings back. Does nothing between sessions.
    pub(crate) fn record_irreversible_scene_change(&mut self) {
        if let Some(held_editor_state) = &mut self.held_editor_state {
            held_editor_state
                .scene_session
                .scene_revisions
                .record_irreversible_change();
        }
    }

    /// Puts the held editor state back, and drops it.
    ///
    /// Returns whether a session was holding anything. The play-time steps that
    /// only changed files are added to the document's stack, because Stop does
    /// not take the files back. Every other play-time step is dropped with the
    /// world it changed.
    pub fn restore(world: &mut World) -> bool {
        // Take the held state out first, so the borrow of the session ends
        // before the world is borrowed again.
        let Some(held_editor_state) = world
            .get_resource_mut::<EditorPlaySession>()
            .and_then(|session| session.held_editor_state.take())
        else {
            return false;
        };
        if let Some(history) = world.get_resource_mut::<CommandHistory>() {
            let play_time_history = std::mem::replace(&mut *history, held_editor_state.history);
            history.adopt_file_steps(play_time_history);
        } else {
            world.insert_resource(held_editor_state.history);
        }
        if let Some(selection) = world.get_resource_mut::<EditorSelection>() {
            *selection = held_editor_state.selection;
        } else {
            world.insert_resource(held_editor_state.selection);
        }
        if let Some(live_session) = world.get_resource_mut::<SceneSession>() {
            let mut scene_session = held_editor_state.scene_session;
            // A save during the session wrote the game's world, so the file no
            // longer holds the scene that comes back now.
            scene_session
                .scene_revisions
                .follow_play_session(&live_session.scene_revisions);
            // The file is the same one, so what the session wrote to it is not
            // a change from outside.
            if scene_session.open_scene == live_session.open_scene {
                scene_session.file_watch = live_session.file_watch.clone();
            }
            *live_session = scene_session;
        }
        true
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor_state::EditorSelection;
    use crate::history::HistoryEntry;

    /// A session takes the history and the selection, keeps a play-time step out
    /// of the document's stack, and puts both back at Stop.
    #[test]
    fn a_session_puts_the_editor_state_back() {
        let mut world = World::new();
        EditorPlaySession::ensure(&mut world);
        CommandHistory::ensure(&mut world);
        SceneSession::ensure(&mut world);
        world.insert_resource(EditorSelection::default());
        // One document step, and an open scene with unsaved edits.
        if let Some(history) = world.get_resource_mut::<CommandHistory>() {
            let history_entry = HistoryEntry::new("new entity", Vec::new(), Vec::new());
            history.push(history_entry, 0, std::time::Duration::ZERO);
        }
        if let Some(scene) = world.get_resource_mut::<SceneSession>() {
            scene.scene_revisions.record_edit();
        }

        EditorPlaySession::save(&mut world);
        assert!(world
            .get_resource::<EditorPlaySession>()
            .is_some_and(EditorPlaySession::is_holding));
        // The live stack starts empty while the session runs.
        assert_eq!(
            world
                .get_resource::<CommandHistory>()
                .map(CommandHistory::step_count),
            Some(0)
        );

        // A play-time edit records into the empty stack, changes the scene and
        // moves the selection.
        if let Some(history) = world.get_resource_mut::<CommandHistory>() {
            let play_time_history_entry = HistoryEntry::new("play step", Vec::new(), Vec::new());
            history.push(play_time_history_entry, 0, std::time::Duration::ZERO);
        }
        if let Some(scene) = world.get_resource_mut::<SceneSession>() {
            scene.scene_revisions.record_edit();
        }
        if let Some(selection) = world.get_resource_mut::<EditorSelection>() {
            selection.select_asset("models/play_time.obj".to_string());
        }

        assert!(EditorPlaySession::restore(&mut world));
        assert_eq!(
            world
                .get_resource::<CommandHistory>()
                .map(CommandHistory::step_count),
            Some(1),
            "the document's own stack comes back, without the play-time step"
        );
        assert!(!world
            .get_resource::<EditorPlaySession>()
            .is_some_and(EditorPlaySession::is_holding));
        assert_eq!(
            world
                .get_resource::<SceneSession>()
                .map(SceneSession::is_unsaved),
            Some(true),
            "the unsaved marker comes back as it was"
        );
        assert_eq!(
            world
                .get_resource::<EditorSelection>()
                .and_then(|selection| selection.asset_path().map(str::to_string)),
            None,
            "the selection comes back as it was, not where the session left it"
        );
    }

    /// A scene that a reload changed during a session comes back unsaved at
    /// Stop, although the held copy was saved when Play started.
    #[test]
    fn an_irreversible_change_during_a_session_leaves_the_scene_unsaved() {
        let mut world = World::new();
        SceneSession::ensure(&mut world);
        EditorPlaySession::save(&mut world);
        crate::scene_workflow::record_irreversible_scene_change(&mut world);
        assert!(EditorPlaySession::restore(&mut world));
        assert!(world
            .get_resource::<SceneSession>()
            .is_some_and(SceneSession::is_unsaved));
    }
}
