//! How one component field's value is stored in a text document.
//!
//! # Responsibilities
//!
//! - [`encode_field_value`]: a [`FieldValue`] as JSON, with references in
//!   their saved form.
//! - [`decode_field_value`]: JSON back into the value a field takes.
//! - [`SavedReferenceReader`]: what a saved reference means where the document
//!   is read, which the caller decides.
//!
//! # Design
//!
//! The field's type tag decides how a value is read, never the document. So a
//! document cannot bring in a kind of value the component does not have, and a
//! value of the wrong shape is refused with a reason.
//!
//! A list is a JSON array. A struct in a list is an object that names each of
//! its fields, so a scene survives a struct whose fields were reordered or
//! grew a new one.

// Standard library
use std::fmt::Write as _;

// Current crate
use crate::asset::AssetManager;
use crate::asset_import_registry::ImportRegistry;
use crate::component_field::{
    is_handle_tag, parse_enum_tag, EnumFieldTag, FieldValue, ListElement,
};
use crate::component_registry::ComponentFieldDescriptor;
use crate::entity::{Entity, EntityId};
use crate::saved_references::{saved_reference, SavedAssetReference, SavedReference};
use crate::world::World;

// =============================================================================
// SavedReferenceReader
// =============================================================================

/// What the references of a document mean to the code that reads it.
pub trait SavedReferenceReader {
    /// The field value for a saved asset reference.
    fn read_asset(&mut self, saved_asset_reference: &SavedAssetReference) -> FieldValue;

    /// The field value for a saved entity reference.
    fn read_entity(&mut self, saved_id: EntityId) -> FieldValue;

    /// Called with the reason when part of a value is left out while the rest
    /// of it is kept.
    fn report_partial_loss(&mut self, reason: String);
}

// =============================================================================
// Writing
// =============================================================================

/// Returns one field value the way a document stores it, or `None` when it has
/// no saved form: NaN and the infinities, which JSON cannot hold, a set
/// reference the writer cannot name, and a list known by its length alone.
///
/// One such value inside an array or a list leaves the whole field out, so a
/// document never holds a list with a gap in it.
pub fn encode_field_value(
    world: &World,
    assets: &AssetManager,
    registry: &ImportRegistry,
    field_value: &FieldValue,
) -> Option<serde_json::Value> {
    /// Returns `number` as a JSON number, or `None` for NaN and the infinities.
    fn build_json_number(number: f64) -> Option<serde_json::Value> {
        serde_json::Number::from_f64(number).map(serde_json::Value::Number)
    }
    match field_value {
        FieldValue::F32(value) => build_json_number(f64::from(*value)),
        FieldValue::F64(value) => build_json_number(*value),
        FieldValue::I8(value) => Some(serde_json::json!(value)),
        FieldValue::I16(value) => Some(serde_json::json!(value)),
        FieldValue::I32(value) => Some(serde_json::json!(value)),
        FieldValue::I64(value) => Some(serde_json::json!(value)),
        FieldValue::U8(value) => Some(serde_json::json!(value)),
        FieldValue::U16(value) => Some(serde_json::json!(value)),
        FieldValue::U32(value) => Some(serde_json::json!(value)),
        FieldValue::U64(value) => Some(serde_json::json!(value)),
        FieldValue::Usize(value) => Some(serde_json::json!(value)),
        FieldValue::Isize(value) => Some(serde_json::json!(value)),
        FieldValue::Bool(value) => Some(serde_json::json!(value)),
        FieldValue::Array(elements) | FieldValue::Elements(elements) => {
            let mut encoded_elements = Vec::with_capacity(elements.len());
            for element in elements {
                encoded_elements.push(encode_field_value(world, assets, registry, element)?);
            }
            Some(serde_json::Value::Array(encoded_elements))
        }
        // An enum is saved as its variant's name, so a document survives a
        // reordering of the declaration. A discriminant no variant declares
        // is kept as its number rather than lost.
        FieldValue::Enum { discriminant, .. } => Some(match field_value.enum_variant_name() {
            Some(variant_name) => serde_json::json!(variant_name),
            None => serde_json::json!(discriminant),
        }),
        FieldValue::Opaque { type_tag, bytes } => Some(serde_json::json!({
            "opaque": format_hex(bytes),
            "tag": type_tag,
        })),
        FieldValue::Text(text) => Some(serde_json::json!(text)),
        FieldValue::Struct(fields) => {
            let mut encoded_fields = serde_json::Map::new();
            for (field_name, struct_field_value) in fields {
                encoded_fields.insert(
                    field_name.clone(),
                    encode_field_value(world, assets, registry, struct_field_value)?,
                );
            }
            Some(serde_json::Value::Object(encoded_fields))
        }
        FieldValue::List { .. } => None,
        FieldValue::Asset { .. } | FieldValue::Entity { .. } => {
            match saved_reference(world, assets, registry, field_value) {
                Some(SavedReference::Asset(reference)) => serde_json::to_value(reference).ok(),
                Some(SavedReference::Entity(id)) => Some(serde_json::json!(id.to_string())),
                // An unset reference is written as `null`, and a load reads
                // that back as the cleared value. A set reference the writer
                // cannot name (an asset with no guid) is left out, and the
                // caller reports the loss.
                None if !is_set_reference(field_value) => Some(serde_json::Value::Null),
                None => None,
            }
        }
    }
}

