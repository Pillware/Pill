//! Builds the C# text that mirrors a module's Rust types into the generated
//! project: the classes, enums, resource markers and their members.
//!
//! # Responsibilities
//!
//! - Find the C# type behind a tag's name (`val:Mesh`, `mut:AssetManager`)
//!   through [`MirrorScope`]: an object class, an enum, a resource marker,
//!   a value-type struct, or one of the runtime's own types.
//! - Write one C# member for each mirrored function with [`emit_member`],
//!   wherever the function lives: on a value type, an object class, a
//!   resource (as extension methods on `Res<T>` / `ResMut<T>`), or a module
//!   (as a static class).
//! - Write the object classes, enums and resource markers the type rows
//!   declare, through [`emit_declared_type`].
//!
//! # Design
//!
//! Every generated member has the same shape. It starts a
//! `TracyLive.MirrorCall` for the function, pushes the receiver and each
//! argument as the tag says, invokes the call, then reads the result as the
//! result tag says.
//!
//! All pointers stay inside the C# runtime, so the generated code is plain
//! safe C# and the reloadable project assembly needs no `AllowUnsafeBlocks`.
//! One function-pointer type covers every trampoline, so NativeAOT generates
//! nothing per signature. The byte layout that the `Push*` and `Result*` calls
//! write is the contract with `pill_engine::mirror` on the Rust side.

// Standard library
use std::collections::BTreeMap;

// External crates
use pill_csharp_bridge::{snake_to_pascal, ResolvedMirrorMethod};
use pill_engine::component_registry::{PillValueTypeDescriptor, MIRROR_TYPE_ROW};

// Current crate
use super::mirror_vocabulary::{last_segment, primitive};

// =============================================================================
// Constants
// =============================================================================

/// The C# name of the runtime's own resource marker for the engine's asset
/// store.
const ASSET_MANAGER: &str = "global::TracyLive.AssetManager";

// =============================================================================
// Types
// =============================================================================

/// What a mirrored Rust type becomes on the C# side.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum MirrorKind {
    /// A `#[pill_mirror_object]` class.
    Object,
    /// A `#[derive(PillMirror)]` enum.
    Enum,
    /// A `#[pill_mirror_resource]` marker (or the runtime's `AssetManager`).
    Resource,
    /// A `#[derive(PillMirror)]` value type.
    Value,
}

/// One type a module's signatures can name, with the C# declaration it maps
/// to.
#[derive(Clone, Debug)]
pub(super) struct MirrorType {
    /// Which C# declaration it becomes.
    pub(super) kind: MirrorKind,
    /// The C# name to write, either `global::ns.Name` or the simple name when
    /// the value type has no namespace.
    pub(super) csharp_name: String,
}

/// One object type, enum or resource a module declares through a type row.
#[derive(Clone, Debug)]
pub(super) struct DeclaredType {
    /// The Rust qualified name that its functions are stored under.
    pub(super) type_name: String,
    /// The C# simple name.
    pub(super) csharp_name: String,
    /// The C# namespace.
    pub(super) namespace: String,
    /// The kind of declaration the type row asked for.
    pub(super) kind: MirrorKind,
    /// The type row it came from, which supplies its flags, variants,
    /// representation or shared name.
    pub(super) row: ResolvedMirrorMethod,
}

/// Every type a module's signatures can name, plus the types the module
/// declares.
pub(super) struct MirrorScope {
    /// The mirrored types, keyed by the simple Rust name a tag carries.
    mirrored_types_by_simple_name: BTreeMap<String, MirrorType>,
    /// The object types, enums and resources the module declares, in a
    /// deterministic order.
    pub(super) declared: Vec<DeclaredType>,
}

impl MirrorScope {
    /// Builds the lookup table from a module's mirrored methods and value
    /// types.
    ///
    /// `value_namespace` returns the namespace to put a value type in, or
    /// `None` to write the value type's simple name with no namespace.
    ///
    /// # Errors
    ///
    /// Returns an error when a type row names an owner kind this file does not
    /// know, or when two declared types would get the same C# simple name.
    pub(super) fn new(
        methods: &[ResolvedMirrorMethod],
        value_types: &[PillValueTypeDescriptor],
        value_namespace: &dyn Fn(&str) -> Option<String>,
    ) -> Result<Self, String> {
        // Step 1: add the runtime's own types first. `AssetManager` is a
        // resource marker the runtime defines, so any module may name it.
        let mut mirrored_types_by_simple_name = BTreeMap::new();
        mirrored_types_by_simple_name.insert(
            "AssetManager".to_string(),
            MirrorType {
                kind: MirrorKind::Resource,
                csharp_name: ASSET_MANAGER.to_string(),
            },
        );

        // Step 2: read the type rows the module declares.
        let mut declared = Vec::new();
        for row in methods
            .iter()
            .filter(|method| method.method_name == MIRROR_TYPE_ROW)
        {
            let kind = match row.owner_kind.as_str() {
                pill_engine::component_registry::OWNER_KIND_OBJECT => MirrorKind::Object,
                pill_engine::component_registry::OWNER_KIND_ENUM => MirrorKind::Enum,
                pill_engine::component_registry::OWNER_KIND_RESOURCE => MirrorKind::Resource,
                other => {
                    return Err(format!(
                        "type row of `{}` has unknown kind `{other}`",
                        row.type_name
                    ))
                }
            };
            let name = last_segment(&row.type_name).to_string();
            let namespace = crate_namespace(&row.type_name);
            // Tags carry only a simple name, so two Rust types whose paths
            // end in the same segment cannot both be looked up; refuse the
            // second one.
            if let Some(existing) = declared
                .iter()
                .find(|existing: &&DeclaredType| existing.csharp_name == name)
            {
                return Err(format!(
                    "mirrored types `{}` and `{}` both map to C# name `{name}`; rename one",
                    existing.type_name, row.type_name
                ));
            }
            mirrored_types_by_simple_name.insert(
                name.clone(),
                MirrorType {
                    kind: kind.clone(),
                    csharp_name: format!("global::{namespace}.{name}"),
                },
            );
            declared.push(DeclaredType {
                type_name: row.type_name.clone(),
                csharp_name: name,
                namespace,
                kind,
                row: row.clone(),
            });
        }

        // Step 3: sort the declared types so the generated file comes out the
        // same on every run.
        declared.sort_by(|left, right| left.type_name.cmp(&right.type_name));

        // Step 4: add the value types last, because they have no type row of
        // their own. A declared type wins over a value type with the same
        // simple name.
        for value_type in value_types {
            let name = last_segment(value_type.type_name).to_string();
            if mirrored_types_by_simple_name.contains_key(&name) {
                continue;
            }
            // Without a namespace the type is named by its simple name alone.
            let csharp_name = match value_namespace(value_type.type_name) {
                Some(namespace) => format!("global::{namespace}.{name}"),
                None => name.clone(),
            };
            mirrored_types_by_simple_name.insert(
                name,
                MirrorType {
                    kind: MirrorKind::Value,
                    csharp_name,
                },
            );
        }
        Ok(Self {
            mirrored_types_by_simple_name,
            declared,
        })
    }

