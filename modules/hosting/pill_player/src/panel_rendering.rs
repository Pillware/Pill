//! A renderer attached with no window, and the runtime that hands its frames to
//! the panel output a project registered.
//!
//! # Responsibilities
//!
//! - Attach a statically linked project's renderer with no window, at the size
//!   of the [`PanelOutputSlot`] the project inserted ([`attach_panel_renderer`]).
//! - Run a frame at a time: the engine's frame, the renderer's draw of the frame
//!   the `rendering` system built, then the finished pixels to the project's
//!   output ([`PanelRuntime`]).
//!
//! # Design
//!
//! A board has no window, so the windowed runtime and its window bookkeeping do
//! not apply. What is left is a renderer that draws into its own pixel buffer,
//! built with no surface ([`RawWindowData::panel`]), and the hand-over a
//! windowed preview already does through [`PillRenderer::panel_frame`]: here
//! the pixels go to the project's output instead of a window.
//!
//! The project owns the output because it chose the display and wired it, so
//! this module names no display, no bus and no SDK. What differs between
//! displays the output declares itself: the byte order its panel reads, which
//! the renderer is set to at attach, and whether a frame is still being sent
//! after [`PanelOutput::begin_present`] returns. Either way the runtime does
//! the same three things a frame: it waits until the panel has the previous
//! frame - only now, because the draw is about to write the same pixels - then
//! draws, then begins sending the new frame. The engine's next frame runs while
//! an output that queues its transfers is still sending.
//!
//! It times those steps and adds them to the frame breakdown as its own
//! sections, because on a board they set the frame rate: the wait, the draw and
//! the hand-over. The parts the renderer timed inside its draw follow the
//! draw's row, so the breakdown says what the draw spent its time on without
//! anyone rebuilding the renderer, and every so often it reports the pixels the
//! draw visited, covered and wrote.
//!
//! [`PanelOutput::begin_present`]: pill_renderer_api::PanelOutput::begin_present

// Standard library
use std::time::Duration;

// External crates
use pill_core::info;
use pill_core::platform::Instant;
use pill_core::telemetry::telemetry_target;
use pill_engine::{AssetManager, Engine};
use pill_renderer_api::{
    DoubleBuffering, FrameOutcome, PanelOutputSlot, PillRenderer, RawWindowData, RenderFrame,
    RendererError, StripHandover, SurfaceId,
};

// Current crate
use crate::{FrameDriver, Runtime};

// =============================================================================
// Constants
// =============================================================================

/// The breakdown section the renderer's draw of the frame is reported under.
const PANEL_DRAW_SECTION: &str = "panel draw";

/// The breakdown section the hand-over of the finished pixels is reported
/// under: all of the transfer for an output that sends a frame before it
/// returns, only the start of it for one that queues the transfer.
const PANEL_PRESENT_SECTION: &str = "panel hand-over";

/// The breakdown section the wait for the previous frame's transfer is
/// reported under: the part of a queued transfer the engine's frame did not
/// cover, and nothing for an output that sends a frame before it returns.
const PANEL_TRANSFER_WAIT_SECTION: &str = "panel transfer wait";

/// What an attach reports when the build links no renderer for its target.
const NO_LINKED_RENDERER: &str =
    "the project registered a panel output, but this build links no renderer for its target";

/// Drawn frames between two reports of what the rasterizer looked at.
///
/// The pixel counts answer a question the section times cannot - how much of
/// the pixel loop's work reached the screen - and they change every frame, so
/// they are reported on a slow beat rather than with the draw.
const STATS_REPORT_FRAMES: u32 = 60;

// =============================================================================
// PanelAttachment
// =============================================================================

/// What [`attach_panel_renderer`] found.
pub enum PanelAttachment {
    /// The project registered an output: its renderer is attached and every
    /// frame reaches the output.
    Attached(PanelRuntime),
    /// The project registered no output, so there is nothing to draw for. The
    /// runtime comes back unchanged and runs headless.
    NoOutput(Runtime),
}

// =============================================================================
// PanelRuntime
// =============================================================================

