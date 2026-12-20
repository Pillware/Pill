//! # Responsibilities
//! - Turns renderer data into frames. No other renderer crate links wgpu, so this one reloads alone.

/// Renderer failures, re-exported from the contract crate, and the capture
/// that turns wgpu's errors into them.
pub mod error;

/// The system that plays the clips of animated meshes.
pub mod animation;

/// The system that turns the world into the frame the renderer draws.
pub mod frame;

/// General GPU helpers the renderer's own modules share.
mod gpu;

/// The generic off-screen snapshot path: colours or instance ids, read back.
mod snapshot;

/// Debug drawing, gizmos, selection outlines, picking and the scene grid,
/// drawn over each surface.
mod overlay;

mod light_pipeline;

/// The ways of reading the World that need the renderer itself.
mod queries;

/// The passes that use this renderer itself: pass files, the G-buffer, the overlay and the UI.
mod passes;

/// The query sets and readbacks behind GPU profiling measurements.
pub use gpu::profiler;

/// The providers the renderer hosts: their declarations, the gates that decide
/// them and the report they leave behind.
mod providers;

/// The window surface, its swapchain, and the lifecycle that keeps it live.
mod surface;

/// The renderer a window gets at once, built off the frame.
#[cfg(not(target_arch = "wasm32"))]
mod starting;

/// The wgpu renderer: the surfaces, the GPU caches and the frame submission.
pub mod renderer;

/// One module per resource the renderer keeps, re-exported flat so callers
/// name them without the path.
pub mod resources;

/// The UI painter: draws the frame's `pill_ui_frame` lists over each surface.
mod ui;

/// The WGSL text the renderer's own shader sources share.
mod wgsl;

/// The C ABI a host drives this renderer through when it loads it as a module.
///
/// Public so the wrapper crate's expansion of `__pill_renderer_entry_points!`
/// can call into it; the exported symbols come from that macro.
#[cfg(not(target_arch = "wasm32"))]
pub mod module_entry;

/// The pipelines this renderer ships, their shaders, and the layout facts they
/// share with a project's own pipelines.
pub mod config;

/// Development shader reload: puts the WGSL the host re-cooked into the shader
/// assets built from that source.
#[cfg(any(test, all(debug_assertions, not(target_arch = "wasm32"))))]
pub use resources::shader_hot_reload;

// Standard library
use std::path::Path;
// External crates
use pill_core::telemetry::telemetry_target;
use pill_engine::{pill_module, AssetGuid, AssetManager, Engine, World};
use pill_renderer_api::editor::{DefaultShader, PreviewGeneration};

// The contract and the data crates are re-exported here - their items and
// their module names - so this crate's own paths (`crate::api`,
// `crate::assets`, `crate::components`) resolve.
pub use pill_renderer_api::api;
pub use pill_renderer_api::{
    FrameOutcome, HeadlessRenderer, PillRenderer, RawWindowData, RenderCapabilities, RenderMetrics,
};
pub use pill_rendering::components::*;
pub use pill_rendering::{assets, components};
pub use pill_rendering::{
    AssetLoader, Material, MaterialBuilder, MaterialParameter, Mesh, MeshVertex, PassKind,
    PassTarget, PipelinePass, RenderPass, RenderingPipeline, Shader, ShaderBuilder,
    ShaderParameterSlot, ShaderParameterType, ShaderTextureSlot, Texture, TextureType,
};

// Current crate
pub use error::RendererError;
pub use frame::instance;
pub use frame::instance::Instance;
pub use frame::render_queue;
pub use frame::{rendering_system, RenderFrame, RenderInstance, ResolvedPass};
pub use renderer::Renderer;
pub use resources::RenderingManager;

// =============================================================================
// Constants
// =============================================================================

/// The name the host knows this module by, which is its crate name.
const MODULE_NAME: &str = env!("CARGO_PKG_NAME");

// =============================================================================
// Free Functions
// =============================================================================

/// The half a reload repeats: installs the shaders and materials a project's files name by guid.
/// `pill_rendering` registers the components and asset types, because this image reloads most.
pub fn register(engine: &mut Engine) -> u32 {
    // Step 1: Declare the files the store answers by path. A missing one stops the engine here.
    declare_crate_roots();

    // Step 2: Import the shaders and materials a project's files name by guid,
    // whether or not the project draws with a pipeline of its own.
    if let Some(assets) = engine.world_mut().get_resource_mut::<AssetManager>() {
        if let Err(error) = config::pbr_pipeline::install(assets) {
            pill_core::warn!(
                target: telemetry_target::RENDERING,
                "the default shaders and materials were not installed: {error}"
            );
        }
    }

    // Step 3: The three cheapest built-ins and the material each draws with, so a scene can name
    // one by guid without declaring anything.
    if let Some(assets) = engine.world_mut().get_resource_mut::<AssetManager>() {
        if let Err(error) = pill_rendering_shaders::pipelines::builtin::install(assets) {
            pill_core::warn!(
                target: telemetry_target::RENDERING,
                "the built-in unlit, lambert and toon materials were not installed: {error}"
            );
        }
    }

    // Step 4: Say which shader a newly created material or pass should name.
    // The editor writes files but draws nothing, so it cannot work this out.
    note_default_shader(engine.world_mut());

    // Step 5: Say a new generation draws the previews, so an editor drops the pictures it keeps.
    note_preview_generation(engine.world_mut());
    0
}

