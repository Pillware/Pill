//! # Responsibilities
//! - Draws depth, normals, motion and instance ids for traced light, channel views and a prepass.

// Standard library
use std::collections::HashMap;
use std::ops::Range;

// External crates
use pill_core::math::{Matrix4f, Vector4f};
use pill_engine::Entity;
use pill_renderer_api::gpu::TextureFormat;
use pill_renderer_api::pass::{FrameContext, InitContext, Pass, PassIo, QueryHandle, Target};
use pill_renderer_api::pipeline::Pipeline;
use pill_renderer_api::{RenderViewport, GBUFFER_INSTANCE, GBUFFER_MOTION, GBUFFER_NORMALS};
use pill_rendering_core::passes::files_draw_opaque;
use pill_rendering_core::queries::{SceneDraw, SceneQuery};
use pill_rendering_core::scene::ModelRows;
use pill_rendering_shaders::{GBUFFER_PREPASS_FRAGMENT, GBUFFER_PREPASS_VERTEX};

// Current crate
use super::renderer;
use crate::config::*;
use crate::error::{created, ErrorContext, Result};
use crate::gpu::formats::to_wgpu_format;
use crate::gpu::mesh_runs::{depth_attachment, draw_mesh_runs};
use crate::gpu::pass_objects::{mesh_of, shader_of, PassObjects};
use crate::gpu::pass_pipelines::{pipeline_layout, shader_module};
use crate::gpu::uniform_buffer::create_uniform_buffer;
use crate::overlay::set_viewport;
use crate::renderer::{not_drawing, SharedGpuState};
use crate::resources::{RendererMesh, RendererResourceStorage, RendererShader, Vertex};
use crate::{Instance, Renderer};

const NORMALS_FORMAT: TextureFormat = TextureFormat::Rgba16Float;
const MOTION_FORMAT: TextureFormat = TextureFormat::Rg16Float;
const INSTANCE_FORMAT: TextureFormat = TextureFormat::R32Uint;

/// The fragment stage after a vertex stage that is not the engine's: it needs no normals.
const ENGINE_FRAGMENT: &str = include_str!("../../res/shaders/gbuffer/engine_fragment.wgsl");

const LABEL: &str = "gbuffer prepass";

/// What the G-buffer pass leaves for the passes after it.
#[derive(Clone, Copy)]
pub(crate) struct GBufferTargets {
    pub(crate) depth: Target,
    pub(crate) normals: Target,
    pub(crate) motion: Target,
    pub(crate) instance: Target,
}

impl GBufferTargets {
    pub(crate) fn add(pipeline: &mut Pipeline) -> Self {
        Self {
            depth: pipeline.depth(),
            normals: pipeline.target(GBUFFER_NORMALS, NORMALS_FORMAT),
            motion: pipeline.target(GBUFFER_MOTION, MOTION_FORMAT),
            instance: pipeline.target(GBUFFER_INSTANCE, INSTANCE_FORMAT),
        }
    }

    /// The channels in the order the shaders write them.
    pub(crate) fn all(&self) -> [Target; 4] {
        [self.depth, self.normals, self.motion, self.instance]
    }
}

/// Draws every opaque mesh: through its own pipeline, or through the shader's when that moves
/// vertices or discards pixels.
pub(crate) struct GBufferPass {
    scene: QueryHandle<SceneQuery>,
    targets: GBufferTargets,
    pipeline: wgpu::RenderPipeline,
}

