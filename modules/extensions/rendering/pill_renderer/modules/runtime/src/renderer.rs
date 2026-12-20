//! # Responsibilities
//! - Owns the device and the surfaces, and draws a frame's pipelines. It names no pass itself.

// Standard library
use std::collections::BTreeMap;

// External crates
use pill_core::info;
use pill_core::platform::Instant;
use pill_core::telemetry::telemetry_target;
use pill_engine::common_components::TransformComponent;
use pill_engine::AssetManager;
use pill_renderer_api::{
    CameraComponent, PassSurfaces, RawWindowData, ResolvedPass, Role, SurfaceId, SurfaceOptions,
};
use pill_rendering_core::roles;
// The sky's uniform block, which the lit shaders read beside the camera.
use pill_rendering_shaders::layouts::SkyBlock;

// Current crate
use crate::{
    api::{FrameOutcome, PillRenderer, RenderCapabilities, RenderMetrics},
    components::RenderViewport,
    config::{
        CAMERA_PARAMETERS_BIND_GROUP_LAYOUT_INDEX, ENGINE_PARAMETERS_BIND_GROUP_LAYOUT_INDEX,
    },
    error::{try_run_gpu_work_capturing_errors, RendererError, Result},
    frame::RenderFrame,
    gpu::change_log::ChangeLog,
    gpu::layout_entries::{
        float_texture_entry, sampler_entry, sampler_entry_of_type, storage_buffer_entry,
        texture_entry, uniform_buffer_entry,
    },
    gpu::pass_objects::PassObjects,
    gpu::pixel_pictures::PixelPictures,
    gpu::screenshot::Screenshot,
    overlay::{self, Overlay},
    profiler::GpuProfiler,
    resources::{
        manager::RenderingResourcesManager, FogParametersData, RendererCamera,
        RendererCameraHandle, RendererResourceStorage, RendererTexture,
    },
    snapshot::record_snapshots,
    surface::Surface,
    ui::UiRenderer,
};

mod capture;
mod frame_gate;
mod gpu_interface;
mod pipeline_frame;

use capture::DrawnSurface;
use frame_gate::FrameGate;
pub(crate) use frame_gate::FRAMES_IN_FLIGHT;
pub(crate) use gpu_interface::not_drawing;
pub(crate) use gpu_interface::RecordedPass;
use gpu_interface::Recording;
use pipeline_frame::FramePipelines;

// =============================================================================
// Constants
// =============================================================================

/// Frames between two sampled log reports: one from the GPU profiler and one
/// from the UI pass. Tracy records every frame, but these two logs report a
/// sample so they stay readable.
const GPU_REPORT_FRAME_INTERVAL: u32 = 120;

// =============================================================================
// Renderer
// =============================================================================

/// The master renderer: the asset caches, the surfaces, the pipelines drawn into
/// them, and the submission behind the [`PillRenderer`] contract.
pub struct Renderer {
    /// The wgpu device, queue and shared caches this renderer draws from.
    pub state: SharedGpuState,
    /// The GPU object behind every live asset, with the asset version it was
    /// built from. Comparing those versions is how a frame finds what changed,
    /// one asset type at a time.
    pub(crate) rendering_resources_manager: RenderingResourcesManager,
    /// The numbers measured for the last drawn frame: preparation and
    /// submission times, instance bytes and pass counts. Reported through
    /// [`PillRenderer::metrics`].
    metrics: RenderMetrics,
    /// Every surface this renderer draws, by id: the one it was built on under
    /// [`SurfaceId::PRIMARY`], and each one attached since.
    surface_targets: BTreeMap<u32, SurfaceTarget>,
    drawn_surfaces: BTreeMap<u32, DrawnSurface>,
    pub(crate) objects: PassObjects,
    pictures: PixelPictures,
    pub(crate) recording: Option<Recording>,
    written_buffer_bytes: u64,
    pipelines: FramePipelines,
}

// =============================================================================
// Surface Target
// =============================================================================

