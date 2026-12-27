//! The universal G-buffer's GPU objects: its channel textures, the raster
//! prepass pipeline and the editor debug-view pipelines.
//!
//! # Responsibilities
//!
//! - Keep one texture per G-buffer channel, created only while a consumer
//!   reads the G-buffer ([`GBufferChannelTargets`]).
//! - Build the raster prepass pipeline that draws opaque geometry into the
//!   channel textures and shared depth ([`GBufferRenderer::prepass_pipeline`]).
//! - Build the custom-vertex and discard prepass pipelines a shader needs.
//! - Build the fullscreen debug pipelines that show one channel on an editor
//!   scene view ([`GBufferRenderer::debug_pipeline`]).
//!
//! # Design
//!
//! The prepass reuses the default vertex position path and writes normals,
//! motion and instance id into three attachments. Depth is the surface's
//! existing depth buffer. The debug view samples one channel with
//! `textureLoad`, so each channel format gets a matching pipeline and no
//! sampler layout is needed.

// External crates
use pill_renderer_api::editor::GBufferDebugView;

// Current crate
use crate::{
    error::{try_run_gpu_work_capturing_errors, RendererError, Result},
    resources::{RendererTexture, Vertex},
};

// =============================================================================
// Formats
// =============================================================================

/// Format of the octahedral shading and geometric normals channel.
pub(crate) const GBUFFER_NORMALS_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// Format of the motion channel.
pub(crate) const GBUFFER_MOTION_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rg16Float;
/// Format of the instance-id channel.
pub(crate) const GBUFFER_INSTANCE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R32Uint;

/// Which prepass path a shader takes into the G-buffer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum GBufferPrepassPath {
    /// The engine's default vertex and fragment stages.
    #[default]
    Default,
    /// The shader's own vertex stage and the engine's built-in fragment.
    CustomVertex,
    /// The shader's own stages for depth, then the engine fragment at equal depth.
    Discard,
}

impl GBufferPrepassPath {
    /// The name the prepass path log reports.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::CustomVertex => "custom-vertex",
            Self::Discard => "discard",
        }
    }
}

/// Per-draw values a custom-vertex or discard channel pass reads.
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct GBufferDrawParams {
    /// The instance's scene slot, which is the traced instance index.
    pub instance_id: [u32; 4],
    /// Current world-from-model matrix, column-major.
    pub current_model: [[f32; 4]; 4],
    /// Last frame's world-from-model matrix, column-major.
    pub previous_model: [[f32; 4]; 4],
    /// Last frame's world-to-clip matrix, column-major.
    pub previous_view_projection: [[f32; 4]; 4],
    /// Maps current world positions to last frame's world positions.
    pub previous_from_current: [[f32; 4]; 4],
    /// Viewport offset x/y and size width/height, in pixels.
    pub viewport_offset_and_size: [f32; 4],
}

/// The per-shader G-buffer pipelines and layout, when its shader needs more
/// than the default prepass.
pub(crate) struct ShaderGBufferPrepass {
    /// Which path this shader takes.
    pub path: GBufferPrepassPath,
    /// The custom-vertex single pass, when the shader takes that path.
    pub custom_vertex_pipeline: Option<wgpu::RenderPipeline>,
    /// The discard depth pass through the shader's own stages.
    pub discard_depth_pipeline: Option<wgpu::RenderPipeline>,
    /// The discard channel pass at equal depth.
    pub discard_channel_pipeline: Option<wgpu::RenderPipeline>,
    /// Layout of the per-draw dynamic uniform bind group (group 2).
    pub draw_bind_group_layout: Option<wgpu::BindGroupLayout>,
}

impl ShaderGBufferPrepass {
    /// The default-path empty resource set.
    pub(crate) fn default_path() -> Self {
        Self {
            path: GBufferPrepassPath::Default,
            custom_vertex_pipeline: None,
            discard_depth_pipeline: None,
            discard_channel_pipeline: None,
            draw_bind_group_layout: None,
        }
    }
}

// =============================================================================
// Channel Targets
// =============================================================================

/// One surface's G-buffer channel textures.
#[derive(Default)]
pub(crate) struct GBufferChannelTargets {
    /// The normals channel.
    pub normals_texture: Option<RendererTexture>,
    /// The motion channel.
    pub motion_texture: Option<RendererTexture>,
    /// The instance-id channel.
    pub instance_texture: Option<RendererTexture>,
    /// The surface size the channels were last created for.
    surface_size: Option<(u32, u32)>,
}

impl GBufferChannelTargets {
    /// Creates the channel textures for `surface_size`, rebuilding them if the
    /// surface resized.
    ///
    /// # Errors
    ///
    /// Returns [`RendererError::Other`] when the driver refuses a channel.
    pub(crate) fn ensure_channel_textures(
        &mut self,
        device: &wgpu::Device,
        surface_size: (u32, u32),
    ) -> Result<bool> {
        let clamped_surface_size = (surface_size.0.max(1), surface_size.1.max(1));
        if self.surface_size == Some(clamped_surface_size) {
            return Ok(false);
        }
        self.normals_texture = Some(RendererTexture::new_gbuffer_channel(
            device,
            "gbuffer.normals",
            clamped_surface_size.0,
            clamped_surface_size.1,
            GBUFFER_NORMALS_FORMAT,
        )?);
        self.motion_texture = Some(RendererTexture::new_gbuffer_channel(
            device,
            "gbuffer.motion",
            clamped_surface_size.0,
            clamped_surface_size.1,
            GBUFFER_MOTION_FORMAT,
        )?);
        self.instance_texture = Some(RendererTexture::new_gbuffer_channel(
            device,
            "gbuffer.instance",
            clamped_surface_size.0,
            clamped_surface_size.1,
            GBUFFER_INSTANCE_FORMAT,
        )?);
        self.surface_size = Some(clamped_surface_size);
        Ok(true)
    }

