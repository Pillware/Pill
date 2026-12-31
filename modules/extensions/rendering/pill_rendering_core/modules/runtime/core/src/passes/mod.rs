//! # Responsibilities
//! - Holds the engine's passes, one per file with its inputs, outputs, settings, shaders and drawing.

mod bloom;
mod file;
mod lens;
mod opaque;
mod sky;
mod tonemap;

pub use bloom::{BloomInputs, BloomOutputs, BloomPass, BloomSettings};
pub use file::{file_passes_of, files_draw_opaque, FilePasses};
pub use lens::{grain_tile, LensInputs, LensOutputs, LensPass, LensSettings, GRAIN_TILE_SIZE};
pub use opaque::{OpaqueInputs, OpaqueOutputs, OpaquePass};
pub use sky::{SkyInputs, SkyOutputs, SkyPass};
pub use tonemap::{TonemapInputs, TonemapOutputs, TonemapPass, TonemapSettings};

/// A number as a shader holds it: each value of group 2 takes a whole `float4`.
fn value(number: f32) -> [f32; 4] {
    [number, 0.0, 0.0, 0.0]
}
