//! # Responsibilities
//! - Draws passes written as a game writes them: CPU, compute, fullscreen, own files, swaps.

// External crates
use pill_engine::asset_store::declare_module_root;
use pill_engine::{AssetManager, World};
use pill_renderer_api::error::Result;
use pill_renderer_api::gpu::*;
use pill_renderer_api::pass::*;
use pill_renderer_api::pipeline::{clear_pipeline, file_edited, set_pipeline, Pipeline};
use pill_renderer_api::{PillRenderer, RenderViewport, SurfaceId};
use pill_rendering_core::passes::{OpaqueInputs, OpaqueOutputs, OpaquePass};
use pill_rendering_core::queries::SceneQuery;

// Current crate
use crate::windowless_tests::{build_scene, level_of, Stage, SIZE};

const INVERT: ComputeFile = engine_compute("shaders/tests/invert_compute.wgsl", "cs_main");
const TINT: ShaderFile = engine_shader(
    "shaders/post_processing/fullscreen_vertex.hlsl",
    "shaders/tests/tint_fragment.wgsl",
);

/// Counts the entities of the World, the way a game's own query reads it.
#[derive(Default)]
struct EntityCount(u8);

impl WorldQuery for EntityCount {
    type Gpu = ();

    fn sync(&mut self, world: &World, _assets: &AssetManager) {
        self.0 = world.entity_count().min(255) as u8;
    }
}

/// A picture computed on the CPU: the pixel's column, row and the number of entities.
struct CpuPass {
    entities: QueryHandle<EntityCount>,
    output: Target,
}

fn cpu_pixel(x: u32, y: u32, entities: u8) -> [u8; 4] {
    [(x % 256) as u8, y as u8, entities, 255]
}

impl Pass for CpuPass {
    type Gpu = ();

    fn io(&self, io: &mut PassIo) {
        io.query(self.entities);
        io.write(self.output);
    }

    fn init(&self, _ctx: &mut InitContext<'_>) -> Result<()> {
        Ok(())
    }

    fn draw(&mut self, _gpu: &mut (), frame: &mut FrameContext<'_>) -> Result<()> {
        let entities = frame.query(self.entities)?.0;
        let size = frame.view().size;
        let pixels: Vec<u8> = (0..size.1)
            .flat_map(|y| (0..size.0).flat_map(move |x| cpu_pixel(x, y, entities)))
            .collect();
        frame.write_pixels(self.output, size, &pixels)
    }
}

/// Inverts a target into a storage texture of its own, then draws that tinted.
struct InvertPass {
    input: Target,
    output: Target,
    tint: [f32; 4],
}

struct InvertGpu {
    invert: PipelineId,
    invert_bindings: BindGroupId,
    tint: PipelineId,
    values: BindGroupId,
    textures: BindGroupId,
}

impl Pass for InvertPass {
    type Gpu = InvertGpu;

    fn io(&self, io: &mut PassIo) {
        io.read(self.input);
        io.write(self.output);
    }

    fn init(&self, ctx: &mut InitContext<'_>) -> Result<InvertGpu> {
        let picture = ctx.texture(self.input)?;
        let inverted = ctx.gpu.create_texture(&TextureDescriptor {
            label: "inverted",
            size: ctx.size(self.input)?,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsage::Storage,
        })?;
        let invert = ctx.gpu.create_compute_pipeline(&INVERT)?;
        let bindings = [Binding::Texture(picture), Binding::Texture(inverted)];
        let invert_bindings = ctx.gpu.create_bind_group(invert, 0, &bindings)?;
        let tint = ctx.fullscreen_pipeline(TINT, self.output)?;
        let sampler = ctx.gpu.create_sampler(SamplerDescriptor {
            nearest: true,
            ..Default::default()
        })?;
        Ok(InvertGpu {
            invert,
            invert_bindings,
            tint,
            values: ctx.values(tint, &[self.tint])?,
            textures: ctx.textures(tint, &[(inverted, sampler)])?,
        })
    }

