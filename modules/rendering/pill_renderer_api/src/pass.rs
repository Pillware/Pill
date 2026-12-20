//! # Responsibilities
//! - Defines [`Pass`], which draws, and [`WorldQuery`], which keeps what a pass draws up to date.

// Standard library
use std::any::type_name;
use std::cell::Cell;
use std::marker::PhantomData;
use std::sync::atomic::{AtomicU64, Ordering};

// External crates
use pill_engine::common_components::TransformComponent;
use pill_engine::{AssetManager, World};

// Current crate
use crate::error::{RendererError, Result};
use crate::gpu::*;
use crate::pipeline::{clear_if_unwritten, ErasedQuery, QueryEntry, SharedQueries};
use crate::{AssetKey, CameraComponent, RenderFrame, RenderViewport, SurfaceId};

/// One step of a frame: what it reads and writes, what it builds once and how it draws.
pub trait Pass: Send + 'static {
    /// What [`Self::init`] builds. The pipeline keeps one per surface.
    type Gpu: Send + 'static;

    /// The name errors, the log and the GPU profiler use.
    fn name(&self) -> &str {
        short_type_name::<Self>()
    }

    /// Lists the targets and queries the pass uses. It can reach no others.
    fn io(&self, io: &mut PassIo);

    /// Builds the pass's GPU objects. Runs again when a file it read is edited, and after a resize
    /// when it asked for a target's texture, size or buffer. What the last run made is freed.
    fn init(&self, ctx: &mut InitContext<'_>) -> Result<Self::Gpu>;

    /// Draws one surface's frame.
    fn draw(&mut self, gpu: &mut Self::Gpu, frame: &mut FrameContext<'_>) -> Result<()>;
}

/// One way of reading the World. It may query every frame or keep a list and apply changes;
/// the passes that hold its handle share one `sync` per frame.
pub trait WorldQuery: Send + Sync + 'static {
    /// Its data on the GPU; `()` for a query only the CPU reads.
    type Gpu: Send + Sync + 'static;

    /// Brings its data up to date with the World. Runs once per frame, before any pass.
    fn sync(&mut self, world: &World, assets: &AssetManager);

    /// Brings `gpu` up to date with its data. `None` on a new device.
    fn upload(&mut self, _gpu: &mut Option<Self::Gpu>, _ctx: &mut UploadContext<'_>) -> Result<()> {
        Ok(())
    }

    /// How many things it holds to draw, for the frame's metrics.
    fn drawables(&self) -> usize {
        0
    }
}

/// Names a query of one pipeline, and its type.
pub struct QueryHandle<Q> {
    pub(crate) index: usize,
    query_type: PhantomData<fn() -> Q>,
}

impl<Q> QueryHandle<Q> {
    pub(crate) fn new(index: usize) -> Self {
        Self {
            index,
            query_type: PhantomData,
        }
    }
}

impl<Q> Clone for QueryHandle<Q> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<Q> Copy for QueryHandle<Q> {}

/// Names a render target of one pipeline. Each surface has its own texture for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Target(pub(crate) usize);

impl Target {
    /// The surface itself.
    pub(crate) const SURFACE: Self = Self(0);
    /// The surface's depth buffer.
    pub(crate) const DEPTH: Self = Self(1);
}

/// Names a storage buffer of one pipeline that holds a value for every pixel. Each surface has
/// its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PixelBuffer(pub(crate) usize);

/// What one pass can leave for another.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PassResource {
    Target(Target),
    Buffer(PixelBuffer),
}

impl From<Target> for PassResource {
    fn from(target: Target) -> Self {
        Self::Target(target)
    }
}

impl From<PixelBuffer> for PassResource {
    fn from(buffer: PixelBuffer) -> Self {
        Self::Buffer(buffer)
    }
}

/// The targets, buffers and queries one pass uses.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PassIo {
    pub(crate) reads: Vec<PassResource>,
    pub(crate) writes: Vec<PassResource>,
    pub(crate) queries: Vec<usize>,
}

