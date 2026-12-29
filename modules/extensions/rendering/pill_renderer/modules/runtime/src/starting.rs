//! Builds the renderer as a job on the engine's pool, so attaching to a window does not stall the frame.
//! # Responsibilities: skip frames until the build finishes, replay the surface calls made meanwhile,
//! and draw every snapshot a skipped frame carried in the first frame the built renderer draws

// External crates
use pill_core::jobs::{self, Job};
use pill_core::platform::Instant;
use pill_core::telemetry::telemetry_target;
use pill_engine::AssetManager;
use pill_renderer_api::{
    editor::{PreviewImage, SnapshotAnswer, SnapshotOutput, SnapshotRequest, SnapshotResult},
    DisplayFrame, PixelByteOrder, PresentPreference, RawWindowData, RenderFrame, SurfaceId,
    SurfaceOptions,
};

// Internal crates
use crate::{
    api::{FrameOutcome, PillRenderer, RenderCapabilities, RenderMetrics},
    components::RenderViewport,
    error::{RendererError, Result},
    renderer::Renderer,
    surface::Surface,
};

/// A call that changes a surface, kept while the renderer builds.
enum Deferred {
    Resize(SurfaceId, u32, u32),
    Viewport(SurfaceId, Option<RenderViewport>),
    Ready(SurfaceId, bool),
    Present(SurfaceId, PresentPreference),
    FramePeriod(SurfaceId, std::time::Duration),
    Attach(SurfaceId, RawWindowData, u32, u32, SurfaceOptions),
    Detach(SurfaceId),
    CaptureGraph(u32),
    ByteOrder(PixelByteOrder),
    DisplayFrameSize(u32, u32),
}

enum Stage {
    Building {
        worker: Job<Result<Renderer>>,
        deferred: Vec<Deferred>,
    },
    Ready(Box<Renderer>),
    /// The build failed, for the reason held here; every frame returns it as
    /// an error.
    Failed(String),
}

/// The renderer [`crate::module_entry`] hands a window: built off the frame,
/// then the renderer itself.
pub(crate) struct StartingRenderer {
    stage: Stage,
    /// The snapshot requests the frames skipped while the renderer built
    /// carried, in the order they were asked. The frame took them from the
    /// world, and a caller waits for an answer before it asks again, so each
    /// one is drawn by the built renderer or, when the build fails, refused.
    held_snapshot_requests: Vec<SnapshotRequest>,
    started_at: Instant,
}

impl Drop for StartingRenderer {
    /// A built renderer is released off this thread
    /// ([`Renderer::release_off_thread`]).
    fn drop(&mut self) {
        if let Stage::Ready(renderer) =
            std::mem::replace(&mut self.stage, Stage::Failed(String::new()))
        {
            renderer.release_off_thread();
        }
    }
}

impl StartingRenderer {
    /// Makes the window's surface here and starts the build job; errors if the surface fails.
    /// `window` must name a live window that outlives the renderer.
    pub(crate) unsafe fn start(window: RawWindowData, width: u32, height: u32) -> Result<Self> {
        // SAFETY: forwarded from this function's own contract.
        let seed = unsafe { Surface::seed(window) }?;
        let worker = jobs::spawn("renderer build", move || {
            pill_core::platform::futures::block_on(Renderer::build(seed, width, height))
        });
        Ok(Self {
            stage: Stage::Building {
                worker,
                deferred: Vec::new(),
            },
            held_snapshot_requests: Vec::new(),
            started_at: Instant::now(),
        })
    }

    /// Takes the built renderer once its job is done: configures its
    /// surface and replays the calls kept meanwhile.
    fn poll(&mut self) {
        let Stage::Building { worker, .. } = &mut self.stage else {
            return;
        };
        let Some(finished) = worker.try_take() else {
            return;
        };
        let Stage::Building { deferred, .. } =
            std::mem::replace(&mut self.stage, Stage::Failed(String::new()))
        else {
            unreachable!("matched above");
        };
        let built = match finished {
            Ok(Ok(mut renderer)) => match renderer.configure_primary_surface() {
                Ok(()) => Ok(renderer),
                Err(error) => Err(format!(
                    "the renderer could not configure the window's surface: {error}"
                )),
            },
            Ok(Err(error)) => Err(format!(
                "the renderer could not attach to the window: {error}"
            )),
            Err(reason) => Err(format!(
                "the renderer {reason} while attaching to the window"
            )),
        };
        let mut renderer = match built {
            Ok(renderer) => renderer,
            Err(reason) => {
                pill_core::error!(
                    target: telemetry_target::RENDERING,
                    reason = reason.as_str(),
                    "the renderer did not start"
                );
                self.stage = Stage::Failed(reason);
                return;
            }
        };
        for call in deferred {
            replay(&mut renderer, call);
        }
        pill_core::info!(
            target: telemetry_target::RENDERING,
            ms = self.started_at.elapsed().as_secs_f64() * 1000.0,
            "renderer ready"
        );
        self.stage = Stage::Ready(Box::new(renderer));
    }

