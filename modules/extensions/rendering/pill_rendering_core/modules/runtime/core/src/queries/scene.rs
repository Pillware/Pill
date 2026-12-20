//! # Responsibilities
//! - Keeps every drawable of the World, and updates only what the World changed.

// Standard library
use std::ops::Range;

// External crates
use pill_engine::{AssetManager, World};
use pill_renderer_api::error::Result;
use pill_renderer_api::gpu::{Gpu, GpuMaterial, GpuMesh};
use pill_renderer_api::pass::{UploadContext, View, WorldQuery};

// Current crate
use super::InstanceBuffer;
use crate::scene::check::SceneCheck;
use crate::scene::visibility::{find_visible_runs, ViewFrustum};
use crate::scene::{Bin, SceneData};

/// How many matrices the instance buffer grows by, so a growing scene replaces it rarely.
const INSTANCE_GROWTH_STEP: u32 = 10_000;

/// One draw: a mesh, its material and the instances that share both.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SceneDraw {
    pub mesh: GpuMesh,
    pub material: GpuMaterial,
    pub instances: Range<u32>,
}

/// The scene's drawables, sorted by rendering order, shader, material and mesh. A slot of the
/// scene is an instance of the buffer.
pub struct SceneQuery {
    scene: SceneData,
    check: Option<SceneCheck>,
    upload_runs: Vec<Range<u32>>,
}

impl Default for SceneQuery {
    fn default() -> Self {
        Self {
            scene: SceneData::new(),
            check: SceneCheck::from_environment(),
            upload_runs: Vec::new(),
        }
    }
}

impl WorldQuery for SceneQuery {
    type Gpu = InstanceBuffer;

    fn sync(&mut self, world: &World, assets: &AssetManager) {
        self.scene.sync(world, assets);
        if let Some(check) = &mut self.check {
            check.run(&self.scene, world, assets);
        }
    }

    fn upload(
        &mut self,
        gpu: &mut Option<InstanceBuffer>,
        ctx: &mut UploadContext<'_>,
    ) -> Result<()> {
        let is_new = InstanceBuffer::reserve(
            gpu,
            ctx.gpu,
            "scene instances",
            self.scene.slot_capacity(),
            INSTANCE_GROWTH_STEP,
        )?;
        self.scene.take_upload_runs(is_new, &mut self.upload_runs);
        if let Some(instances) = gpu {
            for run in &self.upload_runs {
                let matrices = &self.scene.matrices()[run.start as usize..run.end as usize];
                instances.write(ctx.gpu, run.start, matrices);
            }
        }
        Ok(())
    }

    fn drawables(&self) -> usize {
        self.scene.drawn_count()
    }
}

impl SceneQuery {
    /// A query that also keeps where each moving drawable was the frame before, for
    /// [`Self::moving_draws`].
    pub fn with_last_matrices() -> Self {
        Self {
            scene: SceneData::with_last_matrices(),
            ..Self::default()
        }
    }

    /// The draws a view can see. A mesh that is not on the GPU yet is left out.
    pub fn draws(&self, gpu: &dyn Gpu, view: &View) -> Vec<SceneDraw> {
        self.draws_in(gpu, &ViewFrustum::of_view(view))
    }

    /// [`Self::draws`] for a view that is not a surface's, such as a light's.
    pub fn draws_in(&self, gpu: &dyn Gpu, frustum: &ViewFrustum) -> Vec<SceneDraw> {
        self.draws_of(gpu, frustum, |bin| self.scene.bin_slots(bin))
    }

    /// The draws a view can see of drawables that moved in the last few frames.
    pub fn moving_draws(&self, gpu: &dyn Gpu, view: &View) -> Vec<SceneDraw> {
        self.draws_of(gpu, &ViewFrustum::of_view(view), |bin| {
            let [_, dynamic] = self.scene.bin_slots(bin);
            [dynamic]
        })
    }

    fn draws_of<const RANGES: usize>(
        &self,
        gpu: &dyn Gpu,
        frustum: &ViewFrustum,
        slots_of: impl Fn(&Bin) -> [Range<u32>; RANGES],
    ) -> Vec<SceneDraw> {
        let _zone = pill_core::profile_scope!("scene query: draws");
        let mut draws = Vec::with_capacity(self.scene.bin_count());
        let mut runs = Vec::new();
        for bin in self.scene.bins() {
            let ranges = slots_of(bin);
            if ranges.iter().all(Range::is_empty) {
                continue;
            }
            let Some(mesh) = gpu.mesh(bin.key.mesh) else {
                continue;
            };
            let built = gpu.material(bin.key.material);
            let Some(material) = built.or_else(|| gpu.default_material()) else {
                continue;
            };
            for slots in ranges {
                if slots.is_empty() {
                    continue;
                }
                if material.moves_vertices {
                    runs.clear();
                    runs.push(slots);
                } else {
                    find_visible_runs(self.scene.bounds(), frustum, slots, &mut runs);
                }
                for instances in runs.drain(..) {
                    add_draw(&mut draws, mesh, material, instances);
                }
            }
        }
        draws
    }

    /// The scene behind the draws, for work that needs more than one view of it.
    pub fn scene(&self) -> &SceneData {
        &self.scene
    }
}

/// Adds a run of instances, to the last draw when it continues that one.
fn add_draw(
    draws: &mut Vec<SceneDraw>,
    mesh: GpuMesh,
    material: GpuMaterial,
    instances: Range<u32>,
) {
    if let Some(last) = draws.last_mut() {
        if last.instances.end == instances.start && last.mesh == mesh && last.material == material {
            last.instances.end = instances.end;
            return;
        }
    }
    draws.push(SceneDraw {
        mesh,
        material,
        instances,
    });
}