/// One surface the renderer draws into: its swapchain, camera and depth buffer, which
/// `depth_generation` counts. The targets between passes belong to the pipelines.
pub(crate) struct SurfaceTarget {
    /// Which surface this is, as the frame's views, picks and UI name it.
    id: SurfaceId,
    /// The surface's swapchain.
    surface: Surface,
    /// Its depth buffer, sized to it.
    depth_texture: RendererTexture,
    depth_generation: u64,
    /// The signature of the last graph-change line this surface logged.
    graph_change_log: ChangeLog<String>,
    /// The append passes last written to the log for this surface, so an
    /// unchanged set does not write a line per frame.
    appended_log: ChangeLog<String>,
    /// The camera this surface is drawn through, as a handle into the shared
    /// camera storage.
    camera_handle: RendererCameraHandle,
    /// The region drawn to, or `None` for the whole surface.
    viewport: Option<RenderViewport>,
    /// Whether the surface is zero-sized.
    minimized: bool,
    /// Whether the surface may present this frame.
    ready: bool,
    /// How long the next frame may wait for this surface's frames in
    /// flight before it skips drawing.
    frame_gate: FrameGate,
    /// Whether a frame has been presented to it, for the one-time line.
    ///
    /// The primary surface's first frame is not announced - it is the window
    /// the renderer was built on - so it starts out presented.
    presented: bool,
}

impl SurfaceTarget {
    /// The region the next frame draws into: the requested viewport, or the
    /// whole surface.
    fn drawn_viewport(&self) -> RenderViewport {
        let (width, height) = self.surface.size();
        self.viewport
            .and_then(|requested_viewport| requested_viewport.clamped_to(width, height))
            .unwrap_or_else(|| RenderViewport::full(width, height))
    }

    fn note_presented(&mut self) {
        if std::mem::replace(&mut self.presented, true) {
            return;
        }
        info!(
            target: telemetry_target::RENDERING,
            "surface {} first frame presented", self.id.0
        );
    }

    /// Rebuild what is sized to the surface. A pipeline notices the new size when it draws next.
    fn resize(&mut self, device: &wgpu::Device, width: u32, height: u32) -> Result<()> {
        // Step 1: A zero-sized surface has nothing to size.
        self.minimized = width == 0 || height == 0;
        if self.minimized {
            return Ok(());
        }
        // Step 2: Resize the swapchain. What the passes bound stays valid when a restored window
        // has the size it had.
        self.surface.resize(device, width, height)?;
        let drawn = &self.depth_texture.texture;
        if self.surface.size() == (drawn.width(), drawn.height()) {
            return Ok(());
        }
        // The new depth buffer is built only after the surface accepted the new
        // size, so a refused resize leaves the old surface and the old depth
        // buffer in place instead of half of each.
        let depth_texture =
            RendererTexture::new_depth_texture(device, self.surface.size(), "depth_texture")?;
        self.depth_texture = depth_texture;
        self.depth_generation += 1;
        Ok(())
    }
}

/// One acquired surface, ready to be drawn into.
struct OpenedSurface {
    image: crate::surface::FrameImage,
    view: wgpu::TextureView,
    size: (u32, u32),
    viewport: RenderViewport,
    camera_handle: RendererCameraHandle,
}

/// The appended passes that draw on the surface. One for [`PassSurfaces::EditorViews`] stays
/// off a game's window.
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
        let (state, primary) = unsafe { SharedGpuState::new(window, width, height) }.await?;
        Self::assemble(state, primary)
    }

    /// The renderer built on any thread from a surface made on the window's thread. The window's
    /// thread then configures its primary surface with [`Self::configure_primary_surface`].
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) async fn build(
        seed: crate::surface::SurfaceSeed,
        width: u32,
        height: u32,
    ) -> Result<Self> {
        info!(target: telemetry_target::RENDERING, "initializing the renderer");
        let (state, primary) = SharedGpuState::build(seed, width, height).await?;
        Self::assemble(state, primary)
    }

    /// Configures the primary surface of a renderer [`Self::build`] made, on the window's thread.
    /// Errors when the driver refuses every candidate configuration.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn configure_primary_surface(&mut self) -> Result<()> {
        let device = &self.state.device;
        let primary = self
            .surface_targets
            .get_mut(&SurfaceId::PRIMARY.0)
            .expect("a built renderer holds its primary surface");
        pill_core::platform::futures::block_on(primary.surface.apply_first_configuration(device))
    }

    /// Step 2 of construction: the cache that keeps the GPU's copy of each
    /// asset current with the asset store, around the built state.
    fn assemble(mut state: SharedGpuState, primary: SurfaceTarget) -> Result<Self> {
        let rendering_resources_manager = RenderingResourcesManager::new(&mut state)?;
        Ok(Self {
            state,
            rendering_resources_manager,
            metrics: RenderMetrics::default(),
            surface_targets: BTreeMap::from([(primary.id.0, primary)]),
            drawn_surfaces: BTreeMap::new(),
            objects: PassObjects::new(),
            pictures: PixelPictures::default(),
            recording: None,
            written_buffer_bytes: 0,
            pipelines: FramePipelines::default(),
        })
    }
}

