//! The master renderer: draws a frame's chain and instances on the device and
//! state that [`SharedGpuState`] owns.
//!
//! # Responsibilities
//!
//! - Keep the GPU's copy of each asset up to date with the asset store,
//!   rebuilding only what changed ([`RenderingResourcesManager`] and its
//!   per-type sync helpers).
//! - Hold each surface's chain in a [`GpuChain`]. Rebuild it when the frame
//!   says the chain changed, and plan each frame's passes.
//! - Submit through [`SharedGpuState`]: one command encoder, one wgpu render pass per
//!   planned pass, then the present.
//! - Draw into several surfaces from one device. Each surface is an entry of
//!   one map ([`SurfaceTarget`]), and each is drawn through its own camera:
//!   the primary surface the renderer was built on and every one attached
//!   since.
//! - Draw the overlay - debug drawing, outlines, picking - over each surface
//!   after its chain (`crate::overlay`).
//!
//! # Design
//!
//! A frame needs two things from the renderer: an asset store kept current on
//! the GPU, and a chain turned into passes. Each is checked cheaply - the
//! store's revision and the chain's generation - so an unchanged frame costs
//! two comparisons and no rebuilds. A resource that fails to build is named in
//! the log and skipped.
//!
//! A surface owns what is sized to it: its swapchain, depth buffer, offscreen
//! targets, their pass objects, its camera handle and the overlay's targets.
//! That holds whether it is the primary surface or one attached later. The
//! device, the asset caches and the queue are shared, and [`SharedGpuState`] draws a
//! surface by being handed its target, so no per-surface field is ever swapped
//! in and out.

// Standard library
use std::collections::{BTreeMap, HashMap};

// External crates
use pill_core::info;
use pill_core::platform::Instant;
use pill_core::telemetry::telemetry_target;
use pill_engine::common_components::TransformComponent;
use pill_engine::AssetManager;
use pill_renderer_api::{
    CameraComponent, PassSurfaces, RawWindowData, ResolvedPass, Role, SurfaceId, SurfaceOptions,
};
// The sky's uniform block, which the lit shaders read beside the camera.
use pill_rendering_shaders::layouts::SkyBlock;

// Current crate
use crate::{
    api::{FrameOutcome, PillRenderer, RenderCapabilities, RenderMetrics},
    chain::{GpuChain, PassOutput, PassPlan, PassSlot},
    components::RenderViewport,
    config::{
        CAMERA_PARAMETERS_BIND_GROUP_LAYOUT_INDEX, ENGINE_PARAMETERS_BIND_GROUP_LAYOUT_INDEX,
        INSTANCE_BUFFER_GROWTH_STEP, MATERIAL_PARAMETERS_BIND_GROUP_LAYOUT_INDEX,
        MATERIAL_TEXTURES_BIND_GROUP_LAYOUT_INDEX,
    },
    drawers::mesh_drawer::MeshDrawer,
    error::{try_run_gpu_work_capturing_errors, RendererError, Result},
    frame::RenderFrame,
    overlay::{self, Overlay, OverlayFrame, OverlayTargets},
    profiler::GpuProfiler,
    render_queue::QueuedDraw,
    rendering_resources_manager::RenderingResourcesManager,
    resources::{
        RendererCamera, RendererCameraHandle, RendererMaterialHandle, RendererResourceStorage,
        RendererTexture,
    },
    surface::Surface,
    ui::UiRenderer,
    Instance,
};

// =============================================================================
// Constants
// =============================================================================

/// The colour format of every offscreen target a chain declares.
///
/// It is half-float rather than the surface's `Unorm` format, because a lit
/// frame can produce values well above 1.0. A target that cannot hold those
/// values would clip the picture before a later pass brings it back into
/// range.
pub(crate) const OFFSCREEN_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

/// Frames between two sampled log reports: one from the GPU profiler and one
/// from the UI pass. Tracy records every frame, but these two logs report a
/// sample so they stay readable.
const GPU_REPORT_FRAME_INTERVAL: u32 = 120;

/// What a frame leaves outside a viewport that does not cover the whole target.
///
/// Zero in every channel. That is transparent whether the surface stores
/// straight or premultiplied alpha, so a frame that draws into only part of a
/// window does not hide whatever else paints the rest of it.
const CLEAR_TRANSPARENT: wgpu::Color = wgpu::Color {
    r: 0.0,
    g: 0.0,
    b: 0.0,
    a: 0.0,
};

/// How many bytes one pixel of the shadow mask takes: one `f32`, the key
/// light's visibility.
const SHADOW_BYTES_PER_PIXEL: u64 = 8;

/// Encodes one 32-bit float as the 16-bit half-precision value the shadow mask
/// packs, rounded to nearest.
#[cfg_attr(
    not(all(feature = "ray_tracing", not(target_arch = "wasm32"))),
    allow(dead_code)
)]
pub(crate) fn f32_to_f16_bits(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exponent = ((bits >> 23) & 0xFF) as i32;
    let mantissa = bits & 0x007F_FFFF;
    if exponent == 0xFF {
        return sign | 0x7C00 | if mantissa != 0 { 0x0200 } else { 0 };
    }
    let half_exponent = exponent - 127 + 15;
    if half_exponent >= 0x1F {
        return sign | 0x7C00;
    }
    if half_exponent <= 0 {
        if half_exponent < -10 {
            return sign;
        }
        let mantissa_with_hidden = mantissa | 0x0080_0000;
        let shift = 14 - half_exponent;
        let rounded = (mantissa_with_hidden + (1 << (shift - 1))) >> shift;
        return sign | rounded as u16;
    }
    let mut exponent_bits = half_exponent as u16;
    let mut mantissa_bits = (mantissa + 0x0000_1000) >> 13;
    if mantissa_bits >= 0x0400 {
        mantissa_bits = 0;
        exponent_bits += 1;
    }
    if exponent_bits >= 0x1F {
        return sign | 0x7C00;
    }
    sign | (exponent_bits << 10) | mantissa_bits as u16
}

/// Decodes one 16-bit half-precision value to a 32-bit float.
pub(crate) fn f16_bits_to_f32(bits: u16) -> f32 {
    let sign = (bits as u32 & 0x8000) << 16;
    let exponent = (bits >> 10) & 0x1F;
    let mantissa = (bits & 0x03FF) as u32;
    if exponent == 0 {
        if mantissa == 0 {
            return f32::from_bits(sign);
        }
        let value = mantissa as f32 * 2.0_f32.powi(-24);
        return if sign != 0 { -value } else { value };
    }
    if exponent == 0x1F {
        return f32::from_bits(sign | 0x7F80_0000 | (mantissa << 13));
    }
    f32::from_bits(sign | (((exponent as u32) + 127 - 15) << 23) | (mantissa << 13))
}

/// Packs four visibilities as the two 32-bit words the shadow mask stores.
#[cfg(test)]
pub(crate) fn pack_shadow_visibility(visibilities: [f32; 4]) -> [u32; 2] {
    let mut words = [0u32; 2];
    for (index, value) in visibilities.iter().enumerate() {
        let half = f32_to_f16_bits(*value) as u32;
        words[index / 2] |= (half & 0xFFFF) << ((index % 2) * 16);
    }
    words
}

/// Unpacks the shadow mask's two words back into four visibilities.
pub(crate) fn unpack_shadow_visibility(words: [u32; 2]) -> [f32; 4] {
    let mut visibilities = [0.0f32; 4];
    for (index, visibility) in visibilities.iter_mut().enumerate() {
        let half = ((words[index / 2] >> ((index % 2) * 16)) & 0xFFFF) as u16;
        *visibility = f16_bits_to_f32(half);
    }
    visibilities
}

/// How many bytes one pixel of the reflection buffer takes: one packed
/// `uint2`, reflected radiance and reached flag as four 16-bit halves.
const REFLECTION_BYTES_PER_PIXEL: u64 = 8;
/// How many bytes each pixel takes in the packed indirect role buffer: bounced
/// radiance and sky visibility as four 16-bit halves.
const INDIRECT_DIFFUSE_BYTES_PER_PIXEL: u64 = 8;
/// Bytes per pixel of the G-buffer surface record, used to read back the traced
/// pixels for the indirect evidence line in a build without the ray tracing
/// feature.
const GBUFFER_SURFACE_BYTES_FOR_EVIDENCE: u64 = 16;

// =============================================================================
// Renderer
// =============================================================================

/// The master renderer: the asset caches, a chain per surface, and the
/// submission behind the [`PillRenderer`] contract.
///
/// One renderer owns the surface of the window it was built on and every
/// surface attached since, along with what they draw with: the shared GPU
/// state, the cache that keeps the GPU's copy of each asset current, and each
/// surface's chain.
pub struct Renderer {
    /// The wgpu device, queue and shared caches this renderer draws from.
    pub state: SharedGpuState,
    /// The GPU object behind every live asset, with the asset version it was
    /// built from. Comparing those versions is how a frame finds what changed,
    /// one asset type at a time.
    rendering_resources_manager: RenderingResourcesManager,
    /// The numbers measured for the last drawn frame: preparation and
    /// submission times, instance bytes and pass counts. Reported through
    /// [`PillRenderer::metrics`].
    metrics: RenderMetrics,
    /// The frame's instances in queue order, as uploaded. Kept between frames
    /// so its allocation is reused.
    queued_instances: Vec<Instance>,
    /// Every surface this renderer draws, by id: the one it was built on under
    /// [`SurfaceId::PRIMARY`], and each one attached since.
    surface_targets: BTreeMap<u32, SurfaceTarget>,
}

// =============================================================================
// Surface Target
// =============================================================================

/// One surface the renderer draws into, and everything sized to it.
///
/// The primary surface and every surface attached since share this one type,
/// held in one map. Each owns its swapchain, a depth buffer sized to it, the
/// offscreen targets its chain declares, the chain's own pass objects, the
/// camera it is drawn through, and the overlay's targets.
#[cfg_attr(
    not(all(feature = "ray_tracing", not(target_arch = "wasm32"))),
    allow(dead_code)
)]
pub(crate) struct SurfaceTarget {
    /// Which surface this is, as the frame's views, picks and UI name it.
    id: SurfaceId,
    /// The surface's swapchain.
    surface: Surface,
    /// Its depth buffer, sized to it.
    depth_texture: RendererTexture,
    /// Its offscreen targets, sized to it.
    offscreen_targets: HashMap<String, RendererTexture>,
    /// The chain's pass objects bound to this surface's targets.
    chain: GpuChain,
    /// The pass objects for the passes owners append after the chain, bound to
    /// the same targets.
    appended_chain: GpuChain,
    /// The append passes last written to the log for this surface, so an
    /// unchanged set does not write a line per frame.
    appended_log: Option<String>,
    /// The camera this surface is drawn through, as a handle into the shared
    /// camera storage.
    camera_handle: RendererCameraHandle,
    /// The overlay's targets, sized to it.
    overlay_targets: OverlayTargets,
    /// The region drawn to, or `None` for the whole surface.
    viewport: Option<RenderViewport>,
    /// Whether the surface is zero-sized.
    minimized: bool,
    /// Whether the surface may present this frame.
    ready: bool,
    /// Whether a frame has been presented to it, for the one-time line.
    ///
    /// The primary surface's first frame is not announced - it is the window
    /// the renderer was built on - so it starts out presented.
    presented: bool,
    /// This surface's ray-traced shadow mask, one value per pixel, while the
    /// pass runs. `None` while it does not.
    shadow_mask: Option<SurfaceBuffer>,
    /// Whether the traced-shadow evidence line was already logged for the
    /// current state of the switch.
    shadow_reported: bool,
    /// How many frames this surface traced, so the evidence line reads back a
    /// mask a dispatch actually filled.
    shadow_frame_count: u32,
    /// How many directional lights the frame carried.
    shadow_light_count: u32,
    /// How many of those directional lights cast traced shadows.
    shadow_casting_count: u32,
    /// Which directional lights cast traced shadows, one bit per light.
    shadow_casting_mask: u32,
    /// Whether the last frame traced this surface's shadows, so a change of the
    /// switch is reported once.
    shadow_traced: bool,
    /// Whether the last frame traced this surface's reflections, so a change of
    /// that switch is reported once.
    reflection_traced: bool,
    /// The colours the reflection dispatch writes, four values per pixel, while
    /// the pass runs. `None` while it does not.
    reflection_colour: Option<SurfaceBuffer>,
    /// How many frames this surface traced reflections, so the evidence line
    /// reads back colours a dispatch actually filled.
    reflection_frame_count: u32,
    /// Whether the reflection pass's own line - its count, or why it is off -
    /// was already logged for the current state of the switch.
    reflection_reported: bool,
    /// Whether the last frame traced this surface's indirect light, so a change
    /// of that switch is reported once.
    indirect_traced: bool,
    /// The packed indirect role buffer, one `uint2` per pixel, written by the
    /// indirect dispatch and then by the spatial filter. Bound to both the
    /// indirect and occlusion roles while the pass runs. `None` while it does
    /// not.
    indirect_diffuse: Option<SurfaceBuffer>,
    /// How many frames this surface traced indirect light, so the evidence line
    /// reads back values a dispatch actually filled.
    indirect_frame_count: u32,
    /// Whether the indirect pass's own line - its count, or why it is off - was
    /// already logged for the current state of the switch.
    indirect_reported: bool,
    /// The packed primary G-buffer geometry record, while the prepass runs.
    gbuffer_geometry: Option<SurfaceBuffer>,
    /// The packed primary G-buffer surface record, while the prepass runs.
    gbuffer_surface: Option<SurfaceBuffer>,
    /// The ping-pong pair of compact previous G-buffer records.
    gbuffer_previous: [Option<SurfaceBuffer>; 2],
    /// Which of the two previous records the next prepass writes.
    gbuffer_previous_index: usize,
    /// Last frame's world-to-clip matrix, for the motion vectors.
    previous_view_projection: [[f32; 4]; 4],
    /// Last frame's camera position in world space.
    previous_camera_position: [f32; 4],
    /// Whether the surface has drawn a frame to take a previous view from.
    has_previous_view: bool,
    /// How many frames this surface traced its primary G-buffer.
    primary_frame_count: u32,
    /// The last primary evidence line logged, so a change is logged once.
    primary_last_line: Option<String>,
    /// The last `traced buffers` line logged, so a change is logged once.
    traced_buffers_line: Option<String>,
    /// The per-surface temporal parameters uniform buffer.
    temporal_params: Option<wgpu::Buffer>,
    /// The ping-pong shadow histories, packed `uint2` per pixel.
    shadow_history: [Option<SurfaceBuffer>; 2],
    /// The ping-pong indirect histories, packed `uint2` per pixel.
    indirect_history: [Option<SurfaceBuffer>; 2],
    /// The ping-pong reflection histories, packed `uint2` per pixel.
    reflection_history: [Option<SurfaceBuffer>; 2],
    /// The ping-pong history lengths: one packed `u32` per pixel, holding the
    /// shadow, indirect and reflection lengths as 8-bit fields.
    history_lengths: [Option<SurfaceBuffer>; 2],
    /// Which history buffer holds the previous frame's values.
    history_index: usize,
    /// The size the temporal buffers were last allocated for.
    temporal_size: Option<(u32, u32)>,
    /// Whether the next temporal frame starts with a full reset.
    history_start_pending: bool,
    /// Whether the next temporal frame resets because the size changed.
    history_resize_pending: bool,
    /// Whether the next temporal frame resets because a role came back.
    history_switch_pending: bool,
    /// Last frame's light block, for the relight test.
    previous_light_block: Option<pill_renderer_api::LightBlock>,
    /// Last frame's restore epoch, for the Stop reset.
    previous_restore_epoch: Option<u64>,
    /// Last frame's camera state, for the camera-cut test.
    #[cfg(all(feature = "ray_tracing", not(target_arch = "wasm32")))]
    previous_camera_cut: Option<crate::ray_tracing::temporal::CameraCutState>,
}

/// One surface's buffer of one value per pixel: the mask a shadow dispatch
/// fills, or the colours a reflection dispatch writes.
struct SurfaceBuffer {
    /// The storage buffer the dispatch writes and the lit shaders read.
    buffer: wgpu::Buffer,
    /// How many pixels it holds, as (width, height).
    size: (u32, u32),
}

/// Returns the surface's primary G-buffer geometry and surface buffers, when
/// the prepass has prepared them.
#[cfg(all(feature = "ray_tracing", not(target_arch = "wasm32")))]
fn primary_gbuffer_buffers(target: &SurfaceTarget) -> Option<(wgpu::Buffer, wgpu::Buffer)> {
    let geometry = target.gbuffer_geometry.as_ref()?.buffer.clone();
    let surface = target.gbuffer_surface.as_ref()?.buffer.clone();
    Some((geometry, surface))
}

impl SurfaceBuffer {
    /// Returns the buffer sized to `size`, building it when the surface has no
    /// buffer yet or changed size, and says whether it built one.
    ///
    /// A new buffer is cleared in a submission of its own. wgpu records a clear
    /// for a buffer it hands out, and that clear is sent with the *next*
    /// submission - which would be the frame's, after the dispatch that already
    /// wrote the buffer, wiping every value it wrote. Clearing the buffer here
    /// submits wgpu's clear before any dispatch can run, and leaves the buffer
    /// defined for a frame that draws before its first dispatch.
    fn prepare(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        buffer_slot: &mut Option<Self>,
        size: (u32, u32),
        bytes_per_pixel: u64,
        label: &'static str,
    ) -> (wgpu::Buffer, bool) {
        if let Some(held) = buffer_slot.as_ref().filter(|held| held.size == size) {
            return (held.buffer.clone(), false);
        }
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: u64::from(size.0) * u64::from(size.1) * bytes_per_pixel,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("surface buffer clear"),
        });
        encoder.clear_buffer(&buffer, 0, None);
        queue.submit(std::iter::once(encoder.finish()));
        *buffer_slot = Some(Self {
            buffer: buffer.clone(),
            size,
        });
        (buffer, true)
    }

    /// How many bytes the buffer holds.
    fn byte_count(&self, bytes_per_pixel: u64) -> u64 {
        u64::from(self.size.0) * u64::from(self.size.1) * bytes_per_pixel
    }
}

