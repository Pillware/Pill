//! # Responsibilities
//! - Blurs what moved along the way it moved, as an open shutter does.

// External crates
use pill_renderer_api::error::Result;
use pill_renderer_api::gpu::{
    engine_shader, BindGroupId, Binding, PipelineId, SamplerDescriptor, ShaderFile,
};
use pill_renderer_api::pass::{FrameContext, InitContext, Pass, PassIo, Target};

// Current crate
use super::FrameValues;
use crate::camera::distance_from_depth;

const SHADER: ShaderFile = engine_shader(
    "shaders/post_processing/fullscreen_vertex.hlsl",
    "shaders/post_processing/motion_blur_fragment.hlsl",
);

/// What the pass reads.
pub struct MotionBlurInputs {
    pub color: Target,
    pub motion: Target,
    pub depth: Target,
}

/// What the pass writes.
pub struct MotionBlurOutputs {
    pub blurred: Target,
}

/// `strength` is the share of a frame the shutter is open. Pixels slower than `slowest` stay
/// sharp, and none blurs over more than `fastest` pixels, with up to `samples` samples.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MotionBlurSettings {
    pub strength: f32,
    pub slowest: f32,
    pub fastest: f32,
    pub depth_softness: f32,
    pub samples: u32,
}

impl Default for MotionBlurSettings {
    fn default() -> Self {
        Self {
            strength: 0.5,
            slowest: 0.5,
            fastest: 32.0,
            depth_softness: 2.0,
            samples: 16,
        }
    }
}

/// Blurs along motion vectors.
pub struct MotionBlurPass {
    pub inputs: MotionBlurInputs,
    pub outputs: MotionBlurOutputs,
    pub settings: MotionBlurSettings,
}

/// What the pass holds on the GPU.
pub struct MotionBlurGpu {
    pipeline: PipelineId,
    values: FrameValues,
    values_group: BindGroupId,
    textures: BindGroupId,
}

/// `MotionBlurParams` of `motion_blur_fragment.hlsl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct MotionBlurValues {
    distance_unpack: [f32; 4],
    strength: f32,
    slowest: f32,
    fastest: f32,
    depth_softness: f32,
    samples: f32,
    unused: [f32; 3],
}

impl Pass for MotionBlurPass {
    type Gpu = MotionBlurGpu;

    fn io(&self, io: &mut PassIo) {
        io.read(self.inputs.color);
        io.read(self.inputs.motion);
        io.read(self.inputs.depth);
        io.write(self.outputs.blurred);
    }

    fn init(&self, ctx: &mut InitContext<'_>) -> Result<MotionBlurGpu> {
        let pipeline = ctx.fullscreen_pipeline(SHADER, self.outputs.blurred)?;
        let values = FrameValues::new::<MotionBlurValues>(ctx, "motion blur values")?;
        let textures = [
            Binding::Texture(ctx.texture(self.inputs.color)?),
            Binding::Sampler(ctx.gpu.create_sampler(SamplerDescriptor::default())?),
            Binding::Texture(ctx.texture(self.inputs.motion)?),
            Binding::Texture(ctx.texture(self.inputs.depth)?),
        ];
        Ok(MotionBlurGpu {
            pipeline,
            values_group: values.bind(ctx, pipeline)?,
            values,
            textures: ctx.gpu.create_bind_group(pipeline, 3, &textures)?,
        })
    }

    fn draw(&mut self, gpu: &mut MotionBlurGpu, frame: &mut FrameContext<'_>) -> Result<()> {
        let settings = &self.settings;
        let values = MotionBlurValues {
            distance_unpack: distance_from_depth(&frame.view().camera),
            strength: settings.strength,
            slowest: settings.slowest,
            fastest: settings.fastest,
            depth_softness: settings.depth_softness,
            samples: settings.samples.max(2) as f32,
            unused: [0.0; 3],
        };
        gpu.values.write(frame.gpu, &values);
        frame.draw_fullscreen(
            "motion blur",
            self.outputs.blurred,
            gpu.pipeline,
            gpu.values_group,
            gpu.textures,
        )
    }
}