/// Returns whether `field_value` names an asset or an entity. Only the two
/// reference variants can.
fn is_set_reference(field_value: &FieldValue) -> bool {
    match field_value {
        FieldValue::Asset { .. } | FieldValue::Entity { .. } => !field_value.references_nothing(),
        _ => false,
    }
}

/// Returns `bytes` as lowercase hex, the form an opaque payload is written in.
fn format_hex(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        // Writing into a `String` cannot fail.
        let _ = write!(text, "{byte:02x}");
    }
    text
}

/// Returns the bytes `text` spells as hex, or `None` when it is not hex.
fn parse_hex(text: &str) -> Option<Vec<u8>> {
    let digits = text.as_bytes();
    if !digits.len().is_multiple_of(2) {
        return None;
    }
    let mut bytes = Vec::with_capacity(digits.len() / 2);
    for pair in digits.as_chunks::<2>().0 {
        let pair_text = std::str::from_utf8(pair).ok()?;
        bytes.push(u8::from_str_radix(pair_text, 16).ok()?);
    }
    Some(bytes)
}

// =============================================================================
// Reading
// =============================================================================

/// Reads a document value into the value of a field tagged `type_tag`.
///
/// `list_element` is the shape of the field's elements
/// ([`World::list_element`]), needed only for a list field. A struct field the
/// document names but the element does not have is reported and left out.
///
/// # Errors
///
/// Returns the reason when the value does not have the field's shape, when a
/// number does not fit the field's type, when an enum has no such variant, and
/// when the elements of a list field are unknown.
pub fn decode_field_value(
    type_tag: &'static str,
    list_element: Option<&ListElement>,
    document_value: &serde_json::Value,
    references: &mut dyn SavedReferenceReader,
) -> Result<FieldValue, String> {
    let read_elements = || {
        document_value
            .as_array()
            .ok_or_else(|| "does not read".to_owned())
    };
    if let Some(element_tag) = type_tag.strip_prefix("array:") {
        // The element tag is the tail of the field's own `'static` tag, so the
        // same decoder works for every element.
        return read_elements()?
            .iter()
            .map(|element| decode_field_value(element_tag, None, element, references))
            .collect::<Result<_, _>>()
            .map(FieldValue::Array);
    }
    if type_tag.starts_with("vec:") || type_tag.starts_with("dynbuf:") {
        let list_element =
            list_element.ok_or_else(|| "is a list whose elements cannot be written".to_owned())?;
        return read_elements()?
            .iter()
            .map(|element| match list_element {
                ListElement::Value(descriptor) => {
                    decode_field_value(descriptor.type_tag, None, element, references)
                }
                ListElement::Struct(leaf_fields) => {
                    decode_struct_element(leaf_fields, element, references)
                }
            })
            .collect::<Result<_, _>>()
            .map(FieldValue::Elements);
    }
    Ok(match decode_single_value(type_tag, document_value)? {
        DecodedValue::Plain(field_value) => field_value,
        DecodedValue::Asset(saved_asset_reference) => references.read_asset(&saved_asset_reference),
        DecodedValue::Entity(saved_id) => references.read_entity(saved_id),
        DecodedValue::Cleared => build_cleared_reference(type_tag),
    })
}

