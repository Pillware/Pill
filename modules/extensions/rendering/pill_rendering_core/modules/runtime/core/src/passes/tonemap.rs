//! # Responsibilities
//! - Brings the lit picture's range down to what a display shows.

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
    "shaders/post_processing/tonemap_fragment.hlsl",
);

/// What the pass reads.
pub struct TonemapInputs {
    pub lit: Target,
}

/// What the pass writes.
pub struct TonemapOutputs {
    pub ldr: Target,
}

/// Colours up to `highlight_start` show as authored and brighter ones are compressed.
/// `highlight_desaturation` is how fast a compressed highlight fades to white.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TonemapSettings {
    pub highlight_start: f32,
    pub highlight_desaturation: f32,
}

impl Default for TonemapSettings {
    fn default() -> Self {
        Self {
            highlight_start: 0.8,
            highlight_desaturation: 0.15,
        }
    }
}

/// Maps the lit picture to display range.
pub struct TonemapPass {
    pub inputs: TonemapInputs,
    pub outputs: TonemapOutputs,
    pub settings: TonemapSettings,
}

/// What the pass holds on the GPU.
pub struct TonemapGpu {
    pipeline: PipelineId,
    values: BindGroupId,
    textures: BindGroupId,
}

impl Pass for TonemapPass {
    type Gpu = TonemapGpu;

    fn io(&self, io: &mut PassIo) {
        io.read(self.inputs.lit);
        io.write(self.outputs.ldr);
    }

    fn init(&self, ctx: &mut InitContext<'_>) -> Result<TonemapGpu> {
        let TonemapSettings {
            highlight_start,
            highlight_desaturation,
        } = self.settings;
        let pipeline = ctx.fullscreen_pipeline(SHADER, self.outputs.ldr)?;
        let lit = ctx.texture(self.inputs.lit)?;
        let sampler = ctx.gpu.create_sampler(SamplerDescriptor::default())?;
        Ok(TonemapGpu {
            pipeline,
            values: ctx.values(
                pipeline,
                &[value(highlight_start), value(highlight_desaturation)],
            )?,
            textures: ctx.textures(pipeline, &[(lit, sampler)])?,
        })
    }

    fn draw(&mut self, gpu: &mut TonemapGpu, frame: &mut FrameContext<'_>) -> Result<()> {
        let values = frame.profile_values(&SHADER).unwrap_or(gpu.values);
        frame.draw_fullscreen(
            "tonemap",
            self.outputs.ldr,
            gpu.pipeline,
            values,
            gpu.textures,
        )
    }
}
