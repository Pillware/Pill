//! # Responsibilities
//! - Draws debug lines, gizmos, grid, icons and selection outlines over the finished picture.

// External crates
use pill_renderer_api::pass::{FrameContext, InitContext, Pass, PassIo, QueryHandle, Target};
use pill_rendering_core::queries::OutlinedQuery;

// Current crate
use super::renderer;
use crate::error::Result;
use crate::overlay::{OverlayFrame, OverlayTargets};
use crate::renderer::not_drawing;
use crate::resources::RendererMeshHandle;
use crate::Renderer;

/// Draws the overlay over the finished picture.
pub(crate) struct OverlayPass {
    pub(crate) outlined: QueryHandle<OutlinedQuery>,
    pub(crate) depth: Target,
    pub(crate) surface: Target,
}

impl Pass for OverlayPass {
    type Gpu = OverlayTargets;

    fn name(&self) -> &str {
        "overlay"
    }

    fn io(&self, io: &mut PassIo) {
        io.query(self.outlined);
        io.read(self.depth);
        io.write(self.surface);
    }

    fn init(&self, ctx: &mut InitContext<'_>) -> Result<OverlayTargets> {
        let size = ctx.size(self.surface)?;
        let state = &renderer(ctx.gpu)?.state;
        Ok(state.overlay.new_targets(&state.device, size))
    }

    fn draw(&mut self, targets: &mut OverlayTargets, frame: &mut FrameContext<'_>) -> Result<()> {
        let meshes = frame.query(self.outlined)?.meshes();
        let instances = frame.query_gpu(self.outlined)?.id;
        let (data, view) = (frame.data, frame.view());
        frame.clear_if_unwritten(self.surface)?;
        let renderer = renderer(frame.gpu)?;
        let assets = &renderer.rendering_resources_manager;
        let outlined: Vec<(RendererMeshHandle, u32)> = (0..)
            .zip(meshes)
            .filter_map(|(instance, mesh)| Some((assets.mesh_of_key(mesh.0)?, instance)))
            .collect();
        let Renderer {
            state,
            objects,
            recording,
            ..
        } = renderer;
        let recording = recording.as_mut().ok_or_else(not_drawing)?;
        let storage = &state.renderer_resource_storage;
        if let Some(sheet) = &data.icon_sheet {
            state
                .overlay
                .set_icon_sheet(&state.device, &state.queue, sheet);
        }
        let icons = data.icon_quads.get(&view.surface);
        state.overlay.record(
            &state.device,
            &state.queue,
            &mut recording.encoder,
            targets,
            OverlayFrame {
                surface: view.surface.0,
                color_view: &recording.color_view,
                depth_view: &recording.depth_view,
                viewport: view.viewport,
                camera: storage.camera(recording.camera)?,
                frame: data,
                outlined: &outlined,
                instance_buffer: objects.buffer(storage, instances)?,
                storage,
                icons: icons.map_or(&[], Vec::as_slice),
            },
        );
        Ok(())
    }
}
