//! The renderer's frame system. It gathers what the world holds and hands it to
//! `pill_rendering_core`, which builds the frame.
//!
//! # Responsibilities
//!
//! - Declare the post-update `rendering` system and register it under the
//!   renderer's own owner, because a renderer declares its own systems.
//! - Read every resource and query the frame needs, turn each into a plain
//!   value, and call [`pill_rendering_core::frame::update_frame`].
//! - Ask the UI producer for its textures again the first time this renderer
//!   image finds a UI slot, because a rebuilt painter starts empty while the
//!   producer outlives it.
//!
//! # Design
//!
//! Nothing here decides what the frame contains. `pill_rendering_core` resolves
//! the rendering chain, picks the camera, builds the instances and keeps the clocks,
//! and every renderer shares it. This module is the half that knows about
//! *this* world: which resources exist, and how a query hands its rows over.
//!
//! [`RenderFrame`], [`RenderInstance`] and [`ResolvedPass`] are plain data from
//! `pill_renderer_api`, re-exported here.

/// The per-instance transform the drawer uploads for the vertex shader.
pub mod instance;

/// One queued draw per frame instance, and the sort key that puts draws
/// sharing a shader, material and mesh next to each other.
pub mod render_queue;

// Standard library
use std::sync::atomic::{AtomicBool, Ordering};

// External crates
use pill_core::telemetry::telemetry_target;
use pill_core::warn;
use pill_engine::{system, AssetManager, Entity, Handle, Query, Res, ResMut, SystemError};
pub use pill_renderer_api::frame::{
    CullMode, PassKind, PassTarget, RenderFrame, RenderInstance, ResolvedPass,
};
use pill_rendering::{Material, MaterialParameter, PostProcessProfile, Texture};
use pill_rendering_shaders::pipelines::sky;

// Current crate
use crate::{
    components::{
        AmbientLightComponent, CameraComponent, DirectionalLightComponent, FogColor, FogComponent,
        MeshRendererComponent, PostProcessingComponent, SkyComponent, TransformComponent,
    },
    resources::RenderingManager,
};

// =============================================================================
// Constants
// =============================================================================

/// Whether this renderer image has already asked the UI producer to send its
/// textures again.
///
/// A reload gives the module a fresh image with fresh statics, so the flag
/// answers "has this image asked yet?". It starts false, so the first frame
/// that finds a UI slot asks for every texture again.
static UI_TEXTURES_RESEND_REQUESTED: AtomicBool = AtomicBool::new(false);

/// The sky decision this image last reported, so a sky the rendering chain cannot draw
/// costs one log line per change instead of one per frame.
///
/// It is module state and not a frame field: the decision is about the world the
/// last frame read, and a reload gives the image a fresh static, which reports
/// the state it finds again.
static REPORTED_SKY_DECISION: std::sync::Mutex<Option<SkyDecision>> = std::sync::Mutex::new(None);

/// Whether this image has already said that a scene declares more than one sky.
static SEVERAL_SKIES_REPORTED: AtomicBool = AtomicBool::new(false);

/// Whether this image has already said that a scene declares more than one
/// post-processing profile.
static SEVERAL_POST_PROCESSING_REPORTED: AtomicBool = AtomicBool::new(false);

// =============================================================================
// Types
// =============================================================================

/// What the frame does with the sky the world declares, and why.
///
/// The pass and the material are two assets that have to agree: the pass is
/// built for one shader's pipeline, and the scene's material names the shader it
/// is drawn through. Only the frame sees both, so this is where the agreement is
/// checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SkyDecision {
    /// The scene names no sky, so nothing is expected of the rendering chain.
    Undeclared,
    /// The rendering chain's first sky pass draws the scene's material.
    Drawn { material: Handle<Material> },
    /// The rendering chain runs no sky pass.
    NoPass,
    /// The rendering chain holds a sky pass, and it is switched off.
    PassSwitchedOff,
    /// The pass and the material do not name the same shader.
    ShaderMismatch,
    /// The material the scene names, or the shader it names, does not resolve.
    MaterialUnusable,
    /// The material binds no panorama the store holds.
    NoPanorama,
}

/// Returns the post-processing profile the scene declares, and how many
/// components declared one.
///
/// The profile on the lowest entity id wins, so which look a scene draws does
/// not depend on storage order. The count lets the caller report a scene that
/// declares more than one.
fn declared_profile(
    components: impl Iterator<Item = (u64, PostProcessingComponent)>,
) -> (Option<Handle<PostProcessProfile>>, usize) {
    let mut declared: Vec<(u64, Handle<PostProcessProfile>)> = components
        .map(|(entity_id, post_processing)| (entity_id, post_processing.profile))
        .collect();
    declared.sort_unstable_by_key(|(entity_id, _)| *entity_id);
    let count = declared.len();
    (declared.first().map(|(_, profile)| *profile), count)
}

/// Decides what the frame does with the sky the scene declares.
///
/// The material is the sky's value; the rendering chain's pass says which shader the rendering chain
/// is willing to draw it through. A pass that names another shader cannot draw
/// this material, and a material with no panorama has nothing to draw, so both
/// are refused rather than drawn wrongly.
fn decide_sky(
    assets: &AssetManager,
    declared_sky_material: Option<Handle<Material>>,
    rendering_chain_sky: &pill_rendering_core::frame::RenderingChainSky,
) -> SkyDecision {
    let Some(material_handle) = declared_sky_material else {
        return SkyDecision::Undeclared;
    };
    let Some(material) = assets.get(material_handle) else {
        return SkyDecision::MaterialUnusable;
    };
    if material.shader == Handle::INVALID {
        return SkyDecision::MaterialUnusable;
    }
    let pass_shader = match rendering_chain_sky {
        pill_rendering_core::frame::RenderingChainSky::None => return SkyDecision::NoPass,
        pill_rendering_core::frame::RenderingChainSky::SwitchedOff { .. } => {
            return SkyDecision::PassSwitchedOff;
        }
        pill_rendering_core::frame::RenderingChainSky::Pass { shader, .. } => *shader,
    };
    let Some(pass_shader) = pass_shader else {
        return SkyDecision::ShaderMismatch;
    };
    if pill_rendering_core::frame::frame_asset_key(pass_shader)
        != pill_rendering_core::frame::frame_asset_key(material.shader)
    {
        return SkyDecision::ShaderMismatch;
    }
    let Some(panorama) = material.textures.get(sky::SKY_SLOT) else {
        return SkyDecision::NoPanorama;
    };
    if assets.get(panorama.texture).is_none() {
        return SkyDecision::NoPanorama;
    }
    SkyDecision::Drawn {
        material: material_handle,
    }
}

