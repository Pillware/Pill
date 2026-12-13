//! The ABI surface: what a loaded DLL may name across the boundary.
//!
//! # Responsibilities
//!
//! - Declare the table a loaded project or module receives at its entry point,
//!   and the engine handle it carries ([`api`]).
//! - Declare the ABI revision the host and every module compare before either
//!   trusts the other ([`module_abi`]).
//! - Declare the C ABI a mirrored Rust function crosses to reach C#
//!   ([`mirror`]).
//!
//! # Design
//!
//! Each module is also reachable at its crate-root path.
//! `lib.rs` re-exports all three (`pub use abi::{api, mirror, module_abi}`), and
//! the facade re-exports this crate, so callers keep naming `crate::api`,
//! `crate::mirror` and `crate::module_abi`.
//!
//! A value that crosses this boundary outlives the image that built it, so
//! nothing here borrows from a module's code or static data. The table carries
//! one raw handle to the host engine ([`api`]). The revision is a plain number
//! ([`module_abi`]). The mirror copies its values through caller-owned buffers
//! and keeps its channels in the shared engine crate ([`mirror`]).

/// The engine API table a loaded project or module receives at its entry
/// point.
pub mod api;

/// The C ABI a mirrored Rust function crosses to reach C#: argument slots,
/// result encodings, and the channels that carry an error message or a
/// returned string.
pub mod mirror;

/// The extension ABI revision the host and every module compare at load time.
pub mod module_abi;
