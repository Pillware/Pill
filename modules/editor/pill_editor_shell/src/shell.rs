//! The shell's UI work: the dock, the tabs and the frame build.
//!
//! # Responsibilities
//!
//! - [`run_frame`]: one egui pass, from the boundary input to the boundary
//!   frame the executable draws, including the scene and game rectangles the
//!   frontend places their child windows at.
//! - The panel bodies ([`entities_panel`], [`systems_panel`],
//!   [`draw_inspector_panel`], [`draw_assets_panel`], [`draw_editor_settings_panel`],
//!   all `#[pill_hot_fn]` so a body edit patches live). The scene and game
//!   panels draw no body: they stay holes so the child windows under the
//!   overlay show through.
//! - The module's declarations: one `pub mod` per module directly under
//!   `shell/`, and the re-exports a patch crate reaches those items through.
//!
//! # Design
//!
//! The dock is the session's `egui_dock` state, so a layout edit changes a
//! resource that survives into the next generation. Nothing here stores
//! anything in egui's `Context` (the reload-safety contract `pill_editor_core`
//! documents); the tabs read the snapshot and write the shared selection.
//!
//! # Patchability
//!
//! A patch crate holds one function body and reaches this module only through
//! the crate root's re-export. Every item an edited body can name is therefore
//! `pub` here, and every module is too, because the build script's function
//! inventory names each addressable function by its module path. A body that
//! names a private item fails to compile as a patch, and the host reloads
//! instead.
//!
//! Every panel's tests sit beside the code they test, in an inline
//! `#[cfg(test)] mod tests` at the bottom of its file; the egui pass helpers
//! they share live in the `test_support` module.
//!
//! The same rule decides which methods can be patched: the scanner refuses an
//! `impl` header containing `<` or `where`, so a method in
//! `impl TabViewer for EditorPanelViewer<'_>` is never addressable and no body
//! inside it can be patched. Such a method forwards to a `#[pill_hot_fn] pub fn`
//! beside the impl, and the body lives there.

// External crates
use pill_core::telemetry::telemetry_target;

// Current crate
use pill_editor_shell::shell::prelude::*;

/// The shared names every shell module globs.
pub mod prelude;

/// The [`pass`] module: the frame pass's before and after.
pub mod pass;

pub use pass::*;

/// The [`common`] module: the building blocks every surface draws with.
pub mod common;

pub use common::*;

/// The [`chrome`] module: what every dock panel shares.
pub mod chrome;

pub use chrome::*;

/// The [`window`] module: the editor window's own frame.
pub mod window;

pub use window::*;

/// The [`dialogs`] module: the editor's modal dialogs.
pub mod dialogs;

pub use dialogs::*;

/// The [`scene`] module: what the shell draws over the scene and game viewports.
pub mod scene;

pub use scene::*;

/// The [`panels`] module: the dock panels.
pub mod panels;

pub use panels::assets::*;
pub use panels::console_panel::draw_console_panel;
pub use panels::editor_settings_panel::draw_editor_settings_panel;
pub use panels::editor_settings_panel::gizmo_mode_label;
pub use panels::editor_settings_panel::gizmo_space_label;
pub use panels::entities_panel::draw_entity_row;
pub use panels::entities_panel::draw_entity_row_icon;
pub use panels::entities_panel::entities_panel;
pub use panels::entities_panel::entity_menu_items;
pub use panels::entities_panel::entity_row_icons;
pub use panels::entities_panel::remember_entity_row_icons;
pub use panels::entities_panel::remember_hierarchy_row_rect;
pub use panels::entities_panel::DraggedEntity;
pub use panels::entities_panel::EntitiesPanelSession;
pub use panels::inspector::*;
pub use panels::problems_panel::draw_problems_panel;
pub use panels::project_settings_panel::draw_project_settings_panel;
pub use panels::statistics_panel::draw_statistics_panel;
pub use panels::systems_panel::systems_panel;
pub use panels::widgets_gallery_panel::draw_widgets_gallery_panel;

/// The [`ui_debugger`] module: the editor UI debugger's overlay, panel and pin log.
pub mod ui_debugger;

pub use ui_debugger::*;

/// The [`module_panels`] module: the panels modules register and their windows.
pub mod module_panels;

pub use module_panels::*;

// =============================================================================
// Types
// =============================================================================

