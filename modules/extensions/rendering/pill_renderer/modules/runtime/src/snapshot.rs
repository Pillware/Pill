//! Snapshots: one generic off-screen render a renderer answers for the editor.
//!
//! # Responsibilities
//!
//! - Own the targets and the readback slots one snapshot at a time needs: a
//!   colour target, an instance-id target, and each one's depth buffer
//!   ([`SnapshotRenderer`]).
//! - Draw a snapshot's texture file as a fitted quad
//!   ([`SnapshotRenderer::record_texture`]).
//! - Copy whichever target the request asked about into a readback buffer and
//!   decode it once the GPU has finished ([`SnapshotRenderer::begin_readback`],
//!   [`SnapshotRenderer::collect`]).
//! - Answer a request this renderer will not draw, so its caller stops waiting
//!   ([`SnapshotRenderer::refuse`]).
//!
//! # Design
//!
//! The editor decides what a snapshot shows; this module only draws it. A scene
//! snapshot is drawn by the renderer's own chain, so the asset is shaded the way
//! the game shades it - that half lives in `renderer.rs`, where the chain and
//! the instance buffer are reachable. The instance-id output draws the same
//! instances through `overlay/world.wgsl`'s `mesh_pick_vertex`, writing one
//! more than the instance's position so zero stays "nothing".
//!
//! Every request is answered exactly once: a refusal goes straight onto the
//! finished list, and a readback the GPU could not deliver is answered when the
//! failure is found.

// External crates
use pill_core::telemetry::telemetry_target;
use pill_renderer_api::editor::{PreviewImage, SnapshotOutput, SnapshotRequest, SnapshotResult};

// Current crate
use crate::budgeted_cache::BudgetedCache;
use crate::readback::{MappedReadback, Readback};
use crate::resources::Vertex;

// =============================================================================
// Constants
// =============================================================================

/// How many GPU bytes the decoded texture files may hold.
///
/// The cache is there so that scrolling back to a tile costs no decode. It is
/// not a residency list, so it has a fixed limit instead of growing for the
/// whole session. A 4K texture is 64 MB, so this limit holds one of those or a
/// few dozen smaller ones.
const TEXTURE_BUDGET_BYTES: u64 = 64 * 1024 * 1024;

/// Format of the instance-id target: one id per pixel.
const ID_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R32Uint;

// =============================================================================
// Target
// =============================================================================

/// One render target and its depth buffer, sized to the requests drawn into
/// it.
struct Target {
    /// The square's edge length, in texels.
    size: u32,
    /// The texture the colour or the id is drawn into.
    texture: wgpu::Texture,
    /// The view the pass draws into.
    view: wgpu::TextureView,
    /// The depth buffer the pass tests against.
    depth_view: wgpu::TextureView,
}

impl Target {
    /// Builds a target of `size` texels in `format`, with a depth buffer.
    fn new(device: &wgpu::Device, size: u32, format: wgpu::TextureFormat, label: &str) -> Self {
        let extent = wgpu::Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 1,
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let depth_view = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("snapshot_depth"),
                size: extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: crate::resources::RendererTexture::DEPTH_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
            .create_view(&wgpu::TextureViewDescriptor::default());
        Self {
            size,
            texture,
            view,
            depth_view,
        }
    }
}

// =============================================================================
// Pending Readback
// =============================================================================

/// The copies one snapshot recorded, kept until their bytes can be read.
struct PendingReadback {
    readback: MappedReadback,
    /// The request this answers.
    id: u64,
    /// Which value the copied texels hold.
    output: SnapshotOutput,
    /// The target's edge length, so a colour image can be unpacked.
    size: u32,
}

// =============================================================================
// Snapshot Renderer
// =============================================================================

