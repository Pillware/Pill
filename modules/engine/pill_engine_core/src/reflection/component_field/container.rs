//! Reads and writes the contents of a component's text and list fields.
//!
//! # Responsibilities
//!
//! - [`ContainerField`]: the functions that reach the buffer of one container
//!   type, implemented for `Vec` and [`DynamicBuffer`].
//! - Record those functions and the shape of the elements for each list field
//!   of a component ([`World::record_container_field`]).
//! - Read a list field with all its elements
//!   ([`World::read_component_fields_in_full`]), and build a new container
//!   from a [`FieldValue`] for the write paths.
//!
//! # Design
//!
//! A component row is stored without its Rust type, so nothing here can name
//! the `T` of a `Vec<T>`. The registration code generated for the component
//! can, and it records functions compiled for that type. A `String` needs no
//! recorded functions, because its type is known.
//!
//! A write never edits the live container. It builds a complete new one in an
//! [`OwnedContainer`], swaps it with the one in the row and drops what came
//! out. A value that is refused halfway therefore leaves the row as it was,
//! and the old buffer is freed exactly once.

// Current crate
use super::codec::{decode_field, encode_field_write};
use super::image::ComponentImage;
use super::row::RowWriteTarget;
use super::{is_handle_tag, ComponentFieldError, FieldValue};
use crate::component::ComponentId;
use crate::component_registry::ComponentFieldDescriptor;
use crate::entity::Entity;
use crate::world::World;
use crate::DynamicBuffer;

// =============================================================================
// ContainerField
// =============================================================================

/// How many machine words a container's header has: a pointer, a length and a
/// capacity.
const HEADER_WORD_COUNT: usize = 3;

/// A container type whose fields can be read and written in full.
pub trait ContainerField: 'static {
    /// The functions that reach this container's buffer.
    const FUNCTIONS: ContainerFieldFunctions;
}

/// The functions that reach the buffer of one container type.
///
/// They are compiled for the type in the DLL that registers the component, so
/// every reload records them again.
#[derive(Clone, Copy, Debug)]
pub struct ContainerFieldFunctions {
    /// The size of one element in bytes.
    element_size: usize,
    /// The alignment of one element in bytes.
    element_alignment: usize,
    /// Whether an element owns something, so its bytes may not be copied.
    element_needs_drop: bool,
    /// Writes an empty container at the address, which holds no value yet.
    write_empty: unsafe fn(*mut u8),
    /// Resizes the container at the address, filling new elements with their
    /// default, and returns the address of the first element.
    resize: unsafe fn(*mut u8, usize) -> *mut u8,
    /// Returns the address of the first element and the element count.
    view: unsafe fn(*const u8) -> (*const u8, usize),
    /// Drops the container at the address.
    drop_in_place: unsafe fn(*mut u8),
}

/// Writes `C::default()` at `address`.
///
/// # Safety
///
/// `address` must be aligned for `C` and writable for its size.
unsafe fn write_empty<C: Default>(address: *mut u8) {
    // SAFETY: the caller guarantees an aligned, writable `C`.
    unsafe { address.cast::<C>().write(C::default()) }
}

/// Drops the `C` at `address`.
///
/// # Safety
///
/// `address` must hold a live `C` that nothing uses afterwards.
unsafe fn drop_container<C>(address: *mut u8) {
    // SAFETY: the caller guarantees a live `C` it gives up.
    unsafe { address.cast::<C>().drop_in_place() }
}

/// Resizes the `Vec<T>` at `address` and returns its first element's address.
///
/// # Safety
///
/// `address` must hold a live `Vec<T>` the caller may write.
unsafe fn resize_vec<T: Default + Clone>(address: *mut u8, element_count: usize) -> *mut u8 {
    // SAFETY: the caller guarantees exclusive access to a live `Vec<T>`.
    let elements = unsafe { &mut *address.cast::<Vec<T>>() };
    elements.resize(element_count, T::default());
    elements.as_mut_ptr().cast::<u8>()
}

/// Returns the first element's address and the length of the `Vec<T>` at
/// `address`.
///
/// # Safety
///
/// `address` must hold a live `Vec<T>`.
unsafe fn view_vec<T>(address: *const u8) -> (*const u8, usize) {
    // SAFETY: the caller guarantees a live `Vec<T>`.
    let elements = unsafe { &*address.cast::<Vec<T>>() };
    (elements.as_ptr().cast::<u8>(), elements.len())
}

