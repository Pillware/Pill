//! Batching and draw recording for the master renderer's mesh path.
//!
//! # Responsibilities
//!
//! - Track the shader, material, and mesh that the bound GPU resources belong
//!   to, and draw the accumulated instances when any of them changes
//!   ([`DrawBatch`]).
//! - Own an instance buffer and write into it only the scene slots that
//!   changed ([`MeshDrawer::upload_scene`]).
//! - Open a render pass and record the draws of the ranges it is given
//!   ([`MeshDrawer::record_draw_commands`]).
//! - Draw runs of individual instances straight from the bound instance
//!   buffer ([`draw_mesh_runs`]).
//!
//! # Design
//!
//! Each queue item names a run of instances. Items that follow each other in
//! the buffer and bind the same shader, material and mesh become one instanced
//! draw; a new draw starts where the state, the pass's pipeline or the run
//! breaks off.
//!
//! The buffer holds the scene's matrices in slot order, so a slot is also an
//! instance index. It stays between frames, and every pass of every surface
//! draws straight from it.

// Standard library
use std::ops::Range;

// External crates
use pill_core::debug;
use pill_core::telemetry::telemetry_target;

// Current crate
use crate::{
    components::RenderViewport,
    config::{
        CAMERA_PARAMETERS_BIND_GROUP_LAYOUT_INDEX, ENGINE_PARAMETERS_BIND_GROUP_LAYOUT_INDEX,
        MATERIAL_PARAMETERS_BIND_GROUP_LAYOUT_INDEX, MATERIAL_TEXTURES_BIND_GROUP_LAYOUT_INDEX,
    },
    frame::render_queue::QueuedDraw,
    profiler::GpuProfiler,
    resources::{
        GBufferPrepassPath, RendererCamera, RendererMaterialHandle, RendererMeshHandle,
        RendererResourceStorage, RendererShader, RendererShaderHandle,
    },
    Instance,
};
use pill_rendering_core::scene::SceneData;

// =============================================================================
// Drawing Context
// =============================================================================

/// The bound state and the instances waiting to be drawn with it.
///
/// It holds the shader, material, and mesh the bound GPU resources belong to,
/// plus the run of instances collected since the last recorded draw.
/// `Default` leaves it empty, so the first item always counts as a change and
/// its resources are bound before anything is drawn.
#[derive(Debug, Clone, Default)]
pub(crate) struct DrawBatch {
    shader_handle: Option<RendererShaderHandle>,
    shader_name: String,
    material_handle: Option<RendererMaterialHandle>,
    material_name: String,
    mesh_handle: Option<RendererMeshHandle>,
    mesh_name: String,
    /// How many indices the currently bound mesh has.
    mesh_index_count: u32,

    pending_instances: Range<u32>,
}

impl DrawBatch {
    /// Writes the telemetry line that describes the draw just recorded.
    ///
    /// The line carries the instance range and the shader, material, and mesh
    /// names, so a frame that batches the wrong draws can be traced from the
    /// log alone.
    pub fn log_recorded_draw(&self) {
        debug!(
            target: telemetry_target::RENDERING,
            instances = self.pending_instances.len(),
            first_instance = self.pending_instances.start,
            last_instance = self.pending_instances.end - 1,
            shader = %self.shader_name,
            material = %self.material_name,
            mesh = %self.mesh_name,
            "draw command recorded"
        );
    }

    /// Records the waiting instances as one indexed draw, when there are any.
    /// Call it before the bound state changes and after the last range.
    pub fn record_pending_draw(&mut self, render_pass: &mut wgpu::RenderPass) {
        if self.pending_instances.is_empty() {
            return;
        }
        render_pass.draw_indexed(0..self.mesh_index_count, 0, self.pending_instances.clone());
        self.log_recorded_draw();
        self.pending_instances = 0..0;
    }

    /// Adds a run of instances to the waiting draw, recording that draw first
    /// when the run does not continue it.
    pub fn add_instances(&mut self, render_pass: &mut wgpu::RenderPass, instances: &Range<u32>) {
        if self.pending_instances.end == instances.start {
            self.pending_instances.end = instances.end;
        } else {
            self.record_pending_draw(render_pass);
            self.pending_instances = instances.clone();
        }
    }

