//! The renderer contract: the trait a frontend drives, what the renderer
//! reports for each frame, and a stub for builds without a GPU.
//!
//! # Responsibilities
//!
//! - Define [`PillRenderer`], the trait a frontend drives: resize, viewport,
//!   frame submission, surfaces, and asset invalidation.
//! - Report a frame's result ([`FrameOutcome`]) and the renderer's limits and
//!   frame statistics ([`RenderCapabilities`], [`RenderMetrics`]). A frontend
//!   can show the statistics without knowing which backend produced them.
//! - Name the future a renderer is built through ([`AttachFuture`]), so a
//!   frontend that cannot block, such as a browser, can await it.
//! - Provide [`HeadlessRenderer`], the stub that keeps builds and tests
//!   without a GPU surface on the same call path as the wgpu backend.
//!
//! # Design
//!
//! The host drives the renderer through a `Box<dyn PillRenderer>`, so this
//! module names no graphics type. A windowed build implements the trait on its
//! wgpu renderer, and a headless build swaps in [`HeadlessRenderer`]. The frame
//! loop cannot tell the two apart.

// Standard library
use std::future::Future;
use std::pin::Pin;

// External crates
use pill_engine::{AssetManager, World};

// Current crate
use crate::{
    FrameHandover, PresentPreference, RawWindowData, RenderFrame, RenderViewport, RendererError,
    SurfaceId, SurfaceOptions,
};

// =============================================================================
// Constants
// =============================================================================

/// The number of named parts of a frame a renderer can report in
/// [`RenderMetrics::sections`].
///
/// The software renderer times four parts of its draw - the clear, the scene,
/// the UI and the debug lines - and the six slots hold them, so the metrics
/// never allocate. A renderer that presents through a device would pay for that
/// allocation every frame.
pub const RENDER_SECTION_LIMIT: usize = 6;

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
    /// Nothing was drawn. Every surface was minimized, could not present yet,
    /// or had no camera this frame. A stub renderer with no GPU behind it
    /// reports this too.
    Skipped,
}

// =============================================================================
// RenderCapabilities
// =============================================================================

/// What the renderer can do: the limits of its device, the components it
/// reads, and the providers it hosts.
///
/// The limits are what the device accepts. A caller that sizes transient
/// resources, such as render targets and uploads, should read them here instead
/// of assuming what a desktop GPU allows. A renderer with no GPU behind it
/// reports the zero defaults.
///
/// It is not `Copy` because `consumed_components` is an owned list, not a
/// `&'static` slice. A renderer loaded as a module builds that list inside its
/// own image, and a static slice would point into the image after a reload
/// unmaps it.
#[derive(Debug, Clone, Default)]
pub struct RenderCapabilities {
    /// The largest 2D texture side the device accepts, in texels.
    pub max_texture_size: u32,
    /// The largest single GPU buffer the device accepts, in bytes.
    pub max_buffer_bytes: u64,
    /// Whether the surface presents high-dynamic-range output (wider range of
    /// brightness than a normal display shows). No renderer in this
    /// repository reports `true`.
    pub hdr: bool,
    /// Names of the components this renderer reads to build a frame, in the
    /// shared form every DLL knows a component type by.
    ///
    /// The host compares this list with the render components the project uses
    /// and warns about any the renderer ignores. One example is a component
    /// that only another renderer draws. The list is empty for a renderer that
    /// reads nothing, like the headless stub.
    pub consumed_components: Vec<String>,
    /// The name of the software renderer config this renderer draws under.
    ///
    /// A build or a frontend sets it when it says which embedded device the
    /// renderer is for. `None` means nothing named one, and the renderer draws
    /// for whatever target it was built for. The config describes what the
    /// target offers: its shading methods, its budgets and its limits.
    pub software_renderer_config: Option<String>,
    /// The providers this renderer hosts, as each one declares itself, so a
    /// caller can see which roles they fill.
    ///
    /// Empty for a renderer that hosts none, like the headless stub, and for a
    /// renderer whose providers are all compiled out. The windowed renderer
    /// leaves it empty too: it keeps its providers inside its own module and
    /// does not report them here.
    pub hosted_providers: Vec<crate::ProviderDeclaration>,
}

