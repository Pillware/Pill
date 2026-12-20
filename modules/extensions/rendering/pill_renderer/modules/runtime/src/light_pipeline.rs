//! # Responsibilities
//! - Builds what is drawn before the picture: G-buffer, traced light, and a view of either.

// External crates
use pill_renderer_api::editor::GBufferDebugView;
use pill_renderer_api::pass::PixelBuffer;
use pill_renderer_api::pipeline::{PassHandle, Pipeline};
use pill_renderer_api::{GBufferChannel, RenderFrame, Role, SurfaceId};

// Current crate
use crate::error::Result;
use crate::passes::{GBufferPass, GBufferTargets, GBufferViewPass, Shown};
use crate::providers::{ray_tracing, ProviderHost};
use crate::queries::TracedSceneQuery;
use crate::renderer::SharedGpuState;

/// The kinds of light a frame traces.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TracedRoles {
    pub(crate) shadow: bool,
    pub(crate) reflection: bool,
    pub(crate) indirect: bool,
}

impl TracedRoles {
    /// Those the game asks for, when the device can trace.
    pub(crate) fn wanted(providers: &ProviderHost, frame: &RenderFrame) -> Self {
        if !providers.provider_runs(ray_tracing::PROVIDER_NAME) {
            return Self::default();
        }
        let is_wanted = |role: Role| frame.provider_toggles.resolves(role.name(), true);
        Self {
            shadow: is_wanted(Role::ShadowVisibility),
            reflection: is_wanted(Role::ReflectionColour),
            indirect: is_wanted(Role::IndirectDiffuse),
        }
    }

    /// Whether any kind of light is traced.
    pub(crate) fn any(self) -> bool {
        self.shadow || self.reflection || self.indirect
    }
}

/// Which of its passes a frame needs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct LightOptions {
    pub(crate) roles: TracedRoles,
    pub(crate) view: Option<GBufferDebugView>,
    pub(crate) forces_prepass: bool,
}

impl LightOptions {
    pub(crate) fn any(&self) -> bool {
        self.roles.any() || self.view.is_some() || self.forces_prepass
    }

    /// Whether the surface needs the pipeline. A view alone concerns only the editor's surfaces.
    pub(crate) fn concern(&self, frame: &RenderFrame, surface: SurfaceId) -> bool {
        self.roles.any() || self.forces_prepass || frame.gbuffer_view_on(surface).is_some()
    }
}

/// The traced buffers a view can show.
#[derive(Default)]
struct TracedLight {
    shadow: Option<PixelBuffer>,
    indirect: Option<PixelBuffer>,
    reflection: Option<PixelBuffer>,
    lengths: Option<PixelBuffer>,
}

/// The pipeline, and everything its last pass, the view, can show.
pub(crate) struct LightPipeline {
    pub(crate) pipeline: Pipeline,
    gbuffer: GBufferTargets,
    traced: TracedLight,
    view: Option<PassHandle<GBufferViewPass>>,
}

impl LightPipeline {
    /// Shows this channel or buffer from now on. Without one the last view stays, and draws
    /// nothing while the frame asks for none.
    pub(crate) fn show(&mut self, view: Option<GBufferDebugView>) {
        let Some(view) = view else {
            return;
        };
        let pass = GBufferViewPass {
            view,
            shown: self.shown(view),
            surface: self.pipeline.surface(),
        };
        match self.view {
            Some(handle) => self.pipeline.edit(handle, |shown| *shown = pass),
            None => self.view = Some(self.pipeline.pass(pass)),
        }
    }

    fn shown(&self, view: GBufferDebugView) -> Shown {
        match view {
            GBufferDebugView::Shadow => Shown::Values(self.traced.shadow),
            GBufferDebugView::Reflection => Shown::Values(self.traced.reflection),
            GBufferDebugView::History => Shown::Values(self.traced.lengths),
            view => match view.channel() {
                Some(GBufferChannel::Depth) => Shown::Channel(self.gbuffer.depth),
                Some(GBufferChannel::Normals) => Shown::Channel(self.gbuffer.normals),
                Some(GBufferChannel::Motion) => Shown::Channel(self.gbuffer.motion),
                Some(GBufferChannel::Instance) => Shown::Channel(self.gbuffer.instance),
                None => Shown::Values(self.traced.indirect),
            },
        }
    }
}

