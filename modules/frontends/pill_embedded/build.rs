//! The crate's build script: passes on the ESP-IDF link arguments, and stops a
//! build whose SDK feature and target do not match.
//!
//! # Responsibilities
//!
//! - Stop the build when the `espidf` feature is on but the target is not an
//!   ESP-IDF target, or when the target is an ESP-IDF target but the feature is
//!   off. The error message names both.
//! - When the two agree, pass on the link arguments `esp-idf-sys` published.
//!
//! # Design
//!
//! A build script runs on the host machine, so `cfg!` here describes the host,
//! not the board. The target and the feature are read from the environment
//! variables cargo sets instead. The crate has one binary per SDK, and this
//! check is what keeps `--features espidf` off a build that is not for an
//! ESP-IDF target.
//
// REQUIREMENTS
//   The espup `esp` Rust toolchain and an exported ESP-IDF 5.1.3 (see
//   `examples/cube_esp32/README.md`). Cargo runs this file as the crate's build
//   script.
//
// DESCRIPTION
//   Checks the target and the SDK feature against each other, then passes on
//   the link arguments the `espidf` binary needs.
//
// USAGE
//   Run by cargo. Build the crate through `devops/ci_cd/build_shipping.py`
//   with an embedded `--target`, which picks the package and the feature.
//
// EXAMPLE USAGE
//   python devops/ci_cd/build_shipping.py --project examples/cube_esp32/cube_esp32_rust --target c6
//
// --- SCRIPT ---

fn main() {
    // Step 1: read the target and the SDK feature from cargo's environment.
    let target_triple = std::env::var("TARGET").unwrap_or_default();
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let espidf_feature_enabled = std::env::var_os("CARGO_FEATURE_ESPIDF").is_some();
    // Step 2: stop the build when the feature and the target disagree.
    if espidf_feature_enabled && target_os != "espidf" {
        panic!(
            "pill_embedded was built for `{target_triple}` with the `espidf` feature: this SDK \
             needs an `*-esp-espidf` target. Build it with `--target riscv32imac-esp-espidf`."
        );
    }
    if !espidf_feature_enabled && target_os == "espidf" {
        panic!(
            "pill_embedded was built for `{target_triple}` without an SDK feature: on an ESP-IDF \
             target the runtime supplies the entry point. Build it with \
             `--no-default-features --features espidf`."
        );
    }
    // Step 3: pass on the link arguments. `embuild` is an optional build
    // dependency that only exists with the `espidf` feature, so the call also
    // needs the `#[cfg]`, not just the `if`.
    #[cfg(feature = "espidf")]
    if espidf_feature_enabled {
        // Hand cargo the link arguments `esp-idf-sys` published. The binary's
        // link needs them to find the ESP-IDF libraries.
        embuild::espidf::sysenv::output();
    }
}