// =============================================================================
// RenderMetrics
// =============================================================================

/// Frame statistics from the most recent [`PillRenderer::render`] call that
/// drew a frame.
///
/// A renderer fills them in as it draws. The host reads them to log the first
/// presented frame and to notice when a pass stops drawing. A renderer that has
/// not drawn leaves every field at zero.
#[derive(Debug, Clone, Copy, Default)]
pub struct RenderMetrics {
    /// CPU time spent bringing the GPU copies of the assets up to date.
    pub prepare_micros: u64,
    /// CPU time spent uploading what the world queries found, then recording and submitting
    /// every drawn surface.
    pub submit_micros: u64,
    /// Passes of the frame's rendering chain that had at least one draw.
    ///
    /// This counts passes, not GPU draw commands. A pass draws every instance
    /// run it was planned with, using as many commands as those runs need.
    /// Comparing it with `passes` shows how much of the rendering chain drew. It says
    /// nothing about batching.
    pub passes_with_draws: u32,
    /// Passes of the frame's rendering chain, whether or not they drew anything.
    pub passes: u32,
    pub instances: u32,
    pub instance_bytes: u64,
    /// The parts of the draw the renderer timed, in the order it drew them, as
    /// `(label, microseconds)`. Every slot from the first unused one on is
    /// `None`.
    ///
    /// The software renderer splits its draw into the pieces a reader can act
    /// on: clearing the buffer, the scene, the UI and the debug lines. A
    /// frontend logs each one as a section of the frame breakdown, under the
    /// section that holds the whole draw. A renderer with a GPU behind it
    /// leaves these empty, because the device has counters of its own.
    pub sections: [Option<(&'static str, u64)>; RENDER_SECTION_LIMIT],
    /// Triangles the rasterizer drew in the frame, or `0` for a renderer that
    /// does not count them.
    pub triangles: u32,
    /// Pixels the rasterizer's pixel loop looked at. That is each row's span of
    /// a triangle, clipped to the viewport.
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

/// A renderer that is still being built for a window: what the attach of a
/// statically linked renderer returns.
///
/// It is a future because creating a GPU device takes time, and a browser only
/// finishes the work once control returns to its event loop. A native frontend
/// blocks on it once; a web frontend awaits it. It is not `Send`: a web GPU
/// handle has to stay on the thread that created it.
pub type AttachFuture = Pin<Box<dyn Future<Output = Result<Box<dyn PillRenderer>, RendererError>>>>;

// =============================================================================
// DisplayFrame
// =============================================================================

/// The pixels of one frame a processor renderer drew, so a frontend can show
/// them.
///
/// A renderer with no graphics device behind it draws into its own pixel
/// buffer, and a frontend that owns a window can put those pixels on screen
/// itself. The frame borrows the renderer's buffer, so showing it copies
/// nothing, and the pixels stay valid only while the renderer lives. A frontend
/// shows the frame before it drops the renderer or detaches from it.
///
/// The pixels are packed RGB565, row-major from the top-left corner, which is
/// the form a small display controller reads. Each one is stored in the order
/// given by [`PixelByteOrder`]: the order the display it is drawn for reads the
/// two bytes in, so a driver can send the frame's memory as it is. A frontend
/// that shows the pixels in a window reads each one back through that order,
/// widens it and scales the result to fill the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayFrame<'a> {
    /// Pixels across.
    pub width: u32,
    /// Pixel rows.
    pub height: u32,
    /// `width * height` packed RGB565 pixels, row-major from the top, each
    /// stored in [`Self::byte_order`].
    pub pixels: &'a [u16],
    /// The order each pixel's two bytes are stored in.
    pub byte_order: PixelByteOrder,
    /// The display row these pixels start at, for a frame handed over in bands.
    ///
    /// It is zero for a whole frame, which is all an output that sends a frame
    /// in one go sees. A band carries its own height and the row it belongs at.
    /// The output uses them to set its row window and write the band at that
    /// row instead of at the top.
    pub first_row: u32,
}

impl<'a> DisplayFrame<'a> {
    /// Returns the rows of this frame from `band_first_row` up to but not
    /// including `band_first_row + row_count`, as a frame of their own.
    ///
    /// The result stops at the frame's last row, so a range that runs past it
    /// comes back shorter. A band of a band is a band of the original frame:
    /// the row it starts at is added to the one this frame already carries.
    pub fn band(&self, band_first_row: u32, row_count: u32) -> DisplayFrame<'a> {
        let band_row_count = row_count.min(self.height.saturating_sub(band_first_row));
        let start_pixel_index =
            (band_first_row as usize * self.width as usize).min(self.pixels.len());
        let end_pixel_index = start_pixel_index + band_row_count as usize * self.width as usize;
        DisplayFrame {
            width: self.width,
            height: band_row_count,
            pixels: &self.pixels[start_pixel_index..end_pixel_index.min(self.pixels.len())],
            byte_order: self.byte_order,
            first_row: self.first_row + band_first_row,
        }
    }
}

// =============================================================================
// PixelByteOrder
// =============================================================================

/// The order the two bytes of an RGB565 pixel are stored or sent in.
///
/// A display controller reads a 16-bit pixel as two bytes, and controllers do
/// not agree on which byte comes first. The ST7789 and the ILI9341 read the
/// high byte first, while a processor like the ESP32 stores a `u16` with the
/// low byte first. When a renderer stores its pixels in the order its display
/// reads them, the driver can send the frame's memory straight to the bus, by
/// DMA and with no copy. Nothing has to swap every pixel on the way out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PixelByteOrder {
    /// The low byte, with the blue channel and the low green bits, first.
    LowByteFirst,
    /// The high byte, with the red channel and the high green bits, first.
    HighByteFirst,
}

