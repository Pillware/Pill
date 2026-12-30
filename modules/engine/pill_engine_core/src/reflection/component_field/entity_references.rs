//! Moves the entity references components hold from one handle to another.
//!
//! # Responsibilities
//!
//! - Rewrite every `Entity` field of every live component that names one
//!   handle so that it names another ([`World::replace_entity_references`]).
//!
//! # Design
//!
//! An entity that is destroyed and created again gets a new handle, because
//! its slot may have been given to another entity in the meantime. The fields
//! that named it still hold the old handle, which resolves to nothing. The
//! caller that brings the entity back knows both handles and moves the fields
//! here.
//!
//! The registered field layout says where the references are, so a component
//! without a layout is not reached. Neither is an entity stored inside a
//! `Vec` or a dynamic buffer of structs, because a layout describes a
//! container as one field.

// Current crate
use super::codec::ENTITY_REFERENCE_SIZE;
use super::is_entity_tag;
use crate::component::ComponentId;
use crate::component_registry::ComponentFieldDescriptor;
use crate::entity::Entity;
use crate::world::World;

impl World {
    /// Makes every component field that names `previous` name `assigned`.
    ///
    /// It covers single `Entity` fields and fixed arrays of them. A rewritten
    /// row counts as changed, so a `Changed<T>` system sees it on its next run.
    ///
    /// Returns how many references were rewritten.
    pub fn replace_entity_references(&mut self, previous: Entity, assigned: Entity) -> usize {
        // Step 1: find the byte offsets of the references in each component's
        // row, so the rows are read without consulting the layouts again.
        let reference_offsets_by_component: Vec<(ComponentId, Vec<usize>)> = self
            .component_field_layouts
            .iter()
            .map(|(component_id, layout)| {
                let reference_offsets = layout
                    .fields()
                    .iter()
                    .flat_map(collect_entity_reference_offsets)
                    .collect::<Vec<usize>>();
                (*component_id, reference_offsets)
            })
            .filter(|(_, reference_offsets)| !reference_offsets.is_empty())
            .collect();

        // Step 2: rewrite the matching references. The world tick is increased
        // first, so the stamp is newer than every system's last run.
        let current_tick = self.increment_change_tick();
        let mut replaced_reference_count = 0;
        for archetype in self.storage.archetypes.values_mut() {
            for (component_id, reference_offsets) in &reference_offsets_by_component {
                let Some(column) = archetype.component_storages.get_mut(*component_id) else {
                    continue;
                };
                let row_size = column.element_size();
                let (row_buffer, row_count, row_ticks) = column.raw_rows_and_ticks_mut();
                for (row, ticks) in row_ticks.iter_mut().enumerate().take(row_count) {
                    for reference_offset in reference_offsets {
                        if reference_offset + ENTITY_REFERENCE_SIZE > row_size {
                            continue;
                        }
                        // SAFETY: `row` is below the column's row count and the
                        // reference ends inside the row (checked above), so the
                        // pointer addresses an initialized `Entity`. The column
                        // is borrowed mutably, so nothing else reads or writes
                        // it. The unaligned access makes no claim about how a
                        // runtime component aligns its rows.
                        unsafe {
                            let reference = row_buffer
                                .add(row * row_size + reference_offset)
                                .cast::<Entity>();
                            if reference.read_unaligned() != previous {
                                continue;
                            }
                            reference.write_unaligned(assigned);
                        }
                        ticks.set_changed(current_tick);
                        replaced_reference_count += 1;
                    }
                }
            }
        }
        replaced_reference_count
    }
}

/// The row offset of every entity reference `descriptor` covers: one for an
/// `Entity` field, one per element for a fixed array of them, none otherwise.
fn collect_entity_reference_offsets(descriptor: &ComponentFieldDescriptor) -> Vec<usize> {
    if is_entity_tag(descriptor.type_tag) {
        return vec![descriptor.offset];
    }
    match descriptor.type_tag.strip_prefix("array:") {
        Some(element_tag) if is_entity_tag(element_tag) => (0..descriptor.element_count)
            .map(|element_index| descriptor.offset + element_index * ENTITY_REFERENCE_SIZE)
            .collect(),
        _ => Vec::new(),
    }
}