impl PassIo {
    /// The pass samples the target or reads the buffer. Testing against depth is reading it.
    pub fn read(&mut self, resource: impl Into<PassResource>) {
        self.reads.push(resource.into());
    }

    /// The pass draws into the target or fills the buffer.
    pub fn write(&mut self, resource: impl Into<PassResource>) {
        self.writes.push(resource.into());
    }

    /// The pass reads the World through this query.
    pub fn query<Q: WorldQuery>(&mut self, query: QueryHandle<Q>) {
        self.queries.push(query.index);
    }
}

/// The names of a pipeline's targets and buffers, for its errors.
#[derive(Default)]
pub(crate) struct ResourceNames {
    pub(crate) targets: Vec<String>,
    pub(crate) buffers: Vec<String>,
}

impl ResourceNames {
    /// `None` for a resource of another pipeline.
    pub(crate) fn name(&self, resource: PassResource) -> Option<&str> {
        let name = match resource {
            PassResource::Target(target) => self.targets.get(target.0),
            PassResource::Buffer(buffer) => self.buffers.get(buffer.0),
        };
        name.map(String::as_str)
    }

    /// The name and whether it is a target or a buffer.
    pub(crate) fn describe(&self, resource: PassResource) -> Option<String> {
        let kind = match resource {
            PassResource::Target(_) => "target",
            PassResource::Buffer(_) => "buffer",
        };
        Some(format!("{kind} `{}`", self.name(resource)?))
    }
}

/// The buffers behind one [`PixelBuffer`] on one surface: this frame's and the last one's.
#[derive(Clone, Copy)]
pub(crate) struct FrameBuffers {
    pub(crate) current: BufferId,
    pub(crate) last: BufferId,
}

/// The targets and buffers of one surface, as the running pass may see them.
#[derive(Clone, Copy)]
pub(crate) struct PassTargets<'a> {
    pub(crate) pass: &'a str,
    pub(crate) io: &'a PassIo,
    pub(crate) names: &'a ResourceNames,
    pub(crate) textures: &'a [TextureId],
    pub(crate) buffers: &'a [FrameBuffers],
}

impl PassTargets<'_> {
    fn texture(&self, target: Target) -> Result<TextureId> {
        self.check_declared(target.into())?;
        Ok(self.textures[target.0])
    }

    fn written_texture(&self, target: Target) -> Result<TextureId> {
        if self.io.writes.contains(&target.into()) {
            Ok(self.textures[target.0])
        } else {
            Err(self.undeclared(target.into(), "draws into"))
        }
    }

    fn buffers(&self, buffer: PixelBuffer) -> Result<FrameBuffers> {
        self.check_declared(buffer.into())?;
        Ok(self.buffers[buffer.0])
    }

    fn check_declared(&self, resource: PassResource) -> Result<()> {
        if self.io.reads.contains(&resource) || self.io.writes.contains(&resource) {
            Ok(())
        } else {
            Err(self.undeclared(resource, "uses"))
        }
    }

    fn undeclared(&self, resource: PassResource, what: &str) -> RendererError {
        let name = self.names.describe(resource);
        RendererError::Other {
            detail: format!(
                "pass `{}` {what} {}, which its `io` does not declare",
                self.pass,
                name.as_deref().unwrap_or("something of another pipeline")
            ),
        }
    }
}

/// What [`Pass::init`] builds with. `follows_size` says it asked for something a resize replaces.
pub struct InitContext<'a> {
    pub gpu: &'a mut dyn Gpu,
    pub surface: SurfaceId,
    pub(crate) targets: PassTargets<'a>,
    pub(crate) follows_size: Cell<bool>,
}