impl SurfaceTarget {
    /// Rebuild what is sized to the surface for `width` by `height`.
    ///
    /// The swapchain, the depth buffer and the overlay's targets are rebuilt
    /// here. The offscreen targets are dropped and the chain is told to rebuild
    /// the passes bound to them on the next frame, because those are sized to
    /// the surface too.
    ///
    /// # Errors
    ///
    /// Returns the error when the surface refuses the new configuration, or
    /// when the new depth buffer cannot be created.
    fn resize(
        &mut self,
        device: &wgpu::Device,
        overlay: &Overlay,
        width: u32,
        height: u32,
    ) -> Result<()> {
        // Step 1: A zero-sized surface has nothing to size.
        self.minimized = width == 0 || height == 0;
        if self.minimized {
            return Ok(());
        }
        // Step 2: Resize the swapchain, then rebuild the buffers and targets
        // sized to it.
        self.surface.resize(device, width, height)?;
        // The new depth buffer is built only after the surface accepted the new
        // size, so a refused resize leaves the old surface and the old depth
        // buffer in place instead of half of each.
        let depth_texture = RendererTexture::new_depth_texture(
            device,
            self.surface.surface_configuration(),
            "depth_texture",
        )?;
        self.depth_texture = depth_texture;
        self.overlay_targets = overlay.new_targets(device, self.surface.size());
        // Step 3: Drop the offscreen targets, so the chain rebuilds the passes
        // bound to them on the next frame.
        self.offscreen_targets.clear();
        self.chain.invalidate_targets();
        Ok(())
    }

    /// Builds the view block this surface's traced passes bind, from the
    /// current camera and the view the previous frame drew with.
    #[cfg(all(feature = "ray_tracing", not(target_arch = "wasm32")))]
    fn trace_view(
        &self,
        camera: &RendererCamera,
        size: (u32, u32),
    ) -> crate::ray_tracing::trace_pipeline::TraceViewBlock {
        let parameters = &camera.parameters_data;
        let inverse_view_projection = parameters.inverse_view_projection_matrix.to_cols_array_2d();
        let current_view_projection = parameters.view_projection_matrix.to_cols_array_2d();
        let current_camera_position = parameters.camera_position.to_array();
        let (previous_view_projection, previous_camera_position) = if self.has_previous_view {
            (self.previous_view_projection, self.previous_camera_position)
        } else {
            (current_view_projection, current_camera_position)
        };
        crate::ray_tracing::trace_pipeline::TraceViewBlock {
            inverse_view_projection,
            previous_view_projection,
            previous_camera_position,
            size: [size.0, size.1],
            reserved: [0, 0],
        }
    }

    /// Remembers the camera this frame drew with, so the next frame can
    /// reproject its hits.
    #[cfg(all(feature = "ray_tracing", not(target_arch = "wasm32")))]
    fn remember_view(&mut self, camera: &RendererCamera) {
        let parameters = &camera.parameters_data;
        self.previous_view_projection = parameters.view_projection_matrix.to_cols_array_2d();
        self.previous_camera_position = parameters.camera_position.to_array();
        self.has_previous_view = true;
    }
}

// =============================================================================
// Surface Draw
// =============================================================================

/// One surface's frame between the acquire and the present.
///
/// Everything the recording phases need that changes per frame: the acquired
/// image, the view the passes draw into, the camera, the viewport and the
/// frame itself. Holding it apart from [`SurfaceTarget`] is what lets the
/// phases be recorded in named steps without threading a dozen arguments
/// through each.
struct SurfaceDraw<'a> {
    /// Which surface this is, as the overlay and the UI name it.
    surface_id: u32,
    /// The image acquired from the surface, presented at the end.
    image: wgpu::SurfaceTexture,
    /// The view the passes draw into, through the surface's own format.
    view: wgpu::TextureView,
    /// The size of the acquired image, in pixels.
    size: (u32, u32),
    /// The region of it this frame covers.
    viewport: RenderViewport,
    /// The camera this surface is drawn through.
    camera_handle: RendererCameraHandle,
    /// The camera component this surface draws through.
    #[cfg_attr(
        not(all(feature = "ray_tracing", not(target_arch = "wasm32"))),
        allow(dead_code)
    )]
    camera_component: &'a CameraComponent,
    /// The frame being drawn.
    frame: &'a RenderFrame,
    /// The frame's queue: in it, a queue position is an instance index.
    render_queue: &'a [QueuedDraw],
}

/// The passes one surface draws: its chain's, then the ones owners appended.
///
/// They are planned separately because the chain owns opening the surface - the
/// first of its passes clears the targets - and the appended passes draw over
/// the picture it left.
struct SurfacePlans<'a> {
    /// The passes of the surface's chain, in the order the chain names them.
    chain_passes: &'a [PassPlan<'a>],
    /// The passes appended after the chain, already planned to keep what is
    /// there.
    appended_passes: &'a [PassPlan<'a>],
}

/// The passes owners appended after the chain of surface `surface_id`, ready to
/// plan.
///
/// A pass is included when its `surfaces` setting matches the surface asked
/// for: [`PassSurfaces::Every`] matches every surface, and
/// [`PassSurfaces::EditorViews`] matches only the frame's editor views. That is
/// what keeps an editor's own pass off a game's window.
fn appended_passes_for(frame: &RenderFrame, surface_id: SurfaceId) -> Vec<ResolvedPass> {
    let is_editor_view = frame.editor_views.contains(&surface_id);
    frame
        .append_passes
        .iter()
        .filter(|append| match append.surfaces {
            PassSurfaces::Every => true,
            PassSurfaces::EditorViews => is_editor_view,
        })
        .map(|append| append.pass.clone())
        .collect()
}

impl Renderer {
    /// Logs one surface's append passes when the set changed.
    ///
    /// The line names the surface and every pass that ran on it, so a suite can
    /// read where an appended pass drew instead of inferring it from pixels.
    fn note_append_passes(target: &mut SurfaceTarget, appended_passes: &[ResolvedPass]) {
        let comma_separated_pass_names = appended_passes
            .iter()
            .map(|pass| pass.name.as_str())
            .collect::<Vec<&str>>()
            .join(", ");
        if target.appended_log.as_deref() == Some(comma_separated_pass_names.as_str()) {
            return;
        }
        target.appended_log = Some(comma_separated_pass_names.clone());
        info!(
            target: telemetry_target::RENDERING,
            surface = target.id.0,
            passes = comma_separated_pass_names.as_str(),
            "append passes"
        );
    }

    /// Creates the renderer synchronously, blocking on [`Renderer::new_async`].
    ///
    /// Called by the renderer module's attach export. That export crosses a C
    /// ABI, which cannot carry a future, and it only runs in a native
    /// development build, where blocking is allowed.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Renderer::new_async`], which does the work.
    ///
    /// # Safety
    ///
    /// As [`Renderer::new_async`]: `window` must name a live window that
    /// outlives the renderer.
    #[cfg(not(target_arch = "wasm32"))]
    pub unsafe fn new(window: RawWindowData, width: u32, height: u32) -> Result<Self> {
        // SAFETY: forwarded from this function's own contract.
        pill_core::platform::futures::block_on(unsafe { Self::new_async(window, width, height) })
    }

    /// Creates the renderer: device and surface, the default material, and the
    /// camera.
    ///
    /// # Errors
    ///
    /// Returns a [`RendererError`] when a creation step fails: surface or
    /// adapter acquisition, device creation, surface configuration, the depth
    /// buffer, the resource storage, or the default material.
    ///
    /// # Safety
    ///
    /// `window` must name a live window, and that window must outlive the
    /// renderer: the surface is built on its raw handles and nothing here keeps
    /// it alive. A frontend holds the window for as long as it holds the
    /// renderer, and drops the renderer first.
    pub async unsafe fn new_async(window: RawWindowData, width: u32, height: u32) -> Result<Self> {
        info!(target: telemetry_target::RENDERING, "initializing the renderer");
        // Step 1: Build the shared state and the primary surface's target.
        // SAFETY: forwarded from this function's own contract.
        let (mut state, primary) = unsafe { SharedGpuState::new(window, width, height) }.await?;
        // Step 2: Build the cache that keeps the GPU's copy of each asset
        // current with the asset store.
        let rendering_resources_manager = RenderingResourcesManager::new(&mut state)?;
        Ok(Self {
            state,
            rendering_resources_manager,
            metrics: RenderMetrics::default(),
            queued_instances: Vec::new(),
            surface_targets: BTreeMap::from([(primary.id.0, primary)]),
        })
    }

    /// Rebuilds the acceleration structures the frame's ray tracing reads.
    ///
    /// A frame with ray tracing off does nothing here, and so does a frame
    /// whose structures could not be built: without structures the frame loses
    /// its ray-traced effects but still draws.
    fn build_acceleration_structures(
        &mut self,
        render_queue: &[QueuedDraw],
        frame_instances: &[pill_renderer_api::RenderInstance],
        lights: &pill_renderer_api::LightBlock,
        settings: &pill_renderer_api::RayTracingSettings,
        frame_sequence: u32,
    ) {
        #[cfg(all(feature = "ray_tracing", not(target_arch = "wasm32")))]
        {
            let Self {
                state,
                queued_instances,
                ..
            } = self;
            let Some(scene) = state.ray_tracing.as_mut() else {
                return;
            };
            let entities: Vec<pill_engine::Entity> = render_queue
                .iter()
                .map(|item| frame_instances[item.frame_instance_index as usize].entity)
                .collect();
            match scene.build_frame(
                &state.device,
                &state.queue,
                &state.renderer_resource_storage,
                render_queue,
                queued_instances,
                &entities,
                lights,
                settings,
                frame_sequence,
            ) {
                Ok(report) if report.mesh_count > 0 => {
                    pill_core::debug!(
                        target: telemetry_target::RENDERING,
                        meshes = report.mesh_count,
                        instances = report.instance_count,
                        "acceleration structures built"
                    );
                }
                Ok(_) => {}
                Err(error) => pill_core::warn!(
                    target: telemetry_target::RENDERING,
                    "acceleration structures are not built: {error}"
                ),
            }
        }
        #[cfg(not(all(feature = "ray_tracing", not(target_arch = "wasm32"))))]
        let _ = (
            render_queue,
            frame_instances,
            lights,
            settings,
            frame_sequence,
        );
    }
}

impl Drop for Renderer {
    /// Wait for the GPU to finish before the renderer's objects are released.
    ///
    /// A renderer is dropped when its module reloads, while the host keeps
    /// running: work still in flight would otherwise reference buffers and
    /// pipelines that are being destroyed, and the surface would be released
    /// under a frame the driver has not presented yet.
    fn drop(&mut self) {
        if let Err(error) = self.state.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: None,
        }) {
            pill_core::warn!(
                target: telemetry_target::HOT_RELOAD,
                "the GPU did not go idle before the renderer was released: {error}"
            );
        }
    }
}

impl PillRenderer for Renderer {
    fn capabilities(&self) -> RenderCapabilities {
        let limits = self.state.device.limits();
        RenderCapabilities {
            max_texture_size: limits.max_texture_dimension_2d,
            max_buffer_bytes: limits.max_buffer_size,
            hdr: false,
            consumed_components: crate::frame::consumed_component_names(),
            // A GPU renderer's limits come from the device it acquired, not
            // from an embedded device profile, so it names no target profile. A frontend
            // then has no profile to tune its drawing for.
            software_renderer_config: None,
            // The provider host keeps the renderer's providers, and this value
            // is where a caller reads what they declared. It stays empty until
            // the host hands its declarations out; the renderer itself knows its
            // providers from `State::provider_host`.
            hosted_providers: Vec::new(),
        }
    }

    fn metrics(&self) -> RenderMetrics {
        self.metrics
    }

    fn render(
        &mut self,
        frame: &RenderFrame,
        assets_manager: &AssetManager,
    ) -> Result<FrameOutcome> {
        // One zone for the whole rendering operation, so the frame's steps
        // appear as its subscopes instead of as siblings of each other.
        let _frame_zone = pill_core::profile_scope!("renderer: frame");
        // Step 1: Apply the frame's UI textures. They belong to the update,
        // not to a surface, so they are applied here once, before any surface
        // is looked at. A frame that draws nothing keeps them for the next
        // one.
        let state = &mut self.state;
        state
            .ui_renderer
            .apply_texture_set(&state.device, &state.queue, &frame.ui.textures);
        // Step 2: Collect the surfaces that draw this frame, the primary
        // first, each through the camera the frame resolved for it. A surface
        // that is minimized, has no camera, or may not present yet is left
        // out.
        let primary_surface_id = SurfaceId::PRIMARY.0;
        let mut surfaces_to_draw: Vec<(u32, &CameraComponent, &TransformComponent)> =
            Vec::with_capacity(self.surface_targets.len());
        for (id, target) in &self.surface_targets {
            if target.minimized || !target.ready {
                continue;
            }
            // A surface with no camera this frame is not drawn. When no
            // surface draws, the frame's snapshot requests are refused below.
            let Some(view) = frame.surface_views.get(&SurfaceId(*id)) else {
                continue;
            };
            surfaces_to_draw.push((*id, &view.camera, &view.transform));
        }
        let drawn_surface_ids: Vec<u32> = surfaces_to_draw.iter().map(|(id, _, _)| *id).collect();
        if drawn_surface_ids.is_empty() {
            // Nothing drew, so no snapshot can be drawn either - but every
            // request the frame took is answered, or the caller waits for an
            // answer that will never come.
            for request in &frame.snapshot_requests {
                self.state.snapshot.refuse(request);
            }
            return Ok(FrameOutcome::Skipped);
        }
        // Step 3: Sync the GPU with the asset store, build the frame's queue
        // and instance list, and upload the instances once for every surface.
        let prepare_started_at = Instant::now();
        let sync_zone = pill_core::profile_scope!("renderer: sync assets");
        self.rendering_resources_manager
            .sync(assets_manager, &mut self.state);
        drop(sync_zone);
        let queue_zone = pill_core::profile_scope!("renderer: build queue");
        let render_queue = self
            .rendering_resources_manager
            .build_render_queue(frame, &self.state);
        drop(queue_zone);
        let instances_zone = pill_core::profile_scope!(
            "renderer: build instances",
            [("{} instances", render_queue.len())]
        );
        crate::instance::build_queued_instances(
            &render_queue,
            &frame.instances,
            &mut self.queued_instances,
        );
        drop(instances_zone);
        // Once for the whole frame, before any surface draws: every geometry
        // pass of every surface reads this one buffer, so a frame that draws N
        // surfaces copies the instance bytes once rather than N times.
        let upload_zone = pill_core::profile_scope!("renderer: upload instances");
        self.state.mesh_drawer.upload_instances(
            &self.state.device,
            &self.state.queue,
            &self.queued_instances,
        );
        drop(upload_zone);
        // Step 3b: While ray tracing is on, refresh the acceleration structures
        // it reads: the meshes that appeared or changed, then the frame's
        // instance list over them.
        self.build_acceleration_structures(
            &render_queue,
            &frame.instances,
            &frame.lights,
            &frame.ray_tracing_settings,
            frame.sequence as u32,
        );
        self.metrics.prepare_micros = prepare_started_at.elapsed().as_micros() as u64;
        self.metrics.instance_bytes = (render_queue.len() * std::mem::size_of::<Instance>()) as u64;

        // The scene's sky, as the object the store built for it. Resolved once
        // per frame, because a scene can change its sky between any two frames
        // and nothing about the chain moves when it does. A sky whose material
        // never built draws none, and the frame planned that already.
        let frame_sky_material = frame.sky.and_then(|sky| {
            self.rendering_resources_manager
                .material_of_key(sky.material.0)
        });
        // The scene's post-processing materials, resolved to the objects the
        // store built, each beside the shader that names the pass it draws. A
        // material that never built is left out, and its pass then draws with
        // its own values. Resolved once per frame for the same reason the sky
        // is: a scene can swap its profile between any two frames.
        let frame_post_materials: Vec<(pill_renderer_api::AssetKey, RendererMaterialHandle)> =
            frame
                .post_processing
                .iter()
                .filter_map(|post| {
                    self.rendering_resources_manager
                        .material_of_key(post.material.0)
                        .map(|handle| (post.shader, handle))
                })
                .collect();

        // Step 4: Plan the primary surface's chain.
        //
        // Planning is cheap because the frame carries a chain generation: the
        // frame resolves its chain only when it changes, and the chain rebuilds
        // its passes only when the generation it was built from changes. An
        // empty chain means the game asked for nothing; it does not ask for the
        // built-in pass, because the code that fills the frame adds that pass
        // itself.
        //
        // This happens on every frame that gets this far, whether or not the
        // primary surface draws, because this is the frame's chain: the log
        // line and the metrics describe the frame, not the window. The chain is
        // always present - it is inserted at build time and detaching it is
        // refused - so the `else` cannot be reached.
        let plan_zone = pill_core::profile_scope!("renderer: plan");
        let Some(primary_target) = self.surface_targets.get_mut(&primary_surface_id) else {
            return Ok(FrameOutcome::Skipped);
        };
        let primary_plan = {
            let chain_context = self.rendering_resources_manager.chain_context(
                &mut self.state,
                primary_target.surface.render_format(),
                primary_target.surface.size(),
                &primary_target.depth_texture,
                &mut primary_target.offscreen_targets,
            );
            primary_target.chain.ensure(
                &frame.passes,
                assets_manager,
                frame.chain_generation,
                chain_context,
            );
            let chain_plan = primary_target.chain.plan(
                &frame.passes,
                &render_queue,
                self.rendering_resources_manager.shader_handles(),
                &frame_post_materials,
                frame_sky_material,
            );
            primary_target
                .chain
                .log(&chain_plan, &self.state.renderer_resource_storage);
            chain_plan
        };
        self.metrics.passes_with_draws = primary_plan
            .iter()
            .filter(|entry| entry.draw_count() > 0)
            .count() as u32;
        self.metrics.passes = primary_plan.len() as u32;

        drop(plan_zone);

        let submit_started_at = Instant::now();
        let submit_zone = pill_core::profile_scope!("renderer: submit");
        let mut any_presented = false;
        for (id, view_camera, view_transform) in surfaces_to_draw {
            let Some(target) = self.surface_targets.get_mut(&id) else {
                continue;
            };
            // The primary's plan is the one prepared above; every other surface
            // keeps a chain of its own, rebuilt from the same frame here.
            let extra_plan;
            let surface_plan = if id == primary_surface_id {
                primary_plan.as_slice()
            } else {
                let _extra_zone = pill_core::profile_scope!("renderer: extra surface");
                let chain_context = self.rendering_resources_manager.chain_context(
                    &mut self.state,
                    target.surface.render_format(),
                    target.surface.size(),
                    &target.depth_texture,
                    &mut target.offscreen_targets,
                );
                target.chain.ensure(
                    &frame.passes,
                    assets_manager,
                    frame.chain_generation,
                    chain_context,
                );
                extra_plan = target.chain.plan(
                    &frame.passes,
                    &render_queue,
                    self.rendering_resources_manager.shader_handles(),
                    &frame_post_materials,
                    frame_sky_material,
                );
                extra_plan.as_slice()
            };
            // The passes appended after this surface's chain. Their objects are
            // built by the same chain builder, so they read the same depth
            // buffer and targets a chain pass does.
            let appended_passes = appended_passes_for(frame, SurfaceId(id));
            Self::note_append_passes(target, &appended_passes);
            let appended_plan = if appended_passes.is_empty() {
                Vec::new()
            } else {
                let chain_context = self.rendering_resources_manager.chain_context(
                    &mut self.state,
                    target.surface.render_format(),
                    target.surface.size(),
                    &target.depth_texture,
                    &mut target.offscreen_targets,
                );
                target.appended_chain.ensure(
                    &appended_passes,
                    assets_manager,
                    frame.chain_generation,
                    chain_context,
                );
                target.appended_chain.plan(
                    &appended_passes,
                    &render_queue,
                    self.rendering_resources_manager.shader_handles(),
                    &[],
                    None,
                )
            };
            // The chain owns opening the surface; an appended pass draws over
            // what it left, so it never clears.
            let mut appended_plan = appended_plan;
            for entry in &mut appended_plan {
                entry.keep_existing_contents();
            }
            let surface_render = self.state.render(
                target,
                SurfacePlans {
                    chain_passes: surface_plan,
                    appended_passes: &appended_plan,
                },
                frame,
                view_camera,
                view_transform,
                &render_queue,
            );
            match surface_render {
                Ok(true) => {
                    any_presented = true;
                    if !target.presented {
                        target.presented = true;
                        info!(
                            target: telemetry_target::RENDERING,
                            "surface {id} first frame presented"
                        );
                    }
                }
                // A surface that skipped its frame - a swapchain image that
                // was not ready - draws nothing and changes nothing.
                Ok(false) => {}
                // One surface failing - a lost swapchain on a window that is
                // closing - never stops the others drawing. The primary's
                // failure ends the frame: without it there is nothing left to
                // draw.
                Err(error) if id == primary_surface_id => return Err(error),
                Err(error) => pill_core::warn!(
                    target: telemetry_target::RENDERING,
                    "surface {id} was not drawn: {error}"
                ),
            }
        }
        drop(submit_zone);
        self.metrics.submit_micros = submit_started_at.elapsed().as_micros() as u64;
        // Step 5: Record the frame's snapshots. Each has its own encoder and
        // submission, after the frame's surfaces, so a preview never delays a
        // presented frame.
        record_snapshots(self, frame);
        Ok(if any_presented {
            FrameOutcome::Presented
        } else {
            FrameOutcome::Skipped
        })
    }