    /// Forget which shader is bound, so the next item binds its pipeline again
    /// even when the shader handle has not changed.
    ///
    /// A queue item names the shader, material, and mesh a draw binds, but never
    /// the pipeline it draws through. A run drawn through another pipeline
    /// therefore has to bind that pipeline again.
    pub fn forget_bound_shader(&mut self) {
        self.shader_handle = None;
    }

    /// Binds the pipeline and bind groups the given shader draws through.
    ///
    /// The shader's own pipeline is used unless the pass supplies an override,
    /// and the engine and camera bind groups are set only when the shader
    /// declares that it reads them.
    ///
    /// # Panics
    ///
    /// Panics when `shader_handle` is not one of the storage's shaders.
    pub fn change_shader(
        &mut self,
        renderer_resource_storage: &RendererResourceStorage,
        shader_handle: RendererShaderHandle,
        pipeline_override: Option<&wgpu::RenderPipeline>,
        render_pass: &mut wgpu::RenderPass,
        camera: &RendererCamera,
    ) {
        self.shader_handle = Some(shader_handle);
        let shader: &RendererShader = renderer_resource_storage
            .shaders
            .get(shader_handle)
            .unwrap();
        self.shader_name = shader.name.clone();

        debug!(target: telemetry_target::RENDERING, shader = %self.shader_name, "changing shader");

        // A pass that has its own pipeline draws through it. That pipeline was
        // built for the pass's target format, depth, and culling, which the
        // pipeline the shader was built with knows nothing about.
        render_pass.set_pipeline(pipeline_override.unwrap_or(&shader.render_pipeline));

        if shader.reads_engine_parameters {
            render_pass.set_bind_group(
                ENGINE_PARAMETERS_BIND_GROUP_LAYOUT_INDEX,
                &renderer_resource_storage
                    .engine_parameters
                    .engine_parameters_bind_group,
                &[],
            );
            debug!(target: telemetry_target::RENDERING, "engine parameters bound");
        }

        if shader.reads_camera_parameters {
            render_pass.set_bind_group(
                CAMERA_PARAMETERS_BIND_GROUP_LAYOUT_INDEX,
                &camera.bind_group,
                &[],
            );
            debug!(target: telemetry_target::RENDERING, "camera parameters bound");
        }

        debug!(target: telemetry_target::RENDERING, shader = %self.shader_name, "renderer pipeline shader changed");
    }

    /// Binds the parameter and texture bind groups the given material draws
    /// through.
    ///
    /// Either group may be absent, because a material whose shader declares no
    /// parameters, or no textures, stores no group for it. A missing group
    /// leaves whatever was bound before it in place, so a material does not
    /// clear bindings it does not use.
    ///
    /// # Panics
    ///
    /// Panics when `material_handle` is not one of the storage's materials.
    pub fn change_material(
        &mut self,
        renderer_resource_storage: &RendererResourceStorage,
        material_handle: RendererMaterialHandle,
        render_pass: &mut wgpu::RenderPass,
    ) {
        self.material_handle = Some(material_handle);
        let material = renderer_resource_storage
            .materials
            .get(material_handle)
            .unwrap();
        self.material_name = material.name.clone();

        debug!(target: telemetry_target::RENDERING, material = %self.material_name, "changing material");

        if let Some(ref parameters_bind_group) = material.parameters_bind_group {
            render_pass.set_bind_group(
                MATERIAL_PARAMETERS_BIND_GROUP_LAYOUT_INDEX,
                parameters_bind_group,
                &[],
            );
            debug!(target: telemetry_target::RENDERING, "material parameters bound");
        }

        if let Some(ref texture_bind_group) = material.textures_bind_group {
            render_pass.set_bind_group(
                MATERIAL_TEXTURES_BIND_GROUP_LAYOUT_INDEX,
                texture_bind_group,
                &[],
            );
            debug!(target: telemetry_target::RENDERING, "material textures bound");
        }

        debug!(target: telemetry_target::RENDERING, material = %self.material_name, "renderer pipeline material changed");
    }

    /// Binds the vertex and index buffers of the given mesh.
    ///
    /// The mesh's index count is stored alongside the binding, because the
    /// draw calls read it from the context, not from the mesh.
    ///
    /// # Panics
    ///
    /// Panics when `mesh_handle` is not one of the storage's meshes.
    pub fn change_mesh(
        &mut self,
        renderer_resource_storage: &RendererResourceStorage,
        mesh_handle: RendererMeshHandle,
        render_pass: &mut wgpu::RenderPass,
    ) {
        self.mesh_handle = Some(mesh_handle);
        let mesh = renderer_resource_storage.meshes.get(mesh_handle).unwrap();
        self.mesh_name = mesh.name.clone();

        self.mesh_index_count = mesh.index_count;
        render_pass.set_vertex_buffer(0, mesh.vertex_buffer.slice(..));
        render_pass.set_index_buffer(mesh.index_buffer.slice(..), wgpu::IndexFormat::Uint32);

        debug!(target: telemetry_target::RENDERING, mesh = %self.mesh_name, "renderer pipeline mesh changed");
    }
}