impl GBufferPass {
    pub(crate) fn new(
        gpu: &SharedGpuState,
        scene: QueryHandle<SceneQuery>,
        targets: GBufferTargets,
    ) -> Result<Self> {
        let engine = &gpu.renderer_resource_storage.engine_parameters;
        let layouts = [
            Some(engine.engine_parameters_bind_group_layout.clone()),
            Some(gpu.camera_bind_group_layout.clone()),
            None,
            None,
        ];
        let pipeline = ChannelPipeline {
            label: LABEL,
            layout: &pipeline_layout(&gpu.device, LABEL, &layouts),
            vertex: &shader_module(&gpu.device, LABEL, GBUFFER_PREPASS_VERTEX.source),
            fragment: &shader_module(&gpu.device, LABEL, GBUFFER_PREPASS_FRAGMENT.source),
            vertex_buffers: &[
                Some(RendererMesh::vertex_buffer_layout()),
                Some(Instance::vertex_buffer_layout()),
            ],
            depth_format: gpu.depth_format,
            depth_compare: wgpu::CompareFunction::Less,
        };
        Ok(Self {
            scene,
            targets,
            pipeline: pipeline.build(&gpu.device)?,
        })
    }
}

/// What one surface keeps from its last frame.
#[derive(Default)]
pub(crate) struct GBufferHistory {
    view_projection: Option<[[f32; 4]; 4]>,
    rows: HashMap<Entity, ModelRows>,
    instance_values: Option<InstanceValues>,
}

impl Pass for GBufferPass {
    type Gpu = GBufferHistory;

    fn name(&self) -> &str {
        "gbuffer.prepass"
    }

    fn io(&self, io: &mut PassIo) {
        io.query(self.scene);
        for target in self.targets.all() {
            io.write(target);
        }
    }

    fn init(&self, _ctx: &mut InitContext<'_>) -> Result<GBufferHistory> {
        Ok(GBufferHistory::default())
    }

    fn draw(&mut self, history: &mut GBufferHistory, frame: &mut FrameContext<'_>) -> Result<()> {
        let view = frame.view();
        let scene = frame.query(self.scene)?;
        let instances = frame.query_gpu(self.scene)?.id;
        let mut draws = scene.draws(frame.gpu, &view);
        // The depth of a mesh the files leave out or blend would cut a hole into the picture.
        draws.retain(|draw| files_draw_opaque(&frame.data.passes, draw.material.shader));
        let clears_depth = frame.takes_first_use(self.targets.depth)?;
        let mut channels = Vec::with_capacity(3);
        for channel in &self.targets.all()[1..] {
            frame.takes_first_use(*channel)?;
            channels.push(frame.texture(*channel)?);
        }

        let Renderer {
            state: gpu,
            objects,
            recording,
            ..
        } = renderer(frame.gpu)?;
        let recording = recording.as_mut().ok_or_else(not_drawing)?;
        let storage = &gpu.renderer_resource_storage;
        let camera = storage.camera(recording.camera)?;
        let mut views = Vec::with_capacity(3);
        for channel in channels {
            let texture = objects.texture(channel).context("a G-buffer channel")?;
            views.push(&texture.view);
        }
        let view_projection = camera.parameters_data.view_projection_matrix;
        let draws = SortedDraws::new(
            &draws,
            storage,
            scene,
            history,
            view_projection.to_cols_array_2d(),
            view.viewport,
        );
        let values = InstanceValues::write(&mut history.instance_values, gpu, &draws.values);
        let meshes = MeshPass {
            gpu,
            objects,
            camera: &recording.camera_bind_group,
            instances: objects.buffer(storage, instances)?,
            depth: &recording.depth_view,
            viewport: view.viewport,
        };

        let encoder = &mut recording.encoder;
        {
            let clear = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);
            let mut pass = meshes.begin(encoder, LABEL, &views, clear, clears_depth);
            pass.set_pipeline(&self.pipeline);
            let runs = draws.default.iter().filter_map(|draw| {
                let mesh = mesh_of(draw.mesh.vertices)?;
                Some((mesh, draw.instances.clone()))
            });
            draw_mesh_runs(&mut pass, storage, runs);
            for own in &draws.custom_vertex {
                if let OwnStages::Vertex(pipeline) = &own.shader.gbuffer_stages {
                    pass.set_pipeline(pipeline);
                    meshes.draw_each_instance(&mut pass, own, values);
                }
            }
        }
        if draws.discard.is_empty() {
            return Ok(());
        }
        {
            let label = "gbuffer prepass discard depth";
            let load = wgpu::LoadOp::Load;
            let mut pass = meshes.begin(encoder, label, &views[..1], load, false);
            for own in &draws.discard {
                if let OwnStages::Discard { depth, .. } = &own.shader.gbuffer_stages {
                    pass.set_pipeline(depth);
                    meshes.bind_material(&mut pass, own.draw);
                    meshes.draw(&mut pass, own.draw, own.draw.instances.clone());
                }
            }
        }
        // Only where the depth pass kept the pixel.
        let label = "gbuffer prepass discard channels";
        let mut pass = meshes.begin(encoder, label, &views, wgpu::LoadOp::Load, false);
        for own in &draws.discard {
            if let OwnStages::Discard { channels, .. } = &own.shader.gbuffer_stages {
                pass.set_pipeline(channels);
                meshes.draw_each_instance(&mut pass, own, values);
            }
        }
        Ok(())
    }
}

