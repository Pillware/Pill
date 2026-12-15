//! Acceleration structures: one bottom-level structure per mesh, plus one
//! top-level structure for each frame in flight.
//!
//! # Responsibilities
//!
//! - Build a bottom-level structure for every mesh the frame draws, from the
//!   vertex and index buffers wgpu already uploaded ([`RayTracingScene`]).
//! - Rebuild a mesh's structure when its buffers change, and forget the
//!   structure of a mesh that is gone.
//! - Build the frame's top-level structure over the frame's instances, from the
//!   instance matrices the renderer already built for its draws.
//! - Destroy every raw object it owns, before the device it was made on.
//!
//! # Design
//!
//! The structures are raw because wgpu keeps the Vulkan handle of a structure
//! it built private, so a structure wgpu built cannot be bound into a pipeline
//! of our own. wgpu still owns the geometry: a build reads the same
//! `vk::Buffer`s, through the device addresses wgpu enabled when ray tracing
//! was asked for.
//!
//! A frame's builds are recorded into one command buffer taken from one of
//! wgpu's own encoders. The raw work then travels in wgpu's submission stream,
//! and the queue keeps it in order with the uploads that came before it. A mesh
//! structure is built when its mesh appears or changes, which is rare. The
//! top-level structure is built once per frame.
//!
//! The top-level structures live in one of [FRAMES_IN_FLIGHT] slots and the
//! ring moves on every frame, so a slot is rewritten only after the frames that
//! read it have been submitted. A mesh structure that a build replaced waits
//! the same number of frames before it is destroyed: wgpu does not track raw
//! reads, so it would otherwise free memory the GPU is still reading.

// Standard library
use std::collections::{HashMap, HashSet};

// External crates
use ash::vk;

// Current crate
use crate::{
    frame::{instance::Instance, render_queue::QueuedDraw},
    providers::ray_tracing::{
        device::RawDevice,
        indirect_pass::{self, IndirectDispatch},
        memory::{MemoryUse, RawBuffer},
        previous_transforms::PreviousTransforms,
        primary_pass::{self, PrimaryDispatch},
        reflection_pass::{self, ReflectionDispatch, ReflectionSky, SkyAppearance, TracedInstance},
        shadow_pass,
        trace_pipeline::{TraceFrameBlock, TraceViewBlock},
    },
    resources::{
        texel_buffer::TexelBuffer, RendererMesh, RendererMeshHandle, RendererResourceStorage,
    },
};

// =============================================================================
// SkySample
// =============================================================================

/// The scene's sky as one dispatch shows it: the panorama's texels, and how the
/// sky pass draws them.
///
/// A ray that leaves the scene returns the part of the panorama it points at,
/// so a polished surface shows the studio it stands in rather than one colour.
pub(crate) struct SkySample<'a> {
    /// The panorama, uploaded beside its texture.
    pub(crate) panorama: &'a TexelBuffer,
    /// Multiplies the panorama's radiance.
    pub(crate) exposure: f32,
    /// Linear RGB multiplied into it.
    pub(crate) tint: [f32; 3],
    /// Degrees the panorama is turned about the world's up axis.
    pub(crate) rotation_degrees: f32,
    /// The sky's average radiance, which the lit shader takes back out of its
    /// ambient term. This stage adds a reflection on top of a surface's shading
    /// instead of lighting it, so it never reads the value directly.
    pub(crate) irradiance: [f32; 3],
}

// =============================================================================
// Constants
// =============================================================================

/// The number of top-level structures kept alive at once, one per frame in
/// flight.
///
/// The frame ring has this many slots and moves on by one every frame, so a
/// slot is reused only after this many frames. That keeps the CPU from
/// overwriting instance records the GPU is still reading.
pub(crate) const FRAMES_IN_FLIGHT: usize = 2;

/// The build flags every structure is built with.
///
/// `PREFER_FAST_TRACE` spends more time on the build to make traversal faster,
/// which suits structures that are read every frame.
const BUILD_FLAGS: vk::BuildAccelerationStructureFlagsKHR =
    vk::BuildAccelerationStructureFlagsKHR::PREFER_FAST_TRACE;

/// The mask an instance is built with: every ray hits it.
const INSTANCE_MASK: u32 = 0xFF;

/// The smallest buffer Vulkan accepts, in bytes.
const MINIMUM_BUFFER_SIZE: vk::DeviceSize = 1;

// =============================================================================
// Instance record
// =============================================================================

/// One instance of the frame's top-level structure, laid out the way
/// `VkAccelerationStructureInstanceKHR` expects.
///
/// The record is plain bytes rather than the `ash` struct, because the renderer
/// already has the values in this shape: the three row-major model rows its
/// vertex shader reads, two packed 32-bit fields, and the address of the mesh's
/// structure.
#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
struct InstanceRecord {
    /// The instance's model matrix, row-major as Vulkan wants it.
    transform: [f32; 12],
    /// The instance's index in the low 24 bits, its mask in the high 8.
    custom_index_and_mask: u32,
    /// The shader binding table record in the low 24 bits, flags in the high 8.
    /// Every instance here uses record 0 with no flags.
    offset_and_flags: u32,
    /// The device address of the mesh's bottom-level structure.
    acceleration_structure: u64,
}

impl InstanceRecord {
    /// Builds the record for instance number `instance_index` of the mesh at
    /// `mesh_address`.
    fn new(
        instance_index: usize,
        model_rows: [[f32; 4]; 3],
        mesh_address: vk::DeviceAddress,
        cull_disabled: bool,
    ) -> Self {
        let mut transform = [0.0_f32; 12];
        for (row, values) in model_rows.iter().enumerate() {
            transform[row * 4..row * 4 + 4].copy_from_slice(values);
        }
        Self {
            transform,
            custom_index_and_mask: (instance_index as u32 & 0x00FF_FFFF) | (INSTANCE_MASK << 24),
            // The instance's flags sit in the top byte: bit 0 turns triangle
            // facing culling off for this instance.
            offset_and_flags: if cull_disabled { 1 << 24 } else { 0 },
            acceleration_structure: mesh_address,
        }
    }
}

// =============================================================================
// Scene tables
// =============================================================================

/// What the scene closest-hit shader reads: the pools that hold every mesh's
/// vertices and indices, and one entry per draw of the frame.
///
/// The shadow pass does not need any of this. A closest-hit has no vertex
/// buffer bound for the mesh it hit and no material bind group, so the frame
/// gives it both: a slice of a shared pool for the geometry, and the material
/// values in the instance record.
struct SceneTables {
    /// The vertex pool: two `float4`s per vertex, the object-space position
    /// then the object-space normal. Every drawn mesh is appended in queue
    /// order.
    vertices: wgpu::Buffer,
    /// The pool's indices, every drawn mesh appended in the same order.
    indices: wgpu::Buffer,
    /// One entry per draw; the top-level structure's custom index is the draw's
    /// index in the frame.
    instances: wgpu::Buffer,
    /// How many entries `instances` can hold.
    instance_capacity: usize,
    /// Where each mesh's vertices start (in `float4`s) and its indices start
    /// (in indices).
    mesh_slices: HashMap<RendererMeshHandle, (u32, u32)>,
}

// =============================================================================
// Report
// =============================================================================

/// What one frame's build did, for the debug line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct BuildReport {
    /// How many mesh structures were built, new or rebuilt.
    pub(crate) mesh_count: u32,
    /// How many instances the top-level structure holds.
    pub(crate) instance_count: u32,
}

// =============================================================================
// Mesh structures
// =============================================================================

/// A mesh's bottom-level structure, with what its build read.
struct MeshStructure {
    /// The structure itself.
    structure: vk::AccelerationStructureKHR,
    /// The memory the structure lives in.
    storage: RawBuffer,
    /// The address the top-level structure refers to it by.
    address: vk::DeviceAddress,
    /// The vertex buffer the build read. It is held here, even though nothing
    /// reads it, so wgpu cannot free a replaced buffer the GPU still reads:
    /// wgpu does not see the raw build.
    #[expect(
        dead_code,
        reason = "held so wgpu cannot free a buffer a raw build still reads"
    )]
    vertex_buffer: wgpu::Buffer,
    /// The index buffer the build read, kept alive for the same reason.
    #[expect(
        dead_code,
        reason = "held so wgpu cannot free a buffer a raw build still reads"
    )]
    index_buffer: wgpu::Buffer,
}

impl MeshStructure {
    /// Destroys the structure and its storage.
    ///
    /// # Safety
    ///
    /// No command still reads the structure.
    unsafe fn destroy(self, raw: &RawDevice) {
        // SAFETY: forwarded from this function's contract.
        unsafe {
            raw.structures()
                .destroy_acceleration_structure(self.structure, None);
            self.storage.destroy(raw);
        }
    }
}

/// A mesh structure to build, with everything the recording step needs.
struct PendingMesh {
    /// The mesh the structure belongs to.
    mesh_handle: RendererMeshHandle,
    /// The structure, created but not built yet.
    unbuilt_structure: MeshStructure,
    /// The geometry the build reads.
    geometry: vk::AccelerationStructureGeometryKHR<'static>,
    /// How many triangles the geometry holds.
    triangle_count: u32,
    /// How much scratch memory the build needs.
    scratch_size: vk::DeviceSize,
    /// Where in the shared scratch memory this build works.
    scratch_offset: vk::DeviceSize,
}

// =============================================================================
// The frame's structure
// =============================================================================

