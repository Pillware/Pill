//! Bins: the groups of drawables one instanced draw call covers.
//!
//! # Responsibilities
//!
//! - Name what drawables share to draw together ([`BinKey`]).
//! - Keep every live bin, found by key and walked in key order.

// Standard library
use std::collections::HashMap;
use std::sync::Arc;

// External crates
use pill_engine::Handle;
use pill_renderer_api::AssetKey;
use pill_rendering::assets::{Material, Mesh, MeshSkin};
use pill_rendering::components::{AnimationComponent, MeshRendererComponent};

// Current crate
use super::{Aabb, SlotRange};

// =============================================================================
// BinKey
// =============================================================================

/// What drawables share to be drawn by one call. Bins sort by it: a higher rendering order first,
/// then the engine's own shader, whose solid surfaces spare the rest the light of what they hide.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BinKey {
    /// `u8::MAX` minus the material's rendering order.
    pub inverted_rendering_order: u8,
    /// Whether the material names a shader of its own.
    pub names_shader: bool,
    /// The material's shader.
    pub shader: AssetKey,
    /// The material.
    pub material: AssetKey,
    /// The mesh.
    pub mesh: AssetKey,
}

// =============================================================================
// Bin
// =============================================================================

/// Index of a bin in the scene's bin table, stable while the bin lives.
pub type BinId = u32;

/// One bin: its key, the handles behind it and its two slot ranges.
#[derive(Clone, Debug)]
pub struct Bin {
    /// The key every drawable in the bin shares.
    pub key: BinKey,
    /// The mesh every drawable in the bin draws.
    pub mesh: Handle<Mesh>,
    /// The material every drawable in the bin draws with.
    pub material: Handle<Material>,
    /// The bin's slots in the static part, then in the dynamic part.
    pub ranges: [SlotRange; 2],
    /// The mesh's box in its own space.
    pub local_bounds: Aabb,
    /// What an animation moves the mesh by.
    pub skin: Option<Arc<MeshSkin>>,
    /// The mesh content version `local_bounds` was computed from.
    pub mesh_version: Option<u64>,
    /// The material content version `key` was read from.
    pub material_version: Option<u64>,
}

impl Bin {
    /// Whether a drawable with this mesh renderer belongs in this bin.
    pub(super) fn draws(&self, renderer: &MeshRendererComponent) -> bool {
        !renderer.hidden && renderer.mesh == self.mesh && renderer.material == self.material
    }

    /// The mesh's box in its own space, in the pose an animation has it in.
    pub(super) fn bounds_in_pose(&self, animation: Option<&AnimationComponent>) -> Aabb {
        let posed = animation
            .zip(self.skin.as_ref())
            .and_then(|(animation, skin)| skin.bounds(&skin.pose(animation.clip, animation.time)));
        posed.map_or(self.local_bounds, |(min, max)| Aabb { min, max })
    }

    /// Whether neither part holds a drawable of this bin.
    pub fn is_empty(&self) -> bool {
        self.ranges.iter().all(|range| range.len == 0)
    }
}

// =============================================================================
// BinTable
// =============================================================================

/// Every live bin, looked up by key and walked in key order.
#[derive(Default)]
pub(super) struct BinTable {
    bins: Vec<Option<Bin>>,
    free_ids: Vec<BinId>,
    ids_by_key: HashMap<BinKey, BinId>,
    order: Vec<BinId>,
    order_stale: bool,
}

impl BinTable {
    /// One live bin; panics on a removed id.
    pub(super) fn get(&self, id: BinId) -> &Bin {
        self.bins[id as usize].as_ref().expect("a live bin id")
    }

    /// One live bin, to change; panics on a removed id.
    pub(super) fn get_mut(&mut self, id: BinId) -> &mut Bin {
        self.bins[id as usize].as_mut().expect("a live bin id")
    }

    /// Whether `id` names a live bin.
    pub(super) fn contains(&self, id: BinId) -> bool {
        self.bins.get(id as usize).is_some_and(Option::is_some)
    }

    /// The live bin with `key`, if any.
    pub(super) fn find(&self, key: &BinKey) -> Option<BinId> {
        self.ids_by_key.get(key).copied()
    }

    /// Adds a bin, reusing a freed id first; the draw order re-sorts on the next
    /// [`Self::sort_if_stale`].
    pub(super) fn insert(&mut self, bin: Bin) -> BinId {
        let key = bin.key;
        let id = match self.free_ids.pop() {
            Some(id) => {
                self.bins[id as usize] = Some(bin);
                id
            }
            None => {
                self.bins.push(Some(bin));
                (self.bins.len() - 1) as BinId
            }
        };
        self.ids_by_key.insert(key, id);
        self.order.push(id);
        self.order_stale = true;
        id
    }

    /// Takes a bin out of the table and frees its id.
    pub(super) fn remove(&mut self, id: BinId) -> Bin {
        let bin = self.bins[id as usize].take().expect("a live bin id");
        self.ids_by_key.remove(&bin.key);
        self.free_ids.push(id);
        self.order.retain(|ordered_id| *ordered_id != id);
        bin
    }

    /// Gives a bin a new key where it stands; its slots do not move. Only one
    /// bin holds a mesh and material pair, so no other bin has the new key.
    pub(super) fn rekey(&mut self, id: BinId, key: BinKey) {
        let bin = self.bins[id as usize].as_mut().expect("a live bin id");
        if bin.key == key {
            return;
        }
        self.ids_by_key.remove(&bin.key);
        bin.key = key;
        let previous = self.ids_by_key.insert(key, id);
        debug_assert!(previous.is_none(), "two bins with one key");
        self.order_stale = true;
    }

    /// Re-sorts the draw order after bins came, went or changed key; a no-op
    /// otherwise.
    pub(super) fn sort_if_stale(&mut self) {
        if !self.order_stale {
            return;
        }
        let bins = &self.bins;
        self.order
            .sort_unstable_by_key(|id| bins[*id as usize].as_ref().map(|bin| bin.key));
        self.order_stale = false;
    }

    /// The live bin ids in draw order, copied so the table can change meanwhile.
    pub(super) fn ids(&self) -> Vec<BinId> {
        self.order.clone()
    }

    /// The live bins in draw order.
    pub(super) fn ordered(&self) -> impl Iterator<Item = (BinId, &Bin)> {
        self.order.iter().map(|id| (*id, self.get(*id)))
    }

    /// How many bins are live.
    pub(super) fn len(&self) -> usize {
        self.order.len()
    }
}
