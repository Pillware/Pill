//! The master renderer: draws a frame's rendering chain and instances on the device and
//! state that [`SharedGpuState`] owns.
//!
//! # Responsibilities
//!
//! - Keep the GPU's copy of each asset up to date with the asset store,
//!   rebuilding only what changed ([`RenderingResourcesManager`] and its
//!   per-type sync helpers).
//! - Hold each surface's rendering chain in a [`GpuRenderingChain`]. Rebuild it when the frame
//!   says the rendering chain changed, and plan each frame's passes.
//! - Submit through [`SharedGpuState`]: one command encoder, one wgpu render pass per
//!   planned pass, then the present.
//! - Draw into several surfaces from one device. Each surface is an entry of
//!   one map ([`SurfaceTarget`]), and each is drawn through its own camera:
//!   the primary surface the renderer was built on and every one attached
//!   since.
//! - Draw the overlay - debug drawing, outlines, picking - over each surface
//!   after its rendering chain (`crate::overlay`).
//!
//! # Design
//!
//! A frame needs two things from the renderer: an asset store kept current on
//! the GPU, and a rendering chain turned into passes. Each is checked cheaply - the
//! store's revision and the rendering chain's generation - so an unchanged frame costs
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
use std::collections::{BTreeMap, BTreeSet, HashMap};

// External crates
use pill_core::platform::Instant;
use pill_core::telemetry::telemetry_target;
use pill_core::{debug, info};
use pill_engine::common_components::TransformComponent;
use pill_engine::AssetManager;
use pill_renderer_api::{
    CameraComponent, PassSurfaces, RawWindowData, RenderGraphChange, ResolvedPass, Role, SurfaceId,
    SurfaceOptions,
};
// The sky's uniform block, which the lit shaders read beside the camera.
use pill_rendering_shaders::layouts::SkyBlock;

// Current crate
use crate::{
    api::{FrameOutcome, PillRenderer, RenderCapabilities, RenderMetrics},
    components::RenderViewport,
    config::{
        CAMERA_PARAMETERS_BIND_GROUP_LAYOUT_INDEX, ENGINE_PARAMETERS_BIND_GROUP_LAYOUT_INDEX,
        INSTANCE_BUFFER_GROWTH_STEP, MATERIAL_PARAMETERS_BIND_GROUP_LAYOUT_INDEX,
        MATERIAL_TEXTURES_BIND_GROUP_LAYOUT_INDEX,
    },
    drawers::mesh_drawer::{draw_mesh_runs, MeshDrawer},
    error::{try_run_gpu_work_capturing_errors, RendererError, Result},
    frame::render_queue::QueuedDraw,
    frame::RenderFrame,
    gpu::change_log::ChangeLog,
    gpu::layout_entries::{storage_buffer_entry, uniform_buffer_entry},
    gpu::readback::read_buffers_blocking,
    overlay::{self, Overlay, OverlayFrame, OverlayTargets},
    profiler::GpuProfiler,
    render_graph::{
        RenderGraph, RenderGraphNode, RenderGraphNodeKind, RenderGraphNodeState, RenderGraphReport,
        RenderGraphResolution, RenderGraphResource, RenderGraphResourceKind, ResolvedNode,
        ResolvedResource, SurfaceCapture,
    },
    rendering_chain::{GpuRenderingChain, PassOutput, PassPlan, PassSlot},
    resources::{
        manager::{GpuObjectColumn, RenderingResourcesManager},
        GBufferChannelTargets, GBufferDebugParams, GBufferDrawParams, GBufferPrepassPath,
        GBufferRenderer, RendererCamera, RendererCameraHandle, RendererMaterialHandle,
        RendererResourceStorage, RendererShaderHandle, RendererTexture,
    },
    surface::Surface,
    ui::UiRenderer,
    Instance,
};

mod capture;

#[cfg(ray_tracing_enabled)]
use crate::resources::GBufferParityParams;

// =============================================================================
// Constants
// =============================================================================

/// The colour format of every offscreen target a rendering chain declares.
///
/// It is half-float rather than the surface's `Unorm` format, because a lit
/// frame can produce values well above 1.0. A target that cannot hold those
/// values would clip the picture before a later pass brings it back into
/// range.
pub(crate) const OFFSCREEN_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

/// Frames between two sampled UI log reports. The UI pass reports a sample so
/// the log stays readable; GPU timings are recorded every frame on the capture
/// channel and the Tracy timeline instead.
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
#[cfg_attr(not(ray_tracing_enabled), allow(dead_code))]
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

/// The per-pixel memory budget the render graph checks its live resources
/// against: depth, offscreen targets and every traced buffer the graph owns.
const RENDER_GRAPH_BUDGET_BYTES_PER_PIXEL: u64 = 256;

/// Graph resource names for the render graph declarations.
const GRAPH_SURFACE: &str = "surface";
const GRAPH_DEPTH: &str = pill_renderer_api::GBUFFER_DEPTH;
const GRAPH_GBUFFER_NORMALS: &str = pill_renderer_api::GBUFFER_NORMALS;
const GRAPH_GBUFFER_MOTION: &str = pill_renderer_api::GBUFFER_MOTION;
const GRAPH_GBUFFER_INSTANCE: &str = pill_renderer_api::GBUFFER_INSTANCE;
const GRAPH_FRAME_ACCELERATION: &str = "frame.acceleration_structures";
const GRAPH_FRAME_PROVIDER_STATE: &str = "frame.provider_state";
const GRAPH_FRAME_PROVIDER_TOGGLES: &str = "frame.provider_toggles";
const GRAPH_GBUFFER_GEOMETRY: &str = "traced.gbuffer.geometry";
const GRAPH_GBUFFER_SURFACE: &str = "traced.gbuffer.surface";
const GRAPH_GBUFFER_PREVIOUS: &str = "traced.gbuffer.previous";
const GRAPH_SHADOW_MASK: &str = "traced.shadow_mask";
const GRAPH_REFLECTION_COLOUR: &str = "traced.reflection_colour";
const GRAPH_INDIRECT_DIFFUSE: &str = "traced.indirect_diffuse";
const GRAPH_SHADOW_HISTORY: &str = "traced.shadow_history";
const GRAPH_INDIRECT_HISTORY: &str = "traced.indirect_history";
const GRAPH_REFLECTION_HISTORY: &str = "traced.reflection_history";
const GRAPH_HISTORY_LENGTHS: &str = "traced.history_lengths";
const GRAPH_TEMPORAL_PARAMS: &str = "traced.params";
const GRAPH_ROLE_SHADOW: &str = "role.shadow_visibility";
const GRAPH_ROLE_REFLECTION: &str = "role.reflection_colour";
const GRAPH_ROLE_INDIRECT: &str = "role.indirect_diffuse";
const GRAPH_ROLE_OCCLUSION: &str = "role.ambient_occlusion";
const GRAPH_NODE_FRAME_ACCELERATION: &str = "frame.acceleration_structures";
const GRAPH_NODE_FRAME_PROVIDER_GATE: &str = "frame.provider_gate";
const GRAPH_NODE_GBUFFER_PREPASS: &str = "gbuffer.prepass";
const GRAPH_NODE_GBUFFER_PACK: &str = "gbuffer.pack";
const GRAPH_NODE_GBUFFER_DEBUG: &str = "gbuffer.debug_view";
const GRAPH_NODE_PROVIDER_SHADOWS: &str = "provider.shadows";
const GRAPH_NODE_PROVIDER_REFLECTIONS: &str = "provider.reflections";
const GRAPH_NODE_PROVIDER_INDIRECT: &str = "provider.indirect";
const GRAPH_NODE_TEMPORAL: &str = "temporal.accumulate";
const GRAPH_NODE_SPATIAL: &str = "spatial.filter";
const GRAPH_NODE_OVERLAY: &str = "overlay";

// =============================================================================
// Renderer
// =============================================================================

/// The master renderer: the asset caches, a rendering chain per surface, and the
/// submission behind the [`PillRenderer`] contract.
///
/// One renderer owns the surface of the window it was built on and every
/// surface attached since, along with what they draw with: the shared GPU
/// state, the cache that keeps the GPU's copy of each asset current, and each
/// surface's rendering chain.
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
    /// The render graph summary of the last frame, one entry per drawn surface.
    render_graph_report: RenderGraphReport,
}

// =============================================================================
// Surface Target
// =============================================================================

/// One surface the renderer draws into, and everything sized to it.
///
/// The primary surface and every surface attached since share this one type,
/// held in one map. Each owns its swapchain, a depth buffer sized to it, the
/// offscreen targets its rendering chain declares, the rendering chain's own pass objects, the
/// camera it is drawn through, and the overlay's targets.
#[cfg_attr(not(ray_tracing_enabled), allow(dead_code))]
pub(crate) struct SurfaceTarget {
    /// Which surface this is, as the frame's views, picks and UI name it.
    id: SurfaceId,
    /// The surface's swapchain.
    surface: Surface,
    /// Its depth buffer, sized to it.
    depth_texture: RendererTexture,
    /// The universal G-buffer channel textures, created only while the prepass
    /// runs.
    gbuffer_targets: GBufferChannelTargets,
    /// The per-surface uniform buffer a role/history debug view reads.
    gbuffer_debug_params: Option<wgpu::Buffer>,
    /// The per-surface pack parameters.
    gbuffer_pack_params: Option<wgpu::Buffer>,
    /// The per-surface dynamic draw uniform buffer shared by custom-vertex
    /// and discard channel draws.
    gbuffer_draw_params: Option<wgpu::Buffer>,
    /// How many draw parameter slots `gbuffer_draw_params` holds.
    gbuffer_draw_capacity: usize,
    /// The surface's resolved graph from this frame, used by the graph-summary
    /// debug overlay.
    last_graph_resolution: Option<RenderGraphResolution>,
    /// The signature of the last graph-change line this surface logged.
    graph_change_log: ChangeLog<String>,
    /// Whether this frame's prepass already cleared and wrote the shared depth,
    /// so the forward geometry passes keep it.
    gbuffer_prepass_ran: bool,
    /// Its offscreen targets, sized to it.
    offscreen_targets: HashMap<String, RendererTexture>,
    /// The rendering chain's pass objects bound to this surface's targets.
    rendering_chain: GpuRenderingChain,
    /// The pass objects for the passes owners append after the rendering chain, bound to
    /// the same targets.
    appended_rendering_chain: GpuRenderingChain,
    /// The append passes last written to the log for this surface, so an
    /// unchanged set does not write a line per frame.
    appended_log: ChangeLog<String>,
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
    shadow_reported: ChangeLog<bool>,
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
    reflection_reported: ChangeLog<bool>,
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
    indirect_reported: ChangeLog<bool>,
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
    primary_last_line: ChangeLog<String>,
    /// The last `traced buffers` line logged, so a change is logged once.
    traced_buffers_line: ChangeLog<String>,
    /// The resolved graph cache and the inputs it was built from.
    render_graph_cache: Option<SurfaceGraphCache>,
    /// The dropped chain/appended passes last logged for this surface.
    dropped_passes_log: ChangeLog<String>,
    /// The G-buffer debug mode the prepass last reported, so a change logs
    /// once.
    gbuffer_prepass_log: ChangeLog<String>,
    /// Whether the temporal node prepared this frame's temporal state, so the
    /// spatial node knows to record after it.
    temporal_ready_this_frame: bool,
    /// Last traced-history reset reason, kept for a capture's history record.
    last_history_reset_reason: Option<String>,
    /// Whether the G-buffer channel textures were created this frame, for a
    /// capture's resource lifetime record.
    gbuffer_channels_created_this_frame: bool,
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
    #[cfg(ray_tracing_enabled)]
    previous_camera_cut: Option<crate::providers::ray_tracing::temporal::CameraCutState>,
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
#[cfg(ray_tracing_enabled)]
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
    /// here. The offscreen targets are dropped and the rendering chain is told to rebuild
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
        let depth_texture =
            RendererTexture::new_depth_texture(device, self.surface.size(), "depth_texture")?;
        self.depth_texture = depth_texture;
        self.overlay_targets = overlay.new_targets(device, self.surface.size());
        // Step 3: Drop the offscreen targets, so the rendering chain rebuilds the passes
        // bound to them on the next frame.
        self.offscreen_targets.clear();
        self.rendering_chain.invalidate_targets();
        Ok(())
    }

    /// Builds the view block this surface's traced passes bind, from the
    /// current camera and the view the previous frame drew with.
    #[cfg(ray_tracing_enabled)]
    fn trace_view(
        &self,
        camera: &RendererCamera,
        size: (u32, u32),
    ) -> crate::providers::ray_tracing::trace_pipeline::TraceViewBlock {
        let parameters = &camera.parameters_data;
        let inverse_view_projection = parameters.inverse_view_projection_matrix.to_cols_array_2d();
        let current_view_projection = parameters.view_projection_matrix.to_cols_array_2d();
        let current_camera_position = parameters.camera_position.to_array();
        let (previous_view_projection, previous_camera_position) = if self.has_previous_view {
            (self.previous_view_projection, self.previous_camera_position)
        } else {
            (current_view_projection, current_camera_position)
        };
        crate::providers::ray_tracing::trace_pipeline::TraceViewBlock {
            inverse_view_projection,
            previous_view_projection,
            previous_camera_position,
            surface_size: [size.0, size.1],
            reserved: [0, 0],
        }
    }

    /// Remembers the camera this frame drew with, so the next frame can
    /// reproject its hits.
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
    #[cfg_attr(not(ray_tracing_enabled), allow(dead_code))]
    camera_component: &'a CameraComponent,
    /// The frame being drawn.
    frame: &'a RenderFrame,
    /// The frame's queue: in it, a queue position is an instance index.
    render_queue: &'a [QueuedDraw],
}

/// The passes one surface draws: its rendering chain's, then the ones owners appended.
///
/// They are planned separately because the rendering chain owns opening the surface - the
/// first of its passes clears the targets - and the appended passes draw over
/// the picture it left.
struct SurfacePlans<'a> {
    /// The passes of the surface's rendering chain, in the order the rendering chain names them.
    rendering_chain_passes: &'a [PassPlan<'a>],
    /// The passes appended after the rendering chain, already planned to keep what is
    /// there.
    appended_passes: &'a [PassPlan<'a>],
}

/// Which traced roles the graph treats as wanted this frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct GraphRoleToggles {
    /// Ray-traced shadows are wanted and the provider runs.
    shadow: bool,
    /// Ray-traced reflections are wanted and the provider runs.
    reflection: bool,
    /// Ray-traced indirect light is wanted and the provider runs.
    indirect: bool,
}

impl GraphRoleToggles {
    /// Whether any traced role is wanted.
    fn any(self) -> bool {
        self.shadow || self.reflection || self.indirect
    }

    /// The role resources a rendering pass reads while these roles are on.
    fn role_resources(self) -> Vec<&'static str> {
        let mut resources = Vec::new();
        if self.shadow {
            resources.push(GRAPH_ROLE_SHADOW);
        }
        if self.reflection {
            resources.push(GRAPH_ROLE_REFLECTION);
        }
        if self.indirect {
            resources.push(GRAPH_ROLE_INDIRECT);
            resources.push(GRAPH_ROLE_OCCLUSION);
        }
        resources
    }
}

/// The graph signature of one planned pass: what changes its node declaration.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PassGraphInput {
    label: String,
    outputs: Vec<String>,
    reads: Vec<String>,
    clear: bool,
}

/// Everything a surface's resolved graph depends on; an equal key reuses it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct SurfaceGraphInputKey {
    rendering_chain_generation: u64,
    size: (u32, u32),
    provider_runs: bool,
    roles: GraphRoleToggles,
    gbuffer_debug_view: Option<pill_renderer_api::editor::GBufferDebugView>,
    toggles: Vec<(String, bool)>,
    chain_passes: Vec<PassGraphInput>,
    appended_passes: Vec<PassGraphInput>,
}

/// What one resolved node executes in the renderer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RenderGraphAction {
    FrameWide,
    GBufferPrepass,
    GBufferPack,
    GBufferDebugView,
    ProviderShadows,
    ProviderReflections,
    ProviderIndirect,
    TemporalAccumulation,
    SpatialFilter,
    RenderingChainPass(usize),
    AppendedPass(usize),
    OverlayAndUi,
}

/// What one surface's render returned: its resolution, the capture payload for
/// the frame's shared capture request, and a stable detail record.
struct SurfaceGraphRenderResult {
    resolution: RenderGraphResolution,
    report_capture: Option<SurfaceCapture>,
    detail_change: Option<RenderGraphChange>,
}

/// What one surface's render returns: whether it presented, and its graph
/// result when it resolved one.
type SurfaceRenderOutcome = (bool, Option<SurfaceGraphRenderResult>);

/// A resolved graph and the action every declared node maps to.
#[derive(Clone, Debug, PartialEq, Eq)]
struct SurfaceGraphExecution {
    resolution: RenderGraphResolution,
    actions: BTreeMap<String, RenderGraphAction>,
    roles: GraphRoleToggles,
    cache_hit: bool,
    changed_fields: Vec<String>,
}

