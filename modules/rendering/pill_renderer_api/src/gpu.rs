//! # Responsibilities
//! - Describes the GPU to a pass: wgpu's names and plain ids, but no wgpu type.

// Standard library
use std::any::Any;
use std::borrow::Cow;
use std::ops::Range;

// External crates
pub use pill_engine::asset_store::AssetScope;

// Current crate
use crate::error::Result;
use crate::{AssetKey, CullMode, RenderViewport, Role};

macro_rules! define_gpu_ids {
    ($($(#[$doc:meta])* $name:ident),* $(,)?) => {
        $(
            $(#[$doc])*
            /// It is good only on the device that made it.
            #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
            pub struct $name(u64);

            impl $name {
                /// Only the [`Gpu`] that issues ids builds one; its bits mean nothing elsewhere.
                pub const fn from_raw(raw: u64) -> Self {
                    Self(raw)
                }

                /// The value the issuing [`Gpu`] put in.
                pub const fn raw(self) -> u64 {
                    self.0
                }
            }
        )*
    };
}

define_gpu_ids!(
    /// A render or compute pipeline.
    PipelineId,
    /// A buffer.
    BufferId,
    /// A texture and its default view.
    TextureId,
    /// A sampler.
    SamplerId,
    /// A bind group.
    BindGroupId,
);

/// One object a [`Gpu`] made, as [`Gpu::release`] takes it back.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GpuObject {
    Pipeline(PipelineId),
    Buffer(BufferId),
    Texture(TextureId),
    Sampler(SamplerId),
    BindGroup(BindGroupId),
}

/// One asset file a pass names, by its path inside the engine's or the game's folder.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct AssetFile {
    pub scope: AssetScope,
    pub path: Cow<'static, str>,
}

impl AssetFile {
    /// A file the engine ships.
    pub const fn engine(path: &'static str) -> Self {
        Self {
            scope: AssetScope::Engine,
            path: Cow::Borrowed(path),
        }
    }

    /// A file of the game's project.
    pub const fn game(path: &'static str) -> Self {
        Self {
            scope: AssetScope::Game,
            path: Cow::Borrowed(path),
        }
    }
}

/// Where a fragment stage starts unless a shader names another function.
pub const FRAGMENT_ENTRY: &str = "fs_main";

/// The two `.hlsl` files one pipeline is compiled from. `fragment_entry` is the function the
/// fragment stage starts at, so one file can hold every step of a pass.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ShaderFile {
    pub vertex: AssetFile,
    pub fragment: AssetFile,
    pub fragment_entry: &'static str,
}

impl ShaderFile {
    /// A shader from any two files, such as an engine vertex stage under a game's fragment stage.
    /// The fragment stage starts at `fs_main`.
    pub const fn new(vertex: AssetFile, fragment: AssetFile) -> Self {
        Self {
            vertex,
            fragment,
            fragment_entry: FRAGMENT_ENTRY,
        }
    }
}

/// A shader whose two stages are engine files.
pub const fn engine_shader(vertex: &'static str, fragment: &'static str) -> ShaderFile {
    ShaderFile::new(AssetFile::engine(vertex), AssetFile::engine(fragment))
}

/// A shader whose two stages are game files.
pub const fn game_shader(vertex: &'static str, fragment: &'static str) -> ShaderFile {
    ShaderFile::new(AssetFile::game(vertex), AssetFile::game(fragment))
}

/// One compute step: a file, and the function in it that runs. Its bind groups 0 to 3 are all the
/// pass's own and hold what that function reads.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ComputeFile {
    pub file: AssetFile,
    pub entry: &'static str,
}

/// A compute step of an engine file.
pub const fn engine_compute(path: &'static str, entry: &'static str) -> ComputeFile {
    ComputeFile {
        file: AssetFile::engine(path),
        entry,
    }
}

/// A compute step of a game file.
pub const fn game_compute(path: &'static str, entry: &'static str) -> ComputeFile {
    ComputeFile {
        file: AssetFile::game(path),
        entry,
    }
}