    /// The type a tag's name refers to.
    ///
    /// # Errors
    ///
    /// Returns an error that names the tag when this module does not mirror
    /// that name.
    pub(super) fn resolve(&self, type_name: &str) -> Result<&MirrorType, String> {
        self.mirrored_types_by_simple_name
            .get(type_name)
            .ok_or_else(|| {
                format!(
                    "`{type_name}` is not a type this module mirrors; declare it with \
                 `#[pill_mirror_object]`, `#[pill_mirror_resource]` or `#[derive(PillMirror)]`"
                )
            })
    }

    /// The kind of a declared type, looked up by its Rust qualified name.
    pub(super) fn declared_kind(&self, type_name: &str) -> Option<&MirrorKind> {
        self.declared
            .iter()
            .find(|declared| declared.type_name == type_name)
            .map(|declared| &declared.kind)
    }

    /// The C# type to give a component field tagged `struct:Handle<Name>`,
    /// when `Name` is an object this module mirrors.
    pub(super) fn typed_handle(&self, object_type_name: &str) -> Option<String> {
        self.mirrored_types_by_simple_name
            .get(object_type_name)
            .filter(|resolved| resolved.kind == MirrorKind::Object)
            .map(|resolved| format!("global::TracyLive.Handle<{}>", resolved.csharp_name))
    }

    /// The C# name of an enum this module mirrors under that simple name.
    pub(super) fn mirrored_enum(&self, type_name: &str) -> Option<String> {
        self.mirrored_types_by_simple_name
            .get(type_name)
            .filter(|resolved| resolved.kind == MirrorKind::Enum)
            .map(|resolved| resolved.csharp_name.clone())
    }
}

/// One function argument, translated to C#.
struct CSharpArgument {
    /// The parameter declaration (`ReadOnlySpan<byte> bytes`).
    parameter_declaration: String,
    /// The statements that push it onto the call.
    push_statements: String,
    /// The expression that forwards the parameter to another member
    /// (`in value`).
    forward_expression: String,
}

/// One function result, translated to C#.
struct CSharpResult {
    /// The C# return type.
    csharp_return_type: String,
    /// The number of bytes the return buffer must hold, written as a C#
    /// expression. Empty means the default buffer.
    buffer_size_expression: String,
    /// The statement that returns the value after the call.
    read_statement: String,
}

/// The place a generated member belongs to.
pub(super) enum MemberHost<'a> {
    /// An instance or static member of a value-type struct.
    ValueStruct,
    /// An instance or static member of an object class.
    Object {
        /// The class's simple name. An associated `new` that returns it also
        /// becomes a constructor.
        name: &'a str,
    },
    /// An extension method on `Res<T>` / `ResMut<T>` of a resource marker.
    Resource {
        /// The marker's fully qualified C# name.
        marker: &'a str,
    },
    /// A static member of a module's static class.
    Module,
}

// =============================================================================
// Path Helpers
// =============================================================================

/// The namespace a declared type is written into. It is the first segment of
/// the type's path, which is the crate name, so one `using` in C# reaches every
/// object, enum and resource the module mirrors.
fn crate_namespace(type_name: &str) -> String {
    type_name
        .split("::")
        .next()
        .unwrap_or(type_name)
        .to_string()
}

// =============================================================================
// Primitive Vocabulary
// =============================================================================

/// The byte offset and C# type of each element in a tuple of primitives.
///
/// The offsets include the padding each element needs for its alignment, and
/// match `pill_engine_macros`'s `tuple_layout` so both sides agree on the byte
/// layout.
///
/// # Errors
///
/// Returns an error when an element is not a primitive tag.
fn tuple_layout(elements: &[&str]) -> Result<Vec<(usize, &'static str)>, String> {
    let mut byte_offset = 0usize;
    let mut layout = Vec::new();
    for element in elements {
        let spelling = primitive(element)
            .ok_or_else(|| format!("tuple element `{element}` is not a primitive"))?;
        byte_offset = byte_offset.div_ceil(spelling.size) * spelling.size;
        layout.push((byte_offset, spelling.argument_type));
        byte_offset += spelling.size;
    }
    Ok(layout)
}

/// The C# type for an `array:<element>:<length>` tag.
///
/// # Errors
///
/// Returns an error for any array the runtime has no vector type for. Only
/// `[f32; 2..=4]` maps to one.
fn array_type(tag: &str) -> Result<String, String> {
    let mut tag_parts = tag.splitn(2, ':');
    let element = tag_parts.next().unwrap_or_default();
    let length = tag_parts.next().unwrap_or_default();
    match (element, length) {
        ("f32", "2") => Ok("global::System.Numerics.Vector2".to_string()),
        ("f32", "3") => Ok("global::System.Numerics.Vector3".to_string()),
        ("f32", "4") => Ok("global::System.Numerics.Vector4".to_string()),
        _ => Err(format!(
            "an `[{element}; {length}]` cannot be mirrored to C#; use `[f32; 2..=4]` or a tuple"
        )),
    }
}