    /// The texture a debug view reads for `view`, or `None` when the channels
    /// are not allocated.
    pub(crate) fn texture_for(&self, view: GBufferDebugView) -> Option<&RendererTexture> {
        match view {
            GBufferDebugView::Normals => self.normals_texture.as_ref(),
            GBufferDebugView::Motion => self.motion_texture.as_ref(),
            GBufferDebugView::Instance => self.instance_texture.as_ref(),
            _ => None,
        }
    }
}

// =============================================================================
// Debug shaders
// =============================================================================

const DEBUG_FLOAT_FRAGMENT: &str =
    include_str!("../../res/shaders/gbuffer/debug_float_fragment.wgsl");

const DEBUG_UINT_FRAGMENT: &str =
    include_str!("../../res/shaders/gbuffer/debug_uint_fragment.wgsl");

const DEBUG_DEPTH_FRAGMENT: &str =
    include_str!("../../res/shaders/gbuffer/debug_depth_fragment.wgsl");

const DEBUG_STORAGE_FRAGMENT: &str =
    include_str!("../../res/shaders/gbuffer/debug_storage_fragment.wgsl");

const ENGINE_FRAGMENT: &str = include_str!("../../res/shaders/gbuffer/engine_fragment.wgsl");

// Reading the G-buffer channel textures directly from raw Vulkan through
// `as_hal` image views is the intended replacement for this intermediate pack
// step. It is not used yet because raw Vulkan image layout transitions would
// run behind wgpu's resource tracking and leave the channel textures in a
// layout wgpu does not expect.
const PACK_COMPUTE_SHADER: &str = include_str!("../../res/shaders/gbuffer/pack_compute.wgsl");

/// The uniform fields the parity comparison shader reads.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct GBufferParityParams {
    /// The camera's inverse view-projection matrix.
    pub inverse_view_projection: [[f32; 4]; 4],
    /// The camera position in world space.
    pub camera_position: [f32; 4],
    /// Surface width and height.
    pub surface_size: [u32; 2],
    /// Viewport offset x and y.
    pub viewport_offset: [u32; 2],
    /// Viewport width and height.
    pub viewport_size: [u32; 2],
    /// Padding to the uniform's 16-byte alignment.
    pub pad0: [u32; 2],
    /// Trailing padding.
    pub pad1: [u32; 4],
}

/// The uniform fields the role/history debug shader reads.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct GBufferDebugParams {
    /// Surface width, surface height, then two unused words.
    pub surface_size: [u32; 4],
    /// Viewport offset x, offset y, then two unused words.
    pub viewport_offset: [u32; 4],
    /// How many `u32` words one pixel takes in the values buffer.
    pub words_per_pixel: u32,
    /// Zero for shadow, one reflection, two indirect, three occlusion, four history.
    pub debug_mode: u32,
    /// Padding to the uniform's 16-byte alignment.
    pub pad: [u32; 2],
}

// =============================================================================
// GBufferRenderer
// =============================================================================

/// The G-buffer pipelines shared by every surface of one renderer.
pub(crate) struct GBufferRenderer {
    prepass: wgpu::RenderPipeline,
    debug_float_layout: wgpu::BindGroupLayout,
    debug_uint_layout: wgpu::BindGroupLayout,
    debug_depth_layout: wgpu::BindGroupLayout,
    debug_float: wgpu::RenderPipeline,
    debug_uint: wgpu::RenderPipeline,
    debug_depth: wgpu::RenderPipeline,
    debug_storage_layout: wgpu::BindGroupLayout,
    debug_storage: wgpu::RenderPipeline,
    #[cfg_attr(not(ray_tracing_enabled), allow(dead_code))]
    pack_layout: wgpu::BindGroupLayout,
    #[cfg_attr(not(ray_tracing_enabled), allow(dead_code))]
    pack: wgpu::ComputePipeline,
    fallback_storage: wgpu::Buffer,
}

