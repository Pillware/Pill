//! Asset previews: what an editor asks a renderer to draw
//! off-screen, and the pixels it gets back.
//!
//! # Responsibilities
//!
//! - Name the asset one preview draws ([`PreviewAsset`]) and the request that
//!   carries it ([`PreviewRequest`], [`PreviewRequests`]).
//! - Carry the pixels back ([`PreviewImage`], [`PreviewResults`]).
//! - Count renderer generations, so an editor can drop the pictures an
//!   earlier renderer drew ([`PreviewGeneration`]).
//!
//! # Design
//!
//! A preview is asked for through the world, the same way a pick is. The
//! editor writes a request into [`PreviewRequests`], and a system on the
//! editor's side turns it into the snapshot a renderer draws
//! ([`super::snapshot::SnapshotRequest`]). The renderer draws one colour
//! snapshot per frame into a small target of its own and reads the pixels back
//! over the next frames. The editor then moves them into [`PreviewResults`].
//! Nothing is written to disk, and the renderer does all the drawing.

// External crates
use pill_engine::{Resource, World};

// =============================================================================
// PreviewAsset
// =============================================================================

/// The asset one preview draws.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreviewAsset {
    /// A 2D texture file, drawn as a quad that keeps its aspect.
    ///
    /// The preview names a file instead of an asset, so a texture that a
    /// project imported under a name of its own, or never loaded at all,
    /// still shows. The renderer decodes the file, and decodes it again when
    /// the file changes, so a texture that was imported again shows its new
    /// pixels.
    Texture {
        /// The file to decode, as an absolute path.
        path: String,
    },
    /// A material, drawn on a preview sphere.
    Material {
        /// The asset's guid, written as 32 hex digits.
        guid: String,
    },
    /// A mesh, drawn from the asset store with the neutral preview material.
    ///
    /// The store names a mesh by its file path below its asset root, and the
    /// preview uses that same name. The caller loads that file when the store
    /// does not hold the mesh yet, so the name has to be the one the importer
    /// gave it.
    Mesh {
        /// The mesh's file path below its asset root, which is also the name
        /// the asset store holds the mesh under.
        path: String,
    },
}

// =============================================================================
// PreviewRequest
// =============================================================================

/// One preview asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewRequest {
    /// The id that ties the answer to this request.
    pub id: u64,
    /// The asset to draw.
    pub asset: PreviewAsset,
}

// =============================================================================
// PreviewRequests
// =============================================================================

/// The queue of preview requests.
#[derive(Default)]
pub struct PreviewRequests {
    /// Requests waiting to be drawn. The editor's exchange system takes every
    /// one of them each frame.
    pub pending: Vec<PreviewRequest>,
    /// The next id [`Self::request`] hands out.
    next_request_id: u64,
}

impl PreviewRequests {
    /// Adds one request for `asset` to the queue and returns the id its answer
    /// will carry.
    pub fn request(&mut self, asset: PreviewAsset) -> u64 {
        let id = self.next_request_id;
        self.next_request_id = self.next_request_id.wrapping_add(1);
        self.pending.push(PreviewRequest { id, asset });
        id
    }
}

impl Resource for PreviewRequests {
    /// Infrastructure, not game state: Play leaves this value alone and
    /// Stop does not restore it.
    fn play_state() -> pill_engine::resource::PlayState {
        pill_engine::resource::PlayState::Keep
    }

    fn shared_name() -> Option<&'static str> {
        Some("pill_renderer_api::PreviewRequests")
    }
}

// =============================================================================
// PreviewGeneration
// =============================================================================

/// The number of times a renderer has installed its preview drawing.
///
/// A reloaded renderer draws with new code, so it can frame an asset
/// differently or shade it with a different rendering chain or shader. A picture drawn
/// before the swap may therefore not match what the new code draws. An editor
/// records the generation each picture was drawn by, and drops its pictures
/// when this number changes.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PreviewGeneration(pub u64);

impl Resource for PreviewGeneration {
    /// Infrastructure, not game state: Play leaves this value alone and
    /// Stop does not restore it.
    fn play_state() -> pill_engine::resource::PlayState {
        pill_engine::resource::PlayState::Keep
    }

    fn shared_name() -> Option<&'static str> {
        Some("pill_renderer_api::PreviewGeneration")
    }
}

// =============================================================================
// PreviewImage
// =============================================================================

/// One preview that came back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewImage {
    /// The id of the request this answers.
    pub id: u64,
    /// The image's width in texels.
    pub width: u32,
    /// The image's height in texels.
    pub height: u32,
    /// Tightly packed RGBA8 rows, top row first.
    pub rgba: Vec<u8>,
}

impl PreviewImage {
    /// The answer for a request the renderer could not draw: the id, and no
    /// pixels.
    ///
    /// Every request the renderer takes is answered, because an editor keeps
    /// only one preview in flight. A request that never came back would stop
    /// the grid of tiles for good. Three things answer this way: a file that
    /// cannot be decoded, a renderer that is still busy with another picture,
    /// and a readback that fails. The caller then forgets the request and asks
    /// for the next tile.
    pub fn refused(id: u64) -> Self {
        Self {
            id,
            width: 0,
            height: 0,
            rgba: Vec::new(),
        }
    }

    /// Whether this answer carries no pixels. Only a refused answer has none.
    pub fn is_empty(&self) -> bool {
        self.rgba.is_empty()
    }
}

// =============================================================================
// PreviewResults
// =============================================================================

/// The preview answers the renderer handed over.
#[derive(Default)]
pub struct PreviewResults {
    /// Every answer handed over since the last [`Self::take`].
    pub results: Vec<PreviewImage>,
}

impl PreviewResults {
    /// Takes every answer waiting and leaves the list empty.
    pub fn take(&mut self) -> Vec<PreviewImage> {
        std::mem::take(&mut self.results)
    }
}

impl Resource for PreviewResults {
    /// Infrastructure, not game state: Play leaves this value alone and
    /// Stop does not restore it.
    fn play_state() -> pill_engine::resource::PlayState {
        pill_engine::resource::PlayState::Keep
    }

    fn shared_name() -> Option<&'static str> {
        Some("pill_renderer_api::PreviewResults")
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Inserts [`PreviewRequests`], [`PreviewResults`] and [`PreviewGeneration`]
/// unless the world already has them, so a reload keeps the requests and
/// answers already waiting, and the generation an editor compares against.
pub fn ensure_preview_resources(world: &mut World) {
    if !world.has_resource::<PreviewRequests>() {
        world.insert_resource(PreviewRequests::default());
    }
    if !world.has_resource::<PreviewResults>() {
        world.insert_resource(PreviewResults::default());
    }
    if !world.has_resource::<PreviewGeneration>() {
        world.insert_resource(PreviewGeneration::default());
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// A refused answer names its request and carries no pixels, so the caller
    /// can drop the request instead of waiting for a preview that will never
    /// come.
    #[test]
    fn a_refused_preview_names_its_request_and_carries_no_pixels() {
        let refused = PreviewImage::refused(7);
        assert_eq!(refused.id, 7);
        assert!(refused.is_empty());
        assert!(!PreviewImage {
            id: 8,
            width: 1,
            height: 1,
            rgba: vec![0, 0, 0, 255],
        }
        .is_empty());
    }
}
