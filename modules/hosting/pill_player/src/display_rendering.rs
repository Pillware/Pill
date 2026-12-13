//! A renderer attached with no window, and the runtime that hands its frames to
//! the display output a project registered.
//!
//! # Responsibilities
//!
//! - Attach a statically linked project's renderer with no window, at the size
//!   of the [`DisplayOutputSlot`] the project inserted ([`attach_display_renderer`]).
//! - Run a frame at a time: the engine's frame, the renderer's draw of the frame
//!   the `rendering` system built, then the finished pixels to the project's
//!   output ([`DisplayRuntime`]).
//!
//! # Design
//!
//! An embedded device has no window, so the windowed runtime and its window bookkeeping do
//! not apply. What is left is a renderer that draws into its own pixel buffer,
//! built with no surface ([`RawWindowData::display`]), and the hand-over a
//! windowed frontend already does through [`PillRenderer::display_frame`]: here
//! the pixels go to the project's output instead of to a window.
//!
//! The project owns the output because it chose the display and wired it, so
//! this module names no display, no bus and no SDK. The output declares what
//! differs between displays: the byte order its display reads pixels in, and
//! whether a frame is still being sent after
//! [`DisplayOutput::begin_present`] returns. The renderer is set to that byte
//! order at attach.
//!
//! Each frame the runtime does the same three things. It waits until the display
//! is done with the previous frame, but only where the draw is about to write
//! the same pixels. It draws. It starts sending the new frame. The engine's
//! next frame runs while an output that queues its transfers is still sending.
//!
//! It times those steps and adds them to the frame breakdown as sections of its
//! own. On an embedded device they set the frame rate: the wait, the draw and the
//! hand-over. The parts the renderer timed inside its draw are reported under
//! the draw's section, so the breakdown says what the draw spent its time on
//! without the frontend knowing the renderer's internals. Every so often it
//! also reports the pixels the draw visited, covered and wrote.
//!
//! [`DisplayOutput::begin_present`]: pill_renderer_api::DisplayOutput::begin_present

// Standard library
use std::time::Duration;

// External crates
use pill_core::info;
use pill_core::platform::Instant;
use pill_core::telemetry::telemetry_target;
use pill_engine::{AssetManager, Engine};
use pill_renderer_api::{
    DisplayOutputSlot, FrameOutcome, PillRenderer, RawWindowData, RenderFrame, RendererError,
    StripHandover, SurfaceId,
};

// Current crate
use crate::{FrameDriver, Runtime};

// =============================================================================
// Constants
// =============================================================================

/// The breakdown section the renderer's draw of the frame is reported under.
const DISPLAY_DRAW_SECTION: &str = "display draw";

/// The breakdown section the hand-over of the finished pixels is reported
/// under. For an output that sends a frame before it returns, it holds the
/// whole transfer. For one that queues the transfer, it holds only the start.
const DISPLAY_PRESENT_SECTION: &str = "display hand-over";

/// The breakdown section for the wait until the display has finished reading the
/// previous frame. It holds the part of a queued transfer that the engine's
/// frame did not cover, and is about zero for an output that sends a frame
/// before it returns.
const DISPLAY_TRANSFER_WAIT_SECTION: &str = "display transfer wait";

/// The error detail an attach reports when the build links no renderer for its
/// target.
const NO_LINKED_RENDERER_DETAIL: &str =
    "the project registered a display output, but this build links no renderer for its target";

/// Frames that counted triangles between two reports of the rasterizer's pixel
/// counts.
///
/// The pixel counts answer a question the section times cannot: how much of the
/// pixel loop's work reached the screen. They change every frame, so they are
/// reported only once in a while, not with every draw.
const FRAMES_PER_STATS_REPORT: u32 = 60;

// =============================================================================
// DisplayAttachment
// =============================================================================