    fn invalidate_assets(&mut self) {
        // Forget which versions the GPU objects were built from, so the next
        // sync rebuilds them all, and drop the pass objects so the rebuild
        // reaches the bind groups that reference the old ones.
        self.rendering_resources_manager.invalidate();
        for target in self.surface_targets.values_mut() {
            target.chain.invalidate_passes();
        }
    }

    unsafe fn attach_surface(
        &mut self,
        id: SurfaceId,
        window: RawWindowData,
        width: u32,
        height: u32,
        surface_options: SurfaceOptions,
    ) -> Result<()> {
        if id == SurfaceId::PRIMARY {
            return Err(RendererError::UnsupportedSurface {
                detail: "surface 0 is the window the renderer was built on".to_string(),
            });
        }
        // Step 1: Create the surface and everything sized to it.
        // SAFETY: the window outlives the surface, which is this function's
        // own contract with its caller.
        let surface = unsafe {
            Surface::create_additional_surface(
                &self.state.instance,
                &self.state.adapter,
                &self.state.device,
                window,
                width,
                height,
                self.state.surface_format,
                surface_options.present,
            )
        }?;
        let depth_texture = RendererTexture::new_depth_texture(
            &self.state.device,
            surface.surface_configuration(),
            "depth_texture",
        )?;
        let overlay_targets = self
            .state
            .overlay
            .new_targets(&self.state.device, surface.size());
        let camera_handle =
            self.state
                .renderer_resource_storage
                .cameras
                .insert(RendererCamera::new(
                    &self.state.device,
                    self.state.camera_bind_group_layout.clone(),
                ));
        // Step 2: Build the target and insert it, replacing any surface already
        // attached under this id.
        let target = SurfaceTarget {
            id,
            surface,
            depth_texture,
            offscreen_targets: HashMap::new(),
            chain: GpuChain::new(),
            appended_chain: GpuChain::new(),
            appended_log: None,
            camera_handle,
            overlay_targets,
            viewport: None,
            minimized: width == 0 || height == 0,
            ready: true,
            presented: false,
            shadow_mask: None,
            shadow_reported: false,
            shadow_frame_count: 0,
            shadow_light_count: 0,
            shadow_casting_count: 0,
            shadow_casting_mask: 0,
            shadow_traced: false,
            reflection_traced: false,
            reflection_colour: None,
            reflection_frame_count: 0,
            reflection_reported: false,
            indirect_traced: false,
            indirect_diffuse: None,
            indirect_frame_count: 0,
            indirect_reported: false,
            gbuffer_geometry: None,
            gbuffer_surface: None,
            gbuffer_previous: [None, None],
            gbuffer_previous_index: 0,
            previous_view_projection: [[0.0; 4]; 4],
            previous_camera_position: [0.0; 4],
            has_previous_view: false,
            primary_frame_count: 0,
            primary_last_line: None,
            traced_buffers_line: None,
            temporal_params: None,
            shadow_history: [None, None],
            indirect_history: [None, None],
            reflection_history: [None, None],
            history_lengths: [None, None],
            history_index: 0,
            temporal_size: None,
            history_start_pending: false,
            history_resize_pending: false,
            history_switch_pending: false,
            previous_light_block: None,
            previous_restore_epoch: None,
            #[cfg(all(feature = "ray_tracing", not(target_arch = "wasm32")))]
            previous_camera_cut: None,
        };
        if let Some(replaced_target) = self.surface_targets.insert(id.0, target) {
            self.state
                .renderer_resource_storage
                .cameras
                .remove(replaced_target.camera_handle);
        }
        info!(
            target: telemetry_target::RENDERING,
            "surface {} attached ({width}x{height})", id.0
        );
        Ok(())
    }

    fn detach_surface(&mut self, id: SurfaceId) {
        if id == SurfaceId::PRIMARY {
            // The renderer is built on the primary surface: it goes when the
            // renderer does, never before.
            return;
        }
        let Some(target) = self.surface_targets.remove(&id.0) else {
            return;
        };
        // Wait for the GPU before the swapchain goes: a frame still in flight
        // may be presenting into it.
        if let Err(error) = self.state.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: None,
        }) {
            pill_core::warn!(
                target: telemetry_target::RENDERING,
                "the GPU did not go idle before surface {} was released: {error}", id.0
            );
        }
        self.state
            .renderer_resource_storage
            .cameras
            .remove(target.camera_handle);
        drop(target);
        #[cfg(all(feature = "ray_tracing", not(target_arch = "wasm32")))]
        if let Some(scene) = self.state.ray_tracing.as_mut() {
            // SAFETY: the poll above waits for the GPU, so no submitted command
            // still reads the detached surface's sets.
            unsafe { scene.release_surface(id.0) };
        }
        info!(
            target: telemetry_target::RENDERING,
            "surface {} detached", id.0
        );
    }

    fn resize_surface(&mut self, id: SurfaceId, width: u32, height: u32) {
        let Some(target) = self.surface_targets.get_mut(&id.0) else {
            return;
        };
        if let Err(error) = target.resize(&self.state.device, &self.state.overlay, width, height) {
            // Warned instead of panicking: a size the driver will not take is
            // not worth killing a running game over, and the next resize event
            // tries again.
            pill_core::warn!(
                target: telemetry_target::RENDERING,
                "surface {} resize to {width}x{height} failed: {error}", id.0
            );
        }
    }

    fn set_surface_viewport(&mut self, id: SurfaceId, viewport: Option<RenderViewport>) {
        if let Some(target) = self.surface_targets.get_mut(&id.0) {
            target.viewport = viewport;
        }
    }

    fn set_surface_ready(&mut self, id: SurfaceId, ready: bool) {
        if let Some(target) = self.surface_targets.get_mut(&id.0) {
            target.ready = ready;
        }
    }

    fn set_surface_present(
        &mut self,
        id: SurfaceId,
        present: pill_renderer_api::PresentPreference,
    ) {
        if let Some(target) = self.surface_targets.get_mut(&id.0) {
            target
                .surface
                .set_present_preference(&self.state.adapter, &self.state.device, present);
        }
    }

    fn take_snapshot_results(&mut self) -> Vec<pill_renderer_api::editor::SnapshotResult> {
        self.state
            .snapshot
            .take_finished_answers(&self.state.device)
    }
}

// =============================================================================
// SharedGpuState
// =============================================================================

/// The wgpu state every surface shares: the device, the queue, the caches and
/// the painters.
///
/// It lives in a field of [`Renderer`] rather than as loose fields, so the
/// shared GPU objects have one home and the asset caches stay separate.
/// Nothing sized to a single surface lives here; that belongs to
/// [`SurfaceTarget`], one per surface.
pub struct SharedGpuState {
    /// The per-type cache of every GPU resource - shaders, textures, meshes,
    /// materials and cameras - and the engine parameters table.
    pub(crate) renderer_resource_storage: RendererResourceStorage,
    /// The texels of every texture a consumer reads by index, by asset key.
    ///
    /// A shader that reads an image without a sampler - the ray tracing pass,
    /// which builds its descriptor set by hand, and the lit shaders' sky block -
    /// reads these instead: the texels are the ones the texture upload already
    /// holds. Which textures get an entry is
    /// [`RenderingResourcesManager::upload_texel_buffer`]'s decision.
    pub(crate) texel_buffers: HashMap<u64, crate::texel_buffer::TexelBuffer>,
    /// The raw acceleration structures the frame's ray tracing reads, when the
    /// ray tracing path runs.
    ///
    /// It is declared before the device on purpose: its structures have to be
    /// destroyed while the device they were created on still exists, and a
    /// struct's fields drop in declaration order.
    #[cfg(all(feature = "ray_tracing", not(target_arch = "wasm32")))]
    pub(crate) ray_tracing: Option<crate::ray_tracing::RayTracingScene>,
    /// The temporal accumulation compute pipelines, built on first use.
    #[cfg(all(feature = "ray_tracing", not(target_arch = "wasm32")))]
    temporal_pipelines: Option<crate::ray_tracing::temporal_pass::TemporalPipelines>,
    /// The providers the renderer hosts and what each of their gates decided.
    ///
    /// It sits beside the structures a provider owns, because the frame path reads
    /// the two together: whether the ray tracing provider runs decides whether the
    /// scene is asked to trace.
    pub(crate) provider_host: crate::providers::ProviderHost,
    /// The colour format every pipeline that renders to a surface declares.
    ///
    /// All surfaces use one format. A surface attached later is refused if it
    /// cannot be drawn in this format, so each asset's GPU object can be built
    /// once, whatever surfaces exist.
    pub(crate) surface_format: wgpu::TextureFormat,
    /// The device every GPU object in this module is created from.
    pub(crate) device: wgpu::Device,
    /// The queue every upload and frame submission goes through.
    pub(crate) queue: wgpu::Queue,
    /// Format of the depth buffer each surface owns, and of every geometry
    /// pass's depth attachment.
    pub(crate) depth_format: wgpu::TextureFormat,
    /// Records the geometry passes and holds the instance buffer they read.
    mesh_drawer: MeshDrawer,
    /// GPU timestamps and pipeline statistics, when `engine.gpu_profiling`
    /// asked for them and the device has the features.
    gpu_profiler: Option<GpuProfiler>,
    /// Frames rendered since the GPU profiler last logged its numbers.
    frames_since_gpu_report: u32,
    /// Layout every camera bind group is built from.
    pub(crate) camera_bind_group_layout: wgpu::BindGroupLayout,
    /// The instance the surfaces were created from; a surface attached later
    /// needs it.
    pub(crate) instance: wgpu::Instance,
    /// The adapter the device runs on; a surface attached later is checked
    /// against it.
    pub(crate) adapter: wgpu::Adapter,
    /// Debug drawing, outlines and picking, drawn over every surface's chain.
    pub(crate) overlay: Overlay,
    /// The generic off-screen snapshot path: colors or instance ids, read back
    /// between frames.
    pub(crate) snapshot: crate::snapshot::SnapshotRenderer,
    /// The camera a snapshot draws through.
    ///
    /// A preview frames the asset it shows - a fixed view of the sphere, or a
    /// view fitted to a mesh's bounds - and a pick crops a surface camera's
    /// projection, so a snapshot owns a camera slot rather than borrowing a
    /// surface's.
    pub(crate) snapshot_camera: RendererCameraHandle,
    /// The UI painter: the game's UI and the debug labels, over every
    /// surface's overlay. Its pipeline is tied to the surfaces' colour format,
    /// and the debug font is registered in it from the start.
    pub(crate) ui_renderer: UiRenderer,
    /// UI frames since the UI pass last logged what it drew, so the log
    /// stays readable while the end-to-end suites still see the token.
    frames_since_ui_report: u32,
}

