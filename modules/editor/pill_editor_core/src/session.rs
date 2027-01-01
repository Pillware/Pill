//! The egui shell's long-lived session state.
//!
//! # Responsibilities
//!
//! - Own [`EditorShellState`], the shell's one world resource: the reload handle,
//!   the pass scratch, the measurements and the two requests the shell and the
//!   executable exchange.
//! - Own the per-tab and chrome state those groups are made of: the menu bar's
//!   geometry ([`MenubarSession`]), the Inspector's rows and geometry
//!   ([`InspectorSession`]), the viewport toolbar ([`ViewportToolbarSession`]),
//!   the navigation gizmo ([`NavigationSession`]), the folded sections
//!   ([`crate::section::SectionSession`]), the widgets gallery
//!   ([`WidgetsGallerySession`]), the command palette ([`PaletteState`]), the
//!   toasts ([`ToastSession`]), the windows modules open
//!   ([`PanelWindowSession`]), the asset previews ([`PreviewStates`]) and the
//!   reveal flash a focus request starts ([`RevealSession`]).
//! - Own the measurements the Statistics tab and the log read
//!   ([`StatisticsSession`], [`PanelBudget`]) and the two log-once caches
//!   ([`LoggedRects`], [`LoggedTexts`]).
//!
//! # Design
//!
//! [`EditorShellState`]'s fields fall into four groups, and a new field belongs
//! to the group whose owner and boundary it shares:
//!
//! - **the reload handle** - `egui_context`, `dock`, `popout_contexts`,
//!   `applied_theme_generation`, `panels_remapped`: what a shell generation
//!   must find exactly where the previous one left it. Of these the executable
//!   changes only the dock: it restores a recovered layout and opens, shows,
//!   pops out and re-docks tabs between passes.
//! - **pass scratch** - the dialog, the browser, the Inspector, the menu bar,
//!   the toasts, the palette, the panel windows, the previews, the viewport
//!   toolbar, the navigation gizmo, the folded sections, the widgets gallery,
//!   the reveal, the UI debugger, the last run mode and the tab before Play:
//!   the shell owns them, and they survive a reload only so a redraw
//!   continues where it was.
//! - **measurements** - `frame_index`, `rows_heartbeat_logged`,
//!   `statistics_session`, `panel_budget`: the shell writes them around each
//!   pass; the Statistics tab and the log read them.
//! - **requests** - `requests` (a pass's asks for the executable, drained onto
//!   the frame) and `pending_panel_window` (the scripted channel's ask for a
//!   panel window, cleared only when that panel draws). `console_filters` and
//!   `console_session` are the shared fields: the Console tab and the
//!   executable both read and write them.
//!
//! The type lives in this shared `dylib`, not in the reloadable shell
//! module, so its identity is stable across shell reloads: the reloaded shell
//! registers the same resource type and keeps the value already in the world,
//! context and dock included. A resource whose type the module defined would
//! be reset by every reload - and the context's drop code would then run from
//! an unloaded image.

// Standard library
use std::collections::{BTreeMap, BTreeSet};

// External crates
use egui::{Context, Pos2, Rect, TextureHandle};
use pill_engine::{Entity, Resource};

// Current crate
use crate::assets::AssetDialog;
use crate::boundary::SCENE_VIEWS_MAX;
use crate::browser::ProjectBrowser;
use crate::editor_state::InspectorState;
use crate::floating_panel::FloatingPanelSession;
use crate::layout::{EditorDock, EditorPanel};
use crate::notices::Notification;
use crate::requests::ShellRequests;

// =============================================================================
// Constants
// =============================================================================

/// How many panel windows one session may have open at once.
pub const PANEL_WINDOWS_MAX: usize = 8;

/// How many toasts show at once; older ones drop off the stack.
pub const TOASTS_MAX: usize = 5;

/// The height a toast is laid out at before its first pass measures it, in
/// points: about one with a title and a detail line.
pub const TOAST_HEIGHT_ESTIMATE: f32 = 56.0;

/// How long one panel body may take, in microseconds, before the editor says
/// so.
pub const PANEL_BUDGET_MICROSECONDS: f32 = 4000.0;

/// How many frames in a row a panel must overshoot its budget before the
/// editor says so - a single slow frame (a reload, a texture upload) is not a
/// slow panel.
pub const SLOW_PANEL_FRAME_COUNT: u32 = 120;

/// How long a reveal keeps its highlight on screen, in seconds.
pub const REVEAL_FLASH_SECONDS: f32 = 1.2;

/// How often a panel asks for another frame while a reveal flashes, in
/// milliseconds: often enough for the fade to read as smooth.
pub const REVEAL_REPAINT_MILLISECONDS: u64 = 16;

/// The variable a test sets to shorten [`SLOW_PANEL_FRAME_COUNT`] for its run.
///
/// The egui suite runs on a software renderer at one or two frames a second,
/// where 120 frames is a minute of waiting; it proves the warning and the
/// badge over a shorter run, and the unit tests below prove the 120-frame
/// default. A value that is not a positive whole number is ignored.
pub const PANEL_BUDGET_FRAMES_ENV: &str = "PILL_TEST_PANEL_BUDGET_FRAMES";

/// How many frames in a row a panel must overshoot before the editor says so:
/// [`SLOW_PANEL_FRAME_COUNT`], unless [`PANEL_BUDGET_FRAMES_ENV`] shortens it.
/// The variable is read once per process.
pub fn panel_budget_frames() -> u32 {
    static BUDGET_FRAMES: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *BUDGET_FRAMES.get_or_init(|| {
        std::env::var(PANEL_BUDGET_FRAMES_ENV)
            .ok()
            .and_then(|value| value.trim().parse::<u32>().ok())
            .filter(|frames| *frames > 0)
            .unwrap_or(SLOW_PANEL_FRAME_COUNT)
    })
}

// =============================================================================
// Types
// =============================================================================

/// What a reveal points at: the item a focus button asked a panel to show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RevealTarget {
    /// An asset, by its listing key.
    Asset(String),
    /// An entity, by its handle.
    Entity(Entity),
}

/// One reveal in progress: what the panel flashes, when it started and whether
/// it has already scrolled it into view.
#[derive(Clone, Debug)]
pub struct RevealFlash {
    /// What the panel flashes.
    pub target: RevealTarget,
    /// When the request arrived.
    pub started_at: pill_core::platform::Instant,
    /// Whether the panel that lists the target has scrolled it into view. A
    /// reveal scrolls once, so the person can scroll away again.
    pub has_scrolled: bool,
}

/// The reveal in progress, if one is.
///
/// A reference's focus button asks the panel that lists the referenced item to
/// show it: the panel scrolls it into view and outlines it for
/// [`REVEAL_FLASH_SECONDS`], and the selection stays where it was. The flash
/// is session state in the world resource, so the executable can start it and
/// a shell reload finds it.
#[derive(Clone, Debug, Default)]
pub struct RevealSession {
    /// The flash in progress, if one is: the last request, until it expires.
    pub current_flash: Option<RevealFlash>,
}

impl RevealSession {
    /// Starts a flash on `target` at `now`, replacing one still running.
    pub fn start(&mut self, target: RevealTarget, now: pill_core::platform::Instant) {
        self.current_flash = Some(RevealFlash {
            target,
            started_at: now,
            has_scrolled: false,
        });
    }

    /// Answers the flash still running at `now` with the part of it still to
    /// run, between 0 and 1, and drops a flash whose time is up.
    pub fn poll_flash(
        &mut self,
        now: pill_core::platform::Instant,
    ) -> Option<(&mut RevealFlash, f32)> {
        let remaining_fraction = self.current_flash.as_ref().map(|flash| {
            1.0 - now
                .saturating_duration_since(flash.started_at)
                .as_secs_f32()
                / REVEAL_FLASH_SECONDS
        })?;
        if remaining_fraction <= 0.0 {
            self.current_flash = None;
            return None;
        }
        self.current_flash
            .as_mut()
            .map(|flash| (flash, remaining_fraction))
    }
}

