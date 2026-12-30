//! The building blocks every shell surface draws with: the shared row layout,
//! the recorded widget wrappers, the context menus and the placed commands.
//!
//! # Responsibilities
//!
//! - [`rows`]: the label column and the row helpers every panel's fields use.
//! - [`widgets`]: the recorded wrappers for the egui widgets the shell draws.
//! - [`menus`]: the context menus the panels and the scene open.
//! - [`placed_commands`]: the commands a place offers and the button every
//!   place draws them with.

// Current crate
// Unused in this build, but kept on purpose. A generated patch replays this
// file's opening lines, and any shell sibling its body names resolves through
// this glob.
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
#[allow(unused_imports)]
use pill_editor_shell::shell::*;

/// The [`rows`] module: the one label/control row every tab draws its fields
/// with.
pub mod rows;

pub use rows::add_label_gap;
pub use rows::begin_panel_rows;
pub use rows::clamp_label_column_width;
pub use rows::compute_label_column_width;
pub use rows::control_layout;
pub use rows::draw_attributed_label_cell;
pub use rows::draw_control_column;
pub use rows::draw_label_cell;
pub use rows::draw_row;
pub use rows::draw_row_in;
pub use rows::draw_value_row;
pub use rows::end_panel_rows;
pub use rows::label_column_width;
pub use rows::report_label_width;

/// The [`widgets`] module: the recorded wrappers for the egui widgets the
/// shell draws directly.
pub mod widgets;

pub use widgets::paint_reveal_flash;
pub use widgets::record_response;

/// The [`menus`] module: the context menus the tabs open.
pub mod menus;

pub use menus::draw_component_menu_items;
pub use menus::draw_scene_context_menu;
pub use menus::log_context_menu;
pub use menus::open_context_menu;

/// The commands a place offers and the button every place draws them with.
pub mod placed_commands;

pub use placed_commands::add_hover_feedback;
pub use placed_commands::paint_state_dots;
pub use placed_commands::remember_command_rect;
pub use placed_commands::{
    collect_viewport_toolbar_rows, draw_placed_command, draw_placed_menu_row,
    format_placed_command_tooltip, is_placed_command_checked, push_placed_invocation,
    rows_for_slot, PlacementHost,
};
