//! # Responsibilities
//! - Draws the scene's meshes, lit by the engine's PBR shader.

// External crates
use pill_renderer_api::error::Result;
use pill_renderer_api::gpu::{engine_shader, PipelineId, ShaderFile};
use pill_renderer_api::pass::{FrameContext, InitContext, Pass, PassIo, QueryHandle, Target};

// Current crate
use crate::queries::SceneQuery;

const SHADER: ShaderFile = engine_shader(
    "shaders/common_shaders/default_vertex.hlsl",
    "shaders/pbr_pipeline/pbr_fragment.hlsl",
);

/// What the pass reads.
pub struct OpaqueInputs {
    pub scene: QueryHandle<SceneQuery>,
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
    pipeline: PipelineId,
}

impl Pass for OpaquePass {
    type Gpu = OpaqueGpu;

    fn io(&self, io: &mut PassIo) {
        io.query(self.inputs.scene);
        io.write(self.outputs.color);
        io.write(self.outputs.depth);
    }

    fn init(&self, ctx: &mut InitContext<'_>) -> Result<OpaqueGpu> {
        Ok(OpaqueGpu {
            pipeline: ctx.mesh_pipeline(SHADER, self.outputs.color, self.outputs.depth)?,
        })
    }

    fn draw(&mut self, gpu: &mut OpaqueGpu, frame: &mut FrameContext<'_>) -> Result<()> {
        let draws = frame
            .query(self.inputs.scene)?
            .draws(frame.gpu, &frame.view());
        let instances = frame.query_gpu(self.inputs.scene)?.id;
        let Some(shader) = frame.gpu.shader_key(&SHADER) else {
            return Ok(());
        };

        let mut pass = frame.begin_render_pass("opaque", self.outputs.color, self.outputs.depth)?;
        pass.set_pipeline(gpu.pipeline);
        pass.set_vertex_buffer(1, instances);
        for draw in &draws {
            // Another shader's values and textures do not fit this one.
            if draw.material.shader == Some(shader) {
                pass.set_material(&draw.material);
                pass.draw_mesh(&draw.mesh, draw.instances.clone());
            }
        }
        Ok(())
    }
}
