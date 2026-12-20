//! Records texel copies through a staging buffer per texture, and draws the mip levels from them.
//! # Responsibilities: staged texel copies into a caller's encoder, linear-light mip chains

// External crates
use wgpu::ShaderStages;

// Current crate
use crate::gpu::layout_entries::{float_texture_entry, sampler_entry};
use crate::gpu::sampler::clamp_sampler;

const MIP_SHADER_SOURCE: &str = r#"
@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var source_sampler: sampler;

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VertexOutput {
    let uv = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    var output: VertexOutput;
    output.position = vec4<f32>(uv * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
    output.uv = uv;
    return output;
}

@fragment
fn fs_main(input: VertexOutput) -> @location(0) vec4<f32> {
    return textureSampleLevel(source, source_sampler, input.uv, 0.0);
}
"#;

/// The mip pipelines every texture upload shares; jobs on any thread record through one copy.
pub(crate) struct TextureUploader {
    bind_group_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    srgb_pipeline: wgpu::RenderPipeline,
    linear_pipeline: wgpu::RenderPipeline,
}

impl TextureUploader {
    /// Builds the mip pipelines for the sRGB and linear RGBA8 formats.
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mip_blitter bind group layout"),
            entries: &[
                float_texture_entry(0, ShaderStages::FRAGMENT, true),
                sampler_entry(1, ShaderStages::FRAGMENT, true),
            ],
        });
        let shader_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("mip_blitter shader"),
            source: wgpu::ShaderSource::Wgsl(MIP_SHADER_SOURCE.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("mip_blitter pipeline layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        let pipeline = |format: wgpu::TextureFormat| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("mip_blitter pipeline"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader_module,
                    entry_point: Some("vs_main"),
                    buffers: &[],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader_module,
                    entry_point: Some("fs_main"),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        Self {
            sampler: clamp_sampler(device, "mip_blitter sampler", wgpu::FilterMode::Linear),
            srgb_pipeline: pipeline(wgpu::TextureFormat::Rgba8UnormSrgb),
            linear_pipeline: pipeline(wgpu::TextureFormat::Rgba8Unorm),
            bind_group_layout,
        }
    }

    /// The staging bytes [`Self::upload`] writes for a texture of this size: its rows padded.
    pub(crate) fn staging_bytes(
        (width, height): (u32, u32),
        layer_count: u32,
        bytes_per_texel: u32,
    ) -> u64 {
        u64::from(padded_row_bytes(width, bytes_per_texel)) * u64::from(height * layer_count)
    }

    /// Records into `encoder` the level-0 copy of `texels` through `staging` (or a new mapped
    /// buffer), then the draws of the other levels: RGBA8 2D with `RENDER_ATTACHMENT` only.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn upload(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        texture: &wgpu::Texture,
        texels: &[u8],
        staging: Option<&wgpu::Buffer>,
    ) {
        record_level_copy(device, encoder, texture, 0, texels, staging);

        // Each other level is drawn from the one above it.
        let pipeline = match texture.format() {
            wgpu::TextureFormat::Rgba8UnormSrgb => &self.srgb_pipeline,
            _ => &self.linear_pipeline,
        };
        let level_view = |level: u32| {
            texture.create_view(&wgpu::TextureViewDescriptor {
                label: Some("mip_blitter level"),
                base_mip_level: level,
                mip_level_count: Some(1),
                ..Default::default()
            })
        };
        for level in 1..texture.mip_level_count() {
            let source_view = level_view(level - 1);
            let target_view = level_view(level);
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("mip_blitter bind group"),
                layout: &self.bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&source_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                ],
            });
            let mut render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("mip_blitter"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            render_pass.set_pipeline(pipeline);
            render_pass.set_bind_group(0, &bind_group, &[]);
            render_pass.draw(0..3, 0..1);
        }
    }
}

/// Records into `encoder` the copy of `texels` into one level of `texture` through `staging`,
/// or through a new mapped buffer. Rows are padded to the alignment such a copy requires.
pub(crate) fn record_level_copy(
    device: &wgpu::Device,
    encoder: &mut wgpu::CommandEncoder,
    texture: &wgpu::Texture,
    level: u32,
    texels: &[u8],
    staging: Option<&wgpu::Buffer>,
) {
    let size = texture
        .size()
        .mip_level_size(level, wgpu::TextureDimension::D2);
    let bytes_per_texel = texture
        .format()
        .block_copy_size(None)
        .expect("an uploaded texture has a colour format");
    let row_bytes = (size.width * bytes_per_texel) as usize;
    let padded_row_bytes = padded_row_bytes(size.width, bytes_per_texel) as usize;
    let staging_bytes = TextureUploader::staging_bytes(
        (size.width, size.height),
        size.depth_or_array_layers,
        bytes_per_texel,
    );
    let Some(staging_size) = wgpu::BufferSize::new(staging_bytes) else {
        return;
    };
    let copy_rows = |mapped: &mut wgpu::BufferViewMut| {
        if padded_row_bytes == row_bytes {
            mapped.copy_from_slice(texels);
        } else {
            for (row_index, source_row) in texels.chunks_exact(row_bytes).enumerate() {
                let row_start = row_index * padded_row_bytes;
                mapped
                    .slice(row_start..row_start + row_bytes)
                    .copy_from_slice(source_row);
            }
        }
    };
    // A buffer of its own is freed once the copy that reads it has run on the GPU.
    let own_buffer;
    let staging_buffer = match staging {
        Some(staging) => staging,
        None => {
            own_buffer = crate::gpu::staging_pool::mapped_staging_buffer(
                device,
                staging_size.get(),
                "texture upload staging",
            );
            &own_buffer
        }
    };
    copy_rows(
        &mut staging_buffer
            .slice(..staging_size.get())
            .get_mapped_range_mut()
            .expect("a staging buffer is mapped until the upload unmaps it"),
    );
    staging_buffer.unmap();
    encoder.copy_buffer_to_texture(
        wgpu::TexelCopyBufferInfo {
            buffer: staging_buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_row_bytes as u32),
                rows_per_image: Some(size.height),
            },
        },
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: level,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        size,
    );
}

/// A row of `width` texels padded to the alignment a buffer-to-texture copy requires.
pub(crate) fn padded_row_bytes(width: u32, bytes_per_texel: u32) -> u32 {
    wgpu::util::align_to(width * bytes_per_texel, wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
}
