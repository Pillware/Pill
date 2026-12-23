//! What the shell draws over the scene and game viewports: the viewport
//! geometry and chips, the floating toolbox and the navigation gizmo.
//!
//! # Responsibilities
//!
//! - [`views`]: the scene and game viewports, their geometry and their
//!   overlay chips.
//! - [`toolbox_overlay`]: the floating toolbox over a scene viewport.
//! - [`navigation_overlay`]: the navigation gizmo over a scene viewport.
//!
//! # Design
//!

// Current crate
// Unused in this build, but kept on purpose: a generated patch replays this
// file's opening, and any shell sibling its body names resolves through this
// glob.
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
#[allow(unused_imports)]
use pill_editor_shell::shell::*;

/// The [`views`] module: the scene and game viewports, their geometry and
/// their overlay chips.
pub mod views;

pub use views::draw_game_capture_hint;
pub use views::draw_game_tab;
pub use views::format_game_capture_hint;
pub use views::frame_counter_rect;
pub use views::scene_badges;
pub use views::scene_body_rect;
pub use views::scene_drag_label;
pub use views::scene_marquee;
pub use views::scene_overlay;
pub use views::shell_rect;
pub use views::SCENE_COUNTER_HEIGHT;
pub use views::SCENE_COUNTER_MARGIN;
pub use views::SCENE_COUNTER_WIDTH;
pub use views::SLOW_UPDATE_MICROS;

/// The [`toolbox_overlay`] module: the floating toolbox over a scene viewport.
pub mod toolbox_overlay;

pub use toolbox_overlay::toolbox_overlay;

/// The [`navigation_overlay`] module: the navigation gizmo over a scene viewport.
pub mod navigation_overlay;

pub use navigation_overlay::navigation_overlay;