/// Draws the dock's tabs; the tab bodies come from the tab functions.
///
/// The type and every field are public because a hot patch for [`run_frame`]
/// is compiled as its own crate, and the generated source builds this value
/// through the package path. The rule is the crate header's: everything a hot
/// function's body names must be reachable from outside.
pub struct EditorPanelViewer<'a> {
    /// The front tab of every dock group but the focused one. Their icons
    /// draw in the muted colour.
    pub unfocused_front_tabs: Vec<EditorPanel>,
    /// The engine data the tabs read.
    pub snapshot: &'a EditorSnapshot,
    /// The shared selection the tabs read and write.
    pub selection: &'a mut EditorSelection,
    /// The editor UI debugger's session state: its shortcut, its tab, the
    /// picker and the overlay read and write it.
    pub ui_debugger: &'a mut EditorUiDebugger,
    /// The asset dialog that is open, if one is; the Assets tab and the
    /// dialog window both read and write it.
    pub asset_dialog: &'a mut Option<AssetDialog>,
    /// The queue the tabs' actions push their recorded batches into.
    pub pending_editor_commands: &'a mut PendingEditorCommands,
    /// The viewport toolbars' session state: the open popup per scene view and
    /// the rectangles the log already reported.
    pub viewport_toolbar: &'a mut ViewportToolbarSession,
    /// The viewport navigation gizmos' session state: the rectangles their log
    /// already reported.
    pub navigation: &'a mut NavigationSession,
    /// Which collapsible sections the panels have folded, by section key.
    pub sections: &'a mut section::SectionSession,
    /// The Inspector's collapsed sections and its logged geometry.
    pub inspector: &'a mut InspectorSession,
    /// The reveal in progress: the Assets and Entities tabs scroll the item a
    /// focus request names into view and outline it.
    pub reveal: &'a mut RevealSession,
    /// The widgets gallery's live values and its logged cell placements.
    pub widgets_gallery: &'a mut WidgetsGallerySession,
    /// The Assets tab's project browser: the folder its grid lists, the
    /// tree's open folders and the tile size.
    pub browser: &'a mut ProjectBrowser,
    /// The scene viewports' body rectangles this pass, in logical points, one
    /// slot per view index. The frontend places each viewport's child window
    /// at its slot. The list is sized from the dock before the pass, so a view
    /// the person just added already has a slot.
    pub scene_rects: Vec<Option<ShellRect>>,
    /// The game viewport's body rectangle this pass, in logical points; the
    /// frontend places the primary surface's child window at it.
    pub game_rect: Option<ShellRect>,
    /// The regions drawn over the viewport this pass, in logical points; a
    /// click inside one belongs to the UI, not to a scene pick. The overlay
    /// chips, the menus, the toasts and the dialogs all add their rectangles
    /// here.
    pub overlay_regions: Vec<ShellRect>,
    /// The badge the pointer is over this pass, when it is over one: the
    /// renderer draws the marks, so the state reaches it through the frame.
    pub hot_badge: Option<pill_engine::Entity>,
    /// The badge being pressed this pass, when one is.
    pub pressed_badge: Option<pill_engine::Entity>,
    /// The editor's smoothed frame rate, for the scene's counter.
    pub frames_per_second: f32,
    /// What the pass could not do while the dock and its tabs were borrowed:
    /// pop a tab out, re-dock one, close one, open a new scene view, hand a
    /// dragged tile to the OS, or quit. Each request is written where it is
    /// raised and applied by `settle_pass` after the pass.
    pub deferred_frame_requests: &'a mut FrameRequests,
    /// The Console tab's filters; the executable applies them
    /// to the history on its next frame.
    pub console_filters: &'a mut ConsoleFilterSettings,
    /// The Console tab's session state: row wrapping, the line selection and
    /// a pending clear.
    pub console_session: &'a mut ConsoleSession,
    /// The requests this pass raises for the executable: the Problems row a
    /// click asked to open, the menu's undo and redo steps, and the dock tab it
    /// asked to show. `settle_pass` moves the value onto the frame the
    /// executable drains.
    pub shell_requests: &'a mut ShellRequests,
    /// The timings the Statistics tab reads: the shell writes
    /// them around each tab body, the tab only formats them.
    pub statistics_session: &'a mut StatisticsSession,
    /// The panels the loaded modules registered: a module
    /// tab's title, body and liveness all come from here.
    pub panels: &'a PanelRegistry,
    /// Every module panel's build time, written around each panel body and
    /// read by the tab's badge and by the budget toast.
    pub panel_budget: &'a mut PanelBudget,
    /// The commands the module panels asked for this pass, applied by the
    /// executable at the frame boundary.
    pub panel_commands: &'a mut Vec<PanelCommand>,
    /// The world's entities, as module panels see them.
    pub panel_entities: &'a [PanelEntityRow],
    /// The selected entity's components, as module panels see them.
    pub panel_detail: Option<&'a PanelEntityDetail>,
    /// The answer a modal window took, read during the following pass. It is
    /// owned here so the viewer never borrows the panel-window state that the
    /// settle stage clears.
    pub panel_answer: Option<pill_editor_core::panels::PanelAnswer>,
    /// The windows the panels asked to open or close this pass, with the slot
    /// that asked: applied after the dock, before the windows draw.
    pub panel_window_requests: &'a mut Vec<(u16, PanelCommand)>,
    /// The slot a scripted window request named, and the window id it wants
    /// that panel to open.
    pub pending_panel_window: Option<(u16, &'a str)>,
    /// Whether the pending window's panel drew this pass, so the request is
    /// spent.
    pub pending_panel_window_used: bool,
    /// The shell's side of the OS clipboard: the request
    /// the executable carries out, and the text it read back.
    pub clipboard: &'a mut pill_editor_core::clipboard::EditorClipboard,
    /// The asset tiles' previews: the textures to draw and the tiles this pass
    /// drew, so the executable asks only for what is on screen.
    pub previews: &'a mut pill_editor_core::session::PreviewStates,
    /// The entity badges the executable projected into this frame's scene
    /// views.
    pub badges: &'a [ShellBadge],
    /// The marquee the executable is holding open over a scene viewport, when
    /// it is.
    pub marquee: Option<ShellMarquee>,
    /// The value a gizmo drag is showing beside its handles, when a drag runs.
    pub gizmo_label: Option<&'a ShellGizmoLabel>,
    /// The hint the Game view shows while the game holds the input.
    pub game_capture: Option<&'a ShellGameCapture>,
    /// The states the modules published for their commands.
    pub command_states: &'a CommandStates,
    /// The draw functions the modules registered for a free-form place.
    pub command_draws: &'a CommandDraws,
}

// The dock's tab methods, forwarded to the free functions below.
//
// The patch scanner refuses an `impl` header that contains `<` or `where`, and
// this trait impl's receiver has a lifetime. So no body in this block can be
// addressed, and an edit to one reloads the shell. Each method that has a body
// worth patching is therefore one call to the `#[pill_hot_fn]` function below
// it, which a patch crate can compile.
impl TabViewer for EditorPanelViewer<'_> {
    type Tab = EditorPanel;

    /// The dock needs one stable id per tab to key its widgets on.
    fn id(&mut self, tab: &mut Self::Tab) -> egui::Id {
        egui::Id::new(("pill_editor_shell.panel", *tab))
    }

    /// The tab's title in the dock; the work happens in [`panel_title`].
    fn title(&mut self, tab: &mut Self::Tab) -> egui::WidgetText {
        panel_title(self, *tab)
    }

    /// The tab's body; the work happens in [`panel_body`].
    fn ui(&mut self, ui: &mut egui::Ui, tab: &mut Self::Tab) {
        panel_body(self, ui, *tab);
    }

    /// The dock tab's menu content. After it, the dock adds its own Eject
    /// (into a window) row; a floating window's tab gets a Redock row here,
    /// which brings the surface's tabs back into the dock.
    fn context_menu(&mut self, ui: &mut egui::Ui, tab: &mut Self::Tab, path: NodePath) {
        draw_panel_context_menu(self, ui, *tab, path);
    }

    /// The tab button hook. A right-click that opens the tab menu is logged
    /// here, once per click: the menu content itself runs every frame it is
    /// open.
    fn on_tab_button(&mut self, tab: &mut Self::Tab, response: &egui::Response) {
        handle_panel_button_click(self, *tab, response);
    }

    /// The scene and game tabs keep their bodies transparent: the scene and
    /// game child windows show through them from under the overlay.
    fn clear_background(&self, tab: &Self::Tab) -> bool {
        !matches!(tab, EditorPanel::Scene(_) | EditorPanel::Game)
    }

    /// The scene and game tabs' bodies are viewports; they never scroll. Every
    /// other tab scrolls vertically only: it is laid out to the tab's width,
    /// squashing its fields and shortening its text rather than growing past
    /// the right edge.
    fn scroll_bars(&self, tab: &Self::Tab) -> [bool; 2] {
        match tab {
            EditorPanel::Scene(_) | EditorPanel::Game => [false, false],
            _ => [false, true],
        }
    }
}

