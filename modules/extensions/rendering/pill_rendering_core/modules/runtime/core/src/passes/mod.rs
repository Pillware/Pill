//! # Responsibilities
//! - Holds the engine's passes, one per file with its inputs, outputs, settings, shaders and drawing.

// External crates
use pill_renderer_api::error::Result;
use pill_renderer_api::gpu::{
    BindGroupId, Binding, BufferId, BufferUsage, ComputeFile, Gpu, GpuObject, PipelineId,
};
use pill_renderer_api::pass::{FrameContext, InitContext};

mod ambient_occlusion;
mod bloom;
mod casters;
mod cluster_lights;
mod depth_of_field;
mod exposure;
mod fxaa;
mod global_illumination;
mod lamp_shadow;
mod lens;
mod motion;
mod motion_blur;
mod opaque;
mod probe_view;
mod reflections;
mod shading_view;
mod sharpen;
mod skinning;
mod sky;
mod sun_shadow;
mod surface;
mod tonemap;
mod translucent;

pub use ambient_occlusion::{
    AmbientOcclusionInputs, AmbientOcclusionOutputs, AmbientOcclusionPass, AmbientOcclusionSettings,
};
pub use bloom::{BloomInputs, BloomOutputs, BloomPass, BloomSettings};
pub use cluster_lights::{
    ClusterLightsInputs, ClusterLightsOutputs, ClusterLightsPass, ClusterLightsSettings,
};
pub use depth_of_field::{
    DepthOfFieldInputs, DepthOfFieldOutputs, DepthOfFieldPass, DepthOfFieldSettings,
};
pub use exposure::{ExposureInputs, ExposureOutputs, ExposurePass, ExposureSettings};
pub use fxaa::{FxaaInputs, FxaaOutputs, FxaaPass, FxaaSettings};
pub use global_illumination::{
    GlobalIlluminationInputs, GlobalIlluminationOutputs, GlobalIlluminationPass,
    GlobalIlluminationSettings, ProbeBuffers,
};
pub use lamp_shadow::{LampShadowInputs, LampShadowOutputs, LampShadowPass, LampShadowSettings};
pub use lens::{grain_tile, LensInputs, LensOutputs, LensPass, LensSettings, GRAIN_TILE_SIZE};
pub use motion::{MotionInputs, MotionOutputs, MotionPass};
pub use motion_blur::{MotionBlurInputs, MotionBlurOutputs, MotionBlurPass, MotionBlurSettings};
pub use opaque::{OpaqueInputs, OpaqueOutputs, OpaquePass, SceneLight};
pub use probe_view::{ProbeViewInputs, ProbeViewOutputs, ProbeViewPass};
pub use reflections::{
    ReflectionsInputs, ReflectionsOutputs, ReflectionsPass, ReflectionsSettings,
};
pub use shading_view::{ShadingView, ShadingViewPass};
pub use sharpen::{SharpenInputs, SharpenOutputs, SharpenPass, SharpenSettings};
pub use skinning::{SkinningInputs, SkinningPass};
pub use sky::{SkyInputs, SkyOutputs, SkyPass};
pub use sun_shadow::{SunShadowInputs, SunShadowOutputs, SunShadowPass, SunShadowSettings};
pub use surface::{SurfaceInputs, SurfaceMaterial, SurfaceOutputs, SurfacePass};
pub use tonemap::{TonemapCurve, TonemapInputs, TonemapOutputs, TonemapPass, TonemapSettings};
pub use translucent::{TranslucentInputs, TranslucentOutputs, TranslucentPass};

/// A number as a shader holds it: each value of group 2 takes a whole `float4`.
fn value(number: f32) -> [f32; 4] {
    [number, 0.0, 0.0, 0.0]
}

/// Values a pass writes anew each frame, for bind group 2 of one or more of its pipelines.
struct FrameValues {
    buffer: BufferId,
    size: usize,
}

impl FrameValues {
    fn new<T: bytemuck::Pod>(ctx: &mut InitContext<'_>, label: &str) -> Result<Self> {
        let size = size_of::<T>();
        let buffer = ctx
            .gpu
            .create_buffer(label, size as u64, BufferUsage::Uniform)?;
        Ok(Self { buffer, size })
    }

    fn bind(&self, ctx: &mut InitContext<'_>, pipeline: PipelineId) -> Result<BindGroupId> {
        let values = [Binding::Buffer(self.buffer)];
        ctx.gpu.create_bind_group(pipeline, 2, &values)
    }

    fn write<T: bytemuck::Pod>(&self, gpu: &mut dyn Gpu, values: &T) {
        debug_assert_eq!(size_of::<T>(), self.size);
        gpu.write_buffer(self.buffer, 0, bytemuck::bytes_of(values));
    }
}

/// One compute shader with all it binds by group, and how many of its groups run each way.
struct ComputeStep {
    pipeline: PipelineId,
    bindings: Vec<(u32, BindGroupId)>,
    groups: [u32; 3],
}

impl ComputeStep {
    /// A step with bindings in group 0 alone.
    fn new(
        ctx: &mut InitContext<'_>,
        shader: &ComputeFile,
        bindings: &[Binding],
        groups: [u32; 3],
    ) -> Result<Self> {
        let pipeline = ctx.gpu.create_compute_pipeline(shader)?;
        Ok(Self {
            pipeline,
            bindings: vec![(0, ctx.gpu.create_bind_group(pipeline, 0, bindings)?)],
            groups,
        })
    }
}

/// Lets go of steps and what they bind. The pipelines stay.
fn release_steps(gpu: &mut dyn Gpu, steps: &mut Vec<ComputeStep>) {
    for (_, bindings) in steps.drain(..).flat_map(|step| step.bindings) {
        gpu.release(GpuObject::BindGroup(bindings));
    }
}

/// Runs steps one after the other, each of which reads what the one before it wrote.
fn run_steps<'a>(
    frame: &mut FrameContext<'_>,
    label: &str,
    steps: impl IntoIterator<Item = &'a ComputeStep>,
) -> Result<()> {
    let mut pass = frame.gpu.begin_compute_pass(label)?;
    for step in steps {
        let [x, y, z] = step.groups;
        pass.set_pipeline(step.pipeline);
        for (group, bindings) in &step.bindings {
            pass.set_bind_group(*group, *bindings);
        }
        pass.dispatch_workgroups(x, y, z);
    }
    Ok(())
}
