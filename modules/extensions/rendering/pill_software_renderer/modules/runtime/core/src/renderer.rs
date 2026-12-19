//! The software renderer's [`PillRenderer`] implementation and the display it
//! draws into. The crate root's header describes the crate as a whole.
//!
//! # Responsibilities
//!
//! - Own the display's framebuffer and the rasterizer that fills it
//!   ([`SoftwareRenderer`]).
//! - Turn the frame's primary camera into the matrices the rasterizer draws
//!   through, at the display's aspect ratio.
//! - Implement the renderer contract: resize, viewport, frame submission,
//!   asset invalidation, capabilities and the frame's statistics.
//! - Hold the display's resolution ([`DisplaySize`], [`DEFAULT_DISPLAY_SIZE`]).
//!
//! # Design
//!
//! The renderer draws at the display's resolution, never at the window's. The
//! window only shows the finished frame, scaled up. A frame therefore looks the
//! same on a 240x240 display and in a 960x960 window, which is what a preview
//! needs.
//!
//! A project's rendering chain may also draw into offscreen colour targets
//! ([`crate::targets`]) before its last pass writes the display. The display and
//! the pass that names a target decide its size, and the target holds `RGBA8`
//! or `RGBA16F` pixels. A config that allows no offscreen memory allocates
//! none of them. The display is the only surface the renderer shows; the targets
//! are where the passes in front of it draw.
//!
//! `resize_surface` records the window's size, because a surface the frontend
//! minimized draws nothing, but it never changes the display. The display comes
//! from [`SoftwareRenderer::new`], which defaults to the 240x240 ST7789 the
//! first device build targets. An attach with no window takes the display from
//! the size that attach was given instead ([`display_size_for_attach`]).
//!
//! Nothing here has to keep track of the assets. A mesh is read from the store
//! every frame, and [`crate::texture_cache`] converts a texture once per
//! content version, so `invalidate_assets` only empties the texture cache.
//!
//! The memory cost is small enough to state. At the default 240x240 the
//! framebuffer and the depth buffer are 240 * 240 * 2 bytes each, 225 KiB
//! together, before any texture is cached.

// Standard library
use std::collections::BTreeSet;
use std::sync::OnceLock;

// External crates
use pill_core::platform::Instant;
use pill_core::telemetry::telemetry_target;
use pill_core::{info, warn};
use pill_engine::{AssetManager, World};
use pill_renderer_api::{
    FrameOutcome, PassKind, PassTarget, PillRenderer, RawWindowData, RawWindowKind,
    RenderCapabilities, RenderFrame, RenderMetrics, RenderViewport, RendererError, ResolvedPass,
    SurfaceId,
};
use pill_rendering::assets::{Shader, Texture};
use pill_rendering_core::camera::CameraParameters;
use pill_rendering_core::frame::consumed_component_names;
use pill_rendering_core::scene::check::SceneCheck;
use pill_rendering_core::scene::SceneData;
use pill_shader_generated::GeneratedShader;
use pill_shader_runtime::{Texture2d, Vec3, Vec4};
use pill_software_renderer_config::{DoubleBuffering, SkySupport, SoftwareRendererConfig};

// Current crate
use crate::debug_draw;
use crate::framebuffer::{pack_rgb565_linear, Framebuffer};
use crate::materials;
use crate::rasterizer::{RasterStats, ScenePass, SceneRasterizer};
use crate::shaded;
use crate::targets::{offscreen_allowance, TargetStore};
use crate::texture_cache::TextureCache;
use crate::ui::UiRasterizer;

// =============================================================================
// Constants
// =============================================================================

/// The resolution of the display the first device build targets: a 240x240
/// ST7789.
pub const DEFAULT_DISPLAY_SIZE: DisplaySize = DisplaySize {
    width: 240,
    height: 240,
};

/// The breakdown section the framebuffer clear is reported under.
///
/// This renderer reports four sections. They are recorded inside the section
/// the frontend uses for the whole draw, so a reader sees the draw's total and
/// what it was spent on.
const CLEAR_SECTION: &str = "display clear";

/// The breakdown section the scene's meshes are reported under.
const SCENE_SECTION: &str = "display scene";

/// The breakdown section the frame's UI draw lists are reported under.
const UI_SECTION: &str = "display ui";

/// The breakdown section the debug lines and labels are reported under.
const DEBUG_SECTION: &str = "display debug";

/// The colour an offscreen target is cleared to before a frame's first pass
/// draws into it, as linear channel values.
///
/// A target is a picture the rendering chain builds, not a display, so it starts black
/// rather than at the display's background. A pass that adds light, such as a
/// bloom or a depth-of-field sum, adds onto what is already there, so a tinted
/// start would show through the result.
const OFFSCREEN_CLEAR: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

// =============================================================================
// DisplaySize
// =============================================================================

/// The display's pixel resolution.
///
/// The device's display decides it. A 240x240 ST7789 is the default because it
/// is the smallest display the first device build targets. A larger display costs
/// memory in proportion, since the framebuffer and the depth buffer are two
/// bytes per pixel each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplaySize {
    /// Pixels across.
    pub width: u32,
    /// Pixels down.
    pub height: u32,
}

impl Default for DisplaySize {
    fn default() -> Self {
        DEFAULT_DISPLAY_SIZE
    }
}

/// The display an attach to `window` draws into.
///
/// When the attach has no window ([`RawWindowKind::Display`]), the frontend
/// drives the display itself, so the `width` and `height` passed here are the
/// display's resolution. A window only shows the frame scaled up, so its size
/// says nothing about the display. That display starts at
/// [`DEFAULT_DISPLAY_SIZE`], and the frontend sets the size the project's
/// `engine.display_size` names afterwards
/// ([`PillRenderer::set_display_frame_size`]).
///
/// [`RawWindowKind::Display`]: pill_renderer_api::RawWindowKind::Display
pub fn display_size_for_attach(window: RawWindowData, width: u32, height: u32) -> DisplaySize {
    if window.kind == RawWindowKind::Display {
        DisplaySize { width, height }
    } else {
        DEFAULT_DISPLAY_SIZE
    }
}

/// Caps `display` at the largest surface `config` allows.
///
/// The display's driver decides how big the panel is, and that size can be
/// larger than the surface the embedded device budgets for. The renderer then
/// draws the capped surface instead of allocating buffers the config never
/// measured. An absent config, or one that names no limit, leaves the display
/// unchanged.
fn display_within_config(
    display: DisplaySize,
    config: Option<&SoftwareRendererConfig>,
) -> DisplaySize {
    let Some(config) = config else {
        return display;
    };
    let (max_width, max_height) = config.max_resolution;
    if max_width == 0 || max_height == 0 {
        return display;
    }
    DisplaySize {
        width: display.width.min(max_width),
        height: display.height.min(max_height),
    }
}

// =============================================================================
// SoftwareRenderer
// =============================================================================

/// Draws a frame's meshes into an RGB565 framebuffer, on the processor.
pub struct SoftwareRenderer {
    /// The display's resolution, which the framebuffer is sized to.
    display: DisplaySize,
    /// The frame being drawn.
    framebuffer: Framebuffer,
    /// The second framebuffer, which exists when the display can be fed from one
    /// buffer while the next frame is drawn into the other.
    second_framebuffer: Option<Framebuffer>,
    scene: SceneData,
    scene_check: Option<SceneCheck>,
    /// The triangle rasterizer and its depth buffer.
    rasterizer: SceneRasterizer,
    /// The offscreen colour targets the rendering chain renders into, by name.
    targets: TargetStore,
    /// The packed copies of the textures the frame samples.
    textures: TextureCache,
    /// The frame's UI draw lists and their textures.
    ui: UiRasterizer,
    /// The size of the window the frame is presented in, in physical pixels.
    ///
    /// A zero on either axis means the surface is minimized and no frame is
    /// drawn. The value never changes the display.
    window_size: (u32, u32),
    /// The part of the display the frame draws into, when the frontend asked for
    /// one.
    viewport: Option<RenderViewport>,
    /// The statistics of the most recent frame that drew.
    metrics: RenderMetrics,
    /// The passes this renderer has already reported as skipped, so a rendering chain that
    /// names one says so once rather than every frame.
    reported_passes: BTreeSet<String>,
    /// How many frames this renderer has drawn.
    ///
    /// The count is kept here rather than read from the frame, so each draw
    /// clears a target exactly once, whatever sequence number a caller puts in
    /// its frame.
    frame_number: u64,
    /// The pixels of the target a fullscreen pass samples, copied so the pass can
    /// read one target while it writes another.
    target_scratch: Vec<u16>,
}

/// The config this binary's build chose for the embedded device, when a build set one.
///
/// A shipped build calls [`set_build_config`] once, before anything attaches.
/// That config is the one the capability check agreed with the embedded device, with the
/// project's overrides already applied. A development run never sets it, so the
/// renderer keeps its own defaults there.
static BUILD_CONFIG: OnceLock<pill_software_renderer_config::SoftwareRendererConfig> =
    OnceLock::new();

/// The plan this binary's build resolved, as the JSON the bundle carries.
///
/// A shipped build calls [`set_build_plan`] once, before anything attaches.
/// The plan is the check's answer for each material, pass and texture, so a
/// renderer that reads it draws what the check agreed to rather than working
/// the answer out again from the config.
static BUILD_PLAN: OnceLock<&'static str> = OnceLock::new();

/// Gives every renderer built after this call the config its build resolved.
///
/// Only the first call counts. The config describes the binary as a whole, not
/// one attach, so a second call would replace this embedded device config's settings with
/// another embedded device config's settings.
pub fn set_build_config(config: pill_software_renderer_config::SoftwareRendererConfig) {
    let _ = BUILD_CONFIG.set(config);
}

/// Gives every renderer built after this call the plan its build resolved.
///
/// Only the first call counts, for the reason [`set_build_config`] gives. A
/// build that ran no capability check has no plan and calls nothing.
pub fn set_build_plan(plan_json: &'static str) {
    let _ = BUILD_PLAN.set(plan_json);
}

impl SoftwareRenderer {
    /// Builds a renderer for a display of the given resolution.
    ///
    /// An axis of zero is raised to one pixel, because the framebuffer and the
    /// depth buffer are sized from the display and an empty one cannot be
    /// allocated. A frontend that has no display yet takes the display from the
    /// attach instead ([`display_size_for_attach`]).
    ///
    /// The window starts as the display, so a frame can be drawn before a frontend
    /// reports a resize.
    ///
    /// # Errors
    ///
    /// Returns [`RendererError::Other`] naming the buffer and the surface size
    /// when the framebuffer or the depth buffer cannot be allocated. An
    /// embedded device with too little heap for the pair reports that instead of ending the
    /// process, which is what a plain `vec!` would do.
    pub fn try_new(display: DisplaySize) -> Result<Self, RendererError> {
        // The embedded device's config says how large a surface it budgets for. A
        // display driver that reports more than that gets the config's size,
        // so the buffers allocated here are the ones the check measured.
        let display = display_within_config(display, BUILD_CONFIG.get());
        let display = DisplaySize {
            width: display.width.max(1),
            height: display.height.max(1),
        };
        // Allocate the framebuffer and then the depth buffer, before any smaller
        // one, so fragmentation cannot leave either of the two large buffers
        // without a block big enough for it.
        let framebuffer = Framebuffer::try_new(display.width, display.height)?;
        let rasterizer = SceneRasterizer::try_for_framebuffer(&framebuffer)?;
        let window_size = (framebuffer.width(), framebuffer.height());
        Ok(Self {
            display,
            framebuffer,
            second_framebuffer: None,
            scene: SceneData::new(),
            scene_check: SceneCheck::from_environment(),
            rasterizer,
            targets: TargetStore::new(),
            textures: TextureCache::new(),
            ui: UiRasterizer::new(),
            window_size,
            viewport: None,
            metrics: RenderMetrics::default(),
            reported_passes: BTreeSet::new(),
            frame_number: 0,
            target_scratch: Vec::new(),
        })
    }

    /// Builds a renderer for a display of the given resolution.
    ///
    /// # Panics
    ///
    /// Panics when a surface buffer cannot be allocated. The attach paths use
    /// [`Self::try_new`], which reports the failure.
    pub fn new(display: DisplaySize) -> Self {
        Self::try_new(display).unwrap_or_else(|error| panic!("{error}"))
    }

    /// The display's resolution.
    pub fn display_size(&self) -> DisplaySize {
        self.display
    }

    /// Draws every frame afterwards at `display`, within the largest surface
    /// the build's config allows.
    ///
    /// The framebuffers are allocated at the new size before the old ones are
    /// dropped, and the depth buffer and the offscreen targets follow on the
    /// next frame. Pixels already drawn are not kept.
    ///
    /// # Errors
    ///
    /// Returns [`RendererError::Other`] naming the buffer when a framebuffer
    /// cannot be allocated at the new size. The renderer then keeps drawing
    /// at the size it had.
    pub fn try_resize_display(&mut self, display: DisplaySize) -> Result<(), RendererError> {
        // Step 1: Cap the size the way an attach does, and skip a size the
        // renderer already draws at.
        let display = display_within_config(display, BUILD_CONFIG.get());
        let display = DisplaySize {
            width: display.width.max(1),
            height: display.height.max(1),
        };
        if display == self.display {
            return Ok(());
        }
        // Step 2: Resize the second framebuffer first, so a failure on either
        // one leaves the two at the same size.
        if let Some(second_framebuffer) = &mut self.second_framebuffer {
            second_framebuffer.try_resize(display.width, display.height)?;
        }
        if let Err(error) = self.framebuffer.try_resize(display.width, display.height) {
            if let Some(second_framebuffer) = &mut self.second_framebuffer {
                second_framebuffer.resize(self.display.width, self.display.height);
            }
            return Err(error);
        }
        self.display = display;
        Ok(())
    }

    /// Draws every frame afterwards at `shading method`.
    ///
    /// A per-pixel shading method runs each material's generated shader for every pixel.
    /// The Gouraud shading method shades each triangle's corners, and the flat shading method
    /// shades each triangle once. Which one a frame should use is the config's
    /// decision, so this method takes the answer instead of choosing it.
    pub fn set_shading_method(
        &mut self,
        shading_method: pill_software_renderer_config::ShadingMethod,
    ) {
        self.rasterizer.set_shading_method(shading_method);
    }

    /// Draws every frame afterwards with the code a bundle generated for a
    /// project's own shaders. The code is found by the name each shader asset
    /// carries.
    ///
    /// Only a bundle passes a table here, which its build wrote. Every other
    /// build has none, and a project shader there runs its own text through the
    /// interpreter or draws flat.
    pub fn set_project_shaders(
        &mut self,
        shaders: &'static [pill_shader_runtime::GeneratedProjectShader],
    ) {
        self.rasterizer.set_project_shaders(shaders);
    }