// =============================================================================
// Free Functions
// =============================================================================

// Every argument is another part of the editor state the pass reads or writes.
// Grouping them would mean building a new struct on every frame.
/// Runs one shell frame. The boundary input becomes egui input, the dock and
/// its tabs draw, and the result becomes the frame the executable draws. The
/// asset dialog, the menus, the toasts and the command palette are drawn over
/// the dock.
#[allow(clippy::too_many_arguments)]
pub fn run_frame(
    shell_state: &mut EditorShellState,
    shell_input: &EditorShellInput,
    frame: &mut EditorShellFrame,
    snapshot: &EditorSnapshot,
    selection: &mut EditorSelection,
    pending_editor_commands: &mut PendingEditorCommands,
    notices: &EditorNotices,
    panels: &PanelRegistry,
    panel_commands: &mut Vec<PanelCommand>,
    clipboard: &mut pill_editor_core::clipboard::EditorClipboard,
    popout_inputs: &pill_editor_core::boundary::EguiPopoutInputs,
    command_states: &CommandStates,
    command_draws: &CommandDraws,
) {
    shell_state.frame_index = shell_state.frame_index.wrapping_add(1);
    let frame_index = shell_state.frame_index;
    // The executable merges the theme's layers and publishes the result on the
    // snapshot. Whenever the generation number changes, the shell copies the
    // theme, lets `adjust_editor_theme` change it, and installs it on the main
    // context and on every popped-out one, so an edit to an editor setting or to
    // the project restyles the editor without a restart. The executable also
    // raises the generation after every patch and reload, so an edit to the
    // hook's body restyles it too.
    if shell_state.applied_theme_generation != snapshot.theme_generation {
        shell_state.applied_theme_generation = snapshot.theme_generation;
        let mut adjusted_theme = snapshot.theme.clone();
        pill_editor_shell::shell::adjust_editor_theme(&mut adjusted_theme);
        pill_editor_core::style::apply_theme(
            &shell_state.egui_context,
            &adjusted_theme,
            &snapshot.theme_layers,
            snapshot.theme_generation,
            &snapshot.theme_fonts,
        );
        for context in shell_state.popout_contexts.values() {
            pill_editor_core::style::apply_theme(
                context,
                &adjusted_theme,
                &snapshot.theme_layers,
                snapshot.theme_generation,
                &snapshot.theme_fonts,
            );
        }
    }
    // The saved layout names module panel slots from the run that wrote the
    // layout file. Once per session, the dock maps each saved id to the slot
    // that id has in today's registry, so a shell reload never undoes a dock
    // the user arranged.
    if !shell_state.panels_remapped {
        let ids: Vec<String> = panels
            .registrations()
            .iter()
            .map(|entry| entry.id.clone())
            .collect();
        shell_state.dock.remap_panel_slots(&ids);
        shell_state.panels_remapped = true;
    }
    // The host's notices become toasts before the dock draws, so a reload that
    // happened this frame is on screen in this frame.
    push_notices(shell_state, notices);
    // The row heartbeat. The editor suite reads this line to prove the shell
    // sees the project's data, that the frame counter survives a reload or a
    // patch (which shows the session resource did too), and which entity the
    // snapshot's detail describes. It logs at debug, so a run sees it only
    // when `engine::editor` is at debug, as the suite projects set it.
    // Besides its cadence it logs on the frame its values change: a wait on a
    // selection, a pause or a component count then resolves in one frame,
    // not at the next cadence line, which a software renderer puts minutes away.
    let rows_values = pill_editor_core::session::RowsHeartbeatValues {
        entities: snapshot.entities.len(),
        systems: snapshot.systems.len(),
        paused: snapshot.paused,
        detail_entity: snapshot
            .primary_entity_detail
            .as_ref()
            .map(|detail| detail.entity),
        detail_components: snapshot
            .primary_entity_detail
            .as_ref()
            .map_or(0, |detail| detail.components.len()),
    };
    let rows_changed = shell_state.rows_heartbeat_logged != Some(rows_values);
    if frame_index.is_multiple_of(212) || rows_changed {
        let detail_entity = rows_values
            .detail_entity
            .map_or_else(|| "-".to_string(), |entity| entity.to_string());
        pill_core::debug!(
            target: telemetry_target::EDITOR,
            frames = frame_index,
            entities = rows_values.entities,
            systems = rows_values.systems,
            paused = rows_values.paused,
            detail = detail_entity.as_str(),
            detail_components = rows_values.detail_components,
            "egui shell rows"
        );
        shell_state.rows_heartbeat_logged = Some(rows_values);
    }
    // The first frame of a shell generation claims every egui context the
    // session holds, the main one and each popped-out window's. Anything the
    // previous generation left in their temporary data would be a dangling
    // read once this one draws (claim.rs explains why). This runs before
    // anything borrows the dock or the popout map.
    claim_shell_context(shell_state);
    // How long this shell update took in microseconds, from input conversion
    // through the dock and its tabs to the finished frame. The shell
    // benchmark takes its UI-redraw case from this number. Drawing on the GPU
    // happens outside it, because presenting is limited by vsync.
    let ui_started_at = pill_core::platform::Instant::now();
    let held_modifiers = shell_state.egui_context.input(|input| input.modifiers);
    let raw_input = pill_editor_core::input::build_raw_input(shell_input, held_modifiers);
    // The context is a cheap clone of a refcounted handle. The dock and the
    // asset dialog are separate fields, so they are borrowed apart: the dock's
    // layout borrow and the dialog's state borrow can then exist at the same
    // time.
    let egui_context = shell_state.egui_context.clone();
    // What the module panels read this pass. The rows are copied only when a
    // panel is registered, so an editor with no module panels pays nothing for
    // them. The panels see this frame's rate, the same number the scene chips
    // show.
    let mut panel_feed = build_panel_feed(snapshot, panels);
    panel_feed.frames_per_second = shell_input.frames_per_second;
    // The window a scripted `panel window` line asked for. The panel itself
    // decides what the id means. The request stays set until that panel draws,
    // so a frame where its tab is not on screen does not drop it.
    let pending_panel_window = shell_state.pending_panel_window.clone();
    let panel_answer = shell_state
        .panel_windows
        .answer
        .as_ref()
        .map(pill_editor_core::panels::PanelAnswer::from);
    // The play session's tab focus, decided before the dock draws. Entering
    // Play remembers the tab that was in front and brings the Game view
    // forward, so the person sees what the session shows; Stop puts that tab
    // back. The editor setting `editor.focus_game_on_play` can turn the
    // focus off, and then nothing moves.
    if shell_state.last_run_mode != Some(snapshot.run_mode) {
        let entering_play = snapshot.run_mode == pill_engine::RunMode::Playing;
        shell_state.last_run_mode = Some(snapshot.run_mode);
        if entering_play {
            if snapshot.focus_game_on_play {
                let front_tab = shell_state
                    .dock
                    .state()
                    .iter_leaves()
                    .find_map(|(_path, leaf)| leaf.tabs.get(leaf.active.0).copied());
                shell_state.panel_before_play = front_tab.filter(|tab| *tab != EditorPanel::Game);
                shell_state.requests.pending_panel = Some(EditorPanel::Game);
                pill_core::debug!(
                    target: telemetry_target::EDITOR,
                    panel = "game",
                    "play focused the game panel"
                );
            }
        } else if let Some(tab) = shell_state.panel_before_play.take() {
            shell_state.requests.pending_panel = Some(tab);
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                panel = tab.wire_name(),
                "play restored the panel"
            );
        }
    }
    // What the pass could not do while the dock and its tabs were borrowed.
    // Each tab and menu writes its request into this value where it is raised,
    // and `settle_pass` applies it after the pass.
    let mut deferred_frame_requests = pill_editor_shell::shell::FrameRequests::default();
    let mut panel_window_requests: Vec<(u16, PanelCommand)> = Vec::new();
    let EditorShellState {
        dock,
        asset_dialog,
        viewport_toolbar,
        navigation,
        section_session: sections,
        browser,
        menubar,
        inspector,
        toast_session: toasts,
        palette_state: palette,
        console_filters,
        console_session,
        requests: shell_requests,
        statistics_session: stats,
        panel_budget,
        panel_windows: windows,
        pending_panel_window: window_ping,
        popout_contexts,
        previews,
        ui_debugger,
        reveal,
        widgets_gallery,
        ..
    } = shell_state;
    // The grid reports what it drew, so the executable asks for previews of
    // what is on screen only.
    previews.begin_pass();
    // The rows record their rectangles either way - the shell's own tests read
    // them - but only a scripted run asks for them in the log.
    inspector.should_log_rects = shell_input.is_scripted_run;
    // Named through the package path rather than as a file-local item: a hot
    // patch compiles this body in a crate of its own, where only the package's
    // public items exist (the crate header has the details).
    let mut viewer = pill_editor_shell::shell::EditorPanelViewer {
        unfocused_front_tabs:
            pill_editor_core::layout::ensure_focus_and_collect_unfocused_front_tabs(
                dock.state_mut(),
            ),
        snapshot,
        selection,
        ui_debugger,
        asset_dialog,
        pending_editor_commands,
        viewport_toolbar,
        navigation,
        sections,
        browser,
        inspector,
        reveal,
        widgets_gallery,
        scene_rects: vec![None; dock.scene_view_count()],
        game_rect: None,
        overlay_regions: Vec::new(),
        hot_badge: None,
        pressed_badge: None,
        frames_per_second: shell_input.frames_per_second,
        console_filters,
        console_session,
        shell_requests,
        statistics_session: stats,
        panels,
        panel_budget,
        panel_commands,
        panel_entities: panel_feed.entities.as_slice(),
        panel_detail: panel_feed.detail.as_ref(),
        panel_answer,
        panel_window_requests: &mut panel_window_requests,
        pending_panel_window: pending_panel_window
            .as_ref()
            .map(|(slot, window)| (*slot, window.as_str())),
        pending_panel_window_used: false,
        clipboard,
        deferred_frame_requests: &mut deferred_frame_requests,
        previews,
        badges: &shell_input.badges,
        marquee: shell_input.marquee,
        gizmo_label: shell_input.gizmo_label.as_ref(),
        game_capture: shell_input.game_capture.as_ref(),
        command_states,
        command_draws,
    };
    // The debugger records what the helpers draw from here to the end of the
    // settle stage, pop-out passes included. While it is off the recording
    // calls return at their first check.
    begin_pass(viewer.ui_debugger);
    // egui's own hover callstack, only in the opt-in callstack build: the
    // check compiles away in every other build.
    if pill_editor_shell::shell::prelude::CALLSTACK_AVAILABLE {
        pill_editor_shell::shell::sync_ui_debugger_hover_callstack(
            &egui_context,
            viewer.ui_debugger.picking,
        );
    }
    // The whole egui pass - layout, widgets and the dock - as one Tracy zone.
    // It closes before the settle stage below, so the span is the pass itself.
    let egui_output = {
        let _zone = pill_core::profile_scope!("egui pass");
        egui_context.run_ui(raw_input, |ui| {
            // Drop the row and badge caches to what the previous frame drew.
            // The tabs and badges a pass draws are the entries these caches
            // keep for that frame, so a row that left the list stops
            // occupying the session.
            viewer.inspector.begin_geometry_pass();
            // The menu strip comes first, so the dock and every viewport rectangle
            // it reports start below it.
            draw_menu_bar(ui, menubar, &mut viewer);
            // The window has no system frame, so the strip is also its title
            // bar: the window buttons and the drag zones sit over it. A
            // frontend whose window somebody else owns draws neither.
            if shell_input.has_caption {
                draw_caption_bar(ui.ctx(), menubar, shell_input, &mut viewer);
            }
            // Tab bars carry the tabs only: no close button, no collapse
            // chevron and no panel-level close-all button. A tab therefore
            // closes from its context menu's Close row or a middle click, and a
            // panel closes exactly when its last tab closes. Turning
            // `show_close_buttons(true)` back on would bring the dock's close
            // controls back, including a Close row in the tab menu that the
            // shell already draws itself.
            DockArea::new(dock.state_mut())
                .style(pill_editor_shell::shell::build_dock_style(
                    ui.ctx().global_style().as_ref(),
                    &style::palette(),
                ))
                .show_close_buttons(false)
                .show_leaf_collapse_buttons(false)
                .show_leaf_close_all_buttons(false)
                .show_inside(ui, &mut viewer);
            // The create/rename dialog floats over the dock while it is open.
            pill_editor_shell::shell::draw_asset_dialog_window(
                ui.ctx(),
                viewer.asset_dialog,
                viewer.pending_editor_commands,
                viewer.snapshot,
                &mut viewer.overlay_regions,
            );
            pill_editor_shell::shell::draw_scene_recovery_prompt(
                ui.ctx(),
                viewer.snapshot,
                viewer.pending_editor_commands,
            );
            pill_editor_shell::shell::draw_scene_file_prompt(
                ui.ctx(),
                viewer.snapshot,
                viewer.pending_editor_commands,
            );
            pill_editor_shell::shell::draw_about_window(
                ui.ctx(),
                &mut menubar.about_open,
                &mut viewer.overlay_regions,
            );
            pill_editor_shell::shell::draw_factory_reset_prompt(
                ui.ctx(),
                &mut menubar.is_factory_reset_prompt_open,
                viewer.shell_requests,
            );
            // The toast stack floats over the dock and every viewport it covers,
            // so its rows join the frame's overlay regions.
            pill_editor_shell::shell::draw_toasts(toasts, ui.ctx(), &mut viewer.overlay_regions);
            // The command palette draws after the other floating windows so it
            // sits above them: it is driven from the keyboard, not from the
            // pointer.
            pill_editor_shell::shell::draw_palette_window(ui.ctx(), palette, menubar, &mut viewer);
            // The windows the module panels asked for, applied before the windows
            // pass draws them, so one opened this frame is on screen this frame.
            for (slot, request) in viewer.panel_window_requests.drain(..) {
                let source = panels
                    .get(slot)
                    .map(|entry| entry.source.clone())
                    .unwrap_or_default();
                match request {
                    PanelCommand::OpenWindow(request) => {
                        pill_core::debug!(
                            target: telemetry_target::EDITOR,
                            slot,
                            window = request.id.as_str(),
                            modal = request.modal,
                            "panel window opened"
                        );
                        windows.open(&source, slot, &request)
                    }
                    PanelCommand::CloseWindow(id) => {
                        pill_core::debug!(
                            target: telemetry_target::EDITOR,
                            slot,
                            window = id.as_str(),
                            "panel window closed"
                        );
                        windows.close(&source, &id)
                    }
                    _ => {}
                }
            }
            pill_editor_shell::shell::draw_panel_windows(
                ui.ctx(),
                windows,
                panels,
                &mut *viewer.panel_budget,
                &panel_feed,
                &mut *viewer.panel_commands,
                &mut viewer.overlay_regions,
            );
            // The window's own edge: a drag there resizes it. It draws after
            // the window's contents so the bands sit above everything they
            // draw.
            if shell_input.has_caption {
                register_caption_edges(ui.ctx(), shell_input, &mut viewer);
            }
            // The debugger's picker and its overlay come after every other
            // surface, so the blocker stands above pop-ups and the overlay
            // above the blocker.
            pill_editor_shell::shell::draw_ui_debugger_blocker(
                ui,
                viewer.ui_debugger,
                viewer.shell_requests,
                &mut viewer.overlay_regions,
                0,
            );
            pill_editor_shell::shell::paint_ui_debugger_overlay(ui, viewer.ui_debugger, 0);
        })
    };
    let mut shell_frame = build_shell_frame(&egui_context, egui_output);
    shell_frame.scene_rects = std::mem::take(&mut viewer.scene_rects);
    shell_frame.game_rect = viewer.game_rect.take();
    shell_frame.overlay_regions = std::mem::take(&mut viewer.overlay_regions);
    shell_frame.hot_badge = viewer.hot_badge;
    shell_frame.pressed_badge = viewer.pressed_badge;
    // The pass's deferred requests live in `viewer.deferred_frame_requests`.
    // Each tab and menu wrote its request where it was raised, and the
    // settle stage applies them in the order the pass needs (its module docs
    // say why each request sits where it does). Passing the viewer whole lets
    // the stage read the requests without a second argument.
    //
    // A pass can replace a frame the executable never drew: a reload runs a
    // pass while the previous frame is still queued. epaint panics when a
    // texture update is dropped unapplied, so the queued frame's updates go
    // before the assignment drops it.
    frame.discard_unapplied_textures();
    *frame = pill_editor_shell::shell::settle_pass(
        dock,
        popout_contexts,
        popout_inputs,
        windows,
        window_ping,
        toasts,
        panels,
        &mut viewer,
        shell_frame,
    );
    end_pass(viewer.ui_debugger);
    let ui_micros = ui_started_at.elapsed().as_micros() as u64;
    // The Statistics tab's Frame section reads this: the time this frame's
    // pass took, folded into its running average. It is recorded before the
    // frame's own log line below.
    stats.record_shell(ui_micros);
    stats.frames_per_second = shell_input.frames_per_second;
    // The periodic heartbeat: every 210 frames, and any update slower than
    // `SLOW_UPDATE_MICROS`, the pass time is logged at debug.
    if frame_index.is_multiple_of(210) || ui_micros >= SLOW_UPDATE_MICROS {
        pill_core::debug!(
            target: telemetry_target::EDITOR,
            frames = frame_index,
            ui_us = ui_micros,
            "egui frame"
        );
    }
}

