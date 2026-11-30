//! The renderer contract: the trait a frontend drives, what the renderer
//! reports for each frame, and a stub for builds without a GPU.
//!
//! # Responsibilities
//!
//! - Define [`PillRenderer`], the trait a frontend drives: resize, viewport,
//!   frame submission, surfaces, and asset invalidation.
//! - Report a frame's result ([`FrameOutcome`]) and the renderer's limits and
//!   frame statistics ([`RenderCapabilities`], [`RenderMetrics`]), so a
//!   frontend can display statistics without knowing which backend produced
//!   them.
//! - Name the future a renderer is built through ([`AttachFuture`]), so a
//!   frontend can await it where it cannot block - in a browser.
//! - Provide [`HeadlessRenderer`], the stub that keeps builds and tests
//!   without a GPU surface on the same call path as the wgpu backend.
//!
//! # Design
//!
//! The host drives the renderer through a `Box<dyn PillRenderer>`, so this
//! module names no graphics type: a windowed build implements the trait on its
//! wgpu renderer, a headless build swaps in [`HeadlessRenderer`], and the
//! frame loop cannot tell the two apart.

// Standard library
use std::future::Future;
use std::pin::Pin;

// External crates
use pill_engine::AssetManager;

// Current crate
use crate::{
    profile::RenderProfile, RawWindowData, RenderFrame, RenderViewport, RendererError, SurfaceId,
    SurfaceOptions,
};

// =============================================================================
// FrameOutcome
// =============================================================================

/// What one [`PillRenderer::render`] call did with the frame it was given.
///
/// A skipped frame is not a failure. The caller keeps running and shows
/// nothing new this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameOutcome {
    /// The frame was drawn and submitted to the surface.
    Presented,
    /// Nothing was drawn: every surface was minimized, could not present yet,
    /// or had no camera this frame - or the renderer is a stub with no GPU
    /// behind it.
    Skipped,
}

// =============================================================================
// RenderCapabilities
// =============================================================================

/// What the renderer can do: the limits of its device and the scene data it
/// draws.
///
/// The limits are what the device accepts. A caller that sizes transient
/// resources - render targets, uploads - reads them here instead of assuming
/// what a desktop GPU allows. A renderer with no GPU behind it reports the
/// zero defaults.
///
/// Not `Copy`: `consumed_components` is an owned list, not a `&'static` slice.
/// A renderer loaded as a module builds the list inside its own image, so a
/// static slice would point into that image after a reload unmaps it.
#[derive(Debug, Clone, Default)]
pub struct RenderCapabilities {
    /// Largest supported 2D texture dimension, in texels.
    pub max_texture_size: u32,
    /// Largest single GPU buffer the device accepts, in bytes.
    pub max_buffer_bytes: u64,
    /// Whether the surface presents high-dynamic-range output (wider range of
    /// brightness than a normal display shows). No renderer in this
    /// repository reports `true`.
    pub hdr: bool,
    /// Names of the components this renderer reads to build a frame, in the
    /// shared form every DLL knows a component type by.
    ///
    /// The host compares this list with the render components a project uses
    /// and warns about any the renderer ignores - a component that only
    /// another renderer's data crate draws, for example. The list is empty for
    /// a renderer that reads nothing, like the headless stub.
    pub consumed_components: Vec<String>,
    /// The target profile the renderer draws under, by name, when a build or a
    /// frontend told it which board it is for; `None` when it was given none
    /// and is drawing on whatever it was built for.
    ///
    /// A profile is what the target offers - its tiers, its budgets, its
    /// limits - so this is what an editor shows beside "this project is for a
    /// C6" and what a warning about a feature names.
    pub profile: Option<String>,
}

// =============================================================================
// RenderMetrics
// =============================================================================

/// How many named parts of a frame a renderer can report in
/// [`RenderMetrics::sections`].
///
/// A software renderer's draw has a handful of pieces worth timing on their
/// own - the clear, the scene, the UI, the debug lines - and six holds them
/// without the metrics growing an allocation, which a device frame would pay
/// for every frame.
pub const RENDER_SECTION_LIMIT: usize = 6;