/// The frame's top-level structure and the buffers it is built from.
struct FrameStructure {
    /// The structure itself.
    structure: vk::AccelerationStructureKHR,
    /// The memory the structure lives in.
    storage: RawBuffer,
    /// The memory the build works in.
    scratch: RawBuffer,
    /// The instance records the build reads, written by the CPU every frame.
    instances: RawBuffer,
    /// How many instance records the slot is sized for.
    instance_capacity: u32,
    /// The frame block the traced passes bind: the frame's light block.
    frame_block: RawBuffer,
}

impl FrameStructure {
    /// Builds an empty slot sized for `instance_capacity` instances.
    fn new(raw: &RawDevice, instance_capacity: u32) -> Result<Self, String> {
        let clamped_capacity = instance_capacity.max(1);
        let build_sizes = top_level_sizes(raw, clamped_capacity);
        let storage = RawBuffer::new(
            raw,
            build_sizes.acceleration_structure_size,
            vk::BufferUsageFlags::ACCELERATION_STRUCTURE_STORAGE_KHR
                | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS,
            "frame acceleration structure",
            MemoryUse::DeviceOnly,
        )?;
        let structure = create_structure(
            raw,
            storage.handle(),
            build_sizes.acceleration_structure_size,
            vk::AccelerationStructureTypeKHR::TOP_LEVEL,
        )?;
        let instances = RawBuffer::new(
            raw,
            instance_records_size(clamped_capacity),
            vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS,
            "frame instances",
            MemoryUse::Upload,
        )?;
        let scratch = RawBuffer::new(
            raw,
            build_sizes.build_scratch_size,
            vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS,
            "frame build scratch",
            MemoryUse::DeviceOnly,
        )?;
        let frame_block = RawBuffer::new(
            raw,
            std::mem::size_of::<TraceFrameBlock>() as vk::DeviceSize,
            vk::BufferUsageFlags::UNIFORM_BUFFER,
            "traced frame block",
            MemoryUse::Upload,
        )?;
        Ok(Self {
            structure,
            storage,
            scratch,
            instances,
            instance_capacity: clamped_capacity,
            frame_block,
        })
    }

    /// Makes the slot hold `instance_count` records, replacing it when the frame
    /// outgrew it.
    fn ensure_capacity(&mut self, raw: &RawDevice, instance_count: u32) -> Result<(), String> {
        if self.instance_capacity >= instance_count.max(1) {
            return Ok(());
        }
        let larger_slot = Self::new(raw, instance_count)?;
        let previous_structure = std::mem::replace(self, larger_slot);
        // SAFETY: the frame that read the old structure was submitted before
        // this one, and nothing reads the structure between builds.
        unsafe { previous_structure.destroy(raw) };
        Ok(())
    }

    /// Destroys the structure and its buffers.
    ///
    /// # Safety
    ///
    /// No command still reads the slot.
    unsafe fn destroy(self, raw: &RawDevice) {
        // SAFETY: forwarded from this function's contract.
        unsafe {
            raw.structures()
                .destroy_acceleration_structure(self.structure, None);
            self.storage.destroy(raw);
            self.scratch.destroy(raw);
            self.instances.destroy(raw);
            self.frame_block.destroy(raw);
        }
    }
}

// =============================================================================
// Scene
// =============================================================================

/// Every acceleration structure the renderer holds: one per mesh, plus one
/// top-level structure per frame in flight.
pub(crate) struct RayTracingScene {
    /// The raw device every structure is made on.
    raw: RawDevice,
    /// The offset alignment a build's scratch region needs.
    scratch_alignment: vk::DeviceSize,
    /// One bottom-level structure per mesh, keyed by the same handle the mesh
    /// storage uses.
    meshes: HashMap<RendererMeshHandle, MeshStructure>,
    /// The meshes whose buffers changed since their structure was built.
    changed_meshes: HashSet<RendererMeshHandle>,
    /// The ring of top-level structures, one per frame in flight, so the
    /// instance records of a frame that was already submitted are not rewritten
    /// under it.
    frames: Vec<FrameStructure>,
    /// Which slot of the ring the next frame uses.
    next_frame_index: usize,
    /// The frame's instance records, kept between frames.
    instance_records: Vec<InstanceRecord>,
    /// Build scratch memory for the mesh structures, grown to fit every build
    /// of one frame at once.
    mesh_scratch: RawBuffer,
    /// How many bytes `mesh_scratch` holds.
    mesh_scratch_size: vk::DeviceSize,
    /// The mesh structures that were replaced or forgotten, each with the
    /// number of frames it still has to outlive before it is destroyed.
    retired_structures: Vec<(MeshStructure, usize)>,
    /// The primary G-buffer pass: the raw pipeline its dispatch is recorded
    /// with. It is built by the first frame that traces.
    primary_pass: Option<primary_pass::PrimaryPass>,
    /// The per-(slot, surface) view blocks the traced passes bind.
    view_blocks: HashMap<(usize, u32), RawBuffer>,
    /// Last frame's model rows per entity, for the motion vectors.
    previous_transforms: PreviousTransforms,
    /// The shadow pass: the raw pipeline its dispatch is recorded with. It is
    /// built by the first frame that traces.
    shadow_pass: Option<shadow_pass::ShadowPass>,
    /// The reflection pass, built the same way and for the same reason.
    reflection_pass: Option<reflection_pass::ReflectionPass>,
    /// The indirect lighting pass, built the same way and for the same reason.
    indirect_pass: Option<indirect_pass::IndirectPass>,
    /// The reflection tables: the pools a mesh's vertices and indices live in,
    /// and one entry per frame draw naming its slice and its material. Built by
    /// the first frame that traces reflections.
    reflection_tables: Option<SceneTables>,
    /// Which slot of the ring the current frame's structure lives in.
    current_slot: Option<usize>,
    /// The current frame's top-level structure, which the dispatch binds.
    current_top_level: Option<vk::AccelerationStructureKHR>,
}

impl RayTracingScene {
    /// Creates the scene with no structures built yet.
    ///
    /// # Errors
    ///
    /// Returns a message when the device is not Vulkan - where the ray tracing
    /// path never runs - or when the scratch memory cannot be allocated.
    pub(crate) fn new(device: &wgpu::Device, instance: &wgpu::Instance) -> Result<Self, String> {
        // SAFETY: the scene lives in the renderer's own state, whose field order
        // destroys it before the device it was made on.
        let raw = unsafe { RawDevice::new(device, instance) }
            .ok_or_else(|| "the ray tracing path needs the Vulkan backend".to_string())?;
        let scratch_alignment = scratch_alignment(&raw);
        let mesh_scratch = RawBuffer::new(
            &raw,
            4096,
            vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS,
            "acceleration structure build scratch",
            MemoryUse::DeviceOnly,
        )?;
        let mesh_scratch_size = mesh_scratch.size();
        Ok(Self {
            raw,
            scratch_alignment,
            meshes: HashMap::new(),
            changed_meshes: HashSet::new(),
            frames: Vec::with_capacity(FRAMES_IN_FLIGHT),
            next_frame_index: 0,
            instance_records: Vec::new(),
            mesh_scratch,
            mesh_scratch_size,
            retired_structures: Vec::new(),
            primary_pass: None,
            view_blocks: HashMap::new(),
            previous_transforms: PreviousTransforms::default(),
            shadow_pass: None,
            reflection_pass: None,
            indirect_pass: None,
            reflection_tables: None,
            current_slot: None,
            current_top_level: None,
        })
    }

    /// Gives back every pass's descriptor sets for `surface`, because the
    /// surface went away.
    ///
    /// # Safety
    ///
    /// No submitted command still reads a set of `surface`; the caller waits
    /// for the GPU first.
    pub(crate) unsafe fn release_surface(&mut self, surface: u32) {
        // SAFETY: forwarded from this method's contract.
        unsafe {
            if let Some(mut primary_pass) = self.primary_pass.take() {
                primary_pass.release_surface(&self.raw, surface);
                self.primary_pass = Some(primary_pass);
            }
            let view_block_keys: Vec<(usize, u32)> = self
                .view_blocks
                .keys()
                .filter(|(_, set_surface)| *set_surface == surface)
                .copied()
                .collect();
            for key in view_block_keys {
                if let Some(view_block) = self.view_blocks.remove(&key) {
                    view_block.destroy(&self.raw);
                }
            }
            if let Some(mut shadow_pass) = self.shadow_pass.take() {
                shadow_pass.release_surface(&self.raw, surface);
                self.shadow_pass = Some(shadow_pass);
            }
            if let Some(mut reflection_pass) = self.reflection_pass.take() {
                reflection_pass.release_surface(&self.raw, surface);
                self.reflection_pass = Some(reflection_pass);
            }
            if let Some(mut indirect_pass) = self.indirect_pass.take() {
                indirect_pass.release_surface(&self.raw, surface);
                self.indirect_pass = Some(indirect_pass);
            }
        }
    }

    /// Marks a mesh's structure stale, because its buffers were rewritten or
    /// replaced.
    pub(crate) fn mark_mesh_changed(&mut self, mesh: RendererMeshHandle) {
        self.changed_meshes.insert(mesh);
    }

    /// Forgets a mesh's structure, because the mesh is gone.
    pub(crate) fn forget_removed_mesh(&mut self, mesh: RendererMeshHandle) {
        self.changed_meshes.remove(&mesh);
        if let Some(structure) = self.meshes.remove(&mesh) {
            self.retired_structures.push((structure, FRAMES_IN_FLIGHT));
        }
    }

