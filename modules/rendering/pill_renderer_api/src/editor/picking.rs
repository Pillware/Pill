//! Picking: which entity is under a pixel.
//!
//! # Responsibilities
//!
//! - Ask what is under a pixel of a surface ([`PickRequests`]) and receive the
//!   answer frames later ([`PickResults`]), as plain data.
//!
//! # Design
//!
//! A renderer answers a pick in two steps. It draws the scene's instances into
//! a target that stores one instance id per texel, then reads one texel back.
//! The read never blocks a frame. The renderer checks for the result as frames
//! go by and hands it over once the GPU has finished, a frame or more after the
//! request was made. Each request carries an id, so an answer can be matched to
//! its request however late it arrives.
//!
//! Everything that decides *what* can be picked lives outside this contract, in
//! the editor side of the rendering extension. That code builds the instance
//! list and the cropped camera the renderer draws. This contract carries the
//! question and the answer only, so a renderer knows nothing about gizmos or
//! editor handles.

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
    /// The answer crops the camera's projection to this pixel, so it needs the
    /// surface's size to set the aspect ratio and to turn the pixel into a
    /// clip-space point.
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
    /// The pick found nothing: nothing is drawn there, the pixel is outside the
    /// surface, there is no camera to look through, or the renderer could not
    /// answer.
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
/// It is a world resource. A frontend or an editor tool adds requests. The
/// renderer draws them with the next frame it renders, and each answer arrives
/// in [`PickResults`] one or more frames later.
#[derive(Debug, Clone, Default)]
pub struct PickRequests {
    /// Requests queued for the renderer.
    pub pending: Vec<PickRequest>,
    /// The id the last request got. Each new request adds one before using it.
    last_request_id: u64,
}

impl PickRequests {
    /// Asks what is under pixel (`x`, `y`) of a `width` by `height` surface,
    /// and returns the id the answer will carry.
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
    /// Infrastructure, not game state: Play leaves this value alone and
    /// Stop does not restore it.
    fn play_state() -> pill_engine::resource::PlayState {
        pill_engine::resource::PlayState::Keep
    }

    /// Keeps one identity across artifacts, so a reloaded image still finds
    /// the queued picks.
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

    /// Keeps one identity across artifacts, so a reloaded image still finds
    /// the delivered answers.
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
        let first_request_id = requests.request(SurfaceId::PRIMARY, 800, 600, 1, 2);
        let second_request_id = requests.request(SurfaceId(1), 800, 600, 3, 4);
        assert_ne!(first_request_id, second_request_id);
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
