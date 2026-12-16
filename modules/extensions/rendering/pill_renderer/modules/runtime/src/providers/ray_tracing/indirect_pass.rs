//! The indirect lighting pass: one ray tracing dispatch per surface that fills
//! its bounced radiance and its ambient occlusion.
//!
//! # Responsibilities
//!
//! - Build the indirect pipeline and its bindings over the shared
//!   [`TracePipeline`] ([`IndirectPass::new`]).
//! - Fill a descriptor set with the frame's top-level structure, the frame
//!   block, the two buffers the ray generation stage writes, the three tables
//!   the closest hit reads and the sky, then record the dispatch
//!   ([`IndirectPass::record`]).
//! - Destroy every raw object it owns, before the device it was made on.
//!
//! # Design
//!
//! The reflection pass shares the closest-hit and miss stages and the same
//! bindings for them, so this pass declares the same binding numbers and adds
//! its own two outputs among them. The scaffolding lives in `trace_pipeline`.

// Standard library
use std::mem;

// External crates
use ash::vk;
// The sky's uniform block, shared with the lit shader's binding.
use pill_rendering_shaders::layouts::SkyBlock;

// Current crate
use crate::providers::ray_tracing::{
    device::RawDevice,
    memory::{MemoryUse, RawBuffer},
    reflection_pass::TracedSky,
    trace_pipeline::{TraceBinding, TraceFrameBlock, TraceHitGroup, TracePipeline, TraceStage},
};

// =============================================================================
// Constants
// =============================================================================

/// The cooked ray generation stage.
const RAYGEN_STAGE: &[u8] = include_bytes!("../../../res/shaders/raytracing/indirect_raygen.spv");
/// The cooked miss stage, shared with the reflection pass: the payload is the
/// same hit report.
const MISS_STAGE: &[u8] = include_bytes!("../../../res/shaders/raytracing/scene_miss.spv");
/// The cooked closest-hit stage, shared with the reflection pass for the same
/// reason.
const CLOSEST_HIT_STAGE: &[u8] =
    include_bytes!("../../../res/shaders/raytracing/scene_closesthit.spv");

/// The three stages, in the order the hit groups name them.
const SHADER_STAGES: [TraceStage; 3] = [
    TraceStage {
        spirv_bytes: RAYGEN_STAGE,
        stage_flags: vk::ShaderStageFlags::RAYGEN_KHR,
        label: "indirect ray generation",
    },
    TraceStage {
        spirv_bytes: MISS_STAGE,
        stage_flags: vk::ShaderStageFlags::MISS_KHR,
        label: "indirect miss",
    },
    TraceStage {
        spirv_bytes: CLOSEST_HIT_STAGE,
        stage_flags: vk::ShaderStageFlags::CLOSEST_HIT_KHR,
        label: "indirect closest hit",
    },
];

/// One general group for the ray generation stage, one for the miss stage and
/// a triangle hit group for the closest-hit stage.
const HIT_GROUPS: [TraceHitGroup; 3] = [
    TraceHitGroup::General { shader_index: 0 },
    TraceHitGroup::General { shader_index: 1 },
    TraceHitGroup::Triangles { shader_index: 2 },
];

/// The set's bindings: the structure, the diffuse buffer, the three tables, the
/// sky, the frame block and the occlusion buffer.
fn descriptor_bindings() -> [TraceBinding; 12] {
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
            binding: 5,
            descriptor_type: vk::DescriptorType::STORAGE_BUFFER,
            stage_flags: vk::ShaderStageFlags::RAYGEN_KHR,
        },
        TraceBinding {
            binding: 6,
            descriptor_type: vk::DescriptorType::UNIFORM_BUFFER,
            stage_flags: vk::ShaderStageFlags::RAYGEN_KHR,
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
/// `TracePush` declares them.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct IndirectPushConstants {
    /// Clip space back to world space, column major.
    pub(crate) inverse_view_projection: [[f32; 4]; 4],
    /// How many pixels wide the surface buffers are.
    pub(crate) width: u32,
    /// How many pixels tall the surface buffers are.
    pub(crate) height: u32,
}

// =============================================================================
// Dispatch
// =============================================================================

/// What one surface's dispatch traces against and where its two outputs go.
pub(crate) struct IndirectDispatch {
    /// The diffuse buffer the ray generation stage writes, as a Vulkan handle.
    pub(crate) diffuse_buffer: vk::Buffer,
    /// The occlusion buffer the ray generation stage writes, as a Vulkan
    /// handle.
    pub(crate) occlusion_buffer: vk::Buffer,
    /// The frame's instance table, as a Vulkan handle.
    pub(crate) instances: vk::Buffer,
    /// The pool the instances' vertices and normals live in.
    pub(crate) instance_pool: vk::Buffer,
    /// The pool's indices.
    pub(crate) instance_pool_indices: vk::Buffer,
    /// The top-level structure the frame built.
    pub(crate) top_level_structure: vk::AccelerationStructureKHR,
    /// The frame slot's frame block, as a Vulkan handle.
    pub(crate) frame_block: vk::Buffer,
    /// The view block for this frame slot and surface.
    pub(crate) view_block: vk::Buffer,
    /// The primary G-buffer geometry record.
    pub(crate) gbuffer_geometry: vk::Buffer,
    /// The primary G-buffer surface record.
    pub(crate) gbuffer_surface: vk::Buffer,
    /// The surface buffers' width and height in pixels.
    pub(crate) surface_size: (u32, u32),
    /// The surface camera's world-to-clip matrix, inverted.
    pub(crate) inverse_view_projection: [[f32; 4]; 4],
    /// The surface the dispatch fills, so two surfaces keep their own sets.
    pub(crate) surface_index: u32,
    /// Which slot of the frame ring the structure came from.
    pub(crate) frame_slot_index: usize,
    /// The panorama the rays that leave the scene return, as a Vulkan handle,
    /// and how the sky pass draws it.
    pub(crate) sky: TracedSky,
}

