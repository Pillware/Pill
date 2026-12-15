//! Snapshots: one small off-screen render that a renderer draws for an editor,
//! and the value it reads back.
//!
//! # Responsibilities
//!
//! - Name what to draw ([`SnapshotContent`]), where the camera stands
//!   ([`SnapshotCamera`]), how large the target is and what colour shows behind
//!   the drawing ([`SnapshotRequest`]).
//! - Say which value comes back: colours ([`SnapshotAnswer::Colour`]) or the
//!   instance id under the pixel ([`SnapshotAnswer::InstanceIds`]).
//! - Carry the requests to a renderer ([`SnapshotRequests`]) and the answers
//!   back ([`SnapshotResults`]).
//!
//! # Design
//!
//! A renderer only draws: it puts these instances through this camera into a
//! small target, and reads the result back. The editor decides everything
//! around that: which instances a preview shows, which camera frames them, and
//! which instances a pick may hit. The editor also decides what an id means, so
//! no editor colour or asset kind is in this contract.
//!
//! The camera arrives as matrices rather than as a component. A pick needs a
//! projection cropped to the area around one pixel, and no camera component
//! can express that. An instance-id answer is `0` for nothing, or
//! `1 + index` into the request's own instance list. The editor uses that to
//! map the answer to an entity, without the renderer knowing entities exist.

// External crates
use pill_engine::Resource;

// Current crate
use crate::frame::RenderInstance;

// Current module
use super::PreviewImage;

// =============================================================================
// SnapshotCamera
// =============================================================================

/// The camera that a scene snapshot draws through.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SnapshotCamera {
    /// Where the camera stands in world space. Lighting shaders read it to
    /// find the view direction.
    pub position: [f32; 3],
    /// The combined view and projection matrix, applied to world positions.
    ///
    /// A pick crops it to the region around one pixel, so the pixel covers the
    /// whole target.
    pub view_projection: [[f32; 4]; 4],
}

// =============================================================================
// SnapshotContent
// =============================================================================

/// What one snapshot draws.
#[derive(Clone, Debug)]
pub enum SnapshotContent {
    /// Instances drawn through the renderer's own rendering chain of passes, the way it
    /// draws a frame.
    Scene {
        /// The instances to draw. An instance-id answer is one more than a
        /// position in this list, so the order matters.
        instances: Vec<RenderInstance>,
        /// The camera to draw them through.
        camera: SnapshotCamera,
    },
    /// One texture file, drawn as a quad that keeps its aspect.
    ///
    /// The request names the file instead of an asset. A project imports its
    /// textures under names of its own and may not have loaded one at all, so
    /// an asset guid cannot lead to the pixels. The renderer decodes the file
    /// and caches it.
    TextureFile {
        /// The file to decode, as the frontend resolves it (absolute).
        path: String,
    },
}

// =============================================================================
// SnapshotOutput
// =============================================================================

/// Which value a snapshot answers with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapshotOutput {
    /// The rendered colours, as an RGBA8 image.
    Colour,
    /// The instance id at the target's first pixel: `0` for nothing, or
    /// `1 + index` into the scene's instance list.
    ///
    /// Only a [`SnapshotContent::Scene`] can answer this.
    InstanceIds,
}

// =============================================================================
// SnapshotRequest
// =============================================================================

/// One snapshot asked for.
#[derive(Clone, Debug)]
pub struct SnapshotRequest {
    /// The id that ties the answer to this request.
    pub id: u64,
    /// The edge length of the square target, in texels.
    pub size: u32,
    /// The colour behind the drawing, as RGBA. A scene is cleared to it, and a
    /// texture file sits on it.
    pub background: [f32; 4],
    /// What to draw.
    pub content: SnapshotContent,
    /// Which value comes back.
    pub output: SnapshotOutput,
}

// =============================================================================
// SnapshotAnswer
// =============================================================================

