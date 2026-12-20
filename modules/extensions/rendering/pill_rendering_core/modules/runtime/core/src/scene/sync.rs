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
//! Every drawable row's ticks are read, on the shared pool. A drawable that
//! moves every frame keeps its slot, so the same tasks write its matrix and box
//! there. Every other change moves slots around and is applied afterwards, on
//! the calling thread.

// Standard library
use std::collections::HashMap;
use std::sync::Arc;

// External crates
use pill_core::rayon::prelude::*;
use pill_engine::archetype::ArchetypeId;
use pill_engine::{AssetManager, ComponentId, Entity, Handle, Tick, World};
use pill_rendering::assets::{Material, Mesh, MeshSkin};
use pill_rendering::components::{AnimationComponent, MeshRendererComponent, TransformComponent};

// Current crate
use super::{
    Aabb, Bin, BinId, BinKey, ModelRows, Part, SceneData, SlotRange, State, PROMOTE_AFTER_SYNCS,
};
use crate::frame::frame_asset_key;
use crate::instance::model_rows;

// =============================================================================
// Constants
// =============================================================================

/// The fewest table rows one pool task reads, so a small scene stays on the
/// calling thread.
const ROWS_PER_TASK: usize = 2048;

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

/// What one table row says about a drawable. One whose animation plays counts as moving.
#[derive(Clone, Copy)]
struct Row<'a> {
    transform: &'a TransformComponent,
    renderer: &'a MeshRendererComponent,
    animation: Option<&'a AnimationComponent>,
}

// =============================================================================
// SlotWriter
// =============================================================================

/// Writes matrices and boxes into a scene's slots from several pool tasks.
struct SlotWriter {
    matrices: *mut ModelRows,
    bounds: *mut Aabb,
}

// SAFETY: the pointers are only used by `write`, whose callers never share a slot.
unsafe impl Sync for SlotWriter {}

