//! # Responsibilities
//! - Draws a texture file or instances for the editor, without the project's post-processing.

// External crates
use pill_core::info;
use pill_core::math::Matrix4f;
use pill_core::telemetry::telemetry_target;
use pill_renderer_api::editor::{SnapshotCamera, SnapshotContent, SnapshotOutput, SnapshotRequest};
use pill_renderer_api::{FogView, RenderInstance};
use wgpu::util::{BufferInitDescriptor, DeviceExt};

// Current crate
use crate::config::{
    CAMERA_PARAMETERS_BIND_GROUP_LAYOUT_INDEX, ENGINE_PARAMETERS_BIND_GROUP_LAYOUT_INDEX,
    MATERIAL_PARAMETERS_BIND_GROUP_LAYOUT_INDEX, MATERIAL_TEXTURES_BIND_GROUP_LAYOUT_INDEX,
};
use crate::frame::render_queue::QueuedDraw;
use crate::frame::RenderFrame;
use crate::gpu::mesh_runs::{depth_attachment, draw_mesh_runs};
use crate::renderer::SharedGpuState;
use crate::resources::manager::RenderingResourcesManager;
use crate::resources::{RendererCamera, RendererResourceStorage};
use crate::Instance;

type Drawn = std::result::Result<(), &'static str>;

/// Draws the frame's requests and answers every one, also those it refuses. A colour picture
/// waits for the last one to be handed over, so a grid of previews fills in over several frames.
pub(crate) fn record_snapshots(
    state: &mut SharedGpuState,
    resources: &RenderingResourcesManager,
    frame: &RenderFrame,
) {
    for request in &frame.snapshot_requests {
        if request.output == SnapshotOutput::Colour && !state.snapshot.ready_for_colour() {
            state.snapshot.refuse(request);
            continue;
        }
        let drawn = match &request.content {
            SnapshotContent::TextureFile { path } => draw_texture_file(state, request, path),
            SnapshotContent::Scene { instances, camera } => {
                let queue = resources.build_snapshot_queue(instances, state);
                draw_instances(state, request, instances, &queue, camera)
            }
        };
        if let Err(reason) = drawn {
            info!(
                target: telemetry_target::RENDERING,
                id = request.id,
                reason,
                "snapshot not drawn"
            );
            state.snapshot.refuse(request);
        }
    }
    state.snapshot.start_readback_maps();
}

fn draw_texture_file(state: &mut SharedGpuState, request: &SnapshotRequest, path: &str) -> Drawn {
    let source = state
        .snapshot
        .load_texture(&state.device, &state.queue, path)
        .ok_or("the texture file could not be decoded")?;
    let mut encoder = snapshot_encoder(&state.device);
    log_drawn(request, "-");
    state
        .snapshot
        .record_texture(&state.device, &state.queue, &mut encoder, request, source);
    state.queue.submit(std::iter::once(encoder.finish()));
    Ok(())
}