    /// Draws every frame afterwards under the plan a target's check chose.
    ///
    /// The plan carries the config the target offered and the shading method each
    /// material draws at, so the renderer no longer decides either one. Its
    /// default shading method becomes the config's, it caps every request to the
    /// config, and it takes the texture budget from the same numbers. A
    /// renderer given no plan keeps its own shading method, which is what a host without
    /// a target does.
    pub fn set_plan(&mut self, plan: &pill_software_renderer_config::ResolvedPlan) {
        self.rasterizer.set_plan(plan);
        self.set_shading_method(
            plan.software_renderer_config
                .method_within_limit(plan.software_renderer_config.default_shading_method),
        );
        let (ram_budget, mipmaps) = self.texture_settings();
        self.set_texture_settings(ram_budget, mipmaps);
    }

    /// The config the frames draw under, when a plan named one.
    pub fn config(&self) -> Option<&pill_software_renderer_config::SoftwareRendererConfig> {
        self.rasterizer.config()
    }

    /// Draws from now on at the shading method `config` names and within its budgets.
    ///
    /// A shipped image does this at start. The bundle carries the target's
    /// config with the project's overrides applied, and the renderer stops
    /// using its own default shading method. The shading method it asks for is the config's
    /// default, capped by the config itself, so an embedded device that only draws flat
    /// is never asked for more.
    pub fn apply_config(&mut self, config: &pill_software_renderer_config::SoftwareRendererConfig) {
        self.rasterizer.set_config(config.clone());
        self.set_shading_method(config.method_within_limit(config.default_shading_method));
        self.set_texture_settings(config.texture_ram_budget_bytes, config.mipmaps);
    }

    /// Draws from now on under the config this binary's build chose for this
    /// embedded_device, when it set one.
    ///
    /// A shipped image starts here. The shading method, the budgets and the way frames
    /// leave all come from the embedded device config's own settings, so the renderer stops using
    /// its own defaults and the frontend passes no config.
    pub fn configure_from_build(&mut self) {
        // The plan is what the capability check agreed to, so it decides each
        // material's shading method and the config the frame draws under. A build that
        // ran no check carries none, and one whose plan does not read keeps the
        // config the bundle also carries.
        if let Some(plan_json) = BUILD_PLAN.get() {
            match serde_json::from_str::<pill_software_renderer_config::ResolvedPlan>(plan_json) {
                Ok(plan) => {
                    info!(
                        target: telemetry_target::RENDERING,
                        target = %plan.target,
                        software_renderer_config = %plan.software_renderer_config.name,
                        shading_method = plan.software_renderer_config.default_shading_method.name(),
                        double_buffering = ?plan.software_renderer_config.double_buffering,
                        "[display] drawing under the target's plan"
                    );
                    self.set_plan(&plan);
                    let uses_second_framebuffer = plan.software_renderer_config.double_buffering
                        == DoubleBuffering::PsramFramebuffer;
                    self.enable_double_buffering(uses_second_framebuffer);
                    return;
                }
                Err(error) => warn!(
                    target: telemetry_target::RENDERING,
                    "the resolved plan does not read, drawing under the software renderer config alone: {error}"
                ),
            }
        }
        let Some(config) = BUILD_CONFIG.get() else {
            return;
        };
        info!(
            target: telemetry_target::RENDERING,
            software_renderer_config = %config.name,
            shading_method = config.default_shading_method.name(),
            double_buffering = ?config.double_buffering,
            "[display] drawing under the target's software renderer config"
        );
        self.apply_config(config);
        let uses_second_framebuffer = config.double_buffering == DoubleBuffering::PsramFramebuffer;
        self.enable_double_buffering(uses_second_framebuffer);
    }

    /// Keeps a second framebuffer from now on, or gives the second one back.
    ///
    /// With two buffers the renderer alternates between them, so the frame it
    /// hands out is never the one the display was handed last. A frontend can
    /// then start the next draw while the previous frame is still on its way to
    /// the display. A target whose config allows this ([`DoubleBuffering`])
    /// turns it on. A target that cannot keeps one buffer, and the frame loop
    /// waits for the transfer before drawing into it again.
    ///
    /// [`DoubleBuffering`]: pill_software_renderer_config::DoubleBuffering
    ///
    /// A second buffer that cannot be allocated leaves the renderer drawing into
    /// one, and it says so once. An embedded device with no room for it can still draw,
    /// just not overlapped.
    pub fn enable_double_buffering(&mut self, enabled: bool) {
        if !enabled {
            self.second_framebuffer = None;
            return;
        }
        let mut second_framebuffer =
            match Framebuffer::try_new(self.framebuffer.width(), self.framebuffer.height()) {
                Ok(second_framebuffer) => second_framebuffer,
                Err(error) => {
                    warn!(
                        target: telemetry_target::RENDERING,
                        "the second framebuffer could not be allocated, drawing into one: {error}"
                    );
                    self.second_framebuffer = None;
                    return;
                }
            };
        second_framebuffer.set_byte_order(self.framebuffer.byte_order());
        self.second_framebuffer = Some(second_framebuffer);
    }

    /// Whether a second framebuffer is in use.
    pub fn double_buffering(&self) -> bool {
        self.second_framebuffer.is_some()
    }

    /// The shading method this renderer draws at.
    pub fn shading_method(&self) -> pill_software_renderer_config::ShadingMethod {
        self.rasterizer.shading_method()
    }

    /// Keeps at most `bytes` of packed texels in RAM from the next frame on.
    pub fn set_texture_ram_budget(&mut self, bytes: Option<u64>) {
        let mipmaps = self.texture_cache_mipmaps();
        self.set_texture_settings(bytes, mipmaps);
    }

    /// The texture settings the active config names. They are its RAM budget
    /// and whether it keeps a mip chain.
    fn texture_settings(&self) -> (Option<u64>, bool) {
        self.config().map_or((None, false), |config| {
            (config.texture_ram_budget_bytes, config.mipmaps)
        })
    }

    /// Whether the caches this renderer builds keep a mip chain.
    fn texture_cache_mipmaps(&self) -> bool {
        self.textures.mipmaps()
    }

    /// Rebuilds the texture cache with `ram_budget` and, when `mipmaps` is set,
    /// a mip chain per resident texture.
    fn set_texture_settings(&mut self, ram_budget: Option<u64>, mipmaps: bool) {
        self.textures = crate::texture_cache::TextureCache::with_settings(ram_budget, mipmaps);
    }

    /// The finished frame, for a frontend that shows it.
    pub fn framebuffer(&self) -> &Framebuffer {
        &self.framebuffer
    }

    /// The finished frame as mutable pixels.
    pub fn framebuffer_mut(&mut self) -> &mut Framebuffer {
        &mut self.framebuffer
    }

    /// The part of the display this frame drew into.
    fn drawing_viewport(&self) -> RenderViewport {
        let full = RenderViewport::full(self.display.width, self.display.height);
        self.viewport
            .and_then(|viewport| viewport.clamped_to(self.display.width, self.display.height))
            .unwrap_or(full)
    }

    /// Runs the frame's rendering chain, one pass at a time.
    ///
    /// Returns how many passes drew, and the pixel loops' counters added up over
    /// them. A frame with no rendering chain draws once over the surface, which is what a
    /// project that named no pipeline asks for.
    fn run_rendering_chain(
        &mut self,
        frame: &RenderFrame,
        camera: &CameraParameters,
        viewport: RenderViewport,
        assets: &AssetManager,
    ) -> (u32, RasterStats) {
        if frame.passes.is_empty() {
            let drew = self.draw_pass(frame, camera, assets, &ResolvedPass::builtin(), viewport);
            return (u32::from(drew), self.rasterizer.stats());
        }

        let mut passes_with_draws = 0;
        let mut stats = RasterStats::default();
        for pass in &frame.passes {
            if self.draw_pass(frame, camera, assets, pass, viewport) {
                passes_with_draws += 1;
            }
            add_stats(&mut stats, self.rasterizer.stats());
        }
        (passes_with_draws, stats)
    }

    /// Draws one pass into the target it names.
    ///
    /// A geometry pass draws the scene's instances. A fullscreen or sky pass
    /// runs its shader once for every pixel of its target. An offscreen pass
    /// draws over the whole of its own picture, whose size its `target_scale`
    /// sets. A surface pass draws inside the frame's viewport. Returns whether
    /// anything reached the target.
    fn draw_pass(
        &mut self,
        frame: &RenderFrame,
        camera: &CameraParameters,
        assets: &AssetManager,
        pass: &ResolvedPass,
        viewport: RenderViewport,
    ) -> bool {
        let settings = &pass.settings;
        // A geometry pass pairs its colour target with the surface's depth
        // buffer, so a scaled one would have two attachments of different sizes.
        // The plan refuses that, and drawing at the wrong size would be worse
        // than not drawing at all.
        if settings.kind == PassKind::Geometry && settings.target_scale > 1 {
            self.report_once(
                &pass.name,
                "a scaled geometry pass has no size its depth buffer shares; skipped",
            );
            return false;
        }
        let mut scene = ScenePass {
            view_projection: &camera.view_projection_matrix,
            viewport,
            camera_position: [
                camera.camera_position.x,
                camera.camera_position.y,
                camera.camera_position.z,
            ],
            lights: &frame.lights,
            fog: frame.fog,
            time: [
                frame.seconds,
                frame.delta_seconds,
                frame.sequence as f32,
                0.0,
            ],
            scene: &self.scene,
            assets,
            cull: settings.cull,
            depth_write: settings.depth_write,
        };
        match settings.kind {
            PassKind::Geometry => match &settings.target {
                PassTarget::Surface => {
                    self.rasterizer
                        .render(&mut self.framebuffer, &mut self.textures, &scene)
                }
                PassTarget::Offscreen(name) => {
                    let Some(target) = self.targets.target_mut(name) else {
                        return false;
                    };
                    target.clear_for_frame(self.frame_number, OFFSCREEN_CLEAR);
                    scene.viewport = RenderViewport::full(target.width(), target.height());
                    let drew =
                        self.rasterizer
                            .render(target.surface_mut(), &mut self.textures, &scene);
                    target.publish();
                    drew
                }
            },
            PassKind::Fullscreen => self.run_fullscreen_pass(frame, camera, assets, pass),
            PassKind::Sky => {
                // A config that draws no sky per pixel shows a clear colour
                // instead: the pass's target is wiped, which is what the clear
                // it replaces would do. The plan records that outcome for the
                // pass, and it was decided from the config's `sky` field.
                if !self.config_draws_sky_per_pixel() {
                    self.clear_target_to_background(&settings.target, frame.background);
                    return false;
                }
                self.run_fullscreen_pass(frame, camera, assets, pass)
            }
        }
    }

    /// Runs one fullscreen or sky pass's shader once for every pixel of the
    /// target it names.
    ///
    /// The pass samples the offscreen target its base-colour slot names, or the
    /// texture asset it names, and writes what its shader returns. A pass whose
    /// shader no generated code answers is reported once and skipped, which is
    /// what a post-processing shader is until the processor can run one.
    fn run_fullscreen_pass(
        &mut self,
        frame: &RenderFrame,
        camera: &CameraParameters,
        assets: &AssetManager,
        pass: &ResolvedPass,
    ) -> bool {
        let settings = &pass.settings;
        let Some(shader) = pass
            .shader
            .and_then(|key| assets.get(crate::rasterizer::handle_from_key::<Shader>(key)))
            .and_then(|asset| GeneratedShader::named(&asset.name))
        else {
            self.report_once(
                &pass.name,
                "pass runs no shader the processor has generated; skipped",
            );
            return false;
        };

        // The base-colour slot the generated shaders sample, with the normal
        // slot left neutral. A slot naming an offscreen target is read from a
        // copy of that target, so a pass can read one target while it writes
        // another.
        let base_texture = match pass.inputs.get(materials::BASE_COLOUR_TEXTURE_SLOT) {
            Some(name) => match self.copy_target(name) {
                Some((width, height)) => Texture2d::new(width, height, &self.target_scratch),
                None => shaded::white_texture(),
            },
            None => {
                let cached_texture = pass
                    .textures
                    .get(materials::BASE_COLOUR_TEXTURE_SLOT)
                    .and_then(|key| {
                        let texture_handle = crate::rasterizer::handle_from_key::<Texture>(*key);
                        let texture_index = self.textures.ensure(assets, texture_handle)?;
                        self.textures.entry(texture_index)
                    });
                match cached_texture {
                    Some(texture) => texture.as_texture(),
                    None => shaded::white_texture(),
                }
            }
        };
        // The surface this pass writes, which is the size a project shader
        // reads from the engine block.
        let frame_size = match &settings.target {
            PassTarget::Surface => [self.display.width as f32, self.display.height as f32],
            PassTarget::Offscreen(name) => self
                .targets
                .target(name)
                .map(|target| [target.width() as f32, target.height() as f32])
                .unwrap_or([0.0, 0.0]),
        };
        let draw = shaded::Draw {
            camera_position: Vec3::new(
                camera.camera_position.x,
                camera.camera_position.y,
                camera.camera_position.z,
            ),
            view_projection: shaded::view_projection(&camera.view_projection_matrix),
            tint: Vec4::new(1.0, 1.0, 1.0, 1.0),
            specularity: 0.0,
            material: None,
            slots: &[],
            lights: &frame.lights,
            texture: base_texture,
            normal_texture: shaded::neutral_normal_texture(),
            frame_size,
            time: [
                frame.seconds,
                frame.delta_seconds,
                frame.sequence as f32,
                0.0,
            ],
            fog_colour: Vec3::new(frame.fog.color[0], frame.fog.color[1], frame.fog.color[2]),
            fog_density: frame.fog.density,
        };
        match &settings.target {
            PassTarget::Surface => {
                self.rasterizer
                    .render_fullscreen(&mut self.framebuffer, shader, &draw)
                    > 0
            }
            PassTarget::Offscreen(name) => {
                let Some(target) = self.targets.target_mut(name) else {
                    return false;
                };
                target.clear_for_frame(self.frame_number, OFFSCREEN_CLEAR);
                let written_pixel_count =
                    self.rasterizer
                        .render_fullscreen(target.surface_mut(), shader, &draw);
                target.publish();
                written_pixel_count > 0
            }
        }
    }

    /// Copies the offscreen target `target_name` into the scratch picture a
    /// fullscreen pass samples, and returns its size.
    ///
    /// The store lends out one target at a time as a mutable reference, so a
    /// pass that samples a target reads a copy of it. The copy is one
    /// frame-sized buffer that is reused, so the second pass that reads a target
    /// allocates nothing.
    fn copy_target(&mut self, target_name: &str) -> Option<(u32, u32)> {
        let target = self.targets.target(target_name)?;
        let (width, height) = (target.width(), target.height());
        let texels = target.packed_texels()?;
        self.target_scratch.clear();
        self.target_scratch.extend_from_slice(texels);
        Some((width, height))
    }

