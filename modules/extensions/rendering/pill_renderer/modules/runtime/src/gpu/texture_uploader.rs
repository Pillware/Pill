//! Records texel copies through a staging buffer per texture, and draws the mip levels from them.
//! # Responsibilities: staged texel copies into a caller's encoder, linear-light mip chains

// Standard library
use std::ops::Range;

// External crates
use wgpu::ShaderStages;

// Current crate
use crate::gpu::layout_entries::{float_texture_entry, sampler_entry};
use crate::gpu::sampler::clamp_sampler;
use crate::gpu::texture::level_view;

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
    queue: wgpu::Queue,
    bind_group_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    srgb_pipeline: wgpu::RenderPipeline,
    linear_pipeline: wgpu::RenderPipeline,
}

impl TextureUploader {
    /// Builds the mip pipelines for the sRGB and linear RGBA8 formats.
    pub(crate) fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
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
            queue: queue.clone(),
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

    /// Copies `texels` into level 0 through `staging`, or through the queue without one, then
    /// records into `encoder` the draws of the other levels: RGBA8 2D with `RENDER_ATTACHMENT` only.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn upload(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        texture: &wgpu::Texture,
        texels: &[u8],
        staging: Option<&wgpu::Buffer>,
    ) {
        match staging {
            Some(staging) => record_copy(encoder, texture, texels, staging),
            None => self.write_rows(texture, texels, 0..row_count(texture)),
        }
        self.draw_mips(device, encoder, texture);
    }

    /// Writes `texels`, the `rows` of level 0 counted through the layers, through the queue. It
    /// copies them once; on the web a mapped buffer does three times (to the wasm heap, in, back).
    pub(crate) fn write_rows(&self, texture: &wgpu::Texture, texels: &[u8], rows: Range<u32>) {
        let (width, height) = (texture.width(), texture.height());
        let row_bytes = width * texel_bytes(texture);
        let mut row = rows.start;
        while row < rows.end {
            let (layer, y) = (row / height, row % height);
            let count = (height - y).min(rows.end - row);
            let start = (row - rows.start) as usize * row_bytes as usize;
            let end = start + count as usize * row_bytes as usize;
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    origin: wgpu::Origin3d { x: 0, y, z: layer },
                    ..texture.as_image_copy()
                },
                &texels[start..end],
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row_bytes),
                    rows_per_image: Some(count),
                },
                wgpu::Extent3d {
                    width,
                    height: count,
                    depth_or_array_layers: 1,
                },
            );
            row += count;
        }
    }

    /// Writes `bytes` into `buffer` at `offset` through the queue, which copies them once.
    pub(crate) fn write_buffer(&self, buffer: &wgpu::Buffer, offset: u64, bytes: &[u8]) {
        self.queue.write_buffer(buffer, offset, bytes);
    }

    /// Records into `encoder` the draws of every level after level 0, which holds its texels.
    pub(crate) fn draw_mips(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        texture: &wgpu::Texture,
    ) {
        // Each other level is drawn from the one above it.
        let pipeline = match texture.format() {
            wgpu::TextureFormat::Rgba8UnormSrgb => &self.srgb_pipeline,
            _ => &self.linear_pipeline,
        };
        for level in 1..texture.mip_level_count() {
            let source_view = level_view(texture, level - 1);
            let target_view = level_view(texture, level);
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

/// Records into `encoder` the copy of `texels` into level 0 of `texture` through `staging`, a
/// mapped buffer. Rows are padded to the alignment such a copy requires.
fn record_copy(
    encoder: &mut wgpu::CommandEncoder,
    texture: &wgpu::Texture,
    texels: &[u8],
    staging: &wgpu::Buffer,
) {
    let size = texture.size();
    let bytes_per_texel = texel_bytes(texture);
    let row_bytes = (size.width * bytes_per_texel) as usize;
    let padded_row_bytes = padded_row_bytes(size.width, bytes_per_texel) as usize;
    let staging_bytes = TextureUploader::staging_bytes(
        (size.width, size.height),
        size.depth_or_array_layers,
        bytes_per_texel,
    );
    if staging_bytes == 0 {
        return;
    }
    {
        let mut mapped = staging
            .slice(..staging_bytes)
            .get_mapped_range_mut()
            .expect("a staging buffer is mapped until the upload unmaps it");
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
    }
    staging.unmap();
    encoder.copy_buffer_to_texture(
        wgpu::TexelCopyBufferInfo {
            buffer: staging,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_row_bytes as u32),
                rows_per_image: Some(size.height),
            },
        },
        texture.as_image_copy(),
        size,
    );
}

/// The rows of level 0, counted through the layers.
pub(crate) fn row_count(texture: &wgpu::Texture) -> u32 {
    texture.height() * texture.depth_or_array_layers()
}

fn texel_bytes(texture: &wgpu::Texture) -> u32 {
    texture
        .format()
        .block_copy_size(None)
        .expect("an uploaded texture has a colour format")
}

/// A row of `width` texels padded to the alignment a buffer-to-texture copy requires.
pub(crate) fn padded_row_bytes(width: u32, bytes_per_texel: u32) -> u32 {
    wgpu::util::align_to(width * bytes_per_texel, wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::{readback::read_texture_level, windowless_device};

    #[test]
    fn write_rows_slices_across_layers_same_texels_as_sent() {
        let Some((device, queue)) = windowless_device() else {
            return;
        };
        let size = wgpu::Extent3d {
            width: 64,
            height: 10,
            depth_or_array_layers: 6,
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("sliced"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let texels: Vec<u8> = (0..64 * 10 * 6 * 4)
            .map(|byte| (byte % 251) as u8)
            .collect();
        let uploader = TextureUploader::new(&device, &queue);
        for rows in [0..7, 7..35, 35..60] {
            let row_bytes = texels.len() / row_count(&texture) as usize;
            let sent = &texels[rows.start as usize * row_bytes..rows.end as usize * row_bytes];
            uploader.write_rows(&texture, sent, rows);
        }

        assert!(read_texture_level(&device, &queue, &texture, 0) == texels);
    }
}
