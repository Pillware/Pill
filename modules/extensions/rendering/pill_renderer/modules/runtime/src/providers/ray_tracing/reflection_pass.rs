//! The reflection pass: one ray tracing dispatch per surface that fills its
//! reflected colour.
//!
//! # Responsibilities
//!
//! - Build the reflection pipeline and its bindings over the shared
//!   [`TracePipeline`] ([`ReflectionPass::new`]).
//! - Fill a descriptor set with the frame's top-level structure, the frame
//!   block, the surface's colour buffer, the three tables the closest-hit
//!   reads and the sky, then record the dispatch ([`ReflectionPass::record_dispatch`]).
//! - Destroy every raw object it owns, before the device it was made on.
//!
//! # Design
//!
//! The shadow pass is the template; the scaffolding lives in `trace_pipeline`
//! and this file keeps what the reflection pass declares. The frame uploads
//! one [`TracedInstance`] per scene slot and a pool holding every mesh's positions
//! and normals, because a closest-hit has neither a vertex buffer nor a
//! material bind group.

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
    trace_pipeline::{TraceBinding, TraceFrameBlock, TraceHitGroup, TracePipeline, TraceStage},
};

// =============================================================================
// Constants
// =============================================================================

/// The cooked ray generation stage.
const RAY_GENERATION_STAGE: &[u8] =
    include_bytes!("../../../res/shaders/raytracing/reflection_raygen.spv");
/// The cooked miss stage.
const MISS_STAGE: &[u8] = include_bytes!("../../../res/shaders/raytracing/scene_miss.spv");
/// The cooked closest-hit stage.
const CLOSEST_HIT_STAGE: &[u8] =
    include_bytes!("../../../res/shaders/raytracing/scene_closesthit.spv");

/// The three stages, in the order the hit groups name them.
const SHADER_STAGES: [TraceStage; 3] = [
    TraceStage {
        spirv_bytes: RAY_GENERATION_STAGE,
        stage_flags: vk::ShaderStageFlags::RAYGEN_KHR,
        label: "reflection ray generation",
    },
    TraceStage {
        spirv_bytes: MISS_STAGE,
        stage_flags: vk::ShaderStageFlags::MISS_KHR,
        label: "reflection miss",
    },
    TraceStage {
        spirv_bytes: CLOSEST_HIT_STAGE,
        stage_flags: vk::ShaderStageFlags::CLOSEST_HIT_KHR,
        label: "reflection closest hit",
    },
];

/// One general group for the ray generation stage, one for the miss stage and
/// a triangle hit group for the closest-hit stage.
const HIT_GROUPS: [TraceHitGroup; 3] = [
    TraceHitGroup::General { shader_index: 0 },
    TraceHitGroup::General { shader_index: 1 },
    TraceHitGroup::Triangles { shader_index: 2 },
];

/// The set's bindings: the structure is visible to the ray generation and the
/// closest-hit stage, the colour buffer to the ray generation stage, the three
/// tables to the closest hit, the sky to the ray generation stage, and the
/// frame block to every stage that shades.
fn reflection_bindings() -> [TraceBinding; 11] {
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
// Sky
// =============================================================================

/// What a frame's sky looks like to a ray that leaves the scene: how the sky
/// pass draws the panorama the dispatch binds, and the panorama's size.
///
/// A size of zero means the frame has no sky, and the shader keeps the flat
/// colour it used before skies existed.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct SkyAppearance {
    /// The panorama's width and height in texels.
    pub(crate) panorama_size: (u32, u32),
    /// Multiplies the panorama's radiance.
    pub(crate) exposure: f32,
    /// Linear RGB multiplied into it.
    pub(crate) tint: [f32; 3],
    /// Degrees the panorama is turned about the world's up axis.
    pub(crate) rotation_degrees: f32,
    /// The sky's average radiance, which the lit shader takes back out of its
    /// ambient term. A reflection is added on top of a surface's shading, so
    /// this stage never reads it; it travels because one block serves both.
    pub(crate) irradiance: [f32; 3],
}

impl SkyAppearance {
    /// The block the ray generation stage reads for this sky.
    pub(crate) fn sky_block(self) -> SkyBlock {
        SkyBlock::with_sky_panorama(
            self.panorama_size,
            self.exposure,
            self.tint,
            self.rotation_degrees,
            self.irradiance,
        )
    }
}

// =============================================================================
// Tables
// =============================================================================

