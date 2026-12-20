//! # Responsibilities
//! - Works out from depth how much of the light all around reaches each pixel.

// External crates
use pill_renderer_api::error::Result;
use pill_renderer_api::gpu::{
    engine_compute, Binding, ComputeFile, TextureDescriptor, TextureFormat, TextureId,
    TextureUsage, PIXEL_LIGHT_BYTES,
};
use pill_renderer_api::pass::{FrameContext, InitContext, Pass, PassIo, PixelBuffer, Target};
use pill_renderer_api::pipeline::Pipeline;
use pill_renderer_api::Role;

// Current crate
use super::{run_steps, ComputeStep, FrameValues};
use crate::camera::{distance_from_depth, view_plane};

/// One step of the pass: an entry point of its shader file.
const fn step_shader(entry: &'static str) -> ComputeFile {
    engine_compute(
        "shaders/ambient_occlusion/ambient_occlusion_compute.hlsl",
        entry,
    )
}

/// What the pass reads.
pub struct AmbientOcclusionInputs {
    pub depth: Target,
}

/// What the pass writes, as [`pill_renderer_api::gpu::PreparedLight::occlusion`] takes it.
#[derive(Clone, Copy)]
pub struct AmbientOcclusionOutputs {
    pub openness: PixelBuffer,
}

impl AmbientOcclusionOutputs {
    /// Adds the buffer to a pipeline.
    pub fn add(pipeline: &mut Pipeline) -> Self {
        Self {
            openness: pipeline.pixel_buffer("ambient_openness", PIXEL_LIGHT_BYTES),
        }
    }
}

/// Surfaces up to `radius` away hide light. `power` above 1 darkens corners more than edges, and
/// `intensity` is how much of the result counts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AmbientOcclusionSettings {
    pub radius: f32,
    pub intensity: f32,
    pub power: f32,
}

impl Default for AmbientOcclusionSettings {
    fn default() -> Self {
        Self {
            radius: 0.5,
            intensity: 1.0,
            power: 1.5,
        }
    }
}

/// Darkens the light of the sky and the ambient light in corners. Light that comes straight from
/// a lamp or the sun stays.
pub struct AmbientOcclusionPass {
    pub inputs: AmbientOcclusionInputs,
    pub outputs: AmbientOcclusionOutputs,
    pub settings: AmbientOcclusionSettings,
}

/// What the pass holds on the GPU.
pub struct AmbientOcclusionGpu {
    values: FrameValues,
    steps: Vec<ComputeStep>,
}

/// `AmbientOcclusionParams` of `ambient_occlusion_compute.hlsl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct AmbientOcclusionValues {
    distance_unpack: [f32; 4],
    view_plane: [f32; 4],
    perspective: f32,
    radius: f32,
    intensity: f32,
    power: f32,
}

impl Pass for AmbientOcclusionPass {
    type Gpu = AmbientOcclusionGpu;

    fn io(&self, io: &mut PassIo) {
        io.read(self.inputs.depth);
        io.write(self.outputs.openness);
    }

    fn init(&self, ctx: &mut InitContext<'_>) -> Result<AmbientOcclusionGpu> {
        let values = FrameValues::new::<AmbientOcclusionValues>(ctx, "ambient occlusion values")?;
        let full = ctx.size(self.inputs.depth)?;
        let smaller = |divisor: u32| ((full.0 / divisor).max(1), (full.1 / divisor).max(1));
        let half = smaller(2);
        let mut image = |label, size| -> Result<TextureId> {
            ctx.gpu.create_texture(&TextureDescriptor {
                label,
                size,
                format: TextureFormat::R32Float,
                usage: TextureUsage::Storage,
            })
        };
        let distances = [
            image("distances 1/2", half)?,
            image("distances 1/4", smaller(4))?,
            image("distances 1/8", smaller(8))?,
            image("distances 1/16", smaller(16))?,
        ];
        let openness = image("openness", half)?;
        let blurred = image("openness blurred", half)?;

        let depth = Binding::Texture(ctx.texture(self.inputs.depth)?);
        let pixels = Binding::Buffer(ctx.buffer(self.outputs.openness)?);
        let params = Binding::Buffer(values.buffer);
        let [level_0, level_1, level_2, level_3] = distances.map(Binding::Texture);
        let [openness, blurred] = [openness, blurred].map(Binding::Texture);
        // Bindings are in the order the shader file declares them.
        let steps: [(&str, &[Binding], (u32, u32)); 8] = [
            ("cs_distance", &[params, depth, level_0], half),
            ("cs_smaller_distance", &[level_0, level_1], smaller(4)),
            ("cs_smaller_distance", &[level_1, level_2], smaller(8)),
            ("cs_smaller_distance", &[level_2, level_3], smaller(16)),
            (
                "cs_occlusion",
                &[params, level_0, level_1, level_2, level_3, openness],
                half,
            ),
            ("cs_blur_across", &[level_0, openness, blurred], half),
            ("cs_blur_down", &[level_0, blurred, openness], half),
            (
                "cs_upsample",
                &[params, depth, level_0, openness, pixels],
                full,
            ),
        ];
        let mut built = Vec::with_capacity(steps.len());
        for (entry, bindings, (width, height)) in steps {
            let groups = [width.div_ceil(8), height.div_ceil(8), 1];
            built.push(ComputeStep::new(
                ctx,
                &step_shader(entry),
                bindings,
                groups,
            )?);
        }
        Ok(AmbientOcclusionGpu {
            values,
            steps: built,
        })
    }

    fn draw(&mut self, gpu: &mut AmbientOcclusionGpu, frame: &mut FrameContext<'_>) -> Result<()> {
        // The lit shaders read the traced one instead.
        if frame.gpu.is_traced(Role::AmbientOcclusion) {
            return Ok(());
        }
        let view = frame.view();
        let values = AmbientOcclusionValues {
            distance_unpack: distance_from_depth(&view.camera),
            view_plane: view_plane(&view),
            perspective: if view.camera.orthographic { 0.0 } else { 1.0 },
            radius: self.settings.radius.max(1e-3),
            intensity: self.settings.intensity,
            power: self.settings.power,
        };
        gpu.values.write(frame.gpu, &values);
        run_steps(frame, "ambient occlusion", &gpu.steps)
    }
}
