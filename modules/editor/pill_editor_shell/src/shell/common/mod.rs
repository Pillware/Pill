//! The building blocks every shell surface draws with: the shared row layout,
//! the recorded widget wrappers, the context menus and the placed commands.
//!
//! # Responsibilities
//!
//! - [`rows`]: the label column and the row helpers every panel's fields use.
//! - [`widgets`]: the recorded wrappers for the egui widgets the shell draws.
//! - [`menus`]: the context menus the panels and the scene open.
//! - [`placed_commands`]: the button a place draws a placed command with.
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

/// The [`rows`] module: the one label/control row every tab draws its fields
/// with.
pub mod rows;

pub use rows::begin_panel_rows;
pub use rows::clamp_label_column_width;
pub use rows::compute_label_column_width;
pub use rows::control_column;
pub use rows::control_layout;
pub use rows::draw_control_column;
pub use rows::draw_label_cell;
pub use rows::draw_label_column_divider;
pub use rows::end_panel_rows;
pub use rows::has_panel_rows;
pub use rows::label_cell;
pub use rows::label_cell_in;
pub use rows::label_column_width;
pub use rows::label_gap;
pub use rows::mark_panel_row;
pub use rows::report_label_width;
pub use rows::row;
pub use rows::row_in;
pub use rows::value_row;
pub use rows::value_row_in;
pub use rows::CONTROL_MIN_WIDTH;
pub use rows::LABEL_COLUMN_FRACTION;
pub use rows::LABEL_COLUMN_MAX_FRACTION;
pub use rows::LABEL_COLUMN_MAX_WIDTH;
pub use rows::LABEL_COLUMN_MIN_WIDTH;
pub use rows::LABEL_DIVIDER_ENABLED;
pub use rows::LABEL_DIVIDER_HIT_WIDTH;
pub use rows::LABEL_DIVIDER_LINE_WIDTH;
pub use rows::ROW_HEIGHT;
pub use rows::ROW_LABEL_GAP;
pub use rows::ROW_LABEL_PADDING_LEFT;
pub use rows::ROW_LABEL_WIDTH;

/// The [`widgets`] module: the recorded wrappers for the egui widgets the
/// shell draws directly.
pub mod widgets;

pub use widgets::record_response;

/// The [`menus`] module: the context menus the tabs open.
pub mod menus;

pub use menus::component_menu_items;
pub use menus::context_menu;
pub use menus::log_context_menu;
pub use menus::scene_context_menu;

/// The button every place draws a placed command with.
pub mod placed_commands;

pub use placed_commands::hover_with;
pub use placed_commands::paint_state_dots;
pub use placed_commands::remember_command_rect;
pub use placed_commands::PLACED_COMMAND_SIZE;
pub use placed_commands::{
    asset_menu_rows, collect_viewport_toolbar_rows, component_menu_rows, draw_placed_command,
    draw_placed_menu_row, entity_menu_rows, rows_for_slot, PlacementHost,
};
