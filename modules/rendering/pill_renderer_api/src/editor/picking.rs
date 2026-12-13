//! Picking: which entity is under a pixel.
//!
//! # Responsibilities
//!
//! - Ask what is under a pixel of a surface ([`PickRequests`]) and read the
//!   answer later ([`PickResults`]), as plain data.
//!
//! # Design
//!
//! A renderer answers a pick in two steps. It draws the scene's instances into
//! a target that holds one instance id per texel, then reads that texel back.
//!
//! The read never blocks a frame. The renderer asks for the readback and
//! collects it once the GPU has finished, so an answer usually takes a frame or
//! more. Each request carries an id that its answer repeats, so a late answer
//! still finds the request it belongs to.
//!
//! Everything that decides *what* can be picked lives outside this contract, in
//! the editor side of the rendering extension. That code builds the instance
//! list and the cropped camera the renderer draws. This contract carries only
//! the question and the answer, so a renderer knows nothing about gizmos or the
//! handles the editor draws.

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
    /// The id that ties an answer to this request.
    pub id: u64,
    /// The id of the surface the pixel belongs to.
    pub surface: SurfaceId,
    /// The surface's width in physical pixels.
    ///
    /// A pick crops the camera's projection to the pixel, so it needs the
    /// surface's size. The width and height set the aspect ratio, and the pixel
    /// becomes a point in clip space over them.
    pub width: u32,
    /// The surface's height in physical pixels.
    pub height: u32,
    /// The column of the pixel, in physical pixels from the surface's left edge.
    pub x: u32,
    /// The row of the pixel, in physical pixels from the surface's top edge.
    pub y: u32,
}

// =============================================================================
// PickHit
// =============================================================================

/// What a pick found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickHit {
    /// The pick found nothing. Nothing is drawn at the pixel, the pixel is
    /// outside the surface, no camera looks through that surface, or the
    /// renderer could not answer the request.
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
    /// What the pick found there.
    pub hit: PickHit,
}

// =============================================================================
// PickRequests
// =============================================================================

/// The picks asked for and not yet answered.
///
/// This is a world resource. A frontend or an editor tool adds requests, and
/// the renderer draws them with the next frame it renders. An answer reaches
/// [`PickResults`] once a renderer has it, which is a frame or more later for a
/// pick that was drawn.
#[derive(Debug, Clone, Default)]
pub struct PickRequests {
    /// Requests queued for the renderer.
    pub pending: Vec<PickRequest>,
    /// The id the last request got. Each new request adds one before using it.
    last_request_id: u64,
}

impl PickRequests {
    /// Asks what is under pixel (`x`, `y`) of a surface `width` by `height`
    /// pixels large, and returns the id that its answer will carry.
    pub fn request(&mut self, surface: SurfaceId, width: u32, height: u32, x: u32, y: u32) -> u64 {
        self.last_request_id += 1;
        let id = self.last_request_id;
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
    /// Not game state, only infrastructure. Play mode leaves this value alone
    /// and Stop does not restore it.
    fn play_state() -> pill_engine::resource::PlayState {
        pill_engine::resource::PlayState::Keep
    }

    /// Gives every artifact one identity for this resource, so a reloaded
    /// image still finds the queued picks.
    fn shared_name() -> Option<&'static str> {
        Some("pill_renderer_api::PickRequests")
    }
}

// =============================================================================
// PickResults
// =============================================================================

/// The answers delivered and not taken yet.
#[derive(Debug, Clone, Default)]
pub struct PickResults {
    /// Answers in the order they were delivered.
    pub results: Vec<PickResult>,
}

impl PickResults {
    /// Takes every answer delivered so far and leaves the list empty, so a
    /// caller sees each answer once.
    pub fn take(&mut self) -> Vec<PickResult> {
        std::mem::take(&mut self.results)
    }
}

impl Resource for PickResults {
    /// Not game state, only infrastructure. Play mode leaves this value alone
    /// and Stop does not restore it.
    fn play_state() -> pill_engine::resource::PlayState {
        pill_engine::resource::PlayState::Keep
    }

    /// Gives every artifact one identity for this resource, so a reloaded
    /// image still finds the delivered answers.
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

    /// Each request gets an id of its own, so an answer names exactly one
    /// request.
    #[test]
    fn request_ids_are_unique() {
        let mut requests = PickRequests::default();
        let first_request_id = requests.request(SurfaceId::PRIMARY, 800, 600, 1, 2);
        let second_request_id = requests.request(SurfaceId(1), 800, 600, 3, 4);
        assert_ne!(first_request_id, second_request_id);
        assert_eq!(requests.pending.len(), 2);
    }

    /// A request carries the surface's size and the pixel, which is what a pick
    /// crops the projection with.
    #[test]
    fn a_request_carries_the_surface_size() {
        let mut requests = PickRequests::default();
        requests.request(SurfaceId::PRIMARY, 736, 533, 10, 20);
        let request = requests.pending[0];
        assert_eq!((request.width, request.height), (736, 533));
        assert_eq!((request.x, request.y), (10, 20));
    }
}