    fn draw(&mut self, gpu: &mut InvertGpu, frame: &mut FrameContext<'_>) -> Result<()> {
        let (width, height) = frame.view().size;
        let mut pass = frame.gpu.begin_compute_pass("invert")?;
        pass.set_pipeline(gpu.invert);
        pass.set_bind_group(0, gpu.invert_bindings);
        pass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
        drop(pass);
        frame.draw_fullscreen("tint", self.output, gpu.tint, gpu.values, gpu.textures)
    }
}

/// Shows the depth buffer of the passes before it.
struct DepthPass {
    depth: Target,
    output: Target,
}

struct DepthGpu {
    pipeline: PipelineId,
    values: BindGroupId,
    textures: BindGroupId,
}

impl Pass for DepthPass {
    type Gpu = DepthGpu;

    fn io(&self, io: &mut PassIo) {
        io.read(self.depth);
        io.write(self.output);
    }

    fn init(&self, ctx: &mut InitContext<'_>) -> Result<DepthGpu> {
        let pipeline = ctx.depth_reading_pipeline(TINT, self.output, &[0])?;
        let depth = ctx.texture(self.depth)?;
        let sampler = ctx.gpu.create_sampler(SamplerDescriptor {
            nearest: true,
            ..Default::default()
        })?;
        Ok(DepthGpu {
            pipeline,
            values: ctx.values(pipeline, &[[1.0_f32; 4]])?,
            textures: ctx.textures(pipeline, &[(depth, sampler)])?,
        })
    }

    fn draw(&mut self, gpu: &mut DepthGpu, frame: &mut FrameContext<'_>) -> Result<()> {
        frame.draw_fullscreen("depth", self.output, gpu.pipeline, gpu.values, gpu.textures)
    }
}

fn cpu_pipeline() -> Pipeline {
    let mut pipeline = Pipeline::new("cpu");
    let entities = pipeline.query(EntityCount::default());
    let output = pipeline.surface();
    pipeline.pass(CpuPass { entities, output });
    pipeline
}

/// The CPU picture, inverted and drawn without its green.
fn inverted_pipeline() -> Pipeline {
    let mut pipeline = Pipeline::new("inverted");
    let entities = pipeline.query(EntityCount::default());
    // Not an sRGB target, so the values the passes hand over stay as they are.
    let picture = pipeline.target("picture", TextureFormat::Rgba8Unorm);
    pipeline.pass(CpuPass {
        entities,
        output: picture,
    });
    pipeline.pass(InvertPass {
        input: picture,
        output: pipeline.surface(),
        tint: [1.0, 0.0, 1.0, 1.0],
    });
    pipeline
}

fn stage() -> Option<Stage> {
    let mut stage = Stage::new()?;
    build_scene(stage.world());
    Some(stage)
}

#[test]
fn cpu_pass_every_pixel_reaches_the_surface() {
    let Some(mut stage) = stage() else {
        return;
    };
    set_pipeline(stage.world(), cpu_pipeline()).expect("a valid pipeline");

    let picture = stage.settled_picture(SurfaceId::PRIMARY);

    let entities = stage.world().entity_count() as u8;
    for y in 0..SIZE.1 {
        for x in 0..SIZE.0 {
            assert_eq!(
                picture.pixel(x, y),
                cpu_pixel(x, y, entities),
                "at {x}, {y}"
            );
        }
    }
}

#[test]
fn compute_and_fullscreen_passes_read_the_passes_before_them() {
    let Some(mut stage) = stage() else {
        return;
    };
    set_pipeline(stage.world(), inverted_pipeline()).expect("a valid pipeline");

    let picture = stage.settled_picture(SurfaceId::PRIMARY);

    picture.save("inverted");
    let [red_left, green, _, _] = picture.pixel(1, 10);
    let [red_right, ..] = picture.pixel(250, 10);
    assert_eq!(green, 0);
    assert!(red_left > 250, "{red_left}");
    assert!(red_right < 100, "{red_right}");
}

