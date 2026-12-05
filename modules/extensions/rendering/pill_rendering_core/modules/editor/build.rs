//! This crate's build script: it writes the list of functions the host can
//! hot-patch in this crate.
//!
//! # Responsibilities
//!
//! - Write the crate's function list into `$OUT_DIR/function_inventory.rs`, so
//!   an edit to any of this editor part's functions patches in place instead of
//!   reloading the module. The crate root includes that file. A debug build
//!   fills it. Above `opt-level = 0` it is written empty, so nothing can be
//!   patched.
//! - Leave the scan to `pill_hot_scan`, the one implementation the host runs
//!   too, so the two lists always agree.
//!
//! Cargo runs this script before the crate compiles. Build the crate with
//! `cargo build -p pill_rendering_core_editor`.

fn main() {
    pill_hot_scan::generate_function_inventory();
}