/// Frame statistics from the most recent [`PillRenderer::render`] call that
/// drew a frame.
///
/// The windowed renderer fills these in as it works. The host reads them to
/// log the first presented frame and to notice when a pass stops drawing. A
/// renderer that has not drawn leaves every field at zero.
#[derive(Debug, Clone, Copy, Default)]
pub struct RenderMetrics {
    /// CPU time spent preparing the frame: syncing the assets, building the
    /// draw queue, and building and uploading the instance buffer.
    pub prepare_micros: u64,
    /// CPU time spent planning each extra surface's chain and submitting every
    /// drawn surface to the GPU.
    pub submit_micros: u64,
    /// Passes of the frame's chain that had at least one draw.
    ///
    /// This counts passes, not GPU draw commands. One pass draws all the
    /// instance runs it was planned with, using as many commands as those runs
    /// need. Compare it with `passes` to see how much of the chain drew; it
    /// says nothing about batching.
    pub passes_with_draws: u32,
    /// Passes of the frame's chain, whether or not they drew anything.
    pub passes: u32,
    /// Bytes of instance data the frame's draw queue carried.
    pub instance_bytes: u64,
    /// The parts of the draw the renderer timed, in the order it drew them, as
    /// `(label, microseconds)`; `None` from the first unused slot on.
    ///
    /// A software renderer splits its draw into the pieces a reader can act on
    /// (clearing the buffer, the scene, the UI, the debug lines) and a frontend
    /// logs each one as a section of the frame breakdown, under the section
    /// that holds the whole draw. A renderer with a GPU behind it leaves these
    /// empty: the device's own counters answer its questions.
    pub sections: [Option<(&'static str, u64)>; RENDER_SECTION_LIMIT],
    /// Triangles the rasterizer took in the frame, or `0` for a renderer that
    /// does not count them.
    pub triangles: u32,
    /// Pixels the rasterizer's pixel loop looked at: the rows' spans of each
    /// triangle inside the viewport.
    pub pixels_visited: u32,
    /// Pixels the pixel loop found inside a triangle. A loop whose spans are
    /// exact reports the visited count here; a looser one shows its waste as
    /// the difference.
    pub pixels_covered: u32,
    /// Pixels that passed the depth test and reached the framebuffer.
    pub pixels_written: u32,
}

// =============================================================================
// AttachFuture
// =============================================================================

/// A renderer that is still being built for a window: what a statically
/// linked renderer's attach returns.
///
/// It is a future because creating a GPU device takes time, and a browser only
/// finishes the work once control returns to its event loop. A native frontend
/// blocks on it once; a web frontend awaits it. Not `Send`: a web GPU handle
/// has to stay on the thread that created it.
pub type AttachFuture = Pin<Box<dyn Future<Output = Result<Box<dyn PillRenderer>, RendererError>>>>;

// =============================================================================
// PanelFrame
// =============================================================================

/// The pixels of one frame a processor renderer drew, for a frontend that shows
/// them.
///
/// A renderer with no graphics device behind it draws into its own pixel buffer;
/// a frontend that owns a window can put those pixels on screen itself. The
/// frame borrows the renderer's buffer, so showing it costs no copy and it stays
/// valid only while the renderer lives. The frontend shows it before it drops
/// the renderer, or detaches from it.
///
/// The pixels are packed RGB565, row-major from the top-left corner, which is
/// what a small display controller reads. Each one is stored in the frame's
/// [`PixelByteOrder`], the order the display it is drawn for reads the two bytes
/// in, so a driver can send the frame's memory as it is. A frontend showing the
/// pixels in a window reads each one back through that order, widens it and
/// scales the result to fill the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PanelFrame<'a> {
    /// Pixels across.
    pub width: u32,
    /// Pixel rows.
    pub height: u32,
    /// `width * height` packed RGB565 pixels, row-major from the top, each
    /// stored in [`Self::byte_order`].
    pub pixels: &'a [u16],
    /// The order each pixel's two bytes are stored in.
    pub byte_order: PixelByteOrder,
    /// The panel row these pixels start at, for a frame handed over in bands.
    ///
    /// Zero for a whole frame, which is what every output that sends a frame in
    /// one go sees. A frame sent in bands carries the height of its band and the
    /// row it belongs at, so the output can address its window and write the
    /// rows where they go instead of at the top.
    pub first_row: u32,
}

impl<'a> PanelFrame<'a> {
    /// The rows `first_row .. first_row + rows` of this frame, as a frame of
    /// their own.
    ///
    /// A band of a band is a band of the frame it came from: the row it starts
    /// at is added to the one this frame already carries.
    pub fn band(&self, first_row: u32, rows: u32) -> PanelFrame<'a> {
        let rows = rows.min(self.height.saturating_sub(first_row));
        let start = (first_row as usize * self.width as usize).min(self.pixels.len());
        let end = start + rows as usize * self.width as usize;
        PanelFrame {
            width: self.width,
            height: rows,
            pixels: &self.pixels[start..end.min(self.pixels.len())],
            byte_order: self.byte_order,
            first_row: self.first_row + first_row,
        }
    }
}