/// Runs one egui pass for each popped-out tab.
///
/// Every popped-out window has its own context, so it draws on its own, after
/// the dock pass in the main window. The data and the viewer code are the same;
/// the widget state and the input record are the window's own. The tab body is
/// the same `TabViewer::ui` implementation the dock calls, which is what keeps
/// a tab looking and behaving the same in a window and in the dock.
///
/// `dock.popouts()` holds the tabs that are *not* in the dock tree, so nothing
/// is drawn twice. The viewer's viewport rectangles are reset for each pass: a
/// popped-out Scene tab reports its rectangle in its own window's coordinates,
/// and the frontend places that view's surface there.
pub fn run_popout_passes(
    dock: &mut pill_editor_core::layout::EditorDock,
    popout_contexts: &mut std::collections::BTreeMap<EditorPanel, egui::Context>,
    popout_inputs: &pill_editor_core::boundary::EguiPopoutInputs,
    viewer: &mut EditorPanelViewer<'_>,
) -> Vec<pill_editor_core::boundary::PopoutFrame> {
    let mut frames = Vec::new();
    // Redock requests are applied after the loop: the dock cannot be borrowed
    // mutably while it is read for each pass's tab list.
    let mut redock_tabs = Vec::new();
    for (popout_index, tab) in dock.popouts().to_vec().into_iter().enumerate() {
        let view_index = popout_index as u64 + 1;
        let panel_name = tab.wire_name();
        let egui_context = popout_contexts
            .entry(tab)
            .or_insert_with(|| {
                let egui_context = egui::Context::default();
                pill_editor_core::style::apply_current_theme(&egui_context);
                egui_context
            })
            .clone();
        let shell_input = popout_inputs.read_panel_input(&panel_name);
        let held_modifiers = egui_context.input(|input| input.modifiers);
        let raw_input = pill_editor_core::input::build_raw_input(&shell_input, held_modifiers);
        viewer.scene_rects = vec![None; dock.scene_view_count()];
        pill_editor_shell::shell::prelude::set_pass_view(view_index);
        let egui_output = egui_context.run_ui(raw_input, |ui| {
            // The window has no dock around it, so it draws the frame the dock
            // would give the tab, and the Redock button.
            let title = build_panel_title(panel_icon(tab), &tab.title(), None);
            let has_background = viewer.clear_background(&tab);
            let scroll_directions = viewer.scroll_bars(&tab);
            let redock_clicked = pill_editor_shell::shell::draw_popout_frame(
                ui,
                title,
                has_background,
                scroll_directions,
                &mut |ui| panel_body(viewer, ui, tab),
            );
            if redock_clicked {
                redock_tabs.push(tab);
            }
            pill_editor_shell::shell::draw_ui_debugger_blocker(
                ui,
                viewer.ui_debugger,
                viewer.shell_requests,
                &mut viewer.overlay_regions,
                view_index,
            );
            pill_editor_shell::shell::paint_ui_debugger_overlay(ui, viewer.ui_debugger, view_index);
        });
        pill_editor_shell::shell::prelude::set_pass_view(0);
        let mut frame = pill_editor_core::boundary::build_shell_frame(&egui_context, egui_output);
        if redock_tabs.contains(&tab) {
            // Its window closes the moment the dock stops listing it, so no
            // frame is kept. Its texture updates are never applied, and epaint
            // panics when a delta is dropped unapplied.
            frame.discard_unapplied_textures();
            continue;
        }
        frame.scene_rects = std::mem::take(&mut viewer.scene_rects);
        frame.overlay_regions = std::mem::take(&mut viewer.overlay_regions);
        frames.push(pill_editor_core::boundary::PopoutFrame {
            panel_name,
            title: format!("Pill Editor - {}", tab.title()),
            frame: Box::new(frame),
        });
    }
    for tab in redock_tabs {
        if dock.redock(tab) {
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                panel = tab.wire_name().as_str(),
                "popout returned"
            );
        }
    }
    frames
}

