//! # Responsibilities
//! - Runs pipelines against a GPU that only writes down what it was asked for.

// Standard library
use std::collections::{BTreeSet, HashMap};
use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

// External crates
use pill_engine::common_components::TransformComponent;
use pill_engine::{AssetManager, World};

// Current crate
use super::*;
use crate::{AssetKey, CameraComponent, RenderViewport, Role};

const SURFACE_COLOR: TextureId = TextureId::from_raw(1);
const SURFACE_DEPTH: TextureId = TextureId::from_raw(2);
const SHADER: ShaderFile = engine_shader("triangle_vertex.hlsl", "red_fragment.hlsl");
const OTHER_SHADER: ShaderFile = engine_shader("triangle_vertex.hlsl", "blue_fragment.hlsl");

#[derive(Default)]
struct NotingGpu {
    device: u64,
    next_id: u64,
    live: BTreeSet<u64>,
    textures: HashMap<u64, ((u32, u32), TextureFormat)>,
    buffer_sizes: Vec<u64>,
    compiling: bool,
    compile_error: Option<&'static str>,
    refused: HashMap<PipelineId, &'static str>,
    refuses_buffers: bool,
    freed_twice: usize,
    scope: GpuScope,
    log: Vec<String>,
}

impl NotingGpu {
    fn new() -> Self {
        Self {
            next_id: 100,
            ..Default::default()
        }
    }

    fn issue(&mut self, object: impl FnOnce(u64) -> GpuObject) -> u64 {
        self.next_id += 1;
        self.live.insert(self.next_id);
        self.scope.objects.push(object(self.next_id));
        self.next_id
    }

    fn take_log(&mut self) -> Vec<String> {
        std::mem::take(&mut self.log)
    }
}

impl Gpu for NotingGpu {
    fn device_id(&self) -> u64 {
        self.device
    }

    fn create_render_pipeline(
        &mut self,
        descriptor: &RenderPipelineDescriptor,
    ) -> Result<PipelineId> {
        if let ShaderSource::File(shader) = &descriptor.shader {
            self.scope.files.push(shader.vertex.clone());
            self.scope.files.push(shader.fragment.clone());
        }
        let id = self.issue(|id| GpuObject::Pipeline(PipelineId::from_raw(id)));
        let id = PipelineId::from_raw(id);
        self.refused
            .extend(self.compile_error.map(|error| (id, error)));
        Ok(id)
    }

    fn can_clamp_depth(&self) -> bool {
        false
    }

    fn is_traced(&self, _role: Role) -> bool {
        false
    }

    fn create_compute_pipeline(&mut self, _shader: &ComputeFile) -> Result<PipelineId> {
        unimplemented!()
    }

    fn pipeline_status(&self, pipeline: PipelineId) -> PipelineStatus {
        match self.refused.get(&pipeline) {
            Some(error) => PipelineStatus::Failed((*error).to_owned()),
            None if self.compiling => PipelineStatus::Compiling,
            None => PipelineStatus::Ready,
        }
    }

    fn create_buffer(&mut self, _label: &str, size: u64, _usage: BufferUsage) -> Result<BufferId> {
        if self.refuses_buffers {
            return Err(RendererError::Other {
                detail: "out of memory".to_owned(),
            });
        }
        self.buffer_sizes.push(size);
        Ok(BufferId::from_raw(
            self.issue(|id| GpuObject::Buffer(BufferId::from_raw(id))),
        ))
    }

    fn create_texture(&mut self, descriptor: &TextureDescriptor<'_>) -> Result<TextureId> {
        let id = self.issue(|id| GpuObject::Texture(TextureId::from_raw(id)));
        self.textures
            .insert(id, (descriptor.size, descriptor.format));
        Ok(TextureId::from_raw(id))
    }

    fn create_sampler(&mut self, _descriptor: SamplerDescriptor) -> Result<SamplerId> {
        unimplemented!()
    }

    fn load_texture(&mut self, _file: &AssetFile) -> Result<TextureId> {
        unimplemented!()
    }

    fn load_mesh(&mut self, _file: &AssetFile) -> Result<GpuMesh> {
        unimplemented!()
    }