// =============================================================================
// Indirect pass
// =============================================================================

/// The indirect lighting pass: the shared traced pipeline with the indirect
/// bindings and the sky buffers.
pub(crate) struct IndirectPass {
    /// The pipeline, its binding table and the per-(slot, surface) sets.
    pipeline: TracePipeline,
    /// What the sky looks like this dispatch, rewritten for every frame.
    sky_parameters: RawBuffer,
    /// The texel binding points here when the frame has no panorama.
    sky_stand_in: RawBuffer,
}

impl IndirectPass {
    /// Builds the pipeline, its layout and its binding table.
    ///
    /// # Errors
    ///
    /// Returns a message when a stage module, a layout, the pipeline, the group
    /// handles, the binding table or the sky buffers cannot be built. The
    /// renderer warns once for that surface and draws it without traced
    /// indirect light; a later frame tries again.
    pub(crate) fn new(raw: &RawDevice) -> Result<Self, String> {
        let pipeline = TracePipeline::new(
            raw,
            "indirect",
            &SHADER_STAGES,
            &HIT_GROUPS,
            &descriptor_bindings(),
            mem::size_of::<IndirectPushConstants>() as u32,
        )?;
        let sky_parameters = RawBuffer::new(
            raw,
            mem::size_of::<SkyBlock>() as vk::DeviceSize,
            vk::BufferUsageFlags::UNIFORM_BUFFER,
            "indirect sky parameters",
            MemoryUse::Upload,
        )?;
        let sky_stand_in = RawBuffer::new(
            raw,
            mem::size_of::<u32>() as vk::DeviceSize,
            vk::BufferUsageFlags::STORAGE_BUFFER,
            "indirect sky stand-in texel",
            MemoryUse::Upload,
        )?;
        sky_stand_in.write(raw, &[0, 0, 0, 0])?;
        Ok(Self {
            pipeline,
            sky_parameters,
            sky_stand_in,
        })
    }

