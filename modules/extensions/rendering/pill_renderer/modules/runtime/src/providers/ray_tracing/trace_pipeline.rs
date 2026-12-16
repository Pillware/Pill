//! One builder for the raw ray tracing pipelines the traced passes dispatch.
//!
//! # Responsibilities
//!
//! - Build a ray tracing pipeline, its pipeline layout, its descriptor set
//!   layout and its shader binding table from cooked SPIR-V stages and a list of
//!   descriptor bindings ([`TracePipeline::new`]).
//! - Hand out one descriptor set per (frame slot, surface), adding a pool when
//!   the last one is full ([`TracePipeline::descriptor_set_for`]).
//! - Record a dispatch: bind the pipeline and the set, push the dispatch's
//!   constants and trace the rays ([`TracePipeline::record_dispatch`]).
//! - Destroy every raw object it owns, before the device it was made on
//!   ([`TracePipeline::destroy`]).
//!
//! # Design
//!
//! wgpu exposes no way to create a ray tracing pipeline or to dispatch one, so
//! the passes are raw Vulkan: modules, groups, the table, the set and
//! `vkCmdTraceRaysKHR`. The three traced passes build that scaffolding the same
//! way and differ only in their stages, their bindings and their push
//! constants, so the scaffolding lives here once. A pass keeps its own binding
//! writes: it asks for the set and fills it with the pass's buffers.
//!
//! One descriptor set is kept per (frame slot, surface). The frame slot means a
//! set is not rewritten while a submitted frame still runs it; the surface means
//! two surfaces in one frame do not fight over the buffers they bind. The sets
//! come from a list of pools: a full pool adds another pool rather than failing
//! the allocation, so a frame with more surfaces than one pool holds keeps
//! tracing.

// Standard library
use std::collections::HashMap;
use std::ffi::CStr;

// External crates
use ash::vk;
use pill_renderer_api::{LightBlock, RayTracingSettings};

// Current crate
use crate::providers::ray_tracing::{
    device::RawDevice,
    memory::{MemoryUse, RawBuffer},
};

// =============================================================================
// Constants
// =============================================================================

/// The entry point every stage's module carries.
///
/// slangc gives each stage's SPIR-V module the entry point `main`, whatever the
/// source function was called. A ray tracing pipeline names the entry point it
/// wants, so every stage is addressed by that one name.
const STAGE_ENTRY_POINT_NAME: &CStr = c"main";

/// How deep a ray may recurse.
///
/// One: a pass's ray generation stage traces every ray it needs, so no hit
/// shader starts another ray.
const MAXIMUM_RECURSION_DEPTH: u32 = 1;

/// How many descriptor sets one pool hands out before the pipeline adds another
/// pool.
const SETS_PER_POOL: u32 = 32;

// =============================================================================
// Stages and bindings
// =============================================================================

/// One cooked stage of a traced pipeline.
#[derive(Clone, Copy)]
pub(crate) struct TraceStage {
    /// The cooked SPIR-V module, as the build wrote it.
    pub(crate) spirv_bytes: &'static [u8],
    /// The stage the module's entry point runs at.
    pub(crate) stage_flags: vk::ShaderStageFlags,
    /// What the stage is called in an error message.
    pub(crate) label: &'static str,
}

/// One shader group of a traced pipeline.
#[derive(Clone, Copy)]
pub(crate) enum TraceHitGroup {
    /// A general group running the stage at `shader_index` (ray generation or
    /// miss).
    General {
        /// The index of the stage in the pipeline's stage list.
        shader_index: u32,
    },
    /// A triangle hit group running the closest-hit stage at `shader_index`.
    Triangles {
        /// The index of the closest-hit stage in the pipeline's stage list.
        shader_index: u32,
    },
}

/// One binding of a traced pass's descriptor set.
///
/// The stage flags matter: a binding only the ray generation stage reads must
/// not be declared for the closest-hit stage, and the other way round.
#[derive(Clone, Copy)]
pub(crate) struct TraceBinding {
    /// The binding number the shader declares.
    pub(crate) binding: u32,
    /// What kind of descriptor it is.
    pub(crate) descriptor_type: vk::DescriptorType,
    /// The stages that read it.
    pub(crate) stage_flags: vk::ShaderStageFlags,
}

// =============================================================================
// Pool capacity
// =============================================================================

/// How many sets the last pool has handed out, and when the next set needs a
/// pool of its own.
///
/// The pipeline keeps one of these beside its pool list, so the common case
/// takes a set from the last pool without a failing allocation.
pub(super) struct PoolCapacity {
    /// How many sets one pool holds.
    sets_per_pool: u32,
    /// How many sets the last pool has handed out.
    handed_out_set_count: u32,
}

impl PoolCapacity {
    /// A capacity whose first set opens the first pool.
    pub(super) fn new(sets_per_pool: u32) -> Self {
        Self {
            sets_per_pool: sets_per_pool.max(1),
            handed_out_set_count: 0,
        }
    }