/// What module panels read this pass.
///
/// The rows are copied only when a panel is registered: they duplicate what
/// the tabs already read, and an editor with no module panels should not pay
/// for them.
pub fn build_panel_feed(snapshot: &EditorSnapshot, panels: &PanelRegistry) -> PanelFeed {
    let mut panel_feed = PanelFeed {
        entities: Vec::new(),
        detail: None,
        frames_per_second: 0.0,
    };
    if panels.is_empty() {
        return panel_feed;
    }
    panel_feed.entities = snapshot
        .entities
        .iter()
        .map(|entry| PanelEntityRow {
            entity: entry.entity,
            display_label: entry.display_label.clone(),
            archetype_label: entry.archetype_label.clone(),
        })
        .collect();
    panel_feed.detail = snapshot
        .primary_entity_detail
        .as_ref()
        .map(|detail| PanelEntityDetail {
            entity: detail.entity,
            components: detail
                .components
                .iter()
                .map(|component| PanelComponentValues {
                    type_name: component.type_name.clone(),
                    fields: component
                        .fields
                        .iter()
                        .zip(component.field_values.iter())
                        .map(|(field, value)| PanelFieldValue {
                            name: field.name.to_string(),
                            value_text: inspector::format_field_value_text(value),
                        })
                        .collect(),
                })
                .collect(),
        });
    panel_feed
}