// =============================================================================
// Mesh Drawer
// =============================================================================

/// Owns an instance buffer and records mesh draws through it. Editor snapshots
/// have their own, so they never overwrite the scene's matrices.
pub(crate) struct MeshDrawer {
    /// How many instances the buffer grows by at a time.
    instance_growth_step: usize,
    instance_buffer: wgpu::Buffer,
    /// How many instances the buffer has room for.
    instance_capacity: usize,
    upload_runs: Vec<Range<u32>>,
}

impl MeshDrawer {
    /// Creates a drawer whose instance buffer has room for
    /// `instance_growth_step` instances, and grows in steps of that many.
    pub fn new(device: &wgpu::Device, instance_growth_step: usize) -> Self {
        MeshDrawer {
            instance_growth_step,
            instance_buffer: Self::allocate_instance_buffer(device, instance_growth_step),
            instance_capacity: instance_growth_step,
            upload_runs: Vec::new(),
        }
    }

    /// The buffer the instances were uploaded into.
    pub fn instance_buffer(&self) -> &wgpu::Buffer {
        &self.instance_buffer
    }

    /// Creates the instance buffer with room for `instance_capacity` instances.
    fn allocate_instance_buffer(device: &wgpu::Device, instance_capacity: usize) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("instance_buffer"),
            size: (size_of::<Instance>() * instance_capacity) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    /// Makes room for `instance_count` instances. Returns whether the buffer was
    /// replaced, which loses what it held.
    fn reserve(&mut self, device: &wgpu::Device, instance_count: usize) -> bool {
        if instance_count <= self.instance_capacity {
            return false;
        }
        // Grown in whole steps, so a frame one instance over the limit
        // reallocates once rather than on every frame after it.
        self.instance_capacity =
            instance_count.div_ceil(self.instance_growth_step) * self.instance_growth_step;
        self.instance_buffer = Self::allocate_instance_buffer(device, self.instance_capacity);
        true
    }

    /// Writes the matrices that changed since the last call and returns their size
    /// in bytes. Once per frame: each call forgets what had changed.
    pub fn upload_scene(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        scene: &mut SceneData,
    ) -> u64 {
        let replaced = self.reserve(device, scene.slot_capacity() as usize);
        scene.take_upload_runs(replaced, &mut self.upload_runs);
        let mut uploaded_bytes = 0;
        for run in &self.upload_runs {
            let matrices = &scene.matrices()[run.start as usize..run.end as usize];
            let offset = u64::from(run.start) * size_of::<Instance>() as u64;
            queue.write_buffer(
                &self.instance_buffer,
                offset,
                bytemuck::cast_slice(matrices),
            );
            uploaded_bytes += size_of_val(matrices) as u64;
        }
        uploaded_bytes
    }

    /// Replaces the buffer's contents with a snapshot's own instances.
    pub fn upload_snapshot(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        instances: &[Instance],
    ) {
        self.reserve(device, instances.len());
        queue.write_buffer(&self.instance_buffer, 0, bytemuck::cast_slice(instances));
    }

