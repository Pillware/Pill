//! The reflection pass: one ray tracing dispatch per surface that fills its
//! reflected colour.
//!
//! # Responsibilities
//!
//! - Create the ray tracing pipeline, its descriptor set layout and the shader
//!   binding table once, from the cooked SPIR-V stages ([`ReflectionPass::new`]).
//! - Fill a descriptor set with the frame's top-level structure, the surface's
//!   colour buffer and the three tables the closest-hit reads: one entry per
//!   instance, the pool holding every mesh's vertices, and the pool's indices.
//!   Then record the dispatch ([`ReflectionPass::record`]).
//! - Destroy every raw object it owns, before the device it was made on.
//!
//! # Design
//!
//! The shadow pass is the template. This pass is also raw Vulkan, recorded into
//! a wgpu command encoder that the renderer submits before its raster passes.
//! It keeps one descriptor set per (frame slot, surface), and builds its shader
//! binding table from the group handles the device reports.
//!
//! What the stages need is what differs. The shadow closest-hit writes a
//! distance and nothing else, so its set holds the structure and the mask. This
//! pass shades the hit, and a ray tracing built-in cannot reach a mesh's vertex
//! buffer or a draw's material, so the frame uploads both: one
//! [`ReflectionInstance`] per draw, and a pool holding every mesh's positions
//! and normals. That is the cost of a closest-hit that can shade; shadows never
//! needed it.

// Standard library
use std::collections::HashMap;
use std::ffi::CStr;
use std::mem;

// External crates
use ash::vk;
// Only for the handle trait: two buffers are the same when their raw handles
// are, which is how a set learns that its sky changed.
// The sky's uniform block, shared with the lit shader's binding.
use pill_rendering_shaders::layouts::SkyBlock;

// Current crate
use crate::ray_tracing::{
    device::RawDevice,
    memory::{MemoryUse, RawBuffer},
    shadow_pass::{align_up, ray_tracing_pipeline_properties, ShaderStage},
};

// =============================================================================
// Constants
// =============================================================================

/// The cooked ray generation stage.
const RAYGEN_STAGE: &[u8] = include_bytes!("../../res/shaders/raytracing/reflection_raygen.spv");
/// The cooked miss stage.
const MISS_STAGE: &[u8] = include_bytes!("../../res/shaders/raytracing/reflection_miss.spv");
/// The cooked closest-hit stage.
const CLOSEST_HIT_STAGE: &[u8] =
    include_bytes!("../../res/shaders/raytracing/reflection_closesthit.spv");

/// The entry point every stage's module carries, the same name the shadow pass
/// uses.
const STAGE_ENTRY_POINT_NAME: &CStr = c"main";

/// How many shader groups the pipeline has: one ray generation, one miss and
/// one hit group.
const SHADER_GROUP_COUNT: usize = 3;

/// How deep a ray may recurse.
///
/// One: the ray generation stage traces the shadow ray itself, so no closest
/// hit ever starts another ray.
const MAXIMUM_RECURSION_DEPTH: u32 = 1;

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
    pub(crate) size: (u32, u32),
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
            self.size,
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
/// The layout is the one `reflection_closesthit.hlsl` declares. The instance
/// index is the draw's index in the frame, which is the value the top-level
/// structure puts in the record's custom index.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct ReflectionInstance {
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
    /// Padding to the record's 48-byte stride, which the shader struct declares
    /// too.
    pub(crate) reserved: [u32; 2],
}

/// The values the ray generation stage reads for one dispatch, laid out as its
/// `ReflectionPush` declares them.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct ReflectionPushConstants {
    /// Clip space back to world space, column major.
    pub(crate) inverse_view_projection: [[f32; 4]; 4],
    /// How many pixels wide the colour buffer is.
    pub(crate) width: u32,
    /// How many pixels tall the colour buffer is.
    pub(crate) height: u32,
    /// Padding so the light vectors start at byte 80, a 16-byte boundary, as
    /// the shader declares them.
    pub(crate) reserved: [u32; 2],
    /// The light the reflected hits are shaded with, and the ambient fill.
    pub(crate) lights: super::shadow_pass::RayTracingLights,
}