/// Names the shader a created file should start with.
///
/// The value belongs to the host, which inserts it before any artifact loads,
/// for the reason [`note_preview_generation`] gives: a renderer may register no
/// data of its own. A world that arrived without the value (a test, a frontend
/// that creates no files) is left alone rather than given one.
fn note_default_shader(world: &mut World) {
    let Some(shader_guid) = default_shader_guid(world) else {
        pill_core::info!(
            target: telemetry_target::RENDERING,
            "a created file names no default shader: the rendering chain names none this store holds"
        );
        return;
    };
    pill_core::info!(
        target: telemetry_target::RENDERING,
        guid = %shader_guid,
        "a created material or pass names the rendering chain's shader"
    );
    if let Some(default_shader) = world.get_resource_mut::<DefaultShader>() {
        default_shader.guid = Some(shader_guid);
    }
}

/// The shader a created material or pass should name: the first one the project's pipeline file
/// draws through, or else this renderer's lit shader. `None` when the store holds neither.
fn default_shader_guid(world: &World) -> Option<AssetGuid> {
    let assets = world.get_resource::<AssetManager>()?;
    let rendering_chain_shader_guid = world
        .get_resource::<RenderingManager>()
        .and_then(|rendering_manager| rendering_manager.pipeline())
        .and_then(|pipeline_handle| assets.get(pipeline_handle))
        .and_then(|pipeline| {
            pipeline
                .passes
                .iter()
                .filter(|pass_entry| pass_entry.enabled)
                .find_map(|pass_entry| {
                    let pass = assets.get(pass_entry.pass)?;
                    if !pass.enabled {
                        return None;
                    }
                    // A pass that names no shader draws each instance through
                    // its own material pipeline, so it offers no default.
                    assets.guid_of(pass.shader)
                })
        });
    rendering_chain_shader_guid.or_else(|| {
        assets
            .handle_by_guid::<crate::assets::Shader>(config::pbr_pipeline::SHADER_GUID)
            .map(|_| config::pbr_pipeline::SHADER_GUID)
    })
}

/// Adds one to the generation an editor keeps its preview pictures by.
///
/// Registration runs once per load and once more on every reload, which is
/// exactly the set of moments the code that draws a preview changes.
///
/// The value belongs to the host, which inserts it before any artifact loads,
/// because a renderer module may register no data of its own: a failed load of
/// the module clears only its systems, which is safe only while it owns no
/// data. A world that arrived without the value (a test, a frontend that draws
/// no previews) is left alone rather than given one.
fn note_preview_generation(world: &mut World) {
    if let Some(generation) = world.get_resource_mut::<PreviewGeneration>() {
        generation.0 = generation.0.wrapping_add(1);
    }
}

/// Declares the read-only folders this renderer's files are in. A reload declares them again.
/// Panics when a file named below is missing from `res`.
fn declare_crate_roots() {
    pill_rendering::declare_crate_roots();

    // The built-in shaders and their headers. Both renderers draw with these,
    // so the crate that owns them declares the root, not this renderer.
    pill_rendering_shaders::declare_crate_roots();

    let resources_directory = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/res"));
    if resources_directory.is_dir() {
        pill_engine::asset_store::declare_module_root_hiding(
            MODULE_NAME,
            resources_directory,
            &[
                "shaders/raytracing/include/traced_common.hlsl",
                "shaders/raytracing/indirect_raygen.hlsl",
                "shaders/raytracing/reflection_raygen.hlsl",
                "shaders/raytracing/scene_closesthit.hlsl",
                "shaders/raytracing/scene_miss.hlsl",
                "shaders/raytracing/shadow_raygen.hlsl",
            ],
            &["spv"],
        );
    }
}

/// The artifact's one-time entry point: nothing is one-time here.
///
/// Everything the module owns is registration that [`register`] repeats on
/// every generation. This function exists because a host that links the crate
/// statically loads it once and calls this entry point alone, and because the
/// generated `host_module_*` wrapper carries it as `pill_module_init` by
/// expanding `__pill_module_entry_points!`.
#[pill_module(register = register)]
pub fn init(engine: &mut Engine) -> u32 {
    register(engine)
}

