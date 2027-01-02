//! The editor's menu bar: the strip above the dock, the mark on its left,
//! the menu titles and the rows each menu shows.
//!
//! # Responsibilities
//!
//! - The menu titles in their order ([`Menu::ALL`]), and two measurements the
//!   shell and the tests share: where the menu row starts in the bar
//!   ([`measure_row_top`]) and the mark's width ([`measure_mark_width`]).
//! - The mark's rectangle inside the bar's content band
//!   ([`measure_mark_rect`]).
//! - The menus' contents as plain data: one row per registered command whose
//!   menu path names the menu, the submenus the longer paths open, and the
//!   action a click asks for ([`MenuAction`]).
//!
//! Nothing here draws. The shell adds one button per menu in [`Menu::ALL`] and
//! egui lays the buttons out, so the bar follows the theme and the font
//! metrics.

// External crates
use egui::{pos2, Rect, Vec2};
use pill_engine::RunMode;
use pill_ui_theme::editor_tokens::MenuBarMetrics;

// Current crate
use crate::assets;
use crate::commands::{CommandInvocation, CommandView};
use crate::editor_state::{EditorCommand, EditorSelection, EditorSnapshot};
use crate::entities;
use crate::gizmo_controls::{GizmoControl, GizmoControlsState};
use crate::layout::EditorPanel;
use crate::systems;

// =============================================================================
// Constants
// =============================================================================

/// How many titles the bar carries.
pub const MENU_TITLE_COUNT: usize = Menu::ALL.len();

// =============================================================================
// Menus
// =============================================================================

/// One menu of the bar. The variants are in the order the titles are drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Menu {
    /// The scene rows, the `.meta` sidecar write, the two settings tabs, the
    /// Help submenu and quitting the editor.
    File,
    /// History, the clipboard and entity deletion.
    Edit,
    /// The dock's tabs and one more scene view.
    Window,
}

impl Menu {
    /// Every menu, in the order the titles follow the mark.
    pub const ALL: [Menu; 3] = [Menu::File, Menu::Edit, Menu::Window];

    /// Returns the label the bar draws for this menu.
    pub fn title(self) -> &'static str {
        match self {
            Menu::File => "File",
            Menu::Edit => "Edit",
            Menu::Window => "Window",
        }
    }

    /// Returns the wire name the shell logs the menu under (`file`, `edit`,
    /// ...).
    pub fn name(self) -> &'static str {
        match self {
            Menu::File => "file",
            Menu::Edit => "edit",
            Menu::Window => "window",
        }
    }
}

// =============================================================================
// Menu Model
// =============================================================================

/// The values the menus are built from: the frame's snapshot, the selection,
/// the registry's command rows and whether the editor UI debugger is on.
///
/// The menu model reads nothing else, and never the world, so the shell and
/// the tests build the same rows from the same values.
pub struct MenuView<'a> {
    /// The engine's captured state: the gizmo settings, the grid, the asset
    /// rows and the history's depths.
    pub snapshot: &'a EditorSnapshot,
    /// The shared selection the enablement rules read.
    pub selection: &'a EditorSelection,
    /// The registered commands in registration order. A row exists when one
    /// of these names this menu and the model has an action for it.
    pub commands: &'a [CommandView],
    /// Whether the editor UI debugger is on, so its row shows the state it
    /// toggles.
    pub is_ui_debugger_enabled: bool,
}

/// One row of a menu: a separator, a submenu or an item a click can act on.
pub enum MenuEntry {
    /// A horizontal rule between groups.
    Separator,
    /// A row that ends in a chevron and opens a menu of its own beside it.
    Submenu {
        /// The row's label: the path segment its commands share.
        label: String,
        /// The rows of the menu it opens, which can hold submenus too.
        entries: Vec<MenuEntry>,
    },
    /// An item the reader can click.
    Action {
        /// The row's label. It is the command's title, except on a gizmo control
        /// row and the play row, whose labels follow the current state.
        label: String,
        /// What a click asks the editor to do.
        action: MenuAction,
        /// Whether the item can act. A disabled row is drawn greyed out.
        enabled: bool,
        /// `Some(on)` marks a toggle or radio row, which shows a check while
        /// it is on. `None` is a plain item.
        checked: Option<bool>,
        /// The keys that run the same command, as the row shows them.
        shortcut: Option<String>,
        /// Whether the row deletes something, which draws it in red.
        is_destructive: bool,
    },
}