    /// Takes one set for the coming allocation, and returns whether a new pool
    /// has to be created first.
    pub(super) fn take(&mut self) -> bool {
        if self.handed_out_set_count == 0 {
            self.handed_out_set_count = 1;
            return true;
        }
        if self.handed_out_set_count < self.sets_per_pool {
            self.handed_out_set_count += 1;
            return false;
        }
        self.handed_out_set_count = 1;
        true
    }
}

// =============================================================================
// Trace pipeline
// =============================================================================

/// The ray tracing pipeline, its binding table and the sets a pass binds.
///
/// The pass owns its buffers and writes them into the set it is handed; this
/// owns the pipeline, the layouts, the tables and the pools.
pub(crate) struct TracePipeline {
    /// What the pass is called in the error messages.
    label: &'static str,
    /// The pipeline itself.
    pipeline: vk::Pipeline,
    /// The layout the dispatch binds: the set and the push constants.
    pipeline_layout: vk::PipelineLayout,
    /// The one set the pass binds, with the bindings the pass declared.
    descriptor_set_layout: vk::DescriptorSetLayout,
    /// The binding types the set holds, so a new pool is sized for all of them.
    binding_types: Vec<vk::DescriptorType>,
    /// The pools the sets are allocated from; a full pool adds another.
    descriptor_pools: Vec<vk::DescriptorPool>,
    /// One set per (frame slot, surface), with the pool that owns it so a
    /// surface that goes away can give its sets back.
    descriptor_sets: HashMap<(usize, u32), (vk::DescriptorSet, vk::DescriptorPool)>,
    /// How many sets the last pool has handed out.
    pool_capacity: PoolCapacity,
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
}

