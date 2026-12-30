//! # Responsibilities
//! - Lists the entities an editor outlines. They are few, so each frame reads them again.

// External crates
use pill_engine::{AssetManager, World};
use pill_renderer_api::error::Result;
use pill_renderer_api::pass::{UploadContext, WorldQuery};
use pill_renderer_api::{AssetKey, RenderFrame};
use pill_rendering::components::{MeshRendererComponent, TransformComponent};

// Current crate
use super::InstanceBuffer;
use crate::frame::frame_asset_key;
use crate::instance::model_rows;
use crate::scene::ModelRows;

const INSTANCE_GROWTH_STEP: u32 = 64;

/// The outlined entities' meshes, where the place in the list is the instance.
#[derive(Default)]
pub struct OutlinedQuery {
    meshes: Vec<AssetKey>,
    matrices: Vec<ModelRows>,
}

impl WorldQuery for OutlinedQuery {
    type Gpu = InstanceBuffer;

    fn sync(&mut self, world: &World, _assets: &AssetManager) {
        self.meshes.clear();
        self.matrices.clear();
        let Some(frame) = world.get_resource::<RenderFrame>() else {
            return;
        };
        for entity in &frame.outlines.entities {
            let drawn = world
                .get_component::<MeshRendererComponent>(*entity)
                .zip(world.get_component::<TransformComponent>(*entity))
                .filter(|(renderer, _)| !renderer.hidden);
            if let Some((renderer, transform)) = drawn {
                self.meshes.push(frame_asset_key(renderer.mesh));
                self.matrices.push(model_rows(transform));
            }
        }
    }

    fn upload(
        &mut self,
        gpu: &mut Option<InstanceBuffer>,
        ctx: &mut UploadContext<'_>,
    ) -> Result<()> {
        let count = self.matrices.len() as u32;
        InstanceBuffer::reserve(
            gpu,
            ctx.gpu,
            "outlined instances",
            count,
            INSTANCE_GROWTH_STEP,
        )?;
        if let Some(instances) = gpu.as_ref().filter(|_| count > 0) {
            instances.write(ctx.gpu, 0, &self.matrices);
        }
        Ok(())
    }
}

impl OutlinedQuery {
    /// The meshes of the outlined entities, one per instance.
    pub fn meshes(&self) -> &[AssetKey] {
        &self.meshes
    }
}
