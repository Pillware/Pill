//! # Responsibilities
//! - Carries out [`Gpu`] with wgpu, in the command encoder of the surface being drawn.

// Standard library
use std::ops::Range;
use std::path::Path;
use std::time::Duration;

// External crates
use pill_engine::ImportedAsset;
use pill_renderer_api::gpu::*;
use pill_renderer_api::{AssetKey, CullMode, ResolvedPass};

// Current crate
use super::*;
use crate::assets::{Mesh, ShaderTextureKind, Texture};
use crate::error::{created, ErrorContext};
use crate::gpu::formats::{from_wgpu_format, to_wgpu_format};
use crate::gpu::mesh_runs::depth_attachment;
use crate::gpu::pass_objects::*;
use crate::gpu::pass_pipelines::{find_shader, PipelineContext, ReadyPipeline};
use crate::gpu::texture::{create_texture_with_view, write_texture_mip_level};
use crate::overlay::set_viewport;
use crate::resources::shader_bindings::shader_bind_groups;
use crate::resources::{
    check_slot_shape, RendererMaterialHandle, RendererMesh, RendererShaderHandle,
    RendererTextureHandle,
};

/// Which of a frame's pipelines a pass belongs to, in the order they draw.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Part {
    #[default]
    Light,
    Picture,
    Appended,
    Over,
}

/// What one pass of a pipeline drew. `skipped` says why it drew nothing.
#[derive(Clone, Debug, Default)]
pub(crate) struct RecordedPass {
    pub(crate) name: String,
    pub(crate) part: Part,
    pub(crate) draws: u32,
    pub(crate) instances: u32,
    pub(crate) skipped: Option<String>,
    pub(crate) detail: Option<PassDetail>,
}

/// What only a captured frame notes about a pass.
#[derive(Clone, Debug)]
pub(crate) struct PassDetail {
    started: Instant,
    pub(crate) record_time: Duration,
    pub(crate) shaders: Vec<UsedShader>,
    pub(crate) state: Option<DrawState>,
    pub(crate) attachments: Vec<Attached>,
    pub(crate) dispatches: u32,
}

/// A shader by name, and the file behind each of its stages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UsedShader {
    pub(crate) name: String,
    pub(crate) stages: Vec<(&'static str, String)>,
}

/// The fixed-function state of the first render pipeline a pass bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DrawState {
    pub(crate) blend: bool,
    pub(crate) depth: DepthUse,
    pub(crate) cull: CullMode,
}