// =============================================================================
// PixelByteOrder
// =============================================================================

/// The order the two bytes of an RGB565 pixel are stored or sent in.
///
/// A display controller reads a 16-bit pixel as two bytes, and controllers do
/// not agree on which comes first: the ST7789 and the ILI9341 read the high
/// byte first, while a processor like the ESP32 stores a `u16` low byte first.
/// A renderer that stores its pixels in the order its display reads them lets
/// the driver send the frame's memory straight to the bus - by DMA, with no copy
/// - instead of swapping every pixel on the way out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PixelByteOrder {
    /// The low byte, with the blue channel and the low green bits, first.
    LowByteFirst,
    /// The high byte, with the red channel and the high green bits, first.
    HighByteFirst,
}

impl PixelByteOrder {
    /// The order this processor stores a `u16` in: what a pixel buffer holds
    /// when nothing asked for another order.
    pub const fn native() -> Self {
        if cfg!(target_endian = "little") {
            Self::LowByteFirst
        } else {
            Self::HighByteFirst
        }
    }

    /// The `u16` whose bytes in memory are the RGB565 value `rgb565` in this
    /// order.
    #[inline]
    pub const fn to_stored(self, rgb565: u16) -> u16 {
        match self {
            Self::LowByteFirst => rgb565.to_le(),
            Self::HighByteFirst => rgb565.to_be(),
        }
    }

    /// The RGB565 value of a pixel stored in this order: the inverse of
    /// [`Self::to_stored`].
    #[inline]
    pub const fn from_stored(self, stored: u16) -> u16 {
        match self {
            Self::LowByteFirst => u16::from_le(stored),
            Self::HighByteFirst => u16::from_be(stored),
        }
    }
}

impl Default for PixelByteOrder {
    fn default() -> Self {
        Self::native()
    }
}

// =============================================================================
// PillRenderer
// =============================================================================

/// The contract a renderer implements and a frontend drives once per frame.
///
/// Boxing it as `Box<dyn PillRenderer>` lets a frontend swap the wgpu backend
/// for [`HeadlessRenderer`] without touching its frame loop.
///
/// A wrapper that delegates to another renderer - the host's module renderer
/// does - must forward every method, including the ones with defaults. A
/// method it leaves out runs the trait's default instead of the wrapped
/// renderer's, and nothing reports the omission.
pub trait PillRenderer {
    /// Returns the limits of the device the renderer draws on.
    ///
    /// The default returns zeroed limits, which is all a renderer with no GPU
    /// behind it can say.
    fn capabilities(&self) -> RenderCapabilities {
        RenderCapabilities::default()
    }

    /// Draws from now on under the limits of the target this build was made
    /// for.
    ///
    /// A frontend calls this once, right after the renderer is built, with the
    /// profile its bundle carries: the target's built-in profile with the
    /// limits the project overrode on it. A renderer whose device has no
    /// profile to follow - a GPU backend reading its own limits from the
    /// device - keeps the default, which ignores it.
    fn apply_profile(&mut self, profile: &RenderProfile) {
        let _ = profile;
    }

