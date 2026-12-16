//! Raw Vulkan buffers with an allocation of their own.
//!
//! # Responsibilities
//!
//! - Create a buffer, allocate memory that belongs to it alone and bind the
//!   two, picking the memory type from the flags the caller needs
//!   ([`RawBuffer::new`]).
//! - Hand out the buffer handle, its device address and its size, and copy
//!   bytes in, so an acceleration-structure build and the instance list can use
//!   it.
//! - Destroy both together, the buffer first and then its memory
//!   ([`RawBuffer::destroy`]).
//!
//! # Design
//!
//! wgpu's public buffer usage flags have no value for acceleration-structure
//! storage or for build scratch memory, so wgpu cannot own those buffers. Each
//! one gets its own `vkAllocateMemory`. The path holds only a handful of
//! objects, and one allocation per object keeps destruction to one pair of
//! calls, with no allocator crate in the dependency graph. Every buffer here is
//! read through a device address, so each allocation asks for the
//! device-address flag that makes that address valid.

// Standard library
use std::ptr;

// External crates
use ash::vk;

// Current crate
use crate::providers::ray_tracing::device::RawDevice;

// =============================================================================
// Memory use
// =============================================================================

/// Where an allocation's memory has to be usable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MemoryUse {
    /// Memory the GPU reads and writes, never the CPU.
    DeviceOnly,
    /// Memory the CPU writes into and the GPU reads.
    Upload,
}

// =============================================================================
// Raw buffer
// =============================================================================

/// One raw buffer and the memory bound to it.
pub(crate) struct RawBuffer {
    /// The buffer handle.
    buffer_handle: vk::Buffer,
    /// The memory the buffer is bound to.
    memory_handle: vk::DeviceMemory,
    /// How many bytes the buffer holds.
    size: vk::DeviceSize,
    /// What the buffer is for, named in every error message about it.
    name: &'static str,
}

