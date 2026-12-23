//! The editor window's own frame: the title strip, the menu and play bar, the
//! command palette and the toasts.
//!
//! # Responsibilities
//!
//! - [`caption`]: the title strip's window buttons, drag zones and resize
//!   bands.
//! - [`bar`]: the menu bar's rows, the play toolbar and the actions they run.
//! - [`palette`]: the searchable command popup.
//! - [`toasts`]: the host's notices drawn as a short-lived stack.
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

/// The [`caption`] module: the title strip's window buttons, drag zones and
/// resize bands.
pub mod caption;

pub use caption::button_cells;
pub use caption::caption_accent_line;
pub use caption::caption_accent_rect;
pub use caption::caption_bar;
pub use caption::caption_close_hover;
pub use caption::caption_edges;
pub use caption::caption_strip;
pub use caption::caption_title;
pub use caption::caption_title_rect;
pub use caption::drag_zones;
pub use caption::edge_cursor;
pub use caption::edge_strip;
pub use caption::paint_glyph;
pub use caption::window_button;
pub use caption::CaptionButton;
pub use caption::CAPTION_ACCENT_HEIGHT;
pub use caption::CAPTION_BUTTON_WIDTH;
pub use caption::CAPTION_DRAG_ZONE_MIN;
pub use caption::CAPTION_GLYPH_SIDE;
pub use caption::CAPTION_RESIZE_BORDER;
pub use caption::CAPTION_RESTORE_OFFSET;
pub use caption::CAPTION_TITLE_GAP;

/// The [`bar`] module: the menu bar's rows and the actions they run.
pub mod bar;

pub use bar::about_window;
pub use bar::menu_bar;
pub use bar::menu_body;
pub use bar::play_band;
pub use bar::play_band_corners;
pub use bar::play_band_rect;
pub use bar::play_button;
pub use bar::play_toolbar;
pub use bar::run_menu_action;
pub use bar::run_play_control;
pub use bar::MENU_TITLE_GAP;
pub use bar::PLAY_BAND_PADDING;
pub use bar::PLAY_BUTTON_GAP;
pub use bar::PLAY_TOOLBAR_TOP;

/// The [`palette`] module: the searchable command popup.
pub mod palette;

pub use palette::palette_window;

/// The [`toasts`] module: the host's notices drawn as a short-lived stack.
pub mod toasts;

pub use toasts::{draw_toasts, push_notices};