// =============================================================================
// Arguments
// =============================================================================

/// Turns one argument tag into its C# parameter declaration, push statements
/// and forward expression.
///
/// # Errors
///
/// Returns an error for anything this file cannot translate:
///
/// - a tag it does not know;
/// - a slice element or optional payload it does not support;
/// - a tuple element that is not a primitive;
/// - an array the runtime has no vector type for;
/// - a type name the module does not mirror;
/// - a resource taken by value, inside a slice or inside an option.
fn lower_argument(tag: &str, name: &str, scope: &MirrorScope) -> Result<CSharpArgument, String> {
    // A parameter declared `in` or `ref` is forwarded with the same modifier,
    // so a caller that passes it on keeps the modifier.
    let assemble_argument = |parameter_declaration: String, push_statements: String| {
        let forward_expression = if parameter_declaration.starts_with("in ") {
            format!("in {name}")
        } else if parameter_declaration.starts_with("ref ") {
            format!("ref {name}")
        } else {
            name.to_string()
        };
        Ok(CSharpArgument {
            parameter_declaration,
            push_statements,
            forward_expression,
        })
    };
    if let Some(spelling) = primitive(tag) {
        return assemble_argument(
            format!("{} {name}", spelling.argument_type),
            format!("__call.Push({name});"),
        );
    }
    if tag == "str" {
        return assemble_argument(
            format!("string {name}"),
            format!("__call.PushString({name});"),
        );
    }
    if tag == "loader" {
        return assemble_argument(
            format!("global::TracyLive.AssetLoader {name}"),
            format!("__call.PushLoader({name});"),
        );
    }
    if let Some(asset) = tag.strip_prefix("handle:") {
        let resolved = scope.resolve(asset)?;
        return assemble_argument(
            format!("global::TracyLive.Handle<{}> {name}", resolved.csharp_name),
            format!("__call.Push({name});"),
        );
    }
    if let Some(element) = tag.strip_prefix("slice:") {
        if let Some(spelling) = primitive(element) {
            return assemble_argument(
                format!(
                    "global::System.ReadOnlySpan<{}> {name}",
                    spelling.argument_type
                ),
                format!("__call.PushSpan({name});"),
            );
        }
        if element == "str" {
            return assemble_argument(
                format!("global::System.ReadOnlySpan<string> {name}"),
                format!("__call.PushStrings({name});"),
            );
        }
        if let Some(asset) = element.strip_prefix("handle:") {
            let resolved = scope.resolve(asset)?;
            return assemble_argument(
                format!(
                    "global::System.ReadOnlySpan<global::TracyLive.Handle<{}>> {name}",
                    resolved.csharp_name
                ),
                format!("__call.PushSpan({name});"),
            );
        }
        if let Some(named) = element.strip_prefix("val:") {
            let resolved = scope.resolve(named)?;
            let push_statements = match resolved.kind {
                MirrorKind::Object => format!("__call.PushObjects({name});"),
                MirrorKind::Value | MirrorKind::Enum => format!("__call.PushSpan({name});"),
                MirrorKind::Resource => {
                    return Err(format!("a slice of resource `{named}` cannot be mirrored"))
                }
            };
            return assemble_argument(
                format!(
                    "global::System.ReadOnlySpan<{}> {name}",
                    resolved.csharp_name
                ),
                push_statements,
            );
        }
        return Err(format!("unsupported slice element tag `{element}`"));
    }
    if let Some(payload_tag) = tag.strip_prefix("option:") {
        if let Some(spelling) = primitive(payload_tag) {
            return assemble_argument(
                format!("{}? {name}", spelling.argument_type),
                format!("__call.PushOptional({name});"),
            );
        }
        if let Some(asset) = payload_tag.strip_prefix("handle:") {
            let resolved = scope.resolve(asset)?;
            return assemble_argument(
                format!("global::TracyLive.Handle<{}>? {name}", resolved.csharp_name),
                format!("__call.PushOptional({name});"),
            );
        }
        if let Some(named) = payload_tag.strip_prefix("val:") {
            let resolved = scope.resolve(named)?;
            return match resolved.kind {
                MirrorKind::Object => assemble_argument(
                    format!("{}? {name}", resolved.csharp_name),
                    format!("__call.PushOptionalObject({name});"),
                ),
                MirrorKind::Enum => assemble_argument(
                    format!("{}? {name}", resolved.csharp_name),
                    format!("__call.PushOptional({name});"),
                ),
                _ => Err(format!("an optional `{named}` cannot be mirrored")),
            };
        }
        return Err(format!("unsupported optional tag `{payload_tag}`"));
    }
    if let Some(elements) = tag.strip_prefix("tuple:") {
        let elements: Vec<&str> = elements.split(',').collect();
        let layout = tuple_layout(&elements)?;
        let element_types: Vec<&str> = layout.iter().map(|(_, csharp)| *csharp).collect();
        let field_pushes: Vec<String> = layout
            .iter()
            .enumerate()
            .map(|(index, (offset, _))| {
                format!("__call.PushField({offset}, {name}.Item{});", index + 1)
            })
            .collect();
        return assemble_argument(
            format!("({}) {name}", element_types.join(", ")),
            format!("{} __call.EndSlot();", field_pushes.join(" ")),
        );
    }
    if let Some(array) = tag.strip_prefix("array:") {
        return assemble_argument(
            format!("{} {name}", array_type(array)?),
            format!("__call.Push({name});"),
        );
    }
    if let Some((mutable, named)) = tag
        .strip_prefix("ref:")
        .map(|named| (false, named))
        .or_else(|| tag.strip_prefix("mut:").map(|named| (true, named)))
    {
        let resolved = scope.resolve(named)?;
        return match resolved.kind {
            MirrorKind::Object => assemble_argument(
                format!("{} {name}", resolved.csharp_name),
                format!("__call.PushBorrowed({name});"),
            ),
            MirrorKind::Resource => {
                let (parameter, access) = if mutable {
                    ("ResMut", "Write")
                } else {
                    ("Res", "Read")
                };
                assemble_argument(
                    format!(
                        "global::TracyLive.{parameter}<{}> {name}",
                        resolved.csharp_name
                    ),
                    format!(
                        "__call.PushResource<{}>(global::TracyLive.QueryAccess.{access});",
                        resolved.csharp_name
                    ),
                )
            }
            MirrorKind::Value => {
                if mutable {
                    assemble_argument(
                        format!("ref {} {name}", resolved.csharp_name),
                        format!("__call.PushAddress(ref {name});"),
                    )
                } else {
                    assemble_argument(
                        format!("in {} {name}", resolved.csharp_name),
                        format!(
                            "__call.PushAddress(ref global::System.Runtime.CompilerServices.Unsafe.AsRef(in {name}));"
                        ),
                    )
                }
            }
            MirrorKind::Enum => assemble_argument(
                format!("{} {name}", resolved.csharp_name),
                format!("__call.PushCopy({name});"),
            ),
        };
    }
    if let Some(named) = tag.strip_prefix("val:") {
        let resolved = scope.resolve(named)?;
        return match resolved.kind {
            MirrorKind::Object => assemble_argument(
                format!("{} {name}", resolved.csharp_name),
                format!("__call.PushMoved({name});"),
            ),
            MirrorKind::Value => assemble_argument(
                format!("in {} {name}", resolved.csharp_name),
                format!("__call.PushCopy({name});"),
            ),
            MirrorKind::Enum => assemble_argument(
                format!("{} {name}", resolved.csharp_name),
                format!("__call.Push({name});"),
            ),
            MirrorKind::Resource => Err(format!(
                "resource `{named}` cannot be taken by value; take `&{named}` or `&mut {named}`"
            )),
        };
    }
    Err(format!("unsupported argument tag `{tag}`"))
}

