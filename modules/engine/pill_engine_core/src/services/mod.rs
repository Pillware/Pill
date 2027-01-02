//! Services: what the engine reads from the outside world and offers to every
//! system.
//!
//! # Responsibilities
//!
//! - Hold the frame's inputs: the clock a frame measures itself with
//!   ([`time`]), and the keys, buttons and gamepads the frame was given
//!   ([`input`]).
//! - Hold the cursor a game asks the host for ([`cursor`]).
//! - Hold the periodic ECS report a frame prints ([`diagnostics`]).
//! - Re-export the profiling API ([`profiling`]).
//! - Hold the profiling traces a project records ([`profiling_trace`]).
//!
//! # Design
//!
//! Every module here is also reachable at its crate-root path. `lib.rs`
//! re-exports them all (`pub use services::{diagnostics, input, profiling,
//! time}`), and the facade re-exports this crate, so callers keep naming
//! `crate::input`, `crate::time` and the rest.
//!
//! A service is a resource, a report or a system the engine supplies, never
//! private state inside the engine. A system reads the frame's time and input
//! from the world.
//!
//! Drawing is not a service. Debug drawing and component gizmos live in the
//! renderer contract (`pill_renderer_api`). The renderer draws them, and the
//! engine keeps no types for them.

/// The cursor a game asks the host for, stored as a plain-data world resource.
pub mod cursor;

/// A periodic report of ECS state, switched on with
/// `Engine::set_ecs_diagnostics_interval` and printed at that interval.
pub mod diagnostics;

/// Keyboard, mouse and gamepad state maintained by the engine and read through
/// `Res<Input>`.
pub mod input;

/// Re-exports the profiling API from `pill_core`.
pub mod profiling;

/// Profiling traces: the measurements a running trace gathers each frame, the
/// storage that keeps them, and the files they are written to.
pub mod profiling_trace;

/// Frame timing maintained by the engine and read through `Res<Time>`.
pub mod time;
