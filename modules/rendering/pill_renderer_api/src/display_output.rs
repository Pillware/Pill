//! Where a processor renderer's pixels go when no window shows them.
//!
//! # Responsibilities
//!
//! - Define [`DisplayOutput`], what a statically linked build implements to show
//!   the frames a processor renderer draws: a small display wired to an embedded device,
//!   for example.
//! - Define [`DisplayOutputSlot`], the world resource a project fills with its
//!   output and a windowless frontend reads after every frame.
//!
//! # Design
//!
//! A frontend that owns a window shows a [`DisplayFrame`] itself. An embedded device has no
//! window, and which display is wired to it, and how, is the project's choice,
//! so the project owns the output and the frontend only hands each finished
//! frame to it. The frame is lent, not copied: at display resolution one frame
//! can be most of a small chip's free memory. An output that takes the frame in
//! bands ([`StripHandover`]) gets a copy of one band at a time, never of the
//! whole frame.
//!
//! The slot holds a trait object whose code lives in the image that filled it.
//! Only a statically linked build may fill it: a development host reloads a
//! project's image, and an output left in the slot would then point at code
//! that is no longer the project's.
//!
//! The output sits behind a [`Mutex`] because a world resource must be `Sync`
//! and a display driver usually is not. Nothing contends for the lock: the
//! frontend presents from the frame loop's one thread.
//!
//! Three things differ from one display, bus and chip to the next, so the
//! output declares them rather than the frontend assuming them:
//!
//! - **The byte order** a pixel is read in ([`DisplayOutput::byte_order`]). The
//!   frontend tells the renderer, which stores its pixels that way, so the
//!   driver sends the frame's memory as it is instead of swapping every pixel.
//! - **Whether a frame is sent while the next one is prepared.** Sending a
//!   frame over a serial bus takes about as long as drawing it, and a bus with
//!   DMA moves it without the processor. An output that can do that starts the
//!   transfer in [`DisplayOutput::begin_present`] and returns. The frontend then
//!   waits in [`DisplayOutput::finish_present`] only when the renderer is about
//!   to draw into the same pixels again. An output that cannot keeps the
//!   defaults: the frame is sent, whole, before `begin_present` returns.
//! - **Whether a frame can be sent in bands** ([`DisplayOutput::strip_rows`]).
//!   A display controller that can set its row window takes the frame a band
//!   at a time, so the display reads one band while the processor copies the
//!   next. That is how a target with no second framebuffer still overlaps.

// Standard library
use std::sync::{Mutex, PoisonError};

// External crates
use pill_engine::Resource;

// Current crate
use crate::api::{DisplayFrame, PixelByteOrder};

// =============================================================================
// DisplayOutput
// =============================================================================

