//! Which slots one view can see, listed bin by bin.
//!
//! # Responsibilities
//!
//! - Turn a view-projection matrix into frustum planes ([`ViewFrustum`]).
//! - List the slots whose world box meets them ([`collect_visible`]).
//!
//! # Design
//!
//! The test reads only the slots' world boxes. It never gives out or takes
//! away slots: an off-screen drawable keeps its slot and its matrix updates.

// External crates
use glam::{Mat4, Vec3, Vec4};

// Current crate
use super::{Aabb, BinId, Part, SceneData};

// =============================================================================
// Types
// =============================================================================

/// The six planes of a view's frustum, each pointing inward.
#[derive(Clone, Copy, Debug)]
pub struct ViewFrustum {
    planes: [Vec4; 6],
}

impl ViewFrustum {
    /// The frustum of a view-projection matrix whose depth runs from 0 to 1,
    /// the range wgpu uses.
    pub fn from_view_projection(view_projection: &Mat4) -> Self {
        let row = |index: usize| view_projection.row(index);
        let (x, y, z, w) = (row(0), row(1), row(2), row(3));
        Self {
            planes: [w + x, w - x, w + y, w - y, z, w - z],
        }
    }

    /// Whether any part of the box can be inside the frustum. An empty box's
    /// center is NaN, which fails every plane.
    pub fn intersects(&self, bounds: &Aabb) -> bool {
        let min = Vec3::from(bounds.min);
        let max = Vec3::from(bounds.max);
        let (center, extent) = ((min + max) * 0.5, (max - min) * 0.5);
        self.planes.iter().all(|plane| {
            let normal = plane.truncate();
            normal.dot(center) + normal.abs().dot(extent) + plane.w >= 0.0
        })
    }
}

/// One bin's run of visible slots inside a [`VisibleList`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BinSection {
    /// The bin the slots belong to.
    pub bin: BinId,
    /// Where the bin's slots start in [`VisibleList::slots`].
    pub start: u32,
    /// How many slots follow.
    pub count: u32,
}

/// The slots one view draws, grouped by bin in draw order.
#[derive(Clone, Debug, Default)]
pub struct VisibleList {
    /// Slot numbers, each bin's together.
    pub slots: Vec<u32>,
    /// One section per bin with a visible slot.
    pub sections: Vec<BinSection>,
}

// =============================================================================
// Free Functions
// =============================================================================

/// Refills `list` with every slot whose box meets the frustum. A bin's static
/// and dynamic slots share one section.
pub fn collect_visible(scene: &SceneData, frustum: &ViewFrustum, list: &mut VisibleList) {
    let _zone = pill_core::profile_scope!("scene: visibility");
    list.slots.clear();
    list.sections.clear();
    let bounds = scene.bounds();
    for (bin_id, bin) in scene.bins() {
        let start = list.slots.len() as u32;
        for part in [Part::Static, Part::Dynamic] {
            list.slots.extend(
                scene
                    .range_slots(bin, part)
                    .filter(|slot| frustum.intersects(&bounds[*slot as usize])),
            );
        }
        let count = list.slots.len() as u32 - start;
        if count > 0 {
            list.sections.push(BinSection {
                bin: bin_id,
                start,
                count,
            });
        }
    }
}
