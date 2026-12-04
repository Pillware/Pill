//! The settings index and the one resolution, as a host-side tool.
//!
//! # Responsibilities
//!
//! - Reads every declaration a project's settings file can name
//!   ([`index`]): the host's entries, every module's settings and build
//!   options, the timings and the `enabled` switch.
//! - Reads a crate's manifest for its package name and build options
//!   ([`manifest`]).
//! - Reads Rust source without compiling it ([`source`]): declarations, doc
//!   comments, attributes and string literals.
//!
//! # Design
//!
//! The index is what a project file is checked against when the module that
//! declares an entry has not been built - the editor's rows, a build's refusal
//! of a mistyped runtime key - and it is read from the same declarations the
//! derive compiles, so there is one description of a setting rather than two.
//!
//! Nothing here resolves a value: the resolution is the engine's own
//! (`pill_engine_core::settings`), and this crate feeds it the index and the
//! documents a project wrote.

/// The settings index: what every entry declares, read from source.
pub mod index;

/// The documented YAML list of every setting a project file accepts.
pub mod list;

/// A crate's manifest: its package name and its build options.
pub mod manifest;

/// One project's settings, resolved for one build.
pub mod resolve;

/// Reading Rust source without compiling it.
pub mod source;

// Standard library
use std::path::PathBuf;

/// The checkout a tool reads: the nearest folder above the working directory
/// that holds `modules/Cargo.toml`, or this crate's own checkout when it is run
/// from outside one.
///
/// A tool started from any folder - a build, an editor, a test - finds the same
/// declarations and the same board folders, so none of them needs to know where
/// it was started.
///
/// # Errors
///
/// Returns a message when neither the working directory nor this crate's
/// location has `modules/Cargo.toml` above it.
pub fn repository_root() -> Result<PathBuf, String> {
    if let Ok(directory) = std::env::current_dir() {
        let mut candidate = directory.as_path();
        loop {
            if candidate.join("modules").join("Cargo.toml").is_file() {
                return Ok(candidate.to_path_buf());
            }
            match candidate.parent() {
                Some(parent) => candidate = parent,
                None => break,
            }
        }
    }
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest
        .ancestors()
        .nth(3)
        .map(std::path::Path::to_path_buf)
        .ok_or_else(|| "no checkout holds modules/Cargo.toml above this tool".to_string())
}