impl SharedGpuState {
    /// The shared state, beside the primary surface's target.
    ///
    /// The surface is one of the surfaces the state draws rather than part of
    /// its own state, so it comes back as a [`SurfaceTarget`] like every
    /// surface attached later.
    ///
    /// # Errors
    ///
    /// Returns a [`RendererError`] when the surface or device cannot be
    /// created, the depth buffer cannot be built, the camera bind group layout
    /// is refused, or the overlay or the resource storage cannot be created.
    ///
    /// # Safety
    ///
    /// As [`Surface::create`]: `window` must outlive the state.
    async unsafe fn new(
        window: RawWindowData,
        width: u32,
        height: u32,
    ) -> Result<(Self, SurfaceTarget)> {
        // Step 1: Build the surface and the device, queue, instance and
        // adapter it needs, and the provider host that decided what the device was
        // asked for.
        // SAFETY: forwarded from this function's own contract.
        let (surface, device, queue, instance, adapter, provider_host) =
            unsafe { Surface::create(window, width, height) }.await?;
        // Step 2: Record the formats, and build the depth buffer and the
        // camera bind group layout every pass shares.
        // The attachment is created with this format and every pipeline that
        // renders into it declares the same one, so the constant is the only
        // place the format is written.
        let depth_format = RendererTexture::DEPTH_FORMAT;
        let surface_format = surface.render_format();
        let depth_texture = RendererTexture::new_depth_texture(
            &device,
            surface.surface_configuration(),
            "depth_texture",
        )?;
        // Built inside the error-capture wrapper, like every other object
        // created here: without it, a refused layout would reach wgpu's
        // uncaptured-error handler and take the host down before a
        // `RendererError` could explain it.
        let camera_bind_group_layout = try_run_gpu_work_capturing_errors(&device, || {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("camera_parameters_bind_group_layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    // The ray traced shadow state of the surface. Every lit
                    // shader binds it with the camera, and one that never reads
                    // it pays nothing.
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    // The per-pixel shadow mask the ray tracing pass writes.
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage { read_only: true },
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    // The ray traced reflection state of the surface, read by
                    // the same lit shaders that read the shadow state.
                    wgpu::BindGroupLayoutEntry {
                        binding: 3,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    // The per-pixel reflected colours the reflection pass
                    // writes, four values per pixel.
                    wgpu::BindGroupLayoutEntry {
                        binding: 4,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage { read_only: true },
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    // The panorama's texels, and the block saying how the sky
                    // pass draws them: what a surface facing the sky is lit by,
                    // and the light the sky pass draws behind it.
                    wgpu::BindGroupLayoutEntry {
                        binding: 5,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage { read_only: true },
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 6,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    // The ray traced occlusion state of the surface: whether
                    // the pass ran and the size of the buffer that holds one
                    // value per pixel.
                    wgpu::BindGroupLayoutEntry {
                        binding: 7,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 8,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage { read_only: true },
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    // The ray traced indirect diffuse state, read by the same
                    // lit shaders that read the shadow and reflection state.
                    wgpu::BindGroupLayoutEntry {
                        binding: 9,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    // The radiance each pixel's hemisphere bounced back, one
                    // value per pixel.
                    wgpu::BindGroupLayoutEntry {
                        binding: 10,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage { read_only: true },
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                ],
            })
        })
        .map_err(|detail| RendererError::Other {
            detail: format!("camera bind group layout: {detail}"),
        })?;
        // Step 3: Create the shared painters, caches and profiler.
        let overlay = Overlay::new(
            &device,
            surface_format,
            depth_format,
            &camera_bind_group_layout,
        )?;
        let mut ui_renderer = UiRenderer::new(&device, surface_format);
        ui_renderer.apply_texture_set(&device, &queue, &overlay::font::texture_set());
        let mut renderer_resource_storage = RendererResourceStorage::new(&device, &queue)?;
        let mesh_drawer = MeshDrawer::new(&device, INSTANCE_BUFFER_GROWTH_STEP);
        let gpu_profiler = create_gpu_profiler(&device, &queue, surface.gpu_backend());
        let snapshot = crate::snapshot::SnapshotRenderer::new(
            &device,
            surface_format,
            &camera_bind_group_layout,
        );
        let overlay_targets = overlay.new_targets(&device, surface.size());
        let camera_handle = renderer_resource_storage
            .cameras
            .insert(RendererCamera::new(
                &device,
                camera_bind_group_layout.clone(),
            ));
        // The camera a preview draws through: its own slot, because a preview
        // frames the asset it shows rather than the surface it sits beside.
        let snapshot_camera = renderer_resource_storage
            .cameras
            .insert(RendererCamera::new(
                &device,
                camera_bind_group_layout.clone(),
            ));
        // Step 4: Build the primary surface's target and the state that draws
        // it.
        let primary = SurfaceTarget {
            id: SurfaceId::PRIMARY,
            surface,
            depth_texture,
            offscreen_targets: HashMap::new(),
            chain: GpuChain::new(),
            appended_chain: GpuChain::new(),
            appended_log: None,
            camera_handle,
            overlay_targets,
            viewport: None,
            minimized: width == 0 || height == 0,
            ready: true,
            presented: true,
            shadow_mask: None,
            shadow_reported: false,
            shadow_frame_count: 0,
            shadow_light_count: 0,
            shadow_casting_count: 0,
            shadow_casting_mask: 0,
            shadow_traced: false,
            reflection_traced: false,
            reflection_colour: None,
            reflection_frame_count: 0,
            reflection_reported: false,
            indirect_traced: false,
            indirect_diffuse: None,
            indirect_frame_count: 0,
            indirect_reported: false,
            gbuffer_geometry: None,
            gbuffer_surface: None,
            gbuffer_previous: [None, None],
            gbuffer_previous_index: 0,
            previous_view_projection: [[0.0; 4]; 4],
            previous_camera_position: [0.0; 4],
            has_previous_view: false,
            primary_frame_count: 0,
            primary_last_line: None,
            traced_buffers_line: None,
            temporal_params: None,
            shadow_history: [None, None],
            indirect_history: [None, None],
            reflection_history: [None, None],
            history_lengths: [None, None],
            history_index: 0,
            temporal_size: None,
            history_start_pending: false,
            history_resize_pending: false,
            history_switch_pending: false,
            previous_light_block: None,
            previous_restore_epoch: None,
            #[cfg(all(feature = "ray_tracing", not(target_arch = "wasm32")))]
            previous_camera_cut: None,
        };
        let state = Self {
            renderer_resource_storage,
            texel_buffers: HashMap::new(),
            #[cfg(all(feature = "ray_tracing", not(target_arch = "wasm32")))]
            ray_tracing: create_ray_tracing_scene(&provider_host, &device, &instance),
            provider_host,
            surface_format,
            device,
            queue,
            depth_format,
            mesh_drawer,
            gpu_profiler,
            frames_since_gpu_report: 0,
            camera_bind_group_layout,
            instance,
            adapter,
            overlay,
            snapshot,
            snapshot_camera,
            ui_renderer,
            frames_since_ui_report: 0,
            #[cfg(all(feature = "ray_tracing", not(target_arch = "wasm32")))]
            temporal_pipelines: None,
        };
        Ok((state, primary))
    }

    /// Draw the debug labels and the frame's UI for `surface_id`.
    ///
    /// The labels go first, in surface pixels, then the game's lists that name
    /// `surface_id`, so the game's UI stays on top. Every surface records
    /// through this same path with its own id, and all of a surface's lists go
    /// to the painter in one call. [`Renderer::render`] applied the frame's
    /// textures before this ran, so nothing here uploads.
    fn record_ui(
        &mut self,
        surface_id: u32,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        size: (u32, u32),
        frame: &RenderFrame,
        labels: &pill_ui_frame::DrawList,
    ) {
        let mut draw_lists = vec![(labels, 1.0)];
        draw_lists.extend(
            frame
                .ui
                .draws
                .iter()
                .filter(|draw| draw.surface == surface_id)
                .map(|draw| (&draw.list, draw.scale_factor)),
        );
        self.ui_renderer
            .render(&self.device, &self.queue, encoder, view, size, &draw_lists);
        if frame.ui.is_empty() {
            return;
        }
        // What the UI painter drew, logged every sampled frame like the GPU
        // profiler's report so the log stays readable. It counts the game's
        // lists only; the debug labels are not part of the count.
        let draw_count = draw_lists.len() - 1;
        let vertex_count: usize = draw_lists[1..]
            .iter()
            .map(|(draw_list, _)| draw_list.vertices.len())
            .sum();
        self.frames_since_ui_report += 1;
        if self.frames_since_ui_report >= GPU_REPORT_FRAME_INTERVAL {
            self.frames_since_ui_report = 0;
            info!(
                target: telemetry_target::UI,
                "surface={} draws={} vertices={}",
                surface_id,
                draw_count,
                vertex_count
            );
        }
    }

    /// Draw one surface's frame into `target`: the chain's passes, the overlay,
    /// the UI, and the present.
    ///
    /// The target is handed in rather than swapped into the state's own fields,
    /// so a per-surface field has one home whether the surface is the primary
    /// one or one attached later.
    ///
    /// # Errors
    ///
    /// Returns the error when the surface's image cannot be acquired, when the
    /// device was lost, or when wgpu refuses the frame's commands at
    /// submission.
    fn render(
        &mut self,
        target: &mut SurfaceTarget,
        plans: SurfacePlans<'_>,
        frame: &RenderFrame,
        camera: &CameraComponent,
        transform: &TransformComponent,
        render_queue: &[QueuedDraw],
    ) -> Result<bool> {
        // Step 1: Acquire the image and prepare everything the passes read.
        let Some(draw) =
            self.begin_surface_frame(target, frame, camera, transform, render_queue)?
        else {
            return Ok(false);
        };
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("render_encoder"),
            });
        // Step 1b: Ask the update gate once, before anything is traced. The
        // frame carries the game's answer per role, and the provider runs while any
        // role it provides is wanted.
        self.provider_host
            .ask_update_gate(crate::ray_tracing::PROVIDER_NAME, &frame.provider_toggles);
        // Step 2: Trace this surface's primary G-buffer when any traced role
        // runs, before the passes that read what it wrote.
        self.trace_surface_primary(target, &draw);
        // Step 2a: Trace this surface's shadows when the frame asked for them,
        // before the passes that read the mask the dispatch writes.
        self.trace_surface_shadows(target, &draw);
        // Step 2b: Report the reflection switch, then trace this surface's
        // reflections, before the passes whose shaders read what it writes.
        self.report_reflection_switch(target, &draw);
        self.trace_surface_reflections(target, &draw);
        // Step 2c: Report the indirect lighting switch, then trace this
        // surface's bounced light and occlusion, before the passes whose
        // shaders read what it writes.
        self.report_indirect_switch(target, &draw);
        self.trace_surface_indirect(target, &draw);
        // Step 2d: Accumulate the shadows and indirect light over frames into
        // their histories, after the raw dispatches and before the raster
        // passes that read the result.
        self.record_temporal_pass(&mut encoder, target, &draw);
        // Step 3: Record one wgpu render pass per pass of the chain, into the
        // same encoder. The first pass clears the targets it writes. The rest
        // add to what is there.
        for entry in plans.chain_passes {
            self.record_pass(&mut encoder, entry, target, &draw);
        }
        // Step 3b: The passes owners appended after the chain, over the picture
        // it produced and under the overlay. A surface the append list leaves
        // out records none.
        for entry in plans.appended_passes {
            self.record_pass(&mut encoder, entry, target, &draw);
        }
        // Step 4: Draw the overlay and the UI over the chain's picture.
        self.record_overlay_and_ui(&mut encoder, target, &draw);
        // Step 5: Resolve the profiler's queries, submit the commands and
        // present the image.
        self.finish_surface_frame(encoder, draw)?;
        Ok(true)
    }

    /// Makes this surface's mask match the frame: a pixel per surface pixel
    /// while the pass runs, and none while it does not.
    ///
    /// Returns the mask to trace into, or `None` when the frame asked for no
    /// ray-traced shadows.
    fn prepare_shadow_mask(
        &mut self,
        target: &mut SurfaceTarget,
        draw: &SurfaceDraw<'_>,
    ) -> Option<(wgpu::Buffer, (u32, u32))> {
        let traced = draw.frame.provider_toggles.resolves(
            pill_renderer_api::providers::Role::ShadowVisibility.name(),
            true,
        ) && self.provider_host.runs(crate::ray_tracing::PROVIDER_NAME);
        // A change of the switch is logged once, so an automated run that
        // toggles ray-traced shadows gets a line proving the toggle took
        // effect: the pass logs that it stopped, and logs its count again the
        // next time it starts.
        if traced != target.shadow_traced {
            if traced {
                target.history_switch_pending = true;
            }
            target.shadow_traced = traced;
            let surface = target.id.0;
            info!(
                target: telemetry_target::RENDERING,
                enabled = traced,
                surface,
                "ray traced shadows switch"
            );
        }
        if !traced {
            target.shadow_mask = None;
            target.shadow_reported = false;
            target.shadow_frame_count = 0;
            if let Some(camera) = self
                .renderer_resource_storage
                .cameras
                .get_mut(draw.camera_handle)
            {
                camera.bind_role(
                    &self.device,
                    &self.queue,
                    Role::ShadowVisibility,
                    None,
                    (0, 0),
                );
            }
            return None;
        }
        let size = (draw.size.0.max(1), draw.size.1.max(1));
        let (buffer, rebuilt) = SurfaceBuffer::prepare(
            &self.device,
            &self.queue,
            &mut target.shadow_mask,
            size,
            SHADOW_BYTES_PER_PIXEL,
            "shadow_mask",
        );
        if rebuilt {
            target.shadow_reported = false;
            target.shadow_frame_count = 0;
        }
        self.report_traced_buffers(target, size);
        Some((buffer, size))
    }

    /// Reports how many pixels the mask found shadowed, once per state of the
    /// switch.
    fn report_shadow_evidence(&mut self, target: &mut SurfaceTarget) {
        if target.shadow_reported || target.shadow_frame_count < 4 {
            return;
        }
        let surface = target.id.0;
        let Some(mask) = target.shadow_mask.as_ref() else {
            return;
        };
        target.shadow_reported = true;
        let byte_count = mask.byte_count(SHADOW_BYTES_PER_PIXEL);
        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("shadow_mask_evidence"),
            size: byte_count,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("shadow evidence"),
            });
        encoder.copy_buffer_to_buffer(&mask.buffer, 0, &staging, 0, byte_count);
        self.queue.submit(std::iter::once(encoder.finish()));
        let slice = staging.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        let _ = self.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: None,
        });
        let Ok(readback_bytes) = slice.get_mapped_range() else {
            return;
        };
        let packed_words: &[u32] = bytemuck::cast_slice(&readback_bytes);
        let mut shadowed_per_light = [0usize; 4];
        for pair in packed_words.as_chunks::<2>().0 {
            let visibilities = unpack_shadow_visibility([pair[0], pair[1]]);
            for (index, visibility) in visibilities.iter().enumerate() {
                if *visibility < 0.5 {
                    shadowed_per_light[index] += 1;
                }
            }
        }
        let shadowed_text = format!(
            "[{}, {}, {}, {}]",
            shadowed_per_light[0],
            shadowed_per_light[1],
            shadowed_per_light[2],
            shadowed_per_light[3]
        );
        info!(
            target: telemetry_target::RENDERING,
            lights = target.shadow_light_count,
            casting = target.shadow_casting_count,
            shadowed = %shadowed_text,
            pixels = packed_words.len() / 2,
            surface,
            "ray traced shadows"
        );
    }

    /// Reports the frame's reflection switch, once per change, and says why the
    /// pass cannot run when the frame asked for it.
    ///
    /// The change is logged before anything is traced, so an automated run that
    /// toggles ray-traced reflections gets a line proving the toggle took
    /// effect even when the machine cannot trace. The count itself comes from
    /// [`Self::report_reflection_evidence`].
    fn report_reflection_switch(&mut self, target: &mut SurfaceTarget, draw: &SurfaceDraw<'_>) {
        let requested = draw.frame.provider_toggles.resolves(
            pill_renderer_api::providers::Role::ReflectionColour.name(),
            true,
        ) && self.provider_host.runs(crate::ray_tracing::PROVIDER_NAME);
        if requested != target.reflection_traced {
            target.reflection_traced = requested;
            target.reflection_reported = false;
            let surface = target.id.0;
            info!(
                target: telemetry_target::RENDERING,
                enabled = requested,
                surface,
                "ray traced reflections switch"
            );
        }
        if !requested || target.reflection_reported {
            return;
        }
        // Say it once per run: a machine that cannot trace reports that once
        // instead of on every frame.
        #[cfg(not(all(feature = "ray_tracing", not(target_arch = "wasm32"))))]
        {
            target.reflection_reported = true;
            pill_core::warn!(
                target: telemetry_target::RENDERING,
                "ray traced reflections are off: this build has no ray tracing path"
            );
        }
        #[cfg(all(feature = "ray_tracing", not(target_arch = "wasm32")))]
        if self.ray_tracing.is_none() {
            target.reflection_reported = true;
            pill_core::warn!(
                target: telemetry_target::RENDERING,
                "ray traced reflections are off: this build or adapter has no ray tracing path"
            );
        }
    }

    /// Makes this surface's reflection raw buffer match the frame: one packed
    /// `uint2` per surface pixel while the pass runs, and none while it does
    /// not. The reflection history accumulates it into the role buffer the lit
    /// shaders read.
    ///
    /// Returns the buffer to trace into, or `None` when the frame asked for no
    /// ray-traced reflections.
    fn prepare_reflection_colour(
        &self,
        target: &mut SurfaceTarget,
        draw: &SurfaceDraw<'_>,
    ) -> Option<wgpu::Buffer> {
        if !draw.frame.provider_toggles.resolves(
            pill_renderer_api::providers::Role::ReflectionColour.name(),
            true,
        ) || !self.provider_host.runs(crate::ray_tracing::PROVIDER_NAME)
        {
            target.reflection_colour = None;
            target.reflection_frame_count = 0;
            return None;
        }
        let size = (draw.size.0.max(1), draw.size.1.max(1));
        let (buffer, rebuilt) = SurfaceBuffer::prepare(
            &self.device,
            &self.queue,
            &mut target.reflection_colour,
            size,
            REFLECTION_BYTES_PER_PIXEL,
            "reflection_raw",
        );
        if rebuilt {
            target.reflection_reported = false;
            target.reflection_frame_count = 0;
        }
        self.report_traced_buffers(target, size);
        Some(buffer)
    }

    /// Reports how many pixels the reflection pass lit, once per state of the
    /// switch.
    fn report_reflection_evidence(&mut self, target: &mut SurfaceTarget) {
        if target.reflection_reported || target.reflection_frame_count < 4 {
            return;
        }
        let surface = target.id.0;
        let Some(colour) = target.reflection_colour.as_ref() else {
            return;
        };
        target.reflection_reported = true;
        let byte_count = colour.byte_count(REFLECTION_BYTES_PER_PIXEL);
        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("reflection_colour_evidence"),
            size: byte_count,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("reflection evidence"),
            });
        encoder.copy_buffer_to_buffer(&colour.buffer, 0, &staging, 0, byte_count);
        self.queue.submit(std::iter::once(encoder.finish()));
        let slice = staging.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        let _ = self.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: None,
        });
        let Ok(readback_bytes) = slice.get_mapped_range() else {
            return;
        };
        // The second word's high half says whether the ray reached geometry,
        // so a picture with no reflections in it is distinguishable from one
        // whose rays all left the scene.
        let reflection_values: &[[u32; 2]] = bytemuck::cast_slice(&readback_bytes);
        let lit = reflection_values
            .iter()
            .filter(|value| f16_bits_to_f32((value[1] >> 16) as u16) >= 0.5)
            .count();
        info!(
            target: telemetry_target::RENDERING,
            lit, pixels = reflection_values.len(), surface, "ray traced reflections"
        );
    }

    /// Records one surface's reflection dispatch, when the frame asked for
    /// ray-traced reflections and this build can trace them.
    ///
    /// A frame that did not ask, a build without the feature, or a device that
    /// cannot trace leaves the surface's lit shaders on the stand-in, the
    /// shading the renderer draws when it traces no rays.
    fn trace_surface_reflections(&mut self, target: &mut SurfaceTarget, draw: &SurfaceDraw<'_>) {
        let Some(buffer) = self.prepare_reflection_colour(target, draw) else {
            // The switch is off: the lit shaders blend no reflection in.
            let SharedGpuState {
                device,
                queue,
                renderer_resource_storage,
                ..
            } = self;
            if let Some(camera) = renderer_resource_storage
                .cameras
                .get_mut(draw.camera_handle)
            {
                camera.bind_role(device, queue, Role::ReflectionColour, None, (0, 0));
            }
            return;
        };
        #[cfg(all(feature = "ray_tracing", not(target_arch = "wasm32")))]
        {
            let SharedGpuState {
                ray_tracing,
                device,
                queue,
                renderer_resource_storage,
                provider_host,
                texel_buffers,
                ..
            } = self;
            let Some(scene) = ray_tracing.as_mut() else {
                target.reflection_colour = None;
                return;
            };
            let Some(camera) = renderer_resource_storage.cameras.get(draw.camera_handle) else {
                return;
            };
            let size = (draw.size.0.max(1), draw.size.1.max(1));
            let Some((gbuffer_geometry, gbuffer_surface)) = primary_gbuffer_buffers(target) else {
                target.reflection_colour = None;
                return;
            };
            let view = target.trace_view(camera, size);
            let surface = target.id.0;
            // The same rule as the shadow pass: wgpu refuses to mix its own
            // recording with raw recording in one encoder, so the dispatch
            // records into an encoder of its own and the host submits it with
            // the frame.
            let mut reflection_encoder =
                device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("reflection pass"),
                });
            // The sky the reflected rays see when they leave the scene: the
            // panorama the frame names, with the appearance the sky pass draws
            // it with. A frame with no sky leaves the dispatch on its flat
            // colour.
            let sky = draw.frame.sky.and_then(|view| {
                texel_buffers.get(&view.texture.0).map(|panorama| {
                    crate::ray_tracing::acceleration::SkySample {
                        panorama,
                        exposure: view.exposure,
                        tint: view.tint,
                        rotation_degrees: view.rotation_degrees,
                        irradiance: view.irradiance,
                    }
                })
            });
            let reflection_trace_outcome = scene.trace_reflections(
                &mut reflection_encoder,
                surface,
                &buffer,
                size,
                &gbuffer_geometry,
                &gbuffer_surface,
                &view,
                sky,
            );
            match reflection_trace_outcome {
                Ok(()) => {
                    provider_host.record_provider_commands(reflection_encoder);
                }
                Err(error) => {
                    if !target.reflection_reported {
                        target.reflection_reported = true;
                        pill_core::warn!(
                            target: telemetry_target::RENDERING,
                            "ray traced reflections are off: {error}"
                        );
                    }
                    target.reflection_colour = None;
                    if let Some(camera) = renderer_resource_storage
                        .cameras
                        .get_mut(draw.camera_handle)
                    {
                        camera.bind_role(device, queue, Role::ReflectionColour, None, (0, 0));
                    }
                    return;
                }
            }
            // The lit pass reads the accumulated history buffer, which the
            // temporal pass writes after the raw dispatch and binds.
        }
        #[cfg(not(all(feature = "ray_tracing", not(target_arch = "wasm32"))))]
        {
            let _ = buffer;
        }
        // The evidence line is read back from colours the GPU has finished
        // writing: a few frames have to pass after the switch before the count
        // describes whole dispatches rather than the one in flight.
        target.reflection_frame_count = target.reflection_frame_count.saturating_add(1);
        self.report_reflection_evidence(target);
    }

    /// Reports the frame's indirect lighting switch, once per change, and says
    /// why the pass cannot run when the frame asked for it.
    ///
    /// The change is logged before anything is traced, so an automated run that
    /// switches the pass off gets a line proving the toggle took effect even
    /// when the machine cannot trace. The count itself comes from
    /// [`Self::report_indirect_evidence`].
    fn report_indirect_switch(&mut self, target: &mut SurfaceTarget, draw: &SurfaceDraw<'_>) {
        let wanted = draw.frame.provider_toggles.resolves(
            pill_renderer_api::providers::Role::IndirectDiffuse.name(),
            true,
        );
        let running = self.provider_host.runs(crate::ray_tracing::PROVIDER_NAME);
        let requested = wanted && running;
        if requested != target.indirect_traced {
            if requested {
                target.history_switch_pending = true;
            }
            target.indirect_traced = requested;
            target.indirect_reported = false;
            let surface = target.id.0;
            info!(
                target: telemetry_target::RENDERING,
                enabled = requested,
                surface,
                "ray traced indirect lighting switch"
            );
        }
        if !wanted || running || target.indirect_reported {
            return;
        }
        // The game asked for traced indirect light and the provider is not
        // running: say why once, so a scene left on the analytic ambient is not
        // a mystery. A pass that fails after the provider started reports that
        // itself, in `trace_surface_indirect`.
        target.indirect_reported = true;
        let reason = self
            .provider_host
            .startup_decision(crate::ray_tracing::PROVIDER_NAME)
            .and_then(|decision| decision.reason())
            .unwrap_or("the ray tracing provider did not run")
            .to_owned();
        pill_core::warn!(
            target: telemetry_target::RENDERING,
            "ray traced indirect lighting is off: {reason}"
        );
    }

    /// Makes this surface's packed indirect role buffer match the frame: one
    /// `uint2` per surface pixel while the pass runs, and none while it does
    /// not. The direct dispatch writes the raw packed value into it, the
    /// temporal pass reads it, and the spatial filter writes the denoised value
    /// back; both the indirect and occlusion roles bind it.
    ///
    /// Returns the buffer to trace into, or `None` when the frame asked for no
    /// traced indirect light.
    fn prepare_indirect_buffers(
        &self,
        target: &mut SurfaceTarget,
        draw: &SurfaceDraw<'_>,
    ) -> Option<wgpu::Buffer> {
        if !draw.frame.provider_toggles.resolves(
            pill_renderer_api::providers::Role::IndirectDiffuse.name(),
            true,
        ) || !self.provider_host.runs(crate::ray_tracing::PROVIDER_NAME)
        {
            target.indirect_diffuse = None;
            target.indirect_frame_count = 0;
            return None;
        }
        let size = (draw.size.0.max(1), draw.size.1.max(1));
        let (buffer, rebuilt) = SurfaceBuffer::prepare(
            &self.device,
            &self.queue,
            &mut target.indirect_diffuse,
            size,
            INDIRECT_DIFFUSE_BYTES_PER_PIXEL,
            "indirect_diffuse",
        );
        if rebuilt {
            target.indirect_reported = false;
            target.indirect_frame_count = 0;
        }
        self.report_traced_buffers(target, size);
        Some(buffer)
    }

    /// Reports how many pixels the indirect pass traced and how many it found
    /// occluded, once per state of the switch.
    fn report_indirect_evidence(&mut self, target: &mut SurfaceTarget) {
        if target.indirect_reported || target.indirect_frame_count < 4 {
            return;
        }
        let surface = target.id.0;
        let Some(indirect) = target.indirect_diffuse.as_ref() else {
            return;
        };
        let Some(gbuffer) = target.gbuffer_surface.as_ref() else {
            return;
        };
        target.indirect_reported = true;
        let indirect_byte_count = indirect.byte_count(INDIRECT_DIFFUSE_BYTES_PER_PIXEL);
        let gbuffer_byte_count = gbuffer.byte_count(GBUFFER_SURFACE_BYTES_FOR_EVIDENCE);
        let indirect_staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("indirect_evidence"),
            size: indirect_byte_count,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let gbuffer_staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("indirect_gbuffer_evidence"),
            size: gbuffer_byte_count,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("indirect evidence"),
            });
        encoder.copy_buffer_to_buffer(
            &indirect.buffer,
            0,
            &indirect_staging,
            0,
            indirect_byte_count,
        );
        encoder.copy_buffer_to_buffer(&gbuffer.buffer, 0, &gbuffer_staging, 0, gbuffer_byte_count);
        self.queue.submit(std::iter::once(encoder.finish()));
        let indirect_slice = indirect_staging.slice(..);
        let gbuffer_slice = gbuffer_staging.slice(..);
        indirect_slice.map_async(wgpu::MapMode::Read, |_| {});
        gbuffer_slice.map_async(wgpu::MapMode::Read, |_| {});
        let _ = self.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: None,
        });
        let (Ok(indirect_readback), Ok(gbuffer_readback)) = (
            indirect_slice.get_mapped_range(),
            gbuffer_slice.get_mapped_range(),
        ) else {
            return;
        };
        // A pixel is traced when its primary G-buffer distance is not negative.
        // The packed visibility (the high half of the second word) below one
        // was occluded by geometry.
        let indirect_values: &[[u32; 2]] = bytemuck::cast_slice(&indirect_readback);
        let surface_values: &[[u32; 4]] = bytemuck::cast_slice(&gbuffer_readback);
        let traced = surface_values
            .iter()
            .filter(|pixel| f32::from_bits(pixel[0]) >= 0.0)
            .count();
        let occluded = indirect_values
            .iter()
            .filter(|pixel| f16_bits_to_f32((pixel[1] >> 16) as u16) < 0.999)
            .count();
        info!(
            target: telemetry_target::RENDERING,
            traced,
            occluded,
            pixels = indirect_values.len(),
            surface,
            "ray traced indirect lighting"
        );
    }

    /// Records one surface's indirect lighting dispatch, when the frame asked
    /// for traced indirect light and this build can trace it.
    ///
    /// A frame that did not ask, a build without the feature, or a device that
    /// cannot trace leaves the surface's lit shaders on the stand-ins, the
    /// analytic shading the renderer draws when it traces no rays.
    fn trace_surface_indirect(&mut self, target: &mut SurfaceTarget, draw: &SurfaceDraw<'_>) {
        let Some(indirect) = self.prepare_indirect_buffers(target, draw) else {
            // The switch is off: the lit shaders read the stand-ins, so the
            // surface keeps its analytic ambient.
            let SharedGpuState {
                device,
                queue,
                renderer_resource_storage,
                ..
            } = self;
            if let Some(camera) = renderer_resource_storage
                .cameras
                .get_mut(draw.camera_handle)
            {
                camera.bind_role(device, queue, Role::IndirectDiffuse, None, (0, 0));
                camera.bind_role(device, queue, Role::AmbientOcclusion, None, (0, 0));
            }
            return;
        };
        #[cfg(all(feature = "ray_tracing", not(target_arch = "wasm32")))]
        {
            let SharedGpuState {
                ray_tracing,
                device,
                queue,
                renderer_resource_storage,
                provider_host,
                texel_buffers,
                ..
            } = self;
            let Some(scene) = ray_tracing.as_mut() else {
                target.indirect_diffuse = None;
                return;
            };
            let Some(camera) = renderer_resource_storage.cameras.get(draw.camera_handle) else {
                return;
            };
            let size = (draw.size.0.max(1), draw.size.1.max(1));
            let Some((gbuffer_geometry, gbuffer_surface)) = primary_gbuffer_buffers(target) else {
                target.indirect_diffuse = None;
                return;
            };
            let view = target.trace_view(camera, size);
            let surface = target.id.0;
            // The same rule as the shadow and reflection passes: wgpu refuses
            // to mix its own recording with raw recording in one encoder, so
            // the dispatch records into an encoder of its own and the host
            // submits it with the frame.
            let mut indirect_encoder =
                device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("indirect pass"),
                });
            let sky = draw.frame.sky.and_then(|view| {
                texel_buffers.get(&view.texture.0).map(|panorama| {
                    crate::ray_tracing::acceleration::SkySample {
                        panorama,
                        exposure: view.exposure,
                        tint: view.tint,
                        rotation_degrees: view.rotation_degrees,
                        irradiance: view.irradiance,
                    }
                })
            });
            let indirect_trace_outcome = scene.trace_indirect(
                &mut indirect_encoder,
                surface,
                &indirect,
                &indirect,
                size,
                &gbuffer_geometry,
                &gbuffer_surface,
                &view,
                sky,
            );
            match indirect_trace_outcome {
                Ok(()) => {
                    provider_host.record_provider_commands(indirect_encoder);
                }
                Err(error) => {
                    if !target.indirect_reported {
                        target.indirect_reported = true;
                        pill_core::warn!(
                            target: telemetry_target::RENDERING,
                            "ray traced indirect lighting is off: {error}"
                        );
                    }
                    target.indirect_diffuse = None;
                    if let Some(camera) = renderer_resource_storage
                        .cameras
                        .get_mut(draw.camera_handle)
                    {
                        camera.bind_role(device, queue, Role::IndirectDiffuse, None, (0, 0));
                        camera.bind_role(device, queue, Role::AmbientOcclusion, None, (0, 0));
                    }
                    return;
                }
            }
            // Both roles read the same packed buffer: the indirect dispatch
            // writes it raw, the temporal pass reads it, and the spatial filter
            // writes the denoised value back before the lit pass.
            if let Some(role_indirect) = target.indirect_diffuse.as_ref() {
                if let Some(camera) = renderer_resource_storage
                    .cameras
                    .get_mut(draw.camera_handle)
                {
                    camera.bind_role(
                        device,
                        queue,
                        Role::IndirectDiffuse,
                        Some(&role_indirect.buffer),
                        size,
                    );
                    camera.bind_role(
                        device,
                        queue,
                        Role::AmbientOcclusion,
                        Some(&role_indirect.buffer),
                        size,
                    );
                }
            }
        }
        #[cfg(not(all(feature = "ray_tracing", not(target_arch = "wasm32"))))]
        {
            let _ = &indirect;
        }
        // The evidence line is read back from buffers the GPU has finished
        // writing: a few frames have to pass after the switch before the count
        // describes whole dispatches rather than the one in flight.
        target.indirect_frame_count = target.indirect_frame_count.saturating_add(1);
        self.report_indirect_evidence(target);
    }

    /// Prepares the surface's G-buffer buffers when any traced role runs, and
    /// reports the surface's total traced-buffer allocation.
    fn prepare_primary_buffers(
        &mut self,
        target: &mut SurfaceTarget,
        draw: &SurfaceDraw<'_>,
    ) -> Option<(wgpu::Buffer, wgpu::Buffer, wgpu::Buffer, (u32, u32))> {
        let any_role = draw.frame.provider_toggles.resolves(
            pill_renderer_api::providers::Role::ShadowVisibility.name(),
            true,
        ) || draw.frame.provider_toggles.resolves(
            pill_renderer_api::providers::Role::ReflectionColour.name(),
            true,
        ) || draw.frame.provider_toggles.resolves(
            pill_renderer_api::providers::Role::IndirectDiffuse.name(),
            true,
        ) || draw.frame.provider_toggles.resolves(
            pill_renderer_api::providers::Role::AmbientOcclusion.name(),
            true,
        );
        if !any_role || !self.provider_host.runs(crate::ray_tracing::PROVIDER_NAME) {
            target.gbuffer_geometry = None;
            target.gbuffer_surface = None;
            target.gbuffer_previous = [None, None];
            target.primary_frame_count = 0;
            target.primary_last_line = None;
            target.traced_buffers_line = None;
            return None;
        }
        let size = (draw.size.0.max(1), draw.size.1.max(1));
        #[cfg(all(feature = "ray_tracing", not(target_arch = "wasm32")))]
        let (
            geometry,
            surface_buffer,
            previous_0,
            previous_1,
            geometry_rebuilt,
            surface_rebuilt,
            previous_0_rebuilt,
            previous_1_rebuilt,
        ) = {
            use crate::ray_tracing::gbuffer::{
                GBUFFER_GEOMETRY_BYTES_PER_PIXEL, GBUFFER_PREVIOUS_BYTES_PER_PIXEL,
                GBUFFER_SURFACE_BYTES_PER_PIXEL,
            };
            let (geometry, geometry_rebuilt) = SurfaceBuffer::prepare(
                &self.device,
                &self.queue,
                &mut target.gbuffer_geometry,
                size,
                GBUFFER_GEOMETRY_BYTES_PER_PIXEL,
                "gbuffer_geometry",
            );
            let (surface_buffer, surface_rebuilt) = SurfaceBuffer::prepare(
                &self.device,
                &self.queue,
                &mut target.gbuffer_surface,
                size,
                GBUFFER_SURFACE_BYTES_PER_PIXEL,
                "gbuffer_surface",
            );
            let (previous_0, previous_0_rebuilt) = SurfaceBuffer::prepare(
                &self.device,
                &self.queue,
                &mut target.gbuffer_previous[0],
                size,
                GBUFFER_PREVIOUS_BYTES_PER_PIXEL,
                "gbuffer_previous_0",
            );
            let (previous_1, previous_1_rebuilt) = SurfaceBuffer::prepare(
                &self.device,
                &self.queue,
                &mut target.gbuffer_previous[1],
                size,
                GBUFFER_PREVIOUS_BYTES_PER_PIXEL,
                "gbuffer_previous_1",
            );
            (
                geometry,
                surface_buffer,
                previous_0,
                previous_1,
                geometry_rebuilt,
                surface_rebuilt,
                previous_0_rebuilt,
                previous_1_rebuilt,
            )
        };
        #[cfg(not(all(feature = "ray_tracing", not(target_arch = "wasm32"))))]
        let _ = (&size, &self.device, &self.queue);
        #[cfg(all(feature = "ray_tracing", not(target_arch = "wasm32")))]
        {
            if geometry_rebuilt || surface_rebuilt || previous_0_rebuilt || previous_1_rebuilt {
                target.primary_frame_count = 0;
                target.primary_last_line = None;
                target.has_previous_view = false;
            }
            self.report_traced_buffers(target, size);
            let previous = if target.gbuffer_previous_index == 0 {
                previous_0
            } else {
                previous_1
            };
            return Some((geometry, surface_buffer, previous, size));
        }
        #[cfg(not(all(feature = "ray_tracing", not(target_arch = "wasm32"))))]
        {
            let _ = target;
            None
        }
    }

    /// Logs the surface's traced-buffer total when it changes, against the
    /// named budget.
    fn report_traced_buffers(&self, target: &mut SurfaceTarget, size: (u32, u32)) {
        #[cfg(all(feature = "ray_tracing", not(target_arch = "wasm32")))]
        {
            use crate::ray_tracing::gbuffer::{
                GBUFFER_GEOMETRY_BYTES_PER_PIXEL, GBUFFER_PREVIOUS_BYTES_PER_PIXEL,
                GBUFFER_SURFACE_BYTES_PER_PIXEL, TRACED_BUFFER_BUDGET_BYTES_PER_PIXEL,
            };
            use crate::ray_tracing::temporal::HISTORY_BYTES_PER_PIXEL;
            let mut bytes_per_pixel = GBUFFER_GEOMETRY_BYTES_PER_PIXEL
                + GBUFFER_SURFACE_BYTES_PER_PIXEL
                + GBUFFER_PREVIOUS_BYTES_PER_PIXEL * 2;
            if target.shadow_mask.is_some() {
                bytes_per_pixel += SHADOW_BYTES_PER_PIXEL;
            }
            if target.reflection_colour.is_some() {
                bytes_per_pixel += REFLECTION_BYTES_PER_PIXEL;
            }
            if target.indirect_diffuse.is_some() {
                bytes_per_pixel += INDIRECT_DIFFUSE_BYTES_PER_PIXEL;
            }
            if target.temporal_size.is_some() {
                bytes_per_pixel += HISTORY_BYTES_PER_PIXEL;
            }
            let bytes = u64::from(size.0) * u64::from(size.1) * bytes_per_pixel;
            let signature = format!("{bytes_per_pixel}:{bytes}");
            if target.traced_buffers_line.as_deref() == Some(signature.as_str()) {
                return;
            }
            target.traced_buffers_line = Some(signature);
            let surface = target.id.0;
            pill_core::info!(
                target: telemetry_target::RENDERING,
                surface,
                bytes_per_pixel,
                bytes,
                budget = TRACED_BUFFER_BUDGET_BYTES_PER_PIXEL,
                "traced buffers"
            );
        }
        #[cfg(not(all(feature = "ray_tracing", not(target_arch = "wasm32"))))]
        let _ = (target, size, &self.device);
    }

    /// Reads the G-buffer back and logs how many pixels hit, moved and are
    /// fresh, on the first frame and then on a cadence, whenever the counts
    /// change.
    #[cfg(all(feature = "ray_tracing", not(target_arch = "wasm32")))]
    fn report_primary_evidence(&self, target: &mut SurfaceTarget) {
        // The readback sees the buffer the previously submitted frame filled:
        // frame 1 is read on frame 2, and the rest on a cadence.
        let frame_count = target.primary_frame_count;
        if frame_count != 2 && frame_count % 30 != 0 {
            return;
        }
        let Some(surface) = target.gbuffer_surface.as_ref() else {
            return;
        };
        let byte_count =
            surface.byte_count(crate::ray_tracing::gbuffer::GBUFFER_SURFACE_BYTES_PER_PIXEL);
        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gbuffer evidence"),
            size: byte_count,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("gbuffer evidence"),
            });
        encoder.copy_buffer_to_buffer(&surface.buffer, 0, &staging, 0, byte_count);
        self.queue.submit(std::iter::once(encoder.finish()));
        let slice = staging.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        let _ = self.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: None,
        });
        let Ok(readback_bytes) = slice.get_mapped_range() else {
            return;
        };
        let words: &[u32] = bytemuck::cast_slice(&readback_bytes);
        let mut hits = 0usize;
        let mut moving = 0usize;
        let mut fresh = 0usize;
        for pixel in words.chunks_exact(4) {
            let distance = f32::from_bits(pixel[0]);
            if distance >= 0.0 {
                hits += 1;
            }
            let motion = pixel[3];
            if motion == crate::ray_tracing::gbuffer::NO_HISTORY_MOTION_BITS {
                fresh += 1;
            } else {
                let (motion_x, motion_y) = crate::ray_tracing::gbuffer::unpack_half_pair(motion);
                if (motion_x.abs() >= 0.05 || motion_y.abs() >= 0.05)
                    && motion_x.is_finite()
                    && motion_y.is_finite()
                {
                    moving += 1;
                }
            }
        }
        let line = format!("hits={hits} moving={moving} fresh={fresh}");
        if target.primary_last_line.as_deref() == Some(line.as_str()) {
            return;
        }
        target.primary_last_line = Some(line);
        let surface_id = target.id.0;
        pill_core::info!(
            target: telemetry_target::RENDERING,
            surface = surface_id,
            hits,
            moving,
            fresh,
            "traced primary"
        );
    }

    /// Records the temporal accumulation for this surface's shadows and
    /// indirect light, and logs any history reset.
    #[cfg(all(feature = "ray_tracing", not(target_arch = "wasm32")))]
    fn record_temporal_pass(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        target: &mut SurfaceTarget,
        draw: &SurfaceDraw<'_>,
    ) {
        use crate::ray_tracing::temporal::{
            is_camera_cut, light_block_changed, winning_reset, CameraCutState, CameraProjection,
            ResetFlags,
        };
        use crate::ray_tracing::temporal_pass::{
            TemporalParams, TemporalPipelines, RESET_MODE_FULL, RESET_MODE_NONE, RESET_MODE_RELIGHT,
        };

        if !target.shadow_traced && !target.indirect_traced && !target.reflection_traced {
            return;
        }
        let size = (draw.size.0.max(1), draw.size.1.max(1));
        if target.temporal_size != Some(size) {
            if target.temporal_size.is_some() {
                target.history_resize_pending = true;
            } else {
                target.history_start_pending = true;
            }
            let device = &self.device;
            let queue = &self.queue;
            if target.temporal_params.is_none() {
                target.temporal_params = Some(TemporalPipelines::create_params_buffer(device));
            }
            let mut prepare_pair = |pair: &mut [Option<SurfaceBuffer>; 2],
                                    bytes_per_pixel: u64,
                                    first_label: &'static str,
                                    second_label: &'static str| {
                SurfaceBuffer::prepare(
                    device,
                    queue,
                    &mut pair[0],
                    size,
                    bytes_per_pixel,
                    first_label,
                );
                SurfaceBuffer::prepare(
                    device,
                    queue,
                    &mut pair[1],
                    size,
                    bytes_per_pixel,
                    second_label,
                );
            };
            prepare_pair(
                &mut target.shadow_history,
                8,
                "shadow_history_0",
                "shadow_history_1",
            );
            prepare_pair(
                &mut target.indirect_history,
                8,
                "indirect_history_0",
                "indirect_history_1",
            );
            prepare_pair(
                &mut target.reflection_history,
                8,
                "reflection_history_0",
                "reflection_history_1",
            );
            prepare_pair(
                &mut target.history_lengths,
                4,
                "history_lengths_0",
                "history_lengths_1",
            );
            self.report_traced_buffers(target, size);
            target.history_index = 0;
            target.temporal_size = Some(size);
        }

        // Step 1: Which reset conditions apply this frame, and which one wins.
        let mut flags = ResetFlags {
            start: target.history_start_pending,
            resize: target.history_resize_pending,
            switch: target.history_switch_pending,
            ..Default::default()
        };
        target.history_start_pending = false;
        target.history_resize_pending = false;
        target.history_switch_pending = false;
        if let Some(previous_epoch) = target.previous_restore_epoch {
            if previous_epoch != draw.frame.restore_epoch {
                flags.restore = true;
            }
        }
        target.previous_restore_epoch = Some(draw.frame.restore_epoch);
        if let Some(previous_lights) = target.previous_light_block {
            if light_block_changed(&previous_lights, &draw.frame.lights) {
                flags.relight = true;
            }
        }
        target.previous_light_block = Some(draw.frame.lights);
        let camera_state = self
            .renderer_resource_storage
            .cameras
            .get(draw.camera_handle)
            .map(|camera| {
                let inverse = camera
                    .parameters_data
                    .inverse_view_projection_matrix
                    .to_cols_array_2d();
                let transform_point = |point: [f32; 4]| -> [f32; 4] {
                    let mut out = [0.0f32; 4];
                    for row in 0..4 {
                        for column in 0..4 {
                            out[row] += inverse[column][row] * point[column];
                        }
                    }
                    out
                };
                let near = transform_point([0.0, 0.0, 0.0, 1.0]);
                let far = transform_point([0.0, 0.0, 1.0, 1.0]);
                let near_w = if near[3].abs() < 1e-6 { 1.0 } else { near[3] };
                let far_w = if far[3].abs() < 1e-6 { 1.0 } else { far[3] };
                let direction = [
                    far[0] / far_w - near[0] / near_w,
                    far[1] / far_w - near[1] / near_w,
                    far[2] / far_w - near[2] / near_w,
                ];
                let length = (direction[0] * direction[0]
                    + direction[1] * direction[1]
                    + direction[2] * direction[2])
                    .sqrt()
                    .max(1e-6);
                let position = camera.parameters_data.camera_position.to_array();
                CameraCutState {
                    position: [position[0], position[1], position[2]],
                    forward: [
                        direction[0] / length,
                        direction[1] / length,
                        direction[2] / length,
                    ],
                    projection: if draw.camera_component.orthographic {
                        CameraProjection::Orthographic
                    } else {
                        CameraProjection::Perspective
                    },
                    vertical_fov_degrees: draw.camera_component.vertical_fov,
                    view_distance: draw.camera_component.far,
                }
            });
        if let Some(current_camera) = camera_state {
            if let Some(previous_camera) = target.previous_camera_cut {
                if is_camera_cut(&previous_camera, &current_camera) {
                    flags.cut = true;
                }
            }
            target.previous_camera_cut = Some(current_camera);
        }
        let reason = winning_reset(flags);
        if let Some(reason) = reason {
            let surface = target.id.0;
            pill_core::info!(
                target: telemetry_target::RENDERING,
                surface,
                reset = reason.as_str(),
                "traced history"
            );
        }
        let reset_mode = match reason.map(|reason| reason.is_partial()) {
            Some(true) => RESET_MODE_RELIGHT,
            Some(false) => RESET_MODE_FULL,
            None => RESET_MODE_NONE,
        };
        let Some(params_buffer) = target.temporal_params.as_ref() else {
            return;
        };
        let casting = crate::ray_tracing::trace_pipeline::casting_lights(&draw.frame.lights);
        let traced_mask = crate::ray_tracing::trace_pipeline::lights_traced_this_frame(
            casting.mask,
            draw.frame.ray_tracing_settings.shadow_lights_per_frame,
            draw.frame.sequence as u32,
        );
        let params = TemporalParams::new(
            size,
            draw.frame.ray_tracing_settings.temporal_feedback,
            reset_mode,
        )
        .with_shadow_lights(traced_mask, casting.mask)
        .with_denoise_radius(draw.frame.ray_tracing_settings.denoise_radius);
        self.queue
            .write_buffer(params_buffer, 0, bytemuck::bytes_of(&params));

        let previous_index = target.history_index;
        let next_index = 1 - previous_index;
        let Some((gbuffer_geometry, gbuffer_surface)) = primary_gbuffer_buffers(target) else {
            return;
        };
        let previous_gbuffer = target.gbuffer_previous[target.gbuffer_previous_index]
            .as_ref()
            .map(|buffer| buffer.buffer.clone());
        let Some(previous_gbuffer) = previous_gbuffer else {
            return;
        };
        let Some(lengths_prev) = target.history_lengths[previous_index]
            .as_ref()
            .map(|buffer| buffer.buffer.clone())
        else {
            return;
        };
        let Some(lengths_out) = target.history_lengths[next_index]
            .as_ref()
            .map(|buffer| buffer.buffer.clone())
        else {
            return;
        };
        let shadow_current = target
            .shadow_mask
            .as_ref()
            .map(|buffer| buffer.buffer.clone());
        let shadow_history_prev = target.shadow_history[previous_index]
            .as_ref()
            .map(|buffer| buffer.buffer.clone());
        let shadow_history_out = target.shadow_history[next_index]
            .as_ref()
            .map(|buffer| buffer.buffer.clone());
        let indirect_raw = target
            .indirect_diffuse
            .as_ref()
            .map(|buffer| buffer.buffer.clone());
        let indirect_history_prev = target.indirect_history[previous_index]
            .as_ref()
            .map(|buffer| buffer.buffer.clone());
        let indirect_history_out = target.indirect_history[next_index]
            .as_ref()
            .map(|buffer| buffer.buffer.clone());
        let reflection_raw = target
            .reflection_colour
            .as_ref()
            .map(|buffer| buffer.buffer.clone());
        let reflection_history_prev = target.reflection_history[previous_index]
            .as_ref()
            .map(|buffer| buffer.buffer.clone());
        let reflection_history_out = target.reflection_history[next_index]
            .as_ref()
            .map(|buffer| buffer.buffer.clone());

        if self.temporal_pipelines.is_none() {
            match TemporalPipelines::new(&self.device) {
                Ok(pipelines) => self.temporal_pipelines = Some(pipelines),
                Err(error) => {
                    pill_core::warn!(
                        target: telemetry_target::RENDERING,
                        "the temporal pass is off: {error}"
                    );
                    return;
                }
            }
        }
        let Some(pipelines) = self.temporal_pipelines.as_ref() else {
            return;
        };
        let device = &self.device;
        if let (Some(shadow_current), Some(shadow_history_prev), Some(shadow_history_out)) = (
            shadow_current,
            shadow_history_prev.clone(),
            shadow_history_out.clone(),
        ) {
            let bind_group = pipelines.shadow_bind_group(
                device,
                params_buffer,
                &gbuffer_geometry,
                &gbuffer_surface,
                &previous_gbuffer,
                &lengths_prev,
                &lengths_out,
                &shadow_current,
                &shadow_history_prev,
                &shadow_history_out,
            );
            pipelines.record_shadow(encoder, &bind_group, size);
            let spatial_bind_group = pipelines.spatial_shadow_bind_group(
                device,
                params_buffer,
                &gbuffer_geometry,
                &gbuffer_surface,
                &shadow_history_out,
                &shadow_current,
                &lengths_out,
            );
            pipelines.record_spatial_shadow(encoder, &spatial_bind_group, size);
        }
        if let (Some(raw_indirect), Some(history_prev), Some(history_out)) =
            (indirect_raw, indirect_history_prev, indirect_history_out)
        {
            let bind_group = pipelines.indirect_bind_group(
                device,
                params_buffer,
                &gbuffer_geometry,
                &gbuffer_surface,
                &previous_gbuffer,
                &lengths_prev,
                &lengths_out,
                &raw_indirect,
                &history_prev,
                &history_out,
            );
            pipelines.record_indirect(encoder, &bind_group, size);
            let spatial_bind_group = pipelines.spatial_indirect_bind_group(
                device,
                params_buffer,
                &gbuffer_geometry,
                &gbuffer_surface,
                &history_out,
                &raw_indirect,
                &lengths_out,
            );
            pipelines.record_spatial_indirect(encoder, &spatial_bind_group, size);
        }
        let mut role_reflection = None;
        if let (Some(raw_reflection), Some(history_prev), Some(history_out)) = (
            reflection_raw,
            reflection_history_prev,
            reflection_history_out,
        ) {
            let bind_group = pipelines.reflection_bind_group(
                device,
                params_buffer,
                &gbuffer_geometry,
                &gbuffer_surface,
                &previous_gbuffer,
                &lengths_prev,
                &lengths_out,
                &raw_reflection,
                &history_prev,
                &history_out,
            );
            pipelines.record_reflection(encoder, &bind_group, size);
            role_reflection = Some(history_out);
        }
        if let Some(history_out) = role_reflection {
            let SharedGpuState {
                device,
                queue,
                renderer_resource_storage,
                ..
            } = self;
            if let Some(camera) = renderer_resource_storage
                .cameras
                .get_mut(draw.camera_handle)
            {
                camera.bind_role(
                    device,
                    queue,
                    Role::ReflectionColour,
                    Some(&history_out),
                    size,
                );
            }
        }
        target.history_index = next_index;
    }

    /// Does nothing in a build without the ray tracing feature.
    #[cfg(not(all(feature = "ray_tracing", not(target_arch = "wasm32"))))]
    fn record_temporal_pass(
        &mut self,
        _encoder: &mut wgpu::CommandEncoder,
        _target: &mut SurfaceTarget,
        _draw: &SurfaceDraw<'_>,
    ) {
    }

    /// Records one surface's primary G-buffer dispatch and remembers the view
    /// it drew with.
    fn trace_surface_primary(&mut self, target: &mut SurfaceTarget, draw: &SurfaceDraw<'_>) {
        let Some((geometry, surface_buffer, previous, size)) =
            self.prepare_primary_buffers(target, draw)
        else {
            return;
        };
        #[cfg(all(feature = "ray_tracing", not(target_arch = "wasm32")))]
        {
            let SharedGpuState {
                ray_tracing,
                device,
                renderer_resource_storage,
                provider_host,
                ..
            } = self;
            let Some(scene) = ray_tracing.as_mut() else {
                target.gbuffer_geometry = None;
                target.gbuffer_surface = None;
                return;
            };
            let Some(camera) = renderer_resource_storage.cameras.get(draw.camera_handle) else {
                return;
            };
            let view = target.trace_view(camera, size);
            let mut primary_encoder =
                device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("primary pass"),
                });
            let outcome = scene.trace_primary(
                &mut primary_encoder,
                target.id.0,
                &geometry,
                &surface_buffer,
                &previous,
                &view,
            );
            match outcome {
                Ok(()) => {
                    provider_host.record_provider_commands(primary_encoder);
                }
                Err(error) => {
                    if target.primary_frame_count == 0 {
                        pill_core::warn!(
                            target: telemetry_target::RENDERING,
                            "the traced primary pass is off: {error}"
                        );
                    }
                    target.gbuffer_geometry = None;
                    target.gbuffer_surface = None;
                    return;
                }
            }
            target.remember_view(camera);
            target.gbuffer_previous_index = 1 - target.gbuffer_previous_index;
            target.primary_frame_count = target.primary_frame_count.saturating_add(1);
            self.report_primary_evidence(target);
        }
        #[cfg(not(all(feature = "ray_tracing", not(target_arch = "wasm32"))))]
        {
            let _ = (geometry, surface_buffer, previous, size, target);
        }
    }

    /// Records one surface's shadow dispatch and points its lit shaders at the
    /// mask, when the frame asked for ray-traced shadows and this build can
    /// trace them.
    ///
    /// A frame that did not ask, a build without the feature, or a device that
    /// cannot trace leaves the surface's camera bound to the stand-in, the
    /// shading the renderer draws when it traces no rays.
    fn trace_surface_shadows(&mut self, target: &mut SurfaceTarget, draw: &SurfaceDraw<'_>) {
        let Some((buffer, size)) = self.prepare_shadow_mask(target, draw) else {
            return;
        };
        #[cfg(all(feature = "ray_tracing", not(target_arch = "wasm32")))]
        {
            let SharedGpuState {
                ray_tracing,
                device,
                queue,
                renderer_resource_storage,
                provider_host,
                ..
            } = self;
            let Some(scene) = ray_tracing.as_mut() else {
                target.shadow_mask = None;
                return;
            };
            // The camera's world-to-clip matrix, inverted, so the ray
            // generation stage can turn a pixel into a world-space ray.
            let Some(camera) = renderer_resource_storage.cameras.get(draw.camera_handle) else {
                return;
            };
            let Some((gbuffer_geometry, gbuffer_surface)) = primary_gbuffer_buffers(target) else {
                target.shadow_mask = None;
                return;
            };
            let view = target.trace_view(camera, size);
            let surface = target.id.0;
            let casting = crate::ray_tracing::trace_pipeline::casting_lights(&draw.frame.lights);
            let light_count = draw.frame.lights.directional_count() as u32;
            if target.shadow_light_count != light_count
                || target.shadow_casting_count != casting.count
                || target.shadow_casting_mask != casting.mask
            {
                target.shadow_light_count = light_count;
                target.shadow_casting_count = casting.count;
                target.shadow_casting_mask = casting.mask;
                target.shadow_reported = false;
                target.shadow_frame_count = 0;
            }
            // wgpu refuses to mix its own recording with raw recording in one
            // encoder, so the dispatch records into an encoder of its own. The
            // frame submits it, at the one submission point the host owns,
            // before the raster passes that read the mask.
            let mut shadow_encoder =
                device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("shadow pass"),
                });
            let shadow_trace_outcome = scene.trace_shadows(
                &mut shadow_encoder,
                surface,
                &buffer,
                &gbuffer_geometry,
                &gbuffer_surface,
                &view,
            );
            match shadow_trace_outcome {
                Ok(()) => {
                    provider_host.record_provider_commands(shadow_encoder);
                }
                Err(error) => {
                    if !target.shadow_reported {
                        target.shadow_reported = true;
                        pill_core::warn!(
                            target: telemetry_target::RENDERING,
                            "ray traced shadows are off: {error}"
                        );
                    }
                    target.shadow_mask = None;
                    return;
                }
            }
            if let Some(camera) = renderer_resource_storage
                .cameras
                .get_mut(draw.camera_handle)
            {
                camera.bind_role(device, queue, Role::ShadowVisibility, Some(&buffer), size);
            }
        }
        #[cfg(not(all(feature = "ray_tracing", not(target_arch = "wasm32"))))]
        {
            let _ = (&buffer, size, target.shadow_casting_mask);
        }
        // The evidence line is read back from a mask the GPU has finished
        // writing: a few frames have to pass after the switch before the count
        // describes whole dispatches rather than the one in flight.
        target.shadow_frame_count = target.shadow_frame_count.saturating_add(1);
        self.report_shadow_evidence(target);
    }

    /// Acquire one surface's image and prepare everything the passes read.
    ///
    /// The device-loss check, the swapchain acquire, the engine parameters, the
    /// camera the surface is drawn through and the profiler's frame all happen
    /// here, so the recording phases only record.
    ///
    /// # Errors
    ///
    /// Returns the error when the device was lost, or when the surface's image
    /// cannot be acquired.
    fn begin_surface_frame<'a>(
        &mut self,
        target: &mut SurfaceTarget,
        frame: &'a RenderFrame,
        camera: &'a CameraComponent,
        transform: &TransformComponent,
        render_queue: &'a [QueuedDraw],
    ) -> Result<Option<SurfaceDraw<'a>>> {
        // Step 1: Refuse the frame when the device was lost. A lost device
        // draws nothing and reports nothing, so the loss the callback latched
        // is the frame path's only chance to say so. Returning it here ends
        // the run with a reason instead of a frozen picture.
        if let Some(detail) = crate::error::device_loss_message() {
            return Err(RendererError::Other { detail });
        }
        // Step 2: Acquire the image and make the view the passes draw into.
        // The surface and the device are borrowed separately, so the surface
        // can reconfigure itself against the device that created it.
        let acquire_zone = pill_core::profile_scope!("renderer: acquire surface");
        let Some(image) = target.surface.acquire(&self.device)? else {
            return Ok(None);
        };
        drop(acquire_zone);
        let size = target.surface.size();
        // Through the sRGB view the pipelines were built for, which is not the
        // texture's own format on a surface without sRGB formats.
        let view = image.texture.create_view(&wgpu::TextureViewDescriptor {
            format: Some(target.surface.render_format()),
            ..Default::default()
        });
        // Step 3: Refresh the parameters and the camera this frame draws with,
        // and open the profiler's frame.
        self.renderer_resource_storage.engine_parameters.update(
            &self.queue,
            frame.fog.density,
            frame.fog.color,
            [size.0, size.1],
            [
                frame.seconds,
                frame.delta_seconds,
                frame.sequence as f32,
                0.0,
            ],
            &frame.lights,
        );
        let viewport = target
            .viewport
            .and_then(|requested_viewport| requested_viewport.clamped_to(size.0, size.1))
            .unwrap_or_else(|| RenderViewport::full(size.0, size.1));
        let camera_handle = target.camera_handle;
        let renderer_camera = self
            .renderer_resource_storage
            .cameras
            .get_mut(camera_handle)
            .ok_or(RendererError::RendererResourceNotFound)?;
        renderer_camera.update(
            &self.queue,
            camera,
            transform,
            viewport.width as f32 / viewport.height as f32,
        );
        // The sky the lit shaders sample along each surface normal: the frame
        // names it, and the texels are the ones the texture upload kept. A frame
        // with no sky, or one whose panorama is not on the GPU yet, binds the
        // stand-in and the shaders keep the flat ambient term.
        let sky = frame.sky.and_then(|view| {
            self.texel_buffers.get(&view.texture.0).map(|panorama| {
                let block = SkyBlock::with_sky_panorama(
                    panorama.texel_size(),
                    view.exposure,
                    view.tint,
                    view.rotation_degrees,
                    view.irradiance,
                );
                (view.texture.0, panorama.texel_buffer(), block)
            })
        });
        renderer_camera.bind_sky(&self.device, &self.queue, sky);
        if let Some(profiler) = &mut self.gpu_profiler {
            profiler.begin_frame(&self.device, &self.queue);
        }
        Ok(Some(SurfaceDraw {
            surface_id: target.id.0,
            image,
            view,
            size,
            viewport,
            camera_handle,
            camera_component: camera,
            frame,
            render_queue,
        }))
    }

    /// Record one pass of the chain into `encoder`.
    ///
    /// A pass whose target or camera is gone records nothing: the chain log
    /// already named the pass that could not be built.
    fn record_pass(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        entry: &PassPlan,
        target: &SurfaceTarget,
        draw: &SurfaceDraw,
    ) {
        let _pass_zone = pill_core::profile_scope!(
            "renderer pass: {}",
            entry.label();
            [("{} draws", entry.draw_count())]
        );
        let Some(color_attachments) = self.pass_color_attachments(entry, target, draw) else {
            return;
        };
        let clear = entry.clears();
        // Whether a GPU timestamp was written before the pass, so the one after
        // it closes a pair.
        let timed = match entry {
            PassPlan::Geometry { .. } => {
                self.record_geometry_pass(encoder, entry, target, draw, &color_attachments, clear)
            }
            PassPlan::Fullscreen { .. } => {
                self.record_fullscreen_pass(encoder, entry, target, draw, &color_attachments, clear)
            }
        };
        if timed {
            write_gpu_timestamp(&mut self.gpu_profiler, encoder, entry.label());
        }
    }

    /// The colour attachments a pass writes, in the order the shader's
    /// `SV_TARGET` list names them.
    ///
    /// `None` when one of them was never created: the pass then draws nothing,
    /// because drawing into the remaining targets would leave a picture the
    /// next pass cannot read.
    fn pass_color_attachments<'a>(
        &self,
        entry: &PassPlan,
        target: &'a SurfaceTarget,
        draw: &'a SurfaceDraw,
    ) -> Option<Vec<Option<wgpu::RenderPassColorAttachment<'a>>>> {
        let (width, height) = draw.size;
        let viewport = draw.viewport;
        let mut views = Vec::with_capacity(entry.outputs().len());
        for output in entry.outputs() {
            match output {
                PassOutput::Surface => views.push(&draw.view),
                PassOutput::Offscreen(name) => {
                    views.push(&target.offscreen_targets.get(*name)?.texture_view);
                }
            }
        }
        // `LoadOp::Clear` ignores the scissor, so an opaque colour here repaints
        // the whole swapchain image whatever the viewport says. When the frame
        // owns only part of the target, that would paint over everything else
        // sharing the window, once per frame. A transparent clear keeps those
        // pixels; it is used only where the surface can carry alpha, because in
        // `Opaque` mode the same clear would come out opaque black.
        let shared_target = !covers_target(viewport, width, height) && target.surface.composites();
        let clear = entry.clears();
        Some(
            entry
                .outputs()
                .iter()
                .zip(views.iter())
                .map(|(output, view)| {
                    let load = match output {
                        PassOutput::Surface if shared_target => {
                            wgpu::LoadOp::Clear(CLEAR_TRANSPARENT)
                        }
                        _ => color_load(clear, draw.frame.background),
                    };
                    Some(wgpu::RenderPassColorAttachment {
                        view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load,
                            store: wgpu::StoreOp::Store,
                        },
                    })
                })
                .collect(),
        )
    }

    /// Record a geometry pass: the instances it was handed, through the
    /// pipeline it built or through each instance's own material.
    ///
    /// Returns whether a GPU timestamp was written before the pass.
    fn record_geometry_pass(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        entry: &PassPlan,
        target: &SurfaceTarget,
        draw: &SurfaceDraw,
        color_attachments: &[Option<wgpu::RenderPassColorAttachment>],
        clear: bool,
    ) -> bool {
        let PassPlan::Geometry {
            label,
            render_queue,
            ranges,
            pass_index,
            ..
        } = entry
        else {
            return false;
        };
        let Some(camera) = self
            .renderer_resource_storage
            .cameras
            .get(draw.camera_handle)
        else {
            return false;
        };
        let timed = write_gpu_timestamp(&mut self.gpu_profiler, encoder, label);
        // A pass that built a pipeline draws through it: the pipeline holds the
        // targets' formats and the pass's depth and culling, none of which an
        // instance may choose.
        let pass_pipeline = pass_index.and_then(|index| match target.chain.passes().get(index) {
            Some(PassSlot::Drawable(pass)) => Some(&pass.pipeline),
            _ => None,
        });
        self.mesh_drawer.record_draw_commands(
            encoder,
            &self.renderer_resource_storage,
            label,
            pass_pipeline,
            color_attachments,
            depth_attachment(&target.depth_texture.texture_view, clear),
            camera,
            render_queue,
            ranges,
            draw.viewport,
            self.gpu_profiler.as_ref(),
        );
        timed
    }

    /// Record a fullscreen pass: its single triangle over the whole target,
    /// clipped to the frame's rectangle.
    ///
    /// Returns whether a GPU timestamp was written before the pass.
    fn record_fullscreen_pass(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        entry: &PassPlan,
        target: &SurfaceTarget,
        draw: &SurfaceDraw,
        color_attachments: &[Option<wgpu::RenderPassColorAttachment>],
        clear: bool,
    ) -> bool {
        let PassPlan::Fullscreen {
            label,
            pass_index,
            tests_depth,
            material,
            ..
        } = entry
        else {
            return false;
        };
        let Some(PassSlot::Drawable(pass)) = target.chain.passes().get(*pass_index) else {
            return false;
        };
        let Some(camera) = self
            .renderer_resource_storage
            .cameras
            .get(draw.camera_handle)
        else {
            return false;
        };
        let timed = write_gpu_timestamp(&mut self.gpu_profiler, encoder, label);
        // A post-processing step has no depth: it overwrites every pixel it
        // covers, so the depth left behind would describe geometry this
        // triangle does not represent. A sky reads that depth without
        // writing it, so it fills only the pixels no mesh covered; when it is
        // the frame's first pass it also clears the buffer to the far plane,
        // the way a geometry pass would.
        let depth_stencil_attachment =
            tests_depth.then(|| depth_attachment(&target.depth_texture.texture_view, clear));
        let mut render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(label),
            color_attachments,
            depth_stencil_attachment,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        render_pass.set_pipeline(&pass.pipeline);
        // A fullscreen pass covers its whole target unless it is clipped, and
        // the post-processing stages - the ones that write the swapchain -
        // would otherwise spread the scene over the entire window instead of
        // the rectangle the geometry passes drew into.
        //
        // Only the scissor moves. The viewport has to stay the whole target,
        // because this pass derives its texture coordinates from its own
        // position in NDC (normalised device coordinates): mapping NDC onto a
        // sub-rectangle would stretch the source into it rather than clip the
        // picture to it. The scissor is expressed in this pass's own target,
        // which the chain may have scaled down.
        let (width, height) = draw.size;
        let (target_width, target_height) = match entry.outputs().first() {
            Some(PassOutput::Offscreen(name)) => {
                target
                    .offscreen_targets
                    .get(*name)
                    .map_or((width, height), |texture| {
                        let extent = texture.texture.size();
                        (extent.width, extent.height)
                    })
            }
            _ => (width, height),
        };
        let scissor = viewport_in_target(draw.viewport, width, height, target_width, target_height);
        render_pass.set_scissor_rect(scissor.x, scissor.y, scissor.width, scissor.height);
        if pass.reads_engine_parameters {
            render_pass.set_bind_group(
                ENGINE_PARAMETERS_BIND_GROUP_LAYOUT_INDEX,
                &self.renderer_resource_storage.engine_parameters.bind_group,
                &[],
            );
        }
        if pass.reads_camera_parameters {
            render_pass.set_bind_group(
                CAMERA_PARAMETERS_BIND_GROUP_LAYOUT_INDEX,
                &camera.bind_group,
                &[],
            );
        }
        // Groups 2 and 3 hold a pass's own values, or the scene's material: a
        // sky's material supplies the panorama it draws, so it takes both
        // groups, while a post-processing material takes only the parameter
        // group and leaves the pass reading the pictures earlier passes wrote.
        let bound_material = material.and_then(|binding| {
            self.renderer_resource_storage
                .materials
                .get(binding.handle)
                .map(|material| (material, binding.owns_textures))
        });
        let (parameters_bind_group, textures_bind_group) = match bound_material {
            Some((material, owns_textures)) => (
                material.parameters_bind_group.as_ref(),
                if owns_textures {
                    material.textures_bind_group.as_ref()
                } else {
                    pass.textures_bind_group.as_ref()
                },
            ),
            None => (
                pass.parameters_bind_group.as_ref(),
                pass.textures_bind_group.as_ref(),
            ),
        };
        if let Some(bind_group) = parameters_bind_group {
            render_pass.set_bind_group(
                MATERIAL_PARAMETERS_BIND_GROUP_LAYOUT_INDEX,
                bind_group,
                &[],
            );
        }
        if let Some(bind_group) = textures_bind_group {
            render_pass.set_bind_group(MATERIAL_TEXTURES_BIND_GROUP_LAYOUT_INDEX, bind_group, &[]);
        }
        render_pass.draw(0..3, 0..1);
        timed
    }

    /// Record the overlay and the UI over the chain's picture.
    fn record_overlay_and_ui(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        target: &mut SurfaceTarget,
        draw: &SurfaceDraw,
    ) {
        let surface_id = draw.surface_id;
        // Over the chain's picture: outlines, debug lines and labels, gizmos,
        // and the pick buffer when this surface has picks waiting.
        let overlay_zone = pill_core::profile_scope!("renderer: overlay");
        let Some(camera) = self
            .renderer_resource_storage
            .cameras
            .get(draw.camera_handle)
        else {
            return;
        };
        let is_editor_view = draw
            .frame
            .editor_views
            .contains(&pill_renderer_api::SurfaceId(draw.surface_id));
        let labels = overlay::label_list(
            &draw.frame.debug,
            &camera.parameters_data.view_projection_matrix,
            draw.viewport,
            is_editor_view,
        );
        // The icon sheet an editor published, uploaded once per revision.
        if let Some(sheet) = draw.frame.icon_sheet.as_ref() {
            self.overlay
                .set_icon_sheet(&self.device, &self.queue, sheet);
        }
        let icon_surface_id = pill_renderer_api::SurfaceId(surface_id);
        let icons = draw
            .frame
            .icon_quads
            .get(&icon_surface_id)
            .map(Vec::as_slice)
            .unwrap_or_default();
        self.overlay.record(
            &self.device,
            &self.queue,
            encoder,
            &mut target.overlay_targets,
            OverlayFrame {
                surface: surface_id,
                color_view: &draw.view,
                depth_view: &target.depth_texture.texture_view,
                viewport: draw.viewport,
                camera,
                frame: draw.frame,
                render_queue: draw.render_queue,
                instance_buffer: self.mesh_drawer.instance_buffer(),
                storage: &self.renderer_resource_storage,
                icons,
            },
        );
        drop(overlay_zone);
        // The debug labels and the game's UI, over the chain's picture,
        // through the [`ui`](crate::ui) painter.
        self.record_ui(
            surface_id, encoder, &draw.view, draw.size, draw.frame, &labels,
        );
    }

    /// Resolve the profiler's queries, submit the frame's commands and present
    /// the image.
    ///
    /// # Errors
    ///
    /// Returns the error when wgpu refuses the frame's command buffer at
    /// submission.
    fn finish_surface_frame(
        &mut self,
        mut encoder: wgpu::CommandEncoder,
        draw: SurfaceDraw,
    ) -> Result<()> {
        // Step 1: Resolve the profiler's queries into the frame it closes.
        if let Some(profiler) = &mut self.gpu_profiler {
            profiler.resolve_timestamp_queries(&self.device, &mut encoder);
            profiler.resolve_pipeline_statistics_queries(&self.device, &mut encoder);
            profiler.resolve_occlusion_queries(&self.device, &mut encoder);
        }
        // Step 2: Submit the frame's commands. This is the last step of the
        // frame that can fail while creating GPU objects. wgpu validates a
        // command buffer when it is submitted, and a validation failure would
        // otherwise reach the uncaptured-error handler as a panic.
        //
        // The providers' work goes first, at this one submission point: a dispatch
        // a provider recorded writes what this frame's passes read, so it has to
        // reach the queue before them.
        let queue_submit_zone = pill_core::profile_scope!("renderer: queue submit");
        let SharedGpuState {
            device,
            queue,
            provider_host,
            ..
        } = self;
        try_run_gpu_work_capturing_errors(device, || {
            provider_host.submit_recorded_commands(queue);
            queue.submit(std::iter::once(encoder.finish()));
        })
        .map_err(|detail| RendererError::Other {
            detail: format!("frame submission: {detail}"),
        })?;
        drop(queue_submit_zone);
        // Step 3: Hand the image to the surface, then close the profiler's
        // frame and log its numbers when this is a report frame.
        let present_zone = pill_core::profile_scope!("renderer: present");
        self.queue.present(draw.image);
        drop(present_zone);
        if let Some(profiler) = &mut self.gpu_profiler {
            profiler.end_frame();
            self.frames_since_gpu_report += 1;
            if self.frames_since_gpu_report >= GPU_REPORT_FRAME_INTERVAL {
                self.frames_since_gpu_report = 0;
                profiler.log_latest_measurements(
                    u64::from(draw.viewport.width) * u64::from(draw.viewport.height),
                );
            }
        }
        Ok(())
    }

    /// Whether this run builds acceleration structures, which a mesh buffer
    /// needs an extra usage for.
    pub(crate) fn traces_rays(&self) -> bool {
        #[cfg(all(feature = "ray_tracing", not(target_arch = "wasm32")))]
        {
            self.ray_tracing.is_some()
        }
        #[cfg(not(all(feature = "ray_tracing", not(target_arch = "wasm32"))))]
        {
            false
        }
    }

    /// Marks a mesh's acceleration structure stale, because its buffers were
    /// rewritten or replaced.
    pub(crate) fn mesh_structure_changed(&mut self, mesh: crate::resources::RendererMeshHandle) {
        #[cfg(all(feature = "ray_tracing", not(target_arch = "wasm32")))]
        if let Some(scene) = self.ray_tracing.as_mut() {
            scene.mark_mesh_changed(mesh);
        }
        #[cfg(not(all(feature = "ray_tracing", not(target_arch = "wasm32"))))]
        let _ = mesh;
    }

    /// Forgets a mesh's acceleration structure, because the mesh is gone.
    pub(crate) fn mesh_structure_removed(&mut self, mesh: crate::resources::RendererMeshHandle) {
        #[cfg(all(feature = "ray_tracing", not(target_arch = "wasm32")))]
        if let Some(scene) = self.ray_tracing.as_mut() {
            scene.forget_removed_mesh(mesh);
        }
        #[cfg(not(all(feature = "ray_tracing", not(target_arch = "wasm32"))))]
        let _ = mesh;
    }
}

