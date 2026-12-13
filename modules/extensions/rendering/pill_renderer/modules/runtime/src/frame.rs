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
//! the pass chain, picks the camera, builds the instances and keeps the clocks,
//! and every renderer shares it. This module is the half that knows about
//! *this* world: which resources exist, and how a query hands its rows over.
//!
//! [`RenderFrame`], [`RenderInstance`] and [`ResolvedPass`] are plain data from
//! `pill_renderer_api`, re-exported here.

// Standard library
use std::sync::atomic::{AtomicBool, Ordering};

// External crates
use pill_engine::{system, AssetManager, Entity, Query, Res, ResMut, SystemError};
pub use pill_renderer_api::frame::{
    CullMode, PassKind, PassTarget, RenderFrame, RenderInstance, ResolvedPass,
};

// Current crate
use crate::{
    components::{
        AmbientLightComponent, CameraComponent, DirectionalLightComponent, FogColor, FogComponent,
        MeshRendererComponent, SkyboxComponent, TransformComponent,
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

// =============================================================================
// Types
// =============================================================================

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
fn sky_irradiance(skybox: SkyboxComponent, panorama: &pill_rendering::Texture) -> [f32; 3] {
    let average_radiance = panorama.average_radiance();
    let exposure_over_pi = skybox.exposure.max(0.0) / std::f32::consts::PI;
    [
        average_radiance[0] * exposure_over_pi * skybox.tint[0],
        average_radiance[1] * exposure_over_pi * skybox.tint[1],
        average_radiance[2] * exposure_over_pi * skybox.tint[2],
    ]
}

/// The colour the sky shows at eye level, drawn the way the skybox pass draws
/// it: the panorama's horizon radiance times the sky's exposure and tint.
///
/// Fog blends toward this, so fog and sky stay one environment: swapping or
/// rotating the panorama moves both. There is no division by pi here, unlike
/// the irradiance above, because this is the radiance a viewer sees rather than
/// the light a surface receives.
fn sky_horizon(skybox: SkyboxComponent, panorama: &pill_rendering::Texture) -> [f32; 3] {
    let horizon_radiance = panorama.horizon_radiance();
    let exposure = skybox.exposure.max(0.0);
    [
        horizon_radiance[0] * exposure * skybox.tint[0],
        horizon_radiance[1] * exposure * skybox.tint[1],
        horizon_radiance[2] * exposure * skybox.tint[2],
    ]
}

/// What the scene's sky gives the frame, cached between frames: the light it
/// casts and the colour it shows at eye level.
///
/// Reading a panorama's texels is not something a frame can afford: both
/// answers only move when the sky's texture, exposure or tint does, so they are
/// kept together and recomputed on those three. The cache is one entry deep,
/// because a scene stands in one sky.
fn load_sky_light(assets: &pill_engine::AssetManager, skybox: &SkyboxComponent) -> CachedSkyLight {
    let cached_sky_light = SKY_LIGHT_CACHE.lock().ok().and_then(|cached| *cached);
    if let Some(cached_sky_light) = cached_sky_light {
        if cached_sky_light.texture == skybox.texture
            && cached_sky_light.exposure == skybox.exposure
            && cached_sky_light.tint == skybox.tint
        {
            return cached_sky_light;
        }
    }
    let Some(panorama) = assets.get(skybox.texture) else {
        return CachedSkyLight {
            texture: skybox.texture,
            exposure: skybox.exposure,
            tint: skybox.tint,
            irradiance: [0.0; 3],
            horizon: [0.0; 3],
        };
    };
    let sky_light = CachedSkyLight {
        texture: skybox.texture,
        exposure: skybox.exposure,
        tint: skybox.tint,
        irradiance: sky_irradiance(*skybox, panorama),
        horizon: sky_horizon(*skybox, panorama),
    };
    if let Ok(mut cached) = SKY_LIGHT_CACHE.lock() {
        *cached = Some(sky_light);
    }
    sky_light
}

/// One sky's light, kept so a frame does not read the panorama again.
#[derive(Clone, Copy)]
struct CachedSkyLight {
    texture: pill_engine::Handle<pill_rendering::Texture>,
    exposure: f32,
    tint: [f32; 3],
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
    sky_light: Option<(&SkyboxComponent, CachedSkyLight)>,
) -> pill_renderer_api::FogView {
    let Some(fog) = fog else {
        return pill_renderer_api::FogView::default();
    };
    let color = match fog.requested_fog_color() {
        FogColor::Fixed(color) => color,
        FogColor::Sky => sky_light
            .map(|(_, light)| light.horizon)
            .unwrap_or(fog.color),
    };
    pill_renderer_api::FogView {
        color,
        // The shader squares the density, so a negative one would thicken the
        // fog: clamp it to the zero that draws none.
        density: fog.density.max(0.0),
    }
}

/// The world's lights, its sky and its fog, which the frame is built from.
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
    Query<'w, &'w SkyboxComponent>,
    Query<'w, &'w FogComponent>,
);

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
        (ray_traced_shadows, ray_traced_reflections, editor_icons, mut snapshot_requests),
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
    let Some(assets) = assets.get() else {
        return Ok(());
    };

    // Step 2: Gather this frame's inputs from the world's resources into
    // plain values before the builder runs.
    let frame_inputs_zone = pill_core::profile_scope!("frame: gather inputs");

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
    // chain. A world with no rendering manager appends none, so the frame
    // carries the chain alone.
    let append_pipelines: Vec<pill_rendering::AppendPipeline> = rendering_manager
        .get()
        .map(|rendering_manager| rendering_manager.append_pipelines().cloned().collect())
        .unwrap_or_default();
    drop(frame_inputs_zone);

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
    // The sky's own image and radiance: the average, scaled by its exposure and
    // tint, is what the ambient term carries, and the appearance travels with
    // the texels so a shader can sample the panorama itself. The panorama is read
    // once per frame from the store through a cache; a scene with no sky, or with
    // a handle that no longer resolves, contributes nothing and the ambient term
    // is what it always was.
    let skybox = lights.2.iter_mut().next();
    let sky_light = skybox
        .filter(|skybox| assets.get(skybox.texture).is_some())
        .map(|skybox| (skybox, load_sky_light(assets, skybox)));
    let sky = sky_light.map(|(skybox, light)| pill_renderer_api::SkyView {
        texture: pill_renderer_api::AssetKey(pill_rendering::assets::asset_key(skybox.texture)),
        exposure: skybox.exposure,
        tint: skybox.tint,
        rotation_degrees: skybox.rotation_degrees,
        irradiance: light.irradiance,
    });
    let sky_irradiance = sky.map(|sky| sky.irradiance).unwrap_or([0.0; 3]);
    // The fog's colour: the scene's own, or the horizon of the sky resolved
    // just above, so a scene that changes its sky changes its fog with it.
    let fog = resolve_fog(lights.3.iter_mut().next(), sky_light);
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
            ambient_lights: &ambient_lights,
            sky_irradiance,
            sky,
            fog,
            background,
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
        let skybox = SkyboxComponent {
            texture: pill_engine::Handle::INVALID,
            exposure: 0.5,
            tint: [1.0, 0.5, 0.25],
            rotation_degrees: 0.0,
        };

        // The panorama averages 1.0, 1.0 and 4.0; half of that over pi, tinted.
        let half_exposure_over_pi = 0.5 / std::f32::consts::PI;
        let expected_irradiance = [
            half_exposure_over_pi,
            half_exposure_over_pi * 0.5,
            4.0 * half_exposure_over_pi * 0.25,
        ];
        let measured_irradiance = sky_irradiance(skybox, &texture);
        for (measured_channel, expected_channel) in
            measured_irradiance.into_iter().zip(expected_irradiance)
        {
            assert!(
                (measured_channel - expected_channel).abs() < 1.0e-6,
                "the exposure and the tint scale the sky's light: {measured_channel} against {expected_channel}"
            );
        }
        // Ignoring the exposure would give the untinted average back.
        assert_ne!(
            sky_irradiance(
                SkyboxComponent {
                    exposure: 1.0,
                    ..skybox
                },
                &texture
            ),
            measured_irradiance
        );
        // An unlit sky gives no light, however bright the image is.
        assert_eq!(
            sky_irradiance(
                SkyboxComponent {
                    exposure: 0.0,
                    ..skybox
                },
                &texture
            ),
            [0.0; 3]
        );
    }

    /// The colour fog takes from the sky is the panorama's horizon, scaled the
    /// way the skybox pass draws it: no division by pi, because fog shows a
    /// colour rather than receiving light.
    #[test]
    fn the_sky_horizon_is_scaled_the_way_the_skybox_draws_it() {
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
        let skybox = SkyboxComponent {
            texture: pill_engine::Handle::INVALID,
            exposure: 0.5,
            tint: [1.0, 1.0, 0.5],
            rotation_degrees: 0.0,
        };

        assert_eq!(sky_horizon(skybox, &texture), [2.0, 0.5, 0.0]);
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
        let skybox = SkyboxComponent::default();
        let sky_light = CachedSkyLight {
            texture: pill_engine::Handle::INVALID,
            exposure: 1.0,
            tint: [1.0; 3],
            irradiance: [0.0; 3],
            horizon: [0.9, 0.9, 0.9],
        };

        assert_eq!(
            resolve_fog(Some(&fog), Some((&skybox, sky_light))),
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
        let skybox = SkyboxComponent::default();
        let sky_light = CachedSkyLight {
            texture: pill_engine::Handle::INVALID,
            exposure: 1.0,
            tint: [1.0; 3],
            irradiance: [0.0; 3],
            horizon: [0.7, 0.8, 0.9],
        };

        assert_eq!(
            resolve_fog(Some(&fog), Some((&skybox, sky_light))),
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
}
