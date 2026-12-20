//! # Responsibilities
//! - Holds the engine's passes, one per file with its inputs, outputs, settings, shaders and drawing.

// External crates
use pill_renderer_api::error::Result;
use pill_renderer_api::gpu::{BindGroupId, Binding, BufferId, BufferUsage, Gpu, PipelineId};
use pill_renderer_api::pass::InitContext;

mod bloom;
mod cluster_lights;
mod depth_of_field;
mod fxaa;
mod lens;
mod motion;
mod motion_blur;
mod opaque;
mod sky;
mod sun_shadow;
mod tonemap;

pub use bloom::{BloomInputs, BloomOutputs, BloomPass, BloomSettings};
pub use cluster_lights::{
    ClusterLightsInputs, ClusterLightsOutputs, ClusterLightsPass, ClusterLightsSettings,
};
pub use depth_of_field::{
    DepthOfFieldInputs, DepthOfFieldOutputs, DepthOfFieldPass, DepthOfFieldSettings,
};
pub use fxaa::{FxaaInputs, FxaaOutputs, FxaaPass, FxaaSettings};
pub use lens::{grain_tile, LensInputs, LensOutputs, LensPass, LensSettings, GRAIN_TILE_SIZE};
pub use motion::{MotionInputs, MotionOutputs, MotionPass};
pub use motion_blur::{MotionBlurInputs, MotionBlurOutputs, MotionBlurPass, MotionBlurSettings};
pub use opaque::{OpaqueInputs, OpaqueOutputs, OpaquePass};
pub use sky::{SkyInputs, SkyOutputs, SkyPass};
pub use sun_shadow::{SunShadowInputs, SunShadowOutputs, SunShadowPass, SunShadowSettings};
pub use tonemap::{TonemapCurve, TonemapInputs, TonemapOutputs, TonemapPass, TonemapSettings};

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