/// The texel formats passes use. On a device that cannot draw into `Rg11b10Ufloat`, such a
/// target is an `Rgba16Float` one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TextureFormat {
    R8Unorm,
    R16Float,
    R32Float,
    R32Uint,
    Rg16Float,
    Rg32Float,
    Rgba8Unorm,
    Rgba8UnormSrgb,
    Bgra8Unorm,
    Bgra8UnormSrgb,
    Rgb10a2Unorm,
    Rg11b10Ufloat,
    Rgba16Float,
    Rgba32Float,
    Depth16Unorm,
    Depth32Float,
}

impl TextureFormat {
    /// Whether a texture of it is tested against instead of drawn into.
    pub const fn is_depth(self) -> bool {
        matches!(self, Self::Depth16Unorm | Self::Depth32Float)
    }
}

/// Where a pipeline's shader comes from.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ShaderSource {
    /// Two files, read through the asset store.
    File(ShaderFile),
    /// A `Shader` the asset manager already holds.
    Asset(AssetKey),
}

impl From<ShaderFile> for ShaderSource {
    fn from(file: ShaderFile) -> Self {
        Self::File(file)
    }
}

/// What a render pipeline's vertex stage is fed with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VertexInput {
    /// No buffers: one triangle over the whole target, `draw(0..3, 0..1)`.
    Fullscreen,
    /// The engine's mesh vertices at slot 0 and one instance matrix per instance at slot 1.
    Meshes,
    /// [`Self::Meshes`], with each instance's matrix of the frame before at slot 2.
    MovedMeshes,
}

/// Who fills bind groups 2 and 3. Groups 0 and 1 are always the engine's and the camera's.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Bindings {
    /// The pass, in the layout its shader files declare.
    Pass,
    /// Each drawn material; its shader is an asset named by the fragment file's path.
    Material,
    /// Each drawn material of the shader asset with this fragment file. The pipeline's own shader
    /// declares what it reads of them as that file does.
    MaterialOf(AssetFile),
}

/// How a pipeline treats the depth buffer. A tested pixel passes at less or equal depth.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DepthUse {
    Ignore,
    Test,
    TestAndWrite,
    /// Writes every pixel, such as to clear one tile of an atlas.
    Overwrite,
}

/// How a pipeline's colour meets what its targets hold.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Blend {
    #[default]
    Off,
    /// The colour weighs as much as its alpha says.
    Alpha,
    /// Alpha only says how much of the target goes. The colour is added as it is, so an alpha of
    /// zero adds light.
    Premultiplied,
}

/// How far drawn depth is pushed away: in the format's smallest steps, and times the slope.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DepthBias {
    pub constant: i32,
    pub slope: f32,
}

/// `depth_bindings` are those of group 3 that read depth. `depth_format` is `None` for the surface's
/// own. `clamp_depth` draws what is outside the depth range at its ends ([`Gpu::can_clamp_depth`]).
#[derive(Clone, Debug, PartialEq)]
pub struct RenderPipelineDescriptor {
    pub shader: ShaderSource,
    pub vertex_input: VertexInput,
    pub bindings: Bindings,
    pub color_formats: Vec<TextureFormat>,
    pub blend: Blend,
    pub depth: DepthUse,
    pub depth_format: Option<TextureFormat>,
    pub depth_bias: DepthBias,
    pub clamp_depth: bool,
    pub cull: CullMode,
    pub depth_bindings: Vec<u32>,
}

impl RenderPipelineDescriptor {
    /// One triangle over the whole target, with bind groups of the pass's own.
    pub fn fullscreen(shader: impl Into<ShaderSource>, color_format: TextureFormat) -> Self {
        Self {
            shader: shader.into(),
            vertex_input: VertexInput::Fullscreen,
            bindings: Bindings::Pass,
            color_formats: vec![color_format],
            blend: Blend::Off,
            depth: DepthUse::Ignore,
            depth_format: None,
            depth_bias: DepthBias::default(),
            clamp_depth: false,
            cull: CullMode::None,
            depth_bindings: Vec::new(),
        }
    }

    /// Solid meshes, each drawn with its material's values and textures.
    pub fn meshes(shader: impl Into<ShaderSource>, color_format: TextureFormat) -> Self {
        Self {
            vertex_input: VertexInput::Meshes,
            bindings: Bindings::Material,
            depth: DepthUse::TestAndWrite,
            cull: CullMode::Back,
            ..Self::fullscreen(shader, color_format)
        }
    }

