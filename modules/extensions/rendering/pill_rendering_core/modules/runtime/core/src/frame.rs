//! Building the frame a renderer draws, from the world it was handed.
//!
//! # Responsibilities
//!
//! - Fill the frame from the values a renderer gathered this update
//!   ([`update_frame`]): the rendering chain, the camera each surface draws through,
//!   the clocks, the debug geometry and the UI.
//! - Turn the game's pipeline into plain passes ([`resolve_passes`]). Entries
//!   that are switched off or point at dead assets are left out, and a rendering chain
//!   whose surface pass is not the last pass is reported in the log.
//! - Pick the camera the primary surface draws through ([`pick_camera`]).
//! - Collect the drawables an editor's snapshot shows ([`collect_instances`]).
//!
//! # Design
//!
//! The frame itself ([`RenderFrame`] and [`ResolvedPass`]) is plain data from
//! `pill_renderer_api`. Every renderer fills it the same way, so the filling
//! code lives here and no renderer repeats it.
//!
//! A renderer's system reads the world's resources and queries, then hands the
//! results to [`update_frame`] as [`FrameInput`] plus the cameras. Nothing in
//! this file reads a world, so the same code runs inside a module image and
//! inside a statically linked build.
//!
//! Filling the frame also decides things the world data does not say on its
//! own: which of several cameras to use, and what each pipeline pass turns
//! into.

// Standard library
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Mutex;

// External crates
use pill_core::telemetry::telemetry_target;
use pill_core::{info, warn};
use pill_engine::{AssetManager, Component, Entity, Handle};
use pill_renderer_api::editor::SelectionOutlines;
use pill_renderer_api::frame::{
    PassKind, PassTarget, PostProcessMaterial, RenderFrame, RenderInstance, ResolvedPass,
};
use pill_renderer_api::lights::DirectionalLightBlock;
use pill_renderer_api::{AppendPass, AssetKey, RenderingChainSource, SurfaceCameras};
use pill_rendering::assets::{
    asset_key, Material, Mesh, PostProcessProfile, RenderPass, RenderingPipeline, Shader,
};
use pill_rendering::components::{
    AmbientLightComponent, CameraComponent, DirectionalLightComponent, FogComponent,
    MeshRendererComponent, PostProcessingComponent, SkyComponent, TransformComponent,
};
use pill_rendering::AppendPipeline;

// =============================================================================
// Constants
// =============================================================================

/// The producer that filled `RenderFrame.ui` on the last frame, so the log
/// reports a change once instead of on every frame.
///
/// This is module state and not a frame field. The frame is plain data shared
/// through the renderer contract, while the producer belongs to the world this
/// code last filled a frame from. A reload gives the image fresh statics, so
/// the next frame logs its producer again.
static LAST_UI_PRODUCER_CODE: AtomicU8 = AtomicU8::new(UI_PRODUCER_UNSET);

/// Whether this renderer image has already said that a scene declares more
/// directional lights than the light block holds.
///
/// The count is a fact about the world, not about one frame, so the log states
/// it once per image instead of on every frame.
static IGNORED_DIRECTIONAL_LIGHTS_REPORTED: AtomicBool = AtomicBool::new(false);

/// No frame has been filled since this image started.
const UI_PRODUCER_UNSET: u8 = 0;
/// The game's own UI.
const UI_PRODUCER_GAME: u8 = 1;
/// No producer: the frame carries no UI.
const UI_PRODUCER_NONE: u8 = 2;

/// The warnings this renderer image last reported about the scene's
/// post-processing, joined, so an unchanged profile reports once instead of
/// every frame. A reload gives the image fresh statics, so the next image says
/// it again.
static REPORTED_POST_PROCESSING: Mutex<Option<String>> = Mutex::new(None);

/// Whether the log already says that no pass of the selected pipeline file exists.
static MISSING_PASSES_REPORTED: AtomicBool = AtomicBool::new(false);

// =============================================================================
// Types
// =============================================================================

/// Everything one frame's update reads from the world, gathered by the
/// renderer's system.
///
/// Each field is either a value copied out of its resource or a reference the
/// caller already holds, so nothing here has to outlive the call. A world
/// without a resource hands over `None` or the empty value, and the frame says
/// what that means: no camera binding, no debug geometry, no outlines, no UI.
pub struct FrameInput<'a> {
    /// The store the rendering chain is resolved from.
    pub assets: &'a AssetManager,
    /// The pipeline the game selected, or `None` when it selected none.
    pub pipeline: Option<Handle<RenderingPipeline>>,
    /// The pipelines owners appended after every surface's rendering chain, in the order
    /// they run.
    pub append_pipelines: &'a [AppendPipeline],
    /// This frame's duration in seconds, when the world carries a clock.
    pub delta_seconds: Option<f32>,
    /// What systems debug-drew for this frame, already aged by this frame's
    /// step.
    pub debug: pill_renderer_api::DebugFrame,
    /// The entities an editor asked to outline.
    pub outlines: SelectionOutlines,
    /// The snapshots asked for since the last frame.
    pub snapshot_requests: Vec<pill_renderer_api::editor::SnapshotRequest>,
    /// The cameras bound to surfaces, when a frontend binds any.
    pub surface_cameras: Option<&'a SurfaceCameras>,
    /// The UI a producer published this update. `Some` means a producer owns
    /// the frame's UI, even when it drew nothing; `None` means the world has
    /// none.
    pub ui: Option<pill_ui_frame::UiFrame>,
    /// The directional lights the world declares, in entity order. Only the
    /// first [`DIRECTIONAL_LIGHT_CAPACITY`](pill_renderer_api::DIRECTIONAL_LIGHT_CAPACITY)
    /// reach the frame.
    pub directional_lights: &'a [(TransformComponent, DirectionalLightComponent)],
    /// The ambient lights the world declares. Their colours and intensities
    /// are summed into one term.
    pub ambient_lights: &'a [AmbientLightComponent],
    /// The panorama the scene's sky draws, with the light it casts, already
    /// scaled by its exposure and tint: the panorama's average radiance is what
    /// a surface facing the whole sky receives, and it is kept beside the image
    /// so the two cannot disagree.
    ///
    /// Its irradiance joins the same ambient term the ambient lights feed, so a
    /// lit shader reads one value whether the scene stands in a sky named by a
    /// [`Sky`](crate::SkyComponent), in ambient lights, or in both. `None`
    /// is a scene with no sky, and then the frame is what it always was.
    pub sky: Option<pill_renderer_api::SkyView>,
    /// The post-processing profile the scene names, when it names one.
    ///
    /// [`update_frame`] resolves it to the materials that match a running
    /// fullscreen pass's shader and carries those on the frame. `None` leaves
    /// every pass drawing with the values its rendering chain gives it.
    pub post_processing: Option<Handle<PostProcessProfile>>,
    /// The fog the scene declares, its colour already resolved from the colour
    /// the scene asked for or from the sky's horizon. A zero density draws no
    /// fog and leaves the picture as it was.
    pub fog: pill_renderer_api::FogView,
    /// The colour the frame starts from, which is what a scene with no sky
    /// shows behind its geometry. A scene's sky draws over it.
    pub background: [f32; 4],
}

