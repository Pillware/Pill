//! A component value built from field values, before it is in any row.
//!
//! # Responsibilities
//!
//! - [`ComponentImage`]: the plain bytes of a component together with the text
//!   and list containers that belong in it.
//! - Hand the whole value to a storage column in one move, so each buffer has
//!   one owner at every moment.
//!
//! # Design
//!
//! The containers stay beside the bytes until the row is written. An image
//! that is thrown away therefore frees them, and a row that took them over
//! frees them with the component.
//!
//! A component can own data the field layer knows nothing about, such as a
//! map. Its bytes would then not be a valid value, so only an image whose
//! registration listed every owner ([`World::record_unbuildable_fields`]) is
//! written into a column whose rows own something.

// Current crate
use super::container::OwnedContainer;
use crate::archetype::ComponentColumns;
use crate::commands::ComponentAdder;
use crate::component::ComponentId;
use crate::error::WorldError;
use crate::world::World;

// =============================================================================
// ComponentImage
// =============================================================================

/// One component value that waits to be attached to an entity.
///
/// It is a [`ComponentAdder`], so a native component is attached by queueing
/// the image itself. A runtime component is attached from its bytes
/// ([`Self::into_plain_bytes`]).
pub struct ComponentImage {
    /// The component the value belongs to.
    component_id: ComponentId,
    /// The component's bytes. A field in `containers` is not valid here yet.
    bytes: Vec<u8>,
    /// Each text and list field, by its offset in the component.
    containers: Vec<(usize, OwnedContainer)>,
    /// Whether `containers` is known to hold everything the component owns.
    owners_are_known: bool,
}

impl ComponentImage {
    /// An image of `component_id` that starts from `bytes`.
    pub(super) fn new(component_id: ComponentId, bytes: Vec<u8>, owners_are_known: bool) -> Self {
        Self {
            component_id,
            bytes,
            containers: Vec::new(),
            owners_are_known,
        }
    }

    /// The bytes outside the text and list fields, for plain writes.
    pub(super) fn bytes_mut(&mut self) -> &mut [u8] {
        &mut self.bytes
    }

    /// Adds the container of the field at `offset`. Returns whether it fits
    /// inside the component; an image that refused it is unchanged.
    pub(super) fn add_container(&mut self, offset: usize, container: OwnedContainer) -> bool {
        if offset + OwnedContainer::SIZE > self.bytes.len() {
            return false;
        }
        self.containers.push((offset, container));
        true
    }

    /// The component this image is a value of.
    #[must_use]
    pub fn component_id(&self) -> ComponentId {
        self.component_id
    }

    /// The component's plain bytes. The text and list fields are dropped and
    /// their bytes mean nothing, so this suits only a component without them,
    /// which every runtime component is.
    #[must_use]
    pub fn into_plain_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

impl ComponentAdder for ComponentImage {
    fn component_id(&self) -> ComponentId {
        self.component_id
    }

    /// Moves the value into the column of its component.
    ///
    /// # Panics
    ///
    /// Panics when the archetype has no column for the component, which means
    /// the queued id and the archetype's columns disagree.
    fn add_component_to_storage(
        mut self: Box<Self>,
        columns: &mut ComponentColumns,
    ) -> Result<(), WorldError> {
        let column = columns
            .get_mut(self.component_id)
            .expect("native column must exist for a registered component");
        // The column itself refuses plain bytes when its rows own something.
        if !self.owners_are_known {
            return column.push_bytes(&self.bytes);
        }
        // Everything that can fail happens before a container is given away.
        if self.bytes.len() != column.element_size() {
            return Err(WorldError::DescriptorSizeMismatch);
        }
        column.reserve_row()?;
        for (offset, container) in std::mem::take(&mut self.containers) {
            container.write_into(&mut self.bytes[offset..offset + OwnedContainer::SIZE]);
        }
        // SAFETY: the bytes are a complete value of the component: the plain
        // fields were checked against its layout, and each field that owns
        // something was just written with a live container that nothing else
        // holds. The bytes are not read as a value again.
        unsafe { column.push_owned_bytes(&self.bytes) }
    }
}

// =============================================================================
// World
// =============================================================================

impl World {
    /// Records the fields of a component that own data and are neither a text
    /// nor a list, so no value for them can be built from field values.
    ///
    /// The derive calls it for every component, with an empty list for most.
    /// The call itself is what allows a component that owns text or lists to
    /// be attached from field values. A component registered without it is
    /// attached that way only while it is plain data.
    pub fn record_unbuildable_fields(
        &mut self,
        component_id: ComponentId,
        field_names: Vec<&'static str>,
    ) {
        self.unbuildable_fields.insert(
            component_id,
            field_names.into_iter().map(str::to_owned).collect(),
        );
    }
}