/// Reads one struct of a list from the object that names its fields.
///
/// # Errors
///
/// As [`decode_field_value`], for any of the fields.
fn decode_struct_element(
    leaf_fields: &[ComponentFieldDescriptor],
    document_value: &serde_json::Value,
    references: &mut dyn SavedReferenceReader,
) -> Result<FieldValue, String> {
    let stored_fields = document_value
        .as_object()
        .ok_or_else(|| "does not read".to_owned())?;
    let mut field_values = Vec::with_capacity(stored_fields.len());
    for (field_name, stored_value) in stored_fields {
        let Some(leaf) = leaf_fields.iter().find(|leaf| leaf.name == field_name) else {
            references.report_partial_loss(format!("has no element field `{field_name}`"));
            continue;
        };
        let field_value = decode_field_value(leaf.type_tag, None, stored_value, references)
            .map_err(|reason| format!("element field `{field_name}` {reason}"))?;
        field_values.push((field_name.clone(), field_value));
    }
    Ok(FieldValue::Struct(field_values))
}

/// What one document value means for the field it is written into.
enum DecodedValue {
    /// A plain value: written into the field as it is.
    Plain(FieldValue),
    /// An asset reference to resolve against the world's assets.
    Asset(SavedAssetReference),
    /// An entity reference to resolve to a live entity.
    Entity(EntityId),
    /// A `null` in a reference field, meaning the cleared handle.
    Cleared,
}

/// Decodes one document value that is neither an array nor a list, for a field
/// or an element tagged `tag`.
///
/// `Err` carries the reason the value cannot be written, and the load report
/// prints it next to the field. The reason is a shape the field cannot read,
/// or a number that does not fit the field's type.
fn decode_single_value(
    tag: &'static str,
    document_value: &serde_json::Value,
) -> Result<DecodedValue, String> {
    if document_value.is_null() {
        return if is_handle_tag(tag) || tag == "entity" {
            Ok(DecodedValue::Cleared)
        } else {
            Err("does not read".to_owned())
        };
    }
    if is_handle_tag(tag) {
        let saved_asset_reference: SavedAssetReference =
            serde_json::from_value(document_value.clone())
                .map_err(|_| "does not read".to_owned())?;
        return Ok(DecodedValue::Asset(saved_asset_reference));
    }
    if tag == "entity" {
        return document_value
            .as_str()
            .and_then(EntityId::parse)
            .map(DecodedValue::Entity)
            .ok_or_else(|| "does not read".to_owned());
    }
    if let Some(enum_tag) = parse_enum_tag(tag) {
        return decode_enum_field(tag, &enum_tag, document_value).map(DecodedValue::Plain);
    }
    let field_value = match tag {
        "f32" => FieldValue::F32(narrow_to_f32(tag, document_value)?),
        "f64" => FieldValue::F64(
            document_value
                .as_f64()
                .ok_or_else(|| "does not read".to_owned())?,
        ),
        "i8" => FieldValue::I8(narrow_to_signed(tag, document_value)?),
        "i16" => FieldValue::I16(narrow_to_signed(tag, document_value)?),
        "i32" => FieldValue::I32(narrow_to_signed(tag, document_value)?),
        "i64" => FieldValue::I64(
            document_value
                .as_i64()
                .ok_or_else(|| "does not read".to_owned())?,
        ),
        "u8" => FieldValue::U8(narrow_to_unsigned(tag, document_value)?),
        "u16" => FieldValue::U16(narrow_to_unsigned(tag, document_value)?),
        "u32" => FieldValue::U32(narrow_to_unsigned(tag, document_value)?),
        "u64" => FieldValue::U64(
            document_value
                .as_u64()
                .ok_or_else(|| "does not read".to_owned())?,
        ),
        "usize" => FieldValue::Usize(narrow_to_unsigned(tag, document_value)?),
        "isize" => FieldValue::Isize(narrow_to_signed(tag, document_value)?),
        "bool" => FieldValue::Bool(
            document_value
                .as_bool()
                .ok_or_else(|| "does not read".to_owned())?,
        ),
        "string" => FieldValue::Text(
            document_value
                .as_str()
                .ok_or_else(|| "does not read".to_owned())?
                .to_owned(),
        ),
        _ => {
            return Ok(DecodedValue::Plain(
                decode_opaque_field(tag, document_value)
                    .ok_or_else(|| "does not read".to_owned())?,
            ));
        }
    };
    Ok(DecodedValue::Plain(field_value))
}

