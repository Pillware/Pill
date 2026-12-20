//! # Responsibilities
//! - Shows the probes of the global illumination as balls, to see what each of them knows.

// External crates
use pill_renderer_api::error::Result;
use pill_renderer_api::gpu::{
    engine_shader, BindGroupId, Binding, DepthUse, PipelineId, RenderPipelineDescriptor, ShaderFile,
};
use pill_renderer_api::pass::{FrameContext, InitContext, Pass, PassIo, Target};

// Current crate
use super::ProbeBuffers;

const SHADER: ShaderFile = engine_shader(
    "shaders/global_illumination/probe_view_vertex.hlsl",
    "shaders/global_illumination/probe_view_fragment.hlsl",
);

/// What the pass reads.
pub struct ProbeViewInputs {
    pub probes: ProbeBuffers,
    pub depth: Target,
}

/// What the pass writes.
pub struct ProbeViewOutputs {
    pub color: Target,
}

/// Draws a ball in the light of each probe, and a purple one where a probe knows nothing yet.
pub struct ProbeViewPass {
    pub inputs: ProbeViewInputs,
    pub outputs: ProbeViewOutputs,
}

/// What the pass holds on the GPU.
pub struct ProbeViewGpu {
    pipeline: PipelineId,
    bindings: [BindGroupId; 2],
}

impl Pass for ProbeViewPass {
    type Gpu = ProbeViewGpu;

    fn io(&self, io: &mut PassIo) {
        io.read(self.inputs.probes.values);
        io.read(self.inputs.probes.probes);
        io.read(self.inputs.depth);
        io.write(self.outputs.color);
    }

    fn init(&self, ctx: &mut InitContext<'_>) -> Result<ProbeViewGpu> {
        let format = ctx.format(self.outputs.color)?;
        let pipeline = ctx.gpu.create_render_pipeline(&RenderPipelineDescriptor {
            depth: DepthUse::Test,
            ..RenderPipelineDescriptor::fullscreen(SHADER, format)
        })?;
        let values = Binding::Buffer(ctx.buffer(self.inputs.probes.values)?);
        let probes = Binding::Buffer(ctx.buffer(self.inputs.probes.probes)?);
        Ok(ProbeViewGpu {
            pipeline,
            bindings: [
                ctx.gpu.create_bind_group(pipeline, 2, &[values])?,
                ctx.gpu.create_bind_group(pipeline, 3, &[probes])?,
            ],
        })
    }

    fn draw(&mut self, gpu: &mut ProbeViewGpu, frame: &mut FrameContext<'_>) -> Result<()> {
        let depth = Some(self.inputs.depth);
        let mut pass = frame.begin_fullscreen_pass("probe view", self.outputs.color, depth)?;
        pass.set_pipeline(gpu.pipeline);
        pass.set_bind_group(2, gpu.bindings[0]);
        pass.set_bind_group(3, gpu.bindings[1]);
        pass.draw(0..6, 0..self.inputs.probes.count);
        Ok(())
    }
}
