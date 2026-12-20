//! # Responsibilities
//! - Draws the meshes that show what is behind them over the finished rest.

// External crates
use pill_renderer_api::error::Result;
use pill_renderer_api::gpu::{
    engine_shader, Blend, PipelineId, PreparedLight, RenderPipelineDescriptor, ShaderFile,
};
use pill_renderer_api::pass::{FrameContext, InitContext, Pass, PassIo, QueryHandle, Target};
use pill_renderer_api::CullMode;

// Current crate
use super::SceneLight;
use crate::queries::SceneQuery;

const SHADER: ShaderFile = engine_shader(
    "shaders/common_shaders/default_vertex.hlsl",
    "shaders/pbr_pipeline/pbr_translucent_fragment.hlsl",
);

/// What the pass reads.
pub struct TranslucentInputs {
    pub scene: QueryHandle<SceneQuery>,
    pub light: SceneLight,
}

/// What the pass writes: it draws over both.
pub struct TranslucentOutputs {
    pub color: Target,
    pub depth: Target,
}

/// Draws the scene's translucent meshes, the farthest first. They throw no shadow, and get the
/// light of the sky wherever they are.
pub struct TranslucentPass {
    pub inputs: TranslucentInputs,
    pub outputs: TranslucentOutputs,
}

/// What the pass holds on the GPU.
pub struct TranslucentGpu {
    pipeline: PipelineId,
}

impl Pass for TranslucentPass {
    type Gpu = TranslucentGpu;

    fn io(&self, io: &mut PassIo) {
        io.query(self.inputs.scene);
        self.inputs.light.io(io);
        io.write(self.outputs.color);
        io.write(self.outputs.depth);
    }

    fn init(&self, ctx: &mut InitContext<'_>) -> Result<TranslucentGpu> {
        let pipeline = RenderPipelineDescriptor {
            cull: CullMode::None,
            blend: Blend::Premultiplied,
            ..RenderPipelineDescriptor::meshes(SHADER, ctx.format(self.outputs.color)?)
        };
        Ok(TranslucentGpu {
            pipeline: ctx.gpu.create_render_pipeline(&pipeline)?,
        })
    }

    fn draw(&mut self, gpu: &mut TranslucentGpu, frame: &mut FrameContext<'_>) -> Result<()> {
        let scene = frame.query(self.inputs.scene)?;
        let shader = frame.gpu.shader_key(&SHADER);
        let draws = scene.draws_far_to_near(frame.gpu, &frame.view(), shader);
        if draws.is_empty() {
            return Ok(());
        }
        let instances = frame.query_gpu(self.inputs.scene)?.id;
        let light = PreparedLight {
            without_pixel_light: true,
            ..self.inputs.light.prepared(frame)?
        };
        frame.gpu.light_meshes(&light)?;

        let (color, depth) = (self.outputs.color, self.outputs.depth);
        let mut pass = frame.begin_render_pass("translucent", color, depth)?;
        pass.set_vertex_buffer(1, instances);
        pass.set_pipeline(gpu.pipeline);
        for draw in &draws {
            pass.set_material(&draw.material);
            pass.draw_mesh(&draw.mesh, draw.instances.clone());
        }
        Ok(())
    }
}
