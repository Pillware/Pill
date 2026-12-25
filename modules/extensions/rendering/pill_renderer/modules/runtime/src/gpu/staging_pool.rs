//! Upload staging from a fixed set of reused buffers; only a larger upload allocates its own.
//! # Responsibilities: lend a mapped buffer per upload, map it again once the GPU has read it.

// Standard library
use std::sync::{Arc, Mutex, MutexGuard};

/// Bytes per pooled buffer: a 2048x2048 RGBA8 level 0, whose rows need no padding.
const BUFFER_BYTES: u64 = 16 * 1024 * 1024;

/// Pooled buffers: how many uploads can be filled, or read by the GPU, at once.
const BUFFER_COUNT: usize = 8;

/// A fixed set of `MAP_WRITE | COPY_SRC` buffers lent to uploads. A full pool makes the next upload
/// wait, so a bigger load takes longer instead of allocating more; a larger upload gets its own.
#[derive(Default)]
pub(crate) struct StagingPool {
    shared: Arc<Mutex<Shared>>,
}

#[derive(Default)]
struct Shared {
    free: Vec<wgpu::Buffer>,
    created: usize,
    oversized_out: bool,
    remapping: usize,
}

impl Shared {
    fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
        shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// A mapped buffer lent to one upload. Dropped, a pooled buffer returns to the pool once mapped
/// again, after the GPU has run every submitted copy that reads it.
pub(crate) struct StagingLease {
    buffer: Option<wgpu::Buffer>,
    bytes: u64,
    shared: Arc<Mutex<Shared>>,
}

impl StagingPool {
    /// A mapped buffer of at least `bytes`, or `None` while every pooled buffer is lent out (or,
    /// for a larger upload, while the one oversized buffer is).
    pub(crate) fn acquire(&self, bytes: u64) -> Option<StagingLease> {
        let mut shared = Shared::lock(&self.shared);
        let (buffer, bytes) = if bytes > BUFFER_BYTES {
            if shared.oversized_out {
                return None;
            }
            shared.oversized_out = true;
            (None, bytes)
        } else if let Some(buffer) = shared.free.pop() {
            (Some(buffer), BUFFER_BYTES)
        } else if shared.created < BUFFER_COUNT {
            shared.created += 1;
            (None, BUFFER_BYTES)
        } else {
            return None;
        };
        Some(StagingLease {
            buffer,
            bytes,
            shared: Arc::clone(&self.shared),
        })
    }

    /// Delivers the finished remaps without blocking. A frame's submit and wait deliver them too,
    /// but an occluded window submits none, which would leave the pool empty and the load stalled.
    pub(crate) fn poll_remaps(&self, device: &wgpu::Device) {
        if Shared::lock(&self.shared).remapping > 0 {
            let _ = device.poll(wgpu::PollType::Poll);
        }
    }
}

impl StagingLease {
    /// The lent buffer, created on first call (on the upload's thread, not the frame's): mapped
    /// until the upload has written and unmapped it.
    pub(crate) fn buffer(&mut self, device: &wgpu::Device) -> &wgpu::Buffer {
        self.buffer
            .get_or_insert_with(|| mapped_staging_buffer(device, self.bytes, "upload staging"))
    }
}

/// A `COPY_SRC` buffer of `bytes`, mapped for writing. `MAP_WRITE` maps the buffer itself;
/// without it wgpu stages a second, zeroed copy.
pub(crate) fn mapped_staging_buffer(
    device: &wgpu::Device,
    bytes: u64,
    label: &str,
) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: bytes,
        usage: wgpu::BufferUsages::MAP_WRITE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: true,
    })
}

impl Drop for StagingLease {
    fn drop(&mut self) {
        let buffer = self.buffer.take();
        if self.bytes > BUFFER_BYTES {
            Shared::lock(&self.shared).oversized_out = false;
            return;
        }
        let Some(buffer) = buffer else {
            Shared::lock(&self.shared).created -= 1;
            return;
        };
        // Unmapping an unmapped buffer does nothing; a failed upload may not have unmapped it.
        buffer.unmap();
        let shared = Arc::clone(&self.shared);
        Shared::lock(&shared).remapping += 1;
        let returned = buffer.clone();
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Write, move |mapped| {
                let mut shared = Shared::lock(&shared);
                shared.remapping -= 1;
                match mapped {
                    Ok(()) => shared.free.push(returned),
                    // A buffer that cannot map again leaves the pool, which may create another.
                    Err(_) => shared.created = shared.created.saturating_sub(1),
                }
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::gpu::windowless_device;

    /// Bytes of the pooled buffers lent or free, counting a lent one its upload has yet to create.
    fn pooled_bytes(pool: &StagingPool) -> u64 {
        Shared::lock(&pool.shared).created as u64 * BUFFER_BYTES
    }

    fn wait_for_gpu(device: &wgpu::Device) {
        device
            .poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: None,
            })
            .unwrap();
    }

