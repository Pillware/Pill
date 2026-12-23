//! The cursor a game asks the host for, as a plain-data world resource.
//!
//! # Responsibilities
//!
//! - Defines [`CursorRequest`] and [`CursorMode`], the resource a game writes
//!   to ask for a confined or locked cursor and for it to be hidden or shown.
//! - Declares the resource as game state, so Play copies it and Stop puts it
//!   back.
//!
//! # Design
//!
//! A host that can grab a cursor applies the request after the frame, and only
//! while it has given the game the mouse: the editor does so in its Game view
//! while input is captured, and standalone and web builds ignore the resource.
//! A host with no request of its own confines the cursor and keeps it visible,
//! which is [`CursorRequest::default`]. The engine itself never touches the
//! cursor, and the resource crosses to a project and to a C# project as plain
//! data.

// Current crate
use crate::resource::{ErasedResource, Resource};

// =============================================================================
// CursorMode
// =============================================================================

/// How the host holds the cursor while the game owns the mouse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorMode {
    /// The cursor moves freely and may leave the game view.
    Free,
    /// The cursor stays inside the game view.
    Confined,
    /// The cursor stays in place; the game reads its motion, not its position.
    Locked,
}

// =============================================================================
// CursorRequest
// =============================================================================

/// The cursor a game asks the host for.
///
/// A plain-data world resource, so it survives a hot reload and a C# project
/// writes it through the resource bridge. The engine inserts
/// [`CursorRequest::default`] into every world, and Play copies it and Stop
/// restores it like any other game state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CursorRequest {
    /// How the host holds the cursor.
    pub mode: CursorMode,
    /// Whether the cursor is drawn.
    pub visible: bool,
}

impl Default for CursorRequest {
    /// Confined and visible: a mouse-look game asks for more, and a game that
    /// asks for nothing keeps the pointer inside its view where it can see it.
    fn default() -> Self {
        Self {
            mode: CursorMode::Confined,
            visible: true,
        }
    }
}

impl Resource for CursorRequest {
    /// A hand-written resource opts in to being copied at Play by returning a
    /// copy of itself; the derive writes this for a type it generates. The
    /// play state stays the trait's default, `Restore`, so the request a game
    /// wrote during a session is put back at Stop.
    fn clone_erased(erased_resource: &ErasedResource) -> Option<ErasedResource> {
        Some(ErasedResource::new(*erased_resource.get::<Self>()?))
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// The request a host applies when the game wrote none.
    #[test]
    fn the_default_request_confines_a_visible_cursor() {
        let request = CursorRequest::default();
        assert_eq!(request.mode, CursorMode::Confined);
        assert!(request.visible, "the default cursor stays visible");
    }

    /// A game's request is game state: it is copied at Play and restored at
    /// Stop, so the copy hook must hand back an equal value.
    #[test]
    fn the_request_is_copied_for_a_play_session() {
        use crate::resource::PlayState;

        assert_eq!(CursorRequest::play_state(), PlayState::Restore);
        let request = CursorRequest {
            mode: CursorMode::Locked,
            visible: false,
        };
        let erased = ErasedResource::new(request);
        let copied = CursorRequest::clone_erased(&erased).expect("a plain-data request is copied");
        assert_eq!(copied.get::<CursorRequest>(), Some(&request));
    }

    /// Every engine world carries the resource before any project runs, so a
    /// game writes it without checking whether it exists.
    #[test]
    fn a_new_engine_holds_the_default_request() {
        let engine = crate::engine::Engine::new();
        assert_eq!(
            engine.world().get_resource::<CursorRequest>(),
            Some(&CursorRequest::default())
        );
    }
}
