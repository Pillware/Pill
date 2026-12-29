//! The Assets panel and its tiles.
//!
//! # Responsibilities
//!
//! - [`assets_panel`]: the panel's body, its count row and the panes inside it.
//! - [`assets_tiles`]: the tiles, their menu and the asset dialog.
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

/// The [`assets_panel`] module: the assets tab: the folder tree and the open folder's grid.
pub mod assets_panel;

pub use assets_panel::assets_grid;
pub use assets_panel::assets_panel;
pub use assets_panel::assets_path_bar;
pub use assets_panel::assets_tree;
pub use assets_panel::assets_zoom_bar;
pub use assets_panel::folder_tree_rows;
pub use assets_panel::format_drop_strip_text;
pub use assets_panel::paint_drop_strip;

/// The [`assets_tiles`] module: the assets tab's tiles, their menu and the asset dialog.
pub mod assets_tiles;

pub use assets_tiles::accept_asset_drop;
pub use assets_tiles::accept_dropped_asset;
pub use assets_tiles::asset_container_menu;
pub use assets_tiles::asset_dialog_window;
pub use assets_tiles::asset_icon;
pub use assets_tiles::asset_menu_items;
pub use assets_tiles::asset_tile;
pub use assets_tiles::asset_type_icon;
pub use assets_tiles::draw_folder_drop_row;
pub use assets_tiles::is_fitting_asset_over;
pub use assets_tiles::paint_folder_drop_border;
pub use assets_tiles::remember_pane_rect;
pub use assets_tiles::remember_tree_row_rect;
pub use assets_tiles::tile_name_job;
pub use assets_tiles::AssetTileWrites;
pub use assets_tiles::ASSETS_TILE_LABEL_ROWS;