#[test]
fn a_pass_samples_the_depth_buffer() {
    let Some(mut stage) = stage() else {
        return;
    };
    let mut pipeline = Pipeline::new("depth");
    let scene = pipeline.query(SceneQuery::default());
    let (surface, depth) = (pipeline.surface(), pipeline.depth());
    pipeline.pass(OpaquePass {
        inputs: OpaqueInputs::new(scene),
        outputs: OpaqueOutputs {
            color: surface,
            depth,
        },
    });
    pipeline.pass(DepthPass {
        depth,
        output: surface,
    });
    set_pipeline(stage.world(), pipeline).expect("a valid pipeline");

    let picture = stage.settled_picture(SurfaceId::PRIMARY);

    picture.save("sampled_depth");
    assert_eq!(picture.pixel(0, 0)[0], 255, "nothing is drawn in the sky");
    assert!(picture.pixel(80, 50)[0] < 255, "a sphere is nearer");
}

#[test]
fn set_pipeline_mid_run_draws_the_new_one_and_clearing_it_the_old_picture() {
    let Some(mut stage) = stage() else {
        return;
    };
    let engine_picture = stage.settled_picture(SurfaceId::PRIMARY);

    set_pipeline(stage.world(), inverted_pipeline()).expect("a valid pipeline");
    let inverted = stage.settled_picture(SurfaceId::PRIMARY);
    set_pipeline(stage.world(), cpu_pipeline()).expect("a valid pipeline");
    let cpu = stage.settled_picture(SurfaceId::PRIMARY);
    clear_pipeline(stage.world());
    let engine_again = stage.settled_picture(SurfaceId::PRIMARY);

    assert!(engine_picture != inverted && inverted != cpu);
    assert!(engine_picture == engine_again);
}

#[test]
fn a_saved_shader_and_a_new_size_rebuild_the_pass() {
    let Some(mut stage) = stage() else {
        return;
    };
    set_pipeline(stage.world(), inverted_pipeline()).expect("a valid pipeline");
    let before = stage.settled_picture(SurfaceId::PRIMARY);

    file_edited(stage.world(), TINT.fragment);
    let after_save = stage.settled_picture(SurfaceId::PRIMARY);
    stage.renderer.resize_surface(SurfaceId::PRIMARY, 200, 120);
    let resized = stage.settled_picture(SurfaceId::PRIMARY);

    assert!(before == after_save);
    assert!(resized.pixel(1, 10) == before.pixel(1, 10));
}

#[test]
fn a_renderer_opened_again_rebuilds_the_pipeline() {
    let Some(mut stage) = stage() else {
        return;
    };
    set_pipeline(stage.world(), inverted_pipeline()).expect("a valid pipeline");
    let before = stage.settled_picture(SurfaceId::PRIMARY);

    stage.renderer = crate::renderer::Renderer::without_window(SIZE).expect("a second device");

    assert!(before == stage.settled_picture(SurfaceId::PRIMARY));
}

const POSTER: AssetFile = AssetFile::engine("pass_tests/poster.png");
const TRIANGLE: AssetFile = AssetFile::engine("pass_tests/triangle.obj");

/// Draws a texture file over the triangle of a model file, which covers the surface.
struct PosterPass {
    output: Target,
}

struct PosterGpu {
    pipeline: PipelineId,
    values: BindGroupId,
    textures: BindGroupId,
    triangle: GpuMesh,
}

impl Pass for PosterPass {
    type Gpu = PosterGpu;

    fn io(&self, io: &mut PassIo) {
        io.write(self.output);
    }

    fn init(&self, ctx: &mut InitContext<'_>) -> Result<PosterGpu> {
        let pipeline = ctx.fullscreen_pipeline(TINT, self.output)?;
        let poster = ctx.gpu.load_texture(&POSTER)?;
        let sampler = ctx.gpu.create_sampler(SamplerDescriptor {
            nearest: true,
            ..Default::default()
        })?;
        Ok(PosterGpu {
            pipeline,
            values: ctx.values(pipeline, &[[1.0_f32; 4]])?,
            textures: ctx.textures(pipeline, &[(poster, sampler)])?,
            triangle: ctx.gpu.load_mesh(&TRIANGLE)?,
        })
    }

