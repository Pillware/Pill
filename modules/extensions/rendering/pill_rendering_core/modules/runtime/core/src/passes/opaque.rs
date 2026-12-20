//! # Responsibilities
//! - Draws the scene's meshes, lit by the engine's PBR shaders.

// External crates
use pill_renderer_api::error::Result;
use pill_renderer_api::gpu::{
    engine_shader, ClusteredLights, PipelineId, PreparedLight, RenderPipelineDescriptor,
    ShaderFile, SunShadowMap,
};
use pill_renderer_api::pass::{FrameContext, InitContext, Pass, PassIo, QueryHandle, Target};
use pill_renderer_api::CullMode;

// Current crate
use super::{ClusterLightsOutputs, SunShadowOutputs};
use crate::queries::SceneQuery;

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

/// What the pass reads.
pub struct OpaqueInputs {
    pub scene: QueryHandle<SceneQuery>,
    pub sun_shadow: Option<SunShadowOutputs>,
    pub lamps: Option<ClusterLightsOutputs>,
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

/// What the pass holds on the GPU.
pub struct OpaqueGpu {
    solid: PipelineId,
    cutout: PipelineId,
}

impl Pass for OpaquePass {
    type Gpu = OpaqueGpu;

    fn io(&self, io: &mut PassIo) {
        io.query(self.inputs.scene);
        if let Some(sun_shadow) = self.inputs.sun_shadow {
            io.read(sun_shadow.map);
            io.read(sun_shadow.values);
        }
        if let Some(lamps) = self.inputs.lamps {
            for buffer in [lamps.grid, lamps.lamps, lamps.cells, lamps.indices] {
                io.read(buffer);
            }
        }
        io.write(self.outputs.color);
        io.write(self.outputs.depth);
    }

    fn init(&self, ctx: &mut InitContext<'_>) -> Result<OpaqueGpu> {
        let cutout = RenderPipelineDescriptor {
            cull: CullMode::None,
            ..RenderPipelineDescriptor::meshes(CUTOUT_SHADER, ctx.format(self.outputs.color)?)
        };
        Ok(OpaqueGpu {
            solid: ctx.mesh_pipeline(SHADER, self.outputs.color, self.outputs.depth)?,
            cutout: ctx.gpu.create_render_pipeline(&cutout)?,
        })
    }

    fn draw(&mut self, gpu: &mut OpaqueGpu, frame: &mut FrameContext<'_>) -> Result<()> {
        let draws = frame
            .query(self.inputs.scene)?
            .draws(frame.gpu, &frame.view());
        let instances = frame.query_gpu(self.inputs.scene)?.id;
        let pipelines = [(&SHADER, gpu.solid), (&CUTOUT_SHADER, gpu.cutout)]
            .map(|(shader, pipeline)| (frame.gpu.shader_key(shader), pipeline));
        let light = self.prepared_light(frame)?;
        frame.gpu.light_meshes(&light)?;

        let mut pass = frame.begin_render_pass("opaque", self.outputs.color, self.outputs.depth)?;
        pass.set_vertex_buffer(1, instances);
        let mut bound = None;
        for draw in &draws {
            let shader = draw.material.shader;
            let found = pipelines
                .iter()
                .find(|(key, _)| shader.is_some() && *key == shader);
            // Another shader's values and textures do not fit these two.
            let Some((_, pipeline)) = found else {
                continue;
            };
            if bound.replace(*pipeline) != Some(*pipeline) {
                pass.set_pipeline(*pipeline);
            }
            pass.set_material(&draw.material);
            pass.draw_mesh(&draw.mesh, draw.instances.clone());
        }
        Ok(())
    }
}

impl OpaquePass {
    /// What the passes before this one prepared for its shaders.
    fn prepared_light(&self, frame: &FrameContext<'_>) -> Result<PreparedLight> {
        let mut light = PreparedLight::default();
        if let Some(sun_shadow) = self.inputs.sun_shadow {
            light.sun_shadow = Some(SunShadowMap {
                values: frame.buffer(sun_shadow.values)?,
                map: frame.texture(sun_shadow.map)?,
            });
        }
        if let Some(lamps) = self.inputs.lamps {
            light.clusters = Some(ClusteredLights {
                grid: frame.buffer(lamps.grid)?,
                lights: frame.buffer(lamps.lamps)?,
                cells: frame.buffer(lamps.cells)?,
                indices: frame.buffer(lamps.indices)?,
            });
        }
        Ok(light)
    }
}