/// What [`attach_display_renderer`] found.
pub enum DisplayAttachment {
    /// The project registered an output. Its renderer is attached, and every
    /// frame reaches the output.
    Attached(DisplayRuntime),
    /// The project registered no output, so there is nothing to draw for. The
    /// runtime comes back unchanged and runs headless.
    NoOutput(Runtime),
}

// =============================================================================
// DisplayRuntime
// =============================================================================

/// A statically linked project whose renderer draws into its own buffer, with
/// every finished frame handed to the project's [`DisplayOutputSlot`].
pub struct DisplayRuntime {
    /// The engine, the project and the frame loop's statistics.
    runtime: Runtime,
    /// The renderer, built with no window at the output's size.
    renderer: Box<dyn PillRenderer>,
    /// Whether a frame with draws has been handed over yet, so the first one is
    /// reported once.
    has_presented_scene: bool,
    /// Frames that counted triangles since the last report of the rasterizer's
    /// pixel counts.
    frames_since_stats_report: u32,
    /// Whether the renderer keeps a second framebuffer, so the next frame can be
    /// drawn while the previous one is still being sent.
    frames_overlap: bool,
    /// The banded handover this runtime sends frames through, when the renderer
    /// draws in bands and the display takes them.
    strip_handover: Option<StripHandover>,
}

impl DisplayRuntime {
    /// The engine this runtime runs.
    pub fn engine(&self) -> &Engine {
        self.runtime.engine()
    }

