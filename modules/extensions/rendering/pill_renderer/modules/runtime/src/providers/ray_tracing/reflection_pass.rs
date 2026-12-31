//! # Responsibilities
//! - Traces what every pixel's surface mirrors.

// External crates
use pill_core::info;
use pill_core::telemetry::telemetry_target;
use pill_renderer_api::pass::{FrameContext, InitContext, Pass, PassIo, PixelBuffer, QueryHandle};
use pill_renderer_api::providers::Role;
use pill_rendering_core::queries::SceneQuery;

// Current crate
use super::gbuffer::{unpack_role_pixel, PackedGBuffer};
use super::signal::{clear_output, read_back, trace, TracedFrames, TracedSignal};
use crate::error::Result;
use crate::passes::publish_role;

/// Radiance and whether the ray hit the scene, as four 16-bit floats.
pub(crate) const BYTES_PER_PIXEL: u64 = 8;

const SIGNAL: TracedSignal = TracedSignal {
    label: "reflection",
    ray_generation: include_bytes!("../../../res/shaders/raytracing/reflection_raygen.spv"),
    reads_sky: true,
};

pub(crate) struct ReflectionPass {
    pub(crate) scene: QueryHandle<SceneQuery>,
    pub(crate) gbuffer: PackedGBuffer,
    pub(crate) color: PixelBuffer,
}

impl Pass for ReflectionPass {
    type Gpu = TracedFrames;

    fn name(&self) -> &str {
        "provider.reflections"
    }

    fn io(&self, io: &mut PassIo) {
        io.query(self.scene);
        self.gbuffer.read_by(io);
        io.write(self.color);
    }

    fn init(&self, ctx: &mut InitContext<'_>) -> Result<TracedFrames> {
        clear_output(ctx, self.color)?;
        Ok(TracedFrames::default())
    }

    fn draw(&mut self, traced: &mut TracedFrames, frame: &mut FrameContext<'_>) -> Result<()> {
        trace(frame, &SIGNAL, self.gbuffer, self.color)?;
        publish_role(frame, Role::ReflectionColour, self.color)?;
        if !traced.can_be_counted() {
            return Ok(());
        }
        let (lit, pixels) = read_back(frame, &[self.color], |buffers| {
            let colors: &[[u32; 2]] = bytemuck::cast_slice(buffers[0]);
            let hits = colors.iter().map(|color| unpack_role_pixel(*color)[3]);
            (hits.filter(|hit| *hit >= 0.5).count(), colors.len())
        })?;
        info!(
            target: telemetry_target::RENDERING,
            lit,
            pixels,
            surface = frame.view().surface.0,
            "ray traced reflections"
        );
        Ok(())
    }
}
