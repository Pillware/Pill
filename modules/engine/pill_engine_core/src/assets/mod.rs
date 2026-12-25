//! The asset pipeline: what an asset is, where its bytes come from, and how a
//! later run finds it again.
//!
//! # Responsibilities
//!
//! - Hold the asset trait, the generational handle that names one, and the
//!   manager that stores live assets ([`storage`]).
//! - Hold every asset of a project by guid and by path ([`database`]).
//! - Read and write the files an asset is saved in: the YAML document format
//!   ([`document`]), the `.meta` sidecar beside a source file ([`metadata`])
//!   and the standalone asset file with no source ([`standalone`]).
//! - Read a path's bytes through mounted packs and the filesystem ([`store`]),
//!   and load by path from game code ([`loading`]).
//! - Import by file extension when the type is unknown ([`import_registry`]),
//!   and save a reference to an asset that outlives the run ([`reference`]).
//!
//! # Design
//!
//! Each module here is also re-exported from the crate root
//! (`pub use assets::{storage as asset, …}` in `lib.rs`). Moving a file into
//! this group therefore changes no caller: the facade's glob re-export still
//! works, and so does a path such as `crate::asset_store::read`.
//!
//! Each file is named after the part of the pipeline it owns rather than
//! carrying an `asset_` prefix: `storage` is the store of live assets, `store`
//! is where bytes come from.

/// Every asset of a project by guid and by path, loaded or not.
pub mod database;

/// The YAML document format every saved asset document shares.
pub mod document;

/// Importing assets by file extension, for code that does not know their type.
pub mod import_registry;

/// Loading assets and scenes from game code by path.
pub mod loading;

/// Loads that run off the frame: `World::spawn_load`.
pub mod loads;

/// Metadata files beside an asset's source (`<source_file>.meta`).
pub mod metadata;

/// Saved references to assets, by guid, that point at the asset in a later
/// run.
pub mod reference;

/// Assets stored as their own file in `res`, with no source file.
pub mod standalone;

/// Many-per-type asset storage, addressed by generational handle.
///
/// It is the counterpart of resource storage. A resource holds one value of a
/// type; this store holds many, such as meshes, textures and materials, so the
/// type alone does not name one value and each one gets a handle. The store is
/// itself a resource, so systems reach it through the `Res` / `ResMut`
/// parameters.
pub mod storage;

/// Where an asset's bytes come from: mounted packs and the filesystem.
pub mod store;