    /// Builds whatever this frame's ray tracing needs and reports what it
    /// built.
    ///
    /// `queue_items` and `instances` are the frame's draws in queue order, one
    /// instance per item, so the two lists line up. The mesh structures that are
    /// missing or stale are built first. Then the frame's top-level structure is
    /// built over every instance whose mesh has one.
    ///
    /// # Errors
    ///
    /// Returns a message when a structure cannot be created, sized or recorded.
    /// The caller logs it and keeps drawing: a frame without ray tracing is
    /// better than a frame that does not arrive.
    pub(crate) fn build_frame(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        storage: &RendererResourceStorage,
        queue_items: &[QueuedDraw],
        instances: &[Instance],
        entities: &[pill_engine::Entity],
        lights: &pill_renderer_api::LightBlock,
        settings: &pill_renderer_api::RayTracingSettings,
        frame_sequence: u32,
    ) -> Result<BuildReport, String> {
        // Step 1: Create the structures of the meshes that need one, in queue
        // order and once each.
        let mut pending_meshes: Vec<PendingMesh> = Vec::new();
        let mut seen_meshes: Vec<RendererMeshHandle> = Vec::new();
        for item in queue_items {
            let stale =
                self.changed_meshes.contains(&item.mesh) || !self.meshes.contains_key(&item.mesh);
            if !stale || seen_meshes.contains(&item.mesh) {
                continue;
            }
            seen_meshes.push(item.mesh);
            if let Some(mesh) = storage.meshes.get(item.mesh) {
                pending_meshes.push(self.create_mesh_structure(item.mesh, mesh)?);
            }
        }

        // Step 2: Give every build its own region of the shared scratch memory.
        let mut scratch_end = 0;
        for pending_mesh in &mut pending_meshes {
            pending_mesh.scratch_offset = align_up(scratch_end, self.scratch_alignment);
            scratch_end = pending_mesh.scratch_offset + pending_mesh.scratch_size;
        }
        self.grow_mesh_scratch(scratch_end)?;

        // Step 3: Fill the frame's instance records from the structures that
        // exist and the ones about to be built.
        self.instance_records.clear();
        for (index, (item, instance)) in queue_items.iter().zip(instances).enumerate() {
            let address = match self.meshes.get(&item.mesh) {
                Some(structure) => Some(structure.address),
                None => pending_meshes
                    .iter()
                    .find(|pending_mesh| pending_mesh.mesh_handle == item.mesh)
                    .map(|pending_mesh| pending_mesh.unbuilt_structure.address),
            };
            if let Some(address) = address {
                self.instance_records.push(InstanceRecord::new(
                    index,
                    instance.model_rows,
                    address,
                    item.cull_disabled,
                ));
            }
        }
        let report = BuildReport {
            mesh_count: pending_meshes.len() as u32,
            instance_count: self.instance_records.len() as u32,
        };
        let instance_count = self.instance_records.len().max(1) as u32;
        while self.frames.len() < FRAMES_IN_FLIGHT {
            self.frames
                .push(FrameStructure::new(&self.raw, instance_count)?);
        }
        let slot = self.next_frame_index % FRAMES_IN_FLIGHT;
        self.next_frame_index = self.next_frame_index.wrapping_add(1);
        let frame = &mut self.frames[slot];
        frame.ensure_capacity(&self.raw, instance_count)?;
        let record_bytes: Vec<u8> = bytemuck::cast_slice(&self.instance_records).to_vec();
        frame.instances.write(&self.raw, &record_bytes)?;
        let mut frame_block_bytes = Vec::with_capacity(std::mem::size_of::<TraceFrameBlock>());
        TraceFrameBlock::new(*lights, settings)
            .with_sequence(frame_sequence)
            .write_bytes(&mut frame_block_bytes);
        frame.frame_block.write(&self.raw, &frame_block_bytes)?;
        // The dispatch of this frame binds this slot's structure.
        let current_structure = frame.structure;
        self.current_slot = Some(slot);
        self.current_top_level = Some(current_structure);

        // Step 4: Record every build into one wgpu encoder and submit it.
        self.record_builds(device, queue, slot, &pending_meshes, report.instance_count)?;

        // Step 5: Install the new mesh structures. What they replace is retired
        // rather than destroyed: the frame submitted before this one may still
        // read it through its own top-level structure.
        for pending_mesh in pending_meshes {
            if let Some(previous_structure) = self
                .meshes
                .insert(pending_mesh.mesh_handle, pending_mesh.unbuilt_structure)
            {
                self.retired_structures
                    .push((previous_structure, FRAMES_IN_FLIGHT));
            }
            self.changed_meshes.remove(&pending_mesh.mesh_handle);
        }
        // A structure is destroyed only after the frames that could have read
        // it are done with it. wgpu cannot wait for raw reads it never saw, so
        // the frame that used the structure has to finish first.
        let mut still_retired_structures = Vec::with_capacity(self.retired_structures.len());
        for (structure, frames_left) in self.retired_structures.drain(..) {
            if frames_left <= 1 {
                // SAFETY: the frames that read the structure were submitted
                // FRAMES_IN_FLIGHT frames ago.
                unsafe { structure.destroy(&self.raw) };
            } else {
                still_retired_structures.push((structure, frames_left - 1));
            }
        }
        self.retired_structures = still_retired_structures;

        // Step 6: Answer each drawn entity's previous model rows from last
        // frame, then remember this frame's rows for the next one.
        let current_rows: Vec<(pill_engine::Entity, [[f32; 4]; 3])> = (0..queue_items.len())
            .map(|index| (entities[index], instances[index].model_rows))
            .collect();
        let previous_rows = self.previous_transforms.take_frame(&current_rows);

        // Step 7: Upload the tables the reflection closest-hit reads. A frame
        // that cannot upload them still draws: the reflection dispatch then
        // finds no tables and is skipped.
        if let Err(error) =
            self.upload_reflection_tables(device, queue, storage, queue_items, &previous_rows)
        {
            self.reflection_tables = None;
            pill_core::debug!(
                target: crate::telemetry_target::RENDERING,
                "reflections have no tables this frame: {error}"
            );
        }

        Ok(report)
    }

    /// Writes the view block for `(slot, surface)` and returns its buffer.
    fn view_block_handle(
        &mut self,
        slot: usize,
        surface: u32,
        view: &TraceViewBlock,
    ) -> Result<vk::Buffer, String> {
        let key = (slot, surface);
        if !self.view_blocks.contains_key(&key) {
            let buffer = RawBuffer::new(
                &self.raw,
                std::mem::size_of::<TraceViewBlock>() as vk::DeviceSize,
                vk::BufferUsageFlags::UNIFORM_BUFFER,
                "traced view block",
                MemoryUse::Upload,
            )?;
            self.view_blocks.insert(key, buffer);
        }
        let Some(buffer) = self.view_blocks.get(&key) else {
            return Err("the view block went missing".to_string());
        };
        buffer.write(&self.raw, bytemuck::bytes_of(view))?;
        Ok(buffer.handle())
    }