impl SurfaceGraphInputKey {
    /// Names of the key fields that differ from `previous`, for a capture's
    /// rebuild record. A first resolution reports `initial`.
    fn changed_fields(&self, previous: Option<&Self>) -> Vec<String> {
        let Some(previous) = previous else {
            return vec!["initial".to_string()];
        };
        let mut changed = Vec::new();
        if self.rendering_chain_generation != previous.rendering_chain_generation {
            changed.push("rendering_chain_generation".to_string());
        }
        if self.size != previous.size {
            changed.push("size".to_string());
        }
        if self.provider_runs != previous.provider_runs {
            changed.push("provider_runs".to_string());
        }
        if self.roles != previous.roles {
            changed.push("roles".to_string());
        }
        if self.gbuffer_debug_view != previous.gbuffer_debug_view {
            changed.push("gbuffer_debug_view".to_string());
        }
        if self.toggles != previous.toggles {
            changed.push("toggles".to_string());
        }
        if self.chain_passes != previous.chain_passes {
            changed.push("chain_passes".to_string());
        }
        if self.appended_passes != previous.appended_passes {
            changed.push("appended_passes".to_string());
        }
        changed
    }
}

/// The cached graph of one surface and the inputs it was resolved from.
struct SurfaceGraphCache {
    key: SurfaceGraphInputKey,
    execution: SurfaceGraphExecution,
}

/// The passes owners appended after the rendering chain of surface `surface_id`, ready to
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

/// Which traced roles the graph treats as wanted this frame: the game's toggle
/// and the provider's update gate both have to agree.
fn graph_role_toggles(
    provider_host: &crate::providers::ProviderHost,
    frame: &RenderFrame,
) -> GraphRoleToggles {
    if !provider_host.provider_runs(crate::providers::ray_tracing::PROVIDER_NAME) {
        return GraphRoleToggles::default();
    }
    GraphRoleToggles {
        shadow: frame
            .provider_toggles
            .resolves(Role::ShadowVisibility.name(), true),
        reflection: frame
            .provider_toggles
            .resolves(Role::ReflectionColour.name(), true),
        indirect: frame
            .provider_toggles
            .resolves(Role::IndirectDiffuse.name(), true),
    }
}

/// The graph resource name one pass input target refers to.
fn graph_resource_name_for_input(input: &str) -> String {
    if input == pill_renderer_api::DEPTH_INPUT {
        GRAPH_DEPTH.to_string()
    } else if input.starts_with(pill_renderer_api::GBUFFER_PREFIX) {
        input.to_string()
    } else {
        format!("offscreen.{input}")
    }
}

/// The graph resource name one pass output writes.
fn graph_output_resource_name(output: &PassOutput<'_>) -> String {
    match output {
        PassOutput::Surface => GRAPH_SURFACE.to_string(),
        PassOutput::Offscreen(name) => format!("offscreen.{name}"),
    }
}

/// The graph signature of one planned pass.
fn pass_graph_input(entry: &PassPlan<'_>, roles: GraphRoleToggles) -> PassGraphInput {
    let outputs: Vec<String> = entry
        .outputs()
        .iter()
        .map(graph_output_resource_name)
        .collect();
    let mut reads: Vec<String> = entry
        .reads()
        .iter()
        .map(|input| graph_resource_name_for_input(input))
        .collect();
    reads.extend(roles.role_resources().into_iter().map(str::to_string));
    if !entry.clears() {
        for output in &outputs {
            if !reads.contains(output) {
                reads.push(output.clone());
            }
        }
    }
    let mut deduplicated_reads: Vec<String> = Vec::with_capacity(reads.len());
    for read in reads {
        if !deduplicated_reads.contains(&read) {
            deduplicated_reads.push(read);
        }
    }
    PassGraphInput {
        label: entry.label().to_string(),
        outputs,
        reads: deduplicated_reads,
        clear: entry.clears(),
    }
}

/// The cache key of a surface's render graph.
fn surface_graph_input_key(
    state: &SharedGpuState,
    draw: &SurfaceDraw<'_>,
    roles: GraphRoleToggles,
    gbuffer_debug_view: Option<pill_renderer_api::editor::GBufferDebugView>,
    chain_passes: &[PassGraphInput],
    appended_passes: &[PassGraphInput],
) -> SurfaceGraphInputKey {
    SurfaceGraphInputKey {
        rendering_chain_generation: draw.frame.rendering_chain_generation,
        size: (draw.size.0.max(1), draw.size.1.max(1)),
        provider_runs: state
            .provider_host
            .provider_runs(crate::providers::ray_tracing::PROVIDER_NAME),
        roles,
        gbuffer_debug_view,
        toggles: draw
            .frame
            .provider_toggles
            .iter()
            .map(|(role, enabled)| (role.to_string(), enabled))
            .collect(),
        chain_passes: chain_passes.to_vec(),
        appended_passes: appended_passes.to_vec(),
    }
}

/// Whether a resource name belongs to an offscreen target, returning its target
/// name.
fn offscreen_target_name(resource: &str) -> Option<&str> {
    resource.strip_prefix("offscreen.")
}

/// One offscreen target's size and format, as the graph reports it.
type GraphOffscreenTarget = (String, u32, u32, wgpu::TextureFormat);

/// The offscreen targets the planned passes name, with their actual size and
/// format when the rendering chain has built them.
fn graph_offscreen_targets(
    target: &SurfaceTarget,
    size: (u32, u32),
    chain_passes: &[PassGraphInput],
    appended_passes: &[PassGraphInput],
) -> Vec<GraphOffscreenTarget> {
    let mut names: BTreeSet<String> = BTreeSet::new();
    for input in chain_passes.iter().chain(appended_passes.iter()) {
        for name in input.outputs.iter().chain(input.reads.iter()) {
            if let Some(target_name) = offscreen_target_name(name) {
                if !pill_renderer_api::is_reserved_target_name(target_name) {
                    names.insert(target_name.to_string());
                }
            }
        }
    }
    names
        .into_iter()
        .map(|name| {
            let (width, height, format) = target
                .offscreen_targets
                .get(&name)
                .map(|texture| {
                    (
                        texture.texture.width(),
                        texture.texture.height(),
                        texture.texture.format(),
                    )
                })
                .unwrap_or((size.0, size.1, wgpu::TextureFormat::Rgba16Float));
            (name, width, height, format)
        })
        .collect()
}

fn texture_format_bytes_per_pixel(format: wgpu::TextureFormat) -> u64 {
    match format {
        wgpu::TextureFormat::Rgba16Float => 8,
        wgpu::TextureFormat::Rgba32Float => 16,
        wgpu::TextureFormat::Rg8Unorm => 2,
        wgpu::TextureFormat::R8Unorm => 1,
        _ => 4,
    }
}

/// Declares one surface's render graph and the action each node maps to.
#[allow(clippy::too_many_arguments)]
fn declare_surface_render_graph(
    surface_format: wgpu::TextureFormat,
    size: (u32, u32),
    offscreen_targets: &[GraphOffscreenTarget],
    chain_inputs: &[PassGraphInput],
    appended_inputs: &[PassGraphInput],
    roles: GraphRoleToggles,
    gbuffer_debug_view: Option<pill_renderer_api::editor::GBufferDebugView>,
    force_depth_prepass: bool,
) -> (RenderGraph, BTreeMap<String, RenderGraphAction>) {
    let mut graph = RenderGraph::new(RENDER_GRAPH_BUDGET_BYTES_PER_PIXEL);
    let mut actions: BTreeMap<String, RenderGraphAction> = BTreeMap::new();

    graph
        .add_resource(RenderGraphResource::external_per_pixel(
            GRAPH_SURFACE,
            RenderGraphResourceKind::Texture,
            format!("{surface_format:?}"),
            size.0,
            size.1,
            texture_format_bytes_per_pixel(surface_format),
        ))
        .add_resource(RenderGraphResource::per_pixel(
            GRAPH_DEPTH,
            RenderGraphResourceKind::Texture,
            "depth32float",
            size.0,
            size.1,
            4,
            true,
        ))
        .add_resource(RenderGraphResource::per_pixel(
            GRAPH_GBUFFER_NORMALS,
            RenderGraphResourceKind::Texture,
            "rgba16float",
            size.0,
            size.1,
            8,
            true,
        ))
        .add_resource(RenderGraphResource::per_pixel(
            GRAPH_GBUFFER_MOTION,
            RenderGraphResourceKind::Texture,
            "rg16float",
            size.0,
            size.1,
            4,
            false,
        ))
        .add_resource(RenderGraphResource::per_pixel(
            GRAPH_GBUFFER_INSTANCE,
            RenderGraphResourceKind::Texture,
            "r32uint",
            size.0,
            size.1,
            4,
            false,
        ))
        .add_resource(RenderGraphResource::frame_wide(
            GRAPH_FRAME_ACCELERATION,
            RenderGraphResourceKind::Buffer,
            "acceleration structures",
            0,
        ))
        .add_resource(RenderGraphResource::frame_wide(
            GRAPH_FRAME_PROVIDER_STATE,
            RenderGraphResourceKind::Buffer,
            "provider gate state",
            0,
        ))
        .add_resource(RenderGraphResource::frame_wide(
            GRAPH_FRAME_PROVIDER_TOGGLES,
            RenderGraphResourceKind::Buffer,
            "provider role toggles",
            0,
        ));

    for (name, width, height, format) in offscreen_targets {
        graph.add_resource(RenderGraphResource::per_pixel(
            format!("offscreen.{name}"),
            RenderGraphResourceKind::Texture,
            format!("{format:?}"),
            *width,
            *height,
            texture_format_bytes_per_pixel(*format),
            false,
        ));
    }

    for (name, bytes_per_pixel, format, keeps_previous_frame) in [
        (GRAPH_GBUFFER_GEOMETRY, 8, "packed uint2", false),
        (GRAPH_GBUFFER_SURFACE, 16, "packed uint4", false),
        (GRAPH_GBUFFER_PREVIOUS, 16, "two packed uint2", true),
        (GRAPH_SHADOW_MASK, 8, "packed uint2 f16 visibility", false),
        (GRAPH_REFLECTION_COLOUR, 8, "packed uint2", false),
        (GRAPH_INDIRECT_DIFFUSE, 8, "packed uint2", false),
        (GRAPH_SHADOW_HISTORY, 16, "two packed uint2", true),
        (GRAPH_INDIRECT_HISTORY, 16, "two packed uint2", true),
        (GRAPH_REFLECTION_HISTORY, 16, "two packed uint2", true),
        (GRAPH_HISTORY_LENGTHS, 8, "two packed u32", true),
    ] {
        graph.add_resource(RenderGraphResource::per_pixel(
            name,
            RenderGraphResourceKind::Buffer,
            format,
            size.0,
            size.1,
            bytes_per_pixel,
            keeps_previous_frame,
        ));
    }
    graph.add_resource(RenderGraphResource::frame_wide(
        GRAPH_TEMPORAL_PARAMS,
        RenderGraphResourceKind::Buffer,
        "temporal parameters",
        32,
    ));
    for role_resource in [
        GRAPH_ROLE_SHADOW,
        GRAPH_ROLE_REFLECTION,
        GRAPH_ROLE_INDIRECT,
        GRAPH_ROLE_OCCLUSION,
    ] {
        graph.add_resource(RenderGraphResource::external_per_pixel(
            role_resource,
            RenderGraphResourceKind::Buffer,
            "role binding",
            size.0,
            size.1,
            0,
        ));
    }

    graph.add_node(
        RenderGraphNode::new(GRAPH_NODE_FRAME_ACCELERATION, RenderGraphNodeKind::Frame, 0)
            .once_per_frame()
            .write(GRAPH_FRAME_ACCELERATION),
    );
    graph.add_node(
        RenderGraphNode::new(
            GRAPH_NODE_FRAME_PROVIDER_GATE,
            RenderGraphNodeKind::Frame,
            1,
        )
        .once_per_frame()
        .read(GRAPH_FRAME_PROVIDER_TOGGLES)
        .write(GRAPH_FRAME_PROVIDER_STATE),
    );
    actions.insert(
        GRAPH_NODE_FRAME_ACCELERATION.to_string(),
        RenderGraphAction::FrameWide,
    );
    actions.insert(
        GRAPH_NODE_FRAME_PROVIDER_GATE.to_string(),
        RenderGraphAction::FrameWide,
    );

    let gbuffer_prepass_needed = gbuffer_debug_view.and_then(|view| view.channel()).is_some()
        || roles.any()
        || force_depth_prepass;
    if gbuffer_prepass_needed {
        graph.add_node(
            RenderGraphNode::new(GRAPH_NODE_GBUFFER_PREPASS, RenderGraphNodeKind::GBuffer, 5)
                .write(GRAPH_DEPTH)
                .write(GRAPH_GBUFFER_NORMALS)
                .write(GRAPH_GBUFFER_MOTION)
                .write(GRAPH_GBUFFER_INSTANCE),
        );
        actions.insert(
            GRAPH_NODE_GBUFFER_PREPASS.to_string(),
            RenderGraphAction::GBufferPrepass,
        );
    }
    if roles.any() {
        graph.add_node(
            RenderGraphNode::new(GRAPH_NODE_GBUFFER_PACK, RenderGraphNodeKind::GBuffer, 6)
                .read(GRAPH_FRAME_ACCELERATION)
                .read(GRAPH_DEPTH)
                .read(GRAPH_GBUFFER_NORMALS)
                .read(GRAPH_GBUFFER_MOTION)
                .read(GRAPH_GBUFFER_INSTANCE)
                .write(GRAPH_GBUFFER_GEOMETRY)
                .write(GRAPH_GBUFFER_SURFACE)
                .write(GRAPH_GBUFFER_PREVIOUS),
        );
        actions.insert(
            GRAPH_NODE_GBUFFER_PACK.to_string(),
            RenderGraphAction::GBufferPack,
        );
    }

    let provider_reads = [GRAPH_FRAME_ACCELERATION, GRAPH_FRAME_PROVIDER_STATE];

    let mut shadows = RenderGraphNode::new(
        GRAPH_NODE_PROVIDER_SHADOWS,
        RenderGraphNodeKind::Provider,
        11,
    );
    for read in provider_reads {
        shadows = shadows.read(read);
    }
    graph.add_node(
        shadows
            .read(GRAPH_GBUFFER_GEOMETRY)
            .read(GRAPH_GBUFFER_SURFACE)
            .write(GRAPH_SHADOW_MASK),
    );
    actions.insert(
        GRAPH_NODE_PROVIDER_SHADOWS.to_string(),
        RenderGraphAction::ProviderShadows,
    );

    let mut reflections = RenderGraphNode::new(
        GRAPH_NODE_PROVIDER_REFLECTIONS,
        RenderGraphNodeKind::Provider,
        12,
    );
    for read in provider_reads {
        reflections = reflections.read(read);
    }
    graph.add_node(
        reflections
            .read(GRAPH_GBUFFER_GEOMETRY)
            .read(GRAPH_GBUFFER_SURFACE)
            .write(GRAPH_REFLECTION_COLOUR),
    );
    actions.insert(
        GRAPH_NODE_PROVIDER_REFLECTIONS.to_string(),
        RenderGraphAction::ProviderReflections,
    );

    let mut indirect = RenderGraphNode::new(
        GRAPH_NODE_PROVIDER_INDIRECT,
        RenderGraphNodeKind::Provider,
        13,
    );
    for read in provider_reads {
        indirect = indirect.read(read);
    }
    graph.add_node(
        indirect
            .read(GRAPH_GBUFFER_GEOMETRY)
            .read(GRAPH_GBUFFER_SURFACE)
            .write(GRAPH_INDIRECT_DIFFUSE),
    );
    actions.insert(
        GRAPH_NODE_PROVIDER_INDIRECT.to_string(),
        RenderGraphAction::ProviderIndirect,
    );

    let mut temporal = RenderGraphNode::new(GRAPH_NODE_TEMPORAL, RenderGraphNodeKind::Temporal, 14);
    if roles.any() {
        temporal = temporal
            .read(GRAPH_GBUFFER_GEOMETRY)
            .read(GRAPH_GBUFFER_SURFACE)
            .read(GRAPH_GBUFFER_PREVIOUS)
            .read(GRAPH_HISTORY_LENGTHS)
            .write(GRAPH_HISTORY_LENGTHS)
            .write(GRAPH_TEMPORAL_PARAMS);
        if roles.shadow {
            temporal = temporal.read(GRAPH_SHADOW_MASK).write(GRAPH_SHADOW_HISTORY);
        }
        if roles.reflection {
            temporal = temporal
                .read(GRAPH_REFLECTION_COLOUR)
                .write(GRAPH_REFLECTION_HISTORY);
        }
        if roles.indirect {
            temporal = temporal
                .read(GRAPH_INDIRECT_DIFFUSE)
                .write(GRAPH_INDIRECT_HISTORY);
        }
    }
    graph.add_node(temporal);
    actions.insert(
        GRAPH_NODE_TEMPORAL.to_string(),
        RenderGraphAction::TemporalAccumulation,
    );

    let mut spatial = RenderGraphNode::new(GRAPH_NODE_SPATIAL, RenderGraphNodeKind::Spatial, 15);
    if roles.any() {
        spatial = spatial
            .read(GRAPH_GBUFFER_GEOMETRY)
            .read(GRAPH_GBUFFER_SURFACE)
            .read(GRAPH_HISTORY_LENGTHS);
        if roles.shadow {
            spatial = spatial
                .read(GRAPH_SHADOW_HISTORY)
                .write(GRAPH_SHADOW_MASK)
                .write(GRAPH_ROLE_SHADOW);
        }
        if roles.reflection {
            spatial = spatial
                .read(GRAPH_REFLECTION_HISTORY)
                .write(GRAPH_REFLECTION_COLOUR)
                .write(GRAPH_ROLE_REFLECTION);
        }
        if roles.indirect {
            spatial = spatial
                .read(GRAPH_INDIRECT_HISTORY)
                .write(GRAPH_INDIRECT_DIFFUSE)
                .write(GRAPH_ROLE_INDIRECT)
                .write(GRAPH_ROLE_OCCLUSION);
        }
    }
    graph.add_node(spatial);
    actions.insert(
        GRAPH_NODE_SPATIAL.to_string(),
        RenderGraphAction::SpatialFilter,
    );

    for (index, input) in chain_inputs.iter().enumerate() {
        let name = format!("chain.{index}.{}", input.label);
        let mut node = RenderGraphNode::new(
            name.clone(),
            RenderGraphNodeKind::RenderingChain,
            100 + index,
        );
        for read in &input.reads {
            node = node.read(read.clone());
        }
        for output in &input.outputs {
            node = node.write(output.clone());
        }
        graph.add_node(node);
        actions.insert(name, RenderGraphAction::RenderingChainPass(index));
    }
    for (index, input) in appended_inputs.iter().enumerate() {
        let name = format!("appended.{index}.{}", input.label);
        let mut node =
            RenderGraphNode::new(name.clone(), RenderGraphNodeKind::Appended, 1000 + index);
        for read in &input.reads {
            node = node.read(read.clone());
        }
        for output in &input.outputs {
            node = node.write(output.clone());
        }
        graph.add_node(node);
        actions.insert(name, RenderGraphAction::AppendedPass(index));
    }

    if let Some(debug_view) = gbuffer_debug_view {
        let mut debug_node = RenderGraphNode::new(
            GRAPH_NODE_GBUFFER_DEBUG,
            RenderGraphNodeKind::DebugView,
            5_000,
        )
        .read(GRAPH_SURFACE)
        .write(GRAPH_SURFACE);
        if let Some(channel) = debug_view.channel() {
            debug_node = debug_node.read(channel.resource_name());
        } else {
            let resource = match debug_view {
                pill_renderer_api::editor::GBufferDebugView::Shadow => Some(GRAPH_ROLE_SHADOW),
                pill_renderer_api::editor::GBufferDebugView::Reflection => {
                    Some(GRAPH_ROLE_REFLECTION)
                }
                pill_renderer_api::editor::GBufferDebugView::Indirect => Some(GRAPH_ROLE_INDIRECT),
                pill_renderer_api::editor::GBufferDebugView::Occlusion => {
                    Some(GRAPH_ROLE_OCCLUSION)
                }
                pill_renderer_api::editor::GBufferDebugView::History => Some(GRAPH_HISTORY_LENGTHS),
                pill_renderer_api::editor::GBufferDebugView::GraphSummary => None,
                _ => None,
            };
            if let Some(resource) = resource {
                debug_node = debug_node.read(resource);
            }
        }
        graph.add_node(debug_node);
        actions.insert(
            GRAPH_NODE_GBUFFER_DEBUG.to_string(),
            RenderGraphAction::GBufferDebugView,
        );
    }

    graph.add_node(
        RenderGraphNode::new(GRAPH_NODE_OVERLAY, RenderGraphNodeKind::Overlay, 10_000)
            .read(GRAPH_SURFACE)
            .read(GRAPH_DEPTH)
            .write(GRAPH_SURFACE),
    );
    actions.insert(
        GRAPH_NODE_OVERLAY.to_string(),
        RenderGraphAction::OverlayAndUi,
    );

    (graph, actions)
}