/// What one snapshot answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SnapshotAnswer {
    /// The rendered pixels. A refused request carries
    /// [`PreviewImage::refused`]'s empty image.
    Colour(PreviewImage),
    /// The instance id under the target's first pixel.
    InstanceIds(u32),
}

// =============================================================================
// SnapshotResult
// =============================================================================

/// The answer to one [`SnapshotRequest`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotResult {
    /// The id of the request this answers.
    pub id: u64,
    /// What it answered.
    pub answer: SnapshotAnswer,
}

// =============================================================================
// SnapshotRequests
// =============================================================================

/// The snapshots waiting for a renderer.
///
/// It is a world resource. An editor writes requests into it before the frame,
/// and the renderer empties it when it draws the frame.
#[derive(Default)]
pub struct SnapshotRequests {
    /// Every request asked for since the last frame.
    pub pending: Vec<SnapshotRequest>,
}

impl Resource for SnapshotRequests {
    /// Infrastructure, not game state: Play leaves this value alone and
    /// Stop does not restore it.
    fn play_state() -> pill_engine::resource::PlayState {
        pill_engine::resource::PlayState::Keep
    }

    /// Gives every artifact one identity for this resource, so a reload finds
    /// the same pending requests under the literal below.
    fn shared_name() -> Option<&'static str> {
        Some("pill_renderer_api::SnapshotRequests")
    }
}

// =============================================================================
// SnapshotResults
// =============================================================================

/// The answers renderers delivered and nobody took yet.
#[derive(Default)]
pub struct SnapshotResults {
    /// Every answer handed over since the last [`Self::take`].
    pub results: Vec<SnapshotResult>,
}

impl SnapshotResults {
    /// Takes every answer waiting and leaves the list empty.
    pub fn take(&mut self) -> Vec<SnapshotResult> {
        std::mem::take(&mut self.results)
    }
}

impl Resource for SnapshotResults {
    /// Infrastructure, not game state: Play leaves this value alone and
    /// Stop does not restore it.
    fn play_state() -> pill_engine::resource::PlayState {
        pill_engine::resource::PlayState::Keep
    }

    /// Gives every artifact one identity for this resource, so a reload finds
    /// the same undelivered answers under the literal below.
    fn shared_name() -> Option<&'static str> {
        Some("pill_renderer_api::SnapshotResults")
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Inserts [`SnapshotRequests`] and [`SnapshotResults`] unless the world
/// already has them, so a reload keeps the requests and answers in flight.
pub fn ensure_snapshot_resources(world: &mut pill_engine::World) {
    if !world.has_resource::<SnapshotRequests>() {
        world.insert_resource(SnapshotRequests::default());
    }
    if !world.has_resource::<SnapshotResults>() {
        world.insert_resource(SnapshotResults::default());
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// A refused colour answer names its request and carries no pixels, so its
    /// caller can drop the request instead of waiting.
    #[test]
    fn a_refused_colour_answer_carries_no_pixels() {
        let answer = SnapshotAnswer::Colour(PreviewImage::refused(4));
        let SnapshotAnswer::Colour(image) = answer else {
            unreachable!("it is a colour answer");
        };
        assert_eq!(image.id, 4);
        assert!(image.is_empty());
    }

    /// An id answer of zero means nothing and one means the first instance, so
    /// the two never compare equal.
    #[test]
    fn ids_start_at_one_for_the_first_instance() {
        assert_ne!(
            SnapshotAnswer::InstanceIds(0),
            SnapshotAnswer::InstanceIds(1)
        );
    }

    /// Taking the results leaves the list empty, so a caller sees each answer
    /// once.
    #[test]
    fn taking_the_results_empties_the_list() {
        let mut snapshot_results = SnapshotResults {
            results: vec![SnapshotResult {
                id: 1,
                answer: SnapshotAnswer::InstanceIds(0),
            }],
        };
        assert_eq!(snapshot_results.take().len(), 1);
        assert!(snapshot_results.take().is_empty());
    }
}
