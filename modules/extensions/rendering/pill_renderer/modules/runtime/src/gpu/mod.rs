//! General GPU helpers the renderer's own modules share.
//!
//! # Responsibilities
//!
//! - Hold the small GPU utilities that carry no renderer concepts: a
//!   decoded-file cache limited by bytes, the change log a diagnostic line
//!   remembers its last report in, bind group layout entries, clamp samplers,
//!   uniform buffers, single-sample 2D textures and image uploads, a
//!   non-stalling buffer readback, the buffer rewritten every surface, and
//!   the query sets behind GPU profiling.
//!
//! # Design
//!
//! Each module here does one job and takes what it needs as parameters, so
//! the renderer's own modules stay the only place that knows about frames,
//! passes and assets.

/// A GPU cache of decoded files, limited by bytes rather than by a count.
pub(crate) mod budgeted_cache;

/// The last value a diagnostic line reported, so the line fires only on a
/// change.
pub(crate) mod change_log;

/// One-line bind group layout entries for the binding kinds the renderer
/// repeats.
pub(crate) mod layout_entries;

pub(crate) mod formats;

#[cfg(ray_tracing_enabled)]
pub(crate) mod half_floats;

pub(crate) mod mesh_runs;

pub(crate) mod pass_objects;

pub(crate) mod pass_pipelines;

/// Pictures made on the CPU, drawn into a target.
pub(crate) mod pixel_pictures;

/// The query sets and readbacks behind GPU profiling measurements.
pub mod profiler;

/// Mapping a GPU buffer back to the CPU without stalling a frame.
pub(crate) mod readback;

/// The clamp-to-edge samplers the renderer's sampling passes share.
pub(crate) mod sampler;

/// One frame of the main window, written to a PNG.
pub(crate) mod screenshot;

/// Texture uploads through reused staging memory, and mip chains drawn on the
/// GPU.
pub(crate) mod texture_uploader;

/// A fixed set of reused upload buffers, lent per upload and mapped again after the GPU read them.
pub(crate) mod staging_pool;

/// A GPU buffer rewritten every surface, shared by the overlay and the UI
/// painter.
pub(crate) mod stream_buffer;

/// Single-sample 2D textures and image uploads.
pub(crate) mod texture;

/// Uniform buffers created with the renderer's shared usage flags.
pub(crate) mod uniform_buffer;

/// A device with no surface for tests, or `None` when the platform offers no adapter.
#[cfg(test)]
pub(crate) fn windowless_device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::PRIMARY,
        flags: wgpu::InstanceFlags::from_build_config(),
        backend_options: wgpu::BackendOptions::default(),
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    pill_core::platform::futures::block_on(async {
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions::default())
            .await
            .ok()?;
        adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("test device"),
                ..wgpu::DeviceDescriptor::default()
            })
            .await
            .ok()
    })
}