/// The state of a material's own pipeline, as `RendererShader` builds it.
const MATERIAL_STATE: DrawState = DrawState {
    blend: false,
    depth: DepthUse::TestAndWrite,
    cull: CullMode::Back,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Attached {
    pub(crate) texture: TextureId,
    pub(crate) is_cleared: bool,
}

impl RecordedPass {
    fn note_attachments(&mut self, descriptor: &RenderPassDescriptor<'_>) {
        let Some(detail) = &mut self.detail else {
            return;
        };
        let colors = descriptor.color.iter();
        let colors = colors.map(|color| (color.texture, color.clear.is_some()));
        let depth = descriptor.depth.iter();
        let depth = depth.map(|depth| (depth.texture, depth.clear));
        let attached = colors.chain(depth).map(|(texture, is_cleared)| Attached {
            texture,
            is_cleared,
        });
        detail.attachments.extend(attached);
    }

    fn note_bound_pipeline(
        &mut self,
        storage: &RendererResourceStorage,
        objects: &PassObjects,
        pipeline: PipelineId,
    ) {
        let Some(detail) = &mut self.detail else {
            return;
        };
        let (state, shader) = if let Some(shader) = shader_of(pipeline) {
            let shader = storage.shaders.get(shader);
            let shader = shader.map(|shader| UsedShader {
                name: shader.name.clone(),
                stages: ["vertex", "fragment"]
                    .map(|stage| (stage, shader.name.clone()))
                    .to_vec(),
            });
            (Some(MATERIAL_STATE), shader)
        } else {
            let handle = PassObjects::pipeline_handle(pipeline);
            let descriptor = handle.and_then(|handle| objects.pipelines.render_descriptor(handle));
            let state = descriptor.map(|descriptor| DrawState {
                blend: descriptor.blend,
                depth: descriptor.depth,
                cull: descriptor.cull,
            });
            let stages = handle
                .map(|handle| objects.pipelines.shader_files(storage, handle))
                .unwrap_or_default();
            let name = stages.last().map(|(_, file)| file.clone());
            (state, name.map(|name| UsedShader { name, stages }))
        };
        // A pass's own pipeline describes it better than the material pipelines it also drew with.
        if detail.state.is_none_or(|noted| noted == MATERIAL_STATE) {
            detail.state = state.or(detail.state);
        }
        detail
            .shaders
            .extend(shader.filter(|shader| !detail.shaders.contains(shader)));
    }
}

/// The surface being drawn, and the commands recorded for it so far.
pub(crate) struct Recording {
    pub(crate) encoder: wgpu::CommandEncoder,
    pub(crate) color_view: wgpu::TextureView,
    pub(crate) color_format: wgpu::TextureFormat,
    pub(crate) depth_view: wgpu::TextureView,
    pub(crate) size: (u32, u32),
    pub(crate) camera: RendererCameraHandle,
    pub(crate) camera_bind_group: wgpu::BindGroup,
    pub(crate) passes: Vec<RecordedPass>,
    pub(crate) part: Part,
    pub(crate) is_captured: bool,
    /// Recorded before `encoder`, in this order.
    pub(crate) earlier: Vec<wgpu::CommandEncoder>,
    /// What the lit shaders read for each traced role.
    pub(crate) roles: Vec<(Role, wgpu::Buffer)>,
}

impl Recording {
    /// Records commands wgpu does not know, in an encoder of their own: wgpu refuses to mix them
    /// with its own. They run between what is recorded before and after.
    #[cfg(ray_tracing_enabled)]
    pub(crate) fn record_apart(
        &mut self,
        device: &wgpu::Device,
        label: &str,
        record: impl FnOnce(&mut wgpu::CommandEncoder) -> Result<()>,
    ) -> Result<()> {
        let descriptor = |label| wgpu::CommandEncoderDescriptor { label: Some(label) };
        let mut apart = device.create_command_encoder(&descriptor(label));
        record(&mut apart)?;
        let next = device.create_command_encoder(&descriptor("render_encoder"));
        self.earlier
            .push(std::mem::replace(&mut self.encoder, next));
        self.earlier.push(apart);
        Ok(())
    }

    fn start_pass(&mut self, name: &str) {
        self.end_pass();
        let started = Instant::now();
        self.passes.push(RecordedPass {
            name: name.to_owned(),
            part: self.part,
            detail: self.is_captured.then(|| PassDetail {
                started,
                record_time: Duration::ZERO,
                shaders: Vec::new(),
                state: None,
                attachments: Vec::new(),
                dispatches: 0,
            }),
            ..RecordedPass::default()
        });
    }

    /// Stops the clock of the pass that draws now.
    pub(crate) fn end_pass(&mut self) {
        let running = self.passes.last_mut();
        if let Some(detail) = running.and_then(|pass| pass.detail.as_mut()) {
            if detail.record_time.is_zero() {
                detail.record_time = detail.started.elapsed();
            }
        }
    }

    /// The pass that draws now.
    fn running_pass(passes: &mut Vec<RecordedPass>) -> &mut RecordedPass {
        if passes.is_empty() {
            passes.push(RecordedPass::default());
        }
        let last = passes.len() - 1;
        &mut passes[last]
    }
}

impl Renderer {
    /// Takes in finished pipeline compiles. Once per frame, before any pass is prepared.
    pub(crate) fn update_pass_pipelines(&mut self) {
        let Self { state, objects, .. } = self;
        objects.pipelines.update(&pipeline_context(state));
    }

    /// Hands a pass a bind group it made itself.
    pub(crate) fn keep_bind_group(&mut self, bind_group: wgpu::BindGroup) -> BindGroupId {
        let id = self.objects.add_bind_group(bind_group);
        self.objects.scope.objects.push(GpuObject::BindGroup(id));
        id
    }

    pub(crate) fn view(&self, texture: TextureId) -> Result<&wgpu::TextureView> {
        texture_view(&self.objects, self.recording.as_ref(), texture)
    }
}

fn pipeline_context(state: &SharedGpuState) -> PipelineContext<'_> {
    PipelineContext {
        device: &state.device,
        storage: &state.renderer_resource_storage,
        camera_layout: &state.camera_bind_group_layout,
        depth_format: state.depth_format,
    }
}

