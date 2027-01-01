//! Mapping a GPU buffer back to the CPU without stalling a frame.
//!
//! # Responsibilities
//!
//! - Start a buffer's mapping once the frame that wrote it was submitted
//!   ([`MapState::start_buffer_mapping`]).
//! - Poll that mapping without waiting, hand the mapped bytes to a decoder and
//!   report one of three outcomes ([`MapState::poll`]).
//! - Own a readback buffer together with its mapping, for a caller that needs
//!   both ([`MappedReadback`]).
//! - Read one or more buffers back in a blocking wait for the renderer's
//!   diagnostics ([`read_buffers_blocking`]).
//!
//! # Design
//!
//! Reading a buffer back cannot block a frame, so the work is split. The copy
//! is recorded while the frame is built, and only after that frame is
//! submitted does [`MapState::start_buffer_mapping`] ask the device to map the buffer. Asking
//! earlier would make the submission fail. A later poll decodes whatever has
//! arrived by then.
//!
//! Neither a map that failed nor bytes that cannot be read may leave a caller
//! waiting, so both cases report [`ReadbackOutcome::Failed`], and the caller answers
//! its own request with nothing.
//!
//! The state lives behind an [`Arc`] because the map callback runs on the
//! device's own thread while the frame path polls it.

// Standard library
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

// External crates
use wgpu::Buffer;

// =============================================================================
// Mapping State Codes
// =============================================================================

/// The map callback has not reported yet.
const MAPPING_PENDING: u8 = 0;
/// The callback reported that the buffer is mapped and readable.
const MAPPING_MAPPED: u8 = 1;
/// The callback reported that the device refused to map the buffer.
const MAPPING_FAILED: u8 = 2;

// =============================================================================
// ReadbackOutcome
// =============================================================================

/// What one [`MapState::poll`] found.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ReadbackOutcome<T> {
    /// The map has not finished yet. Poll again later.
    Pending,
    /// The map succeeded and the bytes were decoded.
    Done(T),
    /// The map or the read failed. Nothing will arrive for this one.
    Failed,
}

// =============================================================================
// Map Outcome
// =============================================================================

/// What the device's map callback reported.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MapOutcome {
    /// The map is still under way.
    Pending,
    /// The buffer is mapped and readable.
    Mapped,
    /// The device refused to map the buffer.
    Failed,
}

// =============================================================================
// Map State
// =============================================================================

/// The state of one buffer's mapping, shared with the callback that reports
/// it.
///
/// The callback stores its outcome with `Release` and the frame path reads it
/// with `Acquire`, so a thread that reads the new outcome also sees everything
/// the callback wrote before it stored that outcome.
pub(crate) struct MapState {
    outcome_code: Arc<AtomicU8>,
}

impl MapState {
    /// Asks for `buffer` to be mapped for reading.
    ///
    /// Only call this after the submission that wrote the buffer. A map asked
    /// for earlier makes that submission fail.
    pub(crate) fn start_buffer_mapping(buffer: &Buffer) -> Self {
        // Step 1: Make the atomic byte that this state and the callback share.
        let outcome_code = Arc::new(AtomicU8::new(MAPPING_PENDING));
        let callback_outcome_code = Arc::clone(&outcome_code);
        // Step 2: Ask for the map. The callback stores what came of it.
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |map_result| {
                let reported_outcome_code = if map_result.is_ok() {
                    MAPPING_MAPPED
                } else {
                    MAPPING_FAILED
                };
                callback_outcome_code.store(reported_outcome_code, Ordering::Release);
            });
        Self { outcome_code }
    }

    /// Whether the map has finished, whether it succeeded or failed.
    ///
    /// The frame profiler checks this for every buffer of a frame before it
    /// reads that frame's results. It reads them only once every map it asked
    /// for has finished.
    pub(crate) fn finished(&self) -> bool {
        self.outcome() != MapOutcome::Pending
    }

    /// What the device's callback reported.
    pub(crate) fn outcome(&self) -> MapOutcome {
        match self.outcome_code.load(Ordering::Acquire) {
            MAPPING_MAPPED => MapOutcome::Mapped,
            MAPPING_FAILED => MapOutcome::Failed,
            _ => MapOutcome::Pending,
        }
    }

    /// Polls the mapping without waiting.
    ///
    /// When the map is done, the bytes are handed to `read` once and the buffer
    /// is unmapped. A map the device refused answers [`ReadbackOutcome::Failed`] and
    /// the buffer is never read.
    pub(crate) fn poll<T>(
        &self,
        buffer: &Buffer,
        read: impl FnOnce(&[u8]) -> T,
    ) -> ReadbackOutcome<T> {
        match self.outcome() {
            MapOutcome::Pending => ReadbackOutcome::Pending,
            MapOutcome::Failed => ReadbackOutcome::Failed,
            MapOutcome::Mapped => read_mapped_buffer(buffer, read),
        }
    }

    /// A state whose callback already reported `outcome`, for the tests that
    /// check each outcome without a device.
    #[cfg(test)]
    pub(crate) fn from_outcome(outcome: MapOutcome) -> Self {
        let outcome_code = match outcome {
            MapOutcome::Pending => MAPPING_PENDING,
            MapOutcome::Mapped => MAPPING_MAPPED,
            MapOutcome::Failed => MAPPING_FAILED,
        };
        Self {
            outcome_code: Arc::new(AtomicU8::new(outcome_code)),
        }
    }
}

// =============================================================================
// Mapped Readback
// =============================================================================

/// A readback buffer that remembers its own mapping.
pub(crate) struct MappedReadback {
    buffer: Buffer,
    map_state: Option<MapState>,
}

