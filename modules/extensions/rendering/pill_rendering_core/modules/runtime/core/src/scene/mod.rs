//! The renderer's retained copy of the scene: one slot per drawable, grouped
//! into bins, updated only where the world changed.
//!
//! # Responsibilities
//!
//! - Keep each drawable's model matrix and world box in a fixed slot
//!   ([`SceneData`]).
//! - Bring that copy up to date with the world ([`SceneData::sync`]).
//! - List the slots a view can see, bin by bin ([`visibility`]).
//!
//! # Design
//!
//! Each renderer owns one `SceneData` and drops it with itself, so a reload
//! or a lost device rebuilds it through the same path a spawn takes.
//!
//! The slot space has a static part, then a dynamic part. Drawables still for
//! [`PROMOTE_AFTER_SYNCS`] syncs sit in the static part, which a GPU renderer
//! uploads only where it changed; of the dynamic part it uploads every slot in
//! use.

mod bins;
mod bounds;
/// The scene check: a rebuild compared with the retained scene.
pub mod check;
mod sync;
/// Which slots one view can see.
pub mod visibility;

// Standard library
use std::ops::Range;

// External crates
use pill_engine::Entity;

// Current crate
pub use bins::{Bin, BinId, BinKey};
pub use bounds::Aabb;

// =============================================================================
// Constants
// =============================================================================

/// Syncs a drawable stays still before it moves to the static part.
pub const PROMOTE_AFTER_SYNCS: usize = 8;

/// The fewest slots a part grows to, so a small scene grows a few times only.
const MINIMUM_PART_CAPACITY: u32 = 64;

/// The fewest slots a bin's range holds once it holds any.
const MINIMUM_RANGE_CAPACITY: u32 = 4;

/// Unchanged slots between two changed runs that one upload copies along, as
/// each separate upload costs more than copying this many.
const UPLOAD_GAP: u32 = 64;

// =============================================================================
// Types
// =============================================================================

/// One model matrix, as the three rows [`crate::instance::model_rows`] builds.
pub type ModelRows = [[f32; 4]; 3];

/// The two parts of the slot space.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// Drawables that stayed still for [`PROMOTE_AFTER_SYNCS`] syncs.
    Static = 0,
    /// Drawables that moved recently, and new ones.
    Dynamic = 1,
}

/// A bin's run of slots in one part, counted from the part's first slot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SlotRange {
    /// The run's first slot.
    pub start: u32,
    /// How many slots hold a drawable, from `start` on.
    pub len: u32,
    /// How many slots the run owns.
    pub capacity: u32,
}

/// What the scene holds for one entity id.
#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    Vacant,
    Hidden,
    /// Its mesh or material does not resolve; retried when the assets change.
    Parked,
    Drawn {
        bin: BinId,
        part: Part,
        slot: u32,
    },
}

#[derive(Clone, Copy, Debug)]
struct Entry {
    generation: u32,
    state: State,
}

/// One part's slots, counted from `base`; `free` lists released `(start, capacity)` runs.
#[derive(Default)]
struct PartSpace {
    base: u32,
    capacity: u32,
    end: u32,
    free: Vec<(u32, u32)>,
}

// =============================================================================
// SceneData
// =============================================================================

/// The drawables of one world, each in a fixed slot of one array of matrices.
pub struct SceneData {
    entries: Vec<Entry>,
    matrices: Vec<ModelRows>,
    last_matrices: Option<Vec<ModelRows>>,
    syncs: u64,
    static_changes: u64,
    bounds: Vec<Aabb>,
    slot_entities: Vec<Entity>,
    parts: [PartSpace; 2],
    static_dirty: Vec<u32>,
    static_all_dirty: bool,
    bins: bins::BinTable,
    sync: sync::SyncState,
}

impl Default for SceneData {
    fn default() -> Self {
        Self::new()
    }
}

