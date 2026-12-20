//! # Responsibilities
//! - Smooths the stairs along edges in the finished picture.

// External crates
use pill_renderer_api::error::Result;
use pill_renderer_api::gpu::{
    engine_shader, BindGroupId, PipelineId, SamplerDescriptor, ShaderFile,
};
use pill_renderer_api::pass::{FrameContext, InitContext, Pass, PassIo, Target};

// Current crate
use super::value;

const SHADER: ShaderFile = engine_shader(
    "shaders/post_processing/fullscreen_vertex.hlsl",
    "shaders/post_processing/fxaa_fragment.hlsl",
);

/// What the pass reads.
pub struct FxaaInputs {
    pub ldr: Target,
}

/// What the pass writes.
pub struct FxaaOutputs {
    pub smooth: Target,
}

/// `subpixel` is how much details smaller than a pixel are softened, from 0 to 1. An edge counts
/// from a difference of `edge_threshold` of the brightness around it, and of `dark_threshold`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FxaaSettings {
    pub subpixel: f32,
    pub edge_threshold: f32,
    pub dark_threshold: f32,
}

impl Default for FxaaSettings {
    fn default() -> Self {
        Self {
            subpixel: 1.0,
            edge_threshold: 0.063,
            dark_threshold: 0.0312,
        }
    }
}

/// Smooths edges.
pub struct FxaaPass {
    pub inputs: FxaaInputs,
    pub outputs: FxaaOutputs,
    pub settings: FxaaSettings,
}

/// What the pass holds on the GPU.
pub struct FxaaGpu {
    pipeline: PipelineId,
    values: BindGroupId,
    textures: BindGroupId,
}

impl Pass for FxaaPass {
    type Gpu = FxaaGpu;

    fn io(&self, io: &mut PassIo) {
        io.read(self.inputs.ldr);
        io.write(self.outputs.smooth);
    }

    fn init(&self, ctx: &mut InitContext<'_>) -> Result<FxaaGpu> {
        let FxaaSettings {
            subpixel,
            edge_threshold,
            dark_threshold,
        } = self.settings;
        let pipeline = ctx.fullscreen_pipeline(SHADER, self.outputs.smooth)?;
        let ldr = ctx.texture(self.inputs.ldr)?;
        let (width, height) = ctx.size(self.inputs.ldr)?;
        let sampler = ctx.gpu.create_sampler(SamplerDescriptor::default())?;
        Ok(FxaaGpu {
            pipeline,
            values: ctx.values(
                pipeline,
                &[
                    [1.0 / width as f32, 1.0 / height as f32, 0.0, 0.0],
                    value(subpixel),
                    value(edge_threshold),
                    value(dark_threshold),
                ],
            )?,
            textures: ctx.textures(pipeline, &[(ldr, sampler)])?,
        })
    }

    fn draw(&mut self, gpu: &mut FxaaGpu, frame: &mut FrameContext<'_>) -> Result<()> {
        frame.draw_fullscreen(
            "fxaa",
            self.outputs.smooth,
            gpu.pipeline,
            gpu.values,
            gpu.textures,
        )
    }
}
