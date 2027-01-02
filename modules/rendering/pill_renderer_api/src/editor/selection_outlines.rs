//! Selection outlines: the entities a renderer outlines for an editor.
//!
//! # Responsibilities
//!
//! - Carry the selection an editor wants outlined: the entities to outline and
//!   the colour to outline them in ([`SelectionOutlines`], a world resource).
//!
//! # Design
//!
//! An editor asks for an outline the same way it supplies its other inputs:
//! through the world. A frontend writes the selection into the resource, and
//! the frame carries it to the renderer. An entity that draws nothing gets no
//! outline, so one that has since been deleted is harmless in the list.

// External crates
use pill_engine::{Entity, Resource};

// =============================================================================
// Constants
// =============================================================================

/// The scene's selection colour: red, green, blue and alpha in linear light,
/// each value in `0..=1`.
///
/// Every mark in the scene that means "selected" uses this one orange: the
/// outline, the selected badge icon, the marquee, the selected light figure,
/// the camera frustum and the element handles.
pub const SELECTION_COLOR: [f32; 4] = [1.0, 0.55, 0.1, 1.0];

// =============================================================================
// SelectionOutlines
// =============================================================================

/// The entities a renderer outlines, in one colour.
#[derive(Debug, Clone)]
pub struct SelectionOutlines {
    /// The entities to outline. An empty list outlines nothing.
    pub entities: Vec<Entity>,
    /// The outline colour: red, green, blue and alpha in linear light, each
    /// value in `0..=1`.
    pub color: [f32; 4],
}

impl Default for SelectionOutlines {
    fn default() -> Self {
        Self {
            entities: Vec::new(),
            color: SELECTION_COLOR,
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