impl GBufferRenderer {
    /// Builds the prepass and debug-view pipelines.
    ///
    /// # Errors
    ///
    /// Returns [`RendererError::Other`] when wgpu refuses a pipeline.
    pub(crate) fn new(
        device: &wgpu::Device,
        engine_bind_group_layout: &wgpu::BindGroupLayout,
        camera_bind_group_layout: &wgpu::BindGroupLayout,
        depth_format: wgpu::TextureFormat,
        surface_format: wgpu::TextureFormat,
    ) -> Result<Self> {
        let prepass = build_prepass_pipeline(
            device,
            engine_bind_group_layout,
            camera_bind_group_layout,
            depth_format,
        )?;
        let debug_float_layout = texture_only_bind_group_layout(
            device,
            "gbuffer_debug_float_layout",
            wgpu::TextureSampleType::Float { filterable: false },
        );
        let debug_uint_layout = texture_only_bind_group_layout(
            device,
            "gbuffer_debug_uint_layout",
            wgpu::TextureSampleType::Uint,
        );
        let debug_depth_layout = texture_only_bind_group_layout(
            device,
            "gbuffer_debug_depth_layout",
            wgpu::TextureSampleType::Depth,
        );
        let debug_float = build_debug_pipeline(
            device,
            "gbuffer_debug_float",
            surface_format,
            &debug_float_layout,
            DEBUG_FLOAT_FRAGMENT,
        )?;
        let debug_uint = build_debug_pipeline(
            device,
            "gbuffer_debug_uint",
            surface_format,
            &debug_uint_layout,
            DEBUG_UINT_FRAGMENT,
        )?;
        let debug_depth = build_debug_pipeline(
            device,
            "gbuffer_debug_depth",
            surface_format,
            &debug_depth_layout,
            DEBUG_DEPTH_FRAGMENT,
        )?;
        let debug_storage_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("gbuffer_debug_storage_layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage { read_only: true },
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                ],
            });
        let debug_storage =
            build_debug_storage_pipeline(device, surface_format, &debug_storage_layout)?;
        let pack_layout = pack_bind_group_layout(device);
        let pack = build_pack_pipeline(device, &pack_layout)?;
        let fallback_storage = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gbuffer_debug_zero_storage"),
            size: 4,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        Ok(Self {
            prepass,
            debug_float_layout,
            debug_uint_layout,
            debug_depth_layout,
            debug_float,
            debug_uint,
            debug_depth,
            debug_storage_layout,
            debug_storage,
            pack_layout,
            pack,
            fallback_storage,
        })
    }

    /// Records the raster-to-packed-record compute dispatch.
    #[cfg_attr(not(ray_tracing_enabled), allow(dead_code))]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record_pack_dispatch(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        params_buffer: &wgpu::Buffer,
        depth_view: &wgpu::TextureView,
        normals_view: &wgpu::TextureView,
        motion_view: &wgpu::TextureView,
        instance_view: &wgpu::TextureView,
        instances: &wgpu::Buffer,
        geometry_output_buffer: &wgpu::Buffer,
        surface_output_buffer: &wgpu::Buffer,
        previous_output_buffer: &wgpu::Buffer,
        viewport_size: (u32, u32),
    ) {
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("gbuffer_pack_bind_group"),
            layout: &self.pack_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: params_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(depth_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(normals_view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(motion_view),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::TextureView(instance_view),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: instances.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: geometry_output_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: surface_output_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 8,
                    resource: previous_output_buffer.as_entire_binding(),
                },
            ],
        });
        let mut compute_pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("gbuffer pack"),
            timestamp_writes: None,
        });
        compute_pass.set_pipeline(&self.pack);
        compute_pass.set_bind_group(0, &bind_group, &[]);
        compute_pass.dispatch_workgroups(
            viewport_size.0.div_ceil(8).max(1),
            viewport_size.1.div_ceil(8).max(1),
            1,
        );
    }

    /// The zero buffer bound when a role has no buffer yet.
    pub(crate) fn fallback_storage(&self) -> &wgpu::Buffer {
        &self.fallback_storage
    }

    /// Draws a role-buffer or history-length debug view over the surface.
    pub(crate) fn record_storage_debug(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        surface_view: &wgpu::TextureView,
        viewport: crate::components::RenderViewport,
        params_buffer: &wgpu::Buffer,
        values_buffer: &wgpu::Buffer,
    ) {
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("gbuffer_debug_storage_bind_group"),
            layout: &self.debug_storage_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: params_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: values_buffer.as_entire_binding(),
                },
            ],
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("gbuffer debug storage view"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: surface_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_viewport(
            viewport.x as f32,
            viewport.y as f32,
            viewport.width as f32,
            viewport.height as f32,
            0.0,
            1.0,
        );
        pass.set_scissor_rect(viewport.x, viewport.y, viewport.width, viewport.height);
        pass.set_pipeline(&self.debug_storage);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.draw(0..3, 0..1);
    }

    /// The pipeline the raster G-buffer prepass draws with.
    pub(crate) fn prepass_pipeline(&self) -> &wgpu::RenderPipeline {
        &self.prepass
    }

    /// Draws one channel across the whole surface as the editor debug view.
    ///
    /// `channel_texture` is the texture for `view`, or the surface depth
    /// texture when `view` is [`GBufferDebugView::Depth`].
    pub(crate) fn record_debug_view(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        surface_view: &wgpu::TextureView,
        viewport: crate::components::RenderViewport,
        view: GBufferDebugView,
        channel_texture: &RendererTexture,
    ) {
        let (bind_group_layout, debug_pipeline) = match view {
            GBufferDebugView::Depth => (&self.debug_depth_layout, &self.debug_depth),
            GBufferDebugView::Instance => (&self.debug_uint_layout, &self.debug_uint),
            GBufferDebugView::Normals | GBufferDebugView::Motion => {
                (&self.debug_float_layout, &self.debug_float)
            }
            _ => return,
        };
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("gbuffer_debug_bind_group"),
            layout: bind_group_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&channel_texture.texture_view),
            }],
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("gbuffer debug view"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: surface_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_viewport(
            viewport.x as f32,
            viewport.y as f32,
            viewport.width as f32,
            viewport.height as f32,
            0.0,
            1.0,
        );
        pass.set_scissor_rect(viewport.x, viewport.y, viewport.width, viewport.height);
        pass.set_pipeline(debug_pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.draw(0..3, 0..1);
    }
}

// =============================================================================
// Free Functions
// =============================================================================

fn pack_bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let buffer_entry = |binding: u32, read_only: bool| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    };
    let texture_entry =
        |binding: u32, sample_type: wgpu::TextureSampleType| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Texture {
                sample_type,
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("gbuffer_pack_layout"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            texture_entry(1, wgpu::TextureSampleType::Depth),
            texture_entry(2, wgpu::TextureSampleType::Float { filterable: false }),
            texture_entry(3, wgpu::TextureSampleType::Float { filterable: false }),
            texture_entry(4, wgpu::TextureSampleType::Uint),
            buffer_entry(5, true),
            buffer_entry(6, false),
            buffer_entry(7, false),
            buffer_entry(8, false),
        ],
    })
}

fn build_pack_pipeline(
    device: &wgpu::Device,
    pack_layout: &wgpu::BindGroupLayout,
) -> Result<wgpu::ComputePipeline> {
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("gbuffer_pack_pipeline_layout"),
        bind_group_layouts: &[Some(pack_layout)],
        immediate_size: 0,
    });
    let pipeline = try_run_gpu_work_capturing_errors(device, || {
        let shader_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("gbuffer_pack_shader"),
            source: wgpu::ShaderSource::Wgsl(PACK_COMPUTE_SHADER.into()),
        });
        device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("gbuffer_pack_pipeline"),
            layout: Some(&pipeline_layout),
            module: &shader_module,
            entry_point: Some("cs_main"),
            compilation_options: Default::default(),
            cache: None,
        })
    })
    .map_err(|detail| RendererError::Other {
        detail: format!("gbuffer pack pipeline: {detail}"),
    })?;
    Ok(pipeline)
}