impl InitContext<'_> {
    /// The texture behind a target, to bind or to size a private texture by.
    pub fn texture(&self, target: Target) -> Result<TextureId> {
        self.follows_size.set(true);
        self.targets.texture(target)
    }

    /// The buffer behind a pixel buffer. One with a history trades places with
    /// [`Self::last_buffer`] every frame, so a pass binds both ways round.
    pub fn buffer(&self, buffer: PixelBuffer) -> Result<BufferId> {
        self.follows_size.set(true);
        Ok(self.targets.buffers(buffer)?.current)
    }

    /// The other buffer of one with a history.
    pub fn last_buffer(&self, buffer: PixelBuffer) -> Result<BufferId> {
        self.follows_size.set(true);
        Ok(self.targets.buffers(buffer)?.last)
    }

    pub fn format(&self, target: Target) -> Result<TextureFormat> {
        Ok(self.gpu.texture_format(self.targets.texture(target)?))
    }

    pub fn size(&self, target: Target) -> Result<(u32, u32)> {
        Ok(self.gpu.texture_size(self.texture(target)?))
    }

    /// Draws meshes, each with its own material. Writes depth when the pass's `io` writes it.
    pub fn mesh_pipeline(
        &mut self,
        shader: ShaderFile,
        color: Target,
        depth: Target,
    ) -> Result<PipelineId> {
        let mut descriptor = RenderPipelineDescriptor::meshes(shader, self.format(color)?);
        self.targets.texture(depth)?;
        if !self.targets.io.writes.contains(&depth.into()) {
            descriptor.depth = DepthUse::Test;
        }
        self.gpu.create_render_pipeline(&descriptor)
    }

    /// Draws one triangle over a whole target, or over a texture the pass made itself.
    pub fn fullscreen_pipeline(
        &mut self,
        shader: ShaderFile,
        color: impl Into<DrawInto>,
    ) -> Result<PipelineId> {
        self.depth_reading_pipeline(shader, color, &[])
    }

    /// [`Self::fullscreen_pipeline`] for a shader that samples depth buffers: those at these
    /// places in the list [`Self::textures`] binds. Their samplers must be `nearest`.
    pub fn depth_reading_pipeline(
        &mut self,
        shader: ShaderFile,
        color: impl Into<DrawInto>,
        depth_textures: &[u32],
    ) -> Result<PipelineId> {
        let format = match color.into() {
            DrawInto::Target(target) => self.format(target)?,
            DrawInto::Texture(texture) => self.gpu.texture_format(texture),
        };
        let bindings = depth_textures
            .iter()
            .flat_map(|place| [place * 2, place * 2 + 1]);
        self.gpu.create_render_pipeline(&RenderPipelineDescriptor {
            depth_bindings: bindings.collect(),
            ..RenderPipelineDescriptor::fullscreen(shader, format)
        })
    }

    /// Bind group 2: the shader's values, one `float4` each, in the order its file declares them.
    pub fn values(&mut self, pipeline: PipelineId, values: &[[f32; 4]]) -> Result<BindGroupId> {
        let bytes: Vec<u8> = values
            .iter()
            .flatten()
            .flat_map(|value| value.to_le_bytes())
            .collect();
        let label = format!("{} values", self.targets.pass);
        let buffer = self
            .gpu
            .create_buffer(&label, bytes.len() as u64, BufferUsage::Uniform)?;
        self.gpu.write_buffer(buffer, 0, &bytes);
        self.gpu
            .create_bind_group(pipeline, 2, &[Binding::Buffer(buffer)])
    }

    /// Bind group 3: each texture, then the sampler it is read with.
    pub fn textures(
        &mut self,
        pipeline: PipelineId,
        textures: &[(TextureId, SamplerId)],
    ) -> Result<BindGroupId> {
        let bindings: Vec<Binding> = textures
            .iter()
            .flat_map(|(texture, sampler)| [Binding::Texture(*texture), Binding::Sampler(*sampler)])
            .collect();
        self.gpu.create_bind_group(pipeline, 3, &bindings)
    }
}

/// What [`WorldQuery::upload`] writes with.
pub struct UploadContext<'a> {
    pub gpu: &'a mut dyn Gpu,
    pub data: &'a RenderFrame,
    pub assets: &'a AssetManager,
}