/// A statically linked project whose renderer draws into its own buffer, with
/// every finished frame handed to the project's [`PanelOutputSlot`].
pub struct PanelRuntime {
    /// The engine, the project and the frame loop's statistics.
    runtime: Runtime,
    /// The renderer, built with no window at the output's size.
    renderer: Box<dyn PillRenderer>,
    /// Whether a frame with draws has been handed over yet, so the first one is
    /// reported once.
    has_presented_scene: bool,
    /// Frames drawn since the last report of the rasterizer's pixel counts.
    frames_since_stats: u32,
    /// Whether the renderer draws into a second framebuffer, so the frame loop
    /// need not wait for the previous transfer before drawing.
    overlapped: bool,
    /// The banded handover this runtime sends frames through, when the target
    /// has no second framebuffer but its panel takes bands.
    handover: Option<StripHandover>,
}

impl PanelRuntime {
    /// The engine this runtime runs.
    pub fn engine(&self) -> &Engine {
        self.runtime.engine()
    }

    /// Draws the frame the `rendering` system left in the world and hands the
    /// pixels to the project's output.
    ///
    /// A world with no frame or no asset store draws nothing, and a frame the
    /// renderer skipped - no camera yet - is not handed over. Neither is an
    /// error. The steps it runs are added to the frame breakdown, so a board's
    /// report explains frame rate the engine alone cannot.
    ///
    /// # Errors
    ///
    /// Returns whatever the renderer's `render` returns.
    fn draw_and_present(&mut self) -> Result<(), RendererError> {
        // Step 1: the frame, the store it was built from and the output, all
        // borrowed from the world for the whole draw so none of them changes
        // while it runs.
        let (wait_time, draw_time, present_time, drawn_instance_count) = {
            let world = self.runtime.engine().world();
            let (Some(frame), Some(assets), Some(output)) = (
                world.get_resource::<RenderFrame>(),
                world.get_resource::<AssetManager>(),
                world.get_resource::<PanelOutputSlot>(),
            ) else {
                return Ok(());
            };
            // Step 2: the panel may still be reading the previous frame out of
            // the renderer's buffer, and the draw is about to overwrite it. An
            // output that sent the frame before returning has nothing to wait
            // for; neither has a renderer that draws into a second buffer, nor
            // one whose frames leave through staging bands, because the panel
            // is reading the staging and not the framebuffer.
            let wait_started = Instant::now();
            if !self.overlapped && self.handover.is_none() {
                output.finish_present();
            }
            let wait_time = wait_started.elapsed();
            // Step 3: draw.
            let draw_started = Instant::now();
            let outcome = self.renderer.render(frame, assets)?;
            let draw_time = draw_started.elapsed();
            if !matches!(outcome, FrameOutcome::Presented) {
                return Ok(());
            }
            // Step 4: hand the finished pixels over. An output that queues the
            // transfer returns while the panel is still reading them.
            let Some(panel_frame) = self.renderer.panel_frame() else {
                return Ok(());
            };
            let present_started = Instant::now();
            match self.handover.as_mut() {
                // SAFETY: a band is copied into the hand-over's own buffer, and
                // that buffer is refilled only after the output has finished
                // reading it.
                Some(handover) => unsafe { handover.present(output, panel_frame) },
                // SAFETY: the pixels are the renderer's own buffer, and this
                // runtime owns the renderer. Nothing draws into, resizes or frees
                // that buffer before `finish_present` returns: the next call of
                // this function waits for it (step 2) before it renders, and
                // `Drop` waits for it before the renderer goes.
                None => unsafe { output.begin_present(panel_frame) },
            }
            let present_time = present_started.elapsed();
            (wait_time, draw_time, present_time, frame.instances.len())
        };

        // Step 5: the steps are this frontend's share of the frame, and the
        // parts the renderer timed inside the draw follow the draw in the order
        // it drew them.
        let metrics = self.renderer.metrics();
        let engine = self.runtime.engine_mut();
        engine.record_frame_section(PANEL_TRANSFER_WAIT_SECTION, wait_time);
        engine.record_frame_section(PANEL_DRAW_SECTION, draw_time);
        for (section, micros) in metrics.sections.into_iter().flatten() {
            engine.record_frame_subsection(
                PANEL_DRAW_SECTION,
                section,
                Duration::from_micros(micros),
            );
        }
        engine.record_frame_section(PANEL_PRESENT_SECTION, present_time);

        // Step 6: report the first frame that drew something.
        if !self.has_presented_scene && metrics.passes_with_draws > 0 {
            self.has_presented_scene = true;
            info!(
                target: telemetry_target::RENDERING,
                instances = drawn_instance_count,
                draw_micros = draw_time.as_micros() as u64,
                present_micros = present_time.as_micros() as u64,
                "[panel] first frame presented"
            );
        }

        // Step 7: every so often, while the frame breakdown is recording, report
        // what the pixel loop looked at and what it cost. A renderer that visits
        // many times the pixels it writes is spending the draw on bounding
        // boxes, back faces and overdraw; one that counts nothing reports zero
        // and says nothing. The per-pixel figures divide this frame's draw by
        // its own counts, so they need no model of what a pixel loop does.
        if !engine.frame_breakdown_enabled() || metrics.triangles == 0 {
            return Ok(());
        }
        self.frames_since_stats += 1;
        if self.frames_since_stats >= STATS_REPORT_FRAMES {
            self.frames_since_stats = 0;
            let draw_micros = draw_time.as_micros() as u64;
            info!(
                target: telemetry_target::RENDERING,
                triangles = metrics.triangles,
                pixels_visited = metrics.pixels_visited,
                pixels_covered = metrics.pixels_covered,
                pixels_written = metrics.pixels_written,
                draw_micros,
                nanos_per_visited_pixel = nanos_per_pixel(draw_micros, metrics.pixels_visited),
                nanos_per_written_pixel = nanos_per_pixel(draw_micros, metrics.pixels_written),
                "[panel] draw stats"
            );
        }
        Ok(())
    }
}