// =============================================================================
// Results
// =============================================================================

/// Turns one result tag into the C# return type, buffer size and read
/// statement.
///
/// # Errors
///
/// Returns an error for anything this file cannot translate:
///
/// - an unsupported tag or optional payload;
/// - a tuple element that is not a primitive;
/// - an array the runtime has no vector type for;
/// - a type name the module does not mirror;
/// - a resource returned by value.
fn lower_result(tag: &str, scope: &MirrorScope) -> Result<CSharpResult, String> {
    // A return tag may or may not start with `result:`. What follows that
    // prefix is the value tag.
    let tag = tag.strip_prefix("result:").unwrap_or(tag);
    // `plain_result` builds a result that reads the default return buffer, so
    // it records no buffer size.
    let plain_result = |csharp_type_name: String, read_statement: String| {
        Ok(CSharpResult {
            csharp_return_type: csharp_type_name,
            buffer_size_expression: String::new(),
            read_statement,
        })
    };
    if tag.is_empty() {
        return plain_result("void".to_string(), String::new());
    }
    if let Some(spelling) = primitive(tag) {
        return plain_result(
            spelling.argument_type.to_string(),
            format!("return __call.Result<{}>();", spelling.argument_type),
        );
    }
    if tag == "str" {
        return plain_result(
            "string".to_string(),
            "return __call.ResultString();".to_string(),
        );
    }
    if let Some(asset) = tag.strip_prefix("handle:") {
        let csharp = format!(
            "global::TracyLive.Handle<{}>",
            scope.resolve(asset)?.csharp_name
        );
        return plain_result(csharp.clone(), format!("return __call.Result<{csharp}>();"));
    }
    if let Some(elements) = tag.strip_prefix("tuple:") {
        let elements: Vec<&str> = elements.split(',').collect();
        let layout = tuple_layout(&elements)?;
        let element_types: Vec<&str> = layout.iter().map(|(_, csharp)| *csharp).collect();
        let read_expressions: Vec<String> = layout
            .iter()
            .map(|(offset, csharp)| format!("__call.ResultAt<{csharp}>({offset})"))
            .collect();
        return plain_result(
            format!("({})", element_types.join(", ")),
            format!("return ({});", read_expressions.join(", ")),
        );
    }
    if let Some(array) = tag.strip_prefix("array:") {
        let csharp = array_type(array)?;
        return plain_result(csharp.clone(), format!("return __call.Result<{csharp}>();"));
    }
    if let Some(named) = tag.strip_prefix("val:") {
        let resolved = scope.resolve(named)?;
        let csharp = resolved.csharp_name.clone();
        return match resolved.kind {
            MirrorKind::Object => plain_result(
                csharp.clone(),
                format!("return new {csharp}(__call.ResultObject(0));"),
            ),
            MirrorKind::Enum => {
                plain_result(csharp.clone(), format!("return __call.Result<{csharp}>();"))
            }
            MirrorKind::Value => Ok(CSharpResult {
                buffer_size_expression: format!(
                    "global::System.Runtime.CompilerServices.Unsafe.SizeOf<{csharp}>()"
                ),
                read_statement: format!("return __call.Result<{csharp}>();"),
                csharp_return_type: csharp,
            }),
            MirrorKind::Resource => Err(format!("resource `{named}` cannot be returned")),
        };
    }
    if let Some(payload_tag) = tag.strip_prefix("option:") {
        // An optional result keeps its presence flag in the first 16-byte slot
        // and its payload in the second.
        if let Some(spelling) = primitive(payload_tag) {
            return plain_result(
                format!("{}?", spelling.argument_type),
                format!(
                    "return __call.ResultPresent() ? __call.ResultAt<{}>(16) : null;",
                    spelling.argument_type
                ),
            );
        }
        if let Some(asset) = payload_tag.strip_prefix("handle:") {
            let csharp = format!(
                "global::TracyLive.Handle<{}>",
                scope.resolve(asset)?.csharp_name
            );
            return plain_result(
                format!("{csharp}?"),
                format!("return __call.ResultPresent() ? __call.ResultAt<{csharp}>(16) : null;"),
            );
        }
        if let Some(named) = payload_tag.strip_prefix("val:") {
            let resolved = scope.resolve(named)?;
            let csharp = resolved.csharp_name.clone();
            return match resolved.kind {
                MirrorKind::Object => plain_result(
                    format!("{csharp}?"),
                    format!("return __call.ResultPresent() ? new {csharp}(__call.ResultObject(16)) : null;"),
                ),
                MirrorKind::Enum => plain_result(
                    format!("{csharp}?"),
                    format!("return __call.ResultPresent() ? __call.ResultAt<{csharp}>(16) : null;"),
                ),
                MirrorKind::Value => Ok(CSharpResult {
                    buffer_size_expression: format!(
                        "16 + global::System.Runtime.CompilerServices.Unsafe.SizeOf<{csharp}>()"
                    ),
                    read_statement: format!(
                        "return __call.ResultPresent() ? __call.ResultAt<{csharp}>(16) : null;"
                    ),
                    csharp_return_type: format!("{csharp}?"),
                }),
                MirrorKind::Resource => Err(format!("resource `{named}` cannot be returned")),
            };
        }
        return Err(format!("unsupported optional result tag `{payload_tag}`"));
    }
    Err(format!("unsupported result tag `{tag}`"))
}

