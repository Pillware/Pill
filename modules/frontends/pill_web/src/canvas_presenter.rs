//! Showing a processor renderer's frames on the page's canvas.
//!
//! # Responsibilities
//!
//! - Widen one RGB565 display frame into RGBA bytes and stretch it over the
//!   page's canvas ([`CanvasPresenter::show`]).
//! - Keep the widened bytes and the display-sized canvas between frames, so
//!   showing a frame of the same size allocates nothing.
//! - Say once when the frames reach the canvas, and once when they cannot.
//!
//! # Design
//!
//! The software renderer draws into its own pixel buffer and hands it over
//! through `PillRenderer::display_frame` instead of drawing on a surface. Showing
//! those pixels is the frontend's job, because the frontend owns the canvas:
//! the same split the desktop player keeps with its GDI blit on Windows.
//!
//! The page canvas gets a 2D context, which a browser only gives while no other
//! kind of context holds the canvas. The GPU renderer's WebGPU context would,
//! but that renderer answers no display frame, so the blit is never made beside
//! it. The frame is written into a second canvas at the display's size, which is
//! never added to the page, and then drawn over the page canvas without
//! smoothing, so a 240x280 frame appears as a crisp enlargement of what an
//! embedded device's display would show.

// External crates
use pill_core::telemetry::telemetry_target;
use pill_core::{info, warn};
use pill_player::DisplayFrame;
use wasm_bindgen::{Clamped, JsCast};
use web_sys::{CanvasRenderingContext2d, HtmlCanvasElement, ImageData};

// =============================================================================
// CanvasPresenter
// =============================================================================

/// Shows a processor renderer's frames on the page canvas, from the first
/// frame the renderer hands over.
///
/// A renderer that draws on a surface hands over no frame, and nothing here
/// runs.
pub(crate) struct CanvasPresenter {
    /// The page canvas, until the blit over it is made.
    page_canvas: Option<HtmlCanvasElement>,
    /// The blit, made on the first frame.
    blit: Option<CanvasBlit>,
    /// Whether the blit could not be made or failed to draw. The page then
    /// stays as it is, and the failure is reported once rather than every
    /// frame.
    failed: bool,
}

impl CanvasPresenter {
    /// A display with no canvas yet; [`Self::set_canvas`] gives it one.
    pub(crate) fn new() -> Self {
        Self {
            page_canvas: None,
            blit: None,
            failed: false,
        }
    }

    /// Names the page canvas the frames are shown on.
    pub(crate) fn set_canvas(&mut self, page_canvas: HtmlCanvasElement) {
        self.page_canvas = Some(page_canvas);
    }

    /// Shows `frame` on the page canvas, when the renderer handed one over.
    ///
    /// The first frame makes the blit and logs that the frames reach the
    /// canvas. A failure is logged once, and every later frame is skipped.
    pub(crate) fn show(&mut self, frame: Option<DisplayFrame<'_>>) {
        let Some(frame) = frame else {
            return;
        };
        if self.failed {
            return;
        }
        // Step 1: make the blit on the first frame.
        if self.blit.is_none() {
            let Some(page_canvas) = self.page_canvas.clone() else {
                return;
            };
            match CanvasBlit::new(page_canvas) {
                Ok(blit) => {
                    info!(
                        target: telemetry_target::RENDERING,
                        width = frame.width,
                        height = frame.height,
                        "[web] showing the renderer's frames on the canvas"
                    );
                    self.blit = Some(blit);
                }
                Err(message) => {
                    warn!(
                        target: telemetry_target::RENDERING,
                        error = message.as_str(),
                        "[web] the renderer's frames cannot be shown on the canvas"
                    );
                    self.failed = true;
                    return;
                }
            }
        }
        // Step 2: draw the frame.
        let Some(blit) = &mut self.blit else {
            return;
        };
        if let Err(message) = blit.present(frame) {
            warn!(
                target: telemetry_target::RENDERING,
                error = message.as_str(),
                "[web] a frame could not be drawn on the canvas; no further frame is shown"
            );
            self.failed = true;
        }
    }
}

// =============================================================================
// CanvasBlit
// =============================================================================

/// The canvases and buffer one blit draws with.
struct CanvasBlit {
    /// The page canvas the frame is stretched over.
    page_canvas: HtmlCanvasElement,
    /// The page canvas's 2D context.
    page_context: CanvasRenderingContext2d,
    /// A canvas at the display's size that holds the frame before it is
    /// stretched. It is never added to the page.
    offscreen_canvas: HtmlCanvasElement,
    /// The display canvas's 2D context.
    canvas_context: CanvasRenderingContext2d,
    /// The frame widened to RGBA bytes, kept between frames.
    rgba_bytes: Vec<u8>,
}