    /// Keeps a second framebuffer from now on, so a frame can be drawn while
    /// the previous one is still being sent to the display.
    ///
    /// A renderer that can afford a second buffer implements this; the frontend
    /// turns it on from the target's profile and then stops waiting for the
    /// previous frame's transfer before it draws. The default ignores it, which
    /// is right for a renderer that already owns two buffers - a GPU swapchain
    /// - or one that cannot spare the memory.
    fn enable_double_buffering(&mut self, enabled: bool) {
        let _ = enabled;
    }

    /// Returns the statistics of the most recent frame that drew.
    ///
    /// The counts describe the last [`Self::render`] call that drew a frame;
    /// before the first such frame they are all zero.
    fn metrics(&self) -> RenderMetrics {
        RenderMetrics::default()
    }

    /// Tells the renderer that surface `id` now measures `width` by `height`
    /// physical pixels. An id the renderer does not draw does nothing.
    ///
    /// A zero width or height means the surface is minimized, and frames skip
    /// it until a usable size arrives. The primary surface is resized through
    /// its own id ([`SurfaceId::PRIMARY`]) like any other.
    ///
    /// This method has no default on purpose: a renderer that forgot to
    /// forward a resize would keep drawing at the old size, with nothing in
    /// the log to say why.
    fn resize_surface(&mut self, id: SurfaceId, width: u32, height: u32);

    /// Restricts drawing to a sub-region of surface `id`.
    ///
    /// `None` restores full-surface rendering. Required for the same reason
    /// [`Self::resize_surface`] is.
    fn set_surface_viewport(&mut self, id: SurfaceId, viewport: Option<RenderViewport>);

    /// Draws one frame from `assets` and presents it.
    ///
    /// Returns [`FrameOutcome::Skipped`] when there is nothing to present: a
    /// minimized surface, a surface that may not present yet, or a frame
    /// without a camera. That is a normal outcome, not an error.
    ///
    /// The asset store is read, not copied. The renderer compares it with what
    /// it last uploaded, and the borrow lasts for the call.
    ///
    /// # Errors
    ///
    /// Fails with [`RendererError`] when the GPU work itself fails: a lost or
    /// out-of-memory surface, a renderer resource the call referenced that is
    /// not in storage, or a command buffer that wgpu refuses at submission.
    ///
    /// An asset that will not build is not an error. The pass that needed it
    /// is reported and skipped.
    fn render(
        &mut self,
        frame: &RenderFrame,
        assets: &AssetManager,
    ) -> Result<FrameOutcome, RendererError>;

    /// Forces the next frame to rebuild every GPU object from the asset store.
    ///
    /// Normally the renderer rebuilds only what changed, tracked by content
    /// versions. This clears that bookkeeping, for a caller that replaced the
    /// whole asset set and cannot trust the recorded versions any more.
    fn invalidate_assets(&mut self);

    /// Starts drawing into another surface: a second window or canvas, sized
    /// `width` by `height` physical pixels. It is drawn after the primary
    /// surface, through the camera the frame resolved for it
    /// ([`RenderFrame::surface_views`]). Attaching an id that is already
    /// attached replaces that surface.
    ///
    /// The default refuses, for a renderer that draws one surface only.
    ///
    /// # Errors
    ///
    /// Returns [`RendererError::UnsupportedSurface`] if the renderer draws a
    /// single surface or `id` is [`SurfaceId::PRIMARY`]. Any other failure is
    /// one the surface creation itself reports.
    ///
    /// # Safety
    ///
    /// `window` must name a live window that outlives the surface. The caller
    /// keeps it alive until [`Self::detach_surface`] is called or the renderer
    /// is dropped, whichever comes first.
    unsafe fn attach_surface(
        &mut self,
        id: SurfaceId,
        window: RawWindowData,
        width: u32,
        height: u32,
        options: SurfaceOptions,
    ) -> Result<(), RendererError> {
        let _ = (window, width, height, options);
        Err(RendererError::UnsupportedSurface {
            detail: format!("surface {} (this renderer draws one surface)", id.0),
        })
    }

