//! Cooks the shared shader sources before the crate itself compiles.
//!
//! # Responsibilities
//!
//! - Cook every HLSL source under `res/` to the WGSL the GPU renderer embeds,
//!   but only with the `wgsl` feature on: a build that leaves the feature off
//!   embeds no shader text and must not need `slangc`.
//! - Tell cargo which directories, headers and sources to watch, so that a
//!   shader edit rebuilds the crate.
//!
//! # Design
//!
//! Cargo runs build scripts before the crate's own compilation, so the cooked
//! files are on disk by the time `include_str!` looks for them.
//!
//! This file does not list which directories hold sources and which hold
//! headers. `pill_assets`' shader-tree convention decides that
//! ([`pill_assets::cook_shader_tree`]), so this build, the GPU renderer's
//! runtime cook and the development host's watcher all look at the same files.
//!
//! Cargo cannot watch a glob, so a list of files written now would miss a
//! `.hlsl` that does not exist yet. The script therefore watches the
//! directories as well as the files: a new source lands in a watched directory
//! and re-runs the script.

// Standard library
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    // Step 1: Without the `wgsl` feature nothing is cooked or embedded. Watch
    // the tree as a directory so a build that later turns the feature on sees
    // the edit that made it stale.
    if std::env::var_os("CARGO_FEATURE_WGSL").is_none() {
        println!(
            "cargo:rerun-if-changed={}",
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("res")
                .display()
        );
        return;
    }

    // Step 2: Cook every source that has no up-to-date output. A cook that
    // fails stops the build.
    let resources_directory = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("res");
    // The whole tree goes in as one directory. Cargo watches it recursively, so
    // a source added in a directory the last run never saw still re-runs this
    // script; the per-file watches below cover only what existed then.
    println!("cargo:rerun-if-changed={}", resources_directory.display());
    let shader_tree_report = pill_assets::cook_shader_tree(&resources_directory)
        .unwrap_or_else(|error| panic!("shader cooking failed: {error}"));

    // Step 3: Tell cargo what to watch: the layout's directories, every header
    // and every source the cook found. Headers go in too, because a source can
    // include any of them through the include path and cargo's directives take
    // no glob.
    for watched_directory in shader_tree_report.layout.watched_directories() {
        println!("cargo:rerun-if-changed={}", watched_directory.display());
    }
    for header_path in &shader_tree_report.header_files {
        println!("cargo:rerun-if-changed={}", header_path.display());
    }
    for source_path in &shader_tree_report.discovered_sources {
        println!("cargo:rerun-if-changed={}", source_path.display());
    }
}