    /// Unmaps the lease's buffer, submits a copy that reads it, and drops the lease.
    fn submit_read(device: &wgpu::Device, queue: &wgpu::Queue, mut lease: StagingLease) {
        let buffer = lease.buffer(device).clone();
        buffer.unmap();
        let target = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("staging pool test target"),
            size: 256,
            usage: wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        encoder.copy_buffer_to_buffer(&buffer, 0, &target, 0, 256);
        queue.submit(std::iter::once(encoder.finish()));
        drop(lease);
    }

    #[test]
    fn acquire_all_pooled_lent_next_none() {
        let Some((device, _queue)) = windowless_device() else {
            return;
        };
        let pool = StagingPool::default();

        let mut leases: Vec<StagingLease> = (0..BUFFER_COUNT)
            .map(|_| pool.acquire(1024).expect("a pooled buffer"))
            .collect();
        for lease in &mut leases {
            lease.buffer(&device);
        }

        assert!(pool.acquire(1024).is_none());
        assert_eq!(pooled_bytes(&pool), BUFFER_COUNT as u64 * BUFFER_BYTES);
    }

    #[test]
    fn lease_dropped_uncreated_slot_freed() {
        let pool = StagingPool::default();

        drop(pool.acquire(1024).unwrap());

        assert_eq!(pooled_bytes(&pool), 0);
    }

    #[test]
    fn lease_dropped_unwritten_poll_reuses_it() {
        let Some((device, _queue)) = windowless_device() else {
            return;
        };
        let pool = StagingPool::default();
        let mut first = pool.acquire(1024).unwrap();
        let first_buffer = first.buffer(&device).clone();

        drop(first);
        wait_for_gpu(&device);
        let mut second = pool.acquire(1024).unwrap();

        assert_eq!(*second.buffer(&device), first_buffer);
        assert_eq!(pooled_bytes(&pool), BUFFER_BYTES);
    }

    #[test]
    fn lease_submitted_returns_after_gpu_read() {
        let Some((device, queue)) = windowless_device() else {
            return;
        };
        let pool = StagingPool::default();
        let leases: Vec<StagingLease> = (0..BUFFER_COUNT)
            .map(|_| pool.acquire(1024).unwrap())
            .collect();
        for lease in leases {
            submit_read(&device, &queue, lease);
        }

        wait_for_gpu(&device);
        let mut again = pool.acquire(1024).expect("a buffer mapped again");

        assert!(again
            .buffer(&device)
            .slice(..)
            .get_mapped_range_mut()
            .is_ok());
        assert_eq!(pooled_bytes(&pool), BUFFER_COUNT as u64 * BUFFER_BYTES);
    }

    #[test]
    fn lease_submitted_no_frame_poll_remaps_returns_it() {
        let Some((device, queue)) = windowless_device() else {
            return;
        };
        let pool = StagingPool::default();
        let leases: Vec<StagingLease> = (0..BUFFER_COUNT)
            .map(|_| pool.acquire(1024).unwrap())
            .collect();
        for lease in leases {
            submit_read(&device, &queue, lease);
        }

        let started = pill_core::platform::Instant::now();
        let again = loop {
            pool.poll_remaps(&device);
            if let Some(lease) = pool.acquire(1024) {
                break lease;
            }
            assert!(started.elapsed().as_secs() < 10, "no buffer came back");
            std::thread::yield_now();
        };

        assert!(again.buffer.is_some());
    }

    #[test]
    fn oversized_one_at_a_time_pool_untouched() {
        let pool = StagingPool::default();

        let oversized = pool
            .acquire(BUFFER_BYTES + 256)
            .expect("an oversized buffer");
        let second = pool.acquire(BUFFER_BYTES + 256);
        drop(oversized);
        let third = pool.acquire(BUFFER_BYTES + 256);

        assert!(second.is_none());
        assert!(third.is_some());
        assert_eq!(pooled_bytes(&pool), 0);
    }
}