/// Starts building a renderer backend on a window, for a host that links this
/// crate statically - the shipping posture, where there is no module to load.
///
/// Returns a future because creating the device is asynchronous: a web
/// frontend awaits it. On native the device is built as a job, as for a host
/// that loads this crate as a module, so the future is ready at once and the
/// renderer skips frames until the build lands.
///
/// # Errors
///
/// On native the future fails only when the surface cannot be acquired; a failed
/// build is logged and returned by later calls. On the web it fails with a
/// [`RendererError`] when building the renderer fails: acquiring the surface or
/// the adapter, creating the device, or creating an object built after them -
/// the surface configuration, the depth buffer, the resource storage, the
/// default material or the camera.
///
/// # Safety
///
/// `window` must name a live window that outlives the returned renderer.
pub unsafe fn attach(
    window: pill_renderer_api::RawWindowData,
    width: u32,
    height: u32,
) -> pill_renderer_api::AttachFuture {
    #[cfg(not(target_arch = "wasm32"))]
    {
        // SAFETY: forwarded from this function's own contract.
        let started = unsafe { crate::starting::StartingRenderer::start(window, width, height) };
        return Box::pin(async move { Ok(Box::new(started?) as Box<dyn PillRenderer>) });
    }
    #[cfg(target_arch = "wasm32")]
    Box::pin(async move {
        // SAFETY: forwarded from this function's own contract, which covers
        // the future as much as the renderer it resolves to.
        let renderer = unsafe { Renderer::new_async(window, width, height) }.await?;
        Ok(Box::new(renderer) as Box<dyn PillRenderer>)
    })
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod animation_tests;
#[cfg(test)]
mod engine_pass_tests;
#[cfg(test)]
mod global_illumination_tests;
#[cfg(test)]
mod light_tests;
#[cfg(test)]
mod material_tests;
#[cfg(test)]
mod model_pictures;
#[cfg(test)]
mod motion_tests;
#[cfg(test)]
mod pass_tests;
#[cfg(test)]
mod post_tests;
#[cfg(test)]
mod screen_light_tests;
#[cfg(test)]
mod shading_view_tests;
#[cfg(test)]
mod windowless_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use pill_engine::{AssetManager, Engine};

    /// An engine with the data crate registered, the way a host loads it: the
    /// data module comes first, and the renderer fills what it leaves open.
    fn engine_with_pill_rendering_registered() -> Engine {
        let mut engine = Engine::new();
        assert_eq!(pill_rendering::register(&mut engine), 0);
        engine
    }

    /// The artifact entry point registers the declared `rendering` system,
    /// and the reload half declares nothing, so a second registration cannot
    /// leave a second copy.
    #[test]
    fn registering_the_renderer_adds_the_rendering_system_once() {
        let mut engine = Engine::new();

        assert_eq!(
            pill_engine::component_registry::run_artifact_registration(&mut engine, register),
            0
        );
        assert_eq!(register(&mut engine), 0);

        let rendering_system_count = engine
            .system_snapshots()
            .iter()
            .filter(|snapshot| snapshot.name == "rendering")
            .count();
        assert_eq!(
            rendering_system_count, 1,
            "the rendering system is registered once"
        );
    }

    #[test]
    fn registering_selects_no_pipeline_so_the_default_one_draws() {
        let mut engine = engine_with_pill_rendering_registered();

        assert_eq!(register(&mut engine), 0);

        let manager = engine.world().get_resource::<RenderingManager>();
        assert_eq!(manager.expect("registered").pipeline(), None);
    }

    /// Registering says which shader a newly created file should name, so an
    /// editor writes a material that carries the shader it draws through
    /// instead of leaving it to a substitution the person cannot see.
    #[test]
    fn registering_names_the_shader_a_created_file_should_use() {
        let mut engine = engine_with_pill_rendering_registered();
        pill_renderer_api::editor::ensure_editor_resources(engine.world_mut());

        register(&mut engine);

        let named_shader_guid = engine
            .world()
            .get_resource::<pill_renderer_api::editor::DefaultShader>()
            .expect("the host inserted the value before the artifact loaded")
            .guid();
        assert_eq!(
            named_shader_guid,
            Some(config::pbr_pipeline::SHADER_GUID),
            "the renderer's own shader is the one a created material names"
        );
        let assets = engine
            .world()
            .get_resource::<AssetManager>()
            .expect("the engine inserts the store");
        assert!(
            assets
                .handle_by_guid::<crate::assets::Shader>(config::pbr_pipeline::SHADER_GUID)
                .is_some(),
            "and that guid names a shader the store holds"
        );
    }

    /// A world without the host's value is left alone: a renderer registers no
    /// data of its own, so a test world is not given a resource it never had.
    #[test]
    fn registering_a_world_without_the_default_shader_inserts_nothing() {
        let mut engine = engine_with_pill_rendering_registered();

        register(&mut engine);

        assert!(
            engine
                .world()
                .get_resource::<pill_renderer_api::editor::DefaultShader>()
                .is_none(),
            "the value belongs to the host, not to the renderer"
        );
    }

    #[test]
    fn a_pipeline_a_project_set_survives_a_later_register() {
        let mut engine = engine_with_pill_rendering_registered();
        register(&mut engine);
        let project_pipeline = {
            let assets = engine
                .world_mut()
                .get_resource_mut::<AssetManager>()
                .expect("the engine inserts the store");
            config::simple_pipeline::install(assets).expect("a free name")
        };
        engine
            .world_mut()
            .get_resource_mut::<RenderingManager>()
            .expect("the data registers the manager")
            .set_pipeline(project_pipeline);

        register(&mut engine);

        let manager = engine.world().get_resource::<RenderingManager>();
        assert_eq!(
            manager.expect("registered").pipeline(),
            Some(project_pipeline)
        );
    }
}
