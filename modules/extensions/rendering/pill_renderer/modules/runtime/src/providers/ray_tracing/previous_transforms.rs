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
    rows: HashMap<Entity, [[f32; 4]; 3]>,
}

impl PreviousTransforms {
    /// Answers each current draw's previous rows, then replaces the table with
    /// the current frame's rows, dropping every entity no longer drawn.
    ///
    /// A new entity gets `None`, and a moved entity gets the rows it had last
    /// frame rather than the ones it has now.
    pub(crate) fn take_frame(
        &mut self,
        current: &[(Entity, [[f32; 4]; 3])],
    ) -> Vec<Option<[[f32; 4]; 3]>> {
        let answers = current
            .iter()
            .map(|(entity, _)| self.rows.get(entity).copied())
            .collect();
        let mut next_rows: HashMap<Entity, [[f32; 4]; 3]> = HashMap::with_capacity(current.len());
        for (entity, rows) in current {
            next_rows.insert(*entity, *rows);
        }
        self.rows = next_rows;
        answers
    }

    /// How many entities the table remembers.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.rows.len()
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn test_entity(index: u32) -> Entity {
        let mut world = pill_engine::World::new();
        for _ in 0..=index {
            world.reserve_entity();
        }
        world.reserve_entity()
    }

    fn rows(translation_x: f32) -> [[f32; 4]; 3] {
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
        let first = test_entity(0);
        let second = test_entity(1);
        let third = test_entity(2);
        let mut table = PreviousTransforms::default();

        let answers = table.take_frame(&[(first, rows(1.0)), (second, rows(2.0))]);
        assert_eq!(answers, vec![None, None]);

        let answers =
            table.take_frame(&[(third, rows(3.0)), (second, rows(2.5)), (first, rows(1.5))]);
        assert_eq!(answers[0], None, "a new entity has no history");
        assert_eq!(
            answers[1],
            Some(rows(2.0)),
            "the reordered entity keeps its rows"
        );
        assert_eq!(answers[2], Some(rows(1.0)));
    }

    /// An entity no longer drawn is pruned, so its later return is fresh.
    #[test]
    fn a_removed_entity_is_pruned_and_returns_fresh() {
        let first = test_entity(0);
        let second = test_entity(1);
        let mut table = PreviousTransforms::default();

        table.take_frame(&[(first, rows(1.0)), (second, rows(2.0))]);
        assert_eq!(table.len(), 2);

        let answers = table.take_frame(&[(first, rows(1.0))]);
        assert_eq!(answers, vec![Some(rows(1.0))]);
        assert_eq!(table.len(), 1);

        let answers = table.take_frame(&[(second, rows(2.0))]);
        assert_eq!(answers, vec![None]);
    }

    /// A moved entity reports the rows it had last frame.
    #[test]
    fn a_moved_entity_reports_its_last_rows() {
        let entity = test_entity(0);
        let mut table = PreviousTransforms::default();

        table.take_frame(&[(entity, rows(1.0))]);
        let answers = table.take_frame(&[(entity, rows(5.0))]);
        assert_eq!(answers, vec![Some(rows(1.0))]);
    }
}