/// One instance's slice of the pools, and the material the hit shades with.
///
/// The layout is the one `scene_closesthit.hlsl` declares. The instance index
/// is the instance's scene slot, which is the value the top-level structure
/// puts in the record's custom index.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct TracedInstance {
    /// Where this instance's vertices start, in `float4`s (two per vertex: the
    /// position, then the normal).
    pub(crate) vertex_offset: u32,
    /// Where this instance's indices start, in indices.
    pub(crate) index_offset: u32,
    /// Padding so the base colour starts at byte 16, where the shader reads it.
    /// HLSL aligns a `float4` to 16 bytes, but Rust would pack it at byte 8, so
    /// without this padding the closest-hit would read metallic and roughness
    /// as the colour.
    pub(crate) padding: [u32; 2],
    /// The material's base colour.
    pub(crate) base_color: [f32; 4],
    /// Metallic, then roughness.
    pub(crate) metallic_roughness: [f32; 2],
    /// 1 when the entity was drawn in the previous frame, 0 when it is fresh.
    pub(crate) has_history: u32,
    /// Padding so the emissive tint stays at byte 48.
    pub(crate) reserved: u32,
    /// The material's emissive tint.
    pub(crate) emissive: [f32; 3],
    /// Padding to the previous rows' 64-byte offset.
    pub(crate) reserved_emissive: u32,
    /// Last frame's three model rows, row-major.
    pub(crate) previous_rows: [[f32; 4]; 3],
}

// =============================================================================
// Push constants
// =============================================================================

/// The values the ray generation stage reads for one dispatch, laid out as its
/// `TracePush` declares them.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct ReflectionPushConstants {
    /// Clip space back to world space, column major.
    pub(crate) inverse_view_projection: [[f32; 4]; 4],
    /// How many pixels wide the colour buffer is.
    pub(crate) width: u32,
    /// How many pixels tall the colour buffer is.
    pub(crate) height: u32,
}

/// What one surface's dispatch traces against and where its colour goes.
pub(crate) struct ReflectionDispatch {
    /// The colour buffer the ray generation stage writes, as a Vulkan handle.
    pub(crate) colour: vk::Buffer,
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
    /// The colour buffer's width and height in pixels.
    pub(crate) colour_buffer_size: (u32, u32),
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

/// The sky one dispatch shows, and where its texels are.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct TracedSky {
    /// The panorama's texels, when the frame stands in a sky.
    pub(crate) panorama_texels: Option<vk::Buffer>,
    /// How the sky pass draws that panorama.
    pub(crate) sky_appearance: SkyAppearance,
}

// =============================================================================
// Reflection pass
// =============================================================================

/// The reflection pass: the shared traced pipeline with the reflection
/// bindings and the sky buffers.
pub(crate) struct ReflectionPass {
    /// The trace pipeline, its binding table and the per-(slot, surface) sets.
    trace_pipeline: TracePipeline,
    /// What the sky looks like this dispatch: exposure, tint, rotation and the
    /// panorama's size, rewritten for every frame because a game may animate
    /// any of them.
    sky_parameters: RawBuffer,
    /// The texel binding points here when the frame has no panorama, so the
    /// descriptor is always a live buffer. The parameter block's zero size is
    /// what tells the shader to ignore it.
    sky_stand_in: RawBuffer,
}

impl ReflectionPass {
    /// Builds the trace pipeline, its layout and its binding table.
    ///
    /// # Errors
    ///
    /// Returns a message when a stage module, a layout, the trace pipeline, the group
    /// handles, the binding table or the sky buffers cannot be built. The
    /// renderer warns once for that surface and draws it without reflections; a
    /// later frame tries again.
    pub(crate) fn new(raw: &RawDevice) -> Result<Self, String> {
        let trace_pipeline = TracePipeline::new(
            raw,
            "reflection",
            &SHADER_STAGES,
            &HIT_GROUPS,
            &reflection_bindings(),
            mem::size_of::<ReflectionPushConstants>() as u32,
        )?;
        let sky_parameters = RawBuffer::new(
            raw,
            mem::size_of::<SkyBlock>() as vk::DeviceSize,
            vk::BufferUsageFlags::UNIFORM_BUFFER,
            "reflection sky parameters",
            MemoryUse::Upload,
        )?;
        let sky_stand_in = RawBuffer::new(
            raw,
            mem::size_of::<u32>() as vk::DeviceSize,
            vk::BufferUsageFlags::STORAGE_BUFFER,
            "reflection sky stand-in texel",
            MemoryUse::Upload,
        )?;
        sky_stand_in.write(raw, &[0, 0, 0, 0])?;
        Ok(Self {
            trace_pipeline,
            sky_parameters,
            sky_stand_in,
        })
    }