/// Creates the raw acceleration structures, when the ray tracing provider runs.
///
/// The decision is the one [`Surface::create`] logged: the host asked the gates
/// once, so the structures and the startup line cannot disagree.
#[cfg(all(feature = "ray_tracing", not(target_arch = "wasm32")))]
fn create_ray_tracing_scene(
    provider_host: &crate::providers::ProviderHost,
    device: &wgpu::Device,
    instance: &wgpu::Instance,
) -> Option<crate::ray_tracing::RayTracingScene> {
    if !provider_host.runs(crate::ray_tracing::PROVIDER_NAME) {
        return None;
    }
    match crate::ray_tracing::RayTracingScene::new(device, instance) {
        Ok(scene) => Some(scene),
        Err(error) => {
            pill_core::warn!(
                target: telemetry_target::RENDERING,
                "ray tracing structures are off: {error}"
            );
            None
        }
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Draw every snapshot the frame asked for, then start their readbacks.
///
/// An instance-id snapshot is always drawn: it is one pixel, and its caller is
/// a person waiting for a selection. A colour snapshot is drawn only when the
/// previous one has been handed over, so a grid of previews fills in over
/// frames instead of stalling one.
///
/// Every request the frame took is answered: one that is not drawn is refused,
/// because a caller that waits for an answer that never comes stops asking.
fn record_snapshots(renderer: &mut Renderer, frame: &RenderFrame) {
    for request in &frame.snapshot_requests {
        let is_drawable = match request.output {
            pill_renderer_api::editor::SnapshotOutput::InstanceIds => true,
            pill_renderer_api::editor::SnapshotOutput::Colour => {
                renderer.state.snapshot.ready_for_colour()
            }
        };
        if !is_drawable {
            renderer.state.snapshot.refuse(request);
            continue;
        }
        match draw_snapshot(renderer, request) {
            Ok(()) => {}
            Err(reason) => {
                pill_core::info!(
                    target: telemetry_target::RENDERING,
                    id = request.id,
                    reason,
                    "snapshot not drawn"
                );
                renderer.state.snapshot.refuse(request);
            }
        }
    }
    renderer.state.snapshot.start_readback_maps();
}

/// Draw one snapshot through its own encoder and submission, and record the
/// copy its answer is read from.
///
/// # Errors
///
/// Returns the reason as text when the texture file cannot be decoded, the
/// scene's instances have no GPU object yet, or the renderer has no camera to
/// draw through.
fn draw_snapshot(
    renderer: &mut Renderer,
    request: &pill_renderer_api::editor::SnapshotRequest,
) -> std::result::Result<(), &'static str> {
    match &request.content {
        pill_renderer_api::editor::SnapshotContent::TextureFile { path } => {
            let source = renderer
                .state
                .snapshot
                .load_texture(&renderer.state.device, &renderer.state.queue, path)
                .ok_or("the texture file could not be decoded")?;
            let mut encoder =
                renderer
                    .state
                    .device
                    .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                        label: Some("snapshot_texture_encoder"),
                    });
            pill_core::info!(
                target: telemetry_target::RENDERING,
                id = request.id,
                shader = "-",
                "preview drew"
            );
            renderer.state.snapshot.record_texture(
                &renderer.state.device,
                &renderer.state.queue,
                &mut encoder,
                request,
                source,
            );
            renderer
                .state
                .queue
                .submit(std::iter::once(encoder.finish()));
            Ok(())
        }
        pill_renderer_api::editor::SnapshotContent::Scene { instances, camera } => {
            draw_scene_snapshot(renderer, request, instances, camera)
        }
    }
}