fn texture_view<'a>(
    objects: &'a PassObjects,
    recording: Option<&'a Recording>,
    texture: TextureId,
) -> Result<&'a wgpu::TextureView> {
    match texture {
        SURFACE_COLOR => Ok(&recording.ok_or_else(not_drawing)?.color_view),
        SURFACE_DEPTH => Ok(&recording.ok_or_else(not_drawing)?.depth_view),
        texture => Ok(&objects
            .texture(texture)
            .ok_or_else(|| released("texture"))?
            .view),
    }
}

/// The error of a call that only works while a surface is being drawn.
pub(crate) fn not_drawing() -> RendererError {
    RendererError::Other {
        detail: "no surface is being drawn".to_owned(),
    }
}

impl Gpu for Renderer {
    fn device_id(&self) -> u64 {
        self.objects.device_id
    }

    fn pass_started(&mut self, name: &str) {
        if let Some(recording) = &mut self.recording {
            recording.start_pass(name);
        }
    }

    fn pass_skipped(&mut self, reason: &str) {
        if let Some(recording) = &mut self.recording {
            Recording::running_pass(&mut recording.passes).skipped = Some(reason.to_owned());
        }
    }

    fn create_render_pipeline(
        &mut self,
        descriptor: &RenderPipelineDescriptor,
    ) -> Result<PipelineId> {
        let Self { state, objects, .. } = self;
        if let ShaderSource::File(shader) = &descriptor.shader {
            let stages = [shader.vertex.clone(), shader.fragment.clone()];
            objects.scope.files.extend(stages);
        }
        let handle = objects
            .pipelines
            .create_render(&pipeline_context(state), descriptor)?;
        Ok(self.note_pipeline(PassObjects::pipeline_id(handle)))
    }

    fn create_compute_pipeline(&mut self, shader: &AssetFile) -> Result<PipelineId> {
        self.objects.scope.files.push(shader.clone());
        let handle = self
            .objects
            .pipelines
            .create_compute(&self.state.device, shader)?;
        Ok(self.note_pipeline(PassObjects::pipeline_id(handle)))
    }

    fn pipeline_status(&self, pipeline: PipelineId) -> PipelineStatus {
        match PassObjects::pipeline_handle(pipeline) {
            Some(handle) => self.objects.pipelines.status(handle),
            None => PipelineStatus::Ready,
        }
    }

    fn create_buffer(&mut self, label: &str, size: u64, usage: BufferUsage) -> Result<BufferId> {
        let usage = match usage {
            BufferUsage::Vertex => wgpu::BufferUsages::VERTEX,
            BufferUsage::Index => wgpu::BufferUsages::INDEX,
            BufferUsage::Uniform => wgpu::BufferUsages::UNIFORM,
            BufferUsage::Storage => wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        };
        let device = &self.state.device;
        let buffer = created(device, label, || {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage: usage | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        })?;
        let id = self.objects.add_buffer(buffer);
        self.objects.scope.objects.push(GpuObject::Buffer(id));
        Ok(id)
    }

    fn create_texture(&mut self, descriptor: &TextureDescriptor<'_>) -> Result<TextureId> {
        let usage = wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | match descriptor.usage {
                TextureUsage::Image => wgpu::TextureUsages::empty(),
                TextureUsage::RenderTarget => {
                    wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC
                }
                TextureUsage::Storage => {
                    wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::COPY_SRC
                }
            };
        let device = &self.state.device;
        let (texture, view) = created(device, descriptor.label, || {
            create_texture_with_view(
                device,
                descriptor.label,
                descriptor.size,
                to_wgpu_format(descriptor.format),
                usage,
            )
        })?;
        let id = self.objects.add_texture(PassTexture { texture, view });
        self.objects.scope.objects.push(GpuObject::Texture(id));
        Ok(id)
    }

