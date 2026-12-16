//! The shadow pass: one ray tracing dispatch per surface that fills its mask.
//!
//! # Responsibilities
//!
//! - Build the shadow pipeline, its bindings and its sets over the shared
//!   [`TracePipeline`] ([`ShadowPass::new`]).
//! - Bind the frame's top-level structure, its frame block and the surface's
//!   mask, then record the dispatch into a wgpu command encoder
//!   ([`ShadowPass::record`]).
//! - Destroy every raw object it owns, before the device it was made on.
//!
//! # Design
//!
//! wgpu exposes no way to create a ray tracing pipeline or to dispatch one, so
//! the scaffolding is raw Vulkan and lives in `trace_pipeline`. This file keeps
//! only what the shadow pass declares: its stages, its bindings, its push block
//! and its dispatch. One descriptor set is kept per (frame slot, surface), by
//! the shared pipeline.

// Standard library
use std::mem;

// External crates
use ash::vk;

// Current crate
use crate::providers::ray_tracing::{
    device::RawDevice,
    trace_pipeline::{TraceBinding, TraceFrameBlock, TraceHitGroup, TracePipeline, TraceStage},
};

// =============================================================================
// Constants
// =============================================================================

/// The cooked ray generation stage.
const RAYGEN_STAGE: &[u8] = include_bytes!("../../../res/shaders/raytracing/shadow_raygen.spv");
/// The cooked miss stage, shared with the scene passes: the payload is the
/// same hit report.
const MISS_STAGE: &[u8] = include_bytes!("../../../res/shaders/raytracing/scene_miss.spv");
/// The cooked closest-hit stage, shared with the scene passes: the primary ray
/// reports the hit's geometric normal through the same scene tables.
const CLOSEST_HIT_STAGE: &[u8] =
    include_bytes!("../../../res/shaders/raytracing/scene_closesthit.spv");

/// The three stages, in the order the hit groups name them.
const STAGES: [TraceStage; 3] = [
    TraceStage {
        spirv_bytes: RAYGEN_STAGE,
        stage_flags: vk::ShaderStageFlags::RAYGEN_KHR,
        label: "shadow ray generation",
    },
    TraceStage {
        spirv_bytes: MISS_STAGE,
        stage_flags: vk::ShaderStageFlags::MISS_KHR,
        label: "shadow miss",
    },
    TraceStage {
        spirv_bytes: CLOSEST_HIT_STAGE,
        stage_flags: vk::ShaderStageFlags::CLOSEST_HIT_KHR,
        label: "shadow closest hit",
    },
];

/// One general group for the ray generation stage, one for the miss stage and
/// a triangle hit group for the closest-hit stage.
const HIT_GROUPS: [TraceHitGroup; 3] = [
    TraceHitGroup::General { shader_index: 0 },
    TraceHitGroup::General { shader_index: 1 },
    TraceHitGroup::Triangles { shader_index: 2 },
];

/// The set's bindings: the structure, the mask, the tables, the frame block,
/// the view block and the two G-buffer records the ray generation reads.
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
            binding: 9,
            descriptor_type: vk::DescriptorType::UNIFORM_BUFFER,
            stage_flags: vk::ShaderStageFlags::RAYGEN_KHR,
        },
        TraceBinding {
            binding: 10,
            descriptor_type: vk::DescriptorType::STORAGE_BUFFER,
            stage_flags: vk::ShaderStageFlags::RAYGEN_KHR,
        },
        TraceBinding {
            binding: 11,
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
/// the mask's size.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct ShadowPushConstants {
    /// Clip space back to world space, column major.
    pub(crate) inverse_view_projection: [[f32; 4]; 4],
    /// How many pixels wide the mask is.
    pub(crate) width: u32,
    /// How many pixels tall the mask is.
    pub(crate) height: u32,
}