    fn create_bind_group(
        &mut self,
        _pipeline: PipelineId,
        _group: u32,
        _bindings: &[Binding],
    ) -> Result<BindGroupId> {
        unimplemented!()
    }

    fn create_camera(&mut self, _values: BufferId) -> Result<BindGroupId> {
        unimplemented!()
    }

    fn light_meshes(&mut self, _light: &PreparedLight) -> Result<()> {
        unimplemented!()
    }

    fn sky_light(&self) -> Result<SkyLight> {
        unimplemented!()
    }

    fn release(&mut self, object: GpuObject) {
        let id = match object {
            GpuObject::Pipeline(id) => id.raw(),
            GpuObject::Buffer(id) => id.raw(),
            GpuObject::Texture(id) => id.raw(),
            GpuObject::Sampler(id) => id.raw(),
            GpuObject::BindGroup(id) => id.raw(),
        };
        self.freed_twice += usize::from(!self.live.remove(&id));
        self.scope.released.push(object);
    }

    fn take_scope(&mut self) -> GpuScope {
        std::mem::take(&mut self.scope)
    }

    fn write_buffer(&mut self, _buffer: BufferId, _offset: u64, _bytes: &[u8]) {}

    fn write_texture(&mut self, _texture: TextureId, _texels: &[u8]) {}

    fn draw_pixels(&mut self, target: TextureId, size: (u32, u32), _: &[u8]) -> Result<()> {
        self.log
            .push(format!("pixels {}x{} -> {}", size.0, size.1, target.raw()));
        Ok(())
    }

    fn texture_size(&self, texture: TextureId) -> (u32, u32) {
        self.textures
            .get(&texture.raw())
            .map_or((0, 0), |(size, _)| *size)
    }

    fn texture_format(&self, texture: TextureId) -> TextureFormat {
        match texture {
            SURFACE_COLOR => TextureFormat::Bgra8UnormSrgb,
            SURFACE_DEPTH => TextureFormat::Depth32Float,
            texture => self.textures[&texture.raw()].1,
        }
    }

    fn begin_render_pass<'a>(
        &'a mut self,
        descriptor: &RenderPassDescriptor<'_>,
    ) -> Result<Box<dyn RenderPass + 'a>> {
        let colors = descriptor.color.iter().map(|color| {
            let load = if color.clear.is_some() {
                "clear"
            } else {
                "keep"
            };
            format!(" {load} {}", self.texture_name(color.texture))
        });
        let depth = descriptor.depth.map(|depth| {
            let load = if depth.clear { "clear" } else { "keep" };
            format!(" {load} depth")
        });
        let line = format!(
            "{}:{}{}",
            descriptor.label,
            colors.collect::<String>(),
            depth.unwrap_or_default()
        );
        self.log.push(line);
        Ok(Box::new(NotingPass))
    }

    fn begin_compute_pass<'a>(&'a mut self, _label: &str) -> Result<Box<dyn ComputePass + 'a>> {
        unimplemented!()
    }

    fn shader_key(&self, _shader: &ShaderFile) -> Option<AssetKey> {
        None
    }

    fn mesh(&self, _mesh: AssetKey) -> Option<GpuMesh> {
        None
    }

    fn material(&self, _material: AssetKey) -> Option<GpuMaterial> {
        None
    }

    fn default_material(&self) -> Option<GpuMaterial> {
        None
    }
}

impl NotingGpu {
    fn texture_name(&self, texture: TextureId) -> &'static str {
        match texture {
            SURFACE_COLOR => "surface",
            SURFACE_DEPTH => "depth",
            _ => "target",
        }
    }
}

struct NotingPass;

impl RenderPass for NotingPass {
    fn set_pipeline(&mut self, _pipeline: PipelineId) {}
    fn set_bind_group(&mut self, _group: u32, _bind_group: BindGroupId) {}
    fn set_vertex_buffer(&mut self, _slot: u32, _buffer: BufferId) {}
    fn set_index_buffer(&mut self, _buffer: BufferId) {}
    fn draw(&mut self, _vertices: Range<u32>, _instances: Range<u32>) {}
    fn draw_indexed(&mut self, _indices: Range<u32>, _instances: Range<u32>) {}
    fn draw_indexed_indirect(&mut self, _arguments: BufferId, _offset: u64) {}
    fn set_viewport(&mut self, _viewport: RenderViewport) {}
}