/// Reports a sky the rendering chain will not draw, once per distinct cause.
///
/// A scene that stands in no sky, or in one that is drawn, says nothing: the
/// editor gains no hint and a scene never fails to load for it.
fn report_sky_decision(decision: SkyDecision) {
    let Ok(mut reported) = REPORTED_SKY_DECISION.lock() else {
        return;
    };
    if *reported == Some(decision) {
        return;
    }
    match decision {
        SkyDecision::Undeclared | SkyDecision::Drawn { .. } => {}
        SkyDecision::NoPass => warn!(
            target: telemetry_target::RENDERING,
            "the scene's sky is not drawn: the pipeline holds no sky pass"
        ),
        SkyDecision::PassSwitchedOff => warn!(
            target: telemetry_target::RENDERING,
            "the scene's sky is not drawn: its sky pass is switched off"
        ),
        SkyDecision::ShaderMismatch => warn!(
            target: telemetry_target::RENDERING,
            "the scene's sky is not drawn: its shader differs from the sky pass's"
        ),
        SkyDecision::MaterialUnusable => warn!(
            target: telemetry_target::RENDERING,
            "the scene's sky is not drawn: the sky material does not resolve"
        ),
        SkyDecision::NoPanorama => warn!(
            target: telemetry_target::RENDERING,
            "the scene's sky is not drawn: the sky material binds no panorama"
        ),
    }
    *reported = Some(decision);
}

/// The resources [`rendering_system`] reads besides the frame, the assets and
/// the rendering manager.
///
/// They share one parameter because a system function can take at most seven,
/// and this system already has six others. One of them is the world's only UI
/// producer, the slot a game's own UI publishes into
/// ([`UiFrameSlot`](pill_ui_frame::UiFrameSlot)); a world that never installed
/// a slot has no UI.
type RenderingSystemExtraResources<'w> = (
    Res<'w, pill_engine::Time>,
    Res<'w, pill_renderer_api::SurfaceCameras>,
    ResMut<'w, pill_renderer_api::DebugDraw>,
    Res<'w, pill_renderer_api::editor::SelectionOutlines>,
    ResMut<'w, pill_ui_frame::UiFrameSlot>,
    (
        Res<'w, pill_renderer_api::RayTracedShadows>,
        Res<'w, pill_renderer_api::RayTracedReflections>,
        Res<'w, pill_renderer_api::IndirectLighting>,
        Res<'w, pill_renderer_api::RayTracingSettings>,
        Res<'w, pill_engine::RestoreEpoch>,
        Res<'w, pill_renderer_api::editor::icons::EditorIcons>,
        ResMut<'w, pill_renderer_api::editor::SnapshotRequests>,
    ),
);

// =============================================================================
// Free Functions
// =============================================================================

/// The shared names of the components this renderer's frame system reads,
/// taken from `pill_rendering_core`.
///
/// The names come from the component types themselves rather than from string
/// literals, so they cannot drift from the types. The list names every
/// component the system's queries read.
pub(crate) use pill_rendering_core::frame::consumed_component_names;

/// The light a sky gives the scene: the panorama's average radiance, scaled by
/// the sky's exposure and tint, and divided by pi.
///
/// A surface facing a uniform radiance receives pi times it, and the lit shader
/// multiplies its ambient term by the surface's albedo the way a diffuse term
/// does, so the radiance is divided here to keep the two from being counted
/// twice. An exposure of zero is an unlit sky, and a negative one is clamped to
/// it rather than darkening the scene below nothing.
fn sky_irradiance(exposure: f32, tint: [f32; 3], panorama: &Texture) -> [f32; 3] {
    let average_radiance = panorama.average_radiance();
    let exposure_over_pi = exposure.max(0.0) / std::f32::consts::PI;
    [
        average_radiance[0] * exposure_over_pi * tint[0],
        average_radiance[1] * exposure_over_pi * tint[1],
        average_radiance[2] * exposure_over_pi * tint[2],
    ]
}

/// The colour the sky shows at eye level, drawn the way the sky pass draws
/// it: the panorama's horizon radiance times the sky's exposure and tint.
///
/// Fog blends toward this, so fog and sky stay one environment: swapping or
/// rotating the panorama moves both. There is no division by pi here, unlike
/// the irradiance above, because this is the radiance a viewer sees rather than
/// the light a surface receives.
fn sky_horizon(exposure: f32, tint: [f32; 3], panorama: &Texture) -> [f32; 3] {
    let horizon_radiance = panorama.horizon_radiance();
    let exposure = exposure.max(0.0);
    [
        horizon_radiance[0] * exposure * tint[0],
        horizon_radiance[1] * exposure * tint[1],
        horizon_radiance[2] * exposure * tint[2],
    ]
}

/// What one sky material gives the frame: the panorama it draws, how it is
/// aimed, and the light it casts.
#[derive(Clone, Copy)]
struct SceneSky {
    panorama: Handle<Texture>,
    exposure: f32,
    tint: [f32; 3],
    rotation_degrees: f32,
    light: CachedSkyLight,
}

/// Reads a sky material out of the store, or `None` when it or its panorama is
/// missing.
///
/// The material is the whole declaration: the panorama sits in the sky
/// shaders' slot, and [`sky::SKY_SLOT`], the three `sky_*` parameters and
/// their neutral values are the shader contract this reads. A material that
/// leaves a parameter unset gets that neutral value, so a material authored
/// with only a panorama still draws.
fn resolve_sky(assets: &AssetManager, material_handle: Handle<Material>) -> Option<SceneSky> {
    let material = assets.get(material_handle)?;
    let panorama = material.textures.get(sky::SKY_SLOT)?.texture;
    let panorama_texture = assets.get(panorama)?;
    let (exposure, tint, rotation_degrees) = sky_parameters(material);
    Some(SceneSky {
        panorama,
        exposure,
        tint,
        rotation_degrees,
        light: load_sky_light(
            assets,
            material_handle,
            panorama,
            panorama_texture,
            exposure,
            tint,
        ),
    })
}