// =============================================================================
// Members
// =============================================================================

/// Writes the C# member, or members, for one mirrored function.
///
/// # Errors
///
/// Returns an error that names the function when one of its argument or
/// result tags cannot be translated, or when its receiver cannot be written on
/// its host.
pub(super) fn emit_member(
    method: &ResolvedMirrorMethod,
    host: &MemberHost<'_>,
    scope: &MirrorScope,
) -> Result<String, String> {
    // Step 1: turn the arguments and the result into C# declarations, push
    // statements and a read.
    let function_label = || {
        format!(
            "mirrored function `{}::{}`",
            method.type_name, method.method_name
        )
    };
    let pascal_name = snake_to_pascal(&method.method_name);
    let mut argument_declarations = Vec::new();
    let mut push_statements = Vec::new();
    let mut forward_expressions = Vec::new();
    for (index, tag) in method.arg_tags.iter().enumerate() {
        let rust_name = method.arg_names.get(index).map_or("", String::as_str);
        let argument = lower_argument(
            tag,
            &super::codegen::csharp_parameter_name(index, rust_name),
            scope,
        )
        .map_err(|error| format!("{}: {error}", function_label()))?;
        argument_declarations.push(argument.parameter_declaration);
        push_statements.push(argument.push_statements);
        forward_expressions.push(argument.forward_expression);
    }
    let lowered_result = lower_result(&method.return_tag, scope)
        .map_err(|error| format!("{}: {error}", function_label()))?;
    // Only a value result needs an explicit return-buffer size. Every other
    // result reads the default buffer.
    let begin = if lowered_result.buffer_size_expression.is_empty() {
        format!(
            "var __call = global::TracyLive.MirrorCall.Begin(\"{}\", \"{}\");",
            method.type_name, method.method_name
        )
    } else {
        format!(
            "var __call = global::TracyLive.MirrorCall.Begin(\"{}\", \"{}\", {});",
            method.type_name, method.method_name, lowered_result.buffer_size_expression
        )
    };
    let doc = format!(
        "    /// <summary>Calls the Rust function <c>{}::{}</c>.</summary>\n",
        method.type_name, method.method_name
    );

    // Step 2: work out the overloads this host and receiver need. Each one has
    // a signature prefix, an optional receiver parameter and the push of that
    // receiver.
    let overloads: Vec<(String, Option<String>, Option<String>)> = match (host, method.receiver.as_str()) {
        (MemberHost::Module, "") => vec![("public static".to_string(), None, None)],
        (MemberHost::Module, other) => {
            return Err(format!(
                "{}: a free function cannot have a `{other}` receiver",
                function_label()
            ))
        }
        (MemberHost::ValueStruct | MemberHost::Object { .. }, "") => {
            vec![("public static".to_string(), None, None)]
        }
        (MemberHost::ValueStruct, "ref" | "mut") => vec![(
            "public".to_string(),
            None,
            Some(
                "__call.PushAddress(ref global::System.Runtime.CompilerServices.Unsafe.AsRef(in this));"
                    .to_string(),
            ),
        )],
        (MemberHost::ValueStruct, "value") => vec![(
            "public readonly".to_string(),
            None,
            Some("__call.PushCopy(this);".to_string()),
        )],
        (MemberHost::Object { .. }, "ref" | "mut") => vec![(
            "public".to_string(),
            None,
            Some("__call.PushBorrowed(this);".to_string()),
        )],
        (MemberHost::Object { .. }, "value") => vec![(
            "public".to_string(),
            None,
            Some("__call.PushMoved(this);".to_string()),
        )],
        (MemberHost::Resource { .. }, "") => vec![("public static".to_string(), None, None)],
        (MemberHost::Resource { marker }, "ref") => vec![
            (
                "public static".to_string(),
                Some(format!("this global::TracyLive.Res<{marker}> self")),
                Some(format!(
                    "__call.PushResource<{marker}>(global::TracyLive.QueryAccess.Read);"
                )),
            ),
            (
                "public static".to_string(),
                Some(format!("this global::TracyLive.ResMut<{marker}> self")),
                Some(format!(
                    "__call.PushResource<{marker}>(global::TracyLive.QueryAccess.Read);"
                )),
            ),
        ],
        (MemberHost::Resource { marker }, "mut") => vec![(
            "public static".to_string(),
            Some(format!("this global::TracyLive.ResMut<{marker}> self")),
            Some(format!(
                "__call.PushResource<{marker}>(global::TracyLive.QueryAccess.Write);"
            )),
        )],
        (_, other) => {
            return Err(format!("{}: unsupported receiver `{other}`", function_label()));
        }
    };

    // Step 3: write one member per overload.
    let mut member_text = String::new();
    for (prefix, receiver_parameter, receiver_push) in overloads {
        let mut parameters: Vec<String> = Vec::new();
        if let Some(receiver_parameter) = receiver_parameter {
            parameters.push(receiver_parameter);
        }
        parameters.extend(argument_declarations.iter().cloned());
        let mut body = String::new();
        body.push_str(&format!("        {begin}\n"));
        if let Some(receiver_push) = receiver_push {
            body.push_str(&format!("        {receiver_push}\n"));
        }
        for push in &push_statements {
            body.push_str(&format!("        {push}\n"));
        }
        body.push_str("        __call.Invoke();\n");
        if !lowered_result.read_statement.is_empty() {
            body.push_str(&format!("        {}\n", lowered_result.read_statement));
        }
        member_text.push_str(&format!(
            "\n{doc}    {prefix} {} {pascal_name}({})\n    {{\n{body}    }}\n",
            lowered_result.csharp_return_type,
            parameters.join(", ")
        ));
    }

    // Step 4: an associated `new` that returns the object itself is also its
    // constructor, so C# reads `new ShaderParameterSlot("tint", parameter_type)`
    // just as Rust reads `ShaderParameterSlot::new("tint", parameter_type)`.
    // The static `New` stays beside it for code that prefers the Rust name.
    if let MemberHost::Object { name } = host {
        let returns_own_object = method
            .return_tag
            .strip_prefix("result:")
            .unwrap_or(&method.return_tag)
            == format!("val:{name}");
        if method.method_name == "new" && method.receiver.is_empty() && returns_own_object {
            member_text.push_str(&format!(
                "\n{doc}    public {name}({})\n        : this(New({}).TakeHandle())\n    {{\n    }}\n",
                argument_declarations.join(", "),
                forward_expressions.join(", ")
            ));
        }
    }
    Ok(member_text)
}

