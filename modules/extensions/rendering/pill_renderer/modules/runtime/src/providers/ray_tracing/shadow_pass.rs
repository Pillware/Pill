//! # Responsibilities
//! - Traces how much of each directional light reaches every pixel.

// External crates
use pill_core::info;
use pill_core::telemetry::telemetry_target;
use pill_renderer_api::pass::{FrameContext, InitContext, Pass, PassIo, PixelBuffer, QueryHandle};
use pill_renderer_api::providers::Role;
use pill_rendering_core::queries::SceneQuery;

// Current crate
use super::gbuffer::{unpack_role_pixel, PackedGBuffer};
use super::signal::{clear_output, read_back, trace, TracedFrames, TracedSignal};
use super::trace_pipeline::{casting_lights, CastingLights};
use crate::error::Result;
use crate::passes::publish_role;

/// Four lights' visibility as 16-bit floats.
pub(crate) const BYTES_PER_PIXEL: u64 = 8;

const SIGNAL: TracedSignal = TracedSignal {
    label: "shadow",
    ray_generation: include_bytes!("../../../res/shaders/raytracing/shadow_raygen.spv"),
    reads_sky: false,
};

pub(crate) struct ShadowPass {
    pub(crate) scene: QueryHandle<SceneQuery>,
    pub(crate) gbuffer: PackedGBuffer,
    pub(crate) mask: PixelBuffer,
}

/// The lights the log line counted last, and the frames traced with them.
#[derive(Default)]
pub(crate) struct CountedLights {
    lights: Option<(usize, CastingLights)>,
    frames: TracedFrames,
}

impl Pass for ShadowPass {
    type Gpu = CountedLights;

    fn name(&self) -> &str {
        "provider.shadows"
    }

    fn io(&self, io: &mut PassIo) {
        io.query(self.scene);
        self.gbuffer.read_by(io);
        io.write(self.mask);
    }

    fn init(&self, ctx: &mut InitContext<'_>) -> Result<CountedLights> {
        clear_output(ctx, self.mask)?;
        Ok(CountedLights::default())
    }

    fn draw(&mut self, counted: &mut CountedLights, frame: &mut FrameContext<'_>) -> Result<()> {
        trace(frame, &SIGNAL, self.gbuffer, self.mask)?;
        publish_role(frame, Role::ShadowVisibility, self.mask)?;
        let lights = &frame.data.lights;
        let (count, casting) = (lights.directional_count(), casting_lights(lights));
        if counted.lights.replace((count, casting)) != Some((count, casting)) {
            counted.frames = TracedFrames::default();
        }
        if !counted.frames.can_be_counted() {
            return Ok(());
        }
        let (shadowed, pixels) = read_back(frame, &[self.mask], |buffers| {
            let mask: &[[u32; 2]] = bytemuck::cast_slice(buffers[0]);
            let mut shadowed = [0usize; 4];
            for pixel in mask {
                for (light, visibility) in unpack_role_pixel(*pixel).iter().enumerate() {
                    shadowed[light] += usize::from(*visibility < 0.5);
                }
            }
            (shadowed, mask.len())
        })?;
        info!(
            target: telemetry_target::RENDERING,
            lights = count,
            casting = casting.count,
            shadowed = %format!("{shadowed:?}"),
            pixels,
            surface = frame.view().surface.0,
            "ray traced shadows"
        );
        Ok(())
    }
}
