//! Scenes: a world written as one file, and the references inside that file.
//!
//! # Responsibilities
//!
//! - Save a world's entities, components and references as one standalone
//!   `.scene` asset, and load it back ([`scene`]).
//! - Hold the saved form of a reference - a guid or a stable id, plus what a
//!   later run needs to find the target again ([`saved_references`]).
//! - Load the startup scene a project's settings name, before the project's
//!   own `init` fills the world ([`startup_scene`]).
//!
//! # Design
//!
//! Each module here is also re-exported from the crate root
//! (`pub use scene::{saved_references, startup_scene}` in `lib.rs`). Moving a
//! file into this group therefore changes no caller.
//!
//! This group and the `scene` module inside it share a name, so the items of
//! [`scene`] are re-exported here as well. `crate::scene::Scene` resolves, and
//! `crate::scene::scene::Scene` names the same type.

/// How one field's value is stored in a document.
pub mod field_encoding;

/// The saved form of asset and entity references: a guid and a stable id, plus
/// what a later run needs to find the target again.
pub mod saved_references;

// This folder and the `scene` module inside it have the same name, which is
// what lets `crate::scene::Scene` resolve. Clippy's `module_inception` lint
// reads that repetition as a mistake, so the allow below is deliberate.
#[allow(clippy::module_inception)]
/// A scene: a world's entities, components and references as one standalone
/// asset that loads back into a world.
pub mod scene;

/// The startup scene: the `.scene` a project's settings name, loaded before
/// the project's own `init` fills the world.
pub mod startup_scene;

// Current crate
pub use self::scene::*;
