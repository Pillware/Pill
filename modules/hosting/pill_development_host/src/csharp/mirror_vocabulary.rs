//! The C# mirror's primitive vocabulary. Each row gives the C# spelling of one
//! Rust primitive tag for the two surfaces the mirror generates.
//!
//! # Responsibilities
//!
//! - Answers one question for both generated surfaces: which C# type a Rust
//!   primitive tag becomes. The explicit struct layout in [`super::codegen`] and
//!   the mirrored call arguments and results in [`super::mirror_codegen`] both
//!   read this table.
//! - Owns the one path helper both surfaces need, so the last segment of a Rust
//!   path is worked out in one place.
//!
//! # Design
//!
//! The two surfaces spell three tags differently. That difference is part of the
//! contract, not an inconsistency: an explicit-layout field must be byte-exact,
//! so `bool` is a `byte` there, while a mirrored call argument must be the
//! managed type, so it is a `bool`. `usize` and `isize` differ for the same
//! reason: the field is `UIntPtr`/`IntPtr` at the target's width, and the
//! argument is `nuint`/`nint`. Every other tag has one spelling for both.
//!
//! The table is a free function rather than a static because the two
//! pointer-width rows take their size from the target.

// =============================================================================
// Primitive
// =============================================================================

/// One Rust primitive tag as the C# mirror spells it.
pub(crate) struct Primitive {
    /// The C# type the explicit layout uses for a field. It is byte-exact, so
    /// `bool` is a `byte` here.
    pub(crate) field_type: &'static str,
    /// The C# type of a mirrored call argument or result. It is the managed
    /// type, so `bool` stays `bool` here.
    pub(crate) argument_type: &'static str,
    /// Byte size of the field.
    pub(crate) size: usize,
    /// Byte alignment of the field.
    pub(crate) align: usize,
}

// =============================================================================
// Free Functions
// =============================================================================

/// Returns the C# spelling of one Rust primitive tag, or `None` for a tag with
/// no primitive mirror.
pub(crate) fn primitive(rust_tag: &str) -> Option<Primitive> {
    let row = |field_type, argument_type, size, align| Primitive {
        field_type,
        argument_type,
        size,
        align,
    };
    Some(match rust_tag {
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

/// Returns the last segment of a Rust path, the part after the final `::`. A
/// path with no `::` is returned whole.
pub(crate) fn last_segment(rust_path: &str) -> &str {
    rust_path.rsplit("::").next().unwrap_or(rust_path)
}