/// What one surface's dispatch traces against and where its mask goes.
pub(crate) struct ShadowDispatch {
    /// The mask buffer the ray generation stage writes, as a Vulkan handle.
    pub(crate) mask: vk::Buffer,
    /// The frame's instance table, as a Vulkan handle.
    pub(crate) instances: vk::Buffer,
    /// The pool the instances' vertices and normals live in.
    pub(crate) instance_pool: vk::Buffer,
    /// The pool's indices.
    pub(crate) instance_pool_indices: vk::Buffer,
    /// The top-level structure the frame built.
    pub(crate) top_level: vk::AccelerationStructureKHR,
    /// The frame slot's frame block, as a Vulkan handle.
    pub(crate) frame_block: vk::Buffer,
    /// The view block for this frame slot and surface.
    pub(crate) view_block: vk::Buffer,
    /// The primary G-buffer geometry record.
    pub(crate) gbuffer_geometry: vk::Buffer,
    /// The primary G-buffer surface record.
    pub(crate) gbuffer_surface: vk::Buffer,
    /// The mask's width and height in pixels.
    pub(crate) mask_size: (u32, u32),
    /// The surface camera's world-to-clip matrix, inverted.
    pub(crate) inverse_view_projection: [[f32; 4]; 4],
    /// The surface the dispatch fills, so two surfaces keep their own sets.
    pub(crate) surface_index: u32,
    /// Which slot of the frame ring the structure came from.
    pub(crate) frame_slot_index: usize,
}

// =============================================================================
// Shadow pass
// =============================================================================

/// The shadow pass: the shared traced pipeline with the shadow bindings.
pub(crate) struct ShadowPass {
    /// The pipeline, its binding table and the per-(slot, surface) sets.
    pipeline: TracePipeline,
}

impl ShadowPass {
    /// Builds the pipeline, its layout and its binding table.
    ///
    /// # Errors
    ///
    /// Returns a message when a stage module, a layout, the pipeline, the group
    /// handles or the binding table cannot be built. The renderer warns once
    /// for that surface and draws it without shadows; a later frame tries
    /// again.
    pub(crate) fn new(raw: &RawDevice) -> Result<Self, String> {
        let pipeline = TracePipeline::new(
            raw,
            "shadow",
            &STAGES,
            &HIT_GROUPS,
            &bindings(),
            mem::size_of::<ShadowPushConstants>() as u32,
        )?;
        Ok(Self { pipeline })
    }