/// The values one rows heartbeat line reports, apart from its frame number.
///
/// The shell compares each frame's values with the ones it last logged and
/// logs the line again when they differ, so the log follows a selection, a
/// pause or a component count on the frame it changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RowsHeartbeatValues {
    /// How many entities the snapshot lists.
    pub entities: usize,
    /// How many systems the snapshot lists.
    pub systems: usize,
    /// Whether the engine's systems are paused.
    pub paused: bool,
    /// The entity the Inspector's detail describes, if one is selected.
    pub detail_entity: Option<Entity>,
    /// How many components the detail entity carries; 0 with no detail.
    pub detail_components: usize,
}

/// The egui shell's session: the reload handle, the pass scratch, the
/// measurements and the two requests the shell and the executable exchange.
///
/// The file header is the ownership map: a field the next shell generation
/// must find exactly where the last one left it sits under the reload handle,
/// a field a pass writes under pass scratch, a field the Statistics tab or the
/// log reads under measurements, and a field another side answers under
/// requests.
pub struct EditorShellState {
    /// The egui context: fonts, memory and widget state.
    pub egui_context: Context,
    /// The dock layout, persisted across restarts.
    pub dock: EditorDock,
    /// How many frames the shell has started; the shell's periodic log lines
    /// are timed by it.
    pub frame_index: u64,
    /// The values the rows heartbeat last logged, `None` before its first
    /// line. A frame whose values differ logs the line again.
    pub rows_heartbeat_logged: Option<RowsHeartbeatValues>,
    /// The theme generation this session last installed, as the executable
    /// publishes it on the snapshot. The shell installs the merged theme
    /// whenever this number moves, so a reloaded shell starts with the theme
    /// already in force.
    pub applied_theme_generation: u64,
    /// The open asset dialog, if there is one: the create or rename window's
    /// state, kept here so a shell reload finds it.
    pub asset_dialog: Option<AssetDialog>,
    /// The viewport toolbars' session state: the open popup per scene view and
    /// the rectangles the log already reported.
    pub viewport_toolbar: ViewportToolbarSession,
    /// Which collapsible sections the panels have folded, by section key.
    pub section_session: crate::section::SectionSession,
    /// The viewport navigation gizmo's session state: the rectangles the log
    /// already reported.
    pub navigation: NavigationSession,
    /// The Assets tab's project browser: the folder its grid lists, the
    /// tree's open folders and the tile size.
    pub browser: ProjectBrowser,
    /// The asset tiles' previews. One value holds the textures the executable
    /// sent back, the tiles it answered with no pixels, and the tiles this
    /// pass drew, because the three together answer one question: may this
    /// tile be asked for now?
    pub previews: PreviewStates,
    /// The menu bar's logged geometry and its open state.
    pub menubar: MenubarSession,
    /// The Inspector's collapsed component sections and its logged geometry.
    pub inspector: InspectorSession,
    /// The toasts on screen: the host's and the editor's notifications.
    pub toast_session: ToastSession,
    /// The command palette's open state and query.
    pub palette_state: PaletteState,
    /// The Console tab's filters. The tab edits them, and the executable copies
    /// them into the Console history before the next snapshot.
    pub console_filters: crate::console::ConsoleFilterSettings,
    /// The Console tab's session state: row wrapping, the line selection and
    /// a pending clear.
    pub console_session: crate::console::ConsoleSession,
    /// The asks this pass raised for the executable: a Problems row, an undo
    /// or redo, a dock tab, module commands, window controls and a source line
    /// to open. `settle_pass` moves the value onto
    /// [`crate::boundary::EditorShellFrame`], and the executable answers it at
    /// its frame boundary, so the executable never reads these from the
    /// session.
    pub requests: ShellRequests,
    /// The per-tab and whole-pass timings the Statistics tab shows.
    pub statistics_session: StatisticsSession,
    /// Every module panel's build time, and which of them overshoots the
    /// budget.
    pub panel_budget: PanelBudget,
    /// Whether this session has already mapped the saved layout's panel tabs
    /// from the ids it was written with to the slots the registry uses today.
    /// It happens once per session, not once per shell generation, so a
    /// reload never undoes a dock the user rearranged.
    pub panels_remapped: bool,
    /// The windows the module panels asked for.
    pub panel_windows: PanelWindowSession,
    /// The window a scripted `panel window <slot> <id>` line asked a panel to
    /// open: the panel's slot and the window id it should choose. The shell
    /// clears it only in the pass where that panel draws - a request must not
    /// be dropped by a frame where its tab was not on screen.
    pub pending_panel_window: Option<(u16, String)>,
    /// The run mode the last pass drew, so the shell can tell an entering or
    /// leaving Play from a frame that is merely playing.
    pub last_run_mode: Option<pill_engine::RunMode>,
    /// The tab that was in front when Play took over, restored on Stop.
    pub panel_before_play: Option<EditorPanel>,
    /// The editor UI debugger: on or off, picking, and the pinned element. It
    /// starts off every session and is never saved.
    pub ui_debugger: crate::ui_debugger::EditorUiDebugger,
    /// One egui context per popped-out tab: a popped-out window runs its own
    /// pass, so it needs its own context while the main one runs the dock in
    /// the same frame. The map lives in the session for the same reason the
    /// main context does: a shell reload must find each window's widget state
    /// where it left it.
    pub popout_contexts: std::collections::BTreeMap<EditorPanel, Context>,
    /// The reveal in progress: the assets or entities panel flashes the one
    /// item a focus button asked for, without selecting it.
    pub reveal: RevealSession,
    /// The widgets gallery's live values and its logged cell placements.
    pub widgets_gallery: WidgetsGallerySession,
}

/// One window a panel asked the shell for.
#[derive(Clone, Debug, PartialEq)]
pub struct PanelWindowState {
    /// The window's identity within its panel.
    pub id: String,
    /// The title its bar shows.
    pub title: String,
    /// The crate that asked for it. The window closes once that crate's panel
    /// is no longer alive.
    pub source: String,
    /// The registry slot of the panel that draws it.
    pub slot: u16,
    /// How wide it opens, in logical points.
    pub width: f32,
    /// How tall it opens, in logical points.
    pub height: f32,
    /// Whether it takes the editor's input until answered.
    pub modal: bool,
}

/// The answer a modal window took: Apply or Enter accepts, Cancel or Escape
/// dismisses.
#[derive(Clone, Debug, PartialEq)]
pub struct PanelWindowAnswer {
    /// The id of the window that was answered.
    pub window_id: String,
    /// The crate that owns it.
    pub source: String,
    /// Whether the answer accepted rather than dismissed.
    pub accepted: bool,
}

/// The windows the module panels asked for.
///
/// Session-scoped like the dock, so a shell reload keeps every window open. A
/// window closes when the user or its panel closes it, when its modal is
/// answered, when the panel that owns it is no longer alive, or when a new
/// window opens past [`PANEL_WINDOWS_MAX`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PanelWindowSession {
    /// The open windows, oldest first.
    pub windows: Vec<PanelWindowState>,
    /// The answer this frame owes the modal that asked for it; the panel reads
    /// it on its next draw and the shell clears it afterwards.
    pub answer: Option<PanelWindowAnswer>,
}

impl PanelWindowSession {
    /// Open a window, replacing one with the same id. Past
    /// [`PANEL_WINDOWS_MAX`] open windows, the oldest one closes first.
    pub fn open(&mut self, source: &str, slot: u16, request: &crate::panels::PanelWindowRequest) {
        if let Some(existing) = self
            .windows
            .iter_mut()
            .find(|window| window.id == request.id)
        {
            existing.title = request.title.clone();
            existing.width = request.width;
            existing.height = request.height;
            existing.modal = request.modal;
            existing.slot = slot;
            return;
        }
        if self.windows.len() >= PANEL_WINDOWS_MAX {
            self.windows.remove(0);
        }
        self.windows.push(PanelWindowState {
            id: request.id.clone(),
            title: request.title.clone(),
            source: source.to_string(),
            slot,
            width: request.width,
            height: request.height,
            modal: request.modal,
        });
    }

