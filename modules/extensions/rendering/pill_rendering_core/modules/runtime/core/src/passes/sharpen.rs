//! # Responsibilities
//! - Sharpens the finished picture, less where it is close to black or white.

// External crates
use pill_renderer_api::error::Result;
use pill_renderer_api::gpu::{engine_shader, BindGroupId, Binding, PipelineId, ShaderFile};
use pill_renderer_api::pass::{FrameContext, InitContext, Pass, PassIo, Target};

// Current crate
use super::value;

const SHADER: ShaderFile = engine_shader(
    "shaders/post_processing/fullscreen_vertex.hlsl",
    "shaders/post_processing/sharpen_fragment.hlsl",
);

/// What the pass reads.
pub struct SharpenInputs {
    pub ldr: Target,
}

/// What the pass writes.
pub struct SharpenOutputs {
    pub sharp: Target,
}

/// `strength` runs from 0 to 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SharpenSettings {
    pub strength: f32,
}

impl Default for SharpenSettings {
    fn default() -> Self {
        Self { strength: 0.5 }
    }
}

/// Sharpens the picture.
pub struct SharpenPass {
    pub inputs: SharpenInputs,
    pub outputs: SharpenOutputs,
    pub settings: SharpenSettings,
}

/// What the pass holds on the GPU.
pub struct SharpenGpu {
    pipeline: PipelineId,
    values: BindGroupId,
    textures: BindGroupId,
}

impl Pass for SharpenPass {
    type Gpu = SharpenGpu;

    fn io(&self, io: &mut PassIo) {
        io.read(self.inputs.ldr);
        io.write(self.outputs.sharp);
    }

    fn init(&self, ctx: &mut InitContext<'_>) -> Result<SharpenGpu> {
        let pipeline = ctx.fullscreen_pipeline(SHADER, self.outputs.sharp)?;
        let ldr = Binding::Texture(ctx.texture(self.inputs.ldr)?);
        let strength = self.settings.strength.clamp(0.0, 1.0);
        Ok(SharpenGpu {
            pipeline,
            values: ctx.values(pipeline, &[value(strength)])?,
            textures: ctx.gpu.create_bind_group(pipeline, 3, &[ldr])?,
        })
    }

    fn draw(&mut self, gpu: &mut SharpenGpu, frame: &mut FrameContext<'_>) -> Result<()> {
        frame.draw_fullscreen(
            "sharpen",
            self.outputs.sharp,
            gpu.pipeline,
            gpu.values,
            gpu.textures,
        )
    }
}
