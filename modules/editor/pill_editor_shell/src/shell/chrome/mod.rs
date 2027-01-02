//! What every dock panel shares: the dock decorations, the pointer claims
//! and the selection moves.
//!
//! # Responsibilities
//!
//! - [`dock_chrome`]: a panel's icon and the redock a panel menu asks for.
//! - [`dock_style`]: the dock's tab strip, tab faces and separators.
//! - [`editor_theme`]: the shell's change to the merged theme before it is
//!   installed.
//! - [`overlay_regions`]: the rectangles the frame reports as the UI's.
//! - [`selection`]: the selection moves the panels and the scene views make.

// Current crate
// Unused in this build, but kept on purpose. A generated patch replays this
// file's opening lines, and any shell sibling its body names resolves through
// this glob.
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
#[allow(unused_imports)]
use pill_editor_shell::shell::*;

/// The [`dock_chrome`] module: the dock's own chrome - the tab icons and the
/// redock a tab menu asks for.
pub mod dock_chrome;

pub use dock_chrome::panel_icon;
pub use dock_chrome::redock_floating_surface;

/// The [`dock_style`] module: the `egui_dock` style built from the theme's
/// palette and its `editor.dock` tokens.
pub mod dock_style;

pub use dock_style::build_dock_style;
pub use dock_style::build_flat_tab_face;
pub use dock_style::build_raised_tab_face;
pub use dock_style::raised_tab_corners;

/// The [`editor_theme`] module: the hook that changes the merged theme before
/// the shell installs it.
pub mod editor_theme;

pub use editor_theme::adjust_editor_theme;

/// The [`overlay_regions`] module: the rectangles the frame reports as the
/// UI's, so a press on them is never a scene pick.
pub mod overlay_regions;

pub use overlay_regions::claim_overlay_region;
pub use overlay_regions::draw_floating_popup;
pub use overlay_regions::empty_strip_size;
pub use overlay_regions::mark_menu_region;
pub use overlay_regions::FloatingPopup;

/// The [`selection`] module: the selection moves the tabs and the scene
/// viewports make.
pub mod selection;

pub use selection::click_from_modifiers;
pub use selection::report_selection_change;
pub use selection::select_asset;
pub use selection::select_entity;
pub use selection::select_entity_click;
pub use selection::SelectionClick;
