//! Chooses the display wiring this project is compiled with.
//!
//! # Responsibilities
//!
//! - Read `PILL_EMBEDDED_BOARD`, the board folder the build was configured for,
//!   and turn it into the `cfg` the display module selects its pins and clock with.
//!
//! # Design
//!
//! A board is a folder under `modules/frontends/pill_embedded/res/board_configs/`
//! holding that board's SDK settings and partition layout, so its name is also
//! the one place that says how the display is wired. The same variable that chose those settings
//! therefore chooses the pins, and a board this project has no wiring for stops
//! the build instead of drawing through another board's pins.
//!
//! The variable is absent from a host build, which compiles the scene and no
//! display, so the default board's wiring is selected there and costs nothing.

// Standard library
use std::env;

/// The board this project draws on when the build names none.
const DEFAULT_BOARD: &str = "esp32_c6_devkitc_1_n8";

/// Every board whose display wiring this project carries, with the `cfg` it sets.
///
/// One entry per folder under `modules/frontends/pill_embedded/res/board_configs/`
/// that this project is wired for; the driver selects its pins and SPI clock by
/// these names. Adding a board means a folder, an entry here and a branch in the
/// driver's `take`. Two folders for the same hardware, such as the S3 XIAO with
/// and without PSRAM, share one `cfg` and so one branch.
const BOARD_WIRINGS: [(&str, &str); 4] = [
    (DEFAULT_BOARD, "board_devkit_c6"),
    ("xiao_esp32c6", "board_xiao_c6"),
    ("xiao_esp32s3", "board_xiao_s3"),
    ("xiao_esp32s3_psram", "board_xiao_s3"),
];

fn main() {
    println!("cargo:rerun-if-env-changed=PILL_EMBEDDED_BOARD");
    for (_, configuration) in BOARD_WIRINGS {
        println!("cargo::rustc-check-cfg=cfg({configuration})");
    }
    let board = env::var("PILL_EMBEDDED_BOARD").unwrap_or_default();
    let board = board.trim();
    let board = if board.is_empty() {
        DEFAULT_BOARD
    } else {
        board
    };
    let Some((_, configuration)) = BOARD_WIRINGS.iter().find(|(name, _)| *name == board) else {
        let known: Vec<&str> = BOARD_WIRINGS.iter().map(|(name, _)| *name).collect();
        panic!(
            "the cube has no display wiring for board '{board}'; it draws on {}",
            known.join(", ")
        );
    };
    println!("cargo:rustc-cfg={configuration}");
}
