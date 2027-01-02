//! The egui editor's dock layout: an `egui_dock` state over [`EditorPanel`]s.
//!
//! # Responsibilities
//!
//! - Re-export the layout pieces the shell and the executable share: the tab
//!   set ([`dock`]), the saved layout document ([`persistence`]), the recovery
//!   document ([`recovery`]) and the main window's saved place
//!   ([`window_placement`]).
//!
//! # Design
//!
//! `egui_dock` owns the splits, tab geometry and drag behavior, so this
//! module only defines the editor's tabs, the default layout and where the
//! documents live. The dock value itself is a field of the shell's session
//! resource, [`crate::session::EditorShellState`], so nothing here is drawn or
//! kept alive between frames.

mod dock;
mod persistence;
mod recovery;
mod window_placement;

pub use dock::{
    activate_panel, ensure_focus_and_collect_unfocused_front_tabs, EditorDock, EditorPanel,
    BOTTOM_ROW_FRACTION, SIDE_COLUMN_FRACTION,
};
pub use persistence::{
    layout_directory, load_or_default, save, LayoutError, LAYOUT_SCHEMA_VERSION,
};
pub use recovery::{
    read as read_recovery, recovery_path, remove as remove_recovery, write as write_recovery,
    RecoveryDocument, RECOVERY_FILE_NAME, RECOVERY_VERSION,
};
pub use window_placement::{load_window_placement, save_window_placement, WindowPlacement};