/// Returns one tab's dock title.
///
/// A module panel's title comes from the registry, so it changes when the
/// module unloads. A panel that went over its frame budget gets a `(slow)` mark
/// that no other tab carries. Every scene view's tab reads `Scene`, without
/// its number.
#[pill_hot_fn]
pub fn panel_title(viewer: &mut EditorPanelViewer<'_>, tab: EditorPanel) -> egui::WidgetText {
    // The front tab of a group without the focus keeps a readable label and a
    // muted icon. Every other tab's icon follows its label.
    let icon_color = viewer
        .unfocused_front_tabs
        .contains(&tab)
        .then(style::text_muted);
    if let Some(slot) = tab.module_slot() {
        let title = viewer.panels.format_panel_title(slot);
        let label = if viewer.panel_budget.is_slow(slot) {
            format!("{} (slow)", title)
        } else {
            title
        };
        return build_panel_title(panel_icon(tab), &label, icon_color);
    }
    // Every scene view's tab reads the same plain word. The numbered title
    // stays for the places that list the views side by side - the Window
    // menu, the Statistics rows and a popped-out view's window title - where
    // the number is what tells them apart.
    let tab_text = match tab {
        EditorPanel::Scene(_) => EditorPanel::Scene(0).title(),
        _ => tab.title(),
    };
    build_panel_title(panel_icon(tab), &tab_text, icon_color)
}

