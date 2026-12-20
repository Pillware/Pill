//! # Responsibilities
//! - Holds the renderer's own resources, one module each, with the handle beside the type.

mod engine_parameters;

/// The GPU objects that mirror the asset store, refreshed one asset type at a
/// time.
pub(crate) mod manager;

mod renderer_camera;
mod renderer_material;
mod renderer_mesh;
mod renderer_resource_storage;
mod renderer_shader;
mod renderer_texture;
pub(crate) mod shader_bindings;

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
pub(crate) use engine_parameters::FogParametersData;
pub use renderer_camera::RendererCamera;
pub use renderer_material::RendererMaterial;
pub use renderer_mesh::{RendererMesh, Vertex};
pub use renderer_resource_storage::RendererResourceStorage;
pub use renderer_shader::{RendererShader, UniformGroupReads};
pub use renderer_texture::RendererTexture;

// The handles are keys into the renderer's own slot maps, and `check_slot_shape`
// checks that a texture's shape matches the slot it binds to. Both are
// `pub(crate)`: any code in this crate can reach them, nothing outside can.
pub(crate) use renderer_camera::{PixelLightBindings, RendererCameraHandle};
pub(crate) use renderer_material::RendererMaterialHandle;
pub(crate) use renderer_mesh::RendererMeshHandle;
pub(crate) use renderer_shader::check_slot_shape;
pub(crate) use renderer_shader::RendererShaderHandle;
pub(crate) use renderer_texture::RendererTextureHandle;

pub use pill_rendering::RenderingManager;
