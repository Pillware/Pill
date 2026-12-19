//! The renderer's own resources.
//!
//! # Responsibilities
//!
//! - One module per resource the renderer keeps: shaders, materials, meshes,
//!   textures, cameras and the engine parameters. The folder also holds the GPU
//!   side of a pass, the storage that owns the slot maps behind every handle,
//!   the bind-group builder a pass and a material share, the asset-sync
//!   manager, the shader reload export and the texel-buffer mirror.
//! - Define each resource's handle beside the resource itself, so a handle and
//!   the type it stores are changed together.
//! - Re-export the resources flat, so the renderer and the `drawers` module
//!   reach a resource by name rather than by path. `RenderingManager`, where a
//!   game picks the pipeline the renderer runs, comes from `pill_rendering` and
//!   is re-exported here too.

mod engine_parameters;

/// The universal G-buffer's raster prepass and editor debug view.
mod gbuffer;

/// The GPU objects that mirror the asset store, refreshed one asset type at a
/// time.
pub(crate) mod manager;

mod renderer_camera;
mod renderer_material;
mod renderer_mesh;
mod renderer_pass;
mod renderer_resource_storage;
mod renderer_shader;
mod renderer_texture;
mod shader_bindings;

/// Development shader reload: puts the WGSL the host re-cooked into the shader
/// assets built from that source.
#[cfg(any(test, all(debug_assertions, not(target_arch = "wasm32"))))]
pub mod shader_hot_reload;

/// A panorama's diffuse and specular light, as the lit shaders sample it.
pub(crate) mod environment_textures;

/// A texture's texels, in a buffer a shader indexes instead of sampling.
pub(crate) mod texel_buffer;

/// Texture and mesh objects built as jobs on the engine's pool.
pub(crate) mod uploads;

// --- Use ---

pub use engine_parameters::EngineParameters;
#[cfg(ray_tracing_enabled)]
pub(crate) use gbuffer::GBufferParityParams;
pub(crate) use gbuffer::{
    build_shader_gbuffer_prepass, GBufferChannelTargets, GBufferDebugParams, GBufferDrawParams,
    GBufferPrepassPath, GBufferRenderer, ShaderGBufferPrepass,
};
pub use renderer_camera::RendererCamera;
pub use renderer_material::RendererMaterial;
pub use renderer_mesh::{RendererMesh, Vertex};
pub(crate) use renderer_pass::PassPipelineSource;
pub use renderer_pass::RendererPass;
pub use renderer_resource_storage::RendererResourceStorage;
pub use renderer_shader::{RendererShader, UniformGroupReads};
pub use renderer_texture::RendererTexture;

// The handles are keys into the renderer's own slot maps, and `check_slot_shape`
// checks that a texture's shape matches the slot it binds to. Both are
// `pub(crate)`: any code in this crate can reach them, nothing outside can.
pub(crate) use renderer_camera::RendererCameraHandle;
pub(crate) use renderer_material::RendererMaterialHandle;
pub(crate) use renderer_mesh::RendererMeshHandle;
pub(crate) use renderer_shader::check_slot_shape;
pub(crate) use renderer_shader::RendererShaderHandle;
pub(crate) use renderer_texture::RendererTextureHandle;

pub use pill_rendering::RenderingManager;