impl TracePipeline {
    /// Builds the pipeline, its layout and its binding table.
    ///
    /// `stages` are the ray generation stage, the miss stage and the closest-hit
    /// stage, in that order, and `push_constant_size` is the size of the pass's
    /// push block.
    ///
    /// # Errors
    ///
    /// Returns a message when a stage module, the descriptor set layout, the
    /// pipeline layout, the pipeline, the group handles or the binding table
    /// cannot be built, or when the table cannot be written.
    pub(crate) fn new(
        raw: &RawDevice,
        label: &'static str,
        stages: &[TraceStage],
        hit_groups: &[TraceHitGroup],
        bindings: &[TraceBinding],
        push_constant_size: u32,
    ) -> Result<Self, String> {
        if hit_groups.len() < 3 {
            return Err(format!(
                "{label} pipeline: a traced pipeline needs a ray generation, a miss and a hit group"
            ));
        }
        // Step 1: The device's shader-group handle size and alignments, which
        // the binding table's layout follows.
        let properties = ray_tracing_pipeline_properties(raw);
        let handle_size = properties.shader_group_handle_size as vk::DeviceSize;
        let handle_alignment = properties.shader_group_handle_alignment.max(1) as vk::DeviceSize;
        let base_alignment = properties.shader_group_base_alignment.max(1) as vk::DeviceSize;
        let record_size = align_up(handle_size, handle_alignment);

        // Step 2: The three modules.
        let mut shader_modules = Vec::with_capacity(stages.len());
        let mut pipeline_stages = Vec::with_capacity(stages.len());
        for stage in stages {
            let shader_stage = ShaderStage::new(raw, stage.spirv_bytes, stage.label)?;
            pipeline_stages.push(
                vk::PipelineShaderStageCreateInfo::default()
                    .stage(stage.stage_flags)
                    .module(shader_stage.shader_module)
                    .name(STAGE_ENTRY_POINT_NAME),
            );
            shader_modules.push(shader_stage.shader_module);
        }

        // Step 3: The layout of the set the dispatch binds, and the layout the
        // push constants are declared on.
        let descriptor_bindings: Vec<vk::DescriptorSetLayoutBinding> = bindings
            .iter()
            .map(|binding| {
                vk::DescriptorSetLayoutBinding::default()
                    .binding(binding.binding)
                    .descriptor_type(binding.descriptor_type)
                    .descriptor_count(1)
                    .stage_flags(binding.stage_flags)
            })
            .collect();
        // SAFETY: the bindings are valid, and the device outlives the layout.
        let descriptor_set_layout = unsafe {
            raw.device().create_descriptor_set_layout(
                &vk::DescriptorSetLayoutCreateInfo::default().bindings(&descriptor_bindings),
                None,
            )
        }
        .map_err(|error| format!("{label} descriptor layout: {error}"))?;
        let push_constant_range = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::RAYGEN_KHR)
            .offset(0)
            .size(push_constant_size)];
        // SAFETY: the set layout was just created and the range is a constant.
        let pipeline_layout = unsafe {
            raw.device().create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default()
                    .set_layouts(std::slice::from_ref(&descriptor_set_layout))
                    .push_constant_ranges(&push_constant_range),
                None,
            )
        }
        .map_err(|error| format!("{label} pipeline layout: {error}"))?;

        // Step 4: The pipeline's shader groups, as the pass asked for them.
        let unused_shader_index = vk::SHADER_UNUSED_KHR;
        let shader_groups: Vec<vk::RayTracingShaderGroupCreateInfoKHR<'_>> = hit_groups
            .iter()
            .map(|hit_group| match *hit_group {
                TraceHitGroup::General { shader_index } => {
                    vk::RayTracingShaderGroupCreateInfoKHR::default()
                        .ty(vk::RayTracingShaderGroupTypeKHR::GENERAL)
                        .general_shader(shader_index)
                        .closest_hit_shader(unused_shader_index)
                        .any_hit_shader(unused_shader_index)
                        .intersection_shader(unused_shader_index)
                }
                TraceHitGroup::Triangles { shader_index } => {
                    vk::RayTracingShaderGroupCreateInfoKHR::default()
                        .ty(vk::RayTracingShaderGroupTypeKHR::TRIANGLES_HIT_GROUP)
                        .general_shader(unused_shader_index)
                        .closest_hit_shader(shader_index)
                        .any_hit_shader(unused_shader_index)
                        .intersection_shader(unused_shader_index)
                }
            })
            .collect();
        let pipeline_create_info = [vk::RayTracingPipelineCreateInfoKHR::default()
            .stages(&pipeline_stages)
            .groups(&shader_groups)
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
        .map_err(|(_, error)| format!("{label} pipeline: {error}"))?;
        let Some(pipeline) = pipelines.first().copied() else {
            return Err(format!("{label} pipeline: the device created none"));
        };

        // Step 5: The binding table: one record per group, each aligned the
        // way the device asks for.
        let shader_group_count = hit_groups.len() as u32;
        // SAFETY: the pipeline was just created with `shader_group_count`
        // groups, and the buffer is sized for all of their handles.
        let shader_group_handles = unsafe {
            raw.ray_tracing_pipeline_functions()
                .get_ray_tracing_shader_group_handles(
                    pipeline,
                    0,
                    shader_group_count,
                    shader_group_count as usize * handle_size as usize,
                )
        }
        .map_err(|error| format!("{label} shader group handles: {error}"))?;
        let mut group_offsets: Vec<vk::DeviceSize> =
            Vec::with_capacity(shader_group_count as usize);
        let mut next_offset: vk::DeviceSize = 0;
        for _ in 0..shader_group_count {
            group_offsets.push(next_offset);
            next_offset += align_up(record_size, base_alignment);
        }
        let table_size = group_offsets.last().copied().unwrap_or(0) + record_size;
        let binding_table = RawBuffer::new(
            raw,
            table_size,
            vk::BufferUsageFlags::SHADER_BINDING_TABLE_KHR
                | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS
                | vk::BufferUsageFlags::STORAGE_BUFFER,
            "traced shader binding table",
            MemoryUse::Upload,
        )?;
        let mut table_bytes = vec![0u8; table_size as usize];
        for (group, offset) in group_offsets.iter().enumerate() {
            let record_start = *offset as usize;
            let group_handle = &shader_group_handles
                [group * handle_size as usize..(group + 1) * handle_size as usize];
            table_bytes[record_start..record_start + group_handle.len()]
                .copy_from_slice(group_handle);
        }
        binding_table.write(raw, &table_bytes)?;
        // SAFETY: the table was just written and stays alive with the pipeline.
        let table_address = unsafe { binding_table.address(raw) };
        let binding_table_region = |offset: vk::DeviceSize| vk::StridedDeviceAddressRegionKHR {
            device_address: table_address + offset,
            stride: record_size,
            size: record_size,
        };

        Ok(Self {
            label,
            pipeline,
            pipeline_layout,
            descriptor_set_layout,
            binding_types: bindings
                .iter()
                .map(|binding| binding.descriptor_type)
                .collect(),
            descriptor_pools: Vec::new(),
            descriptor_sets: HashMap::new(),
            pool_capacity: PoolCapacity::new(SETS_PER_POOL),
            shader_modules,
            binding_table,
            raygen_region: binding_table_region(group_offsets[0]),
            miss_region: binding_table_region(group_offsets[1]),
            hit_region: binding_table_region(group_offsets[2]),
        })
    }

    /// Returns the set for `slot` and `surface`, allocating one when the pass
    /// has not asked for that pair before.
    ///
    /// The pass writes its own bindings into the returned set before it
    /// records. A set is rewritten only for the frame slot that is being
    /// recorded, which no submitted frame is still reading.
    ///
    /// # Errors
    ///
    /// Returns a message when no pool can hand out a set.
    pub(crate) fn descriptor_set_for(
        &mut self,
        raw: &RawDevice,
        slot: usize,
        surface: u32,
    ) -> Result<vk::DescriptorSet, String> {
        let descriptor_set_key = (slot, surface);
        if let Some((descriptor_set, _)) = self.descriptor_sets.get(&descriptor_set_key) {
            return Ok(*descriptor_set);
        }

        if self.pool_capacity.take() {
            self.add_descriptor_pool(raw)?;
        }
        let mut descriptor_set_allocation = self.allocate_descriptor_set(raw);
        if descriptor_set_allocation.is_err() {
            // A pool that refused the set is full, whatever its bookkeeping
            // said: a fresh pool takes it.
            self.add_descriptor_pool(raw)?;
            descriptor_set_allocation = self.allocate_descriptor_set(raw);
        }
        let (descriptor_set, descriptor_pool) = descriptor_set_allocation?;
        self.descriptor_sets
            .insert(descriptor_set_key, (descriptor_set, descriptor_pool));
        Ok(descriptor_set)
    }

    /// Gives back every set belonging to `surface`, because the surface is
    /// gone: the next frame's fewer surfaces then stay inside the pools that
    /// already exist.
    ///
    /// # Safety
    ///
    /// No submitted command still reads a set of `surface`.
    pub(crate) unsafe fn release_surface(&mut self, raw: &RawDevice, surface: u32) {
        let mut sets_to_free_by_pool: HashMap<vk::DescriptorPool, Vec<vk::DescriptorSet>> =
            HashMap::new();
        self.descriptor_sets
            .retain(|&(_, set_surface), &mut (set, pool)| {
                if set_surface == surface {
                    sets_to_free_by_pool.entry(pool).or_default().push(set);
                    false
                } else {
                    true
                }
            });
        // SAFETY: forwarded from this function's contract; every set was
        // allocated from the pool it is freed back to.
        unsafe {
            for (pool, sets) in sets_to_free_by_pool {
                let _ = raw.device().free_descriptor_sets(pool, &sets);
            }
        }
    }

    /// Creates one pool sized for [`SETS_PER_POOL`] sets of every binding the
    /// pass declared, and appends it to the list.
    fn add_descriptor_pool(&mut self, raw: &RawDevice) -> Result<(), String> {
        let mut pool_sizes: Vec<vk::DescriptorPoolSize> = Vec::new();
        for descriptor_type in &self.binding_types {
            match pool_sizes
                .iter_mut()
                .find(|pool_size| pool_size.ty == *descriptor_type)
            {
                Some(pool_size) => pool_size.descriptor_count += SETS_PER_POOL,
                None => pool_sizes.push(
                    vk::DescriptorPoolSize::default()
                        .ty(*descriptor_type)
                        .descriptor_count(SETS_PER_POOL),
                ),
            }
        }
        // SAFETY: the pool sizes name live descriptor types, and the pool is
        // created on the pass's own device.
        let descriptor_pool = unsafe {
            raw.device().create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(SETS_PER_POOL)
                    .pool_sizes(&pool_sizes),
                None,
            )
        }
        .map_err(|error| format!("{} descriptor pool: {error}", self.label))?;
        self.descriptor_pools.push(descriptor_pool);
        Ok(())
    }

    /// Allocates one set of the pass's layout from the last pool, and returns
    /// it with the pool that owns it.
    fn allocate_descriptor_set(
        &self,
        raw: &RawDevice,
    ) -> Result<(vk::DescriptorSet, vk::DescriptorPool), String> {
        let Some(descriptor_pool) = self.descriptor_pools.last().copied() else {
            return Err(format!("{} descriptor set: no pool", self.label));
        };
        // SAFETY: the pool and the layout were created by this pipeline.
        let allocated_descriptor_sets = unsafe {
            raw.device().allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(descriptor_pool)
                    .set_layouts(std::slice::from_ref(&self.descriptor_set_layout)),
            )
        }
        .map_err(|error| format!("{} descriptor set: {error}", self.label))?;
        let Some(descriptor_set) = allocated_descriptor_sets.first().copied() else {
            return Err(format!(
                "{} descriptor set: the pool returned none",
                self.label
            ));
        };
        Ok((descriptor_set, descriptor_pool))
    }

    /// Records one dispatch: bind the pipeline and the set, push the pass's
    /// constants and trace one ray per pixel.
    ///
    /// The renderer records the dispatch into a command encoder of its own and
    /// submits it before the raster work, so the queue runs the rays first.
    ///
    /// # Safety
    ///
    /// `push_constants` must be the pass's push block, and `descriptor_set`
    /// a set this pipeline handed out, already written with live objects of
    /// this device that outlive the command buffer.
    pub(crate) unsafe fn record_dispatch(
        &self,
        raw: &RawDevice,
        command_buffer: vk::CommandBuffer,
        descriptor_set: vk::DescriptorSet,
        push_constants: &[u8],
        width: u32,
        height: u32,
    ) {
        let device = raw.device();
        // SAFETY: forwarded from this function's contract; every handle bound
        // here was created by this pipeline on this device, and the command
        // buffer is recording.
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
                push_constants,
            );
            let empty_callable_region = vk::StridedDeviceAddressRegionKHR::default();
            raw.ray_tracing_pipeline_functions().cmd_trace_rays(
                command_buffer,
                &self.raygen_region,
                &self.miss_region,
                &self.hit_region,
                &empty_callable_region,
                width,
                height,
                1,
            );
        }
    }

    /// Destroys every raw object the pipeline owns.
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
            for descriptor_pool in self.descriptor_pools.drain(..) {
                raw.device().destroy_descriptor_pool(descriptor_pool, None);
            }
            raw.device()
                .destroy_descriptor_set_layout(self.descriptor_set_layout, None);
            for shader_module in self.shader_modules.drain(..) {
                raw.device().destroy_shader_module(shader_module, None);
            }
            self.binding_table.destroy(raw);
        }
    }
}