    /// Records one surface's primary G-buffer dispatch into `encoder`.
    ///
    /// The dispatch traces one camera ray per pixel and writes the packed
    /// geometry, surface and previous records. It is recorded before the
    /// shadow, indirect and reflection dispatches, because those read the
    /// buffers it writes.
    ///
    /// # Errors
    ///
    /// Returns a message when the pipeline cannot be built, when this frame has
    /// no structure, or when a buffer has no Vulkan handle.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn trace_primary(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        surface: u32,
        geometry: &wgpu::Buffer,
        surface_buffer: &wgpu::Buffer,
        previous: &wgpu::Buffer,
        view: &TraceViewBlock,
    ) -> Result<(), String> {
        let slot = self
            .current_slot
            .ok_or_else(|| "this frame built no top-level structure".to_string())?;
        let view_block = self.view_block_handle(slot, surface, view)?;
        let top_level = self
            .current_top_level
            .ok_or_else(|| "this frame built no top-level structure".to_string())?;
        let frame_block = self
            .frames
            .get(slot)
            .map(|frame| frame.frame_block.handle())
            .ok_or_else(|| "this frame built no frame block".to_string())?;
        let Some(reflection_tables) = self.reflection_tables.as_ref() else {
            return Err("this frame uploaded no reflection tables".to_string());
        };
        // SAFETY: every buffer is alive for the submission this encoder
        // becomes, and all of them were built on the Vulkan backend.
        let raw_geometry = unsafe {
            geometry
                .as_hal::<wgpu::hal::api::Vulkan>()
                .map(|hal_buffer| hal_buffer.raw_handle())
        }
        .ok_or_else(|| "the G-buffer geometry has no Vulkan handle".to_string())?;
        // SAFETY: as above.
        let raw_surface = unsafe {
            surface_buffer
                .as_hal::<wgpu::hal::api::Vulkan>()
                .map(|hal_buffer| hal_buffer.raw_handle())
        }
        .ok_or_else(|| "the G-buffer surface has no Vulkan handle".to_string())?;
        // SAFETY: as above.
        let raw_previous = unsafe {
            previous
                .as_hal::<wgpu::hal::api::Vulkan>()
                .map(|hal_buffer| hal_buffer.raw_handle())
        }
        .ok_or_else(|| "the previous G-buffer has no Vulkan handle".to_string())?;
        // SAFETY: as above.
        let raw_instances = unsafe {
            reflection_tables
                .instances
                .as_hal::<wgpu::hal::api::Vulkan>()
                .map(|hal_buffer| hal_buffer.raw_handle())
        }
        .ok_or_else(|| "the reflection instance table has no Vulkan handle".to_string())?;
        // SAFETY: as above.
        let raw_vertex_pool = unsafe {
            reflection_tables
                .vertices
                .as_hal::<wgpu::hal::api::Vulkan>()
                .map(|hal_buffer| hal_buffer.raw_handle())
        }
        .ok_or_else(|| "the reflection vertex pool has no Vulkan handle".to_string())?;
        // SAFETY: as above.
        let raw_indices = unsafe {
            reflection_tables
                .indices
                .as_hal::<wgpu::hal::api::Vulkan>()
                .map(|hal_buffer| hal_buffer.raw_handle())
        }
        .ok_or_else(|| "the reflection index pool has no Vulkan handle".to_string())?;
        let size = (view.size[0].max(1), view.size[1].max(1));

        let mut primary_pass = match self.primary_pass.take() {
            Some(primary_pass) => primary_pass,
            None => primary_pass::PrimaryPass::new(&self.raw)?,
        };
        let raw = &self.raw;
        let mut failure: Option<String> = None;
        // SAFETY: wgpu hands the raw encoder of a recording command encoder,
        // and every buffer and structure bound here is alive for it.
        unsafe {
            encoder.as_hal_mut::<wgpu::hal::api::Vulkan, _, ()>(|hal_encoder| {
                let Some(hal_encoder) = hal_encoder else {
                    failure = Some("the ray tracing path needs the Vulkan backend".to_string());
                    return;
                };
                let command_buffer = hal_encoder.raw_handle();
                let dispatch = PrimaryDispatch {
                    geometry: raw_geometry,
                    surface_buffer: raw_surface,
                    previous: raw_previous,
                    instances: raw_instances,
                    pool: raw_vertex_pool,
                    pool_indices: raw_indices,
                    top_level,
                    frame_block,
                    view_block,
                    size,
                    inverse_view_projection: view.inverse_view_projection,
                    surface,
                    slot,
                };
                if let Err(error) = primary_pass.record(raw, command_buffer, dispatch) {
                    failure = Some(error);
                    return;
                }
                record_traced_output_barrier(raw, command_buffer);
            });
        }
        self.primary_pass = Some(primary_pass);
        match failure {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// Records one surface's shadow dispatch into `encoder`.
    ///
    /// The pass binds this frame's top-level structure and `mask`, then traces
    /// one ray per mask pixel. It is recorded before the surface's raster
    /// passes, because those read the mask it writes.
    ///
    /// # Errors
    ///
    /// Returns a message when the pipeline cannot be built, when the frame has
    /// no structure yet, or when the mask has no Vulkan handle. The caller logs
    /// it and draws the surface unshadowed.
    pub(crate) fn trace_shadows(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        surface: u32,
        mask: &wgpu::Buffer,
        gbuffer_geometry: &wgpu::Buffer,
        gbuffer_surface: &wgpu::Buffer,
        view: &TraceViewBlock,
    ) -> Result<(), String> {
        let slot = self
            .current_slot
            .ok_or_else(|| "this frame built no top-level structure".to_string())?;
        let view_block = self.view_block_handle(slot, surface, view)?;
        let size = (view.size[0].max(1), view.size[1].max(1));
        let top_level = self
            .current_top_level
            .ok_or_else(|| "this frame built no top-level structure".to_string())?;
        let frame_block = self
            .frames
            .get(slot)
            .map(|frame| frame.frame_block.handle())
            .ok_or_else(|| "this frame built no frame block".to_string())?;
        let Some(reflection_tables) = self.reflection_tables.as_ref() else {
            return Err("this frame uploaded no reflection tables".to_string());
        };
        // SAFETY: the mask is alive for the submission this encoder becomes.
        let raw_mask = unsafe {
            mask.as_hal::<wgpu::hal::api::Vulkan>()
                .map(|hal_buffer| hal_buffer.raw_handle())
        }
        .ok_or_else(|| "the shadow mask has no Vulkan handle".to_string())?;
        // SAFETY: the tables are alive for the submission this encoder becomes.
        let raw_instances = unsafe {
            reflection_tables
                .instances
                .as_hal::<wgpu::hal::api::Vulkan>()
                .map(|hal_buffer| hal_buffer.raw_handle())
        }
        .ok_or_else(|| "the reflection instance table has no Vulkan handle".to_string())?;
        // SAFETY: as above.
        let raw_vertex_pool = unsafe {
            reflection_tables
                .vertices
                .as_hal::<wgpu::hal::api::Vulkan>()
                .map(|hal_buffer| hal_buffer.raw_handle())
        }
        .ok_or_else(|| "the reflection vertex pool has no Vulkan handle".to_string())?;
        // SAFETY: as above.
        let raw_indices = unsafe {
            reflection_tables
                .indices
                .as_hal::<wgpu::hal::api::Vulkan>()
                .map(|hal_buffer| hal_buffer.raw_handle())
        }
        .ok_or_else(|| "the reflection index pool has no Vulkan handle".to_string())?;
        // SAFETY: as above.
        let raw_geometry = unsafe {
            gbuffer_geometry
                .as_hal::<wgpu::hal::api::Vulkan>()
                .map(|hal_buffer| hal_buffer.raw_handle())
        }
        .ok_or_else(|| "the G-buffer geometry has no Vulkan handle".to_string())?;
        // SAFETY: as above.
        let raw_surface = unsafe {
            gbuffer_surface
                .as_hal::<wgpu::hal::api::Vulkan>()
                .map(|hal_buffer| hal_buffer.raw_handle())
        }
        .ok_or_else(|| "the G-buffer surface has no Vulkan handle".to_string())?;

        // The pass is taken out and put back, so the scene's own fields can be
        // read while it is used.
        let mut shadow_pass = match self.shadow_pass.take() {
            Some(shadow_pass) => shadow_pass,
            None => shadow_pass::ShadowPass::new(&self.raw)?,
        };
        let raw = &self.raw;
        let mut failure: Option<String> = None;
        // SAFETY: wgpu hands the raw encoder of a recording command encoder,
        // and the mask and the structure are alive for the submission.
        unsafe {
            encoder.as_hal_mut::<wgpu::hal::api::Vulkan, _, ()>(|hal_encoder| {
                let Some(hal_encoder) = hal_encoder else {
                    failure = Some("the ray tracing path needs the Vulkan backend".to_string());
                    return;
                };
                let command_buffer = hal_encoder.raw_handle();
                let dispatch = shadow_pass::ShadowDispatch {
                    mask: raw_mask,
                    instances: raw_instances,
                    pool: raw_vertex_pool,
                    pool_indices: raw_indices,
                    top_level,
                    frame_block,
                    view_block,
                    gbuffer_geometry: raw_geometry,
                    gbuffer_surface: raw_surface,
                    size,
                    inverse_view_projection: view.inverse_view_projection,
                    surface,
                    slot,
                };
                if let Err(error) = shadow_pass.record(raw, command_buffer, dispatch) {
                    failure = Some(error);
                    return;
                }
                record_visibility_barrier(raw, command_buffer);
            });
        }
        self.shadow_pass = Some(shadow_pass);
        match failure {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// Records one surface's reflection dispatch into `encoder`.
    ///
    /// The pass binds this frame's top-level structure, `colour` and the two
    /// tables the closest-hit reads, then traces one ray per pixel. It runs
    /// before the surface's raster passes, because the lit shaders read the
    /// colour it writes.
    ///
    /// # Errors
    ///
    /// Returns a message when the pipeline cannot be built, when this frame has
    /// no structure, or when a buffer or a table has no Vulkan handle.
    // Every argument is one value the dispatch needs and no smaller group of
    // them travels together, the same reason the shadow pass names them one by
    // one.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn trace_reflections(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        surface: u32,
        colour: &wgpu::Buffer,
        size: (u32, u32),
        gbuffer_geometry: &wgpu::Buffer,
        gbuffer_surface: &wgpu::Buffer,
        view: &TraceViewBlock,
        sky: Option<SkySample<'_>>,
    ) -> Result<(), String> {
        let slot = self
            .current_slot
            .ok_or_else(|| "this frame built no top-level structure".to_string())?;
        let view_block = self.view_block_handle(slot, surface, view)?;
        let top_level = self
            .current_top_level
            .ok_or_else(|| "this frame built no top-level structure".to_string())?;
        let frame_block = self
            .frames
            .get(slot)
            .map(|frame| frame.frame_block.handle())
            .ok_or_else(|| "this frame built no frame block".to_string())?;
        let Some(reflection_tables) = self.reflection_tables.as_ref() else {
            return Err("this frame uploaded no reflection tables".to_string());
        };
        // SAFETY: every buffer is alive for the submission this encoder
        // becomes, and all of them were built on the Vulkan backend.
        let raw_colour = unsafe {
            colour
                .as_hal::<wgpu::hal::api::Vulkan>()
                .map(|hal_buffer| hal_buffer.raw_handle())
        }
        .ok_or_else(|| "the reflection buffer has no Vulkan handle".to_string())?;
        // SAFETY: as above.
        let raw_instances = unsafe {
            reflection_tables
                .instances
                .as_hal::<wgpu::hal::api::Vulkan>()
                .map(|hal_buffer| hal_buffer.raw_handle())
        }
        .ok_or_else(|| "the reflection instance table has no Vulkan handle".to_string())?;
        // SAFETY: as above.
        let raw_vertex_pool = unsafe {
            reflection_tables
                .vertices
                .as_hal::<wgpu::hal::api::Vulkan>()
                .map(|hal_buffer| hal_buffer.raw_handle())
        }
        .ok_or_else(|| "the reflection vertex pool has no Vulkan handle".to_string())?;
        // SAFETY: as above.
        let raw_indices = unsafe {
            reflection_tables
                .indices
                .as_hal::<wgpu::hal::api::Vulkan>()
                .map(|hal_buffer| hal_buffer.raw_handle())
        }
        .ok_or_else(|| "the reflection index pool has no Vulkan handle".to_string())?;
        // SAFETY: as above.
        let raw_geometry = unsafe {
            gbuffer_geometry
                .as_hal::<wgpu::hal::api::Vulkan>()
                .map(|hal_buffer| hal_buffer.raw_handle())
        }
        .ok_or_else(|| "the G-buffer geometry has no Vulkan handle".to_string())?;
        // SAFETY: as above.
        let raw_surface = unsafe {
            gbuffer_surface
                .as_hal::<wgpu::hal::api::Vulkan>()
                .map(|hal_buffer| hal_buffer.raw_handle())
        }
        .ok_or_else(|| "the G-buffer surface has no Vulkan handle".to_string())?;
        let raw_sky = match &sky {
            Some(sky) => Some(
                // SAFETY: the buffer is alive for the submission this encoder
                // becomes, and it was built on the Vulkan backend.
                unsafe {
                    sky.panorama
                        .texel_buffer()
                        .as_hal::<wgpu::hal::api::Vulkan>()
                        .map(|hal_buffer| hal_buffer.raw_handle())
                }
                .ok_or_else(|| "the sky panorama has no Vulkan handle".to_string())?,
            ),
            None => None,
        };
        let reflection_sky = ReflectionSky {
            texels: raw_sky,
            appearance: sky
                .map(|sky| SkyAppearance {
                    size: sky.panorama.texel_size(),
                    exposure: sky.exposure,
                    tint: sky.tint,
                    rotation_degrees: sky.rotation_degrees,
                    irradiance: sky.irradiance,
                })
                .unwrap_or_default(),
        };

        let mut reflection_pass = match self.reflection_pass.take() {
            Some(reflection_pass) => reflection_pass,
            None => reflection_pass::ReflectionPass::new(&self.raw)?,
        };
        let raw = &self.raw;
        let mut failure: Option<String> = None;
        // SAFETY: wgpu hands the raw encoder of a recording command encoder,
        // and every buffer and structure bound here is alive for it.
        unsafe {
            encoder.as_hal_mut::<wgpu::hal::api::Vulkan, _, ()>(|hal_encoder| {
                let Some(hal_encoder) = hal_encoder else {
                    failure = Some("the ray tracing path needs the Vulkan backend".to_string());
                    return;
                };
                let command_buffer = hal_encoder.raw_handle();
                let dispatch = ReflectionDispatch {
                    colour: raw_colour,
                    instances: raw_instances,
                    pool: raw_vertex_pool,
                    pool_indices: raw_indices,
                    top_level,
                    frame_block,
                    view_block,
                    gbuffer_geometry: raw_geometry,
                    gbuffer_surface: raw_surface,
                    size,
                    inverse_view_projection: view.inverse_view_projection,
                    surface,
                    slot,
                    sky: reflection_sky,
                };
                if let Err(error) = reflection_pass.record(raw, command_buffer, dispatch) {
                    failure = Some(error);
                    return;
                }
                // SAFETY: the command buffer is recording.
                record_traced_output_barrier(raw, command_buffer);
            });
        }
        self.reflection_pass = Some(reflection_pass);
        match failure {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// Records one surface's indirect lighting dispatch into `encoder`.
    ///
    /// The pass binds this frame's top-level structure, the two buffers the ray
    /// generation stage writes and the two tables the closest hit reads, then
    /// traces the hemisphere rays from each primary hit. It runs before the
    /// surface's raster passes, because the lit shaders read what it writes.
    ///
    /// # Errors
    ///
    /// Returns a message when the pipeline cannot be built, when this frame has
    /// no structure, or when a buffer or a table has no Vulkan handle.
    // Every argument is one value the dispatch needs and no smaller group of
    // them travels together, the same reason the reflection pass names them one
    // by one.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn trace_indirect(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        surface: u32,
        diffuse: &wgpu::Buffer,
        occlusion: &wgpu::Buffer,
        size: (u32, u32),
        gbuffer_geometry: &wgpu::Buffer,
        gbuffer_surface: &wgpu::Buffer,
        view: &TraceViewBlock,
        sky: Option<SkySample<'_>>,
    ) -> Result<(), String> {
        let slot = self
            .current_slot
            .ok_or_else(|| "this frame built no top-level structure".to_string())?;
        let view_block = self.view_block_handle(slot, surface, view)?;
        let top_level = self
            .current_top_level
            .ok_or_else(|| "this frame built no top-level structure".to_string())?;
        let frame_block = self
            .frames
            .get(slot)
            .map(|frame| frame.frame_block.handle())
            .ok_or_else(|| "this frame built no frame block".to_string())?;
        let Some(reflection_tables) = self.reflection_tables.as_ref() else {
            return Err("this frame uploaded no reflection tables".to_string());
        };
        // SAFETY: every buffer is alive for the submission this encoder
        // becomes, and all of them were built on the Vulkan backend.
        let raw_diffuse = unsafe {
            diffuse
                .as_hal::<wgpu::hal::api::Vulkan>()
                .map(|hal_buffer| hal_buffer.raw_handle())
        }
        .ok_or_else(|| "the indirect diffuse buffer has no Vulkan handle".to_string())?;
        // SAFETY: as above.
        let raw_occlusion = unsafe {
            occlusion
                .as_hal::<wgpu::hal::api::Vulkan>()
                .map(|hal_buffer| hal_buffer.raw_handle())
        }
        .ok_or_else(|| "the occlusion buffer has no Vulkan handle".to_string())?;
        // SAFETY: as above.
        let raw_geometry = unsafe {
            gbuffer_geometry
                .as_hal::<wgpu::hal::api::Vulkan>()
                .map(|hal_buffer| hal_buffer.raw_handle())
        }
        .ok_or_else(|| "the G-buffer geometry has no Vulkan handle".to_string())?;
        // SAFETY: as above.
        let raw_surface = unsafe {
            gbuffer_surface
                .as_hal::<wgpu::hal::api::Vulkan>()
                .map(|hal_buffer| hal_buffer.raw_handle())
        }
        .ok_or_else(|| "the G-buffer surface has no Vulkan handle".to_string())?;
        // SAFETY: as above.
        let raw_instances = unsafe {
            reflection_tables
                .instances
                .as_hal::<wgpu::hal::api::Vulkan>()
                .map(|hal_buffer| hal_buffer.raw_handle())
        }
        .ok_or_else(|| "the reflection instance table has no Vulkan handle".to_string())?;
        // SAFETY: as above.
        let raw_vertex_pool = unsafe {
            reflection_tables
                .vertices
                .as_hal::<wgpu::hal::api::Vulkan>()
                .map(|hal_buffer| hal_buffer.raw_handle())
        }
        .ok_or_else(|| "the reflection vertex pool has no Vulkan handle".to_string())?;
        // SAFETY: as above.
        let raw_indices = unsafe {
            reflection_tables
                .indices
                .as_hal::<wgpu::hal::api::Vulkan>()
                .map(|hal_buffer| hal_buffer.raw_handle())
        }
        .ok_or_else(|| "the reflection index pool has no Vulkan handle".to_string())?;
        let raw_sky = match &sky {
            Some(sky) => Some(
                // SAFETY: the buffer is alive for the submission this encoder
                // becomes, and it was built on the Vulkan backend.
                unsafe {
                    sky.panorama
                        .texel_buffer()
                        .as_hal::<wgpu::hal::api::Vulkan>()
                        .map(|hal_buffer| hal_buffer.raw_handle())
                }
                .ok_or_else(|| "the sky panorama has no Vulkan handle".to_string())?,
            ),
            None => None,
        };
        let indirect_sky = ReflectionSky {
            texels: raw_sky,
            appearance: sky
                .map(|sky| SkyAppearance {
                    size: sky.panorama.texel_size(),
                    exposure: sky.exposure,
                    tint: sky.tint,
                    rotation_degrees: sky.rotation_degrees,
                    irradiance: sky.irradiance,
                })
                .unwrap_or_default(),
        };

        let mut indirect_pass = match self.indirect_pass.take() {
            Some(indirect_pass) => indirect_pass,
            None => indirect_pass::IndirectPass::new(&self.raw)?,
        };
        let raw = &self.raw;
        let mut failure: Option<String> = None;
        // SAFETY: wgpu hands the raw encoder of a recording command encoder,
        // and every buffer and structure bound here is alive for it.
        unsafe {
            encoder.as_hal_mut::<wgpu::hal::api::Vulkan, _, ()>(|hal_encoder| {
                let Some(hal_encoder) = hal_encoder else {
                    failure = Some("the ray tracing path needs the Vulkan backend".to_string());
                    return;
                };
                let command_buffer = hal_encoder.raw_handle();
                let dispatch = IndirectDispatch {
                    diffuse: raw_diffuse,
                    occlusion: raw_occlusion,
                    instances: raw_instances,
                    pool: raw_vertex_pool,
                    pool_indices: raw_indices,
                    top_level,
                    frame_block,
                    view_block,
                    gbuffer_geometry: raw_geometry,
                    gbuffer_surface: raw_surface,
                    size,
                    inverse_view_projection: view.inverse_view_projection,
                    surface,
                    slot,
                    sky: indirect_sky,
                };
                if let Err(error) = indirect_pass.record(raw, command_buffer, dispatch) {
                    failure = Some(error);
                    return;
                }
                // SAFETY: the command buffer is recording.
                record_traced_output_barrier(raw, command_buffer);
            });
        }
        self.indirect_pass = Some(indirect_pass);
        match failure {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// Uploads what the reflection closest-hit reads for this frame: the pools
    /// that hold every mesh's vertices and indices, and one entry per draw.
    ///
    /// The pools are rebuilt whenever the frame draws a mesh the last build did
    /// not, because a mesh's slice is its position in the buffer. The instance
    /// table is rewritten every frame, because a draw's material can change
    /// without the geometry moving.
    ///
    /// # Errors
    ///
    /// Returns a message when a buffer cannot be created or written.
    fn upload_reflection_tables(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        storage: &RendererResourceStorage,
        queue_items: &[QueuedDraw],
        previous_rows: &[Option<[[f32; 4]; 3]>],
    ) -> Result<(), String> {
        // Step 1: Which meshes this frame draws, in queue order and once each.
        let mut drawn_meshes: Vec<RendererMeshHandle> = Vec::new();
        for item in queue_items {
            if !drawn_meshes.contains(&item.mesh) {
                drawn_meshes.push(item.mesh);
            }
        }

        // Step 2: The pools, rebuilt when the set of drawn meshes changed. A
        // frame that draws a mesh the pools do not hold would read another
        // mesh's slice.
        let should_rebuild_pools =
            self.reflection_tables
                .as_ref()
                .is_none_or(|reflection_tables| {
                    !drawn_meshes
                        .iter()
                        .all(|mesh_handle| reflection_tables.mesh_slices.contains_key(mesh_handle))
                });
        if should_rebuild_pools {
            let mut vertices: Vec<[f32; 4]> = Vec::new();
            let mut indices: Vec<u32> = Vec::new();
            let mut mesh_slice_offsets: Vec<(RendererMeshHandle, u32, u32)> = Vec::new();
            for mesh_handle in &drawn_meshes {
                let Some(mesh) = storage.meshes.get(*mesh_handle) else {
                    continue;
                };
                if mesh.reflection_vertices.is_empty() {
                    continue;
                }
                let vertex_offset = vertices.len() as u32;
                let index_offset = indices.len() as u32;
                vertices.extend_from_slice(&mesh.reflection_vertices);
                indices.extend_from_slice(&mesh.reflection_indices);
                mesh_slice_offsets.push((*mesh_handle, vertex_offset, index_offset));
            }
            if vertices.is_empty() || indices.is_empty() {
                return Err("no mesh in this frame carries reflection geometry".to_string());
            }
            let vertex_buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("reflection_vertex_pool"),
                size: (vertices.len() * std::mem::size_of::<[f32; 4]>()) as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            queue.write_buffer(&vertex_buffer, 0, bytemuck::cast_slice(&vertices));
            let index_buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("reflection_index_pool"),
                size: (indices.len() * std::mem::size_of::<u32>()) as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            queue.write_buffer(&index_buffer, 0, bytemuck::cast_slice(&indices));
            // The instance table is kept across a pool rebuild. Only its
            // contents change with the frame's draws.
            let (instances, instance_capacity) = match self.reflection_tables.take() {
                Some(reflection_tables) => (
                    reflection_tables.instances,
                    reflection_tables.instance_capacity,
                ),
                None => {
                    let capacity = queue_items.len().max(1);
                    let instance_buffer = device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("reflection_instances"),
                        size: (capacity * std::mem::size_of::<TracedInstance>()) as u64,
                        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    });
                    (instance_buffer, capacity)
                }
            };
            let mesh_slices: HashMap<RendererMeshHandle, (u32, u32)> = mesh_slice_offsets
                .into_iter()
                .map(|(mesh_handle, vertex_offset, index_offset)| {
                    (mesh_handle, (vertex_offset, index_offset))
                })
                .collect();
            self.reflection_tables = Some(SceneTables {
                vertices: vertex_buffer,
                indices: index_buffer,
                instances,
                instance_capacity,
                mesh_slices,
            });
        }

        // Step 3: One entry per draw, in the frame's order, because the
        // top-level structure's custom index is the draw's index.
        let mut reflection_instances: Vec<TracedInstance> = Vec::with_capacity(queue_items.len());
        for (index, item) in queue_items.iter().enumerate() {
            let Some(reflection_tables) = self.reflection_tables.as_ref() else {
                return Err("the reflection tables went missing".to_string());
            };
            let (vertex_offset, index_offset) = reflection_tables
                .mesh_slices
                .get(&item.mesh)
                .copied()
                .unwrap_or((0, 0));
            let material = storage.materials.get(item.material);
            let (base_color, metallic, roughness, emissive) =
                material.map_or(([0.8, 0.8, 0.8, 1.0], 0.0, 1.0, [0.0; 3]), |material| {
                    (
                        material.base_color,
                        material.metallic,
                        material.roughness,
                        material.emissive,
                    )
                });
            let previous = previous_rows.get(index).copied().flatten();
            reflection_instances.push(TracedInstance {
                vertex_offset,
                index_offset,
                padding: [0, 0],
                base_color,
                metallic_roughness: [metallic, roughness],
                has_history: if previous.is_some() { 1 } else { 0 },
                reserved: 0,
                emissive,
                reserved_emissive: 0,
                previous_rows: previous.unwrap_or([[0.0; 4]; 3]),
            });
        }

        // Step 4: Grow the table when the frame draws more than it holds, then
        // write this frame's entries.
        let needed_capacity = reflection_instances.len().max(1);
        if self
            .reflection_tables
            .as_ref()
            .is_none_or(|reflection_tables| reflection_tables.instance_capacity < needed_capacity)
        {
            let larger_instance_buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("reflection_instances"),
                size: (needed_capacity * std::mem::size_of::<TracedInstance>()) as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            if let Some(reflection_tables) = self.reflection_tables.as_mut() {
                reflection_tables.instances = larger_instance_buffer;
                reflection_tables.instance_capacity = needed_capacity;
            }
        }
        if let Some(reflection_tables) = self.reflection_tables.as_ref() {
            if !reflection_instances.is_empty() {
                queue.write_buffer(
                    &reflection_tables.instances,
                    0,
                    bytemuck::cast_slice(&reflection_instances),
                );
            }
        }
        Ok(())
    }

    /// Creates the structure of one mesh, sized and ready to build.
    fn create_mesh_structure(
        &self,
        mesh_handle: RendererMeshHandle,
        mesh: &RendererMesh,
    ) -> Result<PendingMesh, String> {
        // Step 1: Copy the raw handles out and drop the guards: they hold
        // wgpu's resource lock while they live.
        // SAFETY: both buffers outlive the build, and this path only runs on the
        // Vulkan backend.
        let vertex_handle = unsafe {
            mesh.vertex_buffer
                .as_hal::<wgpu::hal::api::Vulkan>()
                .map(|hal_buffer| hal_buffer.raw_handle())
        }
        .ok_or_else(|| format!("mesh `{}` has no Vulkan vertex buffer", mesh.name))?;
        // SAFETY: as above.
        let index_handle = unsafe {
            mesh.index_buffer
                .as_hal::<wgpu::hal::api::Vulkan>()
                .map(|hal_buffer| hal_buffer.raw_handle())
        }
        .ok_or_else(|| format!("mesh `{}` has no Vulkan index buffer", mesh.name))?;
        // SAFETY: both handles were just read from live buffers.
        let vertex_address = unsafe { self.raw.buffer_address(vertex_handle) };
        // SAFETY: as above.
        let index_address = unsafe { self.raw.buffer_address(index_handle) };

        // Step 2: Describe the one triangle geometry the build reads. The
        // position is the first field of the interleaved vertex, and the indices
        // are `u32`, which is what the mesh layout already is.
        let triangles_data = vk::AccelerationStructureGeometryTrianglesDataKHR::default()
            .vertex_format(vk::Format::R32G32B32_SFLOAT)
            .vertex_data(vk::DeviceOrHostAddressConstKHR {
                device_address: vertex_address,
            })
            .vertex_stride(std::mem::size_of::<crate::assets::MeshVertex>() as u64)
            .max_vertex(mesh.vertex_count.saturating_sub(1))
            .index_type(vk::IndexType::UINT32)
            .index_data(vk::DeviceOrHostAddressConstKHR {
                device_address: index_address,
            });
        let geometry = vk::AccelerationStructureGeometryKHR::default()
            .geometry_type(vk::GeometryTypeKHR::TRIANGLES)
            .geometry(vk::AccelerationStructureGeometryDataKHR {
                triangles: triangles_data,
            })
            .flags(vk::GeometryFlagsKHR::OPAQUE);
        let triangle_count = mesh.index_count / 3;

        // Step 3: Ask how much memory the structure and its build need.
        let mut build_info = vk::AccelerationStructureBuildGeometryInfoKHR::default()
            .ty(vk::AccelerationStructureTypeKHR::BOTTOM_LEVEL)
            .flags(BUILD_FLAGS)
            .mode(vk::BuildAccelerationStructureModeKHR::BUILD)
            .geometries(std::slice::from_ref(&geometry));
        build_info.geometry_count = 1;
        let mut build_sizes = vk::AccelerationStructureBuildSizesInfoKHR::default();
        // SAFETY: the build info and the geometry outlive the call.
        unsafe {
            self.raw
                .structures()
                .get_acceleration_structure_build_sizes(
                    vk::AccelerationStructureBuildTypeKHR::DEVICE,
                    &build_info,
                    &[triangle_count],
                    &mut build_sizes,
                );
        }

        // Step 4: Create the structure over fresh storage, and keep what the
        // build reads alive with it.
        let storage = RawBuffer::new(
            &self.raw,
            build_sizes.acceleration_structure_size,
            vk::BufferUsageFlags::ACCELERATION_STRUCTURE_STORAGE_KHR
                | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS,
            "mesh acceleration structure",
            MemoryUse::DeviceOnly,
        )?;
        let structure = create_structure(
            &self.raw,
            storage.handle(),
            build_sizes.acceleration_structure_size,
            vk::AccelerationStructureTypeKHR::BOTTOM_LEVEL,
        )?;
        // SAFETY: the structure was just created on this device.
        let address = unsafe {
            self.raw
                .structures()
                .get_acceleration_structure_device_address(
                    &vk::AccelerationStructureDeviceAddressInfoKHR::default()
                        .acceleration_structure(structure),
                )
        };

        Ok(PendingMesh {
            mesh_handle,
            unbuilt_structure: MeshStructure {
                structure,
                storage,
                address,
                vertex_buffer: mesh.vertex_buffer.clone(),
                index_buffer: mesh.index_buffer.clone(),
            },
            geometry,
            triangle_count,
            scratch_size: build_sizes.build_scratch_size,
            scratch_offset: 0,
        })
    }

    /// Records the frame's builds into one command buffer and submits it.
    fn record_builds(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        slot: usize,
        pending_meshes: &[PendingMesh],
        instance_count: u32,
    ) -> Result<(), String> {
        // Nothing was built and nothing is drawn, so there is nothing to
        // record.
        if pending_meshes.is_empty() && instance_count == 0 {
            return Ok(());
        }
        let Some(frame) = self.frames.get(slot) else {
            return Ok(());
        };
        // SAFETY: the addresses are read from live buffers, and the instance
        // buffer was written just before this.
        let scratch_address = unsafe { self.mesh_scratch.address(&self.raw) };
        // SAFETY: as above.
        let instance_address = unsafe { frame.instances.address(&self.raw) };
        // SAFETY: as above.
        let frame_scratch_address = unsafe { frame.scratch.address(&self.raw) };

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("acceleration structures"),
        });
        {
            let raw = &self.raw;
            let frame_structure = frame.structure;
            // SAFETY: wgpu hands the raw encoder of a command encoder that is
            // recording, and every buffer named in the closure is alive for the
            // submission that follows.
            unsafe {
                encoder.as_hal_mut::<wgpu::hal::api::Vulkan, _, ()>(|hal_encoder| {
                    let Some(hal_encoder) = hal_encoder else {
                        return;
                    };
                    // SAFETY: the hal encoder is recording, so it holds a
                    // command buffer.
                    let command_buffer = hal_encoder.raw_handle();
                    // SAFETY: the barriers recorded below cover the writes that
                    // came before them.
                    record_commands(
                        raw,
                        command_buffer,
                        FrameBuild {
                            pending_meshes,
                            scratch_address,
                            instance_address,
                            frame_scratch_address,
                            frame_structure,
                            instance_count,
                        },
                    );
                });
            }
        }
        queue.submit(std::iter::once(encoder.finish()));

        Ok(())
    }

    /// Grows the shared mesh scratch memory to `size` bytes when it is too
    /// small.
    fn grow_mesh_scratch(&mut self, size: vk::DeviceSize) -> Result<(), String> {
        if size <= self.mesh_scratch_size {
            return Ok(());
        }
        let larger_scratch = RawBuffer::new(
            &self.raw,
            size,
            vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS,
            "acceleration structure build scratch",
            MemoryUse::DeviceOnly,
        )?;
        self.mesh_scratch_size = larger_scratch.size();
        let previous_scratch = std::mem::replace(&mut self.mesh_scratch, larger_scratch);
        // SAFETY: every build that used the old memory was submitted before this
        // frame.
        unsafe { previous_scratch.destroy(&self.raw) };
        Ok(())
    }
}

impl Drop for RayTracingScene {
    /// Releases the traced passes with the scene.
    ///
    /// The scene is dropped before the wgpu device it was made on, which is
    /// what makes destroying a raw pipeline here safe. The structures a frame
    /// still holds are released with the device, because a device is created
    /// for one renderer image and never outlives it.
    fn drop(&mut self) {
        let primary_pass = self.primary_pass.take();
        let shadow_pass = self.shadow_pass.take();
        let reflection_pass = self.reflection_pass.take();
        let indirect_pass = self.indirect_pass.take();
        // SAFETY: the scene is dropped before the device it was built on.
        unsafe {
            if let Some(primary_pass) = primary_pass {
                primary_pass.destroy(&self.raw);
            }
            for view_block in self.view_blocks.drain() {
                view_block.1.destroy(&self.raw);
            }
            if let Some(shadow_pass) = shadow_pass {
                shadow_pass.destroy(&self.raw);
            }
            if let Some(reflection_pass) = reflection_pass {
                reflection_pass.destroy(&self.raw);
            }
            if let Some(indirect_pass) = indirect_pass {
                indirect_pass.destroy(&self.raw);
            }
        }
    }
}

// =============================================================================
// Frame Build
// =============================================================================

/// The addresses and handles one frame's builds are recorded against.
struct FrameBuild<'a> {
    /// The mesh structures this frame builds, in queue order.
    pending_meshes: &'a [PendingMesh],
    /// Where the mesh builds find their shared scratch memory.
    scratch_address: vk::DeviceAddress,
    /// Where the top-level build reads the instance records.
    instance_address: vk::DeviceAddress,
    /// Where the top-level build finds its own scratch memory.
    frame_scratch_address: vk::DeviceAddress,
    /// The top-level structure this frame fills.
    frame_structure: vk::AccelerationStructureKHR,
    /// How many instance records it holds.
    instance_count: u32,
}