/// Fills its output with a triangle, and reads an input when it has one.
struct Fill {
    name: &'static str,
    shader: ShaderFile,
    input: Option<Target>,
    output: Target,
    inits: Arc<AtomicUsize>,
}

impl Fill {
    fn new(name: &'static str, input: Option<Target>, output: Target) -> Self {
        Self {
            name,
            shader: SHADER,
            input,
            output,
            inits: Arc::default(),
        }
    }
}

impl Pass for Fill {
    type Gpu = PipelineId;

    fn name(&self) -> &str {
        self.name
    }

    fn io(&self, io: &mut PassIo) {
        if let Some(input) = self.input {
            io.read(input);
        }
        io.write(self.output);
    }

    fn init(&self, ctx: &mut InitContext<'_>) -> Result<PipelineId> {
        self.inits.fetch_add(1, Ordering::Relaxed);
        if let Some(input) = self.input {
            ctx.texture(input)?;
        }
        ctx.fullscreen_pipeline(self.shader.clone(), self.output)
    }

    fn draw(&mut self, pipeline: &mut PipelineId, frame: &mut FrameContext<'_>) -> Result<()> {
        frame.draw_fullscreen(self.name, self.output, *pipeline, None, None)
    }
}

/// Draws into a target its `io` leaves out.
struct Trespass {
    target: Target,
}

impl Pass for Trespass {
    type Gpu = ();

    fn io(&self, _io: &mut PassIo) {}

    fn init(&self, _ctx: &mut InitContext<'_>) -> Result<()> {
        Ok(())
    }

    fn draw(&mut self, _gpu: &mut (), frame: &mut FrameContext<'_>) -> Result<()> {
        frame.write_pixels(self.target, (1, 1), &[0; 4])
    }
}

#[derive(Default)]
struct Counter {
    syncs: Arc<AtomicUsize>,
    uploads: Arc<AtomicUsize>,
}

impl WorldQuery for Counter {
    type Gpu = BufferId;

    fn sync(&mut self, _world: &World, _assets: &AssetManager) {
        self.syncs.fetch_add(1, Ordering::Relaxed);
    }

    fn upload(&mut self, gpu: &mut Option<BufferId>, ctx: &mut UploadContext<'_>) -> Result<()> {
        if gpu.is_none() {
            *gpu = Some(ctx.gpu.create_buffer("counter", 4, BufferUsage::Vertex)?);
            self.uploads.fetch_add(1, Ordering::Relaxed);
        }
        Ok(())
    }
}

struct Reader {
    query: QueryHandle<Counter>,
    surface: Target,
}

impl Pass for Reader {
    type Gpu = ();

    fn io(&self, io: &mut PassIo) {
        io.query(self.query);
        io.write(self.surface);
    }

    fn init(&self, _ctx: &mut InitContext<'_>) -> Result<()> {
        Ok(())
    }

    fn draw(&mut self, _gpu: &mut (), frame: &mut FrameContext<'_>) -> Result<()> {
        frame.query(self.query)?;
        frame.query_gpu(self.query)?;
        frame.write_pixels(self.surface, (2, 1), &[0; 8])
    }
}

fn surface_frame(surface: SurfaceId, size: (u32, u32)) -> SurfaceFrame {
    let view = View {
        surface,
        camera: CameraComponent::default(),
        transform: TransformComponent::default(),
        viewport: RenderViewport::full(size.0, size.1),
        size,
    };
    SurfaceFrame::new(view, SURFACE_COLOR, SURFACE_DEPTH, [0.0; 4])
}

fn draw(pipeline: &mut Pipeline, gpu: &mut NotingGpu, surface: SurfaceId, size: (u32, u32)) {
    let (data, mut frame) = (RenderFrame::default(), surface_frame(surface, size));
    pipeline
        .draw(gpu, &data, &mut frame)
        .and_then(|()| frame.finish(gpu, &data))
        .expect("the surface is drawn");
}

