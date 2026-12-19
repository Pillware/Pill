//! Bringing a [`SceneData`] up to date with a world.
//!
//! # Responsibilities
//!
//! - Forget drawables that left every drawable table.
//! - Follow asset edits into the bins.
//! - Add, restyle, move, promote and demote drawables, row by row.
//!
//! # Design
//!
//! Every drawable row's ticks are read; only rows that changed since the last
//! sync are written.

// Standard library
use std::collections::HashMap;

// External crates
use pill_engine::archetype::ArchetypeId;
use pill_engine::{AssetManager, ComponentId, Entity, Handle, Tick, World};
use pill_rendering::assets::{Material, Mesh};
use pill_rendering::components::{MeshRendererComponent, TransformComponent};

// Current crate
use super::{
    Aabb, Bin, BinId, BinKey, ModelRows, Part, SceneData, SlotRange, State, PROMOTE_AFTER_SYNCS,
};
use crate::frame::frame_asset_key;
use crate::instance::model_rows;

// =============================================================================
// SyncState
// =============================================================================

/// What the last syncs saw: each drawable table's entities and the ticks.
#[derive(Default)]
pub(super) struct SyncState {
    tables: HashMap<ArchetypeId, TableCopy>,
    syncs: u64,
    recent_ticks: [Option<Tick>; PROMOTE_AFTER_SYNCS],
    next_recent: usize,
    asset_revision: Option<u64>,
    restore_epoch: u64,
}

impl SyncState {
    /// The tick of the sync [`PROMOTE_AFTER_SYNCS`] syncs ago, once there was one.
    fn still_since(&self) -> Option<Tick> {
        self.recent_ticks[self.next_recent]
    }

    fn last_tick(&self) -> Option<Tick> {
        self.recent_ticks[(self.next_recent + PROMOTE_AFTER_SYNCS - 1) % PROMOTE_AFTER_SYNCS]
    }

    fn record(&mut self, tick: Tick, asset_revision: u64) {
        self.syncs += 1;
        self.recent_ticks[self.next_recent] = Some(tick);
        self.next_recent = (self.next_recent + 1) % PROMOTE_AFTER_SYNCS;
        self.asset_revision = Some(asset_revision);
    }
}

/// One drawable table's entities as the last sync saw them.
#[derive(Default)]
struct TableCopy {
    entities: Vec<Entity>,
    seen_in_sync: u64,
}

// =============================================================================
// SceneData::sync
// =============================================================================

impl SceneData {
    /// Applies every change the world made since the last sync: removals,
    /// asset edits, then additions, restyles and moves, one table row at a time.
    pub fn sync(&mut self, world: &World, assets: &AssetManager) {
        let _zone = pill_core::profile_scope!("scene: sync");
        // Step 1: A restored world swapped its whole storage, ticks included.
        if world.restore_epoch() != self.sync.restore_epoch {
            self.clear();
            self.sync.restore_epoch = world.restore_epoch();
        }
        let registry = world.component_registry();
        let (Some(transform_bit), Some(renderer_bit)) = (
            registry.get_bit(&ComponentId::of::<TransformComponent>()),
            registry.get_bit(&ComponentId::of::<MeshRendererComponent>()),
        ) else {
            return;
        };
        let this_tick = world.change_tick();
        let asset_revision = assets.revision();
        let assets_moved = self.sync.asset_revision != Some(asset_revision);
        let drawable_tables = || {
            world.archetypes_iter().filter(move |archetype| {
                archetype.has_component_bit(transform_bit)
                    && archetype.has_component_bit(renderer_bit)
            })
        };

        // Step 2: Drop drawables that left every drawable table.
        self.remove_departed(
            world,
            drawable_tables().map(|archetype| (archetype.id, &archetype.entities[..])),
        );

        // Step 3: Follow asset edits into the bins.
        if assets_moved {
            self.apply_asset_edits(assets);
        }

        // Step 4: Add, restyle, move and classify, row by row.
        let last_tick = self.sync.last_tick();
        let still_since = self.sync.still_since();
        let newer = |tick: Tick, since: Option<Tick>| {
            since.is_none_or(|since| tick.is_newer_than(since, this_tick))
        };
        for archetype in drawable_tables() {
            let transforms = archetype
                .component_storages
                .column_of::<TransformComponent>();
            let renderers = archetype
                .component_storages
                .column_of::<MeshRendererComponent>();
            let transform_values = transforms.as_slice::<TransformComponent>();
            let transform_ticks = transforms.ticks();
            let renderer_values = renderers.as_slice::<MeshRendererComponent>();
            let renderer_ticks = renderers.ticks();
            for (row, &entity) in archetype.entities.iter().enumerate() {
                let transform = &transform_values[row];
                let renderer = &renderer_values[row];
                let restyled = newer(renderer_ticks[row].changed, last_tick);
                match self.state_of(entity) {
                    State::Vacant => self.place(entity, transform, renderer, assets),
                    State::Hidden if restyled => self.place(entity, transform, renderer, assets),
                    State::Parked if restyled || assets_moved => {
                        self.place(entity, transform, renderer, assets)
                    }
                    State::Hidden | State::Parked => {}
                    State::Drawn { bin, part, slot } => {
                        if restyled && self.restyle(entity, bin, transform, renderer, assets) {
                            continue;
                        }
                        let transform_changed = transform_ticks[row].changed;
                        if newer(transform_changed, last_tick) {
                            self.move_drawable(entity, bin, part, slot, transform);
                        } else if part == Part::Dynamic
                            && still_since.is_some_and(|since| {
                                !transform_changed.is_newer_than(since, this_tick)
                            })
                        {
                            self.promote(entity, bin, slot);
                        }
                    }
                }
            }
        }

        // Step 5: Remember this sync and fix the draw order.
        self.sync.record(this_tick, asset_revision);
        self.bins.sort_if_stale();
    }

