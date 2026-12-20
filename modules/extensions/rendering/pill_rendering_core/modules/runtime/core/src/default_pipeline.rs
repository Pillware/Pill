//! # Responsibilities
//! - Builds the pipeline the engine draws with when a game sets none.

// External crates
use pill_renderer_api::gpu::{BufferUsage, TextureFormat};
use pill_renderer_api::pipeline::Pipeline;

// Current crate
use crate::passes::*;
use crate::queries::{LampQuery, SceneQuery};

/// What the passes hand to each other. Values above 1 are light a display cannot show.
const LIGHT: TextureFormat = TextureFormat::Rgba16Float;

/// The sun's shadow map: its format, and how many texels it has along each side.
const SHADOW: TextureFormat = TextureFormat::Depth16Unorm;
const SHADOW_SIZE: u32 = 2048;

/// The sun's shadow, then meshes and sky into `hdr`, then bloom, tonemap and lens down to the surface.
pub fn default_pipeline() -> Pipeline {
    let mut pipeline = Pipeline::new("default");
    let scene = pipeline.query(SceneQuery::default());
    let lamps = pipeline.query(LampQuery::default());
    let clusters = ClusterLightsOutputs::add(&mut pipeline);
    let depth = pipeline.depth();
    let surface = pipeline.surface();
    let hdr = pipeline.target("hdr", LIGHT);
    let lit = pipeline.target("lit", LIGHT);
    let ldr = pipeline.target("ldr", LIGHT);

    let sun_shadow = SunShadowOutputs {
        map: pipeline.fixed_target("sun_shadow", SHADOW, (SHADOW_SIZE, SHADOW_SIZE)),
        values: pipeline.fixed_buffer(
            "sun_shadow_values",
            SUN_SHADOW_VALUES_SIZE,
            BufferUsage::Uniform,
        ),
    };

    pipeline.pass(ClusterLightsPass {
        inputs: ClusterLightsInputs { lamps },
        outputs: clusters,
        settings: ClusterLightsSettings::default(),
    });
    pipeline.pass(SunShadowPass {
        inputs: SunShadowInputs { scene },
        outputs: sun_shadow,
        settings: SunShadowSettings::default(),
    });
    pipeline.pass(OpaquePass {
        inputs: OpaqueInputs {
            scene,
            sun_shadow: Some(sun_shadow),
            lamps: Some(clusters),
        },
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
