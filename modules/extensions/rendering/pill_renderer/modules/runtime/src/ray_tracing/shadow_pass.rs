//! The shadow pass: one ray tracing dispatch per surface that fills its mask.
//!
//! # Responsibilities
//!
//! - Create the ray tracing pipeline, its descriptor set layout and the shader
//!   binding table once, from the cooked SPIR-V stages ([`ShadowPass::new`]).
//! - Bind the frame's top-level structure and the surface's mask into a
//!   descriptor set, then record the dispatch into a wgpu command encoder
//!   ([`ShadowPass::record`]).
//! - Destroy every raw object it owns, before the device it was made on.
//!
//! # Design
//!
//! wgpu exposes no way to create a ray tracing pipeline or to dispatch one, so
//! this is raw Vulkan: modules, groups, the table, the set and
//! `vkCmdTraceRaysKHR`. The renderer records the dispatch into a command
//! encoder of its own and submits it before its raster work, so the queue runs
//! the rays first.
//!
//! One descriptor set is kept per (frame slot, surface). The frame slot means a
//! set is not rewritten while a submitted frame still runs it. The surface
//! means two surfaces in one frame do not fight over the mask they bind.

// Standard library
use std::collections::HashMap;
use std::ffi::CStr;
use std::mem;

// External crates
use ash::vk;

// Current crate
use crate::ray_tracing::{
    device::RawDevice,
    memory::{MemoryUse, RawBuffer},
};

// =============================================================================
// Constants
// =============================================================================

/// The cooked ray generation stage.
const RAYGEN_STAGE: &[u8] = include_bytes!("../../res/shaders/raytracing/shadow_raygen.spv");
/// The cooked miss stage.
const MISS_STAGE: &[u8] = include_bytes!("../../res/shaders/raytracing/shadow_miss.spv");
/// The cooked closest-hit stage.
const CLOSEST_HIT_STAGE: &[u8] =
    include_bytes!("../../res/shaders/raytracing/shadow_closesthit.spv");

/// The entry point every stage's module carries.
///
/// slangc gives each stage's SPIR-V module the entry point `main`, whatever the
/// source function was called. A ray tracing pipeline names the entry point it
/// wants, so all three stages are addressed by that one name.
const STAGE_ENTRY_POINT_NAME: &CStr = c"main";

/// How many shader groups the pipeline has: one ray generation, one miss and
/// one hit group.
const SHADER_GROUP_COUNT: usize = 3;

/// How deep a ray may recurse.
///
/// One: the ray generation stage traces both the primary and the shadow ray, so
/// no hit shader ever starts another ray.
const MAXIMUM_RECURSION_DEPTH: u32 = 1;

// =============================================================================
// Push constants
// =============================================================================

/// The light values the two traced passes carry.
///
/// Each stage's push block declares them after its own size and matrix. Both
/// passes carry the same three vectors, so one struct and one conversion serve
/// them: the first directional light the frame carries, and the frame's summed
/// ambient light. The shadow stage reads only the light's direction. The
/// reflection stage also uses its colour, its intensity and the ambient fill.
///
/// The passes read these through push constants rather than binding the light
/// block: their descriptor sets are built by hand, and a 128-byte push range
/// needs no extra buffer kept alive across frames.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct RayTracingLights {
    /// The unit vector from a surface toward the first directional light.
    pub(crate) direction: [f32; 3],
    /// That light's brightness.
    pub(crate) intensity: f32,
    /// That light's linear RGB colour.
    pub(crate) colour: [f32; 3],
    /// Unused; fills the vector, as the shader declares it.
    pub(crate) reserved: f32,
    /// The scene's summed ambient light, colour times intensity.
    pub(crate) ambient: [f32; 3],
    /// Unused; fills the vector, as the shader declares it.
    pub(crate) ambient_reserved: f32,
}