    fn create_sampler(&mut self, descriptor: SamplerDescriptor) -> Result<SamplerId> {
        let filter = if descriptor.nearest {
            wgpu::FilterMode::Nearest
        } else {
            wgpu::FilterMode::Linear
        };
        let address_mode = if descriptor.repeat {
            wgpu::AddressMode::Repeat
        } else {
            wgpu::AddressMode::ClampToEdge
        };
        let sampler = self.state.device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("pass sampler"),
            address_mode_u: address_mode,
            address_mode_v: address_mode,
            address_mode_w: address_mode,
            mag_filter: filter,
            min_filter: filter,
            ..Default::default()
        });
        let id = self.objects.add_sampler(sampler);
        self.objects.scope.objects.push(GpuObject::Sampler(id));
        Ok(id)
    }

    fn load_texture(&mut self, file: &AssetFile) -> Result<TextureId> {
        let mut texture: Texture = self.decode(file)?;
        let uploads = &self.rendering_resources_manager.upload_jobs;
        let (texture, commands) = uploads.upload_now(&mut texture)?;
        self.state.upload_commands.push(commands);
        let id = self.objects.add_texture(PassTexture {
            texture: texture.texture,
            view: texture.texture_view,
        });
        self.objects.scope.objects.push(GpuObject::Texture(id));
        Ok(id)
    }

    fn load_mesh(&mut self, file: &AssetFile) -> Result<GpuMesh> {
        let mesh: Mesh = self.decode(file)?;
        let mesh = RendererMesh::new(&self.state.device, &file.path, &mesh, false)?;
        let [vertices, indices] = [mesh.vertex_buffer, mesh.index_buffer].map(|buffer| {
            let id = self.objects.add_buffer(buffer);
            self.objects.scope.objects.push(GpuObject::Buffer(id));
            id
        });
        Ok(GpuMesh {
            vertices,
            indices,
            index_count: mesh.index_count,
        })
    }

    fn create_bind_group(
        &mut self,
        pipeline: PipelineId,
        group: u32,
        bindings: &[Binding],
    ) -> Result<BindGroupId> {
        let storage = &self.state.renderer_resource_storage;
        let mut entries = Vec::with_capacity(bindings.len());
        for (index, binding) in bindings.iter().enumerate() {
            let resource = match binding {
                Binding::Buffer(buffer) => {
                    self.objects.buffer(storage, *buffer)?.as_entire_binding()
                }
                Binding::Texture(texture) => {
                    wgpu::BindingResource::TextureView(self.view(*texture)?)
                }
                Binding::Sampler(sampler) => wgpu::BindingResource::Sampler(
                    self.objects
                        .sampler(*sampler)
                        .ok_or_else(|| released("sampler"))?,
                ),
            };
            entries.push(wgpu::BindGroupEntry {
                binding: index as u32,
                resource,
            });
        }
        let handle =
            PassObjects::pipeline_handle(pipeline).ok_or_else(|| RendererError::Other {
                detail: "a shader asset's own pipeline takes its material's groups".to_owned(),
            })?;
        let layout = self.objects.pipelines.layout(handle, group)?;
        let device = &self.state.device;
        let bind_group = created(device, &format!("bind group {group}"), || {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("pass bind group"),
                layout,
                entries: &entries,
            })
        })?;
        Ok(self.keep_bind_group(bind_group))
    }

    fn release(&mut self, object: GpuObject) {
        self.objects.scope.released.push(object);
        match object {
            GpuObject::Pipeline(pipeline) => {
                if let Some(handle) = PassObjects::pipeline_handle(pipeline) {
                    self.objects.pipelines.release(handle);
                }
            }
            GpuObject::Buffer(buffer) => self.objects.remove_buffer(buffer),
            GpuObject::Texture(texture) => self.objects.remove_texture(texture),
            GpuObject::Sampler(sampler) => self.objects.remove_sampler(sampler),
            GpuObject::BindGroup(bind_group) => self.objects.remove_bind_group(bind_group),
        }
    }

    fn take_scope(&mut self) -> GpuScope {
        std::mem::take(&mut self.objects.scope)
    }

    fn write_buffer(&mut self, buffer: BufferId, offset: u64, bytes: &[u8]) {
        let storage = &self.state.renderer_resource_storage;
        let Ok(found) = self.objects.buffer(storage, buffer) else {
            self.objects
                .report_unresolved("Gpu::write_buffer", buffer.raw());
            return;
        };
        self.written_buffer_bytes += bytes.len() as u64;
        self.state.queue.write_buffer(found, offset, bytes);
    }

    fn write_texture(&mut self, texture: TextureId, texels: &[u8]) {
        let Some(PassTexture { texture, .. }) = self.objects.texture(texture) else {
            self.objects
                .report_unresolved("Gpu::write_texture", texture.raw());
            return;
        };
        let size = (texture.width(), texture.height());
        let bytes_per_texel = texture.format().block_copy_size(None).unwrap_or(4);
        write_texture_mip_level(
            &self.state.queue,
            texture,
            0,
            size,
            1,
            bytes_per_texel,
            texels,
        );
    }

    fn draw_pixels(&mut self, target: TextureId, size: (u32, u32), pixels: &[u8]) -> Result<()> {
        let expected = size.0 as usize * size.1 as usize * 4;
        if expected == 0 || pixels.len() != expected {
            return Err(RendererError::Other {
                detail: format!(
                    "a {}x{} picture has {} bytes instead of {expected}",
                    size.0,
                    size.1,
                    pixels.len()
                ),
            });
        }
        let view = self.view(target)?.clone();
        let format = to_wgpu_format(self.texture_format(target));
        let Self {
            state,
            recording,
            pictures,
            ..
        } = self;
        let recording = recording.as_mut().ok_or_else(not_drawing)?;
        let running_pass = Recording::running_pass(&mut recording.passes);
        running_pass.draws += 1;
        running_pass.instances += 1;
        pictures.record(
            &state.device,
            &state.queue,
            &mut recording.encoder,
            (&view, format),
            size,
            pixels,
        )
    }

    fn texture_size(&self, texture: TextureId) -> (u32, u32) {
        match (texture, &self.recording) {
            (SURFACE_COLOR | SURFACE_DEPTH, Some(recording)) => recording.size,
            (SURFACE_COLOR | SURFACE_DEPTH, None) => (1, 1),
            _ => match self.objects.texture(texture) {
                Some(found) => (found.texture.width(), found.texture.height()),
                None => {
                    self.objects
                        .report_unresolved("Gpu::texture_size", texture.raw());
                    (1, 1)
                }
            },
        }
    }

    fn texture_format(&self, texture: TextureId) -> TextureFormat {
        let format = match (texture, &self.recording) {
            (SURFACE_COLOR, Some(recording)) => recording.color_format,
            (SURFACE_DEPTH, _) => self.state.depth_format,
            (SURFACE_COLOR, None) => wgpu::TextureFormat::Rgba8UnormSrgb,
            _ => match self.objects.texture(texture) {
                Some(found) => found.texture.format(),
                None => {
                    self.objects
                        .report_unresolved("Gpu::texture_format", texture.raw());
                    wgpu::TextureFormat::Rgba8UnormSrgb
                }
            },
        };
        from_wgpu_format(format).unwrap_or(TextureFormat::Rgba8UnormSrgb)
    }

    fn begin_render_pass<'a>(
        &'a mut self,
        descriptor: &RenderPassDescriptor<'_>,
    ) -> Result<Box<dyn RenderPass + 'a>> {
        let Self {
            state,
            objects,
            recording,
            ..
        } = self;
        let recording = recording.as_mut().ok_or_else(not_drawing)?;
        let running = &Recording::running_pass(&mut recording.passes).name;
        let timestamps = reserve_pass_timestamps(&mut state.gpu_profiler, running);
        let Recording {
            encoder,
            color_view,
            depth_view,
            camera_bind_group,
            passes,
            ..
        } = recording;
        let view = |texture: TextureId| match texture {
            SURFACE_COLOR => Ok(&*color_view),
            SURFACE_DEPTH => Ok(&*depth_view),
            texture => objects
                .texture(texture)
                .map(|pass_texture| &pass_texture.view)
                .ok_or_else(|| released("texture")),
        };
        let mut color_attachments = Vec::with_capacity(descriptor.color.len());
        for color in descriptor.color {
            color_attachments.push(Some(wgpu::RenderPassColorAttachment {
                view: view(color.texture)?,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: match color.clear {
                        Some([r, g, b, a]) => wgpu::LoadOp::Clear(wgpu::Color {
                            r: f64::from(r),
                            g: f64::from(g),
                            b: f64::from(b),
                            a: f64::from(a),
                        }),
                        None => wgpu::LoadOp::Load,
                    },
                    store: wgpu::StoreOp::Store,
                },
            }));
        }
        let depth_stencil_attachment = match descriptor.depth {
            Some(depth) => Some(depth_attachment(view(depth.texture)?, depth.clear)),
            None => None,
        };
        // Only a pass over meshes has a viewport, and only meshes are worth counting.
        let profiler = state
            .gpu_profiler
            .as_ref()
            .filter(|_| descriptor.viewport.is_some());
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(descriptor.label),
            color_attachments: &color_attachments,
            depth_stencil_attachment,
            timestamp_writes: pass_timestamp_writes(&state.gpu_profiler, timestamps),
            occlusion_query_set: profiler.and_then(|profiler| profiler.occlusion_query_set()),
            multiview_mask: None,
        });
        if let Some(viewport) = descriptor.viewport {
            set_viewport(&mut pass, viewport);
        }
        if let Some(scissor) = descriptor.scissor {
            pass.set_scissor_rect(scissor.x, scissor.y, scissor.width, scissor.height);
        }
        let engine_parameters = &state.renderer_resource_storage.engine_parameters;
        pass.set_bind_group(
            ENGINE_PARAMETERS_BIND_GROUP_LAYOUT_INDEX,
            &engine_parameters.engine_parameters_bind_group,
            &[],
        );
        pass.set_bind_group(
            CAMERA_PARAMETERS_BIND_GROUP_LAYOUT_INDEX,
            &*camera_bind_group,
            &[],
        );
        let counts_statistics = profiler
            .and_then(|profiler| {
                let pass_label = &Recording::running_pass(passes).name;
                profiler.begin_pipeline_statistics_query(&mut pass, pass_label)
            })
            .is_some();
        let counts_samples = profiler
            .and_then(|profiler| profiler.begin_occlusion_query(&mut pass))
            .is_some();
        let recorded = Recording::running_pass(passes);
        recorded.note_attachments(descriptor);
        Ok(Box::new(WgpuRenderPass {
            pass,
            storage: &state.renderer_resource_storage,
            objects,
            recorded,
            profiler,
            counts_statistics,
            counts_samples,
            bound: Bound::default(),
            drawable: false,
        }))
    }

    fn begin_compute_pass<'a>(&'a mut self, label: &str) -> Result<Box<dyn ComputePass + 'a>> {
        let Self {
            state,
            objects,
            recording,
            ..
        } = self;
        let recording = recording.as_mut().ok_or_else(not_drawing)?;
        Ok(Box::new(WgpuComputePass {
            pass: recording
                .encoder
                .begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some(label),
                    timestamp_writes: None,
                }),
            storage: &state.renderer_resource_storage,
            objects,
            recorded: Recording::running_pass(&mut recording.passes),
            drawable: false,
        }))
    }

    fn shader_key(&self, shader: &ShaderFile) -> Option<AssetKey> {
        let storage = &self.state.renderer_resource_storage;
        let (_, built) = find_shader(storage, &ShaderSource::File(shader.clone()))?;
        built.asset_key.map(AssetKey)
    }

    fn mesh(&self, mesh: AssetKey) -> Option<GpuMesh> {
        let handle = self.rendering_resources_manager.mesh_of_key(mesh.0)?;
        let storage = &self.state.renderer_resource_storage;
        Some(GpuMesh {
            vertices: mesh_vertices_id(handle),
            indices: mesh_indices_id(handle),
            index_count: storage.meshes.get(handle)?.index_count,
        })
    }

    fn material(&self, material: AssetKey) -> Option<GpuMaterial> {
        let built = self
            .rendering_resources_manager
            .material_of_key(material.0)?;
        self.gpu_material(built)
    }

    fn default_material(&self) -> Option<GpuMaterial> {
        self.gpu_material(self.rendering_resources_manager.default_material())
    }

    fn file_pass_groups(
        &mut self,
        pass: &ResolvedPass,
        inputs: &[(&str, TextureId, SamplerId)],
        built: Option<&FileGroupSource>,
    ) -> Result<Option<FileGroups>> {
        let assets = &self.rendering_resources_manager;
        let Some(shader) = pass
            .shader
            .and_then(|shader| assets.shader_of_key(shader.0))
        else {
            return Ok(None);
        };
        let texture = |key: &AssetKey| assets.texture_of_key(key.0);
        let objects = || {
            let textures = pass.textures.values().map(texture);
            let textures = textures.map(|texture| texture.map(asset_object_id));
            std::iter::once(Some(asset_object_id(shader))).chain(textures)
        };
        if built.is_some_and(|built| built.is(objects())) {
            return Ok(None);
        }
        let source = FileGroupSource::new(objects());
        let named: Vec<(String, RendererTextureHandle)> = pass
            .textures
            .iter()
            .filter_map(|(slot, key)| Some((slot.clone(), texture(key)?)))
            .collect();
        let ([values, textures], unknown_slots) =
            self.build_file_pass_groups(pass, shader, inputs, &named)?;
        Ok(Some(FileGroups {
            source,
            values,
            textures,
            unknown_slots,
        }))
    }
}