    fn ready(&self) -> Option<&Renderer> {
        match &self.stage {
            Stage::Ready(renderer) => Some(renderer),
            _ => None,
        }
    }

    /// Runs `call` on the built renderer, or keeps it for the build.
    fn forward(&mut self, call: Deferred) {
        match &mut self.stage {
            Stage::Ready(renderer) => replay(renderer, call),
            Stage::Building { deferred, .. } => deferred.push(call),
            Stage::Failed(_) => {}
        }
    }
}

/// A copy of `frame` whose snapshot requests start with `held_snapshot_requests`,
/// the ones earlier frames carried while the renderer built.
fn build_frame_with_held_requests(
    frame: &RenderFrame,
    mut held_snapshot_requests: Vec<SnapshotRequest>,
) -> RenderFrame {
    let mut frame_with_held_requests = frame.clone();
    held_snapshot_requests.append(&mut frame_with_held_requests.snapshot_requests);
    frame_with_held_requests.snapshot_requests = held_snapshot_requests;
    frame_with_held_requests
}

/// The answer to `request` when no renderer can draw it: an empty image for a
/// colour snapshot, no instance for a pick.
fn build_snapshot_refusal(request: &SnapshotRequest) -> SnapshotResult {
    let answer = match request.output {
        SnapshotOutput::Colour => SnapshotAnswer::Colour(PreviewImage::refused(request.id)),
        SnapshotOutput::InstanceIds => SnapshotAnswer::InstanceIds(0),
    };
    SnapshotResult {
        id: request.id,
        answer,
    }
}

fn replay(renderer: &mut Renderer, call: Deferred) {
    match call {
        Deferred::Resize(id, width, height) => renderer.resize_surface(id, width, height),
        Deferred::Viewport(id, viewport) => renderer.set_surface_viewport(id, viewport),
        Deferred::Ready(id, ready) => renderer.set_surface_ready(id, ready),
        Deferred::Present(id, present) => renderer.set_surface_present(id, present),
        Deferred::FramePeriod(id, period) => renderer.set_surface_frame_period(id, period),
        Deferred::Attach(id, window, width, height, options) => {
            // SAFETY: `attach_surface`'s caller keeps the window alive until it detaches the
            // surface, and a detach before this replay removed the call.
            let attached = unsafe { renderer.attach_surface(id, window, width, height, options) };
            if let Err(error) = attached {
                pill_core::error!(
                    target: telemetry_target::RENDERING,
                    "surface {} could not attach: {error}",
                    id.0
                );
            }
        }
        Deferred::Detach(id) => renderer.detach_surface(id),
        Deferred::CaptureGraph(frames) => renderer.request_render_graph_capture(frames),
        Deferred::ByteOrder(byte_order) => renderer.set_frame_byte_order(byte_order),
        Deferred::DisplayFrameSize(width, height) => renderer.set_display_frame_size(width, height),
    }
}

impl PillRenderer for StartingRenderer {
    fn capabilities(&self) -> RenderCapabilities {
        match self.ready() {
            Some(renderer) => renderer.capabilities(),
            // What the renderer reads from the world is known before its
            // device is.
            None => RenderCapabilities {
                consumed_components: crate::frame::consumed_component_names(),
                ..RenderCapabilities::default()
            },
        }
    }

    fn metrics(&self) -> RenderMetrics {
        self.ready().map(Renderer::metrics).unwrap_or_default()
    }

    fn render_graph_json(&self) -> Option<String> {
        self.ready()?.render_graph_json()
    }

    fn request_render_graph_capture(&mut self, frames: u32) {
        self.forward(Deferred::CaptureGraph(frames));
    }

    fn render_graph_capture_json(&self) -> Option<String> {
        self.ready()?.render_graph_capture_json()
    }

    fn resize_surface(&mut self, id: SurfaceId, width: u32, height: u32) {
        self.forward(Deferred::Resize(id, width, height));
    }

    fn set_surface_viewport(&mut self, id: SurfaceId, viewport: Option<RenderViewport>) {
        self.forward(Deferred::Viewport(id, viewport));
    }

    fn sync_scene(&mut self, world: &pill_engine::World, assets: &AssetManager) {
        // Polled here too, so the first frame a new renderer draws has a scene.
        self.poll();
        if let Stage::Ready(renderer) = &mut self.stage {
            renderer.sync_scene(world, assets);
        }
    }

    fn render(&mut self, frame: &RenderFrame, assets: &AssetManager) -> Result<FrameOutcome> {
        self.poll();
        match &mut self.stage {
            Stage::Ready(renderer) if self.held_snapshot_requests.is_empty() => {
                renderer.render(frame, assets)
            }
            Stage::Ready(renderer) => {
                let held_snapshot_requests = std::mem::take(&mut self.held_snapshot_requests);
                renderer.render(
                    &build_frame_with_held_requests(frame, held_snapshot_requests),
                    assets,
                )
            }
            Stage::Building { .. } => {
                self.held_snapshot_requests
                    .extend(frame.snapshot_requests.iter().cloned());
                Ok(FrameOutcome::Skipped)
            }
            Stage::Failed(reason) => Err(RendererError::Backend {
                detail: reason.clone(),
            }),
        }
    }

