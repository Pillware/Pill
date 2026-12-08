//! Chooses the display wiring this project is compiled with.
//!
//! # Responsibilities
//!
//! - Read `PILL_EMBEDDED_DEVICE_CONFIG`, the embedded device config folder the build was configured for,
//!   and turn it into the `cfg` the display module selects its pins and clock with.
//!
//! # Design
//!
//! An embedded device config is a folder under
//! `modules/frontends/pill_embedded/res/embedded_device_configs/` holding that
//! embedded device's SDK settings and partition layout, so its name is also
//! the one place that says
//! how the display is wired. The same variable that chose those settings therefore
//! chooses the pins, and an embedded device this project has no wiring for stops
//! the build instead of drawing through another embedded device's pins.
//!
//! The variable is absent from a host build, which compiles the scene and no
//! display, so the default embedded device's wiring is selected there and costs nothing.

// Standard library
use std::env;

/// The embedded device this project draws on when the build names none.
const DEFAULT_EMBEDDED_DEVICE_CONFIG: &str = "esp32_c6_devkitc_1_n8";

/// Every embedded device whose display wiring this project carries, with the `cfg` it sets.
///
/// One entry per folder under `modules/frontends/pill_embedded/res/embedded_device_configs/`
/// that this project is wired for; the driver selects its pins and SPI clock by
/// these names. Adding an embedded device config means a folder, an entry here and a branch in the
/// driver's `take`. Two folders for the same hardware, such as the S3 XIAO with
/// and without PSRAM, share one `cfg` and so one branch.
const EMBEDDED_DEVICE_WIRINGS: [(&str, &str); 4] = [
    (DEFAULT_EMBEDDED_DEVICE_CONFIG, "esp32_c6_devkit"),
    ("xiao_esp32c6", "esp32_c6_xiao"),
    ("xiao_esp32s3", "esp32_s3_xiao"),
    ("xiao_esp32s3_psram", "esp32_s3_xiao"),
];

fn main() {
    println!("cargo:rerun-if-env-changed=PILL_EMBEDDED_DEVICE_CONFIG");
    for (_, configuration) in EMBEDDED_DEVICE_WIRINGS {
        println!("cargo::rustc-check-cfg=cfg({configuration})");
    }
    let embedded_device = env::var("PILL_EMBEDDED_DEVICE_CONFIG").unwrap_or_default();
    let embedded_device = embedded_device.trim();
    let embedded_device = if embedded_device.is_empty() {
        DEFAULT_EMBEDDED_DEVICE_CONFIG
    } else {
        embedded_device
    };
    let Some((_, configuration)) = EMBEDDED_DEVICE_WIRINGS.iter().find(|(name, _)| *name == embedded_device) else {
        let known: Vec<&str> = EMBEDDED_DEVICE_WIRINGS.iter().map(|(name, _)| *name).collect();
        panic!(
            "the cube has no display wiring for embedded device '{embedded_device}'; it draws on {}",
            known.join(", ")
        );
    };
    println!("cargo:rustc-cfg={configuration}");
}