    /// Close one window of one source.
    pub fn close(&mut self, source: &str, window_id: &str) {
        self.windows
            .retain(|window| !(window.source == source && window.id == window_id));
    }

    /// Close every window a source opened; returns how many went.
    pub fn close_source_windows(&mut self, source: &str) -> usize {
        let previous_window_count = self.windows.len();
        self.windows.retain(|window| window.source != source);
        previous_window_count - self.windows.len()
    }

    /// The modal window that is on screen, if one is: the editor's input
    /// belongs to it.
    pub fn modal_window(&self) -> Option<&PanelWindowState> {
        self.windows.iter().find(|window| window.modal)
    }
}

/// One dock panel's measured cost, smoothed so a single slow frame does not
/// dominate.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DockPanelTiming {
    /// Which panel.
    pub panel: EditorPanel,
    /// The exponentially weighted mean of one body pass, in microseconds.
    pub mean_microseconds: f64,
    /// How many passes were measured.
    pub pass_count: u64,
}

/// The timings the Statistics panel reads.
///
/// The shell takes every measurement around its own pass, and the panel only
/// shows the numbers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StatisticsSession {
    /// One entry per panel drawn since the session began, in first-drawn order.
    pub panel_timings: Vec<DockPanelTiming>,
    /// The whole shell pass's smoothed time, in microseconds.
    pub shell_mean_microseconds: f64,
    /// Completed shell passes.
    pub shell_pass_count: u64,
    /// The editor's smoothed frame rate, as the frontend measured it and passed
    /// it in with the shell's input.
    pub frames_per_second: f32,
}

impl StatisticsSession {
    /// How strongly one pass moves the mean: one twentieth, so the mean covers
    /// about two thirds of a real change in twenty passes.
    const SAMPLE_WEIGHT: f64 = 0.05;

    /// Fold one panel body's time into its entry.
    pub fn record_panel(&mut self, panel: EditorPanel, elapsed_microseconds: f64) {
        match self
            .panel_timings
            .iter_mut()
            .find(|panel_timing| panel_timing.panel == panel)
        {
            Some(panel_timing) => {
                panel_timing.mean_microseconds = smooth_sample(
                    panel_timing.mean_microseconds,
                    elapsed_microseconds,
                    Self::SAMPLE_WEIGHT,
                );
                panel_timing.pass_count += 1;
            }
            None => self.panel_timings.push(DockPanelTiming {
                panel,
                mean_microseconds: elapsed_microseconds,
                pass_count: 1,
            }),
        }
    }

    /// Fold one whole shell pass's time in.
    pub fn record_shell(&mut self, elapsed_microseconds: u64) {
        self.shell_mean_microseconds = smooth_sample(
            self.shell_mean_microseconds,
            elapsed_microseconds as f64,
            Self::SAMPLE_WEIGHT,
        );
        self.shell_pass_count += 1;
    }

    /// One panel's smoothed time, or zero when it was never drawn.
    pub fn get_panel_microseconds(&self, panel: EditorPanel) -> f64 {
        self.panel_timings
            .iter()
            .find(|panel_timing| panel_timing.panel == panel)
            .map_or(0.0, |panel_timing| panel_timing.mean_microseconds)
    }
}

/// The command palette's session state.
///
/// Owned strings, not callbacks: the palette outlives a shell reload, and a
/// reload must not leave a closure from the old image behind.
#[derive(Clone, Debug, Default)]
pub struct PaletteState {
    /// Whether the palette is on screen.
    pub open: bool,
    /// What the query field holds; the filter is a substring match on titles.
    pub query: String,
    /// The selected row's index in the filtered list.
    pub selected_index: usize,
    /// Whether the selected row should run. Enter or a click sets it, and the
    /// same pass runs the row. The scripted channel sets it between passes, and
    /// the next pass runs the row. Both run the same action.
    pub run_requested: bool,
    /// The query the log already reported, so one query logs one line.
    pub logged_query: Option<String>,
}

/// The popup one scene view's viewport toolbar has open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewportToolbarPopup {
    /// The translation and scale snapping step popup.
    TranslationAndScaleSnapSteps,
    /// The angle snapping step popup.
    AngleSnapSteps,
    /// The editor tool's picker, when the selection offers several component
    /// tools.
    ToolPicker,
    /// The viewport popup: the gizmos switch, then the viewport's field of
    /// view, background colour, grid colour and grid line width.
    Viewport,
}

/// The viewport toolbar's session state: the open popup per scene view and the
/// rectangles its log already reported.
///
/// Session-scoped, so a shell reload finds the popup that was open and does
/// not report a placement twice.
pub struct ViewportToolbarSession {
    /// The popup open in each scene view, by view index.
    popups: Vec<Option<ViewportToolbarPopup>>,
    /// Per scene view and group name, the rectangle the log already reported.
    logged_groups: LoggedRects<(usize, &'static str)>,
    /// Per scene view and item name, the rectangle the log already reported.
    logged_items: LoggedRects<(usize, String)>,
}

impl Default for ViewportToolbarSession {
    fn default() -> Self {
        Self {
            popups: vec![None; SCENE_VIEWS_MAX],
            logged_groups: LoggedRects::default(),
            logged_items: LoggedRects::default(),
        }
    }
}

impl ViewportToolbarSession {
    /// The popup open in scene view `view_index`, when one is.
    pub fn get_popup(&self, view_index: usize) -> Option<ViewportToolbarPopup> {
        self.popups.get(view_index).copied().flatten()
    }

    /// Opens `popup` in scene view `view_index`, or closes the view's popup
    /// with `None`.
    pub fn set_popup(&mut self, view_index: usize, popup: Option<ViewportToolbarPopup>) {
        if self.popups.len() <= view_index {
            self.popups.resize(view_index + 1, None);
        }
        self.popups[view_index] = popup;
    }

    /// Records the rectangle of the group called `group_name` in scene view
    /// `view_index` as logged, answering whether this is a placement the log
    /// has not reported yet.
    pub fn remember_logged_group(
        &mut self,
        view_index: usize,
        group_name: &'static str,
        rect: Rect,
    ) -> bool {
        self.logged_groups
            .remember_exact((view_index, group_name), rect)
    }

    /// Records the rectangle of the cell called `item_name` in scene view
    /// `view_index` as logged, answering whether this is a placement the log
    /// has not reported yet.
    pub fn remember_logged_item(&mut self, view_index: usize, item_name: &str, rect: Rect) -> bool {
        self.logged_items
            .remember_exact((view_index, item_name.to_string()), rect)
    }
}

/// The viewport navigation gizmo's session state: the rectangles the log has
/// already reported, per scene view.
///
/// Session-scoped: the figure is derived from the viewport and the camera, so a
/// restart rebuilds it, and a viewport that resizes is a new placement the log
/// reports again.
#[derive(Default)]
pub struct NavigationSession {
    /// Per-scene-view circle rectangles the log already reported.
    pub logged_rects: LoggedRects<usize>,
}

impl NavigationSession {
    /// Record the circle's rectangle in scene view `view_index` as logged,
    /// answering whether this is a placement the log has not reported yet.
    pub fn remember_logged_rect(&mut self, view_index: usize, rect: Rect) -> bool {
        self.logged_rects.remember_exact(view_index, rect)
    }
}

/// The widgets gallery's session state: the values its live widgets edit and
/// the cell placements the log already reported.
///
/// Session-scoped: the live widgets edit these values in place, and a shell
/// reload must find them where they were left.
pub struct WidgetsGallerySession {
    /// The live switch's value.
    pub switch_is_on: bool,
    /// The live check box's value.
    pub is_checked: bool,
    /// The live text field's text.
    pub field_text: String,
    /// The live number field's value.
    pub number: f64,
    /// The live slider's value.
    pub slider_value: f64,
    /// The live colour field's channels.
    pub color_channels: [f32; 4],
    /// The live choice field's picked option index.
    pub choice_index: usize,
    /// The floating panel the gallery previews: its logged rectangle stays
    /// reported once per placement.
    pub panel_session: FloatingPanelSession,
    /// Per widget and state, the rectangle the log already reported.
    logged_cells: LoggedRects<(String, String)>,
    /// The cells whose placement the current gallery pass logged, in draw
    /// order. Cleared at the start of every pass.
    pub newly_logged_cells: Vec<(String, String, Rect)>,
}

impl Default for WidgetsGallerySession {
    fn default() -> Self {
        Self {
            switch_is_on: true,
            is_checked: true,
            field_text: "Widget".to_string(),
            number: 1.0,
            slider_value: 0.5,
            color_channels: [1.0, 1.0, 1.0, 1.0],
            choice_index: 0,
            panel_session: FloatingPanelSession::default(),
            logged_cells: LoggedRects::default(),
            newly_logged_cells: Vec::new(),
        }
    }
}

impl WidgetsGallerySession {
    /// Starts a gallery pass: forgets which cells the previous pass logged.
    pub fn begin_pass(&mut self) {
        self.newly_logged_cells.clear();
    }