    /// Records the G-buffer prepass draws for every instance in `draw_ranges`.
    ///
    /// Default-path draws use the shared prepass pipeline. Custom-vertex draws
    /// run their own vertex stage with the engine fragment; discard draws write
    /// depth through their own stages first, then channels at equal depth.
    ///
    /// The prepass pipelines expect the engine group at 0 and the camera group
    /// at 1, so both are bound once per pass. The depth attachment is the
    /// surface's shared depth buffer. `draw_param_slots` is indexed by instance.
    #[allow(clippy::too_many_arguments)]
    pub fn record_gbuffer_prepass_draws(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        renderer_resource_storage: &RendererResourceStorage,
        prepass_pipeline: &wgpu::RenderPipeline,
        normals_view: &wgpu::TextureView,
        motion_view: &wgpu::TextureView,
        instance_view: &wgpu::TextureView,
        depth_view: &wgpu::TextureView,
        camera: &RendererCamera,
        render_queue: &[QueuedDraw],
        draw_ranges: &[crate::rendering_chain::DrawRange],
        viewport: crate::components::RenderViewport,
        draw_params_buffer: Option<&wgpu::Buffer>,
        draw_param_slots: &[u32],
        draw_param_stride: u32,
    ) {
        let entries: Vec<&QueuedDraw> = draw_ranges
            .iter()
            .flat_map(|draw_range| draw_range.items(render_queue))
            .collect();
        let draw_params_of = |instance: u32| {
            let slot = draw_param_slots.get(instance as usize).copied();
            slot.filter(|slot| *slot != u32::MAX)
        };

        let color_attachments = |load: wgpu::LoadOp<wgpu::Color>| {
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
        };

        // Pass 1: default and custom-vertex draws into cleared channels and depth.
        {
            let attachments = color_attachments(wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT));
            let mut render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("gbuffer prepass"),
                color_attachments: &attachments,
                depth_stencil_attachment: Some(depth_attachment(depth_view, true)),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            configure_gbuffer_pass(
                &mut render_pass,
                renderer_resource_storage,
                camera,
                &self.instance_buffer,
                viewport,
            );
            let mut default_run: Option<(RendererMeshHandle, Range<u32>)> = None;
            let mut bound_default_mesh: Option<(RendererMeshHandle, u32)> = None;
            let mut default_pipeline_bound = false;
            for item in &entries {
                let Some(shader) = renderer_resource_storage.shaders.get(item.shader) else {
                    continue;
                };
                match shader.gbuffer_path() {
                    GBufferPrepassPath::Default => {
                        if !default_pipeline_bound {
                            render_pass.set_pipeline(prepass_pipeline);
                            default_pipeline_bound = true;
                        }
                        extend_mesh_run(
                            &mut render_pass,
                            renderer_resource_storage,
                            &mut default_run,
                            &mut bound_default_mesh,
                            (item.mesh, item.instances.clone()),
                        );
                    }
                    GBufferPrepassPath::CustomVertex => {
                        flush_mesh_run(
                            &mut render_pass,
                            renderer_resource_storage,
                            &mut default_run,
                            &mut bound_default_mesh,
                        );
                        default_pipeline_bound = false;
                        // The draws below bind their own mesh.
                        bound_default_mesh = None;
                        let Some(pipeline) = shader.gbuffer_custom_vertex_pipeline() else {
                            continue;
                        };
                        render_pass.set_pipeline(pipeline);
                        bind_material_groups(
                            &mut render_pass,
                            renderer_resource_storage,
                            item.material,
                        );
                        for instance in item.instances.clone() {
                            let Some(slot) = draw_params_of(instance) else {
                                continue;
                            };
                            bind_draw_params(
                                &mut render_pass,
                                device,
                                shader,
                                draw_params_buffer,
                                slot,
                                draw_param_stride,
                            );
                            draw_instances(
                                &mut render_pass,
                                renderer_resource_storage,
                                item.mesh,
                                instance..instance + 1,
                            );
                        }
                    }
                    GBufferPrepassPath::Discard => {}
                }
            }
            flush_mesh_run(
                &mut render_pass,
                renderer_resource_storage,
                &mut default_run,
                &mut bound_default_mesh,
            );
        }

        let has_discard = entries.iter().any(|item| {
            renderer_resource_storage
                .shaders
                .get(item.shader)
                .is_some_and(|shader| shader.gbuffer_path() == GBufferPrepassPath::Discard)
        });
        if !has_discard {
            return;
        }

        // Pass 2: discarding shaders write depth through their own fragment stage.
        {
            let attachments = [Some(wgpu::RenderPassColorAttachment {
                view: normals_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })];
            let mut render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("gbuffer prepass discard depth"),
                color_attachments: &attachments,
                depth_stencil_attachment: Some(depth_attachment(depth_view, false)),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            configure_gbuffer_pass(
                &mut render_pass,
                renderer_resource_storage,
                camera,
                &self.instance_buffer,
                viewport,
            );
            for item in &entries {
                let Some(shader) = renderer_resource_storage.shaders.get(item.shader) else {
                    continue;
                };
                if shader.gbuffer_path() != GBufferPrepassPath::Discard {
                    continue;
                }
                let Some(pipeline) = shader.gbuffer_discard_depth_pipeline() else {
                    continue;
                };
                render_pass.set_pipeline(pipeline);
                bind_material_groups(&mut render_pass, renderer_resource_storage, item.material);
                draw_instances(
                    &mut render_pass,
                    renderer_resource_storage,
                    item.mesh,
                    item.instances.clone(),
                );
            }
        }