/// `first` into a target, `second` from that target onto the surface.
fn two_step_pipeline() -> (Pipeline, [Arc<AtomicUsize>; 2]) {
    let mut pipeline = Pipeline::new("two steps");
    let surface = pipeline.surface();
    let middle = pipeline.target("middle", TextureFormat::Rgba16Float);
    let first = Fill::new("first", None, middle);
    let second = Fill {
        shader: OTHER_SHADER,
        ..Fill::new("second", Some(middle), surface)
    };
    let inits = [first.inits.clone(), second.inits.clone()];
    pipeline.pass(first);
    pipeline.pass(second);
    (pipeline, inits)
}

fn counts(inits: &[Arc<AtomicUsize>; 2]) -> [usize; 2] {
    [0, 1].map(|index| inits[index].load(Ordering::Relaxed))
}

const PRIMARY: SurfaceId = SurfaceId::PRIMARY;

#[test]
fn passes_run_in_the_order_added_and_a_first_use_clears() {
    let (mut pipeline, _) = two_step_pipeline();
    let surface = pipeline.surface();
    pipeline.pass(Fill::new("third", None, surface));
    let mut gpu = NotingGpu::new();

    draw(&mut pipeline, &mut gpu, PRIMARY, (8, 8));

    assert_eq!(
        gpu.take_log(),
        [
            "first: clear target",
            "second: clear surface",
            "third: keep surface"
        ]
    );
}

#[test]
fn a_pipeline_that_draws_nothing_still_clears_the_surface() {
    let mut gpu = NotingGpu::new();
    draw(&mut Pipeline::new("empty"), &mut gpu, PRIMARY, (8, 8));
    assert_eq!(gpu.take_log(), ["clear: clear surface"]);
}

#[test]
fn a_read_before_any_write_is_refused_by_name() {
    let mut pipeline = Pipeline::new("broken");
    let surface = pipeline.surface();
    let hdr = pipeline.target("hdr", TextureFormat::Rgba16Float);
    pipeline.pass(Fill::new("tonemap", Some(hdr), surface));

    let error = pipeline.check().expect_err("nothing writes `hdr`");

    assert_eq!(
        error.to_string(),
        "pipeline `broken`: pass `tonemap` reads target `hdr`, which no earlier pass writes"
    );
}

#[test]
fn a_target_of_another_pipeline_is_refused() {
    let mut other = Pipeline::new("other");
    let foreign = other.target("foreign", TextureFormat::Rgba16Float);
    let mut pipeline = Pipeline::new("broken");
    pipeline.pass(Fill::new("fill", None, foreign));

    let error = pipeline.check().expect_err("the target is not its own");

    assert_eq!(
        error.to_string(),
        "pipeline `broken`: pass `fill` uses a target of another pipeline"
    );
}

#[test]
fn an_undeclared_target_stops_only_the_pass_that_uses_it() {
    let mut pipeline = Pipeline::new("trespass");
    let surface = pipeline.surface();
    pipeline.pass(Trespass { target: surface });
    pipeline.pass(Fill::new("fill", None, surface));
    let mut gpu = NotingGpu::new();

    draw(&mut pipeline, &mut gpu, PRIMARY, (8, 8));

    assert_eq!(gpu.take_log(), ["fill: clear surface"]);
    assert_eq!(
        pipeline.passes[0].reported.as_deref(),
        Some(
            "pass is not drawn: pass `Trespass` draws into target `surface`, which its `io` does \
             not declare"
        )
    );
}

#[test]
fn each_surface_builds_its_own_objects() {
    let (mut pipeline, inits) = two_step_pipeline();
    let mut gpu = NotingGpu::new();

    draw(&mut pipeline, &mut gpu, PRIMARY, (8, 8));
    draw(&mut pipeline, &mut gpu, SurfaceId(1), (4, 4));
    draw(&mut pipeline, &mut gpu, PRIMARY, (8, 8));

    assert_eq!(counts(&inits), [2, 2]);
    assert_eq!(gpu.live.len(), 6);

    pipeline.forget_surface(&mut gpu, SurfaceId(1));
    assert_eq!(gpu.live.len(), 3);
    pipeline.release(&mut gpu);
    assert!(gpu.live.is_empty());
}