/// Builds a dock tab's title: `icon`, `editor.panel_title.icon_gap`, then
/// `title_text`, with `editor.panel_title.side_padding` on both sides. The
/// letters are `editor.panel_title.text_size_decrease` points smaller than the
/// theme's `button` size (the style the dock lays its titles out in), and the
/// icon is `editor.panel_title.icon_size_increase` points larger than the
/// letters. The letters keep the tab's own text colour, and the icon does too
/// while there is no `icon_color`.
pub fn build_panel_title(
    icon: icons::Icon,
    title_text: &str,
    icon_color: Option<egui::Color32>,
) -> egui::WidgetText {
    let panel_title_metrics = style::editor_tokens().panel_title;
    let button_size =
        style::read_text_style_size("button").unwrap_or(panel_title_metrics.fallback_size);
    icons::build_icon_label_layout(
        icon,
        title_text,
        button_size - panel_title_metrics.text_size_decrease,
        panel_title_metrics.icon_size_increase,
        panel_title_metrics.icon_gap,
        panel_title_metrics.side_padding,
        icon_color,
    )
    .into()
}

/// Draws one active tab's body and records how long it took.
///
/// Every tab is timed here because the Statistics tab exists to show
/// measurements, not estimates. The tab draws inside its own row scope
/// ([`begin_panel_rows`]), so its rows share one label column fitted to the
/// tab's widest label.
#[pill_hot_fn]
pub fn panel_body(viewer: &mut EditorPanelViewer<'_>, ui: &mut egui::Ui, tab: EditorPanel) {
    // One Tracy zone per tab, named for it, so the profiler timeline shows
    // the same work the Statistics tab times. The name formats only when a
    // profiler is connected.
    let _zone = pill_core::profile_scope!("panel: {}", tab.wire_name());
    let started_at = pill_core::platform::Instant::now();
    // A tab has no horizontal scrolling, so text too long for the room left
    // ends in an ellipsis instead of running past the tab's edge.
    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
    // The tab's rows share one label column fitted to the tab's widest label,
    // across its sections and its popups. A module panel's wire name does not
    // carry its slot, so the scope key adds it.
    let panel_key = match tab.module_slot() {
        Some(slot) => format!("module:{slot}"),
        None => tab.wire_name(),
    };
    begin_panel_rows(ui, &panel_key);
    // Everything the tab draws is recorded inside this container, so a picked
    // element climbs to its tab before its panel.
    let tab_container = begin_container(|| {
        RecordedContainer::new(
            ElementRole::PanelBody,
            tab.wire_name().to_string(),
            Some(SourceLocation::from_caller(std::panic::Location::caller())),
            Some(HelperOrigin::new("panel_body", file!(), line!())),
        )
    });
    match tab {
        EditorPanel::Scene(view) => {
            let view = view as usize;
            if let Some(slot) = viewer.scene_rects.get_mut(view) {
                *slot = Some(scene_body_rect(ui));
            }
            draw_scene_context_menu(viewer, ui);
            draw_scene_overlay(ui, viewer.frames_per_second, &mut viewer.overlay_regions);
            draw_navigation_overlay(viewer, ui, view);
            draw_viewport_toolbar(viewer, ui, view);
            draw_scene_badges(viewer, ui, view);
            draw_scene_marquee(ui, viewer.marquee.as_ref(), view);
            let gizmo_label = viewer.gizmo_label;
            draw_scene_drag_label(ui, gizmo_label, view, &mut viewer.overlay_regions);
        }
        EditorPanel::Game => {
            // The game viewport is the primary surface's child window: a hole,
            // measured like a scene tab, with no menu and no overlay chips - it
            // is the project's own view. The capture hint is the one thing over
            // it, and it takes no pointer.
            viewer.game_rect = Some(draw_game_tab(ui, viewer.game_capture));
        }
        EditorPanel::Entities => entities_panel(
            ui,
            viewer.snapshot,
            viewer.selection,
            viewer.pending_editor_commands,
            &mut viewer.overlay_regions,
            &mut EntitiesPanelSession {
                inspector: viewer.inspector,
                reveal: viewer.reveal,
            },
            &mut PlacementHost {
                commands: &viewer.snapshot.commands,
                states: viewer.command_states,
                draws: viewer.command_draws,
                invocations: &mut viewer.shell_requests.invocations,
            },
        ),
        EditorPanel::Systems => systems_panel(
            ui,
            viewer.snapshot,
            viewer.pending_editor_commands,
            viewer.sections,
        ),
        EditorPanel::Inspector => draw_inspector_panel(
            ui,
            viewer.snapshot,
            &*viewer.selection,
            viewer.pending_editor_commands,
            &mut viewer.overlay_regions,
            viewer.inspector,
            &mut PlacementHost {
                commands: &viewer.snapshot.commands,
                states: viewer.command_states,
                draws: viewer.command_draws,
                invocations: &mut viewer.shell_requests.invocations,
            },
        ),
        EditorPanel::Assets => {
            // One bundle of the handles the Assets tab writes through, the same
            // shape a grid tile gets (see `AssetTileWrites`).
            let mut asset_tile_writes = AssetTileWrites {
                selection: viewer.selection,
                dialog: viewer.asset_dialog,
                pending: viewer.pending_editor_commands,
                overlay_regions: &mut viewer.overlay_regions,
                drag_out: &mut viewer.deferred_frame_requests.drag_out_asset_path,
                previews: viewer.previews,
                placements: &mut PlacementHost {
                    commands: &viewer.snapshot.commands,
                    states: viewer.command_states,
                    draws: viewer.command_draws,
                    invocations: &mut viewer.shell_requests.invocations,
                },
            };
            draw_assets_panel(
                ui,
                viewer.snapshot,
                viewer.browser,
                &mut asset_tile_writes,
                viewer.reveal,
            );
        }
        EditorPanel::EditorSettings => draw_editor_settings_panel(
            ui,
            viewer.snapshot,
            viewer.pending_editor_commands,
            viewer.sections,
        ),
        EditorPanel::ProjectSettings => draw_project_settings_panel(
            ui,
            viewer.snapshot,
            viewer.pending_editor_commands,
            viewer.sections,
        ),
        EditorPanel::EditorUiDebugger => draw_editor_ui_debugger_panel(
            ui,
            viewer.ui_debugger,
            viewer.shell_requests,
            viewer.sections,
        ),
        EditorPanel::WidgetsGallery => draw_widgets_gallery_panel(ui, viewer.widgets_gallery),
        EditorPanel::Console => draw_console_panel(
            ui,
            viewer.snapshot,
            viewer.console_filters,
            viewer.console_session,
            viewer.clipboard,
            &mut viewer.overlay_regions,
        ),
        EditorPanel::Problems => draw_problems_panel(
            ui,
            viewer.snapshot,
            viewer.sections,
            &mut viewer.shell_requests.problem_open_index,
        ),
        EditorPanel::Statistics => draw_statistics_panel(
            ui,
            viewer.snapshot,
            viewer.statistics_session,
            viewer.frames_per_second,
            viewer.sections,
        ),
        EditorPanel::Module(slot) => draw_module_panel(viewer, ui, slot),
    }
    end_panel_rows(ui);
    viewer
        .statistics_session
        .record_panel(tab, started_at.elapsed().as_micros() as f64);
    end_container(tab_container, ui.min_rect());
}