/// Resizes the `DynamicBuffer<T>` at `address` and returns its first element's
/// address.
///
/// # Safety
///
/// `address` must hold a live `DynamicBuffer<T>` the caller may write.
unsafe fn resize_buffer<T: Default + Copy>(address: *mut u8, element_count: usize) -> *mut u8 {
    // SAFETY: the caller guarantees exclusive access to a live buffer.
    let elements = unsafe { &mut *address.cast::<DynamicBuffer<T>>() };
    elements.resize(element_count, T::default());
    elements.as_mut_ptr().cast::<u8>()
}

/// Returns the first element's address and the length of the
/// `DynamicBuffer<T>` at `address`.
///
/// # Safety
///
/// `address` must hold a live `DynamicBuffer<T>`.
unsafe fn view_buffer<T: Copy>(address: *const u8) -> (*const u8, usize) {
    // SAFETY: the caller guarantees a live buffer.
    let elements = unsafe { &*address.cast::<DynamicBuffer<T>>() };
    (elements.as_ptr().cast::<u8>(), elements.len())
}

impl<T: Default + Clone + 'static> ContainerField for Vec<T> {
    const FUNCTIONS: ContainerFieldFunctions = ContainerFieldFunctions {
        element_size: size_of::<T>(),
        element_alignment: align_of::<T>(),
        element_needs_drop: std::mem::needs_drop::<T>(),
        write_empty: write_empty::<Self>,
        resize: resize_vec::<T>,
        view: view_vec::<T>,
        drop_in_place: drop_container::<Self>,
    };
}

impl<T: Default + Copy + 'static> ContainerField for DynamicBuffer<T> {
    const FUNCTIONS: ContainerFieldFunctions = ContainerFieldFunctions {
        element_size: size_of::<T>(),
        element_alignment: align_of::<T>(),
        element_needs_drop: false,
        write_empty: write_empty::<Self>,
        resize: resize_buffer::<T>,
        view: view_buffer::<T>,
        drop_in_place: drop_container::<Self>,
    };
}

// =============================================================================
// ListElement
// =============================================================================

/// What one element of a list field is.
#[derive(Clone, Debug)]
pub enum ListElement {
    /// A single value: a scalar, a text, an enum, a handle or raw bytes. The
    /// descriptor covers the whole element.
    Value(ComponentFieldDescriptor),
    /// A struct with a known layout, as its leaf fields. Their offsets count
    /// from the start of the element.
    Struct(Vec<ComponentFieldDescriptor>),
}

/// One list field of a component: how to reach its buffer and what is in it.
#[derive(Clone, Debug)]
pub(crate) struct RecordedContainerField {
    /// The functions of the field's container type.
    functions: ContainerFieldFunctions,
    /// The shape of one element, or `None` when an element holds something the
    /// field layer cannot copy. Such a list is reported by its count alone.
    element: Option<ListElement>,
}

impl RecordedContainerField {
    /// The shape of one element, when it can be read.
    pub(super) fn element(&self) -> Option<&ListElement> {
        self.element.as_ref()
    }

    /// Calls `visit` with the address of each element of the container at
    /// `container_address`.
    ///
    /// # Safety
    ///
    /// `container_address` must hold a live container of the type this record
    /// was made for, which nothing else reads or writes meanwhile. `visit` may
    /// write an element's bytes only while they stay a valid element.
    pub(super) unsafe fn visit_elements(
        &self,
        container_address: *mut u8,
        mut visit: impl FnMut(*mut u8),
    ) {
        // SAFETY: the caller guarantees a live container of this type. A resize
        // to the current length changes nothing and yields a writable address.
        let (first_element, element_count) = unsafe {
            let (_, element_count) = (self.functions.view)(container_address);
            (
                (self.functions.resize)(container_address, element_count),
                element_count,
            )
        };
        for index in 0..element_count {
            // SAFETY: `index` is below the element count.
            visit(unsafe { first_element.add(index * self.functions.element_size) });
        }
    }
}

// =============================================================================
// OwnedContainer
// =============================================================================

/// A container that was built here and is not in any row yet.
///
/// It drops its contents unless [`Self::write_into`] gave them away.
pub(super) struct OwnedContainer {
    /// The container's own bytes. Machine words give it the alignment every
    /// container header has.
    header: [usize; HEADER_WORD_COUNT],
    /// Drops the container held in `header`.
    drop_in_place: unsafe fn(*mut u8),
}