    fn invalidate_assets(&mut self) {
        // A renderer still building uploads every asset once it lands.
        if let Stage::Ready(renderer) = &mut self.stage {
            renderer.invalidate_assets();
        }
    }

    unsafe fn attach_surface(
        &mut self,
        id: SurfaceId,
        window: RawWindowData,
        width: u32,
        height: u32,
        options: SurfaceOptions,
    ) -> Result<()> {
        match &mut self.stage {
            // SAFETY: forwarded from this function's own contract.
            Stage::Ready(renderer) => unsafe {
                renderer.attach_surface(id, window, width, height, options)
            },
            Stage::Building { deferred, .. } => {
                deferred.push(Deferred::Attach(id, window, width, height, options));
                Ok(())
            }
            Stage::Failed(_) => Err(RendererError::UnsupportedSurface {
                detail: format!("surface {} (the renderer failed to start)", id.0),
            }),
        }
    }

    fn detach_surface(&mut self, id: SurfaceId) {
        // A surface whose attach is still kept was never attached: dropping
        // the attach is the whole detach.
        if let Stage::Building { deferred, .. } = &mut self.stage {
            let kept = deferred.len();
            deferred
                .retain(|call| !matches!(call, Deferred::Attach(attached, ..) if *attached == id));
            if deferred.len() != kept {
                return;
            }
        }
        self.forward(Deferred::Detach(id));
    }

    fn set_surface_ready(&mut self, id: SurfaceId, ready: bool) {
        self.forward(Deferred::Ready(id, ready));
    }

    fn set_surface_present(&mut self, id: SurfaceId, present: PresentPreference) {
        self.forward(Deferred::Present(id, present));
    }

    fn set_surface_frame_period(&mut self, id: SurfaceId, period: std::time::Duration) {
        self.forward(Deferred::FramePeriod(id, period));
    }

    fn take_snapshot_results(&mut self) -> Vec<SnapshotResult> {
        match &mut self.stage {
            Stage::Ready(renderer) => renderer.take_snapshot_results(),
            // No renderer will draw what the build held, so each request is
            // refused under its own id rather than left unanswered.
            Stage::Failed(_) => std::mem::take(&mut self.held_snapshot_requests)
                .iter()
                .map(build_snapshot_refusal)
                .collect(),
            Stage::Building { .. } => Vec::new(),
        }
    }

    fn display_frame(&self) -> Option<DisplayFrame<'_>> {
        self.ready()?.display_frame()
    }

    fn set_frame_byte_order(&mut self, byte_order: PixelByteOrder) {
        self.forward(Deferred::ByteOrder(byte_order));
    }

    fn set_display_frame_size(&mut self, width: u32, height: u32) {
        self.forward(Deferred::DisplayFrameSize(width, height));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pill_renderer_api::editor::SnapshotContent;

    /// A request with `snapshot_output`, asking for a texture file's picture.
    fn build_request(id: u64, snapshot_output: SnapshotOutput) -> SnapshotRequest {
        SnapshotRequest {
            id,
            size: 4,
            background: [0.0; 4],
            content: SnapshotContent::TextureFile {
                path: "textures/sample.png".into(),
            },
            output: snapshot_output,
        }
    }

    /// The requests a building renderer held come first in the next frame it
    /// draws, ahead of that frame's own, each in the order it was asked.
    #[test]
    fn a_held_snapshot_is_drawn_ahead_of_the_frame_s_own() {
        let frame = RenderFrame {
            snapshot_requests: vec![build_request(9, SnapshotOutput::Colour)],
            ..RenderFrame::default()
        };
        let held_snapshot_requests = vec![
            build_request(7, SnapshotOutput::Colour),
            build_request(8, SnapshotOutput::InstanceIds),
        ];
        let frame_with_held_requests =
            build_frame_with_held_requests(&frame, held_snapshot_requests);
        let request_ids: Vec<u64> = frame_with_held_requests
            .snapshot_requests
            .iter()
            .map(|request| request.id)
            .collect();
        assert_eq!(request_ids, [7, 8, 9]);
    }

    /// When the build fails, a held colour snapshot is answered with an empty
    /// picture and a held pick with no instance, each under its own id.
    #[test]
    fn a_snapshot_no_renderer_can_draw_is_answered_with_a_refusal() {
        let colour_refusal = build_snapshot_refusal(&build_request(7, SnapshotOutput::Colour));
        assert_eq!(colour_refusal.id, 7);
        assert_eq!(
            colour_refusal.answer,
            SnapshotAnswer::Colour(PreviewImage::refused(7))
        );
        let pick_refusal = build_snapshot_refusal(&build_request(8, SnapshotOutput::InstanceIds));
        assert_eq!(pick_refusal.id, 8);
        assert_eq!(pick_refusal.answer, SnapshotAnswer::InstanceIds(0));
    }
}
