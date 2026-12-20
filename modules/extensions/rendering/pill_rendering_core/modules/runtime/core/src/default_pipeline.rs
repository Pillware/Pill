//! # Responsibilities
//! - Builds the pipeline the engine draws with when a game sets none.

// External crates
use pill_renderer_api::gpu::TextureFormat;
use pill_renderer_api::pipeline::Pipeline;

// Current crate
use crate::passes::*;
use crate::queries::SceneQuery;

/// What the passes hand to each other. Values above 1 are light a display cannot show.
const LIGHT: TextureFormat = TextureFormat::Rgba16Float;

/// Meshes and sky into `hdr`, then bloom, tonemap and lens down to the surface.
pub fn default_pipeline() -> Pipeline {
    let mut pipeline = Pipeline::new("default");
    let scene = pipeline.query(SceneQuery::default());
    let depth = pipeline.depth();
    let surface = pipeline.surface();
    let hdr = pipeline.target("hdr", LIGHT);
    let lit = pipeline.target("lit", LIGHT);
    let ldr = pipeline.target("ldr", LIGHT);

    pipeline.pass(OpaquePass {
        inputs: OpaqueInputs { scene },
        outputs: OpaqueOutputs { color: hdr, depth },
    });
    pipeline.pass(SkyPass {
        inputs: SkyInputs { depth },
        outputs: SkyOutputs { color: hdr },
    });
    pipeline.pass(BloomPass {
        inputs: BloomInputs { hdr },
        outputs: BloomOutputs { lit },
        settings: BloomSettings::default(),
    });
    pipeline.pass(TonemapPass {
        inputs: TonemapInputs { lit },
        outputs: TonemapOutputs { ldr },
        settings: TonemapSettings::default(),
    });
    pipeline.pass(LensPass {
        inputs: LensInputs { ldr },
        outputs: LensOutputs { color: surface },
        settings: LensSettings::default(),
    });
    pipeline
}
