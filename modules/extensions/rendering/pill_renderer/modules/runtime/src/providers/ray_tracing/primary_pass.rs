//! The primary G-buffer pass: one ray tracing dispatch per surface that
//! traces the camera ray once per pixel and writes the packed G-buffer.
//!
//! # Responsibilities
//!
//! - Build the primary pipeline, its bindings and its sets over the shared
//!   [`TracePipeline`] ([`PrimaryPass::new`]).
//! - Bind the frame's top-level structure, the instance and geometry tables,
//!   the frame block, the view block and the three G-buffer outputs, then
//!   record the dispatch ([`PrimaryPass::record`]).
//! - Destroy every raw object it owns, before the device it was made on.
//!
//! # Design
//!
//! The shadow pass is the template; the scaffolding lives in `trace_pipeline`.
//! This pass is the one that traces the camera ray. The shadow, indirect and
//! reflection passes read the buffers it writes and trace no primary ray of
//! their own.

// Standard library
use std::mem;

// External crates
use ash::vk;

// Current crate
use crate::providers::ray_tracing::{
    device::RawDevice,
    trace_pipeline::{
        TraceBinding, TraceFrameBlock, TraceHitGroup, TracePipeline, TraceStage, TraceViewBlock,
    },
};

// =============================================================================
// Constants
// =============================================================================

/// The cooked ray generation stage.
const RAYGEN_STAGE: &[u8] = include_bytes!("../../../res/shaders/raytracing/primary_raygen.spv");
/// The cooked miss stage.
const MISS_STAGE: &[u8] = include_bytes!("../../../res/shaders/raytracing/scene_miss.spv");
/// The cooked closest-hit stage.
const CLOSEST_HIT_STAGE: &[u8] =
    include_bytes!("../../../res/shaders/raytracing/scene_closesthit.spv");

/// The three stages, in the order the hit groups name them.
const STAGES: [TraceStage; 3] = [
    TraceStage {
        bytes: RAYGEN_STAGE,
        stage: vk::ShaderStageFlags::RAYGEN_KHR,
        label: "primary ray generation",
    },
    TraceStage {
        bytes: MISS_STAGE,
        stage: vk::ShaderStageFlags::MISS_KHR,
        label: "primary miss",
    },
    TraceStage {
        bytes: CLOSEST_HIT_STAGE,
        stage: vk::ShaderStageFlags::CLOSEST_HIT_KHR,
        label: "primary closest hit",
    },
];

/// One general group for the ray generation stage, one for the miss stage and
/// a triangle hit group for the closest-hit stage.
const HIT_GROUPS: [TraceHitGroup; 3] = [
    TraceHitGroup::General { shader_index: 0 },
    TraceHitGroup::General { shader_index: 1 },
    TraceHitGroup::Triangles { shader_index: 2 },
];

/// The set's bindings: the structure, the three G-buffer outputs, the tables
/// the closest hit reads, the frame block and the view block.
fn bindings() -> [TraceBinding; 9] {
    [
        TraceBinding {
            binding: 0,
            descriptor_type: vk::DescriptorType::ACCELERATION_STRUCTURE_KHR,
            stage_flags: vk::ShaderStageFlags::RAYGEN_KHR | vk::ShaderStageFlags::CLOSEST_HIT_KHR,
        },
        TraceBinding {
            binding: 1,
            descriptor_type: vk::DescriptorType::STORAGE_BUFFER,
            stage_flags: vk::ShaderStageFlags::RAYGEN_KHR,
        },
        TraceBinding {
            binding: 2,
            descriptor_type: vk::DescriptorType::STORAGE_BUFFER,
            stage_flags: vk::ShaderStageFlags::RAYGEN_KHR | vk::ShaderStageFlags::CLOSEST_HIT_KHR,
        },
        TraceBinding {
            binding: 3,
            descriptor_type: vk::DescriptorType::STORAGE_BUFFER,
            stage_flags: vk::ShaderStageFlags::CLOSEST_HIT_KHR,
        },
        TraceBinding {
            binding: 4,
            descriptor_type: vk::DescriptorType::STORAGE_BUFFER,
            stage_flags: vk::ShaderStageFlags::CLOSEST_HIT_KHR,
        },
        TraceBinding {
            binding: 7,
            descriptor_type: vk::DescriptorType::UNIFORM_BUFFER,
            stage_flags: vk::ShaderStageFlags::RAYGEN_KHR | vk::ShaderStageFlags::CLOSEST_HIT_KHR,
        },
        TraceBinding {
            binding: 8,
            descriptor_type: vk::DescriptorType::STORAGE_BUFFER,
            stage_flags: vk::ShaderStageFlags::RAYGEN_KHR,
        },
        TraceBinding {
            binding: 9,
            descriptor_type: vk::DescriptorType::UNIFORM_BUFFER,
            stage_flags: vk::ShaderStageFlags::RAYGEN_KHR,
        },
        TraceBinding {
            binding: 10,
            descriptor_type: vk::DescriptorType::STORAGE_BUFFER,
            stage_flags: vk::ShaderStageFlags::RAYGEN_KHR,
        },
    ]
}

