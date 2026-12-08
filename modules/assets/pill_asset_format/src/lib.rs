//! The asset pack format's magic and version, shared by its writer and reader.
//!
//! # Responsibilities
//!
//! - Define the `PILLPACK` magic and the format version once, for both sides.
//!   `pill_assets` writes packs and runs from build scripts. The engine's asset
//!   store, `pill_engine_core::asset_store`, reads them.
//!
//! # Design
//!
//! This crate stays dependency-free on purpose. `pill_assets` runs from build
//! scripts, so each of its dependencies would slow down every clean build, and
//! the asset store must not gain runtime dependencies through this crate. The
//! pack layout is described in the reader and the writer, so only the two
//! values that must match byte for byte live here.

// =============================================================================
// Constants
// =============================================================================

/// The first bytes of every asset pack.
pub const ASSET_PACK_MAGIC: &[u8; 8] = b"PILLPACK";

/// The pack format version `pill_assets` writes and the asset store reads.
pub const ASSET_PACK_VERSION: u32 = 1;
