//! # Responsibilities
//! - Spreads light as a lens does: the bright part, blurred at half size and mixed back in.

// External crates
use pill_renderer_api::error::Result;
use pill_renderer_api::gpu::{
    engine_shader, BindGroupId, PipelineId, SamplerDescriptor, ShaderFile, TextureDescriptor,
    TextureId, TextureUsage,
};
use pill_renderer_api::pass::{FrameContext, InitContext, Pass, PassIo, Target};

// Current crate
use super::value;

const PREFILTER: ShaderFile = engine_shader(
    "shaders/post_processing/fullscreen_vertex.hlsl",
    "shaders/post_processing/bloom_prefilter_fragment.hlsl",
);
const COMPOSITE: ShaderFile = engine_shader(
    "shaders/post_processing/fullscreen_vertex.hlsl",
    "shaders/post_processing/bloom_composite_fragment.hlsl",
);

/// What the pass reads.
pub struct BloomInputs {
    pub hdr: Target,
}

/// What the pass writes.
pub struct BloomOutputs {
    pub lit: Target,
}

/// `threshold` is the brightness a pixel has to exceed to bloom and `knee` how softly it ramps
/// in above that. `strength` is the share of the light that spreads, from 0 to 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BloomSettings {
    pub threshold: f32,
    pub knee: f32,
    pub strength: f32,
}

impl Default for BloomSettings {
    fn default() -> Self {
        Self {
            threshold: 0.0,
            knee: 0.0,
            strength: 0.04,
        }
    }
}

/// Spreads the bright part of the picture.
pub struct BloomPass {
    pub inputs: BloomInputs,
    pub outputs: BloomOutputs,
    pub settings: BloomSettings,
}

/// One fullscreen draw.
struct Step {
    pipeline: PipelineId,
    values: BindGroupId,
    textures: BindGroupId,
}

pub struct BloomGpu {
    blurred: TextureId,
    prefilter: Step,
    composite: Step,
}

impl Pass for BloomPass {
    type Gpu = BloomGpu;

    fn io(&self, io: &mut PassIo) {
        io.read(self.inputs.hdr);
        io.write(self.outputs.lit);
    }

    fn init(&self, ctx: &mut InitContext<'_>) -> Result<BloomGpu> {
        let BloomSettings {
            threshold,
            knee,
            strength,
        } = self.settings;
        let hdr = ctx.texture(self.inputs.hdr)?;
        let (width, height) = ctx.size(self.inputs.hdr)?;
        let blurred = ctx.gpu.create_texture(&TextureDescriptor {
            label: "bloom",
            size: ((width / 2).max(1), (height / 2).max(1)),
            format: ctx.format(self.inputs.hdr)?,
            usage: TextureUsage::RenderTarget,
        })?;
        let sampler = ctx.gpu.create_sampler(SamplerDescriptor::default())?;

        let pipeline = ctx.fullscreen_pipeline(PREFILTER, blurred)?;
        let prefilter = Step {
            pipeline,
            values: ctx.values(pipeline, &[value(threshold), value(knee)])?,
            textures: ctx.textures(pipeline, &[(hdr, sampler)])?,
        };
        let pipeline = ctx.fullscreen_pipeline(COMPOSITE, self.outputs.lit)?;
        let composite = Step {
            pipeline,
            values: ctx.values(pipeline, &[value(strength)])?,
            textures: ctx.textures(pipeline, &[(hdr, sampler), (blurred, sampler)])?,
        };
        Ok(BloomGpu {
            blurred,
            prefilter,
            composite,
        })
    }

    fn draw(&mut self, gpu: &mut BloomGpu, frame: &mut FrameContext<'_>) -> Result<()> {
        let values = frame.profile_values(&PREFILTER);
        frame.draw_fullscreen(
            "bloom prefilter",
            gpu.blurred,
            gpu.prefilter.pipeline,
            values.unwrap_or(gpu.prefilter.values),
            gpu.prefilter.textures,
        )?;
        let values = frame.profile_values(&COMPOSITE);
        frame.draw_fullscreen(
            "bloom composite",
            self.outputs.lit,
            gpu.composite.pipeline,
            values.unwrap_or(gpu.composite.values),
            gpu.composite.textures,
        )
    }
}
