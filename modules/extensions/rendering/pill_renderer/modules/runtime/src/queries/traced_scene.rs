//! # Responsibilities
//! - Keeps every drawable of the World, and the acceleration structures rays find them through.

// External crates
use pill_engine::{AssetManager, World};
use pill_renderer_api::pass::{UploadContext, WorldQuery};
use pill_rendering_core::queries::{InstanceBuffer, SceneQuery};

// Current crate
use crate::error::Result;

/// The scene as the G-buffer draws it. An instance has the same number in the structures, so a
/// ray can look up what the G-buffer drew.
#[derive(Default)]
pub(crate) struct TracedSceneQuery {
    pub(crate) drawables: SceneQuery,
    #[cfg_attr(not(ray_tracing_enabled), allow(dead_code))]
    pub(crate) builds_structures: bool,
}

impl WorldQuery for TracedSceneQuery {
    type Gpu = InstanceBuffer;

    fn sync(&mut self, world: &World, assets: &AssetManager) {
        self.drawables.sync(world, assets);
    }

    fn upload(
        &mut self,
        gpu: &mut Option<InstanceBuffer>,
        ctx: &mut UploadContext<'_>,
    ) -> Result<()> {
        self.drawables.upload(gpu, ctx)?;
        #[cfg(ray_tracing_enabled)]
        if self.builds_structures {
            build_structures(self.drawables.scene(), ctx)?;
        }
        Ok(())
    }

    fn drawables(&self) -> usize {
        self.drawables.drawables()
    }
}

#[cfg(ray_tracing_enabled)]
fn build_structures(
    scene: &pill_rendering_core::scene::SceneData,
    ctx: &mut UploadContext<'_>,
) -> Result<()> {
    use crate::error::ErrorContext;
    use pill_core::telemetry::telemetry_target;

    let crate::Renderer {
        state,
        rendering_resources_manager,
        ..
    } = crate::passes::renderer(ctx.gpu)?;
    let queue = rendering_resources_manager.build_scene_queue(scene, ctx.data, state);
    let crate::renderer::SharedGpuState {
        ray_tracing,
        device,
        queue: gpu_queue,
        renderer_resource_storage: storage,
        ..
    } = state;
    let Some(structures) = ray_tracing else {
        return Ok(());
    };
    let built = structures
        .build_frame(device, gpu_queue, storage, &queue, scene, ctx.data)
        .context("the acceleration structures are not built")?;
    if built.mesh_count > 0 {
        pill_core::debug!(
            target: telemetry_target::RENDERING,
            meshes = built.mesh_count,
            instances = built.instance_count,
            "acceleration structures built"
        );
    }
    Ok(())
}