    /// Reports one cell's rectangle once per placement: answers the rounded
    /// rectangle when this is a placement the log has not reported yet, and
    /// `None` when the log already reported it.
    pub fn remember_logged_cell(
        &mut self,
        widget_name: &str,
        preview_state: &str,
        rect: Rect,
    ) -> Option<Rect> {
        log_rect_once(
            &mut self.logged_cells,
            true,
            (widget_name.to_string(), preview_state.to_string()),
            rect,
            true,
        )
    }
}

/// The slot a menu-bar rectangle is remembered under: the strip itself, its
/// play controls, or one title by its [`crate::menubar::Menu::ALL`] index.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum MenubarSlot {
    /// The strip behind the titles.
    Bar,
    /// One menu title, by its index in [`crate::menubar::Menu::ALL`].
    Title(usize),
    /// The play controls, centred over the strip.
    Toolbar,
}

/// The menu bar's session state: the logged geometry of the strip, its titles,
/// the placed command buttons and each open menu's entries, which menu is
/// open, and whether the About window is open.
///
/// The log reports each placement once, so a suite can click the titles and
/// the command buttons. The requests the menu items raise do not live here: a
/// pass's asks for the executable are [`crate::requests::ShellRequests`], and
/// a dock edit the pass cannot make while the dock draws is the shell's
/// `FrameRequests`.
#[derive(Default)]
pub struct MenubarSession {
    /// The strip's, the play controls' and each title's last logged rectangle,
    /// keyed by slot: the bar reports a placement once, and a title that moves
    /// is reported again.
    pub slot_rects: LoggedRects<MenubarSlot>,
    /// Each placed command button's last logged rectangle, keyed by
    /// `place@command`: what a suite clicks to run a module's command.
    pub command_rects: LoggedRects<String>,
    /// Each open menu entry's last logged rectangle, keyed `menu/label`; a
    /// menu's entries log while it is open, so their presence is the proof it
    /// opened.
    pub entry_rects: LoggedRects<String>,
    /// Whether the About window is open.
    pub about_open: bool,
    /// Whether the prompt that confirms `Reset Factory Settings` is open.
    pub is_factory_reset_prompt_open: bool,
    /// The menu whose dropdown is open, while one is; the log reports each
    /// opening once so a suite can tell an open menu from a closed one.
    pub open_menu: Option<crate::menubar::Menu>,
}

/// One popup notification on screen and the clock its animation and its
/// expiry run on.
///
/// The times are egui's input time, in seconds. A toast's clock only runs
/// while the pointer is off it, so a person reading one keeps it up.
#[derive(Clone, Debug)]
pub struct Toast {
    /// The notice event's id, so a frame never queues the same notification
    /// twice.
    pub notice_id: u64,
    /// What the toast shows and how long it stays up.
    pub notification: Notification,
    /// The time the toast was first drawn at; `None` until then. Its entrance
    /// animation runs from here.
    pub appeared_at: Option<f64>,
    /// The time of the last pass that drew it.
    pub last_drawn_at: Option<f64>,
    /// How long it has been on screen without the pointer resting on it, in
    /// seconds.
    pub shown_seconds: f32,
    /// Whether the pointer rested on it in the last pass.
    pub is_hovered: bool,
    /// The time its closing animation started - its duration ran out or the
    /// person closed it; `None` while it stays.
    pub closing_started_at: Option<f64>,
    /// Its height as last drawn, in points, which places the toasts above it.
    pub measured_height: f32,
}

impl Toast {
    /// Creates the toast for the notice `notice_id`, not drawn yet.
    pub fn new(notice_id: u64, notification: Notification) -> Self {
        Self {
            notice_id,
            notification,
            appeared_at: None,
            last_drawn_at: None,
            shown_seconds: 0.0,
            is_hovered: false,
            closing_started_at: None,
            measured_height: TOAST_HEIGHT_ESTIMATE,
        }
    }
}

/// The toast stack's session state.
#[derive(Default)]
pub struct ToastSession {
    /// The live toasts, oldest first.
    pub toasts: std::collections::VecDeque<Toast>,
    /// The newest notice id already queued; `None` until the first event.
    pub last_notice_id: Option<u64>,
    /// The ids whose log line already went out, so a redrawn toast does not
    /// flood the log.
    pub logged_notice_ids: Vec<u64>,
    /// How many toasts the shell queued itself. Their ids count up from
    /// [`ToastSession::FIRST_LOCAL_NOTICE_ID`], so a local toast can never
    /// collide with a host notice's id.
    local_toast_count: u64,
}

impl ToastSession {
    /// The first id the shell's own toasts take, far above the host's notice
    /// ids so the two can never collide.
    pub const FIRST_LOCAL_NOTICE_ID: u64 = u64::MAX / 2;

    /// Queue one toast the shell itself produced - a panel over its budget,
    /// rather than something the host reported. It prints in the Console when
    /// the notification asks to, and returns the toast's id.
    pub fn push_local(&mut self, notification: Notification) -> u64 {
        if notification.should_print_in_console {
            notification.print_to_console();
        }
        let notice_id = Self::FIRST_LOCAL_NOTICE_ID + self.local_toast_count;
        self.local_toast_count += 1;
        self.push_toast(Toast::new(notice_id, notification));
        notice_id
    }

    /// Adds `toast` as the newest one, dropping the oldest when the stack
    /// already holds [`TOASTS_MAX`].
    pub fn push_toast(&mut self, toast: Toast) {
        if self.toasts.len() >= TOASTS_MAX {
            self.toasts.pop_front();
        }
        self.toasts.push_back(toast);
    }
}

/// One panel's build time and how long it has been over budget.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PanelTiming {
    /// The panel's registry slot.
    pub slot: u16,
    /// The panel body's smoothed build time, in microseconds.
    pub mean_microseconds: f32,
    /// Passes the panel body was timed.
    pub pass_count: u64,
    /// Consecutive passes over [`PANEL_BUDGET_MICROSECONDS`].
    pub slow_frame_count: u32,
    /// Whether the overshoot was already reported, so one panel warns once.
    pub warned: bool,
    /// Whether the warning toast was queued, so a redrawn frame does not
    /// queue it again.
    pub has_queued_toast: bool,
}

/// Every module panel's build time.
///
/// Written by the shell's own pass; the dock's tab title and the executable's
/// panels dump read it. The shell times every panel itself, so a panel never
/// reports its own time.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PanelBudget {
    /// One entry per panel drawn since the session began, in first-drawn order.
    pub panel_timings: Vec<PanelTiming>,
}

impl PanelBudget {
    /// How strongly one pass moves the mean, the same weight the statistics
    /// use.
    pub const SAMPLE_WEIGHT: f32 = 0.05;

    /// Record one panel body's build time; returns whether this pass is the
    /// one that reports an overshoot.
    ///
    /// The mean is smoothed, but the overshoot count is not: a panel that
    /// sits just over budget every frame is slow, and a panel that is fast
    /// again resets the count, so only a sustained overshoot warns.
    pub fn record(&mut self, slot: u16, elapsed_microseconds: f32) -> bool {
        self.record_against(slot, elapsed_microseconds, panel_budget_frames())
    }