// =============================================================================
// Trace frame block
// =============================================================================

/// The per-frame values every traced pass reads, in one uniform block.
///
/// The block carries the frame's whole light block in the layout
/// [`LightBlock`] already writes, so the shaders read the same bytes the raster
/// shaders read. One block per frame slot is uploaded once for the frame,
/// before any surface traces, and every pass binds that slot's block.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TraceFrameBlock {
    /// The frame's lights, in the byte layout the shaders read.
    pub(crate) light_block: LightBlock,
    /// The ray tracing settings the shaders read this frame.
    pub(crate) traced_settings: TracedSettings,
    /// Which directional lights cast traced shadows, one bit per light.
    pub(crate) casting_mask: u32,
    /// How many directional lights cast traced shadows.
    pub(crate) casting_count: u32,
    /// The frame's sequence number, which the sampling sequences index.
    pub(crate) frame_sequence: u32,
    /// Which casting lights this frame traces; the others keep their history.
    pub(crate) traced_mask: u32,
    /// The frame's reference radiance: its brightest directional radiance plus
    /// the ambient term, which the firefly clamp scales.
    pub(crate) reference_radiance: f32,
    /// Padding to 240 bytes in the shader.
    pub(crate) reserved_reference: [u32; 3],
}

/// Which directional lights of a light block cast traced shadows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CastingLights {
    /// Bit `i` is set when directional light `i` casts traced shadows.
    pub(crate) mask: u32,
    /// How many directional lights cast traced shadows.
    pub(crate) count: u32,
}