/// A frame's draws by the way their shader gets into the G-buffer.
#[derive(Default)]
struct SortedDraws<'a> {
    default: Vec<&'a SceneDraw>,
    custom_vertex: Vec<OwnDraw<'a>>,
    discard: Vec<OwnDraw<'a>>,
    values: Vec<GBufferDrawParams>,
}

/// A draw through its shader's own pipelines, one instance at a time. Its instances' values
/// start at `first_value`.
struct OwnDraw<'a> {
    draw: &'a SceneDraw,
    shader: &'a RendererShader,
    first_value: u32,
}

impl<'a> SortedDraws<'a> {
    fn new(
        draws: &'a [SceneDraw],
        storage: &'a RendererResourceStorage,
        scene: &SceneQuery,
        history: &mut GBufferHistory,
        view_projection: [[f32; 4]; 4],
        viewport: RenderViewport,
    ) -> Self {
        let last_view_projection = history.view_projection.replace(view_projection);
        let last_rows = std::mem::take(&mut history.rows);
        let mut sorted = Self::default();
        for draw in draws {
            let shader = shader_of(draw.material.pipeline);
            let Some(shader) = shader.and_then(|handle| storage.shaders.get(handle)) else {
                continue;
            };
            let own = OwnDraw {
                draw,
                shader,
                first_value: sorted.values.len() as u32,
            };
            match shader.gbuffer_stages {
                OwnStages::None => {
                    sorted.default.push(draw);
                    continue;
                }
                OwnStages::Vertex(_) => sorted.custom_vertex.push(own),
                OwnStages::Discard { .. } => sorted.discard.push(own),
            }
            for instance in draw.instances.clone() {
                let rows = scene.scene().matrices()[instance as usize];
                let entity = scene.scene().slot_entities()[instance as usize];
                history.rows.insert(entity, rows);
                let current_model = model_matrix(rows);
                let previous_model = model_matrix(last_rows.get(&entity).copied().unwrap_or(rows));
                let previous_from_current = previous_model * current_model.inverse();
                sorted.values.push(GBufferDrawParams {
                    instance_id: [instance, 0, 0, 0],
                    current_model: current_model.to_cols_array_2d(),
                    previous_model: previous_model.to_cols_array_2d(),
                    previous_view_projection: last_view_projection.unwrap_or(view_projection),
                    previous_from_current: previous_from_current.to_cols_array_2d(),
                    viewport_offset_and_size: [
                        viewport.x as f32,
                        viewport.y as f32,
                        viewport.width as f32,
                        viewport.height as f32,
                    ],
                });
            }
        }
        sorted
    }
}

fn model_matrix(rows: ModelRows) -> Matrix4f {
    let last_row = [0.0, 0.0, 0.0, 1.0];
    let [x, y, z, w] = [rows[0], rows[1], rows[2], last_row].map(Vector4f::from);
    Matrix4f::from_cols(x, y, z, w).transpose()
}

