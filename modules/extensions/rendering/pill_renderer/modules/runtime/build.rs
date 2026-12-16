//! Cooks the renderer's shaders before the crate itself compiles.
//!
//! # Responsibilities
//!
//! - Cook every HLSL source under `res/` to the SPIR-V the ray tracing passes
//!   embed. The shaders the rendering chain draws with are not here: they live in
//!   `pill_rendering_shaders` and that crate's build script cooks them.
//! - Tell cargo which directories, headers and sources to watch, so that a
//!   shader edit rebuilds the crate.
//! - Define the `ray_tracing_enabled` cfg the source uses in place of the
//!   `feature = "ray_tracing"` and `not(target_arch = "wasm32")` condition.
//!
//! # Design
//!
//! Cargo runs build scripts before the crate's own compilation, so the cooked
//! files are on disk by the time `include_bytes!` looks for them.
//!
//! This file does not list which directories hold sources and which hold
//! headers. `pill_assets`' shader-tree convention decides that
//! ([`pill_assets::cook_shader_tree`]), so the build and a runtime cook always
//! look at the same files.
//!
//! Cargo cannot watch a glob, so a list of files written now would miss a
//! `.hlsl` that does not exist yet. Watching a directory catches a file added
//! inside it, and watching each file catches edits to that file.

// Standard library
use std::path::PathBuf;

fn main() {
    // Step 1: Build the path to the crate's `res` folder, which holds the
    // shader tree under `shaders/`. It sits at the crate root instead of under
    // `src/`, because the development host rebuilds this module when a file
    // under `src/` changes, and a shader edit reaches the running game through
    // the shader watcher instead. The whole folder is cooked, the way the host
    // cooks a project's `res`: only directories that hold `.hlsl` take part.
    let resources_directory = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("res");

    println!("cargo:rerun-if-changed=build.rs");

    // Step 2: Cook every source that has no up-to-date output. A cook that
    // fails stops the build.
    let report = pill_assets::cook_shader_tree(&resources_directory)
        .unwrap_or_else(|error| panic!("shader cooking failed: {error}"));

    // Step 3: Tell cargo what to watch. A watched directory reports a file
    // added inside it, and a watched file reports an edit to that file.
    // Headers go in too: every source can include them through the include
    // path, and cargo's directives take no glob.
    for directory in report.layout.watched_directories() {
        println!("cargo:rerun-if-changed={}", directory.display());
    }
    for header_path in &report.header_files {
        println!("cargo:rerun-if-changed={}", header_path.display());
    }
    for source_path in &report.discovered_sources {
        println!("cargo:rerun-if-changed={}", source_path.display());
    }

    // Step 4: Emit the one cfg alias the source uses instead of writing the
    // ray-tracing feature plus wasm condition at every use. It is on when the
    // feature is enabled and the target is not the web.
    println!("cargo:rustc-check-cfg=cfg(ray_tracing_enabled)");
    println!("cargo:rerun-if-env-changed=CARGO_FEATURE_RAY_TRACING");
    println!("cargo:rerun-if-env-changed=CARGO_CFG_TARGET_ARCH");
    let ray_tracing_feature = std::env::var_os("CARGO_FEATURE_RAY_TRACING").is_some();
    let target_arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    if ray_tracing_feature && target_arch != "wasm32" {
        println!("cargo:rustc-cfg=ray_tracing_enabled");
    }

    // Step 5: Bake the measurement-only forced prepass switch into the build,
    // the way a shipping build bakes its settings, while a running host still
    // reads the variable once at startup.
    println!("cargo:rerun-if-env-changed=PILL_FORCE_DEPTH_PREPASS");
    let force_depth_prepass = std::env::var("PILL_FORCE_DEPTH_PREPASS")
        .map(|value| {
            !matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "0" | "false" | "no" | "off"
            )
        })
        .unwrap_or(false);
    println!(
        "cargo:rustc-env=PILL_FORCE_DEPTH_PREPASS_BAKED={}",
        if force_depth_prepass { "1" } else { "0" }
    );
}