#[test]
fn a_resize_rebuilds_the_pass_that_holds_a_target_and_frees_the_old_objects() {
    let (mut pipeline, inits) = two_step_pipeline();
    let mut gpu = NotingGpu::new();

    draw(&mut pipeline, &mut gpu, PRIMARY, (8, 8));
    draw(&mut pipeline, &mut gpu, PRIMARY, (16, 8));

    assert_eq!(counts(&inits), [1, 2]);
    assert_eq!(gpu.live.len(), 3);
}

#[test]
fn a_target_that_cannot_be_made_frees_the_ones_before_it() {
    let (mut pipeline, _) = two_step_pipeline();
    pipeline.pixel_buffer("light", 8);
    let mut gpu = NotingGpu {
        refuses_buffers: true,
        ..NotingGpu::new()
    };

    let (data, mut frame) = (RenderFrame::default(), surface_frame(PRIMARY, (8, 8)));
    for _ in 0..2 {
        assert!(pipeline.draw(&mut gpu, &data, &mut frame).is_err());
    }

    assert!(gpu.live.is_empty());
}

#[test]
fn fixed_sizes_stay_and_the_others_follow_the_surface() {
    let mut pipeline = Pipeline::new("sizes");
    let surface = pipeline.surface();
    pipeline.target("full", TextureFormat::Rgba16Float);
    pipeline.scaled_target("half", TextureFormat::Rgba16Float, 2);
    pipeline.fixed_target("map", TextureFormat::Depth16Unorm, (64, 32));
    pipeline.pixel_buffer("light", 8);
    pipeline.fixed_buffer("values", 80, BufferUsage::Uniform);
    pipeline.pass(Fill::new("fill", None, surface));

    for (size, sizes) in [
        ((8, 4), [(4, 2), (8, 4), (64, 32)]),
        ((16, 8), [(8, 4), (16, 8), (64, 32)]),
    ] {
        let mut gpu = NotingGpu::new();
        gpu.device = u64::from(size.0);
        draw(&mut pipeline, &mut gpu, PRIMARY, size);
        let mut made: Vec<_> = gpu.textures.values().map(|(size, _)| *size).collect();
        made.sort_unstable();
        assert_eq!(made, sizes);
        assert_eq!(gpu.buffer_sizes, [u64::from(size.0 * size.1) * 8, 80]);
    }
}

#[test]
fn a_resize_keeps_the_textures_and_buffers_with_a_size_of_their_own() {
    let mut pipeline = Pipeline::new("sizes");
    let surface = pipeline.surface();
    pipeline.target("full", TextureFormat::Rgba16Float);
    pipeline.fixed_target("map", TextureFormat::Depth16Unorm, (64, 32));
    pipeline.fixed_buffer("values", 80, BufferUsage::Uniform);
    pipeline.pixel_buffer("light", 8);
    pipeline.pass(Fill::new("fill", None, surface));
    let mut gpu = NotingGpu::new();
    draw(&mut pipeline, &mut gpu, PRIMARY, (8, 4));

    draw(&mut pipeline, &mut gpu, PRIMARY, (16, 8));

    let maps = gpu.textures.values().filter(|(size, _)| *size == (64, 32));
    assert_eq!(maps.count(), 1);
    assert_eq!(gpu.buffer_sizes, [80, 8 * 4 * 8, 16 * 8 * 8]);
    let live = gpu.live.len();
    pipeline.release(&mut gpu);
    assert_eq!((live, gpu.live.len(), gpu.freed_twice), (5, 0, 0));
}

#[test]
fn an_unwritten_depth_target_of_any_format_is_cleared_as_depth() {
    for format in [TextureFormat::Depth16Unorm, TextureFormat::Depth32Float] {
        let mut pipeline = Pipeline::new("unwritten");
        let surface = pipeline.surface();
        let map = pipeline.fixed_target("map", format, (64, 64));
        pipeline.pass(Replaces(map));
        pipeline.pass(Fill::new("fill", Some(map), surface));
        let mut gpu = NotingGpu::new();

        draw(&mut pipeline, &mut gpu, PRIMARY, (8, 8));

        assert_eq!(
            gpu.take_log(),
            ["clear: clear depth", "fill: clear surface"]
        );
    }
}