/// What `engine_fragment.wgsl` reads for one instance. Matrices are column-major.
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct GBufferDrawParams {
    instance_id: [u32; 4],
    current_model: [[f32; 4]; 4],
    previous_model: [[f32; 4]; 4],
    previous_view_projection: [[f32; 4]; 4],
    previous_from_current: [[f32; 4]; 4],
    viewport_offset_and_size: [f32; 4],
}

/// One [`GBufferDrawParams`] per instance that is drawn on its own, each at a dynamic offset.
struct InstanceValues {
    buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    stride: u32,
}

impl InstanceValues {
    fn write<'a>(
        kept: &'a mut Option<Self>,
        gpu: &SharedGpuState,
        values: &[GBufferDrawParams],
    ) -> Option<&'a Self> {
        if values.is_empty() {
            return None;
        }
        let value_size = std::mem::size_of::<GBufferDrawParams>();
        let alignment = gpu.device.limits().min_uniform_buffer_offset_alignment;
        let stride = value_size.next_multiple_of(alignment.max(1) as usize);
        let mut bytes = vec![0; values.len() * stride];
        for (slot, value) in bytes.chunks_exact_mut(stride).zip(values) {
            slot[..value_size].copy_from_slice(bytemuck::bytes_of(value));
        }
        let size = bytes.len() as u64;
        if !kept.as_ref().is_some_and(|kept| kept.buffer.size() >= size) {
            *kept = Some(Self::create(&gpu.device, size, stride as u32));
        }
        let kept = kept.as_ref()?;
        gpu.queue.write_buffer(&kept.buffer, 0, &bytes);
        Some(kept)
    }

    fn create(device: &wgpu::Device, size: u64, stride: u32) -> Self {
        let buffer = create_uniform_buffer(device, "gbuffer_draw_params", size);
        let value_size = std::mem::size_of::<GBufferDrawParams>() as u64;
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("gbuffer_draw_params_bind_group"),
            layout: &instance_values_layout(device),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &buffer,
                    offset: 0,
                    size: std::num::NonZeroU64::new(value_size),
                }),
            }],
        });
        Self {
            buffer,
            bind_group,
            stride,
        }
    }
}

/// What every render pass of the G-buffer binds.
struct MeshPass<'a> {
    gpu: &'a SharedGpuState,
    objects: &'a PassObjects,
    camera: &'a wgpu::BindGroup,
    instances: &'a wgpu::Buffer,
    depth: &'a wgpu::TextureView,
    viewport: RenderViewport,
}

impl MeshPass<'_> {
    fn begin<'e>(
        &self,
        encoder: &'e mut wgpu::CommandEncoder,
        label: &str,
        colors: &[&wgpu::TextureView],
        load: wgpu::LoadOp<wgpu::Color>,
        clears_depth: bool,
    ) -> wgpu::RenderPass<'e> {
        let color_attachments: Vec<_> = colors
            .iter()
            .map(|view| {
                Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load,
                        store: wgpu::StoreOp::Store,
                    },
                })
            })
            .collect();
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(label),
            color_attachments: &color_attachments,
            depth_stencil_attachment: Some(depth_attachment(self.depth, clears_depth)),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        set_viewport(&mut pass, self.viewport);
        let engine = &self.gpu.renderer_resource_storage.engine_parameters;
        pass.set_bind_group(
            ENGINE_PARAMETERS_BIND_GROUP_LAYOUT_INDEX,
            &engine.engine_parameters_bind_group,
            &[],
        );
        pass.set_bind_group(CAMERA_PARAMETERS_BIND_GROUP_LAYOUT_INDEX, self.camera, &[]);
        pass.set_vertex_buffer(1, self.instances.slice(..));
        pass
    }

    fn bind_material(&self, pass: &mut wgpu::RenderPass<'_>, draw: &SceneDraw) {
        let groups = [
            (
                MATERIAL_PARAMETERS_BIND_GROUP_LAYOUT_INDEX,
                draw.material.values,
            ),
            (
                MATERIAL_TEXTURES_BIND_GROUP_LAYOUT_INDEX,
                draw.material.textures,
            ),
        ];
        let storage = &self.gpu.renderer_resource_storage;
        for (index, group) in groups {
            let Some(group) = group else {
                continue;
            };
            match self.objects.bind_group(storage, group) {
                Some(found) => pass.set_bind_group(index, found, &[]),
                None => self
                    .objects
                    .report_unresolved("MeshPass::bind_material", group.raw()),
            }
        }
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, draw: &SceneDraw, instances: Range<u32>) {
        let mesh = mesh_of(draw.mesh.vertices);
        let storage = &self.gpu.renderer_resource_storage;
        draw_mesh_runs(
            pass,
            storage,
            mesh.map(|mesh| (mesh, instances)).into_iter(),
        );
    }

    /// The instance's values take the place of the material's, which the engine's fragment
    /// stage does not read.
    fn draw_each_instance(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        own: &OwnDraw<'_>,
        values: Option<&InstanceValues>,
    ) {
        let Some(values) = values else {
            return;
        };
        self.bind_material(pass, own.draw);
        for (value, instance) in (own.first_value..).zip(own.draw.instances.clone()) {
            pass.set_bind_group(
                MATERIAL_PARAMETERS_BIND_GROUP_LAYOUT_INDEX,
                &values.bind_group,
                &[value * values.stride],
            );
            self.draw(pass, own.draw, instance..instance + 1);
        }
    }
}