    /// Draws the frame the `rendering` system left in the world and hands the
    /// pixels to the project's output.
    ///
    /// A world with no frame, no asset store or no display output draws nothing,
    /// and no pixels are handed over. A frame the renderer skipped, for example
    /// because there is no camera yet, is not handed over either, and neither is
    /// a frame with no pixel buffer. None of these cases is an error. The steps
    /// it runs are added to the frame breakdown, so the report explains an
    /// embedded device's frame rate in a way the engine's own steps cannot.
    ///
    /// # Errors
    ///
    /// Returns whatever the renderer's `render` returns.
    fn draw_and_present(&mut self) -> Result<(), RendererError> {
        // Step 1: borrow the frame, the asset store it was built from and the
        // display output from the world, and keep them for the whole draw. The
        // borrow keeps the world unchanged until the block ends, after which
        // the engine can be borrowed mutably below.
        let (wait_duration, draw_duration, present_duration, drawn_instance_count) = {
            let world = self.runtime.engine().world();
            let (Some(frame), Some(assets), Some(display_output_slot)) = (
                world.get_resource::<RenderFrame>(),
                world.get_resource::<AssetManager>(),
                world.get_resource::<DisplayOutputSlot>(),
            ) else {
                return Ok(());
            };
            // Step 2: wait for the display to finish with the previous frame.
            // The draw is about to overwrite the pixels it is reading. Three
            // cases skip the wait: an output that sent the frame already, a
            // renderer with a second framebuffer, and one that draws in bands.
            // In the last case the display reads the staging buffers, not the
            // framebuffer.
            let wait_started = Instant::now();
            if !self.frames_overlap && self.strip_handover.is_none() {
                display_output_slot.finish_present();
            }
            let wait_duration = wait_started.elapsed();
            // Step 3: draw the frame. A frame the renderer skipped is not
            // presented.
            let draw_started = Instant::now();
            let outcome = self.renderer.render(frame, assets)?;
            let draw_duration = draw_started.elapsed();
            if !matches!(outcome, FrameOutcome::Presented) {
                return Ok(());
            }
            // Step 4: hand the finished pixels over. An output that queues the
            // transfer returns while the display is still reading them.
            let Some(display_frame) = self.renderer.display_frame() else {
                return Ok(());
            };
            let present_started = Instant::now();
            match self.strip_handover.as_mut() {
                // SAFETY: a band is copied into the hand-over's own buffer, and
                // that buffer is refilled only after the output has finished
                // reading it.
                Some(strip_handover) => unsafe {
                    strip_handover.present(display_output_slot, display_frame)
                },
                // SAFETY: the pixels are the renderer's own buffer, and this
                // runtime owns the renderer: the next call waits (step 2)
                // before it renders, and `Drop` waits before the renderer goes.
                None => unsafe { display_output_slot.begin_present(display_frame) },
            }
            let present_duration = present_started.elapsed();
            (
                wait_duration,
                draw_duration,
                present_duration,
                frame.instances.len(),
            )
        };

        // Step 5: add this frontend's own steps to the frame breakdown. The
        // parts the renderer timed inside the draw go under the draw, in the
        // order it drew them.
        let render_metrics = self.renderer.metrics();
        let engine = self.runtime.engine_mut();
        engine.record_frame_section(DISPLAY_TRANSFER_WAIT_SECTION, wait_duration);
        engine.record_frame_section(DISPLAY_DRAW_SECTION, draw_duration);
        for (section, section_micros) in render_metrics.sections.into_iter().flatten() {
            engine.record_frame_subsection(
                DISPLAY_DRAW_SECTION,
                section,
                Duration::from_micros(section_micros),
            );
        }
        engine.record_frame_section(DISPLAY_PRESENT_SECTION, present_duration);

        // Step 6: report the first frame that drew something.
        if !self.has_presented_scene && render_metrics.passes_with_draws > 0 {
            self.has_presented_scene = true;
            info!(
                target: telemetry_target::RENDERING,
                instances = drawn_instance_count,
                draw_micros = draw_duration.as_micros() as u64,
                present_micros = present_duration.as_micros() as u64,
                "[display] first frame presented"
            );
        }

        // Step 7: every so often, while the frame breakdown is recording,
        // report what the pixel loop looked at and what it cost. A renderer
        // that visits many times the pixels it writes usually spends the draw
        // on bounding boxes, back faces and overdraw. One that counts nothing
        // has nothing to report. The per-pixel figures divide this frame's draw
        // by its own counts, so the frontend needs no model of the pixel loop.
        if !engine.frame_breakdown_enabled() || render_metrics.triangles == 0 {
            return Ok(());
        }
        self.frames_since_stats_report += 1;
        if self.frames_since_stats_report >= FRAMES_PER_STATS_REPORT {
            self.frames_since_stats_report = 0;
            let draw_micros = draw_duration.as_micros() as u64;
            info!(
                target: telemetry_target::RENDERING,
                triangles = render_metrics.triangles,
                pixels_visited = render_metrics.pixels_visited,
                pixels_covered = render_metrics.pixels_covered,
                pixels_written = render_metrics.pixels_written,
                draw_micros,
                nanos_per_visited_pixel = nanos_per_pixel(draw_micros, render_metrics.pixels_visited),
                nanos_per_written_pixel = nanos_per_pixel(draw_micros, render_metrics.pixels_written),
                "[display] draw stats"
            );
        }
        Ok(())
    }
}

/// Returns the nanoseconds per pixel for a draw that took `elapsed_micros` and
/// counted `pixel_count` pixels.
///
/// A draw that counted no pixels has no per-pixel cost to report, so it returns
/// zero.
fn nanos_per_pixel(elapsed_micros: u64, pixel_count: u32) -> u64 {
    if pixel_count == 0 {
        return 0;
    }
    elapsed_micros.saturating_mul(1_000) / u64::from(pixel_count)
}

impl Drop for DisplayRuntime {
    fn drop(&mut self) {
        // The display may still be reading the last frame out of the
        // renderer's buffer, and the renderer goes with this runtime.
        if let Some(display_output_slot) = self
            .runtime
            .engine()
            .world()
            .get_resource::<DisplayOutputSlot>()
        {
            display_output_slot.finish_present();
        }
    }
}