    fn draw(&mut self, gpu: &mut PosterGpu, frame: &mut FrameContext<'_>) -> Result<()> {
        let mut pass = frame.begin_fullscreen_pass("poster", self.output, None)?;
        pass.set_pipeline(gpu.pipeline);
        pass.set_bind_group(2, gpu.values);
        pass.set_bind_group(3, gpu.textures);
        pass.draw_mesh(&gpu.triangle, 0..1);
        Ok(())
    }
}

fn save_poster(directory: &std::path::Path, colour: [u8; 3]) {
    let file = std::fs::File::create(directory.join("poster.png")).expect("a writable folder");
    let mut encoder = png::Encoder::new(file, 1, 1);
    encoder.set_color(png::ColorType::Rgb);
    let mut writer = encoder.write_header().expect("a header");
    writer.write_image_data(&colour).expect("one pixel");
}

#[test]
fn a_pass_loads_its_own_texture_and_model_and_a_save_reloads_them() {
    let Some(mut stage) = stage() else {
        return;
    };
    let root = std::env::temp_dir().join(format!("pill-pass-tests-{}", std::process::id()));
    let directory = root.join("pass_tests");
    std::fs::create_dir_all(&directory).expect("a writable folder");
    save_poster(&directory, [255, 0, 0]);
    let triangle = "v 0 0 0\nv 1 0 0\nv 0 1 0\nvt 0 0\nvn 0 0 1\nf 1/1/1 2/1/1 3/1/1\n";
    std::fs::write(directory.join("triangle.obj"), triangle).expect("a writable folder");
    declare_module_root("pass_tests", &root, &[]);
    let mut pipeline = Pipeline::new("poster");
    let output = pipeline.surface();
    pipeline.pass(PosterPass { output });
    set_pipeline(stage.world(), pipeline).expect("a valid pipeline");

    let red = stage.settled_picture(SurfaceId::PRIMARY);
    save_poster(&directory, [0, 0, 255]);
    let unsaved = stage.settled_picture(SurfaceId::PRIMARY);
    let game_poster = AssetFile::game("pass_tests/poster.png");
    assert!(!file_edited(stage.world(), game_poster), "another folder");
    assert!(file_edited(stage.world(), POSTER));
    let blue = stage.settled_picture(SurfaceId::PRIMARY);

    assert_eq!(red.pixel(SIZE.0 - 1, SIZE.1 - 1), [255, 0, 0, 255]);
    assert!(red == unsaved, "read once");
    assert_eq!(blue.pixel(0, 0), [0, 0, 255, 255]);
    std::fs::remove_dir_all(&root).expect("the folder is there");
}

const INDIRECT_STEPS: [ComputeFile; 2] = [
    engine_compute("shaders/tests/indirect_compute.hlsl", "cs_arguments"),
    engine_compute("shaders/tests/indirect_compute.hlsl", "cs_double"),
];

/// Adds a tint to the left half as often as two compute steps say.
struct IndirectPass {
    output: Target,
    tint: f32,
    instances: u32,
}

struct IndirectGpu {
    steps: [(PipelineId, BindGroupId); 2],
    arguments: BufferId,
    indices: BufferId,
    tint: PipelineId,
    values: BindGroupId,
    textures: BindGroupId,
}

impl Pass for IndirectPass {
    type Gpu = IndirectGpu;

    fn io(&self, io: &mut PassIo) {
        io.write(self.output);
    }

