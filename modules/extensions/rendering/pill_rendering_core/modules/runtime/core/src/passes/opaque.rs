//! # Responsibilities
//! - Draws the scene's meshes, lit by the engine's PBR shaders.

// External crates
use pill_renderer_api::error::Result;
use pill_renderer_api::gpu::{
    engine_shader, AssetFile, Bindings, ClusteredLights, Gpu, LampShadowMaps, PipelineId,
    PreparedLight, RenderPass, RenderPipelineDescriptor, ShaderFile, SunShadowMap, FRAGMENT_ENTRY,
};
use pill_renderer_api::pass::{FrameContext, InitContext, Pass, PassIo, QueryHandle, Target};
use pill_renderer_api::{AssetKey, CullMode};

// Current crate
use super::{
    AmbientOcclusionOutputs, ClusterLightsOutputs, GlobalIlluminationOutputs, LampShadowOutputs,
    SunShadowOutputs,
};
use crate::queries::{SceneDraw, SceneQuery};

/// Draws a solid material.
pub(super) const SHADER: ShaderFile = engine_shader(
    "shaders/common_shaders/default_vertex.hlsl",
    "shaders/pbr_pipeline/pbr_fragment.hlsl",
);
/// For materials with holes or two sides.
pub(super) const CUTOUT_SHADER: ShaderFile = engine_shader(
    "shaders/common_shaders/default_vertex.hlsl",
    "shaders/pbr_pipeline/pbr_cutout_fragment.hlsl",
);

/// Both shaders without the shadows of lamps: code that slows every pixel even where it never runs.
const ENTRY_WITHOUT_LAMP_SHADOWS: &str = "fs_without_lamp_shadows";

/// What the passes before prepared of the scene's lights, for meshes anywhere in it.
#[derive(Clone, Copy, Default)]
pub struct SceneLight {
    pub sun_shadow: Option<SunShadowOutputs>,
    pub lamps: Option<ClusterLightsOutputs>,
    pub lamp_shadows: Option<LampShadowOutputs>,
}

/// What the pass reads.
pub struct OpaqueInputs {
    pub scene: QueryHandle<SceneQuery>,
    pub light: SceneLight,
    pub occlusion: Option<AmbientOcclusionOutputs>,
    pub global_illumination: Option<GlobalIlluminationOutputs>,
    /// A [`super::ReflectionsPass`] adds the light of the sky that surfaces mirror.
    pub reflections_follow: bool,
}

impl OpaqueInputs {
    /// Meshes under directional and ambient light alone.
    pub fn new(scene: QueryHandle<SceneQuery>) -> Self {
        Self {
            scene,
            light: SceneLight::default(),
            occlusion: None,
            global_illumination: None,
            reflections_follow: false,
        }
    }

    /// Declares what a pass with these inputs reads.
    pub(super) fn io(&self, io: &mut PassIo) {
        io.query(self.scene);
        self.light.io(io);
        if let Some(occlusion) = self.occlusion {
            io.read(occlusion.openness);
        }
        if let Some(global_illumination) = self.global_illumination {
            io.read(global_illumination.light);
        }
    }
}

/// What the pass writes.
pub struct OpaqueOutputs {
    pub color: Target,
    pub depth: Target,
}

/// Draws the scene's meshes.
pub struct OpaquePass {
    pub inputs: OpaqueInputs,
    pub outputs: OpaqueOutputs,
}

/// The pipelines for solid materials and for cutout materials.
pub type MaterialPipelines = [PipelineId; 2];

/// What the pass holds on the GPU.
pub struct OpaqueGpu {
    without_lamp_shadows: MaterialPipelines,
    with_lamp_shadows: Option<MaterialPipelines>,
}

impl Pass for OpaquePass {
    type Gpu = OpaqueGpu;

    fn io(&self, io: &mut PassIo) {
        self.inputs.io(io);
        io.write(self.outputs.color);
        io.write(self.outputs.depth);
    }

    fn init(&self, ctx: &mut InitContext<'_>) -> Result<OpaqueGpu> {
        let format = ctx.format(self.outputs.color)?;
        let mut pipelines = |entry| -> Result<MaterialPipelines> {
            let mut pipeline = |material: ShaderFile, cull| {
                let shader = ShaderFile {
                    fragment_entry: entry,
                    ..material
                };
                ctx.gpu.create_render_pipeline(&RenderPipelineDescriptor {
                    cull,
                    ..RenderPipelineDescriptor::meshes(shader, format)
                })
            };
            Ok([
                pipeline(SHADER, CullMode::Back)?,
                pipeline(CUTOUT_SHADER, CullMode::None)?,
            ])
        };
        let lamp_shadows = self.inputs.light.lamp_shadows;
        Ok(OpaqueGpu {
            without_lamp_shadows: pipelines(ENTRY_WITHOUT_LAMP_SHADOWS)?,
            with_lamp_shadows: lamp_shadows
                .map(|_| pipelines(FRAGMENT_ENTRY))
                .transpose()?,
        })
    }

    fn draw(&mut self, gpu: &mut OpaqueGpu, frame: &mut FrameContext<'_>) -> Result<()> {
        let lamps = match self.inputs.light.lamp_shadows {
            Some(shadows) => frame.query(shadows.lamps)?.lamps(),
            None => &[],
        };
        let pipelines = gpu
            .with_lamp_shadows
            .filter(|_| lamps.iter().any(|lamp| lamp.casts_shadows))
            .unwrap_or(gpu.without_lamp_shadows);
        let pipelines = pipelines_by_shader(frame.gpu, pipelines);
        draw_scene(frame, "opaque", &self.inputs, &self.outputs, &pipelines)
    }
}