    /// Meshes into a depth texture alone, such as a light's shadow map.
    pub fn depth_only(
        shader: impl Into<ShaderSource>,
        bindings: Bindings,
        depth_format: TextureFormat,
    ) -> Self {
        Self {
            bindings,
            color_formats: Vec::new(),
            depth_format: Some(depth_format),
            ..Self::meshes(shader, depth_format)
        }
    }
}

/// How far a pipeline's compile has come. Compiles run beside the frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PipelineStatus {
    Compiling,
    Ready,
    Failed(String),
}

/// What a buffer is bound as. Every buffer can also be written from the CPU.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BufferUsage {
    Vertex,
    Index,
    Uniform,
    /// Also a vertex buffer, and the arguments of indirect draws.
    Storage,
}

/// What a texture is for. Every texture can be sampled and written from the CPU.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TextureUsage {
    Image,
    RenderTarget,
    Storage,
}

/// A 2D texture to create.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextureDescriptor<'a> {
    pub label: &'a str,
    pub size: (u32, u32),
    pub format: TextureFormat,
    pub usage: TextureUsage,
}

/// How a sampler reads between and beyond texels. The default is linear and clamped.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct SamplerDescriptor {
    pub nearest: bool,
    pub repeat: bool,
}

/// The shadow map of one directional light, and the uniform buffer that says how to read it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SunShadowMap {
    pub values: BufferId,
    pub map: TextureId,
}

/// The point and spot lights, sorted into the cells of a grid over the view. `grid` is a uniform
/// buffer with its size, the others are storage buffers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClusteredLights {
    pub grid: BufferId,
    pub lights: BufferId,
    pub cells: BufferId,
    pub indices: BufferId,
}

/// The shadow maps of the point and spot lights, all in one texture, and the storage buffer that
/// says how to read each.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LampShadowMaps {
    pub values: BufferId,
    pub atlas: TextureId,
}

/// Light that passes prepared for the lit shaders. What is left out changes no pixel. Where ray
/// tracing makes its own, `occlusion`, `indirect` and `reflections_follow` do not count either.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PreparedLight {
    pub sun_shadow: Option<SunShadowMap>,
    pub clusters: Option<ClusteredLights>,
    pub lamp_shadows: Option<LampShadowMaps>,
    /// How open each pixel is to the light all around.
    pub occlusion: Option<BufferId>,
    /// The light all around that each pixel gathers, and the share of what it mirrors of the sky.
    pub indirect: Option<BufferId>,
    /// Surfaces are drawn without the light of the sky they mirror, which a later pass adds.
    pub reflections_follow: bool,
    /// The meshes are not those that light was worked out for pixel by pixel, such as glass in
    /// front of them, so they get none of it, traced or not.
    pub without_pixel_light: bool,
}

/// The sky's light as the lit shaders have it at group 1, black without a sky: the uniform buffer
/// with its place and strength, its light gathered around each normal, and how to sample it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SkyLight {
    pub values: BufferId,
    pub diffuse: TextureId,
    pub sampler: SamplerId,
}

/// One pixel of [`PreparedLight::occlusion`], which reads only the last of its four half floats, or
/// of [`PreparedLight::indirect`].
pub const PIXEL_LIGHT_BYTES: u64 = 8;

/// One entry of a bind group; its place in the list is its binding number.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Binding {
    Buffer(BufferId),
    Texture(TextureId),
    Sampler(SamplerId),
}

/// A mesh asset's GPU copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpuMesh {
    pub vertices: BufferId,
    pub indices: BufferId,
    pub index_count: u32,
}

/// A material asset's GPU copy. A material without values or textures has no group for them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpuMaterial {
    /// Its shader's own pipeline, which draws into the surface's formats.
    pub pipeline: PipelineId,
    pub values: Option<BindGroupId>,
    pub textures: Option<BindGroupId>,
    /// The shader asset it is drawn with; `None` for the renderer's built-in one.
    pub shader: Option<AssetKey>,
    /// Its shader has a vertex stage of its own, so a mesh's box does not bound what it draws.
    pub moves_vertices: bool,
}