fn build_prepass_pipeline(
    device: &wgpu::Device,
    engine_bind_group_layout: &wgpu::BindGroupLayout,
    camera_bind_group_layout: &wgpu::BindGroupLayout,
    depth_format: wgpu::TextureFormat,
) -> Result<wgpu::RenderPipeline> {
    use pill_rendering_shaders::{GBUFFER_PREPASS_FRAGMENT, GBUFFER_PREPASS_VERTEX};

    let vertex_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("gbuffer_prepass_vertex"),
        source: wgpu::ShaderSource::Wgsl(GBUFFER_PREPASS_VERTEX.source.into()),
    });
    let fragment_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("gbuffer_prepass_fragment"),
        source: wgpu::ShaderSource::Wgsl(GBUFFER_PREPASS_FRAGMENT.source.into()),
    });
    let empty_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("gbuffer_prepass_empty_layout"),
        entries: &[],
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("gbuffer_prepass_pipeline_layout"),
        bind_group_layouts: &[
            Some(engine_bind_group_layout),
            Some(camera_bind_group_layout),
            Some(&empty_layout),
            Some(&empty_layout),
        ],
        immediate_size: 0,
    });
    let channel_targets = [
        Some(wgpu::ColorTargetState {
            format: GBUFFER_NORMALS_FORMAT,
            blend: Some(wgpu::BlendState::REPLACE),
            write_mask: wgpu::ColorWrites::ALL,
        }),
        Some(wgpu::ColorTargetState {
            format: GBUFFER_MOTION_FORMAT,
            blend: Some(wgpu::BlendState::REPLACE),
            write_mask: wgpu::ColorWrites::ALL,
        }),
        Some(wgpu::ColorTargetState {
            format: GBUFFER_INSTANCE_FORMAT,
            blend: None,
            write_mask: wgpu::ColorWrites::ALL,
        }),
    ];
    try_run_gpu_work_capturing_errors(device, || {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("gbuffer_prepass_pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &vertex_module,
                entry_point: Some("vs_main"),
                buffers: &[
                    Some(crate::resources::RendererMesh::vertex_buffer_layout()),
                    Some(crate::Instance::vertex_buffer_layout()),
                ],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &fragment_module,
                entry_point: Some("fs_main"),
                targets: &channel_targets,
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: Some(wgpu::Face::Back),
                polygon_mode: wgpu::PolygonMode::Fill,
                conservative: false,
                unclipped_depth: false,
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: depth_format,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        })
    })
    .map_err(|detail| RendererError::Other {
        detail: format!("G-buffer prepass pipeline: {detail}"),
    })
}

fn gbuffer_channel_targets() -> [Option<wgpu::ColorTargetState>; 3] {
    [
        Some(wgpu::ColorTargetState {
            format: GBUFFER_NORMALS_FORMAT,
            blend: Some(wgpu::BlendState::REPLACE),
            write_mask: wgpu::ColorWrites::ALL,
        }),
        Some(wgpu::ColorTargetState {
            format: GBUFFER_MOTION_FORMAT,
            blend: Some(wgpu::BlendState::REPLACE),
            write_mask: wgpu::ColorWrites::ALL,
        }),
        Some(wgpu::ColorTargetState {
            format: GBUFFER_INSTANCE_FORMAT,
            blend: None,
            write_mask: wgpu::ColorWrites::ALL,
        }),
    ]
}

fn gbuffer_primitive_state() -> wgpu::PrimitiveState {
    wgpu::PrimitiveState {
        topology: wgpu::PrimitiveTopology::TriangleList,
        strip_index_format: None,
        front_face: wgpu::FrontFace::Ccw,
        cull_mode: Some(wgpu::Face::Back),
        polygon_mode: wgpu::PolygonMode::Fill,
        conservative: false,
        unclipped_depth: false,
    }
}

fn gbuffer_draw_bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("gbuffer_draw_params_layout"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: true,
                min_binding_size: Some(
                    std::num::NonZeroU64::new(std::mem::size_of::<GBufferDrawParams>() as u64)
                        .expect("GBufferDrawParams is not empty"),
                ),
            },
            count: None,
        }],
    })
}