    /// [`Self::record`] against an explicit run length, so a test can prove
    /// the rule without reading the process environment.
    fn record_against(&mut self, slot: u16, elapsed_microseconds: f32, budget_frames: u32) -> bool {
        // Step 1: find the panel's entry, adding one on its first timed pass.
        let index = match self
            .panel_timings
            .iter()
            .position(|panel_timing| panel_timing.slot == slot)
        {
            Some(index) => index,
            None => {
                self.panel_timings.push(PanelTiming {
                    slot,
                    ..PanelTiming::default()
                });
                self.panel_timings.len() - 1
            }
        };
        let panel_timing = &mut self.panel_timings[index];
        // Step 2: fold this pass into the smoothed mean.
        panel_timing.mean_microseconds = if panel_timing.pass_count == 0 {
            elapsed_microseconds
        } else {
            panel_timing.mean_microseconds * (1.0 - Self::SAMPLE_WEIGHT)
                + elapsed_microseconds * Self::SAMPLE_WEIGHT
        };
        panel_timing.pass_count += 1;
        // Step 3: count a run of slow passes and report it once.
        if elapsed_microseconds > PANEL_BUDGET_MICROSECONDS {
            panel_timing.slow_frame_count = panel_timing.slow_frame_count.saturating_add(1);
        } else {
            panel_timing.slow_frame_count = 0;
        }
        if panel_timing.slow_frame_count >= budget_frames && !panel_timing.warned {
            panel_timing.warned = true;
            return true;
        }
        false
    }

    /// The timing of one slot, when it has been timed.
    pub fn get(&self, slot: u16) -> Option<&PanelTiming> {
        self.panel_timings
            .iter()
            .find(|panel_timing| panel_timing.slot == slot)
    }

    /// Whether the slot's panel has been reported as over budget. It stays
    /// true for the session, and the dock's tab title adds `(slow)` from it.
    pub fn is_slow(&self, slot: u16) -> bool {
        self.get(slot)
            .is_some_and(|panel_timing| panel_timing.warned)
    }
}

/// The rectangles a pass last reported, so a placement reaches the log once
/// rather than once a frame.
///
/// One type serves every "log this rectangle once" cache: [`Self::remember`]
/// decides whether a rectangle differs from the last one,
/// [`Self::forget_missing_keys`] drops keys that stopped drawing, and
/// [`Self::clear`] drops everything, so every cache follows the same rules.
///
/// A placement is compared **rounded to whole points** by default, because
/// egui lays a panel out in fractional points: a fraction of a point of jitter
/// is the same place, and a line per frame of it is noise. A caller that needs
/// a pixel-exact comparison says so with [`Self::remember_exact`].
#[derive(Clone, Debug, PartialEq)]
pub struct LoggedRects<K: Ord + Clone> {
    /// The rectangle last remembered per key.
    rects_by_key: BTreeMap<K, Rect>,
}

impl<K: Ord + Clone> Default for LoggedRects<K> {
    fn default() -> Self {
        Self {
            rects_by_key: BTreeMap::new(),
        }
    }
}

/// Remembers `rect` for `key` in `logged_rects` and answers the rectangle the
/// caller should log, or `None` when there is nothing to log: the placement was
/// already reported, or `is_logging_enabled` is off.
///
/// The placement is remembered whether or not `is_logging_enabled` is on, so
/// that switch never changes which placement counts as new. `should_round`
/// picks the whole-point comparison most rows log with; without it any pixel
/// move is a new placement and the answer is the unrounded `rect`.
pub fn log_rect_once<K: Ord + Clone>(
    logged_rects: &mut LoggedRects<K>,
    is_logging_enabled: bool,
    key: K,
    rect: Rect,
    should_round: bool,
) -> Option<Rect> {
    let placement = if should_round {
        logged_rects.remember_rounded(key, rect)
    } else if logged_rects.remember_exact(key, rect) {
        Some(rect)
    } else {
        None
    };
    placement.filter(|_| is_logging_enabled)
}

impl<K: Ord + Clone> LoggedRects<K> {
    /// Record `rect` for `key`, answering whether it is a placement to log.
    pub fn remember(&mut self, key: K, rect: Rect) -> bool {
        self.remember_rounded(key, rect).is_some()
    }

    /// [`Self::remember`] that also answers the rounded placement it recorded.
    ///
    /// The answer is the rectangle the log line reports: the same rounded
    /// corners the comparison used, so a logged placement lines up with the
    /// rectangle a suite aims at.
    pub fn remember_rounded(&mut self, key: K, rect: Rect) -> Option<Rect> {
        let rounded_rect = Self::quantize(rect);
        match self.rects_by_key.get(&key) {
            Some(logged) if Self::quantize(*logged) == rounded_rect => None,
            _ => {
                self.rects_by_key.insert(key, rounded_rect);
                Some(rounded_rect)
            }
        }
    }

    /// [`Self::remember`] without the quantization: any pixel difference is a
    /// new placement.
    pub fn remember_exact(&mut self, key: K, rect: Rect) -> bool {
        match self.rects_by_key.get(&key) {
            Some(logged) if *logged == rect => false,
            _ => {
                self.rects_by_key.insert(key, rect);
                true
            }
        }
    }

    /// The rectangle last remembered for `key`.
    #[must_use]
    pub fn get(&self, key: &K) -> Option<Rect> {
        self.rects_by_key.get(key).copied()
    }

    /// Every remembered key with its rectangle, in key order.
    pub fn iter(&self) -> impl Iterator<Item = (&K, Rect)> {
        self.rects_by_key.iter().map(|(key, rect)| (key, *rect))
    }

    /// Whether `key` has a logged rectangle.
    #[must_use]
    pub fn contains(&self, key: &K) -> bool {
        self.rects_by_key.contains_key(key)
    }

    /// Drop every key that `seen_keys` does not name.
    ///
    /// A row that stopped drawing is dropped instead of keeping its last
    /// placement forever: the geometry of everything a session has ever drawn
    /// is not worth remembering, and a cache that never shrinks is a slow leak.
    pub fn forget_missing_keys(&mut self, seen_keys: &BTreeSet<K>) {
        self.rects_by_key.retain(|key, _| seen_keys.contains(key));
    }

    /// Drop every entry.
    pub fn clear(&mut self) {
        self.rects_by_key.clear();
    }

    /// How many rectangles are remembered.
    #[must_use]
    pub fn len(&self) -> usize {
        self.rects_by_key.len()
    }

    /// Whether nothing is remembered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rects_by_key.is_empty()
    }

    /// Whether two rectangles are the same placement under [`Self::remember`]'s
    /// rule, for the callers that keep a single rectangle rather than a cache.
    #[must_use]
    pub fn is_same_placement(left: Rect, right: Rect) -> bool {
        Self::quantize(left) == Self::quantize(right)
    }

    /// `rect` with both corners rounded to whole points.
    fn quantize(rect: Rect) -> Rect {
        Rect::from_min_max(
            Pos2::new(rect.min.x.round(), rect.min.y.round()),
            Pos2::new(rect.max.x.round(), rect.max.y.round()),
        )
    }
}

/// The texts a pass last reported per key, so a row logs a changed value once
/// rather than once a frame.
#[derive(Clone, Debug)]
pub struct LoggedTexts<K: Ord + Clone> {
    /// The text last remembered per key.
    texts_by_key: BTreeMap<K, String>,
}

impl<K: Ord + Clone> Default for LoggedTexts<K> {
    fn default() -> Self {
        Self {
            texts_by_key: BTreeMap::new(),
        }
    }
}

impl<K: Ord + Clone> LoggedTexts<K> {
    /// Record `text` for `key`, answering whether it changed since the last
    /// draw that reported it.
    pub fn remember(&mut self, key: K, text: &str) -> bool {
        match self.texts_by_key.get(&key) {
            Some(logged) if logged == text => false,
            _ => {
                self.texts_by_key.insert(key, text.to_owned());
                true
            }
        }
    }

