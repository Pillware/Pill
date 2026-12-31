//! # Responsibilities
//! - Builds this project's own pipeline from the engine's passes and its own.

// External crates
use pill_engine::{pipeline, AssetManager};
use pill_renderer_api::gpu::TextureFormat;
use pill_renderer_api::pipeline::Pipeline;
use pill_rendering_core::passes::*;
use pill_rendering_core::queries::SceneQuery;

// Current crate
use crate::inset_pass::{InsetInputs, InsetOutputs, InsetPass, InsetSettings};
use crate::nearest_balls::NearestBalls;
use crate::raycast_pass::{RaycastInputs, RaycastOutputs, RaycastPass};

/// Set to anything to draw with [`game_pipeline`] instead of `pipelines/main.pipeline`.
pub const GAME_PIPELINE_VARIABLE: &str = "PILL_NATIVE_GAME_PIPELINE";

/// The engine's meshes, sky and tonemap, then the balls ray cast on the CPU in a corner.
#[pipeline]
pub fn game_pipeline(_assets: &AssetManager) -> Pipeline {
    let mut pipeline = Pipeline::new("native");
    let scene = pipeline.shared_query::<SceneQuery>();
    let balls = pipeline.query(NearestBalls::default());
    let depth = pipeline.depth();
    let surface = pipeline.surface();
    let hdr = pipeline.target("hdr", TextureFormat::Rgba16Float);
    let raycast = pipeline.scaled_target("raycast", TextureFormat::Rgba8UnormSrgb, 4);

    pipeline.pass(OpaquePass {
        inputs: OpaqueInputs { scene },
        outputs: OpaqueOutputs { color: hdr, depth },
    });
    pipeline.pass(SkyPass {
        inputs: SkyInputs { depth },
        outputs: SkyOutputs { color: hdr },
    });
    pipeline.pass(TonemapPass {
        inputs: TonemapInputs { lit: hdr },
        outputs: TonemapOutputs { ldr: surface },
        settings: TonemapSettings::default(),
    });
    pipeline.pass(RaycastPass {
        inputs: RaycastInputs { balls },
        outputs: RaycastOutputs { picture: raycast },
    });
    pipeline.pass(InsetPass {
        inputs: InsetInputs { picture: raycast },
        outputs: InsetOutputs { color: surface },
        settings: InsetSettings::default(),
    });
    pipeline
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pass_reads_only_what_one_before_it_wrote() {
        let assets = AssetManager::new();
        game_pipeline(&assets).check().expect("a valid pipeline");
    }
}
