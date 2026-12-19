//! The scene check: a scene built from scratch, compared with the retained one.
//!
//! # Responsibilities
//!
//! - Report every slot whose owner does not point back at it.
//! - Report every entity whose retained state, bin, matrix or box differs
//!   from a rebuild ([`find_mismatches`]).
//!
//! # Design
//!
//! It runs when [`SCENE_CHECK_VARIABLE`] is `1`, and costs a full rebuild per
//! frame.

// External crates
use pill_engine::{AssetManager, World};

// Current crate
use super::{Part, SceneData, State};

// =============================================================================
// Constants
// =============================================================================

/// The environment variable that turns the check on. It stays out of the
/// `PILL__` settings namespace, which rejects names no setting declares.
pub const SCENE_CHECK_VARIABLE: &str = "PILL_RENDER_SCENE_CHECK";

// =============================================================================
// Free Functions
// =============================================================================

/// Whether the environment asks for the check.
pub fn requested() -> bool {
    std::env::var(SCENE_CHECK_VARIABLE).is_ok_and(|value| value == "1")
}

/// Describes each slot whose owner does not point back at it, then each entity
/// whose state, bin, matrix or box differs from a scene rebuilt from scratch.
pub fn find_mismatches(retained: &SceneData, world: &World, assets: &AssetManager) -> Vec<String> {
    let mut fresh = SceneData::new();
    fresh.sync(world, assets);
    let mut mismatches = retained.bookkeeping_mismatches();
    for index in 0..retained.entries.len().max(fresh.entries.len()) {
        let retained_entry = retained
            .entries
            .get(index)
            .filter(|entry| entry.state != State::Vacant);
        let fresh_entry = fresh
            .entries
            .get(index)
            .filter(|entry| entry.state != State::Vacant);
        let (retained_view, fresh_view) = (
            retained_entry.map(|entry| (entry.generation, retained.describe(entry.state))),
            fresh_entry.map(|entry| (entry.generation, fresh.describe(entry.state))),
        );
        if retained_view != fresh_view {
            mismatches.push(format!(
                "entity {index}: retained {retained_view:?}, rebuilt {fresh_view:?}"
            ));
        }
    }
    mismatches
}

impl SceneData {
    /// Each range slot must be named by its owner's entry, and no other entry
    /// may claim a slot.
    fn bookkeeping_mismatches(&self) -> Vec<String> {
        let mut mismatches = Vec::new();
        for (bin_id, bin) in self.bins.ordered() {
            for part in [Part::Static, Part::Dynamic] {
                for slot in self.range_slots(bin, part) {
                    let entity = self.slot_entities[slot as usize];
                    let state = self.state_of(entity);
                    if state
                        != (State::Drawn {
                            bin: bin_id,
                            part,
                            slot,
                        })
                    {
                        mismatches.push(format!(
                            "slot {slot} of bin {bin_id}: {entity:?} is {state:?}"
                        ));
                    }
                }
            }
        }
        let drawn_entries = self
            .entries
            .iter()
            .filter(|entry| matches!(entry.state, State::Drawn { .. }))
            .count();
        if drawn_entries != self.drawn_count() {
            mismatches.push(format!(
                "{drawn_entries} drawn entries, {} slots in ranges",
                self.drawn_count()
            ));
        }
        mismatches
    }

    /// One entity's state as plain values that do not depend on slot numbers.
    fn describe(&self, state: State) -> String {
        match state {
            State::Drawn { bin, .. } if !self.bins.contains(bin) => {
                format!("drawn in missing bin {bin}")
            }
            State::Drawn { bin, slot, .. } => format!(
                "drawn {:?} {:?} {:?}",
                self.bins.get(bin).key,
                self.matrices[slot as usize],
                self.bounds[slot as usize]
            ),
            other => format!("{other:?}"),
        }
    }
}