/// Draw a scene snapshot's instances through the frame's own chain, into the
/// target its output asks for.
///
/// The instances arrive as one frame's worth, so the chain resolves them
/// exactly as it resolves a game's meshes: the material's shader builds the
/// pipeline and the geometry pass draws the mesh through it. The instance-id
/// output draws the same upload through the pick shader instead, writing one
/// more than the instance's position in the request.
fn draw_scene_snapshot(
    renderer: &mut Renderer,
    request: &pill_renderer_api::editor::SnapshotRequest,
    instances: &[pill_renderer_api::RenderInstance],
    camera: &pill_renderer_api::editor::SnapshotCamera,
) -> std::result::Result<(), &'static str> {
    let size = request.size.max(1);
    // Step 1: Resolve the draw through the same queue builder the frame uses.
    let mut frame = RenderFrame::default();
    frame.instances.extend(instances.iter().cloned());
    let render_queue = renderer
        .rendering_resources_manager
        .build_render_queue(&frame, &renderer.state);
    if render_queue.is_empty() {
        return Err("the instances have no GPU object yet");
    }
    // Name what the snapshot draws through, so a suite can read which shader a
    // material tile used instead of inferring it from pixels.
    let shader_name = render_queue
        .first()
        .and_then(|item| {
            renderer
                .state
                .renderer_resource_storage
                .shaders
                .get(item.shader)
        })
        .map_or("-", |shader| shader.name.as_str());
    pill_core::info!(
        target: telemetry_target::RENDERING,
        id = request.id,
        shader = shader_name,
        "preview drew"
    );
    crate::instance::build_queued_instances(
        &render_queue,
        &frame.instances,
        &mut renderer.queued_instances,
    );
    // The id output answers `1 + index` into the request's own instance list,
    // so its upload keeps the request's order. The colour output answers with
    // pixels, where only the draw order matters, so it uses the queue's order.
    if request.output == pill_renderer_api::editor::SnapshotOutput::InstanceIds {
        renderer.queued_instances.clear();
        renderer.queued_instances.extend(
            frame
                .instances
                .iter()
                .map(|instance| crate::Instance::new(&instance.transform)),
        );
    }
    renderer.state.mesh_drawer.upload_instances(
        &renderer.state.device,
        &renderer.state.queue,
        &renderer.queued_instances,
    );
    // Step 2: Write the parameters and the camera this snapshot draws with.
    // Both are shared with the surfaces, so the next frame writes them again
    // before anything of its own is drawn. A snapshot keeps the lights the last
    // surface frame uploaded, so an asset is lit the way the scene shows it.
    let lights = renderer
        .state
        .renderer_resource_storage
        .engine_parameters
        .lights_data;
    renderer
        .state
        .renderer_resource_storage
        .engine_parameters
        .update(
            &renderer.state.queue,
            frame.fog.density,
            frame.fog.color,
            [size, size],
            [0.0, 0.0, 0.0, 0.0],
            &lights,
        );
    let camera_handle = renderer.state.snapshot_camera;
    let view_projection = pill_core::math::Matrix4f::from_cols_array_2d(&camera.view_projection);
    let Some(renderer_camera) = renderer
        .state
        .renderer_resource_storage
        .cameras
        .get_mut(camera_handle)
    else {
        return Err("the snapshot camera is gone");
    };
    renderer_camera.update_from_matrices(&renderer.state.queue, camera.position, view_projection);
    // Step 3: Record the instances into the target the output asks for.
    let mut encoder =
        renderer
            .state
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("snapshot_encoder"),
            });
    match request.output {
        pill_renderer_api::editor::SnapshotOutput::Colour => {
            let background = request.background;
            let clear = wgpu::Color {
                r: f64::from(background[0]),
                g: f64::from(background[1]),
                b: f64::from(background[2]),
                a: f64::from(background[3]),
            };
            renderer
                .state
                .snapshot
                .ensure_colour_target(&renderer.state.device, size);
            let (view, depth) = renderer.state.snapshot.colour_views();
            let color_attachments = [Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(clear),
                    store: wgpu::StoreOp::Store,
                },
            })];
            let ranges = [crate::chain::DrawRange {
                queue_range: 0..render_queue.len() as u32,
                uses_own_pipeline: false,
            }];
            let Some(renderer_camera) = renderer
                .state
                .renderer_resource_storage
                .cameras
                .get(camera_handle)
            else {
                return Err("the snapshot camera is gone");
            };
            renderer.state.mesh_drawer.record_draw_commands(
                &mut encoder,
                &renderer.state.renderer_resource_storage,
                "snapshot_colour",
                None,
                &color_attachments,
                depth_attachment(depth, true),
                renderer_camera,
                &render_queue,
                &ranges,
                RenderViewport::full(size, size),
                None,
            );
        }
        pill_renderer_api::editor::SnapshotOutput::InstanceIds => {
            renderer
                .state
                .snapshot
                .ensure_id_target(&renderer.state.device, size);
            let (view, depth) = renderer.state.snapshot.id_views();
            let Some(renderer_camera) = renderer
                .state
                .renderer_resource_storage
                .cameras
                .get(camera_handle)
            else {
                return Err("the snapshot camera is gone");
            };
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("snapshot_ids"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(CLEAR_TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: depth,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Discard,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_viewport(0.0, 0.0, size as f32, size as f32, 0.0, 1.0);
                pass.set_bind_group(0, &renderer_camera.bind_group, &[]);
                pass.set_pipeline(renderer.state.snapshot.id_pipeline());
                pass.set_vertex_buffer(1, renderer.state.mesh_drawer.instance_buffer().slice(..));
                for item in &render_queue {
                    let Some(mesh) = renderer
                        .state
                        .renderer_resource_storage
                        .meshes
                        .get(item.mesh)
                    else {
                        continue;
                    };
                    pass.set_vertex_buffer(0, mesh.vertex_buffer.slice(..));
                    pass.set_index_buffer(mesh.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                    // The instance index is the request's own position, so a
                    // texel's value names the instance its caller sent.
                    let instance_index = item.frame_instance_index;
                    pass.draw_indexed(0..mesh.index_count, 0, instance_index..instance_index + 1);
                }
            }
        }
    }
    // Step 4: Copy the target out and submit, so the next snapshot's uploads
    // cannot reach this one.
    renderer
        .state
        .snapshot
        .begin_readback(&renderer.state.device, &mut encoder, request);
    renderer
        .state
        .queue
        .submit(std::iter::once(encoder.finish()));
    Ok(())
}

