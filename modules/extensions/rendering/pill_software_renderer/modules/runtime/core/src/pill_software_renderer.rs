//! The software renderer: a [`PillRenderer`] with no graphics device behind it,
//! which draws a frame's meshes into an RGB565 framebuffer at the display's
//! resolution.
//!
//! # Responsibilities
//!
//! - Implement the renderer contract ([`PillRenderer`]) with no graphics device
//!   behind it ([`renderer::SoftwareRenderer`]): resize, viewport, frame
//!   submission, asset invalidation, capabilities and statistics.
//! - Draw the frame's instances flat-shaded and textured, depth-tested, into
//!   packed RGB565 pixels ([`rasterizer::SceneRasterizer`]).
//! - Own the display's framebuffer and its byte view ([`framebuffer`]).
//! - Hold the offscreen colour targets a rendering chain renders into
//!   ([`targets`]).
//! - Project an environment texture into the cube a sky is sampled from
//!   ([`cubemap`]).
//! - Convert the textures a frame samples once per content version
//!   ([`texture_cache`]).
//! - Read a material's slots by name, the way the pbr shader declares them
//!   ([`materials`]).
//!
//! # Design
//!
//! This renderer fills the same role as `pill_renderer`, and both name the same
//! data crate (`pill_rendering`). Both draw the components, assets and
//! materials of that crate and share the frame building in
//! `pill_rendering_core`; only the drawing differs. This crate links no wgpu,
//! no windowing library and no build script, so it can run on a device without
//! a GPU.
//!
//! Everything the frame carries is plain data published by the scene's systems.
//! The crate registers one system of its own, [`frame::rendering_system`], and
//! no component, resource or asset type: it reads a [`RenderFrame`] and writes
//! pixels. A preview or a device frontend drives it through the same
//! [`PillRenderer`] trait the GPU backend implements.
//!
//! The whole rasterizer is plain floats and integers over slice indices. Its
//! large buffers are sized once, so a frame allocates only the material-slot
//! buffer that each pass grows. That suits the smallest target: a device core
//! with little spare memory.
//!
//! # Memory budget
//!
//! At the default 240x240 display the renderer holds:
//!
//! - the framebuffer: `240 * 240 * 2` bytes = 112.5 KiB of packed RGB565,
//!   plus the same again while [`Framebuffer::as_rgb565_le`] fills the byte
//!   view a display driver reads;
//! - the depth buffer: `240 * 240 * 2` bytes = 112.5 KiB of 16-bit depths.
//!
//! That is 225 KiB for the two buffers, before any texture is cached. A cached
//! texture costs `width * height * 2` bytes, once per texture the frame
//! samples, and the byte view exists only while a driver is reading it.
//!
//! An offscreen target costs `width * height * 4` bytes in `RGBA8` and
//! `width * height * 8` in `RGBA16F`, sized from the display and the scale of the
//! pass that names it. On an embedded device whose config allows no offscreen memory,
//! nothing is allocated for one; see [`targets`].
//!
//! [`PillRenderer`]: pill_renderer_api::PillRenderer
//! [`RenderFrame`]: pill_renderer_api::RenderFrame
//! [`Framebuffer::as_rgb565_le`]: framebuffer::Framebuffer::as_rgb565_le

/// The cube a sky is sampled from.
pub mod cubemap;

/// The RGB565 framebuffer and its colour packing.
pub mod framebuffer;

/// The debug lines and labels drawn over the scene.
pub mod debug_draw;

/// The system that turns the world into the frame the renderer draws.
pub mod frame;

/// Reading a material's slots by name.
pub mod materials;

/// The C ABI a host drives this renderer through when it loads it as a module.
pub mod module_entry;

/// The shading methods finer than flat, where a material's generated shader runs on the
/// processor, per pixel or per corner.
pub mod shaded;

/// The CPU triangle rasterizer.
pub mod rasterizer;

/// The offscreen colour targets a rendering chain renders into.
pub mod targets;

/// The software renderer itself: the contract implementation and the display's
/// resolution.
pub mod renderer;

/// The renderer's module settings and the schema an embedded device and a project declare
/// them through.
pub mod settings;

/// The RGB565 copies of the textures a frame samples.
pub mod texture_cache;

/// The frame's UI draw lists.
pub mod ui;

/// The shaders a draw runs as their own text, which is how an edited built-in
/// reaches a frame without a build. Only a build that turns the `interpreter`
/// feature on has it.
#[cfg(feature = "interpreter")]
pub mod interpret;

/// The scene components the frame system reads, re-exported from the renderer
/// contract and the data crate so a game imports them all from the renderer it
/// draws with.
pub mod components {
    pub use pill_engine::common_components::TransformComponent;
    pub use pill_renderer_api::components::CameraComponent;
    pub use pill_rendering::components::{
        AmbientLightComponent, DirectionalLightComponent, FogComponent, MeshRendererComponent,
    };
}

// Re-exported so a caller (a preview, a device frontend, a test) can name the
// renderer, its display and the rest without the module path.
pub use cubemap::{CachedCubemap, CubemapCache};
pub use framebuffer::{pack_rgb565, unpack_rgb565, Framebuffer};
pub use renderer::{
    set_build_config, set_build_plan, DisplaySize, SoftwareRenderer, DEFAULT_DISPLAY_SIZE,
};
pub use targets::{offscreen_allowance, RenderTarget, TargetAllowance, TargetStore};
pub use texture_cache::{CachedTexture, TextureCache};
pub use ui::UiRasterizer;

// The contract's items are re-exported here so this crate's own paths resolve
// and a host names the same types whichever renderer it loaded.
pub use pill_renderer_api::{
    FrameOutcome, PillRenderer, RawWindowData, RenderCapabilities, RenderFrame, RenderMetrics,
};