impl RayTracingLights {
    /// The values to trace with, taken from a frame's light block.
    ///
    /// A frame with no directional light gives the traced passes a black key
    /// light. A frame with no ambient light gives them no fill, so a scene that
    /// declares no light stays unlit in the traced picture too.
    pub(crate) fn from_light_block(light_block: &pill_renderer_api::LightBlock) -> Self {
        let directional_light = light_block
            .directional
            .first()
            .copied()
            .filter(|_| light_block.directional_count() > 0)
            .unwrap_or_default();
        Self {
            direction: directional_light.direction,
            intensity: directional_light.intensity,
            colour: directional_light.colour,
            reserved: 0.0,
            ambient: [
                light_block.ambient[0],
                light_block.ambient[1],
                light_block.ambient[2],
            ],
            ambient_reserved: 0.0,
        }
    }
}

/// The values the ray generation stage reads for one dispatch, laid out as its
/// `ShadowPush` declares them: the surface camera's inverse view-projection,
/// the mask's size, then the lights.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct ShadowPushConstants {
    /// Clip space back to world space, column major.
    pub(crate) inverse_view_projection: [[f32; 4]; 4],
    /// How many pixels wide the mask is.
    pub(crate) mask_width: u32,
    /// How many pixels tall the mask is.
    pub(crate) mask_height: u32,
    /// Padding so the light vectors start at byte 80, a 16-byte boundary, as
    /// the shader declares them.
    pub(crate) reserved: [u32; 2],
    /// The light the shadow rays travel toward.
    pub(crate) lights: RayTracingLights,
}

/// What one surface's dispatch traces against and where its mask goes.
pub(crate) struct ShadowDispatch {
    /// The mask buffer the ray generation stage writes, as a Vulkan handle.
    pub(crate) mask: vk::Buffer,
    /// The top-level structure the frame built.
    pub(crate) top_level: vk::AccelerationStructureKHR,
    /// The mask's width and height in pixels.
    pub(crate) size: (u32, u32),
    /// The surface camera's world-to-clip matrix, inverted.
    pub(crate) inverse_view_projection: [[f32; 4]; 4],
    /// The surface the dispatch fills, so two surfaces keep their own sets.
    pub(crate) surface: u32,
    /// Which slot of the frame ring the structure came from.
    pub(crate) slot: usize,
    /// The frame's first directional light, which the shadow rays follow.
    pub(crate) lights: RayTracingLights,
}

// =============================================================================
// Shadow pass
// =============================================================================

/// The ray tracing pipeline, its binding table and the sets the dispatch binds.
pub(crate) struct ShadowPass {
    /// The pipeline itself.
    pipeline: vk::Pipeline,
    /// The layout the dispatch binds: the set and the push constants.
    pipeline_layout: vk::PipelineLayout,
    /// The one set: the top-level structure and the mask.
    descriptor_set_layout: vk::DescriptorSetLayout,
    /// Where the sets above are allocated from.
    descriptor_pool: vk::DescriptorPool,
    /// One set per (frame slot, surface).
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
}

