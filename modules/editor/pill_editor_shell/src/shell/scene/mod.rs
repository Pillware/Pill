//! What the shell draws over the scene and game viewports: the viewport
//! geometry and chips, the navigation gizmo and the viewport toolbar.
//!
//! # Responsibilities
//!
//! - [`views`]: the scene and game viewports, their geometry and their
//!   overlay chips.
//! - [`navigation_overlay`]: the navigation gizmo over a scene viewport.
//! - [`viewport_toolbar`]: the toolbar over a scene viewport.

// Current crate
// Unused in this build, but kept on purpose. A generated patch replays this
// file's opening lines, and any shell sibling its body names resolves through
// this glob.
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
#[allow(unused_imports)]
use pill_editor_shell::shell::*;

/// The [`views`] module: the scene and game viewports, their geometry and
/// their overlay chips.
pub mod views;

pub use views::draw_game_capture_hint;
pub use views::draw_game_tab;
pub use views::draw_scene_badges;
pub use views::draw_scene_drag_label;
pub use views::draw_scene_marquee;
pub use views::draw_scene_overlay;
pub use views::format_game_capture_hint;
pub use views::frame_counter_rect;
pub use views::scene_body_rect;
pub use views::to_shell_rect;
pub use views::SLOW_UPDATE_MICROS;

/// The [`navigation_overlay`] module: the navigation gizmo over a scene viewport.
pub mod navigation_overlay;

pub use navigation_overlay::draw_navigation_overlay;

/// The [`viewport_toolbar`] module: the toolbar over a scene viewport.
pub mod viewport_toolbar;

pub use viewport_toolbar::draw_viewport_toolbar;
pub use viewport_toolbar::measure_navigation_top_inset;
