//! The settings index that tools read, and the one resolution they all share.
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
//! - Resolves one project's settings for one build ([`resolve`]) and prints
//!   the documented list of every key ([`list`]).
//! - Finds the checkout these tools read ([`repository_root`]).
//!
//! # Design
//!
//! The index is what a project file is checked against when the module that
//! declares an entry has not been built: the shipping tools resolve a project
//! through it, and so does the shader build check. It is read from the same
//! declarations the derive compiles, so a setting has one description rather
//! than two.
//!
//! No module here decides a value: the resolution is the engine's own
//! (`pill_engine_core::settings`), and this crate feeds it the index and the
//! documents a project wrote.

/// The settings index: what every entry declares, read from source.
pub mod index;

/// The documented YAML list of every setting a project file accepts.
pub mod list;

/// A crate's manifest: its package name, its build options and its module tags.
pub mod manifest;

/// One project's settings, resolved for one build.
pub mod resolve;

/// Reading Rust source without compiling it.
pub mod source;

// Standard library
use std::path::PathBuf;

/// The checkout a tool reads: the nearest folder at or above the working
/// directory that holds `modules/Cargo.toml`, or this crate's own checkout when
/// it is run from outside one.
///
/// A tool started from any folder - a build, a test - finds the same
/// declarations and the same embedded device config folders, so none of them needs to know where
/// it was started.
///
/// # Errors
///
/// Returns a message when this crate's own path has fewer than three parent
/// folders. A checkout always has them, so in practice this never fails.
pub fn repository_root() -> Result<PathBuf, String> {
    if let Ok(working_directory) = std::env::current_dir() {
        let mut candidate_directory = working_directory.as_path();
        loop {
            if candidate_directory
                .join("modules")
                .join("Cargo.toml")
                .is_file()
            {
                return Ok(candidate_directory.to_path_buf());
            }
            match candidate_directory.parent() {
                Some(parent_directory) => candidate_directory = parent_directory,
                None => break,
            }
        }
    }
    let crate_directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    crate_directory
        .ancestors()
        .nth(3)
        .map(std::path::Path::to_path_buf)
        .ok_or_else(|| "no checkout holds modules/Cargo.toml above this tool".to_string())
}