// =============================================================================
// Free Functions
// =============================================================================

/// Records the barriers and the builds themselves.
///
/// The first barrier waits for everything recorded before it (the frame's
/// buffer uploads, the CPU's instance records, any earlier build) before a
/// build reads it. The second puts the mesh builds before the top-level build
/// that refers to them. The third makes the finished structures visible to the
/// ray tracing shaders that read them next.
///
/// # Safety
///
/// `command_buffer` must be recording on `raw`'s device, and every structure and
/// address in `frame_build` must still be alive when the command buffer is
/// submitted.
unsafe fn record_commands(
    raw: &RawDevice,
    command_buffer: vk::CommandBuffer,
    frame_build: FrameBuild<'_>,
) {
    let FrameBuild {
        pending_meshes,
        scratch_address,
        instance_address,
        frame_scratch_address,
        frame_structure,
        instance_count,
    } = frame_build;
    let device = raw.device();
    let build_stage = vk::PipelineStageFlags::ACCELERATION_STRUCTURE_BUILD_KHR;
    let memory_write = vk::MemoryBarrier::default()
        .src_access_mask(vk::AccessFlags::MEMORY_WRITE | vk::AccessFlags::SHADER_WRITE)
        .dst_access_mask(vk::AccessFlags::ACCELERATION_STRUCTURE_READ_KHR);
    let structure_ready = vk::MemoryBarrier::default()
        .src_access_mask(vk::AccessFlags::ACCELERATION_STRUCTURE_WRITE_KHR)
        .dst_access_mask(vk::AccessFlags::ACCELERATION_STRUCTURE_READ_KHR);
    let structure_readable = vk::MemoryBarrier::default()
        .src_access_mask(vk::AccessFlags::ACCELERATION_STRUCTURE_WRITE_KHR)
        .dst_access_mask(
            vk::AccessFlags::ACCELERATION_STRUCTURE_READ_KHR | vk::AccessFlags::SHADER_READ,
        );
    // SAFETY: the command buffer is recording, and one barrier with
    // `ALL_COMMANDS` on the source side covers every writer that came before:
    // wgpu's uploads, the CPU's writes and earlier builds.
    unsafe {
        device.cmd_pipeline_barrier(
            command_buffer,
            vk::PipelineStageFlags::ALL_COMMANDS,
            build_stage,
            vk::DependencyFlags::empty(),
            &[memory_write],
            &[],
            &[],
        );
    }

    // The mesh structures, one build per mesh.
    if !pending_meshes.is_empty() {
        let mut mesh_build_infos = Vec::with_capacity(pending_meshes.len());
        let mut build_ranges = Vec::with_capacity(pending_meshes.len());
        for pending_mesh in pending_meshes {
            let mut mesh_build_info = vk::AccelerationStructureBuildGeometryInfoKHR::default()
                .ty(vk::AccelerationStructureTypeKHR::BOTTOM_LEVEL)
                .flags(BUILD_FLAGS)
                .mode(vk::BuildAccelerationStructureModeKHR::BUILD)
                .dst_acceleration_structure(pending_mesh.unbuilt_structure.structure)
                .geometries(std::slice::from_ref(&pending_mesh.geometry))
                .scratch_data(vk::DeviceOrHostAddressKHR {
                    device_address: scratch_address + pending_mesh.scratch_offset,
                });
            mesh_build_info.geometry_count = 1;
            mesh_build_infos.push(mesh_build_info);
            build_ranges.push(
                vk::AccelerationStructureBuildRangeInfoKHR::default()
                    .primitive_count(pending_mesh.triangle_count),
            );
        }
        let mesh_range_slices: Vec<&[vk::AccelerationStructureBuildRangeInfoKHR]> =
            build_ranges.iter().map(std::slice::from_ref).collect();
        // SAFETY: every build names a live structure over readable geometry.
        unsafe {
            raw.structures().cmd_build_acceleration_structures(
                command_buffer,
                &mesh_build_infos,
                &mesh_range_slices,
            );
        }
        // The top-level build reads these, so it waits for them.
        // SAFETY: the command buffer is recording.
        unsafe {
            device.cmd_pipeline_barrier(
                command_buffer,
                build_stage,
                build_stage,
                vk::DependencyFlags::empty(),
                &[structure_ready],
                &[],
                &[],
            );
        }
    }

    // The top-level structure over the frame's instances.
    let instances_data = vk::AccelerationStructureGeometryInstancesDataKHR::default()
        .array_of_pointers(false)
        .data(vk::DeviceOrHostAddressConstKHR {
            device_address: instance_address,
        });
    let geometry = vk::AccelerationStructureGeometryKHR::default()
        .geometry_type(vk::GeometryTypeKHR::INSTANCES)
        .geometry(vk::AccelerationStructureGeometryDataKHR {
            instances: instances_data,
        })
        .flags(vk::GeometryFlagsKHR::OPAQUE);
    let mut frame_build_info = vk::AccelerationStructureBuildGeometryInfoKHR::default()
        .ty(vk::AccelerationStructureTypeKHR::TOP_LEVEL)
        .flags(BUILD_FLAGS)
        .mode(vk::BuildAccelerationStructureModeKHR::BUILD)
        .dst_acceleration_structure(frame_structure)
        .geometries(std::slice::from_ref(&geometry))
        .scratch_data(vk::DeviceOrHostAddressKHR {
            device_address: frame_scratch_address,
        });
    frame_build_info.geometry_count = 1;
    let top_level_range =
        vk::AccelerationStructureBuildRangeInfoKHR::default().primitive_count(instance_count);
    let top_level_range_slices: Vec<&[vk::AccelerationStructureBuildRangeInfoKHR]> =
        vec![std::slice::from_ref(&top_level_range)];
    // SAFETY: the structure and its instance buffer are alive, and the geometry
    // outlives the call.
    unsafe {
        raw.structures().cmd_build_acceleration_structures(
            command_buffer,
            std::slice::from_ref(&frame_build_info),
            &top_level_range_slices,
        );
    }

    // The structures are ready for the shaders that read them next.
    // SAFETY: the command buffer is recording.
    unsafe {
        device.cmd_pipeline_barrier(
            command_buffer,
            build_stage,
            vk::PipelineStageFlags::ALL_COMMANDS,
            vk::DependencyFlags::empty(),
            &[structure_readable],
            &[],
            &[],
        );
    }
}