/// The frame's reference radiance: the brightest directional light's radiance
/// plus the ambient term's luminance, floored so a dark frame still clamps at a
/// sensible scale.
pub(crate) fn reference_radiance(light_block: &LightBlock) -> f32 {
    let mut brightest_radiance = 0.0_f32;
    for light in &light_block.directional[..light_block.directional_count()] {
        let colour_max = light.colour[0].max(light.colour[1]).max(light.colour[2]);
        brightest_radiance = brightest_radiance.max(light.intensity.max(0.0) * colour_max.max(0.0));
    }
    let ambient_luminance = 0.2126 * light_block.ambient[0]
        + 0.7152 * light_block.ambient[1]
        + 0.0722 * light_block.ambient[2];
    (brightest_radiance + ambient_luminance.max(0.0)).max(1.0)
}

/// Which casting lights this frame traces, rotating through the casting mask
/// when there are more than `budget`.
///
/// A budget of zero traces none; a budget at least as large as the casting
/// count traces every casting light. The rotation starts at the first casting
/// light set above `frame_index` in the mask's light order.
pub(crate) fn lights_traced_this_frame(casting_mask: u32, budget: u32, frame_index: u32) -> u32 {
    let casting_light_indices: Vec<u32> = (0..4u32)
        .filter(|light_index| (casting_mask & (1 << light_index)) != 0)
        .collect();
    if casting_light_indices.is_empty() || budget == 0 {
        return 0;
    }
    if budget as usize >= casting_light_indices.len() {
        return casting_mask;
    }
    let rotation_start_index = (frame_index as usize) % casting_light_indices.len();
    let mut traced_mask = 0;
    for step in 0..budget as usize {
        let light_index =
            casting_light_indices[(rotation_start_index + step) % casting_light_indices.len()];
        traced_mask |= 1 << light_index;
    }
    traced_mask
}

/// The cosine of the half-angle of a directional light's disc, from its
/// angular radius in degrees clamped to the setting's 0–5° range.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn sun_disc_cos_theta_max(sun_angular_radius_degrees: f32) -> f32 {
    let clamped_radius = if sun_angular_radius_degrees.is_nan() {
        0.0
    } else {
        sun_angular_radius_degrees.clamp(0.0, 5.0)
    };
    clamped_radius.to_radians().cos()
}

/// Reads which directional lights of `light_block` cast traced shadows.
///
/// A light that does not exist, or one whose `casts_shadows` is not positive,
/// does not cast; a block with no directional light gives an empty mask and a
/// count of zero.
pub(crate) fn casting_lights(light_block: &LightBlock) -> CastingLights {
    let mut mask = 0u32;
    let mut count = 0u32;
    for (light_index, light) in light_block.directional[..light_block.directional_count()]
        .iter()
        .enumerate()
    {
        if light.casts_shadows > 0.5 {
            mask |= 1 << light_index;
            count += 1;
        }
    }
    CastingLights { mask, count }
}

impl TraceFrameBlock {
    /// Builds the block for one frame's lights and settings.
    pub(crate) fn new(light_block: LightBlock, settings: &RayTracingSettings) -> Self {
        let frame_casting_lights = casting_lights(&light_block);
        let frame_reference_radiance = reference_radiance(&light_block);
        Self {
            light_block,
            traced_settings: TracedSettings::from(settings),
            casting_mask: frame_casting_lights.mask,
            casting_count: frame_casting_lights.count,
            frame_sequence: 0,
            traced_mask: lights_traced_this_frame(
                frame_casting_lights.mask,
                settings.shadow_lights_per_frame,
                0,
            ),
            reference_radiance: frame_reference_radiance,
            reserved_reference: [0; 3],
        }
    }