#[cfg(test)]
impl Renderer {
    /// A renderer that draws its primary surface into a texture.
    pub(crate) fn without_window((width, height): (u32, u32)) -> Result<Self> {
        pill_core::platform::futures::block_on(async {
            let mut renderer = Self::build(Surface::seed_without_window(), width, height).await?;
            renderer.configure_primary_surface()?;
            Ok(renderer)
        })
    }

    /// Adds a surface that draws into a texture.
    pub(crate) fn attach_without_window(&mut self, id: SurfaceId, size: (u32, u32)) -> Result<()> {
        let surface = Surface::additional_without_window(
            &self.state.device,
            &self.state.adapter,
            size,
            self.state.surface_format,
        )?;
        self.insert_surface(id, surface, size)
    }

    pub(crate) fn has_uploaded_everything(&self, assets: &AssetManager) -> bool {
        self.rendering_resources_manager.is_caught_up(assets)
            && !self.objects.pipelines.is_compiling()
    }

    /// The image surface `id` drew last, when it has no window.
    pub(crate) fn drawn_texture(&self, id: SurfaceId) -> Option<&wgpu::Texture> {
        self.surface_targets.get(&id.0)?.surface.drawn_texture()
    }

    /// The depth buffer surface `id` draws with.
    pub(crate) fn depth_texture(&self, id: SurfaceId) -> Option<&wgpu::Texture> {
        Some(&self.surface_targets.get(&id.0)?.depth_texture.texture)
    }
}

impl Renderer {
    /// Adds `surface` and everything sized to it, replacing any surface already
    /// attached under `id`.
    fn insert_surface(
        &mut self,
        id: SurfaceId,
        surface: Surface,
        (width, height): (u32, u32),
    ) -> Result<()> {
        let depth_texture = RendererTexture::new_depth_texture(
            &self.state.device,
            surface.size(),
            "depth_texture",
        )?;
        let camera_handle =
            self.state
                .renderer_resource_storage
                .cameras
                .insert(RendererCamera::new(
                    &self.state.device,
                    self.state.camera_bind_group_layout.clone(),
                ));
        let target = SurfaceTarget {
            id,
            surface,
            depth_texture,
            depth_generation: 0,
            graph_change_log: ChangeLog::new(),
            appended_log: ChangeLog::new(),
            camera_handle,
            viewport: None,
            minimized: width == 0 || height == 0,
            ready: true,
            presented: false,
            frame_gate: FrameGate::default(),
        };
        if let Some(replaced_target) = self.surface_targets.insert(id.0, target) {
            self.state
                .renderer_resource_storage
                .cameras
                .remove(replaced_target.camera_handle);
            self.forget_in_pipelines(id);
        }
        info!(
            target: telemetry_target::RENDERING,
            "surface {} attached ({width}x{height})", id.0
        );
        Ok(())
    }

    fn forget_in_pipelines(&mut self, surface: SurfaceId) {
        let mut pipelines = std::mem::take(&mut self.pipelines);
        pipelines.forget_surface(self, surface);
        self.pipelines = pipelines;
    }

    /// Drops the renderer, GPU waits included, as a job on the engine's pool, which may outlive a
    /// reload: the host keeps module images mapped.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn release_off_thread(self) {
        pill_core::jobs::spawn_detached("renderer release", move || drop(self));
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

    fn is_loading(&self) -> bool {
        self.rendering_resources_manager.uploads_waiting()
    }

    fn render_graph_json(&self) -> Option<String> {
        self.frame_json()
    }

    fn request_render_graph_capture(&mut self, frames: u32) {
        self.state.request_render_graph_capture(frames);
    }