        // Pass 3: channels land only where the depth pass kept the pixel.
        {
            let attachments = color_attachments(wgpu::LoadOp::Load);
            let mut render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("gbuffer prepass discard channels"),
                color_attachments: &attachments,
                depth_stencil_attachment: Some(depth_attachment(depth_view, false)),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            configure_gbuffer_pass(
                &mut render_pass,
                renderer_resource_storage,
                camera,
                &self.instance_buffer,
                viewport,
            );
            for item in &entries {
                let Some(shader) = renderer_resource_storage.shaders.get(item.shader) else {
                    continue;
                };
                if shader.gbuffer_path() != GBufferPrepassPath::Discard {
                    continue;
                }
                let Some(pipeline) = shader.gbuffer_discard_channel_pipeline() else {
                    continue;
                };
                render_pass.set_pipeline(pipeline);
                bind_material_groups(&mut render_pass, renderer_resource_storage, item.material);
                for instance in item.instances.clone() {
                    let Some(slot) = draw_params_of(instance) else {
                        continue;
                    };
                    bind_draw_params(
                        &mut render_pass,
                        device,
                        shader,
                        draw_params_buffer,
                        slot,
                        draw_param_stride,
                    );
                    draw_instances(
                        &mut render_pass,
                        renderer_resource_storage,
                        item.mesh,
                        instance..instance + 1,
                    );
                }
            }
        }
    }

    /// Opens a render pass on `encoder`, records the draws for the queue
    /// positions in `draw_ranges`, and ends the pass before returning.
    ///
    /// Each item's instances are positions in this drawer's buffer, so nothing is
    /// copied here. Items that bind the same state and continue each other's
    /// run become one instanced draw.
    ///
    /// `pass_pipeline` is the pass's own pipeline. A run the pass owns draws
    /// through it; a run it does not own draws through the pipeline of the
    /// shader its material names.
    ///
    /// # Panics
    ///
    /// Panics when a range is not inside `render_queue`, or when a queue item
    /// names a shader, material, or mesh that `renderer_resource_storage` does
    /// not hold.
    #[allow(clippy::too_many_arguments)]
    pub fn record_draw_commands(
        &mut self,
        // Resources
        encoder: &mut wgpu::CommandEncoder,
        renderer_resource_storage: &RendererResourceStorage,
        render_pass_label: &str,
        pass_pipeline: Option<&wgpu::RenderPipeline>,
        color_attachments: &[Option<wgpu::RenderPassColorAttachment>],
        depth_stencil_attachment: wgpu::RenderPassDepthStencilAttachment,
        // Rendering data
        camera: &RendererCamera,
        render_queue: &[QueuedDraw],
        draw_ranges: &[crate::rendering_chain::DrawRange],
        viewport: RenderViewport,
        // Counts the pass's shader invocations and the samples it made visible,
        // when GPU profiling is on.
        profiler: Option<&GpuProfiler>,
        // Times the pass, when GPU profiling reserved a timestamp pair for it.
        timestamp_writes: Option<wgpu::RenderPassTimestampWrites>,
    ) {
        // Step 1: Open the pass and set the state every draw in it shares.
        let mut render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(render_pass_label),
            color_attachments,
            depth_stencil_attachment: Some(depth_stencil_attachment),
            timestamp_writes,
            occlusion_query_set: profiler.and_then(|profiler| profiler.occlusion_query_set()),
            multiview_mask: None,
        });

        render_pass.set_viewport(
            viewport.x as f32,
            viewport.y as f32,
            viewport.width as f32,
            viewport.height as f32,
            0.0,
            1.0,
        );
        render_pass.set_scissor_rect(viewport.x, viewport.y, viewport.width, viewport.height);
        render_pass.set_vertex_buffer(1, self.instance_buffer.slice(..));
        let statistics_query_begun = profiler
            .and_then(|profiler| profiler.begin_pipeline_statistics_query(&mut render_pass))
            .is_some();
        let occlusion_query_begun = profiler
            .and_then(|profiler| profiler.begin_occlusion_query(&mut render_pass))
            .is_some();

        // Step 2: Record the draws of every range.
        let mut draw_batch = DrawBatch::default();
        // Whether the last range drew through the pass's own pipeline. After a
        // change here the next item has to bind its pipeline again.
        let mut last_range_used_own_pipeline: Option<bool> = None;

        for draw_range in draw_ranges {
            // The pass's own pipeline only draws instances its own shader
            // shades. When a range switches pipeline, record what was
            // collected and make the next item bind its pipeline again.
            if last_range_used_own_pipeline != Some(draw_range.uses_own_pipeline) {
                last_range_used_own_pipeline = Some(draw_range.uses_own_pipeline);
                draw_batch.record_pending_draw(&mut render_pass);
                draw_batch.forget_bound_shader();
            }
            let pipeline_override = if draw_range.uses_own_pipeline {
                pass_pipeline
            } else {
                None
            };
            for render_queue_item in draw_range.items(render_queue) {
                // A different shader means a different pipeline and layout, so
                // draw what is waiting before binding it.
                if draw_batch.shader_handle != Some(render_queue_item.shader) {
                    draw_batch.record_pending_draw(&mut render_pass);
                    draw_batch.change_shader(
                        renderer_resource_storage,
                        render_queue_item.shader,
                        pipeline_override,
                        &mut render_pass,
                        camera,
                    );
                }

                // A different material replaces the parameter and texture bind
                // groups, so draw what is waiting before binding them.
                if draw_batch.material_handle != Some(render_queue_item.material) {
                    draw_batch.record_pending_draw(&mut render_pass);
                    draw_batch.change_material(
                        renderer_resource_storage,
                        render_queue_item.material,
                        &mut render_pass,
                    );
                }

                // A different mesh replaces the vertex and index buffers, so
                // draw what is waiting before binding them.
                if draw_batch.mesh_handle != Some(render_queue_item.mesh) {
                    draw_batch.record_pending_draw(&mut render_pass);
                    draw_batch.change_mesh(
                        renderer_resource_storage,
                        render_queue_item.mesh,
                        &mut render_pass,
                    );
                }

                draw_batch.add_instances(&mut render_pass, &render_queue_item.instances);
            }
        }
        // Draw whatever the last range left waiting.
        draw_batch.record_pending_draw(&mut render_pass);

        // Step 3: End the profiling queries and close the pass.
        if let (true, Some(profiler)) = (statistics_query_begun, profiler) {
            profiler.end_pipeline_statistics_query(&mut render_pass);
        }
        if let (true, Some(profiler)) = (occlusion_query_begun, profiler) {
            profiler.end_occlusion_query(&mut render_pass);
        }

        // End the pass here: the borrow of the encoder must finish before the
        // caller can finish the encoder.
        drop(render_pass);
    }
}