#[test]
fn a_file_edit_rebuilds_its_readers_which_draw_on_until_the_compile_ends() {
    let (mut pipeline, inits) = two_step_pipeline();
    let mut gpu = NotingGpu::new();
    draw(&mut pipeline, &mut gpu, PRIMARY, (8, 8));
    gpu.take_log();

    pipeline.file_changed(&OTHER_SHADER.fragment);
    gpu.compiling = true;
    draw(&mut pipeline, &mut gpu, PRIMARY, (8, 8));

    assert_eq!(counts(&inits), [1, 2]);
    assert_eq!(
        gpu.take_log(),
        ["first: clear target", "second: clear surface"]
    );
    assert_eq!(gpu.live.len(), 4);

    gpu.compiling = false;
    draw(&mut pipeline, &mut gpu, PRIMARY, (8, 8));
    assert_eq!(gpu.live.len(), 3);
}

#[test]
fn an_edited_pass_draws_on_until_its_new_version_is_built() {
    let mut pipeline = Pipeline::new("edited");
    let surface = pipeline.surface();
    let edited = pipeline.pass(Fill::new("fill", None, surface));
    let mut gpu = NotingGpu::new();
    draw(&mut pipeline, &mut gpu, PRIMARY, (8, 8));
    gpu.take_log();

    pipeline.edit(edited, |fill| fill.shader = OTHER_SHADER);
    gpu.compiling = true;
    draw(&mut pipeline, &mut gpu, PRIMARY, (8, 8));
    assert_eq!(gpu.take_log(), ["fill: clear surface"]);
    assert_eq!(gpu.live.len(), 2);

    gpu.compiling = false;
    draw(&mut pipeline, &mut gpu, PRIMARY, (8, 8));
    assert_eq!(gpu.take_log(), ["fill: clear surface"]);
    assert_eq!(gpu.live.len(), 1);
}

#[test]
fn an_edit_that_does_not_compile_keeps_the_old_picture_and_its_reason() {
    let mut pipeline = Pipeline::new("edited");
    let surface = pipeline.surface();
    let edited = pipeline.pass(Fill::new("fill", None, surface));
    let mut gpu = NotingGpu::new();
    draw(&mut pipeline, &mut gpu, PRIMARY, (8, 8));
    gpu.take_log();

    pipeline.edit(edited, |fill| fill.shader = OTHER_SHADER);
    gpu.compile_error = Some("unknown name");
    for _ in 0..2 {
        draw(&mut pipeline, &mut gpu, PRIMARY, (8, 8));
        assert_eq!(gpu.take_log(), ["fill: clear surface"]);
        let reason = pipeline.passes[0].reported.as_deref();
        assert_eq!(reason, Some("pass is drawn as before: unknown name"));
        assert_eq!(gpu.live.len(), 1);
    }
}

#[test]
fn a_resize_drops_the_old_version_of_a_pass_whose_edit_does_not_compile() {
    let (mut pipeline, _) = two_step_pipeline();
    let mut gpu = NotingGpu::new();
    draw(&mut pipeline, &mut gpu, PRIMARY, (8, 8));
    gpu.compile_error = Some("unknown name");
    pipeline.file_changed(&OTHER_SHADER.fragment);
    draw(&mut pipeline, &mut gpu, PRIMARY, (8, 8));
    gpu.take_log();

    draw(&mut pipeline, &mut gpu, PRIMARY, (16, 8));

    assert_eq!(
        gpu.take_log(),
        ["first: clear target", "clear: clear surface"]
    );
    let reason = pipeline.passes[1].reported.as_deref();
    assert_eq!(reason, Some("pass is not drawn: unknown name"));
    assert_eq!(gpu.live.len(), 2);
}

#[test]
fn surface_textures_made_again_at_the_same_size_rebuild_what_held_them() {
    let (mut pipeline, inits) = two_step_pipeline();
    let mut gpu = NotingGpu::new();
    draw(&mut pipeline, &mut gpu, PRIMARY, (8, 8));

    let (data, mut frame) = (RenderFrame::default(), surface_frame(PRIMARY, (8, 8)));
    frame.generation += 1;
    let drawn = pipeline.draw(&mut gpu, &data, &mut frame);

    drawn.expect("the surface is drawn");
    assert_eq!(counts(&inits), [1, 2]);
    assert_eq!(gpu.live.len(), 3);
}