/// What a menu item asks the editor to do, as plain data.
///
/// The shell turns an action into the same calls the tabs, the viewport toolbar and
/// the scripted channel make. Nothing here touches the world.
#[derive(Clone, Debug, PartialEq)]
pub enum MenuAction {
    /// Nothing. The row is disabled, so its action does not apply.
    Inert,
    /// Queue a recorded step: the label it records under and the commands it
    /// carries.
    Queue {
        /// The history label the step records under.
        label: String,
        /// The commands the step carries.
        commands: Vec<EditorCommand>,
    },
    /// Open the create-asset dialog.
    CreateAsset,
    /// Open the same dialog to create a scene, with the scene type chosen.
    CreateScene,
    /// Open the same dialog to write the current world as a scene.
    SaveSceneAs,
    /// Write the selected asset's missing `.meta` sidecar.
    WriteAssetMeta,
    /// Undo the newest recorded step.
    Undo,
    /// Redo the newest undone step.
    Redo,
    /// Bring a dock tab to the front.
    ActivatePanel(EditorPanel),
    /// Dock one more scene view, with its own camera.
    NewSceneView,
    /// Put the default dock layout back.
    ResetLayout,
    /// Start a play session, or stop the one that is running. The
    /// palette's play row carries it, and it queues the same command as the
    /// toolbar's first button ([`build_play_toggle_command`]).
    TogglePlay,
    /// Open the About window.
    About,
    /// Ask whether to put the editor's settings files back to their defaults.
    ResetFactorySettings,
    /// Quit the editor.
    Quit,
    /// Copy, cut or paste. The shell queues the request, and the executable's
    /// OS clipboard bridge carries it out.
    Clipboard(crate::clipboard::ClipboardAction),
    /// Turn the editor UI debugger on or off. Turning it on also brings its tab
    /// forward.
    ToggleUiDebugger,
    /// Run a command a module registered. The click reaches the owning module
    /// through [`crate::commands::CommandInbox`].
    Invoke(CommandInvocation),
}

// =============================================================================
// Free Functions
// =============================================================================

/// Returns how far below the bar's top the menu row's band starts: the room
/// that centres the band in the bar.
pub fn measure_row_top(menu_bar_metrics: &MenuBarMetrics) -> f32 {
    (menu_bar_metrics.height - menu_bar_metrics.row_height) * 0.5
}

/// Returns the mark's width at the logo's own aspect: the capsule and the
/// wordmark are wider than they are tall, and the mark's height is the logo
/// font's em.
pub fn measure_mark_width(menu_bar_metrics: &MenuBarMetrics) -> f32 {
    menu_bar_metrics.mark_height * crate::brand::MARK_ASPECT_RATIO
}

/// Returns the mark's rectangle inside the bar's content band `content_band`.
///
/// The rectangle has the logo box's own width and height and starts
/// `editor.menu_bar.mark_left` in from the band's left edge. The wordmark's
/// baseline is on the titles' baseline, which is
/// `editor.menu_bar.title_baseline` below the band's top.
pub fn measure_mark_rect(content_band: Rect) -> Rect {
    let menu_bar_metrics = crate::style::editor_tokens().menu_bar;
    let baseline = content_band.top() + menu_bar_metrics.title_baseline;
    let mark_top = baseline - menu_bar_metrics.mark_height * crate::brand::MARK_BASELINE_SHARE;
    Rect::from_min_size(
        pos2(content_band.left() + menu_bar_metrics.mark_left, mark_top),
        Vec2::new(
            measure_mark_width(&menu_bar_metrics),
            menu_bar_metrics.mark_height,
        ),
    )
}

/// Returns the entries of `menu`: one row per registered command whose menu
/// path starts with this menu's title, in registration order.
///
/// A path longer than two segments puts the row in a submenu: `File`, `Help`,
/// `About` is a row of the Help submenu of File. The submenu stands where the
/// first command that names it does, and the later ones join it.
///
/// No row is hard-coded here. A command that stops being registered loses its
/// row, and a renamed command renames its row. The rules between groups come
/// from the specs marked with
/// [`crate::commands::CommandSpec::separator`].
///
/// A command with no action here gets no row. A greyed-out item would say
/// "not available right now", which is false for a command nothing
/// implements.
pub fn build_menu_entries(menu: Menu, menu_view: &MenuView<'_>) -> Vec<MenuEntry> {
    let mut menu_entries = Vec::new();
    for command in menu_view.commands {
        if command.menu_path.first().map(String::as_str) != Some(menu.title()) {
            continue;
        }
        let Some(menu_entry) = build_command_menu_entry(command, menu_view) else {
            continue;
        };
        // The first segment names the menu and the last one the row itself.
        let submenu_labels = command
            .menu_path
            .get(1..command.menu_path.len() - 1)
            .unwrap_or_default();
        insert_menu_entry(
            &mut menu_entries,
            submenu_labels,
            command.has_separator_before,
            menu_entry,
        );
    }
    menu_entries
}

/// Adds `menu_entry` to the submenu that `submenu_labels` leads to, opening the
/// submenus that are not there yet. No labels means `menu_entries` itself.
///
/// The rule `has_separator_before` asks for goes above the row, or above the
/// submenu when this row is the one that opens it.
fn insert_menu_entry(
    menu_entries: &mut Vec<MenuEntry>,
    submenu_labels: &[String],
    has_separator_before: bool,
    menu_entry: MenuEntry,
) {
    // Step 1: join a submenu an earlier command opened.
    if let Some((submenu_label, nested_labels)) = submenu_labels.split_first() {
        let open_submenu_entries = menu_entries.iter_mut().find_map(|entry| match entry {
            MenuEntry::Submenu { label, entries } if label == submenu_label => Some(entries),
            _ => None,
        });
        if let Some(submenu_entries) = open_submenu_entries {
            insert_menu_entry(
                submenu_entries,
                nested_labels,
                has_separator_before,
                menu_entry,
            );
            return;
        }
    }
    // Step 2: add the row here, inside the submenus it opens.
    if has_separator_before && !menu_entries.is_empty() {
        menu_entries.push(MenuEntry::Separator);
    }
    let added_entry = submenu_labels
        .iter()
        .rev()
        .fold(menu_entry, |inner_entry, label| MenuEntry::Submenu {
            label: label.clone(),
            entries: vec![inner_entry],
        });
    menu_entries.push(added_entry);
}