/// What one surface's dispatch traces against and where its colour goes.
pub(crate) struct ReflectionDispatch {
    /// The colour buffer the ray generation stage writes, as a Vulkan handle.
    pub(crate) colour: vk::Buffer,
    /// The frame's instance table, as a Vulkan handle.
    pub(crate) instances: vk::Buffer,
    /// The pool the instances' vertices and normals live in.
    pub(crate) pool: vk::Buffer,
    /// The pool's indices.
    pub(crate) pool_indices: vk::Buffer,
    /// The top-level structure the frame built.
    pub(crate) top_level: vk::AccelerationStructureKHR,
    /// The colour buffer's width and height in pixels.
    pub(crate) size: (u32, u32),
    /// The surface camera's world-to-clip matrix, inverted.
    pub(crate) inverse_view_projection: [[f32; 4]; 4],
    /// The surface the dispatch fills, so two surfaces keep their own sets.
    pub(crate) surface: u32,
    /// Which slot of the frame ring the structure came from.
    pub(crate) slot: usize,
    /// The frame's lights, which the reflected hits are shaded with.
    pub(crate) lights: super::shadow_pass::RayTracingLights,
    /// The panorama the rays that leave the scene return, as a Vulkan handle,
    /// and how the sky pass draws it.
    pub(crate) sky: ReflectionSky,
}

/// The sky one dispatch shows, and where its texels are.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ReflectionSky {
    /// The panorama's texels, when the frame stands in a sky.
    pub(crate) texels: Option<vk::Buffer>,
    /// How the sky pass draws that panorama.
    pub(crate) appearance: SkyAppearance,
}

// =============================================================================
// Reflection pass
// =============================================================================

