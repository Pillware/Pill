//! # Responsibilities
//! - Follows how bright the picture is over time, as an eye does.

// External crates
use pill_renderer_api::error::Result;
use pill_renderer_api::gpu::{engine_compute, Binding, BufferUsage, ComputeFile};
use pill_renderer_api::pass::{FrameContext, InitContext, Pass, PassIo, PixelBuffer, Target};
use pill_renderer_api::pipeline::Pipeline;

// Current crate
use super::{run_steps, ComputeStep, FrameValues};

const SHADER: ComputeFile =
    engine_compute("shaders/post_processing/exposure_compute.hlsl", "cs_main");

/// What the pass reads: the picture that the tonemap does.
pub struct ExposureInputs {
    pub lit: Target,
}

/// What the pass writes: the average it got used to, in stops, and what to scale light by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExposureOutputs {
    pub state: PixelBuffer,
}

impl ExposureOutputs {
    /// Adds the buffer to a pipeline.
    pub fn add(pipeline: &mut Pipeline) -> Self {
        Self {
            state: pipeline.fixed_buffer("exposure", 16, BufferUsage::Storage),
        }
    }
}

/// The picture's average becomes `key`, and `compensation` stops are added. Light counts from
/// `darkest` to `brightest` stops. The speeds say how much of the way to go in a second.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExposureSettings {
    pub key: f32,
    pub compensation: f32,
    pub darkest: f32,
    pub brightest: f32,
    pub speed_to_bright: f32,
    pub speed_to_dark: f32,
}

impl Default for ExposureSettings {
    fn default() -> Self {
        Self {
            key: 0.18,
            compensation: 0.0,
            darkest: -8.0,
            brightest: 8.0,
            speed_to_bright: 3.0,
            speed_to_dark: 1.0,
        }
    }
}

/// Measures the picture and gets used to it.
pub struct ExposurePass {
    pub inputs: ExposureInputs,
    pub outputs: ExposureOutputs,
    pub settings: ExposureSettings,
}

/// What the pass holds on the GPU.
pub struct ExposureGpu {
    values: FrameValues,
    step: ComputeStep,
}

/// `ExposureParams` of `exposure_compute.hlsl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct ExposureValues {
    key: f32,
    compensation: f32,
    darkest: f32,
    brightest: f32,
    step_to_bright: f32,
    step_to_dark: f32,
    is_whole: f32,
    unused: f32,
}

impl ExposureSettings {
    fn values(&self, seconds: f32, is_whole: bool) -> ExposureValues {
        let step = |speed: f32| 1.0 - (-seconds * speed.max(0.0)).exp();
        ExposureValues {
            key: self.key,
            compensation: self.compensation,
            darkest: self.darkest,
            brightest: self.brightest,
            step_to_bright: step(self.speed_to_bright),
            step_to_dark: step(self.speed_to_dark),
            is_whole: f32::from(u8::from(is_whole)),
            unused: 0.0,
        }
    }
}

impl Pass for ExposurePass {
    type Gpu = ExposureGpu;

    fn io(&self, io: &mut PassIo) {
        io.read(self.inputs.lit);
        io.write(self.outputs.state);
    }

    fn init(&self, ctx: &mut InitContext<'_>) -> Result<ExposureGpu> {
        let values = FrameValues::new::<ExposureValues>(ctx, "exposure values")?;
        let bindings = [
            Binding::Buffer(values.buffer),
            Binding::Texture(ctx.texture(self.inputs.lit)?),
            Binding::Buffer(ctx.buffer(self.outputs.state)?),
        ];
        Ok(ExposureGpu {
            step: ComputeStep::new(ctx, &SHADER, &bindings, [1, 1, 1])?,
            values,
        })
    }

    fn draw(&mut self, gpu: &mut ExposureGpu, frame: &mut FrameContext<'_>) -> Result<()> {
        let seconds = frame.data.delta_seconds;
        let values = self.settings.values(seconds, !frame.is_incomplete);
        gpu.values.write(frame.gpu, &values);
        run_steps(frame, "exposure", [&gpu.step])
    }
}