/// Orders the shadow dispatch's mask writes before the fragment shaders that
/// read them.
///
/// The dispatch runs in the ray tracing stage and the lit pass samples the mask
/// later in the same command buffer, so one barrier between the two stages is
/// what makes the shadow visible in the frame it was traced for.
///
/// # Safety
///
/// `command_buffer` must be recording.
unsafe fn record_visibility_barrier(raw: &RawDevice, command_buffer: vk::CommandBuffer) {
    let to_fragment = vk::MemoryBarrier::default()
        .src_access_mask(vk::AccessFlags::SHADER_WRITE)
        .dst_access_mask(vk::AccessFlags::SHADER_READ);
    // SAFETY: forwarded from this function's contract.
    unsafe {
        raw.device().cmd_pipeline_barrier(
            command_buffer,
            vk::PipelineStageFlags::RAY_TRACING_SHADER_KHR,
            vk::PipelineStageFlags::FRAGMENT_SHADER,
            vk::DependencyFlags::empty(),
            &[to_fragment],
            &[],
            &[],
        );
    }
}

/// Orders a traced dispatch's buffer writes before the fragment shaders that
/// read them and before the copy that reads them back.
///
/// The reflection and indirect dispatches both write buffers the lit shader
/// reads as a storage buffer, which the shadow pass's barrier already covers.
/// The evidence lines, however, copy those buffers to staging ones (a transfer,
/// which needs its own destination stage and access). Without this barrier the
/// copy may read the buffer's cleared contents instead of what the dispatch
/// wrote.
///
/// # Safety
///
/// `command_buffer` must be recording.
unsafe fn record_traced_output_barrier(raw: &RawDevice, command_buffer: vk::CommandBuffer) {
    let after_trace = vk::MemoryBarrier::default()
        .src_access_mask(vk::AccessFlags::SHADER_WRITE | vk::AccessFlags::TRANSFER_WRITE)
        .dst_access_mask(
            vk::AccessFlags::SHADER_READ
                | vk::AccessFlags::SHADER_WRITE
                | vk::AccessFlags::TRANSFER_READ
                | vk::AccessFlags::TRANSFER_WRITE,
        );
    // SAFETY: forwarded from this function's contract.
    unsafe {
        raw.device().cmd_pipeline_barrier(
            command_buffer,
            vk::PipelineStageFlags::ALL_COMMANDS,
            vk::PipelineStageFlags::ALL_COMMANDS,
            vk::DependencyFlags::empty(),
            &[after_trace],
            &[],
            &[],
        );
    }
}