/// Makes a buffer every frame and frees the last one itself.
struct Replaces(Target);

impl Pass for Replaces {
    type Gpu = Option<BufferId>;

    fn io(&self, io: &mut PassIo) {
        io.write(self.0);
    }

    fn init(&self, _ctx: &mut InitContext<'_>) -> Result<Option<BufferId>> {
        Ok(None)
    }

    fn draw(&mut self, held: &mut Option<BufferId>, frame: &mut FrameContext<'_>) -> Result<()> {
        let buffer = frame.gpu.create_buffer("own", 4, BufferUsage::Vertex)?;
        if let Some(replaced) = held.replace(buffer) {
            frame.gpu.release(GpuObject::Buffer(replaced));
        }
        Ok(())
    }
}

#[test]
fn an_object_a_pass_frees_itself_is_no_longer_its_own() {
    let mut pipeline = Pipeline::new("replaces");
    let surface = pipeline.surface();
    pipeline.pass(Replaces(surface));
    let mut gpu = NotingGpu::new();
    for _ in 0..3 {
        draw(&mut pipeline, &mut gpu, PRIMARY, (8, 8));
    }
    assert_eq!(gpu.live.len(), 1);

    pipeline.release(&mut gpu);
    assert!(gpu.live.is_empty());
    assert_eq!(gpu.freed_twice, 0);
}

struct Accumulate {
    history: PixelBuffer,
    seen: Arc<Mutex<Vec<(BufferId, BufferId)>>>,
}

impl Pass for Accumulate {
    type Gpu = ();

    fn io(&self, io: &mut PassIo) {
        io.write(self.history);
    }

    fn init(&self, _ctx: &mut InitContext<'_>) -> Result<()> {
        Ok(())
    }

    fn draw(&mut self, _gpu: &mut (), frame: &mut FrameContext<'_>) -> Result<()> {
        let pair = (
            frame.buffer(self.history)?,
            frame.last_buffer(self.history)?,
        );
        self.seen.lock().unwrap().push(pair);
        Ok(())
    }
}

#[test]
fn a_history_buffer_is_last_frames_on_the_next_frame() {
    let mut pipeline = Pipeline::new("history");
    let history = pipeline.history_buffer("history", 8);
    let seen = Arc::new(Mutex::new(Vec::new()));
    pipeline.pass(Accumulate {
        history,
        seen: seen.clone(),
    });
    let mut gpu = NotingGpu::new();
    for _ in 0..3 {
        draw(&mut pipeline, &mut gpu, PRIMARY, (8, 8));
    }
    let seen = seen.lock().unwrap();
    assert_ne!(seen[0].0, seen[0].1);
    assert_eq!(seen[1], (seen[0].1, seen[0].0));
    assert_eq!(seen[2], seen[0]);

    pipeline.release(&mut gpu);
    assert!(gpu.live.is_empty());
}

#[test]
fn a_new_device_rebuilds_everything_and_gets_no_old_ids() {
    let (mut pipeline, inits) = two_step_pipeline();
    draw(&mut pipeline, &mut NotingGpu::new(), PRIMARY, (8, 8));

    let mut new_gpu = NotingGpu {
        device: 1,
        ..NotingGpu::new()
    };
    draw(&mut pipeline, &mut new_gpu, PRIMARY, (8, 8));

    assert_eq!(counts(&inits), [2, 2]);
    assert_eq!(new_gpu.live.len(), 3);
}

#[test]
fn a_shared_query_syncs_once_and_an_unused_one_never() {
    let mut pipeline = Pipeline::new("queries");
    let surface = pipeline.surface();
    let shared = Counter::default();
    let unused = Counter::default();
    let (shared_syncs, unused_syncs) = (shared.syncs.clone(), unused.syncs.clone());
    let uploads = shared.uploads.clone();
    let query = pipeline.query(shared);
    pipeline.query(unused);
    pipeline.pass(Reader { query, surface });
    pipeline.pass(Reader { query, surface });
    let mut gpu = NotingGpu::new();
    let assets = AssetManager::new();

    pipeline.sync(&World::new(), &assets);
    pipeline.upload(&mut gpu, &RenderFrame::default(), &assets);
    draw(&mut pipeline, &mut gpu, PRIMARY, (8, 8));

    assert_eq!(shared_syncs.load(Ordering::Relaxed), 1);
    assert_eq!(uploads.load(Ordering::Relaxed), 1);
    assert_eq!(unused_syncs.load(Ordering::Relaxed), 0);
    assert_eq!(gpu.take_log(), ["pixels 2x1 -> 1", "pixels 2x1 -> 1"]);

    pipeline.release(&mut gpu);
    assert!(gpu.live.is_empty());
}

