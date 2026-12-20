//! # Responsibilities
//! - What an asset pack's writer and reader agree on; no dependencies, as build scripts use it.

// =============================================================================
// Constants
// =============================================================================

/// The first bytes of every asset pack.
pub const ASSET_PACK_MAGIC: &[u8; 8] = b"PILLPACK";

/// The pack format version `pill_assets` writes and the asset store reads.
pub const ASSET_PACK_VERSION: u32 = 1;

/// Before the name of an engine file whose own name a project file took.
pub const ENGINE_ENTRY_PREFIX: &str = "engine:";
