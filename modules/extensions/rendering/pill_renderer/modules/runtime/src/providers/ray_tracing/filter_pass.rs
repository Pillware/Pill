//! # Responsibilities
//! - Smooths every accumulated signal along its surface, where the lit shaders read it.

// External crates
use pill_renderer_api::pass::{FrameContext, InitContext, Pass, PassIo, PixelBuffer};

// Current crate
use super::gbuffer::PackedGBuffer;
use super::temporal_pass::{DenoisedSignal, SignalKind, TemporalKernel, TemporalParams};
use crate::error::Result;
use crate::passes::renderer;

/// Smooths the accumulated signals.
pub(crate) struct FilterPass {
    gbuffer: PackedGBuffer,
    signals: Vec<DenoisedSignal>,
    lengths: PixelBuffer,
    kernels: Vec<TemporalKernel>,
}

impl FilterPass {
    /// One filter per signal, each compiled from the shared shader.
    pub(crate) fn new(
        device: &wgpu::Device,
        gbuffer: PackedGBuffer,
        signals: Vec<DenoisedSignal>,
        lengths: PixelBuffer,
    ) -> Self {
        let shader = TemporalKernel::shader(device);
        let kernel = |signal: &DenoisedSignal| {
            let (entry_point, bindings) = match signal.kind {
                SignalKind::Shadow => ("spatial_shadow_main", [20, 21, 22, 23, 24]),
                SignalKind::Indirect => ("spatial_indirect_main", [30, 31, 32, 33, 35]),
                SignalKind::Reflection => ("spatial_reflection_main", [50, 51, 52, 53, 54]),
            };
            TemporalKernel::new(device, &shader, entry_point, &bindings, &bindings[3..4])
        };
        Self {
            kernels: signals.iter().map(kernel).collect(),
            gbuffer,
            signals,
            lengths,
        }
    }
}

impl Pass for FilterPass {
    type Gpu = wgpu::Buffer;

    fn name(&self) -> &str {
        "spatial.filter"
    }

    fn io(&self, io: &mut PassIo) {
        self.gbuffer.read_by(io);
        for signal in &self.signals {
            io.read(signal.history);
            io.write(signal.raw);
        }
        io.read(self.lengths);
    }

    fn init(&self, ctx: &mut InitContext<'_>) -> Result<wgpu::Buffer> {
        let device = &renderer(ctx.gpu)?.state.device;
        Ok(TemporalParams::create_buffer(device))
    }

    fn draw(&mut self, params: &mut wgpu::Buffer, frame: &mut FrameContext<'_>) -> Result<()> {
        let geometry = frame.buffer(self.gbuffer.geometry)?;
        let surface = frame.buffer(self.gbuffer.surface)?;
        let lengths = frame.buffer(self.lengths)?;
        let values = TemporalParams::new(frame.data, frame.view().size, 0);
        let queue = &renderer(frame.gpu)?.state.queue;
        queue.write_buffer(params, 0, bytemuck::bytes_of(&values));
        for (kernel, signal) in self.kernels.iter().zip(&self.signals) {
            let history = frame.buffer(signal.history)?;
            let raw = frame.buffer(signal.raw)?;
            let buffers = [geometry, surface, history, raw, lengths];
            kernel.dispatch(renderer(frame.gpu)?, params, &buffers)?;
        }
        Ok(())
    }
}