/// One surface as a camera sees it this frame.
#[derive(Clone, Copy, Debug)]
pub struct View {
    pub surface: SurfaceId,
    pub camera: CameraComponent,
    pub transform: TransformComponent,
    /// The part of the surface the camera fills.
    pub viewport: RenderViewport,
    pub size: (u32, u32),
}

/// One surface's frame while it is drawn, shared by every pipeline that draws into it.
/// `generation` differs once the surface's own textures were made again, also at the same size.
pub struct SurfaceFrame {
    pub view: View,
    pub color: TextureId,
    pub depth: TextureId,
    /// What the surface starts from; every other target starts from the frame's background.
    pub clear_color: [f32; 4],
    pub generation: u64,
    pub(crate) written: Vec<TextureId>,
    pub(crate) id: u64,
}

/// Numbers every surface frame, from one.
static SURFACE_FRAMES: AtomicU64 = AtomicU64::new(1);

impl SurfaceFrame {
    /// A frame nothing has drawn into yet.
    pub fn new(view: View, color: TextureId, depth: TextureId, clear_color: [f32; 4]) -> Self {
        Self {
            view,
            color,
            depth,
            clear_color,
            generation: 0,
            written: Vec::new(),
            id: SURFACE_FRAMES.fetch_add(1, Ordering::Relaxed),
        }
    }

    /// Ends the frame: a surface no pipeline drew into shows its clear colour.
    pub fn finish(&mut self, gpu: &mut dyn Gpu, data: &RenderFrame) -> Result<()> {
        clear_if_unwritten(gpu, data, self, self.color)
    }

    /// Has the next pass that uses a texture clear it, whatever was drawn into it so far.
    pub fn clear_again(&mut self, texture: TextureId) {
        self.written.retain(|written| *written != texture);
    }

    /// Whether this is the texture's first use this frame, which therefore clears it.
    pub(crate) fn begins(&mut self, texture: TextureId) -> bool {
        let begins = !self.written.contains(&texture);
        if begins {
            self.written.push(texture);
        }
        begins
    }
}

/// A colour texture to draw into: a target of the pipeline, or a texture the pass made itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrawInto {
    Target(Target),
    Texture(TextureId),
}

impl From<Target> for DrawInto {
    fn from(target: Target) -> Self {
        Self::Target(target)
    }
}

impl From<TextureId> for DrawInto {
    fn from(texture: TextureId) -> Self {
        Self::Texture(texture)
    }
}

/// What [`Pass::draw`] records one surface's frame with.
pub struct FrameContext<'a> {
    pub gpu: &'a mut dyn Gpu,
    /// The frame's lights, sky, fog, clock and settings.
    pub data: &'a RenderFrame,
    pub(crate) surface: &'a mut SurfaceFrame,
    pub(crate) targets: PassTargets<'a>,
    pub(crate) queries: &'a [QueryEntry],
    pub(crate) shared: &'a SharedQueries,
}

impl<'a> FrameContext<'a> {
    /// The surface being drawn, and the part of it to draw into.
    pub fn view(&self) -> View {
        self.surface.view
    }

    /// Unique per surface frame, never 0.
    pub fn surface_frame_id(&self) -> u64 {
        self.surface.id
    }

    /// The texture behind a target on the surface being drawn.
    pub fn texture(&self, target: Target) -> Result<TextureId> {
        self.targets.texture(target)
    }

    /// The buffer behind a handle on the surface being drawn.
    pub fn buffer(&self, buffer: PixelBuffer) -> Result<BufferId> {
        Ok(self.targets.buffers(buffer)?.current)
    }

    /// What a buffer with a history held when this surface was drawn last.
    pub fn last_buffer(&self, buffer: PixelBuffer) -> Result<BufferId> {
        Ok(self.targets.buffers(buffer)?.last)
    }