impl Renderer {
    /// Groups 2 and 3 of a pass file, and the slots it fills that its shader lacks.
    fn build_file_pass_groups(
        &mut self,
        pass: &ResolvedPass,
        shader: RendererShaderHandle,
        inputs: &[(&str, TextureId, SamplerId)],
        textures: &[(String, RendererTextureHandle)],
    ) -> Result<([Option<BindGroupId>; 2], Vec<String>)> {
        let storage = &self.state.renderer_resource_storage;
        let Some(shader) = storage.shaders.get(shader) else {
            return Ok(([None, None], Vec::new()));
        };
        let label = format!("pass {}", pass.name);
        let groups = shader_bind_groups(
            &self.state.device,
            &self.state.queue,
            storage,
            &label,
            shader,
            &pass.parameters,
            textures,
            |slot_name, slot| {
                let Some((_, texture, sampler)) = inputs.iter().find(|input| input.0 == slot_name)
                else {
                    return Ok(None);
                };
                if slot.kind != ShaderTextureKind::Depth {
                    let dimension = wgpu::TextureViewDimension::D2;
                    check_slot_shape(&label, slot_name, slot.kind, dimension)?;
                }
                let sampler = self.objects.sampler(*sampler);
                let sampler = sampler.context("a pass keeps its samplers")?;
                Ok(Some((self.view(*texture)?, sampler)))
            },
        )?;
        let named = pass.inputs.keys().chain(pass.textures.keys());
        let unknown_slots = named
            .filter(|slot| !shader.texture_slots.contains_key(*slot))
            .cloned()
            .collect();
        let groups = [groups.parameters, groups.textures];
        let groups = groups.map(|group| group.map(|group| self.keep_bind_group(group)));
        Ok((groups, unknown_slots))
    }
}