fn depth_attachment(
    view: &wgpu::TextureView,
    clear: bool,
) -> wgpu::RenderPassDepthStencilAttachment<'_> {
    wgpu::RenderPassDepthStencilAttachment {
        view,
        depth_ops: Some(wgpu::Operations {
            load: if clear {
                wgpu::LoadOp::Clear(1.0)
            } else {
                wgpu::LoadOp::Load
            },
            store: wgpu::StoreOp::Store,
        }),
        stencil_ops: None,
    }
}

fn configure_gbuffer_pass(
    render_pass: &mut wgpu::RenderPass<'_>,
    renderer_resource_storage: &RendererResourceStorage,
    camera: &RendererCamera,
    instance_buffer: &wgpu::Buffer,
    viewport: crate::components::RenderViewport,
) {
    render_pass.set_viewport(
        viewport.x as f32,
        viewport.y as f32,
        viewport.width as f32,
        viewport.height as f32,
        0.0,
        1.0,
    );
    render_pass.set_scissor_rect(viewport.x, viewport.y, viewport.width, viewport.height);
    render_pass.set_bind_group(
        ENGINE_PARAMETERS_BIND_GROUP_LAYOUT_INDEX,
        &renderer_resource_storage
            .engine_parameters
            .engine_parameters_bind_group,
        &[],
    );
    render_pass.set_bind_group(
        CAMERA_PARAMETERS_BIND_GROUP_LAYOUT_INDEX,
        &camera.bind_group,
        &[],
    );
    render_pass.set_vertex_buffer(1, instance_buffer.slice(..));
}