impl<'a> FrameInput<'a> {
    /// The input a world with nothing to say hands over: every optional value
    /// empty and every collection empty, for the store the frame reads.
    ///
    /// A caller fills the fields it has values for with struct-update syntax,
    /// so a field added here is one line below rather than one line at every
    /// caller.
    pub fn new(assets: &'a AssetManager) -> Self {
        Self {
            assets,
            pipeline: None,
            append_pipelines: &[],
            delta_seconds: None,
            debug: pill_renderer_api::DebugFrame::default(),
            outlines: SelectionOutlines::default(),
            snapshot_requests: Vec::new(),
            surface_cameras: None,
            ui: None,
            directional_lights: &[],
            ambient_lights: &[],
            sky: None,
            post_processing: None,
            fog: pill_renderer_api::FogView::default(),
            background: pill_renderer_api::DEFAULT_BACKGROUND,
        }
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Builds the key the frame uses for `asset_handle`.
///
/// The asset layer packs the handle into a number; the renderer contract
/// carries that value as an [`AssetKey`].
pub fn frame_asset_key<T: pill_engine::Asset>(asset_handle: Handle<T>) -> AssetKey {
    AssetKey(asset_key(asset_handle))
}

/// The selected pipeline file, unless every pass it lists is missing, as in a project that names
/// the engine's passes by guid: those are code. The default pipeline then draws.
pub fn drawable_files(
    assets: &AssetManager,
    selected: Option<Handle<RenderingPipeline>>,
) -> Option<Handle<RenderingPipeline>> {
    let files = selected.and_then(|handle| assets.get(handle));
    let all_missing = files.is_some_and(|files| {
        let mut passes = files.passes.iter();
        !files.passes.is_empty() && passes.all(|entry| assets.get(entry.pass).is_none())
    });
    if all_missing && !MISSING_PASSES_REPORTED.load(Ordering::Relaxed) {
        warn!(
            target: telemetry_target::RENDERING,
            "no pass of the selected pipeline file exists; the default pipeline draws instead"
        );
    }
    MISSING_PASSES_REPORTED.store(all_missing, Ordering::Relaxed);
    selected.filter(|_| !all_missing)
}

/// Returns the rendering chain this frame should run, taken from the pipeline the
/// game selected.
///
/// Only passes that are switched on and whose handle still resolves are kept.
/// They are sorted by their `order` value, and passes with the same `order`
/// keep the order the pipeline lists them in. A game can therefore list its
/// passes in the order it wants, and only a pass inserted later needs an
/// explicit `order`.
///
/// A pass can be switched off in two places, and both are the game's own
/// choice rather than a fault: on the pipeline entry, which affects only this
/// rendering chain, or on the pass asset itself, which affects every rendering chain that names it.
///
/// With no pipeline, or one whose handle no longer resolves, the result is the
/// built-in pass alone.
pub fn resolve_passes(
    assets: &AssetManager,
    pipeline: Option<Handle<RenderingPipeline>>,
) -> Vec<ResolvedPass> {
    let Some(pipeline) = pipeline.and_then(|handle| assets.get(handle)) else {
        // The handle exists but no longer resolves: the pipeline asset was
        // removed after the game selected it. That earns a warning, because
        // the game asked for a rendering chain and lost it. A game that never selected a
        // pipeline is not news. Both fall back to the built-in pass.
        if pipeline.is_some() {
            warn!(
                target: telemetry_target::RENDERING,
                "the pipeline the manager holds no longer resolves; running the built-in pass"
            );
        }
        return vec![ResolvedPass::builtin()];
    };

    let mut stale_pass_handle_count = 0usize;
    let mut passes = Vec::with_capacity(pipeline.passes.len());
    for entry in &pipeline.passes {
        // The pipeline entry is switched off, so this rendering chain leaves the pass out.
        if !entry.enabled {
            continue;
        }
        let Some(pass) = assets.get(entry.pass) else {
            stale_pass_handle_count += 1;
            continue;
        };
        // The pass asset itself is switched off, which hides it from every
        // rendering chain that names it.
        if !pass.enabled {
            continue;
        }

        // A pass with no shader of its own leaves `ResolvedPass::shader` empty,
        // and the renderer draws each instance through its own material
        // pipeline.
        let shader = (pass.shader != Handle::INVALID).then(|| frame_asset_key(pass.shader));
        let parameters = pass.parameters.clone();
        let textures = pass
            .textures
            .iter()
            .map(|(slot, texture_handle)| (slot.clone(), frame_asset_key(*texture_handle)))
            .collect();

        passes.push(ResolvedPass {
            name: pass.name.clone(),
            shader,
            settings: pass.settings.clone(),
            parameters,
            inputs: pass.inputs.clone(),
            textures,
        });
    }
    if stale_pass_handle_count > 0 {
        warn!(
            target: telemetry_target::RENDERING,
            stale_passes = stale_pass_handle_count,
            passes = pipeline.passes.len(),
            "pass handles no longer resolve and are left out of the rendering chain"
        );
    }
    passes.sort_by_key(|pass| pass.settings.order);

    // A pass that writes the surface has to run last, or the window shows
    // something other than what the rendering chain produced. Checking that here, where
    // the rendering chain changes, reports it once instead of once a frame.
    let surface_pass_positions: Vec<usize> = passes
        .iter()
        .enumerate()
        .filter(|(_, pass)| matches!(pass.settings.target, PassTarget::Surface))
        .map(|(index, _)| index)
        .collect();
    let is_surface_pass_last =
        surface_pass_positions.len() == 1 && surface_pass_positions[0] + 1 == passes.len();
    if !surface_pass_positions.is_empty() && !is_surface_pass_last {
        warn!(
            target: telemetry_target::RENDERING,
            positions = %surface_pass_positions
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", "),
            surface_passes = surface_pass_positions.len(),
            "more than one surface pass, or one before the end; only the last pass's writes reach the window"
        );
    }
    passes
}

/// The sky a rendering chain runs, as its authored pass declares it.
///
/// The rendering chain's sky pass names the shader of the kind of sky the rendering chain accepts;
/// the scene names the material. Comparing the two is what decides whether the
/// pass draws, and this is the half the renderer can read without resolving the
/// rendering chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RenderingChainSky {
    /// The rendering chain runs no sky pass at all.
    None,
    /// The rendering chain holds a sky pass, and it is switched off.
    SwitchedOff { pass_name: String },
    /// The rendering chain runs this sky pass.
    Pass {
        /// The pass's name, for the log.
        pass_name: String,
        /// The shader the pass draws with, or `None` when it names none.
        shader: Option<Handle<Shader>>,
    },
}

/// Returns the sky pass a rendering chain runs first, or why it runs none.
///
/// The rule is the one [`resolve_passes`] applies: a switched-off pipeline entry
/// or a switched-off pass is left out, and the rest run in `order`, with equal
/// orders keeping the pipeline's order. Only the first sky pass counts - one
/// sky per frame - and the others are ignored.
///
/// A pipeline that no longer resolves runs the built-in pass, which has no sky.
pub fn rendering_chain_sky(
    assets: &AssetManager,
    pipeline: Option<Handle<RenderingPipeline>>,
) -> RenderingChainSky {
    let Some(pipeline) = pipeline.and_then(|handle| assets.get(handle)) else {
        return RenderingChainSky::None;
    };
    let mut first_running: Option<(&RenderPass, usize)> = None;
    let mut switched_off_pass_name: Option<String> = None;
    for (entry_index, entry) in pipeline.passes.iter().enumerate() {
        let Some(pass) = assets.get(entry.pass) else {
            continue;
        };
        if pass.settings.kind != PassKind::Sky {
            continue;
        }
        if !entry.enabled || !pass.enabled {
            switched_off_pass_name.get_or_insert_with(|| pass.name.clone());
            continue;
        }
        // The first by `order`, and the earlier entry among equal orders, which
        // is the order the sort in `resolve_passes` leaves them in.
        let is_earlier = match first_running {
            None => true,
            Some((earlier, earlier_index)) => {
                (pass.settings.order, entry_index) < (earlier.settings.order, earlier_index)
            }
        };
        if is_earlier {
            first_running = Some((pass, entry_index));
        }
    }
    if let Some((pass, _)) = first_running {
        return RenderingChainSky::Pass {
            pass_name: pass.name.clone(),
            shader: (pass.shader != Handle::INVALID).then_some(pass.shader),
        };
    }
    match switched_off_pass_name {
        Some(pass_name) => RenderingChainSky::SwitchedOff { pass_name },
        None => RenderingChainSky::None,
    }
}