/// A declared-order resolution used when a game's pass graph contains a
/// dependency cycle: it runs every node as declared, which is what the renderer
/// did before the graph existed.
fn linear_graph_resolution(graph: &RenderGraph) -> RenderGraphResolution {
    let mut nodes: Vec<ResolvedNode> = graph
        .nodes()
        .iter()
        .enumerate()
        .map(|(execution_order, node)| ResolvedNode {
            name: node.name.clone(),
            kind: node.kind,
            declared_order: node.declared_order,
            runs_once_per_frame: node.runs_once_per_frame,
            read_resource_names: node.read_resource_names.clone(),
            write_resource_names: node.write_resource_names.clone(),
            node_state: RenderGraphNodeState::Ran { execution_order },
        })
        .collect();
    nodes.sort_by_key(|node| node.declared_order);
    let resources: Vec<ResolvedResource> = graph
        .resources()
        .iter()
        .map(|resource| ResolvedResource {
            resource: resource.clone(),
            producer: None,
            writers: Vec::new(),
            readers: Vec::new(),
            first_use_index: None,
            last_use_index: None,
        })
        .collect();
    RenderGraphResolution {
        budget_bytes_per_pixel: RENDER_GRAPH_BUDGET_BYTES_PER_PIXEL,
        bytes_per_pixel: 0,
        nodes,
        resources,
        edges: Vec::new(),
    }
}

/// Builds the debug labels that draw one surface's resolved graph summary over
/// the scene view.
fn graph_summary_debug_frame(
    frame: &RenderFrame,
    surface_id: u32,
    resolution: Option<&RenderGraphResolution>,
    viewport: crate::components::RenderViewport,
) -> pill_renderer_api::DebugFrame {
    use pill_renderer_api::{DebugDepth, DebugLabel, LabelAlign, LabelAnchor};

    let mut debug = frame.debug.clone();
    let mut lines = vec![format!("GRAPH SURFACE {surface_id}")];
    if let Some(resolution) = resolution {
        for node in &resolution.nodes {
            lines.push(match &node.node_state {
                RenderGraphNodeState::Ran { .. } => format!("RAN {}", node.name),
                RenderGraphNodeState::Dropped { reason } => {
                    format!("DROP {} {}", node.name, reason)
                }
            });
        }
        let channels: Vec<&str> = resolution
            .resources
            .iter()
            .filter(|resource| {
                resource
                    .resource
                    .name
                    .starts_with(pill_renderer_api::GBUFFER_PREFIX)
                    && resource.producer.is_some()
            })
            .map(|resource| resource.resource.name.as_str())
            .collect();
        lines.push(if channels.is_empty() {
            "CHANNELS none".to_string()
        } else {
            format!("CHANNELS {}", channels.join(" "))
        });
    }
    for (index, text) in lines.into_iter().enumerate() {
        debug.labels.push(DebugLabel {
            anchor: LabelAnchor::Screen {
                x: viewport.x as f32 + 8.0,
                y: viewport.y as f32 + 8.0 + index as f32 * 12.0,
            },
            text,
            color: [0.9, 0.95, 1.0, 1.0],
            depth: DebugDepth::OnTop,
            editor_only: true,
            scale: 0.8,
            align: LabelAlign::Left,
            background: Some([0.0, 0.0, 0.0, 0.65]),
        });
    }
    debug
}