/// A display that shows the frames a processor renderer draws.
///
/// The frontend asks for [`Self::size`] and [`Self::byte_order`] once, before
/// the first frame, and sets the renderer up to match. It asks
/// [`Self::strip_rows`] once while attaching, to learn whether it can hand the
/// frame over in bands. After every frame the renderer drew it calls
/// [`Self::begin_present`], and before the renderer draws into the same pixels
/// again it calls [`Self::finish_present`]. An output that sends a frame in one
/// go implements [`Self::present`] alone; the other two then default to it.
pub trait DisplayOutput: Send + 'static {
    /// The display's resolution in pixels, as `(width, height)`.
    fn size(&self) -> (u32, u32);

    /// The order the display reads the two bytes of each pixel in.
    ///
    /// The renderer stores its pixels in this order, so the frames this output
    /// is handed already match it. The default is the processor's own order,
    /// which is what a renderer stores when nothing asks otherwise.
    fn byte_order(&self) -> PixelByteOrder {
        PixelByteOrder::native()
    }

    /// Shows one finished frame, and returns once the display has every pixel.
    ///
    /// `frame` is borrowed from the renderer for this call only. It holds
    /// `size().0 * size().1` packed RGB565 pixels, row by row from the top, in
    /// `frame.byte_order`. A display that cannot send the frame reports that
    /// itself, and the frame loop goes on either way.
    fn present(&mut self, frame: DisplayFrame<'_>);

    /// Starts showing one finished frame, and may return before the display has
    /// read all of it.
    ///
    /// An output whose bus moves a frame without the processor - SPI with
    /// DMA, for example - queues the transfer here and returns. The frame loop
    /// then runs the next frame while the display receives this one. The default
    /// is [`Self::present`]: the frame is sent before the call returns.
    ///
    /// An output that queues waits for the transfer it started before it
    /// begins the next one, so the caller does not have to.
    ///
    /// # Safety
    ///
    /// The output may go on reading `frame.pixels` after this returns. The
    /// caller keeps that memory allocated and unchanged until
    /// [`Self::finish_present`] has returned.
    unsafe fn begin_present(&mut self, frame: DisplayFrame<'_>) {
        self.present(frame);
    }

    /// The most rows this output takes in one transfer, when it can address a
    /// band of the display.
    ///
    /// A display controller that writes a band sets its row window to that
    /// band, and finds the rows in [`DisplayFrame::first_row`]. Returning
    /// `Some(rows)` lets a target with no second framebuffer still send one
    /// band while the next is copied: the frame loop copies the frame out one
    /// band of `rows` rows at a time and starts each band's transfer while it
    /// copies the next. The default is `None`, which means a frame is always
    /// handed over whole.
    fn strip_rows(&self) -> Option<u32> {
        None
    }

    /// Waits until the display has read every pixel of the frame
    /// [`Self::begin_present`] last started.
    ///
    /// Once it returns, the caller may draw into, move or free those pixels.
    /// The default returns at once, which is right for an output whose
    /// `begin_present` sends the whole frame before returning.
    fn finish_present(&mut self) {}
}

// =============================================================================
// DisplayOutputSlot
// =============================================================================

/// The world resource holding the display output a project registered.
///
/// A project inserts it from its `init`. A frontend with no window looks for
/// it once the project is set up. When the slot is there, the frontend attaches
/// the linked renderer at the output's size and presents every frame to it.
pub struct DisplayOutputSlot {
    /// The display output, behind a lock so the resource is `Sync`.
    display_output: Mutex<Box<dyn DisplayOutput>>,
}

impl DisplayOutputSlot {
    /// Wraps `display_output` so it can be inserted into the world.
    pub fn new(display_output: impl DisplayOutput) -> Self {
        Self {
            display_output: Mutex::new(Box::new(display_output)),
        }
    }

    /// The output's resolution, as `(width, height)`.
    pub fn size(&self) -> (u32, u32) {
        self.display_output
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .size()
    }

    /// The order the output's display reads each pixel's two bytes in.
    pub fn byte_order(&self) -> PixelByteOrder {
        self.display_output
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .byte_order()
    }

    /// Hands one finished frame to the output and returns once the display has
    /// every pixel.
    pub fn present(&self, frame: DisplayFrame<'_>) {
        self.display_output
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .present(frame);
    }

    /// Starts handing one finished frame to the output; see
    /// [`DisplayOutput::begin_present`].
    ///
    /// # Safety
    ///
    /// The output may go on reading `frame.pixels` after this returns. The
    /// caller keeps that memory allocated and unchanged until
    /// [`Self::finish_present`] has returned.
    pub unsafe fn begin_present(&self, frame: DisplayFrame<'_>) {
        let mut display_output = self
            .display_output
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        // SAFETY: the caller upholds this function's contract, which is the
        // output's.
        unsafe { display_output.begin_present(frame) };
    }

    /// Waits until the output has read every pixel of the frame
    /// [`Self::begin_present`] last started.
    pub fn finish_present(&self) {
        self.display_output
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .finish_present();
    }

    /// The most rows the output takes in one transfer, when it can address a
    /// band of the display; see [`DisplayOutput::strip_rows`].
    pub fn strip_rows(&self) -> Option<u32> {
        self.display_output
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .strip_rows()
    }
}