    /// Sets the frame sequence the sampling sequences index, and which casting
    /// lights that frame traces.
    pub(crate) fn with_sequence(mut self, sequence: u32) -> Self {
        self.frame_sequence = sequence;
        self.traced_mask = lights_traced_this_frame(
            self.casting_mask,
            self.traced_settings.shadow_lights_per_frame,
            sequence,
        );
        self
    }

    /// Writes the block's bytes in the order the shaders read them.
    pub(crate) fn write_bytes(&self, bytes: &mut Vec<u8>) {
        self.light_block.write_bytes(bytes);
        bytes.extend_from_slice(bytemuck::bytes_of(&self.traced_settings));
        bytes.extend_from_slice(&self.casting_mask.to_le_bytes());
        bytes.extend_from_slice(&self.casting_count.to_le_bytes());
        bytes.extend_from_slice(&self.frame_sequence.to_le_bytes());
        bytes.extend_from_slice(&self.traced_mask.to_le_bytes());
        bytes.extend_from_slice(&self.reference_radiance.to_le_bytes());
        for reserved_word in self.reserved_reference {
            bytes.extend_from_slice(&reserved_word.to_le_bytes());
        }
    }
}

/// The per-(frame slot, surface) values every traced pass reads, in one
/// uniform block.
///
/// The block carries the surface's camera in this frame and the one before it,
/// so a shader can turn a pixel into a ray and reproject a hit into last
/// frame's pixels.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct TraceViewBlock {
    /// Clip space back to world space, column major.
    pub(crate) inverse_view_projection: [[f32; 4]; 4],
    /// Last frame's world-to-clip matrix, column major.
    pub(crate) previous_view_projection: [[f32; 4]; 4],
    /// Last frame's camera position in world space.
    pub(crate) previous_camera_position: [f32; 4],
    /// The surface's width and height in pixels.
    pub(crate) surface_size: [u32; 2],
    /// Padding so the block is a multiple of 16 bytes in the shader.
    pub(crate) reserved: [u32; 2],
}

/// The reference the traced passes use for a surface with no previous frame:
/// identity matrices, so a motion computed from it is finite but never used
/// where the instance has no history.
impl Default for TraceViewBlock {
    fn default() -> Self {
        Self {
            inverse_view_projection: [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ],
            previous_view_projection: [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ],
            previous_camera_position: [0.0; 4],
            surface_size: [0, 0],
            reserved: [0; 2],
        }
    }
}

/// The ray tracing settings in the byte layout the traced shaders read.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct TracedSettings {
    /// Half-angle of a directional light's disc, in degrees.
    pub(crate) sun_angular_radius_degrees: f32,
    /// Multiplier on the precision-scaled secondary ray origin offset.
    pub(crate) ray_bias: f32,
    /// Weight of the new frame in the history blend.
    pub(crate) temporal_feedback: f32,
    /// Multiple of the frame's reference radiance one sample may reach.
    pub(crate) firefly_clamp: f32,
    /// Cone rays per pixel per traced light.
    pub(crate) shadow_rays_per_light: u32,
    /// Casting lights traced per frame.
    pub(crate) shadow_lights_per_frame: u32,
    /// Bounce rays per pixel.
    pub(crate) indirect_rays_per_pixel: u32,
    /// GGX lobe rays per pixel.
    pub(crate) reflection_rays_per_pixel: u32,
    /// Spatial filter radius in pixels.
    pub(crate) denoise_radius: u32,
    /// Padding so the struct is a multiple of 16 bytes in the shader.
    pub(crate) reserved: [u32; 3],
}

impl From<&RayTracingSettings> for TracedSettings {
    fn from(settings: &RayTracingSettings) -> Self {
        Self {
            sun_angular_radius_degrees: settings.sun_angular_radius_degrees,
            ray_bias: settings.ray_bias,
            temporal_feedback: settings.temporal_feedback,
            firefly_clamp: settings.firefly_clamp,
            shadow_rays_per_light: settings.shadow_rays_per_light,
            shadow_lights_per_frame: settings.shadow_lights_per_frame,
            indirect_rays_per_pixel: settings.indirect_rays_per_pixel,
            reflection_rays_per_pixel: settings.reflection_rays_per_pixel,
            denoise_radius: settings.denoise_radius,
            reserved: [0; 3],
        }
    }
}

// =============================================================================
// Shader stage
// =============================================================================

/// One cooked stage: its module.
struct ShaderStage {
    /// The module the device compiled.
    shader_module: vk::ShaderModule,
}