/// The scene's post-processing materials, one per shader. `files` are the passes of the selected
/// pipeline file: a material none of them draws with is reported once and left out.
fn resolve_post_processing(
    assets: &AssetManager,
    profile: Option<Handle<PostProcessProfile>>,
    files: Option<&[ResolvedPass]>,
) -> Vec<PostProcessMaterial> {
    let Some(profile_handle) = profile else {
        report_post_processing_warnings(Vec::new());
        return Vec::new();
    };
    let Some(profile) = assets.get(profile_handle) else {
        report_post_processing_warnings(vec![
            "the scene's post-processing is not drawn: the profile does not resolve".to_owned(),
        ]);
        return Vec::new();
    };

    let mut materials = Vec::with_capacity(profile.materials.len());
    let mut warnings = Vec::new();
    let mut supplied_shaders: Vec<AssetKey> = Vec::with_capacity(profile.materials.len());
    for entry in &profile.materials {
        let Some(material) = assets.get(entry.material) else {
            warnings.push(
                "a post-processing material in the profile does not resolve; its pass keeps its own values"
                    .to_owned(),
            );
            continue;
        };
        if material.shader == Handle::INVALID {
            warnings.push(format!(
                "post-processing material `{}` names no shader, so no pass draws with it",
                material.name
            ));
            continue;
        }
        let shader_key = frame_asset_key(material.shader);
        match assets.get(material.shader) {
            Some(shader) => {
                let unset_slots: Vec<&str> = shader
                    .parameter_slots
                    .keys()
                    .filter(|slot| !material.parameters.contains_key(*slot))
                    .map(String::as_str)
                    .collect();
                if !unset_slots.is_empty() {
                    warnings.push(format!(
                        "post-processing material `{}` leaves `{}` unset; they draw as zero",
                        material.name,
                        unset_slots.join(", ")
                    ));
                }
            }
            None => warnings.push(format!(
                "post-processing material `{}` names a shader that is not loaded; nothing draws with it",
                material.name
            )),
        }
        let draws_with_it = |pass: &ResolvedPass| {
            pass.settings.kind == PassKind::Fullscreen && pass.shader == Some(shader_key)
        };
        if files.is_some_and(|files| !files.iter().any(draws_with_it)) {
            warnings.push(format!(
                "post-processing material `{}` names no running pass's shader; nothing draws with it",
                material.name
            ));
            continue;
        }
        if supplied_shaders.contains(&shader_key) {
            warnings.push(format!(
                "post-processing material `{}` names a shader another material already supplies; the first one is used",
                material.name
            ));
            continue;
        }
        supplied_shaders.push(shader_key);
        materials.push(PostProcessMaterial {
            shader: shader_key,
            material: frame_asset_key(entry.material),
            name: material.name.clone(),
        });
    }
    report_post_processing_warnings(warnings);
    materials
}

/// Reports the post-processing warnings once per distinct set.
///
/// The set is a fact about the scene and the rendering chain, not about one frame, so it
/// is stated once and stated again only when it changes. An empty set clears
/// the record, so a profile that is fixed and then breaks again is reported.
fn report_post_processing_warnings(warnings: Vec<String>) {
    let signature = warnings.join("\n");
    let Ok(mut reported) = REPORTED_POST_PROCESSING.lock() else {
        return;
    };
    if reported.as_deref() == Some(signature.as_str()) {
        return;
    }
    for warning in &warnings {
        warn!(
            target: telemetry_target::RENDERING,
            problem = warning.as_str(),
            "the scene's post-processing is not fully applied"
        );
    }
    *reported = Some(signature);
}

/// Returns the passes the frame runs after each surface's rendering chain.
///
/// Each owner's pipeline is resolved the same way the rendering chain is, and every pass
/// it yields carries the owner's choice of surfaces. The passes stay in the
/// order the manager hands the pipelines over, which is by `order` and then by
/// owner name, so they run in the order their owners asked for.
///
/// An owner whose pipeline no longer resolves appends nothing. The frame logs
/// that instead of running the built-in pass a second time, which is what the
/// rendering chain fallback would do.
pub fn resolve_append_passes(
    assets: &AssetManager,
    append_pipelines: &[AppendPipeline],
) -> Vec<AppendPass> {
    let mut passes = Vec::new();
    for append_pipeline in append_pipelines {
        if assets.get(append_pipeline.pipeline).is_none() {
            warn!(
                target: telemetry_target::RENDERING,
                owner = append_pipeline.owner_package.as_str(),
                "an appended pipeline no longer resolves and is left out"
            );
            continue;
        }
        for pass in resolve_passes(assets, Some(append_pipeline.pipeline)) {
            passes.push(AppendPass {
                pass,
                surfaces: append_pipeline.surfaces,
            });
        }
    }
    passes
}

/// Picks the camera the primary surface draws through, out of every enabled
/// camera in the world.
///
/// The highest `priority` wins. When two cameras share the highest priority,
/// the one with the lowest entity id wins, so the choice stays the same from
/// frame to frame while the same cameras exist, whatever order the query walks
/// them in. `None` means no camera is enabled; the primary surface is then
/// drawn only if a camera is bound to it.
pub fn pick_camera(
    cameras: impl IntoIterator<Item = (u64, CameraComponent, TransformComponent)>,
) -> Option<(CameraComponent, TransformComponent)> {
    let mut selected_camera: Option<(u64, CameraComponent, TransformComponent)> = None;
    for (entity, camera, transform) in cameras {
        if !camera.enabled {
            continue;
        }
        let should_select_camera = match &selected_camera {
            Some((selected_entity, selected_camera_component, _)) => {
                camera.priority > selected_camera_component.priority
                    || (camera.priority == selected_camera_component.priority
                        && entity < *selected_entity)
            }
            None => true,
        };
        if should_select_camera {
            selected_camera = Some((entity, camera, transform));
        }
    }
    selected_camera.map(|(_, camera, transform)| (camera, transform))
}

/// Adds one instance to `instances` for every drawable the world offers, which
/// is what an editor's snapshot request carries.
///
/// A hidden drawable, or one whose mesh or material handle no longer points
/// at an asset, is left out, so a dead handle draws nothing instead of failing
/// the frame. Each instance carries the material's rendering order, which the
/// renderer uses when it builds its draw queue.
///
/// The mesh and material pair resolved for the previous drawable is kept. Many
/// drawables share one mesh and one material and usually sit next to each other
/// in an archetype, so one lookup serves the whole run. Those lookups are the
/// expensive part of this loop once thousands of draws share one pair.
pub fn collect_instances(
    assets: &AssetManager,
    drawables: impl IntoIterator<Item = (Entity, TransformComponent, MeshRendererComponent)>,
    instances: &mut Vec<RenderInstance>,
) {
    let meshes = assets.slots::<Mesh>();
    let materials = assets.slots::<Material>();
    let mut last_resolved_pair: Option<(Handle<Mesh>, Handle<Material>, Option<u8>)> = None;
    for (entity, transform, mesh_renderer) in drawables {
        if mesh_renderer.hidden {
            continue;
        }
        let rendering_order = match last_resolved_pair {
            Some((mesh, material, rendering_order))
                if mesh == mesh_renderer.mesh && material == mesh_renderer.material =>
            {
                rendering_order
            }
            _ => {
                let rendering_order = materials
                    .get(mesh_renderer.material)
                    .filter(|_| meshes.contains(mesh_renderer.mesh))
                    .map(|material| material.rendering_order);
                last_resolved_pair =
                    Some((mesh_renderer.mesh, mesh_renderer.material, rendering_order));
                rendering_order
            }
        };
        let Some(rendering_order) = rendering_order else {
            continue;
        };
        instances.push(RenderInstance {
            entity,
            transform,
            mesh: frame_asset_key(mesh_renderer.mesh),
            material: frame_asset_key(mesh_renderer.material),
            rendering_order,
        });
    }
}

/// Fills `light_block` from the lights the world declares.
///
/// The directional lights keep the order they arrive in, which the caller sorts
/// by entity id, and only the first
/// [`DIRECTIONAL_LIGHT_CAPACITY`](pill_renderer_api::DIRECTIONAL_LIGHT_CAPACITY)
/// fit. Each light gets the unit vector from a surface toward it: the entity's
/// forward axis (`-Z` rotated) reversed and normalised. A light therefore
/// shines along its own forward axis. A rotation that is not finite or has no
/// length reads as the identity, the same rule the instance matrix follows.
///
/// Ambient lights add up, each one contributing its colour times its
/// intensity. A world with neither kind of light leaves the block empty, so lit
/// surfaces receive no light.
///
/// Returns how many directional lights did not fit, so the caller can report
/// that once instead of dropping them without a word.
pub fn fill_light_block(
    light_block: &mut pill_renderer_api::LightBlock,
    directional_lights: &[(TransformComponent, DirectionalLightComponent)],
    ambient_lights: &[AmbientLightComponent],
) -> usize {
    *light_block = pill_renderer_api::LightBlock::new();
    let mut unplaced_light_count = 0;
    for (transform, light) in directional_lights {
        let directional_light_block = DirectionalLightBlock {
            direction: direction_toward_light(transform.rotation),
            intensity: light.intensity,
            colour: light.color,
            casts_shadows: if light.casts_shadows { 1.0 } else { 0.0 },
        };
        if !light_block.push_directional(directional_light_block) {
            unplaced_light_count += 1;
        }
    }
    for ambient_light in ambient_lights {
        light_block.add_ambient(ambient_light.color, ambient_light.intensity);
    }
    unplaced_light_count
}

