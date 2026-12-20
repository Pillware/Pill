//! # Responsibilities
//! - Builds the pipeline the engine draws with, and the one it uses when a game sets none.

// External crates
use pill_renderer_api::gpu::TextureFormat;
use pill_renderer_api::pipeline::Pipeline;

// Current crate
use crate::passes::*;
use crate::queries::{AnimatedQuery, LampQuery, SceneQuery, TriangleQuery};

/// Light, up to far more than a display can show.
const LIGHT: TextureFormat = TextureFormat::Rg11b10Ufloat;

/// The picture a display can show, still linear, so its dark levels need more digits.
const PICTURE: TextureFormat = TextureFormat::Rgba16Float;

/// What [`engine_pipeline`] draws with. `None` leaves the pass out.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PipelineOptions {
    pub cluster: ClusterLightsSettings,
    pub sun_shadow: Option<SunShadowSettings>,
    pub lamp_shadows: Option<LampShadowSettings>,
    pub ambient_occlusion: Option<AmbientOcclusionSettings>,
    pub global_illumination: Option<GlobalIlluminationSettings>,
    /// Shows the probes of the global illumination.
    pub probe_view: bool,
    pub reflections: Option<ReflectionsSettings>,
    /// One part of the meshes' light in place of the whole.
    pub shading_view: Option<ShadingView>,
    pub depth_of_field: Option<DepthOfFieldSettings>,
    pub motion_blur: Option<MotionBlurSettings>,
    pub bloom: BloomSettings,
    pub exposure: Option<ExposureSettings>,
    pub tonemap: TonemapSettings,
    pub fxaa: Option<FxaaSettings>,
    pub sharpen: Option<SharpenSettings>,
    pub lens: LensSettings,
}

impl Default for PipelineOptions {
    fn default() -> Self {
        Self {
            cluster: ClusterLightsSettings::default(),
            sun_shadow: Some(SunShadowSettings::default()),
            lamp_shadows: Some(LampShadowSettings::default()),
            ambient_occlusion: None,
            global_illumination: None,
            probe_view: false,
            reflections: None,
            shading_view: None,
            depth_of_field: None,
            motion_blur: None,
            bloom: BloomSettings::default(),
            exposure: None,
            tonemap: TonemapSettings::default(),
            fxaa: None,
            sharpen: None,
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

    let animated = pipeline.query(AnimatedQuery::default());
    pipeline.pass(SkinningPass {
        inputs: SkinningInputs { animated },
    });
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
    let lamp_shadows = options.lamp_shadows.map(|settings| {
        let outputs = LampShadowOutputs::add(&mut pipeline, lamps, &settings);
        pipeline.pass(LampShadowPass {
            inputs: LampShadowInputs { scene },
            outputs,
            settings,
        });
        outputs
    });
    let reflections = options
        .reflections
        .filter(|_| options.shading_view.is_none());
    let reads_material = reflections.is_some() || options.global_illumination.is_some();
    let material = reads_material.then(|| SurfaceMaterial::add(&mut pipeline));
    if options.ambient_occlusion.is_some() || material.is_some() {
        pipeline.pass(SurfacePass {
            inputs: SurfaceInputs { scene },
            outputs: SurfaceOutputs { depth, material },
        });
    }
    let occlusion = options.ambient_occlusion.map(|settings| {
        let outputs = AmbientOcclusionOutputs::add(&mut pipeline);
        pipeline.pass(AmbientOcclusionPass {
            inputs: AmbientOcclusionInputs { depth },
            outputs,
            settings,
        });
        outputs
    });
    let global_illumination = match (options.global_illumination, material) {
        (Some(settings), Some(material)) => {
            let outputs = GlobalIlluminationOutputs::add(&mut pipeline, &settings);
            let triangles = pipeline.query(TriangleQuery::default());
            pipeline.pass(GlobalIlluminationPass {
                inputs: GlobalIlluminationInputs {
                    triangles,
                    lamps,
                    lamp_buffers: clusters,
                    depth,
                    normal: material.normal_and_roughness,
                },
                outputs,
                settings,
            });
            Some(outputs)
        }
        _ => None,
    };
    let light = SceneLight {
        sun_shadow,
        lamps: Some(clusters),
        lamp_shadows,
    };
    let inputs = OpaqueInputs {
        scene,
        light,
        occlusion,
        global_illumination,
        reflections_follow: reflections.is_some(),
    };
    let outputs = OpaqueOutputs { color: hdr, depth };
    match options.shading_view {
        None => {
            pipeline.pass(OpaquePass { inputs, outputs });
        }
        Some(settings) => {
            pipeline.pass(ShadingViewPass {
                inputs,
                outputs,
                settings,
            });
        }
    }
    pipeline.pass(SkyPass {
        inputs: SkyInputs { depth },
        outputs: SkyOutputs { color: hdr },
    });
    if let (Some(settings), Some(material)) = (reflections, material) {
        let mirrored = pipeline.target("mirrored", LIGHT);
        pipeline.pass(ReflectionsPass {
            inputs: ReflectionsInputs {
                color: hdr,
                depth,
                material,
            },
            outputs: ReflectionsOutputs { color: mirrored },
            settings,
        });
        hdr = mirrored;
    }
    let shows_a_part =
        options.shading_view.is_some() || reflections.is_some_and(|settings| settings.is_alone);
    if !shows_a_part {
        pipeline.pass(TranslucentPass {
            inputs: TranslucentInputs { scene, light },
            outputs: TranslucentOutputs { color: hdr, depth },
        });
    }
    if let (true, Some(global_illumination)) = (options.probe_view, global_illumination) {
        pipeline.pass(ProbeViewPass {
            inputs: ProbeViewInputs {
                probes: global_illumination.probes,
                depth,
            },
            outputs: ProbeViewOutputs { color: hdr },
        });
    }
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
    let shows_light = options.shading_view.is_none_or(ShadingView::is_light);
    let exposure = options.exposure.filter(|_| shows_light).map(|settings| {
        let outputs = ExposureOutputs::add(&mut pipeline);
        pipeline.pass(ExposurePass {
            inputs: ExposureInputs { lit },
            outputs,
            settings,
        });
        outputs
    });
    pipeline.pass(TonemapPass {
        inputs: TonemapInputs { lit, exposure },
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
    if let Some(settings) = options.sharpen {
        let sharp = pipeline.target("sharp", PICTURE);
        pipeline.pass(SharpenPass {
            inputs: SharpenInputs { ldr },
            outputs: SharpenOutputs { sharp },
            settings,
        });
        ldr = sharp;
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
            lamp_shadows: None,
            ..Default::default()
        };
        let everything_on = PipelineOptions {
            ambient_occlusion: Some(AmbientOcclusionSettings::default()),
            global_illumination: Some(GlobalIlluminationSettings::default()),
            probe_view: true,
            reflections: Some(ReflectionsSettings::default()),
            depth_of_field: Some(DepthOfFieldSettings::default()),
            motion_blur: Some(MotionBlurSettings::default()),
            exposure: Some(ExposureSettings::default()),
            fxaa: Some(FxaaSettings::default()),
            sharpen: Some(SharpenSettings::default()),
            ..Default::default()
        };
        let view = PipelineOptions {
            shading_view: Some(ShadingView::Bounced),
            ..everything_on
        };
        for options in [
            PipelineOptions::default(),
            everything_off,
            everything_on,
            view,
        ] {
            let pipeline = engine_pipeline(options);
            pipeline
                .check()
                .unwrap_or_else(|error| panic!("{options:?}: {error}"));
        }
    }
}
