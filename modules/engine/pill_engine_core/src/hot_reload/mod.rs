//! The hot-reload machinery: what survives a swapped DLL and what carries a
//! patch into it.
//!
//! # Responsibilities
//!
//! - Give a registered system a stable dispatch slot a patch can redirect
//!   ([`hot_patch`]).
//! - Keep component and resource data readable across a reload: the
//!   persistence registry, the schema hashes and the migration that moves a row
//!   from an older layout ([`persistence`]).
//!
//! # Design
//!
//! Both modules are also reachable at their crate-root paths. `lib.rs`
//! re-exports both (`pub use hot_reload::{hot_patch, persistence}`), and the
//! facade re-exports this crate, so callers keep naming `crate::hot_patch` and
//! `crate::persistence`.
//!
//! The two belong together. A patched function keeps running while the data it
//! reads was built by an older image, and the persisted type names are what a
//! later generation registers against. Both deal with the swap that replaces the
//! running code without losing the data.
//!
//! Persistence stores owned text and schema hashes, never a pointer into an
//! image that a reload can unmap. A hot slot works differently. It holds the
//! address of the function that runs now, and installing a patch is one atomic
//! store to that address.

/// Per-function hot patching: stable dispatch slots for registered systems.
pub mod hot_patch;

/// Component and resource persistence, and the schema migration, for
/// hot-reload.
pub mod persistence;