impl MappedReadback {
    /// Wraps a buffer created with `MAP_READ`, with nothing mapped yet.
    pub(crate) fn new(buffer: Buffer) -> Self {
        Self {
            buffer,
            map_state: None,
        }
    }

    /// Asks for the map, unless one is already under way.
    pub(crate) fn start_buffer_mapping(&mut self) {
        if self.map_state.is_none() {
            self.map_state = Some(MapState::start_buffer_mapping(&self.buffer));
        }
    }

    /// Polls the map without waiting, decoding through `read` once.
    ///
    /// While no map is under way this answers [`ReadbackOutcome::Pending`], and keeps
    /// answering it until [`Self::start_buffer_mapping`] asks for the next map.
    pub(crate) fn poll<T>(&mut self, read: impl FnOnce(&[u8]) -> T) -> ReadbackOutcome<T> {
        let Some(map_state) = self.map_state.as_ref() else {
            return ReadbackOutcome::Pending;
        };
        let readback_outcome = map_state.poll(&self.buffer, read);
        if !matches!(readback_outcome, ReadbackOutcome::Pending) {
            self.map_state = None;
        }
        readback_outcome
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Reads a mapped buffer through `read`, unmapping it either way.
///
/// A read that fails still unmaps the buffer. Leaving it mapped would stop
/// every later use of the buffer.
pub(crate) fn read_mapped_buffer<T>(
    buffer: &Buffer,
    read: impl FnOnce(&[u8]) -> T,
) -> ReadbackOutcome<T> {
    match buffer.slice(..).get_mapped_range() {
        Ok(mapped_bytes) => {
            let decoded = read(&mapped_bytes);
            drop(mapped_bytes);
            buffer.unmap();
            ReadbackOutcome::Done(decoded)
        }
        Err(_) => {
            buffer.unmap();
            ReadbackOutcome::Failed
        }
    }
}

/// The texels of one level of `texture`, every layer, without row padding.
#[cfg(test)]
pub(crate) fn read_texture_level(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    level: u32,
) -> Vec<u8> {
    let size = texture
        .size()
        .mip_level_size(level, wgpu::TextureDimension::D2);
    let texel_bytes = texture.format().block_copy_size(None).expect("a colour");
    let padded = crate::gpu::texture_uploader::padded_row_bytes(size.width, texel_bytes);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("texture level"),
        size: u64::from(padded) * u64::from(size.height * size.depth_or_array_layers),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            mip_level: level,
            ..texture.as_image_copy()
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded),
                rows_per_image: Some(size.height),
            },
        },
        size,
    );
    queue.submit([encoder.finish()]);
    let sources = [(&buffer, buffer.size())];
    read_buffers_blocking(device, queue, "texture level", &sources, |read| {
        read[0]
            .chunks_exact(padded as usize)
            .flat_map(|row| &row[..(size.width * texel_bytes) as usize])
            .copied()
            .collect()
    })
    .expect("the level is read back")
}

/// Reads one or more buffers back to the CPU, waiting for the GPU to finish.
///
/// Each `(source, byte_count)` pair is copied into its own `MAP_READ` staging
/// buffer in one submitted command; every staging buffer is then mapped and
/// the device polled until the maps are ready. `read` gets each source's bytes
/// in order and its result is returned, or `None` when a map failed.
///
/// This waits for the GPU, so only diagnostics use it - never a frame path.
pub(crate) fn read_buffers_blocking<T>(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    sources: &[(&Buffer, u64)],
    read: impl FnOnce(&[&[u8]]) -> T,
) -> Option<T> {
    // Step 1: One staging buffer per source.
    let staging_buffers: Vec<Buffer> = sources
        .iter()
        .map(|(_, byte_count)| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: *byte_count,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        })
        .collect();
    // Step 2: Copy every source into its staging buffer and submit the copies
    // once.
    let mut encoder =
        device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some(label) });
    for ((source, byte_count), staging) in sources.iter().zip(&staging_buffers) {
        encoder.copy_buffer_to_buffer(source, 0, staging, 0, *byte_count);
    }
    queue.submit(std::iter::once(encoder.finish()));
    // Step 3: Map every staging buffer, wait for the maps, and hand the bytes
    // to `read`.
    let slices: Vec<_> = staging_buffers
        .iter()
        .map(|buffer| buffer.slice(..))
        .collect();
    for slice in &slices {
        slice.map_async(wgpu::MapMode::Read, |_| {});
    }
    let _ = device.poll(wgpu::PollType::Wait {
        submission_index: None,
        timeout: None,
    });
    let mapped_ranges: Vec<_> = slices
        .iter()
        .map(|slice| slice.get_mapped_range())
        .collect::<std::result::Result<_, _>>()
        .ok()?;
    let readback_bytes: Vec<&[u8]> = mapped_ranges.iter().map(|range| &range[..]).collect();
    Some(read(readback_bytes.as_slice()))
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_map_is_finished_and_reports_failed() {
        let map_state = MapState::from_outcome(MapOutcome::Failed);

        assert!(
            map_state.finished(),
            "a failed map is finished, not pending"
        );
        assert_eq!(map_state.outcome(), MapOutcome::Failed);
    }

    #[test]
    fn a_pending_map_is_not_finished() {
        let map_state = MapState::from_outcome(MapOutcome::Pending);

        assert!(!map_state.finished());
        assert_eq!(map_state.outcome(), MapOutcome::Pending);
    }

    #[test]
    fn a_mapped_map_is_finished_and_reports_mapped() {
        let map_state = MapState::from_outcome(MapOutcome::Mapped);

        assert!(map_state.finished());
        assert_eq!(map_state.outcome(), MapOutcome::Mapped);
    }
}
