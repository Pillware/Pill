//! # Responsibilities
//! - Blends every traced signal with the same surface's earlier frames.

// External crates
use pill_core::info;
use pill_core::telemetry::telemetry_target;
use pill_renderer_api::pass::{FrameContext, InitContext, Pass, PassIo, PixelBuffer};
use pill_renderer_api::{LightBlock, RenderFrame, SurfaceId};

// Current crate
use super::gbuffer::PackedGBuffer;
use super::temporal::{
    is_camera_cut, light_block_changed, winning_reset_reason, CameraCutState, ResetFlags,
};
use super::trace_pipeline::{casting_lights, lights_traced_this_frame};
use crate::error::Result;
use crate::gpu::layout_entries::{storage_buffer_entry, uniform_buffer_entry};
use crate::gpu::pass_pipelines::{compute_pipeline, shader_module};
use crate::gpu::uniform_buffer::create_uniform_buffer;
use crate::passes::renderer;
use crate::renderer::not_drawing;
use crate::Renderer;

/// The accumulation and the spatial filter of all three signals.
const SHADER: &str = include_str!("../../../res/shaders/raytracing/temporal_compute.wgsl");

/// A history holds what its signal does: four 16-bit floats.
pub(crate) const HISTORY_BYTES_PER_PIXEL: u64 = 8;
/// How many frames each signal's history covers, 8 bits each.
pub(crate) const LENGTHS_BYTES_PER_PIXEL: u64 = 4;

const RESET_MODE_NONE: u32 = 0;
const RESET_MODE_FULL: u32 = 1;
const RESET_MODE_RELIGHT: u32 = 2;
const HISTORY_LENGTH_RELIGHT_CAP: u32 = 4;

/// Which shader entry points and bindings a signal has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SignalKind {
    Shadow,
    Indirect,
    Reflection,
}

/// A traced signal and its history. `raw` holds this frame's rays until the spatial filter
/// replaces them with what the lit shaders read.
#[derive(Clone, Copy)]
pub(crate) struct DenoisedSignal {
    pub(crate) kind: SignalKind,
    pub(crate) raw: PixelBuffer,
    pub(crate) history: PixelBuffer,
}

/// The uniform `temporal_compute.wgsl` reads.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct TemporalParams {
    width: u32,
    height: u32,
    feedback: f32,
    reset_mode: u32,
    history_cap: u32,
    traced_mask: u32,
    casting_mask: u32,
    denoise_radius: u32,
}

impl TemporalParams {
    /// The values for one surface in one frame.
    pub(super) fn new(frame: &RenderFrame, size: (u32, u32), reset_mode: u32) -> Self {
        let settings = &frame.ray_tracing_settings;
        let casting_mask = casting_lights(&frame.lights).mask;
        Self {
            width: size.0.max(1),
            height: size.1.max(1),
            feedback: settings.temporal_feedback.clamp(0.02, 1.0),
            reset_mode,
            history_cap: HISTORY_LENGTH_RELIGHT_CAP,
            traced_mask: lights_traced_this_frame(
                casting_mask,
                settings.shadow_lights_per_frame,
                frame.sequence as u32,
            ),
            casting_mask,
            denoise_radius: settings.denoise_radius,
        }
    }

    /// The uniform buffer the values are written to.
    pub(super) fn create_buffer(device: &wgpu::Device) -> wgpu::Buffer {
        create_uniform_buffer(device, "temporal_params", size_of::<Self>() as u64)
    }
}

/// One entry point of the shader: the parameters at binding 0, then storage buffers.
pub(super) struct TemporalKernel {
    label: &'static str,
    bindings: Vec<u32>,
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::ComputePipeline,
}

impl TemporalKernel {
    pub(super) fn shader(device: &wgpu::Device) -> wgpu::ShaderModule {
        shader_module(device, "temporal_compute", SHADER)
    }

    /// `written` are the bindings the entry point writes; it only reads the others.
    pub(super) fn new(
        device: &wgpu::Device,
        shader: &wgpu::ShaderModule,
        entry_point: &'static str,
        bindings: &[u32],
        written: &[u32],
    ) -> Self {
        let stage = wgpu::ShaderStages::COMPUTE;
        let mut entries = vec![uniform_buffer_entry(0, stage)];
        for binding in bindings {
            let read_only = !written.contains(binding);
            entries.push(storage_buffer_entry(*binding, stage, read_only));
        }
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some(entry_point),
            entries: &entries,
        });
        let layouts = [Some(layout.clone()), None, None, None];
        Self {
            label: entry_point,
            bindings: bindings.to_vec(),
            layout,
            pipeline: compute_pipeline(device, entry_point, shader, entry_point, &layouts),
        }
    }

    /// Runs it over every pixel of the surface being drawn, with `buffers` in binding order.
    pub(super) fn dispatch(
        &self,
        renderer: &mut Renderer,
        params: &wgpu::Buffer,
        buffers: &[pill_renderer_api::gpu::BufferId],
    ) -> Result<()> {
        let Renderer {
            state,
            objects,
            recording,
            ..
        } = renderer;
        let recording = recording.as_mut().ok_or_else(not_drawing)?;
        let mut entries = vec![wgpu::BindGroupEntry {
            binding: 0,
            resource: params.as_entire_binding(),
        }];
        for (binding, buffer) in self.bindings.iter().zip(buffers) {
            let buffer = objects.buffer(&state.renderer_resource_storage, *buffer)?;
            entries.push(wgpu::BindGroupEntry {
                binding: *binding,
                resource: buffer.as_entire_binding(),
            });
        }
        let group = state.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(self.label),
            layout: &self.layout,
            entries: &entries,
        });
        let (width, height) = recording.size;
        let mut pass = recording
            .encoder
            .begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some(self.label),
                timestamp_writes: None,
            });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(width.max(1).div_ceil(8), height.max(1).div_ceil(8), 1);
        Ok(())
    }
}