impl OwnedContainer {
    /// The size of every container's header in bytes.
    pub(super) const SIZE: usize = HEADER_WORD_COUNT * size_of::<usize>();

    /// Holds `text` as a `String` container.
    fn from_text(text: &str) -> Self {
        let mut container = Self {
            header: [0; HEADER_WORD_COUNT],
            drop_in_place: drop_container::<String>,
        };
        // SAFETY: a `String` is three words, which `header` has room and
        // alignment for, and `header` holds no value yet.
        unsafe {
            container.address().cast::<String>().write(text.to_owned());
        }
        container
    }

    /// Holds an empty container of the type `functions` belong to.
    fn build_empty(functions: &ContainerFieldFunctions) -> Self {
        let mut container = Self {
            header: [0; HEADER_WORD_COUNT],
            drop_in_place: functions.drop_in_place,
        };
        // SAFETY: a `Vec` and a `DynamicBuffer` are three words, which
        // `header` has room and alignment for, and it holds no value yet.
        unsafe { (functions.write_empty)(container.address()) };
        container
    }

    /// The address of the container.
    fn address(&mut self) -> *mut u8 {
        self.header.as_mut_ptr().cast::<u8>()
    }

    /// Moves the container into `field_bytes`, which are [`Self::SIZE`] bytes
    /// of a component that is about to become a row. That row owns the buffer
    /// from here on.
    pub(super) fn write_into(self, field_bytes: &mut [u8]) {
        debug_assert_eq!(field_bytes.len(), Self::SIZE);
        for (word, target) in self
            .header
            .iter()
            .zip(field_bytes.chunks_exact_mut(size_of::<usize>()))
        {
            target.copy_from_slice(&word.to_ne_bytes());
        }
        std::mem::forget(self);
    }
}

impl Drop for OwnedContainer {
    fn drop(&mut self) {
        let address = self.address();
        // SAFETY: `header` holds a live container of the type the function was
        // made for, and it is not used after this.
        unsafe { (self.drop_in_place)(address) }
    }
}

// =============================================================================
// World - Recording
// =============================================================================

impl World {
    /// Records how to reach the list field `field_name` of a component, whose
    /// type is `C`.
    ///
    /// The derive calls it for every `Vec` and `DynamicBuffer` field, after
    /// the component's layout is registered and while the nested layouts of
    /// its DLL can still be looked up. A list field without a record is still
    /// listed with its count, but its elements are out of reach.
    pub fn record_container_field<C: ContainerField>(
        &mut self,
        component_id: ComponentId,
        field_name: &'static str,
    ) {
        let Some(element_tag) = self
            .component_field_layout(component_id)
            .and_then(|layout| layout.iter().find(|field| field.name == field_name))
            .and_then(|field| find_element_tag(field.type_tag))
        else {
            return;
        };
        let element = self.describe_list_element(&C::FUNCTIONS, element_tag);
        self.container_fields
            .entry(component_id)
            .or_default()
            .insert(
                field_name.to_owned(),
                RecordedContainerField {
                    functions: C::FUNCTIONS,
                    element,
                },
            );
    }

    /// The shape of an element tagged `element_tag`, or `None` when copying it
    /// would copy something the element owns.
    fn describe_list_element(
        &self,
        functions: &ContainerFieldFunctions,
        element_tag: &'static str,
    ) -> Option<ListElement> {
        let mut descriptor = ComponentFieldDescriptor {
            name: "element",
            type_tag: element_tag,
            offset: 0,
            size: functions.element_size,
            align: functions.element_alignment,
            element_count: 0,
            decorators: std::borrow::Cow::Borrowed(&[]),
        };
        if element_tag == "string" {
            return Some(ListElement::Value(descriptor));
        }
        if functions.element_needs_drop {
            return None;
        }
        if !is_handle_tag(element_tag) {
            if let Some(enum_tag) = self.resolve_enum_tag(&descriptor) {
                descriptor.type_tag = enum_tag;
            } else if let Some(leaf_fields) = self.expand_struct_layout(element_tag) {
                return Some(ListElement::Struct(leaf_fields));
            }
        }
        Some(ListElement::Value(descriptor))
    }

