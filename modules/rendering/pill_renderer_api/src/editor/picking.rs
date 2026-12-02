//! Picking: which entity is under a pixel.
//!
//! # Responsibilities
//!
//! - Ask what is under a pixel of a surface ([`PickRequests`]) and receive the
//!   answer frames later ([`PickResults`]), as plain data.
//!
//! # Design
//!
//! A renderer answers a pick by drawing the scene's instances into an
//! instance-id target and reading one texel back, and waiting for that answer
//! never blocks a frame. A request made now is answered once the GPU has
//! finished with it, a frame or more later. Each request carries an id, so its
//! answer can be matched however late it arrives.
//!
//! Everything that decides *what* is pickable lives in the editor crate, which
//! builds the instance list and the cropped camera the renderer draws. This
//! contract carries the question and the answer only, so a renderer knows
//! nothing about gizmos or editor handles.

// External crates
use pill_engine::{Entity, Resource};

// Current crate
use crate::SurfaceId;

// =============================================================================
// PickRequest
// =============================================================================

/// One request to find what is under a pixel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PickRequest {
    /// The id its answer carries.
    pub id: u64,
    /// The surface the pixel belongs to.
    pub surface: SurfaceId,
    /// The surface's width in physical pixels.
    ///
    /// The answer crops the camera's projection to the pixel's neighbourhood,
    /// which needs the surface's size to turn the pixel into a clip-space
    /// point.
    pub width: u32,
    /// The surface's height in physical pixels.
    pub height: u32,
    /// Physical pixels from the surface's left edge.
    pub x: u32,
    /// Physical pixels from the surface's top edge.
    pub y: u32,
}

// =============================================================================
// PickHit
// =============================================================================

/// What a pick found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickHit {
    /// Nothing is drawn there, the pixel is outside the surface, there is no
    /// camera to look through, or the answer could not be read back.
    Nothing,
    /// The entity whose mesh is nearest at that pixel.
    Entity(Entity),
}

// =============================================================================
// PickResult
// =============================================================================

/// The answer to one [`PickRequest`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PickResult {
    /// The request it answers.
    pub request: PickRequest,
    /// What is drawn there.
    pub hit: PickHit,
}

// =============================================================================
// PickRequests
// =============================================================================

/// The picks asked for and not yet answered.
///
/// It is a world resource. A frontend or an editor tool adds requests, the next
/// frame carries them, and the answers arrive in [`PickResults`].
#[derive(Debug, Clone, Default)]
pub struct PickRequests {
    /// Requests waiting for the next frame.
    pub pending: Vec<PickRequest>,
    /// The id the next request gets.
    next_id: u64,
}

impl PickRequests {
    /// Asks what is under pixel (`x`, `y`) of a `width` by `height` surface,
    /// and returns the id the answer will carry.
    pub fn request(&mut self, surface: SurfaceId, width: u32, height: u32, x: u32, y: u32) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        self.pending.push(PickRequest {
            id,
            surface,
            width,
            height,
            x,
            y,
        });
        id
    }
}

impl Resource for PickRequests {
    /// Infrastructure, not game state: Play leaves this value alone and
    /// Stop does not restore it.
    fn play_state() -> pill_engine::resource::PlayState {
        pill_engine::resource::PlayState::Keep
    }

    fn shared_name() -> Option<&'static str> {
        Some("pill_renderer_api::PickRequests")
    }
}

// =============================================================================
// PickResults
// =============================================================================

/// The answers delivered and nobody took yet.
#[derive(Debug, Clone, Default)]
pub struct PickResults {
    /// Answers in the order they were delivered.
    pub results: Vec<PickResult>,
}

impl PickResults {
    /// Takes every answer delivered so far.
    pub fn take(&mut self) -> Vec<PickResult> {
        std::mem::take(&mut self.results)
    }
}

impl Resource for PickResults {
    /// Infrastructure, not game state: Play leaves this value alone and
    /// Stop does not restore it.
    fn play_state() -> pill_engine::resource::PlayState {
        pill_engine::resource::PlayState::Keep
    }

    fn shared_name() -> Option<&'static str> {
        Some("pill_renderer_api::PickResults")
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// Request ids count up, so an answer can be matched to its request.
    #[test]
    fn request_ids_are_unique() {
        let mut requests = PickRequests::default();
        let first = requests.request(SurfaceId::PRIMARY, 800, 600, 1, 2);
        let second = requests.request(SurfaceId(1), 800, 600, 3, 4);
        assert_ne!(first, second);
        assert_eq!(requests.pending.len(), 2);
    }

    /// A request carries the surface's size, which is what a pick crops the
    /// projection with.
    #[test]
    fn a_request_carries_the_surface_size() {
        let mut requests = PickRequests::default();
        requests.request(SurfaceId::PRIMARY, 736, 533, 10, 20);
        let request = requests.pending[0];
        assert_eq!((request.width, request.height), (736, 533));
        assert_eq!((request.x, request.y), (10, 20));
    }
}
