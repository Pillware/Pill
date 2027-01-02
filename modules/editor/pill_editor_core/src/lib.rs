//! The egui editor's shared core: the UI libraries it re-exports, the dock
//! layout model and the editor's view of the engine.
//!
//! # Responsibilities
//!
//! - Re-export `egui` and `egui_dock` as the one copy the editor's frontend,
//!   its reloadable shell module and this crate all name.
//! - Carry the shell boundary ([`boundary`]) and the module panels a dock tab
//!   names ([`panels`]).
//! - Provide the bridge from the shell's window events to egui's input
//!   ([`input`]), the editor's egui style ([`style`]) and Phosphor's vendored
//!   icon fonts with the icons the chrome paints ([`icons`]).
//! - Provide the switch ([`switch`]) for an on/off setting and the tag
//!   ([`tag`]) for a short state word.
//! - Provide the combo button ([`combo_button`]): an action's icon button with
//!   the chevron that opens its menu joined to its right edge, no gap between.
//! - Provide the value slider ([`slider`]): one track filled up to the value,
//!   with a grip at the fill's right edge and the value text at the right end.
//! - Provide the reference field ([`reference_field`]): the row every panel
//!   picks an asset, an entity or a settings reference with, its buttons and
//!   its dropdown, which floats in the shared popup ([`popup`]).
//! - Own the dock layout: the tab set, the default layout and versioned
//!   persistence through `egui_dock`'s state ([`layout`]).
//! - Own the editor's snapshots of the engine and the commands it applies to
//!   it ([`editor_state`]).
//! - Own the clipboard documents ([`clipboard`]), the transform gizmos
//!   ([`gizmo`]) and the shared gizmo controls ([`gizmo_controls`]).
//! - Own the editor API's callbacks ([`hooks`]): the callbacks an `_editor`
//!   crate registers, their payloads, the context they run with - the world,
//!   the editor state ([`viewport`]), the commands they queue and their
//!   notices - and the frame-boundary dispatch that applies their answers.
//! - Own where a module's commands appear ([`placements`]): the placements, the
//!   state a module publishes for a command and target, and the draw functions
//!   it registers for a free-form place.
//! - Own the tools layer ([`tools`]): the element selection, the tool registry
//!   and the chain of extensions that add to a tool another crate owns, so a
//!   component tool reports its own elements, frames, menu rows and keys and
//!   the editor draws, picks, drags and undoes them.
//! - Own which icon a type shows ([`editor_icons`]): the declarations an editor
//!   module makes and the one lookup every icon surface asks.
//! - Rasterize every icon once ([`icon_sheet`]) into the image a renderer draws
//!   a scene badge from.
//! - Declare the layout persistence failures ([`error`]).
//!
//! # Design
//!
//! Nothing here depends on a window or a GPU. The frontend owns the device
//! and draws the shell's frame with `egui-wgpu`, and the shell owns the egui
//! `Context`. `test_engine_layout.py` checks that no windowing or GPU crate is
//! reachable from this one. The crate is a shared `dylib`. The boundary types,
//! the layout and the commands cross between the editor executable and the
//! reloadable shell module, and one compiled copy per process gives them one
//! identity. The module world and the host world must resolve `egui`,
//! `egui_dock` and `epaint` identically, and the manifest pins the union of
//! their features.
//!
//! # The reload-safety contract
//!
//! egui's `Context` keeps arbitrary typed values and callbacks alive past the
//! frame that stored them. Reloadable crates (`extensions/**`,
//! `examples/**`) must never store their own types or closures in it. After a
//! reload, the stored value's drop code and vtable point into the image that
//! was unloaded, so touching the value runs code that is no longer there.
//!
//! The APIs that keep boxed `Any`/`Fn` values inside the context are
//! `Context::data` and `Context::data_mut` (the `IdTypeMap` behind them),
//! `Context::set_request_repaint_callback`, `Context::on_begin_pass` and
//! `Context::on_end_pass` (plugins), and any shape carrying
//! `egui::PaintCallback`. `test_coding_standards.py` flags those calls in
//! reloadable crates. A line that deliberately touches the map carries the
//! `egui-state-ok` marker; only a test may use it, and only to plant a value
//! that a previous generation left behind.
//!
//! Long-lived egui state therefore lives in a world resource defined by this
//! crate: the shell's [`session::EditorShellState`], which a newly loaded shell
//! generation finds in the world and keeps using. The shell clears egui's data
//! map on the first frame of every generation
//! (`pill_editor_shell::shell::pass::claim`), because a value left there
//! by a previous generation would be read through the vtable of an image that
//! is no longer loaded.