impl ShaderStage {
    /// Loads one cooked `.spv` file into a module.
    ///
    /// `label` names the stage in the message a bad module produces.
    ///
    /// # Errors
    ///
    /// Returns a message when the bytes are not a SPIR-V module, or when the
    /// device cannot create the shader module.
    fn new(raw: &RawDevice, spirv_bytes: &[u8], label: &str) -> Result<Self, String> {
        let mut reader = std::io::Cursor::new(spirv_bytes);
        let words = ash::util::read_spv(&mut reader)
            .map_err(|error| format!("{label} stage is not SPIR-V: {error}"))?;
        // SAFETY: the words are a whole SPIR-V module, read from the cook's own
        // output.
        let shader_module = unsafe {
            raw.device()
                .create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&words), None)
        }
        .map_err(|error| format!("{label} shader module: {error}"))?;
        Ok(Self { shader_module })
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Rounds `unaligned_size` up to the next multiple of `alignment`.
pub(super) fn align_up(
    unaligned_size: vk::DeviceSize,
    alignment: vk::DeviceSize,
) -> vk::DeviceSize {
    let clamped_alignment = alignment.max(1);
    unaligned_size.div_ceil(clamped_alignment) * clamped_alignment
}

/// The device's ray tracing pipeline properties: the handle size and the
/// alignments the binding table follows.
pub(super) fn ray_tracing_pipeline_properties(
    raw: &RawDevice,
) -> vk::PhysicalDeviceRayTracingPipelinePropertiesKHR<'_> {
    let mut properties = vk::PhysicalDeviceRayTracingPipelinePropertiesKHR::default();
    let mut device_properties = vk::PhysicalDeviceProperties2::default().push_next(&mut properties);
    // SAFETY: the chain is built from live locals.
    unsafe {
        raw.instance()
            .get_physical_device_properties2(raw.physical_device(), &mut device_properties);
    }
    properties
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use std::mem;

    use super::*;

    #[test]
    fn a_binding_table_record_rounds_up_to_the_devices_alignment() {
        assert_eq!(align_up(32, 32), 32);
        assert_eq!(align_up(33, 32), 64);
        assert_eq!(align_up(0, 64), 0);
        assert_eq!(align_up(7, 0), 7);
    }

    /// The last pool hands out its sets, and the next one asks for a pool of
    /// its own: a frame with more surfaces than one pool holds keeps tracing
    /// instead of failing the allocation.
    #[test]
    fn the_pool_list_grows_past_one_pools_capacity() {
        let mut capacity = PoolCapacity::new(2);
        // The first set opens the first pool, the second reuses it.
        assert!(capacity.take(), "the first set opens the first pool");
        assert!(!capacity.take(), "the second set comes from the same pool");
        // A pool holding two sets is full: the third set opens the second pool.
        assert!(capacity.take(), "the third set opens a second pool");
        assert!(
            !capacity.take(),
            "the fourth set comes from the second pool"
        );
        assert!(capacity.take(), "the fifth set opens a third pool");
    }

    /// A capacity of zero is treated as one set per pool, so the pool list can
    /// never refuse to grow.
    #[test]
    fn a_zero_capacity_hands_out_one_set_per_pool() {
        let mut capacity = PoolCapacity::new(0);
        assert!(capacity.take());
        assert!(capacity.take());
    }

    /// The view block is 160 bytes: two column-major 4x4 matrices, the previous
    /// camera position, the size and its padding.
    #[test]
    fn the_view_block_is_one_hundred_sixty_bytes() {
        assert_eq!(mem::size_of::<TraceViewBlock>(), 160);
        assert_eq!(
            mem::offset_of!(TraceViewBlock, previous_view_projection),
            64
        );
        assert_eq!(
            mem::offset_of!(TraceViewBlock, previous_camera_position),
            128
        );
        assert_eq!(mem::offset_of!(TraceViewBlock, surface_size), 144);
        assert_eq!(TraceViewBlock::default().surface_size, [0, 0]);
    }

    /// Casting lights take turns when the frame budget is smaller than their
    /// count, and every casting light is traced when the budget covers them.
    #[test]
    fn casting_lights_take_turns_at_smaller_budgets() {
        // No casting light traces nothing at any budget.
        for budget in 0..=4 {
            assert_eq!(lights_traced_this_frame(0, budget, 3), 0);
        }
        // Four casting lights at budget four always all trace.
        assert_eq!(lights_traced_this_frame(0b1111, 4, 0), 0b1111);
        assert_eq!(lights_traced_this_frame(0b1111, 4, 7), 0b1111);
        // Budget one rotates one light per frame.
        assert_eq!(lights_traced_this_frame(0b1111, 1, 0), 0b0001);
        assert_eq!(lights_traced_this_frame(0b1111, 1, 1), 0b0010);
        assert_eq!(lights_traced_this_frame(0b1111, 1, 2), 0b0100);
        assert_eq!(lights_traced_this_frame(0b1111, 1, 3), 0b1000);
        assert_eq!(lights_traced_this_frame(0b1111, 1, 4), 0b0001);
        // Budget two takes the next two casting lights.
        assert_eq!(lights_traced_this_frame(0b1111, 2, 1), 0b0110);
        // A sparse mask rotates only through the casting lights.
        assert_eq!(lights_traced_this_frame(0b0101, 1, 0), 0b0001);
        assert_eq!(lights_traced_this_frame(0b0101, 1, 1), 0b0100);
        assert_eq!(lights_traced_this_frame(0b0101, 1, 2), 0b0001);
        assert_eq!(lights_traced_this_frame(0b0101, 2, 0), 0b0101);
    }

    /// The sun disc's cosine clamps its radius to the setting's 0–5° range.
    #[test]
    fn the_sun_disc_cosine_clamps_the_radius() {
        assert_eq!(sun_disc_cos_theta_max(0.0), 1.0);
        assert_eq!(sun_disc_cos_theta_max(f32::NAN), 1.0);
        let five_degrees = 5.0_f32.to_radians().cos();
        assert!((sun_disc_cos_theta_max(5.0) - five_degrees).abs() < 1e-6);
        assert!((sun_disc_cos_theta_max(9.0) - five_degrees).abs() < 1e-6);
        assert!((sun_disc_cos_theta_max(0.5) - 0.5_f32.to_radians().cos()).abs() < 1e-6);
    }

    /// The frame block carries the whole light block, in the layout the
    /// shaders read, at offset zero, and the settings right after it.
    #[test]
    fn the_frame_block_carries_the_light_block_at_its_start() {
        assert_eq!(mem::offset_of!(TraceFrameBlock, light_block), 0);
        assert_eq!(mem::size_of::<LightBlock>(), 160);
        assert_eq!(mem::offset_of!(TraceFrameBlock, traced_settings), 160);
        assert_eq!(mem::size_of::<TracedSettings>(), 48);
        assert_eq!(mem::offset_of!(TraceFrameBlock, casting_mask), 208);
        assert_eq!(mem::offset_of!(TraceFrameBlock, casting_count), 212);
        assert_eq!(mem::offset_of!(TraceFrameBlock, frame_sequence), 216);
        assert_eq!(mem::offset_of!(TraceFrameBlock, reference_radiance), 224);
        assert_eq!(mem::size_of::<TraceFrameBlock>(), 240);
        let mut light_block = LightBlock::new();
        light_block.add_ambient([0.25, 0.5, 0.75], 2.0);
        light_block.push_directional(pill_renderer_api::DirectionalLightBlock {
            direction: [0.0, 1.0, 0.0],
            intensity: 3.0,
            colour: [1.0, 0.9, 0.8],
            casts_shadows: 1.0,
        });
        let frame_block = TraceFrameBlock::new(light_block, &RayTracingSettings::default());
        let mut frame_block_bytes = Vec::new();
        frame_block.write_bytes(&mut frame_block_bytes);
        let mut light_bytes = Vec::new();
        light_block.write_bytes(&mut light_bytes);
        assert_eq!(&frame_block_bytes[..160], light_bytes.as_slice());
        assert_eq!(frame_block_bytes.len(), 240);
    }

    /// A block with no directional light has no casting light; a light with the
    /// flag off does not cast; absent slots are never read.
    #[test]
    fn the_casting_mask_names_the_flagged_live_lights_only() {
        let mut light_block = LightBlock::new();
        assert_eq!(
            casting_lights(&light_block),
            CastingLights { mask: 0, count: 0 }
        );
        light_block.push_directional(pill_renderer_api::DirectionalLightBlock {
            direction: [0.0, 1.0, 0.0],
            intensity: 1.0,
            colour: [1.0; 3],
            casts_shadows: 1.0,
        });
        light_block.push_directional(pill_renderer_api::DirectionalLightBlock {
            direction: [1.0, 0.0, 0.0],
            intensity: 1.0,
            colour: [1.0; 3],
            casts_shadows: 0.0,
        });
        assert_eq!(
            casting_lights(&light_block),
            CastingLights {
                mask: 0b01,
                count: 1
            }
        );
        light_block.push_directional(pill_renderer_api::DirectionalLightBlock {
            direction: [0.0, 0.0, 1.0],
            intensity: 1.0,
            colour: [1.0; 3],
            casts_shadows: 1.0,
        });
        light_block.push_directional(pill_renderer_api::DirectionalLightBlock {
            direction: [0.0, -1.0, 0.0],
            intensity: 1.0,
            colour: [1.0; 3],
            casts_shadows: 1.0,
        });
        assert_eq!(
            casting_lights(&light_block),
            CastingLights {
                mask: 0b1101,
                count: 3
            }
        );
    }

    /// Every live light casting gives all four bits, and a fifth push is
    /// refused and leaves the mask alone.
    #[test]
    fn every_live_light_can_cast() {
        let mut light_block = LightBlock::new();
        for _ in 0..pill_renderer_api::DIRECTIONAL_LIGHT_CAPACITY {
            light_block.push_directional(pill_renderer_api::DirectionalLightBlock {
                direction: [0.0, 1.0, 0.0],
                intensity: 1.0,
                colour: [1.0; 3],
                casts_shadows: 1.0,
            });
        }
        assert!(
            !light_block.push_directional(pill_renderer_api::DirectionalLightBlock {
                direction: [0.0, 1.0, 0.0],
                intensity: 1.0,
                colour: [1.0; 3],
                casts_shadows: 1.0,
            })
        );
        assert_eq!(
            casting_lights(&light_block),
            CastingLights {
                mask: 0b1111,
                count: 4
            }
        );
    }
}