/// Returns what running one registered command asks the editor to do.
///
/// The palette calls this instead of building its own menu row, so a command
/// run from the palette and the same command run from its menu entry reach one
/// action. `None` means this build registers the command but has no action for
/// it. The palette then drops the row rather than offering a no-op.
pub fn build_command_action(
    command: &CommandView,
    snapshot: &EditorSnapshot,
    selection: &EditorSelection,
) -> Option<MenuAction> {
    let menu_view = MenuView {
        snapshot,
        selection,
        commands: std::slice::from_ref(command),
        is_ui_debugger_enabled: false,
    };
    match build_command_menu_entry(command, &menu_view)? {
        MenuEntry::Action { action, .. } => Some(action),
        MenuEntry::Separator | MenuEntry::Submenu { .. } => None,
    }
}

/// Returns the `.scene` asset the Assets tab has selected, as the path Open
/// Scene loads. `None` means the selection is not a scene file.
fn find_selected_scene_path(selection: &EditorSelection) -> Option<String> {
    selection
        .asset_path()
        .filter(|path| path.to_ascii_lowercase().ends_with(".scene"))
        .map(str::to_string)
}

/// Returns one row for one registered command: its label, and what a click
/// asks the editor to do.
///
/// The label is the command's title, except where the row follows the current
/// state (the gizmo control rows and the play row).
///
/// Returns `None` when a built-in command's id names no action here and no dock
/// tab. That is a gap in this model, not a disabled row, and
/// [`build_menu_entries`] and [`build_command_action`] both treat it that way.
/// A command a module registered always gets a row, whose action runs it in
/// that module.
fn build_command_menu_entry(command: &CommandView, menu_view: &MenuView<'_>) -> Option<MenuEntry> {
    let controls_state = GizmoControlsState {
        gizmo_settings: menu_view.snapshot.gizmo,
        is_grid_visible: menu_view.snapshot.viewport.is_grid_visible(),
        grid_colour: menu_view.snapshot.viewport.grid_colour,
        tool_frame_name: menu_view.snapshot.gizmo_frame.as_deref(),
        component_tools: &menu_view.snapshot.component_tools,
    };
    if let Some(control) = find_gizmo_control(command.id.as_str()) {
        let (control_label, action, control_checked) =
            build_gizmo_control_menu_row(control, &controls_state);
        return Some(MenuEntry::Action {
            label: control_label,
            action,
            enabled: true,
            checked: control_checked,
            shortcut: command.shortcut.clone(),
            is_destructive: false,
        });
    }
    let mut enabled = true;
    let mut checked = None;
    let mut label = command.title.clone();
    let action = match command.id.as_str() {
        "editor.undo" => {
            enabled = menu_view.snapshot.undo_depth > 0;
            MenuAction::Undo
        }
        "editor.redo" => {
            enabled = menu_view.snapshot.redo_depth > 0;
            MenuAction::Redo
        }
        "editor.entity_delete" => match menu_view.selection.primary_entity() {
            Some(entity) => {
                let (commands, step_label) = entities::build_entity_delete_step(
                    entity,
                    menu_view.selection.asset_path().map(str::to_string),
                );
                MenuAction::Queue {
                    label: step_label,
                    commands,
                }
            }
            None => {
                enabled = false;
                MenuAction::Inert
            }
        },
        "editor.entity_create" => {
            let (create_command, step_label) = entities::build_entity_create_step();
            MenuAction::Queue {
                label: step_label,
                commands: vec![create_command],
            }
        }
        // The clipboard rows. Paste is always offered, because only the
        // executable can tell whether the clipboard holds a payload; a refusal
        // there shows a toast instead of a greyed row nobody can explain. Copy
        // and Cut ask the same question the copy itself asks, so an offered
        // row always has something to carry.
        "editor.copy" | "editor.cut" => {
            let clipboard_action = if command.id == "editor.copy" {
                crate::clipboard::ClipboardAction::Copy
            } else {
                crate::clipboard::ClipboardAction::Cut
            };
            enabled = crate::clipboard::can_copy(menu_view.selection, menu_view.snapshot);
            MenuAction::Clipboard(clipboard_action)
        }
        "editor.paste" => MenuAction::Clipboard(crate::clipboard::ClipboardAction::Paste),
        // The scene document's rows. Open acts on the scene selected in the
        // Assets tab, so it greys out until one is selected. Save needs an open
        // scene file. Save As asks for a name and a folder in the create
        // dialog, the same window an asset is created in.
        "editor.scene_new" => MenuAction::CreateScene,
        "editor.scene_open" => match find_selected_scene_path(menu_view.selection) {
            Some(path) => MenuAction::Queue {
                label: format!("open scene {path}"),
                commands: vec![EditorCommand::SceneOpen { path }],
            },
            None => {
                enabled = false;
                MenuAction::Inert
            }
        },
        "editor.scene_save" => {
            enabled = menu_view.snapshot.scene_open;
            MenuAction::Queue {
                label: "save scene".to_string(),
                commands: vec![EditorCommand::SceneSave],
            }
        }
        "editor.scene_save_as" => MenuAction::SaveSceneAs,
        "editor.asset.create" => MenuAction::CreateAsset,
        "editor.asset_write_meta" => {
            enabled = assets::can_write_selected_asset_meta(
                menu_view.selection,
                &menu_view.snapshot.assets,
            );
            MenuAction::WriteAssetMeta
        }
        "editor.editor_settings_open" => MenuAction::ActivatePanel(EditorPanel::EditorSettings),
        "editor.project_settings_open" => MenuAction::ActivatePanel(EditorPanel::ProjectSettings),
        "editor.ui_debugger_toggle" => {
            checked = Some(menu_view.is_ui_debugger_enabled);
            MenuAction::ToggleUiDebugger
        }
        "editor.scene_new_view" => MenuAction::NewSceneView,
        "editor.reset_layout" => MenuAction::ResetLayout,
        "editor.quit" => MenuAction::Quit,
        "editor.about" => MenuAction::About,
        "editor.reset_factory_settings" => MenuAction::ResetFactorySettings,
        // The play row shows the action a press takes, so it reads `Play`
        // while the editor is being edited and `Stop` while a game runs.
        "editor.play_toggle" => {
            label = select_play_title(menu_view.snapshot.run_mode).to_string();
            MenuAction::TogglePlay
        }
        "editor.pause_toggle" => {
            let paused = menu_view.snapshot.paused;
            MenuAction::Queue {
                label: "pause toggle".to_string(),
                commands: vec![systems::build_pause_toggle_command(paused)],
            }
        }
        "editor.step" => MenuAction::Queue {
            label: "step one frame".to_string(),
            commands: vec![EditorCommand::StepOnce],
        },
        // The Window menu's rows: one per tab, found by the name in
        // `editor.window_<name>`. Anything else is a module's own command: its
        // row runs it in that module, and the click travels through the
        // command inbox. A built-in with no action keeps no row.
        id => match id.strip_prefix("editor.window_").and_then(|name| {
            EditorPanel::ALL
                .into_iter()
                .find(|tab| tab.wire_name() == name)
        }) {
            Some(tab) => MenuAction::ActivatePanel(tab),
            None if !command.is_builtin() => {
                MenuAction::Invoke(CommandInvocation::without_target(command.id.clone()))
            }
            None => return None,
        },
    };
    Some(MenuEntry::Action {
        label,
        action,
        enabled,
        checked,
        shortcut: command.shortcut.clone(),
        is_destructive: command.id == "editor.entity_delete",
    })
}