impl Renderer {
    /// Reads the file a pass named, and has its `init` run again when the file changes.
    fn decode<T: ImportedAsset>(&mut self, file: &AssetFile) -> Result<T> {
        self.objects.scope.files.push(file.clone());
        let decoded = pill_engine::decode_file(file.scope, Path::new(file.path.as_ref()));
        decoded.map_err(|error| RendererError::Other {
            detail: format!("asset `{}`: {error}", file.path),
        })
    }

    fn gpu_material(&self, handle: RendererMaterialHandle) -> Option<GpuMaterial> {
        let storage = &self.state.renderer_resource_storage;
        let material = storage.materials.get(handle)?;
        let shader = storage.shaders.get(material.shader_handle)?;
        let values = material.parameters_bind_group.as_ref();
        let textures = material.textures_bind_group.as_ref();
        Some(GpuMaterial {
            pipeline: shader_pipeline_id(material.shader_handle),
            values: values.map(|_| material_values_id(handle)),
            textures: textures.map(|_| material_textures_id(handle)),
            shader: shader.asset_key.map(AssetKey),
            moves_vertices: shader.has_custom_vertex_stage,
        })
    }

    fn note_pipeline(&mut self, pipeline: PipelineId) -> PipelineId {
        let objects = &mut self.objects.scope.objects;
        objects.push(GpuObject::Pipeline(pipeline));
        pipeline
    }
}

