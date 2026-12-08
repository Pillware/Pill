//! Selection outlines: the entities an editor draws an outline around.
//!
//! # Responsibilities
//!
//! - Name the entities to outline and the colour to outline them in
//!   ([`SelectionOutlines`], a world resource).
//!
//! # Design
//!
//! An editor asks for an outline the same way it supplies its other inputs:
//! through the world. A frontend writes the selection into the resource, and
//! the frame carries it to the renderer. An entity that draws nothing is not
//! outlined, so a stale entity in the list costs nothing.

// External crates
use pill_engine::{Entity, Resource};

// =============================================================================
// SelectionOutlines
// =============================================================================

/// The entities a renderer outlines, in one colour.
#[derive(Debug, Clone)]
pub struct SelectionOutlines {
    /// The entities to outline. An entity that draws nothing shows no outline.
    pub entities: Vec<Entity>,
    /// The outline colour, linear RGBA.
    pub color: [f32; 4],
}

impl Default for SelectionOutlines {
    fn default() -> Self {
        Self {
            entities: Vec::new(),
            color: [1.0, 0.55, 0.1, 1.0],
        }
    }
}

impl Resource for SelectionOutlines {
    /// Infrastructure, not game state: Play leaves this value alone and
    /// Stop does not restore it.
    fn play_state() -> pill_engine::resource::PlayState {
        pill_engine::resource::PlayState::Keep
    }

    /// Names this resource across DLLs, so the editor and a renderer built
    /// separately find one selection. Changing the string would register a
    /// second resource.
    fn shared_name() -> Option<&'static str> {
        Some("pill_renderer_api::SelectionOutlines")
    }
}