/// What a shader's meshes need of their own to get into the G-buffer. Built with the shader, so
/// no frame waits for it.
#[derive(Default)]
pub(crate) enum OwnStages {
    /// Nothing: the pass's own pipeline draws them.
    #[default]
    None,
    /// The shader moves vertices: its vertex stage, then the engine's fragment stage.
    Vertex(wgpu::RenderPipeline),
    /// The shader discards pixels: its own stages for the depth, then the channels where the
    /// depth is the one those left.
    Discard {
        depth: wgpu::RenderPipeline,
        channels: wgpu::RenderPipeline,
    },
}

/// The parts of a shader its [`OwnStages`] are built from.
pub(crate) struct ShaderParts<'a> {
    pub(crate) vertex: &'a wgpu::ShaderModule,
    pub(crate) fragment: &'a wgpu::ShaderModule,
    pub(crate) layout: &'a wgpu::PipelineLayout,
    pub(crate) engine_and_camera: [&'a wgpu::BindGroupLayout; 2],
    pub(crate) textures: Option<&'a wgpu::BindGroupLayout>,
    pub(crate) vertex_buffers: &'a [Option<wgpu::VertexBufferLayout<'a>>],
    pub(crate) depth_format: wgpu::TextureFormat,
    pub(crate) moves_vertices: bool,
    pub(crate) discards: bool,
}

impl OwnStages {
    /// The name the log gives this choice.
    pub(crate) fn name(&self) -> &'static str {
        match self {
            Self::None => "default",
            Self::Vertex(_) => "custom-vertex",
            Self::Discard { .. } => "discard",
        }
    }

    /// Compiles the stages a shader needs of its own, when it needs any.
    pub(crate) fn build(device: &wgpu::Device, shader: &ShaderParts<'_>) -> Result<Self> {
        if !shader.moves_vertices && !shader.discards {
            return Ok(Self::None);
        }
        let [engine, camera] = shader.engine_and_camera;
        let layouts = [
            Some(engine.clone()),
            Some(camera.clone()),
            Some(instance_values_layout(device)),
            shader.textures.cloned(),
        ];
        let layout = pipeline_layout(device, LABEL, &layouts);
        let channels = ChannelPipeline {
            label: "gbuffer own vertex stage",
            layout: &layout,
            vertex: shader.vertex,
            fragment: &shader_module(device, LABEL, ENGINE_FRAGMENT),
            vertex_buffers: shader.vertex_buffers,
            depth_format: shader.depth_format,
            depth_compare: if shader.discards {
                wgpu::CompareFunction::Equal
            } else {
                wgpu::CompareFunction::Less
            },
        };
        let channels = channels.build(device)?;
        if !shader.discards {
            return Ok(Self::Vertex(channels));
        }
        let depth = render_pipeline(
            device,
            &wgpu::RenderPipelineDescriptor {
                label: Some("gbuffer discard depth"),
                layout: Some(shader.layout),
                vertex: vertex_state(shader.vertex, shader.vertex_buffers),
                fragment: Some(fragment_state(
                    shader.fragment,
                    &[Some(wgpu::ColorTargetState {
                        format: to_wgpu_format(NORMALS_FORMAT),
                        blend: None,
                        write_mask: wgpu::ColorWrites::empty(),
                    })],
                )),
                primitive: back_faces_culled(),
                depth_stencil: Some(depth_state(
                    shader.depth_format,
                    wgpu::CompareFunction::Less,
                )),
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            },
        )?;
        Ok(Self::Discard { depth, channels })
    }
}