    /// A query's data, as this frame's `sync` left it.
    pub fn query<Q: WorldQuery>(&self, query: QueryHandle<Q>) -> Result<&'a Q> {
        self.slot(query)?
            .query()
            .downcast_ref::<Q>()
            .ok_or_else(|| self.query_error::<Q>("names a query of another type"))
    }

    /// A query's data on the GPU.
    pub fn query_gpu<Q: WorldQuery>(&self, query: QueryHandle<Q>) -> Result<&'a Q::Gpu> {
        let gpu = self.slot(query)?.gpu().downcast_ref::<Option<Q::Gpu>>();
        let gpu = gpu.ok_or_else(|| self.query_error::<Q>("names a query of another type"))?;
        gpu.as_ref()
            .ok_or_else(|| self.query_error::<Q>("has nothing on the GPU"))
    }

    fn slot<Q>(&self, query: QueryHandle<Q>) -> Result<&'a dyn ErasedQuery> {
        let entry = self
            .queries
            .get(query.index)
            .filter(|_| self.targets.io.queries.contains(&query.index))
            .ok_or_else(|| self.query_error::<Q>("is not declared in the pass's `io`"))?;
        entry
            .slot(self.shared)
            .ok_or_else(|| self.query_error::<Q>("is shared, and the frame shares none"))
    }

    fn query_error<Q>(&self, why: &str) -> RendererError {
        RendererError::Other {
            detail: format!(
                "pass `{}`: query `{}` {why}",
                self.targets.pass,
                short_type_name::<Q>()
            ),
        }
    }

    /// Begins a pass over the camera's part of the surface, the way meshes are drawn.
    pub fn begin_render_pass(
        &mut self,
        label: &str,
        color: impl Into<DrawInto>,
        depth: Target,
    ) -> Result<Box<dyn RenderPass + '_>> {
        let viewport = self.surface.view.viewport;
        self.begin(
            label,
            &[color.into()],
            Some(depth),
            Some(viewport),
            Some(viewport),
        )
    }

    /// Begins a pass whose triangle covers the whole target and changes the camera's part of it.
    pub fn begin_fullscreen_pass(
        &mut self,
        label: &str,
        color: impl Into<DrawInto>,
        depth: Option<Target>,
    ) -> Result<Box<dyn RenderPass + '_>> {
        self.begin_fullscreen(label, &[color.into()], depth)
    }

    /// [`Self::begin_fullscreen_pass`] over any number of colour textures of one size.
    pub fn begin_fullscreen(
        &mut self,
        label: &str,
        color: &[DrawInto],
        depth: Option<Target>,
    ) -> Result<Box<dyn RenderPass + '_>> {
        let view = self.surface.view;
        let size = match color.first() {
            Some(color) => self.gpu.texture_size(self.drawn_texture(*color)?),
            None => view.size,
        };
        let scissor = viewport_in_target(view.viewport, view.size, size);
        self.begin(label, color, depth, None, Some(scissor))
    }

    /// Draws one triangle over the target with these values at group 2 and textures at group 3.
    pub fn draw_fullscreen(
        &mut self,
        label: &str,
        color: impl Into<DrawInto>,
        pipeline: PipelineId,
        values: impl Into<Option<BindGroupId>>,
        textures: impl Into<Option<BindGroupId>>,
    ) -> Result<()> {
        let mut pass = self.begin_fullscreen_pass(label, color, None)?;
        pass.set_pipeline(pipeline);
        if let Some(values) = values.into() {
            pass.set_bind_group(2, values);
        }
        if let Some(textures) = textures.into() {
            pass.set_bind_group(3, textures);
        }
        pass.draw(0..3, 0..1);
        Ok(())
    }

    /// Begins a pass over any number of colour textures. The first use of one in a frame clears it.
    pub fn begin(
        &mut self,
        label: &str,
        color: &[DrawInto],
        depth: Option<Target>,
        viewport: Option<RenderViewport>,
        scissor: Option<RenderViewport>,
    ) -> Result<Box<dyn RenderPass + '_>> {
        let mut attachments = Vec::with_capacity(color.len());
        for color in color {
            let texture = self.drawn_texture(*color)?;
            let clear_color = if texture == self.surface.color {
                self.surface.clear_color
            } else {
                self.data.background
            };
            attachments.push(ColorAttachment {
                texture,
                clear: self.surface.begins(texture).then_some(clear_color),
            });
        }
        let depth = match depth {
            Some(depth) => {
                let texture = self.targets.texture(depth)?;
                Some(DepthAttachment {
                    texture,
                    clear: self.surface.begins(texture),
                })
            }
            None => None,
        };
        self.gpu.begin_render_pass(&RenderPassDescriptor {
            label,
            color: &attachments,
            depth,
            viewport,
            scissor,
        })
    }

    /// Whether nothing used the target this frame yet, so a pass that begins its own render
    /// passes has to clear it. Says so once.
    pub fn takes_first_use(&mut self, target: Target) -> Result<bool> {
        let texture = self.targets.texture(target)?;
        Ok(self.surface.begins(texture))
    }

    /// Clears a target nothing drew into this frame, for a pass that records its own draws.
    pub fn clear_if_unwritten(&mut self, target: Target) -> Result<()> {
        let texture = self.targets.texture(target)?;
        clear_if_unwritten(self.gpu, self.data, self.surface, texture)
    }

    /// Shows a picture made on the CPU: sRGB RGBA8 rows, stretched over the whole target.
    pub fn write_pixels(&mut self, target: Target, size: (u32, u32), pixels: &[u8]) -> Result<()> {
        let texture = self.targets.written_texture(target)?;
        self.surface.begins(texture);
        self.gpu.draw_pixels(texture, size, pixels)
    }

    /// The scene's own values for this shader, when its post-processing profile holds some.
    pub fn profile_values(&self, shader: &ShaderFile) -> Option<BindGroupId> {
        self.profile_values_of(self.gpu.shader_key(shader)?)
    }

    /// [`Self::profile_values`] for a shader asset.
    pub fn profile_values_of(&self, shader: AssetKey) -> Option<BindGroupId> {
        let profile_entry = self
            .data
            .post_processing
            .iter()
            .find(|entry| entry.shader == shader)?;
        self.gpu
            .material(profile_entry.material)
            .filter(|material| material.shader == Some(shader))?
            .values
    }

    fn drawn_texture(&self, color: DrawInto) -> Result<TextureId> {
        match color {
            DrawInto::Target(target) => self.targets.written_texture(target),
            DrawInto::Texture(texture) => Ok(texture),
        }
    }
}

