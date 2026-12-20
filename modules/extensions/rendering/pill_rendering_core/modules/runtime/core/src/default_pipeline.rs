//! # Responsibilities
//! - Builds the pipeline the engine draws with, and the one it uses when a game sets none.

// External crates
use pill_renderer_api::gpu::TextureFormat;
use pill_renderer_api::pipeline::Pipeline;

// Current crate
use crate::passes::*;
use crate::queries::{LampQuery, SceneQuery};

/// Light, up to far more than a display can show.
const LIGHT: TextureFormat = TextureFormat::Rg11b10Ufloat;

/// The picture a display can show, still linear, so its dark levels need more digits.
const PICTURE: TextureFormat = TextureFormat::Rgba16Float;

/// What [`engine_pipeline`] draws with. `None` leaves the pass out.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PipelineOptions {
    pub cluster: ClusterLightsSettings,
    pub sun_shadow: Option<SunShadowSettings>,
    pub depth_of_field: Option<DepthOfFieldSettings>,
    pub motion_blur: Option<MotionBlurSettings>,
    pub bloom: BloomSettings,
    pub tonemap: TonemapSettings,
    pub fxaa: Option<FxaaSettings>,
    pub lens: LensSettings,
}

impl Default for PipelineOptions {
    fn default() -> Self {
        Self {
            cluster: ClusterLightsSettings::default(),
            sun_shadow: Some(SunShadowSettings::default()),
            depth_of_field: None,
            motion_blur: None,
            bloom: BloomSettings::default(),
            tonemap: TonemapSettings::default(),
            fxaa: None,
            lens: LensSettings::default(),
        }
    }
}

/// The pipeline of a game that sets none.
pub fn default_pipeline() -> Pipeline {
    engine_pipeline(PipelineOptions::default())
}

/// What lights the scene, then meshes and sky, then the picture's way down to the surface.
pub fn engine_pipeline(options: PipelineOptions) -> Pipeline {
    let mut pipeline = Pipeline::new("default");
    let scene = pipeline.query(match options.motion_blur {
        Some(_) => SceneQuery::with_last_matrices(),
        None => SceneQuery::default(),
    });
    let lamps = pipeline.query(LampQuery::default());
    let clusters = ClusterLightsOutputs::add(&mut pipeline);
    let depth = pipeline.depth();
    let surface = pipeline.surface();
    let mut hdr = pipeline.target("hdr", LIGHT);
    let lit = pipeline.target("lit", LIGHT);
    let mut ldr = pipeline.target("ldr", PICTURE);

    pipeline.pass(ClusterLightsPass {
        inputs: ClusterLightsInputs { lamps },
        outputs: clusters,
        settings: options.cluster,
    });
    let sun_shadow = options.sun_shadow.map(|settings| {
        let outputs = SunShadowOutputs::add(&mut pipeline, &settings);
        pipeline.pass(SunShadowPass {
            inputs: SunShadowInputs { scene },
            outputs,
            settings,
        });
        outputs
    });
    pipeline.pass(OpaquePass {
        inputs: OpaqueInputs {
            scene,
            sun_shadow,
            lamps: Some(clusters),
        },
        outputs: OpaqueOutputs { color: hdr, depth },
    });
    pipeline.pass(SkyPass {
        inputs: SkyInputs { depth },
        outputs: SkyOutputs { color: hdr },
    });
    if let Some(settings) = options.depth_of_field {
        let focused = pipeline.target("focused", LIGHT);
        pipeline.pass(DepthOfFieldPass {
            inputs: DepthOfFieldInputs { color: hdr, depth },
            outputs: DepthOfFieldOutputs { focused },
            settings,
        });
        hdr = focused;
    }
    if let Some(settings) = options.motion_blur {
        let motion = pipeline.target("motion", TextureFormat::Rg16Float);
        let blurred = pipeline.target("blurred", LIGHT);
        pipeline.pass(MotionPass {
            inputs: MotionInputs { scene, depth },
            outputs: MotionOutputs { motion },
        });
        pipeline.pass(MotionBlurPass {
            inputs: MotionBlurInputs {
                color: hdr,
                motion,
                depth,
            },
            outputs: MotionBlurOutputs { blurred },
            settings,
        });
        hdr = blurred;
    }
    pipeline.pass(BloomPass {
        inputs: BloomInputs { hdr },
        outputs: BloomOutputs { lit },
        settings: options.bloom,
    });
    pipeline.pass(TonemapPass {
        inputs: TonemapInputs { lit },
        outputs: TonemapOutputs { ldr },
        settings: options.tonemap,
    });
    if let Some(settings) = options.fxaa {
        let smooth = pipeline.target("smooth", PICTURE);
        pipeline.pass(FxaaPass {
            inputs: FxaaInputs { ldr },
            outputs: FxaaOutputs { smooth },
            settings,
        });
        ldr = smooth;
    }
    pipeline.pass(LensPass {
        inputs: LensInputs { ldr },
        outputs: LensOutputs { color: surface },
        settings: options.lens,
    });
    pipeline
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_option_leaves_a_valid_pipeline() {
        let everything_off = PipelineOptions {
            sun_shadow: None,
            ..Default::default()
        };
        let everything_on = PipelineOptions {
            depth_of_field: Some(DepthOfFieldSettings::default()),
            motion_blur: Some(MotionBlurSettings::default()),
            fxaa: Some(FxaaSettings::default()),
            ..Default::default()
        };
        for options in [PipelineOptions::default(), everything_off, everything_on] {
            let pipeline = engine_pipeline(options);
            pipeline
                .check()
                .unwrap_or_else(|error| panic!("{options:?}: {error}"));
        }
    }
}