    fn render_graph_capture_json(&self) -> Option<String> {
        let mut drawn = self.drawn_surfaces.values();
        let is_captured = drawn.any(|drawn| drawn.context.is_some());
        is_captured.then(|| self.frame_json()).flatten()
    }

    fn sync_scene(&mut self, world: &pill_engine::World, assets: &AssetManager) {
        let Some(frame) = world.get_resource::<RenderFrame>() else {
            return;
        };
        // The game's switches decide every frame whether a rendering provider runs.
        self.state.provider_host.ask_update_gate(
            crate::providers::ray_tracing::PROVIDER_NAME,
            &frame.provider_toggles,
        );
        let options = self.light_options(frame);
        self.pipelines.sync(
            &self.state,
            &mut self.objects.pipelines,
            world,
            assets,
            frame,
            options,
        );
    }

    fn render(
        &mut self,
        frame: &RenderFrame,
        assets_manager: &AssetManager,
    ) -> Result<FrameOutcome> {
        // One zone for the whole rendering operation, so the frame's steps
        // appear as its subscopes instead of as siblings of each other.
        let _frame_zone = pill_core::profile_scope!("renderer: frame");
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
        // Step 3: Sync the GPU with the asset store, once for every surface.
        let prepare_started_at = Instant::now();
        let sync_zone = pill_core::profile_scope!("renderer: sync assets");
        self.rendering_resources_manager
            .sync(assets_manager, &mut self.state);
        drop(sync_zone);
        self.metrics.prepare_micros = prepare_started_at.elapsed().as_micros() as u64;
        let submit_started_at = Instant::now();
        let outcome = self.draw_pipelines(&surfaces_to_draw, frame, assets_manager)?;
        self.metrics.submit_micros = submit_started_at.elapsed().as_micros() as u64;
        if capture_this_frame && outcome == FrameOutcome::Presented {
            self.finish_capture();
        }
        // Texture copies no surface submitted (a skipped or headless frame) go out alone,
        // before the editor previews recorded below can sample those textures.
        self.state.submit_upload_commands();
        if outcome == FrameOutcome::Skipped {
            self.state.flush_queued_writes();
        }
        // Each preview has its own submission after the surfaces, so it never delays them.
        record_snapshots(&mut self.state, &self.rendering_resources_manager, frame);
        Ok(outcome)
    }