/// The three values a sky material is drawn with, with the neutral value for
/// each one it leaves unset.
fn sky_parameters(material: &Material) -> (f32, [f32; 3], f32) {
    let neutral = sky::default_sky_material_parameters();
    let scalar = |slot: &str, fallback: f32| match material.parameters.get(slot) {
        Some(MaterialParameter::Scalar(value)) => *value,
        _ => fallback,
    };
    let color = |slot: &str, fallback: [f32; 3]| match material.parameters.get(slot) {
        Some(MaterialParameter::Color(value)) => *value,
        _ => fallback,
    };
    let neutral_scalar = |slot: &str| match neutral.get(slot) {
        Some(MaterialParameter::Scalar(value)) => *value,
        _ => 0.0,
    };
    let neutral_color = |slot: &str| match neutral.get(slot) {
        Some(MaterialParameter::Color(value)) => *value,
        _ => [1.0; 3],
    };
    (
        scalar("sky_exposure", neutral_scalar("sky_exposure")),
        color("sky_tint", neutral_color("sky_tint")),
        scalar("sky_rotation", neutral_scalar("sky_rotation")),
    )
}

/// What the scene's sky gives the frame, cached between frames: the light it
/// casts and the colour it shows at eye level.
///
/// Reading a panorama's texels is not something a frame can afford: both
/// answers only move when the material, or the panorama it binds, changes, so
/// they are kept together and recomputed on the material's content version and
/// the panorama's. The cache is one entry deep, because a scene stands in one
/// sky.
fn load_sky_light(
    assets: &AssetManager,
    material_handle: Handle<Material>,
    panorama: Handle<Texture>,
    panorama_texture: &Texture,
    exposure: f32,
    tint: [f32; 3],
) -> CachedSkyLight {
    let material_content_version = assets.content_version(material_handle);
    let panorama_content_version = assets.content_version(panorama);
    let cached_sky_light = SKY_LIGHT_CACHE.lock().ok().and_then(|cached| *cached);
    if let Some(cached_sky_light) = cached_sky_light {
        if cached_sky_light.material == material_handle
            && cached_sky_light.material_content_version == material_content_version
            && cached_sky_light.panorama == panorama
            && cached_sky_light.panorama_content_version == panorama_content_version
        {
            return cached_sky_light;
        }
    }
    let sky_light = CachedSkyLight {
        material: material_handle,
        material_content_version,
        panorama,
        panorama_content_version,
        irradiance: sky_irradiance(exposure, tint, panorama_texture),
        horizon: sky_horizon(exposure, tint, panorama_texture),
    };
    if let Ok(mut cached) = SKY_LIGHT_CACHE.lock() {
        *cached = Some(sky_light);
    }
    sky_light
}

/// One sky's light, kept so a frame does not read the panorama again.
#[derive(Clone, Copy)]
struct CachedSkyLight {
    material: Handle<Material>,
    /// The material's content version, or `None` when the store gave it no
    /// version yet.
    material_content_version: Option<u64>,
    panorama: Handle<Texture>,
    /// The panorama's content version, so a reimported image is read again.
    panorama_content_version: Option<u64>,
    /// The light the sky casts, which the ambient term carries.
    irradiance: [f32; 3],
    /// The colour it shows at eye level, which fog blends toward.
    horizon: [f32; 3],
}

/// The cache [`load_sky_light`] fills.
///
/// A static resets with each generation of this module, so a reload reads the
/// panorama once and every frame after it costs three comparisons.
static SKY_LIGHT_CACHE: std::sync::Mutex<Option<CachedSkyLight>> = std::sync::Mutex::new(None);

/// The fog a frame draws, with its colour resolved.
///
/// The scene stores where its colour comes from, not the colour itself: a fog
/// that asks for the sky's horizon follows the panorama, and one that names a
/// colour keeps it. A sky whose handle does not resolve leaves the component's
/// own colour in place, so missing an asset never turns the scene into a black
/// wall.
fn resolve_fog(
    fog: Option<&FogComponent>,
    sky_light: Option<CachedSkyLight>,
) -> pill_renderer_api::FogView {
    let Some(fog) = fog else {
        return pill_renderer_api::FogView::default();
    };
    let color = match fog.requested_fog_color() {
        FogColor::Fixed(color) => color,
        FogColor::Sky => sky_light.map(|light| light.horizon).unwrap_or(fog.color),
    };
    pill_renderer_api::FogView {
        color,
        // The shader squares the density, so a negative one would thicken the
        // fog: clamp it to the zero that draws none.
        density: fog.density.max(0.0),
    }
}

/// The world's lights, its sky, its post-processing profile and its fog, which
/// the frame is built from.
///
/// They share one parameter for the reason [`RenderingSystemExtraResources`] gives: a system
/// function can take at most seven parameters, and this system already has six
/// others.
type SceneEnvironment<'w> = (
    Query<
        'w,
        (
            Entity,
            &'w TransformComponent,
            &'w DirectionalLightComponent,
        ),
    >,
    Query<'w, &'w AmbientLightComponent>,
    Query<'w, (Entity, &'w SkyComponent)>,
    Query<'w, &'w FogComponent>,
    Query<'w, (Entity, &'w PostProcessingComponent)>,
);

