//! The scene check: a scene built from scratch, compared with the retained one.
//!
//! # Responsibilities
//!
//! - Report every slot whose owner does not point back at it, and every entity
//!   whose retained state, bin, matrix or box differs from a rebuild
//!   ([`find_mismatches`]).
//! - Log each of those once per run ([`SceneCheck`]).
//!
//! # Design
//!
//! It runs when [`SCENE_CHECK_VARIABLE`] is `1`, and costs a full rebuild per
//! frame.

// Standard library
use std::collections::HashSet;

// External crates
use pill_core::telemetry::telemetry_target;
use pill_core::{info, warn};
use pill_engine::{AssetManager, World};

// Current crate
use super::{Aabb, BinId, BinKey, ModelRows, Part, SceneData, State};

// =============================================================================
// Constants
// =============================================================================

/// The environment variable that turns the check on. It stays out of the
/// `PILL__` settings namespace, which rejects names no setting declares.
pub const SCENE_CHECK_VARIABLE: &str = "PILL_RENDER_SCENE_CHECK";

// =============================================================================
// SceneCheck
// =============================================================================

/// The check of one renderer's scene, and what it has reported so far.
pub struct SceneCheck {
    reported: HashSet<Subject>,
}

impl SceneCheck {
    /// The check, when the environment asks for it. Says so in the log, so a
    /// run without mismatches can be told from a run without the check.
    pub fn from_environment() -> Option<Self> {
        if std::env::var(SCENE_CHECK_VARIABLE).as_deref() != Ok("1") {
            return None;
        }
        info!(target: telemetry_target::RENDERING, "scene check: on");
        Some(Self {
            reported: HashSet::new(),
        })
    }

    /// Compares `scene` with a rebuild and logs the first mismatch of each subject.
    pub fn run(&mut self, scene: &SceneData, world: &World, assets: &AssetManager) {
        for mismatch in find_mismatches(scene, world, assets) {
            if self.reported.insert(mismatch.subject) {
                warn!(
                    target: telemetry_target::RENDERING,
                    "scene check mismatch: {:?}: {}", mismatch.subject, mismatch.detail
                );
            }
        }
    }
}

// =============================================================================
// Mismatch
// =============================================================================

/// What a mismatch is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Subject {
    /// A slot in one of the bins' ranges.
    Slot(u32),
    /// An entity, by id.
    Entity(usize),
    /// The number of drawn entities against the number of slots in use.
    DrawnCount,
}

/// One difference the check found.
#[derive(Debug)]
pub struct Mismatch {
    /// What differs.
    pub subject: Subject,
    /// Both sides of the difference.
    pub detail: String,
}

/// One entity's state without its slot number, which a rebuild may change.
#[derive(Debug, PartialEq)]
enum EntityView<'a> {
    Drawn(&'a BinKey, &'a ModelRows, &'a Aabb),
    InMissingBin(BinId),
    Undrawn(State),
}

// =============================================================================
// Free Functions
// =============================================================================

/// Finds each slot whose owner does not point back at it, then each entity
/// whose state, bin, matrix or box differs from a scene rebuilt from scratch.
pub fn find_mismatches(
    retained: &SceneData,
    world: &World,
    assets: &AssetManager,
) -> Vec<Mismatch> {
    let mut fresh = SceneData::new();
    fresh.sync(world, assets);
    let mut mismatches = retained.bookkeeping_mismatches();
    for index in 0..retained.entries.len().max(fresh.entries.len()) {
        let (retained_view, fresh_view) = (retained.view(index), fresh.view(index));
        if retained_view != fresh_view {
            mismatches.push(Mismatch {
                subject: Subject::Entity(index),
                detail: format!("retained {retained_view:?}, rebuilt {fresh_view:?}"),
            });
        }
    }
    mismatches
}

impl SceneData {
    /// Each range slot must be named by its owner's entry, and no other entry
    /// may claim a slot.
    fn bookkeeping_mismatches(&self) -> Vec<Mismatch> {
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
                        mismatches.push(Mismatch {
                            subject: Subject::Slot(slot),
                            detail: format!("in bin {bin_id}, but {entity:?} is {state:?}"),
                        });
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
            mismatches.push(Mismatch {
                subject: Subject::DrawnCount,
                detail: format!(
                    "{drawn_entries} drawn entries, {} slots in ranges",
                    self.drawn_count()
                ),
            });
        }
        mismatches
    }

    /// The generation and state of the entity with id `index`, if it has any.
    fn view(&self, index: usize) -> Option<(u32, EntityView<'_>)> {
        let entry = self.entries.get(index)?;
        let view = match entry.state {
            State::Vacant => return None,
            State::Drawn { bin, .. } if !self.bins.contains(bin) => EntityView::InMissingBin(bin),
            State::Drawn { bin, slot, .. } => EntityView::Drawn(
                &self.bins.get(bin).key,
                &self.matrices[slot as usize],
                &self.bounds[slot as usize],
            ),
            undrawn => EntityView::Undrawn(undrawn),
        };
        Some((entry.generation, view))
    }
}
