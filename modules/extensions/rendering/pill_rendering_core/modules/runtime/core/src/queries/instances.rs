//! # Responsibilities
//! - Uploads one matrix per drawn instance, for queries that need it.

// External crates
use pill_renderer_api::error::Result;
use pill_renderer_api::gpu::{BufferId, BufferUsage, Gpu, GpuObject};

// Current crate
use crate::scene::ModelRows;

/// Matrices as the vertex stage reads them, one per instance, at vertex slot 1.
pub struct InstanceBuffer {
    pub id: BufferId,
    capacity: u32,
}

impl InstanceBuffer {
    /// Makes room for `count` matrices, `step` at a time so a growing list rarely replaces it.
    /// Returns whether the buffer is new, and therefore empty.
    pub fn reserve(
        buffer: &mut Option<Self>,
        gpu: &mut dyn Gpu,
        label: &str,
        count: u32,
        step: u32,
    ) -> Result<bool> {
        if buffer.as_ref().is_some_and(|held| held.capacity >= count) {
            return Ok(false);
        }
        let capacity = count.div_ceil(step).max(1) * step;
        let size = u64::from(capacity) * size_of::<ModelRows>() as u64;
        let id = gpu.create_buffer(label, size, BufferUsage::Vertex)?;
        if let Some(replaced) = buffer.replace(Self { id, capacity }) {
            gpu.release(GpuObject::Buffer(replaced.id));
        }
        Ok(true)
    }

    /// Writes matrices from `first` on.
    pub fn write(&self, gpu: &mut dyn Gpu, first: u32, matrices: &[ModelRows]) {
        let offset = u64::from(first) * size_of::<ModelRows>() as u64;
        gpu.write_buffer(self.id, offset, bytemuck::cast_slice(matrices));
    }
}
