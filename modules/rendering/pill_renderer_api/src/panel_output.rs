//! Where a processor renderer's pixels go when no window shows them.
//!
//! # Responsibilities
//!
//! - Define [`PanelOutput`], what a statically linked build implements to show
//!   the frames a processor renderer draws: a small display wired to a board,
//!   for example.
//! - Define [`PanelOutputSlot`], the world resource a project fills with its
//!   output and a windowless frontend reads after every frame.
//!
//! # Design
//!
//! A frontend that owns a window shows a [`PanelFrame`] itself. A board has no
//! window, and which display is wired to it, and how, is the project's choice,
//! so the project owns the output and the frontend only hands each finished
//! frame to it. The frame is lent, never copied: at panel resolution one frame
//! can be most of a small chip's free memory.
//!
//! The slot holds code from the image that filled it. Only a statically linked
//! build may fill it: a development host reloads a project's image, and an
//! output left in the slot would then point at code that is no longer the
//! project's.
//!
//! The output sits behind a [`Mutex`] because a world resource must be `Sync`
//! and a display driver usually is not. Nothing contends for the lock: the
//! frontend presents from the frame loop's one thread.
//!
//! Two things differ from one display, bus and chip to the next, so the output
//! declares them rather than the frontend assuming them:
//!
//! - **The byte order** a pixel is read in ([`PanelOutput::byte_order`]). The
//!   frontend tells the renderer, which stores its pixels that way, so the
//!   driver sends the frame's memory as it is instead of swapping every pixel.
//! - **Whether a frame is sent while the next one is prepared.** Sending a
//!   frame over a serial bus takes about as long as drawing it, and a bus with
//!   DMA moves it without the processor. An output that can do that starts the
//!   transfer in [`PanelOutput::begin_present`] and returns, and the frontend
//!   waits in [`PanelOutput::finish_present`] only when the renderer is about
//!   to draw into the same pixels again. An output that cannot keeps the
//!   defaults: the frame is sent, whole, before `begin_present` returns.

// Standard library
use std::sync::{Mutex, PoisonError};

// External crates
use pill_engine::Resource;

// Current crate
use crate::api::{PanelFrame, PixelByteOrder};

// =============================================================================
// PanelOutput
// =============================================================================

/// A display that shows the frames a processor renderer draws.
///
/// The frontend asks for [`Self::size`] and [`Self::byte_order`] once and sets
/// the renderer up to match. After every frame the renderer drew it calls
/// [`Self::begin_present`], and before the renderer draws into the same pixels
/// again it calls [`Self::finish_present`]. An output that sends a frame in one
/// go implements [`Self::present`] alone; the other two then default to it.
pub trait PanelOutput: Send + 'static {
    /// The panel's resolution in pixels, as `(width, height)`.
    fn size(&self) -> (u32, u32);

    /// The order the panel reads the two bytes of each pixel in.
    ///
    /// The renderer stores its pixels in this order, so the frames this output
    /// is handed already match it. The default is the processor's own order,
    /// which is what a renderer stores when nothing asks otherwise.
    fn byte_order(&self) -> PixelByteOrder {
        PixelByteOrder::native()
    }

    /// Shows one finished frame, and returns once the panel has every pixel.
    ///
    /// `frame` is borrowed from the renderer for this call only, and holds
    /// `size().0 * size().1` packed RGB565 pixels, row-major from the top, in
    /// `frame.byte_order`. A display that cannot take the frame reports that
    /// itself; the frame loop goes on either way.
    fn present(&mut self, frame: PanelFrame<'_>);

    /// Starts showing one finished frame, and may return before the panel has
    /// read all of it.
    ///
    /// An output whose bus can move a frame without the processor - SPI with
    /// DMA, for example - queues the transfer here and returns, so the frame
    /// loop runs the next frame while the panel receives this one. The default
    /// is [`Self::present`]: the frame is sent before the call returns.
    ///
    /// A frame begun here is finished before the next one is begun: an output
    /// waits for its own transfer first, so the caller does not have to.
    ///
    /// # Safety
    ///
    /// The output may go on reading `frame.pixels` after this returns. The
    /// caller keeps that memory allocated and unchanged until
    /// [`Self::finish_present`] has returned.
    unsafe fn begin_present(&mut self, frame: PanelFrame<'_>) {
        self.present(frame);
    }

    /// Waits until the panel has read every pixel of the frame
    /// [`Self::begin_present`] last started.
    ///
    /// Once it returns, the caller may draw into, move or free those pixels.
    /// The default returns at once, which is right for an output whose
    /// `begin_present` sends the whole frame before returning.
    fn finish_present(&mut self) {}
}

