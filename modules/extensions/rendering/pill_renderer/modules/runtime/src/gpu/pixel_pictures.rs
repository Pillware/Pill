//! # Responsibilities
//! - Draws a picture made on the CPU over a whole target, whatever its size and format.

// External crates
use pill_renderer_api::gpu::{Blend, DepthBias, DepthUse, VertexInput, FRAGMENT_ENTRY};
use pill_renderer_api::CullMode;
use pill_rendering_shaders::FULLSCREEN_VERTEX;

// Current crate
use crate::error::Result;
use crate::gpu::pass_pipelines::{bind_group_layout, RenderPipelineSource};
use crate::gpu::texture::upload_rgba8_texture;

/// Reads the picture texel by texel.
const PICTURE_FRAGMENT: &str = "
@group(0) @binding(0) var picture: texture_2d<f32>;

@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    let size = vec2<f32>(textureDimensions(picture));
    return textureLoad(picture, vec2<u32>(uv * size), 0);
}
";

/// The pipelines that draw a picture, one per target format.
#[derive(Default)]
pub(crate) struct PixelPictures {
    pipelines: Vec<(wgpu::TextureFormat, wgpu::RenderPipeline)>,
}

impl PixelPictures {
    /// Uploads sRGB RGBA8 rows and records the draw that stretches them over `target`.
    pub(crate) fn record(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        (target, format): (&wgpu::TextureView, wgpu::TextureFormat),
        size: (u32, u32),
        pixels: &[u8],
    ) -> Result<()> {
        let pipeline = self.pipeline(device, format)?;
        let (_, picture) = upload_rgba8_texture(device, queue, "cpu picture", size, pixels);
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("cpu picture"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&picture),
            }],
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("cpu picture"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.draw(0..3, 0..1);
        Ok(())
    }

    fn pipeline(
        &mut self,
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
    ) -> Result<&wgpu::RenderPipeline> {
        let index = match self
            .pipelines
            .iter()
            .position(|(built, _)| *built == format)
        {
            Some(index) => index,
            None => {
                self.pipelines
                    .push((format, picture_pipeline(device, format)?));
                self.pipelines.len() - 1
            }
        };
        Ok(&self.pipelines[index].1)
    }
}

fn picture_pipeline(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
) -> Result<wgpu::RenderPipeline> {
    let stages = wgpu::ShaderStages::FRAGMENT;
    let source = RenderPipelineSource {
        name: "cpu picture".to_owned(),
        vertex_wgsl: FULLSCREEN_VERTEX.source.to_owned(),
        fragment_wgsl: PICTURE_FRAGMENT.to_owned(),
        fragment_entry: FRAGMENT_ENTRY,
        layouts: [
            bind_group_layout(device, &[PICTURE_FRAGMENT], 0, stages, &[]),
            None,
            None,
            None,
        ],
        vertex_input: VertexInput::Fullscreen,
        cull: CullMode::None,
        depth: DepthUse::Ignore,
        blend: Blend::Off,
        target_formats: vec![format],
        depth_format: wgpu::TextureFormat::Depth32Float,
        depth_bias: DepthBias::default(),
        clamp_depth: false,
    };
    source.compile(device)
}
