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
//! The registered field layout says where the references of a row are, and the
//! record of a list field says where they are in each element. A component
//! without a layout is not reached, and neither is a list whose elements the
//! field layer cannot read.

// Current crate
use super::codec::ENTITY_REFERENCE_SIZE;
use super::{is_entity_tag, ListElement, RecordedContainerField};
use crate::component::ComponentId;
use crate::component_registry::ComponentFieldDescriptor;
use crate::entity::Entity;
use crate::world::World;

/// Where the entity references of one component are.
struct ComponentReferences {
    /// The component.
    component_id: ComponentId,
    /// The byte offset of each reference stored in the row itself.
    row_offsets: Vec<usize>,
    /// The lists that hold references.
    lists: Vec<ListReferences>,
}

/// Where the entity references of one list field are.
struct ListReferences {
    /// The byte offset of the list in its row.
    field_offset: usize,
    /// How the list's elements are reached.
    container: RecordedContainerField,
    /// The byte offset of each reference in one element.
    element_offsets: Vec<usize>,
}

impl World {
    /// Makes every component field that names `previous` name `assigned`.
    ///
    /// It covers single `Entity` fields, fixed arrays of them, and lists of
    /// structs that hold them. A rewritten row counts as
    /// changed, so a `Changed<T>` system sees it on its next run.
    ///
    /// Returns how many references were rewritten.
    pub fn replace_entity_references(&mut self, previous: Entity, assigned: Entity) -> usize {
        // Step 1: find where each component's references are, so the rows are
        // read without consulting the layouts again.
        let references_by_component: Vec<ComponentReferences> = self
            .component_field_layouts
            .iter()
            .map(|(component_id, layout)| ComponentReferences {
                component_id: *component_id,
                row_offsets: layout
                    .fields()
                    .iter()
                    .flat_map(collect_entity_reference_offsets)
                    .collect(),
                lists: self.collect_list_references(*component_id, layout.fields()),
            })
            .filter(|references| !references.row_offsets.is_empty() || !references.lists.is_empty())
            .collect();

        // Step 2: rewrite the matching references. The world tick is increased
        // first, so the stamp is newer than every system's last run.
        let current_tick = self.increment_change_tick();
        let mut replaced_reference_count = 0;
        for archetype in self.storage.archetypes.values_mut() {
            for references in &references_by_component {
                let Some(column) = archetype
                    .component_storages
                    .get_mut(references.component_id)
                else {
                    continue;
                };
                let row_size = column.element_size();
                let (row_buffer, row_count, row_ticks) = column.raw_rows_and_ticks_mut();
                for (row, ticks) in row_ticks.iter_mut().enumerate().take(row_count) {
                    let mut row_reference_count = 0;
                    for row_offset in &references.row_offsets {
                        if row_offset + ENTITY_REFERENCE_SIZE > row_size {
                            continue;
                        }
                        // SAFETY: `row` is below the column's row count and the
                        // reference ends inside the row (checked above), so the
                        // pointer addresses an initialized `Entity`. The column
                        // is borrowed mutably, so nothing else reads or writes
                        // it.
                        row_reference_count += usize::from(unsafe {
                            replace_reference_at(
                                row_buffer.add(row * row_size + row_offset),
                                previous,
                                assigned,
                            )
                        });
                    }
                    for list in &references.lists {
                        // SAFETY: only a native component records its lists, so
                        // the row holds a live value whose layout puts this
                        // list at `field_offset`. The column is borrowed
                        // mutably. Each offset is that of an `Entity` inside
                        // one element, and any `Entity` is valid there.
                        unsafe {
                            list.container.visit_elements(
                                row_buffer.add(row * row_size + list.field_offset),
                                |element_address| {
                                    for element_offset in &list.element_offsets {
                                        row_reference_count += usize::from(replace_reference_at(
                                            element_address.add(*element_offset),
                                            previous,
                                            assigned,
                                        ));
                                    }
                                },
                            );
                        }
                    }
                    if row_reference_count > 0 {
                        ticks.set_changed(current_tick);
                        replaced_reference_count += row_reference_count;
                    }
                }
            }
        }
        replaced_reference_count
    }

    /// The list fields of a component that hold entity references.
    fn collect_list_references(
        &self,
        component_id: ComponentId,
        layout: &[ComponentFieldDescriptor],
    ) -> Vec<ListReferences> {
        let Some(containers) = self
            .container_fields
            .get(&component_id)
            .filter(|_| component_id.is_native_storage())
        else {
            return Vec::new();
        };
        layout
            .iter()
            .filter_map(|descriptor| {
                let container = containers.get(descriptor.name)?;
                let element_offsets: Vec<usize> = match container.element()? {
                    ListElement::Value(element_descriptor) => {
                        collect_entity_reference_offsets(element_descriptor)
                    }
                    ListElement::Struct(leaf_fields) => leaf_fields
                        .iter()
                        .flat_map(collect_entity_reference_offsets)
                        .collect(),
                };
                (!element_offsets.is_empty()).then(|| ListReferences {
                    field_offset: descriptor.offset,
                    container: container.clone(),
                    element_offsets,
                })
            })
            .collect()
    }
}

/// Makes the reference at `address` name `assigned` when it names `previous`,
/// and returns whether it did.
///
/// # Safety
///
/// `address` must hold an initialized `Entity` that the caller may write. It
/// need not be aligned, because a runtime component's rows may not be.
unsafe fn replace_reference_at(address: *mut u8, previous: Entity, assigned: Entity) -> bool {
    let reference = address.cast::<Entity>();
    // SAFETY: the caller guarantees an initialized, writable `Entity`.
    unsafe {
        if reference.read_unaligned() != previous {
            return false;
        }
        reference.write_unaligned(assigned);
    }
    true
}

/// The offset of every entity reference `descriptor` covers: one for an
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