impl Renderer {
    /// Logs one surface's appended passes when the set changed.
    ///
    /// The line names the surface and every pass that ran on it, so a suite can
    /// read where an appended pass drew instead of inferring it from pixels.
    fn note_append_passes(target: &mut SurfaceTarget, appended_passes: &[ResolvedPass]) {
        let comma_separated_pass_names = appended_passes
            .iter()
            .map(|pass| pass.name.as_str())
            .collect::<Vec<&str>>()
            .join(", ");
        if !target
            .appended_log
            .record_if_changed(comma_separated_pass_names.clone())
        {
            return;
        }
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
            render_graph_report: RenderGraphReport::new(),
        })
    }

    /// Rebuilds the acceleration structures the frame's ray tracing reads.
    ///
    /// A frame with ray tracing off does nothing here, and so does a frame
    /// whose structures could not be built: without structures the frame loses
    /// its ray-traced effects but still draws.
    #[cfg(ray_tracing_enabled)]
    fn build_acceleration_structures(
        &mut self,
        render_queue: &[QueuedDraw],
        frame_instances: &[pill_renderer_api::RenderInstance],
        lights: &pill_renderer_api::LightBlock,
        settings: &pill_renderer_api::RayTracingSettings,
        frame_sequence: u32,
    ) {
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

    /// Does nothing in a build without the ray tracing feature.
    #[cfg(not(ray_tracing_enabled))]
    fn build_acceleration_structures(
        &mut self,
        _render_queue: &[QueuedDraw],
        _frame_instances: &[pill_renderer_api::RenderInstance],
        _lights: &pill_renderer_api::LightBlock,
        _settings: &pill_renderer_api::RayTracingSettings,
        _frame_sequence: u32,
    ) {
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

    fn render_graph_json(&self) -> Option<String> {
        if self.render_graph_report.surface_count() == 0 {
            None
        } else {
            Some(self.render_graph_report.to_json())
        }
    }

    fn request_render_graph_capture(&mut self, frames: u32) {
        self.state.request_render_graph_capture(frames);
    }

    fn render_graph_capture_json(&self) -> Option<String> {
        if self.render_graph_report.has_capture() {
            Some(self.render_graph_report.to_json())
        } else {
            None
        }
    }

    fn take_render_graph_changes(&mut self) -> Vec<RenderGraphChange> {
        self.state.render_graph_changes.take()
    }

    fn render(
        &mut self,
        frame: &RenderFrame,
        assets_manager: &AssetManager,
    ) -> Result<FrameOutcome> {
        // One scope for the whole rendering operation, so the frame's steps
        // appear as its subscopes instead of as siblings of each other.
        let _frame_scope = pill_core::profile_scope!("renderer: frame");
        self.render_graph_report = RenderGraphReport::new();
        self.state.render_graph_changes.clear();

        self.state.sync_gpu_profiler_with_capture();
        pill_core::capture::report_channel_state(
            "gpu_draw_calls",
            pill_core::capture::ChannelState::Gathered,
        );
        pill_core::capture::report_channel_state(
            "gpu_render_graph",
            pill_core::capture::ChannelState::Gathered,
        );
        pill_core::capture::report_channel_state(
            "gpu_render_graph_detail",
            pill_core::capture::ChannelState::Gathered,
        );
        let capture_this_frame = self.state.render_graph_capture_frames_remaining > 0;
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
        let sync_scope = pill_core::profile_scope!("renderer: sync assets");
        self.rendering_resources_manager
            .sync(assets_manager, &mut self.state);
        drop(sync_scope);
        let queue_scope = pill_core::profile_scope!("renderer: build queue");
        let render_queue = self
            .rendering_resources_manager
            .build_render_queue(frame, &self.state);
        drop(queue_scope);
        let instances_scope = pill_core::profile_scope!(
            "renderer: build instances",
            [("{} instances", render_queue.len())]
        );
        crate::frame::instance::build_queued_instances(
            &render_queue,
            &frame.instances,
            &mut self.queued_instances,
        );
        drop(instances_scope);
        // Once for the whole frame, before any surface draws: every geometry
        // pass of every surface reads this one buffer, so a frame that draws N
        // surfaces copies the instance bytes once rather than N times.
        let upload_scope = pill_core::profile_scope!("renderer: upload instances");
        self.state.mesh_drawer.upload_instances(
            &self.state.device,
            &self.state.queue,
            &self.queued_instances,
        );
        drop(upload_scope);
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
        // Ask the provider update gate once per frame, before any surface's
        // render graph decides which provider nodes run.
        self.state.provider_host.ask_update_gate(
            crate::providers::ray_tracing::PROVIDER_NAME,
            &frame.provider_toggles,
        );
        let gbuffer_prepass_needed = self.state.force_depth_prepass
            || frame
                .gbuffer_debug_view
                .and_then(|view| view.channel())
                .is_some()
            || graph_role_toggles(&self.state.provider_host, frame).any();
        if gbuffer_prepass_needed {
            self.state.prepare_gbuffer_motion(
                &render_queue,
                &frame.instances,
                &self.queued_instances,
            );
        } else {
            self.state.gbuffer_motion_rows.clear();
        }
        self.metrics.prepare_micros = prepare_started_at.elapsed().as_micros() as u64;
        self.metrics.instance_bytes = (render_queue.len() * std::mem::size_of::<Instance>()) as u64;

        // The scene's sky, as the object the store built for it. Resolved once
        // per frame, because a scene can change its sky between any two frames
        // and nothing about the rendering chain moves when it does. A sky whose material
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

        // Step 4: Plan the primary surface's rendering chain.
        //
        // Planning is cheap because the frame carries a rendering chain generation: the
        // frame resolves its rendering chain only when it changes, and the rendering chain rebuilds
        // its passes only when the generation it was built from changes. An
        // empty rendering chain means the game asked for nothing; it does not ask for the
        // built-in pass, because the code that fills the frame adds that pass
        // itself.
        //
        // This happens on every frame that gets this far, whether or not the
        // primary surface draws, because this is the frame's rendering chain: the log
        // line and the metrics describe the frame, not the window. The rendering chain is
        // always present - it is inserted at build time and detaching it is
        // refused - so the `else` cannot be reached.
        let plan_scope = pill_core::profile_scope!("renderer: plan");
        let Some(primary_target) = self.surface_targets.get_mut(&primary_surface_id) else {
            return Ok(FrameOutcome::Skipped);
        };
        let primary_plan = {
            let rendering_chain_context = self.rendering_resources_manager.rendering_chain_context(
                &mut self.state,
                primary_target.surface.render_format(),
                primary_target.surface.size(),
                &primary_target.depth_texture,
                &mut primary_target.offscreen_targets,
            );
            primary_target.rendering_chain.ensure(
                &frame.passes,
                assets_manager,
                frame.rendering_chain_generation,
                rendering_chain_context,
            );
            let rendering_chain_plan = primary_target.rendering_chain.plan(
                &frame.passes,
                &render_queue,
                self.rendering_resources_manager.shader_handles(),
                &frame_post_materials,
                frame_sky_material,
            );
            primary_target
                .rendering_chain
                .log(&rendering_chain_plan, &self.state.renderer_resource_storage);
            rendering_chain_plan
        };
        self.metrics.passes_with_draws = primary_plan
            .iter()
            .filter(|entry| entry.draw_count() > 0)
            .count() as u32;
        self.metrics.passes = primary_plan.len() as u32;

        drop(plan_scope);

        let submit_started_at = Instant::now();
        let submit_scope = pill_core::profile_scope!("renderer: submit");
        let mut any_presented = false;
        for (id, view_camera, view_transform) in surfaces_to_draw {
            let Some(target) = self.surface_targets.get_mut(&id) else {
                continue;
            };
            // The primary's plan is the one prepared above; every other surface
            // keeps a rendering chain of its own, rebuilt from the same frame here.
            let extra_plan;
            let surface_plan = if id == primary_surface_id {
                primary_plan.as_slice()
            } else {
                let _extra_scope = pill_core::profile_scope!("renderer: extra surface");
                let rendering_chain_context =
                    self.rendering_resources_manager.rendering_chain_context(
                        &mut self.state,
                        target.surface.render_format(),
                        target.surface.size(),
                        &target.depth_texture,
                        &mut target.offscreen_targets,
                    );
                target.rendering_chain.ensure(
                    &frame.passes,
                    assets_manager,
                    frame.rendering_chain_generation,
                    rendering_chain_context,
                );
                extra_plan = target.rendering_chain.plan(
                    &frame.passes,
                    &render_queue,
                    self.rendering_resources_manager.shader_handles(),
                    &frame_post_materials,
                    frame_sky_material,
                );
                extra_plan.as_slice()
            };
            // The passes appended after this surface's rendering chain. Their objects are
            // built by the same rendering chain builder, so they read the same depth
            // buffer and targets a rendering chain pass does.
            let appended_passes = appended_passes_for(frame, SurfaceId(id));
            Self::note_append_passes(target, &appended_passes);
            let appended_plan = if appended_passes.is_empty() {
                Vec::new()
            } else {
                let rendering_chain_context =
                    self.rendering_resources_manager.rendering_chain_context(
                        &mut self.state,
                        target.surface.render_format(),
                        target.surface.size(),
                        &target.depth_texture,
                        &mut target.offscreen_targets,
                    );
                target.appended_rendering_chain.ensure(
                    &appended_passes,
                    assets_manager,
                    frame.rendering_chain_generation,
                    rendering_chain_context,
                );
                target.appended_rendering_chain.plan(
                    &appended_passes,
                    &render_queue,
                    self.rendering_resources_manager.shader_handles(),
                    &[],
                    None,
                )
            };
            // The rendering chain owns opening the surface; an appended pass draws over
            // what it left, so it never clears.
            let mut appended_plan = appended_plan;
            for entry in &mut appended_plan {
                entry.keep_existing_contents();
            }
            let surface_render = self.state.render(
                target,
                SurfacePlans {
                    rendering_chain_passes: surface_plan,
                    appended_passes: &appended_plan,
                },
                frame,
                view_camera,
                view_transform,
                &render_queue,
                self.rendering_resources_manager.shader_handles(),
                capture_this_frame,
            );
            match surface_render {
                Ok((presented, graph)) => {
                    if let Some(result) = graph {
                        self.render_graph_report
                            .insert_surface(id, result.resolution);
                        if let Some(capture) = result.report_capture {
                            self.render_graph_report.insert_capture(id, capture);
                        }
                        if let Some(change) = result.detail_change {
                            self.state.render_graph_changes.push(change);
                        }
                    }
                    if presented {
                        any_presented = true;
                        if !target.presented {
                            target.presented = true;
                            info!(
                                target: telemetry_target::RENDERING,
                                "surface {id} first frame presented"
                            );
                        }
                    }
                }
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
        drop(submit_scope);
        self.metrics.submit_micros = submit_started_at.elapsed().as_micros() as u64;
        if capture_this_frame && self.render_graph_report.has_capture() {
            self.render_graph_report.set_timings_frame_sequence(
                self.state
                    .gpu_profiler
                    .as_ref()
                    .and_then(|profiler| profiler.latest_timing_frame_sequence()),
            );
            self.state.render_graph_capture_frames_remaining = self
                .state
                .render_graph_capture_frames_remaining
                .saturating_sub(1);
            if self.state.render_graph_capture_frames_remaining == 0 {
                if let Some(path) = self.state.render_graph_capture_output_path.clone() {
                    let json = self.render_graph_report.to_json();
                    match std::fs::write(&path, json.as_bytes()) {
                        Ok(()) => info!(
                            target: telemetry_target::RENDERING,
                            path = path.as_str(),
                            bytes = json.len(),
                            "render graph capture written"
                        ),
                        Err(error) => pill_core::warn!(
                            target: telemetry_target::RENDERING,
                            path = path.as_str(),
                            error = %error,
                            "render graph capture unwritten"
                        ),
                    }
                }
            }
        }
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
            target.rendering_chain.invalidate_passes();
            target.render_graph_cache = None;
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
            surface.size(),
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
            gbuffer_targets: GBufferChannelTargets::default(),
            gbuffer_debug_params: None,
            gbuffer_pack_params: None,
            gbuffer_draw_params: None,
            gbuffer_draw_capacity: 0,
            last_graph_resolution: None,
            graph_change_log: ChangeLog::new(),
            gbuffer_prepass_ran: false,
            offscreen_targets: HashMap::new(),
            rendering_chain: GpuRenderingChain::new(),
            appended_rendering_chain: GpuRenderingChain::new(),
            appended_log: ChangeLog::new(),
            camera_handle,
            overlay_targets,
            viewport: None,
            minimized: width == 0 || height == 0,
            ready: true,
            presented: false,
            shadow_mask: None,
            shadow_reported: ChangeLog::new(),
            shadow_frame_count: 0,
            shadow_light_count: 0,
            shadow_casting_count: 0,
            shadow_casting_mask: 0,
            shadow_traced: false,
            reflection_traced: false,
            reflection_colour: None,
            reflection_frame_count: 0,
            reflection_reported: ChangeLog::new(),
            indirect_traced: false,
            indirect_diffuse: None,
            indirect_frame_count: 0,
            indirect_reported: ChangeLog::new(),
            gbuffer_geometry: None,
            gbuffer_surface: None,
            gbuffer_previous: [None, None],
            gbuffer_previous_index: 0,
            previous_view_projection: [[0.0; 4]; 4],
            previous_camera_position: [0.0; 4],
            has_previous_view: false,
            primary_frame_count: 0,
            primary_last_line: ChangeLog::new(),
            traced_buffers_line: ChangeLog::new(),
            render_graph_cache: None,
            dropped_passes_log: ChangeLog::new(),
            gbuffer_prepass_log: ChangeLog::new(),
            temporal_ready_this_frame: false,
            last_history_reset_reason: None,
            gbuffer_channels_created_this_frame: false,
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
            #[cfg(ray_tracing_enabled)]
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
        self.render_graph_report.remove_surface(id.0);
        self.state.render_graph_schedule.remove_surface(id.0);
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
        #[cfg(ray_tracing_enabled)]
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
type GBufferMotionRow = ([[f32; 4]; 3], [[f32; 4]; 3]);

pub struct SharedGpuState {
    /// The per-type cache of every GPU resource - shaders, textures, meshes,
    /// materials and cameras - and the engine parameters table.
    pub(crate) renderer_resource_storage: RendererResourceStorage,
    /// The raw acceleration structures the frame's ray tracing reads, when the
    /// ray tracing path runs.
    ///
    /// It is declared before the device on purpose: its structures have to be
    /// destroyed while the device they were created on still exists, and a
    /// struct's fields drop in declaration order.
    #[cfg(ray_tracing_enabled)]
    pub(crate) ray_tracing: Option<crate::providers::ray_tracing::RayTracingScene>,
    /// The temporal accumulation compute pipelines, built on first use.
    #[cfg(ray_tracing_enabled)]
    temporal_pipelines: Option<crate::providers::ray_tracing::temporal_pass::TemporalPipelines>,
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
    /// The G-buffer prepass and debug-view pipelines shared by every surface.
    gbuffer_renderer: GBufferRenderer,
    /// Whether `PILL_FORCE_DEPTH_PREPASS` forces the prepass every frame.
    force_depth_prepass: bool,
    /// Current and previous model rows for each queue position this frame.
    gbuffer_motion_rows: Vec<GBufferMotionRow>,
    /// Last frame's model rows per entity, for the custom-vertex motion channel.
    gbuffer_previous_rows: HashMap<pill_engine::Entity, [[f32; 4]; 3]>,
    /// The queue every upload and frame submission goes through.
    pub(crate) queue: wgpu::Queue,
    /// Format of the depth buffer each surface owns, and of every geometry
    /// pass's depth attachment.
    pub(crate) depth_format: wgpu::TextureFormat,
    /// Records the geometry passes and holds the instance buffer they read.
    mesh_drawer: MeshDrawer,
    /// GPU timestamps and pipeline statistics, while a connected Tracy profiler
    /// or a capture channel asks for them and the device has the features.
    gpu_profiler: Option<GpuProfiler>,
    /// Whether starting the GPU profiler already failed for this request, so
    /// its warning is reported once rather than every frame.
    gpu_profiler_creation_failed: bool,
    /// How many more drawn frames request a full render graph capture. Zero on
    /// an ordinary frame, so the capture path allocates nothing.
    render_graph_capture_frames_remaining: u32,
    /// Path a game-run capture writes to, from `PILL_RENDER_GRAPH_CAPTURE`.
    render_graph_capture_output_path: Option<String>,
    /// Layout every camera bind group is built from.
    pub(crate) camera_bind_group_layout: wgpu::BindGroupLayout,
    /// The instance the surfaces were created from; a surface attached later
    /// needs it.
    pub(crate) instance: wgpu::Instance,
    /// The adapter the device runs on; a surface attached later is checked
    /// against it.
    pub(crate) adapter: wgpu::Adapter,
    /// Debug drawing, outlines and picking, drawn over every surface's rendering chain.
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
    /// Surface graphs rebuilt in the last drawn frame, waiting for a capture.
    render_graph_changes: RenderGraphChanges,
    /// Per-surface graph versions and how long each has stayed stable.
    render_graph_schedule: RenderGraphCaptureSchedule,
}

/// Drawn frames a surface's graph must stay unchanged before its full detail
/// capture is recorded.
const RENDER_GRAPH_DETAIL_STABLE_DRAWN_FRAMES: u32 = 30;

/// What one drawn frame's graph observation asks the renderer to record.
#[derive(Debug, Default, PartialEq)]
struct RenderGraphObservation {
    /// The summary document when this frame changed the graph's content.
    structure_document: Option<String>,
    /// The version's change frame when a detail capture is due.
    detail_change_frame: Option<u64>,
}

/// Tracks each surface's latest graph document and how long it has stayed
/// unchanged.
#[derive(Default)]
struct RenderGraphCaptureSchedule {
    surfaces: BTreeMap<u32, SurfaceGraphCaptureState>,
}

/// One surface's current graph version.
struct SurfaceGraphCaptureState {
    /// The serialized summary document last observed for this surface.
    document: String,
    /// The capture frame index at which the document last changed.
    change_frame: u64,
    /// Consecutive drawn frames that carried this document.
    stable_drawn_frames: u32,
    /// Whether this version's detail capture was already requested.
    detail_captured: bool,
}

impl RenderGraphCaptureSchedule {
    /// Forgets a detached surface's version.
    fn remove_surface(&mut self, surface_id: u32) {
        self.surfaces.remove(&surface_id);
    }

    /// Observes one drawn surface's graph and returns what to record.
    fn observe(
        &mut self,
        surface_id: u32,
        cache_hit: bool,
        current_frame: u64,
        resolution: &RenderGraphResolution,
        capture_structure: bool,
        capture_detail: bool,
    ) -> RenderGraphObservation {
        let existed = self.surfaces.contains_key(&surface_id);
        let mut changed = false;
        if !existed {
            self.surfaces.insert(
                surface_id,
                SurfaceGraphCaptureState {
                    document: resolution.to_json(surface_id),
                    change_frame: current_frame,
                    stable_drawn_frames: 1,
                    detail_captured: false,
                },
            );
            changed = true;
        } else {
            let state = self
                .surfaces
                .get_mut(&surface_id)
                .expect("the surface state exists");
            if cache_hit {
                state.stable_drawn_frames = state.stable_drawn_frames.saturating_add(1);
            } else {
                let document = resolution.to_json(surface_id);
                if state.document == document {
                    state.stable_drawn_frames = state.stable_drawn_frames.saturating_add(1);
                } else {
                    state.document = document;
                    state.change_frame = current_frame;
                    state.stable_drawn_frames = 1;
                    state.detail_captured = false;
                    changed = true;
                }
            }
        }
        let state = self
            .surfaces
            .get_mut(&surface_id)
            .expect("the surface state exists");
        let mut observation = RenderGraphObservation::default();
        if changed && capture_structure {
            observation.structure_document = Some(state.document.clone());
        }
        if capture_detail
            && !state.detail_captured
            && state.stable_drawn_frames >= RENDER_GRAPH_DETAIL_STABLE_DRAWN_FRAMES
        {
            state.detail_captured = true;
            observation.detail_change_frame = Some(state.change_frame);
        }
        observation
    }
}

/// Surface graph documents a capture has not taken yet.
#[derive(Default)]
struct RenderGraphChanges {
    entries: Vec<RenderGraphChange>,
}

impl RenderGraphChanges {
    /// Queues one graph record.
    fn push(&mut self, change: RenderGraphChange) {
        self.entries.push(change);
    }

    /// Takes the documents recorded since the last take.
    fn take(&mut self) -> Vec<RenderGraphChange> {
        std::mem::take(&mut self.entries)
    }

    /// Drops any document from a frame whose capture did not take it.
    fn clear(&mut self) {
        self.entries.clear();
    }
}

impl SharedGpuState {
    /// Starts or stops the GPU profiler as a connected Tracy profiler or an
    /// explicit GPU capture channel requests it, and reports why it is missing.
    fn sync_gpu_profiler_with_capture(&mut self) {
        let wanted = crate::profiler::gpu_profiling_requested();
        if wanted && self.gpu_profiler.is_none() && !self.gpu_profiler_creation_failed {
            let backend = self.adapter.get_info().backend;
            self.gpu_profiler = create_gpu_profiler(&self.device, &self.queue, backend);
            if self.gpu_profiler.is_none() {
                self.gpu_profiler_creation_failed = true;
            }
        }
        if !wanted {
            self.gpu_profiler = None;
            self.gpu_profiler_creation_failed = false;
            if pill_core::capture::any_sink_selects_channel("gpu_pass_times") {
                pill_core::capture::report_channel_state(
                    "gpu_pass_times",
                    pill_core::capture::ChannelState::Missing {
                        reason: "GPU timing runs only while a capture names \
                                 gpu_pass_times or a Tracy profiler is connected"
                            .to_owned(),
                    },
                );
            }
        }
    }

    /// Asks the next `frames` drawn frames to build a full render graph capture.
    fn request_render_graph_capture(&mut self, frames: u32) {
        self.render_graph_capture_frames_remaining = frames.max(1);
    }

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
        let depth_texture =
            RendererTexture::new_depth_texture(&device, surface.size(), "depth_texture")?;
        // Built inside the error-capture wrapper, like every other object
        // created here: without it, a refused layout would reach wgpu's
        // uncaptured-error handler and take the host down before a
        // `RendererError` could explain it.
        let camera_bind_group_layout = try_run_gpu_work_capturing_errors(&device, || {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("camera_parameters_bind_group_layout"),
                entries: &[
                    uniform_buffer_entry(
                        0,
                        wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                    ),
                    // The ray traced shadow state of the surface. Every lit
                    // shader binds it with the camera, and one that never reads
                    // it pays nothing.
                    uniform_buffer_entry(1, wgpu::ShaderStages::FRAGMENT),
                    // The per-pixel shadow mask the ray tracing pass writes.
                    storage_buffer_entry(2, wgpu::ShaderStages::FRAGMENT, true),
                    // The ray traced reflection state of the surface, read by
                    // the same lit shaders that read the shadow state.
                    uniform_buffer_entry(3, wgpu::ShaderStages::FRAGMENT),
                    // The per-pixel reflected colours the reflection pass
                    // writes, four values per pixel.
                    storage_buffer_entry(4, wgpu::ShaderStages::FRAGMENT, true),
                    // The panorama's texels, and the block saying how the sky
                    // pass draws them: what a surface facing the sky is lit by,
                    // and the light the sky pass draws behind it.
                    storage_buffer_entry(5, wgpu::ShaderStages::FRAGMENT, true),
                    uniform_buffer_entry(6, wgpu::ShaderStages::FRAGMENT),
                    // The ray traced occlusion state of the surface: whether
                    // the pass ran and the size of the buffer that holds one
                    // value per pixel.
                    uniform_buffer_entry(7, wgpu::ShaderStages::FRAGMENT),
                    storage_buffer_entry(8, wgpu::ShaderStages::FRAGMENT, true),
                    // The ray traced indirect diffuse state, read by the same
                    // lit shaders that read the shadow and reflection state.
                    uniform_buffer_entry(9, wgpu::ShaderStages::FRAGMENT),
                    // The radiance each pixel's hemisphere bounced back, one
                    // value per pixel.
                    storage_buffer_entry(10, wgpu::ShaderStages::FRAGMENT, true),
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
        let (render_graph_capture_frames_remaining, render_graph_capture_output_path) =
            render_graph_capture_request_from_environment();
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
            gbuffer_targets: GBufferChannelTargets::default(),
            gbuffer_debug_params: None,
            gbuffer_pack_params: None,
            gbuffer_draw_params: None,
            gbuffer_draw_capacity: 0,
            last_graph_resolution: None,
            graph_change_log: ChangeLog::new(),
            gbuffer_prepass_ran: false,
            offscreen_targets: HashMap::new(),
            rendering_chain: GpuRenderingChain::new(),
            appended_rendering_chain: GpuRenderingChain::new(),
            appended_log: ChangeLog::new(),
            camera_handle,
            overlay_targets,
            viewport: None,
            minimized: width == 0 || height == 0,
            ready: true,
            presented: true,
            shadow_mask: None,
            shadow_reported: ChangeLog::new(),
            shadow_frame_count: 0,
            shadow_light_count: 0,
            shadow_casting_count: 0,
            shadow_casting_mask: 0,
            shadow_traced: false,
            reflection_traced: false,
            reflection_colour: None,
            reflection_frame_count: 0,
            reflection_reported: ChangeLog::new(),
            indirect_traced: false,
            indirect_diffuse: None,
            indirect_frame_count: 0,
            indirect_reported: ChangeLog::new(),
            gbuffer_geometry: None,
            gbuffer_surface: None,
            gbuffer_previous: [None, None],
            gbuffer_previous_index: 0,
            previous_view_projection: [[0.0; 4]; 4],
            previous_camera_position: [0.0; 4],
            has_previous_view: false,
            primary_frame_count: 0,
            primary_last_line: ChangeLog::new(),
            traced_buffers_line: ChangeLog::new(),
            render_graph_cache: None,
            dropped_passes_log: ChangeLog::new(),
            gbuffer_prepass_log: ChangeLog::new(),
            temporal_ready_this_frame: false,
            last_history_reset_reason: None,
            gbuffer_channels_created_this_frame: false,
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
            #[cfg(ray_tracing_enabled)]
            previous_camera_cut: None,
        };
        let gbuffer_renderer = GBufferRenderer::new(
            &device,
            &renderer_resource_storage
                .engine_parameters
                .engine_parameters_bind_group_layout,
            &camera_bind_group_layout,
            depth_format,
            surface_format,
        )?;
        let force_depth_prepass = force_depth_prepass_enabled();
        if force_depth_prepass {
            info!(
                target: telemetry_target::RENDERING,
                "forced depth prepass enabled"
            );
        }
        let state = Self {
            renderer_resource_storage,
            gbuffer_renderer,
            force_depth_prepass,
            gbuffer_motion_rows: Vec::new(),
            gbuffer_previous_rows: HashMap::new(),
            #[cfg(ray_tracing_enabled)]
            ray_tracing: create_ray_tracing_scene(&provider_host, &device, &instance),
            provider_host,
            surface_format,
            device,
            queue,
            depth_format,
            mesh_drawer,
            gpu_profiler,
            gpu_profiler_creation_failed: false,
            render_graph_capture_frames_remaining,
            render_graph_capture_output_path,
            camera_bind_group_layout,
            instance,
            adapter,
            overlay,
            snapshot,
            snapshot_camera,
            ui_renderer,
            frames_since_ui_report: 0,
            render_graph_changes: RenderGraphChanges::default(),
            render_graph_schedule: RenderGraphCaptureSchedule::default(),
            #[cfg(ray_tracing_enabled)]
            temporal_pipelines: None,
        };
        Ok((state, primary))
    }

    /// Records each queued draw's current and previous model rows for the
    /// G-buffer custom-vertex motion channel.
    fn prepare_gbuffer_motion(
        &mut self,
        render_queue: &[QueuedDraw],
        frame_instances: &[pill_renderer_api::RenderInstance],
        queued_instances: &[Instance],
    ) {
        self.gbuffer_motion_rows.clear();
        self.gbuffer_motion_rows.reserve(render_queue.len());
        let mut next_rows = HashMap::with_capacity(self.gbuffer_previous_rows.len());
        for (position, item) in render_queue.iter().enumerate() {
            let model_rows = queued_instances
                .get(position)
                .map(|instance| instance.model_rows);
            let entity = frame_instances
                .get(item.frame_instance_index as usize)
                .map(|instance| instance.entity);
            let (Some(current), Some(entity)) = (model_rows, entity) else {
                self.gbuffer_motion_rows
                    .push(([[0.0; 4]; 3], [[0.0; 4]; 3]));
                continue;
            };
            let previous = self
                .gbuffer_previous_rows
                .get(&entity)
                .copied()
                .unwrap_or(current);
            self.gbuffer_motion_rows.push((current, previous));
            next_rows.insert(entity, current);
        }
        self.gbuffer_previous_rows = next_rows;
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
        // What the UI painter drew, logged every sampled frame so the log
        // stays readable. It counts the game's lists only; the debug labels
        // are not part of the count.
        let draw_count = draw_lists.len() - 1;
        let vertex_count: usize = draw_lists[1..]
            .iter()
            .map(|(draw_list, _)| draw_list.vertices.len())
            .sum();
        self.frames_since_ui_report += 1;
        if self.frames_since_ui_report >= GPU_REPORT_FRAME_INTERVAL {
            self.frames_since_ui_report = 0;
            debug!(
                target: telemetry_target::UI,
                "surface={} draws={} vertices={}",
                surface_id,
                draw_count,
                vertex_count
            );
        }
    }

    /// Draw one surface's frame into `target`: the rendering chain's passes, the overlay,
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
    #[allow(clippy::too_many_arguments)]
    fn render(
        &mut self,
        target: &mut SurfaceTarget,
        plans: SurfacePlans<'_>,
        frame: &RenderFrame,
        camera: &CameraComponent,
        transform: &TransformComponent,
        render_queue: &[QueuedDraw],
        shader_handles: &GpuObjectColumn<RendererShaderHandle>,
        capture: bool,
    ) -> Result<SurfaceRenderOutcome> {
        // Step 1: Acquire the image and prepare everything the passes read.
        let Some(draw) =
            self.begin_surface_frame(target, frame, camera, transform, render_queue)?
        else {
            return Ok((false, None));
        };
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("render_encoder"),
            });
        // Step 2: Resolve this surface's render graph from its inputs (or reuse
        // the cached one), then run the nodes it selected in graph order.
        let graph_execution = self.ensure_surface_render_graph(target, &plans, &draw);
        let capture_structure = pill_core::capture::any_sink_selects_channel("gpu_render_graph");
        let capture_detail =
            pill_core::capture::any_sink_selects_channel("gpu_render_graph_detail");
        let observation = self.render_graph_schedule.observe(
            target.id.0,
            graph_execution.cache_hit,
            pill_core::capture::frame_index(),
            &graph_execution.resolution,
            capture_structure,
            capture_detail,
        );
        if let Some(graph_json) = observation.structure_document {
            self.render_graph_changes.push(RenderGraphChange {
                frame: None,
                surface: target.id.0,
                graph_json,
            });
        }
        let detail_change_frame = observation.detail_change_frame;
        let wants_capture = capture || detail_change_frame.is_some();
        self.report_graph_change(target, &graph_execution.resolution);
        self.report_dropped_graph_passes(target, &graph_execution.resolution);
        target.temporal_ready_this_frame = false;
        for node in graph_execution.resolution.dropped() {
            if let Some(action) = graph_execution.actions.get(&node.name) {
                self.cleanup_dropped_render_graph_node(target, &draw, *action);
            }
        }
        target.gbuffer_prepass_ran = false;
        target.gbuffer_channels_created_this_frame = false;
        target.last_graph_resolution = Some(graph_execution.resolution.clone());
        let mut ran_nodes: Vec<&ResolvedNode> = graph_execution
            .resolution
            .nodes
            .iter()
            .filter(|node| matches!(node.node_state, RenderGraphNodeState::Ran { .. }))
            .collect();
        ran_nodes.sort_by_key(|node| match node.node_state {
            RenderGraphNodeState::Ran { execution_order } => execution_order,
            RenderGraphNodeState::Dropped { .. } => usize::MAX,
        });
        let mut capture_costs: BTreeMap<String, f64> = BTreeMap::new();
        for node in ran_nodes {
            if let Some(action) = graph_execution.actions.get(&node.name) {
                let record_started = wants_capture.then(Instant::now);
                self.execute_render_graph_action(&mut encoder, target, &draw, &plans, *action);
                if let Some(record_started) = record_started {
                    capture_costs.insert(
                        node.name.clone(),
                        record_started.elapsed().as_secs_f64() * 1000.0,
                    );
                }
            }
        }
        let capture_payload = wants_capture.then(|| {
            capture::build_surface_capture(
                self,
                shader_handles,
                target,
                &draw,
                &plans,
                &graph_execution,
                &capture_costs,
            )
        });
        let detail_change = detail_change_frame.map(|change_frame| {
            let capture = capture_payload
                .as_ref()
                .expect("a due detail capture builds its payload")
                .clone();
            let mut report = RenderGraphReport::new();
            report.insert_surface(target.id.0, graph_execution.resolution.clone());
            report.insert_capture(target.id.0, capture);
            report.set_timings_frame_sequence(
                self.gpu_profiler
                    .as_ref()
                    .and_then(|profiler| profiler.latest_timing_frame_sequence()),
            );
            RenderGraphChange {
                frame: Some(change_frame),
                surface: target.id.0,
                graph_json: report.to_json(),
            }
        });
        let report_capture = if capture { capture_payload } else { None };
        // Step 3: Resolve the profiler's queries, submit the commands and
        // present the image.
        self.finish_surface_frame(encoder, draw)?;
        Ok((
            true,
            Some(SurfaceGraphRenderResult {
                resolution: graph_execution.resolution,
                report_capture,
                detail_change,
            }),
        ))
    }

    /// Logs one line per graph change: the nodes that ran, the nodes that were
    /// dropped and the G-buffer channels produced.
    fn report_graph_change(&self, target: &mut SurfaceTarget, resolution: &RenderGraphResolution) {
        let ran: Vec<&str> = resolution
            .nodes
            .iter()
            .filter(|node| matches!(node.node_state, RenderGraphNodeState::Ran { .. }))
            .map(|node| node.name.as_str())
            .collect();
        let dropped: Vec<&str> = resolution
            .dropped()
            .map(|node| node.name.as_str())
            .collect();
        let channels: Vec<&str> = resolution
            .resources
            .iter()
            .filter(|resource| {
                resource.producer.is_some() && resource.resource.name.starts_with("gbuffer.")
            })
            .map(|resource| resource.resource.name.as_str())
            .collect();
        let signature = format!(
            "{}|{}|{}",
            ran.join(","),
            dropped.join(","),
            channels.join(",")
        );
        if !target.graph_change_log.record_if_changed(signature) {
            return;
        }
        let ran_text = ran.join(",");
        let dropped_text = dropped.join(",");
        let channels_text = channels.join(",");
        info!(
            target: telemetry_target::RENDERING,
            surface = target.id.0,
            ran = ran_text.as_str(),
            dropped = dropped_text.as_str(),
            channels = channels_text.as_str(),
            "render graph change"
        );
    }

    /// Reports the chain and appended passes the graph dropped, once per
    /// changed dropped set.
    fn report_dropped_graph_passes(
        &self,
        target: &mut SurfaceTarget,
        resolution: &RenderGraphResolution,
    ) {
        let dropped: Vec<String> = resolution
            .dropped()
            .filter(|node| {
                matches!(
                    node.kind,
                    RenderGraphNodeKind::RenderingChain | RenderGraphNodeKind::Appended
                )
            })
            .map(|node| node.name.clone())
            .collect();
        let signature = dropped.join(", ");
        if !target.dropped_passes_log.record_if_changed(signature) || dropped.is_empty() {
            return;
        }
        let surface = target.id.0;
        let passes = dropped.join(", ");
        info!(
            target: telemetry_target::RENDERING,
            surface,
            passes = passes.as_str(),
            "render graph dropped passes"
        );
    }

    /// Executes one selected graph node's GPU work.
    fn execute_render_graph_action(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        target: &mut SurfaceTarget,
        draw: &SurfaceDraw<'_>,
        plans: &SurfacePlans<'_>,
        action: RenderGraphAction,
    ) {
        match action {
            RenderGraphAction::FrameWide => {}
            RenderGraphAction::GBufferPrepass => {
                self.record_gbuffer_prepass(encoder, target, draw, plans);
            }
            RenderGraphAction::GBufferPack => {
                self.record_gbuffer_pack(encoder, target, draw);
            }
            RenderGraphAction::GBufferDebugView => {
                self.record_gbuffer_debug(encoder, target, draw);
            }
            RenderGraphAction::ProviderShadows => self.trace_surface_shadows(target, draw),
            RenderGraphAction::ProviderReflections => {
                self.report_reflection_switch(target, draw);
                self.trace_surface_reflections(target, draw);
            }
            RenderGraphAction::ProviderIndirect => {
                self.report_indirect_switch(target, draw);
                self.trace_surface_indirect(target, draw);
            }
            RenderGraphAction::TemporalAccumulation => {
                self.record_temporal_accumulation(encoder, target, draw);
            }
            RenderGraphAction::SpatialFilter => {
                self.record_spatial_filter(encoder, target, draw);
            }
            RenderGraphAction::RenderingChainPass(index) => {
                if let Some(entry) = plans.rendering_chain_passes.get(index) {
                    self.record_pass(encoder, entry, target, draw);
                }
            }
            RenderGraphAction::AppendedPass(index) => {
                if let Some(entry) = plans.appended_passes.get(index) {
                    self.record_pass(encoder, entry, target, draw);
                }
            }
            RenderGraphAction::OverlayAndUi => {
                self.record_overlay_and_ui(encoder, target, draw);
            }
        }
    }

    /// Cleans up after a graph node whose output was unread this frame, so a
    /// disabled provider still unbinds its role and logs its switch once.
    fn cleanup_dropped_render_graph_node(
        &mut self,
        target: &mut SurfaceTarget,
        draw: &SurfaceDraw<'_>,
        action: RenderGraphAction,
    ) {
        match action {
            RenderGraphAction::GBufferPack => {
                target.gbuffer_geometry = None;
                target.gbuffer_surface = None;
                target.gbuffer_previous = [None, None];
                target.primary_frame_count = 0;
            }
            RenderGraphAction::ProviderShadows => {
                if self.prepare_shadow_mask(target, draw).is_some() {
                    target.shadow_mask = None;
                    target.shadow_reported.reset();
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
                }
            }
            RenderGraphAction::ProviderReflections => {
                self.report_reflection_switch(target, draw);
                if target.reflection_traced {
                    let _ = self.prepare_reflection_colour(target, draw);
                    target.reflection_colour = None;
                    target.reflection_frame_count = 0;
                    if let Some(camera) = self
                        .renderer_resource_storage
                        .cameras
                        .get_mut(draw.camera_handle)
                    {
                        camera.bind_role(
                            &self.device,
                            &self.queue,
                            Role::ReflectionColour,
                            None,
                            (0, 0),
                        );
                    }
                } else {
                    self.trace_surface_reflections(target, draw);
                }
            }
            RenderGraphAction::ProviderIndirect => {
                self.report_indirect_switch(target, draw);
                if target.indirect_traced {
                    let _ = self.prepare_indirect_buffers(target, draw);
                    target.indirect_diffuse = None;
                    target.indirect_frame_count = 0;
                    if let Some(camera) = self
                        .renderer_resource_storage
                        .cameras
                        .get_mut(draw.camera_handle)
                    {
                        camera.bind_role(
                            &self.device,
                            &self.queue,
                            Role::IndirectDiffuse,
                            None,
                            (0, 0),
                        );
                        camera.bind_role(
                            &self.device,
                            &self.queue,
                            Role::AmbientOcclusion,
                            None,
                            (0, 0),
                        );
                    }
                } else {
                    self.trace_surface_indirect(target, draw);
                }
            }
            RenderGraphAction::TemporalAccumulation
            | RenderGraphAction::SpatialFilter
            | RenderGraphAction::RenderingChainPass(_)
            | RenderGraphAction::AppendedPass(_)
            | RenderGraphAction::OverlayAndUi
            | RenderGraphAction::FrameWide
            | RenderGraphAction::GBufferPrepass
            | RenderGraphAction::GBufferDebugView => {}
        }
    }

    /// Returns the surface's resolved render graph, rebuilding it only when an
    /// input changed.
    fn ensure_surface_render_graph(
        &mut self,
        target: &mut SurfaceTarget,
        plans: &SurfacePlans<'_>,
        draw: &SurfaceDraw<'_>,
    ) -> SurfaceGraphExecution {
        let roles = graph_role_toggles(&self.provider_host, draw.frame);
        let chain_inputs: Vec<PassGraphInput> = plans
            .rendering_chain_passes
            .iter()
            .map(|entry| pass_graph_input(entry, roles))
            .collect();
        let appended_inputs: Vec<PassGraphInput> = plans
            .appended_passes
            .iter()
            .map(|entry| pass_graph_input(entry, roles))
            .collect();
        let gbuffer_debug_view = draw
            .frame
            .gbuffer_debug_view
            .filter(|_| draw.frame.editor_views.contains(&SurfaceId(target.id.0)));
        let key = surface_graph_input_key(
            self,
            draw,
            roles,
            gbuffer_debug_view,
            &chain_inputs,
            &appended_inputs,
        );
        if let Some(cache) = target
            .render_graph_cache
            .as_ref()
            .filter(|cache| cache.key == key)
        {
            let mut execution = cache.execution.clone();
            execution.cache_hit = true;
            execution.changed_fields.clear();
            return execution;
        }
        let changed_fields =
            key.changed_fields(target.render_graph_cache.as_ref().map(|cache| &cache.key));
        let size = (draw.size.0.max(1), draw.size.1.max(1));
        let offscreen_targets =
            graph_offscreen_targets(target, size, &chain_inputs, &appended_inputs);
        let (graph, actions) = declare_surface_render_graph(
            target.surface.render_format(),
            size,
            &offscreen_targets,
            &chain_inputs,
            &appended_inputs,
            roles,
            gbuffer_debug_view,
            self.force_depth_prepass,
        );
        let roots = [
            GRAPH_NODE_OVERLAY,
            GRAPH_NODE_FRAME_ACCELERATION,
            GRAPH_NODE_FRAME_PROVIDER_GATE,
        ];
        let resolution = match graph.resolve(&roots) {
            Ok(resolution) => resolution,
            Err(error) => {
                pill_core::warn!(
                    target: telemetry_target::RENDERING,
                    surface = target.id.0,
                    "the render graph could not be ordered: {error}; running its declared order"
                );
                linear_graph_resolution(&graph)
            }
        };
        let execution = SurfaceGraphExecution {
            resolution,
            actions,
            roles,
            cache_hit: false,
            changed_fields,
        };
        target.render_graph_cache = Some(SurfaceGraphCache {
            key,
            execution: execution.clone(),
        });
        execution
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
        ) && self
            .provider_host
            .provider_runs(crate::providers::ray_tracing::PROVIDER_NAME);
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
            target.shadow_reported.reset();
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
            target.shadow_reported.reset();
            target.shadow_frame_count = 0;
        }
        self.report_traced_buffers(target, size);
        Some((buffer, size))
    }

    /// Reports how many pixels the mask found shadowed, once per state of the
    /// switch.
    fn report_shadow_evidence(&mut self, target: &mut SurfaceTarget) {
        if target.shadow_reported.has_recorded_value() || target.shadow_frame_count < 4 {
            return;
        }
        let surface = target.id.0;
        let Some(mask) = target.shadow_mask.as_ref() else {
            return;
        };
        target.shadow_reported.record_if_changed(true);
        let byte_count = mask.byte_count(SHADOW_BYTES_PER_PIXEL);
        let Some((shadowed_per_light, pixels)) = read_buffers_blocking(
            &self.device,
            &self.queue,
            "shadow evidence",
            &[(&mask.buffer, byte_count)],
            |readbacks| {
                let packed_words: &[u32] = bytemuck::cast_slice(readbacks[0]);
                let mut shadowed_per_light = [0usize; 4];
                for pair in packed_words.as_chunks::<2>().0 {
                    let visibilities = unpack_shadow_visibility([pair[0], pair[1]]);
                    for (index, visibility) in visibilities.iter().enumerate() {
                        if *visibility < 0.5 {
                            shadowed_per_light[index] += 1;
                        }
                    }
                }
                (shadowed_per_light, packed_words.len() / 2)
            },
        ) else {
            return;
        };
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
            pixels,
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
        ) && self
            .provider_host
            .provider_runs(crate::providers::ray_tracing::PROVIDER_NAME);
        if requested != target.reflection_traced {
            target.reflection_traced = requested;
            target.reflection_reported.reset();
            let surface = target.id.0;
            info!(
                target: telemetry_target::RENDERING,
                enabled = requested,
                surface,
                "ray traced reflections switch"
            );
        }
        if !requested || target.reflection_reported.has_recorded_value() {
            return;
        }
        // Say it once per run: a machine that cannot trace reports that once
        // instead of on every frame.
        #[cfg(not(ray_tracing_enabled))]
        {
            target.reflection_reported.record_if_changed(true);
            pill_core::warn!(
                target: telemetry_target::RENDERING,
                "ray traced reflections are off: this build has no ray tracing path"
            );
        }
        #[cfg(ray_tracing_enabled)]
        if self.ray_tracing.is_none() {
            target.reflection_reported.record_if_changed(true);
            pill_core::warn!(
                target: telemetry_target::RENDERING,
                "ray traced reflections are off: this build or adapter has no ray tracing path"
            );
        }
    }

    /// Makes this surface's reflection raw buffer match the frame: one packed
    /// `uint2` per surface pixel while the pass runs, and none while it does
    /// not. The reflection dispatch writes the raw value, the temporal pass
    /// accumulates it and the spatial filter writes the denoised value back;
    /// the role binds that buffer.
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
        ) || !self
            .provider_host
            .provider_runs(crate::providers::ray_tracing::PROVIDER_NAME)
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
            target.reflection_reported.reset();
            target.reflection_frame_count = 0;
        }
        self.report_traced_buffers(target, size);
        Some(buffer)
    }

    /// Reports how many pixels the reflection pass lit, once per state of the
    /// switch.
    fn report_reflection_evidence(&mut self, target: &mut SurfaceTarget) {
        if target.reflection_reported.has_recorded_value() || target.reflection_frame_count < 4 {
            return;
        }
        let surface = target.id.0;
        let Some(colour) = target.reflection_colour.as_ref() else {
            return;
        };
        target.reflection_reported.record_if_changed(true);
        let byte_count = colour.byte_count(REFLECTION_BYTES_PER_PIXEL);
        let Some((lit, pixels)) = read_buffers_blocking(
            &self.device,
            &self.queue,
            "reflection evidence",
            &[(&colour.buffer, byte_count)],
            |readbacks| {
                // The second word's high half says whether the ray reached
                // geometry, so a picture with no reflections in it is
                // distinguishable from one whose rays all left the scene.
                let reflection_values: &[[u32; 2]] = bytemuck::cast_slice(readbacks[0]);
                let lit = reflection_values
                    .iter()
                    .filter(|value| f16_bits_to_f32((value[1] >> 16) as u16) >= 0.5)
                    .count();
                (lit, reflection_values.len())
            },
        ) else {
            return;
        };
        info!(
            target: telemetry_target::RENDERING,
            lit, pixels, surface, "ray traced reflections"
        );
    }

    /// Records one surface's reflection dispatch, when the frame asked for
    /// ray-traced reflections and this build can trace them.
    ///
    /// A frame that did not ask, a build without the feature, or a device that
    /// cannot trace leaves the surface's lit shaders on the stand-in, the
    /// shading the renderer draws when it traces no rays.
    fn trace_surface_reflections(&mut self, target: &mut SurfaceTarget, draw: &SurfaceDraw<'_>) {
        #[cfg_attr(not(ray_tracing_enabled), allow(unused_variables))]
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
        #[cfg(ray_tracing_enabled)]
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
                renderer_resource_storage
                    .texel_buffers
                    .get(&view.texture.0)
                    .map(
                        |panorama| crate::providers::ray_tracing::acceleration::SkySample {
                            panorama,
                            exposure: view.exposure,
                            tint: view.tint,
                            rotation_degrees: view.rotation_degrees,
                            irradiance: view.irradiance,
                        },
                    )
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
                    if target.reflection_reported.record_if_changed(true) {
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
            // The lit pass reads the denoised value the temporal and spatial
            // passes write back into this buffer after the raw dispatch and
            // bind here.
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
        let running = self
            .provider_host
            .provider_runs(crate::providers::ray_tracing::PROVIDER_NAME);
        let requested = wanted && running;
        if requested != target.indirect_traced {
            if requested {
                target.history_switch_pending = true;
            }
            target.indirect_traced = requested;
            target.indirect_reported.reset();
            let surface = target.id.0;
            info!(
                target: telemetry_target::RENDERING,
                enabled = requested,
                surface,
                "ray traced indirect lighting switch"
            );
        }
        if !wanted || running || target.indirect_reported.has_recorded_value() {
            return;
        }
        // The game asked for traced indirect light and the provider is not
        // running: say why once, so a scene left on the analytic ambient is not
        // a mystery. A pass that fails after the provider started reports that
        // itself, in `trace_surface_indirect`.
        target.indirect_reported.record_if_changed(true);
        let reason = self
            .provider_host
            .startup_decision(crate::providers::ray_tracing::PROVIDER_NAME)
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
        ) || !self
            .provider_host
            .provider_runs(crate::providers::ray_tracing::PROVIDER_NAME)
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
            target.indirect_reported.reset();
            target.indirect_frame_count = 0;
        }
        self.report_traced_buffers(target, size);
        Some(buffer)
    }

    /// Reports how many pixels the indirect pass traced and how many it found
    /// occluded, once per state of the switch.
    fn report_indirect_evidence(&mut self, target: &mut SurfaceTarget) {
        if target.indirect_reported.has_recorded_value() || target.indirect_frame_count < 4 {
            return;
        }
        let surface = target.id.0;
        let Some(indirect) = target.indirect_diffuse.as_ref() else {
            return;
        };
        let Some(gbuffer) = target.gbuffer_surface.as_ref() else {
            return;
        };
        target.indirect_reported.record_if_changed(true);
        let indirect_byte_count = indirect.byte_count(INDIRECT_DIFFUSE_BYTES_PER_PIXEL);
        let gbuffer_byte_count = gbuffer.byte_count(GBUFFER_SURFACE_BYTES_FOR_EVIDENCE);
        let Some((traced, occluded, pixels)) = read_buffers_blocking(
            &self.device,
            &self.queue,
            "indirect evidence",
            &[
                (&indirect.buffer, indirect_byte_count),
                (&gbuffer.buffer, gbuffer_byte_count),
            ],
            |readbacks| {
                // A pixel is traced when its primary G-buffer distance is not
                // negative. The packed visibility (the high half of the second
                // word) below one was occluded by geometry.
                let indirect_values: &[[u32; 2]] = bytemuck::cast_slice(readbacks[0]);
                let surface_values: &[[u32; 4]] = bytemuck::cast_slice(readbacks[1]);
                let traced = surface_values
                    .iter()
                    .filter(|pixel| f32::from_bits(pixel[0]) >= 0.0)
                    .count();
                let occluded = indirect_values
                    .iter()
                    .filter(|pixel| f16_bits_to_f32((pixel[1] >> 16) as u16) < 0.999)
                    .count();
                (traced, occluded, indirect_values.len())
            },
        ) else {
            return;
        };
        info!(
            target: telemetry_target::RENDERING,
            traced,
            occluded,
            pixels,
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
        #[cfg_attr(not(ray_tracing_enabled), allow(unused_variables))]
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
        #[cfg(ray_tracing_enabled)]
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
                renderer_resource_storage
                    .texel_buffers
                    .get(&view.texture.0)
                    .map(
                        |panorama| crate::providers::ray_tracing::acceleration::SkySample {
                            panorama,
                            exposure: view.exposure,
                            tint: view.tint,
                            rotation_degrees: view.rotation_degrees,
                            irradiance: view.irradiance,
                        },
                    )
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
                    if target.indirect_reported.record_if_changed(true) {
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
        // The evidence line is read back from buffers the GPU has finished
        // writing: a few frames have to pass after the switch before the count
        // describes whole dispatches rather than the one in flight.
        target.indirect_frame_count = target.indirect_frame_count.saturating_add(1);
        self.report_indirect_evidence(target);
    }

    /// Prepares the surface's G-buffer buffers when any traced role runs, and
    /// reports the surface's total traced-buffer allocation.
    #[cfg_attr(not(ray_tracing_enabled), allow(dead_code))]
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
        if !any_role
            || !self
                .provider_host
                .provider_runs(crate::providers::ray_tracing::PROVIDER_NAME)
        {
            target.gbuffer_geometry = None;
            target.gbuffer_surface = None;
            target.gbuffer_previous = [None, None];
            target.primary_frame_count = 0;
            target.primary_last_line.reset();
            target.traced_buffers_line.reset();
            return None;
        }
        #[cfg_attr(not(ray_tracing_enabled), allow(unused_variables))]
        let size = (draw.size.0.max(1), draw.size.1.max(1));
        #[cfg(ray_tracing_enabled)]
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
            use crate::providers::ray_tracing::gbuffer::{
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
        #[cfg(ray_tracing_enabled)]
        {
            if geometry_rebuilt || surface_rebuilt || previous_0_rebuilt || previous_1_rebuilt {
                target.primary_frame_count = 0;
                target.primary_last_line.reset();
                target.has_previous_view = false;
            }
            self.report_traced_buffers(target, size);
            let previous = if target.gbuffer_previous_index == 0 {
                previous_0
            } else {
                previous_1
            };
            Some((geometry, surface_buffer, previous, size))
        }
        #[cfg(not(ray_tracing_enabled))]
        {
            None
        }
    }

    /// The packed-record allocation is owned by the pack node now; no traced
    /// per-surface buffer report is emitted.
    fn report_traced_buffers(&self, _target: &mut SurfaceTarget, _size: (u32, u32)) {}

    /// Records the temporal accumulation for this surface's traced signals and
    /// prepares the ping-pong buffers the spatial filter reads next.
    #[cfg(ray_tracing_enabled)]
    fn record_temporal_accumulation(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        target: &mut SurfaceTarget,
        draw: &SurfaceDraw<'_>,
    ) {
        use crate::providers::ray_tracing::temporal::{
            is_camera_cut, light_block_changed, winning_reset_reason, CameraCutState,
            CameraProjection, ResetFlags,
        };
        use crate::providers::ray_tracing::temporal_pass::{
            TemporalParams, TemporalPipelines, RESET_MODE_FULL, RESET_MODE_NONE, RESET_MODE_RELIGHT,
        };

        target.temporal_ready_this_frame = false;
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
                target.temporal_params =
                    Some(TemporalPipelines::create_temporal_params_buffer(device));
            }
            let prepare_pair = |pair: &mut [Option<SurfaceBuffer>; 2],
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
            renderer_rebuilt: target.history_start_pending,
            surface_resized: target.history_resize_pending,
            role_switched: target.history_switch_pending,
            ..Default::default()
        };
        target.history_start_pending = false;
        target.history_resize_pending = false;
        target.history_switch_pending = false;
        if let Some(previous_epoch) = target.previous_restore_epoch {
            if previous_epoch != draw.frame.restore_epoch {
                flags.restore_epoch_moved = true;
            }
        }
        target.previous_restore_epoch = Some(draw.frame.restore_epoch);
        if let Some(previous_lights) = target.previous_light_block {
            if light_block_changed(&previous_lights, &draw.frame.lights) {
                flags.light_block_changed = true;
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
                    vertical_field_of_view_degrees: draw.camera_component.vertical_fov,
                    view_distance: draw.camera_component.far,
                }
            });
        if let Some(current_camera) = camera_state {
            if let Some(previous_camera) = target.previous_camera_cut {
                if is_camera_cut(&previous_camera, &current_camera) {
                    flags.camera_cut = true;
                }
            }
            target.previous_camera_cut = Some(current_camera);
        }
        let reason = winning_reset_reason(flags);
        if let Some(reason) = reason {
            target.last_history_reset_reason = Some(reason.as_str().to_string());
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
        let casting =
            crate::providers::ray_tracing::trace_pipeline::casting_lights(&draw.frame.lights);
        let traced_mask = crate::providers::ray_tracing::trace_pipeline::lights_traced_this_frame(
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
        target.temporal_ready_this_frame = true;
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
        }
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
        }
    }

    /// Records the edge-aware spatial filter for this surface's traced signals
    /// over the histories the temporal node wrote, then binds the reflection
    /// role and advances the ping-pong index.
    #[cfg(ray_tracing_enabled)]
    fn record_spatial_filter(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        target: &mut SurfaceTarget,
        draw: &SurfaceDraw<'_>,
    ) {
        if !target.temporal_ready_this_frame {
            return;
        }
        target.temporal_ready_this_frame = false;
        if !target.shadow_traced && !target.indirect_traced && !target.reflection_traced {
            return;
        }
        let size = (draw.size.0.max(1), draw.size.1.max(1));
        let previous_index = target.history_index;
        let next_index = 1 - previous_index;
        let Some(params_buffer) = target.temporal_params.as_ref() else {
            return;
        };
        let Some((gbuffer_geometry, gbuffer_surface)) = primary_gbuffer_buffers(target) else {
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
        let Some(pipelines) = self.temporal_pipelines.as_ref() else {
            return;
        };
        let device = &self.device;
        if let (Some(shadow_current), Some(_shadow_history_prev), Some(shadow_history_out)) =
            (shadow_current, shadow_history_prev, shadow_history_out)
        {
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
        if let (Some(raw_indirect), Some(_history_prev), Some(history_out)) =
            (indirect_raw, indirect_history_prev, indirect_history_out)
        {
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
        if let (Some(raw_reflection), Some(_history_prev), Some(history_out)) = (
            reflection_raw,
            reflection_history_prev,
            reflection_history_out,
        ) {
            let spatial_bind_group = pipelines.spatial_reflection_bind_group(
                device,
                params_buffer,
                &gbuffer_geometry,
                &gbuffer_surface,
                &history_out,
                &raw_reflection,
                &lengths_out,
            );
            pipelines.record_spatial_reflection(encoder, &spatial_bind_group, size);
            role_reflection = Some(raw_reflection);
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
    #[cfg(not(ray_tracing_enabled))]
    fn record_temporal_accumulation(
        &mut self,
        _encoder: &mut wgpu::CommandEncoder,
        target: &mut SurfaceTarget,
        _draw: &SurfaceDraw<'_>,
    ) {
        target.temporal_ready_this_frame = false;
    }

    /// Does nothing in a build without the ray tracing feature.
    #[cfg(not(ray_tracing_enabled))]
    fn record_spatial_filter(
        &mut self,
        _encoder: &mut wgpu::CommandEncoder,
        _target: &mut SurfaceTarget,
        _draw: &SurfaceDraw<'_>,
    ) {
    }

    /// Records one surface's shadow dispatch and points its lit shaders at the
    /// mask, when the frame asked for ray-traced shadows and this build can
    /// trace them.
    ///
    /// A frame that did not ask, a build without the feature, or a device that
    /// cannot trace leaves the surface's camera bound to the stand-in, the
    /// shading the renderer draws when it traces no rays.
    fn trace_surface_shadows(&mut self, target: &mut SurfaceTarget, draw: &SurfaceDraw<'_>) {
        #[cfg_attr(not(ray_tracing_enabled), allow(unused_variables))]
        let Some((buffer, size)) = self.prepare_shadow_mask(target, draw) else {
            return;
        };
        #[cfg(ray_tracing_enabled)]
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
            let casting =
                crate::providers::ray_tracing::trace_pipeline::casting_lights(&draw.frame.lights);
            let light_count = draw.frame.lights.directional_count() as u32;
            if target.shadow_light_count != light_count
                || target.shadow_casting_count != casting.count
                || target.shadow_casting_mask != casting.mask
            {
                target.shadow_light_count = light_count;
                target.shadow_casting_count = casting.count;
                target.shadow_casting_mask = casting.mask;
                target.shadow_reported.reset();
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
                    if target.shadow_reported.record_if_changed(true) {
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
        let acquire_scope = pill_core::profile_scope!("renderer: acquire surface");
        let Some(image) = target.surface.acquire(&self.device)? else {
            return Ok(None);
        };
        drop(acquire_scope);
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
            self.renderer_resource_storage
                .texel_buffers
                .get(&view.texture.0)
                .map(|panorama| {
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
            profiler.begin_frame(&self.device, &self.queue, frame.sequence);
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

    /// Record one pass of the rendering chain into `encoder`.
    ///
    /// A pass whose target or camera is gone records nothing: the rendering chain log
    /// already named the pass that could not be built.
    fn record_pass(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        entry: &PassPlan,
        target: &SurfaceTarget,
        draw: &SurfaceDraw,
    ) {
        let _pass_scope = pill_core::profile_scope!(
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
        let pass_pipeline =
            pass_index.and_then(|index| match target.rendering_chain.passes().get(index) {
                Some(PassSlot::Drawable(pass)) => Some(&pass.pipeline),
                _ => None,
            });
        self.mesh_drawer.record_draw_commands(
            encoder,
            &self.renderer_resource_storage,
            label,
            pass_pipeline,
            color_attachments,
            depth_attachment(
                &target.depth_texture.texture_view,
                clear && !target.gbuffer_prepass_ran,
            ),
            camera,
            render_queue,
            ranges,
            draw.viewport,
            self.gpu_profiler.as_ref(),
        );
        timed
    }

    /// Records this frame's raster G-buffer prepass: the opaque geometry passes
    /// into the channel textures and shared depth.
    fn record_gbuffer_prepass(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        target: &mut SurfaceTarget,
        draw: &SurfaceDraw<'_>,
        plans: &SurfacePlans<'_>,
    ) {
        match target
            .gbuffer_targets
            .ensure_channel_textures(&self.device, draw.size)
        {
            Ok(created) => target.gbuffer_channels_created_this_frame = created,
            Err(error) => {
                pill_core::warn!(
                    target: telemetry_target::RENDERING,
                    surface = target.id.0,
                    "G-buffer channels unavailable: {error}"
                );
                return;
            }
        }
        let ranges: Vec<crate::rendering_chain::DrawRange> = plans
            .rendering_chain_passes
            .iter()
            .filter_map(|entry| match entry {
                PassPlan::Geometry { ranges, opaque, .. } if *opaque => Some(ranges.clone()),
                _ => None,
            })
            .flatten()
            .collect();
        if ranges.is_empty() {
            return;
        }
        let mode = draw
            .frame
            .gbuffer_debug_view
            .map(|view| view.name().to_string())
            .unwrap_or_else(|| "off".to_string());
        if target.gbuffer_prepass_log.record_if_changed(mode.clone()) {
            info!(
                target: telemetry_target::RENDERING,
                surface = target.id.0,
                mode = mode.as_str(),
                "gbuffer prepass"
            );
        }
        let Some(camera) = self
            .renderer_resource_storage
            .cameras
            .get(draw.camera_handle)
        else {
            return;
        };
        let Some(normals) = target.gbuffer_targets.normals_texture.as_ref() else {
            return;
        };
        let Some(motion) = target.gbuffer_targets.motion_texture.as_ref() else {
            return;
        };
        let Some(instance) = target.gbuffer_targets.instance_texture.as_ref() else {
            return;
        };
        let stride = gbuffer_draw_param_stride(&self.device);
        let mut draw_param_slots = vec![u32::MAX; draw.render_queue.len()];
        let mut draw_params: Vec<GBufferDrawParams> = Vec::new();
        for range in &ranges {
            for (offset, item) in draw.render_queue
                [range.queue_range.start as usize..range.queue_range.end as usize]
                .iter()
                .enumerate()
            {
                let queue_index = range.queue_range.start + offset as u32;
                let Some(shader) = self.renderer_resource_storage.shaders.get(item.shader) else {
                    continue;
                };
                if shader.gbuffer_path() == GBufferPrepassPath::Default
                    || draw_param_slots[queue_index as usize] != u32::MAX
                {
                    continue;
                }
                let (current_rows, previous_rows) = self
                    .gbuffer_motion_rows
                    .get(queue_index as usize)
                    .copied()
                    .unwrap_or(([[0.0; 4]; 3], [[0.0; 4]; 3]));
                let current_model = gbuffer_model_matrix(current_rows);
                let previous_model = gbuffer_model_matrix(previous_rows);
                let previous_from_current = previous_model * current_model.inverse();
                let previous_view_projection = if target.has_previous_view {
                    target.previous_view_projection
                } else {
                    camera
                        .parameters_data
                        .view_projection_matrix
                        .to_cols_array_2d()
                };
                let slot = draw_params.len() as u32;
                draw_params.push(GBufferDrawParams {
                    instance_id: [queue_index, 0, 0, 0],
                    current_model: current_model.to_cols_array_2d(),
                    previous_model: previous_model.to_cols_array_2d(),
                    previous_view_projection,
                    previous_from_current: previous_from_current.to_cols_array_2d(),
                    viewport_offset_and_size: [
                        draw.viewport.x as f32,
                        draw.viewport.y as f32,
                        draw.viewport.width as f32,
                        draw.viewport.height as f32,
                    ],
                });
                draw_param_slots[queue_index as usize] = slot;
            }
        }
        if !draw_params.is_empty() {
            if target.gbuffer_draw_capacity < draw_params.len()
                || target.gbuffer_draw_params.is_none()
            {
                let capacity = draw_params.len().max(16);
                target.gbuffer_draw_params =
                    Some(self.device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("gbuffer_draw_params"),
                        size: (capacity * stride as usize) as u64,
                        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    }));
                target.gbuffer_draw_capacity = capacity;
            }
            if let Some(buffer) = target.gbuffer_draw_params.as_ref() {
                let mut bytes = vec![0u8; draw_params.len() * stride as usize];
                let struct_size = std::mem::size_of::<GBufferDrawParams>();
                for (index, params) in draw_params.iter().enumerate() {
                    let offset = index * stride as usize;
                    bytes[offset..offset + struct_size].copy_from_slice(bytemuck::bytes_of(params));
                }
                self.queue.write_buffer(buffer, 0, &bytes);
            }
        }
        self.mesh_drawer.record_gbuffer_prepass_draws(
            &self.device,
            encoder,
            &self.renderer_resource_storage,
            self.gbuffer_renderer.prepass_pipeline(),
            &normals.texture_view,
            &motion.texture_view,
            &instance.texture_view,
            &target.depth_texture.texture_view,
            camera,
            draw.render_queue,
            &ranges,
            draw.viewport,
            target.gbuffer_draw_params.as_ref(),
            &draw_param_slots,
            stride,
        );
        target.remember_view(camera);
        target.gbuffer_prepass_ran = true;
    }

    /// Records the editor's G-buffer channel debug view over the surface.
    fn record_gbuffer_debug(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        target: &mut SurfaceTarget,
        draw: &SurfaceDraw<'_>,
    ) {
        use pill_renderer_api::editor::GBufferDebugView;

        let Some(view) = draw.frame.gbuffer_debug_view else {
            return;
        };
        if view.channel().is_some() {
            let channel_texture = match view {
                GBufferDebugView::Depth => Some(&target.depth_texture),
                _ => target.gbuffer_targets.texture_for(view),
            };
            let Some(channel_texture) = channel_texture else {
                return;
            };
            self.gbuffer_renderer.record_debug_view(
                &self.device,
                encoder,
                &draw.view,
                draw.viewport,
                view,
                channel_texture,
            );
            return;
        }
        let (buffer, words_per_pixel, mode) = match view {
            GBufferDebugView::Shadow => (
                target.shadow_mask.as_ref().map(|buffer| &buffer.buffer),
                2,
                0u32,
            ),
            GBufferDebugView::Reflection => (
                target
                    .reflection_colour
                    .as_ref()
                    .map(|buffer| &buffer.buffer),
                2,
                1u32,
            ),
            GBufferDebugView::Indirect => (
                target
                    .indirect_diffuse
                    .as_ref()
                    .map(|buffer| &buffer.buffer),
                2,
                2u32,
            ),
            GBufferDebugView::Occlusion => (
                target
                    .indirect_diffuse
                    .as_ref()
                    .map(|buffer| &buffer.buffer),
                2,
                3u32,
            ),
            GBufferDebugView::History => (
                target.history_lengths[target.history_index]
                    .as_ref()
                    .map(|buffer| &buffer.buffer),
                1,
                4u32,
            ),
            GBufferDebugView::GraphSummary => return,
            _ => return,
        };
        if target.gbuffer_debug_params.is_none() {
            target.gbuffer_debug_params =
                Some(self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("gbuffer_debug_params"),
                    size: std::mem::size_of::<GBufferDebugParams>() as u64,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }));
        }
        let Some(params_buffer) = target.gbuffer_debug_params.as_ref() else {
            return;
        };
        let params = GBufferDebugParams {
            surface_size: [draw.size.0, draw.size.1, 0, 0],
            viewport_offset: [draw.viewport.x, draw.viewport.y, 0, 0],
            words_per_pixel,
            debug_mode: mode,
            pad: [0, 0],
        };
        self.queue
            .write_buffer(params_buffer, 0, bytemuck::bytes_of(&params));
        self.gbuffer_renderer.record_storage_debug(
            &self.device,
            encoder,
            &draw.view,
            draw.viewport,
            params_buffer,
            buffer.unwrap_or_else(|| self.gbuffer_renderer.fallback_storage()),
        );
    }

    /// Records the raster-to-packed-record pack dispatch.
    fn record_gbuffer_pack(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        target: &mut SurfaceTarget,
        draw: &SurfaceDraw<'_>,
    ) {
        #[cfg(not(ray_tracing_enabled))]
        {
            let _ = (encoder, target, draw);
        }
        #[cfg(ray_tracing_enabled)]
        {
            if !self
                .provider_host
                .provider_runs(crate::providers::ray_tracing::PROVIDER_NAME)
            {
                return;
            }
            let Some((geometry, surface_buffer, previous, _size)) =
                self.prepare_primary_buffers(target, draw)
            else {
                return;
            };
            let Some(normals) = target.gbuffer_targets.normals_texture.as_ref() else {
                return;
            };
            let Some(motion) = target.gbuffer_targets.motion_texture.as_ref() else {
                return;
            };
            let Some(instance) = target.gbuffer_targets.instance_texture.as_ref() else {
                return;
            };
            let Some(scene) = self.ray_tracing.as_ref() else {
                return;
            };
            let Some(instances) = scene.traced_instance_buffer() else {
                return;
            };
            let Some(camera) = self
                .renderer_resource_storage
                .cameras
                .get(draw.camera_handle)
            else {
                return;
            };
            if target.gbuffer_pack_params.is_none() {
                target.gbuffer_pack_params =
                    Some(self.device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("gbuffer_pack_params"),
                        size: std::mem::size_of::<GBufferParityParams>() as u64,
                        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    }));
            }
            let Some(params_buffer) = target.gbuffer_pack_params.as_ref() else {
                return;
            };
            let parameters = &camera.parameters_data;
            let params = GBufferParityParams {
                inverse_view_projection: parameters
                    .inverse_view_projection_matrix
                    .to_cols_array_2d(),
                camera_position: [
                    parameters.camera_position.x,
                    parameters.camera_position.y,
                    parameters.camera_position.z,
                    parameters.camera_position.w,
                ],
                surface_size: [draw.size.0, draw.size.1],
                viewport_offset: [draw.viewport.x, draw.viewport.y],
                viewport_size: [draw.viewport.width, draw.viewport.height],
                pad0: [0, 0],
                pad1: [0, 0, 0, 0],
            };
            self.queue
                .write_buffer(params_buffer, 0, bytemuck::bytes_of(&params));
            self.gbuffer_renderer.record_pack_dispatch(
                &self.device,
                encoder,
                params_buffer,
                &target.depth_texture.texture_view,
                &normals.texture_view,
                &motion.texture_view,
                &instance.texture_view,
                instances,
                &geometry,
                &surface_buffer,
                &previous,
                (draw.viewport.width, draw.viewport.height),
            );
            target.remember_view(camera);
            target.gbuffer_previous_index = 1 - target.gbuffer_previous_index;
            target.primary_frame_count = target.primary_frame_count.saturating_add(1);
        }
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
        let Some(PassSlot::Drawable(pass)) = target.rendering_chain.passes().get(*pass_index)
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
        // which the rendering chain may have scaled down.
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
                &self
                    .renderer_resource_storage
                    .engine_parameters
                    .engine_parameters_bind_group,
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

    /// Record the overlay and the UI over the rendering chain's picture.
    fn record_overlay_and_ui(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        target: &mut SurfaceTarget,
        draw: &SurfaceDraw,
    ) {
        let surface_id = draw.surface_id;
        // Over the rendering chain's picture: outlines, debug lines and labels, gizmos,
        // and the pick buffer when this surface has picks waiting.
        let overlay_scope = pill_core::profile_scope!("renderer: overlay");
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
        let graph_summary_debug;
        let debug_for_labels = if is_editor_view
            && draw.frame.gbuffer_debug_view
                == Some(pill_renderer_api::editor::GBufferDebugView::GraphSummary)
        {
            graph_summary_debug = graph_summary_debug_frame(
                draw.frame,
                draw.surface_id,
                target.last_graph_resolution.as_ref(),
                draw.viewport,
            );
            &graph_summary_debug
        } else {
            &draw.frame.debug
        };
        let labels = overlay::label_list(
            debug_for_labels,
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
        drop(overlay_scope);
        // The debug labels and the game's UI, over the rendering chain's picture,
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
        }
        // Step 2: Submit the frame's commands. This is the last step of the
        // frame that can fail while creating GPU objects. wgpu validates a
        // command buffer when it is submitted, and a validation failure would
        // otherwise reach the uncaptured-error handler as a panic.
        //
        // The providers' work goes first, at this one submission point: a dispatch
        // a provider recorded writes what this frame's passes read, so it has to
        // reach the queue before them.
        let queue_submit_scope = pill_core::profile_scope!("renderer: queue submit");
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
        drop(queue_submit_scope);
        // Step 3: Hand the image to the surface, then close the profiler's
        // frame.
        let present_scope = pill_core::profile_scope!("renderer: present");
        self.queue.present(draw.image);
        drop(present_scope);
        if let Some(profiler) = &mut self.gpu_profiler {
            profiler.end_frame();
        }
        Ok(())
    }

    /// Whether this run builds acceleration structures, which a mesh buffer
    /// needs an extra usage for.
    #[cfg(ray_tracing_enabled)]
    pub(crate) fn traces_rays(&self) -> bool {
        self.ray_tracing.is_some()
    }

    /// Always `false` in a build without the ray tracing feature.
    #[cfg(not(ray_tracing_enabled))]
    pub(crate) fn traces_rays(&self) -> bool {
        false
    }

    /// Marks a mesh's acceleration structure stale, because its buffers were
    /// rewritten or replaced.
    #[cfg(ray_tracing_enabled)]
    pub(crate) fn mesh_structure_changed(&mut self, mesh: crate::resources::RendererMeshHandle) {
        if let Some(scene) = self.ray_tracing.as_mut() {
            scene.mark_mesh_changed(mesh);
        }
    }

    /// Does nothing in a build without the ray tracing feature.
    #[cfg(not(ray_tracing_enabled))]
    pub(crate) fn mesh_structure_changed(&mut self, _mesh: crate::resources::RendererMeshHandle) {}

    /// Forgets a mesh's acceleration structure, because the mesh is gone.
    #[cfg(ray_tracing_enabled)]
    pub(crate) fn mesh_structure_removed(&mut self, mesh: crate::resources::RendererMeshHandle) {
        if let Some(scene) = self.ray_tracing.as_mut() {
            scene.forget_removed_mesh(mesh);
        }
    }

    /// Does nothing in a build without the ray tracing feature.
    #[cfg(not(ray_tracing_enabled))]
    pub(crate) fn mesh_structure_removed(&mut self, _mesh: crate::resources::RendererMeshHandle) {}
}

/// Creates the raw acceleration structures, when the ray tracing provider runs.
///
/// The decision is the one [`Surface::create`] logged: the host asked the gates
/// once, so the structures and the startup line cannot disagree.
#[cfg(ray_tracing_enabled)]
fn create_ray_tracing_scene(
    provider_host: &crate::providers::ProviderHost,
    device: &wgpu::Device,
    instance: &wgpu::Instance,
) -> Option<crate::providers::ray_tracing::RayTracingScene> {
    if !provider_host.provider_runs(crate::providers::ray_tracing::PROVIDER_NAME) {
        return None;
    }
    match crate::providers::ray_tracing::RayTracingScene::new(device, instance) {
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

/// Draw a scene snapshot's instances through the frame's own rendering chain, into the
/// target its output asks for.
///
/// The instances arrive as one frame's worth, so the rendering chain resolves them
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
    crate::frame::instance::build_queued_instances(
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
        .light_block;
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
            let ranges = [crate::rendering_chain::DrawRange {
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
                // The instance index is the request's own position, so a
                // texel's value names the instance its caller sent.
                draw_mesh_runs(
                    &mut pass,
                    &renderer.state.renderer_resource_storage,
                    render_queue
                        .iter()
                        .map(|item| (item.mesh, item.frame_instance_index)),
                );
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

/// The GPU profiler GPU timing asks for (a connected Tracy profiler or a
/// capture channel), or `None` when nobody asks or the device lacks the
/// features.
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
        pill_core::capture::report_channel_state(
            "gpu_pass_times",
            pill_core::capture::ChannelState::Missing {
                reason: "renderer has no timestamp or pipeline statistics queries".to_owned(),
            },
        );
        if crate::profiler::pipeline_statistics_requested() {
            pill_core::capture::report_channel_state(
                pill_core::capture::Channel::GPU_PIPELINE_STATISTICS.as_str(),
                pill_core::capture::ChannelState::Missing {
                    reason: "renderer has no timestamp or pipeline statistics queries".to_owned(),
                },
            );
        }
        pill_core::warn!(
            target: telemetry_target::RENDERING,
            "GPU timing was requested, but this device has no timestamp or pipeline statistics queries"
        );
        return None;
    }
    pill_core::capture::report_channel_state(
        "gpu_pass_times",
        pill_core::capture::ChannelState::Gathered,
    );
    if crate::profiler::pipeline_statistics_requested() {
        pill_core::capture::report_channel_state(
            pill_core::capture::Channel::GPU_PIPELINE_STATISTICS.as_str(),
            pill_core::capture::ChannelState::Gathered,
        );
    }
    pill_core::info!(
        target: telemetry_target::RENDERING,
        "GPU profiling on: pass timings as a metric series every frame"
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
fn force_depth_prepass_enabled() -> bool {
    if let Some(value) = std::env::var_os("PILL_FORCE_DEPTH_PREPASS") {
        let value = value.to_string_lossy();
        return !matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "no" | "off"
        );
    }
    env!("PILL_FORCE_DEPTH_PREPASS_BAKED") == "1"
}

/// The game-run render graph capture request from the environment.
///
/// `PILL_RENDER_GRAPH_CAPTURE` names the output path, or `1` for
/// `render_graph_capture.json` in the process working directory.
/// `PILL_RENDER_GRAPH_CAPTURE_FRAMES` waits for the Nth drawn frame and writes
/// that frame's document; it defaults to one.
fn render_graph_capture_request_from_environment() -> (u32, Option<String>) {
    let Some(value) = std::env::var_os("PILL_RENDER_GRAPH_CAPTURE") else {
        return (0, None);
    };
    let text = value.to_string_lossy();
    let trimmed = text.trim();
    if trimmed.is_empty()
        || matches!(
            trimmed.to_ascii_lowercase().as_str(),
            "0" | "false" | "no" | "off"
        )
    {
        return (0, None);
    }
    let path = if trimmed == "1" {
        "render_graph_capture.json".to_string()
    } else {
        trimmed.to_string()
    };
    let frames = std::env::var("PILL_RENDER_GRAPH_CAPTURE_FRAMES")
        .ok()
        .and_then(|value| value.trim().parse::<u32>().ok())
        .filter(|frames| *frames > 0)
        .unwrap_or(1);
    info!(
        target: telemetry_target::RENDERING,
        path = path.as_str(),
        frames,
        "render graph capture armed"
    );
    (frames, Some(path))
}

fn gbuffer_model_matrix(rows: [[f32; 4]; 3]) -> pill_core::math::Matrix4f {
    use pill_core::math::{Matrix4f, Vector4f};
    let column = |index: usize| {
        [
            rows[0][index],
            rows[1][index],
            rows[2][index],
            if index == 3 { 1.0 } else { 0.0 },
        ]
    };
    Matrix4f::from_cols(
        Vector4f::from(column(0)),
        Vector4f::from(column(1)),
        Vector4f::from(column(2)),
        Vector4f::from(column(3)),
    )
}

fn gbuffer_draw_param_stride(device: &wgpu::Device) -> u32 {
    let alignment = device.limits().min_uniform_buffer_offset_alignment.max(1);
    let size = std::mem::size_of::<GBufferDrawParams>() as u32;
    size.div_ceil(alignment) * alignment
}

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
/// A pass may declare a target the rendering chain scaled - the bloom prefilter writes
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

    fn graph_test_pass(
        label: &'static str,
        outputs: Vec<PassOutput<'static>>,
        reads: Vec<&'static str>,
        clear: bool,
        tests_depth: bool,
    ) -> PassPlan<'static> {
        PassPlan::Fullscreen {
            label,
            pass_index: 0,
            outputs,
            reads,
            clear,
            tests_depth,
            material: None,
        }
    }

    #[test]
    fn a_planned_pass_becomes_graph_reads_and_writes() {
        let geometry = PassPlan::Geometry {
            label: "opaque",
            render_queue: &[],
            ranges: Vec::new(),
            outputs: vec![PassOutput::Surface],
            reads: vec!["depth"],
            clear: true,
            opaque: true,
            pass_index: None,
        };
        let geometry_input = pass_graph_input(&geometry, GraphRoleToggles::default());
        assert_eq!(geometry_input.outputs, vec!["surface".to_string()]);
        assert_eq!(geometry_input.reads, vec![GRAPH_DEPTH.to_string()]);
        assert!(geometry_input.clear);

        let post = graph_test_pass(
            "post",
            vec![PassOutput::Offscreen("lit")],
            vec!["depth", "bloom"],
            false,
            false,
        );
        let roles = GraphRoleToggles {
            shadow: false,
            reflection: true,
            indirect: false,
        };
        let post_input = pass_graph_input(&post, roles);
        assert_eq!(post_input.outputs, vec!["offscreen.lit".to_string()]);
        assert_eq!(
            post_input.reads,
            vec![
                GRAPH_DEPTH.to_string(),
                "offscreen.bloom".to_string(),
                GRAPH_ROLE_REFLECTION.to_string(),
                "offscreen.lit".to_string(),
            ],
            "a loading pass reads its own target and the enabled role"
        );
    }

    #[test]
    fn the_declared_graph_drops_unread_passes_and_orders_dependencies() {
        let chain_inputs = vec![
            PassGraphInput {
                label: "opaque".to_string(),
                outputs: vec!["surface".to_string()],
                reads: vec![GRAPH_DEPTH.to_string()],
                clear: true,
            },
            PassGraphInput {
                label: "bloom".to_string(),
                outputs: vec!["offscreen.lit".to_string()],
                reads: vec![GRAPH_DEPTH.to_string()],
                clear: true,
            },
            PassGraphInput {
                label: "post".to_string(),
                outputs: vec!["surface".to_string()],
                reads: vec![
                    GRAPH_DEPTH.to_string(),
                    "offscreen.lit".to_string(),
                    "surface".to_string(),
                ],
                clear: false,
            },
            PassGraphInput {
                label: "unused".to_string(),
                outputs: vec!["offscreen.unused".to_string()],
                reads: vec![GRAPH_DEPTH.to_string()],
                clear: true,
            },
        ];
        let offscreen_targets = [
            ("lit".to_string(), 16, 16, wgpu::TextureFormat::Rgba16Float),
            (
                "unused".to_string(),
                16,
                16,
                wgpu::TextureFormat::Rgba16Float,
            ),
        ];
        let (graph, _actions) = declare_surface_render_graph(
            wgpu::TextureFormat::Bgra8Unorm,
            (16, 16),
            &offscreen_targets,
            &chain_inputs,
            &[],
            GraphRoleToggles::default(),
            None,
            false,
        );
        let resolution = graph
            .resolve(&[
                GRAPH_NODE_OVERLAY,
                GRAPH_NODE_FRAME_ACCELERATION,
                GRAPH_NODE_FRAME_PROVIDER_GATE,
            ])
            .expect("the declared surface graph resolves");
        assert_eq!(
            resolution.execution_order(),
            vec![
                GRAPH_NODE_FRAME_ACCELERATION,
                GRAPH_NODE_FRAME_PROVIDER_GATE,
                "chain.0.opaque",
                "chain.1.bloom",
                "chain.2.post",
                GRAPH_NODE_OVERLAY,
            ]
        );
        let dropped: Vec<&str> = resolution
            .dropped()
            .map(|node| node.name.as_str())
            .collect();
        assert!(dropped.contains(&"chain.3.unused"), "{dropped:?}");
        assert!(resolution.ran(GRAPH_NODE_OVERLAY));
        assert!(!resolution.ran(GRAPH_NODE_PROVIDER_SHADOWS));
    }

    #[test]
    fn the_gbuffer_prepass_runs_only_when_a_debug_view_reads_a_channel() {
        let chain_inputs = vec![PassGraphInput {
            label: "opaque".to_string(),
            outputs: vec!["surface".to_string()],
            reads: vec![GRAPH_DEPTH.to_string()],
            clear: true,
        }];
        let (graph, _actions) = declare_surface_render_graph(
            wgpu::TextureFormat::Bgra8Unorm,
            (16, 16),
            &[],
            &chain_inputs,
            &[],
            GraphRoleToggles::default(),
            None,
            false,
        );
        let resolution = graph
            .resolve(&[
                GRAPH_NODE_OVERLAY,
                GRAPH_NODE_FRAME_ACCELERATION,
                GRAPH_NODE_FRAME_PROVIDER_GATE,
            ])
            .expect("the graph without a debug view resolves");
        assert!(
            !resolution.ran(GRAPH_NODE_GBUFFER_PREPASS),
            "no consumer means no prepass"
        );

        let (graph, actions) = declare_surface_render_graph(
            wgpu::TextureFormat::Bgra8Unorm,
            (16, 16),
            &[],
            &chain_inputs,
            &[],
            GraphRoleToggles::default(),
            Some(pill_renderer_api::editor::GBufferDebugView::Normals),
            false,
        );
        let resolution = graph
            .resolve(&[
                GRAPH_NODE_OVERLAY,
                GRAPH_NODE_FRAME_ACCELERATION,
                GRAPH_NODE_FRAME_PROVIDER_GATE,
            ])
            .expect("the debug-view graph resolves");
        assert!(resolution.ran(GRAPH_NODE_GBUFFER_PREPASS));
        assert!(resolution.ran(GRAPH_NODE_GBUFFER_DEBUG));
        let order = resolution.execution_order();
        let prepass = order
            .iter()
            .position(|name| *name == GRAPH_NODE_GBUFFER_PREPASS)
            .expect("prepass runs");
        let chain = order
            .iter()
            .position(|name| *name == "chain.0.opaque")
            .expect("chain runs");
        let debug = order
            .iter()
            .position(|name| *name == GRAPH_NODE_GBUFFER_DEBUG)
            .expect("debug view runs");
        let overlay = order
            .iter()
            .position(|name| *name == GRAPH_NODE_OVERLAY)
            .expect("overlay runs");
        assert!(
            prepass < chain && chain < debug && debug < overlay,
            "{order:?}"
        );
        assert_eq!(
            actions.get(GRAPH_NODE_GBUFFER_PREPASS),
            Some(&RenderGraphAction::GBufferPrepass)
        );
        assert_eq!(
            actions.get(GRAPH_NODE_GBUFFER_DEBUG),
            Some(&RenderGraphAction::GBufferDebugView)
        );
    }

    #[test]
    fn enabled_roles_select_the_provider_and_temporal_chain() {
        let chain_inputs = vec![PassGraphInput {
            label: "opaque".to_string(),
            outputs: vec!["surface".to_string()],
            reads: vec![GRAPH_DEPTH.to_string(), GRAPH_ROLE_SHADOW.to_string()],
            clear: true,
        }];
        let (graph, actions) = declare_surface_render_graph(
            wgpu::TextureFormat::Bgra8Unorm,
            (16, 16),
            &[],
            &chain_inputs,
            &[],
            GraphRoleToggles {
                shadow: true,
                reflection: false,
                indirect: false,
            },
            None,
            false,
        );
        let resolution = graph
            .resolve(&[
                GRAPH_NODE_OVERLAY,
                GRAPH_NODE_FRAME_ACCELERATION,
                GRAPH_NODE_FRAME_PROVIDER_GATE,
            ])
            .expect("the role graph resolves");
        for node in [
            GRAPH_NODE_GBUFFER_PREPASS,
            GRAPH_NODE_GBUFFER_PACK,
            GRAPH_NODE_PROVIDER_SHADOWS,
            GRAPH_NODE_TEMPORAL,
            GRAPH_NODE_SPATIAL,
            GRAPH_NODE_OVERLAY,
        ] {
            assert!(resolution.ran(node), "{node} should run");
        }
        assert!(!resolution.ran(GRAPH_NODE_PROVIDER_REFLECTIONS));
        assert!(!resolution.ran(GRAPH_NODE_PROVIDER_INDIRECT));
        assert_eq!(resolution.bytes_per_pixel, 92);
        assert!(resolution.bytes_per_pixel <= resolution.budget_bytes_per_pixel);
        assert_eq!(
            actions.get(GRAPH_NODE_SPATIAL),
            Some(&RenderGraphAction::SpatialFilter)
        );
    }

    #[test]
    fn the_forced_prepass_runs_without_a_debug_view_or_role() {
        let chain_inputs = vec![PassGraphInput {
            label: "opaque".to_string(),
            outputs: vec!["surface".to_string()],
            reads: vec![GRAPH_DEPTH.to_string()],
            clear: true,
        }];
        let (graph, actions) = declare_surface_render_graph(
            wgpu::TextureFormat::Bgra8Unorm,
            (16, 16),
            &[],
            &chain_inputs,
            &[],
            GraphRoleToggles::default(),
            None,
            true,
        );
        let resolution = graph
            .resolve(&[
                GRAPH_NODE_OVERLAY,
                GRAPH_NODE_FRAME_ACCELERATION,
                GRAPH_NODE_FRAME_PROVIDER_GATE,
            ])
            .expect("the forced graph resolves");
        assert!(resolution.ran(GRAPH_NODE_GBUFFER_PREPASS));
        assert_eq!(
            actions.get(GRAPH_NODE_GBUFFER_PREPASS),
            Some(&RenderGraphAction::GBufferPrepass)
        );
        assert_eq!(
            resolution.execution_order().last().copied(),
            Some(GRAPH_NODE_OVERLAY)
        );
    }

    fn resolved_surface_graph(extra_pass: bool) -> RenderGraphResolution {
        let mut chain_inputs = vec![PassGraphInput {
            label: "opaque".to_string(),
            outputs: vec!["surface".to_string()],
            reads: vec![GRAPH_DEPTH.to_string()],
            clear: true,
        }];
        if extra_pass {
            chain_inputs.push(PassGraphInput {
                label: "transparent".to_string(),
                outputs: vec!["surface".to_string()],
                reads: vec![GRAPH_DEPTH.to_string()],
                clear: false,
            });
        }
        let (graph, _) = declare_surface_render_graph(
            wgpu::TextureFormat::Bgra8Unorm,
            (16, 16),
            &[],
            &chain_inputs,
            &[],
            GraphRoleToggles::default(),
            None,
            false,
        );
        graph
            .resolve(&[
                GRAPH_NODE_OVERLAY,
                GRAPH_NODE_FRAME_ACCELERATION,
                GRAPH_NODE_FRAME_PROVIDER_GATE,
            ])
            .expect("the surface graph resolves")
    }

    #[test]
    fn render_graph_structure_records_deduplicate_unchanged_content() {
        let resolution = resolved_surface_graph(false);
        let mut schedule = RenderGraphCaptureSchedule::default();

        let first = schedule.observe(3, false, 0, &resolution, true, false);
        let structure = first
            .structure_document
            .expect("the first graph emits a structure record");
        assert!(structure.contains("\"schema_version\":1"), "{structure}");
        assert!(structure.contains("\"surface_id\":3"), "{structure}");
        assert!(structure.contains("\"captured\":false"), "{structure}");
        assert_eq!(first.detail_change_frame, None);

        let repeated_miss = schedule.observe(3, false, 1, &resolution, true, false);
        assert_eq!(repeated_miss, RenderGraphObservation::default());
        let cache_hit = schedule.observe(3, true, 2, &resolution, true, false);
        assert_eq!(cache_hit, RenderGraphObservation::default());
    }

    #[test]
    fn detail_capture_waits_for_thirty_stable_frames_and_uses_the_change_frame() {
        let resolution = resolved_surface_graph(false);
        let mut schedule = RenderGraphCaptureSchedule::default();

        let first = schedule.observe(7, false, 10, &resolution, false, true);
        assert_eq!(first.detail_change_frame, None);
        let capture_frame = 10 + u64::from(RENDER_GRAPH_DETAIL_STABLE_DRAWN_FRAMES - 1);
        for frame in 11..capture_frame {
            assert_eq!(
                schedule.observe(7, true, frame, &resolution, false, true),
                RenderGraphObservation::default(),
                "frame {frame} was captured too early"
            );
        }
        let due = schedule.observe(7, true, capture_frame, &resolution, false, true);
        assert_eq!(due.detail_change_frame, Some(10));
        let later = schedule.observe(7, true, capture_frame + 1, &resolution, false, true);
        assert_eq!(later.detail_change_frame, None);
    }

    #[test]
    fn a_graph_that_keeps_changing_gets_no_detail_capture() {
        let first = resolved_surface_graph(false);
        let second = resolved_surface_graph(true);
        let mut schedule = RenderGraphCaptureSchedule::default();

        schedule.observe(1, false, 0, &first, true, true);
        for frame in 1..=40 {
            let resolution = if frame % 10 == 0 { &second } else { &first };
            let observation = schedule.observe(1, false, frame, resolution, true, true);
            assert_eq!(
                observation.detail_change_frame, None,
                "a changed graph captured at frame {frame}"
            );
        }
    }

    #[test]
    fn a_new_version_records_structure_first_and_detail_at_its_change_frame() {
        let first = resolved_surface_graph(false);
        let second = resolved_surface_graph(true);
        let mut schedule = RenderGraphCaptureSchedule::default();

        let initial = schedule.observe(2, false, 3, &first, true, true);
        assert!(initial.structure_document.is_some());
        assert_eq!(initial.detail_change_frame, None);

        let changed = schedule.observe(2, false, 50, &second, true, true);
        assert!(changed.structure_document.is_some());
        assert_eq!(changed.detail_change_frame, None);
        let capture_frame = 50 + u64::from(RENDER_GRAPH_DETAIL_STABLE_DRAWN_FRAMES - 1);
        for frame in 51..capture_frame {
            assert_eq!(
                schedule
                    .observe(2, true, frame, &second, true, true)
                    .detail_change_frame,
                None
            );
        }
        let due = schedule.observe(2, true, capture_frame, &second, true, true);
        assert_eq!(due.detail_change_frame, Some(50));
        assert_eq!(due.structure_document, None);
    }

    #[test]
    fn detail_documents_are_captured_with_the_profiler_timings() {
        let resolution = resolved_surface_graph(false);
        let frame_context = crate::render_graph::FrameContext {
            frame_sequence: 42,
            ..Default::default()
        };
        let mut report = RenderGraphReport::new();
        report.insert_surface(9, resolution.clone());
        report.insert_capture(9, SurfaceCapture::new(frame_context));
        report.set_timings_frame_sequence(Some(77));
        let detail = report.to_json();
        assert!(detail.contains("\"captured\":true"), "{detail}");
        assert!(
            detail.contains("\"timings\":{\"frame_sequence\":77}"),
            "{detail}"
        );
        assert!(detail.contains("\"frame_sequence\":42"), "{detail}");
        let structure = resolution.to_json(9);
        assert!(structure.contains("\"captured\":false"), "{structure}");
    }

    #[test]
    fn the_detail_wait_outlives_the_gpu_timing_delay() {
        assert!(
            RENDER_GRAPH_DETAIL_STABLE_DRAWN_FRAMES as usize > crate::profiler::FRAMES_IN_FLIGHT
        );
    }
}