impl ShadowPass {
    /// Builds the pipeline, its layout and its binding table.
    ///
    /// # Errors
    ///
    /// Returns a message when a stage module, the descriptor set layout, the
    /// pipeline layout, the pipeline, the group handles, the binding table or
    /// the descriptor pool cannot be built, or when the table cannot be
    /// written. The renderer warns once for that surface and draws it without
    /// shadows; a later frame tries again.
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
            "shadow ray generation",
        )?;
        let miss = ShaderStage::new(
            raw,
            MISS_STAGE,
            vk::ShaderStageFlags::MISS_KHR,
            STAGE_ENTRY_POINT_NAME,
            "shadow miss",
        )?;
        let closest_hit = ShaderStage::new(
            raw,
            CLOSEST_HIT_STAGE,
            vk::ShaderStageFlags::CLOSEST_HIT_KHR,
            STAGE_ENTRY_POINT_NAME,
            "shadow closest hit",
        )?;
        let shader_modules: Vec<vk::ShaderModule> = [&raygen, &miss, &closest_hit]
            .iter()
            .map(|stage| stage.module)
            .collect();

        // Step 3: The layout of the set the dispatch binds, and the layout the
        // push constants are declared on.
        let descriptor_bindings = [
            vk::DescriptorSetLayoutBinding::default()
                .binding(0)
                .descriptor_type(vk::DescriptorType::ACCELERATION_STRUCTURE_KHR)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::RAYGEN_KHR),
            vk::DescriptorSetLayoutBinding::default()
                .binding(1)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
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
        .map_err(|error| format!("shadow descriptor layout: {error}"))?;
        let push_constant_size = mem::size_of::<ShadowPushConstants>() as u32;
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
        .map_err(|error| format!("shadow pipeline layout: {error}"))?;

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
        .map_err(|(_, error)| format!("shadow pipeline: {error}"))?;
        let Some(pipeline) = pipelines.first().copied() else {
            return Err("shadow pipeline: the device created none".to_string());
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
        .map_err(|error| format!("shadow shader group handles: {error}"))?;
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
            "shadow shader binding table",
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
                .descriptor_count(8),
        ];
        // SAFETY: the pool sizes name live descriptor types, and the pool is
        // created on this pass's own device.
        let descriptor_pool = unsafe {
            raw.device().create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(8)
                    .pool_sizes(&pool_sizes),
                None,
            )
        }
        .map_err(|error| format!("shadow descriptor pool: {error}"))?;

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
        })
    }

    /// Records one surface's dispatch: bind the frame's top-level structure and
    /// the surface's mask, then trace one ray per pixel.
    ///
    /// The renderer records the dispatch into a command encoder of its own and
    /// submits it before the raster work, so the queue runs the rays first.
    ///
    /// # Errors
    ///
    /// Returns a message when the descriptor set for this dispatch cannot be
    /// allocated.
    pub(crate) fn record(
        &mut self,
        raw: &RawDevice,
        command_buffer: vk::CommandBuffer,
        dispatch: ShadowDispatch,
    ) -> Result<(), String> {
        let descriptor_set = self.descriptor_set_for(
            raw,
            dispatch.slot,
            dispatch.surface,
            dispatch.top_level,
            dispatch.mask,
        )?;
        let push_constants = ShadowPushConstants {
            inverse_view_projection: dispatch.inverse_view_projection,
            mask_width: dispatch.size.0.max(1),
            mask_height: dispatch.size.1.max(1),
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
                push_constants.mask_width,
                push_constants.mask_height,
                1,
            );
        }
        Ok(())
    }

    /// Returns the set for `slot` and `surface`, pointing it at `top_level` and
    /// `mask`.
    ///
    /// A set is rewritten only for the frame slot that is being recorded, which
    /// no submitted frame is still reading.
    fn descriptor_set_for(
        &mut self,
        raw: &RawDevice,
        slot: usize,
        surface: u32,
        top_level: vk::AccelerationStructureKHR,
        mask: vk::Buffer,
    ) -> Result<vk::DescriptorSet, String> {
        let descriptor_set_key = (slot, surface);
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
                .map_err(|error| format!("shadow descriptor set: {error}"))?;
                let Some(descriptor_set) = allocated_descriptor_sets.first().copied() else {
                    return Err("shadow descriptor set: the pool returned none".to_string());
                };
                self.descriptor_sets
                    .insert(descriptor_set_key, descriptor_set);
                descriptor_set
            }
        };
        let mut acceleration_structure = vk::WriteDescriptorSetAccelerationStructureKHR::default()
            .acceleration_structures(std::slice::from_ref(&top_level));
        let structure_write = vk::WriteDescriptorSet::default()
            .dst_set(descriptor_set)
            .dst_binding(0)
            .descriptor_type(vk::DescriptorType::ACCELERATION_STRUCTURE_KHR)
            .descriptor_count(1)
            .push_next(&mut acceleration_structure);
        let mask_info = vk::DescriptorBufferInfo::default()
            .buffer(mask)
            .offset(0)
            .range(vk::WHOLE_SIZE);
        let mask_write = vk::WriteDescriptorSet::default()
            .dst_set(descriptor_set)
            .dst_binding(1)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .descriptor_count(1)
            .buffer_info(std::slice::from_ref(&mask_info));
        // SAFETY: the set belongs to this pool, and both writes name live
        // objects of this device.
        unsafe {
            raw.device()
                .update_descriptor_sets(&[structure_write, mask_write], &[]);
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
        }
    }
}

// =============================================================================
// Shader stage
// =============================================================================