impl SlotWriter {
    /// # Safety
    ///
    /// `slot` is inside both arrays, and no other task reads or writes it.
    unsafe fn write(&self, slot: u32, matrix: ModelRows, bounds: Aabb) {
        // SAFETY: the caller keeps `slot` in range and to itself.
        unsafe {
            self.matrices.add(slot as usize).write(matrix);
            self.bounds.add(slot as usize).write(bounds);
        }
    }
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
        self.remember_matrices();
        self.syncs += 1;
        let registry = world.component_registry();
        let (Some(transform_bit), Some(renderer_bit)) = (
            registry.get_bit(&ComponentId::of::<TransformComponent>()),
            registry.get_bit(&ComponentId::of::<MeshRendererComponent>()),
        ) else {
            return;
        };
        let animation_bit = registry.get_bit(&ComponentId::of::<AnimationComponent>());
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
            self.apply_asset_edits(world, assets);
        }

        // Step 4: Write the drawables that keep their slot, then change the rest.
        let last_tick = self.sync.last_tick();
        let still_since = self.sync.still_since();
        let newer = |tick: Tick, since: Option<Tick>| {
            // A write after the last sync can still carry that sync's tick.
            since.is_none_or(|since| tick == since || tick.is_newer_than(since, this_tick))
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
            let animations = animation_bit
                .filter(|&bit| archetype.has_component_bit(bit))
                .map(|_| {
                    let column = archetype
                        .component_storages
                        .column_of::<AnimationComponent>();
                    (column.as_slice::<AnimationComponent>(), column.ticks())
                });
            let writer = SlotWriter {
                matrices: self.matrices.as_mut_ptr(),
                bounds: self.bounds.as_mut_ptr(),
            };
            let scene = &*self;
            let changed_rows: Vec<usize> = archetype
                .entities
                .par_iter()
                .enumerate()
                .with_min_len(ROWS_PER_TASK)
                .filter(|&(row, &entity)| {
                    let restyled = newer(renderer_ticks[row].changed, last_tick);
                    let (bin, part, slot) = match scene.state_of(entity) {
                        State::Vacant => return true,
                        State::Hidden => return restyled,
                        State::Parked => return restyled || assets_moved,
                        State::Drawn { bin, part, slot } => (scene.bins.get(bin), part, slot),
                    };
                    if restyled && !bin.draws(&renderer_values[row]) {
                        return true;
                    }
                    let transform_changed = transform_ticks[row].changed;
                    let animated = animations.map(|(_, ticks)| ticks[row].changed);
                    let moved = newer(transform_changed, last_tick)
                        || animated.is_some_and(|tick| newer(tick, last_tick));
                    if part == Part::Static || !moved {
                        let still = still_since.is_some_and(|since| {
                            let moved_since = |tick: Tick| tick.is_newer_than(since, this_tick);
                            !moved_since(transform_changed) && !animated.is_some_and(moved_since)
                        });
                        return moved || (part == Part::Dynamic && still);
                    }
                    let matrix = model_rows(&transform_values[row]);
                    let animation = animations.map(|(values, _)| &values[row]);
                    let bounds = bin.bounds_in_pose(animation).transformed(&matrix);
                    // SAFETY: the slot is this entity's own, and an entity is in one row.
                    unsafe { writer.write(slot, matrix, bounds) };
                    false
                })
                .map(|(row, _)| row)
                .collect();
            for row in changed_rows {
                let entity = archetype.entities[row];
                let row = Row {
                    transform: &transform_values[row],
                    renderer: &renderer_values[row],
                    animation: animations.map(|(values, _)| &values[row]),
                };
                self.change_slot(entity, row, assets);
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
            if copy
                .entities
                .par_chunks(ROWS_PER_TASK)
                .eq(entities.par_chunks(ROWS_PER_TASK))
            {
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
    fn apply_asset_edits(&mut self, world: &World, assets: &AssetManager) {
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
                bin.skin = mesh_skin(assets, mesh);
                bin.mesh_version = mesh_version;
                for part in [Part::Static, Part::Dynamic] {
                    let bin = self.bins.get(bin_id);
                    for slot in self.range_slots(bin, part) {
                        let index = slot as usize;
                        let animation = world.get_component(self.slot_entities[index]);
                        let bounds = bin.bounds_in_pose(animation);
                        self.bounds[index] = bounds.transformed(&self.matrices[index]);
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
    fn place(&mut self, entity: Entity, row: Row<'_>, assets: &AssetManager) {
        if row.renderer.hidden {
            self.set_state(entity, State::Hidden);
            return;
        }
        match self.bin_for(assets, row.renderer.mesh, row.renderer.material) {
            Some(bin) => self.insert_row(bin, Part::Dynamic, entity, row),
            None => self.set_state(entity, State::Parked),
        }
    }

    /// Moves a drawable whose mesh renderer still names its bin to the bin's
    /// other part, and places any other drawable anew.
    fn change_slot(&mut self, entity: Entity, row: Row<'_>, assets: &AssetManager) {
        match self.state_of(entity) {
            State::Drawn { bin, part, slot } if self.bins.get(bin).draws(row.renderer) => {
                let other_part = match part {
                    Part::Static => Part::Dynamic,
                    Part::Dynamic => Part::Static,
                };
                let last_matrix = self.matrices[slot as usize];
                self.remove_slot(bin, part, slot);
                self.insert_row(bin, other_part, entity, row);
                if let Some(slot) = self.slot_of(entity) {
                    self.set_last_matrix(slot, last_matrix);
                }
            }
            _ => {
                self.take_out(entity);
                self.place(entity, row, assets);
            }
        }
    }

    /// Takes a drawn entity out of its slot; other states own nothing.
    fn take_out(&mut self, entity: Entity) {
        if let State::Drawn { bin, part, slot } = self.state_of(entity) {
            self.remove_slot(bin, part, slot);
            self.drop_bin_if_empty(bin);
        }
    }

    fn insert_row(&mut self, bin: BinId, part: Part, entity: Entity, row: Row<'_>) {
        let matrix = model_rows(row.transform);
        let bounds = self.bins.get(bin).bounds_in_pose(row.animation);
        let bounds = bounds.transformed(&matrix);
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
            skin: mesh_skin(assets, mesh),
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
        names_shader: material_asset.shader != Handle::INVALID,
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

fn mesh_skin(assets: &AssetManager, mesh: Handle<Mesh>) -> Option<Arc<MeshSkin>> {
    assets.get(mesh)?.skin.clone()
}