/// The ray tracing pipeline, its binding table and the sets the dispatch binds.
pub(crate) struct ReflectionPass {
    /// The pipeline itself.
    pipeline: vk::Pipeline,
    /// The layout the dispatch binds: the set and the push constants.
    pipeline_layout: vk::PipelineLayout,
    /// The one set: the structure, the colour buffer and the three tables.
    descriptor_set_layout: vk::DescriptorSetLayout,
    /// Where the sets above are allocated from.
    descriptor_pool: vk::DescriptorPool,
    /// One set per (frame slot, surface).
    ///
    /// Every dispatch rewrites the whole set, so a frame whose panorama or
    /// tables changed reuses the set it already has. Keying the cache on a
    /// buffer address instead made each new address take a fresh set out of a
    /// pool that never gets one back, and the pass stopped tracing
    /// (`ERROR_OUT_OF_POOL_MEMORY`) once the pool ran dry.
    descriptor_sets: HashMap<(usize, u32), vk::DescriptorSet>,
    /// The modules the pipeline was built from, kept until it is destroyed.
    shader_modules: Vec<vk::ShaderModule>,
    /// The shader binding table: one record per group.
    binding_table: RawBuffer,
    /// The ray generation region of the table.
    raygen_region: vk::StridedDeviceAddressRegionKHR,
    /// The miss region of the table.
    miss_region: vk::StridedDeviceAddressRegionKHR,
    /// The hit region of the table.
    hit_region: vk::StridedDeviceAddressRegionKHR,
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
    /// Builds the pipeline, its layout and its binding table.
    ///
    /// # Errors
    ///
    /// Returns a message when a stage module, the descriptor set layout, the
    /// pipeline layout, the pipeline, the group handles, the binding table or
    /// the descriptor pool cannot be built, or when the table cannot be
    /// written. The renderer warns once for that surface and draws it without
    /// reflections; a later frame tries again.
    pub(crate) fn new(raw: &RawDevice) -> Result<Self, String> {
        // Step 1: The device's shader-group handle size and alignments, which
        // the binding table's layout follows.
        let properties = ray_tracing_pipeline_properties(raw);
        let handle_size = properties.shader_group_handle_size as vk::DeviceSize;
        let handle_alignment = properties.shader_group_handle_alignment.max(1) as vk::DeviceSize;
        let base_alignment = properties.shader_group_base_alignment.max(1) as vk::DeviceSize;
        let record_size = align_up(handle_size, handle_alignment);

        // Step 2: The three modules.
        let raygen = ShaderStage::new(
            raw,
            RAYGEN_STAGE,
            vk::ShaderStageFlags::RAYGEN_KHR,
            STAGE_ENTRY_POINT_NAME,
            "reflection ray generation",
        )?;
        let miss = ShaderStage::new(
            raw,
            MISS_STAGE,
            vk::ShaderStageFlags::MISS_KHR,
            STAGE_ENTRY_POINT_NAME,
            "reflection miss",
        )?;
        let closest_hit = ShaderStage::new(
            raw,
            CLOSEST_HIT_STAGE,
            vk::ShaderStageFlags::CLOSEST_HIT_KHR,
            STAGE_ENTRY_POINT_NAME,
            "reflection closest hit",
        )?;
        let shader_modules: Vec<vk::ShaderModule> = [&raygen, &miss, &closest_hit]
            .iter()
            .map(|stage| stage.module)
            .collect();

        // Step 3: The layout of the set the dispatch binds. The structure is
        // visible to the ray generation and the closest-hit stage, the colour
        // buffer to the ray generation stage, and the three tables to the
        // closest hit, which is why the stages differ per binding.
        let descriptor_bindings = [
            vk::DescriptorSetLayoutBinding::default()
                .binding(0)
                .descriptor_type(vk::DescriptorType::ACCELERATION_STRUCTURE_KHR)
                .descriptor_count(1)
                .stage_flags(
                    vk::ShaderStageFlags::RAYGEN_KHR | vk::ShaderStageFlags::CLOSEST_HIT_KHR,
                ),
            vk::DescriptorSetLayoutBinding::default()
                .binding(1)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::RAYGEN_KHR),
            vk::DescriptorSetLayoutBinding::default()
                .binding(2)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::CLOSEST_HIT_KHR),
            vk::DescriptorSetLayoutBinding::default()
                .binding(3)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::CLOSEST_HIT_KHR),
            vk::DescriptorSetLayoutBinding::default()
                .binding(4)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::CLOSEST_HIT_KHR),
            // The panorama's texels, and how the sky pass draws them: both
            // read by the ray generation stage, which is where a ray that
            // leaves the scene is answered.
            vk::DescriptorSetLayoutBinding::default()
                .binding(5)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::RAYGEN_KHR),
            vk::DescriptorSetLayoutBinding::default()
                .binding(6)
                .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::RAYGEN_KHR),
        ];
        // SAFETY: the bindings are valid, and the device outlives the layout.
        let descriptor_set_layout = unsafe {
            raw.device().create_descriptor_set_layout(
                &vk::DescriptorSetLayoutCreateInfo::default().bindings(&descriptor_bindings),
                None,
            )
        }
        .map_err(|error| format!("reflection descriptor layout: {error}"))?;
        let push_constant_size = mem::size_of::<ReflectionPushConstants>() as u32;
        let push_constant_range = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::RAYGEN_KHR)
            .offset(0)
            .size(push_constant_size)];
        let set_layouts = [descriptor_set_layout];
        // SAFETY: the set layout was just created and the range is a constant.
        let pipeline_layout = unsafe {
            raw.device().create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default()
                    .set_layouts(&set_layouts)
                    .push_constant_ranges(&push_constant_range),
                None,
            )
        }
        .map_err(|error| format!("reflection pipeline layout: {error}"))?;

        // Step 4: The pipeline: one general group for the ray generation stage,
        // one for the miss stage, and a triangle hit group for the closest-hit
        // stage.
        let stages = [
            raygen.pipeline_stage(),
            miss.pipeline_stage(),
            closest_hit.pipeline_stage(),
        ];
        let unused_shader_index = vk::SHADER_UNUSED_KHR;
        let groups = [
            vk::RayTracingShaderGroupCreateInfoKHR::default()
                .ty(vk::RayTracingShaderGroupTypeKHR::GENERAL)
                .general_shader(0)
                .closest_hit_shader(unused_shader_index)
                .any_hit_shader(unused_shader_index)
                .intersection_shader(unused_shader_index),
            vk::RayTracingShaderGroupCreateInfoKHR::default()
                .ty(vk::RayTracingShaderGroupTypeKHR::GENERAL)
                .general_shader(1)
                .closest_hit_shader(unused_shader_index)
                .any_hit_shader(unused_shader_index)
                .intersection_shader(unused_shader_index),
            vk::RayTracingShaderGroupCreateInfoKHR::default()
                .ty(vk::RayTracingShaderGroupTypeKHR::TRIANGLES_HIT_GROUP)
                .general_shader(unused_shader_index)
                .closest_hit_shader(2)
                .any_hit_shader(unused_shader_index)
                .intersection_shader(unused_shader_index),
        ];
        let pipeline_create_info = [vk::RayTracingPipelineCreateInfoKHR::default()
            .stages(&stages)
            .groups(&groups)
            .max_pipeline_ray_recursion_depth(MAXIMUM_RECURSION_DEPTH)
            .layout(pipeline_layout)];
        // SAFETY: every stage, group and layout was just created on this
        // device, and a pipeline created without a deferred operation needs
        // none.
        let pipelines = unsafe {
            raw.ray_tracing_pipeline_functions()
                .create_ray_tracing_pipelines(
                    vk::DeferredOperationKHR::null(),
                    vk::PipelineCache::null(),
                    &pipeline_create_info,
                    None,
                )
        }
        .map_err(|(_, error)| format!("reflection pipeline: {error}"))?;
        let Some(pipeline) = pipelines.first().copied() else {
            return Err("reflection pipeline: the device created none".to_string());
        };

        // Step 5: The binding table: the three group handles, each in its own
        // region, aligned the way the device asks for.
        // SAFETY: the pipeline was just created with three groups, and the
        // buffer is sized for all of their handles.
        let handles = unsafe {
            raw.ray_tracing_pipeline_functions()
                .get_ray_tracing_shader_group_handles(
                    pipeline,
                    0,
                    SHADER_GROUP_COUNT as u32,
                    SHADER_GROUP_COUNT * handle_size as usize,
                )
        }
        .map_err(|error| format!("reflection shader group handles: {error}"))?;
        let raygen_offset = 0;
        let miss_offset = align_up(record_size, base_alignment);
        let hit_offset = miss_offset + align_up(record_size, base_alignment);
        let table_size = hit_offset + record_size;
        let binding_table = RawBuffer::new(
            raw,
            table_size,
            vk::BufferUsageFlags::SHADER_BINDING_TABLE_KHR
                | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS
                | vk::BufferUsageFlags::STORAGE_BUFFER,
            "reflection shader binding table",
            MemoryUse::Upload,
        )?;
        let mut table = vec![0u8; table_size as usize];
        for (group, offset) in [(0usize, raygen_offset), (1, miss_offset), (2, hit_offset)] {
            let record_start = offset as usize;
            let group_handle =
                &handles[group * handle_size as usize..(group + 1) * handle_size as usize];
            table[record_start..record_start + group_handle.len()].copy_from_slice(group_handle);
        }
        binding_table.write(raw, &table)?;
        // SAFETY: the table was just written and stays alive with the pass.
        let table_address = unsafe { binding_table.address(raw) };
        let binding_table_region = |offset: vk::DeviceSize| vk::StridedDeviceAddressRegionKHR {
            device_address: table_address + offset,
            stride: record_size,
            size: record_size,
        };
        let raygen_region = binding_table_region(raygen_offset);
        let miss_region = binding_table_region(miss_offset);
        let hit_region = binding_table_region(hit_offset);

        // Step 6: The pool the per-frame sets come from.
        let pool_sizes = [
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::ACCELERATION_STRUCTURE_KHR)
                .descriptor_count(8),
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(40),
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::UNIFORM_BUFFER)
                .descriptor_count(8),
        ];
        // SAFETY: the pool sizes name live descriptor types, and the pool is
        // created on this pass's own device.
        let descriptor_pool = unsafe {
            raw.device().create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(16)
                    .pool_sizes(&pool_sizes),
                None,
            )
        }
        .map_err(|error| format!("reflection descriptor pool: {error}"))?;

        // Step 7: What a frame with no sky still has to bind, and the block a
        // frame with one rewrites. Both live on the host, so a frame writes the
        // parameters without a wgpu buffer of its own.
        let sky_stand_in = RawBuffer::new(
            raw,
            8,
            vk::BufferUsageFlags::STORAGE_BUFFER,
            "reflection sky stand-in",
            MemoryUse::Upload,
        )?;
        sky_stand_in.write(raw, &[0u8; 8])?;
        let sky_parameters = RawBuffer::new(
            raw,
            mem::size_of::<SkyBlock>() as vk::DeviceSize,
            vk::BufferUsageFlags::UNIFORM_BUFFER,
            "reflection sky parameters",
            MemoryUse::Upload,
        )?;

        Ok(Self {
            pipeline,
            pipeline_layout,
            descriptor_set_layout,
            descriptor_pool,
            descriptor_sets: HashMap::new(),
            shader_modules,
            binding_table,
            raygen_region,
            miss_region,
            hit_region,
            sky_parameters,
            sky_stand_in,
        })
    }

    /// Records one surface's dispatch: bind the frame's structure, the colour
    /// buffer and the tables, then trace one ray per pixel.
    ///
    /// # Errors
    ///
    /// Returns a message when the descriptor set for this dispatch cannot be
    /// allocated.
    pub(crate) fn record(
        &mut self,
        raw: &RawDevice,
        command_buffer: vk::CommandBuffer,
        dispatch: ReflectionDispatch,
    ) -> Result<(), String> {
        // The sky's block is rewritten first: the set this dispatch binds reads
        // it, and the sky's exposure and rotation can move without the
        // panorama's texels changing.
        let sky_block = dispatch.sky.appearance.sky_block();
        self.sky_parameters
            .write(raw, bytemuck::bytes_of(&sky_block))?;
        let descriptor_set = self.descriptor_set_for(raw, &dispatch)?;
        let push_constants = ReflectionPushConstants {
            inverse_view_projection: dispatch.inverse_view_projection,
            width: dispatch.size.0.max(1),
            height: dispatch.size.1.max(1),
            reserved: [0, 0],
            lights: dispatch.lights,
        };
        let push_bytes: &[u8] = bytemuck::bytes_of(&push_constants);
        let device = raw.device();
        // SAFETY: every handle bound here was created by this pass on this
        // device, and the command buffer is recording.
        unsafe {
            device.cmd_bind_pipeline(
                command_buffer,
                vk::PipelineBindPoint::RAY_TRACING_KHR,
                self.pipeline,
            );
            device.cmd_bind_descriptor_sets(
                command_buffer,
                vk::PipelineBindPoint::RAY_TRACING_KHR,
                self.pipeline_layout,
                0,
                &[descriptor_set],
                &[],
            );
            device.cmd_push_constants(
                command_buffer,
                self.pipeline_layout,
                vk::ShaderStageFlags::RAYGEN_KHR,
                0,
                push_bytes,
            );
            let empty_callable_region = vk::StridedDeviceAddressRegionKHR::default();
            raw.ray_tracing_pipeline_functions().cmd_trace_rays(
                command_buffer,
                &self.raygen_region,
                &self.miss_region,
                &self.hit_region,
                &empty_callable_region,
                push_constants.width,
                push_constants.height,
                1,
            );
        }
        Ok(())
    }

    /// Returns the set for this dispatch, pointing it at the frame's structure,
    /// the surface's colour buffer and the three tables.
    fn descriptor_set_for(
        &mut self,
        raw: &RawDevice,
        dispatch: &ReflectionDispatch,
    ) -> Result<vk::DescriptorSet, String> {
        let descriptor_set_key = (dispatch.slot, dispatch.surface);
        let descriptor_set = match self.descriptor_sets.get(&descriptor_set_key) {
            Some(descriptor_set) => *descriptor_set,
            None => {
                let layouts = [self.descriptor_set_layout];
                // SAFETY: the pool and the layout were created by this pass.
                let allocated_descriptor_sets = unsafe {
                    raw.device().allocate_descriptor_sets(
                        &vk::DescriptorSetAllocateInfo::default()
                            .descriptor_pool(self.descriptor_pool)
                            .set_layouts(&layouts),
                    )
                }
                .map_err(|error| format!("reflection descriptor set: {error}"))?;
                let Some(descriptor_set) = allocated_descriptor_sets.first().copied() else {
                    return Err("reflection descriptor set: the pool returned none".to_string());
                };
                self.descriptor_sets
                    .insert(descriptor_set_key, descriptor_set);
                descriptor_set
            }
        };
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
        let colour_info = buffer_info(dispatch.colour);
        let instance_info = buffer_info(dispatch.instances);
        let pool_info = buffer_info(dispatch.pool);
        let index_info = buffer_info(dispatch.pool_indices);
        let sky_texel_buffer = dispatch.sky.texels.unwrap_or(self.sky_stand_in.handle());
        let sky_texel_buffer_info = buffer_info(sky_texel_buffer);
        let sky_parameters_info = [vk::DescriptorBufferInfo::default()
            .buffer(self.sky_parameters.handle())
            .offset(0)
            .range(mem::size_of::<SkyBlock>() as vk::DeviceSize)];
        // Each write is spelled out instead of being built by a helper closure.
        // A `WriteDescriptorSet` borrows the buffer info it points at, and a
        // closure cannot tie the life of what it returns to the life of its
        // argument.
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
        let sky_texel_buffer_write = vk::WriteDescriptorSet::default()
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
        let writes = [
            structure_write,
            colour_write,
            instance_write,
            pool_write,
            index_write,
            sky_texel_buffer_write,
            sky_parameters_write,
        ];
        // SAFETY: the set belongs to this pool, and every write names a live
        // object of this device.
        unsafe {
            raw.device().update_descriptor_sets(&writes, &[]);
        }
        Ok(descriptor_set)
    }

    /// Destroys every raw object the pass owns.
    ///
    /// # Safety
    ///
    /// No command still uses the pipeline, the table or the sets.
    pub(crate) unsafe fn destroy(mut self, raw: &RawDevice) {
        // SAFETY: forwarded from this function's contract.
        unsafe {
            raw.device().destroy_pipeline(self.pipeline, None);
            raw.device()
                .destroy_pipeline_layout(self.pipeline_layout, None);
            raw.device()
                .destroy_descriptor_pool(self.descriptor_pool, None);
            raw.device()
                .destroy_descriptor_set_layout(self.descriptor_set_layout, None);
            for module in self.shader_modules.drain(..) {
                raw.device().destroy_shader_module(module, None);
            }
            self.binding_table.destroy(raw);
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

    /// The push block is the matrix, the buffer size and the lights: 128 bytes,
    /// exactly the range every Vulkan device guarantees for push constants.
    /// That size is what lets the lights travel here instead of in a buffer the
    /// pass would have to bind and keep alive.
    #[test]
    fn a_push_constant_block_holds_the_matrix_the_size_and_the_lights() {
        assert_eq!(mem::size_of::<ReflectionPushConstants>(), 128);
    }

    /// A dispatch with no panorama says so in the block, whatever exposure it
    /// carries, so the ray generation stage never reads the stand-in texel as a
    /// sky.
    #[test]
    fn a_dispatch_with_no_panorama_says_so() {
        let sky_block = SkyAppearance {
            size: (0, 0),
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
            size: (2048, 1024),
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