/// A whole number narrowed to a signed field's own type.
///
/// A value that does not fit is refused, not cast. A cast would wrap 300 into
/// 44 with `as i8`, and leave the world holding a number the document never
/// said. The report names the refused value.
fn narrow_to_signed<T: TryFrom<i64>>(
    tag: &'static str,
    document_value: &serde_json::Value,
) -> Result<T, String> {
    let number = document_value
        .as_i64()
        .ok_or_else(|| "does not read".to_owned())?;
    T::try_from(number).map_err(|_| format!("{document_value} does not fit a `{tag}`"))
}

/// A whole number narrowed to an unsigned field's own type, refusing a
/// negative one and one that does not fit.
fn narrow_to_unsigned<T: TryFrom<u64>>(
    tag: &'static str,
    document_value: &serde_json::Value,
) -> Result<T, String> {
    let number = document_value
        .as_u64()
        .ok_or_else(|| format!("{document_value} does not fit a `{tag}`"))?;
    T::try_from(number).map_err(|_| format!("{document_value} does not fit a `{tag}`"))
}

/// A number narrowed to an `f32`, refusing the one cast that changes its kind:
/// a finite value whose magnitude exceeds `f32::MAX` becomes `inf`. Rounding
/// within range is what the type is for, so it is not a refusal.
fn narrow_to_f32(tag: &'static str, document_value: &serde_json::Value) -> Result<f32, String> {
    let number = document_value
        .as_f64()
        .ok_or_else(|| "does not read".to_owned())?;
    let narrowed_number = number as f32;
    if number.is_finite() && !narrowed_number.is_finite() {
        return Err(format!("{document_value} does not fit a `{tag}`"));
    }
    Ok(narrowed_number)
}

/// Returns the raw bytes an opaque field was written from, tagged with the
/// layout's own `'static` tag. A document can therefore never introduce a tag
/// the layout does not have.
fn decode_opaque_field(
    tag: &'static str,
    document_value: &serde_json::Value,
) -> Option<FieldValue> {
    let encoded_object = document_value.as_object()?;
    if encoded_object.get("tag")?.as_str()? != tag {
        return None;
    }
    Some(FieldValue::Opaque {
        type_tag: tag,
        bytes: parse_hex(encoded_object.get("opaque")?.as_str()?)?,
    })
}

/// Decodes an enum field's document value. That is a variant name, a
/// discriminant, or the opaque payload a document saved before the enum was
/// declared, whose bytes hold the representation's integer.
///
/// # Errors
///
/// Returns the reason when the value has none of those shapes, or names a
/// variant or a discriminant the enum does not declare.
fn decode_enum_field(
    tag: &'static str,
    enum_tag: &EnumFieldTag,
    document_value: &serde_json::Value,
) -> Result<FieldValue, String> {
    let discriminant = if let Some(variant_name) = document_value.as_str() {
        enum_tag.discriminant_of(variant_name).ok_or_else(|| {
            format!(
                "`{variant_name}` is not a variant of `{}`",
                enum_tag.type_name
            )
        })?
    } else if let Some(number) = document_value.as_i64() {
        number
    } else {
        read_legacy_opaque_discriminant(enum_tag, document_value)
            .ok_or_else(|| "does not read".to_owned())?
    };
    if enum_tag.variant_name(discriminant).is_none() {
        return Err(format!(
            "{discriminant} is not a variant of `{}`",
            enum_tag.type_name
        ));
    }
    Ok(FieldValue::Enum {
        type_tag: tag,
        discriminant,
    })
}