    // -------------------------------------------------------------------------
    // Structural changes
    // -------------------------------------------------------------------------

    /// Forgets drawables that left every drawable table. Only rows that differ
    /// from the last sync's copy of their table are looked up in the world.
    fn remove_departed<'w>(
        &mut self,
        world: &World,
        tables: impl Iterator<Item = (ArchetypeId, &'w [Entity])>,
    ) {
        let this_sync = self.sync.syncs;
        let mut departed = Vec::new();
        let mut visited = 0;
        for (id, entities) in tables {
            visited += 1;
            let copy = self.sync.tables.entry(id).or_default();
            copy.seen_in_sync = this_sync;
            if copy.entities.as_slice() == entities {
                continue;
            }
            // Any row whose entity changed may have lost one; the world says
            // below which of them are still drawable elsewhere.
            let shared = copy.entities.len().min(entities.len());
            departed.extend(
                (0..shared)
                    .filter(|&row| copy.entities[row] != entities[row])
                    .map(|row| copy.entities[row]),
            );
            departed.extend_from_slice(&copy.entities[shared..]);
            copy.entities.clear();
            copy.entities.extend_from_slice(entities);
        }
        if self.sync.tables.len() != visited {
            self.sync.tables.retain(|_, copy| {
                let kept = copy.seen_in_sync == this_sync;
                if !kept {
                    departed.append(&mut copy.entities);
                }
                kept
            });
        }
        for entity in departed {
            let still_drawable = world.get_component::<TransformComponent>(entity).is_some()
                && world
                    .get_component::<MeshRendererComponent>(entity)
                    .is_some();
            if !still_drawable {
                self.take_out(entity);
                self.set_state(entity, State::Vacant);
            }
        }
    }

    /// Re-keys bins whose material changed, re-bounds bins whose mesh changed
    /// and parks the drawables of bins whose mesh or material is gone.
    fn apply_asset_edits(&mut self, assets: &AssetManager) {
        for bin_id in self.bins.ids() {
            let bin = self.bins.get(bin_id);
            let (mesh, material) = (bin.mesh, bin.material);
            let mesh_version = assets.content_version(mesh);
            let material_version = assets.content_version(material);
            if mesh_version.is_none() || material_version.is_none() {
                for entity in self.bin_entities(bin_id) {
                    self.take_out(entity);
                    self.set_state(entity, State::Parked);
                }
                continue;
            }
            if mesh_version != bin.mesh_version {
                let local_bounds = mesh_bounds(assets, mesh);
                let bin = self.bins.get_mut(bin_id);
                bin.local_bounds = local_bounds;
                bin.mesh_version = mesh_version;
                for part in [Part::Static, Part::Dynamic] {
                    let bin = self.bins.get(bin_id);
                    for slot in self.range_slots(bin, part) {
                        let index = slot as usize;
                        self.bounds[index] = local_bounds.transformed(&self.matrices[index]);
                    }
                }
            }
            if material_version != self.bins.get(bin_id).material_version {
                let key = bin_key(assets, mesh, material).expect("both handles resolve here");
                self.bins.rekey(bin_id, key);
                self.bins.get_mut(bin_id).material_version = material_version;
            }
        }
    }