impl PixelByteOrder {
    /// The order the processor this build targets stores a `u16` in. A pixel
    /// buffer holds this order until something asks for another one.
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

    /// The RGB565 value of a pixel stored in this order. It undoes
    /// [`Self::to_stored`].
    #[inline]
    pub const fn from_stored(self, stored_pixel: u16) -> u16 {
        match self {
            Self::LowByteFirst => u16::from_le(stored_pixel),
            Self::HighByteFirst => u16::from_be(stored_pixel),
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
/// A wrapper that delegates to another renderer, as the host's module renderer
/// does, must forward every method whose answer differs from the trait default.
/// A method it leaves out runs the trait's default instead of the wrapped
/// renderer's, and nothing reports the omission.
pub trait PillRenderer {
    /// Returns what this renderer can do: its limits, the components it reads
    /// and the providers it hosts.
    ///
    /// The default reports zeroed limits, no components and no providers, which
    /// is all a renderer with no GPU behind it can say.
    fn capabilities(&self) -> RenderCapabilities {
        RenderCapabilities::default()
    }

    /// How this renderer hands its frames to the display output the project
    /// registered.
    ///
    /// A processor renderer works this out from the config its build carries,
    /// so the config stays inside the renderer and its own crate. The frontend
    /// needs only two answers: whether it may hand over the next frame before
    /// the previous one has been sent, and whether the renderer wants the
    /// display to take the frame in bands.
    ///
    /// The default hands over one whole frame at a time and waits for its
    /// transfer. That is what every renderer with a graphics device behind it
    /// does, because its frames are already on their surface.
    fn frame_handover(&self) -> FrameHandover {
        FrameHandover::SINGLE
    }

    /// Returns the statistics of the most recent frame that drew.
    ///
    /// Before the first frame that drew, every count is zero.
    fn metrics(&self) -> RenderMetrics {
        RenderMetrics::default()
    }

    /// Whether the renderer is still starting or has assets on their way to the GPU, so a frame
    /// that shows nothing still moves them on.
    fn is_loading(&self) -> bool {
        false
    }

    /// Returns the render graph summary of the most recent frame as JSON, when
    /// this renderer builds one.
    ///
    /// The default is `None`, for renderers with no render graph. A renderer
    /// that implements it returns the schema-1 document defined by
    /// [`crate::render_graph`] that its resolved per-surface graphs produced
    /// in the last drawn frame.
    fn render_graph_json(&self) -> Option<String> {
        None
    }

    /// Requests a full render graph capture for the next `frames` drawn frames.
    ///
    /// The default does nothing, for renderers with no render graph. A
    /// renderer that implements capture returns the document defined by
    /// [`crate::render_graph`], with `captured: true` on each captured
    /// surface, and keeps no capture data on the frame path until this is
    /// called.
    fn request_render_graph_capture(&mut self, _frames: u32) {}

    /// Returns the captured render graph JSON when the most recent drawn frame
    /// was a requested capture.
    ///
    /// The document follows [`crate::render_graph`] and carries `captured:
    /// true` on the surfaces the frame captured.
    fn render_graph_capture_json(&self) -> Option<String> {
        None
    }

    /// Takes every surface graph document that changed in the most recent drawn
    /// frame.
    ///
    /// The default returns no changes, for renderers without a render graph.
    /// Each document follows [`crate::render_graph`]: `captured: false` for a
    /// structure summary, or `captured: true` when a full capture was taken.
    /// A change carries its own frame when it belongs to an earlier capture
    /// frame than the one it is attached to.
    fn take_render_graph_changes(&mut self) -> Vec<crate::render_graph::RenderGraphChange> {
        Vec::new()
    }

    /// Tells the renderer that surface `id` now measures `width` by `height`
    /// physical pixels. An id the renderer does not draw does nothing.
    ///
    /// A zero width or height means the surface is minimized, and frames skip
    /// it until a usable size arrives. The primary surface is resized through
    /// its own id ([`SurfaceId::PRIMARY`]) like any other.
    ///
    /// This method has no default on purpose. A renderer that forgot to forward
    /// a resize would keep drawing at the old size, and nothing in the log
    /// would say why.
    fn resize_surface(&mut self, id: SurfaceId, width: u32, height: u32);

    /// Restricts drawing to a sub-region of surface `id`.
    ///
    /// `None` restores full-surface rendering. It has no default for the same
    /// reason [`Self::resize_surface`] has none.
    fn set_surface_viewport(&mut self, id: SurfaceId, viewport: Option<RenderViewport>);

    /// Updates the renderer's retained scene; hosts call it right before [`Self::render`].
    /// No default, like [`Self::resize_surface`]: a forgotten forward would draw nothing.
    fn sync_scene(&mut self, world: &World, assets: &AssetManager);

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
    /// Fails with [`RendererError`] when the GPU work itself fails. That covers
    /// a lost or out-of-memory surface, a renderer resource the call names that
    /// is not in storage, and a command buffer that wgpu refuses at submission.
    ///
    /// An asset that will not build is not an error. The pass that needed it is
    /// reported and skipped.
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
    /// `width` by `height` physical pixels.
    ///
    /// It is drawn after the primary surface, through the camera the frame
    /// resolved for it ([`RenderFrame::surface_views`]). Attaching an id that is
    /// already attached replaces that surface.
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
    /// Some window systems pace a surface themselves, such as a Wayland
    /// subsurface through its frame callbacks, so the frontend passes that
    /// state on. A surface that may not present is skipped instead of waited
    /// for. Every surface starts ready, and the primary surface is paced the
    /// same way.
    fn set_surface_ready(&mut self, _id: SurfaceId, _ready: bool) {}

    /// Asks surface `id` to present the way `present` asks for, from the next
    /// frame on.
    ///
    /// A frontend calls it for the primary surface after the attach, with the
    /// mode the project's `engine.present_mode` setting names. An extra surface
    /// takes its mode from the [`SurfaceOptions`] it was attached with, and
    /// this call changes it later. A mode the surface does not offer, or one
    /// the driver refuses, presents with vsync instead, and the renderer says
    /// so. The default ignores the call, for a renderer with no swapchain of
    /// its own.
    fn set_surface_present(&mut self, id: SurfaceId, present: PresentPreference) {
        let _ = (id, present);
    }

    /// The refresh period of the display showing `id`. A renderer with frames in flight waits
    /// for an earlier frame at most this long, then skips drawing; the default ignores it.
    fn set_surface_frame_period(&mut self, id: SurfaceId, period: std::time::Duration) {
        let _ = (id, period);
    }

    /// Takes every snapshot the GPU has finished since the last call.
    ///
    /// A snapshot is read back a few frames after it was asked for, like a
    /// preview. A request the renderer will not draw is answered at once, with
    /// a refused colour image or an instance-id answer of `0`, so the caller
    /// never waits for an answer that cannot come. The frontend writes what
    /// this returns into the world's [`crate::editor::SnapshotResults`]. The
    /// default answers nothing, for a renderer without an off-screen target.
    fn take_snapshot_results(&mut self) -> Vec<crate::editor::SnapshotResult> {
        Vec::new()
    }

    /// Returns the pixels of the most recent frame, for a renderer that draws
    /// on the processor and a frontend that shows them in a window.
    ///
    /// The returned view borrows the renderer's own buffer, so it is valid
    /// until the next [`Self::render`] or until the renderer is dropped. The
    /// default answers `None`, which is every renderer that presents through a
    /// graphics device: its frames are already on the surface it was attached
    /// to.
    fn display_frame(&self) -> Option<DisplayFrame<'_>> {
        None
    }

    /// Asks a renderer that draws on the processor to store its pixels in
    /// `byte_order`, the order the display showing its frames reads them in.
    ///
    /// A windowless frontend calls it once, after the attach, with the order
    /// its display output declares, and [`Self::display_frame`] then reports
    /// the same order. Pixels already drawn are converted, so the picture on
    /// screen does not change. The default ignores the call, which is every
    /// renderer that presents through a graphics device: it has no pixels of
    /// its own to order.
    fn set_frame_byte_order(&mut self, byte_order: PixelByteOrder) {
        let _ = byte_order;
    }

    /// Asks a renderer that draws on the processor to draw its display frames
    /// at `width` by `height` pixels, from the next frame on.
    ///
    /// A frontend whose window only shows the frames scaled up calls it after
    /// the attach, with the size the project's `engine.display_size` setting
    /// names. A development run then draws at the resolution of the display a
    /// build ships to. A frontend that drives a display itself does not call
    /// it: the attach already passed the display's own resolution. A size whose
    /// buffers cannot be allocated leaves the frames at the size they had, and
    /// the renderer says so. The default ignores the call, which is every
    /// renderer that presents through a graphics device: it draws at its
    /// surface's size.
    fn set_display_frame_size(&mut self, width: u32, height: u32) {
        let _ = (width, height);
    }
}

// =============================================================================
// HeadlessRenderer
// =============================================================================

/// Stub renderer for frontends that run without a GPU surface.
///
/// Nothing reaches a GPU. Resize, viewport, surface readiness and asset
/// invalidation do nothing, and [`PillRenderer::render`] returns
/// [`FrameOutcome::Skipped`]. The default methods answer with zeroed
/// capabilities, zeroed metrics, and no snapshots or display frame.
/// [`PillRenderer::attach_surface`] keeps its default, which refuses a second
/// surface. A headless frame loop therefore runs unchanged.
#[derive(Default)]
pub struct HeadlessRenderer;

impl PillRenderer for HeadlessRenderer {
    fn resize_surface(&mut self, _: SurfaceId, _: u32, _: u32) {}
    fn set_surface_viewport(&mut self, _: SurfaceId, _: Option<RenderViewport>) {}
    fn sync_scene(&mut self, _: &World, _: &AssetManager) {}
    fn render(&mut self, _: &RenderFrame, _: &AssetManager) -> Result<FrameOutcome, RendererError> {
        Ok(FrameOutcome::Skipped)
    }
    fn invalidate_assets(&mut self) {}
}