/// The functions mirrored onto one owner. Rows whose name starts with `__` are
/// skipped: the `__type` type row and the runtime's own `__asset_*` operations.
pub(super) fn members_of<'a>(
    methods: &'a [ResolvedMirrorMethod],
    type_name: &'a str,
) -> impl Iterator<Item = &'a ResolvedMirrorMethod> {
    methods.iter().filter(move |method| {
        method.type_name == type_name && !method.method_name.starts_with("__")
    })
}

// =============================================================================
// Declared Types
// =============================================================================

/// Writes one declared type and wraps it in its namespace.
///
/// The body is an object class, an enum, or a resource marker together with the
/// static class of its extension methods.
///
/// # Errors
///
/// Returns an error when the type row cannot be written:
///
/// - an enum whose representation is not a primitive;
/// - an enum with mirrored methods;
/// - a resource with no shared name;
/// - a value type, which should carry no type row;
/// - a member whose tags cannot be translated.
pub(super) fn emit_declared_type(
    declared_type: &DeclaredType,
    methods: &[ResolvedMirrorMethod],
    scope: &MirrorScope,
) -> Result<String, String> {
    // Step 1: emit the body for the kind the type row declares.
    let name = &declared_type.csharp_name;
    let body = match declared_type.kind {
        MirrorKind::Object => {
            let type_flags = &declared_type.row.arg_names;
            let mut interfaces = vec![format!("global::TracyLive.IRustObject<{name}>")];
            if type_flags.iter().any(|flag| flag == "asset") {
                interfaces.push(format!("global::TracyLive.IRustAsset<{name}>"));
            }
            if type_flags.iter().any(|flag| flag == "import") {
                interfaces.push(format!("global::TracyLive.IRustImportedAsset<{name}>"));
            }
            if type_flags.iter().any(|flag| flag == "standalone") {
                interfaces.push(format!("global::TracyLive.IRustStandaloneAsset<{name}>"));
            }
            let mut members = String::new();
            for method in members_of(methods, &declared_type.type_name) {
                members.push_str(&emit_member(method, &MemberHost::Object { name }, scope)?);
            }
            format!(
                "/// <summary>The Rust value <c>{type_name}</c>, owned by this object until it is moved\n\
                 /// into a Rust call or disposed.</summary>\n\
                 public sealed partial class {name} : global::TracyLive.RustObject, {interfaces}\n\
                 {{\n\
                 \x20\x20\x20\x20/// <summary>The Rust type this class wraps.</summary>\n\
                 \x20\x20\x20\x20public const string RustType = \"{type_name}\";\n\
                 \n\
                 \x20\x20\x20\x20static string global::TracyLive.IRustObject<{name}>.RustTypeName => RustType;\n\
                 \n\
                 \x20\x20\x20\x20static {name} global::TracyLive.IRustObject<{name}>.Wrap(global::TracyLive.RustObjectHandle handle) => new(handle);\n\
                 \n\
                 \x20\x20\x20\x20internal {name}(global::TracyLive.RustObjectHandle handle) : base(handle, RustType) {{ }}\n\
                 {members}}}\n",
                type_name = declared_type.type_name,
                interfaces = interfaces.join(", "),
            )
        }
        MirrorKind::Enum => {
            let representation = primitive(&declared_type.row.return_tag)
                .map(|spelling| spelling.argument_type)
                .ok_or_else(|| {
                    format!(
                        "enum `{}` has unsupported representation `{}`",
                        declared_type.type_name, declared_type.row.return_tag
                    )
                })?;
            let variants: Vec<String> = declared_type
                .row
                .arg_names
                .iter()
                .zip(&declared_type.row.arg_tags)
                .map(|(variant, value)| format!("    {variant} = {value},"))
                .collect();
            if members_of(methods, &declared_type.type_name)
                .next()
                .is_some()
            {
                return Err(format!(
                    "enum `{}` has mirrored methods; a C# enum cannot carry them",
                    declared_type.type_name
                ));
            }
            format!(
                "/// <summary>The Rust enum <c>{}</c>.</summary>\n\
                 public enum {name} : {representation}\n{{\n{}\n}}\n",
                declared_type.type_name,
                variants.join("\n")
            )
        }
        MirrorKind::Resource => {
            let shared_name = declared_type.row.arg_names.first().ok_or_else(|| {
                format!(
                    "resource `{}` declares no shared name",
                    declared_type.type_name
                )
            })?;
            let marker = format!("global::{}.{name}", declared_type.namespace);
            let mut members = String::new();
            for method in members_of(methods, &declared_type.type_name) {
                members.push_str(&emit_member(
                    method,
                    &MemberHost::Resource { marker: &marker },
                    scope,
                )?);
            }
            format!(
                "/// <summary>The Rust resource <c>{type_name}</c>. Declare <c>Res&lt;{name}&gt;</c> or\n\
                 /// <c>ResMut&lt;{name}&gt;</c> to reach it; its value stays in Rust.</summary>\n\
                 [global::TracyLive.NativeResource(\"{shared_name}\")]\n\
                 public readonly struct {name}\n{{\n}}\n\
                 \n\
                 /// <summary>The mirrored functions of <see cref=\"{name}\"/>.</summary>\n\
                 public static class {name}Methods\n{{{members}}}\n",
                type_name = declared_type.type_name,
            )
        }
        MirrorKind::Value => {
            return Err(format!(
                "`{}` is a value type, which has no type row",
                declared_type.type_name
            ))
        }
    };
    // Step 2: wrap the body in the namespace built from the type's crate root.
    Ok(format!(
        "namespace {} {{\n\n{body}\n}}\n\n",
        declared_type.namespace
    ))
}