/// The nanoseconds per pixel a draw of `pixels` pixels took `micros` to finish.
///
/// A draw that counted no pixels has no per-pixel cost to report.
fn nanos_per_pixel(micros: u64, pixels: u32) -> u64 {
    if pixels == 0 {
        return 0;
    }
    micros.saturating_mul(1_000) / u64::from(pixels)
}

impl Drop for PanelRuntime {
    fn drop(&mut self) {
        // The panel may still be reading the last frame out of the
        // renderer's buffer, and the renderer goes with this runtime.
        if let Some(output) = self
            .runtime
            .engine()
            .world()
            .get_resource::<PanelOutputSlot>()
        {
            output.finish_present();
        }
    }
}

impl FrameDriver for PanelRuntime {
    type Error = RendererError;

    fn run_frame(&mut self) -> Result<(), Self::Error> {
        // The engine's own frame cannot fail; only the draw can.
        match FrameDriver::run_frame(&mut self.runtime) {
            Ok(()) => {}
            Err(never) => match never {},
        }
        self.draw_and_present()
    }

    fn engine_mut(&mut self) -> &mut Engine {
        self.runtime.engine_mut()
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Attaches the renderer a statically linked project links, with no window, to
/// the panel output the project registered.
///
/// Call it once the project is set up, because the project inserts its
/// [`PanelOutputSlot`] from its `init`. Without one, the runtime comes back as
/// [`PanelAttachment::NoOutput`] and nothing is registered.
///
/// # Errors
///
/// Returns a [`RendererError`] when the project registered an output but the
/// build links no renderer for its target, when the renderer's registration
/// reports a non-zero status, or when the renderer cannot be built with no
/// window - which a renderer that needs a GPU surface refuses.
pub fn attach_panel_renderer(mut runtime: Runtime) -> Result<PanelAttachment, RendererError> {
    // Step 1: no output means nothing to draw for. One that is there says
    // how big its panel is and which byte order it reads.
    let Some(((width, height), byte_order)) = runtime
        .engine()
        .world()
        .get_resource::<PanelOutputSlot>()
        .map(|output| (output.size(), output.byte_order()))
    else {
        return Ok(PanelAttachment::NoOutput(runtime));
    };
    let Some((linked_renderer, owner)) = runtime.static_renderer() else {
        return Err(RendererError::Other {
            detail: NO_LINKED_RENDERER.to_owned(),
        });
    };
    // Step 2: run the renderer's registration under the owner the engine
    // reserves for it. Only that half: in a statically linked image the first
    // entry point already registered every declaration the image holds - the
    // renderer's `rendering` system with them - and a second walk would add a
    // second copy of every system.
    let status = crate::registration::register_module(
        runtime.engine_mut(),
        Some(owner),
        linked_renderer.init,
    );
    if status != 0 {
        return Err(RendererError::Other {
            detail: format!("the renderer failed to initialize with status {status}"),
        });
    }
    // Step 3: build it with no window, at the output's size, storing its
    // pixels in the order the output's panel reads them.
    // SAFETY: the attach contract asks that the window the renderer draws on
    // outlives it. A panel attach names no window, so there is none to outlive.
    let attach = unsafe { (linked_renderer.attach)(RawWindowData::panel(), width, height) };
    let mut renderer = pill_core::platform::futures::block_on(attach)?;
    renderer.resize_surface(SurfaceId::PRIMARY, width, height);
    renderer.set_panel_byte_order(byte_order);
    // Step 4: where the build named a board, the renderer draws by that board's
    // profile from the first frame: its tier and its budgets come from the board
    // the image was made for, not from the renderer's own defaults. The profile
    // arrives with the project's overrides already applied. A bundle with no
    // target keeps the defaults, which is what a host without one wants.
    let mut overlapped = false;
    let mut handover = None;
    if let Some(resolved) = runtime.static_renderer_profile() {
        // Which mechanism the target's profile chose decides how frames leave.
        // A second framebuffer is the best case and needs nothing else; strips
        // need a panel that takes bands, and an output that does not gets the
        // whole-frame path it can serve.
        let strips = resolved.double_buffering == DoubleBuffering::InternalStrips;
        let band_rows = if strips {
            runtime
                .engine()
                .world()
                .get_resource::<PanelOutputSlot>()
                .and_then(|output| output.strip_rows())
        } else {
            None
        };
        info!(
            target: telemetry_target::RENDERING,
            profile = %resolved.name,
            tier = resolved.default_tier.name(),
            double_buffering = ?resolved.double_buffering,
            band_rows = band_rows,
            "[panel] drawing under the target's profile"
        );
        renderer.apply_profile(&resolved);
        overlapped = resolved.double_buffering == DoubleBuffering::PsramFramebuffer;
        renderer.enable_double_buffering(overlapped);
        handover = band_rows.map(StripHandover::new);
    }
    info!(
        target: telemetry_target::RENDERING,
        width,
        height,
        byte_order = ?byte_order,
        "[panel] renderer attached"
    );
    Ok(PanelAttachment::Attached(PanelRuntime {
        runtime,
        renderer,
        has_presented_scene: false,
        frames_since_stats: 0,
        overlapped,
        handover,
    }))
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// A project that registered no output gets its runtime back untouched.
    #[test]
    fn a_project_without_an_output_runs_headless() {
        let attachment = attach_panel_renderer(Runtime::new());
        assert!(matches!(attachment, Ok(PanelAttachment::NoOutput(_))));
    }

    /// A per-pixel cost is the draw's time shared over the pixels it counted,
    /// and a draw that counted none costs nothing per pixel.
    #[test]
    fn the_per_pixel_cost_divides_the_draw_by_the_pixels_it_counted() {
        assert_eq!(nanos_per_pixel(2_000, 500), 4_000);
        assert_eq!(
            nanos_per_pixel(185_200, 57_177),
            3_239,
            "the board's draw, as the console line reports it"
        );
        assert_eq!(
            nanos_per_pixel(185_200, 0),
            0,
            "a draw with no pixels has no per-pixel cost"
        );
    }
}