impl Resource for DisplayOutputSlot {
    /// Hardware, not game state: Play leaves the display alone and Stop does
    /// not restore it.
    fn play_state() -> pill_engine::PlayState {
        pill_engine::PlayState::Keep
    }

    /// The name that gives the slot one identity across artifacts, so an output
    /// a project inserted is still found when the frontend was compiled
    /// separately.
    fn shared_name() -> Option<&'static str> {
        Some("pill_renderer_api::DisplayOutputSlot")
    }
}

// =============================================================================
// FrameHandover
// =============================================================================

/// How a renderer hands its frames to a display output.
///
/// The renderer decides this from the profile its build carries, inside its own
/// crate; the frontend only asks, and the profile never crosses the contract.
pub struct FrameHandover {
    /// The renderer keeps a second framebuffer, so the frame it hands out is
    /// never the one the display was handed last.
    pub overlaps: bool,
    /// The renderer draws in bands, so the frontend hands over one band at a
    /// time, to an output that takes bands ([`DisplayOutput::strip_rows`]),
    /// instead of a whole frame.
    pub strips: bool,
}

impl FrameHandover {
    /// One whole frame at a time, waited for. That is what a renderer needs
    /// when it keeps a single buffer.
    pub const SINGLE: Self = Self {
        overlaps: false,
        strips: false,
    };

    /// The handover a renderer draws under. `overlaps` is set for a second
    /// framebuffer and `strips` for a frame the display takes in bands.
    pub const fn new(overlaps: bool, strips: bool) -> Self {
        Self { overlaps, strips }
    }
}

// =============================================================================
// StripHandover
// =============================================================================

/// Hands a finished frame to an output in bands, so the display can read one band
/// while the processor copies the next.
///
/// This is for a target whose profile has no second framebuffer. Copying the
/// frame into two small buffers costs one pass over its pixels and saves a
/// whole frame of RAM. The gain is that the band being sent and the band being
/// copied are different memory: the copy of band `k + 1` runs while the display
/// still reads band `k`, and the frame the renderer draws next is never the
/// memory the display is reading.
///
/// A band holds as many rows as the output asked for
/// ([`DisplayOutput::strip_rows`]). A frame whose rows do not divide evenly ends
/// with a shorter band, and a frame that fits in one band is handed over in
/// one.
///
/// A buffer is refilled only when the output says its previous band is done,
/// which is what makes the hand-over safe for any output, whether it queues its
/// transfers or waits in the call. The two buffers alternate, and once both
/// have been used, every band begins by waiting for the transfer before it.
pub struct StripHandover {
    /// Rows per band, as the output asked for; at least one.
    band_row_count: u32,
    /// The two staging buffers, alternating band by band.
    staging_buffers: [Vec<u16>; 2],
    /// The index of the buffer the next band is copied into.
    next_buffer_index: usize,
    /// Whether both buffers have been handed out, so the next reuse has to wait
    /// for the transfer that read the older one.
    both_buffers_used: bool,
}

impl StripHandover {
    /// A handover that copies `band_row_count` rows at a time.
    pub fn new(band_row_count: u32) -> Self {
        Self {
            band_row_count: band_row_count.max(1),
            staging_buffers: [Vec::new(), Vec::new()],
            next_buffer_index: 0,
            both_buffers_used: false,
        }
    }

    /// The rows a band carries.
    pub fn rows(&self) -> u32 {
        self.band_row_count
    }

    /// The bytes the two staging buffers hold, once they have been filled.
    pub fn staging_bytes(&self) -> usize {
        self.staging_buffers
            .iter()
            .map(|staging_buffer| staging_buffer.len() * core::mem::size_of::<u16>())
            .sum()
    }