/// What the last calls bound, so repeating one costs nothing.
#[derive(Default)]
struct Bound {
    pipeline: Option<PipelineId>,
    groups: [Option<BindGroupId>; 4],
    vertices: [Option<BufferId>; 2],
    indices: Option<BufferId>,
}

/// Leaves draws out while `drawable` is off: the pipeline last set is not compiled.
struct WgpuRenderPass<'a> {
    pass: wgpu::RenderPass<'a>,
    storage: &'a RendererResourceStorage,
    objects: &'a PassObjects,
    recorded: &'a mut RecordedPass,
    profiler: Option<&'a GpuProfiler>,
    counts_statistics: bool,
    counts_samples: bool,
    bound: Bound,
    drawable: bool,
}

impl WgpuRenderPass<'_> {
    fn count(&mut self, instances: &Range<u32>) {
        self.recorded.draws += 1;
        self.recorded.instances += instances.len() as u32;
    }
}

impl RenderPass for WgpuRenderPass<'_> {
    fn set_pipeline(&mut self, pipeline: PipelineId) {
        if self.bound.pipeline.replace(pipeline) == Some(pipeline) {
            return;
        }
        let compiled = self.objects.render_pipeline(self.storage, pipeline);
        self.drawable = compiled.is_some();
        if let Some(compiled) = compiled {
            self.pass.set_pipeline(compiled);
        }
        self.recorded
            .note_bound_pipeline(self.storage, self.objects, pipeline);
    }

    fn set_bind_group(&mut self, group: u32, bind_group: BindGroupId) {
        let bound = self.bound.groups.get_mut(group as usize);
        if bound.is_some_and(|bound| bound.replace(bind_group) == Some(bind_group)) {
            return;
        }
        match self.objects.bind_group(self.storage, bind_group) {
            Some(found) => self.pass.set_bind_group(group, found, &[]),
            None => self
                .objects
                .report_unresolved("RenderPass::set_bind_group", bind_group.raw()),
        }
    }

    fn set_vertex_buffer(&mut self, slot: u32, buffer: BufferId) {
        let bound = self.bound.vertices.get_mut(slot as usize);
        if bound.is_some_and(|bound| bound.replace(buffer) == Some(buffer)) {
            return;
        }
        match self.objects.buffer(self.storage, buffer) {
            Ok(found) => self.pass.set_vertex_buffer(slot, found.slice(..)),
            Err(_) => self
                .objects
                .report_unresolved("RenderPass::set_vertex_buffer", buffer.raw()),
        }
    }

    fn set_index_buffer(&mut self, buffer: BufferId) {
        if self.bound.indices.replace(buffer) == Some(buffer) {
            return;
        }
        match self.objects.buffer(self.storage, buffer) {
            Ok(found) => self
                .pass
                .set_index_buffer(found.slice(..), wgpu::IndexFormat::Uint32),
            Err(_) => self
                .objects
                .report_unresolved("RenderPass::set_index_buffer", buffer.raw()),
        }
    }

    fn draw(&mut self, vertices: Range<u32>, instances: Range<u32>) {
        if self.drawable {
            self.count(&instances);
            self.pass.draw(vertices, instances);
        }
    }

    fn draw_indexed(&mut self, indices: Range<u32>, instances: Range<u32>) {
        if self.drawable {
            self.count(&instances);
            self.pass.draw_indexed(indices, 0, instances);
        }
    }
}