/// Runs one module panel's pass: check that its module is alive, draw the
/// panel, collect the window requests it made, and charge its draw time to the
/// panel budget.
///
/// The panel belongs to a module. Its draw function runs only while that
/// module's liveness marker is alive; when the marker is gone the tab says so
/// instead.
#[pill_hot_fn]
pub fn draw_module_panel(viewer: &mut EditorPanelViewer<'_>, ui: &mut egui::Ui, module_slot: u16) {
    let Some(draw_panel) = viewer.panels.find_draw_function(module_slot) else {
        ui.vertical_centered(|ui| {
            ui.add_space(style::editor_metrics().empty_message_top);
            ui.strong("Module not loaded");
            ui.label(
                viewer
                    .panels
                    .get(module_slot)
                    .map(|entry| entry.source.clone())
                    .unwrap_or_else(|| "unknown panel".to_string()),
            );
        });
        return;
    };

    let requested_window = viewer
        .pending_panel_window
        .filter(|(pinged, _)| *pinged == module_slot)
        .map(|(_, window)| window);
    if requested_window.is_some() {
        viewer.pending_panel_window_used = true;
    }
    let mut panel_context = PanelContext::new(
        viewer.frames_per_second,
        viewer.selection.primary_entity(),
        viewer.panel_entities,
        viewer.panel_detail,
        None,
        requested_window,
        viewer.panel_answer.as_ref(),
        viewer.panel_commands,
    );
    // Timed here rather than reusing `panel_body`'s clock: the panel budget is a
    // per-slot measurement over its own draw, not the tab's total.
    let started_at = pill_core::platform::Instant::now();
    draw_panel(ui, &mut panel_context);
    let panel_draw_microseconds = started_at.elapsed().as_micros() as f32;
    // The window requests belong to this panel, and only this function knows
    // which slot asked.
    let mut kept_commands = Vec::with_capacity(panel_context.commands.len());
    for command in panel_context.commands.drain(..) {
        match command {
            PanelCommand::OpenWindow(_) | PanelCommand::CloseWindow(_) => {
                viewer.panel_window_requests.push((module_slot, command))
            }
            other => kept_commands.push(other),
        }
    }
    *panel_context.commands = kept_commands;
    let over_budget = viewer
        .panel_budget
        .record(module_slot, panel_draw_microseconds);
    if over_budget {
        pill_core::warn!(
            target: telemetry_target::EDITOR,
            slot = module_slot,
            micros = panel_draw_microseconds,
            budget = PANEL_BUDGET_MICROSECONDS,
            frames = panel_budget_frames(),
            "module panel over budget"
        );
    }
}

/// The dock tab's menu rows: Pop Out wherever a tab is, Redock on a floating
/// surface, and Close.
#[pill_hot_fn]
pub fn draw_panel_context_menu(
    viewer: &mut EditorPanelViewer<'_>,
    ui: &mut egui::Ui,
    tab: EditorPanel,
    dock_node_path: NodePath,
) {
    // The dock opens this menu with its own style, so the editor's is written
    // over it here.
    style::apply_editor_menu_style(ui.style_mut());
    // Popping a tab out is offered wherever a tab is, docked or floating; the
    // window carries the way back.
    let pop_out_row = MenuRow::new("Pop Out").with_icon(icons::Icon::ArrowSquareOut);
    if add_menu_row(ui, pop_out_row).clicked() {
        viewer.deferred_frame_requests.panel_popout = Some(tab);
        ui.close();
    }
    if !dock_node_path.surface.is_main()
        && add_menu_row(
            ui,
            MenuRow::new("Redock").with_icon(icons::Icon::ArrowSquareIn),
        )
        .clicked()
    {
        viewer.deferred_frame_requests.floating_surface_redock = Some(dock_node_path.surface);
        ui.close();
    }
    // The tab carries no close button, so the menu is the visible way to close
    // it; the dock's own Close row is off with `show_close_buttons`.
    let close_row = MenuRow::new("Close")
        .with_icon(icons::Icon::X)
        .with_shortcut(Some("Middle click"));
    if add_menu_row(ui, close_row).clicked() {
        viewer.deferred_frame_requests.panel_close = Some(tab);
        ui.close();
    }
    // This menu's frame belongs to the dock, so only the content drawn here is
    // reported. With its rectangle in the overlay regions, a click on a menu
    // item over the viewport never becomes a scene pick.
    claim_overlay_region(ui.min_rect(), &mut viewer.overlay_regions);
}

/// The tab button hook: a middle click closes the tab, and a right click logs
/// the tab menu once per click.
#[pill_hot_fn]
pub fn handle_panel_button_click(
    viewer: &mut EditorPanelViewer<'_>,
    tab: EditorPanel,
    response: &egui::Response,
) {
    if response.middle_clicked() {
        viewer.deferred_frame_requests.panel_close = Some(tab);
    }
    if response.secondary_clicked() {
        log_context_menu("panel");
    }
}

// =============================================================================
// Tests
// =============================================================================

/// The shell tests' shared egui pass helpers; the parent compiles the module
/// into the test build only.
#[cfg(test)]
pub mod test_support;