    /// Whether the active config draws a sky per pixel, which is what makes a
    /// sky pass worth running.
    fn config_draws_sky_per_pixel(&self) -> bool {
        self.config().is_none_or(|config| {
            config.sky == SkySupport::PerPixel && config.pass_kinds.contains(&PassKind::Sky)
        })
    }

    /// Wipes the target a pass names to the frame's background colour, which is
    /// what a config with no per-pixel sky shows in place of one.
    fn clear_target_to_background(&mut self, target: &PassTarget, background: [f32; 4]) {
        match target {
            PassTarget::Surface => self.clear(background),
            PassTarget::Offscreen(name) => {
                if let Some(target) = self.targets.target_mut(name) {
                    // Unconditionally, unlike `clear_for_frame`: a clear pass
                    // replaces the picture its target already holds, and that is
                    // what stands in for the sky this config cannot draw. The
                    // channels are already linear, which is what a float target
                    // holds.
                    target.clear(background);
                }
            }
        }
    }

    /// Reports `pass_name` once, so a rendering chain that names something this renderer
    /// cannot draw says so a single time rather than every frame.
    fn report_once(&mut self, pass_name: &str, detail: &str) {
        if !self.reported_passes.insert(pass_name.to_owned()) {
            return;
        }
        warn!(
            target: telemetry_target::RENDERING,
            pass = pass_name,
            detail = detail,
            "pass skipped"
        );
    }

    /// Clears the display to the frame's background colour.
    ///
    /// The colour is linear, so it is encoded on the way into the display's
    /// framebuffer, exactly as a shaded pixel is.
    fn clear(&mut self, background: [f32; 4]) {
        self.framebuffer.clear(pack_rgb565_linear(
            background[0],
            background[1],
            background[2],
        ));
    }
}

impl Default for SoftwareRenderer {
    fn default() -> Self {
        Self::new(DEFAULT_DISPLAY_SIZE)
    }
}

impl PillRenderer for SoftwareRenderer {
    fn capabilities(&self) -> RenderCapabilities {
        RenderCapabilities {
            // A processor reads a texture straight from memory, so its only
            // limit is the display's own size, and the limit fields keep their
            // defaults. The host only compares the consumed components, which
            // is what a frontend uses to warn about a component this renderer
            // ignores.
            consumed_components: consumed_component_names(),
            // The target's config, when a plan named one: what the frame is
            // allowed to draw, not what this machine could.
            software_renderer_config: self.config().map(|config| config.name.clone()),
            ..RenderCapabilities::default()
        }
    }

    fn metrics(&self) -> RenderMetrics {
        self.metrics
    }

    fn frame_handover(&self) -> pill_renderer_api::FrameHandover {
        match self.config() {
            Some(config) => pill_renderer_api::FrameHandover::new(
                config.double_buffering == DoubleBuffering::PsramFramebuffer,
                config.double_buffering == DoubleBuffering::InternalStrips,
            ),
            None => pill_renderer_api::FrameHandover::SINGLE,
        }
    }

    fn resize_surface(&mut self, id: SurfaceId, width: u32, height: u32) {
        if id == SurfaceId::PRIMARY {
            self.window_size = (width, height);
        }
    }

    fn set_display_frame_size(&mut self, width: u32, height: u32) {
        match self.try_resize_display(DisplaySize { width, height }) {
            Ok(()) => info!(
                target: telemetry_target::RENDERING,
                width = self.display.width,
                height = self.display.height,
                "[display] drawing at the size engine.display_size names"
            ),
            Err(error) => warn!(
                target: telemetry_target::RENDERING,
                width,
                height,
                "[display] the size engine.display_size names could not be allocated, drawing at {}x{}: {error}",
                self.display.width,
                self.display.height
            ),
        }
    }
    fn set_surface_viewport(&mut self, id: SurfaceId, viewport: Option<RenderViewport>) {
        if id == SurfaceId::PRIMARY {
            self.viewport = viewport;
        }
    }

    fn sync_scene(&mut self, world: &World, assets: &AssetManager) {
        self.scene.sync(world, assets);
        if let Some(check) = &mut self.scene_check {
            check.run(&self.scene, world, assets);
        }
    }

    fn render(
        &mut self,
        frame: &RenderFrame,
        assets: &AssetManager,
    ) -> Result<FrameOutcome, RendererError> {
        // Step 1: A minimized surface, or a frame with no camera for the
        // primary surface, has nothing to present.
        if self.window_size.0 == 0 || self.window_size.1 == 0 {
            return Ok(FrameOutcome::Skipped);
        }
        let Some(surface_view) = frame.surface_views.get(&SurfaceId::PRIMARY) else {
            return Ok(FrameOutcome::Skipped);
        };

        // Step 2: With a second framebuffer, draw into the other one this
        // frame. The buffer handed out last frame is the one still on its way
        // to the display, and it is not the one written now.
        if let Some(mut second_framebuffer) = self.second_framebuffer.take() {
            std::mem::swap(&mut self.framebuffer, &mut second_framebuffer);
            self.second_framebuffer = Some(second_framebuffer);
        }

        // Step 3: Build the camera's matrices at the display's aspect ratio, not
        // the window's, because the display is what the frame is drawn into.
        let prepare_started = Instant::now();
        let mut camera = CameraParameters::new();
        camera.update_from_components(
            &surface_view.camera,
            &surface_view.transform,
            self.display.width as f32 / self.display.height as f32,
        );
        let viewport = self.drawing_viewport();

        // Step 4: Size the offscreen targets the rendering chain names, and report the
        // ones this config cannot hold. A target costs real memory, so the
        // pass that wanted it is what pays for it, and an embedded device with none says
        // so once instead of failing the frame.
        let allowance = offscreen_allowance(self.config());
        for refusal in self.targets.prepare(
            frame
                .passes
                .iter()
                .chain(frame.append_passes.iter().map(|appended| &appended.pass)),
            (self.display.width, self.display.height),
            allowance,
        ) {
            warn!(
                target: telemetry_target::RENDERING,
                target_name = refusal.name.as_str(),
                detail = refusal.detail.as_str(),
                "offscreen target the config cannot hold"
            );
        }

        // Step 5: Clear the display and run the rendering chain. Each geometry pass draws
        // every instance into the target it names, with its own cull and depth
        // settings, in rendering chain order. The pass that writes the surface is what the
        // frontend presents. Each part is timed separately, so the frame
        // breakdown can say where the draw's time went.
        self.frame_number = self.frame_number.wrapping_add(1);
        let clear_started = Instant::now();
        self.clear(frame.background);
        let clear_micros = clear_started.elapsed().as_micros() as u64;
        let scene_started = Instant::now();
        let (passes_with_draws, stats) = self.run_rendering_chain(frame, &camera, viewport, assets);
        let scene_micros = scene_started.elapsed().as_micros() as u64;

        // Step 6: Draw the UI the frame carries for this surface, then the
        // debug lines and labels over it. The UI textures are applied even
        // when no list draws this frame, so the next frame that draws one has
        // them.
        let ui_started = Instant::now();
        self.ui.apply_textures(&frame.ui.textures);
        let mut drew_ui = false;
        for draw in &frame.ui.draws {
            if draw.surface != SurfaceId::PRIMARY.0 {
                continue;
            }
            drew_ui |= self
                .ui
                .render(&mut self.framebuffer, draw, viewport, self.window_size);
        }
        let ui_micros = ui_started.elapsed().as_micros() as u64;
        let debug_started = Instant::now();
        let drew_debug = debug_draw::render(
            &mut self.framebuffer,
            &frame.debug,
            &camera.view_projection_matrix,
            viewport,
            self.rasterizer.depth(),
        );
        let debug_micros = debug_started.elapsed().as_micros() as u64;
        let prepare_micros = prepare_started.elapsed().as_micros() as u64;

        // Step 7: Record what the frame did, so the host can log it the way it
        // logs the GPU backend's stats. The four section times are parts of
        // `prepare_micros`, and the pixel counts say how much of the loop's
        // work reached the screen.
        self.metrics = RenderMetrics {
            prepare_micros,
            submit_micros: 0,
            passes_with_draws: passes_with_draws + u32::from(drew_ui || drew_debug),
            passes: rendering_chain_length(frame),
            instances: self.scene.drawn_count() as u32,
            instance_bytes: 0,
            sections: [
                Some((CLEAR_SECTION, clear_micros)),
                Some((SCENE_SECTION, scene_micros)),
                Some((UI_SECTION, ui_micros)),
                Some((DEBUG_SECTION, debug_micros)),
                None,
                None,
            ],
            triangles: stats.triangles,
            pixels_visited: stats.pixels_visited,
            pixels_covered: stats.pixels_covered,
            pixels_written: stats.pixels_written,
        };
        Ok(FrameOutcome::Presented)
    }

    fn invalidate_assets(&mut self) {
        self.textures.clear();
    }