pub use egui;
pub use egui_dock;
pub use pill_renderer_api::editor::GBufferDebugView;

/// The UI kit: the theme-to-egui translator, the font installer, the scoped
/// style variants and the themed widgets stock egui cannot draw. Re-exported
/// so the shell and the executable never name the rlib directly.
pub use pill_ui_kit as kit;

/// The theme tokens: the `Theme` the executable merges and the shell
/// installs, and its value types. Re-exported so the shell names them without
/// depending on the theme crate itself.
pub use pill_ui_theme as theme;

/// Whether this build carries egui's own callstack for the editor UI debugger.
///
/// The `editor_ui_debugger_callstack` feature turns it on; the default build
/// leaves it out, so egui's features stay the same for every crate that uses it.
pub const CALLSTACK_AVAILABLE: bool = cfg!(feature = "editor_ui_debugger_callstack");

/// The Assets pipeline: the create and rename dialogs' state and the recorded
/// file batches the menus, the dialogs and the scripted channel queue.
pub mod assets;
/// The plain data crossing the frontend/shell boundary.
pub mod boundary;
/// The editor's brand mark: the Pill logo as a font with one glyph.
pub mod brand;
/// The Assets tab's project browser: the open folder and the listing rules the
/// tree and the grid share.
pub mod browser;
/// The redraw cadence: when the editor needs to draw a frame.
pub mod cadence;
/// The scene viewports' orbit cameras and their navigation gestures.
pub mod camera;
/// Smoothing for the scene viewports' cameras.
pub mod camera_smoothing;
/// The check box: an on/off value drawn as a box with a tick.
pub mod check_box;
/// The clipboard documents that the copy and paste commands share.
pub mod clipboard;
/// The combo button: an icon button with a chevron button joined to its
/// right edge.
pub mod combo_button;
/// The command registry: named actions, menus and rebindable shortcuts.
pub mod commands;
/// The Console tab's history, channels and filters.
pub mod console;
/// The frame boundary: the pending-command drain, the undo/redo walk and the
/// history prune a reload needs.
pub mod drain;
/// The editor's own state documents on disk, all written the same safe way and
/// reported through one error type.
pub mod editor_files;
/// The icon a component, resource or asset type declares the editor shows for
/// it, and the one lookup every icon surface asks.
pub mod editor_icons;
/// The Editor Settings tab's shared vocabulary: the file's editable keys and their
/// parsing.
pub mod editor_settings;
/// The editor's snapshots of the engine and the commands it applies to it.
pub mod editor_state;
/// The Entities tab's shared actions: the create and delete commands, queued
/// for undo.
pub mod entities;
/// Layout persistence failures.
pub mod error;
/// The floating viewport panel: its geometry, its per-panel anchor state and
/// the draw that paints it.
pub mod floating_panel;
/// Transform gizmos: handle geometry, the drag calculations and snapping.
pub mod gizmo;
/// The gizmo's shared controls: the tool and space rows, snapping and the scene grid's switch.
pub mod gizmo_controls;
/// The undo and redo history of editor edits.
pub mod history;
/// The editor API an `_editor` crate registers against: callbacks for the
/// editor's edits, their context and the drain's dispatch.
pub mod hooks;
/// Every icon rasterized once into one image a renderer uploads, so a badge can
/// be drawn depth-tested outside this crate.
pub mod icon_sheet;
/// Phosphor's icons: the fonts, the glyphs and the duotone painting.
pub mod icons;
/// The bridge from the shell's own window events to egui's input.
pub mod input;
/// The Inspector's editing helpers: field edits and asset settings rows.
pub mod inspector;
/// The text a label paints: an identifier turned into capitalized words.
pub mod labels;
/// The `egui_dock` layout: tab set, default layout and persistence.
pub mod layout;
/// The row every menu draws: a slot for an icon or a check, the label and the
/// command's shortcut.
pub mod menu_row;
/// The editor's menu bar: its titles, metrics and the items each menu holds.
pub mod menubar;
/// The viewport navigation gizmo: its geometry, what a click names and what it
/// asks a view's camera to do.
pub mod navigation;
/// What the host and the editor did, as plain data: toast events and Problems
/// rows.
pub mod notices;
/// The number field: a value that is dragged or typed, with an optional axis
/// tab inside its left edge.
pub mod number_field;
/// The dashed outline of a read-only field and a drop strip, and the border of
/// a field an item is dragged over.
pub mod outline;
/// The editor panels a module registers: their ids, draw functions, a marker
/// that says whether their module is still loaded, and the dock tab slot they
/// fill.
pub mod panels;
/// Where a module's commands appear and what they look like there: the
/// placements, the per-target state modules publish and the draw functions
/// they register.
pub mod placements;
/// The editor state a play session keeps aside and puts back at Stop.
pub mod play_session;
/// The floating popup a control opens under itself: a picker, a dropdown or a
/// colour chooser, with the close rule every one of them shares.
pub mod popup;
/// Fixed preview states for the widgets gallery: the states a cell draws a
/// widget in and the response flags each one stands for.
pub mod preview;
/// Asset previews: the editor setting that turns them on and the tiles worth
/// drawing one for.
pub mod previews;
/// Build diagnostics: the problems the Problems panel shows.
pub mod problems;
/// The Project Settings tab: every declared setting with where its value comes
/// from, and the file writes behind an edit and a reset.
pub mod project_settings;
/// The comment-preserving line editor the settings tab writes with.
pub mod project_settings_file;
/// The reference field every panel picks an asset, an entity or a settings
/// reference with: its row, its dropdown and the buttons beside it.
pub mod reference_field;
/// The requests one shell pass raises for the editor executable.
pub mod requests;
/// The world resources the Inspector can show and edit.
pub mod resources;
/// Which state of the open scene the world shows and which the file holds.
pub mod scene_file;
pub mod scene_recovery;
pub mod scene_revision;
/// The open scene: its path, guid and unsaved marker, and the file operations
/// behind New, Open, Save and Save As.
pub mod scene_workflow;
/// The scripted test channel's grammar: one typed parse of a command line.
pub mod scripted;
/// The collapsible sections every panel groups its rows in: a header with a
/// caret, an icon and a title, and the fold state they keep.
pub mod section;
/// The egui shell's long-lived session state.
pub mod session;
/// The value slider: a rounded track filled up to the value, with a grip at
/// the fill's right edge and the value text at the right end.
pub mod slider;
/// The start-up and quit splash: spinner, one section per module, and the line
/// naming the module being worked on.
pub mod splash;
/// Polling the editor's state files for changes.
pub mod state_watch;
/// The editor's egui theme.
pub mod style;
/// The switch: an on/off setting drawn as a knob sliding in a track.
pub mod switch;
/// The Systems tab's shared logic: its sections and phases, row labels, system
/// toggles and the pause control.
pub mod systems;
/// The tag: a short state word in a rounded pill.
pub mod tag;
/// The tool layer: the modes a scene view can be in, the registry that holds
/// them and which one is active.
pub mod tools;
/// The editor's tooltips, in its own padding and text size.
pub mod tooltip;
/// How a module's declared type name matches a stored type name.
pub(crate) mod type_names;
/// The editor UI debugger: its state, the elements the shell's helpers record
/// and the source line that drew each one.
pub mod ui_debugger;
/// The value fields every panel edits a value with: checkbox, number, text,
/// choice and colour, and a stored value's row with its reset button.
pub mod value_field;
/// The link between a vector row's components: one edit written to all of them.
pub mod vector_link;
/// The viewport state a callback reads.
pub mod viewport;
/// The widgets gallery's content: every shared editor widget in the order the
/// gallery shows it, with the states each one is previewed in.
pub mod widgets_gallery;
/// The pointer-driven resize of the editor's main window.
pub mod window_resize;

// =============================================================================
// Test Support
// =============================================================================

/// The one lock the crate's asset-mounting tests share.
#[cfg(test)]
pub(crate) mod test_support {
    /// The mounted asset directory is process-wide, so the tests that mount one
    /// take this lock in turn. They live in several modules, which is why the
    /// lock sits here and not in one module's private test module.
    pub(crate) fn lock_asset_mount() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}