    /// The text last logged for `key`.
    #[must_use]
    pub fn get(&self, key: &K) -> Option<&str> {
        self.texts_by_key.get(key).map(String::as_str)
    }

    /// Every remembered key with its text, in key order.
    pub fn iter(&self) -> impl Iterator<Item = (&K, &str)> {
        self.texts_by_key
            .iter()
            .map(|(key, text)| (key, text.as_str()))
    }

    /// Drop every key `seen_keys` does not name; see
    /// [`LoggedRects::forget_missing_keys`].
    pub fn forget_missing_keys(&mut self, seen_keys: &BTreeSet<K>) {
        self.texts_by_key.retain(|key, _| seen_keys.contains(key));
    }

    /// Drop every entry.
    pub fn clear(&mut self) {
        self.texts_by_key.clear();
    }

    /// How many texts are remembered.
    #[must_use]
    pub fn len(&self) -> usize {
        self.texts_by_key.len()
    }

    /// Whether nothing is remembered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.texts_by_key.is_empty()
    }
}

/// The Inspector's session state: which component sections are collapsed, and
/// the geometry its log already reported.
///
/// Session-scoped like the viewport toolbar: a shell reload keeps it, a restart starts
/// every section expanded. The collapse state is keyed by the registered type
/// name, so selecting another entity keeps a type's foldout where the user
/// left it (Unity's behaviour).
#[derive(Default)]
pub struct InspectorSession {
    /// The component type names whose sections are collapsed.
    pub collapsed_type_names: std::collections::BTreeSet<String>,
    /// Each section header's last logged rectangle, keyed by type name.
    pub section_rects: LoggedRects<String>,
    /// Each placed command button's last logged rectangle, keyed by
    /// `component@command`: what a suite clicks to run a module's command.
    pub command_rects: LoggedRects<String>,
    /// The Add Component button's last logged rectangle, keyed by `add`.
    pub add_button_rect: LoggedRects<&'static str>,
    /// The visible part of the tab's body, last logged: where the panel's
    /// rows can be on screen, and the edge the splitter under it sits on.
    pub body_rect: LoggedRects<()>,
    /// The header row's last logged geometry: the icon tile and the entity's
    /// name as one rectangle, the icon's size and the name's text size.
    pub header_row_geometry: Option<(Rect, f32, f32)>,
    /// Whether the Add Component popup is open.
    pub is_add_popup_open: bool,
    /// The addable entries' last logged rectangles, keyed by type name.
    pub add_entry_rects: LoggedRects<String>,
    /// The row model each drawn component's section shows, keyed by its
    /// registered type name: the rows, their once-per-subject log memory and
    /// the selection's write targets.
    pub row_models: std::collections::BTreeMap<String, crate::inspector::CachedRows>,
    /// The one-shot notices the Inspector already logged, keyed by what they
    /// describe (the selected asset's key): the tab redraws every frame.
    pub logged_notice_keys: std::collections::BTreeSet<String>,
    /// The Inspector subject last drawn: the entity whose rows were reported,
    /// the selected asset, the selected resource or nothing. A different
    /// subject clears [`Self::row_models`] and calls [`Self::clear_geometry`],
    /// because a stale row model could hide the new subject's rows and a
    /// remembered rectangle could point a click at a section that is gone.
    pub last_drawn_subject: Option<InspectorState>,
    /// Each asset reference row's last logged rectangle, keyed by
    /// `entity.component.field`: what a suite drops an asset onto.
    /// Only a row on screen keeps an entry; see the shell's
    /// `remember_asset_row_rect`.
    pub asset_row_rects: LoggedRects<String>,
    /// Whether the log reports the rectangles of the tab's body, its command
    /// buttons and its reference and list rows, and the Hierarchy rows' icons.
    /// The other rectangles here are always logged.
    ///
    /// The shell sets it from the frame's `is_scripted_run` flag
    /// ([`crate::boundary::EditorShellInput`]): a scripted run reads these
    /// rectangles to aim a click or a drop, and a person's editor does not
    /// need a line per placement.
    pub should_log_rects: bool,
    /// Each asset reference row's last logged text, keyed the same way: the
    /// row logs again whenever it draws a different asset.
    pub asset_row_texts: LoggedTexts<String>,
    /// The reference row whose dropdown is open, and its search text: the
    /// shared reference field's picker state, which the asset, entity and
    /// settings rows all draw through.
    pub reference_picker: crate::reference_field::ReferencePickerState,
    /// Each entity reference row's last logged rectangle, keyed by
    /// `entity.component.field`: what a suite drags an
    /// entity onto.
    pub entity_row_rects: LoggedRects<String>,
    /// Each entity reference row's last logged text, keyed the same way: the
    /// row logs again whenever it draws a different entity.
    pub entity_row_texts: LoggedTexts<String>,
    /// Each reference-list row's last logged rectangle, keyed by
    /// `asset:family[index]`: what a suite drags to reorder a list.
    pub settings_row_rects: LoggedRects<String>,
    /// Each Hierarchy row's last logged rectangle, keyed by the entity's
    /// display: what a suite drags onto an entity reference
    /// row. The Entities tab shares this session, since the cache is the same
    /// "geometry the log already reported" concern.
    pub hierarchy_row_rects: LoggedRects<String>,
    /// Each scene badge's last logged rectangle, keyed by `view:entity`:
    /// what a suite clicks to select through a badge.
    pub badge_rects: LoggedRects<String>,
    /// The Hierarchy rows this pass drew, so [`Self::begin_geometry_pass`] can
    /// drop the ones that left: the tab redraws what it shows, and the
    /// Entities list can be tens of thousands of rows long.
    pub drawn_hierarchy_keys: BTreeSet<String>,
    /// Each Hierarchy row's last logged icon strip, keyed by the entity's
    /// display: the row logs again whenever it draws different icons.
    pub entity_row_icons: LoggedTexts<String>,
    /// The scene badges this pass drew, keyed like [`Self::badge_rects`].
    pub drawn_badge_keys: BTreeSet<String>,
}

impl InspectorSession {
    /// Forget the logged rectangles of the section headers, the Add Component
    /// button and its entries, the reference and list rows, the Hierarchy rows
    /// and the scene badges, and the reference rows' logged texts.
    ///
    /// Called when the subject changes: the rows on screen are another
    /// subject's, so their geometry has to be reported again for the new one.
    /// The body's rectangle, the header row, the command buttons and the
    /// Hierarchy rows' icons keep what was logged, so they are reported again
    /// only when they change.
    pub fn clear_geometry(&mut self) {
        self.section_rects.clear();
        self.add_button_rect.clear();
        self.add_entry_rects.clear();
        self.asset_row_rects.clear();
        self.asset_row_texts.clear();
        self.entity_row_rects.clear();
        self.entity_row_texts.clear();
        self.settings_row_rects.clear();
        self.hierarchy_row_rects.clear();
        self.badge_rects.clear();
    }

    /// Start a frame of geometry reporting: drop the rows and badges the
    /// previous frame did not draw, then collect this frame's.
    ///
    /// The drawn-key sets collect every pass of a frame, the main dock pass and
    /// the popped-out tabs' passes, so a tab drawn in its own window still
    /// counts as drawn. Without this step the caches would grow with every
    /// entity the session ever listed and never shrink. A suite cannot click a
    /// hidden row, so forgetting its rectangle costs nothing: it logs again
    /// when the row comes back.
    pub fn begin_geometry_pass(&mut self) {
        let drawn_hierarchy_keys = std::mem::take(&mut self.drawn_hierarchy_keys);
        self.hierarchy_row_rects
            .forget_missing_keys(&drawn_hierarchy_keys);
        self.entity_row_icons
            .forget_missing_keys(&drawn_hierarchy_keys);
        let drawn_badge_keys = std::mem::take(&mut self.drawn_badge_keys);
        self.badge_rects.forget_missing_keys(&drawn_badge_keys);
    }
}