impl SceneData {
    /// An empty scene. Its first [`Self::sync`] adds every drawable.
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            matrices: Vec::new(),
            last_matrices: None,
            syncs: 0,
            static_changes: 0,
            bounds: Vec::new(),
            slot_entities: Vec::new(),
            parts: [PartSpace::default(), PartSpace::default()],
            static_dirty: Vec::new(),
            static_all_dirty: false,
            bins: bins::BinTable::default(),
            sync: sync::SyncState::default(),
        }
    }

    /// An empty scene that also remembers where each moving drawable was at the sync before.
    pub fn with_last_matrices() -> Self {
        Self {
            last_matrices: Some(Vec::new()),
            ..Self::new()
        }
    }

    /// Each dynamic slot's model matrix at the sync before, for a scene that keeps them. A new
    /// drawable's is the one it has now.
    pub fn last_matrices(&self) -> Option<&[ModelRows]> {
        self.last_matrices.as_deref()
    }

    /// How many times the scene was synced since it was last empty.
    pub fn syncs(&self) -> u64 {
        self.syncs
    }

    /// Grows whenever a static slot is written or left.
    pub fn static_changes(&self) -> u64 {
        self.static_changes
    }

    /// Every slot's model matrix. Slots no drawable owns hold stale values.
    pub fn matrices(&self) -> &[ModelRows] {
        &self.matrices
    }

    /// Every slot's world box.
    pub fn bounds(&self) -> &[Aabb] {
        &self.bounds
    }

    /// The entity in each slot, or [`Entity::NULL`] for a free slot.
    pub fn slot_entities(&self) -> &[Entity] {
        &self.slot_entities
    }

    /// The slot an entity is drawn from, if it is drawn.
    pub fn slot_of(&self, entity: Entity) -> Option<u32> {
        match self.state_of(entity) {
            State::Drawn { slot, .. } => Some(slot),
            _ => None,
        }
    }

    /// How many slots the two parts span together.
    pub fn slot_capacity(&self) -> u32 {
        self.matrices.len() as u32
    }

    /// The slots of the dynamic part that any range has used, as one block.
    #[cfg(test)]
    fn dynamic_slots(&self) -> Range<u32> {
        let dynamic = &self.parts[Part::Dynamic as usize];
        dynamic.base..dynamic.base + dynamic.end
    }

    /// The slots of the static part that any range has used.
    fn static_slots(&self) -> Range<u32> {
        0..self.parts[Part::Static as usize].end
    }

    /// The bins, in the order they draw.
    pub fn bins(&self) -> impl Iterator<Item = &Bin> {
        self.bins.ordered().map(|(_, bin)| bin)
    }

    /// How many bins exist.
    pub fn bin_count(&self) -> usize {
        self.bins.len()
    }

    /// The slots a bin's drawables hold: the static ones, then the dynamic ones.
    pub fn bin_slots(&self, bin: &Bin) -> [Range<u32>; 2] {
        [Part::Static, Part::Dynamic].map(|part| self.range_slots(bin, part))
    }

    /// The slots one of a bin's ranges holds drawables in.
    fn range_slots(&self, bin: &Bin, part: Part) -> Range<u32> {
        let range = bin.ranges[part as usize];
        let start = self.parts[part as usize].base + range.start;
        start..start + range.len
    }

    /// How many drawables own a slot.
    pub fn drawn_count(&self) -> usize {
        self.bins
            .ordered()
            .map(|(_, bin)| {
                bin.ranges
                    .iter()
                    .map(|range| range.len as usize)
                    .sum::<usize>()
            })
            .sum()
    }

    /// Lists in `runs`, sorted, the slots a copy of the matrices lacks: static slots written
    /// since the last call, or all of them for a new copy, and every dynamic slot in use.
    pub fn take_upload_runs(&mut self, new_copy: bool, runs: &mut Vec<Range<u32>>) {
        runs.clear();
        if std::mem::take(&mut self.static_all_dirty) || new_copy {
            runs.push(self.static_slots());
        } else {
            runs.extend(self.static_dirty.iter().map(|&slot| slot..slot + 1));
        }
        self.static_dirty.clear();
        runs.extend(self.bins().map(|bin| self.range_slots(bin, Part::Dynamic)));
        runs.retain(|run| !run.is_empty());
        runs.sort_unstable_by_key(|run| run.start);
        runs.dedup_by(|next, run| {
            let joins = next.start <= run.end + UPLOAD_GAP;
            if joins {
                run.end = run.end.max(next.end);
            }
            joins
        });
    }

    /// Drops every drawable; the next sync adds the world's drawables again.
    fn clear(&mut self) {
        let mut empty = Self::new();
        empty.last_matrices = self.last_matrices.take().map(|_| Vec::new());
        empty.static_changes = self.static_changes + 1;
        *self = empty;
    }

    // -------------------------------------------------------------------------
    // Entries
    // -------------------------------------------------------------------------

    fn state_of(&self, entity: Entity) -> State {
        match self.entries.get(entity.id() as usize) {
            Some(entry) if entry.generation == entity.generation() => entry.state,
            _ => State::Vacant,
        }
    }

    fn set_state(&mut self, entity: Entity, state: State) {
        let index = entity.id() as usize;
        if index >= self.entries.len() {
            self.entries.resize(
                index + 1,
                Entry {
                    generation: 0,
                    state: State::Vacant,
                },
            );
        }
        self.entries[index] = Entry {
            generation: entity.generation(),
            state,
        };
    }

    // -------------------------------------------------------------------------
    // Slots
    // -------------------------------------------------------------------------

    /// Appends a drawable to one of a bin's ranges.
    fn insert(&mut self, bin: BinId, part: Part, entity: Entity, matrix: ModelRows, bounds: Aabb) {
        let range = self.bins.get(bin).ranges[part as usize];
        if range.len == range.capacity {
            self.grow_range(bin, part, range);
        }
        let base = self.parts[part as usize].base;
        let range = &mut self.bins.get_mut(bin).ranges[part as usize];
        let slot = base + range.start + range.len;
        range.len += 1;
        self.write_slot(slot, part, entity, matrix, bounds);
        self.set_last_matrix(slot, matrix);
        self.set_state(entity, State::Drawn { bin, part, slot });
    }

    fn set_last_matrix(&mut self, slot: u32, matrix: ModelRows) {
        if let Some(last_matrices) = &mut self.last_matrices {
            last_matrices[slot as usize] = matrix;
        }
    }

    /// Makes the matrix each dynamic slot holds now the one of the sync before.
    fn remember_matrices(&mut self) {
        let Some(mut last_matrices) = self.last_matrices.take() else {
            return;
        };
        for bin in self.bins() {
            let slots = self.range_slots(bin, Part::Dynamic);
            let slots = slots.start as usize..slots.end as usize;
            last_matrices[slots.clone()].copy_from_slice(&self.matrices[slots]);
        }
        self.last_matrices = Some(last_matrices);
    }

    /// Takes a drawable out of its range; the range's last drawable fills the
    /// gap, and an emptied range gives its slots back.
    fn remove_slot(&mut self, bin: BinId, part: Part, slot: u32) {
        if part == Part::Static {
            self.static_changes += 1;
        }
        let base = self.parts[part as usize].base;
        let range = &mut self.bins.get_mut(bin).ranges[part as usize];
        range.len -= 1;
        let last = base + range.start + range.len;
        if slot != last {
            self.relocate(bin, part, last, slot);
            return;
        }
        self.slot_entities[last as usize] = Entity::NULL;
        if range.len == 0 {
            let emptied = std::mem::take(range);
            self.release(part, emptied.start, emptied.capacity);
        }
    }

    /// Copies the drawable in slot `from` to slot `to` of the same part and
    /// points its entry there; `from` is left free.
    fn relocate(&mut self, bin: BinId, part: Part, from: u32, to: u32) {
        let (from, entity) = (from as usize, self.slot_entities[from as usize]);
        self.write_slot(to, part, entity, self.matrices[from], self.bounds[from]);
        if let Some(last_matrices) = &mut self.last_matrices {
            last_matrices[to as usize] = last_matrices[from];
        }
        self.slot_entities[from] = Entity::NULL;
        self.set_state(
            entity,
            State::Drawn {
                bin,
                part,
                slot: to,
            },
        );
    }

    /// Removes a bin no drawable is left in, giving its ranges back.
    fn drop_bin_if_empty(&mut self, bin: BinId) {
        if !self.bins.get(bin).is_empty() {
            return;
        }
        let removed = self.bins.remove(bin);
        for part in [Part::Static, Part::Dynamic] {
            let range = removed.ranges[part as usize];
            if range.capacity > 0 {
                self.release(part, range.start, range.capacity);
            }
        }
    }

    fn write_slot(
        &mut self,
        slot: u32,
        part: Part,
        entity: Entity,
        matrix: ModelRows,
        bounds: Aabb,
    ) {
        let index = slot as usize;
        self.matrices[index] = matrix;
        self.bounds[index] = bounds;
        self.slot_entities[index] = entity;
        if part == Part::Static {
            self.static_changes += 1;
        }
        if part == Part::Static && !self.static_all_dirty {
            // Past one entry per static slot, the whole part is cheaper to list.
            if self.static_dirty.len() >= self.parts[Part::Static as usize].capacity as usize {
                self.static_dirty.clear();
                self.static_all_dirty = true;
            } else {
                self.static_dirty.push(slot);
            }
        }
    }

    /// Doubles a full range. The part's last range grows where it is, so one
    /// large bin leaves no hole its own size; any other moves to a free run.
    fn grow_range(&mut self, bin: BinId, part: Part, old: SlotRange) {
        let capacity = (old.capacity * 2).max(MINIMUM_RANGE_CAPACITY);
        let space = &self.parts[part as usize];
        if old.capacity > 0 && old.start + old.capacity == space.end {
            let end = old.start + capacity;
            if end > space.capacity {
                self.grow_part(part, end);
            }
            self.parts[part as usize].end = end;
            self.bins.get_mut(bin).ranges[part as usize].capacity = capacity;
            return;
        }
        let start = self.allocate(part, capacity);
        let base = self.parts[part as usize].base;
        for offset in 0..old.len {
            self.relocate(bin, part, base + old.start + offset, base + start + offset);
        }
        if old.capacity > 0 {
            self.release(part, old.start, old.capacity);
        }
        self.bins.get_mut(bin).ranges[part as usize] = SlotRange {
            start,
            len: old.len,
            capacity,
        };
    }

    /// Returns the start of a free run of `capacity` slots in `part`.
    fn allocate(&mut self, part: Part, capacity: u32) -> u32 {
        let space = &mut self.parts[part as usize];
        if let Some(index) = space
            .free
            .iter()
            .position(|&(_, free_capacity)| free_capacity >= capacity)
        {
            let (start, free_capacity) = space.free[index];
            if free_capacity == capacity {
                space.free.swap_remove(index);
            } else {
                space.free[index] = (start + capacity, free_capacity - capacity);
            }
            return start;
        }
        let needed = space.end + capacity;
        if needed > space.capacity {
            self.grow_part(part, needed);
        }
        let space = &mut self.parts[part as usize];
        let start = space.end;
        space.end += capacity;
        start
    }

    /// Frees a run, merged with any free run it touches so later ranges can
    /// grow into the joined room. A run ending at the part's end shortens it.
    fn release(&mut self, part: Part, start: u32, capacity: u32) {
        let space = &mut self.parts[part as usize];
        let (mut start, mut end) = (start, start + capacity);
        while let Some(index) = space.free.iter().position(|&(free_start, free_capacity)| {
            free_start + free_capacity == start || free_start == end
        }) {
            let (free_start, free_capacity) = space.free.swap_remove(index);
            start = start.min(free_start);
            end = end.max(free_start + free_capacity);
        }
        if end == space.end {
            space.end = start;
        } else {
            space.free.push((start, end - start));
        }
    }

    /// Grows a part to hold at least `needed` slots. A larger static part
    /// pushes the dynamic part along, which is uploaded whole anyway.
    fn grow_part(&mut self, part: Part, needed: u32) {
        let old_capacity = self.parts[part as usize].capacity;
        let capacity = needed.max(old_capacity * 2).max(MINIMUM_PART_CAPACITY);
        let growth = capacity - old_capacity;
        let total = (self.matrices.len() as u32 + growth) as usize;
        self.matrices.resize(total, [[0.0; 4]; 3]);
        if let Some(last_matrices) = &mut self.last_matrices {
            last_matrices.resize(total, [[0.0; 4]; 3]);
        }
        self.bounds.resize(total, Aabb::EMPTY);
        self.slot_entities.resize(total, Entity::NULL);
        self.parts[part as usize].capacity = capacity;
        if part == Part::Static {
            let dynamic_base = self.parts[Part::Dynamic as usize].base;
            let dynamic_capacity = self.parts[Part::Dynamic as usize].capacity;
            let moved = dynamic_base as usize..(dynamic_base + dynamic_capacity) as usize;
            let destination = (dynamic_base + growth) as usize;
            self.matrices.copy_within(moved.clone(), destination);
            if let Some(last_matrices) = &mut self.last_matrices {
                last_matrices.copy_within(moved.clone(), destination);
            }
            self.bounds.copy_within(moved.clone(), destination);
            self.slot_entities.copy_within(moved, destination);
            self.slot_entities[dynamic_base as usize..destination].fill(Entity::NULL);
            let dynamic = &mut self.parts[Part::Dynamic as usize];
            dynamic.base += growth;
            let used = dynamic.base..dynamic.base + dynamic.end;
            for slot in used {
                let entity = self.slot_entities[slot as usize];
                if let State::Drawn { bin, part, .. } = self.state_of(entity) {
                    self.set_state(entity, State::Drawn { bin, part, slot });
                }
            }
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod scene_tests;