/// The play control's label for a run mode: what pressing it does.
///
/// The toolbar's first button and the play command's row share it, so both read
/// `Play` while the editor is being edited and `Stop` while a game runs.
pub fn select_play_title(run_mode: RunMode) -> &'static str {
    match run_mode {
        RunMode::Editing => "Play",
        RunMode::Playing => "Stop",
    }
}

/// The command the play control queues: start a session or stop the one that
/// runs. Neither is recorded, so a session never becomes an undo step.
pub fn build_play_toggle_command(run_mode: RunMode) -> EditorCommand {
    match run_mode {
        RunMode::Editing => EditorCommand::EnterPlay,
        RunMode::Playing => EditorCommand::ExitPlay,
    }
}

/// Returns the gizmo control a built-in command id names, if it names one.
fn find_gizmo_control(command_id: &str) -> Option<GizmoControl> {
    [
        GizmoControl::Translate,
        GizmoControl::Rotate,
        GizmoControl::Scale,
        GizmoControl::Space,
        GizmoControl::Snap,
        GizmoControl::Grid,
    ]
    .into_iter()
    .find(|control| control.command_id() == command_id)
}

/// Returns a gizmo control row as menu data: the label it shows for the current
/// state, the recorded command a click queues, and whether it reads as active.
fn build_gizmo_control_menu_row(
    control: GizmoControl,
    controls_state: &GizmoControlsState,
) -> (String, MenuAction, Option<bool>) {
    let label = control.label(controls_state).to_string();
    let action = MenuAction::Queue {
        label: label.clone(),
        commands: vec![control.build_command(controls_state)],
    };
    (label, action, Some(control.is_active(controls_state)))
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_titles_keep_unity_order_after_the_mark() {
        let titles: Vec<&str> = Menu::ALL.iter().map(|menu| menu.title()).collect();
        assert_eq!(titles, vec!["File", "Edit", "Window"]);
    }

    #[test]
    fn titles_and_wire_names_are_distinct() {
        for menu in Menu::ALL {
            assert!(!menu.title().is_empty());
            assert_eq!(menu.name(), menu.title().to_lowercase());
        }
    }

    #[test]
    fn the_mark_sits_left_in_the_band_and_stands_on_the_title_baseline() {
        let menu_bar_metrics = crate::style::editor_tokens().menu_bar;
        let content_band = Rect::from_min_size(
            pos2(0.0, measure_row_top(&menu_bar_metrics)),
            Vec2::new(1280.0, menu_bar_metrics.row_height),
        );
        let mark_rect = measure_mark_rect(content_band);
        assert!((mark_rect.width() - measure_mark_width(&menu_bar_metrics)).abs() < 0.01);
        assert!((mark_rect.height() - menu_bar_metrics.mark_height).abs() < 0.01);
        assert!(
            (mark_rect.min.x - (content_band.left() + menu_bar_metrics.mark_left)).abs() < 0.01
        );
        let baseline =
            mark_rect.top() + menu_bar_metrics.mark_height * crate::brand::MARK_BASELINE_SHARE;
        assert!((baseline - (content_band.top() + menu_bar_metrics.title_baseline)).abs() < 0.01);
    }

    #[test]
    fn the_mark_stays_inside_the_band_it_is_drawn_in() {
        let menu_bar_metrics = crate::style::editor_tokens().menu_bar;
        // The band the shell lays the titles out in: the bar minus the frame
        // margins that centre the band in it.
        let content_band = Rect::from_min_size(
            pos2(0.0, measure_row_top(&menu_bar_metrics)),
            Vec2::new(1280.0, menu_bar_metrics.row_height),
        );
        assert!(
            (content_band.center().y - menu_bar_metrics.height * 0.5).abs() < 0.01,
            "the band is centred in the bar"
        );
        let mark_rect = measure_mark_rect(content_band);
        assert!(
            mark_rect.top() >= content_band.top(),
            "the mark rises above the band: {mark_rect:?} in {content_band:?}"
        );
        // The logo's box keeps room under its baseline that reaches a little
        // past the band, so the bottom is held to the bar.
        assert!(
            mark_rect.bottom() <= menu_bar_metrics.height,
            "the mark leaves the bar: {mark_rect:?}"
        );
    }

    /// Returns the frame's view over one snapshot, selection and command list.
    fn build_menu_view<'a>(
        snapshot: &'a EditorSnapshot,
        selection: &'a EditorSelection,
        commands: &'a [CommandView],
    ) -> MenuView<'a> {
        MenuView {
            snapshot,
            selection,
            commands,
            is_ui_debugger_enabled: false,
        }
    }

    /// Returns the registered commands, as the frame's snapshot carries them.
    fn commands_fixture() -> Vec<CommandView> {
        crate::commands::CommandRegistry::with_builtins().views()
    }

    /// Returns the label, the enabled flag and the check state of every action
    /// row, leaving out the rows of its submenus.
    fn collect_action_states(menu_entries: &[MenuEntry]) -> Vec<(String, bool, Option<bool>)> {
        menu_entries
            .iter()
            .filter_map(|entry| match entry {
                MenuEntry::Separator | MenuEntry::Submenu { .. } => None,
                MenuEntry::Action {
                    label,
                    enabled,
                    checked,
                    ..
                } => Some((label.clone(), *enabled, *checked)),
            })
            .collect()
    }

    /// Returns the labels only, so a test can compare a menu's rows by text.
    fn collect_action_labels(menu_entries: &[MenuEntry]) -> Vec<String> {
        collect_action_states(menu_entries)
            .into_iter()
            .map(|row| row.0)
            .collect()
    }

    fn count_separators(menu_entries: &[MenuEntry]) -> usize {
        menu_entries
            .iter()
            .filter(|entry| matches!(entry, MenuEntry::Separator))
            .count()
    }

    #[test]
    fn the_file_menu_offers_the_scene_rows_the_editor_settings_tab_and_quitting() {
        let commands = commands_fixture();
        let snapshot = snapshot_fixture();
        let selection = EditorSelection::default();
        let menu_entries = build_menu_entries(
            Menu::File,
            &build_menu_view(&snapshot, &selection, &commands),
        );
        // Three rules split the rows into four groups: New, Open and Save, Save As
        // with the sidecar write, the two settings tabs with the Help submenu,
        // and Quit.
        assert_eq!(
            collect_action_labels(&menu_entries),
            vec![
                "New Scene",
                "Open Scene",
                "Save Scene",
                "Save Scene As",
                "Write Asset Meta",
                "Editor Settings",
                "Project Settings",
                "Quit Editor",
            ]
        );
        // With nothing selected, the sidecar write is greyed out.
        assert!(!collect_action_states(&menu_entries)[4].1);
        assert!(
            collect_action_states(&menu_entries)[5].1,
            "the editor settings tab always opens"
        );
        assert_eq!(count_separators(&menu_entries), 3);
        assert!(matches!(menu_entries[3], MenuEntry::Separator));
        assert!(matches!(menu_entries[6], MenuEntry::Separator));
        assert!(matches!(menu_entries[9], MenuEntry::Submenu { .. }));
        assert!(matches!(menu_entries[10], MenuEntry::Separator));
    }

    #[test]
    fn the_edit_menu_follows_the_history_depths_and_the_selection() {
        let commands = commands_fixture();
        let mut snapshot = snapshot_fixture();
        let mut selection = EditorSelection::default();
        let disabled_entries = build_menu_entries(
            Menu::Edit,
            &build_menu_view(&snapshot, &selection, &commands),
        );
        assert_eq!(
            collect_action_labels(&disabled_entries),
            vec!["Undo", "Redo", "Copy", "Cut", "Paste", "Delete Entity"]
        );
        let disabled_action_rows = collect_action_states(&disabled_entries);
        assert!(!disabled_action_rows[0].1, "no undo history yet");
        assert!(!disabled_action_rows[1].1, "no redo history yet");
        assert!(!disabled_action_rows[5].1, "nothing selected to delete");
        // Copy and Cut need something to carry. Paste is always offered,
        // because only the executable can tell whether the clipboard holds a
        // payload.
        assert_eq!(
            (disabled_action_rows[2].1, disabled_action_rows[3].1),
            (false, false)
        );
        assert!(
            disabled_action_rows[4].1,
            "paste is offered with nothing selected"
        );

        snapshot.undo_depth = 2;
        snapshot.redo_depth = 1;
        let mut engine = pill_engine::Engine::new();
        let entity = engine
            .world_mut()
            .create_entity()
            .build()
            .expect("entity builds");
        selection.select_only(entity);
        let enabled_entries = build_menu_entries(
            Menu::Edit,
            &build_menu_view(&snapshot, &selection, &commands),
        );
        let enabled_action_rows = collect_action_states(&enabled_entries);
        assert!(enabled_action_rows[0].1);
        assert!(enabled_action_rows[1].1);
        assert!(enabled_action_rows[5].1);
        // The selection names an entity the snapshot has not captured yet, so
        // there is nothing to carry and Copy and Cut stay grey. Offering them
        // would copy the asset the selection replaced, or nothing.
        assert_eq!(
            (enabled_action_rows[2].1, enabled_action_rows[3].1),
            (false, false)
        );
        snapshot.primary_entity_detail = Some(crate::editor_state::EntityDetail {
            entity,
            components: Vec::new(),
        });
        let captured_entries = build_menu_entries(
            Menu::Edit,
            &build_menu_view(&snapshot, &selection, &commands),
        );
        let captured_action_rows = collect_action_states(&captured_entries);
        // A captured detail gives Copy and Cut something to carry.
        assert_eq!(
            (captured_action_rows[2].1, captured_action_rows[3].1),
            (true, true)
        );
        match &enabled_entries[6] {
            MenuEntry::Action {
                action: MenuAction::Queue { label, commands },
                ..
            } => {
                assert_eq!(label, "delete entity");
                assert_eq!(commands.len(), 2);
            }
            _ => panic!("the delete row must queue its recorded step"),
        }
    }

    /// New Entity and Create Asset are the tabs' own actions: the bar lists
    /// neither, and the palette runs both.
    #[test]
    fn the_create_commands_are_in_no_menu_but_keep_their_actions() {
        let commands = commands_fixture();
        let snapshot = snapshot_fixture();
        let selection = EditorSelection::default();
        let build_action = |command_id: &str| {
            let command = commands
                .iter()
                .find(|command| command.id == command_id)
                .expect("the command is registered");
            assert!(command.menu_path.is_empty(), "{command_id} has a menu row");
            build_command_action(command, &snapshot, &selection)
        };
        assert!(matches!(
            build_action("editor.asset.create"),
            Some(MenuAction::CreateAsset)
        ));
        match build_action("editor.entity_create") {
            Some(MenuAction::Queue { label, commands }) => {
                assert_eq!(label, "new entity");
                assert_eq!(
                    commands,
                    vec![EditorCommand::CreateEntity {
                        placeholder: None,
                        components: Vec::new()
                    }]
                );
            }
            _ => panic!("the create command must queue the recorded step"),
        }
    }

    /// Returns the row `command_id` gets, wherever it is drawn.
    fn build_row(command_id: &str, menu_view: &MenuView<'_>) -> (String, bool, Option<bool>) {
        let command = menu_view
            .commands
            .iter()
            .find(|command| command.id == command_id)
            .expect("the command is registered");
        let menu_entry =
            build_command_menu_entry(command, menu_view).expect("the command has an action");
        collect_action_states(&[menu_entry]).remove(0)
    }

    /// The gizmo, simulation and debugger commands have controls of their own,
    /// so the bar lists none of them, and the palette can still run each one.
    #[test]
    fn the_viewport_and_simulation_commands_are_in_no_menu_but_keep_their_actions() {
        let commands = commands_fixture();
        let snapshot = snapshot_fixture();
        let selection = EditorSelection::default();
        for command_id in [
            "editor.tool_translate",
            "editor.tool_rotate",
            "editor.tool_scale",
            "editor.tool_space_toggle",
            "editor.tool_snap_toggle",
            "editor.grid_toggle",
            "editor.play_toggle",
            "editor.pause_toggle",
            "editor.step",
            "editor.ui_debugger_toggle",
        ] {
            let command = commands
                .iter()
                .find(|command| command.id == command_id)
                .expect("the command is registered");
            assert!(command.menu_path.is_empty(), "{command_id} has a menu row");
            assert!(
                build_command_action(command, &snapshot, &selection).is_some(),
                "{command_id} has no action"
            );
        }
    }

    /// A row of a command that toggles shows the state it is in.
    #[test]
    fn a_toggle_commands_row_shows_its_state() {
        let commands = commands_fixture();
        let snapshot = snapshot_fixture();
        let selection = EditorSelection::default();
        let mut menu_view = build_menu_view(&snapshot, &selection, &commands);
        // A fresh engine starts on the translate tool.
        assert_eq!(build_row("editor.tool_translate", &menu_view).2, Some(true));
        assert_eq!(build_row("editor.tool_rotate", &menu_view).2, Some(false));
        assert_eq!(
            build_row("editor.grid_toggle", &menu_view).2,
            Some(snapshot.viewport.is_grid_visible())
        );
        assert_eq!(build_row("editor.step", &menu_view).2, None);
        assert_eq!(
            build_row("editor.ui_debugger_toggle", &menu_view).2,
            Some(false)
        );
        menu_view.is_ui_debugger_enabled = true;
        assert_eq!(
            build_row("editor.ui_debugger_toggle", &menu_view).2,
            Some(true)
        );
    }

    #[test]
    fn the_window_menu_lists_every_tab_in_strip_order() {
        let commands = commands_fixture();
        let snapshot = snapshot_fixture();
        let selection = EditorSelection::default();
        let menu_entries = build_menu_entries(
            Menu::Window,
            &build_menu_view(&snapshot, &selection, &commands),
        );
        // The new-view row comes first, then one row per tab in the tab
        // strip's order, then the reset.
        let mut expected_labels: Vec<String> = vec!["New Scene View".to_string()];
        expected_labels.extend(EditorPanel::ALL.iter().map(|tab| tab.title()));
        expected_labels.push("Reset Layout".to_string());
        assert_eq!(collect_action_labels(&menu_entries), expected_labels);
        assert!(matches!(
            menu_entries[0],
            MenuEntry::Action {
                action: MenuAction::NewSceneView,
                ..
            }
        ));
        assert!(matches!(
            menu_entries.last(),
            Some(MenuEntry::Action {
                action: MenuAction::ResetLayout,
                ..
            })
        ));
        for (entry, tab) in menu_entries.iter().skip(1).zip(EditorPanel::ALL.iter()) {
            match entry {
                MenuEntry::Action {
                    action: MenuAction::ActivatePanel(activated),
                    ..
                } => assert_eq!(activated, tab),
                _ => panic!("a window row must activate its tab"),
            }
        }
    }

    /// Returns the rows of the submenu `submenu_label` opens.
    fn find_submenu_entries<'a>(
        menu_entries: &'a [MenuEntry],
        submenu_label: &str,
    ) -> &'a [MenuEntry] {
        menu_entries
            .iter()
            .find_map(|entry| match entry {
                MenuEntry::Submenu { label, entries } if label == submenu_label => {
                    Some(entries.as_slice())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("no submenu {submenu_label}"))
    }

    #[test]
    fn the_file_menus_help_submenu_opens_about_and_the_factory_reset() {
        let commands = commands_fixture();
        let snapshot = snapshot_fixture();
        let selection = EditorSelection::default();
        let menu_entries = build_menu_entries(
            Menu::File,
            &build_menu_view(&snapshot, &selection, &commands),
        );
        let help_entries = find_submenu_entries(&menu_entries, "Help");
        assert_eq!(
            collect_action_labels(help_entries),
            vec!["About Pill Editor", "Reset Factory Settings"]
        );
        assert!(matches!(
            help_entries,
            [
                MenuEntry::Action {
                    action: MenuAction::About,
                    ..
                },
                MenuEntry::Action {
                    action: MenuAction::ResetFactorySettings,
                    ..
                },
            ]
        ));
    }

    /// Commands that share the middle of their paths share one submenu, at any
    /// depth, even with another command registered between them.
    #[test]
    fn commands_with_longer_paths_share_their_submenus() {
        let build_command = |menu_path: &[&str], has_separator_before: bool| CommandView {
            id: format!("test_editor.{}", menu_path.join("_")),
            title: menu_path[menu_path.len() - 1].to_string(),
            menu_path: menu_path
                .iter()
                .map(|segment| segment.to_string())
                .collect(),
            has_separator_before,
            command_owner: "test_editor".to_string(),
            icon: None,
            shortcut: None,
            placements: Vec::new(),
        };
        let commands = [
            build_command(&["Edit", "First"], false),
            build_command(&["Edit", "Tools", "Cut"], true),
            build_command(&["Edit", "Last"], false),
            build_command(&["Edit", "Tools", "More", "Weld"], false),
            build_command(&["Edit", "Tools", "Bend"], true),
        ];
        let snapshot = snapshot_fixture();
        let selection = EditorSelection::default();
        let menu_entries = build_menu_entries(
            Menu::Edit,
            &build_menu_view(&snapshot, &selection, &commands),
        );
        assert_eq!(collect_action_labels(&menu_entries), vec!["First", "Last"]);
        // The command that opens the submenu puts its rule above the submenu.
        assert!(matches!(menu_entries[1], MenuEntry::Separator));
        assert_eq!(menu_entries.len(), 4);
        let tool_entries = find_submenu_entries(&menu_entries, "Tools");
        assert_eq!(collect_action_labels(tool_entries), vec!["Cut", "Bend"]);
        assert_eq!(count_separators(tool_entries), 1);
        assert_eq!(
            collect_action_labels(find_submenu_entries(tool_entries, "More")),
            vec!["Weld"]
        );
    }

    #[test]
    fn every_command_a_drawn_menu_lists_has_an_action() {
        let commands = commands_fixture();
        let snapshot = snapshot_fixture();
        let selection = EditorSelection::default();
        let titles: Vec<&str> = Menu::ALL.iter().map(|menu| menu.title()).collect();
        for command in &commands {
            let Some(menu_title) = command.menu_path.first() else {
                continue;
            };
            if !titles.contains(&menu_title.as_str()) {
                continue;
            }
            assert!(
                build_command_action(command, &snapshot, &selection).is_some(),
                "{} is registered under the {} menu, which the bar draws, but \
                 no action answers it",
                command.id,
                menu_title
            );
        }
    }

    #[test]
    fn no_registered_menu_path_names_a_menu_the_bar_cannot_draw() {
        let titles: Vec<&str> = Menu::ALL.iter().map(|menu| menu.title()).collect();
        for command in commands_fixture() {
            if let Some(menu_title) = command.menu_path.first() {
                assert!(
                    titles.contains(&menu_title.as_str()),
                    "{} names the {} menu, which Menu::ALL does not carry",
                    command.id,
                    menu_title
                );
            }
        }
    }

    #[test]
    fn a_command_without_an_action_draws_no_row_and_runs_nothing() {
        let mut commands = commands_fixture();
        commands.push(CommandView {
            id: "editor.unimplemented".to_string(),
            title: "Unimplemented".to_string(),
            menu_path: vec!["Edit".to_string(), "Unimplemented".to_string()],
            has_separator_before: false,
            command_owner: crate::commands::BUILTIN_COMMAND_OWNER.to_string(),
            icon: None,
            shortcut: None,
            placements: Vec::new(),
        });
        let snapshot = snapshot_fixture();
        let selection = EditorSelection::default();
        let menu_entries = build_menu_entries(
            Menu::Edit,
            &build_menu_view(&snapshot, &selection, &commands),
        );
        assert!(
            !collect_action_labels(&menu_entries)
                .iter()
                .any(|label| label == "Unimplemented"),
            "a command with no action must not draw as a row that does nothing"
        );
        let unknown_command = commands
            .iter()
            .find(|command| command.id == "editor.unimplemented")
            .expect("the fixture pushed it");
        assert_eq!(
            build_command_action(unknown_command, &snapshot, &selection),
            None
        );
    }

    #[test]
    fn a_modules_command_draws_a_row_that_runs_it_in_the_module() {
        let mut commands = commands_fixture();
        commands.push(CommandView {
            id: "test_editor.run".to_string(),
            title: "Run".to_string(),
            menu_path: vec!["Edit".to_string(), "Run".to_string()],
            has_separator_before: false,
            command_owner: "test_editor".to_string(),
            icon: None,
            shortcut: None,
            placements: Vec::new(),
        });
        let snapshot = snapshot_fixture();
        let selection = EditorSelection::default();
        let menu_entries = build_menu_entries(
            Menu::Edit,
            &build_menu_view(&snapshot, &selection, &commands),
        );
        let row = menu_entries
            .iter()
            .find_map(|entry| match entry {
                MenuEntry::Action {
                    label,
                    action,
                    enabled,
                    ..
                } if label == "Run" => Some((action.clone(), *enabled)),
                _ => None,
            })
            .expect("the module's command must draw its row");
        assert!(
            row.1,
            "a module's row is enabled: it is the module's business"
        );
        assert_eq!(
            row.0,
            MenuAction::Invoke(crate::commands::CommandInvocation::without_target(
                "test_editor.run"
            )),
            "the row must reach the module that registered it"
        );
    }

    #[test]
    fn dropping_a_command_from_the_registry_drops_its_row() {
        let kept_commands: Vec<CommandView> = commands_fixture()
            .into_iter()
            .filter(|command| command.id != "editor.undo")
            .collect();
        let snapshot = snapshot_fixture();
        let selection = EditorSelection::default();
        let menu_entries = build_menu_entries(
            Menu::Edit,
            &build_menu_view(&snapshot, &selection, &kept_commands),
        );
        assert!(
            !collect_action_labels(&menu_entries)
                .iter()
                .any(|label| label == "Undo"),
            "the row must follow the registry, not a table in the shell"
        );
    }

    #[test]
    fn a_renamed_command_renames_its_row() {
        let mut commands = commands_fixture();
        let undo_command = commands
            .iter_mut()
            .find(|command| command.id == "editor.undo")
            .expect("the built-ins register undo");
        undo_command.title = "Step Back".to_string();
        let snapshot = snapshot_fixture();
        let selection = EditorSelection::default();
        let menu_entries = build_menu_entries(
            Menu::Edit,
            &build_menu_view(&snapshot, &selection, &commands),
        );
        assert_eq!(collect_action_labels(&menu_entries)[0], "Step Back");
    }

    /// The play control reads what a press does, and queues that: `Play` while
    /// the editor is being edited, `Stop` while a session runs.
    #[test]
    fn the_play_control_follows_the_run_mode() {
        assert_eq!(select_play_title(RunMode::Editing), "Play");
        assert_eq!(select_play_title(RunMode::Playing), "Stop");
        assert_eq!(
            build_play_toggle_command(RunMode::Editing),
            EditorCommand::EnterPlay
        );
        assert_eq!(
            build_play_toggle_command(RunMode::Playing),
            EditorCommand::ExitPlay
        );
        // A session is not an undo step, so neither command records.
        assert!(!EditorCommand::EnterPlay.recordable());
        assert!(!EditorCommand::ExitPlay.recordable());
    }

    /// The play command's row is never greyed out and shows the same label the
    /// toolbar's first button does.
    #[test]
    fn the_play_row_follows_the_run_mode() {
        let commands = commands_fixture();
        let selection = EditorSelection::default();
        let mut snapshot = snapshot_fixture();
        for (run_mode, expected_label) in [(RunMode::Editing, "Play"), (RunMode::Playing, "Stop")] {
            snapshot.run_mode = run_mode;
            let menu_view = build_menu_view(&snapshot, &selection, &commands);
            assert_eq!(
                build_row("editor.play_toggle", &menu_view),
                (expected_label.to_string(), true, None)
            );
        }
    }

    /// Returns a snapshot over a fresh engine, which the entry tests take
    /// views of.
    ///
    /// The engine is put in edit mode first, because that is the mode an
    /// editor's own engine is in: a fresh engine defaults to playing, which is
    /// what a standalone build does.
    fn snapshot_fixture() -> EditorSnapshot {
        let mut engine = pill_engine::Engine::new();
        engine.set_run_mode(RunMode::Editing);
        EditorSnapshot::capture_engine_tiers(&engine, 0)
    }
}