impl CanvasBlit {
    /// Builds a blit over `page_canvas`.
    ///
    /// # Errors
    ///
    /// Returns a message when the page has no document, when a canvas cannot
    /// be created, or when either canvas refuses a 2D context. The page canvas
    /// refuses one when another kind of context already holds it.
    fn new(page_canvas: HtmlCanvasElement) -> Result<Self, String> {
        let page_context = context_2d(&page_canvas)?;
        let document = web_sys::window()
            .and_then(|window| window.document())
            .ok_or("the page has no document")?;
        let offscreen_canvas = document
            .create_element("canvas")
            .map_err(|error| format!("a canvas could not be created: {error:?}"))?
            .dyn_into::<HtmlCanvasElement>()
            .map_err(|_| "the created element is not a canvas".to_owned())?;
        let canvas_context = context_2d(&offscreen_canvas)?;
        Ok(Self {
            page_canvas,
            page_context,
            offscreen_canvas,
            canvas_context,
            rgba_bytes: Vec::new(),
        })
    }

    /// Shows `frame` stretched over the whole page canvas.
    ///
    /// A zero-sized canvas or frame is skipped.
    ///
    /// # Errors
    ///
    /// Returns a message when the browser refuses the image data, the write
    /// into the display canvas, or the draw onto the page canvas.
    fn present(&mut self, frame: DisplayFrame<'_>) -> Result<(), String> {
        let page_size = (self.page_canvas.width(), self.page_canvas.height());
        if page_size.0 == 0 || page_size.1 == 0 || frame.width == 0 || frame.height == 0 {
            return Ok(());
        }
        // Step 1: widen the frame into RGBA bytes.
        widen_into(frame, &mut self.rgba_bytes);

        // Step 2: write them into the display canvas, resized first when the
        // display's size changed.
        if self.offscreen_canvas.width() != frame.width
            || self.offscreen_canvas.height() != frame.height
        {
            self.offscreen_canvas.set_width(frame.width);
            self.offscreen_canvas.set_height(frame.height);
        }
        let image_data = ImageData::new_with_u8_clamped_array_and_sh(
            Clamped(&self.rgba_bytes),
            frame.width,
            frame.height,
        )
        .map_err(|error| format!("the frame's image data was refused: {error:?}"))?;
        self.canvas_context
            .put_image_data(&image_data, 0.0, 0.0)
            .map_err(|error| format!("the frame could not be written: {error:?}"))?;

        // Step 3: stretch it over the page canvas. Smoothing is turned off on
        // every frame, because resizing a canvas resets its context's state.
        self.page_context.set_image_smoothing_enabled(false);
        self.page_context
            .draw_image_with_html_canvas_element_and_dw_and_dh(
                &self.offscreen_canvas,
                0.0,
                0.0,
                f64::from(page_size.0),
                f64::from(page_size.1),
            )
            .map_err(|error| format!("the frame could not be drawn on the canvas: {error:?}"))
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// The 2D context of `canvas`.
///
/// # Errors
///
/// Returns a message when the canvas refuses one, which it does when another
/// kind of context already holds it.
fn context_2d(canvas: &HtmlCanvasElement) -> Result<CanvasRenderingContext2d, String> {
    canvas
        .get_context("2d")
        .map_err(|error| format!("the canvas refused a 2D context: {error:?}"))?
        .ok_or_else(|| "the canvas already holds another kind of context".to_owned())?
        .dyn_into::<CanvasRenderingContext2d>()
        .map_err(|_| "the canvas's context is not a 2D context".to_owned())
}

/// Widens the frame's RGB565 pixels into `rgba_bytes`, four opaque bytes a
/// pixel, reusing the buffer.
///
/// Each pixel is converted from the frame's byte order first, so a frame
/// stored for a display that reads the high byte first shows the same colours on
/// the page.
fn widen_into(frame: DisplayFrame<'_>, rgba_bytes: &mut Vec<u8>) {
    let pixel_count = frame.width as usize * frame.height as usize;
    rgba_bytes.resize(pixel_count * 4, 0);
    let byte_order = frame.byte_order;
    for (destination, pixel) in rgba_bytes
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(frame.pixels.iter().copied())
    {
        *destination = widen_pixel(byte_order.from_stored(pixel));
    }
}

/// Converts one packed RGB565 pixel into opaque RGBA bytes.
fn widen_pixel(pixel: u16) -> [u8; 4] {
    let widen = |value: u16, max: u16| {
        u8::try_from(u32::from(value) * 255 / u32::from(max)).unwrap_or(u8::MAX)
    };
    [
        widen((pixel >> 11) & 0x1F, 31),
        widen((pixel >> 5) & 0x3F, 63),
        widen(pixel & 0x1F, 31),
        u8::MAX,
    ]
}
