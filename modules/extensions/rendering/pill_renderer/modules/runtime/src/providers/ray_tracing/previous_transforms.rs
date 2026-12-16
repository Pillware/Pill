//! Last frame's model rows per entity, for the traced motion vectors.
//!
//! # Responsibilities
//!
//! - Remember each drawn entity's model rows from the last frame
//!   ([`PreviousTransforms`]).
//! - Answer, for every entity drawn this frame, its last frame's rows or
//!   `None` when it is new, and drop entities that were not drawn.
//!
//! # Design
//!
//! The key is the entity, not the draw index: a sort or cull moves the draw
//! index but not the identity of what moved on screen. One entity draws one
//! mesh, so the entity is enough; if an entity ever produced two draws this
//! table would keep the last one's rows.

// Standard library
use std::collections::HashMap;

// External crates
use pill_engine::Entity;

// =============================================================================
// PreviousTransforms
// =============================================================================

/// The previous frame's model rows for every entity drawn in it.
#[derive(Default)]
pub(crate) struct PreviousTransforms {
    /// The rows each entity was drawn with in the last frame.
    previous_rows_by_entity: HashMap<Entity, [[f32; 4]; 3]>,
}

impl PreviousTransforms {
    /// Answers each current draw's previous rows, then replaces the table with
    /// the current frame's rows, dropping every entity no longer drawn.
    ///
    /// A new entity gets `None`, and a moved entity gets the rows it had last
    /// frame rather than the ones it has now.
    pub(crate) fn take_previous_rows(
        &mut self,
        current_draws: &[(Entity, [[f32; 4]; 3])],
    ) -> Vec<Option<[[f32; 4]; 3]>> {
        let previous_rows_per_draw = current_draws
            .iter()
            .map(|(entity, _)| self.previous_rows_by_entity.get(entity).copied())
            .collect();
        let mut current_frame_rows_by_entity: HashMap<Entity, [[f32; 4]; 3]> =
            HashMap::with_capacity(current_draws.len());
        for (entity, rows) in current_draws {
            current_frame_rows_by_entity.insert(*entity, *rows);
        }
        self.previous_rows_by_entity = current_frame_rows_by_entity;
        previous_rows_per_draw
    }

    /// How many entities the table remembers.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.previous_rows_by_entity.len()
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn test_entity(entity_index: u32) -> Entity {
        let mut world = pill_engine::World::new();
        for _ in 0..=entity_index {
            world.reserve_entity();
        }
        world.reserve_entity()
    }

    fn model_rows(translation_x: f32) -> [[f32; 4]; 3] {
        [
            [1.0, 0.0, 0.0, translation_x],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
        ]
    }

    /// A reordered queue still finds each entity's own last rows, and a new
    /// entity is fresh.
    #[test]
    fn a_reordered_queue_finds_each_entitys_rows_and_a_new_entity_is_fresh() {
        let first_entity = test_entity(0);
        let second_entity = test_entity(1);
        let third_entity = test_entity(2);
        let mut previous_transforms = PreviousTransforms::default();

        let previous_rows = previous_transforms.take_previous_rows(&[
            (first_entity, model_rows(1.0)),
            (second_entity, model_rows(2.0)),
        ]);
        assert_eq!(previous_rows, vec![None, None]);

        let reordered_previous_rows = previous_transforms.take_previous_rows(&[
            (third_entity, model_rows(3.0)),
            (second_entity, model_rows(2.5)),
            (first_entity, model_rows(1.5)),
        ]);
        assert_eq!(
            reordered_previous_rows[0], None,
            "a new entity has no history"
        );
        assert_eq!(
            reordered_previous_rows[1],
            Some(model_rows(2.0)),
            "the reordered entity keeps its rows"
        );
        assert_eq!(reordered_previous_rows[2], Some(model_rows(1.0)));
    }

    /// An entity no longer drawn is pruned, so its later return is fresh.
    #[test]
    fn a_removed_entity_is_pruned_and_returns_fresh() {
        let first_entity = test_entity(0);
        let second_entity = test_entity(1);
        let mut previous_transforms = PreviousTransforms::default();

        previous_transforms.take_previous_rows(&[
            (first_entity, model_rows(1.0)),
            (second_entity, model_rows(2.0)),
        ]);
        assert_eq!(previous_transforms.len(), 2);

        let previous_rows =
            previous_transforms.take_previous_rows(&[(first_entity, model_rows(1.0))]);
        assert_eq!(previous_rows, vec![Some(model_rows(1.0))]);
        assert_eq!(previous_transforms.len(), 1);

        let returned_previous_rows =
            previous_transforms.take_previous_rows(&[(second_entity, model_rows(2.0))]);
        assert_eq!(returned_previous_rows, vec![None]);
    }

    /// A moved entity reports the rows it had last frame.
    #[test]
    fn a_moved_entity_reports_its_last_rows() {
        let entity = test_entity(0);
        let mut previous_transforms = PreviousTransforms::default();

        previous_transforms.take_previous_rows(&[(entity, model_rows(1.0))]);
        let previous_rows = previous_transforms.take_previous_rows(&[(entity, model_rows(5.0))]);
        assert_eq!(previous_rows, vec![Some(model_rows(1.0))]);
    }
}
