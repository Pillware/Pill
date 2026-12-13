//! The layout facts every renderer pipeline shares, and the built-in pipelines
//! the renderer installs.
//!
//! # Responsibilities
//!
//! - Name the bind group each kind of shader data goes in. The engine's
//!   shaders declare these numbers and the drawers bind against them.
//! - Set how many instances the mesh drawer's instance buffer starts with and
//!   how many it adds each time it grows.
//! - Re-export the built-in pipelines and the records of the cooked files they
//!   were built from ([`all_shader_sources`]), which live in the shared shader
//!   crate beside the `.hlsl` sources they draw through.
//!
//! # Design
//!
//! Every built-in pipeline is an ordinary `RenderingPipeline` asset. The
//! renderer treats these like any other pipeline; the only difference is that
//! it installs one itself.
//!
//! Calling an `install` twice adds no second copy: it hands back what the store
//! already holds, which is why the renderer's registration can call it again on
//! every generation.
//!
//! The pipelines and their shaders live in `pill_rendering_shaders`, next to the
//! sources they draw through, so a shader and the installer that imports it sit
//! in one crate. This module re-exports them under the names the renderer
//! already uses.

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
/// than that, it reallocates the buffer in whole steps of this size, so a frame
/// only slightly larger than the old buffer still fits. The value sets the
/// buffer size, not a limit on how many instances a frame may draw.
pub const INSTANCE_BUFFER_GROWTH_STEP: usize = 10000;

/// Initial capacity for a staging vector of instances, sized like
/// [`INSTANCE_BUFFER_GROWTH_STEP`].
pub const INITIAL_INSTANCE_VECTOR_CAPACITY: usize = 10000;

/// Bind group the engine's per-frame parameters go in. A shader that reads them
/// declares it.
pub const ENGINE_PARAMETERS_BIND_GROUP_LAYOUT_INDEX: u32 = 0;
/// Bind group the active camera's parameters go in. A shader that reads them
/// declares it.
pub const CAMERA_PARAMETERS_BIND_GROUP_LAYOUT_INDEX: u32 = 1;
/// Bind group a material's, or a pass's, uniform parameters go in. A shader
/// that reads them declares it, when the material or pass has any.
pub const MATERIAL_PARAMETERS_BIND_GROUP_LAYOUT_INDEX: u32 = 2;
/// Bind group a material's, or a pass's, textures go in, when it has any.
pub const MATERIAL_TEXTURES_BIND_GROUP_LAYOUT_INDEX: u32 = 3;