    /// Records one surface's dispatch: bind the frame's structure, the two
    /// output buffers, the tables, the sky and the frame block, then trace the
    /// hemisphere rays from each primary hit.
    ///
    /// # Errors
    ///
    /// Returns a message when the descriptor set for this dispatch cannot be
    /// allocated.
    pub(crate) fn record_dispatch(
        &mut self,
        raw: &RawDevice,
        command_buffer: vk::CommandBuffer,
        dispatch: IndirectDispatch,
    ) -> Result<(), String> {
        let sky_block = dispatch.sky.sky_appearance.sky_block();
        self.sky_parameters
            .write(raw, bytemuck::bytes_of(&sky_block))?;
        let descriptor_set = self.pipeline.descriptor_set_for(
            raw,
            dispatch.frame_slot_index,
            dispatch.surface_index,
        )?;
        self.write_bindings(raw, descriptor_set, &dispatch);
        let push_constants = IndirectPushConstants {
            inverse_view_projection: dispatch.inverse_view_projection,
            width: dispatch.surface_size.0.max(1),
            height: dispatch.surface_size.1.max(1),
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

    /// Points `descriptor_set` at this dispatch's structure, buffers, tables,
    /// sky and frame block.
    fn write_bindings(
        &self,
        raw: &RawDevice,
        descriptor_set: vk::DescriptorSet,
        dispatch: &IndirectDispatch,
    ) {
        let mut acceleration_structure = vk::WriteDescriptorSetAccelerationStructureKHR::default()
            .acceleration_structures(std::slice::from_ref(&dispatch.top_level_structure));
        let acceleration_structure_write = vk::WriteDescriptorSet::default()
            .dst_set(descriptor_set)
            .dst_binding(0)
            .descriptor_type(vk::DescriptorType::ACCELERATION_STRUCTURE_KHR)
            .descriptor_count(1)
            .push_next(&mut acceleration_structure);
        let descriptor_buffer_info = |buffer: vk::Buffer| {
            [vk::DescriptorBufferInfo::default()
                .buffer(buffer)
                .offset(0)
                .range(vk::WHOLE_SIZE)]
        };
        let diffuse_buffer_info = descriptor_buffer_info(dispatch.diffuse_buffer);
        let occlusion_buffer_info = descriptor_buffer_info(dispatch.occlusion_buffer);
        let instance_buffer_info = descriptor_buffer_info(dispatch.instances);
        let instance_pool_buffer_info = descriptor_buffer_info(dispatch.instance_pool);
        let instance_pool_indices_buffer_info =
            descriptor_buffer_info(dispatch.instance_pool_indices);
        let sky_texel_buffer = dispatch
            .sky
            .panorama_texels
            .unwrap_or(self.sky_stand_in.buffer_handle());
        let sky_texel_buffer_info = descriptor_buffer_info(sky_texel_buffer);
        let sky_parameters_buffer_info = [vk::DescriptorBufferInfo::default()
            .buffer(self.sky_parameters.buffer_handle())
            .offset(0)
            .range(mem::size_of::<SkyBlock>() as vk::DeviceSize)];
        let frame_block_buffer_info = [vk::DescriptorBufferInfo::default()
            .buffer(dispatch.frame_block)
            .offset(0)
            .range(mem::size_of::<TraceFrameBlock>() as vk::DeviceSize)];
        let view_block_buffer_info = [vk::DescriptorBufferInfo::default()
            .buffer(dispatch.view_block)
            .offset(0)
            .range(
                mem::size_of::<crate::providers::ray_tracing::trace_pipeline::TraceViewBlock>()
                    as vk::DeviceSize,
            )];
        let geometry_buffer_info = descriptor_buffer_info(dispatch.gbuffer_geometry);
        let surface_buffer_info = descriptor_buffer_info(dispatch.gbuffer_surface);
        let diffuse_write = vk::WriteDescriptorSet::default()
            .dst_set(descriptor_set)
            .dst_binding(1)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .descriptor_count(1)
            .buffer_info(&diffuse_buffer_info);
        let instance_write = vk::WriteDescriptorSet::default()
            .dst_set(descriptor_set)
            .dst_binding(2)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .descriptor_count(1)
            .buffer_info(&instance_buffer_info);
        let instance_pool_write = vk::WriteDescriptorSet::default()
            .dst_set(descriptor_set)
            .dst_binding(3)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .descriptor_count(1)
            .buffer_info(&instance_pool_buffer_info);
        let instance_pool_indices_write = vk::WriteDescriptorSet::default()
            .dst_set(descriptor_set)
            .dst_binding(4)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .descriptor_count(1)
            .buffer_info(&instance_pool_indices_buffer_info);
        let sky_texel_write = vk::WriteDescriptorSet::default()
            .dst_set(descriptor_set)
            .dst_binding(5)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .descriptor_count(1)
            .buffer_info(&sky_texel_buffer_info);
        let sky_parameters_write = vk::WriteDescriptorSet::default()
            .dst_set(descriptor_set)
            .dst_binding(6)
            .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER)
            .descriptor_count(1)
            .buffer_info(&sky_parameters_buffer_info);
        let frame_block_write = vk::WriteDescriptorSet::default()
            .dst_set(descriptor_set)
            .dst_binding(7)
            .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER)
            .descriptor_count(1)
            .buffer_info(&frame_block_buffer_info);
        let occlusion_write = vk::WriteDescriptorSet::default()
            .dst_set(descriptor_set)
            .dst_binding(8)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .descriptor_count(1)
            .buffer_info(&occlusion_buffer_info);
        let view_block_write = vk::WriteDescriptorSet::default()
            .dst_set(descriptor_set)
            .dst_binding(9)
            .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER)
            .descriptor_count(1)
            .buffer_info(&view_block_buffer_info);
        let geometry_write = vk::WriteDescriptorSet::default()
            .dst_set(descriptor_set)
            .dst_binding(10)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .descriptor_count(1)
            .buffer_info(&geometry_buffer_info);
        let surface_write = vk::WriteDescriptorSet::default()
            .dst_set(descriptor_set)
            .dst_binding(11)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .descriptor_count(1)
            .buffer_info(&surface_buffer_info);
        let descriptor_writes = [
            acceleration_structure_write,
            diffuse_write,
            instance_write,
            instance_pool_write,
            instance_pool_indices_write,
            sky_texel_write,
            sky_parameters_write,
            frame_block_write,
            occlusion_write,
            view_block_write,
            geometry_write,
            surface_write,
        ];
        // SAFETY: the set belongs to this pipeline's pool, and every write
        // names a live object of this device.
        unsafe {
            raw.device().update_descriptor_sets(&descriptor_writes, &[]);
        }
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
        unsafe {
            self.pipeline.destroy(raw);
            self.sky_parameters.destroy(raw);
            self.sky_stand_in.destroy(raw);
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// The push block is the matrix and the buffer size: 72 bytes. The lights
    /// live in the frame block the set binds.
    #[test]
    fn a_push_constant_block_holds_the_matrix_the_size() {
        assert_eq!(mem::size_of::<IndirectPushConstants>(), 72);
    }

    /// A dispatch with no panorama says so in the block, whatever exposure it
    /// carries, so the ray generation stage never reads the stand-in texel as a
    /// sky.
    #[test]
    fn a_dispatch_with_no_panorama_says_so() {
        let sky_block = TracedSky::default().sky_appearance.sky_block();
        assert_eq!(sky_block.size_and_rotation[3], 0.0);
    }
}
