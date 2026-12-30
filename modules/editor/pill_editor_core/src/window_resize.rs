//! The pointer-driven resize of the editor's main window.
//!
//! # Responsibilities
//!
//! - [`WindowRect`]: a window's rectangle on the desktop, in physical pixels.
//! - [`ResizeDrag`]: one resize a caption-strip border band started - the edge,
//!   the rectangle at the press, the press point and the smallest size the
//!   drag may ask for - and [`ResizeDrag::compute_rect_at`], the rectangle the
//!   drag asks for at a pointer position.
//!
//! # Design
//!
//! The editor's main window has no system frame, so its whole rectangle is its
//! client area and one rectangle describes both. Nothing here touches a
//! window, a clock or a GPU. The drag is arithmetic on the start rectangle,
//! the press point and the pointer, so a unit test can check every edge. The
//! executable asks for the rectangle on each frame of its own loop and applies
//! it with `set_outer_position` and `request_inner_size`.

// Current crate
use crate::requests::WindowEdge;

// =============================================================================
// Types
// =============================================================================

/// A window's rectangle on the desktop, in physical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowRect {
    /// The left edge, in screen pixels.
    pub x: i32,
    /// The top edge, in screen pixels.
    pub y: i32,
    /// The width, in pixels.
    pub width: u32,
    /// The height, in pixels.
    pub height: u32,
}

impl WindowRect {
    /// Returns the right edge, in screen pixels: the vertical edge a west-drag
    /// keeps still.
    fn right(&self) -> i32 {
        self.x + self.width as i32
    }

    /// Returns the bottom edge, in screen pixels: the horizontal edge a
    /// north-drag keeps still.
    fn bottom(&self) -> i32 {
        self.y + self.height as i32
    }
}

/// One resize a caption-strip border band started, driven by the pointer.
///
/// The drag keeps the press point and the rectangle the window had at the
/// press. The answer therefore depends only on where the pointer is now, and no
/// error can build up over the frames of a long drag.
#[derive(Clone, Copy, Debug)]
pub struct ResizeDrag {
    /// The edge or corner the press landed on.
    edge: WindowEdge,
    /// The window's rectangle when the press arrived.
    start_rect: WindowRect,
    /// Where the press landed, in screen pixels.
    press_position: (i32, i32),
    /// The smallest size the drag may ask for, in physical pixels.
    minimum_size: (u32, u32),
}

impl ResizeDrag {
    /// Starts a drag from `edge`, for a window at `start_rect` whose border
    /// band was pressed at `press_position`, in screen pixels.
    ///
    /// `minimum_size` is the smallest size the drag may ask for. A press that
    /// has not moved yet asks for `start_rect` itself.
    #[must_use]
    pub fn new(
        edge: WindowEdge,
        start_rect: WindowRect,
        press_position: (i32, i32),
        minimum_size: (u32, u32),
    ) -> Self {
        Self {
            edge,
            start_rect,
            press_position,
            minimum_size,
        }
    }

    /// Returns the edge or corner this drag started from.
    #[must_use]
    pub fn edge(&self) -> WindowEdge {
        self.edge
    }

    /// Returns the rectangle this drag asks for while the pointer is at
    /// `pointer_position`, in screen pixels.
    ///
    /// The dragged edge follows the pointer and the opposite edge stays where
    /// it was, so a west or north drag also moves the window's origin. The size
    /// never goes below `minimum_size`: a window narrower than the band that
    /// grabs it could not be resized back.
    #[must_use]
    pub fn compute_rect_at(&self, pointer_position: (i32, i32)) -> WindowRect {
        let (pointer_x_delta, pointer_y_delta) = (
            pointer_position.0 - self.press_position.0,
            pointer_position.1 - self.press_position.1,
        );
        let mut width = self.start_rect.width as i32;
        let mut height = self.start_rect.height as i32;
        if self.edge.grows_westward() {
            width -= pointer_x_delta;
        } else if self.edge.grows_eastward() {
            width += pointer_x_delta;
        }
        if self.edge.grows_northward() {
            height -= pointer_y_delta;
        } else if self.edge.grows_southward() {
            height += pointer_y_delta;
        }
        let width = width.max(self.minimum_size.0 as i32);
        let height = height.max(self.minimum_size.1 as i32);
        // The origin is computed from the fixed opposite edge and the clamped
        // size. A shrink past the minimum size therefore stops the dragged edge
        // instead of pushing the whole window along.
        let x = if self.edge.grows_westward() {
            self.start_rect.right() - width
        } else {
            self.start_rect.x
        };
        let y = if self.edge.grows_northward() {
            self.start_rect.bottom() - height
        } else {
            self.start_rect.y
        };
        WindowRect {
            x,
            y,
            width: width as u32,
            height: height as u32,
        }
    }
}

/// Which way one edge or corner gives the window more room.
impl WindowEdge {
    /// Whether dragging this edge adds room on the left, which moves the
    /// window's own left edge.
    fn grows_westward(self) -> bool {
        matches!(self, Self::West | Self::NorthWest | Self::SouthWest)
    }

