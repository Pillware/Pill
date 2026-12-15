//! The draw queue of one frame, and the key that puts its draws in order.
//!
//! # Responsibilities
//!
//! - Carry one queued draw per drawable frame instance: the shader, material
//!   and mesh handles it binds, the index of the frame instance it draws, and
//!   the key the queue sorts on ([`QueuedDraw`]).
//! - Pack a draw's rendering order and the slot identity of its handles into
//!   the one `u64` the queue sorts by ([`compose_render_queue_key`]). That is
//!   `pill_rendering_core`'s key, with this renderer's handles turned into the
//!   slot index and version it stores.
//!
//! # Design
//!
//! Sorting by the key puts draws that use the same rendering order, shader,
//! material and mesh next to each other. The mesh drawer records each run of
//! equal keys as one instanced draw.
//!
//! The key exists only for that comparison. It stores each index and version
//! in one byte, so a value above 255 keeps only its low byte, and nothing
//! reads a key back as a handle. A draw carries its real handles beside the
//! key, which is why an asset whose slot version has passed 255 still draws
//! with its own objects.

// Standard library
use std::cmp::Ordering;

// Current crate
use crate::resources::{RendererMaterialHandle, RendererMeshHandle, RendererShaderHandle};

// =============================================================================
// Render Queue Item
// =============================================================================

/// One draw waiting in the queue, with the handles it binds, the index of the
/// instance it draws, and the key it is sorted by.
///
/// The renderer adds one entry for each drawable instance of the frame, so a
/// sorted queue describes everything the frame draws. When two entries carry
/// the same key, the smaller instance index sorts first, so a run of equal keys
/// keeps the frame's own order. The handles take no part in the comparison.
#[derive(Clone, Copy, Debug)]
pub struct QueuedDraw {
    /// The key this entry is sorted by. It packs the draw's rendering order and
    /// the slot identity of its three handles, as
    /// [`compose_render_queue_key`] lays them out. The queue only compares it
    /// and never turns it back into handles.
    pub sort_key: u64,
    /// Position of the drawn instance in the frame's instance vector.
    /// `build_queued_instances` reads that instance's transform to build the
    /// model matrix.
    pub frame_instance_index: u32,
    /// The shader this draw binds.
    pub shader: RendererShaderHandle,
    /// The material this draw binds.
    pub material: RendererMaterialHandle,
    /// The mesh this draw binds.
    pub mesh: RendererMeshHandle,
    /// Whether the rendering chain draws this instance through a pass that culls no
    /// faces, so the traced primary rays must not cull it either.
    pub cull_disabled: bool,
}

impl PartialEq for QueuedDraw {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for QueuedDraw {}

impl PartialOrd for QueuedDraw {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for QueuedDraw {
    /// Compares two entries: the sort key first, then the instance index.
    fn cmp(&self, other: &Self) -> Ordering {
        self.sort_key
            .cmp(&other.sort_key)
            .then_with(|| self.frame_instance_index.cmp(&other.frame_instance_index))
    }
}

// =============================================================================
// Free Functions
// =============================================================================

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

    /// A material whose slot version reached 256 still draws with its own handle.
    ///
    /// A long editing session re-inserts a material on every content change.
    /// The slot map gives the freed slot back with its version increased by
    /// one each time, so a version above 255 is reachable in practice. The key
    /// stores only the low byte of a version, but the queue carries the
    /// handles themselves, so the draw keeps its own objects.
    #[test]
    fn a_material_at_slot_version_256_keeps_its_handle() {
        let shader = RendererShaderHandle::new(3, NonZeroU32::new(4).unwrap());
        let material = RendererMaterialHandle::new(5, NonZeroU32::new(256).unwrap());
        let mesh = RendererMeshHandle::new(7, NonZeroU32::new(8).unwrap());

        let queued_draw = QueuedDraw {
            sort_key: compose_render_queue_key(0, shader, material, mesh),
            frame_instance_index: 0,
            shader,
            material,
            mesh,
            cull_disabled: false,
        };

        assert_eq!(queued_draw.material.data().version.get(), 256);
        assert_eq!(queued_draw.shader, shader);
        assert_eq!(queued_draw.mesh, mesh);
    }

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

    #[test]
    fn the_key_decides_the_order_and_the_instance_breaks_a_tie() {
        let shader = RendererShaderHandle::new(3, NonZeroU32::new(4).unwrap());
        let material = RendererMaterialHandle::new(5, NonZeroU32::new(6).unwrap());
        let mesh = RendererMeshHandle::new(7, NonZeroU32::new(8).unwrap());
        let sort_key = compose_render_queue_key(0, shader, material, mesh);
        let queued_draw_at = |frame_instance_index| QueuedDraw {
            sort_key,
            frame_instance_index,
            shader,
            material,
            mesh,
            cull_disabled: false,
        };

        assert!(
            queued_draw_at(0) < queued_draw_at(1),
            "the same state keeps frame order"
        );
        assert_eq!(queued_draw_at(4), queued_draw_at(4));
    }
}