    /// Records one surface's dispatch: bind the frame's structure, the colour
    /// buffer, the tables, the sky and the frame block, then trace one ray per
    /// pixel.
    ///
    /// # Errors
    ///
    /// Returns a message when the descriptor set for this dispatch cannot be
    /// allocated.
    pub(crate) fn record_dispatch(
        &mut self,
        raw: &RawDevice,
        command_buffer: vk::CommandBuffer,
        dispatch: ReflectionDispatch,
    ) -> Result<(), String> {
        // The sky's block is rewritten first: the set this dispatch binds reads
        // it, and the sky's exposure and rotation can move without the
        // panorama's texels changing.
        let sky_block = dispatch.sky.sky_appearance.sky_block();
        self.sky_parameters
            .write(raw, bytemuck::bytes_of(&sky_block))?;
        let descriptor_set = self.trace_pipeline.descriptor_set_for(
            raw,
            dispatch.frame_slot_index,
            dispatch.surface_index,
        )?;
        self.write_bindings(raw, descriptor_set, &dispatch);
        let push_constants = ReflectionPushConstants {
            inverse_view_projection: dispatch.inverse_view_projection,
            width: dispatch.colour_buffer_size.0.max(1),
            height: dispatch.colour_buffer_size.1.max(1),
        };
        // SAFETY: every handle bound here was created on this device and stays
        // alive for the submission this command buffer becomes, and the set is
        // this trace pipeline's own.
        unsafe {
            self.trace_pipeline.record_dispatch(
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
        dispatch: &ReflectionDispatch,
    ) {
        let mut acceleration_structure = vk::WriteDescriptorSetAccelerationStructureKHR::default()
            .acceleration_structures(std::slice::from_ref(&dispatch.top_level));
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
        let colour_info = descriptor_buffer_info(dispatch.colour);
        let instance_info = descriptor_buffer_info(dispatch.instances);
        let instance_pool_info = descriptor_buffer_info(dispatch.instance_pool);
        let instance_pool_indices_info = descriptor_buffer_info(dispatch.instance_pool_indices);
        let sky_texel_buffer = dispatch
            .sky
            .panorama_texels
            .unwrap_or(self.sky_stand_in.buffer_handle());
        let sky_texel_buffer_info = descriptor_buffer_info(sky_texel_buffer);
        let sky_parameters_info = [vk::DescriptorBufferInfo::default()
            .buffer(self.sky_parameters.buffer_handle())
            .offset(0)
            .range(mem::size_of::<SkyBlock>() as vk::DeviceSize)];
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
        let gbuffer_geometry_info = descriptor_buffer_info(dispatch.gbuffer_geometry);
        let gbuffer_surface_info = descriptor_buffer_info(dispatch.gbuffer_surface);
        let colour_write = vk::WriteDescriptorSet::default()
            .dst_set(descriptor_set)
            .dst_binding(1)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .descriptor_count(1)
            .buffer_info(&colour_info);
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
            .buffer_info(&sky_parameters_info);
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
        let descriptor_writes = [
            acceleration_structure_write,
            colour_write,
            instance_write,
            instance_pool_write,
            instance_pool_indices_write,
            sky_texel_write,
            sky_parameters_write,
            frame_block_write,
            view_block_write,
            gbuffer_geometry_write,
            gbuffer_surface_write,
        ];
        // SAFETY: the set belongs to this trace pipeline's pool, and every write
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
        unsafe { self.trace_pipeline.release_surface(raw, surface) };
    }

    /// Destroys every raw object the pass owns.
    ///
    /// # Safety
    ///
    /// No command still uses the trace pipeline, the table or the sets.
    pub(crate) unsafe fn destroy(self, raw: &RawDevice) {
        // SAFETY: forwarded from this method's contract.
        unsafe {
            self.trace_pipeline.destroy(raw);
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

    /// One instance's stride is 112 bytes, the layout `scene_closesthit.hlsl`
    /// declares, with the emissive tint at byte 48 and the previous rows at
    /// byte 64.
    #[test]
    fn an_instance_record_is_one_hundred_twelve_bytes() {
        assert_eq!(mem::size_of::<TracedInstance>(), 112);
        assert_eq!(mem::offset_of!(TracedInstance, has_history), 40);
        assert_eq!(mem::offset_of!(TracedInstance, emissive), 48);
        assert_eq!(mem::offset_of!(TracedInstance, previous_rows), 64);
    }

    /// The push block is the matrix and the buffer size: 72 bytes. The lights
    /// live in the frame block the set binds.
    #[test]
    fn a_push_constant_block_holds_the_matrix_the_size() {
        assert_eq!(mem::size_of::<ReflectionPushConstants>(), 72);
    }

    /// A dispatch with no panorama says so in the block, whatever exposure it
    /// carries, so the ray generation stage never reads the stand-in texel as a
    /// sky.
    #[test]
    fn a_dispatch_with_no_panorama_says_so() {
        let sky_block = SkyAppearance {
            panorama_size: (0, 0),
            exposure: 4.0,
            ..Default::default()
        }
        .sky_block();
        assert_eq!(sky_block.size_and_rotation[3], 0.0);
    }

    /// A dispatch with a panorama carries its size, so the shader can turn a uv
    /// into a texel, and the appearance the sky pass draws it with.
    #[test]
    fn a_dispatch_carries_the_panorama_size_and_appearance() {
        let sky_block = SkyAppearance {
            panorama_size: (2048, 1024),
            exposure: 2.0,
            tint: [1.0, 0.5, 0.25],
            rotation_degrees: 10.0,
            irradiance: [0.3, 0.2, 0.1],
        }
        .sky_block();
        assert_eq!(sky_block.exposure_and_tint, [2.0, 1.0, 0.5, 0.25]);
        assert_eq!(sky_block.size_and_rotation, [2048.0, 1024.0, 10.0, 1.0]);
        assert_eq!(sky_block.irradiance, [0.3, 0.2, 0.1, 0.0]);
    }
}