/// Builds the prepass pipelines a shader takes beyond the default path.
///
/// # Errors
///
/// Returns [`RendererError::Other`] when wgpu refuses a prepass pipeline.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_shader_gbuffer_prepass(
    device: &wgpu::Device,
    path: GBufferPrepassPath,
    vertex_module: &wgpu::ShaderModule,
    fragment_module: &wgpu::ShaderModule,
    engine_bind_group_layout: &wgpu::BindGroupLayout,
    camera_bind_group_layout: &wgpu::BindGroupLayout,
    texture_bind_group_layout: Option<&wgpu::BindGroupLayout>,
    base_pipeline_layout: &wgpu::PipelineLayout,
    depth_format: wgpu::TextureFormat,
    vertex_layouts: &[wgpu::VertexBufferLayout],
) -> Result<ShaderGBufferPrepass> {
    if path == GBufferPrepassPath::Default {
        return Ok(ShaderGBufferPrepass::default_path());
    }
    let empty_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("gbuffer_prepass_empty_layout"),
        entries: &[],
    });
    let draw_bind_group_layout = gbuffer_draw_bind_group_layout(device);
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("gbuffer_shader_pipeline_layout"),
        bind_group_layouts: &[
            Some(engine_bind_group_layout),
            Some(camera_bind_group_layout),
            Some(&draw_bind_group_layout),
            Some(texture_bind_group_layout.unwrap_or(&empty_layout)),
        ],
        immediate_size: 0,
    });
    let engine_fragment = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("gbuffer_engine_fragment"),
        source: wgpu::ShaderSource::Wgsl(ENGINE_FRAGMENT.into()),
    });
    let channel_targets = gbuffer_channel_targets();
    let vertex_buffers = vertex_layouts
        .iter()
        .map(|layout| Some(layout.clone()))
        .collect::<Vec<_>>();
    let build_channel_pipeline =
        |label: &str, depth_compare: wgpu::CompareFunction, depth_write: bool| {
            try_run_gpu_work_capturing_errors(device, || {
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(label),
                    layout: Some(&pipeline_layout),
                    vertex: wgpu::VertexState {
                        module: vertex_module,
                        entry_point: Some("vs_main"),
                        buffers: &vertex_buffers,
                        compilation_options: Default::default(),
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: &engine_fragment,
                        entry_point: Some("fs_main"),
                        targets: &channel_targets,
                        compilation_options: Default::default(),
                    }),
                    primitive: gbuffer_primitive_state(),
                    depth_stencil: Some(wgpu::DepthStencilState {
                        format: depth_format,
                        depth_write_enabled: Some(depth_write),
                        depth_compare: Some(depth_compare),
                        stencil: wgpu::StencilState::default(),
                        bias: wgpu::DepthBiasState::default(),
                    }),
                    multisample: wgpu::MultisampleState::default(),
                    multiview_mask: None,
                    cache: None,
                })
            })
            .map_err(|detail| RendererError::Other {
                detail: format!("{label}: {detail}"),
            })
        };
    match path {
        GBufferPrepassPath::Discard => {
            let discard_depth_pipeline = try_run_gpu_work_capturing_errors(device, || {
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("gbuffer discard depth pipeline"),
                    layout: Some(base_pipeline_layout),
                    vertex: wgpu::VertexState {
                        module: vertex_module,
                        entry_point: Some("vs_main"),
                        buffers: &vertex_buffers,
                        compilation_options: Default::default(),
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: fragment_module,
                        entry_point: Some("fs_main"),
                        targets: &[Some(wgpu::ColorTargetState {
                            format: GBUFFER_NORMALS_FORMAT,
                            blend: None,
                            write_mask: wgpu::ColorWrites::empty(),
                        })],
                        compilation_options: Default::default(),
                    }),
                    primitive: gbuffer_primitive_state(),
                    depth_stencil: Some(wgpu::DepthStencilState {
                        format: depth_format,
                        depth_write_enabled: Some(true),
                        depth_compare: Some(wgpu::CompareFunction::Less),
                        stencil: wgpu::StencilState::default(),
                        bias: wgpu::DepthBiasState::default(),
                    }),
                    multisample: wgpu::MultisampleState::default(),
                    multiview_mask: None,
                    cache: None,
                })
            })
            .map_err(|detail| RendererError::Other {
                detail: format!("gbuffer discard depth pipeline: {detail}"),
            })?;
            let discard_channel_pipeline = build_channel_pipeline(
                "gbuffer discard channel pipeline",
                wgpu::CompareFunction::Equal,
                false,
            )?;
            Ok(ShaderGBufferPrepass {
                path,
                custom_vertex_pipeline: None,
                discard_depth_pipeline: Some(discard_depth_pipeline),
                discard_channel_pipeline: Some(discard_channel_pipeline),
                draw_bind_group_layout: Some(draw_bind_group_layout),
            })
        }
        _ => {
            let custom_vertex_pipeline = build_channel_pipeline(
                "gbuffer custom vertex pipeline",
                wgpu::CompareFunction::Less,
                true,
            )?;
            Ok(ShaderGBufferPrepass {
                path,
                custom_vertex_pipeline: Some(custom_vertex_pipeline),
                discard_depth_pipeline: None,
                discard_channel_pipeline: None,
                draw_bind_group_layout: Some(draw_bind_group_layout),
            })
        }
    }
}

fn texture_only_bind_group_layout(
    device: &wgpu::Device,
    label: &str,
    sample_type: wgpu::TextureSampleType,
) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some(label),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type,
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        }],
    })
}

fn build_debug_storage_pipeline(
    device: &wgpu::Device,
    surface_format: wgpu::TextureFormat,
    storage_layout: &wgpu::BindGroupLayout,
) -> Result<wgpu::RenderPipeline> {
    use pill_rendering_shaders::FULLSCREEN_VERTEX;

    let vertex_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("gbuffer_debug_storage_vertex"),
        source: wgpu::ShaderSource::Wgsl(FULLSCREEN_VERTEX.source.into()),
    });
    let fragment_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("gbuffer_debug_storage_fragment"),
        source: wgpu::ShaderSource::Wgsl(DEBUG_STORAGE_FRAGMENT.into()),
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("gbuffer_debug_storage_pipeline_layout"),
        bind_group_layouts: &[Some(storage_layout)],
        immediate_size: 0,
    });
    try_run_gpu_work_capturing_errors(device, || {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("gbuffer_debug_storage"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &vertex_module,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &fragment_module,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: surface_format,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None,
                polygon_mode: wgpu::PolygonMode::Fill,
                conservative: false,
                unclipped_depth: false,
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        })
    })
    .map_err(|detail| RendererError::Other {
        detail: format!("G-buffer storage debug pipeline: {detail}"),
    })
}

