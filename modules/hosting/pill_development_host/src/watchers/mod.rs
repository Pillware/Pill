//! The host's file watchers. Each watched tree gets one worker thread, and the
//! main thread reads what that worker found at a frame boundary.
//!
//! # Responsibilities
//!
//! - Hold the machinery every watcher shares: the debounced worker thread, the
//!   rules for which file events and paths count as an edit, and the trigger
//!   log a reload is timed from.
//! - Watch the project's source tree for edits that start a reload.
//! - Watch the project's asset directory, so an edited asset is imported again
//!   while the host runs.
//! - Watch a shader source tree, so an edited `.hlsl` is cooked again while the
//!   host runs. Only a build with the `rendering` feature has this watcher.
//!
//! # Design
//!
//! All three watch from a worker thread that runs host code only. The asset and
//! shader workers queue their results on a channel, and the source worker
//! records a new reload generation; the main thread reads either one at a frame
//! boundary. Nothing calls into a module image, so a reload can swap an image
//! at any moment without leaving a thread inside code that is going away. What
//! they watch, and what they queue, is the only thing that differs.

// =============================================================================
// Module Declarations
// =============================================================================

/// The project's asset directory: an edit there becomes an [`AssetChange`] the
/// main thread imports again.
mod asset;
/// A shader source tree: an edit is cooked again and queued as one output per
/// changed file.
#[cfg(feature = "rendering")]
mod shader;
/// The watcher worker every watcher is built on, the event filters they share,
/// and the project's source-tree watcher.
mod shared;

// =============================================================================
// Re-exports
// =============================================================================

/// What an edit in the project's asset directory means for the source asset it
/// belongs to.
pub(crate) use asset::AssetChange;
/// Watches the project's asset directory and queues the changes it sees.
pub(crate) use asset::AssetWatcher;
/// Watches one shader source tree, cooks an edited tree on a worker thread and
/// queues the results.
#[cfg(feature = "rendering")]
pub(crate) use shader::ShaderWatcher;
/// Sets how long every watcher waits for a burst of file events to stop.
pub(crate) use shared::set_debounce_milliseconds;
/// Spawns the worker that watches one tree and adds one to the reload
/// generation on an edit.
pub(crate) use shared::spawn_source_watcher;
/// What one burst of edits produced: the reload generation it set, when it
/// fired, and how long the save had waited.
pub(crate) use shared::SourceTrigger;
/// The most recent triggers, kept so the frame loop can time a reload from the
/// save that caused it.
pub(crate) use shared::TriggerLog;
