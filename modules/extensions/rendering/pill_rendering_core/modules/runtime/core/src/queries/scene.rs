//! # Responsibilities
//! - Keeps every drawable of the World, and updates only what the World changed.

// Standard library
use std::ops::Range;

// External crates
use glam::Vec3;
use pill_engine::{AssetManager, World};
use pill_renderer_api::error::Result;
use pill_renderer_api::gpu::{Gpu, GpuMaterial, GpuMesh};
use pill_renderer_api::pass::{UploadContext, View, WorldQuery};
use pill_renderer_api::AssetKey;

// Current crate
use super::InstanceBuffer;
use crate::scene::check::SceneCheck;
use crate::scene::visibility::{find_visible_runs, ViewFrustum};
use crate::scene::{Bin, Part, SceneData};

/// How many matrices the instance buffer grows by, so a growing scene replaces it rarely.
const INSTANCE_GROWTH_STEP: u32 = 10_000;

/// One draw: a mesh, its material and the instances that share both. `versions` change with what
/// the mesh and the material hold, which can change under the same ids.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SceneDraw {
    pub mesh: GpuMesh,
    pub material: GpuMaterial,
    pub versions: [Option<u64>; 2],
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
        self.draws_of(gpu, Some(frustum), |bin| self.scene.bin_slots(bin))
    }

    /// Every draw of one part of the scene, wherever it is.
    pub fn draws_of_part(&self, gpu: &dyn Gpu, part: Part) -> Vec<SceneDraw> {
        self.draws_of(gpu, None, |bin| {
            [self.scene.bin_slots(bin)[part as usize].clone()]
        })
    }

    /// The draws a view can see of drawables that moved in the last few frames.
    pub fn moving_draws(&self, gpu: &dyn Gpu, view: &View) -> Vec<SceneDraw> {
        self.draws_of(gpu, Some(&ViewFrustum::of_view(view)), |bin| {
            let [_, dynamic] = self.scene.bin_slots(bin);
            [dynamic]
        })
    }

    /// The draws a view can see in materials of one shader, each of one drawable, farthest first.
    pub fn draws_far_to_near(
        &self,
        gpu: &dyn Gpu,
        view: &View,
        shader: Option<AssetKey>,
    ) -> Vec<SceneDraw> {
        let Some(shader) = shader else {
            return Vec::new();
        };
        let mut draws = self.draws_of(gpu, Some(&ViewFrustum::of_view(view)), |bin| {
            match bin.key.shader == shader {
                true => self.scene.bin_slots(bin),
                false => [0..0, 0..0],
            }
        });
        // Until its own material is built a mesh is drawn with another, of another shader.
        draws.retain(|draw| draw.material.shader == Some(shader));
        let eye = Vec3::from(view.transform.translation);
        let distance = |slot: u32| self.scene.bounds()[slot as usize].center().distance(eye);
        let of_one = |draw: SceneDraw| {
            let slots = draw.instances.clone();
            slots.map(move |slot| SceneDraw {
                instances: slot..slot + 1,
                ..draw.clone()
            })
        };
        let mut draws: Vec<_> = draws.into_iter().flat_map(of_one).collect();
        draws.sort_by(|one, other| {
            distance(other.instances.start).total_cmp(&distance(one.instances.start))
        });
        draws
    }

    fn draws_of<const RANGES: usize>(
        &self,
        gpu: &dyn Gpu,
        frustum: Option<&ViewFrustum>,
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
                match frustum {
                    Some(frustum) if !material.moves_vertices => {
                        find_visible_runs(self.scene.bounds(), frustum, slots, &mut runs);
                    }
                    _ => {
                        runs.clear();
                        runs.push(slots);
                    }
                }
                for instances in runs.drain(..) {
                    let draw = SceneDraw {
                        mesh,
                        material,
                        versions: [bin.mesh_version, bin.material_version],
                        instances,
                    };
                    add_draw(&mut draws, draw);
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
fn add_draw(draws: &mut Vec<SceneDraw>, draw: SceneDraw) {
    if let Some(last) = draws.last_mut() {
        let is_next = last.instances.end == draw.instances.start;
        if is_next && last.mesh == draw.mesh && last.material == draw.material {
            last.instances.end = draw.instances.end;
            return;
        }
    }
    draws.push(draw);
}
