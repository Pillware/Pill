//! # Responsibilities
//! - Draws the meshes that throw shadows into tiles of an atlas, for every pass with shadow maps.

// External crates
use glam::{Mat4, Quat, Vec3};
use pill_renderer_api::error::Result;
use pill_renderer_api::gpu::{
    engine_shader, BindGroupId, Bindings, BufferId, BufferUsage, DepthAttachment, DepthBias,
    DepthUse, Gpu, PipelineId, RenderPass, RenderPassDescriptor, RenderPipelineDescriptor,
    ShaderFile, TextureFormat, TextureId, VertexInput,
};
use pill_renderer_api::{CullMode, RenderViewport};

// Current crate
use super::opaque::{self, MaterialPipelines};
use crate::camera::CameraParameters;
use crate::queries::{SceneDraw, SceneQuery};
use crate::scene::visibility::{find_visible_runs, ViewFrustum};
use crate::scene::{Aabb, ModelRows, Part};

/// A solid mesh as a light sees it.
const CASTER: ShaderFile = engine_shader(
    "shaders/sun_shadow/caster_vertex.hlsl",
    "shaders/sun_shadow/caster_fragment.hlsl",
);
/// [`CASTER`] for a mesh with holes.
const CUTOUT_CASTER: ShaderFile = engine_shader(
    "shaders/sun_shadow/cutout_caster_vertex.hlsl",
    "shaders/sun_shadow/cutout_caster_fragment.hlsl",
);
const EMPTY_TILE: ShaderFile = engine_shader(
    "shaders/lamp_shadow/empty_tile_vertex.hlsl",
    "shaders/sun_shadow/caster_fragment.hlsl",
);

/// One tile to draw: what one of the views sees of these parts of the scene.
pub(super) struct TileDraw {
    pub viewport: RenderViewport,
    pub view: usize,
    pub parts: &'static [Part],
}

/// What one render pass draws into an atlas. The tiles it leaves out stay as they are.
pub(super) struct Tiles<'a> {
    pub label: &'a str,
    pub atlas: TextureId,
    pub instances: BufferId,
    pub views: &'a [Mat4],
    pub draws: &'a [TileDraw],
}

/// Draws tiles of one atlas.
pub(super) struct TilePainter {
    casters: MaterialPipelines,
    empty: PipelineId,
    cameras: Vec<(BufferId, BindGroupId)>,
}

impl TilePainter {
    /// Builds the pipelines for an atlas of this format.
    pub(super) fn new(
        gpu: &mut dyn Gpu,
        format: TextureFormat,
        depth_bias: DepthBias,
        clamp_depth: bool,
    ) -> Result<Self> {
        let materials = Bindings::MaterialOf(opaque::CUTOUT_SHADER.fragment);
        let mut casters = |shader, bindings, cull| {
            gpu.create_render_pipeline(&RenderPipelineDescriptor {
                depth_bias,
                clamp_depth,
                cull,
                ..RenderPipelineDescriptor::depth_only(shader, bindings, format)
            })
        };
        let casters = [
            casters(CASTER, Bindings::Pass, CullMode::Back)?,
            casters(CUTOUT_CASTER, materials, CullMode::None)?,
        ];
        let empty = gpu.create_render_pipeline(&RenderPipelineDescriptor {
            vertex_input: VertexInput::Fullscreen,
            depth: DepthUse::Overwrite,
            cull: CullMode::None,
            ..RenderPipelineDescriptor::depth_only(EMPTY_TILE, Bindings::Pass, format)
        })?;
        Ok(Self {
            casters,
            empty,
            cameras: Vec::new(),
        })
    }

    /// Empties each tile and draws the casters its view can see, those that stand still first.
    pub(super) fn draw(
        &mut self,
        gpu: &mut dyn Gpu,
        tiles: &Tiles<'_>,
        casters: [&Casters<'_>; 2],
    ) -> Result<()> {
        self.write_cameras(gpu, tiles.views)?;
        let mut pass = gpu.begin_render_pass(&RenderPassDescriptor {
            label: tiles.label,
            color: &[],
            depth: Some(DepthAttachment {
                texture: tiles.atlas,
                clear: false,
            }),
            viewport: None,
            scissor: None,
        })?;
        pass.set_vertex_buffer(1, tiles.instances);
        for draw in tiles.draws {
            pass.set_viewport(draw.viewport);
            pass.set_pipeline(self.empty);
            pass.draw(0..3, 0..1);
            pass.set_bind_group(1, self.cameras[draw.view].1);
            let frustum = ViewFrustum::from_view_projection(&tiles.views[draw.view]);
            for part in draw.parts {
                let casters = casters[*part as usize];
                casters.draw_in(pass.as_mut(), &frustum.without_near_plane(), self.casters);
            }
        }
        Ok(())
    }

    /// Has one camera hold each view, and makes those there are not yet.
    fn write_cameras(&mut self, gpu: &mut dyn Gpu, views: &[Mat4]) -> Result<()> {
        while self.cameras.len() < views.len() {
            let size = size_of::<CameraParameters>() as u64;
            let buffer = gpu.create_buffer("shadow tile camera", size, BufferUsage::Uniform)?;
            self.cameras.push((buffer, gpu.create_camera(buffer)?));
        }
        for (view, (buffer, _)) in views.iter().zip(&self.cameras) {
            let mut camera = CameraParameters::new();
            camera.update_from_matrices([0.0; 3], *view);
            gpu.write_buffer(*buffer, 0, bytemuck::bytes_of(&camera));
        }
        Ok(())
    }
}

/// The light view's up: -Z, turned as straight down turns to `direction`. A sun that crosses the
/// sky never flips it.
pub(super) fn light_up(direction: Vec3) -> Vec3 {
    Quat::from_rotation_arc(Vec3::NEG_Y, direction) * Vec3::NEG_Z
}

/// The solid and the cutout meshes of one part of the scene. Others throw no shadow.
pub(super) struct Casters<'a> {
    bounds: &'a [Aabb],
    matrices: &'a [ModelRows],
    solid: Vec<SceneDraw>,
    cutout: Vec<SceneDraw>,
}

