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

/// The query sets and readbacks behind GPU profiling measurements.
pub mod profiler;

/// Mapping a GPU buffer back to the CPU without stalling a frame.
pub(crate) mod readback;

/// The clamp-to-edge samplers the renderer's sampling passes share.
pub(crate) mod sampler;

/// Texture uploads through reused staging memory, and mip chains drawn on the
/// GPU.
pub(crate) mod texture_uploader;

/// A GPU buffer rewritten every surface, shared by the overlay and the UI
/// painter.
pub(crate) mod stream_buffer;

/// Single-sample 2D textures and image uploads.
pub(crate) mod texture;

/// Uniform buffers created with the renderer's shared usage flags.
pub(crate) mod uniform_buffer;