fn build_debug_pipeline(
    device: &wgpu::Device,
    label: &str,
    surface_format: wgpu::TextureFormat,
    channel_layout: &wgpu::BindGroupLayout,
    fragment_source: &str,
) -> Result<wgpu::RenderPipeline> {
    use pill_rendering_shaders::FULLSCREEN_VERTEX;

    let vertex_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("gbuffer_debug_vertex"),
        source: wgpu::ShaderSource::Wgsl(FULLSCREEN_VERTEX.source.into()),
    });
    let fragment_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("gbuffer_debug_fragment"),
        source: wgpu::ShaderSource::Wgsl(fragment_source.into()),
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(&format!("{label}_pipeline_layout")),
        bind_group_layouts: &[Some(channel_layout)],
        immediate_size: 0,
    });
    try_run_gpu_work_capturing_errors(device, || {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &vertex_module,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &fragment_module,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: surface_format,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None,
                polygon_mode: wgpu::PolygonMode::Fill,
                conservative: false,
                unclipped_depth: false,
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        })
    })
    .map_err(|detail| RendererError::Other {
        detail: format!("G-buffer debug pipeline `{label}`: {detail}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_VERTEX_WGSL: &str = include_str!("../../res/shaders/tests/gbuffer_test_vertex.wgsl");

    const TEST_DISCARD_FRAGMENT_WGSL: &str =
        include_str!("../../res/shaders/tests/gbuffer_test_discard_fragment.wgsl");

    async fn windowless_device() -> Option<(wgpu::Device, wgpu::Queue)> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::PRIMARY,
            flags: wgpu::InstanceFlags::from_build_config(),
            backend_options: wgpu::BackendOptions::default(),
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::default(),
                compatible_surface: None,
                force_fallback_adapter: true,
                apply_limit_buckets: false,
            })
            .await
            .ok()?;
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("gbuffer prepass test device"),
                required_features: wgpu::Features::empty(),
                required_limits: wgpu::Limits::default(),
                memory_hints: wgpu::MemoryHints::default(),
                trace: wgpu::Trace::default(),
                experimental_features: wgpu::ExperimentalFeatures::disabled(),
                default_queue: wgpu::QueueDescriptor::default(),
            })
            .await
            .ok()?;
        Some((device, queue))
    }

    fn identity_matrix() -> [[f32; 4]; 4] {
        [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ]
    }

    fn gbuffer_test_attachments<'a>(
        normals_view: &'a wgpu::TextureView,
        motion_view: &'a wgpu::TextureView,
        instance_view: &'a wgpu::TextureView,
        load: wgpu::LoadOp<wgpu::Color>,
    ) -> [Option<wgpu::RenderPassColorAttachment<'a>>; 3] {
        [
            Some(wgpu::RenderPassColorAttachment {
                view: normals_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load,
                    store: wgpu::StoreOp::Store,
                },
            }),
            Some(wgpu::RenderPassColorAttachment {
                view: motion_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load,
                    store: wgpu::StoreOp::Store,
                },
            }),
            Some(wgpu::RenderPassColorAttachment {
                view: instance_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load,
                    store: wgpu::StoreOp::Store,
                },
            }),
        ]
    }

    fn draw_params(instance_id: u32, translation_x: f32) -> GBufferDrawParams {
        let mut previous_from_current = identity_matrix();
        previous_from_current[3][0] = translation_x;
        GBufferDrawParams {
            instance_id: [instance_id, 0, 0, 0],
            current_model: identity_matrix(),
            previous_model: identity_matrix(),
            previous_view_projection: identity_matrix(),
            previous_from_current,
            viewport_offset_and_size: [0.0, 0.0, 8.0, 8.0],
        }
    }

    async fn read_texture(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        texture: &wgpu::Texture,
        bytes_per_pixel: u32,
    ) -> Vec<u8> {
        let width_pixels = 8u32;
        let height_pixels = 8u32;
        let unpadded_row_bytes = width_pixels * bytes_per_pixel;
        let bytes_per_row = unpadded_row_bytes.div_ceil(256) * 256;
        let readback_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gbuffer test readback"),
            size: (bytes_per_row * height_pixels) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("gbuffer test readback encoder"),
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback_buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(bytes_per_row),
                    rows_per_image: Some(height_pixels),
                },
            },
            wgpu::Extent3d {
                width: width_pixels,
                height: height_pixels,
                depth_or_array_layers: 1,
            },
        );
        queue.submit(Some(encoder.finish()));
        let buffer_slice = readback_buffer.slice(..);
        let (sender, receiver) = std::sync::mpsc::channel();
        buffer_slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = sender.send(result);
        });
        let _ = device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: None,
        });
        receiver
            .recv()
            .expect("the readback callback runs")
            .expect("the readback buffer maps");
        let mapped_range = buffer_slice
            .get_mapped_range()
            .expect("the mapped range is valid");
        let mut bytes = Vec::with_capacity((unpadded_row_bytes * height_pixels) as usize);
        for row in 0..height_pixels {
            let row_start_offset = (row * bytes_per_row) as usize;
            bytes.extend_from_slice(
                &mapped_range[row_start_offset..row_start_offset + unpadded_row_bytes as usize],
            );
        }
        drop(mapped_range);
        readback_buffer.unmap();
        bytes
    }

    async fn windowless_device_pack_test() {
        let Some((device, _queue)) = windowless_device().await else {
            eprintln!("no GPU adapter available; skipped");
            return;
        };
        let engine_scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let engine_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("gbuffer_engine_fragment"),
            source: wgpu::ShaderSource::Wgsl(ENGINE_FRAGMENT.into()),
        });
        if let Some(error) = engine_scope.pop().await {
            let engine_compilation_info = engine_module.get_compilation_info().await;
            panic!(
                "engine fragment: {error}\n{:#?}",
                engine_compilation_info.messages
            );
        }
        let pack_scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let pack_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("gbuffer_pack_shader"),
            source: wgpu::ShaderSource::Wgsl(PACK_COMPUTE_SHADER.into()),
        });
        if let Some(error) = pack_scope.pop().await {
            let pack_compilation_info = pack_module.get_compilation_info().await;
            panic!(
                "pack shader: {error}\n{:#?}",
                pack_compilation_info.messages
            );
        }
        let pack_layout = pack_bind_group_layout(&device);
        build_pack_pipeline(&device, &pack_layout).expect("the pack shader compiles");
    }

    #[test]
    fn the_engine_and_pack_shaders_compile() {
        pill_core::platform::futures::block_on(windowless_device_pack_test());
    }

    #[test]
    fn custom_and_discard_prepass_paths_write_channels() {
        pill_core::platform::futures::block_on(async {
            let Some((device, queue)) = windowless_device().await else {
                eprintln!("no GPU adapter available; skipped");
                return;
            };
            let depth_format = wgpu::TextureFormat::Depth32Float;
            let empty_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("gbuffer test empty layout"),
                entries: &[],
            });
            let camera_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("gbuffer test camera layout"),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                }],
            });
            let base_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("gbuffer test base layout"),
                bind_group_layouts: &[
                    Some(&empty_layout),
                    Some(&camera_layout),
                    Some(&empty_layout),
                    Some(&empty_layout),
                ],
                immediate_size: 0,
            });
            let camera_parameters = pill_rendering_core::camera::CameraParameters::new();
            let camera_buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("gbuffer test camera"),
                size: std::mem::size_of::<pill_rendering_core::camera::CameraParameters>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            queue.write_buffer(&camera_buffer, 0, bytemuck::bytes_of(&camera_parameters));
            let camera_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("gbuffer test camera bind group"),
                layout: &camera_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: camera_buffer.as_entire_binding(),
                }],
            });
            let make_texture = |label: &str, format: wgpu::TextureFormat| {
                device.create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width: 8,
                        height: 8,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                })
            };
            let vertex_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("gbuffer test vertex"),
                source: wgpu::ShaderSource::Wgsl(TEST_VERTEX_WGSL.into()),
            });
            let discard_fragment = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("gbuffer test discard fragment"),
                source: wgpu::ShaderSource::Wgsl(TEST_DISCARD_FRAGMENT_WGSL.into()),
            });
            // Custom vertex path: one pass, one instance, rigid motion and
            // flat derivative normals.
            let custom_vertex_prepass = build_shader_gbuffer_prepass(
                &device,
                GBufferPrepassPath::CustomVertex,
                &vertex_module,
                &vertex_module,
                &empty_layout,
                &camera_layout,
                None,
                &base_layout,
                depth_format,
                &[],
            )
            .expect("the custom-vertex prepass pipelines build");
            let custom_normals_texture = make_texture("custom normals", GBUFFER_NORMALS_FORMAT);
            let custom_motion_texture = make_texture("custom motion", GBUFFER_MOTION_FORMAT);
            let custom_instance_texture = make_texture("custom instance", GBUFFER_INSTANCE_FORMAT);
            let custom_depth_texture = make_texture("custom depth", depth_format);
            let custom_normals_view = custom_normals_texture.create_view(&Default::default());
            let custom_motion_view = custom_motion_texture.create_view(&Default::default());
            let custom_instance_view = custom_instance_texture.create_view(&Default::default());
            let custom_depth_view = custom_depth_texture.create_view(&Default::default());
            let custom_params_buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("custom draw params"),
                size: std::mem::size_of::<GBufferDrawParams>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            queue.write_buffer(
                &custom_params_buffer,
                0,
                bytemuck::bytes_of(&draw_params(7, 0.25)),
            );
            let custom_draw_bind_group_layout = custom_vertex_prepass
                .draw_bind_group_layout
                .as_ref()
                .expect("the custom path has a draw layout");
            let custom_draw_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("custom draw bind group"),
                layout: custom_draw_bind_group_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &custom_params_buffer,
                        offset: 0,
                        size: std::num::NonZeroU64::new(
                            std::mem::size_of::<GBufferDrawParams>() as u64
                        ),
                    }),
                }],
            });
            let custom_attachments = gbuffer_test_attachments(
                &custom_normals_view,
                &custom_motion_view,
                &custom_instance_view,
                wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
            );
            let mut custom_encoder = device.create_command_encoder(&Default::default());
            {
                let mut custom_pass =
                    custom_encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("custom prepass test"),
                        color_attachments: &custom_attachments,
                        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                            view: &custom_depth_view,
                            depth_ops: Some(wgpu::Operations {
                                load: wgpu::LoadOp::Clear(1.0),
                                store: wgpu::StoreOp::Store,
                            }),
                            stencil_ops: None,
                        }),
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                custom_pass.set_pipeline(
                    custom_vertex_prepass
                        .custom_vertex_pipeline
                        .as_ref()
                        .expect("pipeline"),
                );
                custom_pass.set_bind_group(1, &camera_bind_group, &[]);
                custom_pass.set_bind_group(2, &custom_draw_bind_group, &[0]);
                custom_pass.draw(0..3, 0..1);
            }
            queue.submit(Some(custom_encoder.finish()));

            let custom_instance_bytes =
                read_texture(&device, &queue, &custom_instance_texture, 4).await;
            let pixel_index = (4 * 8 + 4) as usize;
            let custom_instance_id = u32::from_ne_bytes(
                custom_instance_bytes[pixel_index * 4..pixel_index * 4 + 4]
                    .try_into()
                    .expect("four bytes"),
            );
            assert_eq!(
                custom_instance_id, 7,
                "the custom path writes its instance id"
            );
            let custom_normals_bytes =
                read_texture(&device, &queue, &custom_normals_texture, 8).await;
            let normal_pixel_bytes = &custom_normals_bytes[pixel_index * 8..pixel_index * 8 + 8];
            assert_eq!(
                &normal_pixel_bytes[0..4],
                &normal_pixel_bytes[4..8],
                "shading and geometric normals are the same flat derivative normal"
            );
            assert_ne!(&normal_pixel_bytes[0..2], &[0, 0]);
            let custom_motion_bytes =
                read_texture(&device, &queue, &custom_motion_texture, 4).await;
            let motion_x_bits = u16::from_ne_bytes(
                custom_motion_bytes[pixel_index * 4..pixel_index * 4 + 2]
                    .try_into()
                    .expect("two bytes"),
            );
            let motion_x = crate::renderer::f16_bits_to_f32(motion_x_bits);
            assert!(
                (motion_x - 1.0).abs() < 0.05,
                "the custom path writes rigid motion; got {motion_x}"
            );

            // Discard path: depth through the shader's own fragment, then
            // channels at equal depth.
            let discard_prepass = build_shader_gbuffer_prepass(
                &device,
                GBufferPrepassPath::Discard,
                &vertex_module,
                &discard_fragment,
                &empty_layout,
                &camera_layout,
                None,
                &base_layout,
                depth_format,
                &[],
            )
            .expect("the discard prepass pipelines build");
            let discard_normals_texture = make_texture("discard normals", GBUFFER_NORMALS_FORMAT);
            let discard_motion_texture = make_texture("discard motion", GBUFFER_MOTION_FORMAT);
            let discard_instance_texture =
                make_texture("discard instance", GBUFFER_INSTANCE_FORMAT);
            let discard_depth_texture = make_texture("discard depth", depth_format);
            let discard_normals_view = discard_normals_texture.create_view(&Default::default());
            let discard_motion_view = discard_motion_texture.create_view(&Default::default());
            let discard_instance_view = discard_instance_texture.create_view(&Default::default());
            let discard_depth_view = discard_depth_texture.create_view(&Default::default());
            let discard_params_buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("discard draw params"),
                size: std::mem::size_of::<GBufferDrawParams>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            queue.write_buffer(
                &discard_params_buffer,
                0,
                bytemuck::bytes_of(&draw_params(9, 0.0)),
            );
            let discard_draw_bind_group_layout = discard_prepass
                .draw_bind_group_layout
                .as_ref()
                .expect("the discard path has a draw layout");
            let discard_draw_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("discard draw bind group"),
                layout: discard_draw_bind_group_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &discard_params_buffer,
                        offset: 0,
                        size: std::num::NonZeroU64::new(
                            std::mem::size_of::<GBufferDrawParams>() as u64
                        ),
                    }),
                }],
            });
            let mut discard_encoder = device.create_command_encoder(&Default::default());
            {
                let discard_clear_attachments = gbuffer_test_attachments(
                    &discard_normals_view,
                    &discard_motion_view,
                    &discard_instance_view,
                    wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                );
                let _clear_pass = discard_encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("discard prepass clear"),
                    color_attachments: &discard_clear_attachments,
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &discard_depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
            }
            {
                let discard_depth_attachments = [Some(wgpu::RenderPassColorAttachment {
                    view: &discard_normals_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })];
                let mut discard_depth_pass =
                    discard_encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("discard prepass depth"),
                        color_attachments: &discard_depth_attachments,
                        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                            view: &discard_depth_view,
                            depth_ops: Some(wgpu::Operations {
                                load: wgpu::LoadOp::Load,
                                store: wgpu::StoreOp::Store,
                            }),
                            stencil_ops: None,
                        }),
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                discard_depth_pass.set_pipeline(
                    discard_prepass
                        .discard_depth_pipeline
                        .as_ref()
                        .expect("discard depth pipeline"),
                );
                discard_depth_pass.set_bind_group(1, &camera_bind_group, &[]);
                discard_depth_pass.draw(0..3, 0..1);
            }
            {
                let discard_channel_attachments = gbuffer_test_attachments(
                    &discard_normals_view,
                    &discard_motion_view,
                    &discard_instance_view,
                    wgpu::LoadOp::Load,
                );
                let mut discard_channel_pass =
                    discard_encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("discard prepass channels"),
                        color_attachments: &discard_channel_attachments,
                        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                            view: &discard_depth_view,
                            depth_ops: Some(wgpu::Operations {
                                load: wgpu::LoadOp::Load,
                                store: wgpu::StoreOp::Store,
                            }),
                            stencil_ops: None,
                        }),
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                discard_channel_pass.set_pipeline(
                    discard_prepass
                        .discard_channel_pipeline
                        .as_ref()
                        .expect("discard channel pipeline"),
                );
                discard_channel_pass.set_bind_group(1, &camera_bind_group, &[]);
                discard_channel_pass.set_bind_group(2, &discard_draw_bind_group, &[0]);
                discard_channel_pass.draw(0..3, 0..1);
            }
            queue.submit(Some(discard_encoder.finish()));

            let discard_instance_bytes =
                read_texture(&device, &queue, &discard_instance_texture, 4).await;
            let discarded_pixel_index = (4 * 8 + 2) as usize;
            let kept_pixel_index = (4 * 8 + 6) as usize;
            let discarded_pixel_instance_id = u32::from_ne_bytes(
                discard_instance_bytes[discarded_pixel_index * 4..discarded_pixel_index * 4 + 4]
                    .try_into()
                    .expect("four bytes"),
            );
            let kept_pixel_instance_id = u32::from_ne_bytes(
                discard_instance_bytes[kept_pixel_index * 4..kept_pixel_index * 4 + 4]
                    .try_into()
                    .expect("four bytes"),
            );
            assert_eq!(
                discarded_pixel_instance_id, 0,
                "a discarded pixel keeps no channels"
            );
            assert_eq!(
                kept_pixel_instance_id, 9,
                "a kept pixel writes its channels"
            );
            let discard_normals_bytes =
                read_texture(&device, &queue, &discard_normals_texture, 8).await;
            assert_eq!(
                &discard_normals_bytes[discarded_pixel_index * 8..discarded_pixel_index * 8 + 8],
                &[0u8; 8],
                "a discarded pixel leaves its normal channel clear"
            );
            assert_ne!(
                &discard_normals_bytes[kept_pixel_index * 8..kept_pixel_index * 8 + 2],
                &[0u8; 2]
            );
        });
    }
}