/// The preview state of every asset tile, keyed by the tile's row key.
///
/// One value holds the three things the shell and the executable have to agree
/// on: which tiles have a texture, which were answered with no pixels, and
/// which this pass drew. The rules that keep them consistent live here: a key
/// is never both ready and refused ([`PreviewStates::mark_ready`] clears the
/// refusal, [`PreviewStates::mark_refused`] drops the texture), and only a tile
/// this pass drew is asked for ([`PreviewStates::should_request`]).
#[derive(Default)]
pub struct PreviewStates {
    /// The textures ready to draw, by key.
    ready_textures: BTreeMap<String, TextureHandle>,
    /// The content version each ready texture was drawn from, by key. `None`
    /// when the asset had no version to read, for example because it was never
    /// imported.
    ready_versions: BTreeMap<String, Option<u64>>,
    /// The keys the executable answered without pixels.
    refused_keys: BTreeSet<String>,
    /// The keys the grid drew this pass, in draw order.
    visible_keys: Vec<String>,
    /// The renderer generation the ready pictures were drawn by, when one has
    /// drawn any.
    drawn_by_renderer_generation: Option<u64>,
}

impl PreviewStates {
    /// Start a pass: the visible list is whatever this pass draws.
    pub fn begin_pass(&mut self) {
        self.visible_keys.clear();
    }

    /// Record one tile the grid drew, in draw order.
    pub fn push_visible(&mut self, key: &str) {
        self.visible_keys.push(key.to_string());
    }

    /// The keys this pass drew, in draw order.
    #[must_use]
    pub fn visible_tile_keys(&self) -> &[String] {
        &self.visible_keys
    }

    /// The rendered texture for `key`, when there is one.
    #[must_use]
    pub fn get_ready_texture(&self, key: &str) -> Option<&TextureHandle> {
        self.ready_textures.get(key)
    }

    /// Whether `key` may be requested now: drawn this pass, not ready, not
    /// refused.
    #[must_use]
    pub fn should_request(&self, key: &str) -> bool {
        self.visible_keys
            .iter()
            .any(|visible_key| visible_key == key)
            && !self.ready_textures.contains_key(key)
            && !self.refused_keys.contains(key)
    }

    /// Whether `key`'s picture was drawn from content that has since moved.
    ///
    /// A tile redraws when its asset's content version is not the one its
    /// texture was drawn from, so an edit shows in the browser without the
    /// person re-opening the folder. A version the caller cannot read leaves the
    /// picture as it is.
    #[must_use]
    pub fn is_stale(&self, key: &str, content_version: Option<u64>) -> bool {
        let Some(current_version) = content_version else {
            return false;
        };
        match self.ready_versions.get(key) {
            Some(recorded) => *recorded != Some(current_version),
            None => false,
        }
    }

    /// Record a rendered texture for `key`, drawn from content version
    /// `content_version`.
    pub fn mark_ready(&mut self, key: &str, texture: TextureHandle, content_version: Option<u64>) {
        self.refused_keys.remove(key);
        self.ready_textures.insert(key.to_string(), texture);
        self.ready_versions.insert(key.to_string(), content_version);
    }

    /// Record that `key` gets no picture: an undecodable file, a frame that drew
    /// nothing or an asset with no preview to ask for. The tile keeps its type
    /// icon, and the grid asks for the next one instead of waiting on this one
    /// forever.
    pub fn mark_refused(&mut self, key: &str) {
        self.ready_textures.remove(key);
        self.ready_versions.remove(key);
        self.refused_keys.insert(key.to_string());
    }

    /// Keep only the previews whose key is in `kept_keys`; the listing passes the
    /// rows that did not change, so only their textures survive a refresh.
    pub fn retain_keys(&mut self, kept_keys: &BTreeSet<String>) {
        self.ready_textures.retain(|key, _| kept_keys.contains(key));
        self.ready_versions.retain(|key, _| kept_keys.contains(key));
        self.refused_keys.retain(|key| kept_keys.contains(key));
    }

    /// Forget the refusals, so the next pass asks for those tiles again.
    pub fn clear_refused(&mut self) {
        self.refused_keys.clear();
    }

    /// Drop every picture when a new renderer generation draws the previews.
    ///
    /// A reloaded renderer keeps the assets but draws them through new code -
    /// a new framing, a new rendering chain, a new shader - so a picture that survived
    /// the swap may show what the old generation drew. The first call and every
    /// call with a different generation record it and forget the pictures and
    /// the refusals, and the pass that follows asks for them again.
    pub fn clear_on_new_renderer(&mut self, renderer_generation: u64) {
        if self.drawn_by_renderer_generation == Some(renderer_generation) {
            return;
        }
        self.drawn_by_renderer_generation = Some(renderer_generation);
        self.clear();
    }

    /// Forget every preview.
    pub fn clear(&mut self) {
        self.ready_textures.clear();
        self.ready_versions.clear();
        self.refused_keys.clear();
    }
}

/// What [`EditorShellState::claim_contexts`] cleared from the session's egui
/// contexts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ContextClaim {
    /// The entries the main context's `Memory::data` held.
    pub main_entry_count: usize,
    /// How many popped-out windows' contexts held anything.
    pub cleared_popout_window_count: usize,
}

impl EditorShellState {
    /// Clear every egui context this session owns and report what was cleared.
    ///
    /// The session owns the main context and one context per popped-out tab,
    /// so a third kind of context joins this method instead of gaining a flag
    /// of its own in the shell. A shell generation calls it on its first
    /// frame, before its pass: a value the previous generation left in
    /// `Memory::data` carries that image's drop code, and touching it after
    /// the reload is a use-after-unmap.
    pub fn claim_contexts(&mut self) -> ContextClaim {
        // Step 1: the main context.
        let main_entry_count = self.egui_context.memory_mut(|memory| {
            let entry_count = memory.data.len();
            memory.data.clear();
            entry_count
        });
        // Step 2: every popped-out window's context.
        let mut cleared_popout_window_count = 0;
        for popout_context in self.popout_contexts.values() {
            let popout_entry_count = popout_context.memory_mut(|memory| {
                let entry_count = memory.data.len();
                memory.data.clear();
                entry_count
            });
            if popout_entry_count > 0 {
                cleared_popout_window_count += 1;
            }
        }
        ContextClaim {
            main_entry_count,
            cleared_popout_window_count,
        }
    }

    /// Session state with the editor's theme and the saved dock.
    ///
    /// A document this build cannot use falls back to the default layout and
    /// logs why (`[editor] layout reset`); a missing one is the first run.
    pub fn new() -> Self {
        let egui_context = Context::default();
        crate::style::apply_current_theme(&egui_context);
        Self {
            egui_context,
            dock: crate::layout::load_or_default(),
            frame_index: 0,
            rows_heartbeat_logged: None,
            // The record already holds whatever the executable resolved, and
            // the install above put it in this context: the shell is current
            // until the next generation arrives.
            applied_theme_generation: crate::style::current_theme_generation(),
            asset_dialog: None,
            viewport_toolbar: ViewportToolbarSession::default(),
            section_session: crate::section::SectionSession::default(),
            navigation: NavigationSession::default(),
            browser: ProjectBrowser::default(),
            previews: PreviewStates::default(),
            menubar: MenubarSession::default(),
            inspector: InspectorSession::default(),
            toast_session: ToastSession::default(),
            palette_state: PaletteState::default(),
            console_filters: crate::console::ConsoleFilterSettings::default(),
            console_session: crate::console::ConsoleSession::default(),
            requests: ShellRequests::default(),
            statistics_session: StatisticsSession::default(),
            panel_budget: PanelBudget::default(),
            panels_remapped: false,
            panel_windows: PanelWindowSession::default(),
            pending_panel_window: None,
            last_run_mode: None,
            panel_before_play: None,
            ui_debugger: crate::ui_debugger::EditorUiDebugger::default(),
            popout_contexts: std::collections::BTreeMap::new(),
            reveal: RevealSession::default(),
            widgets_gallery: WidgetsGallerySession::default(),
        }
    }
}

impl Resource for EditorShellState {
    /// Infrastructure, not game state: Play leaves this value alone and
    /// Stop does not restore it.
    fn play_state() -> pill_engine::resource::PlayState {
        pill_engine::resource::PlayState::Keep
    }
}

