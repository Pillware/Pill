//! Stage the toolchain's standard-library dylib next to the built executable.
//!
//! # Responsibilities
//!
//! - Stage the std dylib through the shared `frontends/build_support` staging
//!   code, for a development build only.
//! - Refuse a non-debug build that enables `development`.
//! - Leave a staging failure as a `cargo:warning`, so the build still finishes.
//!
//! # Design
//!
//! A debug build from this workspace links with `-C prefer-dynamic` (set in
//! `modules/.cargo/config.toml`), so this executable imports the toolchain's
//! std dylib when the process starts: `std-<hash>.dll`, or `libstd-<hash>.so`
//! on Linux. That file sits in the toolchain's `lib/rustlib/<host>/lib`
//! directory, which no loader searches, so a copy is staged beside the
//! executable. Without it Windows fails the start with `STATUS_DLL_NOT_FOUND`;
//! on Unix the `$ORIGIN` run path finds the staged copy. A cross build stages
//! nothing, because the executable then imports the target toolchain's dylib.
//! A shipping build stages nothing either: it links the standard library into
//! the executable, so a staged copy would only be an unused file beside it.
//!
//! Only `debug` may carry `development`: every release profile is a shipping
//! build, which links the standard library into the binary. A dev-lineage
//! profile with another name, such as `development-optimized`, is refused here
//! as well. The binary itself refuses a build that selects neither mode or
//! both.

// The shared staging code, which `pill_editor`'s build script also includes.
#[path = "../build_support/stage_std_dylib.rs"]
mod stage_std_dylib;

fn main() {
    // Step 1: refuse `development` in any profile except `debug`. The check
    // lives here because the binary cannot see the profile. Cargo passes the
    // profile as `PROFILE` and each enabled feature as `CARGO_FEATURE_*`.
    let cargo_profile = std::env::var("PROFILE").unwrap_or_default();
    let development_enabled = std::env::var_os("CARGO_FEATURE_DEVELOPMENT").is_some();
    if cargo_profile != "debug" && development_enabled {
        panic!(
            "pill_standalone cannot be built with `development` in the `{cargo_profile}` profile: \
             a release-lineage build is always the shipping mode. Build it as \
             `--no-default-features --features shipping`."
        );
    }

    // Step 2: copy the toolchain's std dylib next to the built executable,
    // which only a development build imports.
    if development_enabled {
        stage_std_dylib::stage();
    }
}