/// Logs each traced setting that had to be clamped, once per change of the
/// requested settings.
fn log_clamped_traced_settings(
    requested_settings: pill_renderer_api::RayTracingSettings,
    clamped_fields: &[&'static str],
) {
    use std::sync::Mutex;

    static LAST_CLAMPED_SETTINGS: Mutex<Option<pill_renderer_api::RayTracingSettings>> =
        Mutex::new(None);

    if clamped_fields.is_empty() {
        return;
    }
    let mut last = LAST_CLAMPED_SETTINGS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if *last == Some(requested_settings) {
        return;
    }
    *last = Some(requested_settings);
    for field in clamped_fields {
        pill_core::warn!(
            target: telemetry_target::RENDERING,
            "ray tracing setting clamped | field={field}"
        );
    }
}

/// Fills the frame from the current world, once per update.
///
/// It runs as the post-update `rendering` system, so gameplay has already
/// written the components it reads. A world missing the frame resource or the
/// asset store is not an error; the system then returns and draws nothing.
#[system(
    name = "rendering",
    run_phase = "post_project",
    run_in_edit_mode = true
)]
pub fn rendering_system(
    mut frame: ResMut<RenderFrame>,
    assets: Res<AssetManager>,
    rendering_manager: Res<RenderingManager>,
    (
        time,
        surface_cameras,
        mut debug_draw,
        selection_outlines,
        mut ui_slot,
        (
            ray_traced_shadows,
            ray_traced_reflections,
            indirect_lighting,
            ray_tracing_settings,
            restore_epoch,
            editor_icons,
            mut snapshot_requests,
        ),
    ): RenderingSystemExtraResources<'_>,
    mut cameras: Query<(Entity, &TransformComponent, &CameraComponent)>,
    mut drawables: Query<(Entity, &TransformComponent, &MeshRendererComponent)>,
    mut lights: SceneEnvironment<'_>,
) -> Result<(), SystemError> {
    // Step 1: Return early when the world has no frame resource or no asset
    // store.
    let Some(mut frame) = frame.get_mut() else {
        return Ok(());
    };
    frame.restore_epoch = restore_epoch.get().map_or(0, |epoch| epoch.0);
    let Some(assets) = assets.get() else {
        return Ok(());
    };

    // Step 2: Gather this frame's inputs from the world's resources into
    // plain values before the builder runs.
    let frame_inputs_scope = pill_core::profile_scope!("frame: gather inputs");
    // Which of the two indirect light terms the game asks for. A world that
    // never inserted the resource keeps both of them on.
    let indirect_lighting = indirect_lighting.get().copied().unwrap_or_default();

    // The debug geometry the systems drew. Items with a timed lifetime are aged
    // by this frame's step, so a world with no clock keeps the step the frame
    // already carries. Empty while debug drawing is off, and in a world with no
    // debug drawing resource.
    let delta_seconds = time.get().map(|time| time.delta_seconds());
    let debug_frame = debug_draw
        .get_mut()
        .map(|mut debug_draw| {
            debug_draw.collect_frame(delta_seconds.unwrap_or(frame.delta_seconds))
        })
        .unwrap_or_default();
    // The selection outlines an editor asked for, copied from the resource. A
    // world without the resource outlines nothing.
    let selection_outlines = selection_outlines
        .get()
        .cloned()
        .unwrap_or_else(pill_renderer_api::editor::SelectionOutlines::default);
    // The snapshot requests an editor left in its resource, taken the same way.
    // The renderer draws a pick snapshot in the frame it arrives, and at most
    // one colour snapshot per frame.
    let snapshot_requests = snapshot_requests
        .get_mut()
        .map(|mut requests| std::mem::take(&mut requests.pending))
        .unwrap_or_default();
    // The frame's UI comes from the world's only producer. A rebuilt painter
    // starts with an empty texture map, while the producer outlives this image
    // and has already sent every texture once. So the first frame of this image
    // that finds a slot asks for all of them again.
    let ui = match ui_slot.get_mut() {
        Some(mut slot) => {
            if !UI_TEXTURES_RESEND_REQUESTED.swap(true, Ordering::Relaxed) {
                slot.request_texture_resend();
            }
            Some(slot.take())
        }
        None => None,
    };

    // Step 3: Gather the pipelines other owners appended and the world's
    // lights.
    //
    // The pipelines other owners appended, which run after every surface's
    // rendering chain. A world with no rendering manager appends none, so the frame
    // carries the rendering chain alone.
    let append_pipelines: Vec<pill_rendering::AppendPipeline> = rendering_manager
        .get()
        .map(|rendering_manager| rendering_manager.append_pipelines().cloned().collect())
        .unwrap_or_default();
    drop(frame_inputs_scope);

    // The world's lights, in entity order. A query returns components
    // archetype by archetype rather than by entity id, so the rows are sorted
    // here. The light block keeps the first four, and which four a scene
    // declares must not depend on storage order.
    let mut lights_with_entity_ids: Vec<(u64, TransformComponent, DirectionalLightComponent)> =
        lights
            .0
            .iter_mut()
            .map(|(entity, transform, light)| (entity.id(), *transform, *light))
            .collect();
    lights_with_entity_ids.sort_unstable_by_key(|(id, _, _)| *id);
    let directional_lights: Vec<(TransformComponent, DirectionalLightComponent)> =
        lights_with_entity_ids
            .into_iter()
            .map(|(_, transform, light)| (transform, light))
            .collect();
    let ambient_lights: Vec<AmbientLightComponent> = lights.1.iter_mut().copied().collect();
    // The declared ambient fill reaches the frame only while the indirect
    // lighting resource's `ambient` flag asks for it. The sky's average
    // radiance still joins the light block in the builder, so a scene standing
    // in a sky keeps its sky fill when the declared fill is off.
    let declared_ambient_lights: &[AmbientLightComponent] = if indirect_lighting.ambient {
        &ambient_lights
    } else {
        &[]
    };
    // One sky per frame: a scene that declares several draws the one on the
    // lowest entity id, so which sky a scene shows does not depend on storage
    // order, and the others are named once.
    let mut declared_sky_materials: Vec<(u64, Handle<Material>)> = lights
        .2
        .iter_mut()
        .map(|(entity, sky)| (entity.id(), sky.material))
        .collect();
    declared_sky_materials.sort_unstable_by_key(|(entity_id, _)| *entity_id);
    if declared_sky_materials.len() > 1 && !SEVERAL_SKIES_REPORTED.swap(true, Ordering::Relaxed) {
        warn!(
            target: telemetry_target::RENDERING,
            skies = declared_sky_materials.len(),
            "the scene declares more than one sky; the entity with the lowest id is drawn"
        );
    }
    let declared_sky_material = declared_sky_materials
        .first()
        .map(|(_, sky_material)| *sky_material);
    // One post-processing profile per frame: a scene that declares several uses
    // the one on the lowest entity id, and the others are named once. The
    // profile itself is resolved against the rendering chain in `update_frame`, which is
    // where the passes are known.
    let (declared_profile, declared_profile_count) = declared_profile(
        lights
            .4
            .iter_mut()
            .map(|(entity, post_processing)| (entity.id(), *post_processing)),
    );
    if declared_profile_count > 1 && !SEVERAL_POST_PROCESSING_REPORTED.swap(true, Ordering::Relaxed)
    {
        warn!(
            target: telemetry_target::RENDERING,
            profiles = declared_profile_count,
            "the scene declares more than one post-processing profile; the entity with the lowest id is used"
        );
    }
    // The rendering chain's sky pass and the scene's material have to agree, and only the
    // frame holds both: the pass says which shader the rendering chain is willing to draw,
    // the material names its own. A sky the rendering chain cannot draw is skipped here,
    // and its light, its fog colour and its traced image go with it, so
    // appearance and lighting cannot diverge. A scene that declares no sky, or
    // one that is drawn, says nothing.
    let rendering_chain_sky = pill_rendering_core::frame::rendering_chain_sky(
        assets,
        rendering_manager
            .get()
            .and_then(|rendering_manager| rendering_manager.pipeline()),
    );
    let sky_decision = decide_sky(assets, declared_sky_material, &rendering_chain_sky);
    report_sky_decision(sky_decision);
    // The sky's own image and radiance: the average, scaled by its exposure and
    // tint, is what the ambient term carries, and the appearance travels with
    // the texels so a shader can sample the panorama itself. The material is
    // read once per frame from the store through a cache; a scene with no sky,
    // or with a material or panorama that no longer resolves, contributes
    // nothing and the ambient term is what it always was.
    let drawn_sky_material = match sky_decision {
        SkyDecision::Drawn { material } => Some(material),
        _ => None,
    };
    let scene_sky = drawn_sky_material.and_then(|sky_material| {
        resolve_sky(assets, sky_material).map(|scene_sky| (sky_material, scene_sky))
    });
    let sky = scene_sky.map(|(sky_material, scene_sky)| pill_renderer_api::SkyView {
        material: pill_rendering_core::frame::frame_asset_key(sky_material),
        texture: pill_renderer_api::AssetKey(pill_rendering::assets::asset_key(scene_sky.panorama)),
        exposure: scene_sky.exposure,
        tint: scene_sky.tint,
        rotation_degrees: scene_sky.rotation_degrees,
        irradiance: scene_sky.light.irradiance,
    });
    // The fog's colour: the scene's own, or the horizon of the sky resolved
    // just above, so a scene that changes its sky changes its fog with it.
    let fog = resolve_fog(
        lights.3.iter_mut().next(),
        scene_sky.map(|(_, scene_sky)| scene_sky.light),
    );
    // The colour the frame starts from: whatever the world's rendering manager
    // names, or the engine default when it names nothing. A scene's sky draws
    // over it, so a scene that stands in a sky never shows it.
    let background = rendering_manager
        .get()
        .map(RenderingManager::background)
        .unwrap_or(pill_renderer_api::DEFAULT_BACKGROUND);

    // Step 4: Fill the frame through the shared builder, then set the switches
    // and the icons it does not take as input.
    pill_rendering_core::frame::update_frame(
        &mut frame,
        pill_rendering_core::frame::FrameInput {
            assets,
            pipeline: rendering_manager
                .get()
                .and_then(|rendering_manager| rendering_manager.pipeline()),
            append_pipelines: &append_pipelines,
            delta_seconds,
            debug: debug_frame,
            outlines: selection_outlines,
            snapshot_requests,
            surface_cameras: surface_cameras.get(),
            ui,
            directional_lights: &directional_lights,
            ambient_lights: declared_ambient_lights,
            sky,
            // The frame carries the material, not its values: the renderer
            // binds the store's object for it when the sky pass runs, so a
            // scene that swaps or edits its sky rebuilds no rendering chain.
            fog,
            background,
            post_processing: declared_profile,
        },
        cameras
            .iter_mut()
            .map(|(entity, transform, camera)| (entity, *camera, *transform)),
        drawables
            .iter_mut()
            .map(|(entity, transform, mesh_renderer)| (entity, *transform, *mesh_renderer)),
    );
    // What the game wants of each role this update. A world that never inserts
    // a switch says nothing, and the default is what it drew before: both roles
    // wanted. A renderer whose device cannot trace ignores the answer and draws
    // its normal shading whatever it says.
    frame.provider_toggles = pill_renderer_api::providers::ProviderToggles::new();
    frame.provider_toggles.set(
        pill_renderer_api::providers::Role::ShadowVisibility.name(),
        ray_traced_shadows.get().map_or_else(
            || pill_renderer_api::RayTracedShadows::default().enabled,
            |switch| switch.enabled,
        ),
    );
    frame.provider_toggles.set(
        pill_renderer_api::providers::Role::ReflectionColour.name(),
        ray_traced_reflections.get().map_or_else(
            || pill_renderer_api::RayTracedReflections::default().enabled,
            |switch| switch.enabled,
        ),
    );
    // The two roles the traced indirect pass fills answer to one switch: the
    // game asks for traced indirect light or it does not.
    frame.provider_toggles.set(
        pill_renderer_api::providers::Role::AmbientOcclusion.name(),
        indirect_lighting.traced,
    );
    frame.provider_toggles.set(
        pill_renderer_api::providers::Role::IndirectDiffuse.name(),
        indirect_lighting.traced,
    );
    // The traced lighting knobs travel on the frame after clamping, and a
    // field that had to be clamped is logged once per change.
    let requested_settings = ray_tracing_settings.get().copied().unwrap_or_default();
    let (sanitized_settings, clamped_fields) = requested_settings.sanitized();
    frame.ray_tracing_settings = sanitized_settings;
    log_clamped_traced_settings(requested_settings, &clamped_fields);
    // The scene icons an editor published, which are the sheet every icon
    // samples and one quad per entity per surface. A world without the resource
    // draws none, which is what a game's run looks like.
    match editor_icons.get() {
        Some(icons) => {
            frame.icon_sheet = icons.sheet.clone();
            frame.icon_quads = icons.quads.clone();
        }
        None => {
            frame.icon_sheet = None;
            frame.icon_quads = std::collections::BTreeMap::new();
        }
    }
    Ok(())
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    use pill_engine::Engine;

    /// The light the sky gives the scene is the panorama's average, scaled by
    /// the exposure and the tint, so a brighter sky lights the scene more.
    #[test]
    fn the_sky_irradiance_is_its_average_scaled_by_exposure_and_tint() {
        let texels = [
            2.0, 1.0, 4.0, 1.0, //
            0.0, 1.0, 4.0, 1.0,
        ];
        let texture = pill_rendering::Texture::from_rgba_f32(
            "sky",
            pill_rendering::TextureType::Equirect,
            &texels,
            2,
            1,
        )
        .expect("a panorama");
        let sky_tint = [1.0, 0.5, 0.25];

        // The panorama averages 1.0, 1.0 and 4.0; half of that over pi, tinted.
        let half_exposure_over_pi = 0.5 / std::f32::consts::PI;
        let expected_irradiance = [
            half_exposure_over_pi,
            half_exposure_over_pi * 0.5,
            4.0 * half_exposure_over_pi * 0.25,
        ];
        let measured_irradiance = sky_irradiance(0.5, sky_tint, &texture);
        for (measured_channel, expected_channel) in
            measured_irradiance.into_iter().zip(expected_irradiance)
        {
            assert!(
                (measured_channel - expected_channel).abs() < 1.0e-6,
                "the exposure and the tint scale the sky's light: {measured_channel} against {expected_channel}"
            );
        }
        // Ignoring the exposure would give the untinted average back.
        assert_ne!(sky_irradiance(1.0, sky_tint, &texture), measured_irradiance);
        // An unlit sky gives no light, however bright the image is.
        assert_eq!(sky_irradiance(0.0, sky_tint, &texture), [0.0; 3]);
    }

    /// The colour fog takes from the sky is the panorama's horizon, scaled the
    /// way the sky pass draws it: no division by pi, because fog shows a
    /// colour rather than receiving light.
    #[test]
    fn the_sky_horizon_is_scaled_the_way_the_sky_draws_it() {
        // One column of four rows: dark, dark, bright, dark. The two middle
        // rows average to 4.0, which is the horizon.
        let texels = [
            0.0, 1.0, 0.0, 1.0, //
            0.0, 1.0, 0.0, 1.0, //
            8.0, 1.0, 0.0, 1.0, //
            0.0, 1.0, 0.0, 1.0,
        ];
        let texture = pill_rendering::Texture::from_rgba_f32(
            "sky",
            pill_rendering::TextureType::Equirect,
            &texels,
            1,
            4,
        )
        .expect("a panorama");
        let sky_tint = [1.0, 1.0, 0.5];

        assert_eq!(sky_horizon(0.5, sky_tint, &texture), [2.0, 0.5, 0.0]);
    }

    /// The three values a sky is drawn with come from the material's
    /// parameters, and a material that leaves one unset gets the shader's
    /// neutral value rather than zero.
    #[test]
    fn a_sky_material_gives_its_parameters_or_the_neutral_value() {
        assert_eq!(
            sky_parameters(&Material::builder("sky").build()),
            (1.0, [1.0; 3], 0.0),
            "an unset material draws the image as it was stored"
        );

        let parameterised_material = Material::builder("sky")
            .color_parameter("sky_tint", [0.5, 0.25, 1.0])
            .scalar_parameter("sky_exposure", 2.0)
            .scalar_parameter("sky_rotation", 90.0)
            .build();
        assert_eq!(
            sky_parameters(&parameterised_material),
            (2.0, [0.5, 0.25, 1.0], 90.0)
        );
    }

    /// A scene that declares no fog draws none: the engine block reads zero
    /// density, which the shaders document as a bit-identical no-op.
    #[test]
    fn a_scene_without_a_fog_component_draws_none() {
        let fog = resolve_fog(None, None);
        assert_eq!(fog.density, 0.0);
    }

    /// A fog that names its colour keeps it, whatever sky the scene stands in.
    #[test]
    fn a_fixed_fog_keeps_its_own_colour() {
        let fog = FogComponent {
            density: 0.02,
            color: [0.2, 0.3, 0.4],
            color_source: crate::components::FogColorSource::Fixed,
        };
        let sky = SkyComponent::default();
        let sky_light = CachedSkyLight {
            material: sky.material,
            material_content_version: None,
            panorama: Handle::INVALID,
            panorama_content_version: None,
            irradiance: [0.0; 3],
            horizon: [0.9, 0.9, 0.9],
        };

        assert_eq!(
            resolve_fog(Some(&fog), Some(sky_light)),
            pill_renderer_api::FogView {
                color: [0.2, 0.3, 0.4],
                density: 0.02
            }
        );
    }

    /// A fog that asks for the horizon follows the sky, and falls back to its
    /// own colour when the scene stands in no sky. A negative density draws no
    /// fog, because the shader squares it.
    #[test]
    fn a_sky_fog_follows_the_horizon_and_falls_back_to_its_colour() {
        let fog = FogComponent {
            density: -1.0,
            color: [0.1, 0.2, 0.3],
            color_source: crate::components::FogColorSource::Sky,
        };
        let sky = SkyComponent::default();
        let sky_light = CachedSkyLight {
            material: sky.material,
            material_content_version: None,
            panorama: Handle::INVALID,
            panorama_content_version: None,
            irradiance: [0.0; 3],
            horizon: [0.7, 0.8, 0.9],
        };

        assert_eq!(
            resolve_fog(Some(&fog), Some(sky_light)),
            pill_renderer_api::FogView {
                color: [0.7, 0.8, 0.9],
                density: 0.0
            }
        );
        assert_eq!(
            resolve_fog(Some(&fog), None),
            pill_renderer_api::FogView {
                color: [0.1, 0.2, 0.3],
                density: 0.0
            }
        );
    }

    /// Builds an engine the rendering system can run in. The frame and the
    /// asset store are inserted as resources, and the artifact entry point
    /// registers the declared `rendering` system.
    fn renderable_engine() -> Engine {
        let mut engine = Engine::new();
        engine.world_mut().insert_resource(RenderFrame::default());
        engine.world_mut().insert_resource(AssetManager::new());
        // The system is declared with `#[system]`, so it reaches the engine
        // through the artifact entry point. That registration is what a reload
        // repeats, and `register`, which runs last within it, declares no
        // system of its own.
        let registration_status = pill_engine::component_registry::run_artifact_registration(
            &mut engine,
            crate::register,
        );
        assert_eq!(
            registration_status, 0,
            "the renderer's registration reports success"
        );
        engine
    }

    /// Builds a frame with one filled quad, the way a game's UI producer
    /// publishes it. It is made from `pill_ui_frame`'s draw vocabulary, which is
    /// the plain data the slot carries.
    fn drawn_frame() -> RenderFrame {
        let mut frame = RenderFrame::default();
        let mut draw_list = pill_ui_frame::DrawList::new();
        draw_list.push_quad(
            pill_ui_frame::TextureId(1),
            pill_ui_frame::Rect::from_min_size(
                pill_core::math::Vector2f::ZERO,
                pill_core::math::Vector2f::new(2.0, 2.0),
            ),
            pill_core::math::Vector2f::ZERO,
            pill_core::math::Vector2f::new(1.0, 1.0),
            pill_ui_frame::Color::WHITE,
        );
        frame.ui.draws.push(pill_ui_frame::UiDraw {
            surface: 0,
            scale_factor: 1.0,
            list: draw_list,
        });
        frame
    }

    #[test]
    fn a_published_frame_reaches_the_renderer() {
        let mut engine = renderable_engine();
        engine
            .world_mut()
            .insert_resource(pill_ui_frame::UiFrameSlot::new());
        {
            let slot = engine
                .world_mut()
                .get_resource_mut::<pill_ui_frame::UiFrameSlot>()
                .expect("inserted above");
            slot.publish(drawn_frame().ui);
        }
        engine.process_frame().expect("the frame runs");

        let frame = engine
            .world()
            .get_resource::<RenderFrame>()
            .expect("inserted above");
        assert_eq!(
            frame.ui.draws.len(),
            1,
            "the published frame did not reach the renderer"
        );
        let slot = engine
            .world()
            .get_resource::<pill_ui_frame::UiFrameSlot>()
            .expect("inserted above");
        assert!(slot.is_empty(), "the frame was copied rather than drained");
    }

    #[test]
    fn a_slot_that_drew_nothing_still_owns_the_frame() {
        let mut engine = renderable_engine();
        engine
            .world_mut()
            .insert_resource(pill_ui_frame::UiFrameSlot::new());
        engine.process_frame().expect("the frame runs");

        let frame = engine
            .world()
            .get_resource::<RenderFrame>()
            .expect("inserted above");
        assert!(
            frame.ui.is_empty(),
            "a game that drew nothing publishes an empty frame, not a fallback one"
        );
    }

    #[test]
    fn a_world_without_a_slot_carries_no_ui() {
        let mut engine = renderable_engine();
        engine.process_frame().expect("the frame runs");

        let frame = engine
            .world()
            .get_resource::<RenderFrame>()
            .expect("inserted above");
        assert!(
            frame.ui.draws.is_empty(),
            "a world that never installed a slot has no UI to draw"
        );
        assert!(
            frame.ui.textures.textures.is_empty(),
            "and no textures either"
        );
    }

    #[test]
    fn the_reflection_switch_reaches_the_frame_and_is_its_own_value() {
        let mut engine = renderable_engine();
        engine.process_frame().expect("the frame runs");
        // A world that never inserted the switch takes its default, which is
        // reflections traced.
        let frame = engine
            .world()
            .get_resource::<RenderFrame>()
            .expect("inserted above");
        assert!(
            frame.provider_toggles.resolves(
                pill_renderer_api::providers::Role::ReflectionColour.name(),
                false
            ),
            "reflections default to traced on the frame"
        );

        // An off switch reaches the frame and leaves the shadow answer alone,
        // because the two roles are switched separately.
        engine
            .world_mut()
            .insert_resource(pill_renderer_api::RayTracedReflections { enabled: false });
        engine.process_frame().expect("the frame runs");
        let frame = engine
            .world()
            .get_resource::<RenderFrame>()
            .expect("inserted above");
        assert!(
            !frame.provider_toggles.resolves(
                pill_renderer_api::providers::Role::ReflectionColour.name(),
                true
            ),
            "an off switch did not reach the frame"
        );
        assert!(
            frame.provider_toggles.resolves(
                pill_renderer_api::providers::Role::ShadowVisibility.name(),
                false
            ),
            "the reflection switch moved the shadow answer"
        );
    }

    /// The traced knobs reach the frame from the world resource, clamped, and
    /// a world that never inserted them carries the defaults.
    #[test]
    fn the_ray_tracing_settings_reach_the_frame_clamped() {
        let mut engine = renderable_engine();
        engine.process_frame().expect("the frame runs");
        let frame = engine
            .world()
            .get_resource::<RenderFrame>()
            .expect("inserted above");
        assert_eq!(
            frame.ray_tracing_settings,
            pill_renderer_api::RayTracingSettings::default()
        );

        engine
            .world_mut()
            .insert_resource(pill_renderer_api::RayTracingSettings {
                indirect_rays_per_pixel: 64,
                ray_bias: 0.0,
                ..pill_renderer_api::RayTracingSettings::default()
            });
        engine.process_frame().expect("the frame runs");
        let frame = engine
            .world()
            .get_resource::<RenderFrame>()
            .expect("inserted above");
        assert_eq!(frame.ray_tracing_settings.indirect_rays_per_pixel, 16);
        assert_eq!(frame.ray_tracing_settings.ray_bias, 0.1);
    }

    /// The indirect lighting resource drives both new role toggles from its
    /// single `traced` flag, and its `ambient` flag drops the declared ambient
    /// lights from the frame's light block.
    #[test]
    fn the_indirect_lighting_switch_reaches_the_frame_and_drops_the_declared_ambient() {
        let mut engine = renderable_engine();
        pill_rendering::register_components(engine.world_mut());
        engine
            .world_mut()
            .create_entity()
            .with(AmbientLightComponent {
                color: [1.0, 0.5, 0.25],
                intensity: 4.0,
            })
            .build()
            .expect("the ambient light entity builds");

        // A world that never inserted the resource keeps both indirect terms
        // on and the declared fill in the light block.
        engine.process_frame().expect("the frame runs");
        let frame = engine
            .world()
            .get_resource::<RenderFrame>()
            .expect("inserted above");
        assert!(
            frame.provider_toggles.resolves(
                pill_renderer_api::providers::Role::IndirectDiffuse.name(),
                false
            ),
            "indirect diffuse defaults to traced on the frame"
        );
        assert!(
            frame.provider_toggles.resolves(
                pill_renderer_api::providers::Role::AmbientOcclusion.name(),
                false
            ),
            "ambient occlusion defaults to traced on the frame"
        );
        assert_eq!(
            frame.lights.ambient,
            [4.0, 2.0, 1.0, 4.0],
            "the declared ambient light reaches the frame while the ambient flag is on"
        );

        // Turning the traced light off reaches both new roles and leaves the
        // shadow and reflection answers alone.
        engine
            .world_mut()
            .insert_resource(pill_renderer_api::IndirectLighting {
                ambient: true,
                traced: false,
            });
        engine.process_frame().expect("the frame runs");
        let frame = engine
            .world()
            .get_resource::<RenderFrame>()
            .expect("inserted above");
        assert!(
            !frame.provider_toggles.resolves(
                pill_renderer_api::providers::Role::IndirectDiffuse.name(),
                true
            ),
            "the traced switch did not reach the indirect diffuse role"
        );
        assert!(
            !frame.provider_toggles.resolves(
                pill_renderer_api::providers::Role::AmbientOcclusion.name(),
                true
            ),
            "the traced switch did not reach the occlusion role"
        );
        assert!(frame.provider_toggles.resolves(
            pill_renderer_api::providers::Role::ReflectionColour.name(),
            false
        ));
        assert!(frame.provider_toggles.resolves(
            pill_renderer_api::providers::Role::ShadowVisibility.name(),
            false
        ));

        // Turning the declared fill off leaves a scene with no sky with no
        // ambient light in the block at all.
        engine
            .world_mut()
            .insert_resource(pill_renderer_api::IndirectLighting {
                ambient: false,
                traced: true,
            });
        engine.process_frame().expect("the frame runs");
        let frame = engine
            .world()
            .get_resource::<RenderFrame>()
            .expect("inserted above");
        assert_eq!(
            frame.lights.ambient,
            [0.0, 0.0, 0.0, 0.0],
            "the declared ambient light was dropped"
        );
        assert!(frame.provider_toggles.resolves(
            pill_renderer_api::providers::Role::IndirectDiffuse.name(),
            false
        ));
    }

    /// A sky pass and a sky material agree when their shaders agree, and each
    /// way they can fail to is reported as its own reason.
    #[test]
    fn a_sky_is_drawn_only_when_the_pass_and_the_material_agree() {
        let mut assets = AssetManager::new();
        let equirect = assets
            .add_named(
                "equirect",
                pill_rendering::Shader::new("equirect")
                    .with_wgsl("vertex", "fragment")
                    .build()
                    .expect("the stages are in memory"),
            )
            .expect("a free name");
        let cubemap = assets
            .add_named(
                "cubemap",
                pill_rendering::Shader::new("cubemap")
                    .with_wgsl("vertex", "fragment")
                    .build()
                    .expect("the stages are in memory"),
            )
            .expect("a free name");
        let panorama = assets
            .add_named(
                "pano",
                pill_rendering::Texture::from_rgba_f32(
                    "pano",
                    pill_rendering::TextureType::Equirect,
                    &[1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0],
                    2,
                    1,
                )
                .expect("a 2x1 panorama"),
            )
            .expect("a free name");
        let drawn_material = assets
            .add_named(
                "sky.drawn",
                Material::builder("sky.drawn")
                    .shader(&equirect)
                    .texture(sky::SKY_SLOT, &panorama)
                    .build(),
            )
            .expect("a free name");
        let panorama_less_material = assets
            .add_named(
                "sky.empty",
                Material::builder("sky.empty").shader(&equirect).build(),
            )
            .expect("a free name");
        let matching_pass = pill_rendering_core::frame::RenderingChainSky::Pass {
            pass_name: "sky".to_owned(),
            shader: Some(equirect),
        };

        assert_eq!(
            decide_sky(&assets, None, &matching_pass),
            SkyDecision::Undeclared,
            "a scene with no sky expects nothing of the rendering chain"
        );
        assert_eq!(
            decide_sky(&assets, Some(drawn_material), &matching_pass),
            SkyDecision::Drawn {
                material: drawn_material
            }
        );
        assert_eq!(
            decide_sky(
                &assets,
                Some(drawn_material),
                &pill_rendering_core::frame::RenderingChainSky::None
            ),
            SkyDecision::NoPass
        );
        assert_eq!(
            decide_sky(
                &assets,
                Some(drawn_material),
                &pill_rendering_core::frame::RenderingChainSky::SwitchedOff {
                    pass_name: "sky".to_owned()
                }
            ),
            SkyDecision::PassSwitchedOff
        );
        assert_eq!(
            decide_sky(
                &assets,
                Some(drawn_material),
                &pill_rendering_core::frame::RenderingChainSky::Pass {
                    pass_name: "sky".to_owned(),
                    shader: Some(cubemap),
                }
            ),
            SkyDecision::ShaderMismatch,
            "a cubemap pass cannot draw an equirect material"
        );
        assert_eq!(
            decide_sky(
                &assets,
                Some(drawn_material),
                &pill_rendering_core::frame::RenderingChainSky::Pass {
                    pass_name: "sky".to_owned(),
                    shader: None,
                }
            ),
            SkyDecision::ShaderMismatch,
            "a pass that names no shader draws no sky"
        );
        assert_eq!(
            decide_sky(&assets, Some(panorama_less_material), &matching_pass),
            SkyDecision::NoPanorama
        );
        assert_eq!(
            decide_sky(&assets, Some(Handle::INVALID), &matching_pass),
            SkyDecision::MaterialUnusable,
            "a handle the store does not hold is not a sky material"
        );
    }

    /// One profile per scene: the component on the lowest entity id supplies
    /// it, whatever order the query yielded the components in, and the count
    /// is what the system reports several times with.
    #[test]
    fn the_profile_on_the_lowest_entity_id_is_the_one_used() {
        let higher_id_profile = Handle::<PostProcessProfile>::from_raw(3, 1);
        let lower_id_profile = Handle::<PostProcessProfile>::from_raw(1, 1);
        let component = |profile| PostProcessingComponent { profile };

        let (profile, count) = declared_profile(
            [
                (42, component(higher_id_profile)),
                (7, component(lower_id_profile)),
            ]
            .into_iter(),
        );
        assert_eq!(count, 2, "both components declared a profile");
        assert_eq!(
            profile,
            Some(lower_id_profile),
            "the entity with the lowest id wins"
        );

        let (none, count) = declared_profile(std::iter::empty());
        assert_eq!(none, None, "a scene with no component declares no profile");
        assert_eq!(count, 0);
    }
}
