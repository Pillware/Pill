//! The editor window's own frame: the title strip, the menu and play bar, the
//! command palette and the toasts.
//!
//! # Responsibilities
//!
//! - [`caption`]: the title strip's window buttons, drag zones and resize
//!   bands.
//! - [`bar`]: the menu bar's rows, the play toolbar and the actions they run.
//! - [`palette`]: the searchable command popup.
//! - [`popout`]: the frame around a panel that has a window of its own.
//! - [`toasts`]: the popup notifications, stacked in the bottom-right corner.

// Current crate
// Unused in this build, but kept on purpose. A generated patch replays this
// file's opening lines, and any shell sibling its body names resolves through
// this glob.
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
#[allow(unused_imports)]
use pill_editor_shell::shell::*;

/// The [`caption`] module: the title strip's window buttons, drag zones and
/// resize bands.
pub mod caption;

pub use caption::button_cells;
pub use caption::caption_accent_rect;
pub use caption::caption_close_hover_colour;
pub use caption::caption_strip;
pub use caption::caption_title_rect;
pub use caption::drag_zones;
pub use caption::draw_caption_bar;
pub use caption::draw_caption_name;
pub use caption::draw_caption_title;
pub use caption::draw_window_button;
pub use caption::edge_cursor;
pub use caption::edge_strip;
pub use caption::paint_caption_accent_line;
pub use caption::paint_caption_button_glyph;
pub use caption::register_caption_edges;
pub use caption::CaptionButton;
pub use caption::UNSAVED_SCENE_MARK;
pub use caption::UNTITLED_SCENE_NAME;

/// The [`bar`] module: the menu bar's rows and the actions they run.
pub mod bar;

pub use bar::draw_about_window;
pub use bar::draw_menu_bar;
pub use bar::draw_menu_body;
pub use bar::draw_menu_entries;
pub use bar::draw_play_band;
pub use bar::draw_play_button;
pub use bar::draw_play_toolbar;
pub use bar::log_menu_entry_rect;
pub use bar::play_band_corners;
pub use bar::play_band_rect;
pub use bar::run_menu_action;
pub use bar::run_play_control;

/// The [`palette`] module: the searchable command popup.
pub mod palette;

pub use palette::draw_palette_window;

/// The [`popout`] module: the frame around a panel that has a window of its own.
pub mod popout;

pub use popout::draw_popout_frame;

/// The [`toasts`] module: the popup notifications, stacked in the
/// bottom-right corner.
pub mod toasts;

pub use toasts::{draw_toasts, push_notices};