    /// Whether dragging this edge adds room on the right.
    fn grows_eastward(self) -> bool {
        matches!(self, Self::East | Self::NorthEast | Self::SouthEast)
    }

    /// Whether dragging this edge adds room at the top, which moves the
    /// window's own top edge.
    fn grows_northward(self) -> bool {
        matches!(self, Self::North | Self::NorthWest | Self::NorthEast)
    }

    /// Whether dragging this edge adds room at the bottom.
    fn grows_southward(self) -> bool {
        matches!(self, Self::South | Self::SouthWest | Self::SouthEast)
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// An 800x600 window at (100, 50) on the desktop.
    fn start_rect() -> WindowRect {
        WindowRect {
            x: 100,
            y: 50,
            width: 800,
            height: 600,
        }
    }

    const MINIMUM_SIZE: (u32, u32) = (320, 240);

    #[test]
    fn a_press_that_has_not_moved_asks_for_the_start_rectangle() {
        let rect = start_rect();
        let press_position = (500, 350);
        for edge in WindowEdge::ALL {
            let drag = ResizeDrag::new(edge, rect, press_position, MINIMUM_SIZE);
            assert_eq!(
                drag.compute_rect_at(press_position),
                rect,
                "{} moved a window the pointer had not moved",
                edge.wire_name()
            );
            assert_eq!(drag.edge(), edge);
        }
    }

    #[test]
    fn the_east_edge_follows_the_pointer_and_leaves_the_other_edges_alone() {
        let rect = start_rect();
        let drag = ResizeDrag::new(WindowEdge::East, rect, (500, 350), MINIMUM_SIZE);
        let moved_rect = drag.compute_rect_at((620, 410));
        assert_eq!(moved_rect, WindowRect { width: 920, ..rect });
    }

    #[test]
    fn the_west_edge_moves_the_window_and_keeps_its_right_edge_still() {
        let rect = start_rect();
        let drag = ResizeDrag::new(WindowEdge::West, rect, (500, 350), MINIMUM_SIZE);
        let moved_rect = drag.compute_rect_at((380, 350));
        assert_eq!(
            moved_rect,
            WindowRect {
                x: -20,
                width: 920,
                ..rect
            }
        );
        assert_eq!(moved_rect.right(), rect.right());
    }

    #[test]
    fn the_north_edge_moves_the_window_and_keeps_its_bottom_edge_still() {
        let rect = start_rect();
        let drag = ResizeDrag::new(WindowEdge::North, rect, (500, 350), MINIMUM_SIZE);
        let moved_rect = drag.compute_rect_at((500, 300));
        assert_eq!(
            moved_rect,
            WindowRect {
                y: 0,
                height: 650,
                ..rect
            }
        );
        assert_eq!(moved_rect.bottom(), rect.bottom());
    }

    #[test]
    fn the_north_west_corner_moves_both_edges() {
        let rect = start_rect();
        let drag = ResizeDrag::new(WindowEdge::NorthWest, rect, (500, 350), MINIMUM_SIZE);
        let moved_rect = drag.compute_rect_at((460, 320));
        assert_eq!(
            moved_rect,
            WindowRect {
                x: 60,
                y: 20,
                width: 840,
                height: 630,
            }
        );
    }

    #[test]
    fn the_south_east_corner_grows_both_edges() {
        let rect = start_rect();
        let drag = ResizeDrag::new(WindowEdge::SouthEast, rect, (500, 350), MINIMUM_SIZE);
        let moved_rect = drag.compute_rect_at((540, 380));
        assert_eq!(
            moved_rect,
            WindowRect {
                width: 840,
                height: 630,
                ..rect
            }
        );
    }

    #[test]
    fn a_shrink_stops_at_the_floor_without_moving_the_window() {
        let rect = start_rect();
        let east_drag = ResizeDrag::new(WindowEdge::East, rect, (500, 350), MINIMUM_SIZE);
        assert_eq!(
            east_drag.compute_rect_at((-5_000, 350)),
            WindowRect {
                width: MINIMUM_SIZE.0,
                ..rect
            }
        );
        let south_east_drag =
            ResizeDrag::new(WindowEdge::SouthEast, rect, (500, 350), MINIMUM_SIZE);
        assert_eq!(
            south_east_drag.compute_rect_at((-5_000, -5_000)),
            WindowRect {
                width: MINIMUM_SIZE.0,
                height: MINIMUM_SIZE.1,
                ..rect
            }
        );
    }

    #[test]
    fn a_clamped_shrink_against_the_west_edge_keeps_the_right_edge_still() {
        let rect = start_rect();
        let drag = ResizeDrag::new(WindowEdge::West, rect, (500, 350), MINIMUM_SIZE);
        let moved_rect = drag.compute_rect_at((5_000, 350));
        assert_eq!(
            moved_rect,
            WindowRect {
                x: rect.right() - MINIMUM_SIZE.0 as i32,
                width: MINIMUM_SIZE.0,
                ..rect
            }
        );
        assert_eq!(moved_rect.right(), rect.right());
    }
}
