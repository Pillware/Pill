//! # Responsibilities
//! - Draws mesh runs that bind nothing but the meshes themselves.

// Standard library
use std::ops::Range;

// Current crate
use crate::resources::{RendererMeshHandle, RendererResourceStorage};

/// A depth attachment that keeps what is drawn, cleared first when `load` says so.
pub(crate) fn depth_attachment(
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