/// `traced_before` are the signals of the pipeline this one replaces.
pub(crate) fn light_pipeline(
    gpu: &SharedGpuState,
    options: LightOptions,
    traced_before: TracedRoles,
) -> Result<LightPipeline> {
    let mut pipeline = Pipeline::new("light");
    let scene = pipeline.query(TracedSceneQuery {
        builds_structures: options.roles.any(),
        ..Default::default()
    });
    let gbuffer = GBufferTargets::add(&mut pipeline);
    pipeline.pass(GBufferPass::new(gpu, scene, gbuffer)?);
    #[cfg(ray_tracing_enabled)]
    let traced = if options.roles.any() {
        let follows_switch = traced_before.any();
        traced_light(
            &mut pipeline,
            gpu,
            scene,
            gbuffer,
            options.roles,
            follows_switch,
        )
    } else {
        TracedLight::default()
    };
    #[cfg(not(ray_tracing_enabled))]
    let (traced, _) = (TracedLight::default(), traced_before);
    let mut light = LightPipeline {
        pipeline,
        gbuffer,
        traced,
        view: None,
    };
    light.show(options.view);
    Ok(light)
}

/// Traces each signal that is on, blends it with its earlier frames and smooths it.
#[cfg(ray_tracing_enabled)]
fn traced_light(
    pipeline: &mut Pipeline,
    gpu: &SharedGpuState,
    scene: pill_renderer_api::pass::QueryHandle<TracedSceneQuery>,
    drawn: GBufferTargets,
    roles: TracedRoles,
    follows_switch: bool,
) -> TracedLight {
    use crate::providers::ray_tracing::filter_pass::FilterPass;
    use crate::providers::ray_tracing::gbuffer::{GBufferPackPass, PackedGBuffer};
    use crate::providers::ray_tracing::temporal_pass::{
        DenoisedSignal, SignalKind, TemporalPass, HISTORY_BYTES_PER_PIXEL, LENGTHS_BYTES_PER_PIXEL,
    };
    use crate::providers::ray_tracing::{indirect_pass, reflection_pass, shadow_pass};

    let gbuffer = PackedGBuffer::add(pipeline);
    pipeline.pass(GBufferPackPass {
        scene,
        drawn,
        packed: gbuffer,
    });
    let mut signals = Vec::with_capacity(3);
    let mut denoised = |pipeline: &mut Pipeline, kind, raw, history| {
        let history = pipeline.history_buffer(history, HISTORY_BYTES_PER_PIXEL);
        signals.push(DenoisedSignal { kind, raw, history });
        raw
    };
    let shadow = roles.shadow.then(|| {
        let mask = pipeline.pixel_buffer("role.shadow_visibility", shadow_pass::BYTES_PER_PIXEL);
        pipeline.pass(shadow_pass::ShadowPass {
            scene,
            gbuffer,
            mask,
        });
        denoised(pipeline, SignalKind::Shadow, mask, "traced.shadow_history")
    });
    let indirect = roles.indirect.then(|| {
        let light = pipeline.pixel_buffer("role.indirect_diffuse", indirect_pass::BYTES_PER_PIXEL);
        pipeline.pass(indirect_pass::IndirectPass {
            scene,
            gbuffer,
            light,
        });
        denoised(
            pipeline,
            SignalKind::Indirect,
            light,
            "traced.indirect_history",
        )
    });
    let reflection = roles.reflection.then(|| {
        let color =
            pipeline.pixel_buffer("role.reflection_colour", reflection_pass::BYTES_PER_PIXEL);
        pipeline.pass(reflection_pass::ReflectionPass {
            scene,
            gbuffer,
            color,
        });
        denoised(
            pipeline,
            SignalKind::Reflection,
            color,
            "traced.reflection_history",
        )
    });
    let lengths = pipeline.history_buffer("traced.history_lengths", LENGTHS_BYTES_PER_PIXEL);
    let device = &gpu.device;
    pipeline.pass(TemporalPass::new(
        device,
        gbuffer,
        signals.clone(),
        lengths,
        follows_switch,
    ));
    pipeline.pass(FilterPass::new(device, gbuffer, signals, lengths));
    TracedLight {
        shadow,
        indirect,
        reflection,
        lengths: Some(lengths),
    }
}