/// A viewport of a surface in the pixels of a target that holds the same picture at another size.
/// At least one pixel each way, because an empty rectangle is not a valid scissor.
pub fn viewport_in_target(
    viewport: RenderViewport,
    surface_size: (u32, u32),
    target_size: (u32, u32),
) -> RenderViewport {
    if surface_size == target_size {
        return viewport;
    }
    let scale = |length: u32, from: u32, to: u32| {
        (u64::from(length) * u64::from(to) / u64::from(from.max(1))) as u32
    };
    let (surface_width, surface_height) = surface_size;
    let (target_width, target_height) = target_size;
    let x = scale(viewport.x, surface_width, target_width).min(target_width.saturating_sub(1));
    let y = scale(viewport.y, surface_height, target_height).min(target_height.saturating_sub(1));
    let right = scale(viewport.x + viewport.width, surface_width, target_width);
    let bottom = scale(viewport.y + viewport.height, surface_height, target_height);
    RenderViewport::new(
        x,
        y,
        right.saturating_sub(x).max(1).min(target_width - x),
        bottom.saturating_sub(y).max(1).min(target_height - y),
    )
}

fn short_type_name<T: ?Sized>() -> &'static str {
    let name = type_name::<T>();
    let path = name.split('<').next().unwrap_or(name);
    path.rsplit("::").next().unwrap_or(path)
}