    /// Gives a drawable with no slot the state its component asks for; a new
    /// slot always starts in the dynamic part.
    fn place(
        &mut self,
        entity: Entity,
        transform: &TransformComponent,
        renderer: &MeshRendererComponent,
        assets: &AssetManager,
    ) {
        if renderer.hidden {
            self.set_state(entity, State::Hidden);
            return;
        }
        match self.bin_for(assets, renderer.mesh, renderer.material) {
            Some(bin) => self.insert_at(bin, Part::Dynamic, entity, model_rows(transform)),
            None => self.set_state(entity, State::Parked),
        }
    }

    /// Follows a written mesh renderer. Returns whether the drawable left its
    /// slot, in which case it is placed anew from its current transform.
    fn restyle(
        &mut self,
        entity: Entity,
        bin: BinId,
        transform: &TransformComponent,
        renderer: &MeshRendererComponent,
        assets: &AssetManager,
    ) -> bool {
        let current = self.bins.get(bin);
        if !renderer.hidden
            && current.mesh == renderer.mesh
            && current.material == renderer.material
        {
            return false;
        }
        self.take_out(entity);
        self.place(entity, transform, renderer, assets);
        true
    }

    /// Writes a moved drawable's matrix and box; a static one moves to the
    /// dynamic part with them.
    fn move_drawable(
        &mut self,
        entity: Entity,
        bin: BinId,
        part: Part,
        slot: u32,
        transform: &TransformComponent,
    ) {
        let matrix = model_rows(transform);
        let bounds = self.bins.get(bin).local_bounds.transformed(&matrix);
        match part {
            Part::Static => {
                self.remove_slot(bin, Part::Static, slot);
                self.insert(bin, Part::Dynamic, entity, matrix, bounds);
            }
            Part::Dynamic => self.write_slot(slot, Part::Dynamic, entity, matrix, bounds),
        }
    }

    /// Moves a still dynamic drawable to its bin's static range.
    fn promote(&mut self, entity: Entity, bin: BinId, slot: u32) {
        let bounds = self.bounds[slot as usize];
        let matrix = self.remove_slot(bin, Part::Dynamic, slot);
        self.insert(bin, Part::Static, entity, matrix, bounds);
    }

    /// Takes a drawn entity out of its slot; other states own nothing.
    fn take_out(&mut self, entity: Entity) {
        if let State::Drawn { bin, part, slot } = self.state_of(entity) {
            self.remove_slot(bin, part, slot);
            self.drop_bin_if_empty(bin);
        }
    }

    fn insert_at(&mut self, bin: BinId, part: Part, entity: Entity, matrix: ModelRows) {
        let bounds = self.bins.get(bin).local_bounds.transformed(&matrix);
        self.insert(bin, part, entity, matrix, bounds);
    }

    fn bin_entities(&self, bin_id: BinId) -> Vec<Entity> {
        let bin = self.bins.get(bin_id);
        [Part::Static, Part::Dynamic]
            .into_iter()
            .flat_map(|part| self.range_slots(bin, part))
            .map(|slot| self.slot_entities[slot as usize])
            .collect()
    }

    /// Finds or creates the bin for a mesh and material, or `None` when either
    /// does not resolve.
    fn bin_for(
        &mut self,
        assets: &AssetManager,
        mesh: Handle<Mesh>,
        material: Handle<Material>,
    ) -> Option<BinId> {
        let key = bin_key(assets, mesh, material)?;
        if let Some(id) = self.bins.find(&key) {
            return Some(id);
        }
        Some(self.bins.insert(Bin {
            key,
            mesh,
            material,
            ranges: [SlotRange::default(); 2],
            local_bounds: mesh_bounds(assets, mesh),
            mesh_version: assets.content_version(mesh),
            material_version: assets.content_version(material),
        }))
    }
}

// =============================================================================
// Free Functions
// =============================================================================

fn bin_key(
    assets: &AssetManager,
    mesh: Handle<Mesh>,
    material: Handle<Material>,
) -> Option<BinKey> {
    if !assets.contains(mesh) {
        return None;
    }
    let material_asset = assets.get(material)?;
    Some(BinKey {
        inverted_rendering_order: u8::MAX - material_asset.rendering_order,
        shader: frame_asset_key(material_asset.shader),
        material: frame_asset_key(material),
        mesh: frame_asset_key(mesh),
    })
}

fn mesh_bounds(assets: &AssetManager, mesh: Handle<Mesh>) -> Aabb {
    assets.get(mesh).map_or(Aabb::EMPTY, |mesh| {
        Aabb::of_points(mesh.vertices.iter().map(|vertex| vertex.position))
    })
}