/// The GPU state one snapshot at a time needs: a colour target, an
/// instance-id target, the texture pipeline that draws a file into the colour
/// one, and one readback slot per recorded snapshot.
pub(super) struct SnapshotRenderer {
    /// The texture snapshot's bind group layout and pipeline: a texture, its
    /// sampler and the request's background.
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    /// The sampler a texture snapshot reads through.
    sampler: wgpu::Sampler,
    /// The background of the request being drawn, rewritten before each
    /// texture pass.
    background_buffer: wgpu::Buffer,
    /// The target the colours are drawn into, rebuilt when a request asks for
    /// another size.
    colour: Option<Target>,
    /// The target the instance ids are drawn into.
    ids: Option<Target>,
    /// The pipeline that draws instance ids, built from the overlay's pick
    /// shader.
    id_pipeline: wgpu::RenderPipeline,
    /// The format of the colour target, which is the surface's own.
    colour_format: wgpu::TextureFormat,
    /// Texture views by path, with the modified time each was decoded from.
    texture_sources: BudgetedCache<wgpu::TextureView>,
    /// Readbacks recorded, not answered yet.
    pending: Vec<PendingReadback>,
    /// Answers ready to hand out.
    finished: Vec<SnapshotResult>,
}

impl SnapshotRenderer {
    /// Builds the texture pipeline, the id pipeline and the two targets.
    pub(super) fn new(
        device: &wgpu::Device,
        colour_format: wgpu::TextureFormat,
        camera_bind_group_layout: &wgpu::BindGroupLayout,
    ) -> Self {
        // Step 1: The texture pipeline - one fullscreen triangle with a
        // texture, a sampler and the request's background.
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("snapshot_shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("snapshot.wgsl").into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("snapshot_bind_group_layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("snapshot_pipeline_layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("snapshot_pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("snapshot_vertex"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("snapshot_fragment"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: colour_format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        // Step 2: The id pipeline, over the same world shader the overlay's
        // pick buffer used. It culls nothing, so a two-sided mesh is hit from
        // either side exactly as it is drawn.
        let id_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("snapshot_id_shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("overlay/world.wgsl").into()),
        });
        let id_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("snapshot_id_pipeline_layout"),
            bind_group_layouts: &[Some(camera_bind_group_layout)],
            immediate_size: 0,
        });
        let id_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("snapshot_id_pipeline"),
            layout: Some(&id_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &id_shader,
                entry_point: Some("mesh_pick_vertex"),
                buffers: &[
                    Some(MESH_POSITION_LAYOUT),
                    Some(crate::Instance::data_layout_descriptor()),
                ],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &id_shader,
                entry_point: Some("value_fragment"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: ID_FORMAT,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: crate::resources::RendererTexture::DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        // Step 3: The sampler a texture snapshot reads through, and the
        // background uniform that one pass rewrites.
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("snapshot_sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });
        let background_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("snapshot_background"),
            size: 4 * 4,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            layout,
            pipeline,
            sampler,
            background_buffer,
            colour: None,
            ids: None,
            id_pipeline,
            colour_format,
            texture_sources: BudgetedCache::new(TEXTURE_BUDGET_BYTES),
            pending: Vec::new(),
            finished: Vec::new(),
        }
    }

    /// Whether a colour request can be drawn this frame: no colour readback is
    /// in flight and no colour answer is still waiting to be handed over.
    ///
    /// An instance-id request is never held back: a pick is one pixel and its
    /// caller is a person waiting for a selection.
    pub(super) fn ready_for_colour(&self) -> bool {
        !self
            .pending
            .iter()
            .any(|pending| pending.output == SnapshotOutput::Colour)
            && !self.finished.iter().any(|result| {
                matches!(
                    result.answer,
                    pill_renderer_api::editor::SnapshotAnswer::Colour(_)
                )
            })
    }

    /// Answers a request this renderer will not draw, so the caller stops
    /// waiting for it.
    pub(super) fn refuse(&mut self, request: &SnapshotRequest) {
        let answer = match request.output {
            SnapshotOutput::Colour => {
                pill_renderer_api::editor::SnapshotAnswer::Colour(PreviewImage::refused(request.id))
            }
            SnapshotOutput::InstanceIds => {
                pill_renderer_api::editor::SnapshotAnswer::InstanceIds(0)
            }
        };
        self.finished.push(SnapshotResult {
            id: request.id,
            answer,
        });
    }

    /// Makes sure the colour target has `size` texels, rebuilding it when a
    /// request asks for another size.
    pub(super) fn ensure_colour_target(&mut self, device: &wgpu::Device, size: u32) {
        let size = size.max(1);
        if self
            .colour
            .as_ref()
            .is_none_or(|target| target.size != size)
        {
            self.colour = Some(Target::new(
                device,
                size,
                self.colour_format,
                "snapshot_colour",
            ));
        }
    }

    /// Makes sure the instance-id target has `size` texels, rebuilding it when
    /// a request asks for another size.
    pub(super) fn ensure_id_target(&mut self, device: &wgpu::Device, size: u32) {
        let size = size.max(1);
        if self.ids.as_ref().is_none_or(|target| target.size != size) {
            self.ids = Some(Target::new(device, size, ID_FORMAT, "snapshot_ids"));
        }
    }

    /// The colour target's view and depth buffer.
    pub(super) fn colour_views(&self) -> (&wgpu::TextureView, &wgpu::TextureView) {
        let target = self.colour.as_ref().expect("the colour target exists");
        (&target.view, &target.depth_view)
    }

    /// The instance-id target's view and depth buffer.
    pub(super) fn id_views(&self) -> (&wgpu::TextureView, &wgpu::TextureView) {
        let target = self.ids.as_ref().expect("the id target exists");
        (&target.view, &target.depth_view)
    }

    /// The pipeline that draws instance ids.
    pub(super) fn id_pipeline(&self) -> &wgpu::RenderPipeline {
        &self.id_pipeline
    }

    /// The view and sampler a texture snapshot samples.
    ///
    /// The file is decoded and uploaded on first use. Its modified time is
    /// remembered, and when the file changes it is decoded again, so a
    /// re-imported texture snapshots its new pixels. Returns `None` when the
    /// file cannot be read or decoded.
    pub(super) fn texture(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        path: &str,
    ) -> Option<(wgpu::TextureView, wgpu::Sampler)> {
        let modified = std::fs::metadata(path)
            .ok()
            .and_then(|metadata| metadata.modified().ok());
        if let Some(view) = self.texture_sources.fresh_value(path, modified) {
            return Some((view, self.sampler.clone()));
        }
        let source_bytes = std::fs::read(path).ok()?;
        let (pixels, width, height) = pill_rendering::decode_rgba8(&source_bytes).ok()?;
        let size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("snapshot_source"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            size,
        );
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bytes = u64::from(size.width) * u64::from(size.height) * 4;
        let dropped = self
            .texture_sources
            .insert(path, modified, view.clone(), bytes);
        self.report_trimmed(&dropped);
        Some((view, self.sampler.clone()))
    }

    /// Logs a trim of the decode cache: how many entries were dropped and how
    /// many bytes it holds now.
    fn report_trimmed(&self, dropped: &[String]) {
        if dropped.is_empty() {
            return;
        }
        pill_core::info!(
            target: telemetry_target::RENDERING,
            dropped = dropped.len(),
            bytes = self.texture_sources.bytes,
            cache = "snapshot",
            "snapshot cache trimmed"
        );
    }

    /// Records one texture-file snapshot into `encoder`.
    pub(super) fn record_texture(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        request: &SnapshotRequest,
        source: (wgpu::TextureView, wgpu::Sampler),
    ) {
        // Step 1: Bind the texture the snapshot samples and the background it
        // fills the rest of the square with.
        queue.write_buffer(
            &self.background_buffer,
            0,
            bytemuck::cast_slice(&[request.background]),
        );
        let (texture_view, sampler) = source;
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("snapshot_bind_group"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&texture_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: self.background_buffer.as_entire_binding(),
                },
            ],
        });
        // Step 2: Draw the fullscreen triangle into the colour target.
        self.ensure_colour_target(device, request.size);
        let (view, _) = self.colour_views();
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("snapshot_texture"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        // Step 3: Copy the square out and remember which request is on its
        // way.
        self.record_readback(device, encoder, request);
    }

    /// Copies the target of `request`'s output into a readback buffer.
    ///
    /// Call this after the pass that opened the target closed, and before the
    /// encoder is submitted.
    pub(super) fn begin_readback(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        request: &SnapshotRequest,
    ) {
        self.record_readback(device, encoder, request);
    }

    /// Records the copy of `request`'s target, keeping the buffer and the
    /// request until the bytes arrive.
    fn record_readback(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        request: &SnapshotRequest,
    ) {
        let size = request.size.max(1);
        let target = match request.output {
            SnapshotOutput::Colour => self.colour.as_ref(),
            SnapshotOutput::InstanceIds => self.ids.as_ref(),
        };
        let Some(target) = target else {
            self.refuse(request);
            return;
        };
        let bytes_per_row = aligned_row_bytes(size);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("snapshot_readback"),
            size: u64::from(bytes_per_row) * u64::from(size),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &target.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(bytes_per_row),
                    rows_per_image: Some(size),
                },
            },
            wgpu::Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: 1,
            },
        );
        self.pending.push(PendingReadback {
            readback: MappedReadback::new(buffer),
            id: request.id,
            output: request.output,
            size,
        });
    }

    /// Starts mapping every readback recorded since the last call.
    ///
    /// Call this after the submissions that recorded them: a buffer asked to
    /// map before its copy is submitted makes the submission fail.
    pub(super) fn after_submit(&mut self) {
        for pending in &mut self.pending {
            pending.readback.start();
        }
    }

    /// Returns every answer the GPU has finished, polling without waiting.
    ///
    /// A readback that failed is answered as a refusal rather than leaving its
    /// caller waiting forever.
    pub(super) fn collect(&mut self, device: &wgpu::Device) -> Vec<SnapshotResult> {
        // Step 1: Ask for progress without waiting. A readback that is not
        // done yet is answered on a later call.
        if !self.pending.is_empty() {
            let _ = device.poll(wgpu::PollType::Poll);
        }
        // Step 2: Poll every readback and decode what arrived.
        let mut still_pending = Vec::with_capacity(self.pending.len());
        for PendingReadback {
            mut readback,
            id,
            output,
            size,
        } in self.pending.drain(..)
        {
            let outcome = readback.poll(|mapped_bytes| decode(mapped_bytes, id, output, size));
            match outcome {
                Readback::Done(answer) => self.finished.push(SnapshotResult { id, answer }),
                Readback::Failed => {
                    pill_core::warn!(
                        target: telemetry_target::RENDERING,
                        request = id,
                        "snapshot readback failed; the request is refused"
                    );
                    self.finished.push(SnapshotResult {
                        id,
                        answer: match output {
                            SnapshotOutput::Colour => {
                                pill_renderer_api::editor::SnapshotAnswer::Colour(
                                    PreviewImage::refused(id),
                                )
                            }
                            SnapshotOutput::InstanceIds => {
                                pill_renderer_api::editor::SnapshotAnswer::InstanceIds(0)
                            }
                        },
                    });
                }
                Readback::Pending => still_pending.push(PendingReadback {
                    readback,
                    id,
                    output,
                    size,
                }),
            }
        }
        self.pending = still_pending;
        // Step 3: Hand out what is ready.
        std::mem::take(&mut self.finished)
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// The bytes one row of `size` RGBA8 texels takes, rounded up to the copy
/// alignment a texture-to-buffer copy needs.
fn aligned_row_bytes(size: u32) -> u32 {
    let row_bytes = size * 4;
    let alignment = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    row_bytes.div_ceil(alignment) * alignment
}

/// Decodes one mapped readback into the answer its request asked for.
fn decode(
    mapped_bytes: &[u8],
    id: u64,
    output: SnapshotOutput,
    size: u32,
) -> pill_renderer_api::editor::SnapshotAnswer {
    match output {
        SnapshotOutput::Colour => {
            let bytes_per_row = aligned_row_bytes(size) as usize;
            let row_bytes = size as usize * 4;
            let mut rgba = Vec::with_capacity(row_bytes * size as usize);
            for row in 0..size as usize {
                let start = row * bytes_per_row;
                match mapped_bytes.get(start..start + row_bytes) {
                    Some(row_bytes) => rgba.extend_from_slice(row_bytes),
                    // A short read leaves no pixels, which reads as a refusal.
                    None => {
                        return pill_renderer_api::editor::SnapshotAnswer::Colour(
                            PreviewImage::refused(id),
                        )
                    }
                }
            }
            pill_renderer_api::editor::SnapshotAnswer::Colour(PreviewImage {
                id,
                width: size,
                height: size,
                rgba,
            })
        }
        SnapshotOutput::InstanceIds => {
            let value = mapped_bytes.get(0..4).map_or(0, |bytes| {
                u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
            });
            pill_renderer_api::editor::SnapshotAnswer::InstanceIds(value)
        }
    }
}

/// The mesh vertex layout the id pipeline reads: a position and nothing else.
///
/// The chain's own mesh pipeline reads more, but an id needs no normal and no
/// texture coordinate.
const MESH_POSITION_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: std::mem::size_of::<crate::assets::MeshVertex>() as u64,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &[wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x3,
        offset: 0,
        shader_location: 0,
    }],
};

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// A 128-texel row is already aligned, and a one-texel row is padded up to
    /// the 256-byte copy alignment.
    #[test]
    fn rows_are_padded_to_the_copy_alignment() {
        assert_eq!(aligned_row_bytes(128), 512);
        assert_eq!(aligned_row_bytes(1), 256);
        assert_eq!(aligned_row_bytes(64), 256);
    }

    /// Packed colour rows are decoded without the readback's row padding, so a
    /// 1-pixel image is its four bytes and a wide one keeps every row.
    #[test]
    fn colour_rows_drop_the_readback_padding() {
        let mut mapped = vec![0u8; 256 * 2];
        mapped[0..4].copy_from_slice(&[1, 2, 3, 255]);
        mapped[256..260].copy_from_slice(&[4, 5, 6, 255]);

        let pill_renderer_api::editor::SnapshotAnswer::Colour(image) =
            decode(&mapped, 9, SnapshotOutput::Colour, 1)
        else {
            unreachable!("it is a colour answer");
        };
        assert_eq!(image.width, 1);
        assert_eq!(image.height, 1);
        assert_eq!(image.rgba, vec![1, 2, 3, 255]);
        assert_eq!(image.id, 9);
    }

    /// The id answer is the first texel's value, and a short read answers
    /// nothing rather than failing.
    #[test]
    fn an_id_answer_reads_the_first_texel() {
        let mut mapped = vec![0u8; 256];
        mapped[0..4].copy_from_slice(&7u32.to_le_bytes());
        assert_eq!(
            decode(&mapped, 1, SnapshotOutput::InstanceIds, 1),
            pill_renderer_api::editor::SnapshotAnswer::InstanceIds(7)
        );
        assert_eq!(
            decode(&[], 1, SnapshotOutput::InstanceIds, 1),
            pill_renderer_api::editor::SnapshotAnswer::InstanceIds(0)
        );
    }

    /// A colour read shorter than the image answers a refusal, so the caller
    /// stops waiting.
    #[test]
    fn a_short_colour_read_is_a_refusal() {
        let pill_renderer_api::editor::SnapshotAnswer::Colour(image) =
            decode(&[], 3, SnapshotOutput::Colour, 2)
        else {
            unreachable!("it is a colour answer");
        };
        assert!(image.is_empty());
        assert_eq!(image.id, 3);
    }
}