/// The GPU profiler `engine.gpu_profiling` asks for, or `None` when it was not
/// asked for or the device lacks the features.
fn create_gpu_profiler(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    backend: wgpu::Backend,
) -> Option<GpuProfiler> {
    if !crate::profiler::gpu_profiling_requested() {
        return None;
    }
    if !device
        .features()
        .contains(crate::profiler::GPU_PROFILING_FEATURES)
    {
        pill_core::warn!(
            target: telemetry_target::RENDERING,
            "engine.gpu_profiling is on, but this device has no timestamp or pipeline statistics queries"
        );
        return None;
    }
    pill_core::info!(
        target: telemetry_target::RENDERING,
        "GPU profiling on: pass timings every {GPU_REPORT_FRAME_INTERVAL} frames"
    );
    let mut profiler = GpuProfiler::new(
        device,
        queue,
        // A timestamp before and after each pass.
        64,
        // One per geometry pass.
        8,
        wgpu::PipelineStatisticsTypes::VERTEX_SHADER_INVOCATIONS
            | wgpu::PipelineStatisticsTypes::CLIPPER_INVOCATIONS
            | wgpu::PipelineStatisticsTypes::CLIPPER_PRIMITIVES_OUT
            | wgpu::PipelineStatisticsTypes::FRAGMENT_SHADER_INVOCATIONS,
        // One occlusion query per geometry pass: its visible coverage.
        8,
    );
    // The pass timings also go to Tracy, on a GPU track of their own.
    let gpu_api = match backend {
        wgpu::Backend::Vulkan => pill_core::profiling::GpuApi::Vulkan,
        wgpu::Backend::Dx12 => pill_core::profiling::GpuApi::Direct3D12,
        wgpu::Backend::Gl => pill_core::profiling::GpuApi::OpenGL,
        _ => pill_core::profiling::GpuApi::Other,
    };
    profiler.set_gpu_timeline_api(gpu_api);
    Some(profiler)
}

