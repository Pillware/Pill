//! What the engine knows about a value's shape without naming its type.
//!
//! # Responsibilities
//!
//! - Declare the field layouts the derive macros emit, and the resolvers that
//!   find the layout of a nested value type ([`component_registry`]).
//! - Name a component's fields in code, as the enum its derive generates
//!   ([`component_fields`]).
//! - Read and write one field of a component row through that layout
//!   ([`component_field`]).
//! - Build a type's public name, `pill_engine::...`, for anything the engine
//!   stores as data ([`type_names`]).
//!
//! # Design
//!
//! Every module here is also reachable at its crate-root path. The re-export is
//! `pub use reflection::{component_field, component_fields, component_registry,
//! type_names};` in `lib.rs`. The facade re-exports this crate, so callers keep
//! naming `crate::component_registry`, `crate::type_names` and the rest.
//!
//! Nothing here registers anything. The derives write their layouts into the
//! facade's per-DLL registries; this group holds the types those registries and
//! the world share, plus the code that walks a layout.

/// Component field access for editor tools, without knowing the component type
/// at compile time.
pub mod component_field;

/// The generated field enums: a component's fields named in code, and the
/// traits that connect an enum to its component type.
pub mod component_fields;

/// Compile-time field layouts of components and value types, emitted by the
/// derive macros.
pub mod component_registry;

/// Type names as the rest of the engine sees them: `pill_engine::...` for the
/// engine's own types.
pub mod type_names;
