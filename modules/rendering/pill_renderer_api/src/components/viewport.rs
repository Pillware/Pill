//! The rectangle of a target that a frame draws into, in pixels.
//!
//! # Responsibilities
//!
//! - Define [`RenderViewport`]: the pixel area inside a target that a renderer
//!   draws into when a frontend asks for only part of it.
//!
//! # Design
//!
//! The viewport is neither a component nor an asset. It is a plain value that
//! a renderer keeps, so it has no ECS derives and nothing registers it. It
//! lives in `components/` beside [`crate::components::CameraComponent`],
//! because both belong to the renderer contract: the types every renderer has
//! to understand.

// =============================================================================
// RenderViewport
// =============================================================================

/// A rectangle of the target that a frame draws into, in pixels.
///
/// The target is the surface the frame is drawn into. A renderer keeps at most
/// one viewport for a surface, and draws only inside that rectangle. When it
/// keeps none, or the one it keeps has no area left inside the target, it
/// draws the whole target instead.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct RenderViewport {
    /// Left edge of the rectangle inside the target, in pixels.
    pub x: u32,
    /// Top edge of the rectangle inside the target, in pixels.
    pub y: u32,
    /// Width of the rectangle, in pixels.
    pub width: u32,
    /// Height of the rectangle, in pixels.
    pub height: u32,
}

impl RenderViewport {
    /// Creates a viewport from the four pixel values given.
    ///
    /// Nothing is checked here: the values are stored as they are. Call
    /// [`RenderViewport::clamped_to`] to fit the rectangle to a target that may
    /// be smaller.
    pub const fn new(x: u32, y: u32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Returns a viewport that covers the whole target.
    ///
    /// The rectangle starts at the origin, is `target_width` pixels wide and is
    /// `target_height` pixels tall. The renderer uses this viewport when no
    /// viewport is set, or when the one it was given would draw nothing.
    pub const fn full(target_width: u32, target_height: u32) -> Self {
        Self::new(0, 0, target_width, target_height)
    }

    /// Its corner, then its size, as shaders take them.
    pub fn as_floats(self) -> [f32; 4] {
        [self.x, self.y, self.width, self.height].map(|pixels| pixels as f32)
    }

    /// Clips the rectangle to a target of the size given.
    ///
    /// The width and height are cut down to whatever fits inside the target.
    /// Returns `None` when nothing is left to draw. That happens when the left
    /// edge is at or past the target's right edge, or the top edge is at or
    /// past its bottom edge. It also happens when no width or height is left.
    /// The renderer reads `None` as "draw the whole target".
    pub fn clamped_to(self, target_width: u32, target_height: u32) -> Option<Self> {
        let x = self.x.min(target_width);
        let y = self.y.min(target_height);
        let width = self.width.min(target_width - x);
        let height = self.height.min(target_height - y);
        (width > 0 && height > 0).then_some(Self::new(x, y, width, height))
    }
}
