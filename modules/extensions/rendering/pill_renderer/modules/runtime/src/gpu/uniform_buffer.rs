//! Uniform buffers created with the renderer's shared usage flags.
//!
//! # Responsibilities
//!
//! - Create an empty uniform buffer the queue rewrites through
//!   `write_buffer` ([`uniform_buffer`]).
//! - Create a uniform buffer already holding its first contents
//!   ([`uniform_buffer_with_data`]).
//!
//! # Design
//!
//! Every uniform buffer the renderer creates is usable as a `UNIFORM` binding
//! and as a `COPY_DST` target, so the usage flags live here once. The bytes
//! a caller hands [`uniform_buffer_with_data`] are whatever `bytemuck` yields
//! for its block (a cast slice or `bytes_of`), which keeps the size of the
//! buffer tied to the struct's own layout.

// =============================================================================
// Uniform Buffer
// =============================================================================

use wgpu::util::{BufferInitDescriptor, DeviceExt};
use wgpu::{Buffer, BufferDescriptor, BufferUsages, Device};

/// The usage every renderer uniform buffer declares.
const UNIFORM_BUFFER_USAGE: BufferUsages = BufferUsages::UNIFORM.union(BufferUsages::COPY_DST);

/// A uniform buffer of `size` bytes, filled later through the queue.
pub(crate) fn uniform_buffer(device: &Device, label: &str, size: u64) -> Buffer {
    device.create_buffer(&BufferDescriptor {
        label: Some(label),
        size,
        usage: UNIFORM_BUFFER_USAGE,
        mapped_at_creation: false,
    })
}

/// A uniform buffer holding `bytes`, written at creation.
pub(crate) fn uniform_buffer_with_data(device: &Device, label: &str, bytes: &[u8]) -> Buffer {
    device.create_buffer_init(&BufferInitDescriptor {
        label: Some(label),
        contents: bytes,
        usage: UNIFORM_BUFFER_USAGE,
    })
}