impl RawBuffer {
    /// Creates a buffer of `size` bytes, at least one, with `usage`, and gives
    /// it memory of its own.
    ///
    /// `memory_use` picks the memory type: a build reads from upload memory the
    /// CPU wrote, and a structure's storage lives in device memory. `usage` has
    /// to include `SHADER_DEVICE_ADDRESS`, because the allocation asks for the
    /// device-address flag.
    ///
    /// # Errors
    ///
    /// Returns a message naming the buffer when the buffer cannot be created,
    /// no memory type fits it, or the allocation or the bind fails. Each of
    /// those is a real refusal - a device out of memory, or a usage flag the
    /// GPU does not support - so it is reported rather than ignored.
    pub(crate) fn new(
        raw: &RawDevice,
        size: vk::DeviceSize,
        usage: vk::BufferUsageFlags,
        name: &'static str,
        memory_use: MemoryUse,
    ) -> Result<Self, String> {
        // Step 1: Create the buffer. Vulkan refuses a zero-sized one, and an
        // empty instance list is an ordinary frame, so the size is at least one
        // byte.
        let clamped_size = size.max(1);
        let buffer_create_info = vk::BufferCreateInfo::default()
            .size(clamped_size)
            .usage(usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        // SAFETY: the create info is valid and the device outlives the buffer.
        let buffer_handle = unsafe { raw.device().create_buffer(&buffer_create_info, None) }
            .map_err(|error| format!("`{name}` buffer: {error}"))?;
        // SAFETY: `buffer_handle` was just created on this device.
        let memory_requirements =
            unsafe { raw.device().get_buffer_memory_requirements(buffer_handle) };

        // Step 2: Allocate memory of its own, with the device-address flag the
        // buffers read through an address need.
        let Some(memory_type_index) =
            find_memory_type_index(raw.memory_properties(), memory_requirements, memory_use)
        else {
            // SAFETY: `buffer_handle` was created here and is not bound.
            unsafe { raw.device().destroy_buffer(buffer_handle, None) };
            return Err(format!("`{name}`: no memory type fits its requirements"));
        };
        let mut dedicated_allocation_info =
            vk::MemoryDedicatedAllocateInfo::default().buffer(buffer_handle);
        let mut allocation_flags_info =
            vk::MemoryAllocateFlagsInfo::default().flags(vk::MemoryAllocateFlags::DEVICE_ADDRESS);
        let memory_allocate_info = vk::MemoryAllocateInfo::default()
            .allocation_size(memory_requirements.size)
            .memory_type_index(memory_type_index)
            .push_next(&mut allocation_flags_info)
            .push_next(&mut dedicated_allocation_info);
        // SAFETY: the allocate info outlives the call and names a live buffer.
        let memory_handle =
            match unsafe { raw.device().allocate_memory(&memory_allocate_info, None) } {
                Ok(memory_handle) => memory_handle,
                Err(error) => {
                    // SAFETY: `buffer_handle` was created here and is not bound.
                    unsafe { raw.device().destroy_buffer(buffer_handle, None) };
                    return Err(format!("`{name}` memory: {error}"));
                }
            };

        // Step 3: Bind it, or undo both.
        // SAFETY: both objects were created by this device, and the memory is at
        // least as large as the requirements read above.
        if let Err(error) = unsafe {
            raw.device()
                .bind_buffer_memory(buffer_handle, memory_handle, 0)
        } {
            // SAFETY: both objects were created here and nothing uses them.
            unsafe {
                raw.device().destroy_buffer(buffer_handle, None);
                raw.device().free_memory(memory_handle, None);
            }
            return Err(format!("`{name}` bind: {error}"));
        }

        Ok(Self {
            buffer_handle,
            memory_handle,
            size: clamped_size,
            name,
        })
    }

    /// The buffer handle.
    pub(crate) fn buffer_handle(&self) -> vk::Buffer {
        self.buffer_handle
    }

    /// How many bytes the buffer holds.
    pub(crate) fn size(&self) -> vk::DeviceSize {
        self.size
    }

    /// Returns the address the GPU reads the buffer at.
    ///
    /// # Safety
    ///
    /// The buffer must still be alive, and it must have been created with
    /// `SHADER_DEVICE_ADDRESS`; every buffer the ray tracing path allocates
    /// asks for that flag.
    pub(crate) unsafe fn address(&self, raw: &RawDevice) -> vk::DeviceAddress {
        // SAFETY: forwarded from this function's contract.
        unsafe { raw.buffer_device_address(self.buffer_handle) }
    }

    /// Copies `bytes` into the start of the buffer.
    ///
    /// # Errors
    ///
    /// Returns a message when `bytes` does not fit or the memory cannot be
    /// mapped. Each write maps the memory and unmaps it again, so no mapped
    /// pointer is kept in the renderer's state.
    pub(crate) fn write(&self, raw: &RawDevice, bytes: &[u8]) -> Result<(), String> {
        if bytes.len() as vk::DeviceSize > self.size {
            return Err(format!(
                "`{}` holds {} bytes, not {}",
                self.name,
                self.size,
                bytes.len()
            ));
        }
        // SAFETY: the memory was allocated here and is not mapped yet.
        let mapped_pointer = unsafe {
            raw.device().map_memory(
                self.memory_handle,
                0,
                self.size,
                vk::MemoryMapFlags::empty(),
            )
        }
        .map_err(|error| format!("`{}` map: {error}", self.name))?;
        // SAFETY: the mapped pointer was just mapped, and the copy stays inside
        // the buffer's size, checked above.
        unsafe {
            ptr::copy_nonoverlapping(bytes.as_ptr(), mapped_pointer.cast::<u8>(), bytes.len());
            raw.device().unmap_memory(self.memory_handle);
        }
        Ok(())
    }

    /// Destroys the buffer and frees its memory.
    ///
    /// # Safety
    ///
    /// No command still reads the buffer: the GPU has finished every submission
    /// that named it.
    pub(crate) unsafe fn destroy(self, raw: &RawDevice) {
        // SAFETY: forwarded from this function's contract.
        unsafe {
            raw.device().destroy_buffer(self.buffer_handle, None);
            raw.device().free_memory(self.memory_handle, None);
        }
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Returns the index of the first memory type that fits the requirements, or
/// `None` when no type fits.
///
/// `Upload` asks for host-visible coherent memory, which the CPU can write
/// straight into; `DeviceOnly` asks for device-local memory, which lives on the
/// GPU. The type bits the buffer set must also allow the type: a type the
/// driver did not offer for this buffer is not a candidate, whatever its flags
/// say.
fn find_memory_type_index(
    memory_properties: vk::PhysicalDeviceMemoryProperties,
    memory_requirements: vk::MemoryRequirements,
    memory_use: MemoryUse,
) -> Option<u32> {
    let required_flags = match memory_use {
        MemoryUse::DeviceOnly => vk::MemoryPropertyFlags::DEVICE_LOCAL,
        MemoryUse::Upload => {
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT
        }
    };
    (0..memory_properties.memory_type_count).find(|index| {
        let supported = memory_requirements.memory_type_bits & (1 << index) != 0;
        let property_flags = memory_properties.memory_types[*index as usize].property_flags;
        supported && property_flags.contains(required_flags)
    })
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// The memory types the test device offers: type 0 is device-local only and
    /// type 1 is host-visible coherent.
    fn two_memory_types() -> vk::PhysicalDeviceMemoryProperties {
        let mut memory_properties = vk::PhysicalDeviceMemoryProperties {
            memory_type_count: 2,
            ..Default::default()
        };
        memory_properties.memory_types[0].property_flags = vk::MemoryPropertyFlags::DEVICE_LOCAL;
        memory_properties.memory_types[1].property_flags =
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
        memory_properties
    }

    /// Requirements only a buffer in the first memory type accepts.
    fn first_memory_type_only() -> vk::MemoryRequirements {
        vk::MemoryRequirements {
            size: 256,
            alignment: 64,
            memory_type_bits: 0b01,
        }
    }

    #[test]
    fn device_memory_is_taken_from_a_device_local_type() {
        assert_eq!(
            find_memory_type_index(
                two_memory_types(),
                first_memory_type_only(),
                MemoryUse::DeviceOnly
            ),
            Some(0)
        );
    }

    #[test]
    fn upload_memory_is_taken_from_whatever_host_visible_type_is_allowed() {
        let memory_requirements = vk::MemoryRequirements {
            memory_type_bits: 0b11,
            ..first_memory_type_only()
        };
        assert_eq!(
            find_memory_type_index(two_memory_types(), memory_requirements, MemoryUse::Upload),
            Some(1)
        );
    }

    #[test]
    fn a_buffer_no_offered_type_fits_reports_nothing() {
        // Host-visible memory exists, but this buffer may not be placed in it.
        assert_eq!(
            find_memory_type_index(
                two_memory_types(),
                first_memory_type_only(),
                MemoryUse::Upload
            ),
            None
        );
    }
}