    /// Records one surface's dispatch: bind the frame's top-level structure, its
    /// light block and the surface's mask, then trace one ray per pixel.
    ///
    /// # Errors
    ///
    /// Returns a message when the descriptor set for this dispatch cannot be
    /// allocated.
    pub(crate) fn record_dispatch(
        &mut self,
        raw: &RawDevice,
        command_buffer: vk::CommandBuffer,
        dispatch: ShadowDispatch,
    ) -> Result<(), String> {
        let descriptor_set = self.pipeline.descriptor_set_for(
            raw,
            dispatch.frame_slot_index,
            dispatch.surface_index,
        )?;
        write_bindings(raw, descriptor_set, &dispatch);
        let push_constants = ShadowPushConstants {
            inverse_view_projection: dispatch.inverse_view_projection,
            width: dispatch.mask_size.0.max(1),
            height: dispatch.mask_size.1.max(1),
        };
        // SAFETY: every handle bound here was created on this device and stays
        // alive for the submission this command buffer becomes, and the set is
        // this pipeline's own.
        unsafe {
            self.pipeline.record_dispatch(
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

/// Points `descriptor_set` at the dispatch's structure, mask and frame block.
fn write_bindings(raw: &RawDevice, descriptor_set: vk::DescriptorSet, dispatch: &ShadowDispatch) {
    let mut acceleration_structure = vk::WriteDescriptorSetAccelerationStructureKHR::default()
        .acceleration_structures(std::slice::from_ref(&dispatch.top_level));
    let structure_write = vk::WriteDescriptorSet::default()
        .dst_set(descriptor_set)
        .dst_binding(0)
        .descriptor_type(vk::DescriptorType::ACCELERATION_STRUCTURE_KHR)
        .descriptor_count(1)
        .push_next(&mut acceleration_structure);
    let mask_info = vk::DescriptorBufferInfo::default()
        .buffer(dispatch.mask)
        .offset(0)
        .range(vk::WHOLE_SIZE);
    let mask_write = vk::WriteDescriptorSet::default()
        .dst_set(descriptor_set)
        .dst_binding(1)
        .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
        .descriptor_count(1)
        .buffer_info(std::slice::from_ref(&mask_info));
    let buffer_info = |buffer: vk::Buffer| {
        [vk::DescriptorBufferInfo::default()
            .buffer(buffer)
            .offset(0)
            .range(vk::WHOLE_SIZE)]
    };
    let instance_info = buffer_info(dispatch.instances);
    let instance_pool_info = buffer_info(dispatch.instance_pool);
    let instance_pool_indices_info = buffer_info(dispatch.instance_pool_indices);
    let frame_block_info = [vk::DescriptorBufferInfo::default()
        .buffer(dispatch.frame_block)
        .offset(0)
        .range(mem::size_of::<TraceFrameBlock>() as vk::DeviceSize)];
    let view_block_info = [vk::DescriptorBufferInfo::default()
        .buffer(dispatch.view_block)
        .offset(0)
        .range(
            mem::size_of::<crate::providers::ray_tracing::trace_pipeline::TraceViewBlock>()
                as vk::DeviceSize,
        )];
    let gbuffer_geometry_info = buffer_info(dispatch.gbuffer_geometry);
    let gbuffer_surface_info = buffer_info(dispatch.gbuffer_surface);
    let instance_write = vk::WriteDescriptorSet::default()
        .dst_set(descriptor_set)
        .dst_binding(2)
        .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
        .descriptor_count(1)
        .buffer_info(&instance_info);
    let instance_pool_write = vk::WriteDescriptorSet::default()
        .dst_set(descriptor_set)
        .dst_binding(3)
        .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
        .descriptor_count(1)
        .buffer_info(&instance_pool_info);
    let instance_pool_indices_write = vk::WriteDescriptorSet::default()
        .dst_set(descriptor_set)
        .dst_binding(4)
        .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
        .descriptor_count(1)
        .buffer_info(&instance_pool_indices_info);
    let frame_block_write = vk::WriteDescriptorSet::default()
        .dst_set(descriptor_set)
        .dst_binding(7)
        .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER)
        .descriptor_count(1)
        .buffer_info(&frame_block_info);
    let view_block_write = vk::WriteDescriptorSet::default()
        .dst_set(descriptor_set)
        .dst_binding(9)
        .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER)
        .descriptor_count(1)
        .buffer_info(&view_block_info);
    let gbuffer_geometry_write = vk::WriteDescriptorSet::default()
        .dst_set(descriptor_set)
        .dst_binding(10)
        .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
        .descriptor_count(1)
        .buffer_info(&gbuffer_geometry_info);
    let gbuffer_surface_write = vk::WriteDescriptorSet::default()
        .dst_set(descriptor_set)
        .dst_binding(11)
        .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
        .descriptor_count(1)
        .buffer_info(&gbuffer_surface_info);
    // SAFETY: the set belongs to this pipeline's pool, and every write names
    // live objects of this device.
    unsafe {
        raw.device().update_descriptor_sets(
            &[
                structure_write,
                mask_write,
                instance_write,
                instance_pool_write,
                instance_pool_indices_write,
                frame_block_write,
                view_block_write,
                gbuffer_geometry_write,
                gbuffer_surface_write,
            ],
            &[],
        );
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
        assert_eq!(mem::size_of::<ShadowPushConstants>(), 72);
    }
}