#[test]
fn a_refused_pipeline_leaves_the_active_one() {
    let mut world = World::new();
    assert!(active_pipeline(&world).is_none());
    set_pipeline(&mut world, two_step_pipeline().0).expect("a valid pipeline");

    let mut broken = Pipeline::new("broken");
    let surface = broken.surface();
    let hdr = broken.target("hdr", TextureFormat::Rgba16Float);
    broken.pass(Fill::new("tonemap", Some(hdr), surface));
    assert!(set_pipeline(&mut world, broken).is_err());

    let active = active_pipeline(&world).expect("the first one stays");
    assert_eq!(lock_pipeline(&active).name(), "two steps");
    clear_pipeline(&mut world);
    assert!(active_pipeline(&world).is_none());
}

#[test]
fn a_pipeline_set_again_is_registered_again() {
    let mut world = World::new();
    set_pipeline(&mut world, two_step_pipeline().0).expect("a valid pipeline");
    let reload = world.resource_registration_sequence();
    assert!(world.resource_ids_registered_since(reload).is_empty());

    set_pipeline(&mut world, Pipeline::new("after the reload")).expect("a valid pipeline");

    assert_eq!(world.resource_ids_registered_since(reload).len(), 1);
    let active = active_pipeline(&world).expect("the new one");
    assert_eq!(lock_pipeline(&active).name(), "after the reload");
}

/// Panics in `draw`, or in `init` when `early`.
struct Panics {
    early: bool,
    surface: Target,
}

impl Pass for Panics {
    type Gpu = ();

    fn io(&self, io: &mut PassIo) {
        io.write(self.surface);
    }

    fn init(&self, _ctx: &mut InitContext<'_>) -> Result<()> {
        assert!(!self.early, "in init");
        Ok(())
    }

    fn draw(&mut self, _gpu: &mut (), _frame: &mut FrameContext<'_>) -> Result<()> {
        panic!("in draw")
    }
}

#[derive(Default)]
struct PanicsOnSync;

impl WorldQuery for PanicsOnSync {
    type Gpu = ();

    fn sync(&mut self, _world: &World, _assets: &AssetManager) {
        panic!("in sync")
    }
}

struct ReadsBroken(QueryHandle<PanicsOnSync>);

impl Pass for ReadsBroken {
    type Gpu = ();

    fn io(&self, io: &mut PassIo) {
        io.query(self.0);
    }

    fn init(&self, _ctx: &mut InitContext<'_>) -> Result<()> {
        Ok(())
    }

    fn draw(&mut self, _gpu: &mut (), _frame: &mut FrameContext<'_>) -> Result<()> {
        Ok(())
    }
}

#[test]
fn a_panic_in_a_pass_or_a_query_stops_only_that_one() {
    let mut pipeline = Pipeline::new("panics");
    let surface = pipeline.surface();
    let query = pipeline.query(PanicsOnSync);
    pipeline.pass(ReadsBroken(query));
    for early in [true, false] {
        pipeline.pass(Panics { early, surface });
    }
    pipeline.pass(Fill::new("fill", None, surface));
    let mut gpu = NotingGpu::new();
    let assets = AssetManager::new();

    pipeline.sync(&World::new(), &assets);
    pipeline.upload(&mut gpu, &RenderFrame::default(), &assets);
    draw(&mut pipeline, &mut gpu, PRIMARY, (8, 8));

    assert_eq!(gpu.take_log(), ["fill: clear surface"]);
    let failure = pipeline.query_failures[0].as_deref();
    assert_eq!(failure, Some("panicked: in sync"));
}