/// What was made, freed and read between two calls of [`Gpu::take_scope`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GpuScope {
    pub objects: Vec<GpuObject>,
    pub released: Vec<GpuObject>,
    pub files: Vec<AssetFile>,
}

impl GpuScope {
    /// Brings the list of what its maker owns up to date. An object is freed as often as it was
    /// made, because equal pipelines are one object.
    pub(crate) fn settle(&mut self, owned: &mut Vec<GpuObject>) {
        owned.append(&mut self.objects);
        for released in self.released.drain(..) {
            if let Some(place) = owned.iter().position(|object| *object == released) {
                owned.swap_remove(place);
            }
        }
    }
}

/// The device, its objects and the frame being recorded.
pub trait Gpu: Any {
    /// Different for every device ever opened. An id is only good on the device that made it.
    fn device_id(&self) -> u64;

    /// The pipeline turns to this pass: what is built and recorded from here on is its work.
    fn pass_started(&mut self, _name: &str) {}

    /// The running pass leaves the frame as it was: it failed, or still waits for its pipelines.
    fn pass_skipped(&mut self, _reason: &str) {}

    /// Returns at once; [`Self::pipeline_status`] says when the pipeline can draw.
    fn create_render_pipeline(
        &mut self,
        descriptor: &RenderPipelineDescriptor,
    ) -> Result<PipelineId>;

    /// Binds nothing of the engine's, so groups 0 and 1 are the pass's own here.
    fn create_compute_pipeline(&mut self, shader: &ComputeFile) -> Result<PipelineId>;

    fn pipeline_status(&self, pipeline: PipelineId) -> PipelineStatus;

    fn create_buffer(&mut self, label: &str, size: u64, usage: BufferUsage) -> Result<BufferId>;

    fn create_texture(&mut self, descriptor: &TextureDescriptor<'_>) -> Result<TextureId>;

    fn create_sampler(&mut self, descriptor: SamplerDescriptor) -> Result<SamplerId>;

    /// A texture file, decoded and given mip levels as its `.meta` file says. Saving the file
    /// runs the pass's `init` again.
    fn load_texture(&mut self, file: &AssetFile) -> Result<TextureId>;

    /// A model file's buffers, reloaded as [`Self::load_texture`] does.
    fn load_mesh(&mut self, file: &AssetFile) -> Result<GpuMesh>;

    /// A bind group in the layout `pipeline` has at `group`. `bindings` are in the order of their
    /// numbers in the shader, without those its entry points do not read.
    fn create_bind_group(
        &mut self,
        pipeline: PipelineId,
        group: u32,
        bindings: &[Binding],
    ) -> Result<BindGroupId>;

    /// Bind group 1 for a view other than the surface's, whose `CameraParams` this uniform buffer
    /// holds. A shader that reads light from it finds none.
    fn create_camera(&mut self, values: BufferId) -> Result<BindGroupId>;

    /// Has every later render pass of this surface read this light at bind group 1.
    fn light_meshes(&mut self, light: &PreparedLight) -> Result<()>;

    /// The light of the sky over the surface that draws now. `diffuse` differs once it is another.
    fn sky_light(&self) -> Result<SkyLight>;

    /// Frees an object its pass or query made. What they never free goes when they are rebuilt.
    fn release(&mut self, object: GpuObject);

    /// What was created and read since the last call, so a caller can free or rebuild it.
    fn take_scope(&mut self) -> GpuScope;

    /// Takes effect before anything this frame recorded, as wgpu's queue writes do.
    fn write_buffer(&mut self, buffer: BufferId, offset: u64, bytes: &[u8]);

    /// Fills a texture with tightly packed rows; takes effect as [`Self::write_buffer`] does.
    fn write_texture(&mut self, texture: TextureId, texels: &[u8]);

    /// Records a picture made on the CPU, sRGB RGBA8, stretched over the whole target.
    fn draw_pixels(&mut self, target: TextureId, size: (u32, u32), pixels: &[u8]) -> Result<()>;

    fn texture_size(&self, texture: TextureId) -> (u32, u32);

    fn texture_format(&self, texture: TextureId) -> TextureFormat;

    /// Records a render pass with bind groups 0 and 1 already bound.
    fn begin_render_pass<'a>(
        &'a mut self,
        descriptor: &RenderPassDescriptor<'_>,
    ) -> Result<Box<dyn RenderPass + 'a>>;

