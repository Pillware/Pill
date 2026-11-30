//! Chooses the panel wiring this project is compiled with.
//!
//! # Responsibilities
//!
//! - Read `PILL_EMBEDDED_BOARD`, the board folder the build was configured for,
//!   and turn it into the `cfg` the panel module selects its pins and clock with.
//!
//! # Design
//!
//! A board is a folder under `modules/frontends/pill_embedded/res/` holding that
//! board's SDK settings and partition layout, so its name is also the one place
//! that says how the panel is wired. The same variable that chose those settings
//! therefore chooses the pins, and a board this project has no wiring for stops
//! the build instead of drawing through another board's pins.
//!
//! The variable is absent from a host build, which compiles the scene and no
//! panel, so the default board's wiring is selected there and costs nothing.

// Standard library
use std::env;

/// The board this project draws on when the build names none.
const DEFAULT_BOARD: &str = "ESP32-C6-DevKitC-1-N8";

fn main() {
    println!("cargo:rerun-if-env-changed=PILL_EMBEDDED_BOARD");
    println!("cargo::rustc-check-cfg=cfg(board_xiao)");
    let board = env::var("PILL_EMBEDDED_BOARD").unwrap_or_default();
    match board.trim() {
        "" | DEFAULT_BOARD => {}
        "xiao_esp32c6" => println!("cargo:rustc-cfg=board_xiao"),
        other => panic!(
            "the cube has no panel wiring for board '{other}'; it draws on \
             {DEFAULT_BOARD} and xiao_esp32c6"
        ),
    }
}
