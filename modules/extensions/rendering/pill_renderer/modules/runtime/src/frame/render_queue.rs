//! The draw queue of one frame: what each draw binds and which instances it
//! covers.
//!
//! # Responsibilities
//!
//! - Carry one draw's shader, material and mesh handles and its run of the
//!   bound instance buffer ([`QueuedDraw`]).
//! - Cut a queue down to what one view sees ([`visible_queue`]).
//! - Pack a draw's rendering order and the slot identity of its handles into
//!   one `u64` to sort by ([`compose_render_queue_key`]). That is
//!   `pill_rendering_core`'s key, with this renderer's handles turned into the
//!   slot index and version it stores.
//!
//! # Design
//!
//! A frame's queue comes from the scene's bins, which are already in draw
//! order. Only an editor snapshot, which brings a list of instances of its own,
//! sorts them by the key.
//!
//! The key exists only for that comparison. It stores each index and version
//! in one byte, so a value above 255 keeps only its low byte, and nothing
//! reads a key back as a handle.

// Standard library
use std::ops::Range;

// External crates
use pill_rendering_core::scene::visibility::{find_visible_runs, ViewFrustum};
use pill_rendering_core::scene::SceneData;

// Current crate
use crate::resources::{
    RendererMaterialHandle, RendererMeshHandle, RendererResourceStorage, RendererShaderHandle,
};

// =============================================================================
// Render Queue Item
// =============================================================================

/// One draw waiting in the queue: the handles it binds and the run of the bound
/// instance buffer it draws, which for a frame is a run of scene slots.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueuedDraw {
    /// The shader this draw binds.
    pub shader: RendererShaderHandle,
    /// The material this draw binds.
    pub material: RendererMaterialHandle,
    /// The mesh this draw binds.
    pub mesh: RendererMeshHandle,
    pub instances: Range<u32>,
    pub cull_disabled: bool,
}

// =============================================================================
// Free Functions
// =============================================================================

/// Cuts each item of the scene's queue down to the runs of slots the view sees.
/// A shader with its own vertex stage keeps all of them: it may move vertices.
pub(crate) fn visible_queue(
    render_queue: &[QueuedDraw],
    scene: &SceneData,
    frustum: &ViewFrustum,
    storage: &RendererResourceStorage,
) -> Vec<QueuedDraw> {
    let _zone = pill_core::profile_scope!("renderer: cull");
    let mut visible = Vec::with_capacity(render_queue.len());
    let mut runs = Vec::new();
    for item in render_queue {
        let shader = storage.shaders.get(item.shader);
        if shader.is_some_and(|shader| shader.has_custom_vertex_stage) {
            visible.push(item.clone());
            continue;
        }
        find_visible_runs(scene.bounds(), frustum, item.instances.clone(), &mut runs);
        visible.extend(runs.drain(..).map(|instances| QueuedDraw {
            instances,
            ..item.clone()
        }));
    }
    visible
}

/// Packs the rendering order of a draw and the resources it binds into one
/// `u64` that sorts in the order the queue needs.
///
/// The layout and the rules come from
/// [`compose_draw_key`](pill_rendering_core::draw_order::compose_draw_key).
/// This function is that same key, with each handle replaced by the slot index
/// and version the layout stores.
pub fn compose_render_queue_key(
    rendering_order: u8,
    shader: RendererShaderHandle,
    material: RendererMaterialHandle,
    mesh: RendererMeshHandle,
) -> u64 {
    pill_rendering_core::draw_order::compose_draw_key(
        rendering_order,
        to_slot_identity(shader.data()),
        to_slot_identity(material.data()),
        to_slot_identity(mesh.data()),
    )
}

/// Turns the key a handle carries into the slot identity the key names. That
/// identity is the slot's index and the version it was issued with.
fn to_slot_identity(
    slot_key: pill_core::slot_map::KeyData,
) -> pill_rendering_core::draw_order::SlotIdentity {
    pill_rendering_core::draw_order::SlotIdentity::new(slot_key.index, slot_key.version.get())
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::num::NonZeroU32;

    #[test]
    fn a_larger_order_sorts_earlier_in_the_composed_key() {
        let shader = RendererShaderHandle::new(3, NonZeroU32::new(4).unwrap());
        let material = RendererMaterialHandle::new(5, NonZeroU32::new(6).unwrap());
        let mesh = RendererMeshHandle::new(7, NonZeroU32::new(8).unwrap());

        let key_for_order_200 = compose_render_queue_key(200, shader, material, mesh);
        let key_for_order_10 = compose_render_queue_key(10, shader, material, mesh);

        assert!(
            key_for_order_200 < key_for_order_10,
            "the queue sorts ascending on this key, so the larger order is drawn first"
        );
    }
}