    fn invalidate_assets(&mut self) {
        // Forgets which versions the GPU objects were built from, so the next sync rebuilds
        // them all.
        self.rendering_resources_manager.invalidate();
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
        self.insert_surface(id, surface, (width, height))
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
        self.drawn_surfaces.remove(&id.0);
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
        self.forget_in_pipelines(id);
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
        if let Err(error) = target.resize(&self.state.device, width, height) {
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

    fn set_surface_frame_period(&mut self, id: SurfaceId, period: std::time::Duration) {
        if let Some(target) = self.surface_targets.get_mut(&id.0) {
            target.frame_gate.set_period(period);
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
    /// The raw acceleration structures the frame's ray tracing reads, when the
    /// ray tracing path runs.
    ///
    /// It is declared before the device on purpose: its structures have to be
    /// destroyed while the device they were created on still exists, and a
    /// struct's fields drop in declaration order.
    #[cfg(ray_tracing_enabled)]
    pub(crate) ray_tracing: Option<crate::providers::ray_tracing::RayTracingScene>,
    /// The providers the renderer hosts and what each of their gates decided.
    ///
    /// It sits beside the structures a provider owns, because the frame path reads
    /// the two together: whether the ray tracing provider runs decides whether the
    /// scene is asked to trace.
    pub(crate) provider_host: crate::providers::ProviderHost,
    /// Copies of uploaded textures; they go out ahead of the frame's draws in its submit.
    pub(crate) upload_commands: Vec<wgpu::CommandBuffer>,
    /// The staging those copies read, dropped once they are submitted, which returns it to the pool.
    pub(crate) upload_staging: Vec<crate::gpu::staging_pool::StagingLease>,
    /// The colour format every pipeline that renders to a surface declares.
    ///
    /// All surfaces use one format. A surface attached later is refused if it
    /// cannot be drawn in this format, so each asset's GPU object can be built
    /// once, whatever surfaces exist.
    pub(crate) surface_format: wgpu::TextureFormat,
    /// The device every GPU object in this module is created from.
    pub(crate) device: wgpu::Device,
    /// Whether `PILL_FORCE_DEPTH_PREPASS` forces the prepass every frame.
    pub(crate) force_depth_prepass: bool,
    /// The queue every upload and frame submission goes through.
    pub(crate) queue: wgpu::Queue,
    /// Format of the depth buffer each surface owns, and of every geometry
    /// pass's depth attachment.
    pub(crate) depth_format: wgpu::TextureFormat,
    pub(crate) can_draw_packed_light: bool,
    pub(crate) can_clamp_depth: bool,
    /// GPU timestamps and pipeline statistics, when `engine.gpu_profiling`
    /// asked for them and the device has the features.
    gpu_profiler: Option<GpuProfiler>,
    /// Frames rendered since the GPU profiler last logged its numbers.
    frames_since_gpu_report: u32,
    /// How many more drawn frames request a full render graph capture. Zero on
    /// an ordinary frame, so the capture path allocates nothing.
    render_graph_capture_frames_remaining: u32,
    /// Path a game-run capture writes to, from `PILL_RENDER_GRAPH_CAPTURE`.
    render_graph_capture_output_path: Option<String>,
    screenshot: Option<Screenshot>,
    /// Layout every camera bind group is built from.
    pub(crate) camera_bind_group_layout: wgpu::BindGroupLayout,
    /// The instance the surfaces were created from; a surface attached later
    /// needs it.
    pub(crate) instance: wgpu::Instance,
    /// The adapter the device runs on; a surface attached later is checked
    /// against it.
    pub(crate) adapter: wgpu::Adapter,
    /// Debug drawing, outlines and picking, drawn over every surface's picture.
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
    /// Submits the buffer writes of a frame that drew nothing. wgpu keeps their
    /// memory until a submit, so a covered window would pile up every frame's.
    fn flush_queued_writes(&self) {
        self.queue.submit(std::iter::empty());
        if let Err(error) = self.device.poll(wgpu::PollType::Poll) {
            pill_core::warn!(
                target: telemetry_target::RENDERING,
                "the GPU could not be polled after a skipped frame: {error}"
            );
        }
    }

    /// Submits the texture copies still waiting, if any. A refused copy is logged.
    fn submit_upload_commands(&mut self) {
        if self.upload_commands.is_empty() {
            return;
        }
        let Self {
            device,
            queue,
            upload_commands,
            ..
        } = self;
        let submitted = try_run_gpu_work_capturing_errors(device, || {
            queue.submit(upload_commands.drain(..));
        });
        self.upload_staging.clear();
        if let Err(detail) = submitted {
            pill_core::warn!(
                target: telemetry_target::RENDERING,
                detail = detail.as_str(),
                "texture uploads were refused"
            );
        }
    }

    /// Asks the next `frames` drawn frames to build a full render graph capture.
    fn request_render_graph_capture(&mut self, frames: u32) {
        self.render_graph_capture_frames_remaining = frames.max(1);
    }

    /// The shared state, and the primary surface as a [`SurfaceTarget`] like any attached later.
    /// `window` must outlive the state: nothing here keeps it alive.
    async unsafe fn new(
        window: RawWindowData,
        width: u32,
        height: u32,
    ) -> Result<(Self, SurfaceTarget)> {
        // SAFETY: forwarded from this function's own contract.
        let seed = unsafe { Surface::seed(window) }?;
        let (state, mut primary) = Self::build(seed, width, height).await?;
        primary
            .surface
            .apply_first_configuration(&state.device)
            .await?;
        Ok((state, primary))
    }

    /// Everything [`Self::new`] builds, on any thread, from a surface made on
    /// the window's thread. The primary surface is not configured yet.
    async fn build(
        seed: crate::surface::SurfaceSeed,
        width: u32,
        height: u32,
    ) -> Result<(Self, SurfaceTarget)> {
        // Step 1: Build the device, queue, instance and adapter the surface needs, and the
        // provider host that decided what the device was asked for.
        let (surface, device, queue, instance, adapter, provider_host) =
            Surface::create_from(seed, width, height).await?;
        // Step 2: Record the formats, and build the depth buffer and the
        // camera bind group layout every pass shares.
        // The attachment is created with this format and every pipeline that
        // renders into it declares the same one, so the constant is the only
        // place the format is written.
        let depth_format = RendererTexture::DEPTH_FORMAT;
        let features = device.features();
        let can_draw_packed_light = features.contains(wgpu::Features::RG11B10UFLOAT_RENDERABLE);
        let can_clamp_depth = features.contains(wgpu::Features::DEPTH_CLIP_CONTROL);
        let surface_format = surface.render_format();
        let depth_texture =
            RendererTexture::new_depth_texture(&device, surface.size(), "depth_texture")?;
        let [grid, lamps, cells, indices] = roles::CLUSTERED_LIGHT_BINDINGS;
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
                    // How the sky pass draws the panorama; its light is the last
                    // three entries.
                    uniform_buffer_entry(
                        roles::SKY_PARAMETERS_BINDING,
                        wgpu::ShaderStages::FRAGMENT,
                    ),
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
                    float_texture_entry(
                        roles::ENVIRONMENT_DIFFUSE_BINDING,
                        wgpu::ShaderStages::FRAGMENT,
                        true,
                    ),
                    float_texture_entry(
                        roles::ENVIRONMENT_SPECULAR_BINDING,
                        wgpu::ShaderStages::FRAGMENT,
                        true,
                    ),
                    sampler_entry(
                        roles::ENVIRONMENT_SAMPLER_BINDING,
                        wgpu::ShaderStages::FRAGMENT,
                        true,
                    ),
                    uniform_buffer_entry(
                        roles::SUN_SHADOW_PARAMETERS_BINDING,
                        wgpu::ShaderStages::FRAGMENT,
                    ),
                    texture_entry(
                        roles::SUN_SHADOW_MAP_BINDING,
                        wgpu::ShaderStages::FRAGMENT,
                        wgpu::TextureSampleType::Depth,
                        wgpu::TextureViewDimension::D2,
                    ),
                    sampler_entry_of_type(
                        roles::SUN_SHADOW_SAMPLER_BINDING,
                        wgpu::ShaderStages::FRAGMENT,
                        wgpu::SamplerBindingType::Comparison,
                    ),
                    uniform_buffer_entry(grid, wgpu::ShaderStages::FRAGMENT),
                    storage_buffer_entry(lamps, wgpu::ShaderStages::FRAGMENT, true),
                    storage_buffer_entry(cells, wgpu::ShaderStages::FRAGMENT, true),
                    storage_buffer_entry(indices, wgpu::ShaderStages::FRAGMENT, true),
                    storage_buffer_entry(
                        roles::LAMP_SHADOW_VALUES_BINDING,
                        wgpu::ShaderStages::FRAGMENT,
                        true,
                    ),
                    texture_entry(
                        roles::LAMP_SHADOW_ATLAS_BINDING,
                        wgpu::ShaderStages::FRAGMENT,
                        wgpu::TextureSampleType::Depth,
                        wgpu::TextureViewDimension::D2,
                    ),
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
        let gpu_profiler = create_gpu_profiler(&device, &queue, surface.gpu_backend());
        let (render_graph_capture_frames_remaining, render_graph_capture_output_path) =
            render_graph_capture_request_from_environment();
        let snapshot = crate::snapshot::SnapshotRenderer::new(
            &device,
            surface_format,
            &camera_bind_group_layout,
        );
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
            depth_generation: 0,
            graph_change_log: ChangeLog::new(),
            appended_log: ChangeLog::new(),
            camera_handle,
            viewport: None,
            minimized: width == 0 || height == 0,
            ready: true,
            presented: true,
            frame_gate: FrameGate::default(),
        };
        let force_depth_prepass = force_depth_prepass_enabled();
        if force_depth_prepass {
            info!(
                target: telemetry_target::RENDERING,
                "forced depth prepass enabled"
            );
        }
        let state = Self {
            renderer_resource_storage,
            force_depth_prepass,
            #[cfg(ray_tracing_enabled)]
            ray_tracing: create_ray_tracing_scene(&provider_host, &device, &instance),
            provider_host,
            upload_commands: Vec::new(),
            upload_staging: Vec::new(),
            surface_format,
            device,
            queue,
            depth_format,
            can_draw_packed_light,
            can_clamp_depth,
            gpu_profiler,
            frames_since_gpu_report: 0,
            render_graph_capture_frames_remaining,
            render_graph_capture_output_path,
            screenshot: Screenshot::from_environment(),
            camera_bind_group_layout,
            instance,
            adapter,
            overlay,
            snapshot,
            snapshot_camera,
            ui_renderer,
            frames_since_ui_report: 0,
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
    pub(crate) fn record_ui(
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
        // Logged every sampled frame, like the GPU profiler's report. It counts the game's lists only.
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

    /// Acquire one surface's image and prepare everything the passes read, so that recording the
    /// passes only records. `None` when the surface skips this frame.
    fn open_surface(
        &mut self,
        target: &mut SurfaceTarget,
        frame: &RenderFrame,
        camera: &CameraComponent,
        transform: &TransformComponent,
    ) -> Result<Option<OpenedSurface>> {
        // Step 1: A lost device draws nothing and reports nothing, so end the run with the reason
        // instead of a frozen picture.
        if let Some(detail) = crate::error::device_loss_message() {
            return Err(RendererError::Other { detail });
        }
        // Step 2: Acquire the image and make the view the passes draw into.
        let gate_zone = pill_core::profile_scope!("renderer: frame gate");
        if !target.frame_gate.wait(&self.device) {
            return Ok(None);
        }
        drop(gate_zone);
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
            FogParametersData {
                wetness: frame.wetness,
                ..FogParametersData::with_color_and_density(frame.fog.color, frame.fog.density)
            },
            [size.0, size.1],
            [
                frame.seconds,
                frame.delta_seconds,
                frame.sequence as f32,
                0.0,
            ],
            &frame.lights,
        );
        let viewport = target.drawn_viewport();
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
        // A frame with no sky, or one whose panorama is not on the GPU yet, binds the
        // stand-in, and the shaders keep the flat ambient term.
        let environments = &self.renderer_resource_storage.environments;
        let sky = frame.sky.and_then(|view| {
            let environment = environments.get(&view.texture.0)?;
            let block = SkyBlock::with_sky_panorama(
                environment.panorama_size,
                view.exposure,
                view.tint,
                view.rotation_degrees,
                view.irradiance,
            );
            Some((environment, block))
        });
        renderer_camera.bind_sky(&self.device, &self.queue, sky);
        if let Some(profiler) = &mut self.gpu_profiler {
            profiler.begin_frame(&self.device, &self.queue, frame.sequence);
        }
        Ok(Some(OpenedSurface {
            image,
            view,
            size,
            viewport,
            camera_handle,
        }))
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
        earlier: Vec<wgpu::CommandEncoder>,
        mut encoder: wgpu::CommandEncoder,
        surface_id: u32,
        frame_image: crate::surface::FrameImage,
        viewport: RenderViewport,
    ) -> Result<Option<wgpu::SubmissionIndex>> {
        // Step 1: Resolve the profiler's queries into the frame it closes.
        if let Some(profiler) = &mut self.gpu_profiler {
            profiler.resolve_timestamp_queries(&self.device, &mut encoder);
            profiler.resolve_pipeline_statistics_queries(&self.device, &mut encoder);
            profiler.resolve_occlusion_queries(&self.device, &mut encoder);
        }
        let image = &frame_image.texture;
        let copied_frame = self
            .screenshot
            .as_mut()
            .filter(|_| {
                surface_id == SurfaceId::PRIMARY.0
                    && image.usage().contains(wgpu::TextureUsages::COPY_SRC)
            })
            .and_then(|screenshot| screenshot.count_frame(&self.device, &mut encoder, image));
        // Step 2: Submit the frame's commands. This is the last step of the
        // frame that can fail while creating GPU objects. wgpu validates a
        // command buffer when it is submitted, and a validation failure would
        // otherwise reach the uncaptured-error handler as a panic.
        let queue_submit_zone = pill_core::profile_scope!("renderer: queue submit");
        let SharedGpuState {
            device,
            queue,
            upload_commands,
            ..
        } = self;
        let mut submission = None;
        let submitted = try_run_gpu_work_capturing_errors(device, || {
            let encoders = earlier.into_iter().chain(std::iter::once(encoder));
            let frame_commands = upload_commands
                .drain(..)
                .chain(encoders.map(wgpu::CommandEncoder::finish));
            submission = queue.submit(frame_commands);
        });
        // The copies are drained either way, so their staging goes back to the pool either way.
        self.upload_staging.clear();
        submitted.map_err(|detail| RendererError::Other {
            detail: format!("frame submission: {detail}"),
        })?;
        drop(queue_submit_zone);
        if let Some(copied_frame) = copied_frame {
            self.screenshot = None;
            copied_frame.save(&self.device, &self.queue);
        }
        // Step 3: Hand the image to the surface, then close the profiler's
        // frame and log its numbers when this is a report frame.
        let present_zone = pill_core::profile_scope!("renderer: present");
        frame_image.present(&self.queue);
        drop(present_zone);
        if let Some(profiler) = &mut self.gpu_profiler {
            profiler.end_frame();
            self.frames_since_gpu_report += 1;
            if self.frames_since_gpu_report >= GPU_REPORT_FRAME_INTERVAL {
                self.frames_since_gpu_report = 0;
                profiler.log_latest_measurements(
                    u64::from(viewport.width) * u64::from(viewport.height),
                );
            }
        }
        Ok(submission)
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

/// Creates the raw acceleration structures when the ray tracing provider runs. The host asked its
/// gates once, in [`Surface::create_from`], so this and the startup log cannot disagree.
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
    if !device.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
        pill_core::warn!(
            target: telemetry_target::RENDERING,
            "engine.gpu_profiling is on, but this device has no timestamp queries"
        );
        return None;
    }
    pill_core::info!(
        target: telemetry_target::RENDERING,
        "GPU profiling on: pass timings as a metric series every frame, logged every {GPU_REPORT_FRAME_INTERVAL} frames"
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

/// Reserves the GPU timestamp pair of the pass `label`, when profiling.
fn reserve_pass_timestamps(
    profiler: &mut Option<GpuProfiler>,
    label: &str,
) -> Option<crate::profiler::PassTimestamps> {
    profiler
        .as_mut()
        .and_then(|profiler| profiler.reserve_pass_timestamps(label))
}

/// The `timestamp_writes` of a pass whose pair [`reserve_pass_timestamps`]
/// reserved.
fn pass_timestamp_writes(
    profiler: &Option<GpuProfiler>,
    timestamps: Option<crate::profiler::PassTimestamps>,
) -> Option<wgpu::RenderPassTimestampWrites<'_>> {
    profiler.as_ref()?.pass_timestamp_writes(timestamps?)
}

/// Whether the environment, or else the build, asks for a depth prepass every frame.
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
/// `PILL_RENDER_GRAPH_CAPTURE_FRAMES` extends the capture to N consecutive
/// drawn frames; it defaults to one.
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

/// Whether a frame's viewport covers every pixel of a `width` by `height` target.
///
/// Only a frame that covers the target owns it. One that does not shares the
/// window with another painter and has to leave the rest of it alone - which is
/// why every pass is clipped to the frame's rectangle, and why the swapchain
/// image is opened transparent rather than in the frame's background.
fn covers_target(viewport: RenderViewport, width: u32, height: u32) -> bool {
    viewport.x == 0 && viewport.y == 0 && viewport.width >= width && viewport.height >= height
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use pill_renderer_api::pass::viewport_in_target;
    use pill_renderer_api::{AppendPass, PassSettings};

    #[test]
    fn a_viewport_in_a_scaled_target_is_scaled_with_it() {
        // Half the surface, which is the bloom prefilter's target.
        assert_eq!(
            viewport_in_target(
                RenderViewport::new(200, 100, 400, 200),
                (1280, 800),
                (640, 400)
            ),
            RenderViewport::new(100, 50, 200, 100)
        );

        // A rectangle that would leave the target is pulled back inside it: wgpu
        // rejects a scissor that hangs over the edge, which fails the frame's
        // submission instead of clipping the draw.
        let clipped = viewport_in_target(
            RenderViewport::new(900, 600, 300, 200),
            (1280, 800),
            (640, 400),
        );
        assert!(clipped.x + clipped.width <= 640, "{clipped:?}");
        assert!(clipped.y + clipped.height <= 400, "{clipped:?}");
    }

    #[test]
    fn a_viewport_on_the_surface_is_left_alone() {
        let viewport = RenderViewport::new(200, 100, 400, 200);
        assert_eq!(
            viewport_in_target(viewport, (1280, 800), (1280, 800)),
            viewport
        );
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
}