    fn begin_compute_pass<'a>(&'a mut self, label: &str) -> Result<Box<dyn ComputePass + 'a>>;

    /// Whether a pipeline may set [`RenderPipelineDescriptor::clamp_depth`].
    fn can_clamp_depth(&self) -> bool;

    /// Whether ray tracing made this role's values for the surface that draws now.
    fn is_traced(&self, role: Role) -> bool;

    /// The shader asset cooked from this fragment file, once the asset manager holds it.
    fn shader_key(&self, shader: &ShaderFile) -> Option<AssetKey>;

    /// A mesh asset's GPU copy, once it is uploaded.
    fn mesh(&self, mesh: AssetKey) -> Option<GpuMesh>;

    /// A material asset's GPU copy, once it is built.
    fn material(&self, material: AssetKey) -> Option<GpuMaterial>;

    /// What a mesh is drawn with while its own material is not built.
    fn default_material(&self) -> Option<GpuMaterial>;
}

impl dyn Gpu {
    /// The renderer behind this interface, for the passes that live in its own crate.
    pub fn downcast_mut<T: Gpu>(&mut self) -> Option<&mut T> {
        (self as &mut dyn Any).downcast_mut()
    }
}

/// A colour texture a render pass draws into. `clear: None` keeps what it holds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorAttachment {
    pub texture: TextureId,
    pub clear: Option<[f32; 4]>,
}

/// The depth texture a render pass tests against. A clear puts it at the far plane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DepthAttachment {
    pub texture: TextureId,
    pub clear: bool,
}

/// A render pass to record.
#[derive(Clone, Debug, PartialEq)]
pub struct RenderPassDescriptor<'a> {
    pub label: &'a str,
    pub color: &'a [ColorAttachment],
    pub depth: Option<DepthAttachment>,
    /// The rectangle clip space maps onto; the whole target without one.
    pub viewport: Option<RenderViewport>,
    /// The pixels that may change; every one without it.
    pub scissor: Option<RenderViewport>,
}

/// A render pass being recorded. Dropping it ends the pass.
pub trait RenderPass {
    fn set_pipeline(&mut self, pipeline: PipelineId);

    fn set_bind_group(&mut self, group: u32, bind_group: BindGroupId);

    fn set_vertex_buffer(&mut self, slot: u32, buffer: BufferId);

    /// Indices are `u32`.
    fn set_index_buffer(&mut self, buffer: BufferId);

    fn draw(&mut self, vertices: Range<u32>, instances: Range<u32>);

    fn draw_indexed(&mut self, indices: Range<u32>, instances: Range<u32>);

    /// Draws what five `u32` at this byte of a storage buffer say: the index count, the instance
    /// count, and the first index, vertex and instance.
    fn draw_indexed_indirect(&mut self, arguments: BufferId, offset: u64);

    /// Has clip space map onto this rectangle from here on, and changes no pixel outside it.
    fn set_viewport(&mut self, viewport: RenderViewport);

    /// Binds a material's values and textures at groups 2 and 3.
    fn set_material(&mut self, material: &GpuMaterial) {
        if let Some(values) = material.values {
            self.set_bind_group(2, values);
        }
        if let Some(textures) = material.textures {
            self.set_bind_group(3, textures);
        }
    }

    /// Binds a mesh's buffers and draws these instances of it.
    fn draw_mesh(&mut self, mesh: &GpuMesh, instances: Range<u32>) {
        self.set_vertex_buffer(0, mesh.vertices);
        self.set_index_buffer(mesh.indices);
        self.draw_indexed(0..mesh.index_count, instances);
    }
}

/// A compute pass being recorded. Dropping it ends the pass.
pub trait ComputePass {
    fn set_pipeline(&mut self, pipeline: PipelineId);

    fn set_bind_group(&mut self, group: u32, bind_group: BindGroupId);

    fn dispatch_workgroups(&mut self, x: u32, y: u32, z: u32);
}