/// Joins `draw` to the waiting run it continues, or draws that run and leaves
/// `draw` waiting.
fn extend_mesh_run(
    render_pass: &mut wgpu::RenderPass<'_>,
    renderer_resource_storage: &RendererResourceStorage,
    waiting: &mut Option<(RendererMeshHandle, Range<u32>)>,
    bound_mesh: &mut Option<(RendererMeshHandle, u32)>,
    draw: (RendererMeshHandle, Range<u32>),
) {
    match waiting {
        Some((mesh, run)) if *mesh == draw.0 && run.end == draw.1.start => run.end = draw.1.end,
        _ => {
            flush_mesh_run(render_pass, renderer_resource_storage, waiting, bound_mesh);
            *waiting = Some(draw);
        }
    }
}

fn flush_mesh_run(
    render_pass: &mut wgpu::RenderPass<'_>,
    renderer_resource_storage: &RendererResourceStorage,
    run: &mut Option<(RendererMeshHandle, Range<u32>)>,
    bound_mesh: &mut Option<(RendererMeshHandle, u32)>,
) {
    let Some((mesh_handle, instance_range)) = run.take() else {
        return;
    };
    if bound_mesh.is_none_or(|(bound, _)| bound != mesh_handle) {
        let Some(mesh) = renderer_resource_storage.meshes.get(mesh_handle) else {
            *bound_mesh = None;
            return;
        };
        render_pass.set_vertex_buffer(0, mesh.vertex_buffer.slice(..));
        render_pass.set_index_buffer(mesh.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
        *bound_mesh = Some((mesh_handle, mesh.index_count));
    }
    if let Some((_, index_count)) = *bound_mesh {
        render_pass.draw_indexed(0..index_count, 0, instance_range);
    }
}

fn bind_material_groups(
    render_pass: &mut wgpu::RenderPass<'_>,
    renderer_resource_storage: &RendererResourceStorage,
    material_handle: RendererMaterialHandle,
) {
    let Some(material) = renderer_resource_storage.materials.get(material_handle) else {
        return;
    };
    if let Some(parameters) = &material.parameters_bind_group {
        render_pass.set_bind_group(MATERIAL_PARAMETERS_BIND_GROUP_LAYOUT_INDEX, parameters, &[]);
    }
    if let Some(textures) = &material.textures_bind_group {
        render_pass.set_bind_group(MATERIAL_TEXTURES_BIND_GROUP_LAYOUT_INDEX, textures, &[]);
    }
}

fn bind_draw_params(
    render_pass: &mut wgpu::RenderPass<'_>,
    device: &wgpu::Device,
    shader: &RendererShader,
    draw_params_buffer: Option<&wgpu::Buffer>,
    slot: u32,
    stride: u32,
) {
    let Some(buffer) = draw_params_buffer else {
        return;
    };
    let Some(bind_group) = shader.create_gbuffer_draw_bind_group(device, buffer) else {
        return;
    };
    let offset = slot.saturating_mul(stride);
    render_pass.set_bind_group(2, &bind_group, &[offset]);
}

fn draw_instances(
    render_pass: &mut wgpu::RenderPass<'_>,
    renderer_resource_storage: &RendererResourceStorage,
    mesh_handle: RendererMeshHandle,
    instances: Range<u32>,
) {
    let Some(mesh) = renderer_resource_storage.meshes.get(mesh_handle) else {
        return;
    };
    render_pass.set_vertex_buffer(0, mesh.vertex_buffer.slice(..));
    render_pass.set_index_buffer(mesh.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
    render_pass.draw_indexed(0..mesh.index_count, 0, instances);
}

/// Draws each run of the instance buffer the caller bound at slot 1, merging
/// neighbours that share a mesh. Meshes the storage does not hold are skipped.
pub(crate) fn draw_mesh_runs(
    pass: &mut wgpu::RenderPass,
    renderer_resource_storage: &RendererResourceStorage,
    draws: impl Iterator<Item = (RendererMeshHandle, Range<u32>)>,
) {
    let mut bound_mesh: Option<(RendererMeshHandle, u32)> = None;
    let mut waiting: Option<(RendererMeshHandle, Range<u32>)> = None;
    for draw in draws {
        extend_mesh_run(
            pass,
            renderer_resource_storage,
            &mut waiting,
            &mut bound_mesh,
            draw,
        );
    }
    flush_mesh_run(
        pass,
        renderer_resource_storage,
        &mut waiting,
        &mut bound_mesh,
    );
}