// =============================================================================
// Push constants
// =============================================================================

/// The values the ray generation stage reads for one dispatch, laid out as its
/// `TracePush` declares them: the surface camera's inverse view-projection and
/// the buffer's size.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct PrimaryPushConstants {
    /// Clip space back to world space, column major.
    pub(crate) inverse_view_projection: [[f32; 4]; 4],
    /// How many pixels wide the buffers are.
    pub(crate) width: u32,
    /// How many pixels tall the buffers are.
    pub(crate) height: u32,
}

/// What one surface's dispatch traces against and where its G-buffer goes.
pub(crate) struct PrimaryDispatch {
    /// The geometry record buffer, as a Vulkan handle.
    pub(crate) geometry: vk::Buffer,
    /// The surface record buffer, as a Vulkan handle.
    pub(crate) surface_buffer: vk::Buffer,
    /// The previous record buffer, as a Vulkan handle.
    pub(crate) previous: vk::Buffer,
    /// The frame's instance table, as a Vulkan handle.
    pub(crate) instances: vk::Buffer,
    /// The pool the instances' vertices and normals live in.
    pub(crate) pool: vk::Buffer,
    /// The pool's indices.
    pub(crate) pool_indices: vk::Buffer,
    /// The top-level structure the frame built.
    pub(crate) top_level: vk::AccelerationStructureKHR,
    /// The frame slot's frame block, as a Vulkan handle.
    pub(crate) frame_block: vk::Buffer,
    /// The view block for this frame slot and surface, as a Vulkan handle.
    pub(crate) view_block: vk::Buffer,
    /// The buffers' width and height in pixels.
    pub(crate) size: (u32, u32),
    /// The surface camera's world-to-clip matrix, inverted.
    pub(crate) inverse_view_projection: [[f32; 4]; 4],
    /// The surface the dispatch fills, so two surfaces keep their own sets.
    pub(crate) surface: u32,
    /// Which slot of the frame ring the structure came from.
    pub(crate) slot: usize,
}

// =============================================================================
// Primary pass
// =============================================================================

/// The primary pass: the shared traced pipeline with the G-buffer bindings.
pub(crate) struct PrimaryPass {
    /// The pipeline, its binding table and the per-(slot, surface) sets.
    pipeline: TracePipeline,
}

impl PrimaryPass {
    /// Builds the pipeline, its layout and its binding table.
    ///
    /// # Errors
    ///
    /// Returns a message when a stage module, a layout, the pipeline, the group
    /// handles or the binding table cannot be built.
    pub(crate) fn new(raw: &RawDevice) -> Result<Self, String> {
        let pipeline = TracePipeline::new(
            raw,
            "primary",
            &STAGES,
            &HIT_GROUPS,
            &bindings(),
            mem::size_of::<PrimaryPushConstants>() as u32,
        )?;
        Ok(Self { pipeline })
    }

    /// Records one surface's dispatch: bind the frame's structure, its tables,
    /// the frame and view blocks and the three G-buffer outputs, then trace one
    /// ray per pixel.
    ///
    /// # Errors
    ///
    /// Returns a message when the descriptor set for this dispatch cannot be
    /// allocated.
    pub(crate) fn record(
        &mut self,
        raw: &RawDevice,
        command_buffer: vk::CommandBuffer,
        dispatch: PrimaryDispatch,
    ) -> Result<(), String> {
        let descriptor_set =
            self.pipeline
                .descriptor_set_for(raw, dispatch.slot, dispatch.surface)?;
        write_bindings(raw, descriptor_set, &dispatch);
        let push_constants = PrimaryPushConstants {
            inverse_view_projection: dispatch.inverse_view_projection,
            width: dispatch.size.0.max(1),
            height: dispatch.size.1.max(1),
        };
        // SAFETY: every handle bound here was created on this device and stays
        // alive for the submission this command buffer becomes, and the set is
        // this pipeline's own.
        unsafe {
            self.pipeline.record(
                raw,
                command_buffer,
                descriptor_set,
                bytemuck::bytes_of(&push_constants),
                push_constants.width,
                push_constants.height,
            );
        }
        Ok(())
    }