impl Drop for WgpuRenderPass<'_> {
    fn drop(&mut self) {
        let Some(profiler) = self.profiler else {
            return;
        };
        if self.counts_statistics {
            profiler.end_pipeline_statistics_query(&mut self.pass);
        }
        if self.counts_samples {
            profiler.end_occlusion_query(&mut self.pass);
        }
    }
}

struct WgpuComputePass<'a> {
    pass: wgpu::ComputePass<'a>,
    storage: &'a RendererResourceStorage,
    objects: &'a PassObjects,
    recorded: &'a mut RecordedPass,
    drawable: bool,
}

impl ComputePass for WgpuComputePass<'_> {
    fn set_pipeline(&mut self, pipeline: PipelineId) {
        let compiled = PassObjects::pipeline_handle(pipeline)
            .and_then(|handle| self.objects.pipelines.ready(handle));
        self.drawable = false;
        if let Some(ReadyPipeline::Compute(compiled)) = compiled {
            self.drawable = true;
            self.pass.set_pipeline(compiled);
        }
        self.recorded
            .note_bound_pipeline(self.storage, self.objects, pipeline);
    }

    fn set_bind_group(&mut self, group: u32, bind_group: BindGroupId) {
        match self.objects.bind_group(self.storage, bind_group) {
            Some(found) => self.pass.set_bind_group(group, found, &[]),
            None => self
                .objects
                .report_unresolved("ComputePass::set_bind_group", bind_group.raw()),
        }
    }

    fn dispatch_workgroups(&mut self, x: u32, y: u32, z: u32) {
        if self.drawable {
            if let Some(detail) = &mut self.recorded.detail {
                detail.dispatches += 1;
            }
            self.pass.dispatch_workgroups(x, y, z);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn a_released_buffer_written_twice_is_reported_once() {
        let Ok(mut renderer) = Renderer::without_window((64, 64)) else {
            return;
        };
        let buffer = renderer
            .create_buffer("released", 16, BufferUsage::Uniform)
            .expect("a buffer");
        renderer.release(GpuObject::Buffer(buffer));
        renderer.write_buffer(buffer, 0, &[0; 16]);
        renderer.write_buffer(buffer, 0, &[0; 16]);
        let unresolved = renderer.objects.unresolved.borrow();
        let expected = HashSet::from([("Gpu::write_buffer", buffer.raw())]);
        assert_eq!(*unresolved, expected);
    }
}
