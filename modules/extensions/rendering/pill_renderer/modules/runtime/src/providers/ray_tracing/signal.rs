//! # Responsibilities
//! - Holds what the traced passes share: later stages, bindings, and tracing one surface.

// External crates
use ash::vk;
use pill_renderer_api::pass::{FrameContext, InitContext, PixelBuffer};

// Current crate
use super::acceleration::TraceTarget;
use super::device::RawDevice;
use super::gbuffer::PackedGBuffer;
use super::trace_pipeline::{
    TraceBinding, TraceHitGroup, TracePipeline, TraceStage, TraceViewBlock,
};
use crate::error::{ErrorContext, Result};
use crate::gpu::readback::read_buffers_blocking;
use crate::passes::renderer;
use crate::renderer::not_drawing;
use crate::Renderer;

const MISS_STAGE: &[u8] = include_bytes!("../../../res/shaders/raytracing/scene_miss.spv");
const CLOSEST_HIT_STAGE: &[u8] =
    include_bytes!("../../../res/shaders/raytracing/scene_closesthit.spv");

// The bindings of `include/traced_common.hlsl`, the closest-hit stage and each output.
const STRUCTURE: u32 = 0;
const OUTPUT: u32 = 1;
const INSTANCES: u32 = 2;
const VERTICES: u32 = 3;
const INDICES: u32 = 4;
const SKY_TEXELS: u32 = 5;
const SKY_BLOCK: u32 = 6;
const FRAME_BLOCK: u32 = 7;
const VIEW_BLOCK: u32 = 9;
const GEOMETRY: u32 = 10;
const SURFACE: u32 = 11;

/// Light traced into one buffer per surface. Only the ray generation stage is the signal's own.
pub(crate) struct TracedSignal {
    pub(crate) label: &'static str,
    pub(crate) ray_generation: &'static [u8],
    pub(crate) reads_sky: bool,
}

/// What every ray generation stage is pushed.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct TracePushConstants {
    pub(crate) inverse_view_projection: [[f32; 4]; 4],
    pub(crate) width: u32,
    pub(crate) height: u32,
}

/// The buffers behind a signal's bindings.
pub(super) struct SignalBuffers {
    pub(super) output: vk::Buffer,
    pub(super) instances: vk::Buffer,
    pub(super) vertices: vk::Buffer,
    pub(super) indices: vk::Buffer,
    pub(super) sky_texels: vk::Buffer,
    pub(super) sky_block: vk::Buffer,
    pub(super) frame_block: vk::Buffer,
    pub(super) view_block: vk::Buffer,
    pub(super) geometry: vk::Buffer,
    pub(super) surface: vk::Buffer,
}

impl SignalBuffers {
    fn at(&self, binding: u32) -> vk::Buffer {
        match binding {
            OUTPUT => self.output,
            INSTANCES => self.instances,
            VERTICES => self.vertices,
            INDICES => self.indices,
            SKY_TEXELS => self.sky_texels,
            SKY_BLOCK => self.sky_block,
            FRAME_BLOCK => self.frame_block,
            VIEW_BLOCK => self.view_block,
            GEOMETRY => self.geometry,
            SURFACE => self.surface,
            _ => vk::Buffer::null(),
        }
    }
}

impl TracedSignal {
    /// Links this signal's ray generation with the shared stages.
    pub(super) fn pipeline(&self, raw: &RawDevice) -> std::result::Result<TracePipeline, String> {
        let stage = |spirv_bytes, stage_flags| TraceStage {
            spirv_bytes,
            stage_flags,
            label: self.label,
        };
        TracePipeline::new(
            raw,
            self.label,
            &[
                stage(self.ray_generation, vk::ShaderStageFlags::RAYGEN_KHR),
                stage(MISS_STAGE, vk::ShaderStageFlags::MISS_KHR),
                stage(CLOSEST_HIT_STAGE, vk::ShaderStageFlags::CLOSEST_HIT_KHR),
            ],
            &[
                TraceHitGroup::General { shader_index: 0 },
                TraceHitGroup::General { shader_index: 1 },
                TraceHitGroup::Triangles { shader_index: 2 },
            ],
            &self.bindings(),
            size_of::<TracePushConstants>() as u32,
        )
    }

    fn bindings(&self) -> Vec<TraceBinding> {
        let raygen = vk::ShaderStageFlags::RAYGEN_KHR;
        let hit = vk::ShaderStageFlags::CLOSEST_HIT_KHR;
        let structure = vk::DescriptorType::ACCELERATION_STRUCTURE_KHR;
        let storage = vk::DescriptorType::STORAGE_BUFFER;
        let uniform = vk::DescriptorType::UNIFORM_BUFFER;
        #[rustfmt::skip]
        let shared = [
            (STRUCTURE,   structure, raygen | hit),
            (OUTPUT,      storage,   raygen),
            (INSTANCES,   storage,   raygen | hit),
            (VERTICES,    storage,   hit),
            (INDICES,     storage,   hit),
            (FRAME_BLOCK, uniform,   raygen | hit),
            (VIEW_BLOCK,  uniform,   raygen),
            (GEOMETRY,    storage,   raygen),
            (SURFACE,     storage,   raygen),
        ];
        let sky = [(SKY_TEXELS, storage, raygen), (SKY_BLOCK, uniform, raygen)];
        let sky = sky.into_iter().filter(|_| self.reads_sky);
        shared
            .into_iter()
            .chain(sky)
            .map(|(binding, descriptor_type, stage_flags)| TraceBinding {
                binding,
                descriptor_type,
                stage_flags,
            })
            .collect()
    }