/// One cooked stage: its module and the entry point the pipeline names.
///
/// Shared with [`super::reflection_pass`], because both passes build their
/// modules from cooked SPIR-V exactly the same way.
pub(super) struct ShaderStage {
    /// The module the device compiled.
    pub(super) module: vk::ShaderModule,
    /// The stage the module's entry point runs at.
    pub(super) stage: vk::ShaderStageFlags,
    /// The entry point's name.
    entry_point_name: &'static CStr,
}

impl ShaderStage {
    /// Loads one cooked `.spv` file into a module.
    ///
    /// `label` names the pass in the message a bad module produces.
    ///
    /// # Errors
    ///
    /// Returns a message when the bytes are not a SPIR-V module, or when the
    /// device cannot create the shader module.
    pub(super) fn new(
        raw: &RawDevice,
        bytes: &[u8],
        stage: vk::ShaderStageFlags,
        entry_point_name: &'static CStr,
        label: &str,
    ) -> Result<Self, String> {
        let mut reader = std::io::Cursor::new(bytes);
        let words = ash::util::read_spv(&mut reader)
            .map_err(|error| format!("{label} stage is not SPIR-V: {error}"))?;
        // SAFETY: the words are a whole SPIR-V module, read from the cook's own
        // output.
        let module = unsafe {
            raw.device()
                .create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&words), None)
        }
        .map_err(|error| format!("{label} shader module: {error}"))?;
        Ok(Self {
            module,
            stage,
            entry_point_name,
        })
    }

    /// The pipeline stage this module runs in.
    pub(super) fn pipeline_stage(&self) -> vk::PipelineShaderStageCreateInfo<'_> {
        vk::PipelineShaderStageCreateInfo::default()
            .stage(self.stage)
            .module(self.module)
            .name(self.entry_point_name)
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
    use super::*;

    #[test]
    fn a_push_constant_block_holds_the_matrix_the_size_and_the_light() {
        // 64 bytes of matrix, 16 of size, 48 of lights: exactly the 128-byte
        // range every Vulkan device guarantees push constants can hold.
        assert_eq!(mem::size_of::<ShadowPushConstants>(), 128);
        assert_eq!(mem::size_of::<RayTracingLights>(), 48);
    }

    #[test]
    fn the_traced_passes_read_the_frames_first_light_and_its_ambient() {
        let mut light_block = pill_renderer_api::LightBlock::new();
        light_block.add_ambient([0.1, 0.2, 0.3], 2.0);
        // No directional light yet: the traced key light is black.
        let unlit_lights = RayTracingLights::from_light_block(&light_block);
        assert_eq!(unlit_lights.intensity, 0.0);
        assert_eq!(unlit_lights.colour, [0.0; 3]);
        assert_eq!(unlit_lights.ambient, [0.2, 0.4, 0.6]);

        light_block.push_directional(pill_renderer_api::DirectionalLightBlock {
            direction: [0.0, 1.0, 0.0],
            intensity: 3.0,
            colour: [1.0, 0.9, 0.8],
            casts_shadows: 1.0,
        });
        light_block.push_directional(pill_renderer_api::DirectionalLightBlock {
            direction: [1.0, 0.0, 0.0],
            intensity: 9.0,
            colour: [0.0; 3],
            casts_shadows: 1.0,
        });
        let lit_lights = RayTracingLights::from_light_block(&light_block);
        assert_eq!(lit_lights.direction, [0.0, 1.0, 0.0]);
        assert_eq!(lit_lights.intensity, 3.0);
        assert_eq!(lit_lights.colour, [1.0, 0.9, 0.8]);
    }

    #[test]
    fn the_binding_table_regions_follow_the_device_alignment() {
        // The record is the handle size rounded up to the handle alignment, and
        // each region starts at the group base alignment.
        assert_eq!(align_up(32, 32), 32);
        assert_eq!(align_up(33, 32), 64);
        assert_eq!(align_up(0, 64), 0);
        let record_size = align_up(32, 32);
        let miss_offset = align_up(record_size, 64);
        let hit_offset = miss_offset + align_up(record_size, 64);
        assert_eq!((miss_offset, hit_offset), (64, 128));
    }
}