/// The instance buffer keeps the request's order, because the id output answers `1 + index`
/// into the request's own list.
fn draw_instances(
    state: &mut SharedGpuState,
    request: &SnapshotRequest,
    instances: &[RenderInstance],
    queue: &[QueuedDraw],
    camera: &SnapshotCamera,
) -> Drawn {
    let first = queue
        .first()
        .ok_or("the instances have no GPU object yet")?;
    let shader = state.renderer_resource_storage.shaders.get(first.shader);
    log_drawn(request, shader.map_or("-", |shader| &shader.name));

    let size = request.size.max(1);
    write_view(state, camera, size)?;
    let matrices: Vec<Instance> = instances
        .iter()
        .map(|instance| Instance::new(&instance.transform))
        .collect();
    let matrices = state.device.create_buffer_init(&BufferInitDescriptor {
        label: Some("snapshot_instances"),
        contents: bytemuck::cast_slice(&matrices),
        usage: wgpu::BufferUsages::VERTEX,
    });

    let is_colour = request.output == SnapshotOutput::Colour;
    let background = if is_colour {
        state.snapshot.ensure_colour_target(&state.device, size);
        request.background.map(f64::from)
    } else {
        state.snapshot.ensure_id_target(&state.device, size);
        [0.0; 4]
    };
    let (view, depth) = if is_colour {
        state.snapshot.colour_views()
    } else {
        state.snapshot.id_views()
    };
    let storage = &state.renderer_resource_storage;
    let camera = storage.cameras.get(state.snapshot_camera);
    let camera = camera.ok_or("the snapshot camera is gone")?;
    let mut encoder = snapshot_encoder(&state.device);
    {
        let [r, g, b, a] = background;
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("snapshot"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color { r, g, b, a }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(depth_attachment(depth, true)),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_vertex_buffer(1, matrices.slice(..));
        if is_colour {
            draw_materials(&mut pass, storage, camera, queue);
        } else {
            pass.set_bind_group(0, &camera.bind_group, &[]);
            pass.set_pipeline(state.snapshot.id_pipeline());
            let runs = queue.iter().map(|draw| (draw.mesh, draw.instances.clone()));
            draw_mesh_runs(&mut pass, storage, runs);
        }
    }
    state
        .snapshot
        .begin_readback(&state.device, &mut encoder, request);
    state.queue.submit(std::iter::once(encoder.finish()));
    Ok(())
}

/// Points the shared parameters and the camera at the asset. The lights stay the ones the last
/// surface frame uploaded, and the next frame writes its own view again.
fn write_view(state: &mut SharedGpuState, camera: &SnapshotCamera, size: u32) -> Drawn {
    let storage = &mut state.renderer_resource_storage;
    let lights = storage.engine_parameters.light_block;
    let fog = FogView::default();
    storage.engine_parameters.update(
        &state.queue,
        fog.density,
        fog.color,
        [size, size],
        [0.0; 4],
        &lights,
    );
    let view_projection = Matrix4f::from_cols_array_2d(&camera.view_projection);
    let snapshot_camera = storage.cameras.get_mut(state.snapshot_camera);
    snapshot_camera
        .ok_or("the snapshot camera is gone")?
        .update_from_matrices(&state.queue, camera.position, view_projection);
    Ok(())
}

fn draw_materials(
    pass: &mut wgpu::RenderPass<'_>,
    storage: &RendererResourceStorage,
    camera: &RendererCamera,
    queue: &[QueuedDraw],
) {
    let engine = &storage.engine_parameters.engine_parameters_bind_group;
    for draw in queue {
        let shader = storage.shaders.get(draw.shader);
        let material = storage.materials.get(draw.material);
        let (Some(shader), Some(material)) = (shader, material) else {
            continue;
        };
        pass.set_pipeline(&shader.render_pipeline);
        if shader.reads_engine_parameters {
            pass.set_bind_group(ENGINE_PARAMETERS_BIND_GROUP_LAYOUT_INDEX, engine, &[]);
        }
        if shader.reads_camera_parameters {
            let camera = &camera.bind_group;
            pass.set_bind_group(CAMERA_PARAMETERS_BIND_GROUP_LAYOUT_INDEX, camera, &[]);
        }
        if let Some(parameters) = &material.parameters_bind_group {
            pass.set_bind_group(MATERIAL_PARAMETERS_BIND_GROUP_LAYOUT_INDEX, parameters, &[]);
        }
        if let Some(textures) = &material.textures_bind_group {
            pass.set_bind_group(MATERIAL_TEXTURES_BIND_GROUP_LAYOUT_INDEX, textures, &[]);
        }
        let run = (draw.mesh, draw.instances.clone());
        draw_mesh_runs(pass, storage, std::iter::once(run));
    }
}

fn snapshot_encoder(device: &wgpu::Device) -> wgpu::CommandEncoder {
    device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("snapshot_encoder"),
    })
}

/// Names the shader, so a suite can read which one a material tile used.
fn log_drawn(request: &SnapshotRequest, shader: &str) {
    info!(
        target: telemetry_target::RENDERING,
        id = request.id,
        shader,
        "preview drew"
    );
}