/// The discriminant an opaque `{ "opaque": <hex>, "tag": ... }` payload holds
/// when its length is the enum representation's size. The bytes are
/// native-endian, like the bytes of every component row.
fn read_legacy_opaque_discriminant(
    enum_tag: &EnumFieldTag,
    document_value: &serde_json::Value,
) -> Option<i64> {
    let bytes = parse_hex(document_value.as_object()?.get("opaque")?.as_str()?)?;
    let signed = enum_tag.representation.starts_with('i');
    Some(match (bytes.len(), signed) {
        (1, true) => i64::from(i8::from_ne_bytes(bytes.try_into().ok()?)),
        (1, false) => i64::from(u8::from_ne_bytes(bytes.try_into().ok()?)),
        (2, true) => i64::from(i16::from_ne_bytes(bytes.try_into().ok()?)),
        (2, false) => i64::from(u16::from_ne_bytes(bytes.try_into().ok()?)),
        (4, true) => i64::from(i32::from_ne_bytes(bytes.try_into().ok()?)),
        (4, false) => i64::from(u32::from_ne_bytes(bytes.try_into().ok()?)),
        (8, true) => i64::from_ne_bytes(bytes.try_into().ok()?),
        (8, false) => i64::try_from(u64::from_ne_bytes(bytes.try_into().ok()?)).ok()?,
        _ => return None,
    })
}

/// The value that clears a field of references: a single reference, or a fixed
/// array of `element_count` of them. Returns `None` for any other field.
pub(super) fn build_cleared_references(type_tag: &str, element_count: usize) -> Option<FieldValue> {
    let is_reference_tag = |tag: &str| is_handle_tag(tag) || tag == "entity";
    match type_tag.strip_prefix("array:") {
        Some(element_tag) if is_reference_tag(element_tag) => Some(FieldValue::Array(vec![
            build_cleared_reference(element_tag);
            element_count
        ])),
        None if is_reference_tag(type_tag) => Some(build_cleared_reference(type_tag)),
        _ => None,
    }
}

/// The value of a reference that names nothing.
fn build_cleared_reference(type_tag: &str) -> FieldValue {
    if type_tag == "entity" {
        FieldValue::Entity {
            id: Entity::NULL.id(),
            generation: Entity::NULL.generation(),
        }
    } else {
        FieldValue::unset_asset()
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// An enum field reads a variant name, a declared discriminant, or the
    /// opaque payload a document saved before the enum was declared. A name or
    /// number the enum does not declare is refused with a reason.
    #[test]
    fn an_enum_field_decodes_names_numbers_and_old_opaque_payloads() {
        const TAG: &str = "enum:u8:Shape{Ball=0,Cuboid=1}";
        let decoded =
            |document_value: serde_json::Value| match decode_single_value(TAG, &document_value) {
                Ok(DecodedValue::Plain(FieldValue::Enum { discriminant, .. })) => Ok(discriminant),
                Ok(_) => Err("decoded to another kind".to_owned()),
                Err(reason) => Err(reason),
            };
        assert_eq!(decoded(serde_json::json!("Cuboid")), Ok(1));
        assert_eq!(decoded(serde_json::json!(0)), Ok(0));
        assert_eq!(
            decoded(serde_json::json!({ "opaque": "01", "tag": "struct:Shape" })),
            Ok(1)
        );
        assert!(decoded(serde_json::json!("Pyramid")).is_err());
        assert!(decoded(serde_json::json!(7)).is_err());
    }
}
