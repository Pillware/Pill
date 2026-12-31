//! # Responsibilities
//! - Traces the light that surfaces and sky bounce onto every pixel, and how much sky it sees.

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

/// Radiance and the share of the sky that is open, as four 16-bit floats.
pub(crate) const BYTES_PER_PIXEL: u64 = 8;

const SIGNAL: TracedSignal = TracedSignal {
    label: "indirect",
    ray_generation: include_bytes!("../../../res/shaders/raytracing/indirect_raygen.spv"),
    reads_sky: true,
};

pub(crate) struct IndirectPass {
    pub(crate) scene: QueryHandle<SceneQuery>,
    pub(crate) gbuffer: PackedGBuffer,
    pub(crate) light: PixelBuffer,
}

impl Pass for IndirectPass {
    type Gpu = TracedFrames;

    fn name(&self) -> &str {
        "provider.indirect"
    }

    fn io(&self, io: &mut PassIo) {
        io.query(self.scene);
        self.gbuffer.read_by(io);
        io.write(self.light);
    }

    fn init(&self, ctx: &mut InitContext<'_>) -> Result<TracedFrames> {
        clear_output(ctx, self.light)?;
        Ok(TracedFrames::default())
    }

    fn draw(&mut self, traced: &mut TracedFrames, frame: &mut FrameContext<'_>) -> Result<()> {
        trace(frame, &SIGNAL, self.gbuffer, self.light)?;
        publish_role(frame, Role::IndirectDiffuse, self.light)?;
        publish_role(frame, Role::AmbientOcclusion, self.light)?;
        if !traced.can_be_counted() {
            return Ok(());
        }
        let buffers = [self.light, self.gbuffer.surface];
        let (on_surfaces, occluded, pixels) = read_back(frame, &buffers, |buffers| {
            let light: &[[u32; 2]] = bytemuck::cast_slice(buffers[0]);
            let surfaces: &[[u32; 4]] = bytemuck::cast_slice(buffers[1]);
            let distances = surfaces.iter().map(|surface| f32::from_bits(surface[0]));
            let open = light.iter().map(|light| unpack_role_pixel(*light)[3]);
            (
                distances.filter(|distance| *distance >= 0.0).count(),
                open.filter(|open| *open < 0.999).count(),
                light.len(),
            )
        })?;
        info!(
            target: telemetry_target::RENDERING,
            traced = on_surfaces,
            occluded,
            pixels,
            surface = frame.view().surface.0,
            "ray traced indirect lighting"
        );
        Ok(())
    }
}
