//! The window placement document: where the editor's main window was when the
//! last run ended.
//!
//! # Responsibilities
//!
//! - [`WindowPlacement`]: the window's position, size and maximized state,
//!   saved as a YAML document beside the layout file.
//! - [`load_window_placement`] / [`save_window_placement`]: the two operations
//!   the editor executable calls on that file.
//! - Decide whether a saved placement can still be reached on the connected
//!   displays.
//!
//! # Design
//!
//! The rectangle is the visible one, without a system frame, in physical
//! pixels. A maximized window saves the rectangle it returns to when it is
//! restored. The position is optional, because some systems (Wayland) tell a
//! program neither where its window is nor let it choose the place.

// Standard library
use std::path::Path;

// External crates
use pill_core::telemetry::telemetry_target;
use serde::{Deserialize, Serialize};

// Current crate
use crate::window_resize::WindowRect;

// =============================================================================
// Constants
// =============================================================================

/// The document's version. A document with any other version is ignored.
const WINDOW_PLACEMENT_VERSION: u32 = 1;

/// The document's file name in the layout directory.
const WINDOW_PLACEMENT_FILE_NAME: &str = "editor_window.yaml";

/// The height of the strip along the window's top edge that a person drags the
/// window by, in pixels. All of it has to be on one display.
const TITLE_STRIP_HEIGHT: i64 = 32;

/// How much of the title strip's width has to be on that display, in pixels.
const MINIMUM_REACHABLE_WIDTH: i64 = 160;

/// The longest side a saved window may have, in pixels. A longer one comes
/// from a damaged document.
const MAXIMUM_WINDOW_SIDE: u32 = 32_767;

// =============================================================================
// Types
// =============================================================================

/// Where the editor's main window is on the desktop.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowPlacement {
    /// The document's version.
    version: u32,
    /// The left and top edges on the desktop, when the system tells them.
    pub position: Option<(i32, i32)>,
    /// The width and height.
    pub size: (u32, u32),
    /// Whether the window fills its display. The position and size are then
    /// the ones it returns to.
    pub is_maximized: bool,
}

impl WindowPlacement {
    /// Creates the placement of a window that is not maximized.
    pub fn new(position: Option<(i32, i32)>, size: (u32, u32)) -> Self {
        Self {
            version: WINDOW_PLACEMENT_VERSION,
            position,
            size,
            is_maximized: false,
        }
    }

    /// Whether a person could reach the window's title strip on one of
    /// `displays`. A placement without a position always can be reached, because
    /// the system chooses the place.
    pub fn is_reachable_on(&self, displays: &[WindowRect]) -> bool {
        let Some(position) = self.position else {
            return true;
        };
        let (left, top) = (i64::from(position.0), i64::from(position.1));
        let right = left + i64::from(self.size.0);
        displays.iter().any(|display| {
            let display_left = i64::from(display.x);
            let display_top = i64::from(display.y);
            let shared_width =
                right.min(display_left + i64::from(display.width)) - left.max(display_left);
            shared_width >= MINIMUM_REACHABLE_WIDTH
                && top >= display_top
                && top + TITLE_STRIP_HEIGHT <= display_top + i64::from(display.height)
        })
    }

    /// Returns the placement moved to the middle of `display` when its own
    /// middle lies outside it.
    ///
    /// A maximized window can be sent to another display without being restored,
    /// and the next run has to open it there.
    pub fn move_to_display(self, display: WindowRect) -> Self {
        let Some((left, top)) = self.position else {
            return self;
        };
        let middle_x = i64::from(left) + i64::from(self.size.0 / 2);
        let middle_y = i64::from(top) + i64::from(self.size.1 / 2);
        let (display_left, display_top) = (i64::from(display.x), i64::from(display.y));
        let is_on_display = (display_left..display_left + i64::from(display.width))
            .contains(&middle_x)
            && (display_top..display_top + i64::from(display.height)).contains(&middle_y);
        if is_on_display {
            return self;
        }
        let centered_position = (
            display.x + (display.width.saturating_sub(self.size.0) / 2) as i32,
            display.y + (display.height.saturating_sub(self.size.1) / 2) as i32,
        );
        Self {
            position: Some(centered_position),
            ..self
        }
    }