    fn init(&self, ctx: &mut InitContext<'_>) -> Result<IndirectGpu> {
        let draw = ctx.gpu.create_buffer("draw", 16, BufferUsage::Uniform)?;
        let draw_values = [3, self.instances].map(u32::to_ne_bytes).concat();
        ctx.gpu.write_buffer(draw, 0, &draw_values);
        let arguments = ctx
            .gpu
            .create_buffer("arguments", 20, BufferUsage::Storage)?;
        let indices = ctx.gpu.create_buffer("indices", 12, BufferUsage::Index)?;
        let triangle = [0, 1, 2].map(u32::to_ne_bytes).concat();
        ctx.gpu.write_buffer(indices, 0, &triangle);
        let bindings = [Binding::Buffer(draw), Binding::Buffer(arguments)];
        let mut step = |file: &ComputeFile, bindings: &[Binding]| -> Result<_> {
            let pipeline = ctx.gpu.create_compute_pipeline(file)?;
            let group = ctx.gpu.create_bind_group(pipeline, 0, bindings)?;
            Ok((pipeline, group))
        };
        let steps = [
            step(&INDIRECT_STEPS[0], &bindings)?,
            step(&INDIRECT_STEPS[1], &bindings[1..])?,
        ];
        let format = ctx.format(self.output)?;
        let tint = ctx.gpu.create_render_pipeline(&RenderPipelineDescriptor {
            blend: Blend::Premultiplied,
            ..RenderPipelineDescriptor::fullscreen(TINT, format)
        })?;
        let white = ctx.gpu.create_texture(&TextureDescriptor {
            label: "white",
            size: (1, 1),
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsage::Image,
        })?;
        ctx.gpu.write_texture(white, &[255; 4]);
        let sampler = ctx.gpu.create_sampler(SamplerDescriptor::default())?;
        Ok(IndirectGpu {
            steps,
            arguments,
            indices,
            tint,
            values: ctx.values(tint, &[[self.tint, self.tint, self.tint, 0.0]])?,
            textures: ctx.textures(tint, &[(white, sampler)])?,
        })
    }

    fn draw(&mut self, gpu: &mut IndirectGpu, frame: &mut FrameContext<'_>) -> Result<()> {
        let mut pass = frame.gpu.begin_compute_pass("arguments")?;
        for (pipeline, group) in gpu.steps {
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, group);
            pass.dispatch_workgroups(1, 1, 1);
        }
        drop(pass);
        let (width, height) = frame.view().size;
        frame.takes_first_use(self.output)?;
        let cleared = ColorAttachment {
            texture: frame.texture(self.output)?,
            clear: Some([0.0, 0.0, 0.0, 1.0]),
        };
        let mut pass = frame.gpu.begin_render_pass(&RenderPassDescriptor {
            label: "indirect",
            color: &[cleared],
            depth: None,
            viewport: None,
            scissor: None,
        })?;
        pass.set_pipeline(gpu.tint);
        pass.set_bind_group(2, gpu.values);
        pass.set_bind_group(3, gpu.textures);
        pass.set_index_buffer(gpu.indices);
        pass.set_viewport(RenderViewport {
            x: 0,
            y: 0,
            width: width / 2,
            height,
        });
        pass.draw_indexed_indirect(gpu.arguments, 0);
        Ok(())
    }
}

#[test]
fn an_indirect_draw_adds_light_as_often_as_compute_steps_wrote() {
    let Some(mut stage) = stage() else {
        return;
    };
    let mut pipeline = Pipeline::new("indirect");
    let sum = pipeline.target("sum", TextureFormat::Rgba8Unorm);
    pipeline.pass(IndirectPass {
        output: sum,
        tint: 0.1,
        instances: 3,
    });
    pipeline.pass(InvertPass {
        input: sum,
        output: pipeline.surface(),
        tint: [1.0; 4],
    });

    let picture = stage.picture_of("indirect", pipeline);

    let left = picture.pixel(SIZE.0 / 2 - 1, 10)[0];
    let right = picture.pixel(SIZE.0 / 2, 10)[0];
    assert!(left.abs_diff(level_of(1.0 - 0.6)) <= 2, "{left}");
    assert_eq!(right, 255);
}