// =============================================================================
// PanelOutputSlot
// =============================================================================

/// The world resource holding the panel output a project registered.
///
/// A project inserts it from its `init`. A frontend with no window looks for
/// it once the project is set up: when it is there, the frontend attaches the
/// linked renderer at the output's size and presents every frame to it.
pub struct PanelOutputSlot {
    /// The output, behind a lock so the resource is `Sync`.
    output: Mutex<Box<dyn PanelOutput>>,
}

impl PanelOutputSlot {
    /// Wraps `output` so it can be inserted into the world.
    pub fn new(output: impl PanelOutput) -> Self {
        Self {
            output: Mutex::new(Box::new(output)),
        }
    }

    /// The output's resolution, as `(width, height)`.
    pub fn size(&self) -> (u32, u32) {
        self.output
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .size()
    }

    /// The order the output's panel reads each pixel's two bytes in.
    pub fn byte_order(&self) -> PixelByteOrder {
        self.output
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .byte_order()
    }

    /// Hands one finished frame to the output and returns once the panel has
    /// every pixel.
    pub fn present(&self, frame: PanelFrame<'_>) {
        self.output
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .present(frame);
    }

    /// Starts handing one finished frame to the output; see
    /// [`PanelOutput::begin_present`].
    ///
    /// # Safety
    ///
    /// The output may go on reading `frame.pixels` after this returns. The
    /// caller keeps that memory allocated and unchanged until
    /// [`Self::finish_present`] has returned.
    pub unsafe fn begin_present(&self, frame: PanelFrame<'_>) {
        let mut output = self.output.lock().unwrap_or_else(PoisonError::into_inner);
        // SAFETY: the caller upholds this function's contract, which is the
        // output's.
        unsafe { output.begin_present(frame) };
    }

    /// Waits until the output has read every pixel of the frame
    /// [`Self::begin_present`] last started.
    pub fn finish_present(&self) {
        self.output
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .finish_present();
    }
}

impl Resource for PanelOutputSlot {
    /// Hardware, not game state: Play leaves the display alone and Stop does
    /// not restore it.
    fn play_state() -> pill_engine::PlayState {
        pill_engine::PlayState::Keep
    }

    fn shared_name() -> Option<&'static str> {
        Some("pill_renderer_api::PanelOutputSlot")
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

    impl PanelOutput for RecordingOutput {
        fn size(&self) -> (u32, u32) {
            (2, 1)
        }

        fn present(&mut self, frame: PanelFrame<'_>) {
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
        let slot = PanelOutputSlot::new(RecordingOutput {
            first_pixels: Arc::clone(&first_pixels),
        });
        assert_eq!(slot.size(), (2, 1));
        for first_pixel in [0x1234_u16, 0xABCD] {
            slot.present(PanelFrame {
                width: 2,
                height: 1,
                pixels: &[first_pixel, 0],
                byte_order: PixelByteOrder::native(),
            });
        }
        assert_eq!(
            *first_pixels.lock().unwrap_or_else(PoisonError::into_inner),
            [0x1234, 0xABCD]
        );
    }

    /// An output that only implements `present` reads the processor's byte
    /// order and sends each frame whole when a frame is begun, so finishing
    /// has nothing left to wait for.
    #[test]
    fn an_output_without_a_queue_presents_when_a_frame_is_begun() {
        let first_pixels = Arc::new(Mutex::new(Vec::new()));
        let slot = PanelOutputSlot::new(RecordingOutput {
            first_pixels: Arc::clone(&first_pixels),
        });
        assert_eq!(slot.byte_order(), PixelByteOrder::native());

        let pixels = [0x0F0F_u16, 0];
        // SAFETY: `pixels` outlives the call and the `finish_present` after it.
        unsafe {
            slot.begin_present(PanelFrame {
                width: 2,
                height: 1,
                pixels: &pixels,
                byte_order: PixelByteOrder::native(),
            });
        }
        assert_eq!(
            *first_pixels.lock().unwrap_or_else(PoisonError::into_inner),
            [0x0F0F],
            "the default begin presents before it returns"
        );
        slot.finish_present();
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