    /// Stops drawing into a surface attached with [`Self::attach_surface`] and
    /// releases it. An id the renderer does not draw does nothing.
    fn detach_surface(&mut self, _id: SurfaceId) {}

    /// Tells the renderer whether `id` may present on the next
    /// [`Self::render`].
    ///
    /// Some window systems pace a surface themselves - a Wayland subsurface,
    /// through its frame callbacks - so the frontend passes that state on. A
    /// surface that may not present is skipped instead of waited for. Every
    /// surface starts ready, and the primary surface is paced the same way.
    fn set_surface_ready(&mut self, _id: SurfaceId, _ready: bool) {}

    /// Takes the answers to the picks the GPU has finished since the last
    /// call.
    ///
    /// A pick is answered a few frames after it was asked, when the GPU has
    /// read the result back, and the frame that asked never waits for it. A
    /// pick on a surface the frame did not draw is answered in the same frame,
    /// with no hit. The frontend writes what this returns into the world's
    /// [`crate::editor::PickResults`]. The default answers nothing, for a renderer
    /// without a pick buffer.
    fn take_pick_results(&mut self) -> Vec<crate::editor::PickResult> {
        Vec::new()
    }

    /// Takes every preview the GPU has finished since the last call.
    ///
    /// A preview is read back a few frames after it was asked, like a pick. A
    /// request the renderer cannot draw is refused at once, so the caller does
    /// not wait for an answer that will never come. The frontend writes what
    /// this returns into the world's [`crate::editor::PreviewResults`]. The default
    /// answers nothing, for a renderer without an off-screen preview target.
    fn take_preview_results(&mut self) -> Vec<crate::editor::PreviewImage> {
        Vec::new()
    }

    /// The pixels of the most recent frame, for a renderer that draws on the
    /// processor and a frontend that shows them in a window.
    ///
    /// The returned view borrows the renderer's own buffer, so it is valid
    /// until the next [`Self::render`] or until the renderer is dropped. The
    /// default answers `None`, which is every renderer that presents through a
    /// graphics device: its frames are already on the surface it was attached
    /// to.
    fn panel_frame(&self) -> Option<PanelFrame<'_>> {
        None
    }

    /// Asks a renderer that draws on the processor to store its pixels in
    /// `byte_order`, the order the display its frames go to reads them in.
    ///
    /// A windowless frontend calls it once, after the attach, with the order
    /// its panel output declares; [`Self::panel_frame`] then reports the same
    /// order. Pixels already drawn are converted, so the next frame shows the
    /// same picture. The default ignores it, which is every renderer that
    /// presents through a graphics device: it has no pixels of its own to
    /// order.
    fn set_panel_byte_order(&mut self, byte_order: PixelByteOrder) {
        let _ = byte_order;
    }
}

// =============================================================================
// HeadlessRenderer
// =============================================================================

/// Stub renderer for frontends that run without a GPU surface.
///
/// Nothing reaches a GPU. Resize, viewport, surface readiness and asset
/// invalidation do nothing, [`PillRenderer::render`] returns
/// [`FrameOutcome::Skipped`], and the default methods answer with no picks and
/// no previews. [`PillRenderer::attach_surface`] keeps its default, which
/// refuses a second surface. A headless frame loop therefore runs unchanged.
#[derive(Default)]
pub struct HeadlessRenderer;

impl PillRenderer for HeadlessRenderer {
    fn resize_surface(&mut self, _: SurfaceId, _: u32, _: u32) {}
    fn set_surface_viewport(&mut self, _: SurfaceId, _: Option<RenderViewport>) {}
    fn render(&mut self, _: &RenderFrame, _: &AssetManager) -> Result<FrameOutcome, RendererError> {
        Ok(FrameOutcome::Skipped)
    }
    fn invalidate_assets(&mut self) {}
}
