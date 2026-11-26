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

// Standard library
use std::sync::{Mutex, PoisonError};

// External crates
use pill_engine::Resource;

// Current crate
use crate::api::PanelFrame;

// =============================================================================
// PanelOutput
// =============================================================================

/// A display that shows the frames a processor renderer draws.
///
/// The frontend asks for [`Self::size`] once, sizes the renderer to it, and
/// then calls [`Self::present`] after every frame the renderer drew.
pub trait PanelOutput: Send + 'static {
    /// The panel's resolution in pixels, as `(width, height)`.
    fn size(&self) -> (u32, u32);

    /// Shows one finished frame.
    ///
    /// `frame` is borrowed from the renderer for this call only, and holds
    /// `size().0 * size().1` packed RGB565 pixels, row-major from the top. A
    /// display that cannot take the frame reports that itself; the frame loop
    /// goes on either way.
    fn present(&mut self, frame: PanelFrame<'_>);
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

    /// Hands one finished frame to the output.
    pub fn present(&self, frame: PanelFrame<'_>) {
        self.output
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .present(frame);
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
            });
        }
        assert_eq!(
            *first_pixels.lock().unwrap_or_else(PoisonError::into_inner),
            [0x1234, 0xABCD]
        );
    }
}