/// Returns the unit vector from a surface toward a light whose entity has the
/// rotation `rotation`.
///
/// A directional light shines along its entity's forward axis, which is `-Z`
/// rotated. Shading needs the direction toward the light, so this is the
/// entity's `+Z` axis, normalised.
fn direction_toward_light(rotation: [f32; 4]) -> [f32; 3] {
    let rotation = glam::Quat::from_array(pill_engine::common_components::rotation_or_identity(
        rotation,
    ));
    (rotation * glam::Vec3::Z).normalize_or_zero().to_array()
}

/// Returns the shared names of the components a renderer's frame system reads.
///
/// `RenderCapabilities::consumed_components` carries them. The host compares
/// that list with the render components a project uses and warns about any the
/// renderer ignores. The names come from the component types themselves rather
/// than from string literals, so they cannot drift from the types.
pub fn consumed_component_names() -> Vec<String> {
    [
        TransformComponent::shared_name(),
        CameraComponent::shared_name(),
        MeshRendererComponent::shared_name(),
        DirectionalLightComponent::shared_name(),
        AmbientLightComponent::shared_name(),
        SkyComponent::shared_name(),
        PostProcessingComponent::shared_name(),
        FogComponent::shared_name(),
    ]
    .into_iter()
    .flatten()
    .map(str::to_owned)
    .collect()
}

/// Fills `frame` from one update's worth of world values.
///
/// The rendering chain is resolved again only when the asset revision, the
/// pipeline's key or the list of appended pipelines moves, so most frames reuse
/// the previous result. Everything else is rebuilt every frame: the clock, the
/// debug geometry, the surfaces' cameras and the UI. Each renderer keeps the
/// drawables in its own [`crate::scene::SceneData`].
///
/// `cameras` yields every camera in the world as `(entity, camera, transform)`.
/// A world with no enabled camera still gets a frame, but the primary surface
/// has no view unless a camera is bound to it, and a renderer skips a frame
/// that has no views at all.
pub fn update_frame(
    frame: &mut RenderFrame,
    frame_input: FrameInput<'_>,
    cameras: impl IntoIterator<Item = (Entity, CameraComponent, TransformComponent)>,
) {
    let assets = frame_input.assets;

    // Step 1: Read the pipeline and resolve the rendering chain when its inputs moved.
    // Read the pipeline every frame, because a game can set one, or switch a
    // pass inside one, between any two frames. Resolve the rendering chain again only
    // when the pipeline key, the appended pipelines or the asset revision
    // moved, because resolving copies every pass's strings and maps. Each
    // re-resolve adds one to `rendering_chain_generation`, which tells the renderer
    // whether the rendering chain it built is still this rendering chain.
    //
    // The scene's sky is not part of that key: it is carried by the frame and
    // bound by the renderer, so a scene that swaps it changes no rendering chain.
    let rendering_chain_source = RenderingChainSource {
        revision: assets.revision(),
        pipeline: frame_input.pipeline.map(frame_asset_key),
        append_pipelines: frame_input
            .append_pipelines
            .iter()
            .map(|append_pipeline| frame_asset_key(append_pipeline.pipeline))
            .collect(),
    };
    if frame.rendering_chain_source.as_ref() != Some(&rendering_chain_source) {
        let _passes_scope = pill_core::profile_scope!("frame: resolve passes");
        frame.passes = resolve_passes(assets, frame_input.pipeline);
        frame.append_passes = resolve_append_passes(assets, frame_input.append_pipelines);
        frame.rendering_chain_source = Some(rendering_chain_source);
        frame.rendering_chain_generation = frame.rendering_chain_generation.wrapping_add(1);
    }

    // Step 2: Copy this update's values into the frame: the clock, the debug
    // geometry, the outlines and the lights.
    frame.sequence = frame.sequence.wrapping_add(1);
    if let Some(delta_seconds) = frame_input.delta_seconds {
        // Add the step to the frame's own clock instead of reading the world's,
        // because a shader is handed this value: it should grow by the same
        // step the game's update saw.
        frame.delta_seconds = delta_seconds;
        frame.seconds += frame.delta_seconds;
    }
    frame.debug = frame_input.debug;
    frame.outlines = frame_input.outlines;
    frame.snapshot_requests = frame_input.snapshot_requests;

    if fill_light_block(
        &mut frame.lights,
        frame_input.directional_lights,
        frame_input.ambient_lights,
    ) > 0
    {
        report_ignored_directional_lights();
    }
    // The sky's own radiance, carried beside its image, joins that ambient term,
    // so a scene lit by a sky needs no ambient light to keep its shadows from
    // going black.
    if let Some(sky) = frame_input.sky {
        if sky.irradiance != [0.0; 3] {
            frame.lights.add_ambient(sky.irradiance, 1.0);
        }
    }
    // The same sky's image, which the ray tracing path samples by direction.
    frame.sky = frame_input.sky;
    // The scene's post-processing materials, each matched to a running pass by
    // the shader both name. Resolved every frame like the sky: a scene can swap
    // its profile between any two frames, and nothing about the rendering chain moves
    // when it does.
    let files = frame_input.pipeline.map(|_| &frame.passes[..]);
    frame.post_processing = resolve_post_processing(assets, frame_input.post_processing, files);
    frame.fog = frame_input.fog;
    frame.background = frame_input.background;

    // Step 3: Choose a camera for each surface, and the surfaces the editor
    // draws on.
    let cameras_scope = pill_core::profile_scope!("frame: cameras");
    let world_cameras: Vec<(Entity, CameraComponent, TransformComponent)> =
        cameras.into_iter().collect();
    // A binding for the primary surface chooses its camera outright. Without
    // one, the camera is picked from every enabled camera in the world;
    // [`pick_camera`] says which one wins when several are enabled.
    let primary_surface_binding = frame_input.surface_cameras.and_then(|surface_cameras| {
        surface_cameras
            .bindings
            .get(&pill_renderer_api::SurfaceId::PRIMARY)
    });
    let selected_camera = match primary_surface_binding {
        Some(binding) => {
            pill_renderer_api::resolve_camera_binding(binding, world_cameras.iter().copied())
                .map(|view| (view.camera, view.transform))
        }
        None => pick_camera(
            world_cameras
                .iter()
                .map(|(entity, camera, transform)| (entity.id(), *camera, *transform)),
        ),
    };
    // One entry per surface that has a camera. The primary surface takes the
    // camera chosen above, and every other surface takes the camera its binding
    // resolves to. A surface with no camera is left out, and draws nothing.
    frame.surface_views.clear();
    if let Some((camera, transform)) = selected_camera {
        frame.surface_views.insert(
            pill_renderer_api::SurfaceId::PRIMARY,
            pill_renderer_api::SurfaceView { camera, transform },
        );
    }
    if let Some(surface_cameras) = frame_input.surface_cameras {
        for (surface, binding) in &surface_cameras.bindings {
            if *surface == pill_renderer_api::SurfaceId::PRIMARY {
                continue;
            }
            if let Some(view) =
                pill_renderer_api::resolve_camera_binding(binding, world_cameras.iter().copied())
            {
                frame.surface_views.insert(*surface, view);
            }
        }
    }
    // The scene grid's finest level, colour and line width, when a frontend
    // turned the grid on and at least one surface is bound to a view camera. Only those
    // view-bound surfaces draw the grid, and they are the editor views listed
    // below; a surface drawn through a world camera never draws it.
    let scene_grid = frame_input
        .surface_cameras
        .and_then(pill_renderer_api::editor::frame_grid);
    frame.grid_cell_size = scene_grid.map(|grid| grid.cell_size);
    frame.grid_colour = scene_grid
        .map(|grid| grid.colour)
        .unwrap_or(pill_renderer_api::editor::DEFAULT_GRID_COLOUR);
    frame.grid_line_width = scene_grid
        .map(|grid| grid.line_width)
        .unwrap_or(pill_renderer_api::editor::DEFAULT_GRID_LINE_WIDTH);
    // The surfaces the editor draws its own gizmo handles and selection
    // outlines on. This is the view-bound set whether the grid is on or off, so
    // switching the grid off never moves the gizmo onto the game's surface.
    frame.editor_views = frame_input
        .surface_cameras
        .map(pill_renderer_api::editor::editor_view_surfaces)
        .unwrap_or_default();
    frame.gbuffer_debug_view = frame_input
        .surface_cameras
        .filter(|_| !frame.editor_views.is_empty())
        .and_then(|surface_cameras| surface_cameras.gbuffer_debug_view);
    drop(cameras_scope);

    // Step 4: Publish the frame's UI.
    // The frame's UI comes from the world's only producer. When a producer did
    // publish this update, the frame carries what it published even if it drew
    // nothing: a game that owns the UI must not have an empty frame read as "no
    // UI". A world with no producer carries no UI. The log names the producer
    // once, when it changes.
    match frame_input.ui {
        Some(ui) => {
            frame.ui = ui;
            report_ui_producer_change(UI_PRODUCER_GAME, "game");
        }
        None => {
            frame.ui.clear();
            report_ui_producer_change(UI_PRODUCER_NONE, "none");
        }
    }
}

