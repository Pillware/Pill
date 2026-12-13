//! How a plain function becomes a system, and how the frame runs it.
//!
//! # Responsibilities
//!
//! - Declare how a function's parameters are pulled from the world, so the
//!   function can run as a system ([`system`]).
//! - Order the frame's systems and decide which of them may run at the same
//!   time ([`scheduler`]).
//! - Declare the script lifecycle methods and the restricted context they run
//!   with ([`scripting`]).
//!
//! # Design
//!
//! Every module here is also reachable at its crate-root path. `lib.rs`
//! re-exports all three (`pub use systems::{scheduler, scripting, system}`), and
//! the facade re-exports this crate, so callers keep naming `crate::scheduler`,
//! `crate::scripting` and `crate::system`.
//!
//! [`scripting`] holds the trait that declares the lifecycle methods, and the
//! restricted context they run with. The code that decides when a lifecycle
//! method runs walks a world, so it lives beside the world, in the private
//! `scripting` module under [`crate::ecs::world`].

/// Works out which systems may run at the same time and groups them into
/// parallel batches.
pub mod scheduler;

/// Script components: the trait with its five lifecycle methods, and a context
/// that queues structural changes until it is safe to apply them.
pub mod scripting;

/// How a plain function's parameters are pulled from the world so the function
/// can run as a system.
pub mod system;
