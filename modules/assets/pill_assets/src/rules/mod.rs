//! The cooking rules this crate ships.
//!
//! # Responsibilities
//!
//! - Re-export the rules that need no external crate.
//! - Assemble [`default_rules`], the set a new pipeline starts with.
//!
//! # Design
//!
//! Only rules that need no external crate live here. A rule that reads a file
//! format (mesh, texture) lives in the crate that already has that decoder. A
//! project turns such a rule on in its manifest, which
//! [`crate::Pipeline::with_manifest`] reads.

mod hlsl_to_spirv;
mod hlsl_to_wgsl;

// Current crate
use crate::Rule;
pub use hlsl_to_spirv::HlslToSpirv;
pub use hlsl_to_wgsl::HlslToWgsl;

/// The rules a new pipeline starts with. Raster and compute stages cook to WGSL, ray tracing
/// stages to SPIR-V.
pub fn default_rules() -> Vec<Box<dyn Rule>> {
    vec![Box::new(HlslToWgsl::new()), Box::new(HlslToSpirv::new())]
}