// External crates
use pill_engine::{pill_module, Engine};

// =============================================================================
// Free Functions
// =============================================================================

/// The registration half of the artifact: it declares the data crate's content
/// roots and returns zero.
///
/// This is the half a reload repeats. The post-update `rendering` system needs
/// no call of its own. [`frame::rendering_system`] declares itself, so the
/// engine registers it under the module's own owner before this function runs,
/// and the next generation registers its own after the reload removed the
/// previous one.
///
/// It registers no components or asset types, and installs no pipeline. The
/// data crate declares them before this module loads, and the software renderer
/// draws whatever rendering chain the project selected, through its own rasterizer. What
/// this function declares is the content root the frame's materials come from.
pub fn register(_engine: &mut Engine) -> u32 {
    // The materials a frame draws with belong to the data crate, so its root
    // has to be part of this renderer's content too. A running process usually
    // has it already, from the data module's own registration. A test and a
    // statically linked build do not.
    pill_rendering::declare_crate_roots();
    0
}
/// The artifact's one-time entry point.
///
/// Nothing here is one-time: everything the module owns is registration that
/// [`register`] repeats on every generation, plus the system
/// [`frame::rendering_system`] declares.
#[pill_module(register = register)]
pub fn init(engine: &mut Engine) -> u32 {
    register(engine)
}

/// Starts building a renderer for a window, for a host that links this crate
/// statically.
///
/// A host that loads this crate as a module reaches the same renderer through
/// the blocking `pill_renderer_attach` export instead. A window is accepted but
/// nothing is drawn into it: the display starts at its default resolution, and
/// the frontend sets the one the project names afterwards
/// ([`PillRenderer::set_display_frame_size`]). An attach with no window
/// ([`RawWindowData::display`]) draws at `width` by `height` instead
/// ([`renderer::display_size_for_attach`]).
///
/// # Errors
///
/// The future fails when the renderer's framebuffer or depth buffer cannot be
/// allocated. That is the only step that can fail, because the renderer draws
/// into its own memory.
///
/// # Safety
///
/// `window`, when the renderer starts showing its frames, must name a live
/// window that outlives the returned renderer.
pub unsafe fn attach(
    window: RawWindowData,
    width: u32,
    height: u32,
) -> pill_renderer_api::AttachFuture {
    Box::pin(async move {
        let mut renderer =
            SoftwareRenderer::try_new(renderer::display_size_for_attach(window, width, height))?;
        renderer.configure_from_build();
        Ok(Box::new(renderer) as Box<dyn PillRenderer>)
    })
}

/// Starts building a renderer that draws the project's own shaders, using the
/// code a bundle's build generated for them, which `shaders` holds.
///
/// This is the [`attach`] a bundle uses. A project shader has no generated code
/// in `pill_shader_generated`, so without this table an instance drawn with one
/// falls back to the flat shading method. Every other build attaches with [`attach`] and
/// leaves the table empty.
///
/// # Errors
///
/// The future fails when the renderer's framebuffer or depth buffer cannot be
/// allocated, for the reason [`attach`] gives.
///
/// # Safety
///
/// `window`, when the renderer starts showing its frames, must name a live
/// window that outlives the returned renderer.
pub unsafe fn attach_with_project_shaders(
    window: RawWindowData,
    width: u32,
    height: u32,
    shaders: &'static [pill_shader_runtime::GeneratedProjectShader],
) -> pill_renderer_api::AttachFuture {
    Box::pin(async move {
        let mut renderer =
            SoftwareRenderer::try_new(renderer::display_size_for_attach(window, width, height))?;
        renderer.configure_from_build();
        renderer.set_project_shaders(shaders);
        Ok(Box::new(renderer) as Box<dyn PillRenderer>)
    })
}

// =============================================================================
// Tests
// =============================================================================

/// Test-only fixtures: the configs the renderer's tests draw under.
#[cfg(test)]
mod test_support;

#[cfg(test)]
mod tests {
    use super::*;

    use pill_engine::AssetManager;

    /// The registration declares the data crate's material root and can run
    /// twice, which is what a reload does.
    #[test]
    fn registering_twice_declares_the_data_crates_roots_once() {
        let mut engine = Engine::new();
        assert_eq!(pill_rendering::register(&mut engine), 0);
        assert_eq!(register(&mut engine), 0);
        assert_eq!(register(&mut engine), 0);

        assert!(
            engine.world().get_resource::<AssetManager>().is_some(),
            "the engine inserts the store the data crate registers into"
        );
    }

    /// The artifact entry point registers the declared `rendering` system once,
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

        let registered_system_count = engine
            .system_snapshots()
            .iter()
            .filter(|snapshot| snapshot.name == "rendering")
            .count();
        assert_eq!(
            registered_system_count, 1,
            "the rendering system is registered once"
        );
    }

    /// An attach that cannot allocate its surface reports the failure, which is
    /// the whole point of the attach returning a future of a `Result`.
    #[test]
    fn an_attach_that_cannot_allocate_its_surface_reports_it() {
        // SAFETY: a display window names no window, so there is nothing that has
        // to outlive the renderer.
        let attached_renderer = pill_core::platform::futures::block_on(unsafe {
            attach(
                pill_renderer_api::RawWindowData::display(),
                u32::MAX,
                u32::MAX,
            )
        });
        let error = match attached_renderer {
            Ok(_) => panic!("an impossible surface was attached"),
            Err(error) => error,
        };
        assert!(
            error.to_string().contains("allocate"),
            "the error does not say what failed: {error}"
        );
    }
}