    /// Gives back this pass's descriptor sets for `surface`, because the
    /// surface went away.
    ///
    /// # Safety
    ///
    /// No submitted command still reads a set of `surface`.
    pub(crate) unsafe fn release_surface(&mut self, raw: &RawDevice, surface: u32) {
        // SAFETY: forwarded from this method's contract.
        unsafe { self.pipeline.release_surface(raw, surface) };
    }

    /// Destroys every raw object the pass owns.
    ///
    /// # Safety
    ///
    /// No command still uses the pipeline, the table or the sets.
    pub(crate) unsafe fn destroy(self, raw: &RawDevice) {
        // SAFETY: forwarded from this method's contract.
        unsafe { self.pipeline.destroy(raw) };
    }
}

/// Points `descriptor_set` at the dispatch's structure, tables, blocks and
/// G-buffer outputs.
fn write_bindings(raw: &RawDevice, descriptor_set: vk::DescriptorSet, dispatch: &PrimaryDispatch) {
    let mut acceleration_structure = vk::WriteDescriptorSetAccelerationStructureKHR::default()
        .acceleration_structures(std::slice::from_ref(&dispatch.top_level));
    let structure_write = vk::WriteDescriptorSet::default()
        .dst_set(descriptor_set)
        .dst_binding(0)
        .descriptor_type(vk::DescriptorType::ACCELERATION_STRUCTURE_KHR)
        .descriptor_count(1)
        .push_next(&mut acceleration_structure);
    let buffer_info = |buffer: vk::Buffer| {
        [vk::DescriptorBufferInfo::default()
            .buffer(buffer)
            .offset(0)
            .range(vk::WHOLE_SIZE)]
    };
    let geometry_info = buffer_info(dispatch.geometry);
    let instance_info = buffer_info(dispatch.instances);
    let pool_info = buffer_info(dispatch.pool);
    let index_info = buffer_info(dispatch.pool_indices);
    let surface_info = buffer_info(dispatch.surface_buffer);
    let previous_info = buffer_info(dispatch.previous);
    let frame_block_info = [vk::DescriptorBufferInfo::default()
        .buffer(dispatch.frame_block)
        .offset(0)
        .range(mem::size_of::<TraceFrameBlock>() as vk::DeviceSize)];
    let view_block_info = [vk::DescriptorBufferInfo::default()
        .buffer(dispatch.view_block)
        .offset(0)
        .range(mem::size_of::<TraceViewBlock>() as vk::DeviceSize)];
    let geometry_write = vk::WriteDescriptorSet::default()
        .dst_set(descriptor_set)
        .dst_binding(1)
        .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
        .descriptor_count(1)
        .buffer_info(&geometry_info);
    let instance_write = vk::WriteDescriptorSet::default()
        .dst_set(descriptor_set)
        .dst_binding(2)
        .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
        .descriptor_count(1)
        .buffer_info(&instance_info);
    let pool_write = vk::WriteDescriptorSet::default()
        .dst_set(descriptor_set)
        .dst_binding(3)
        .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
        .descriptor_count(1)
        .buffer_info(&pool_info);
    let index_write = vk::WriteDescriptorSet::default()
        .dst_set(descriptor_set)
        .dst_binding(4)
        .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
        .descriptor_count(1)
        .buffer_info(&index_info);
    let frame_block_write = vk::WriteDescriptorSet::default()
        .dst_set(descriptor_set)
        .dst_binding(7)
        .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER)
        .descriptor_count(1)
        .buffer_info(&frame_block_info);
    let surface_write = vk::WriteDescriptorSet::default()
        .dst_set(descriptor_set)
        .dst_binding(8)
        .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
        .descriptor_count(1)
        .buffer_info(&surface_info);
    let view_block_write = vk::WriteDescriptorSet::default()
        .dst_set(descriptor_set)
        .dst_binding(9)
        .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER)
        .descriptor_count(1)
        .buffer_info(&view_block_info);
    let previous_write = vk::WriteDescriptorSet::default()
        .dst_set(descriptor_set)
        .dst_binding(10)
        .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
        .descriptor_count(1)
        .buffer_info(&previous_info);
    let writes = [
        structure_write,
        geometry_write,
        instance_write,
        pool_write,
        index_write,
        frame_block_write,
        surface_write,
        view_block_write,
        previous_write,
    ];
    // SAFETY: the set belongs to this pipeline's pool, and every write names
    // live objects of this device.
    unsafe {
        raw.device().update_descriptor_sets(&writes, &[]);
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_push_constant_block_holds_the_matrix_and_the_size() {
        assert_eq!(mem::size_of::<PrimaryPushConstants>(), 72);
    }
}