    /// The shape of the elements of a component's list field, or `None` when
    /// the field is not a list or its elements cannot be read.
    #[must_use]
    pub fn list_element(
        &self,
        component_id: ComponentId,
        field_name: &str,
    ) -> Option<&ListElement> {
        self.container_fields
            .get(&component_id)?
            .get(field_name)?
            .element
            .as_ref()
    }
}

// =============================================================================
// World - Reads
// =============================================================================

impl World {
    /// [`Self::read_component_field`], with a list field read element by
    /// element.
    ///
    /// Such a field comes back as [`FieldValue::Elements`]. A list whose
    /// elements cannot be read stays a [`FieldValue::List`], which no write
    /// accepts, so a caller that must not lose data can tell the two apart.
    ///
    /// # Errors
    ///
    /// As [`Self::read_component_field`].
    pub fn read_component_field_in_full(
        &self,
        entity: Entity,
        component_name: &str,
        field_name: &str,
    ) -> Result<FieldValue, ComponentFieldError> {
        let field_value = self.read_component_field(entity, component_name, field_name)?;
        Ok(self
            .read_list_elements(entity, component_name, field_name, &field_value)
            .map_or(field_value, FieldValue::Elements))
    }

    /// [`Self::read_component_fields`], with every list field read element by
    /// element, as [`Self::read_component_field_in_full`] does.
    ///
    /// # Errors
    ///
    /// As [`Self::read_component_fields`].
    pub fn read_component_fields_in_full(
        &self,
        entity: Entity,
        component_name: &str,
    ) -> Result<Vec<FieldValue>, ComponentFieldError> {
        let mut field_values = self.read_component_fields(entity, component_name)?;
        let layout = self
            .resolve_entity_component_id(entity, component_name)
            .and_then(|component_id| self.component_field_layout(component_id))
            .unwrap_or_default();
        for (descriptor, field_value) in layout.iter().zip(&mut field_values) {
            if let Some(elements) =
                self.read_list_elements(entity, component_name, descriptor.name, field_value)
            {
                *field_value = FieldValue::Elements(elements);
            }
        }
        Ok(field_values)
    }

    /// The elements of the list field `counted_value` was read from. Returns
    /// `None` for a value that is not a list, and for a list whose elements
    /// cannot be read.
    fn read_list_elements(
        &self,
        entity: Entity,
        component_name: &str,
        field_name: &str,
        counted_value: &FieldValue,
    ) -> Option<Vec<FieldValue>> {
        // Step 1: find the field's record and its live address. A list's
        // buffer is reached through the row itself, not through a copy of it.
        if !matches!(counted_value, FieldValue::List { .. }) {
            return None;
        }
        let component_id = self.resolve_entity_component_id(entity, component_name)?;
        if !component_id.is_native_storage() {
            return None;
        }
        let container = self.container_fields.get(&component_id)?.get(field_name)?;
        let element = container.element.as_ref()?;
        let field_offset = self
            .component_field_layout(component_id)?
            .iter()
            .find(|field| field.name == field_name)?
            .offset;
        let (archetype_id, row) = self.entity_row_location(entity)?;
        let column = self
            .storage
            .archetypes
            .get(&archetype_id)?
            .component_storages
            .get(component_id)?;
        if row >= column.len() {
            return None;
        }

        // Step 2: view the buffer as bytes.
        // SAFETY: `row` is inside the column, so the address is that of a live
        // component, and the recorded functions were made for the type of the
        // field at this offset. The shared borrow of the world keeps the
        // container unchanged while the elements are read.
        let element_bytes = unsafe {
            let container_address = column
                .raw_ptr()
                .add(row * column.element_size() + field_offset);
            let (first_element, element_count) = (container.functions.view)(container_address);
            if element_count == 0 || container.functions.element_size == 0 {
                return Some(Vec::new());
            }
            std::slice::from_raw_parts(
                first_element,
                element_count * container.functions.element_size,
            )
        };

        // Step 3: decode the elements one by one.
        let asset_type = self.asset_field_type(component_id, field_name);
        Some(
            element_bytes
                .chunks_exact(container.functions.element_size)
                .map(|bytes| match element {
                    ListElement::Value(descriptor) => {
                        decode_field(bytes, descriptor).with_asset_type(asset_type)
                    }
                    ListElement::Struct(leaf_fields) => FieldValue::Struct(
                        leaf_fields
                            .iter()
                            .map(|leaf| (leaf.name.to_owned(), decode_field(bytes, leaf)))
                            .collect(),
                    ),
                })
                .collect(),
        )
    }
}

