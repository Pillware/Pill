//! Which entity holds each pooled sink.
//!
//! # Responsibilities
//!
//! - Hands out the free sinks of both pools and records the entity each one
//!   went to.
//! - Answers whether an entity holds a given sink, and finds the sinks whose
//!   entity no longer claims them.
//!
//! # Design
//!
//! A source component stores only a sink index, and that index can be wrong: a
//! copied or loaded component carries the index of another entity's sink, and a
//! despawned entity takes its index with it. The record here is what decides
//! who holds a sink. It names no audio type, so the tests need no audio device.

// Standard library
use std::collections::HashSet;

// External crates
use pill_engine::Entity;

// Current crate
use crate::sound_type::SoundType;

// =============================================================================
// SinkAssignments
// =============================================================================

/// The entity each sink of the two pools is assigned to. `None` is a free sink.
pub(crate) struct SinkAssignments {
    ambient_holders: Vec<Option<Entity>>,
    spatial_holders: Vec<Option<Entity>>,
}

impl SinkAssignments {
    /// Creates the record of two pools whose sinks are all free.
    pub(crate) fn new(ambient_sink_count: usize, spatial_sink_count: usize) -> Self {
        Self {
            ambient_holders: vec![None; ambient_sink_count],
            spatial_holders: vec![None; spatial_sink_count],
        }
    }

    /// Assigns the lowest free sink of a pool to `entity`, or returns `None`
    /// when every sink of that pool is held.
    pub(crate) fn assign(&mut self, sound_type: SoundType, entity: Entity) -> Option<u32> {
        let holders = self.holders_mut(sound_type);
        let sink_index = holders.iter().position(Option::is_none)?;
        holders[sink_index] = Some(entity);
        Some(sink_index as u32)
    }

    /// Frees one sink, answering whether it was held.
    pub(crate) fn free(&mut self, sound_type: SoundType, sink_index: u32) -> bool {
        self.holders_mut(sound_type)
            .get_mut(sink_index as usize)
            .and_then(Option::take)
            .is_some()
    }

    /// Whether `entity` holds this sink.
    pub(crate) fn is_held_by(
        &self,
        sound_type: SoundType,
        sink_index: u32,
        entity: Entity,
    ) -> bool {
        self.holders(sound_type).get(sink_index as usize) == Some(&Some(entity))
    }

    /// Whether `entity` holds any sink of either pool.
    pub(crate) fn holds_any(&self, entity: Entity) -> bool {
        self.ambient_holders
            .iter()
            .chain(&self.spatial_holders)
            .any(|holder| *holder == Some(entity))
    }

    /// Lists the held sinks whose entity is not in `claiming_entities`.
    pub(crate) fn list_abandoned(
        &self,
        claiming_entities: &HashSet<Entity>,
    ) -> Vec<(SoundType, u32)> {
        let mut abandoned_sinks = Vec::new();
        for sound_type in [SoundType::Ambient, SoundType::Spatial] {
            for (sink_index, holder) in self.holders(sound_type).iter().enumerate() {
                if holder.is_some_and(|entity| !claiming_entities.contains(&entity)) {
                    abandoned_sinks.push((sound_type, sink_index as u32));
                }
            }
        }
        abandoned_sinks
    }

    /// How many sinks of a pool are free.
    pub(crate) fn count_free(&self, sound_type: SoundType) -> usize {
        self.holders(sound_type)
            .iter()
            .filter(|holder| holder.is_none())
            .count()
    }

    /// The holders of one pool, by sink index.
    pub(crate) fn holders(&self, sound_type: SoundType) -> &[Option<Entity>] {
        match sound_type {
            SoundType::Ambient => &self.ambient_holders,
            SoundType::Spatial => &self.spatial_holders,
        }
    }

    /// The holders of one pool, by sink index, for a change.
    pub(crate) fn holders_mut(&mut self, sound_type: SoundType) -> &mut [Option<Entity>] {
        match sound_type {
            SoundType::Ambient => &mut self.ambient_holders,
            SoundType::Spatial => &mut self.spatial_holders,
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use pill_engine::World;

    /// Creates an entity, which only a world can hand out.
    fn create_entity(world: &mut World) -> Entity {
        world.create_entity().build().expect("an entity")
    }

    /// A despawned entity cannot give its sink back, so the sink is found
    /// through the record and can be assigned again.
    #[test]
    fn a_sink_nobody_claims_is_abandoned_and_can_be_assigned_again() {
        let mut world = World::new();
        let despawned_entity = create_entity(&mut world);
        let live_entity = create_entity(&mut world);
        let mut assignments = SinkAssignments::new(0, 2);
        assert_eq!(
            assignments.assign(SoundType::Spatial, despawned_entity),
            Some(0)
        );
        assert_eq!(assignments.assign(SoundType::Spatial, live_entity), Some(1));
        assert_eq!(assignments.assign(SoundType::Spatial, live_entity), None);

        let abandoned_sinks = assignments.list_abandoned(&HashSet::from([live_entity]));

        assert_eq!(abandoned_sinks, [(SoundType::Spatial, 0)]);
        assert!(assignments.free(SoundType::Spatial, 0));
        assert!(!assignments.free(SoundType::Spatial, 0));
        assert_eq!(assignments.assign(SoundType::Spatial, live_entity), Some(0));
    }

    /// The same index in the other pool is another sink.
    #[test]
    fn a_sink_is_held_in_one_pool_by_one_entity() {
        let mut world = World::new();
        let holder = create_entity(&mut world);
        let other_entity = create_entity(&mut world);
        let mut assignments = SinkAssignments::new(1, 1);
        assignments.assign(SoundType::Ambient, holder);

        assert!(assignments.is_held_by(SoundType::Ambient, 0, holder));
        assert!(!assignments.is_held_by(SoundType::Spatial, 0, holder));
        assert!(!assignments.is_held_by(SoundType::Ambient, 0, other_entity));
        assert!(!assignments.is_held_by(SoundType::Ambient, u32::MAX, holder));
        assert!(assignments.holds_any(holder) && !assignments.holds_any(other_entity));
        assert_eq!(assignments.count_free(SoundType::Ambient), 0);
        assert_eq!(assignments.count_free(SoundType::Spatial), 1);
    }
}