/// Writes the static class that mirrors a module's free functions.
///
/// `module_path` is the Rust module that declares them, and `functions` are the
/// free functions to write. The class is named after the module's last segment
/// in PascalCase and sits in the namespace made of the segments before it, so
/// `pill_test::mirror::tint_alpha` becomes `pill_test.Mirror.TintAlpha()`.
///
/// # Errors
///
/// Returns an error when one of the functions' argument or result tags cannot
/// be translated, or when a function carries a receiver.
pub(super) fn emit_free_function_class(
    module_path: &str,
    functions: &[&ResolvedMirrorMethod],
    scope: &MirrorScope,
) -> Result<String, String> {
    // Step 1: derive the class name and namespace from the module path.
    let class_name = snake_to_pascal(last_segment(module_path));
    let namespace = module_path
        .rfind("::")
        .map(|separator| module_path[..separator].replace("::", "."))
        .unwrap_or_else(|| module_path.to_string());
    // Step 2: emit one static member per function.
    let mut body = String::new();
    for function in functions {
        body.push_str(&emit_member(function, &MemberHost::Module, scope)?);
    }
    // Step 3: wrap the members in the class and its namespace.
    Ok(format!(
        "\nnamespace {namespace} {{\n\n\
         /// Static mirror of the free functions the Rust module `{module_path}` declares;\n\
         /// each member calls its trampoline through `TracyLive.MirrorCall`.\n\
         public static class {class_name}\n{{{body}}}\n\n}}\n\n"
    ))
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// A row shaped like the loader's output, with a made-up trampoline
    /// address.
    fn row(
        type_name: &str,
        method_name: &str,
        receiver: &str,
        owner_kind: &str,
        return_tag: &str,
        arguments: &[(&str, &str)],
    ) -> ResolvedMirrorMethod {
        ResolvedMirrorMethod {
            type_name: type_name.to_string(),
            method_name: method_name.to_string(),
            return_tag: return_tag.to_string(),
            arg_tags: arguments.iter().map(|(tag, _)| tag.to_string()).collect(),
            arg_names: arguments
                .iter()
                .map(|(_, argument_name)| argument_name.to_string())
                .collect(),
            address: 1,
            is_free_function: owner_kind == "module",
            crate_name: "fixture".to_string(),
            receiver: receiver.to_string(),
            owner_kind: owner_kind.to_string(),
        }
    }

    /// The rows of a small fixture module, both its type rows and a few
    /// mirrored functions.
    fn fixture() -> Vec<ResolvedMirrorMethod> {
        let mut texture_type = row("fixture::TextureType", "__type", "", "enum", "u8", &[]);
        texture_type.arg_names = vec!["Color".to_string(), "Normal".to_string()];
        texture_type.arg_tags = vec!["0".to_string(), "1".to_string()];
        let mut rendering_manager = row(
            "fixture::RenderingManager",
            "__type",
            "",
            "resource",
            "",
            &[],
        );
        rendering_manager.arg_names = vec!["fixture::RenderingManager".to_string()];
        let mut mesh = row("fixture::mesh::Mesh", "__type", "", "object", "", &[]);
        mesh.arg_names = vec!["asset".to_string(), "import".to_string()];
        vec![
            mesh,
            row(
                "fixture::mesh::Mesh",
                "from_obj_bytes",
                "",
                "",
                "result:val:Mesh",
                &[("str", "name"), ("slice:u8", "bytes")],
            ),
            row(
                "fixture::mesh::Mesh",
                "vertex_count",
                "ref",
                "",
                "usize",
                &[],
            ),
            row(
                "fixture::mesh::Mesh",
                "new",
                "",
                "",
                "result:val:Mesh",
                &[("str", "name")],
            ),
            texture_type,
            rendering_manager,
            row("fixture::RenderingManager", "clear", "mut", "", "", &[]),
            row(
                "fixture::RenderingManager",
                "pipeline",
                "ref",
                "",
                "option:handle:Mesh",
                &[],
            ),
            row(
                "fixture",
                "set_sky",
                "",
                "module",
                "result:",
                &[
                    ("mut:AssetManager", "assets"),
                    ("option:handle:Mesh", "mesh"),
                    ("tuple:u32,u32", "bindings"),
                    ("array:f32:3", "color"),
                ],
            ),
        ]
    }

    /// The scope built from a fixture's rows, with no value types.
    fn fixture_scope(methods: &[ResolvedMirrorMethod]) -> MirrorScope {
        MirrorScope::new(methods, &[], &|_| None).expect("the fixture resolves")
    }

    #[test]
    fn an_object_becomes_a_class_with_static_and_instance_members() {
        let methods = fixture();
        let scope = fixture_scope(&methods);
        let mesh = scope
            .declared
            .iter()
            .find(|declared| declared.csharp_name == "Mesh")
            .unwrap();
        let text = emit_declared_type(mesh, &methods, &scope).unwrap();
        assert!(text.contains("namespace fixture {"), "{text}");
        assert!(
            text.contains("public sealed partial class Mesh : global::TracyLive.RustObject, global::TracyLive.IRustObject<Mesh>, global::TracyLive.IRustAsset<Mesh>, global::TracyLive.IRustImportedAsset<Mesh>"),
            "{text}"
        );
        assert!(
            text.contains("public static global::fixture.Mesh FromObjBytes(string name, global::System.ReadOnlySpan<byte> bytes)"),
            "{text}"
        );
        assert!(text.contains("__call.PushString(name);"), "{text}");
        assert!(
            text.contains("return new global::fixture.Mesh(__call.ResultObject(0));"),
            "{text}"
        );
        assert!(text.contains("public nuint VertexCount()"), "{text}");
        assert!(text.contains("__call.PushBorrowed(this);"), "{text}");
        // An associated `new` returning the object is also its constructor.
        assert!(
            text.contains("public static global::fixture.Mesh New(string name)"),
            "{text}"
        );
        assert!(
            text.contains("public Mesh(string name)\n        : this(New(name).TakeHandle())"),
            "{text}"
        );
    }

    #[test]
    fn an_enum_keeps_its_representation_and_values() {
        let methods = fixture();
        let scope = fixture_scope(&methods);
        let declared_type = scope
            .declared
            .iter()
            .find(|declared| declared.csharp_name == "TextureType")
            .unwrap();
        let text = emit_declared_type(declared_type, &methods, &scope).unwrap();
        assert!(text.contains("public enum TextureType : byte"), "{text}");
        assert!(text.contains("    Normal = 1,"), "{text}");
    }

    #[test]
    fn a_resource_becomes_a_marker_with_extension_methods() {
        let methods = fixture();
        let scope = fixture_scope(&methods);
        let declared_type = scope
            .declared
            .iter()
            .find(|declared| declared.csharp_name == "RenderingManager")
            .unwrap();
        let text = emit_declared_type(declared_type, &methods, &scope).unwrap();
        assert!(
            text.contains("[global::TracyLive.NativeResource(\"fixture::RenderingManager\")]"),
            "{text}"
        );
        assert!(
            text.contains("public static void Clear(this global::TracyLive.ResMut<global::fixture.RenderingManager> self)"),
            "{text}"
        );
        assert!(
            !text.contains("Clear(this global::TracyLive.Res<"),
            "a write needs ResMut: {text}"
        );
        assert!(
            text.contains(
                "Pipeline(this global::TracyLive.Res<global::fixture.RenderingManager> self)"
            ),
            "a read is offered on Res: {text}"
        );
        assert!(
            text.contains(
                "Pipeline(this global::TracyLive.ResMut<global::fixture.RenderingManager> self)"
            ),
            "and on ResMut: {text}"
        );
        assert!(
            text.contains("return __call.ResultPresent() ? __call.ResultAt<global::TracyLive.Handle<global::fixture.Mesh>>(16) : null;"),
            "{text}"
        );
    }

    #[test]
    fn a_free_function_takes_resources_options_tuples_and_vectors() {
        let methods = fixture();
        let scope = fixture_scope(&methods);
        let functions: Vec<&ResolvedMirrorMethod> = methods
            .iter()
            .filter(|method| method.is_free_function)
            .collect();
        let text = emit_free_function_class("fixture", &functions, &scope).unwrap();
        assert!(
            text.contains("public static void SetSky(global::TracyLive.ResMut<global::TracyLive.AssetManager> assets, global::TracyLive.Handle<global::fixture.Mesh>? mesh, (uint, uint) bindings, global::System.Numerics.Vector3 color)"),
            "{text}"
        );
        assert!(
            text.contains("__call.PushResource<global::TracyLive.AssetManager>(global::TracyLive.QueryAccess.Write);"),
            "{text}"
        );
        assert!(
            text.contains("__call.PushField(0, bindings.Item1); __call.PushField(4, bindings.Item2); __call.EndSlot();"),
            "{text}"
        );
    }

    #[test]
    fn an_unknown_type_is_refused_with_its_name() {
        let methods = vec![row(
            "fixture",
            "broken",
            "",
            "module",
            "",
            &[("val:Missing", "value")],
        )];
        let scope = fixture_scope(&methods);
        let functions: Vec<&ResolvedMirrorMethod> = methods.iter().collect();
        let error = emit_free_function_class("fixture", &functions, &scope).unwrap_err();
        assert!(error.contains("Missing"), "{error}");
    }

    #[test]
    fn a_handle_field_is_typed_when_its_asset_is_mirrored() {
        let methods = fixture();
        let scope = fixture_scope(&methods);
        assert_eq!(
            scope.typed_handle("Mesh").as_deref(),
            Some("global::TracyLive.Handle<global::fixture.Mesh>")
        );
        assert_eq!(scope.typed_handle("Unknown"), None);
    }
}