/// Writes a GPU timestamp named `label` between passes, when profiling.
/// Returns whether one was written.
fn write_gpu_timestamp(
    profiler: &mut Option<GpuProfiler>,
    encoder: &mut wgpu::CommandEncoder,
    label: &str,
) -> bool {
    profiler
        .as_mut()
        .and_then(|profiler| profiler.write_timestamp(encoder, label))
        .is_some()
}

/// The depth attachment a geometry pass writes, or a sky reads.
///
/// A pass that opens the frame's targets clears it to the far plane, so
/// geometry drawn afterwards passes the depth test wherever nothing has been
/// written yet; every later pass keeps what is there.
fn depth_attachment(
    view: &wgpu::TextureView,
    clear: bool,
) -> wgpu::RenderPassDepthStencilAttachment<'_> {
    wgpu::RenderPassDepthStencilAttachment {
        view,
        depth_ops: Some(wgpu::Operations {
            load: if clear {
                wgpu::LoadOp::Clear(1.0)
            } else {
                wgpu::LoadOp::Load
            },
            store: wgpu::StoreOp::Store,
        }),
        stencil_ops: None,
    }
}

/// The colour a pass opens its target with, or the values already in it.
///
/// `background` is the frame's own fallback colour, which is what a scene with
/// no sky shows behind its geometry; the mix is not clamped here, so a value
/// above 1 reaches a floating-point target as the light it stands for.
fn color_load(clear: bool, background: [f32; 4]) -> wgpu::LoadOp<wgpu::Color> {
    if clear {
        wgpu::LoadOp::Clear(wgpu::Color {
            r: f64::from(background[0]),
            g: f64::from(background[1]),
            b: f64::from(background[2]),
            a: f64::from(background[3]),
        })
    } else {
        wgpu::LoadOp::Load
    }
}

/// Whether a frame's viewport covers every pixel of a `width` by `height` target.
///
/// Only a frame that covers the target owns it. One that does not shares the
/// window with another painter and has to leave the rest of it alone - which is
/// why every pass is clipped to the frame's rectangle, and why the swapchain
/// image is opened transparent rather than in the frame's background.
fn covers_target(viewport: RenderViewport, width: u32, height: u32) -> bool {
    viewport.x == 0 && viewport.y == 0 && viewport.width >= width && viewport.height >= height
}

/// The frame's viewport expressed in the pixels of one pass's target.
///
/// A pass may declare a target the chain scaled - the bloom prefilter writes
/// half the surface - and wgpu rejects a scissor that leaves the attachment it
/// is set on. Scaling the rectangle keeps the clip in the same place, because a
/// scaled target holds the same picture at a different resolution rather than a
/// different part of it.
fn viewport_in_target(
    viewport: RenderViewport,
    surface_width: u32,
    surface_height: u32,
    target_width: u32,
    target_height: u32,
) -> RenderViewport {
    if target_width == surface_width && target_height == surface_height {
        return viewport;
    }
    let scale = |length: u32, surface_extent: u32, target_extent: u32| -> u32 {
        ((u64::from(length) * u64::from(target_extent)) / u64::from(surface_extent.max(1))) as u32
    };
    let x = scale(viewport.x, surface_width, target_width).min(target_width.saturating_sub(1));
    let y = scale(viewport.y, surface_height, target_height).min(target_height.saturating_sub(1));
    let right = scale(viewport.x + viewport.width, surface_width, target_width);
    let bottom = scale(viewport.y + viewport.height, surface_height, target_height);
    // At least one pixel each way: an empty rectangle is not a valid scissor.
    RenderViewport::new(
        x,
        y,
        right.saturating_sub(x).max(1).min(target_width - x),
        bottom.saturating_sub(y).max(1).min(target_height - y),
    )
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use pill_renderer_api::{AppendPass, PassSettings};

    /// Four visibilities survive the shadow mask's 16-bit packing, one per
    /// channel, and stay in their own channel.
    #[test]
    fn the_shadow_mask_packs_and_unpacks_four_channels() {
        let visibilities = [1.0_f32, 0.5, 0.0, 0.25];
        let words = pack_shadow_visibility(visibilities);
        let unpacked = unpack_shadow_visibility(words);
        for (index, (expected, actual)) in visibilities.iter().zip(unpacked.iter()).enumerate() {
            assert!(
                (expected - actual).abs() < 1e-3,
                "channel {index}: {expected} became {actual}"
            );
        }
        assert_eq!(pack_shadow_visibility([1.0; 4]), [0x3C00_3C00, 0x3C00_3C00]);
    }

    #[test]
    fn a_viewport_in_a_scaled_target_is_scaled_with_it() {
        // Half the surface, which is the bloom prefilter's target.
        assert_eq!(
            viewport_in_target(RenderViewport::new(200, 100, 400, 200), 1280, 800, 640, 400),
            RenderViewport::new(100, 50, 200, 100)
        );

        // A rectangle that would leave the target is pulled back inside it: wgpu
        // rejects a scissor that hangs over the edge, which fails the frame's
        // submission instead of clipping the draw.
        let clipped =
            viewport_in_target(RenderViewport::new(900, 600, 300, 200), 1280, 800, 640, 400);
        assert!(clipped.x + clipped.width <= 640, "{clipped:?}");
        assert!(clipped.y + clipped.height <= 400, "{clipped:?}");
    }

    #[test]
    fn a_viewport_on_the_surface_is_left_alone() {
        let viewport = RenderViewport::new(200, 100, 400, 200);
        assert_eq!(viewport_in_target(viewport, 1280, 800, 1280, 800), viewport);
    }

    #[test]
    fn only_a_frame_covering_the_target_owns_it() {
        assert!(covers_target(RenderViewport::full(1280, 800), 1280, 800));
        assert!(!covers_target(
            RenderViewport::new(0, 0, 700, 800),
            1280,
            800
        ));
    }

    fn named_pass(name: &str) -> ResolvedPass {
        ResolvedPass {
            name: name.to_string(),
            shader: None,
            settings: PassSettings::default(),
            parameters: BTreeMap::new(),
            inputs: BTreeMap::new(),
            textures: BTreeMap::new(),
        }
    }

    #[test]
    fn an_editor_view_pass_runs_on_editor_views_only() {
        let frame = RenderFrame {
            editor_views: vec![SurfaceId(1), SurfaceId(2)],
            append_passes: vec![
                AppendPass {
                    pass: named_pass("everywhere"),
                    surfaces: PassSurfaces::Every,
                },
                AppendPass {
                    pass: named_pass("editor only"),
                    surfaces: PassSurfaces::EditorViews,
                },
            ],
            ..RenderFrame::default()
        };

        let pass_names = |surface: u32| {
            appended_passes_for(&frame, SurfaceId(surface))
                .into_iter()
                .map(|pass| pass.name)
                .collect::<Vec<String>>()
        };

        // The game's own window is surface 0 and gets the shared pass alone.
        assert_eq!(pass_names(0), vec!["everywhere".to_string()]);
        assert_eq!(
            pass_names(1),
            vec!["everywhere".to_string(), "editor only".to_string()]
        );
    }

    /// The instance buffer is uploaded once per frame, not once per surface:
    /// `State::render` runs for the primary surface and again for every extra
    /// one, all with the same queue.
    ///
    /// The upload needs a device, so this reads the frame path instead: one
    /// upload call for the frame, in `Renderer::render`, and no instance slice
    /// threaded into the per-surface path at all. A snapshot draws its own
    /// instances after the frame's submission, so it uploads that set
    /// separately.
    #[test]
    fn the_instance_buffer_is_uploaded_once_per_frame() {
        let source = include_str!("renderer.rs");
        assert_eq!(
            source.matches(concat!("upload_", "instances(")).count(),
            2,
            "a frame draws N surfaces from one instance buffer, and a snapshot uploads its own instances"
        );
        assert!(
            !source.contains(concat!("(inst", "ances, render", "_queue)")),
            "the per-surface path takes the queue only, not the instances"
        );
    }
}