    /// Whether this build can use the document the placement was read from.
    fn is_valid(&self) -> bool {
        let is_valid_side = |side: u32| (1..=MAXIMUM_WINDOW_SIDE).contains(&side);
        self.version == WINDOW_PLACEMENT_VERSION
            && is_valid_side(self.size.0)
            && is_valid_side(self.size.1)
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Reads the placement the last run saved, or `None` when there is none this
/// build can use. The editor then opens at its default size.
pub fn load_window_placement() -> Option<WindowPlacement> {
    load_from_path(&super::layout_directory().join(WINDOW_PLACEMENT_FILE_NAME))
}

/// Reads the placement at `document_path`, logging why one is not used.
fn load_from_path(document_path: &Path) -> Option<WindowPlacement> {
    let reason = match crate::editor_files::read_yaml::<WindowPlacement>(document_path) {
        Ok(Some(window_placement)) if window_placement.is_valid() => {
            return Some(window_placement);
        }
        Ok(None) => return None,
        Ok(Some(_)) => "unknown version or impossible size".to_string(),
        Err(error) => error.message(),
    };
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        path = %document_path.display(),
        reason = reason.as_str(),
        "window placement ignored"
    );
    None
}

/// Saves `window_placement` for the next run. A failed write is logged as a
/// warning, because the caller is quitting and can do nothing about it.
pub fn save_window_placement(window_placement: &WindowPlacement) {
    let document_path = super::layout_directory().join(WINDOW_PLACEMENT_FILE_NAME);
    if let Err(error) = crate::editor_files::write_yaml(&document_path, window_placement) {
        pill_core::warn!(
            target: telemetry_target::EDITOR,
            reason = error.message().as_str(),
            "Cannot save the window placement"
        );
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// A Full HD display with its left edge at `x`.
    fn make_display(x: i32) -> WindowRect {
        WindowRect {
            x,
            y: 0,
            width: 1920,
            height: 1080,
        }
    }

    #[test]
    fn a_placement_is_reachable_while_its_title_strip_is_on_a_display() {
        let displays = [make_display(0), make_display(-1920)];
        let is_reachable = |position: (i32, i32)| {
            WindowPlacement::new(Some(position), (1280, 800)).is_reachable_on(&displays)
        };
        assert!(is_reachable((100, 100)));
        assert!(is_reachable((-1900, 0)), "on the second display");
        assert!(is_reachable((1700, 900)), "partly off the edge");
        assert!(!is_reachable((1900, 100)), "almost nothing to grab");
        assert!(!is_reachable((100, -50)), "the strip is above the display");
        assert!(!is_reachable((100, 1070)), "the strip is below the display");
        assert!(!is_reachable((4000, 100)), "the display is gone");
        assert!(!WindowPlacement::new(Some((0, 0)), (1280, 800)).is_reachable_on(&[]));
        assert!(WindowPlacement::new(None, (1280, 800)).is_reachable_on(&[]));
    }

    #[test]
    fn a_maximized_window_sent_to_another_display_returns_to_that_display() {
        let window_placement = WindowPlacement {
            is_maximized: true,
            ..WindowPlacement::new(Some((100, 100)), (1280, 800))
        };
        assert_eq!(
            window_placement.move_to_display(make_display(0)),
            window_placement
        );
        let moved_placement = window_placement.move_to_display(make_display(1920));
        assert_eq!(moved_placement.position, Some((2240, 140)));
        assert_eq!(moved_placement.size, window_placement.size);
        assert!(moved_placement.is_maximized);
    }

    #[test]
    fn a_saved_placement_reads_back_and_a_damaged_one_is_ignored() {
        let directory =
            std::env::temp_dir().join(format!("pill_window_placement_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("the temp directory is writable");
        let document_path = directory.join(WINDOW_PLACEMENT_FILE_NAME);
        assert_eq!(load_from_path(&document_path), None);

        let window_placement = WindowPlacement::new(Some((-40, 25)), (1280, 800));
        crate::editor_files::write_yaml(&document_path, &window_placement).expect("written");
        assert_eq!(load_from_path(&document_path), Some(window_placement));

        for damaged_placement in [
            WindowPlacement {
                version: WINDOW_PLACEMENT_VERSION + 1,
                ..window_placement
            },
            WindowPlacement {
                size: (0, 800),
                ..window_placement
            },
        ] {
            crate::editor_files::write_yaml(&document_path, &damaged_placement).expect("written");
            assert_eq!(load_from_path(&document_path), None);
        }
        std::fs::write(&document_path, "not: [a, placement").expect("written");
        assert_eq!(load_from_path(&document_path), None);
        let _ = std::fs::remove_dir_all(&directory);
    }
}
