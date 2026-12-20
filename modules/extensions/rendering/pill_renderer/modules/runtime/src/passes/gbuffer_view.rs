//! # Responsibilities
//! - Shows one G-buffer channel or traced buffer in place of an editor view's picture.

// External crates
use pill_renderer_api::editor::GBufferDebugView;
use pill_renderer_api::gpu::{Blend, DepthBias, DepthUse, VertexInput, FRAGMENT_ENTRY};
use pill_renderer_api::pass::{FrameContext, InitContext, Pass, PassIo, PixelBuffer, Target};
use pill_renderer_api::CullMode;
use pill_rendering_shaders::FULLSCREEN_VERTEX;

// Current crate
use super::renderer;
use crate::error::{ErrorContext, Result};
use crate::gpu::pass_pipelines::{bind_group_layout, RenderPipelineSource};
use crate::gpu::uniform_buffer::create_uniform_buffer_with_contents;
use crate::renderer::not_drawing;
use crate::Renderer;

const FLOAT_FRAGMENT: &str = include_str!("../../res/shaders/gbuffer/debug_float_fragment.wgsl");
const UINT_FRAGMENT: &str = include_str!("../../res/shaders/gbuffer/debug_uint_fragment.wgsl");
const DEPTH_FRAGMENT: &str = include_str!("../../res/shaders/gbuffer/debug_depth_fragment.wgsl");
const VALUES_FRAGMENT: &str = include_str!("../../res/shaders/gbuffer/debug_storage_fragment.wgsl");

/// What the view shows.
#[derive(Clone, Copy)]
pub(crate) enum Shown {
    Channel(Target),
    /// `None` while nothing writes the buffer, which shows as zeros.
    Values(Option<PixelBuffer>),
}

pub(crate) struct GBufferViewPass {
    pub(crate) view: GBufferDebugView,
    pub(crate) shown: Shown,
    pub(crate) surface: Target,
}

pub(crate) struct GBufferViewGpu {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    zeros: wgpu::Buffer,
}

/// The uniform `debug_storage_fragment.wgsl` reads.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct ValuesParams {
    surface_size: [u32; 4],
    viewport_offset: [u32; 4],
    words_per_pixel: u32,
    mode: u32,
    pad: [u32; 2],
}

impl GBufferViewPass {
    fn fragment(&self) -> &'static str {
        match (self.shown, self.view) {
            (Shown::Values(_), _) => VALUES_FRAGMENT,
            (_, GBufferDebugView::Depth) => DEPTH_FRAGMENT,
            (_, GBufferDebugView::Instance) => UINT_FRAGMENT,
            _ => FLOAT_FRAGMENT,
        }
    }

    /// The words one pixel takes in the buffer, and which of them the shader shows.
    fn words_and_mode(&self) -> (u32, u32) {
        match self.view {
            GBufferDebugView::Reflection => (2, 1),
            GBufferDebugView::Indirect => (2, 2),
            GBufferDebugView::Occlusion => (2, 3),
            GBufferDebugView::History => (1, 4),
            _ => (2, 0),
        }
    }
}

impl Pass for GBufferViewPass {
    type Gpu = GBufferViewGpu;

    fn name(&self) -> &str {
        "gbuffer.debug_view"
    }

    fn io(&self, io: &mut PassIo) {
        match self.shown {
            Shown::Channel(channel) => io.read(channel),
            Shown::Values(Some(values)) => io.read(values),
            Shown::Values(None) => {}
        }
        io.write(self.surface);
    }

    fn init(&self, ctx: &mut InitContext<'_>) -> Result<GBufferViewGpu> {
        let renderer = renderer(ctx.gpu)?;
        let device = &renderer.state.device;
        let recording = renderer.recording.as_ref().ok_or_else(not_drawing)?;
        let fragment = self.fragment();
        let stages = wgpu::ShaderStages::FRAGMENT;
        let layout = bind_group_layout(device, &[fragment], 0, stages, &[])
            .context("the view's shader declares its bindings")?;
        let source = RenderPipelineSource {
            name: self.name().to_owned(),
            vertex_wgsl: FULLSCREEN_VERTEX.source.to_owned(),
            fragment_wgsl: fragment.to_owned(),
            fragment_entry: FRAGMENT_ENTRY,
            layouts: [Some(layout.clone()), None, None, None],
            vertex_input: VertexInput::Fullscreen,
            cull: CullMode::None,
            depth: DepthUse::Ignore,
            blend: Blend::Off,
            target_formats: vec![recording.color_format],
            depth_format: renderer.state.depth_format,
            depth_bias: DepthBias::default(),
            clamp_depth: false,
        };
        Ok(GBufferViewGpu {
            layout,
            pipeline: source.compile(device)?,
            zeros: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("gbuffer_debug_zero_storage"),
                size: 4,
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            }),
        })
    }

    fn draw(&mut self, gpu: &mut GBufferViewGpu, frame: &mut FrameContext<'_>) -> Result<()> {
        let view = frame.view();
        if frame.data.gbuffer_view_on(view.surface) != Some(self.view) {
            frame.gpu.pass_skipped("this surface shows no view");
            return Ok(());
        }
        frame.clear_if_unwritten(self.surface)?;
        let channel = match self.shown {
            Shown::Channel(channel) => Some(frame.texture(channel)?),
            Shown::Values(_) => None,
        };
        let values = match self.shown {
            Shown::Values(Some(values)) => Some(frame.buffer(values)?),
            _ => None,
        };
        let renderer = renderer(frame.gpu)?;
        let device = &renderer.state.device;
        let viewport = view.viewport;
        let (words_per_pixel, mode) = self.words_and_mode();
        let params = ValuesParams {
            surface_size: [view.size.0, view.size.1, 0, 0],
            viewport_offset: [viewport.x, viewport.y, 0, 0],
            words_per_pixel,
            mode,
            pad: [0; 2],
        };
        let params = bytemuck::bytes_of(&params);
        let params = create_uniform_buffer_with_contents(device, "gbuffer_debug_params", params);
        let entry = |binding, resource| wgpu::BindGroupEntry { binding, resource };
        let entries = match channel {
            Some(channel) => {
                let view = wgpu::BindingResource::TextureView(renderer.view(channel)?);
                vec![entry(0, view)]
            }
            None => {
                let storage = &renderer.state.renderer_resource_storage;
                let values = match values {
                    Some(values) => renderer.objects.buffer(storage, values)?,
                    None => &gpu.zeros,
                };
                vec![
                    entry(0, params.as_entire_binding()),
                    entry(1, values.as_entire_binding()),
                ]
            }
        };
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("gbuffer_debug_bind_group"),
            layout: &gpu.layout,
            entries: &entries,
        });
        let Renderer { recording, .. } = renderer;
        let recording = recording.as_mut().ok_or_else(not_drawing)?;
        let mut pass = recording
            .encoder
            .begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(self.name()),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &recording.color_view,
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
        pass.set_scissor_rect(viewport.x, viewport.y, viewport.width, viewport.height);
        pass.set_pipeline(&gpu.pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..3, 0..1);
        Ok(())
    }
}