    fn display_frame(&self) -> Option<pill_renderer_api::DisplayFrame<'_>> {
        Some(pill_renderer_api::DisplayFrame {
            width: self.framebuffer.width(),
            height: self.framebuffer.height(),
            pixels: self.framebuffer.pixels(),
            byte_order: self.framebuffer.byte_order(),
            first_row: 0,
        })
    }

    fn set_frame_byte_order(&mut self, byte_order: pill_renderer_api::PixelByteOrder) {
        // Every write goes through a framebuffer, and each one converts its own
        // pixels, so the order belongs to the framebuffer alone. The second
        // buffer is set the same way, or a frame drawn into it would reach the
        // display with its bytes swapped.
        self.framebuffer.set_byte_order(byte_order);
        if let Some(second_framebuffer) = self.second_framebuffer.as_mut() {
            second_framebuffer.set_byte_order(byte_order);
        }
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// How many passes a frame's rendering chain has, as the metrics count them.
///
/// A frame with no rendering chain runs one implicit geometry pass, so its count is one
/// rather than none.
fn rendering_chain_length(frame: &RenderFrame) -> u32 {
    frame.passes.len().max(1) as u32
}

/// Adds one pass's counters to a frame's total.
fn add_stats(total: &mut RasterStats, pass: RasterStats) {
    total.triangles = total.triangles.saturating_add(pass.triangles);
    total.pixels_visited = total.pixels_visited.saturating_add(pass.pixels_visited);
    total.pixels_covered = total.pixels_covered.saturating_add(pass.pixels_covered);
    total.pixels_written = total.pixels_written.saturating_add(pass.pixels_written);
    total.vertex_transforms = total
        .vertex_transforms
        .saturating_add(pass.vertex_transforms);
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    use pill_engine::common_components::TransformComponent;
    use pill_engine::Handle;
    use pill_renderer_api::{CameraComponent, SurfaceView};
    use pill_rendering::assets::{Material, Mesh, MeshVertex, Shader, Texture, TextureType};
    use pill_rendering::components::MeshRendererComponent;
    use pill_software_renderer_config::ShadingMethod;
    use pill_software_renderer_config::SoftwareRendererConfig;

    use crate::materials;
    use crate::test_support::{desktop_reference, narrow_config, psram_config};

    /// An attach with no window draws at the size it was given, and an attach
    /// to a window starts at the default display whatever the window's
    /// size.
    #[test]
    fn a_display_attach_takes_its_size_and_a_window_attach_does_not() {
        assert_eq!(
            display_size_for_attach(RawWindowData::display(), 240, 280),
            DisplaySize {
                width: 240,
                height: 280,
            }
        );
        let window = RawWindowData {
            kind: RawWindowKind::Win32,
            ..RawWindowData::display()
        };
        assert_eq!(
            display_size_for_attach(window, 1920, 1080),
            DEFAULT_DISPLAY_SIZE
        );
    }

    /// The display's background as one packed pixel.
    fn background() -> u16 {
        let [red, green, blue, _] = pill_renderer_api::DEFAULT_BACKGROUND;
        pack_rgb565_linear(red, green, blue)
    }

    /// The colour channels of one display pixel.
    fn channels(renderer: &SoftwareRenderer, x: u32, y: u32) -> (f32, f32, f32) {
        crate::framebuffer::unpack_rgb565(
            renderer
                .framebuffer()
                .pixel(x, y)
                .unwrap_or_else(|| panic!("({x}, {y}) is on the display")),
        )
    }

    /// A camera three units in front of the origin, looking down `-Z` with the
    /// default 60-degree field of view.
    fn camera_transform() -> TransformComponent {
        TransformComponent {
            translation: [0.0, 0.0, 3.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
        }
    }

    /// The lights every test scene is drawn with: a directional key light
    /// declared the way a light component declares one, plus its flat ambient
    /// term.
    fn test_lights() -> pill_renderer_api::LightBlock {
        let mut lights = pill_renderer_api::LightBlock::new();
        lights.add_ambient([0.05; 3], 1.0);
        lights.push_directional(pill_renderer_api::DirectionalLightBlock {
            // Toward the light: the vector from the surface to it.
            direction: glam::Vec3::new(0.5, 0.6, 1.0).normalize().to_array(),
            intensity: 3.0,
            colour: [1.0, 0.97, 0.92],
            casts_shadows: 1.0,
        });
        lights
    }

    /// One drawable of a test scene.
    struct TestInstance {
        mesh: Handle<Mesh>,
        material: Handle<Material>,
        transform: TransformComponent,
    }

    /// A frame, and the drawables its world holds.
    struct TestFrame {
        frame: RenderFrame,
        instances: Vec<TestInstance>,
    }

    impl std::ops::Deref for TestFrame {
        type Target = RenderFrame;

        fn deref(&self) -> &RenderFrame {
            &self.frame
        }
    }

    impl std::ops::DerefMut for TestFrame {
        fn deref_mut(&mut self) -> &mut RenderFrame {
            &mut self.frame
        }
    }

    impl SoftwareRenderer {
        /// Puts the frame's drawables in a new world, syncs the scene with it and
        /// draws the frame.
        fn draw(
            &mut self,
            test_frame: &TestFrame,
            assets: &AssetManager,
        ) -> Result<FrameOutcome, RendererError> {
            let mut world = World::new();
            pill_rendering::components::register_components(&mut world);
            for instance in &test_frame.instances {
                world
                    .create_entity()
                    .with(instance.transform)
                    .with(MeshRendererComponent {
                        mesh: instance.mesh,
                        material: instance.material,
                        ..Default::default()
                    })
                    .build()
                    .expect("a drawable");
            }
            self.scene = SceneData::new();
            self.sync_scene(&world, assets);
            self.render(&test_frame.frame, assets)
        }
    }

    /// A frame with the camera bound to its primary surface, the test lights
    /// and these instances.
    fn frame_with(instances: Vec<TestInstance>) -> TestFrame {
        let mut frame = RenderFrame {
            lights: test_lights(),
            ..RenderFrame::default()
        };
        frame.surface_views.insert(
            SurfaceId::PRIMARY,
            SurfaceView {
                camera: CameraComponent::default(),
                transform: camera_transform(),
            },
        );
        TestFrame { frame, instances }
    }

    /// A pass that writes the offscreen target `name`, drawn at `scale`.
    fn pass_writing_offscreen(name: &str, scale: u32) -> pill_renderer_api::ResolvedPass {
        let mut pass = pill_renderer_api::ResolvedPass::builtin();
        pass.name = name.to_owned();
        pass.settings.target = pill_renderer_api::PassTarget::Offscreen(name.to_owned());
        pass.settings.target_scale = scale;
        pass
    }

    /// The key of a shader asset, which is what a pass's `shader` field carries.
    fn shader_key(assets: &mut AssetManager, shader_name: &str) -> pill_renderer_api::AssetKey {
        let shader = assets
            .add_named(
                "shader",
                Shader {
                    name: shader_name.to_owned(),
                    vertex_wgsl: String::new(),
                    fragment_wgsl: String::new(),
                    parameter_slots: Default::default(),
                    texture_slots: Default::default(),
                    pass_engine_parameters: true,
                    pass_camera_parameters: true,
                },
            )
            .expect("a free name");
        pill_renderer_api::AssetKey(pill_rendering::assets::asset_key(shader))
    }

    /// A pass that writes the surface, the way a project's single-pass pipeline
    /// does.
    fn pass_writing_surface() -> pill_renderer_api::ResolvedPass {
        pill_renderer_api::ResolvedPass::builtin()
    }

    /// Whether a target's middle pixel holds a picture rather than the black it
    /// was cleared to.
    fn target_centre_is_drawn(target: &crate::targets::RenderTarget) -> bool {
        target
            .pixel(target.width() / 2, target.height() / 2)
            .is_some_and(|pixel| pixel.iter().take(3).any(|channel| *channel > 0.01))
    }

    /// A vertex with the fields the rasterizer reads.
    fn vertex(position: [f32; 3], texture_coordinates: [f32; 2]) -> MeshVertex {
        MeshVertex {
            position,
            texture_coordinates,
            normal: [0.0, 0.0, 1.0],
            tangent: [1.0, 0.0, 0.0],
            bitangent: [0.0, 1.0, 0.0],
        }
    }

    /// Half the view's height three world units from the camera at the default
    /// field of view: what a frame-filling quad spans.
    const VIEW_HALF_HEIGHT: f32 = 1.732_050_8;

    /// A triangle one unit across in the `XY` plane, facing the camera.
    fn screen_triangle() -> Mesh {
        Mesh::from_data(
            "triangle",
            vec![
                vertex([-0.5, -0.5, 0.0], [0.0, 1.0]),
                vertex([0.5, -0.5, 0.0], [1.0, 1.0]),
                vertex([0.0, 0.5, 0.0], [0.5, 0.0]),
            ],
            vec![0, 1, 2],
        )
    }

    /// A quad covering exactly the camera's view, with the corners of a texture
    /// at its own corners.
    fn view_filling_quad() -> Mesh {
        Mesh::from_data(
            "quad",
            vec![
                vertex([-VIEW_HALF_HEIGHT, VIEW_HALF_HEIGHT, 0.0], [0.0, 0.0]),
                vertex([VIEW_HALF_HEIGHT, VIEW_HALF_HEIGHT, 0.0], [1.0, 0.0]),
                vertex([VIEW_HALF_HEIGHT, -VIEW_HALF_HEIGHT, 0.0], [1.0, 1.0]),
                vertex([-VIEW_HALF_HEIGHT, -VIEW_HALF_HEIGHT, 0.0], [0.0, 1.0]),
            ],
            // Counter-clockwise seen from the camera, so the quad faces it and
            // the renderer's default culling keeps it.
            vec![0, 2, 1, 0, 3, 2],
        )
    }

    /// A white material whose shader is the asset named `shader_name`, which is
    /// how a material reaches a generated shader.
    fn material_with_shader(
        assets: &mut AssetManager,
        shader_name: &str,
    ) -> pill_engine::Handle<Material> {
        let shader = assets
            .add_named(
                "shader",
                Shader {
                    name: shader_name.to_string(),
                    vertex_wgsl: String::new(),
                    fragment_wgsl: String::new(),
                    parameter_slots: Default::default(),
                    texture_slots: Default::default(),
                    pass_engine_parameters: true,
                    pass_camera_parameters: true,
                },
            )
            .expect("a free name");
        let mut material = painted("white", [1.0; 3]);
        material.shader = shader;
        assets.add_named("white", material).expect("a free name")
    }

    fn painted(name: &str, colour: [f32; 3]) -> Material {
        Material::builder(name)
            .color_parameter(materials::BASE_COLOUR_SLOT, colour)
            .build()
    }

    /// The simple-lit scene's pixels drawn onto the display at `shading method`.
    ///
    /// The material names `softest` as the cheapest shading method it still looks right
    /// at. It carries a base colour map with a different texel at each corner,
    /// which makes the three shading methods draw three different pictures. The per-pixel
    /// shading method samples the map pixel by pixel. The Gouraud shading method blends the four
    /// colours it shaded at the corners. The flat shading method shades the face from its
    /// geometry and never reads the second map, a normal map pointing away from
    /// the camera.
    fn lit_scene(shading_method: ShadingMethod, softest: Option<ShadingMethod>) -> Vec<u16> {
        let (assets, mesh, material) = lit_assets(softest);
        let mut renderer = SoftwareRenderer::default();
        renderer.set_shading_method(shading_method);
        draw_lit(&mut renderer, &assets, mesh, material)
    }

    /// The same scene drawn by a renderer that was handed `config`, which is
    /// how a shipped image decides the shading method.
    fn lit_scene_under(config: &SoftwareRendererConfig) -> Vec<u16> {
        let (assets, mesh, material) = lit_assets(None);
        let mut renderer = SoftwareRenderer::default();
        renderer.apply_config(config);
        draw_lit(&mut renderer, &assets, mesh, material)
    }

    /// The assets the lit scene draws, and the material to draw them with.
    fn lit_assets(
        softest: Option<ShadingMethod>,
    ) -> (AssetManager, Handle<Mesh>, Handle<Material>) {
        let mut assets = AssetManager::new();
        let mesh = assets
            .add_named("mesh", view_filling_quad())
            .expect("a free name");
        let away = assets
            .add_named(
                "away",
                Texture::from_rgba("away", TextureType::Normal, vec![128, 128, 0, 255], 1, 1)
                    .expect("a 1x1 RGBA tile"),
            )
            .expect("a free name");
        let corners = assets
            .add_named("corners", corner_texture())
            .expect("a free name");
        let shader = assets
            .add_named(
                "shader",
                Shader {
                    name: "shaders/simple_pipeline/default_lit_fragment.hlsl".to_string(),
                    vertex_wgsl: String::new(),
                    fragment_wgsl: String::new(),
                    parameter_slots: Default::default(),
                    texture_slots: Default::default(),
                    pass_engine_parameters: true,
                    pass_camera_parameters: true,
                },
            )
            .expect("a free name");
        let mut builder = Material::builder("lit")
            .color_parameter(materials::BASE_COLOUR_SLOT, [1.0; 3])
            .texture(materials::BASE_COLOUR_TEXTURE_SLOT, &corners)
            .texture(materials::NORMAL_TEXTURE_SLOT, &away);
        if let Some(softest) = softest {
            let position = ShadingMethod::ALL
                .iter()
                .position(|shading_method| *shading_method == softest)
                .expect("every shading method is in ALL");
            builder =
                builder.scalar_parameter(materials::SOFTWARE_SHADING_METHOD_SLOT, position as f32);
        }
        let mut material = builder.build();
        material.shader = shader;
        let material = assets.add_named("lit", material).expect("a free name");
        (assets, mesh, material)
    }

    /// Draws the lit scene once through `renderer` and returns its pixels.
    fn draw_lit(
        renderer: &mut SoftwareRenderer,
        assets: &AssetManager,
        mesh: Handle<Mesh>,
        material: Handle<Material>,
    ) -> Vec<u16> {
        renderer
            .draw(
                &frame_with(vec![instance(
                    mesh,
                    material,
                    [0.0; 3],
                    [0.0, 0.0, 0.0, 1.0],
                )]),
                assets,
            )
            .expect("a frame from a camera");
        renderer.framebuffer().pixels().to_vec()
    }

    /// The fog the frame carries reaches the drawn surface: a thick red fog
    /// changes the picture, and taking it away restores the picture exactly.
    #[test]
    fn the_frames_fog_is_drawn_over_the_surface() {
        let (assets, mesh, material) = lit_assets(None);
        let mut renderer = SoftwareRenderer::default();
        // The per-pixel method draws through the generated shader, which is
        // where the fog is applied.
        renderer.set_shading_method(ShadingMethod::PerPixel);
        let mut frame = frame_with(vec![instance(
            mesh,
            material,
            [0.0; 3],
            [0.0, 0.0, 0.0, 1.0],
        )]);

        renderer.draw(&frame, &assets).expect("a frame");
        let unfogged = renderer.framebuffer().pixels().to_vec();

        frame.fog = pill_renderer_api::FogView {
            color: [1.0, 0.0, 0.0],
            density: 1.0,
        };
        renderer.draw(&frame, &assets).expect("a frame");
        let fogged = renderer.framebuffer().pixels().to_vec();
        assert_ne!(fogged, unfogged, "a thick red fog drew the same picture");

        // The same frame with no fog draws exactly the picture it drew before,
        // which is the promise a scene without fog relies on.
        frame.fog = pill_renderer_api::FogView::default();
        renderer.draw(&frame, &assets).expect("a frame");
        assert_eq!(renderer.framebuffer().pixels().to_vec(), unfogged);
    }

    /// A material may name the cheapest shading method it still looks right at. It is
    /// drawn no finer than that, and a request finer than the renderer's own
    /// shading method is capped to the renderer's, the way a config caps one.
    #[test]
    fn a_material_names_the_shading_method_it_needs_and_the_renderer_caps_it() {
        let flat = lit_scene(ShadingMethod::Flat, None);
        let per_pixel = lit_scene(ShadingMethod::PerPixel, None);
        assert_ne!(
            flat, per_pixel,
            "the two shading methods draw the same pixels, so this test proves nothing"
        );

        assert_eq!(
            lit_scene(ShadingMethod::PerPixel, Some(ShadingMethod::Flat)),
            flat,
            "a material that asks for flat was shaded finer than it asked for"
        );
        assert_eq!(
            lit_scene(ShadingMethod::Flat, Some(ShadingMethod::PerPixel)),
            flat,
            "a material that asks for per pixel was drawn above the renderer's shading method"
        );
        assert_eq!(
            lit_scene(ShadingMethod::PerPixel, Some(ShadingMethod::PerPixel)),
            per_pixel,
            "a material that asks for per pixel was drawn flat"
        );
    }

    /// The lambert scene drawn under a plan, as the pixels it drew and the
    /// config the renderer reported afterwards.
    ///
    /// `renderer_shading_method` is the shading method the host sets on the renderer. The plan's
    /// config caps what a material may ask for, and `planned_shading_method` is the shading method
    /// the plan names for the material. `material_shading_method` is the material's own
    /// `software_shading_method`.
    fn planned_scene(
        renderer_shading_method: ShadingMethod,
        config: pill_software_renderer_config::SoftwareRendererConfig,
        planned_shading_method: ShadingMethod,
        material_shading_method: Option<ShadingMethod>,
    ) -> (Vec<u16>, Option<String>) {
        let mut assets = AssetManager::new();
        // The quad's face points at the camera while its corner normals point up
        // and down. That makes the flat shading method, which shades the face, and the
        // Gouraud shading method, which shades the corners, light it differently.
        let mut bent = view_filling_quad();
        for (index, vertex) in std::sync::Arc::make_mut(&mut bent.vertices)
            .iter_mut()
            .enumerate()
        {
            vertex.normal = if index < 2 {
                [0.0, 1.0, 0.0]
            } else {
                [0.0, -1.0, 0.0]
            };
        }
        let mesh = assets.add_named("mesh", bent).expect("a free name");
        let shader = assets
            .add_named(
                "shader",
                Shader {
                    name: "shaders/builtin_shaders/lambert_fragment.hlsl".to_string(),
                    vertex_wgsl: String::new(),
                    fragment_wgsl: String::new(),
                    parameter_slots: Default::default(),
                    texture_slots: Default::default(),
                    pass_engine_parameters: true,
                    pass_camera_parameters: true,
                },
            )
            .expect("a free name");
        let mut builder = Material::builder("materials/lambert.material")
            .color_parameter(materials::BASE_COLOUR_SLOT, [1.0; 3]);
        if let Some(material_shading_method) = material_shading_method {
            let position = ShadingMethod::ALL
                .iter()
                .position(|shading_method| *shading_method == material_shading_method)
                .expect("every shading method is in ALL");
            builder =
                builder.scalar_parameter(materials::SOFTWARE_SHADING_METHOD_SLOT, position as f32);
        }
        let mut material = builder.build();
        material.shader = shader;
        let material = assets.add_named("lambert", material).expect("a free name");

        let mut renderer = SoftwareRenderer::default();
        renderer.set_shading_method(renderer_shading_method);
        renderer.set_plan(&pill_software_renderer_config::ResolvedPlan {
            target: "embedded_device".to_string(),
            software_renderer_config: config,
            materials: vec![pill_software_renderer_config::PlannedMaterial {
                asset: "materials/lambert.material".to_string(),
                shading_method: planned_shading_method,
            }],
            passes: Vec::new(),
            textures: Vec::new(),
            shaders: Vec::new(),
        });
        renderer
            .draw(
                &frame_with(vec![instance(
                    mesh,
                    material,
                    [0.0; 3],
                    [0.0, 0.0, 0.0, 1.0],
                )]),
                &assets,
            )
            .expect("a frame from a camera");
        let config = renderer.capabilities().software_renderer_config;
        (renderer.framebuffer().pixels().to_vec(), config)
    }

    /// A Lambert material draws at the flat shading method and at the Gouraud shading method, and
    /// the config reports both the picture and itself.
    #[test]
    fn a_lambert_material_draws_at_the_flat_and_gouraud_shading_methods() {
        let (flat, config) = planned_scene(
            ShadingMethod::PerPixel,
            narrow_config(),
            ShadingMethod::Flat,
            None,
        );
        let (gouraud, _) = planned_scene(
            ShadingMethod::PerPixel,
            narrow_config(),
            ShadingMethod::Gouraud,
            None,
        );

        assert_eq!(config.as_deref(), Some("narrow"));
        assert_ne!(
            flat, gouraud,
            "the two shading methods drew the same picture, so this test proves nothing"
        );
        assert_ne!(
            flat,
            vec![0_u16; flat.len()],
            "the flat shading method drew nothing"
        );
    }

    /// A plan's shading method is the check's answer for that material, so the renderer's
    /// own lower default does not lower it again. This is the C6 case: an
    /// embedded device that defaults to flat still draws a material the check planned at
    /// Gouraud.
    #[test]
    fn a_planned_shading_method_is_not_lowered_to_the_renderers_default_shading_method() {
        let (planned_gouraud, _) = planned_scene(
            ShadingMethod::Flat,
            narrow_config(),
            ShadingMethod::Gouraud,
            None,
        );
        let (rendered_at_gouraud, _) = planned_scene(
            ShadingMethod::PerPixel,
            narrow_config(),
            ShadingMethod::Gouraud,
            None,
        );
        let (planned_flat, _) = planned_scene(
            ShadingMethod::Flat,
            narrow_config(),
            ShadingMethod::Flat,
            None,
        );

        assert_eq!(
            planned_gouraud, rendered_at_gouraud,
            "the plan's Gouraud shading method was lowered to the renderer's flat default"
        );
        assert_ne!(
            planned_gouraud, planned_flat,
            "the plan's two shading methods drew the same picture, so this test proves nothing"
        );
    }

    /// The config's `max_resolution` is the largest surface the renderer
    /// allocates, whatever size the project's display driver reports.
    #[test]
    fn the_config_caps_the_display_size() {
        let config = narrow_config();
        let display = |width, height| DisplaySize { width, height };
        let capped = |width, height| display_within_config(display(width, height), Some(&config));

        assert_eq!(capped(320, 240), display(240, 240));
        assert_eq!(capped(240, 280), display(240, 240));
        assert_eq!(capped(160, 120), display(160, 120));
        assert_eq!(
            display_within_config(display(320, 240), None),
            display(320, 240)
        );
    }

    /// The config caps a material's request. A Lambert material that asks for
    /// the per-pixel shading method on an embedded device offering flat and Gouraud is drawn at
    /// Gouraud.
    #[test]
    fn the_config_caps_the_shading_method_a_material_asks_for() {
        let (gouraud, _) = planned_scene(
            ShadingMethod::PerPixel,
            narrow_config(),
            ShadingMethod::Gouraud,
            None,
        );
        let (capped, _) = planned_scene(
            ShadingMethod::PerPixel,
            narrow_config(),
            ShadingMethod::PerPixel,
            Some(ShadingMethod::PerPixel),
        );

        assert_eq!(
            capped, gouraud,
            "a per-pixel request on a flat-or-Gouraud embedded device did not become Gouraud"
        );
    }

    /// The plan's shading method wins over the material's own field, which is what the
    /// check resolved the project to.
    #[test]
    fn the_plans_shading_method_wins_over_the_materials_field() {
        let (flat, _) = planned_scene(
            ShadingMethod::PerPixel,
            narrow_config(),
            ShadingMethod::Flat,
            None,
        );
        let (gouraud, _) = planned_scene(
            ShadingMethod::PerPixel,
            narrow_config(),
            ShadingMethod::Gouraud,
            None,
        );
        let (planned, _) = planned_scene(
            ShadingMethod::PerPixel,
            narrow_config(),
            ShadingMethod::Gouraud,
            Some(ShadingMethod::Flat),
        );

        assert_eq!(
            planned, gouraud,
            "the plan said Gouraud and the material's field said flat: the field won"
        );
        assert_ne!(planned, flat);
    }

    /// A renderer given no plan reports no config and keeps drawing at its own
    /// shading method, which is what a host without a target does.
    #[test]
    fn a_renderer_without_a_plan_reports_no_config() {
        let mut renderer = SoftwareRenderer::default();

        assert_eq!(renderer.capabilities().software_renderer_config, None);
        renderer.set_shading_method(ShadingMethod::PerPixel);
        assert_eq!(renderer.config(), None);
    }

    /// A shipped image hands the renderer the config its bundle carries, and
    /// the picture changes with it. The same scene drawn under an embedded device's flat
    /// config and under the same config with Gouraud as the default is not the
    /// same picture. That is what a target's `default_shading_method` means on a device,
    /// where nothing else sets the shading method.
    #[test]
    fn a_bundle_config_sets_the_shading_method_the_next_frames_draw_at() {
        let mut flat_config = narrow_config();
        flat_config.default_shading_method = ShadingMethod::Flat;
        let mut gouraud_config = flat_config.clone();
        gouraud_config.default_shading_method = ShadingMethod::Gouraud;

        let flat = lit_scene_under(&flat_config);
        let gouraud = lit_scene_under(&gouraud_config);

        assert_ne!(
            flat, gouraud,
            "a Gouraud default drew the same pixels as a flat one"
        );
    }

    /// The config a bundle names is the one the renderer reports, so a reader of
    /// the log and of `capabilities()` sees what the frame draws under.
    #[test]
    fn a_bundle_config_is_reported_as_the_renderers_config() {
        let mut renderer = SoftwareRenderer::default();
        let mut config = narrow_config();
        config.default_shading_method = ShadingMethod::Gouraud;

        renderer.apply_config(&config);

        assert_eq!(renderer.shading_method(), ShadingMethod::Gouraud);
        assert_eq!(
            renderer.capabilities().software_renderer_config.as_deref(),
            Some("narrow")
        );
    }

    /// A config whose shading method list stops at flat is never asked for more, even
    /// when it names a finer default. The renderer follows the embedded device, not the
    /// request.
    #[test]
    fn a_config_that_cannot_draw_gouraud_is_asked_only_for_flat() {
        let mut renderer = SoftwareRenderer::default();
        let mut config = narrow_config();
        config.shading_methods = vec![ShadingMethod::Flat];
        config.default_shading_method = ShadingMethod::Gouraud;

        renderer.apply_config(&config);

        assert_eq!(renderer.shading_method(), ShadingMethod::Flat);
    }

    /// A rendering chain that draws into two targets draws both, at the scale each pass
    /// names. The frame carries one instance list, so the two pictures show the
    /// same scene at the same size.
    #[test]
    fn two_geometry_passes_draw_into_their_own_targets() {
        let (assets, mesh, material) = lit_assets(None);
        let mut renderer = SoftwareRenderer::default();
        renderer.apply_config(&desktop_reference());
        let mut frame = frame_with(vec![instance(
            mesh,
            material,
            [0.0; 3],
            [0.0, 0.0, 0.0, 1.0],
        )]);
        frame.passes = vec![
            pass_writing_offscreen("albedo", 1),
            pass_writing_offscreen("normals", 1),
        ];

        renderer
            .draw(&frame, &assets)
            .expect("a frame from a camera");

        let albedo = renderer.targets.target("albedo").expect("the first target");
        let normals = renderer
            .targets
            .target("normals")
            .expect("the second target");
        assert_eq!((albedo.width(), albedo.height()), (240, 240));
        assert_eq!((normals.width(), normals.height()), (240, 240));
        assert!(
            target_centre_is_drawn(albedo),
            "the first pass drew nothing"
        );
        assert!(
            target_centre_is_drawn(normals),
            "the second pass drew nothing"
        );
        assert_eq!(
            renderer.targets.bytes(),
            2 * 240 * 240 * 8,
            "the two pictures are two buffers"
        );
        assert_eq!(
            renderer.metrics().passes,
            2,
            "the metrics count the rendering chain's passes"
        );
        assert_eq!(renderer.metrics().passes_with_draws, 2);
        assert_eq!(
            renderer.framebuffer().pixel(120, 120),
            Some(background()),
            "a rendering chain that draws off screen leaves the display at its background"
        );
    }

    /// The pass that writes the surface is what the frontend presents; a rendering chain
    /// that writes only a target leaves the display alone.
    #[test]
    fn the_pass_that_writes_the_surface_is_the_one_presented() {
        let (assets, mesh, material) = lit_assets(None);
        let instance = instance(mesh, material, [0.0; 3], [0.0, 0.0, 0.0, 1.0]);

        let mut presented = SoftwareRenderer::default();
        presented.apply_config(&desktop_reference());
        let mut frame = frame_with(vec![instance]);
        frame.passes = vec![pass_writing_offscreen("bloom", 1), pass_writing_surface()];
        presented
            .draw(&frame, &assets)
            .expect("a frame from a camera");

        let target = presented.targets.target("bloom").expect("the target");
        assert!(
            target_centre_is_drawn(target),
            "the offscreen pass drew nothing"
        );
        assert_ne!(
            presented.framebuffer().pixel(120, 120),
            Some(background()),
            "the surface pass is the one the display shows"
        );
    }

    /// A pass's own cull setting decides which side it draws, so a rendering chain can
    /// draw the inside of a shape the way a pass with no cull draws the outside.
    #[test]
    fn a_pass_draws_the_side_its_cull_setting_names() {
        let (assets, mesh, material) = lit_assets(None);
        let instance = instance(mesh, material, [0.0; 3], [0.0, 0.0, 0.0, 1.0]);
        let mut renderer = SoftwareRenderer::default();
        let mut frame = frame_with(vec![instance]);
        let mut pass = pass_writing_surface();
        pass.settings.cull = pill_renderer_api::CullMode::Front;
        frame.passes = vec![pass];

        renderer
            .draw(&frame, &assets)
            .expect("a frame from a camera");

        assert_eq!(
            renderer.framebuffer().pixel(120, 120),
            Some(background()),
            "a pass that culls the faces the camera sees drew the quad anyway"
        );
    }

    /// A material whose shader no generated code answers draws flat, and the
    /// renderer says so once for it rather than every frame.
    #[test]
    fn a_material_without_generated_code_says_so_once() {
        let mut renderer = SoftwareRenderer::default();
        renderer.set_shading_method(ShadingMethod::PerPixel);
        let mut assets = AssetManager::new();
        let mesh = assets
            .add_named("triangle", screen_triangle())
            .expect("a free name");
        let material = material_with_shader(&mut assets, "shaders/pbr_pipeline/pbr_fragment.hlsl");
        let frame = frame_with(vec![instance(
            mesh,
            material,
            [0.0; 3],
            [0.0, 0.0, 0.0, 1.0],
        )]);

        for _ in 0..2 {
            renderer
                .draw(&frame, &assets)
                .expect("a frame from a camera");
        }

        let (red, green, _) = channels(&renderer, 120, 130);
        assert!(red > 0.5 && green > 0.5, "the fallback drew nothing");
        let names: Vec<&str> = renderer.rasterizer.fallen_back_materials().collect();
        assert_eq!(
            names,
            ["white"],
            "the fallback is reported once, for the material that needs it"
        );
    }

    /// A fullscreen pass with no shader the processor can run is skipped,
    /// reported once by name, and the geometry after it still draws.
    #[test]
    fn a_fullscreen_pass_is_skipped_and_reported_once() {
        let (assets, mesh, material) = lit_assets(None);
        let mut renderer = SoftwareRenderer::default();
        renderer.apply_config(&desktop_reference());
        let mut bloom = pass_writing_offscreen("bloom", 2);
        bloom.settings.kind = PassKind::Fullscreen;
        let mut frame = frame_with(vec![instance(
            mesh,
            material,
            [0.0; 3],
            [0.0, 0.0, 0.0, 1.0],
        )]);
        frame.passes = vec![bloom, pass_writing_surface()];

        for _ in 0..2 {
            renderer
                .draw(&frame, &assets)
                .expect("a frame from a camera");
        }

        let reported: Vec<&str> = renderer
            .reported_passes
            .iter()
            .map(String::as_str)
            .collect();
        assert_eq!(reported, ["bloom"], "the skipped pass is named once");
        let target = renderer.targets.target("bloom").expect("the target");
        assert!(
            !target_centre_is_drawn(target),
            "a pass that was skipped drew into its target"
        );
        assert_ne!(
            renderer.framebuffer().pixel(120, 120),
            Some(background()),
            "the geometry pass after the skipped one still drew"
        );
    }

    /// The config decides the texture filtering and whether a mip chain is
    /// kept: the cache is rebuilt when a config arrives, and an embedded device that
    /// keeps no chain gets none.
    #[test]
    fn the_config_decides_whether_the_mip_chain_is_kept() {
        let mut renderer = SoftwareRenderer::default();
        assert!(
            !renderer.textures.mipmaps(),
            "a renderer given no config keeps one level"
        );

        renderer.apply_config(&desktop_reference());
        assert!(renderer.textures.mipmaps(), "the desktop keeps a chain");

        renderer.apply_config(&narrow_config());
        assert!(
            !renderer.textures.mipmaps(),
            "an embedded device config that keeps no chain gets none"
        );
    }

    /// A fullscreen pass runs its shader for every pixel of its target, edges
    /// included: the unlit built-in paints the whole picture one colour.
    #[test]
    fn a_fullscreen_pass_writes_its_shaders_colour_to_its_target() {
        let mut assets = AssetManager::new();
        let key = shader_key(&mut assets, "shaders/builtin_shaders/unlit_fragment.hlsl");
        let mut renderer = SoftwareRenderer::default();
        renderer.apply_config(&desktop_reference());
        let mut pass = pass_writing_offscreen("screen", 1);
        pass.settings.kind = PassKind::Fullscreen;
        pass.shader = Some(key);
        let mut frame = frame_with(Vec::new());
        frame.passes = vec![pass];

        renderer
            .draw(&frame, &assets)
            .expect("a frame from a camera");

        let target = renderer.targets.target("screen").expect("the target");
        for (x, y) in [(0, 0), (239, 0), (0, 239), (239, 239), (120, 120)] {
            let pixel = target.pixel(x, y).expect("in bounds");
            assert!(
                pixel.iter().take(3).all(|channel| *channel > 0.9),
                "the pass left ({x}, {y}) at {pixel:?}"
            );
        }
        assert_eq!(renderer.metrics().passes_with_draws, 1);
    }

    /// A pass that samples an offscreen target reads what the geometry pass drew
    /// into it: the unlit shader copies the target it is bound to onto the display.
    #[test]
    fn a_fullscreen_pass_reads_the_target_it_samples() {
        let mut assets = AssetManager::new();
        let mesh = assets
            .add_named("mesh", view_filling_quad())
            .expect("a free name");
        let material = assets
            .add_named("lit", painted("lit", [1.0, 0.2, 0.2]))
            .expect("a free name");
        let key = shader_key(&mut assets, "shaders/builtin_shaders/unlit_fragment.hlsl");
        let mut copy = pass_writing_surface();
        copy.settings.kind = PassKind::Fullscreen;
        copy.shader = Some(key);
        copy.inputs.insert(
            materials::BASE_COLOUR_TEXTURE_SLOT.to_owned(),
            "albedo".to_owned(),
        );
        let mut renderer = SoftwareRenderer::default();
        renderer.apply_config(&desktop_reference());
        let mut frame = frame_with(vec![instance(
            mesh,
            material,
            [0.0; 3],
            [0.0, 0.0, 0.0, 1.0],
        )]);
        frame.passes = vec![pass_writing_offscreen("albedo", 1), copy];

        renderer
            .draw(&frame, &assets)
            .expect("a frame from a camera");

        let albedo = renderer.targets.target("albedo").expect("the target");
        let drawn = albedo.pixel(120, 120).expect("in bounds");
        assert!(
            drawn[0] > 0.2,
            "the geometry pass drew nothing into its target: {drawn:?}"
        );
        let (display_red, _, _) = channels(&renderer, 120, 120);
        assert!(
            (display_red - drawn[0]).abs() < 0.05,
            "the fullscreen pass showed {display_red} where its input target holds {}",
            drawn[0]
        );
    }

    /// A fullscreen pass's target is its `target_scale` times the surface, and
    /// its shader writes exactly that many pixels. A geometry pass at another
    /// scale is refused rather than drawn at the wrong size.
    #[test]
    fn target_scale_sizes_a_fullscreen_pass_and_never_a_geometry_pass() {
        let mut assets = AssetManager::new();
        let key = shader_key(&mut assets, "shaders/builtin_shaders/unlit_fragment.hlsl");
        let mut renderer = SoftwareRenderer::default();
        renderer.apply_config(&desktop_reference());
        let mut half = pass_writing_offscreen("half", 2);
        half.settings.kind = PassKind::Fullscreen;
        half.shader = Some(key);
        let mut frame = frame_with(Vec::new());
        frame.passes = vec![half];

        renderer
            .draw(&frame, &assets)
            .expect("a frame from a camera");

        let target = renderer.targets.target("half").expect("the target");
        assert_eq!((target.width(), target.height()), (120, 120));
        assert_eq!(
            renderer.metrics().pixels_written,
            120 * 120,
            "the pass writes its own target and no more"
        );

        let mut scaled = pass_writing_offscreen("wrong", 2);
        scaled.settings.kind = PassKind::Geometry;
        let mut frame = frame_with(Vec::new());
        frame.passes = vec![scaled];
        renderer
            .draw(&frame, &assets)
            .expect("a frame from a camera");

        assert!(
            renderer.reported_passes.contains("wrong"),
            "a scaled geometry pass is refused and reported once"
        );
        assert_eq!(renderer.metrics().passes_with_draws, 0);
    }

    /// A config that draws no sky per pixel replaces a sky pass with a clear
    /// colour. The pass wipes its target instead of drawing, and it is not
    /// reported as a skip.
    #[test]
    fn a_sky_pass_on_a_config_without_a_per_pixel_sky_is_a_clear_colour() {
        let (assets, mesh, material) = lit_assets(None);
        let mut config = psram_config();
        config.sky = SkySupport::ClearOrGradient;
        let mut sky = pass_writing_offscreen("sky", 1);
        sky.settings.kind = PassKind::Sky;
        let mut renderer = SoftwareRenderer::default();
        renderer.apply_config(&config);
        let mut frame = frame_with(vec![instance(
            mesh,
            material,
            [0.0; 3],
            [0.0, 0.0, 0.0, 1.0],
        )]);
        frame.passes = vec![pass_writing_offscreen("sky", 1), sky];

        renderer
            .draw(&frame, &assets)
            .expect("a frame from a camera");

        let target = renderer.targets.target("sky").expect("the target");
        let shown = target.pixel(120, 120).expect("in bounds");
        let [red, green, blue, _] = pill_renderer_api::DEFAULT_BACKGROUND;
        for (channel, expected) in shown.iter().zip([red, green, blue]) {
            assert!(
                (channel - expected).abs() < 0.02,
                "the sky pass showed {shown:?} instead of the background"
            );
        }
        assert!(
            !renderer.reported_passes.contains("sky"),
            "a replaced pass is not a skipped one"
        );
    }

    /// A rendering chain that names an offscreen target gets the memory it asks for when
    /// the config allows one, and none at all when it does not. The frame is
    /// still presented either way, because a target is what a pass draws into,
    /// not something the whole frame needs.
    #[test]
    fn an_offscreen_target_is_held_only_where_the_config_allows_one() {
        let assets = AssetManager::new();
        let mut frame = frame_with(Vec::new());
        frame.passes.push(pass_writing_offscreen("bloom", 2));

        let mut device = SoftwareRenderer::default();
        device.apply_config(&narrow_config());
        assert_eq!(
            device.draw(&frame, &assets).expect("the frame is drawn"),
            FrameOutcome::Presented
        );
        assert!(
            device.targets.is_empty(),
            "a config with no offscreen memory allocated a target"
        );

        let mut desktop = SoftwareRenderer::default();
        desktop.apply_config(&desktop_reference());
        assert_eq!(
            desktop.draw(&frame, &assets).expect("the frame is drawn"),
            FrameOutcome::Presented
        );
        let bloom = desktop.targets.target("bloom").expect("the named target");
        assert_eq!((bloom.width(), bloom.height()), (120, 120));
        assert_eq!(
            bloom.format(),
            pill_software_renderer_config::OffscreenFormat::Rgba16f,
            "the desktop stores a target in the widest format it allows"
        );
    }

    /// With a second framebuffer the renderer alternates between them. The frame
    /// it hands out is never the one it handed out last, so the draw that follows
    /// cannot write into pixels the display is still reading. Both buffers hold the
    /// same picture, which is what makes the swap invisible.
    #[test]
    fn a_second_framebuffer_alternates_so_the_last_frame_can_still_be_read() {
        let (assets, mesh, material) = lit_assets(None);
        let mut renderer = SoftwareRenderer::default();
        renderer.enable_double_buffering(true);
        assert!(renderer.double_buffering());

        let first = draw_lit(&mut renderer, &assets, mesh, material);
        let first_pixels = renderer.display_frame().expect("a frame").pixels.as_ptr();
        let second = draw_lit(&mut renderer, &assets, mesh, material);
        let second_pixels = renderer.display_frame().expect("a frame").pixels.as_ptr();

        assert_ne!(
            first_pixels, second_pixels,
            "the same buffer was drawn twice, so the frame before it was still being read through it"
        );
        assert_eq!(first, second, "the two buffers hold different pictures");

        renderer.enable_double_buffering(false);
        assert!(
            !renderer.double_buffering(),
            "the second buffer is given back"
        );
    }

    /// The second buffer reads its pixels in the display's byte order too. The
    /// order is set once, before the first frame, and the buffer drawn after a
    /// swap is the one that swap put there.
    #[test]
    fn the_second_framebuffer_reads_its_pixels_in_display_order() {
        let (assets, mesh, material) = lit_assets(None);
        let mut renderer = SoftwareRenderer::default();
        renderer.enable_double_buffering(true);
        renderer.set_frame_byte_order(pill_renderer_api::PixelByteOrder::HighByteFirst);

        draw_lit(&mut renderer, &assets, mesh, material);
        draw_lit(&mut renderer, &assets, mesh, material);

        assert_eq!(
            renderer.display_frame().expect("a frame").byte_order,
            pill_renderer_api::PixelByteOrder::HighByteFirst,
            "the second buffer kept the processor's order and would reach the display swapped"
        );
    }

    /// A renderer set to the Gouraud shading method runs the shader per corner instead of
    /// drawing flat: the scene it draws is neither the flat picture nor the
    /// per-pixel one.
    #[test]
    fn the_gouraud_shading_method_shades_the_corners_rather_than_the_face() {
        let flat = lit_scene(ShadingMethod::Flat, None);
        let per_pixel = lit_scene(ShadingMethod::PerPixel, None);
        let gouraud = lit_scene(ShadingMethod::Gouraud, None);

        assert_ne!(
            gouraud, flat,
            "the Gouraud shading method drew the flat picture"
        );
        assert_ne!(
            gouraud, per_pixel,
            "the Gouraud shading method shaded every pixel instead of the corners"
        );
    }

    /// An instance of the mesh and material the handles name, at `translation`.
    fn instance(
        mesh: pill_engine::Handle<Mesh>,
        material: pill_engine::Handle<Material>,
        translation: [f32; 3],
        rotation: [f32; 4],
    ) -> TestInstance {
        TestInstance {
            mesh,
            material,
            transform: TransformComponent {
                translation,
                rotation,
                scale: [1.0; 3],
            },
        }
    }

    /// A 2x2 texture whose four texels are red, green, blue and white, so a
    /// sampled corner is recognisable by its channels.
    fn corner_texture() -> Texture {
        Texture::from_rgba(
            "corners",
            TextureType::Color,
            vec![
                255, 0, 0, 255, // top-left red
                0, 255, 0, 255, // top-right green
                0, 0, 255, 255, // bottom-left blue
                255, 255, 255, 255, // bottom-right white
            ],
            2,
            2,
        )
        .expect("a 2x2 RGBA texture")
    }

    #[test]
    fn a_frame_draws_the_triangle_and_leaves_the_rest_at_the_background() {
        let mut assets = AssetManager::new();
        let mesh = assets
            .add_named("triangle", screen_triangle())
            .expect("a free name");
        let material = assets
            .add_named("white", painted("white", [1.0; 3]))
            .expect("a free name");
        let mut renderer = SoftwareRenderer::default();

        let outcome = renderer
            .draw(
                &frame_with(vec![instance(
                    mesh,
                    material,
                    [0.0; 3],
                    [0.0, 0.0, 0.0, 1.0],
                )]),
                &assets,
            )
            .expect("a frame from a camera");

        assert_eq!(outcome, FrameOutcome::Presented);
        // Inside the triangle, the material's white is lit but not pure white.
        let (red, green, _) = channels(&renderer, 120, 130);
        assert!(red > 0.5 && green > 0.5, "the triangle should be drawn");
        // Outside it, the display keeps the background colour.
        assert_eq!(renderer.framebuffer().pixel(10, 10), Some(background()));
        assert_eq!(renderer.framebuffer().pixel(230, 220), Some(background()));
        assert_eq!(renderer.metrics().passes_with_draws, 1);
    }

    /// The frame's own background is what the display shows where nothing drew,
    /// so the colour a project sets in the rendering manager reaches the
    /// picture. A sky draws over it, which the sky tests cover.
    #[test]
    fn the_frames_background_is_drawn_where_nothing_covered_it() {
        let mut assets = AssetManager::new();
        let mesh = assets
            .add_named("triangle", screen_triangle())
            .expect("a free name");
        let material = assets
            .add_named("red", painted("red", [1.0, 0.0, 0.0]))
            .expect("a free name");
        let mut renderer = SoftwareRenderer::default();
        let mut frame = frame_with(vec![instance(
            mesh,
            material,
            [0.0; 3],
            [0.0, 0.0, 0.0, 1.0],
        )]);
        frame.background = [0.0, 1.0, 0.0, 1.0];

        renderer
            .draw(&frame, &assets)
            .expect("a frame from a camera");

        assert_eq!(
            renderer.framebuffer().pixel(10, 10),
            Some(pack_rgb565_linear(0.0, 1.0, 0.0)),
            "the frame's background did not reach the display"
        );
    }

    /// The per-pixel shading method runs a material's generated shader for every pixel.
    /// The unlit built-in paints a white mesh white through its own fragment
    /// stage, and the display outside the triangle keeps the background.
    #[test]
    fn a_per_pixel_material_draws_with_its_generated_shader() {
        let mut assets = AssetManager::new();
        let mesh = assets
            .add_named("triangle", screen_triangle())
            .expect("a free name");
        let material =
            material_with_shader(&mut assets, "shaders/builtin_shaders/unlit_fragment.hlsl");
        let mut renderer = SoftwareRenderer::default();
        renderer.set_shading_method(ShadingMethod::PerPixel);

        let outcome = renderer
            .draw(
                &frame_with(vec![instance(
                    mesh,
                    material,
                    [0.0; 3],
                    [0.0, 0.0, 0.0, 1.0],
                )]),
                &assets,
            )
            .expect("a frame from a camera");

        assert_eq!(outcome, FrameOutcome::Presented);
        let (red, green, _) = channels(&renderer, 120, 130);
        assert!(
            red > 0.9 && green > 0.9,
            "the per-pixel triangle is not white: {red} {green}"
        );
        assert_eq!(renderer.framebuffer().pixel(10, 10), Some(background()));
        assert_eq!(renderer.shading_method(), ShadingMethod::PerPixel);
    }

    /// The unlit shader's own text, which is what its generated code was
    /// generated from.
    #[cfg(feature = "interpreter")]
    const UNLIT_TEXT: &str = include_str!(
        "../../../../../pill_rendering_core/modules/runtime/shaders/res/shaders/builtin_shaders/unlit_fragment.wgsl"
    );

    /// An edited built-in draws its own text. The shader asset carries the unlit
    /// shader with the tint multiply removed, so the frame shows the texture
    /// rather than the green tint the material asks for.
    #[cfg(feature = "interpreter")]
    #[test]
    fn an_edited_shader_draws_its_own_text_in_a_frame() {
        let tint_line = "sampled_0.xyz * material_0.tint_0.xyz";
        assert!(UNLIT_TEXT.contains(tint_line), "the unlit shader changed");
        let drawn_with = |fragment: &str| {
            let mut assets = AssetManager::new();
            let mesh = assets
                .add_named("triangle", screen_triangle())
                .expect("a free name");
            let shader = assets
                .add_named(
                    "shader",
                    Shader {
                        name: "shaders/builtin_shaders/unlit_fragment.hlsl".to_string(),
                        vertex_wgsl: String::new(),
                        fragment_wgsl: fragment.to_string(),
                        parameter_slots: Default::default(),
                        texture_slots: Default::default(),
                        pass_engine_parameters: true,
                        pass_camera_parameters: true,
                    },
                )
                .expect("a free name");
            let mut material = painted("green", [0.0, 1.0, 0.0]);
            material.shader = shader;
            let material = assets.add_named("green", material).expect("a free name");
            let mut renderer = SoftwareRenderer::default();
            renderer.set_shading_method(ShadingMethod::PerPixel);
            let outcome = renderer
                .draw(
                    &frame_with(vec![instance(
                        mesh,
                        material,
                        [0.0; 3],
                        [0.0, 0.0, 0.0, 1.0],
                    )]),
                    &assets,
                )
                .expect("a frame from a camera");
            assert_eq!(outcome, FrameOutcome::Presented);
            channels(&renderer, 120, 130)
        };

        let (red, green, blue) = drawn_with(UNLIT_TEXT);
        assert!(
            red < 0.2 && green > 0.9 && blue < 0.2,
            "the unchanged shader did not apply the green tint: {red} {green} {blue}"
        );
        let edited = UNLIT_TEXT.replace(tint_line, "sampled_0.xyz");
        let (red, green, blue) = drawn_with(&edited);
        assert!(
            red > 0.9 && green > 0.9 && blue > 0.9,
            "the edit never reached the frame: {red} {green} {blue}"
        );
    }

    /// An edit to a shader's text reaches the next frame drawn from the same
    /// assets. The frame before the edit shows the generated stage's picture, and
    /// the one after shows what the new text computes, with no rebuild in
    /// between.
    #[cfg(feature = "interpreter")]
    #[test]
    fn an_edit_to_a_shader_reaches_the_next_frame() {
        let tint_line = "sampled_0.xyz * material_0.tint_0.xyz";
        assert!(UNLIT_TEXT.contains(tint_line), "the unlit shader changed");

        let mut assets = AssetManager::new();
        let mesh = assets
            .add_named("triangle", screen_triangle())
            .expect("a free name");
        let shader = assets
            .add_named(
                "shader",
                Shader {
                    name: "shaders/builtin_shaders/unlit_fragment.hlsl".to_string(),
                    vertex_wgsl: String::new(),
                    fragment_wgsl: UNLIT_TEXT.to_string(),
                    parameter_slots: Default::default(),
                    texture_slots: Default::default(),
                    pass_engine_parameters: true,
                    pass_camera_parameters: true,
                },
            )
            .expect("a free name");
        let mut material = painted("green", [0.0, 1.0, 0.0]);
        material.shader = shader;
        let material = assets.add_named("green", material).expect("a free name");
        let frame = frame_with(vec![instance(
            mesh,
            material,
            [0.0; 3],
            [0.0, 0.0, 0.0, 1.0],
        )]);

        let mut renderer = SoftwareRenderer::default();
        renderer.set_shading_method(ShadingMethod::PerPixel);
        let drawn = |renderer: &mut SoftwareRenderer, assets: &AssetManager| {
            let outcome = renderer
                .draw(&frame, assets)
                .expect("a frame from a camera");
            assert_eq!(outcome, FrameOutcome::Presented);
            channels(renderer, 120, 130)
        };

        let (red, green, blue) = drawn(&mut renderer, &assets);
        assert!(
            red < 0.2 && green > 0.9 && blue < 0.2,
            "the unchanged shader did not apply the green tint: {red} {green} {blue}"
        );

        let edited = UNLIT_TEXT.replace(tint_line, "sampled_0.xyz");
        let shader = assets.get_mut(shader).expect("the shader is live");
        shader.fragment_wgsl = edited;

        let (red, green, blue) = drawn(&mut renderer, &assets);
        assert!(
            red > 0.9 && green > 0.9 && blue > 0.9,
            "the edit did not reach the next frame: {red} {green} {blue}"
        );
    }

    /// Code the build generated for a project's shader draws the frame. The code
    /// is found by the name the shader asset carries.
    #[test]
    fn a_generated_project_shader_draws_its_own_code() {
        /// What the build would write for this shader: a flat colour of its own.
        fn fragment(input: &pill_shader_runtime::FragmentInput<'_>) -> pill_shader_runtime::Vec4 {
            let _ = input;
            pill_shader_runtime::Vec4::new(0.0, 1.0, 0.0, 1.0)
        }

        const INFO: pill_shader_runtime::ShaderInfo = pill_shader_runtime::ShaderInfo {
            name: "shaders/project/flat_fragment.hlsl",
            vertex: "vertex",
            fragment: "fragment",
            bindings: &[],
            reads_fragment_position: false,
        };
        static SHADERS: [pill_shader_runtime::GeneratedProjectShader; 1] =
            [pill_shader_runtime::GeneratedProjectShader {
                info: &INFO,
                fragment,
            }];

        let mut assets = AssetManager::new();
        let mesh = assets
            .add_named("triangle", screen_triangle())
            .expect("a free name");
        let shader = assets
            .add_named(
                "shader",
                Shader {
                    name: "shaders/project/flat_fragment.hlsl".to_string(),
                    vertex_wgsl: "shaders/common_shaders/default_vertex.wgsl".to_string(),
                    fragment_wgsl: String::new(),
                    parameter_slots: Default::default(),
                    texture_slots: Default::default(),
                    pass_engine_parameters: false,
                    pass_camera_parameters: false,
                },
            )
            .expect("a free name");
        let mut material = painted("red", [1.0, 0.0, 0.0]);
        material.shader = shader;
        let material = assets.add_named("red", material).expect("a free name");

        let mut renderer = SoftwareRenderer::default();
        renderer.set_shading_method(ShadingMethod::PerPixel);
        renderer.set_project_shaders(&SHADERS);
        let outcome = renderer
            .draw(
                &frame_with(vec![instance(
                    mesh,
                    material,
                    [0.0; 3],
                    [0.0, 0.0, 0.0, 1.0],
                )]),
                &assets,
            )
            .expect("a frame from a camera");
        assert_eq!(outcome, FrameOutcome::Presented);
        let (red, green, blue) = channels(&renderer, 120, 130);
        assert!(
            red < 0.2 && green > 0.9 && blue < 0.2,
            "the generated shader did not draw: {red} {green} {blue}"
        );
    }

    /// A project's own shader draws on the processor. It has no generated code,
    /// so its text is the only thing it can run, and the block it declares is
    /// filled from the material's own slot.
    #[cfg(feature = "interpreter")]
    #[test]
    fn a_project_shader_draws_its_own_text_in_a_frame() {
        let project_shader = crate::interpret::PROJECT_SHADER;

        let mut assets = AssetManager::new();
        let mesh = assets
            .add_named("triangle", screen_triangle())
            .expect("a free name");
        let shader = assets
            .add_named(
                "shader",
                Shader {
                    name: "shaders/project/flat_fragment.hlsl".to_string(),
                    vertex_wgsl: "shaders/common_shaders/default_vertex.wgsl".to_string(),
                    fragment_wgsl: project_shader.to_string(),
                    parameter_slots: Default::default(),
                    texture_slots: Default::default(),
                    pass_engine_parameters: false,
                    pass_camera_parameters: false,
                },
            )
            .expect("a free name");
        let mut material = Material::builder("green")
            .color_parameter("tint", [0.0, 1.0, 0.0])
            .build();
        material.shader = shader;
        let material = assets.add_named("green", material).expect("a free name");

        let mut renderer = SoftwareRenderer::default();
        renderer.set_shading_method(ShadingMethod::PerPixel);
        let outcome = renderer
            .draw(
                &frame_with(vec![instance(
                    mesh,
                    material,
                    [0.0; 3],
                    [0.0, 0.0, 0.0, 1.0],
                )]),
                &assets,
            )
            .expect("a frame from a camera");
        assert_eq!(outcome, FrameOutcome::Presented);
        let (red, green, blue) = channels(&renderer, 120, 130);
        assert!(
            red < 0.2 && green > 0.9 && blue < 0.2,
            "the project shader did not draw its own text: {red} {green} {blue}"
        );
    }

    /// A material whose shader has no generated code draws at the flat shading method, so
    /// a frame still renders when the processor cannot run its shader.
    #[test]
    fn a_material_without_generated_code_still_draws() {
        let mut renderer = SoftwareRenderer::default();
        renderer.set_shading_method(ShadingMethod::PerPixel);
        let mut assets = AssetManager::new();
        let mesh = assets
            .add_named("triangle", screen_triangle())
            .expect("a free name");
        let material = material_with_shader(&mut assets, "shaders/pbr_pipeline/pbr_fragment.hlsl");

        let outcome = renderer
            .draw(
                &frame_with(vec![instance(
                    mesh,
                    material,
                    [0.0; 3],
                    [0.0, 0.0, 0.0, 1.0],
                )]),
                &assets,
            )
            .expect("a frame from a camera");

        assert_eq!(outcome, FrameOutcome::Presented);
        let (red, green, _) = channels(&renderer, 120, 130);
        assert!(red > 0.5 && green > 0.5, "the fallback drew nothing");
    }

    /// The plain lit face the shading method comparison draws: a view-filling quad with the
    /// simple-lit shader, one colour and no maps, drawn at `shading method`.
    fn plain_face(shading_method: ShadingMethod) -> Vec<u16> {
        let mut assets = AssetManager::new();
        let mesh = assets
            .add_named("mesh", view_filling_quad())
            .expect("a free name");
        let material = material_with_shader(
            &mut assets,
            "shaders/simple_pipeline/default_lit_fragment.hlsl",
        );
        let mut renderer = SoftwareRenderer::default();
        renderer.set_shading_method(shading_method);
        draw_lit(&mut renderer, &assets, mesh, material)
    }

    /// The two shading methods agree on a face that carries one colour and one normal. The
    /// flat shading method shades it once, and the per-pixel shading method shades every pixel the
    /// same way, so the pictures differ by at most one RGB565 step.
    #[test]
    fn the_per_pixel_shading_method_matches_the_flat_shading_method_on_a_flat_face() {
        let flat = plain_face(ShadingMethod::Flat);
        let per_pixel = plain_face(ShadingMethod::PerPixel);

        let differing = flat
            .iter()
            .zip(&per_pixel)
            .filter(|(flat, per_pixel)| !within_one_step(**flat, **per_pixel))
            .count();
        assert_eq!(
            differing, 0,
            "the per-pixel shading method left {differing} pixels more than one step from the flat shading method"
        );
        assert_ne!(flat, vec![0_u16; flat.len()], "the face drew nothing");
    }

    /// A mesh whose faces point into itself draws nothing under the default
    /// culling, and comes back when its material asks for both sides.
    #[test]
    fn a_material_can_ask_for_the_faces_the_camera_cannot_see() {
        let mut assets = AssetManager::new();
        let mut mesh = screen_triangle();
        std::sync::Arc::make_mut(&mut mesh.indices).swap(0, 1);
        let mesh = assets.add_named("inside-out", mesh).expect("a free name");
        let closed = assets
            .add_named("closed", painted("closed", [1.0; 3]))
            .expect("a free name");
        let open = assets
            .add_named(
                "open",
                Material::builder("open")
                    .color_parameter(materials::BASE_COLOUR_SLOT, [1.0; 3])
                    .bool_parameter(materials::DOUBLE_SIDED_SLOT, true)
                    .build(),
            )
            .expect("a free name");
        let mut renderer = SoftwareRenderer::default();

        renderer
            .draw(
                &frame_with(vec![instance(mesh, closed, [0.0; 3], [0.0, 0.0, 0.0, 1.0])]),
                &assets,
            )
            .expect("a frame from a camera");
        assert_eq!(renderer.framebuffer().pixel(120, 130), Some(background()));

        renderer
            .draw(
                &frame_with(vec![instance(mesh, open, [0.0; 3], [0.0, 0.0, 0.0, 1.0])]),
                &assets,
            )
            .expect("a frame from a camera");
        let (red, green, _) = channels(&renderer, 120, 130);
        assert!(
            red > 0.5 && green > 0.5,
            "a material that draws both sides should show the triangle"
        );
    }

    #[test]
    fn the_display_stays_at_its_resolution_whatever_the_window_size() {
        let mut renderer = SoftwareRenderer::default();

        renderer.resize_surface(SurfaceId::PRIMARY, 960, 720);

        assert_eq!(renderer.display_size(), DEFAULT_DISPLAY_SIZE);
        assert_eq!(renderer.framebuffer().width(), 240);
        assert_eq!(renderer.framebuffer().height(), 240);
    }

    #[test]
    fn a_frame_without_a_camera_is_skipped() {
        let assets = AssetManager::new();
        let mut renderer = SoftwareRenderer::default();
        let frame = RenderFrame::default();

        let outcome = renderer.render(&frame, &assets).expect("a skipped frame");
        assert_eq!(outcome, FrameOutcome::Skipped);
    }

    /// The metrics carry the parts of the draw the renderer timed, in the order
    /// it drew them, and the pixels the pixel loop wrote.
    #[test]
    fn the_metrics_report_the_parts_of_the_draw_and_its_pixels() {
        let mut assets = AssetManager::new();
        let mesh = assets
            .add_named("triangle", screen_triangle())
            .expect("a free name");
        let material = assets
            .add_named("white", painted("white", [1.0; 3]))
            .expect("a free name");
        let mut renderer = SoftwareRenderer::default();

        renderer
            .draw(
                &frame_with(vec![instance(
                    mesh,
                    material,
                    [0.0; 3],
                    [0.0, 0.0, 0.0, 1.0],
                )]),
                &assets,
            )
            .expect("a frame from a camera");

        let metrics = renderer.metrics();
        let sections: Vec<&str> = metrics
            .sections
            .into_iter()
            .flatten()
            .map(|(name, _)| name)
            .collect();
        assert_eq!(
            sections,
            [CLEAR_SECTION, SCENE_SECTION, UI_SECTION, DEBUG_SECTION]
        );
        assert_eq!(metrics.triangles, 1);
        assert!(
            metrics.pixels_written > 0,
            "the triangle should have written pixels"
        );
        assert!(metrics.pixels_written <= metrics.pixels_covered);
        assert!(metrics.pixels_covered <= metrics.pixels_visited);
    }

    /// Whether two packed pixels differ by no more than one step of any channel.
    fn within_one_step(drawn: u16, recorded: u16) -> bool {
        let step = |value: u16, shift: u32, bits: u32| (value >> shift) & ((1 << bits) - 1);
        let near = |first: u16, second: u16| first.abs_diff(second) <= 1;
        near(step(drawn, 11, 5), step(recorded, 11, 5))
            && near(step(drawn, 5, 6), step(recorded, 5, 6))
            && near(step(drawn, 0, 5), step(recorded, 0, 5))
    }

    #[test]
    fn a_minimized_surface_draws_nothing() {
        let mut assets = AssetManager::new();
        let mesh = assets
            .add_named("triangle", screen_triangle())
            .expect("a free name");
        let material = assets
            .add_named("white", painted("white", [1.0; 3]))
            .expect("a free name");
        let mut renderer = SoftwareRenderer::default();
        renderer.resize_surface(SurfaceId::PRIMARY, 0, 0);
        let frame = frame_with(vec![instance(
            mesh,
            material,
            [0.0; 3],
            [0.0, 0.0, 0.0, 1.0],
        )]);

        let outcome = renderer.draw(&frame, &assets).expect("a skipped frame");
        assert_eq!(outcome, FrameOutcome::Skipped);
        // Nothing is drawn into a minimized surface, so the display keeps what
        // it had: the black it started with.
        assert_eq!(renderer.framebuffer().pixel(120, 130), Some(0x0000));
    }

    #[test]
    fn a_textured_quad_samples_the_texel_under_each_corner() {
        let mut assets = AssetManager::new();
        let mesh = assets
            .add_named("quad", view_filling_quad())
            .expect("a free name");
        let texture = assets
            .add_named("corners", corner_texture())
            .expect("a free name");
        let material = assets
            .add_named(
                "painted",
                Material::builder("painted")
                    .color_parameter(materials::BASE_COLOUR_SLOT, [1.0; 3])
                    .texture(materials::BASE_COLOUR_TEXTURE_SLOT, &texture)
                    .build(),
            )
            .expect("a free name");
        let mut renderer = SoftwareRenderer::default();

        renderer
            .draw(
                &frame_with(vec![instance(
                    mesh,
                    material,
                    [0.0; 3],
                    [0.0, 0.0, 0.0, 1.0],
                )]),
                &assets,
            )
            .expect("a frame from a camera");

        // The light leaves the red texel red, the green one mostly green and
        // the blue one mostly blue; a mixed-up uv would swap the corners. The
        // sample points stay off the quad's diagonal, which is where the two
        // triangles meet.
        let (top_left_red, _, top_left_blue) = channels(&renderer, 3, 20);
        let (_, top_right_green, _) = channels(&renderer, 236, 20);
        let (_, _, bottom_left_blue) = channels(&renderer, 3, 236);
        let (bottom_right_red, bottom_right_green, bottom_right_blue) =
            channels(&renderer, 236, 220);
        assert!(
            top_left_red > 0.5,
            "top-left is the red texel (red={top_left_red})"
        );
        assert!(
            top_left_blue < 0.1,
            "top-left is not the blue texel (blue={top_left_blue})"
        );
        assert!(top_right_green > 0.5, "top-right is the green texel");
        assert!(bottom_left_blue > 0.5, "bottom-left is the blue texel");
        assert!(
            bottom_right_red > 0.5 && bottom_right_green > 0.5 && bottom_right_blue > 0.5,
            "bottom-right is the white texel"
        );
    }

    /// The vertex stage runs once per unique vertex per instance, as a GPU's
    /// does: this quad has four vertices and six triangle corners, and it is
    /// drawn twice.
    #[test]
    fn a_mesh_vertex_is_transformed_once_per_instance() {
        let mut assets = AssetManager::new();
        let mesh = assets
            .add_named("quad", view_filling_quad())
            .expect("a free name");
        let material = assets
            .add_named("white", painted("white", [1.0; 3]))
            .expect("a free name");
        let mut renderer = SoftwareRenderer::default();
        let instances = vec![
            instance(mesh, material, [0.0; 3], [0.0, 0.0, 0.0, 1.0]),
            instance(mesh, material, [0.0; 3], [0.0, 0.0, 0.0, 1.0]),
        ];

        renderer
            .draw(&frame_with(instances), &assets)
            .expect("a frame from a camera");

        assert_eq!(
            renderer.rasterizer.stats().vertex_transforms,
            4 * 2,
            "four vertices per instance, not six corners per triangle"
        );
    }

    #[test]
    fn a_face_turned_from_the_light_draws_dimmer() {
        let mut assets = AssetManager::new();
        let mesh = assets
            .add_named("triangle", screen_triangle())
            .expect("a free name");
        let material = assets
            .add_named("white", painted("white", [1.0; 3]))
            .expect("a free name");
        let mut renderer = SoftwareRenderer::default();
        // The second triangle is turned 45 degrees about X, which tilts its
        // face away from the key light's direction.
        let turned = glam::Quat::from_rotation_x(std::f32::consts::FRAC_PI_4).to_array();
        let instances = vec![
            instance(mesh, material, [-1.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0]),
            instance(mesh, material, [1.0, 0.0, 0.0], turned),
        ];

        renderer
            .draw(&frame_with(instances), &assets)
            .expect("a frame from a camera");

        let (facing_red, _, _) = channels(&renderer, 50, 120);
        let (turned_red, _, _) = channels(&renderer, 180, 120);
        assert!(facing_red > 0.5, "the face-on triangle is drawn");
        assert!(turned_red > 0.05, "the turned triangle is drawn");
        // The display holds sRGB, which compresses the top of the range, so the
        // two faces are compared by the light they carry rather than by their
        // encodings.
        let linear = pill_rendering::color_space::srgb_to_linear;
        assert!(
            linear(facing_red) > linear(turned_red) + 0.1,
            "the face toward the light ({facing_red}) should be brighter than the turned one ({turned_red})"
        );
    }

    #[test]
    fn the_nearer_triangle_stays_visible_whatever_the_draw_order() {
        for far_first in [true, false] {
            let mut assets = AssetManager::new();
            let mesh = assets
                .add_named("triangle", screen_triangle())
                .expect("a free name");
            let near_material = assets
                .add_named("red", painted("red", [1.0, 0.0, 0.0]))
                .expect("a free name");
            let far_material = assets
                .add_named("green", painted("green", [0.0, 1.0, 0.0]))
                .expect("a free name");
            let first_material = if far_first {
                far_material
            } else {
                near_material
            };
            assets
                .get_mut(first_material)
                .expect("a live material")
                .rendering_order = 9;
            let identity = [0.0, 0.0, 0.0, 1.0];
            let near = instance(mesh, near_material, [0.0, 0.0, 0.0], identity);
            let far = instance(mesh, far_material, [0.0, 0.0, -1.0], identity);
            let instances = vec![near, far];
            let mut renderer = SoftwareRenderer::default();

            renderer
                .draw(&frame_with(instances), &assets)
                .expect("a frame from a camera");

            let (red, green, _) = channels(&renderer, 120, 130);
            assert!(
                red > 0.5 && green < 0.1,
                "the near red triangle should stay on top (far_first={far_first}, red={red}, green={green})"
            );
        }
    }

    #[test]
    fn invalidating_the_assets_empties_the_texture_cache() {
        let mut assets = AssetManager::new();
        let mesh = assets
            .add_named("quad", view_filling_quad())
            .expect("a free name");
        let texture = assets
            .add_named("corners", corner_texture())
            .expect("a free name");
        let material = assets
            .add_named(
                "painted",
                Material::builder("painted")
                    .texture(materials::BASE_COLOUR_TEXTURE_SLOT, &texture)
                    .build(),
            )
            .expect("a free name");
        let mut renderer = SoftwareRenderer::default();
        let frame = frame_with(vec![instance(
            mesh,
            material,
            [0.0; 3],
            [0.0, 0.0, 0.0, 1.0],
        )]);

        renderer
            .draw(&frame, &assets)
            .expect("a frame from a camera");
        assert_eq!(renderer.textures.len(), 1);

        renderer.invalidate_assets();

        assert!(renderer.textures.is_empty());
    }

    #[test]
    fn the_consumed_components_are_the_ones_the_frame_needs() {
        let renderer = SoftwareRenderer::default();

        let consumed_components = renderer.capabilities().consumed_components;

        assert!(consumed_components
            .iter()
            .any(|name| name == "pill_rendering::CameraComponent"));
        assert!(consumed_components
            .iter()
            .any(|name| name == "pill_rendering::MeshRendererComponent"));
        assert!(consumed_components
            .iter()
            .any(|name| name == "pill_rendering::DirectionalLightComponent"));
        assert!(consumed_components
            .iter()
            .any(|name| name == "pill_rendering::AmbientLightComponent"));
    }

    /// A white 1x1 UI texture: what a solid fill samples.
    fn white_ui_texture() -> pill_ui_frame::UiTextureSet {
        let mut set = pill_ui_frame::UiTextureSet::new();
        set.push_full(
            pill_ui_frame::TextureId(1),
            1,
            1,
            1,
            pill_ui_frame::UiTextureFilter::Nearest,
            std::sync::Arc::from(vec![255u8, 255, 255, 255]),
        );
        set
    }

    /// A red quad from `(0, 0)` to `(120, 60)` in logical pixels.
    fn red_ui_draw() -> pill_ui_frame::UiDraw {
        let corner = |x: f32, y: f32, u: f32, v: f32| pill_ui_frame::UiVertex {
            position: pill_core::math::Vector2f::new(x, y),
            uv: pill_core::math::Vector2f::new(u, v),
            color: pill_ui_frame::Color::rgba(1.0, 0.0, 0.0, 1.0),
        };
        let mut list = pill_ui_frame::DrawList::new();
        list.vertices.extend([
            corner(0.0, 0.0, 0.0, 0.0),
            corner(120.0, 0.0, 1.0, 0.0),
            corner(120.0, 60.0, 1.0, 1.0),
            corner(0.0, 60.0, 0.0, 1.0),
        ]);
        list.indices.extend([0, 1, 2, 0, 2, 3]);
        list.commands.push(pill_ui_frame::DrawCommand::Draw {
            texture: pill_ui_frame::TextureId(1),
            first_index: 0,
            index_count: 6,
        });
        pill_ui_frame::UiDraw {
            surface: SurfaceId::PRIMARY.0,
            scale_factor: 1.0,
            list,
        }
    }

    /// A frame with something of every kind the renderer draws: a mesh, a UI
    /// list, and a debug line and label.
    fn frame_with_everything(
        mesh: pill_engine::Handle<Mesh>,
        material: pill_engine::Handle<Material>,
    ) -> TestFrame {
        let mut frame = frame_with(vec![instance(
            mesh,
            material,
            [0.0; 3],
            [0.0, 0.0, 0.0, 1.0],
        )]);
        frame.ui.textures = white_ui_texture();
        frame.ui.draws.push(red_ui_draw());
        frame.debug.lines.push(pill_renderer_api::DebugLine {
            start: [-0.5, 0.0, 0.0],
            end: [0.5, 0.0, 0.0],
            color: [0.0, 1.0, 0.0, 1.0],
            depth: pill_renderer_api::DebugDepth::OnTop,
            editor_only: false,
        });
        frame.debug.labels.push(pill_renderer_api::DebugLabel {
            anchor: pill_renderer_api::LabelAnchor::Screen { x: 200.0, y: 210.0 },
            text: "OK".to_owned(),
            color: [1.0, 1.0, 1.0, 1.0],
            depth: pill_renderer_api::DebugDepth::OnTop,
            editor_only: false,
            scale: 1.0,
            align: pill_renderer_api::LabelAlign::Left,
            background: None,
        });
        frame
    }

    #[test]
    fn a_frame_with_ui_and_debug_lines_draws_all_of_them() {
        let mut assets = AssetManager::new();
        let mesh = assets
            .add_named("triangle", screen_triangle())
            .expect("a free name");
        let material = assets
            .add_named("white", painted("white", [1.0; 3]))
            .expect("a free name");
        let frame = frame_with_everything(mesh, material);
        let mut renderer = SoftwareRenderer::default();

        let outcome = renderer
            .draw(&frame, &assets)
            .expect("a frame from a camera");

        assert_eq!(outcome, FrameOutcome::Presented);
        // The UI quad covers the top-left quarter in red.
        let (ui_red, ui_green, _) = channels(&renderer, 30, 30);
        assert!(
            ui_red > 0.9 && ui_green < 0.1,
            "the UI quad drew over the scene"
        );
        // The debug line crosses the display's middle in green.
        let (_, line_green, _) = channels(&renderer, 120, 120);
        assert!(line_green > 0.5, "the debug line drew over the scene");
        // The label is drawn near its anchor.
        let label_lit = (200..230).any(|x| (210..235).any(|y| channels(&renderer, x, y).0 > 0.2));
        assert!(label_lit, "the label drew at its anchor");
    }

    #[test]
    fn a_second_identical_frame_draws_the_same_pixels_without_growing_the_caches() {
        let mut assets = AssetManager::new();
        let mesh = assets
            .add_named("triangle", screen_triangle())
            .expect("a free name");
        let material = assets
            .add_named("white", painted("white", [1.0; 3]))
            .expect("a free name");
        let frame = frame_with_everything(mesh, material);
        let mut renderer = SoftwareRenderer::default();

        renderer
            .draw(&frame, &assets)
            .expect("a frame from a camera");
        let first: Vec<u16> = (0..240 * 240)
            .map(|index| {
                renderer
                    .framebuffer()
                    .pixel(index % 240, index / 240)
                    .expect("on the display")
            })
            .collect();
        let (textures, ui_textures, clip_capacity) = (
            renderer.textures.len(),
            renderer.ui.texture_count(),
            renderer.ui.clip_capacity(),
        );

        renderer
            .draw(&frame, &assets)
            .expect("a frame from a camera");

        let second: Vec<u16> = (0..240 * 240)
            .map(|index| {
                renderer
                    .framebuffer()
                    .pixel(index % 240, index / 240)
                    .expect("on the display")
            })
            .collect();
        assert_eq!(first, second, "the same frame draws the same pixels");
        assert_eq!(renderer.textures.len(), textures);
        assert_eq!(renderer.ui.texture_count(), ui_textures);
        assert_eq!(renderer.ui.clip_capacity(), clip_capacity);
    }

    /// A renderer told to store its pixels high byte first draws the same picture
    /// (scene, texture, UI and debug lines), with each pixel's bytes the other
    /// way round. Its display frame says which order they are in.
    #[test]
    fn a_renderer_draws_the_same_picture_in_either_byte_order() {
        let mut assets = AssetManager::new();
        let triangle = assets
            .add_named("triangle", screen_triangle())
            .expect("a free name");
        let white = assets
            .add_named("white", painted("white", [1.0; 3]))
            .expect("a free name");
        let quad = assets
            .add_named("quad", view_filling_quad())
            .expect("a free name");
        let texture = assets
            .add_named("corners", corner_texture())
            .expect("a free name");
        let textured = assets
            .add_named(
                "painted",
                Material::builder("painted")
                    .color_parameter(materials::BASE_COLOUR_SLOT, [1.0; 3])
                    .texture(materials::BASE_COLOUR_TEXTURE_SLOT, &texture)
                    .build(),
            )
            .expect("a free name");
        let frames = [
            frame_with_everything(triangle, white),
            frame_with(vec![instance(
                quad,
                textured,
                [0.0; 3],
                [0.0, 0.0, 0.0, 1.0],
            )]),
        ];

        for frame in &frames {
            let mut native = SoftwareRenderer::default();
            let mut high_byte_first = SoftwareRenderer::default();
            high_byte_first.set_frame_byte_order(pill_renderer_api::PixelByteOrder::HighByteFirst);
            native.draw(frame, &assets).expect("a frame from a camera");
            high_byte_first
                .draw(frame, &assets)
                .expect("a frame from a camera");

            let native_frame = native.display_frame().expect("a display frame");
            let swapped_frame = high_byte_first.display_frame().expect("a display frame");
            assert_eq!(
                native_frame.byte_order,
                pill_renderer_api::PixelByteOrder::native()
            );
            assert_eq!(
                swapped_frame.byte_order,
                pill_renderer_api::PixelByteOrder::HighByteFirst
            );
            for (native_pixel, swapped_pixel) in
                native_frame.pixels.iter().zip(swapped_frame.pixels)
            {
                assert_eq!(
                    native_frame.byte_order.from_stored(*native_pixel),
                    swapped_frame.byte_order.from_stored(*swapped_pixel)
                );
                assert_eq!(
                    swapped_pixel.to_ne_bytes()[0],
                    (swapped_frame.byte_order.from_stored(*swapped_pixel) >> 8) as u8
                );
            }
        }
    }

    /// A surface no machine can allocate is reported, not a process end. The
    /// framebuffer and the depth buffer are sized from the display, so a failed
    /// allocation has to come back as an error the attach can log.
    #[test]
    fn a_surface_that_cannot_be_allocated_is_reported() {
        let outcome = SoftwareRenderer::try_new(DisplaySize {
            width: u32::MAX,
            height: u32::MAX,
        });
        let error = match outcome {
            Err(error) => error,
            Ok(_) => panic!("an impossible surface was accepted"),
        };
        assert!(
            error.to_string().contains("allocate"),
            "the error does not say what failed: {error}"
        );
    }
}
