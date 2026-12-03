//! The C# mirror's primitive vocabulary: one row per Rust tag, carrying the
//! spelling each generated surface needs.
//!
//! # Responsibilities
//!
//! - Answer "which C# type is this Rust primitive tag" once, for both surfaces
//!   that ask: the explicit struct layout in [`super::codegen`] and the mirrored
//!   call arguments and results in [`super::mirror_codegen`].
//! - Own the one path helper both of those need, so a leaf name has a single
//!   definition.
//!
//! # Design
//!
//! The two surfaces spell three tags differently, and that difference is the
//! contract this table records rather than drift. An explicit-layout field must
//! be byte-exact, so `bool` is a `byte` there, while a mirrored call argument
//! must be the managed type, so it is a `bool`. `usize` and `isize` differ for
//! the same reason: the field is `UIntPtr`/`IntPtr` at the target's width, the
//! argument is `nuint`/`nint`. Every other tag has one spelling for both.
//!
//! The table is a free function rather than a static because the two
//! pointer-width entries ask the target for their size.

/// One Rust primitive tag as the C# mirror spells it.
pub(crate) struct Primitive {
    /// The C# type of a component field, which the explicit layout uses. It is
    /// byte-exact, so `bool` is a `byte` here.
    pub(crate) field_type: &'static str,
    /// The C# type of a mirrored call argument or result. It is the managed
    /// type, so `bool` stays `bool` here.
    pub(crate) argument_type: &'static str,
    /// Byte size of the field.
    pub(crate) size: usize,
    /// Byte alignment of the field.
    pub(crate) align: usize,
}

/// The C# spelling of one primitive tag, or `None` for a tag with no primitive
/// mirror.
pub(crate) fn primitive(tag: &str) -> Option<Primitive> {
    let row = |field_type, argument_type, size, align| Primitive {
        field_type,
        argument_type,
        size,
        align,
    };
    Some(match tag {
        "u8" => row("byte", "byte", 1, 1),
        "u16" => row("ushort", "ushort", 2, 2),
        "u32" => row("uint", "uint", 4, 4),
        "u64" => row("ulong", "ulong", 8, 8),
        "i8" => row("sbyte", "sbyte", 1, 1),
        "i16" => row("short", "short", 2, 2),
        "i32" => row("int", "int", 4, 4),
        "i64" => row("long", "long", 8, 8),
        "f32" => row("float", "float", 4, 4),
        "f64" => row("double", "double", 8, 8),
        "bool" => row("byte", "bool", 1, 1),
        "usize" => row(
            "UIntPtr",
            "nuint",
            std::mem::size_of::<usize>(),
            std::mem::align_of::<usize>(),
        ),
        "isize" => row(
            "IntPtr",
            "nint",
            std::mem::size_of::<isize>(),
            std::mem::align_of::<isize>(),
        ),
        _ => return None,
    })
}

/// The last `::` segment of a Rust path.
pub(crate) fn last_segment(path: &str) -> &str {
    path.rsplit("::").next().unwrap_or(path)
}