impl FrameDriver for DisplayRuntime {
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
/// the display output the project registered.
///
/// Call it once the project is set up, because the project inserts its
/// [`DisplayOutputSlot`] from its `init`. Without one, the runtime comes back as
/// [`DisplayAttachment::NoOutput`] and nothing is registered.
///
/// # Errors
///
/// Returns [`RendererError::Other`] when the project registered an output but
/// the build links no renderer for its target, or when the renderer's
/// registration reports a non-zero status. It also passes on whatever the
/// renderer's attach reports, which is how a renderer that needs a GPU surface
/// refuses to be built with no window.
pub fn attach_display_renderer(mut runtime: Runtime) -> Result<DisplayAttachment, RendererError> {
    // Step 1: no output means nothing to draw for. One that is there says
    // how big its display is and which byte order it reads.
    let Some(((width, height), byte_order)) = runtime
        .engine()
        .world()
        .get_resource::<DisplayOutputSlot>()
        .map(|display_output_slot| (display_output_slot.size(), display_output_slot.byte_order()))
    else {
        return Ok(DisplayAttachment::NoOutput(runtime));
    };
    let Some((linked_renderer, system_owner)) = runtime.static_renderer() else {
        return Err(RendererError::Other {
            detail: NO_LINKED_RENDERER_DETAIL.to_owned(),
        });
    };
    // Step 2: run the renderer's registration under the owner the engine keeps
    // for it. Only the renderer's `init` half runs. The project's own entry
    // point already registered every declaration the image holds, the
    // renderer's `rendering` system among them. Walking them a second time
    // would add a second copy of every system.
    let registration_status = crate::registration::register_module(
        runtime.engine_mut(),
        Some(system_owner),
        linked_renderer.init,
    );
    if registration_status != 0 {
        return Err(RendererError::Other {
            detail: format!("the renderer failed to initialize with status {registration_status}"),
        });
    }
    // Step 3: build it with no window, at the output's size, storing its
    // pixels in the order the output's display reads them.
    // SAFETY: the attach contract asks that the window the renderer draws on
    // outlives it. A display attach names no window, so there is none to outlive.
    let attach_future =
        unsafe { (linked_renderer.attach)(RawWindowData::display(), width, height) };
    let mut renderer = pill_core::platform::futures::block_on(attach_future)?;
    renderer.resize_surface(SurfaceId::PRIMARY, width, height);
    renderer.set_frame_byte_order(byte_order);
    // Step 4: ask the renderer how it hands frames over. The profile its build
    // resolved stays inside the renderer, so this module only asks. A renderer
    // with a second framebuffer needs nothing more. One that draws in bands
    // needs an output that takes bands; an output that does not gets whole
    // frames, which every output can take.
    let frame_handover = renderer.frame_handover();
    let band_row_count = if frame_handover.strips {
        runtime
            .engine()
            .world()
            .get_resource::<DisplayOutputSlot>()
            .and_then(|display_output_slot| display_output_slot.strip_rows())
    } else {
        None
    };
    let frames_overlap = frame_handover.overlaps;
    let strip_handover = band_row_count.map(StripHandover::new);
    info!(
        target: telemetry_target::RENDERING,
        width,
        height,
        byte_order = ?byte_order,
        "[display] renderer attached"
    );
    Ok(DisplayAttachment::Attached(DisplayRuntime {
        runtime,
        renderer,
        has_presented_scene: false,
        frames_since_stats_report: 0,
        frames_overlap,
        strip_handover,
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
        let attachment = attach_display_renderer(Runtime::new());
        assert!(matches!(attachment, Ok(DisplayAttachment::NoOutput(_))));
    }

    /// The per-pixel cost is the draw's time divided by the pixels it counted,
    /// and a draw that counted no pixels costs nothing per pixel.
    #[test]
    fn the_per_pixel_cost_divides_the_draw_by_the_pixels_it_counted() {
        assert_eq!(nanos_per_pixel(2_000, 500), 4_000);
        assert_eq!(
            nanos_per_pixel(185_200, 57_177),
            3_239,
            "the embedded device's frame rate, as the console line reports it"
        );
        assert_eq!(
            nanos_per_pixel(185_200, 0),
            0,
            "a draw with no pixels has no per-pixel cost"
        );
    }
}
