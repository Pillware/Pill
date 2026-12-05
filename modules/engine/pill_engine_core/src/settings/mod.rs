//! Settings: the project's declared entries and the values a run resolved.
//!
//! # Responsibilities
//!
//! - Hold the project model: a declared schema per entry, the sparse documents
//!   a project writes, the environment over them, and the one resolution that
//!   composes them ([`project`]).
//! - Hold the per-build overrides a project writes, and the id of the build
//!   they are resolved for ([`build_targets`]).
//! - Hold the resolution a shipped build carries, and the values a game reads
//!   from it at startup ([`baked`]).
//!
//! # Design
//!
//! A module declares its settings in its own crate and registers that
//! declaration with the engine. The host resolves the project's documents
//! against every declared schema, and the engine applies the result to each
//! manager that registered a surface.
//!
//! Nothing here reads a file. The documents arrive from the host, so a test can
//! resolve one without a process environment or a disk.

/// The resolution a shipped build carries, and the values a game starts with.
pub mod baked;

/// The per-build overrides a project writes, and the id of the build they are
/// resolved for.
pub mod build_targets;

/// The project's settings: a declared schema per entry, the sparse documents a
/// project writes, and the one resolution that composes them.
pub mod project;

pub use self::baked::*;
pub use self::build_targets::*;
pub use self::project::*;