/// Rounds `value_to_align` up to the next multiple of `alignment`.
fn align_up(value_to_align: vk::DeviceSize, alignment: vk::DeviceSize) -> vk::DeviceSize {
    let clamped_alignment = alignment.max(1);
    value_to_align.div_ceil(clamped_alignment) * clamped_alignment
}

/// How many bytes `capacity` instance records take.
fn instance_records_size(capacity: u32) -> vk::DeviceSize {
    let record_bytes =
        capacity as vk::DeviceSize * std::mem::size_of::<InstanceRecord>() as vk::DeviceSize;
    record_bytes.max(MINIMUM_BUFFER_SIZE)
}

/// Creates an acceleration structure over `size` bytes of `storage`.
fn create_structure(
    raw: &RawDevice,
    storage: vk::Buffer,
    size: vk::DeviceSize,
    structure_type: vk::AccelerationStructureTypeKHR,
) -> Result<vk::AccelerationStructureKHR, String> {
    let create_info = vk::AccelerationStructureCreateInfoKHR::default()
        .buffer(storage)
        .offset(0)
        .size(size.max(MINIMUM_BUFFER_SIZE))
        .ty(structure_type);
    // SAFETY: the storage is live and at least `size` bytes long.
    unsafe {
        raw.structures()
            .create_acceleration_structure(&create_info, None)
    }
    .map_err(|error| format!("acceleration structure: {error}"))
}