// =============================================================================
// World - Writes
// =============================================================================

impl World {
    /// Builds the container a text or list field should hold.
    ///
    /// # Errors
    ///
    /// Returns [`ComponentFieldError::TypeMismatch`] when the value is not a
    /// text or not a list, and when an element does not have the shape of the
    /// field's elements. Returns [`ComponentFieldError::FieldNotFound`] when a
    /// struct element names a field its type does not have. Returns
    /// [`ComponentFieldError::UnsupportedField`] when the elements are out of
    /// reach. An element's own value is refused the way a field's value is.
    pub(super) fn build_container(
        &self,
        component_id: ComponentId,
        descriptor: &ComponentFieldDescriptor,
        field_value: &FieldValue,
    ) -> Result<OwnedContainer, ComponentFieldError> {
        let field_name = descriptor.name;
        let build_type_mismatch = |found: &FieldValue| ComponentFieldError::TypeMismatch {
            field: field_name.to_owned(),
            expected: descriptor.type_tag,
            found: found.variant_tag(),
        };
        // Step 1: a text is a whole value of its own.
        if descriptor.type_tag == "string" {
            return match field_value {
                FieldValue::Text(text) => Ok(OwnedContainer::from_text(text)),
                _ => Err(build_type_mismatch(field_value)),
            };
        }
        // Step 2: a list needs its recorded functions and element shape.
        let out_of_reach = ComponentFieldError::UnsupportedField {
            field: field_name.to_owned(),
            reason: "the list's elements cannot be reached; only its length is known",
        };
        let recorded_field = self
            .container_fields
            .get(&component_id)
            .and_then(|fields| fields.get(field_name));
        let Some(RecordedContainerField {
            functions,
            element: Some(element),
        }) = recorded_field
        else {
            return Err(out_of_reach);
        };
        let FieldValue::Elements(elements) = field_value else {
            return Err(build_type_mismatch(field_value));
        };
        let mut container = OwnedContainer::build_empty(functions);
        // SAFETY: the container was just made by the same functions, and
        // nothing else can reach it.
        let first_element = unsafe { (functions.resize)(container.address(), elements.len()) };

        // Step 3: write each element over its default value. A field a struct
        // element leaves out keeps that default.
        for (index, element_value) in elements.iter().enumerate() {
            // SAFETY: the buffer holds `elements.len()` elements, and `index`
            // is below that.
            let element_address = unsafe { first_element.add(index * functions.element_size) };
            match (element, element_value) {
                (ListElement::Value(element_descriptor), FieldValue::Text(text))
                    if element_descriptor.type_tag == "string" =>
                {
                    // SAFETY: the element is a live, empty `String` in a buffer
                    // only this function can reach.
                    unsafe { (*element_address.cast::<String>()).push_str(text) };
                }
                (ListElement::Value(element_descriptor), _) => {
                    self.check_asset_type(component_id, field_name, element_value)?;
                    // SAFETY: the address is that of a live element, and its
                    // type owns nothing, because a list of owning elements
                    // records no shape.
                    unsafe {
                        write_element_field(
                            element_address,
                            functions.element_size,
                            element_descriptor,
                            field_name,
                            element_value,
                        )?;
                    }
                }
                (ListElement::Struct(leaf_fields), FieldValue::Struct(leaf_values)) => {
                    for (leaf_name, leaf_value) in leaf_values {
                        let leaf = leaf_fields
                            .iter()
                            .find(|leaf| leaf.name == leaf_name)
                            .ok_or_else(|| ComponentFieldError::FieldNotFound {
                                component: descriptor.type_tag.to_owned(),
                                field: leaf_name.clone(),
                            })?;
                        // SAFETY: as above.
                        unsafe {
                            write_element_field(
                                element_address,
                                functions.element_size,
                                leaf,
                                field_name,
                                leaf_value,
                            )?;
                        }
                    }
                }
                (ListElement::Struct(_), _) => return Err(build_type_mismatch(element_value)),
            }
        }
        Ok(container)
    }

