//! The crate's build script: stops a build whose SDK feature and target do not
//! match, and passes on the ESP-IDF link arguments.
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
//! A build script is compiled and run on the host machine, so a `target_os`
//! check inside it describes the host, not the embedded device. This file reads the
//! target and the SDK feature from the environment variables cargo sets for
//! build scripts instead. The crate has one binary per SDK, so a build that
//! names the wrong SDK fails here, before anything is linked.
//
// REQUIREMENTS
//   The espup `esp` Rust toolchain and an exported ESP-IDF 5.1.3 (see
//   `examples/cube_esp32/README.md`). Cargo runs this file as the crate's build
//   script.
//
// USAGE
//   Run by cargo. Build the crate through `python devops/tools/pill.py build`
//   with an embedded device `--build-target`, which picks the package and the feature:
//
//   python devops/tools/pill.py build examples/cube_esp32/cube_esp32_rust --build-target embedded_device.esp32_c6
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
    // Step 3: pass on the link arguments `esp-idf-sys` published, so the link
    // step finds the ESP-IDF libraries. `embuild` is an optional dependency
    // that only the `espidf` feature turns on, so this call is compiled only
    // into a build that has that feature.
    #[cfg(feature = "espidf")]
    embuild::espidf::sysenv::output();
}
