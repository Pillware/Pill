//! Uniform buffers created with the renderer's shared usage flags.
//!
//! # Responsibilities
//!
//! - Create an empty uniform buffer the queue rewrites through
//!   `write_buffer` ([`create_uniform_buffer`]).
//! - Create a uniform buffer already holding its first contents
//!   ([`create_uniform_buffer_with_contents`]).
//!
//! # Design
//!
//! Every uniform buffer the renderer creates is usable as a `UNIFORM` binding
//! and as a `COPY_DST` target, so the usage flags live here once. The bytes
//! a caller hands [`create_uniform_buffer_with_contents`] are whatever
//! `bytemuck` yields for its block (a cast slice or `bytes_of`), which keeps
//! the size of the buffer tied to the struct's own layout.

// =============================================================================
// Uniform Buffer
// =============================================================================

use wgpu::util::{BufferInitDescriptor, DeviceExt};
use wgpu::{Buffer, BufferDescriptor, BufferUsages, Device};

/// The usage every renderer uniform buffer declares.
const UNIFORM_BUFFER_USAGE: BufferUsages = BufferUsages::UNIFORM.union(BufferUsages::COPY_DST);

/// A uniform buffer of `size_bytes` bytes, filled later through the queue.
pub(crate) fn create_uniform_buffer(device: &Device, label: &str, size_bytes: u64) -> Buffer {
    device.create_buffer(&BufferDescriptor {
        label: Some(label),
        size: size_bytes,
        usage: UNIFORM_BUFFER_USAGE,
        mapped_at_creation: false,
    })
}

/// A uniform buffer holding `bytes`, written at creation.
pub(crate) fn create_uniform_buffer_with_contents(
    device: &Device,
    label: &str,
    bytes: &[u8],
) -> Buffer {
    device.create_buffer_init(&BufferInitDescriptor {
        label: Some(label),
        contents: bytes,
        usage: UNIFORM_BUFFER_USAGE,
    })
}
