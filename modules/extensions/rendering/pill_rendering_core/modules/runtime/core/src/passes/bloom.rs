//! # Responsibilities
//! - Spreads light as a lens does: the bright part, blurred near and far and mixed back in.

// External crates
use pill_renderer_api::error::Result;
use pill_renderer_api::gpu::{
    engine_shader, AssetFile, BindGroupId, Blend, PipelineId, RenderPipelineDescriptor,
    SamplerDescriptor, ShaderFile, TextureDescriptor, TextureId, TextureUsage, FRAGMENT_ENTRY,
};
use pill_renderer_api::pass::{DrawInto, FrameContext, InitContext, Pass, PassIo, Target};

// Current crate
use super::value;

/// One step of the chain: an entry point of its shader file.
const fn chain_shader(entry: &'static str) -> ShaderFile {
    ShaderFile {
        vertex: AssetFile::engine("shaders/post_processing/fullscreen_vertex.hlsl"),
        fragment: AssetFile::engine("shaders/post_processing/bloom_prefilter_fragment.hlsl"),
        fragment_entry: entry,
    }
}

const PREFILTER: ShaderFile = chain_shader(FRAGMENT_ENTRY);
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

/// Light brighter than `threshold` spreads, half of it at `knee` above that, and `strength` is the
/// share that does. Each of the `levels` spreads it twice as far as the one before.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BloomSettings {
    pub threshold: f32,
    pub knee: f32,
    pub strength: f32,
    pub levels: u32,
}

impl Default for BloomSettings {
    fn default() -> Self {
        Self {
            threshold: 0.0,
            knee: 0.0,
            strength: 0.04,
            levels: 5,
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
    values: Option<BindGroupId>,
    textures: BindGroupId,
}

impl Step {
    /// Draws with the scene's own `values`, if it has some.
    fn draw(
        &self,
        frame: &mut FrameContext<'_>,
        label: &str,
        into: impl Into<DrawInto>,
        values: Option<BindGroupId>,
    ) -> Result<()> {
        let values = values.or(self.values);
        frame.draw_fullscreen(label, into, self.pipeline, values, self.textures)
    }
}

/// What the pass holds on the GPU. `levels` are its pictures, each half as large as the one before.
pub struct BloomGpu {
    levels: Vec<TextureId>,
    prefilter: Step,
    down: Vec<Step>,
    up: Vec<Step>,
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
            levels,
        } = self.settings;
        let hdr = ctx.texture(self.inputs.hdr)?;
        let format = ctx.format(self.inputs.hdr)?;
        let (mut width, mut height) = ctx.size(self.inputs.hdr)?;
        let mut pictures = Vec::new();
        while pictures.is_empty() || (pictures.len() < levels as usize && width.min(height) > 3) {
            (width, height) = ((width / 2).max(1), (height / 2).max(1));
            pictures.push(ctx.gpu.create_texture(&TextureDescriptor {
                label: "bloom",
                size: (width, height),
                format,
                usage: TextureUsage::RenderTarget,
            })?);
        }
        let sampler = ctx.gpu.create_sampler(SamplerDescriptor::default())?;

        let pipeline = ctx.fullscreen_pipeline(PREFILTER, pictures[0])?;
        let prefilter = Step {
            pipeline,
            values: Some(ctx.values(pipeline, &[value(threshold), value(knee)])?),
            textures: ctx.textures(pipeline, &[(hdr, sampler)])?,
        };
        let pipeline = ctx.fullscreen_pipeline(chain_shader("fs_down"), pictures[0])?;
        let mut down = Vec::new();
        for larger in &pictures[..pictures.len() - 1] {
            down.push(Step {
                pipeline,
                values: None,
                textures: ctx.textures(pipeline, &[(*larger, sampler)])?,
            });
        }
        let pipeline = ctx.gpu.create_render_pipeline(&RenderPipelineDescriptor {
            blend: Blend::Alpha,
            ..RenderPipelineDescriptor::fullscreen(chain_shader("fs_up"), format)
        })?;
        let mut up = Vec::new();
        for (count, smaller) in (1..).zip(pictures[1..].iter().rev()) {
            // Every level ends up as the same share of the sum.
            let share = count as f32 / (count + 1) as f32;
            up.push(Step {
                pipeline,
                values: Some(ctx.values(pipeline, &[value(share)])?),
                textures: ctx.textures(pipeline, &[(*smaller, sampler)])?,
            });
        }
        let pipeline = ctx.fullscreen_pipeline(COMPOSITE, self.outputs.lit)?;
        let composite = Step {
            pipeline,
            values: Some(ctx.values(pipeline, &[value(strength)])?),
            textures: ctx.textures(pipeline, &[(hdr, sampler), (pictures[0], sampler)])?,
        };
        Ok(BloomGpu {
            levels: pictures,
            prefilter,
            down,
            up,
            composite,
        })
    }

    fn draw(&mut self, gpu: &mut BloomGpu, frame: &mut FrameContext<'_>) -> Result<()> {
        let values = frame.profile_values(&PREFILTER);
        let first = gpu.levels[0];
        gpu.prefilter
            .draw(frame, "bloom prefilter", first, values)?;
        for (level, step) in gpu.levels[1..].iter().zip(&gpu.down) {
            step.draw(frame, "bloom down", *level, None)?;
        }
        for (level, step) in gpu.levels.iter().rev().skip(1).zip(&gpu.up) {
            step.draw(frame, "bloom up", *level, None)?;
        }
        let values = frame.profile_values(&COMPOSITE);
        let lit = self.outputs.lit;
        gpu.composite.draw(frame, "bloom composite", lit, values)
    }
}