    /// Swaps `container` with the one in a live row, and drops the old one.
    ///
    /// # Errors
    ///
    /// Returns [`ComponentFieldError::UnsupportedField`] when the row belongs
    /// to a runtime component, whose rows hold no Rust value, or when the
    /// field does not have a container's size. A column or row that has gone
    /// missing is reported as [`Self::apply_row_write`] reports it.
    pub(super) fn replace_container(
        &mut self,
        target: &RowWriteTarget<'_>,
        descriptor: &ComponentFieldDescriptor,
        mut container: OwnedContainer,
    ) -> Result<(), ComponentFieldError> {
        let container_size = size_of_val(&container.header);
        let column = self.row_column_mut(
            target.archetype_id,
            target.row,
            target.component_id,
            target.component_name,
        )?;
        let row_size = column.element_size();
        if !target.component_id.is_native_storage()
            || descriptor.size != container_size
            || descriptor.offset + container_size > row_size
        {
            return Err(ComponentFieldError::UnsupportedField {
                field: target.field_name.to_owned(),
                reason: "the field does not hold a Rust container",
            });
        }
        // SAFETY: the lookup checked the row, and the field ends inside it
        // (checked above), so the address is that of the live container the
        // layout describes. The column is borrowed mutably, so nothing else
        // reads it. The swap leaves the old container in `container`, whose
        // drop frees it once.
        unsafe {
            let field_address = column
                .as_mut_ptr()
                .add(target.row * row_size + descriptor.offset);
            std::ptr::swap_nonoverlapping(container.address(), field_address, container_size);
        }
        Ok(())
    }

    /// Adds the text or list field `descriptor` to a component image, holding
    /// `field_value`, or empty when no value was given for it.
    ///
    /// # Errors
    ///
    /// As [`Self::build_container`], and
    /// [`ComponentFieldError::UnsupportedField`] when no empty container of
    /// the field's type can be made or the field does not fit the image.
    pub(super) fn add_container_to_image(
        &self,
        descriptor: &ComponentFieldDescriptor,
        field_value: Option<&FieldValue>,
        component_image: &mut ComponentImage,
    ) -> Result<(), ComponentFieldError> {
        let component_id = component_image.component_id();
        let build_refusal = |reason| ComponentFieldError::UnsupportedField {
            field: descriptor.name.to_owned(),
            reason,
        };
        let container = match field_value {
            Some(field_value) => self.build_container(component_id, descriptor, field_value)?,
            None if descriptor.type_tag == "string" => OwnedContainer::from_text(""),
            None => {
                let recorded_field = self
                    .container_fields
                    .get(&component_id)
                    .and_then(|fields| fields.get(descriptor.name))
                    .ok_or_else(|| {
                        build_refusal("the list's type cannot be built from field values")
                    })?;
                OwnedContainer::build_empty(&recorded_field.functions)
            }
        };
        if descriptor.size == OwnedContainer::SIZE
            && component_image.add_container(descriptor.offset, container)
        {
            Ok(())
        } else {
            Err(build_refusal("the field does not hold a Rust container"))
        }
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// The tag of a list field's elements, or `None` for any other field.
fn find_element_tag(type_tag: &'static str) -> Option<&'static str> {
    type_tag
        .strip_prefix("vec:")
        .or_else(|| type_tag.strip_prefix("dynbuf:"))
}

/// Writes one value into the list element at `element_address`.
///
/// # Errors
///
/// As [`encode_field_write`], and [`ComponentFieldError::UnsupportedField`]
/// when the value ends past the element.
///
/// # Safety
///
/// `element_address` must be that of a live element of `element_size` bytes
/// that the caller may write, and the element must own nothing.
unsafe fn write_element_field(
    element_address: *mut u8,
    element_size: usize,
    descriptor: &ComponentFieldDescriptor,
    field_name: &str,
    field_value: &FieldValue,
) -> Result<(), ComponentFieldError> {
    let field_write = encode_field_write(descriptor, field_name, field_value)?;
    if field_write.row_offset + field_write.bytes.len() > element_size {
        return Err(ComponentFieldError::UnsupportedField {
            field: field_name.to_owned(),
            reason: "write extends past the list element",
        });
    }
    // SAFETY: the caller guarantees a writable element, and the value ends
    // inside it (checked above).
    unsafe {
        std::ptr::copy_nonoverlapping(
            field_write.bytes.as_ptr(),
            element_address.add(field_write.row_offset),
            field_write.bytes.len(),
        );
    }
    Ok(())
}
