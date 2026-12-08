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

/// Returns the rules a new pipeline starts with.
///
/// Shader cooking is always in this set. The renderer reads the cooked WGSL
/// with `include_str!` and the cooked SPIR-V with `include_bytes!`, so both
/// files must exist before it compiles. If the cook did not run, the build
/// either fails or uses a shader left over from an earlier build.
///
/// The two shader rules share one source tree and choose their files by name.
/// Raster stages cook to WGSL; ray tracing and compute stages cook to SPIR-V.
pub fn default_rules() -> Vec<Box<dyn Rule>> {
    vec![Box::new(HlslToWgsl::new()), Box::new(HlslToSpirv::new())]
}