impl Default for EditorShellState {
    fn default() -> Self {
        Self::new()
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// One step of an exponential moving average, seeded by the first sample.
fn smooth_sample(current_mean: f64, sample_value: f64, weight: f64) -> f64 {
    if current_mean <= 0.0 {
        sample_value
    } else {
        current_mean * (1.0 - weight) + sample_value * weight
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// A panel warns once it overshoots [`SLOW_PANEL_FRAME_COUNT`] passes in a
    /// row, and only once: one pass short of the run says nothing, and the
    /// passes after the warning do not repeat it.
    #[test]
    fn a_sustained_overshoot_warns_once_at_the_default_run() {
        let mut budget = PanelBudget::default();
        let slow = PANEL_BUDGET_MICROSECONDS * 2.0;
        for _ in 1..SLOW_PANEL_FRAME_COUNT {
            assert!(!budget.record_against(3, slow, SLOW_PANEL_FRAME_COUNT));
        }
        assert!(!budget.is_slow(3), "one pass short of the run is not slow");
        assert!(budget.record_against(3, slow, SLOW_PANEL_FRAME_COUNT));
        assert!(budget.is_slow(3));
        assert!(!budget.record_against(3, slow, SLOW_PANEL_FRAME_COUNT));
    }

    /// A fast pass restarts the run, so scattered slow frames (a reload, a
    /// texture upload) never add up to a warning.
    #[test]
    fn a_fast_pass_restarts_the_overshoot_run() {
        let mut budget = PanelBudget::default();
        let slow = PANEL_BUDGET_MICROSECONDS * 2.0;
        for _ in 1..SLOW_PANEL_FRAME_COUNT {
            budget.record_against(4, slow, SLOW_PANEL_FRAME_COUNT);
        }
        assert!(!budget.record_against(4, PANEL_BUDGET_MICROSECONDS * 0.5, SLOW_PANEL_FRAME_COUNT));
        for _ in 1..SLOW_PANEL_FRAME_COUNT {
            assert!(!budget.record_against(4, slow, SLOW_PANEL_FRAME_COUNT));
        }
        assert!(!budget.is_slow(4));
    }

    /// A tile is asked for once, and a refusal stops the asking - until a new
    /// renderer generation draws the previews, which asks for every tile again.
    #[test]
    fn a_new_renderer_generation_asks_for_the_pictures_again() {
        let mut previews = PreviewStates::default();
        previews.begin_pass();
        previews.push_visible("models/cube.obj");
        previews.push_visible("materials/cube.material");
        previews.mark_refused("models/cube.obj");
        assert!(
            !previews.should_request("models/cube.obj"),
            "a refused tile is not asked for again in the same generation"
        );
        assert!(previews.should_request("materials/cube.material"));

        previews.clear_on_new_renderer(1);
        assert!(
            previews.should_request("models/cube.obj"),
            "a new generation may draw what the last one refused"
        );
        previews.mark_refused("models/cube.obj");

        previews.clear_on_new_renderer(1);
        assert!(
            !previews.should_request("models/cube.obj"),
            "the same generation keeps the answer it already has"
        );

        previews.clear_on_new_renderer(2);
        assert!(
            previews.should_request("materials/cube.material"),
            "the next generation asks for every visible tile again"
        );
    }

    /// A rectangle that repeats logs once, a rectangle that moves logs again,
    /// and a key that stops drawing is dropped, so the cache does not grow with
    /// everything the session ever drew.
    #[test]
    fn a_logged_rect_answers_once_per_placement() {
        let mut logged_rects = LoggedRects::default();
        let rect = Rect::from_min_max(Pos2::new(10.0, 20.0), Pos2::new(110.0, 40.0));
        assert!(
            logged_rects.remember("row".to_owned(), rect),
            "the first draw logs"
        );
        assert!(
            !logged_rects.remember("row".to_owned(), rect),
            "the same placement does not log again"
        );
        let jittered_rect = rect.translate(egui::vec2(0.2, -0.3));
        assert!(
            !logged_rects.remember("row".to_owned(), jittered_rect),
            "a fraction of a point is the same placement"
        );
        let moved_rect = rect.translate(egui::vec2(0.0, 12.0));
        assert!(
            logged_rects.remember("row".to_owned(), moved_rect),
            "a move logs"
        );

        let seen_keys = BTreeSet::from(["other".to_owned()]);
        logged_rects.forget_missing_keys(&seen_keys);
        assert!(
            logged_rects.is_empty(),
            "a key that stopped drawing is dropped"
        );
    }

    /// The exact comparison is the caller's choice: half a point is a new
    /// placement, and only [`LoggedRects::remember_exact`] treats it as one.
    #[test]
    fn the_exact_rule_takes_every_pixel() {
        let mut logged_rects = LoggedRects::default();
        let rect = Rect::from_min_max(Pos2::new(10.0, 20.0), Pos2::new(110.0, 40.0));
        assert!(logged_rects.remember_exact("header".to_owned(), rect));
        assert!(!logged_rects.remember_exact("header".to_owned(), rect));
        assert!(
            logged_rects.remember_exact("header".to_owned(), rect.translate(egui::vec2(0.5, 0.0)))
        );
    }

    /// A row logs the text it draws once per change, not once per frame.
    #[test]
    fn a_logged_text_answers_only_on_change() {
        let mut logged_texts = LoggedTexts::default();
        assert!(logged_texts.remember("cfg:speed".to_owned(), "1.5"));
        assert!(!logged_texts.remember("cfg:speed".to_owned(), "1.5"));
        assert!(logged_texts.remember("cfg:speed".to_owned(), "2.0"));
        assert_eq!(logged_texts.get(&"cfg:speed".to_owned()), Some("2.0"));
        let seen_keys = BTreeSet::new();
        logged_texts.forget_missing_keys(&seen_keys);
        assert!(logged_texts.is_empty());
    }

    /// A reveal flashes for its own seconds, then drops; its panel scrolls it
    /// into view once.
    #[test]
    fn a_reveal_flashes_for_its_seconds_and_scrolls_once() {
        let mut reveal = RevealSession::default();
        let started_at = pill_core::platform::Instant::now();
        assert!(
            reveal.poll_flash(started_at).is_none(),
            "no request, no flash"
        );
        reveal.start(
            RevealTarget::Asset("materials/cube.material".to_string()),
            started_at,
        );
        let (flash, remaining_fraction) = reveal
            .poll_flash(started_at)
            .expect("the flash just started");
        assert_eq!(
            flash.target,
            RevealTarget::Asset("materials/cube.material".to_string())
        );
        assert!(
            (remaining_fraction - 1.0).abs() < 0.01,
            "a fresh flash has all its time left: {remaining_fraction}"
        );
        assert!(!flash.has_scrolled, "the panel has not scrolled yet");
        flash.has_scrolled = true;
        let halfway_at = started_at
            .checked_add(std::time::Duration::from_secs_f32(
                REVEAL_FLASH_SECONDS * 0.5,
            ))
            .expect("a half-flash later is an instant");
        let (middle_flash, middle_remaining_fraction) = reveal
            .poll_flash(halfway_at)
            .expect("the flash runs halfway");
        assert!(
            (middle_remaining_fraction - 0.5).abs() < 0.05,
            "half the time is left at the half: {middle_remaining_fraction}"
        );
        assert!(middle_flash.has_scrolled, "the scroll is remembered");
        let expired_at = started_at
            .checked_add(std::time::Duration::from_secs_f32(
                REVEAL_FLASH_SECONDS + 0.05,
            ))
            .expect("after the flash is an instant");
        assert!(reveal.poll_flash(expired_at).is_none(), "the flash is over");
        assert!(
            reveal.current_flash.is_none(),
            "an expired flash is dropped"
        );

        let entity = Entity::from_raw(7, 0);
        reveal.start(RevealTarget::Entity(entity), started_at);
        let (entity_flash, _) = reveal
            .poll_flash(started_at)
            .expect("an entity flash starts");
        assert_eq!(entity_flash.target, RevealTarget::Entity(entity));
    }
}
