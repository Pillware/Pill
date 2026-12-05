//! Record the cargo profile and target triple this host is compiled into.
//!
//! # Responsibilities
//!
//! - Emit `PILL_HOST_PROFILE_DIRECTORY`, the profile directory the host was
//!   built into, so the project and extension builds it starts use the same
//!   profile.
//! - Emit `PILL_HOST_TARGET_TRIPLE`, empty for a native build, so
//!   host-spawned module builds can pass the `--target` a launcher gave the
//!   host.
//!
//! # Design
//!
//! The host runs cargo for the project and for every extension. Those builds
//! must use the same profile as the host itself. A release host that loads
//! debug-profile modules fails in `LoadLibrary` with "The specified procedure
//! could not be found" (os error 127), because the two sides were compiled
//! with different crate-metadata hashes. The same hashing makes a natively
//! built module unloadable by a host that cargo built with `--target`.
//!
//! `cfg!(debug_assertions)` cannot tell the profiles apart: `release-with-debug`
//! inherits `release`, so its assertions stay off even though it builds into
//! `modules/target/release-with-debug`. The script therefore reads the profile
//! from `OUT_DIR`, which always points into the real profile directory.

// Standard library
use std::path::{Path, PathBuf};

// =============================================================================
// Constants
// =============================================================================

/// Profile directory assumed when `OUT_DIR` is missing or its layout is not
/// recognised.
///
/// `debug` is the safe fallback: an ordinary `cargo build` writes there, so a
/// host that falls back still matches the default build.
const FALLBACK_PROFILE_DIRECTORY: &str = "debug";

// =============================================================================
// Free Functions
// =============================================================================

/// Emits the host's profile directory and target triple as `rustc-env` values.
fn main() {
    // Step 1: Declare what the script depends on. The workspace manifest holds
    // the `[profile.*]` sections. Both paths must point at files that exist:
    // cargo treats a missing path as changed on every build, which would rerun
    // this script each time.
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../Cargo.toml");

    // Step 2: Read the layout from `OUT_DIR`, falling back to the default
    // build profile.
    let (profile_directory_name, target_triple) = out_directory_layout();
    let profile_directory =
        profile_directory_name.unwrap_or_else(|| FALLBACK_PROFILE_DIRECTORY.to_string());
    println!("cargo:rustc-env=PILL_HOST_PROFILE_DIRECTORY={profile_directory}");

    // Empty when the host was built natively (no `--target`), which is the
    // usual `cargo run` case. Set to the triple when a tool such as the
    // dioxus CLI passed `--target <host>` explicitly.
    println!("cargo:rustc-env=PILL_HOST_TARGET_TRIPLE={target_triple}");
}

/// Reads the profile directory and the target triple out of `OUT_DIR`.
///
/// `OUT_DIR` has the shape
/// `<target-root>/[<triple>/]<profile>/build/<package>-<hash>/out`, or
/// `.../build/<package>/<hash>/out` under cargo's newer build-directory
/// layout. Whichever layout cargo used, the profile directory is the folder
/// holding the nearest `build` folder above `out`, and the folder above the
/// profile directory is the target root in a native build or the triple in a
/// `--target` build. The triple matters: a module built natively and loaded by
/// a `--target` host fails only at load time, with a `LoadLibrary` "procedure
/// not found" error.
fn out_directory_layout() -> (Option<String>, String) {
    // Step 1: Read `OUT_DIR`. Without it there is nothing to report, so return
    // no profile directory and an empty triple.
    let Some(out_directory) = std::env::var_os("OUT_DIR").map(PathBuf::from) else {
        return (None, String::new());
    };

    // Step 2: Search upward from `out` for the nearest `build` folder. The
    // folder above it is the profile directory, and the folder above that is
    // the target root or the triple.
    let build_directory = out_directory
        .ancestors()
        .skip(1)
        .find(|ancestor| ancestor.file_name().is_some_and(|name| name == "build"));
    let profile_directory = build_directory.and_then(Path::parent);
    let target_root_directory = profile_directory.and_then(Path::parent);
    let profile_directory_name = profile_directory
        .and_then(Path::file_name)
        .map(|name| name.to_string_lossy().into_owned());

    // Step 3: Treat the folder above the profile directory as the target
    // triple only when its name contains a hyphen. Every rustc target triple
    // has at least one (`x86_64-pc-windows-msvc`, `aarch64-apple-darwin`,
    // `wasm32-unknown-unknown`), and the workspace's `target` folder has none.
    // A `CARGO_TARGET_DIR` whose own folder name contains a hyphen would be
    // mistaken for a triple; the editor and host builds in this repository do
    // not set it.
    let target_triple = target_root_directory
        .and_then(Path::file_name)
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| name.contains('-'))
        .unwrap_or_default();
    (profile_directory_name, target_triple)
}