    /// Points a descriptor set of this signal's pipeline at the buffers it traces with.
    pub(super) fn write_set(
        &self,
        raw: &RawDevice,
        set: vk::DescriptorSet,
        structure: vk::AccelerationStructureKHR,
        buffers: &SignalBuffers,
    ) {
        let bindings = self.bindings();
        let mut structures = vk::WriteDescriptorSetAccelerationStructureKHR::default()
            .acceleration_structures(std::slice::from_ref(&structure));
        let whole_buffer = |binding: &TraceBinding| {
            [vk::DescriptorBufferInfo::default()
                .buffer(buffers.at(binding.binding))
                .range(vk::WHOLE_SIZE)]
        };
        let infos: Vec<_> = bindings[1..].iter().map(whole_buffer).collect();
        let write = |binding: &TraceBinding| {
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(binding.binding)
                .descriptor_type(binding.descriptor_type)
        };
        let structure_write = write(&bindings[0]).descriptor_count(1);
        let mut writes = vec![structure_write.push_next(&mut structures)];
        for (binding, info) in bindings[1..].iter().zip(&infos) {
            writes.push(write(binding).buffer_info(info));
        }
        // SAFETY: the set belongs to this frame slot, whose last frame is done with it, and every
        // object is alive for the submission that reads it.
        unsafe { raw.device().update_descriptor_sets(&writes, &[]) };
    }
}

/// Clears a traced output in a submission of its own. wgpu clears a buffer right before the first
/// use it sees, and it does not see a trace, so it would wipe the first one.
pub(super) fn clear_output(ctx: &mut InitContext<'_>, output: PixelBuffer) -> Result<()> {
    let output = ctx.buffer(output)?;
    let Renderer { state, objects, .. } = renderer(ctx.gpu)?;
    let output = objects.buffer(&state.renderer_resource_storage, output)?;
    let mut encoder = state
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("clear traced output"),
        });
    encoder.clear_buffer(output, 0, None);
    state.queue.submit([encoder.finish()]);
    Ok(())
}

/// Traces one signal over the surface being drawn.
pub(super) fn trace(
    frame: &mut FrameContext<'_>,
    signal: &TracedSignal,
    gbuffer: PackedGBuffer,
    output: PixelBuffer,
) -> Result<()> {
    let view = frame.view();
    let [geometry, surface, output] = [
        frame.buffer(gbuffer.geometry)?,
        frame.buffer(gbuffer.surface)?,
        frame.buffer(output)?,
    ];
    let Renderer {
        state,
        objects,
        recording,
        ..
    } = renderer(frame.gpu)?;
    let recording = recording.as_mut().ok_or_else(not_drawing)?;
    let storage = &state.renderer_resource_storage;
    let camera = storage.camera(recording.camera)?;
    let target = TraceTarget {
        surface_id: view.surface.0,
        view: TraceViewBlock::new(&camera.parameters_data, view.size),
        geometry: objects.buffer(storage, geometry)?,
        surface: objects.buffer(storage, surface)?,
        output: objects.buffer(storage, output)?,
    };
    let scene = state.ray_tracing.as_mut().context("no scene to trace")?;
    recording.record_apart(&state.device, signal.label, |encoder| {
        scene
            .trace(encoder, signal, &target)
            .context("the rays are not traced")
    })
}

/// How many frames a surface traced, up to the one whose result is counted for the log.
#[derive(Default)]
pub(crate) struct TracedFrames(u32);

impl TracedFrames {
    /// Counts a frame. True once: by the fourth the GPU finished whole frames to read back.
    pub(super) fn can_be_counted(&mut self) -> bool {
        self.0 = self.0.saturating_add(1);
        self.0 == 4
    }
}

/// Waits for the GPU and reads the buffers back, for the one log line of a traced signal.
pub(super) fn read_back<T>(
    frame: &mut FrameContext<'_>,
    buffers: &[PixelBuffer],
    read: impl FnOnce(&[&[u8]]) -> T,
) -> Result<T> {
    let mut ids = Vec::with_capacity(buffers.len());
    for buffer in buffers {
        ids.push(frame.buffer(*buffer)?);
    }
    let Renderer { state, objects, .. } = renderer(frame.gpu)?;
    let mut sources = Vec::with_capacity(ids.len());
    for id in ids {
        let buffer = objects.buffer(&state.renderer_resource_storage, id)?;
        sources.push((buffer, buffer.size()));
    }
    read_buffers_blocking(&state.device, &state.queue, "traced light", &sources, read)
        .context("the traced light cannot be read back")
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIGNAL: TracedSignal = TracedSignal {
        label: "test",
        ray_generation: &[],
        reads_sky: true,
    };

    #[test]
    fn the_push_block_is_the_matrix_then_the_size() {
        assert_eq!(size_of::<TracePushConstants>(), 72);
        assert_eq!(std::mem::offset_of!(TracePushConstants, width), 64);
    }

    #[test]
    fn only_a_signal_that_reads_the_sky_binds_it() {
        let without_sky = TracedSignal {
            reads_sky: false,
            ..SIGNAL
        };
        let numbers = |signal: &TracedSignal| {
            let bindings = signal.bindings().into_iter();
            bindings.map(|binding| binding.binding).collect::<Vec<_>>()
        };
        assert_eq!(numbers(&without_sky), [0, 1, 2, 3, 4, 7, 9, 10, 11]);
        assert_eq!(numbers(&SIGNAL), [0, 1, 2, 3, 4, 7, 9, 10, 11, 5, 6]);
    }

    #[test]
    fn traced_frames_are_counted_once_on_the_fourth() {
        let mut frames = TracedFrames::default();
        let counted: Vec<bool> = (0..6).map(|_| frames.can_be_counted()).collect();
        assert_eq!(counted, [false, false, false, true, false, false]);
    }
}