impl<'a> Casters<'a> {
    /// No meshes at all.
    pub(super) fn none(scene: &'a SceneQuery) -> Self {
        Self {
            bounds: scene.scene().bounds(),
            matrices: scene.scene().matrices(),
            solid: Vec::new(),
            cutout: Vec::new(),
        }
    }

    /// Those of one part of the scene, wherever they are.
    pub(super) fn of_part(scene: &'a SceneQuery, gpu: &dyn Gpu, part: Part) -> Self {
        let mut casters = Self::none(scene);
        let [solid, cutout] =
            [&opaque::SHADER, &opaque::CUTOUT_SHADER].map(|shader| gpu.shader_key(shader));
        for draw in scene.draws_of_part(gpu, part) {
            match draw.material.shader {
                None => {}
                shader if shader == solid => casters.solid.push(draw),
                shader if shader == cutout => casters.cutout.push(draw),
                _ => {}
            }
        }
        casters
    }

    /// Whether nothing in that part throws a shadow.
    pub(super) fn is_empty(&self) -> bool {
        self.solid.is_empty() && self.cutout.is_empty()
    }

    /// Whether one of them can be in a frustum.
    pub(super) fn any_in(&self, frustum: &ViewFrustum) -> bool {
        let draws = self.solid.iter().chain(&self.cutout);
        let mut slots = draws.flat_map(|draw| draw.instances.clone());
        slots.any(|slot| frustum.intersects(&self.bounds[slot as usize]))
    }

    fn draw_in(
        &self,
        pass: &mut dyn RenderPass,
        frustum: &ViewFrustum,
        [solid, cutout]: MaterialPipelines,
    ) {
        let mut runs = Vec::new();
        for (pipeline, draws) in [(solid, &self.solid), (cutout, &self.cutout)] {
            pass.set_pipeline(pipeline);
            for draw in draws {
                find_visible_runs(self.bounds, frustum, draw.instances.clone(), &mut runs);
                if runs.is_empty() {
                    continue;
                }
                if pipeline == cutout {
                    pass.set_material(&draw.material);
                }
                for instances in runs.drain(..) {
                    pass.draw_mesh(&draw.mesh, instances);
                }
            }
        }
    }
}

/// A number for each mesh that stands still: equal numbers, equal shadows. `version` changes when
/// any of them does.
#[derive(Default)]
pub(super) struct CasterPrints {
    pub version: u64,
    pub casters: Vec<(Aabb, u64)>,
}

impl CasterPrints {
    /// Follows the scene. Costs little while nothing in `still` changes.
    pub(super) fn update(&mut self, scene: &SceneQuery, still: &Casters<'_>) {
        let draws = || {
            let solid = still.solid.iter().map(|draw| (draw, print_of_mesh(draw)));
            let cutout = still.cutout.iter().map(|draw| {
                let material = &draw.material;
                let groups = [material.values, material.textures];
                let [values, textures] =
                    groups.map(|group| group.map_or(0, |group| group.raw() + 1));
                let version = draw.versions[1].unwrap_or(0);
                (draw, mix(print_of_mesh(draw), [values, textures, version]))
            });
            solid.chain(cutout)
        };
        let version = draws().fold(
            mix(0, [scene.scene().static_changes()]),
            |version, (draw, print)| {
                let slots = [draw.instances.start, draw.instances.end].map(u64::from);
                mix(mix(version, [print]), slots)
            },
        );
        if version == self.version {
            return;
        }
        self.version = version;
        self.casters.clear();
        for (draw, print) in draws() {
            let casters = draw.instances.clone().map(|slot| {
                let matrix = still.matrices[slot as usize].as_flattened();
                let matrix = matrix.iter().map(|value| u64::from(value.to_bits()));
                (still.bounds[slot as usize], mix(print, matrix))
            });
            self.casters.extend(casters);
        }
    }

    /// One number for all that stands still in a frustum, in whatever order.
    pub(super) fn print_of(&self, frustum: &ViewFrustum) -> u64 {
        let inside = self
            .casters
            .iter()
            .filter(|(bounds, _)| frustum.intersects(bounds));
        inside.fold(0, |sum, (_, print)| sum.wrapping_add(*print))
    }
}

fn print_of_mesh(draw: &SceneDraw) -> u64 {
    let version = draw.versions[0].unwrap_or(0);
    let mesh = &draw.mesh;
    mix(1, [mesh.vertices.raw(), mesh.indices.raw(), version])
}

/// Stirs words into a number, each with the last step of splitmix64.
pub(super) fn mix(start: u64, words: impl IntoIterator<Item = u64>) -> u64 {
    words.into_iter().fold(start, |number, word| {
        let mut value = (number ^ word).wrapping_add(0x9E37_79B9_7F4A_7C15);
        value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        value ^ (value >> 31)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn light_up_is_at_a_right_angle_and_steady_near_the_zenith() {
        for direction in [Vec3::NEG_Y, Vec3::X, Vec3::new(0.3, -0.9, 0.3).normalize()] {
            assert!(light_up(direction).dot(direction).abs() < 1e-5);
        }
        let near_zenith = |angle: f32| light_up(Vec3::new(angle.sin(), -angle.cos(), 0.0));
        assert!(near_zenith(-1e-3).abs_diff_eq(near_zenith(1e-3), 1e-2));
    }
}