/// The sizes of a top-level structure holding `capacity` instances.
fn top_level_sizes(
    raw: &RawDevice,
    capacity: u32,
) -> vk::AccelerationStructureBuildSizesInfoKHR<'static> {
    let instances_data = vk::AccelerationStructureGeometryInstancesDataKHR::default();
    let geometry = vk::AccelerationStructureGeometryKHR::default()
        .geometry_type(vk::GeometryTypeKHR::INSTANCES)
        .geometry(vk::AccelerationStructureGeometryDataKHR {
            instances: instances_data,
        })
        .flags(vk::GeometryFlagsKHR::OPAQUE);
    let mut build_info = vk::AccelerationStructureBuildGeometryInfoKHR::default()
        .ty(vk::AccelerationStructureTypeKHR::TOP_LEVEL)
        .flags(BUILD_FLAGS)
        .mode(vk::BuildAccelerationStructureModeKHR::BUILD)
        .geometries(std::slice::from_ref(&geometry));
    build_info.geometry_count = 1;
    let mut build_sizes = vk::AccelerationStructureBuildSizesInfoKHR::default();
    // SAFETY: the build info and the geometry outlive the call.
    unsafe {
        raw.structures().get_acceleration_structure_build_sizes(
            vk::AccelerationStructureBuildTypeKHR::DEVICE,
            &build_info,
            &[capacity],
            &mut build_sizes,
        );
    }
    build_sizes
}

/// The offset alignment a build's scratch region needs, or one byte when the
/// driver asks for nothing stricter.
fn scratch_alignment(raw: &RawDevice) -> vk::DeviceSize {
    let mut acceleration_structure_properties =
        vk::PhysicalDeviceAccelerationStructurePropertiesKHR::default();
    let mut physical_device_properties =
        vk::PhysicalDeviceProperties2::default().push_next(&mut acceleration_structure_properties);
    // SAFETY: the chain is built from live locals.
    unsafe {
        raw.instance().get_physical_device_properties2(
            raw.physical_device(),
            &mut physical_device_properties,
        );
    }
    acceleration_structure_properties
        .min_acceleration_structure_scratch_offset_alignment
        .max(1) as vk::DeviceSize
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_instance_record_is_the_size_vulkan_expects() {
        // `VkAccelerationStructureInstanceKHR` is 64 bytes: a 3x4 transform, two
        // packed fields and the structure address.
        assert_eq!(std::mem::size_of::<InstanceRecord>(), 64);
    }

    #[test]
    fn an_instance_record_carries_the_model_rows_and_the_structure_address() {
        let rows = [
            [2.0, 0.0, 0.0, 1.0],
            [0.0, 2.0, 0.0, 2.0],
            [0.0, 0.0, 2.0, 3.0],
        ];
        let record = InstanceRecord::new(7, rows, 0x1234_5678, false);

        assert_eq!(&record.transform[0..4], &rows[0]);
        assert_eq!(&record.transform[4..8], &rows[1]);
        assert_eq!(&record.transform[8..12], &rows[2]);
        assert_eq!(record.custom_index_and_mask & 0x00FF_FFFF, 7);
        assert_eq!(record.custom_index_and_mask >> 24, INSTANCE_MASK);
        assert_eq!(record.offset_and_flags, 0);
        assert_eq!(record.acceleration_structure, 0x1234_5678);
    }

    #[test]
    fn scratch_offsets_are_rounded_up_to_the_alignment() {
        assert_eq!(align_up(0, 256), 0);
        assert_eq!(align_up(1, 256), 256);
        assert_eq!(align_up(256, 256), 256);
        assert_eq!(align_up(257, 256), 512);
        assert_eq!(align_up(0, 0), 0);
    }

    #[test]
    fn an_empty_frame_still_asks_for_one_record() {
        assert_eq!(instance_records_size(0), MINIMUM_BUFFER_SIZE);
        assert_eq!(
            instance_records_size(3),
            3 * std::mem::size_of::<InstanceRecord>() as vk::DeviceSize
        );
    }
}