/// `follows_switch` says the pipeline replaced one that traced other signals.
pub(crate) struct TemporalPass {
    gbuffer: PackedGBuffer,
    signals: Vec<DenoisedSignal>,
    lengths: PixelBuffer,
    follows_switch: bool,
    kernels: Vec<TemporalKernel>,
}

impl TemporalPass {
    pub(crate) fn new(
        device: &wgpu::Device,
        gbuffer: PackedGBuffer,
        signals: Vec<DenoisedSignal>,
        lengths: PixelBuffer,
        follows_switch: bool,
    ) -> Self {
        let shader = TemporalKernel::shader(device);
        let kernel = |signal: &DenoisedSignal| {
            let (entry_point, [raw, last, history]) = match signal.kind {
                SignalKind::Shadow => ("shadow_main", [6, 7, 8]),
                SignalKind::Indirect => ("indirect_main", [12, 14, 15]),
                SignalKind::Reflection => ("reflection_main", [40, 41, 42]),
            };
            let bindings = [1, 2, 3, 4, 5, raw, last, history];
            TemporalKernel::new(device, &shader, entry_point, &bindings, &[5, history])
        };
        Self {
            kernels: signals.iter().map(kernel).collect(),
            gbuffer,
            signals,
            lengths,
            follows_switch,
        }
    }

    /// Says when the earlier frames no longer fit this one, and returns how the shader treats them.
    fn reset_mode(&self, last: Option<SeenFrame>, now: &SeenFrame, surface: SurfaceId) -> u32 {
        let flags = match last {
            None => ResetFlags {
                renderer_rebuilt: !self.follows_switch,
                role_switched: self.follows_switch,
                ..Default::default()
            },
            Some(last) => ResetFlags {
                surface_resized: last.size != now.size,
                restore_epoch_moved: last.restore_epoch != now.restore_epoch,
                light_block_changed: light_block_changed(&last.lights, &now.lights),
                camera_cut: is_camera_cut(&last.camera, &now.camera),
                ..Default::default()
            },
        };
        let Some(reason) = winning_reset_reason(flags) else {
            return RESET_MODE_NONE;
        };
        info!(
            target: telemetry_target::RENDERING,
            surface = surface.0,
            reset = reason.as_str(),
            "traced history"
        );
        if reason.is_partial() {
            RESET_MODE_RELIGHT
        } else {
            RESET_MODE_FULL
        }
    }
}

/// What a surface's last frame looked like, to tell when its history no longer fits.
#[derive(Clone, Copy)]
struct SeenFrame {
    size: (u32, u32),
    lights: LightBlock,
    restore_epoch: u64,
    camera: CameraCutState,
}

pub(crate) struct TemporalGpu {
    params: wgpu::Buffer,
    seen: Option<SeenFrame>,
}

impl Pass for TemporalPass {
    type Gpu = TemporalGpu;

    fn name(&self) -> &str {
        "temporal.accumulate"
    }

    fn io(&self, io: &mut PassIo) {
        self.gbuffer.read_by(io);
        io.read(self.gbuffer.previous);
        for signal in &self.signals {
            io.read(signal.raw);
            io.write(signal.history);
        }
        io.write(self.lengths);
    }

    fn init(&self, ctx: &mut InitContext<'_>) -> Result<TemporalGpu> {
        Ok(TemporalGpu {
            params: TemporalParams::create_buffer(&renderer(ctx.gpu)?.state.device),
            seen: None,
        })
    }

    fn draw(&mut self, gpu: &mut TemporalGpu, frame: &mut FrameContext<'_>) -> Result<()> {
        let view = frame.view();
        let shared = [
            frame.buffer(self.gbuffer.geometry)?,
            frame.buffer(self.gbuffer.surface)?,
            frame.last_buffer(self.gbuffer.previous)?,
            frame.last_buffer(self.lengths)?,
            frame.buffer(self.lengths)?,
        ];
        let mut own = Vec::with_capacity(self.signals.len());
        for signal in &self.signals {
            own.push([
                frame.buffer(signal.raw)?,
                frame.last_buffer(signal.history)?,
                frame.buffer(signal.history)?,
            ]);
        }
        let data = frame.data;
        let renderer = renderer(frame.gpu)?;
        let drawn = renderer.recording.as_ref().ok_or_else(not_drawing)?.camera;
        let camera = renderer.state.renderer_resource_storage.camera(drawn)?;
        let now = SeenFrame {
            size: view.size,
            lights: data.lights,
            restore_epoch: data.restore_epoch,
            camera: CameraCutState::new(&view.camera, &camera.parameters_data),
        };
        let reset_mode = self.reset_mode(gpu.seen.replace(now), &now, view.surface);
        let params = TemporalParams::new(data, view.size, reset_mode);
        let queue = &renderer.state.queue;
        queue.write_buffer(&gpu.params, 0, bytemuck::bytes_of(&params));
        for (kernel, own) in self.kernels.iter().zip(own) {
            let buffers = [&shared[..], &own].concat();
            kernel.dispatch(renderer, &gpu.params, &buffers)?;
        }
        Ok(())
    }
}
