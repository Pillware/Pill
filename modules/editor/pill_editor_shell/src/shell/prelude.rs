//! The names every shell module shares, re-exported in one place.
//!
//! # Responsibilities
//!
//! - Re-export the engine, editor-core, UI and JSON types the shell's modules
//!   name, so each module opens with two globs instead of a long import list.
//!
//! # Design
//!
//! A shell module writes
//! `use pill_editor_shell::shell::prelude::*;` and
//! `use pill_editor_shell::shell::*;`. Both spell the whole path
//! from the crate root. A generated patch copies the edited file's top-level
//! `use` lines into a small crate of its own, where a `super::`-relative
//! glob would have nothing to point at.

// External crates
pub use pill_core::telemetry::telemetry_target;
pub use pill_editor_core::assets::{self, AssetDialog};
pub use pill_editor_core::boundary::{
    build_shell_frame, EditorShellFrame, EditorShellInput, ShellBadge, ShellGameCapture,
    ShellGizmoLabel, ShellMarquee, ShellRect, BADGES_PER_VIEW_MAX, DEFAULT_SCENE_VIEW_COUNT,
    SCENE_VIEWS_MAX,
};
pub use pill_editor_core::browser::{self, ProjectBrowser};
pub use pill_editor_core::check_box;
pub use pill_editor_core::combo_button;
pub use pill_editor_core::commands::{
    find_command_shortcut, AssetPathForm, CommandInvocation, CommandTarget, CommandView,
    PendingEditorCommands,
};
pub use pill_editor_core::console::{
    self as console, ConsoleChannel, ConsoleChannels, ConsoleFilterSettings, ConsoleLevelCounts,
    ConsoleLevels, ConsoleLine, ConsoleRowLayout, ConsoleSelection, ConsoleSession, ConsoleState,
    ConsoleView,
};
pub use pill_editor_core::editor_icons;
pub use pill_editor_core::editor_settings;
pub use pill_editor_core::editor_state::{
    AssetFieldDecorator, AssetKind, AssetListing, AssetReferenceField, AssetReferenceLabel,
    ComponentView, EditorCommand, EditorSelection, EditorSnapshot, EngineAsset, EntityDetail,
    EntityListEntry, EntityReferenceLabel, InspectorState, ResourceFieldView, ResourceView,
    SystemSummary,
};
pub use pill_editor_core::egui;
pub use pill_editor_core::egui_dock::{
    DockArea, DockState, NodeIndex, NodePath, SurfaceIndex, TabViewer,
};
pub use pill_editor_core::entities;
pub use pill_editor_core::floating_panel;
pub use pill_editor_core::gizmo::{GizmoMode, GizmoSpace};
pub use pill_editor_core::gizmo_controls;
pub use pill_editor_core::icons;
pub use pill_editor_core::inspector;
pub use pill_editor_core::labels;
pub use pill_editor_core::layout::EditorPanel;
pub use pill_editor_core::menu_row::{add_menu_row, add_menu_separator, add_submenu_row, MenuRow};
pub use pill_editor_core::menubar;
pub use pill_editor_core::navigation;
pub use pill_editor_core::notices::{EditorNotices, Notice, NoticeLevel, Notification, ProblemRow};
pub use pill_editor_core::number_field;
pub use pill_editor_core::outline;
pub use pill_editor_core::panels::{
    PanelCommand, PanelComponentValues, PanelContext, PanelDrawFn, PanelEntityDetail,
    PanelEntityRow, PanelFieldValue, PanelRegistry, PanelWindowRequest,
};
pub use pill_editor_core::placements::{
    CommandDrawContext, CommandDraws, CommandState, CommandStates, UiSlot,
};
pub use pill_editor_core::popup;
pub use pill_editor_core::preview::{self, PreviewState};
pub use pill_editor_core::problems;
pub use pill_editor_core::project_settings;
pub use pill_editor_core::reference_field;
pub use pill_editor_core::requests::{HistoryRequest, ShellRequests, WindowControl, WindowEdge};
pub use pill_editor_core::section;
pub use pill_editor_core::session::{
    log_rect_once, panel_budget_frames, EditorShellState, InspectorSession, LoggedRects,
    LoggedTexts, MenubarSession, MenubarSlot, NavigationSession, PaletteState, PanelBudget,
    PanelTiming, PanelWindowAnswer, PanelWindowSession, PanelWindowState, RevealFlash,
    RevealSession, RevealTarget, StatisticsSession, Toast, ToastSession, ViewportToolbarPopup,
    ViewportToolbarSession, WidgetsGallerySession, PANEL_BUDGET_MICROSECONDS, PANEL_WINDOWS_MAX,
    REVEAL_FLASH_SECONDS, REVEAL_REPAINT_MILLISECONDS, SLOW_PANEL_FRAME_COUNT, TOASTS_MAX,
    TOAST_HEIGHT_ESTIMATE,
};
pub use pill_editor_core::slider;
pub use pill_editor_core::style;
pub use pill_editor_core::switch;
pub use pill_editor_core::systems;
pub use pill_editor_core::tag;
pub use pill_editor_core::tooltip;
pub use pill_editor_core::ui_debugger::{
    begin_container, begin_pass, end_container, end_pass, format_color_code, format_margin,
    format_position, format_rect, format_size, is_recording, record_element, record_widget,
    set_pass_view, show_frame, ContainerHandle, EditorUiDebugger, ElementRole, HelperOrigin,
    RecordedContainer, RecordedElement, SourceLocation, UiStyleSnapshot,
};
pub use pill_editor_core::value_field;
pub use pill_editor_core::widgets_gallery;
pub use pill_editor_core::CALLSTACK_AVAILABLE;
pub use pill_engine::FieldDecorator;
pub use pill_engine::{pill_hot_fn, Entity, FieldValue, Input};
pub use serde_json::Value as JsonValue;