/// A pipeline that writes every channel.
struct ChannelPipeline<'a> {
    label: &'a str,
    layout: &'a wgpu::PipelineLayout,
    vertex: &'a wgpu::ShaderModule,
    fragment: &'a wgpu::ShaderModule,
    vertex_buffers: &'a [Option<wgpu::VertexBufferLayout<'a>>],
    depth_format: wgpu::TextureFormat,
    depth_compare: wgpu::CompareFunction,
}

impl ChannelPipeline<'_> {
    fn build(&self, device: &wgpu::Device) -> Result<wgpu::RenderPipeline> {
        let channels = [NORMALS_FORMAT, MOTION_FORMAT, INSTANCE_FORMAT].map(|format| {
            Some(wgpu::ColorTargetState {
                format: to_wgpu_format(format),
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })
        });
        render_pipeline(
            device,
            &wgpu::RenderPipelineDescriptor {
                label: Some(self.label),
                layout: Some(self.layout),
                vertex: vertex_state(self.vertex, self.vertex_buffers),
                fragment: Some(fragment_state(self.fragment, &channels)),
                primitive: back_faces_culled(),
                depth_stencil: Some(depth_state(self.depth_format, self.depth_compare)),
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            },
        )
    }
}

fn render_pipeline(
    device: &wgpu::Device,
    descriptor: &wgpu::RenderPipelineDescriptor<'_>,
) -> Result<wgpu::RenderPipeline> {
    let label = descriptor.label.unwrap_or_default();
    created(device, label, || device.create_render_pipeline(descriptor))
}

fn vertex_state<'a>(
    module: &'a wgpu::ShaderModule,
    buffers: &'a [Option<wgpu::VertexBufferLayout<'a>>],
) -> wgpu::VertexState<'a> {
    wgpu::VertexState {
        module,
        entry_point: Some("vs_main"),
        buffers,
        compilation_options: Default::default(),
    }
}

fn fragment_state<'a>(
    module: &'a wgpu::ShaderModule,
    targets: &'a [Option<wgpu::ColorTargetState>],
) -> wgpu::FragmentState<'a> {
    wgpu::FragmentState {
        module,
        entry_point: Some("fs_main"),
        targets,
        compilation_options: Default::default(),
    }
}

fn back_faces_culled() -> wgpu::PrimitiveState {
    wgpu::PrimitiveState {
        cull_mode: Some(wgpu::Face::Back),
        ..Default::default()
    }
}

/// Equal depth means a pass before this one drew it, so it is not written again.
fn depth_state(
    format: wgpu::TextureFormat,
    compare: wgpu::CompareFunction,
) -> wgpu::DepthStencilState {
    wgpu::DepthStencilState {
        format,
        depth_write_enabled: Some(compare != wgpu::CompareFunction::Equal),
        depth_compare: Some(compare),
        stencil: wgpu::StencilState::default(),
        bias: wgpu::DepthBiasState::default(),
    }
}

fn instance_values_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let value_size = std::mem::size_of::<GBufferDrawParams>() as u64;
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("gbuffer_draw_params_layout"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: true,
                min_binding_size: std::num::NonZeroU64::new(value_size),
            },
            count: None,
        }],
    })
}
