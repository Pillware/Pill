//! The layout facts every renderer pipeline shares, and the built-in pipelines
//! the renderer installs.
//!
//! # Responsibilities
//!
//! - Name the bind group each kind of shader data goes in. That is the
//!   convention the engine's shaders declare and the drawers bind against.
//! - Set how many instances the mesh drawer's instance buffer starts with and
//!   how many it adds each time it grows.
//! - Re-export the built-in pipelines and the table of cooked files they were
//!   built from ([`all_shader_sources`]), which live in the shared shader crate
//!   because both renderers draw with them.
//!
//! # Design
//!
//! Every built-in pipeline is an ordinary `RenderingPipeline` asset. The
//! renderer treats these like any other pipeline; the only difference is that
//! it installs one itself.
//!
//! Each `install` is idempotent. It returns what the store already holds
//! instead of adding a second copy, which is what lets the renderer's
//! registration call it again on every generation.
//!
//! The pipelines and their shaders live in `pill_rendering_shaders`, next to the
//! sources they draw through, so neither renderer has to depend on the other to
//! find them. This module re-exports them under the names the renderer already
//! uses.

// External crates
pub use pill_rendering_shaders::pipelines::{
    all_shader_sources, pbr_pipeline, post_processing, simple_pipeline, skybox, ShaderSourceRecord,
};

// =============================================================================
// Constants
// =============================================================================

/// Instances the mesh drawer's instance buffer starts with, and the step it
/// grows by.
///
/// The drawer allocates this many up front. When a frame holds more instances
/// than that, it reallocates the buffer in whole steps of this size, so one
/// growth covers a while. The value sets the buffer size, not a limit on how
/// many instances a frame may draw.
pub const INSTANCE_BATCH_SIZE: usize = 10000;

/// Initial capacity for a staging vector of instances, sized like
/// [`INSTANCE_BATCH_SIZE`].
pub const INITIAL_INSTANCE_VECTOR_CAPACITY: usize = 10000;

/// Bind group the engine's per-frame parameters go in, in a shader that reads
/// them.
pub const ENGINE_PARAMETERS_BIND_GROUP_LAYOUT_INDEX: u32 = 0;
/// Bind group the active camera's parameters go in, in a shader that reads
/// them.
pub const CAMERA_PARAMETERS_BIND_GROUP_LAYOUT_INDEX: u32 = 1;
/// Bind group a material's, or a pass's, uniform parameters go in, when it has
/// any.
pub const MATERIAL_PARAMETERS_BIND_GROUP_LAYOUT_INDEX: u32 = 2;
/// Bind group a material's, or a pass's, textures go in, when it has any.
pub const MATERIAL_TEXTURES_BIND_GROUP_LAYOUT_INDEX: u32 = 3;