/// The pipelines of a pass that draws the same materials with a fragment file of its own, which
/// has an entry point for each kind.
pub(super) fn material_pipelines(
    gpu: &mut dyn Gpu,
    fragment: &'static str,
    entries: [&'static str; 2],
    descriptor: impl Fn(ShaderFile, Bindings) -> RenderPipelineDescriptor,
) -> Result<MaterialPipelines> {
    let mut pipeline = |entry, material: ShaderFile, cull| {
        let shader = ShaderFile {
            fragment: AssetFile::engine(fragment),
            fragment_entry: entry,
            ..SHADER
        };
        let materials = Bindings::MaterialOf(material.fragment);
        gpu.create_render_pipeline(&RenderPipelineDescriptor {
            cull,
            ..descriptor(shader, materials)
        })
    };
    let [solid, cutout] = entries;
    Ok([
        pipeline(solid, SHADER, CullMode::Back)?,
        pipeline(cutout, CUTOUT_SHADER, CullMode::None)?,
    ])
}

/// Draws the meshes the camera sees, under all the light that `inputs` names.
pub(super) fn draw_scene(
    frame: &mut FrameContext<'_>,
    label: &str,
    inputs: &OpaqueInputs,
    outputs: &OpaqueOutputs,
    pipelines: &[(Option<AssetKey>, PipelineId)],
) -> Result<()> {
    let view = frame.view();
    let draws = frame.query(inputs.scene)?.draws(frame.gpu, &view);
    let instances = frame.query_gpu(inputs.scene)?.id;
    let mut light = PreparedLight {
        reflections_follow: inputs.reflections_follow,
        ..inputs.light.prepared(frame)?
    };
    if let Some(occlusion) = inputs.occlusion {
        light.occlusion = Some(frame.buffer(occlusion.openness)?);
    }
    if let Some(global_illumination) = inputs.global_illumination {
        light.indirect = Some(frame.buffer(global_illumination.light)?);
    }
    frame.gpu.light_meshes(&light)?;

    let mut pass = frame.begin_render_pass(label, outputs.color, outputs.depth)?;
    pass.set_vertex_buffer(1, instances);
    draw_lit_meshes(pass.as_mut(), &draws, pipelines);
    Ok(())
}

/// The pipeline for each of the two shaders whose materials [`draw_lit_meshes`] can draw.
pub(super) fn pipelines_by_shader(
    gpu: &dyn Gpu,
    [solid, cutout]: MaterialPipelines,
) -> [(Option<AssetKey>, PipelineId); 2] {
    [(&SHADER, solid), (&CUTOUT_SHADER, cutout)]
        .map(|(shader, pipeline)| (gpu.shader_key(shader), pipeline))
}

/// Draws each mesh with the pipeline of its material's shader, and leaves out those of other
/// shaders: their values and textures do not fit.
pub(super) fn draw_lit_meshes(
    pass: &mut dyn RenderPass,
    draws: &[SceneDraw],
    pipelines: &[(Option<AssetKey>, PipelineId)],
) {
    for draw in draws {
        let shader = draw.material.shader;
        let found = pipelines
            .iter()
            .find(|(key, _)| shader.is_some() && *key == shader);
        let Some((_, pipeline)) = found else {
            continue;
        };
        pass.set_pipeline(*pipeline);
        pass.set_material(&draw.material);
        pass.draw_mesh(&draw.mesh, draw.instances.clone());
    }
}

impl SceneLight {
    /// Declares what a pass with this light reads.
    pub fn io(&self, io: &mut PassIo) {
        if let Some(sun_shadow) = self.sun_shadow {
            io.read(sun_shadow.map);
            io.read(sun_shadow.values);
        }
        if let Some(lamps) = self.lamps {
            for buffer in [lamps.grid, lamps.lamps, lamps.cells, lamps.indices] {
                io.read(buffer);
            }
        }
        if let Some(shadows) = self.lamp_shadows {
            io.query(shadows.lamps);
            io.read(shadows.atlas);
            io.read(shadows.values);
        }
    }

    /// The light as [`Gpu::light_meshes`] takes it.
    pub fn prepared(&self, frame: &FrameContext<'_>) -> Result<PreparedLight> {
        let mut light = PreparedLight::default();
        if let Some(sun_shadow) = self.sun_shadow {
            light.sun_shadow = Some(SunShadowMap {
                values: frame.buffer(sun_shadow.values)?,
                map: frame.texture(sun_shadow.map)?,
            });
        }
        if let Some(lamps) = self.lamps {
            light.clusters = Some(ClusteredLights {
                grid: frame.buffer(lamps.grid)?,
                lights: frame.buffer(lamps.lamps)?,
                cells: frame.buffer(lamps.cells)?,
                indices: frame.buffer(lamps.indices)?,
            });
        }
        if let Some(shadows) = self.lamp_shadows {
            light.lamp_shadows = Some(LampShadowMaps {
                values: frame.buffer(shadows.values)?,
                atlas: frame.texture(shadows.atlas)?,
            });
        }
        Ok(light)
    }
}