/// Reports once that a scene declares more directional lights than the block
/// holds, so the extra lights are known to be ignored rather than dropped
/// without a word.
fn report_ignored_directional_lights() {
    if !IGNORED_DIRECTIONAL_LIGHTS_REPORTED.swap(true, Ordering::Relaxed) {
        warn!(
            target: telemetry_target::RENDERING,
            capacity = pill_renderer_api::DIRECTIONAL_LIGHT_CAPACITY,
            "the scene declares more directional lights than the light block holds; the extra lights are ignored"
        );
    }
}

/// Records which producer filled the frame, logging its name when that changed.
fn report_ui_producer_change(producer_code: u8, producer_name: &str) {
    if LAST_UI_PRODUCER_CODE.swap(producer_code, Ordering::Relaxed) != producer_code {
        info!(
            target: telemetry_target::UI,
            "producer={producer_name}"
        );
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    use pill_renderer_api::frame::PassKind;
    use pill_renderer_api::SkyView;
    use pill_rendering::assets::{
        MaterialParameter, Mesh, PipelinePass, RenderPass, Shader, Texture, TextureType,
    };

    // =========================================================================
    // The rendering chain
    // =========================================================================

    #[test]
    fn a_game_with_no_pipeline_runs_the_built_in_pass() {
        let assets = AssetManager::new();

        let passes = resolve_passes(&assets, None);

        assert_eq!(passes.len(), 1);
        assert_eq!(passes[0].name, "builtin.default");
        assert_eq!(passes[0].shader, None);
        assert_eq!(passes[0].settings.kind, PassKind::Geometry);
        assert_eq!(passes[0].settings.target, PassTarget::Surface);
    }

    #[test]
    fn a_rendering_chain_entry_switched_off_is_left_out() {
        let mut assets = AssetManager::new();
        let kept_pass = assets
            .add_named("kept", RenderPass::new("kept"))
            .expect("a free name");
        let left_out_pass = assets
            .add_named("left_out", RenderPass::new("left_out"))
            .expect("a free name");
        let mut pipeline = RenderingPipeline::new().with_pass(kept_pass);
        pipeline.passes.push(PipelinePass {
            pass: left_out_pass,
            enabled: false,
        });
        let pipeline_handle = assets
            .add_named("rendering_chain", pipeline)
            .expect("a free name");

        let passes = resolve_passes(&assets, Some(pipeline_handle));

        assert_eq!(
            passes
                .iter()
                .map(|pass| pass.name.as_str())
                .collect::<Vec<_>>(),
            ["kept"],
            "the entry this rendering chain switched off is left out, and the pass asset itself stays on"
        );
    }

    #[test]
    fn the_rendering_chain_runs_in_order_and_leaves_out_disabled_passes() {
        let mut assets = AssetManager::new();
        let second = assets
            .add_named("second", RenderPass::new("second").with_order(1))
            .expect("a free name");
        let first = assets
            .add_named("first", RenderPass::new("first"))
            .expect("a free name");
        let disabled_pass = assets
            .add_named("off", RenderPass::new("off").with_enabled(false))
            .expect("a free name");
        let pipeline = assets
            .add_named(
                "rendering_chain",
                RenderingPipeline::new()
                    .with_pass(second)
                    .with_pass(first)
                    .with_pass(disabled_pass),
            )
            .expect("a free name");

        let passes = resolve_passes(&assets, Some(pipeline));

        assert_eq!(
            passes
                .iter()
                .map(|pass| pass.name.as_str())
                .collect::<Vec<_>>(),
            ["first", "second"],
            "the disabled pass is left out and order beats pipeline order"
        );
    }

    #[test]
    fn a_pass_that_names_a_shader_carries_its_key() {
        let mut assets = AssetManager::new();
        let shader = assets
            .add_named(
                "pbr",
                Shader::new("pbr")
                    .with_wgsl("vertex", "fragment")
                    .with_engine_parameters(true)
                    .with_camera_parameters(true)
                    .build()
                    .expect("the stages are in memory"),
            )
            .expect("a free name");
        let pass = assets
            .add_named("opaque", RenderPass::new("opaque").with_shader(shader))
            .expect("a free name");
        let pipeline = assets
            .add_named("rendering_chain", RenderingPipeline::new().with_pass(pass))
            .expect("a free name");

        let passes = resolve_passes(&assets, Some(pipeline));

        assert_eq!(passes.len(), 1);
        assert_eq!(passes[0].shader, Some(frame_asset_key(shader)));
    }

    #[test]
    fn a_pass_that_binds_a_texture_carries_its_key() {
        let mut assets = AssetManager::new();
        let texture = assets
            .add_named(
                "grain",
                Texture::from_rgba("grain", TextureType::Color, vec![0, 0, 0, 255], 1, 1)
                    .expect("a 1x1 RGBA tile"),
            )
            .expect("a free name");
        let pass = assets
            .add_named(
                "lens",
                RenderPass::new("lens").with_texture("grain", texture),
            )
            .expect("a free name");
        let pipeline = assets
            .add_named("rendering_chain", RenderingPipeline::new().with_pass(pass))
            .expect("a free name");

        let passes = resolve_passes(&assets, Some(pipeline));

        assert_eq!(passes.len(), 1);
        assert_eq!(
            passes[0].textures.get("grain"),
            Some(&frame_asset_key(texture))
        );
    }

    #[test]
    fn a_pass_that_sets_a_parameter_carries_it() {
        let mut assets = AssetManager::new();
        let pass = assets
            .add_named(
                "lit",
                RenderPass::new("lit")
                    .with_kind(PassKind::Geometry)
                    .with_parameter("sky_rotation", MaterialParameter::Scalar(90.0)),
            )
            .expect("a free name");
        let pipeline = assets
            .add_named("rendering_chain", RenderingPipeline::new().with_pass(pass))
            .expect("a free name");

        let passes = resolve_passes(&assets, Some(pipeline));

        assert_eq!(passes.len(), 1);
        assert_eq!(
            passes[0].parameters.get("sky_rotation"),
            Some(&MaterialParameter::Scalar(90.0))
        );
    }

    #[test]
    fn a_pipeline_handle_that_no_longer_resolves_falls_back_to_the_built_in_pass() {
        let mut assets = AssetManager::new();
        let pass = assets
            .add_named("only", RenderPass::new("only"))
            .expect("a free name");
        let pipeline = assets
            .add_named("rendering_chain", RenderingPipeline::new().with_pass(pass))
            .expect("a free name");
        assets.remove(pipeline);

        let passes = resolve_passes(&assets, Some(pipeline));

        assert_eq!(passes.len(), 1);
        assert_eq!(passes[0].name, "builtin.default");
    }

    #[test]
    fn a_pass_handle_that_no_longer_resolves_is_left_out_of_the_rendering_chain() {
        let mut assets = AssetManager::new();
        let pass = assets
            .add_named("gone", RenderPass::new("gone"))
            .expect("a free name");
        let pipeline = assets
            .add_named("rendering_chain", RenderingPipeline::new().with_pass(pass))
            .expect("a free name");
        assets.remove(pass);

        let passes = resolve_passes(&assets, Some(pipeline));

        assert!(
            passes.is_empty(),
            "a rendering chain whose only pass is gone resolves to nothing"
        );
    }

    // =========================================================================
    // The camera
    // =========================================================================

    fn camera(priority: i32, enabled: bool, vertical_fov: f32) -> CameraComponent {
        CameraComponent {
            priority,
            enabled,
            vertical_fov,
            ..CameraComponent::default()
        }
    }

    #[test]
    fn the_highest_priority_camera_is_selected() {
        let selected_camera = pick_camera([
            (1, camera(0, true, 60.0), TransformComponent::default()),
            (2, camera(5, true, 42.0), TransformComponent::default()),
        ]);

        assert_eq!(
            selected_camera.map(|(camera, _)| camera.vertical_fov),
            Some(42.0)
        );
    }

    #[test]
    fn equal_priorities_break_ties_by_the_lowest_entity_id() {
        let selected_camera = pick_camera([
            (7, camera(0, true, 60.0), TransformComponent::default()),
            (3, camera(0, true, 42.0), TransformComponent::default()),
            (5, camera(0, true, 20.0), TransformComponent::default()),
        ]);

        assert_eq!(
            selected_camera.map(|(camera, _)| camera.vertical_fov),
            Some(42.0)
        );
    }

    #[test]
    fn a_disabled_camera_is_never_selected() {
        let selected_camera = pick_camera([
            (1, camera(9, false, 42.0), TransformComponent::default()),
            (2, camera(0, true, 60.0), TransformComponent::default()),
        ]);

        assert_eq!(
            selected_camera.map(|(camera, _)| camera.vertical_fov),
            Some(60.0)
        );
        assert!(
            pick_camera([(1, camera(9, false, 42.0), TransformComponent::default())]).is_none()
        );
    }

    // =========================================================================
    // The instances
    // =========================================================================

    /// A world with one mesh, one material and one drawable, ready to collect.
    fn drawable_world(rendering_order: u8) -> (AssetManager, Entity, MeshRendererComponent) {
        let mut assets = AssetManager::new();
        let mesh = assets
            .add_named("triangle", Mesh::triangle())
            .expect("a free name");
        let material = assets
            .add_named(
                "drawn",
                Material::builder("drawn")
                    .rendering_order(rendering_order)
                    .build(),
            )
            .expect("a free name");
        let entity = pill_engine::World::new().reserve_entity();
        (
            assets,
            entity,
            MeshRendererComponent {
                mesh,
                material,
                ..Default::default()
            },
        )
    }

    #[test]
    fn a_drawable_becomes_one_instance_at_its_materials_order() {
        let (assets, entity, mesh_renderer) = drawable_world(3);
        let transform = TransformComponent {
            translation: [1.0, 2.0, 3.0],
            ..TransformComponent::default()
        };
        let mut instances = Vec::new();

        collect_instances(
            &assets,
            [(entity, transform, mesh_renderer)],
            &mut instances,
        );

        assert_eq!(instances.len(), 1);
        assert_eq!(instances[0].entity, entity);
        assert_eq!(instances[0].transform.translation, [1.0, 2.0, 3.0]);
        assert_eq!(instances[0].rendering_order, 3);
        assert_eq!(instances[0].mesh, frame_asset_key(mesh_renderer.mesh));
        assert_eq!(
            instances[0].material,
            frame_asset_key(mesh_renderer.material)
        );
    }

    /// A handle with no live asset behind it draws nothing: a removed mesh or
    /// material must not fail the frame.
    #[test]
    fn a_drawable_with_a_dead_handle_is_left_out() {
        let (mut assets, entity, mesh_renderer) = drawable_world(0);
        assets.remove(mesh_renderer.mesh);
        let mut instances = Vec::new();

        collect_instances(
            &assets,
            [(entity, TransformComponent::default(), mesh_renderer)],
            &mut instances,
        );

        assert!(instances.is_empty());
    }

    /// Drawables that share a mesh and a material read that pair once, and each
    /// one still becomes its own instance.
    #[test]
    fn drawables_sharing_a_pair_each_become_an_instance() {
        let (assets, entity, mesh_renderer) = drawable_world(0);
        let mut instances = Vec::new();

        collect_instances(
            &assets,
            [
                (entity, TransformComponent::default(), mesh_renderer),
                (entity, TransformComponent::default(), mesh_renderer),
                (entity, TransformComponent::default(), mesh_renderer),
            ],
            &mut instances,
        );

        assert_eq!(instances.len(), 3);
    }

    // =========================================================================
    // Filling the frame
    // =========================================================================

    /// The fog and the background the input carries reach the frame, so a
    /// renderer draws the scene's own values without reading the world.
    #[test]
    fn the_frames_fog_and_background_are_the_inputs() {
        let assets = AssetManager::new();
        let mut frame = RenderFrame::default();
        let fog = pill_renderer_api::FogView {
            color: [0.1, 0.2, 0.3],
            density: 0.25,
        };
        let background = [0.2, 0.3, 0.4, 1.0];

        update_frame(
            &mut frame,
            FrameInput {
                assets: &assets,
                fog,
                background,
                ..FrameInput::new(&assets)
            },
            [],
        );

        assert_eq!(frame.fog, fog);
        assert_eq!(frame.background, background);
    }

    #[test]
    fn the_clock_advances_by_the_step_the_world_reported() {
        let assets = AssetManager::new();
        let mut frame = RenderFrame::default();

        update_frame(
            &mut frame,
            FrameInput {
                assets: &assets,
                delta_seconds: Some(0.25),
                ..FrameInput::new(&assets)
            },
            [],
        );

        assert_eq!(frame.delta_seconds, 0.25);
        assert_eq!(frame.seconds, 0.25);
        assert_eq!(frame.sequence, 1);

        update_frame(
            &mut frame,
            FrameInput {
                assets: &assets,
                delta_seconds: Some(0.5),
                ..FrameInput::new(&assets)
            },
            [],
        );

        assert_eq!(frame.delta_seconds, 0.5);
        assert_eq!(frame.seconds, 0.75);
        assert_eq!(frame.sequence, 2);
    }

    /// The rendering chain is resolved once and reused until the pipeline or the store
    /// moves, which keeps the cost of resolving it out of every frame.
    #[test]
    fn the_rendering_chain_is_resolved_once_until_the_store_or_pipeline_moves() {
        let assets = AssetManager::new();
        let mut frame = RenderFrame::default();

        fn frame_input(assets: &AssetManager) -> FrameInput<'_> {
            FrameInput {
                assets,
                ..FrameInput::new(assets)
            }
        }

        update_frame(&mut frame, frame_input(&assets), []);
        let rendering_chain_generation = frame.rendering_chain_generation;

        update_frame(&mut frame, frame_input(&assets), []);

        assert_eq!(
            frame.rendering_chain_generation, rendering_chain_generation,
            "the same store and pipeline reuse the rendering chain"
        );
    }

    #[test]
    fn the_primary_surface_draws_through_the_chosen_camera() {
        let assets = AssetManager::new();
        let mut frame = RenderFrame::default();
        let transform = TransformComponent {
            translation: [4.0, 0.0, 0.0],
            ..TransformComponent::default()
        };
        let entity = pill_engine::World::new().reserve_entity();

        update_frame(
            &mut frame,
            FrameInput {
                assets: &assets,
                ..FrameInput::new(&assets)
            },
            [(entity, camera(0, true, 42.0), transform)],
        );

        let surface_view = frame
            .surface_views
            .get(&pill_renderer_api::SurfaceId::PRIMARY)
            .expect("the primary surface has a camera");
        assert_eq!(surface_view.camera.vertical_fov, 42.0);
        assert_eq!(surface_view.transform.translation, [4.0, 0.0, 0.0]);
    }

    #[test]
    fn a_world_with_no_camera_draws_no_surface_view() {
        let assets = AssetManager::new();
        let mut frame = RenderFrame::default();
        frame.surface_views.insert(
            pill_renderer_api::SurfaceId::PRIMARY,
            pill_renderer_api::SurfaceView {
                camera: camera(0, true, 42.0),
                transform: TransformComponent::default(),
            },
        );

        update_frame(
            &mut frame,
            FrameInput {
                assets: &assets,
                ..FrameInput::new(&assets)
            },
            [],
        );

        assert!(
            frame.surface_views.is_empty(),
            "the previous frame's views do not survive"
        );
    }

    /// A producer that drew nothing still owns the frame's UI; a world without
    /// one carries none.
    #[test]
    fn the_ui_follows_the_producer_that_published_it() {
        let assets = AssetManager::new();
        let mut frame = RenderFrame::default();
        let mut ui = pill_ui_frame::UiFrame::default();
        ui.draws.push(pill_ui_frame::UiDraw {
            surface: 0,
            scale_factor: 1.0,
            list: pill_ui_frame::DrawList::new(),
        });

        fn frame_input(
            assets: &AssetManager,
            ui: Option<pill_ui_frame::UiFrame>,
        ) -> FrameInput<'_> {
            FrameInput {
                assets,
                ui,
                ..FrameInput::new(assets)
            }
        }

        update_frame(&mut frame, frame_input(&assets, Some(ui)), []);
        assert_eq!(frame.ui.draws.len(), 1, "the published frame arrives");

        update_frame(&mut frame, frame_input(&assets, None), []);
        assert!(
            frame.ui.draws.is_empty(),
            "a world without a producer carries no UI"
        );
    }

    // =========================================================================
    // Filling the lights
    // =========================================================================

    /// A transform with `rotation` and nothing else, which is all a light's
    /// direction reads.
    fn light_transform(rotation: [f32; 4]) -> TransformComponent {
        TransformComponent {
            translation: [0.0; 3],
            rotation,
            scale: [1.0; 3],
        }
    }

    fn directional_light(intensity: f32, casts_shadows: bool) -> DirectionalLightComponent {
        DirectionalLightComponent {
            color: [1.0, 0.5, 0.25],
            intensity,
            casts_shadows,
        }
    }

    /// The block keeps the first four directional lights in the order they were
    /// handed over, and says how many were left out.
    #[test]
    fn the_light_block_keeps_the_first_four_lights_in_order() {
        let lights: Vec<(TransformComponent, DirectionalLightComponent)> = (0..5)
            .map(|index| {
                (
                    light_transform([0.0, 0.0, 0.0, 1.0]),
                    directional_light(index as f32, index % 2 == 0),
                )
            })
            .collect();
        let mut light_block = pill_renderer_api::LightBlock::new();

        assert_eq!(fill_light_block(&mut light_block, &lights, &[]), 1);
        assert_eq!(light_block.directional_count(), 4);
        for (index, light) in light_block.directional.iter().enumerate() {
            assert_eq!(light.intensity, index as f32);
            assert_eq!(light.casts_shadows, if index % 2 == 0 { 1.0 } else { 0.0 });
        }
    }

    /// A light shines along its entity's forward axis, and the block carries
    /// the opposite, unit-length direction: the one from a surface toward it.
    #[test]
    fn a_lights_direction_is_its_forward_axis_reversed_and_unit_length() {
        // Turned a quarter about Y, the entity's forward axis `-Z` becomes
        // `-X`, so the light shines along `-X` and is toward `+X`.
        let rotation = glam::Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
        let mut light_block = pill_renderer_api::LightBlock::new();

        fill_light_block(
            &mut light_block,
            &[(
                light_transform(rotation.to_array()),
                directional_light(1.0, true),
            )],
            &[],
        );

        let direction = light_block.directional[0].direction;
        assert!((direction[0] - 1.0).abs() < 1e-6, "{direction:?}");
        assert!(direction[1].abs() < 1e-6, "{direction:?}");
        assert!(direction[2].abs() < 1e-6, "{direction:?}");
    }

    /// Ambient lights add up: each one contributes its colour times its
    /// intensity, and the block carries both sums.
    #[test]
    fn ambient_lights_are_summed() {
        let mut light_block = pill_renderer_api::LightBlock::new();

        fill_light_block(
            &mut light_block,
            &[],
            &[
                AmbientLightComponent {
                    color: [0.5, 0.25, 0.0],
                    intensity: 2.0,
                },
                AmbientLightComponent {
                    color: [0.1, 0.0, 0.2],
                    intensity: 3.0,
                },
            ],
        );

        assert_eq!(light_block.ambient, [1.3, 0.5, 0.6, 5.0]);
    }

    /// A store holding a sky pass that names `sky_shader`, and the rendering chain that
    /// runs it.
    fn sky_rendering_chain(
        assets: &mut AssetManager,
        name: &str,
        sky_shader: Handle<Shader>,
        sky_pass_enabled: bool,
    ) -> Handle<RenderingPipeline> {
        let sky_pass = assets
            .add_named(
                name,
                RenderPass::new(name)
                    .with_kind(PassKind::Sky)
                    .with_shader(sky_shader)
                    .with_target(PassTarget::Offscreen("hdr".to_owned()))
                    .with_enabled(sky_pass_enabled),
            )
            .expect("a free name");
        assets
            .add_named(
                format!("{name}.rendering_chain"),
                RenderingPipeline::new().with_pass(sky_pass),
            )
            .expect("a free name")
    }

    fn sky_shader(assets: &mut AssetManager, name: &str) -> Handle<Shader> {
        assets
            .add_named(
                name,
                Shader::new(name)
                    .with_wgsl("vertex", "fragment")
                    .build()
                    .expect("the stages are in memory"),
            )
            .expect("a free name")
    }

    fn panorama(assets: &mut AssetManager, name: &str) -> Handle<Texture> {
        assets
            .add_named(
                name,
                Texture::from_rgba(name, TextureType::Color, vec![10, 20, 30, 255], 1, 1)
                    .expect("a 1x1 RGBA tile"),
            )
            .expect("a free name")
    }

    fn sky_material(
        assets: &mut AssetManager,
        name: &str,
        shader: Handle<Shader>,
        panorama: Handle<Texture>,
    ) -> Handle<Material> {
        assets
            .add_named(
                name,
                Material::builder(name)
                    .shader(&shader)
                    .texture("sky", &panorama)
                    .build(),
            )
            .expect("a free name")
    }

    /// The rendering chain's sky, as the authored pass declares it: none, switched off, or
    /// the pass and the shader it draws with.
    #[test]
    fn the_rendering_chain_reports_its_sky_and_the_order_it_runs_in() {
        let mut assets = AssetManager::new();
        let equirect = sky_shader(&mut assets, "equirect");
        let cubemap = sky_shader(&mut assets, "cubemap");

        assert_eq!(
            rendering_chain_sky(&assets, None),
            RenderingChainSky::None,
            "the built-in pass has no sky"
        );

        let off_rendering_chain = sky_rendering_chain(&mut assets, "sky.off", equirect, false);
        assert_eq!(
            rendering_chain_sky(&assets, Some(off_rendering_chain)),
            RenderingChainSky::SwitchedOff {
                pass_name: "sky.off".to_owned()
            }
        );

        let on_rendering_chain = sky_rendering_chain(&mut assets, "sky.on", equirect, true);
        assert_eq!(
            rendering_chain_sky(&assets, Some(on_rendering_chain)),
            RenderingChainSky::Pass {
                pass_name: "sky.on".to_owned(),
                shader: Some(equirect),
            }
        );

        // Two sky passes: the lower order runs, which is the one the resolved
        // rendering chain draws its sky from.
        let later = assets
            .add_named(
                "sky.later",
                RenderPass::new("sky.later")
                    .with_kind(PassKind::Sky)
                    .with_shader(cubemap)
                    .with_order(5),
            )
            .expect("a free name");
        let earlier = assets
            .add_named(
                "sky.earlier",
                RenderPass::new("sky.earlier")
                    .with_kind(PassKind::Sky)
                    .with_shader(equirect)
                    .with_order(1),
            )
            .expect("a free name");
        let two_sky_rendering_chain = assets
            .add_named(
                "rendering_chain.two",
                RenderingPipeline::new().with_pass(later).with_pass(earlier),
            )
            .expect("a free name");

        let first_resolved_sky = resolve_passes(&assets, Some(two_sky_rendering_chain))
            .into_iter()
            .find(|pass| pass.settings.kind == PassKind::Sky)
            .expect("the rendering chain runs a sky");
        assert_eq!(
            rendering_chain_sky(&assets, Some(two_sky_rendering_chain)),
            RenderingChainSky::Pass {
                pass_name: first_resolved_sky.name.clone(),
                shader: Some(equirect),
            },
            "the report and the resolved rendering chain agree on which sky pass runs"
        );
    }

    /// The sky reaches the frame as one value - the material the scene names,
    /// with the panorama it draws - and swapping it costs the rendering chain nothing:
    /// the renderer binds that material for the pass, so no pass is rebuilt when
    /// a scene changes its sky.
    #[test]
    fn the_frames_sky_is_carried_without_resolving_the_rendering_chain_again() {
        let mut assets = AssetManager::new();
        let shader = sky_shader(&mut assets, "equirect");
        let first_panorama = panorama(&mut assets, "pano.a");
        let second_panorama = panorama(&mut assets, "pano.b");
        let pipeline = sky_rendering_chain(&mut assets, "sky.rendering_chain", shader, true);
        let first_material = sky_material(&mut assets, "sky.a", shader, first_panorama);
        let second_material = sky_material(&mut assets, "sky.b", shader, second_panorama);
        let mut frame = RenderFrame::default();

        let input = |material: Handle<Material>, panorama: Handle<Texture>| FrameInput {
            assets: &assets,
            pipeline: Some(pipeline),
            sky: Some(SkyView {
                material: frame_asset_key(material),
                texture: frame_asset_key(panorama),
                exposure: 1.0,
                tint: [1.0; 3],
                rotation_degrees: 0.0,
                irradiance: [0.5; 3],
            }),
            ..FrameInput::new(&assets)
        };
        update_frame(&mut frame, input(first_material, first_panorama), []);
        let rendering_chain_generation = frame.rendering_chain_generation;
        assert_eq!(
            frame.sky.map(|sky| sky.material),
            Some(frame_asset_key(first_material))
        );
        assert!(
            frame.passes[0].textures.is_empty(),
            "the pass holds no sky of its own: the material is bound beside it"
        );

        update_frame(&mut frame, input(second_material, second_panorama), []);
        assert_eq!(
            frame.rendering_chain_generation, rendering_chain_generation,
            "a new sky leaves the rendering chain alone"
        );
        assert_eq!(
            frame.sky,
            Some(SkyView {
                material: frame_asset_key(second_material),
                texture: frame_asset_key(second_panorama),
                exposure: 1.0,
                tint: [1.0; 3],
                rotation_degrees: 0.0,
                irradiance: [0.5; 3],
            }),
            "the frame carries the sky the renderer draws"
        );

        update_frame(
            &mut frame,
            FrameInput {
                assets: &assets,
                pipeline: Some(pipeline),
                ..FrameInput::new(&assets)
            },
            [],
        );
        assert_eq!(frame.sky, None, "a scene with no sky says so");
        assert_eq!(frame.rendering_chain_generation, rendering_chain_generation);
    }

    // =========================================================================
    // Filling the post-processing look
    // =========================================================================

    /// A fullscreen pass that draws `shader` and runs at `order`.
    fn fullscreen_pass(
        assets: &mut AssetManager,
        name: &str,
        shader: Handle<Shader>,
        order: u8,
    ) -> Handle<RenderPass> {
        assets
            .add_named(
                name,
                RenderPass::new(name)
                    .with_kind(PassKind::Fullscreen)
                    .with_shader(shader)
                    .with_target(PassTarget::Surface)
                    .with_order(order),
            )
            .expect("a free name")
    }

    /// A profile that lists `materials`, stored under `name`.
    fn profile(
        assets: &mut AssetManager,
        name: &str,
        materials: &[Handle<Material>],
    ) -> Handle<PostProcessProfile> {
        let mut profile = PostProcessProfile::new();
        for material in materials {
            profile = profile.with_material(*material);
        }
        assets.add_named(name, profile).expect("a free name")
    }

    /// A material that draws through `shader`, stored under `name`.
    fn post_material(
        assets: &mut AssetManager,
        name: &str,
        shader: Handle<Shader>,
    ) -> Handle<Material> {
        assets
            .add_named(name, Material::builder(name).shader(&shader).build())
            .expect("a free name")
    }

    /// The scene's profile reaches the frame as one material per running pass,
    /// matched by the shader both name, and it costs the rendering chain nothing: the
    /// pass keeps its own values and the renderer binds the material beside it.
    #[test]
    fn a_scenes_profile_reaches_the_frame_matched_by_shader() {
        let mut assets = AssetManager::new();
        let bloom_shader = sky_shader(&mut assets, "bloom");
        let lens_shader = sky_shader(&mut assets, "lens");
        let bloom_material = post_material(&mut assets, "bloom.material", bloom_shader);
        let bloom_pass = fullscreen_pass(&mut assets, "bloom.pass", bloom_shader, 1);
        let lens_pass = fullscreen_pass(&mut assets, "lens.pass", lens_shader, 2);
        let pipeline = assets
            .add_named(
                "rendering_chain",
                RenderingPipeline::new()
                    .with_pass(bloom_pass)
                    .with_pass(lens_pass),
            )
            .expect("a free name");
        let look = profile(&mut assets, "look", &[bloom_material]);
        // The second look exists before the first frame, so swapping it moves
        // nothing in the store and the rendering chain has no reason to resolve again.
        let lens_material = post_material(&mut assets, "lens.material", lens_shader);
        let other_look = profile(&mut assets, "look.other", &[lens_material]);
        let mut frame = RenderFrame::default();

        update_frame(
            &mut frame,
            FrameInput {
                assets: &assets,
                pipeline: Some(pipeline),
                post_processing: Some(look),
                ..FrameInput::new(&assets)
            },
            [],
        );

        assert_eq!(
            frame.post_processing,
            vec![PostProcessMaterial {
                shader: frame_asset_key(bloom_shader),
                material: frame_asset_key(bloom_material),
                name: "bloom.material".to_owned(),
            }],
            "the material matched the pass that runs its shader"
        );
        assert!(
            frame.passes[0].parameters.is_empty() && frame.passes[0].textures.is_empty(),
            "the pass keeps its own values: the material is bound beside it"
        );
        let rendering_chain_generation = frame.rendering_chain_generation;

        // A profile swap changes no rendering chain.
        update_frame(
            &mut frame,
            FrameInput {
                assets: &assets,
                pipeline: Some(pipeline),
                post_processing: Some(other_look),
                ..FrameInput::new(&assets)
            },
            [],
        );
        assert_eq!(
            frame.rendering_chain_generation, rendering_chain_generation,
            "a new look leaves the rendering chain alone"
        );
        assert_eq!(
            frame.post_processing,
            vec![PostProcessMaterial {
                shader: frame_asset_key(lens_shader),
                material: frame_asset_key(lens_material),
                name: "lens.material".to_owned(),
            }]
        );
    }

    /// One material per shader: the profile's first one wins. A material whose
    /// shader no running pass uses is left out, and an unresolved profile
    /// leaves every pass with its own values.
    #[test]
    fn a_profile_supplies_one_material_per_shader() {
        let mut assets = AssetManager::new();
        let bloom_shader = sky_shader(&mut assets, "bloom");
        let unused_shader = sky_shader(&mut assets, "unused");
        let first = post_material(&mut assets, "first.material", bloom_shader);
        let second = post_material(&mut assets, "second.material", bloom_shader);
        let unused = post_material(&mut assets, "unused.material", unused_shader);
        let bloom_pass = fullscreen_pass(&mut assets, "bloom.pass", bloom_shader, 1);
        let pipeline = assets
            .add_named(
                "rendering_chain",
                RenderingPipeline::new().with_pass(bloom_pass),
            )
            .expect("a free name");
        let look = profile(&mut assets, "look", &[first, second, unused]);
        let mut frame = RenderFrame::default();

        update_frame(
            &mut frame,
            FrameInput {
                assets: &assets,
                pipeline: Some(pipeline),
                post_processing: Some(look),
                ..FrameInput::new(&assets)
            },
            [],
        );

        assert_eq!(
            frame
                .post_processing
                .iter()
                .map(|material| material.material)
                .collect::<Vec<_>>(),
            vec![frame_asset_key(first)],
            "the first material for a shader wins and the unused one is left out"
        );

        // A profile whose handle no longer resolves leaves every pass as the
        // rendering chain declares it.
        let removed_look = {
            let look = profile(&mut assets, "look.removed", &[]);
            assets.remove(look);
            look
        };
        update_frame(
            &mut frame,
            FrameInput {
                assets: &assets,
                pipeline: Some(pipeline),
                post_processing: Some(removed_look),
                ..FrameInput::new(&assets)
            },
            [],
        );
        assert!(
            frame.post_processing.is_empty(),
            "an unresolved profile supplies nothing"
        );
    }
}