    /// Copies `frame` out band by band, beginning each band's transfer once it
    /// is copied.
    ///
    /// # Safety
    ///
    /// The output may read a band after the call returns. The caller must keep
    /// the hand-over alive, and must call
    /// [`DisplayOutputSlot::finish_present`] before dropping it: a band is sent
    /// straight out of a staging buffer that belongs to the hand-over.
    pub unsafe fn present(
        &mut self,
        display_output_slot: &DisplayOutputSlot,
        frame: DisplayFrame<'_>,
    ) {
        let mut first_row = 0;
        while first_row < frame.height {
            // Step 1: a buffer that has already been handed out is only refilled
            // once the output has finished with it.
            if self.both_buffers_used {
                display_output_slot.finish_present();
            }
            // Step 2: copy the band into the next buffer and start its transfer.
            let band = frame.band(first_row, self.band_row_count);
            let staging_buffer = &mut self.staging_buffers[self.next_buffer_index];
            staging_buffer.clear();
            staging_buffer.extend_from_slice(band.pixels);
            let staged_band = DisplayFrame {
                height: band.height,
                pixels: staging_buffer,
                ..band
            };
            // SAFETY: the buffer belongs to this hand-over and is not written
            // again until `finish_present` has returned for this band.
            unsafe { display_output_slot.begin_present(staged_band) };
            first_row += band.height;
            self.next_buffer_index = (self.next_buffer_index + 1) % self.staging_buffers.len();
            self.both_buffers_used = self.both_buffers_used || self.next_buffer_index == 0;
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::Arc;

    /// An output that records what it was shown.
    struct RecordingOutput {
        /// The first pixel of every frame presented, in order.
        first_pixels: Arc<Mutex<Vec<u16>>>,
    }

    impl DisplayOutput for RecordingOutput {
        fn size(&self) -> (u32, u32) {
            (2, 1)
        }

        fn present(&mut self, frame: DisplayFrame<'_>) {
            self.first_pixels
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(frame.pixels[0]);
        }
    }

    /// The slot reports the output's size and hands every frame to it, in the
    /// order presented.
    #[test]
    fn the_slot_forwards_the_size_and_every_frame() {
        let first_pixels = Arc::new(Mutex::new(Vec::new()));
        let output_slot = DisplayOutputSlot::new(RecordingOutput {
            first_pixels: Arc::clone(&first_pixels),
        });
        assert_eq!(output_slot.size(), (2, 1));
        for first_pixel in [0x1234_u16, 0xABCD] {
            output_slot.present(DisplayFrame {
                width: 2,
                height: 1,
                pixels: &[first_pixel, 0],
                byte_order: PixelByteOrder::native(),
                first_row: 0,
            });
        }
        assert_eq!(
            *first_pixels.lock().unwrap_or_else(PoisonError::into_inner),
            [0x1234, 0xABCD]
        );
    }

    /// An output that records what it was shown, band by band.
    struct BandedOutput {
        /// One entry per band begun, holding its first display row, its row count
        /// and the value of its first pixel.
        bands: Arc<Mutex<Vec<(u32, u32, u16)>>>,
        /// How many rows this output takes in one band.
        band_row_count: u32,
    }

    impl DisplayOutput for BandedOutput {
        fn size(&self) -> (u32, u32) {
            (2, 8)
        }

        fn present(&mut self, frame: DisplayFrame<'_>) {
            self.bands
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((frame.first_row, frame.height, frame.pixels[0]));
        }

        unsafe fn begin_present(&mut self, frame: DisplayFrame<'_>) {
            self.present(frame);
        }

        fn strip_rows(&self) -> Option<u32> {
            Some(self.band_row_count)
        }
    }

    /// A frame handed over in bands arrives in display order, each band carrying
    /// its own rows and the row it belongs at, with the last band short when the
    /// frame's rows do not divide evenly.
    #[test]
    fn a_frame_is_handed_over_in_bands_of_the_outputs_own_size() {
        let bands = Arc::new(Mutex::new(Vec::new()));
        let output_slot = DisplayOutputSlot::new(BandedOutput {
            bands: Arc::clone(&bands),
            band_row_count: 2,
        });
        assert_eq!(output_slot.strip_rows(), Some(2));

        // Each row starts with a different value, so a band's first pixel names
        // its row.
        let pixels: Vec<u16> = [10_u16, 11, 20, 21, 30, 31, 40, 41, 50, 51].to_vec();
        let frame = DisplayFrame {
            width: 2,
            height: 5,
            pixels: &pixels,
            byte_order: PixelByteOrder::native(),
            first_row: 0,
        };
        let mut handover = StripHandover::new(2);
        // SAFETY: `pixels` outlives the hand-over, and each band is copied into
        // the hand-over's own buffer before it is begun.
        unsafe { handover.present(&output_slot, frame) };

        assert_eq!(
            *bands.lock().unwrap_or_else(PoisonError::into_inner),
            [(0, 2, 10), (2, 2, 30), (4, 1, 50)],
            "the bands are in display order and the last one holds the leftover row"
        );
        assert!(
            handover.staging_bytes() <= 2 * 2 * 2 * core::mem::size_of::<u16>(),
            "the two buffers hold a band each, not a frame: {} bytes",
            handover.staging_bytes()
        );
    }

    /// A band of a band is a band of the frame it came from, which is what lets
    /// an output take a smaller band than the one it was given.
    #[test]
    fn a_band_keeps_the_row_it_belongs_at() {
        let pixels: Vec<u16> = (0..12).collect();
        let frame = DisplayFrame {
            width: 2,
            height: 6,
            pixels: &pixels,
            byte_order: PixelByteOrder::native(),
            first_row: 100,
        };

        let band = frame.band(2, 2);

        assert_eq!((band.first_row, band.height), (102, 2));
        assert_eq!(band.pixels, &pixels[4..8]);
        let clipped_band = frame.band(4, 8);
        assert_eq!(
            (clipped_band.first_row, clipped_band.height),
            (104, 2),
            "a band past the last row stops at it"
        );
    }

    /// An output that only implements `present` reads the processor's byte
    /// order and sends each frame whole when a frame is begun, so finishing
    /// has nothing left to wait for.
    #[test]
    fn an_output_without_a_queue_presents_when_a_frame_is_begun() {
        let first_pixels = Arc::new(Mutex::new(Vec::new()));
        let output_slot = DisplayOutputSlot::new(RecordingOutput {
            first_pixels: Arc::clone(&first_pixels),
        });
        assert_eq!(output_slot.byte_order(), PixelByteOrder::native());

        let pixels = [0x0F0F_u16, 0];
        // SAFETY: `pixels` outlives the call and the `finish_present` after it.
        unsafe {
            output_slot.begin_present(DisplayFrame {
                width: 2,
                height: 1,
                pixels: &pixels,
                byte_order: PixelByteOrder::native(),
                first_row: 0,
            });
        }
        assert_eq!(
            *first_pixels.lock().unwrap_or_else(PoisonError::into_inner),
            [0x0F0F],
            "the default begin presents before it returns"
        );
        output_slot.finish_present();
    }

    /// A pixel stored in either byte order reads back as the value it was
    /// stored from, and the high-byte-first order puts the high byte first in
    /// memory.
    #[test]
    fn a_stored_pixel_reads_back_in_its_byte_order() {
        let red = 0xF800_u16;
        for byte_order in [PixelByteOrder::LowByteFirst, PixelByteOrder::HighByteFirst] {
            assert_eq!(byte_order.from_stored(byte_order.to_stored(red)), red);
        }
        assert_eq!(
            PixelByteOrder::HighByteFirst.to_stored(red).to_ne_bytes(),
            [0xF8, 0x00]
        );
        assert_eq!(
            PixelByteOrder::LowByteFirst.to_stored(red).to_ne_bytes(),
            [0x00, 0xF8]
        );
        assert_eq!(PixelByteOrder::default(), PixelByteOrder::native());
    }
}
