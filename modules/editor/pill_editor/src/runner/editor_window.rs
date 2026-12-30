//! The editor window's state and the code that opens it.
//!
//! # Responsibilities
//!
//! - Hold the state one editor frame reads and writes. That is the main window
//!   and the editor's GPU device, the host (which owns the project, the world
//!   and the shell session), the scene views and popout windows, the cameras,
//!   any drag in progress, and the caches the frame keeps.
//! - Create all of it in [`EditorWindow::open`]: the device, the overlay, the
//!   game window, the host with its modules, and the scene views.
//!
//! # Design
//!
//! The state is one struct because the frame's phases all work on one borrow
//! of it. The methods that use it live in the sibling modules, one per
//! concern. The fields are `pub(super)` so those modules can read them; a
//! getter for each field would only wrap plain data.

// Standard library
use std::cell::RefCell;
use std::rc::Rc;

// Current crate
use super::*;

use super::close_request::CloseRequestWatch;
use super::splash_window::{
    SplashWindow, CLOSING_SPLASH_DELAY_SECONDS, STARTUP_SPLASH_DELAY_SECONDS,
};
use super::windows::read_display_rectangle;

// =============================================================================
// Types
// =============================================================================

/// The editor's window, its host, and everything the frame loop owns.
pub(super) struct EditorWindow {
    /// The main window. It carries the game view's primary surface only when
    /// the game window could not be created. The shell's UI is drawn through
    /// an overlay rather than here: the composition visual on Windows, the
    /// floating window on Linux and the BSDs, and this window's own surface on
    /// macOS or when the overlay is refused.
    pub(super) window: Arc<Window>,
    /// The editor's own GPU device, which draws the UI; the project's
    /// renderer keeps its own device inside the host.
    pub(super) device: wgpu::Device,
    /// The queue of the editor's device.
    pub(super) queue: wgpu::Queue,
    /// The editor's instance, kept so the overlay and the popout surfaces can
    /// be created after the first frame.
    pub(super) instance: wgpu::Instance,
    /// The adapter the editor's device runs on, kept for those same late
    /// surfaces.
    pub(super) adapter: wgpu::Adapter,
    /// The host: the project, its world, its extensions, the shell module and
    /// the project's renderer.
    pub(super) host: RenderingHost,
    /// The scene views' child windows, in view-index order: each has its own
    /// camera and renderer surface. A slot is `None` when its window could not
    /// be created. The vector grows when the dock reports a view it does not
    /// hold yet.
    pub(super) views: Vec<Option<SceneView>>,
    /// The game viewport's window, when one could be created: it carries
    /// the primary surface, so the project's renderer presents the game
    /// view there. `None` leaves the primary on the main window.
    pub(super) game_surface: Option<SurfaceWindow>,
    /// The dock's rectangle for the game viewport body, in the shell's logical
    /// points, from the last placement. The game window is grown past it, and
    /// a pointer in that margin belongs to the shell's chrome.
    pub(super) game_body_rect: Option<ShellRect>,
    /// One window per popped-out tab, keyed by the tab's wire name. Each has
    /// its own swapchain and its own egui renderer, because the UI that draws
    /// into it is a separate pass.
    pub(super) popouts: std::collections::BTreeMap<String, PopoutWindow>,
    /// The editor's cameras, one per scene viewport. Navigation moves only the
    /// active viewport's camera, and a scene ray always projects through the
    /// camera of the view it was cast in. A play session does not touch them:
    /// a view moved while the game runs stays there after Stop.
    pub(super) cameras: Vec<SmoothedCamera>,
    /// The smooth view in progress per scene view, with the moment it started.
    /// A navigation axis click eases the camera into that axis's orthographic
    /// view over [`pill_editor_core::navigation::SMOOTH_VIEW_SECONDS`] instead
    /// of jumping there at once.
    pub(super) camera_snaps: Vec<Option<(pill_editor_core::navigation::CameraSnap, Instant)>>,
    /// Whether the game child window holds the keyboard and mouse: a left
    /// press in its window while a session plays starts it, and the release
    /// command, Stop, Pause, focus loss or a reload ends it.
    pub(super) game_input_captured: bool,
    /// Whether the engine's systems were paused when the last frame looked, so
    /// Pause is noticed exactly once.
    pub(super) last_paused: bool,
    /// The cursor the game view's window holds, as the editor last applied
    /// it: free and visible until a capture asks for more.
    pub(super) applied_game_cursor: pill_engine_core::CursorRequest,
    /// The viewport the last scene press activated. The gizmo, the camera
    /// shortcuts and the scripted viewport commands all address it.
    pub(super) active_view_index: usize,
    /// The camera navigation drag in progress, when one is.
    pub(super) camera_drag: Option<CameraDrag>,
    /// The RMB free-fly gesture in a scene view, from the press to its release.
    pub(super) camera_flight: Option<CameraFlight>,
    /// The fly-speed multiplier the editor settings file names, cached for the next
    /// flight.
    pub(super) fly_speed: f32,
    /// The multipliers on the mouse gestures, from the editor settings.
    pub(super) camera_speeds: CameraSpeeds,
    /// How long each kind of camera motion eases for, from the editor settings.
    pub(super) camera_smoothing: CameraSmoothing,
    /// Which free-fly movement keys are held.
    pub(super) flight_keys: FlightKeys,
    /// The previous frame's duration in seconds, for time-based flight motion.
    pub(super) frame_delta_seconds: f32,
    /// The keyboard modifiers held, as last reported by a modifiers event.
    pub(super) modifiers: KeyboardModifiers,
    /// The modifiers that were held when the last frame took its events, so
    /// the state the next frame's list starts from. A chord pressed and
    /// released within one frame is read correctly only from there.
    pub(super) frame_start_modifiers: KeyboardModifiers,
    /// The keymap preset the editor settings name. It decides which mouse chords
    /// the viewport navigation uses.
    pub(super) keymap: KeymapPreset,
    /// Whether each view's published camera binding is stale. Navigation marks
    /// it, and the next frame publishes the surface camera again.
    pub(super) camera_dirty: Vec<bool>,
    /// egui's own renderer on the editor's device.
    pub(super) egui_renderer: egui_wgpu::Renderer,
    /// The surface the UI is presented through: the composition overlay, the
    /// floating window, or the window's own surface. It stays `None` until one
    /// of them is created, and is left `None` when none of them works.
    pub(super) overlay: Option<OverlaySurface>,
    /// The frame index of the last overlay creation attempt, so the next
    /// retry waits 120 frames from it.
    ///
    /// Only the composition overlay is retried, and it is Windows-only, so the
    /// bookkeeping is compiled there alone.
    #[cfg(windows)]
    pub(super) overlay_retry_frame_index: u64,
    /// The editor's fallback context, used while no shell module is loaded.
    pub(super) fallback_context: egui::Context,
    /// Whether the fallback UI was reported already.
    pub(super) reported_fallback: bool,
    /// Where the fallback UI's Retry button was last reported, in points.
    pub(super) reported_retry_button_rect: Option<egui::Rect>,
    /// The window events not yet pushed into the engine's input.
    pub(super) pending_events: Vec<InputEvent>,
    /// The editor's own windows' events, not yet handed to the shell.
    pub(super) shell_events: Vec<InputEvent>,
    /// The pointer's last position over the editor's windows, in the main
    /// window's client pixels. The shell input carries it, so a release that
    /// arrives without a move still has a position.
    pub(super) shell_cursor: Option<pill_core::math::Vector2f>,
    /// The notices the editor publishes for the shell: the toast events and
    /// the Problems rows.
    pub(super) notices: EditorNotices,
    /// The last pointer position each scene window reported, in its own
    /// client-area physical pixels. It is `None` until that window reports its
    /// first move.
    pub(super) scene_cursor: Vec<Option<(f32, f32)>>,
    /// The pick request the last scene press queued, so only the answer to
    /// that press moves the selection. A later answer is ignored, and the
    /// press that grabbed a handle queues no pick at all.
    pub(super) press_pick: Option<PressPick>,
    /// The entities the renderer's outline set currently names, so the world
    /// resource is written once per selection change.
    pub(super) outlined_entities: Vec<Entity>,
    /// The selected entities as the last frame saw them, so a new selection
    /// clears the Console's selected rows.
    pub(super) last_selected_entities: Vec<Entity>,
    /// The selected asset as the last frame saw it, for the same reason.
    pub(super) last_selected_asset_path: Option<String>,
    /// The UI rectangles the shell reported last frame, in logical points.
    /// A click inside one belongs to the UI, not the scene.
    pub(super) overlay_regions: Vec<ShellRect>,
    /// The scene view rectangles the shell reported last frame, in logical
    /// points, one slot per view. The published viewport state names the
    /// active view's entry.
    pub(super) scene_rects: Vec<Option<ShellRect>>,
    /// The gizmo drag in progress, when one is.
    pub(super) gizmo_drag: Option<GizmoDrag>,
    /// The gizmo drawn in each scene view this frame, indexed by view. Each
    /// view sizes the handles for its own camera, and the hover test of a
    /// view runs against that view's exact handles, so the highlight cannot
    /// disagree with what is on screen. Empty while nothing is selected.
    pub(super) gizmo_views: Vec<ViewGizmo>,
    /// The active tool's element handles drawn this frame, in the tool's own
    /// report order. The hover, the press and the marquee all read them, so
    /// nothing acts on an element that is no longer drawn.
    pub(super) element_handles: Vec<tools::ElementHandle>,
    /// The kinds the active tool described this frame, which the marquee reads
    /// for its box-select rule.
    pub(super) element_kinds: Vec<tools::ElementKind>,
    /// What this frame's element handles point at, by handle id.
    pub(super) element_handle_map: gizmo::ElementHandleMap,
    /// The element handles the log last reported: the view they were projected
    /// in, and each element's screen position and selection. The lines appear
    /// when this changes, not every frame.
    pub(super) element_logged: Option<ElementLogSignature>,
    /// The marquee drag in progress, when one is.
    pub(super) marquee: Option<MarqueeDrag>,
    /// The handle under the pointer, when one is.
    pub(super) hovered_handle: Option<u32>,
    /// The handle hit radius as a fraction of the handle length, from the
    /// editor settings file: the hover test and the press share it.
    pub(super) gizmo_hit_radius: f32,
    /// The transform gizmo's scale, from the editor settings file: a multiplier
    /// on the handle length the geometry, the press's grab point and the
    /// hover test all measure from.
    pub(super) gizmo_scale: f32,
    /// Whether the editor settings file asks for rendered asset previews.
    pub(super) render_previews: bool,
    /// The preview images the renderer has not answered yet, keyed by the
    /// image id the preview request returned.
    pub(super) pending_preview_paths_by_image_id: std::collections::HashMap<u64, String>,
    /// Whether the drag guides were drawn last frame. The log line appears
    /// when this changes, not every frame.
    pub(super) gizmo_guides_drawn: Option<bool>,
    /// The last logged gizmo anchor header. The log line appears when it
    /// changes, and on the heartbeat.
    pub(super) gizmo_logged: Option<GizmoAnchorSignature>,
    /// The last logged gizmo drag label: its text and the rounded point it
    /// hangs above. A changed label logs once.
    pub(super) gizmo_label_logged: Option<(String, i32, i32)>,
    /// The asset browser's rows. They refresh on a cadence and at once after
    /// any file command, and the Assets tab draws them.
    pub(super) asset_entries: Vec<AssetListing>,
    /// The rows the last walk found, before the module roots' synthetic
    /// folders are added. The next walk is compared against this to tell
    /// whether the tree moved.
    pub(super) walked_asset_listings: Vec<AssetListing>,
    /// The live standalone asset types the create dialog offers.
    pub(super) standalone_types: Vec<StandaloneAssetType>,
    /// Whether a file command changed the tree. The next frame then refreshes
    /// the listing at once instead of waiting for the cadence.
    pub(super) asset_listing_dirty: bool,
    /// The file an OS drag is carrying over the editor, if one is. It is the
    /// subject of the drop preview.
    pub(super) drop_preview_path: Option<std::path::PathBuf>,
    /// The Systems tab's rows across frames: the access names resolve only
    /// when the registered system list changes.
    pub(super) systems_cache: pill_editor_core::editor_state::SystemsCache,
    /// The recovery document a previous run left behind. It is applied on the
    /// first frame where the shell's session exists.
    pub(super) recovery_document: Option<pill_editor_core::layout::RecoveryDocument>,
    /// The recovery document as it was last written, so an unchanged editor
    /// does not rewrite it.
    pub(super) written_recovery_text: Option<String>,
    /// When the arrangement, the selection and the scene were last compared
    /// with what is saved for recovery.
    pub(super) last_recovery_check_at: Option<Instant>,
    /// Whether the unsaved scene a previous run left was looked for.
    pub(super) scene_recovery_started: bool,
    /// Whether the main window currently takes IME input.
    pub(super) ime_allowed: bool,
    /// The caret rectangle the IME candidate window follows, in logical
    /// points.
    pub(super) ime_rect: Option<(f32, f32, f32, f32)>,
    /// The selected asset's detail for the Inspector's asset section.
    pub(super) asset_detail: Option<AssetDetail>,
    /// The path `asset_detail` was captured for, so the capture follows the
    /// selection without a disk read every frame.
    pub(super) asset_detail_path: Option<String>,
    /// The editor settings file's text and stamp, read again when the file moves.
    /// On a change, the live reader applies the history limits and the
    /// snapping steps.
    pub(super) editor_settings: StateFileWatch,
    /// The keybindings file: a change re-applies the preset and the overrides
    /// to the command registry.
    pub(super) keybindings: StateFileWatch,
    /// Whether the keybindings watcher has applied once. The first pass
    /// applies the editor's default preset even when there is no file, and
    /// until it has applied, the file is re-read every frame.
    pub(super) keybindings_applied: bool,
    /// The telemetry capture ring the Console tab reads.
    pub(super) log_buffer: pill_core::telemetry::capture::LogBuffer,
    /// The parsed editor settings document the snapshot's view and the scripted
    /// dump build on.
    pub(super) editor_settings_document: serde_json::Map<String, serde_json::Value>,
    /// The editor settings file's own document, before any live preview overlays
    /// it.
    pub(super) editor_settings_file_document: serde_json::Map<String, serde_json::Value>,
    /// The live setting previews the Editor Settings tab sent this frame.
    pub(super) editor_setting_previews: std::collections::BTreeMap<String, String>,
    /// The scene viewport's settings, resolved from the editor settings file: the
    /// camera's field of view, the background colour, and the grid's colour
    /// and line width. The camera bindings, the frame's background and the
    /// grid all read it.
    pub(super) viewport_settings: ViewportSettings,
    /// The theme the editor's UI paints with: the code default, merged with
    /// the user's file.
    pub(super) theme: pill_ui_theme::Theme,
    /// The generation of the theme the layers resolved to. It moves when a
    /// resolution changes the theme, and the shell installs the new theme
    /// only when it moves.
    pub(super) theme_generation: u64,
    /// The layers [`Self::theme`] was merged from, in apply order.
    pub(super) theme_layers: Vec<ThemeLayerSource>,
    /// The font bytes the layers resolved. The snapshot carries them beside
    /// the theme, so the shell installs both together.
    pub(super) theme_fonts: pill_editor_core::kit::style::ThemeFonts,
    /// What the last theme resolution read, so a poll only merges when a
    /// layer moved.
    pub(super) theme_watch: ThemeWatch,
    /// The theme generation the fallback context paints with, so the no-shell
    /// posture follows a theme change the same way the shell does.
    pub(super) fallback_theme_generation: u64,
    /// The project directory name the per-project editor settings are keyed by.
    pub(super) gizmo_project_name: Option<String>,
    /// The project's own name, as its settings file spells it. The window's
    /// title and the caption strip's right end both name it.
    pub(super) project_name: std::sync::Arc<str>,
    /// The gizmo settings last written to the editor settings file, so an
    /// unchanged tool writes nothing.
    pub(super) last_written_gizmo_settings: Option<GizmoSettings>,
    /// The hidden component gizmo types last written to the editor settings file,
    /// so an unchanged list writes nothing. `None` means the file has not been
    /// read yet, which is how the first frame knows not to write its empty
    /// list over the file's.
    pub(super) last_written_hidden_gizmo_types: Option<Vec<String>>,
    /// Whether the main window currently has focus.
    pub(super) focused: bool,
    /// Whether the platform reports the main window as fully covered by other
    /// windows. A frame is not redrawn while it is.
    pub(super) occluded: bool,
    /// The screen position and size the floating overlay window was last
    /// given, in physical pixels. Only the floating posture has one: that
    /// window is not a child of the editor's, so nothing moves it along with
    /// the editor.
    pub(super) overlay_placement: Option<(i32, i32, u32, u32)>,
    /// The main window's client size in physical pixels.
    pub(super) size: (u32, u32),
    /// The size the surfaces are configured for, last applied. A size the
    /// window reports reaches them once, on the frame that draws at it, so a
    /// burst of size events costs one reconfiguration.
    pub(super) applied_size: Option<(u32, u32)>,
    /// Whether the window still wears the system's title bar and borders, as it
    /// does until the editor's first frame is presented.
    pub(super) has_system_frame: bool,
    /// Where the window is, as the next run opens it. While the window is
    /// maximized this keeps the rectangle it returns to.
    pub(super) window_placement: WindowPlacement,
    /// How many frames still run behind the splash before the editor presents
    /// its first one.
    pub(super) settling_frame_count: u32,
    /// The border-band resize the pointer is driving, while the button is held.
    pub(super) resize_drag: Option<pill_editor_core::window_resize::ResizeDrag>,
    /// Where the left button went down, in the client area's physical pixels.
    /// A border-band resize anchors here: the shell reports the band's drag only
    /// after the pointer has moved, and the window has to follow from the press.
    pub(super) press_pointer: Option<pill_core::math::Vector2f>,
    /// Whether the left button is held down.
    pub(super) left_button_down: bool,
    /// Whether the shell received the press of the left button that is held
    /// now, from any window. While it holds the press, the game window's
    /// pointer events go to the shell too, so a splitter drag that ends over
    /// the game view still delivers its moves and its release to egui.
    pub(super) shell_holds_left_button: bool,
    /// The window's scale factor: how many physical pixels one logical point
    /// covers.
    pub(super) scale_factor: f32,
    /// The editor frames run since startup.
    pub(super) frame_index: u64,
    /// When the last frame started, for the smoothed FPS.
    pub(super) last_frame_started_at: Option<Instant>,
    /// When the heartbeat last printed. It fires every 210 frames or every two
    /// seconds, whichever comes first, so a slow run (the benchmark's debug
    /// posture) still reports inside its window.
    pub(super) last_heartbeat_at: Option<Instant>,
    /// The smoothed frame rate, logged with the heartbeat.
    pub(super) fps: f32,
    /// When the run started. The test deadline is measured from here.
    pub(super) started_at: Instant,
    /// Whether egui claimed the pointer in the last frame. A change is logged,
    /// so a suite can see the routing decision.
    pub(super) claimed_pointer: bool,
    /// Whether egui claimed the keyboard in the last frame.
    pub(super) claimed_keyboard: bool,
    /// Whether a text field of the main window or a popped-out one held the
    /// focus in the last frame. Shortcuts that would type or edit text then
    /// stand down.
    pub(super) text_field_focused: bool,
    /// The cursor egui asked for in the last frame. A change is logged once
    /// rather than every frame, which is how a suite sees a splitter's widened
    /// grab band ask for its resize cursor.
    pub(super) last_cursor: egui::CursorIcon,
    /// The scripted command channel, when the environment names one.
    pub(super) test_channel: Option<TestChannel>,
    /// A scripted left-button drag in progress, when one is.
    pub(super) scripted_drag: Option<ScriptedDrag>,
    /// Whether a `dump render_graph` asked for a capture and is waiting for the
    /// next drawn frame to write it.
    pub(super) pending_render_graph_dump: bool,
    /// The scene title last reported, so the log names each state the
    /// document went through once instead of every frame.
    pub(super) scene_title: String,
    /// Quit after this many seconds, when the environment asks for it.
    pub(super) test_seconds: Option<f64>,
    /// A quit the scripted channel or the deadline asked for.
    pub(super) quit_requested: bool,
    /// When the loop draws next.
    pub(super) cadence: RedrawCadence,
    /// What has asked for the next frame since the last one ran.
    pub(super) demand: FrameDemand,
    /// The decision the last frame left for the loop.
    pub(super) next_wake: FrameWake,
    /// egui's own repaint request from the last shell pass.
    pub(super) repaint_after: Option<Duration>,
    /// What asked for the last frame, kept for the cadence dump.
    pub(super) last_demand: FrameDemand,
    /// The entity badges this frame's scene views draw:
    /// every visible view's entities, projected to logical points.
    pub(super) badges: Vec<ShellBadge>,
    /// The icon sheet every badge is sampled from, built once on the first
    /// frame and kept for the session.
    pub(super) icon_sheet: Option<pill_editor_core::icon_sheet::IconSheet>,
    /// Whether the sheet was rasterized already, so a face that failed to load
    /// is not retried every frame.
    pub(super) icon_sheet_built: bool,
    /// How many surfaces and icons were published last, so the log reports a
    /// change rather than every frame.
    pub(super) published_icon_quad_counts: Option<(usize, usize)>,
    /// The badge the pointer was over on the shell's last pass.
    pub(super) hot_badge: Option<Entity>,
    /// The badge being pressed on the shell's last pass.
    pub(super) pressed_badge: Option<Entity>,
    /// The badge state the last publish reported, so the log reports a change
    /// rather than every frame.
    pub(super) published_badge_state: Option<(Option<Entity>, Option<Entity>)>,
    /// Whether the last decision left the loop polling. The
    /// `[editor] frame idle` line appears once per transition.
    pub(super) polling: bool,
    /// The most expensive frame drawn while polling since the last heartbeat,
    /// in milliseconds. It is the measured cost of an idle frame.
    pub(super) idle_frame_millis_max: f32,
    /// The snapshot field whose change last asked for a frame. The log names a
    /// churning reason once rather than every frame.
    pub(super) snapshot_changed_field: Option<String>,
    /// One liveness marker per module that registered a panel, an editor API
    /// callback or a command set. The executable holds the strong handle and
    /// drops it when the module reloads. That is what makes the module's panels
    /// read "module not loaded" and keeps its callbacks from being called. The
    /// module itself only queues requests.
    pub(super) module_markers: std::collections::HashMap<String, Arc<ModuleLiveness>>,
    /// The newest request per panel id, kept so a panel can be registered
    /// again after an unload without the module running.
    pub(super) panel_requests: Vec<PanelRequest>,
}

/// How many frames the editor runs behind the splash before it presents one.
///
/// The first pass measures the dock and the text it centres, and the second
/// draws with those sizes while the renderer fills the scene windows, which the
/// first one placed. The frame after them has every part in its place.
pub(super) const SETTLING_FRAME_COUNT: u32 = 2;

/// How many font families a theme file may name, in
/// [`ThemeFonts`](pill_editor_core::kit::style::ThemeFonts) order.
pub(super) const THEME_FONT_FAMILY_COUNT: usize = 4;

/// What the last theme resolution read.
///
/// The executable resolves the theme itself, from the `theme` setting and
/// the user's file it names. Keeping what each read produced lets a poll skip
/// the merge when nothing moved.
#[derive(Default)]
pub(super) struct ThemeWatch {
    /// The editor setting's value, as last resolved.
    pub(super) selection: UserThemeSelection,
    /// The user file's metadata when it was last read.
    pub(super) user_stamp: FileStamp,
    /// The legacy name already reported, so one value logs once.
    pub(super) legacy_logged: Option<String>,
    /// The file each family's font is read from, as last resolved (body,
    /// display, monospace, semibold).
    pub(super) font_paths: [Option<std::path::PathBuf>; THEME_FONT_FAMILY_COUNT],
    /// The font files' metadata when they were last read.
    pub(super) font_stamps: [FileStamp; THEME_FONT_FAMILY_COUNT],
    /// The font bytes the files gave, as last installed.
    pub(super) fonts: pill_editor_core::kit::style::ThemeFonts,
    /// The refusal text last logged per input (a layer, a merge result or a
    /// font file), so a poll that re-reads an unchanged broken file stays
    /// quiet and only a different text logs again.
    pub(super) logged_refusal_texts_by_input: std::collections::HashMap<String, String>,
}
impl ThemeWatch {
    /// Records `refusal_text` for `input_key` and returns whether the caller
    /// should log it: `true` for the first refusal and for one whose text
    /// changed, and `false` for a repeat.
    pub(super) fn record_refusal(&mut self, input_key: &str, refusal_text: &str) -> bool {
        if self
            .logged_refusal_texts_by_input
            .get(input_key)
            .map(String::as_str)
            == Some(refusal_text)
        {
            return false;
        }
        self.logged_refusal_texts_by_input
            .insert(input_key.to_string(), refusal_text.to_string());
        true
    }

    /// Forgets the refusal logged for `input_key`, after the input read
    /// cleanly or its file moved, so the same refusal logs again later.
    pub(super) fn clear_refusal(&mut self, input_key: &str) {
        self.logged_refusal_texts_by_input.remove(input_key);
    }
}
/// A scripted left-button drag in progress: where the press goes, where the
/// pointer moves to, and how far along the drag is.
///
/// A drag needs one stage per frame (press, move, release) because egui only
/// reports a drag when the pointer moves while the button is held across
/// frames. A press and a release inside the same frame count as a click.
pub(super) struct ScriptedDrag {
    /// The press position, in the main window's client pixels.
    pub(super) press_position: (f32, f32),
    /// The position the single move goes to.
    pub(super) move_position: (f32, f32),
    /// How far along the drag is.
    pub(super) stage: ScriptedDragStage,
    /// Whether the button stays down after the move, until a scripted
    /// `drag release` clears this.
    pub(super) is_held: bool,
}

/// The stage a [`ScriptedDrag`] is waiting to inject, one per frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ScriptedDragStage {
    /// The pointer has not gone down yet.
    Press,
    /// The button is down and the pointer has not moved yet.
    Move,
    /// The move has been injected and the button is still down.
    Release,
}

/// What the element handle log last reported: the scene view the handles were
/// projected in, then each element's id, its pixels in that view and whether
/// the selection holds it. The rows are logged again only when this changes.
pub(super) type ElementLogSignature = (usize, Vec<(u64, i32, i32, bool)>);

/// What the gizmo anchor log last reported: the entity, the mode, the space,
/// the tool frame's name, the anchor's pixels, the bits of the scale the handles
/// were built at and whether snapping is on. The
/// line is logged again when any of these changes, so a toggle shows on its
/// own frame instead of at the heartbeat.
pub(super) type GizmoAnchorSignature = (
    Entity,
    GizmoMode,
    GizmoSpace,
    Option<String>,
    i32,
    i32,
    u32,
    bool,
);

/// A marquee drag in progress: where the press in empty space went down, where
/// the pointer is now, and whether it has moved far enough to be a drag.
///
/// A candidate that never becomes live is a click on empty space, so the
/// release still asks the scene what is under the pixel.
pub(super) struct MarqueeDrag {
    /// The scene view the drag belongs to.
    pub(super) view_index: usize,
    /// The press position, in that view's own pixels.
    pub(super) press_position: (f32, f32),
    /// The pointer's latest position, in the same pixels.
    pub(super) pointer_position: (f32, f32),
    /// Whether the pointer has passed the drag threshold.
    pub(super) live: bool,
}

/// The RMB free-fly gesture in one scene view: the press that may start it,
/// the pointer's last position and the transient speed multiplier the wheel
/// tunes until release.
pub(super) struct CameraFlight {
    /// The scene view whose camera the gesture steers.
    pub(super) view_index: usize,
    /// Where the RMB press went down, in that view's own pixels.
    pub(super) press_point: (f32, f32),
    /// The last pointer position the look delta was measured from.
    pub(super) last_point: (f32, f32),
    /// Whether the pointer moved past the click distance and the flight is
    /// steering the camera (and the cursor is confined).
    pub(super) flying: bool,
    /// The speed multiplier during this flight.
    pub(super) fly_speed: f32,
    /// Whether the wheel changed the multiplier during this flight.
    pub(super) speed_changed: bool,
}

/// Which free-fly movement keys are held, as the keyboard events reported.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct FlightKeys {
    /// W held.
    pub(super) forward_held: bool,
    /// S held.
    pub(super) back_held: bool,
    /// D held.
    pub(super) right_held: bool,
    /// A held.
    pub(super) left_held: bool,
    /// E held.
    pub(super) up_held: bool,
    /// Q held.
    pub(super) down_held: bool,
}

impl FlightKeys {
    /// Records a movement key's press or release; any other key is ignored.
    pub(super) fn set_key(&mut self, key: KeyCode, pressed: bool) {
        match key {
            KeyCode::KeyW => self.forward_held = pressed,
            KeyCode::KeyS => self.back_held = pressed,
            KeyCode::KeyD => self.right_held = pressed,
            KeyCode::KeyA => self.left_held = pressed,
            KeyCode::KeyE => self.up_held = pressed,
            KeyCode::KeyQ => self.down_held = pressed,
            _ => {}
        }
    }

    /// Returns the flight axes the held keys mean.
    pub(super) fn axes(&self) -> FlyAxes {
        fn compute_axis(positive_key_held: bool, negative_key_held: bool) -> f32 {
            if positive_key_held {
                1.0
            } else if negative_key_held {
                -1.0
            } else {
                0.0
            }
        }
        FlyAxes {
            forward_axis: compute_axis(self.forward_held, self.back_held),
            right_axis: compute_axis(self.right_held, self.left_held),
            up_axis: compute_axis(self.up_held, self.down_held),
        }
    }

    /// Sets the held keys from a signed set of axes, for the scripted channel.
    pub(super) fn set_axes(&mut self, flight_axes: FlyAxes) {
        self.forward_held = flight_axes.forward_axis > 0.0;
        self.back_held = flight_axes.forward_axis < 0.0;
        self.right_held = flight_axes.right_axis > 0.0;
        self.left_held = flight_axes.right_axis < 0.0;
        self.up_held = flight_axes.up_axis > 0.0;
        self.down_held = flight_axes.up_axis < 0.0;
    }

    /// Releases every movement key.
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }
}

impl EditorWindow {
    /// Creates the window, the editor's device, the host and the views.
    ///
    /// Returns `None` when the person closed the window, or pressed Ctrl+C in
    /// the terminal, while the host was starting: the running build is stopped,
    /// and there is no editor to run.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::WindowCreation`] when the main window cannot be
    /// created. Returns [`EditorError::AdapterRequest`] or
    /// [`EditorError::DeviceRequest`] when the editor's GPU device cannot be
    /// set up. Returns [`EditorError::Host`] or [`EditorError::Renderer`]
    /// when the project, its modules and the renderer cannot start.
    pub(super) fn open(
        event_loop: &ActiveEventLoop,
        log_buffer: pill_core::telemetry::capture::LogBuffer,
    ) -> Result<Option<EditorWindow>, EditorError> {
        // Step 1: the main window. A minimum size keeps an accidental drag of
        // the window's own edge from squeezing the dock unusable.
        //
        // The window starts with the system frame. While the splash is up
        // nothing else draws a title strip, and a load that builds modules can
        // take a minute, so the minimize and close buttons stay where the
        // person expects them. The first frame of the editor takes the system
        // frame away: from then on the shell draws the title strip, its buttons and
        // the edges a drag resizes from, and the window is frameless.
        //
        // It opens where the last run left it, unless the display it was on is
        // gone.
        let displays: Vec<WindowRect> = event_loop
            .available_monitors()
            .map(|monitor| read_display_rectangle(&monitor))
            .collect();
        let saved_placement = pill_editor_core::layout::load_window_placement()
            .filter(|window_placement| window_placement.is_reachable_on(&displays));
        let initial_size: winit::dpi::Size = match saved_placement {
            Some(window_placement) => PhysicalSize::<u32>::from(window_placement.size).into(),
            None => INITIAL_WINDOW_SIZE.into(),
        };
        let saved_position = saved_placement.and_then(|window_placement| window_placement.position);
        // A scripted run shows its window without activating it, so a suite
        // running in the background leaves the focus with the person at the
        // machine. Windows draws such a window the same way; winit's Windows
        // backend shows it with `SW_SHOWNOACTIVATE` instead of `SW_SHOW`.
        let window_is_activated = !test_channel::scripted_channel_is_open();
        let window_attributes = Window::default_attributes()
            .with_title(pill_editor_core::brand::PILL_EDITOR_WINDOW_TITLE)
            .with_inner_size(initial_size)
            .with_min_inner_size(MINIMUM_WINDOW_SIZE)
            .with_decorations(true)
            .with_resizable(true)
            .with_active(window_is_activated)
            .with_visible(false)
            .with_window_icon(window_icon::window_icon());
        let window_attributes = match saved_position {
            Some(position) => {
                window_attributes.with_position(PhysicalPosition::<i32>::from(position))
            }
            None => window_attributes,
        };
        // The taskbar's button is the window's big icon, which winit sets only
        // when it is asked for separately. Without it Windows takes the icon
        // the build script links into the executable instead, and the window's
        // own 256-pixel render never reaches the taskbar.
        #[cfg(windows)]
        let window_attributes = window_attributes.with_taskbar_icon(window_icon::taskbar_icon());
        // A Wayland desktop finds the window's desktop entry, and the icon the
        // entry names, by the window's app id, and an X11 one by its class.
        // winit has no app id unless it is given one, and falls back to the
        // binary's file name for the class, so the entry's name is given here
        // for both.
        #[cfg(all(unix, not(target_os = "macos")))]
        let window_attributes = {
            use winit::platform::wayland::WindowAttributesExtWayland;
            window_attributes.with_name(window_icon::APPLICATION_ID, window_icon::APPLICATION_ID)
        };
        let window = Arc::new(
            event_loop
                .create_window(window_attributes)
                .map_err(|source| EditorError::WindowCreation { source })?,
        );
        // The window is on screen before the splash can draw, because the splash
        // needs the graphics device. It is shown in the splash's own colour, so
        // that wait is not a white window. The system measures only a shown
        // window, so it is shown now and revealed once it has its place.
        window_frame::set_background(&window, pill_editor_core::style::panel());
        window_frame::conceal(&window);
        window.set_visible(true);
        // The icons a platform takes only from a window that exists: the
        // Dock's on macOS, the toplevel's on a native Wayland session.
        window_icon::install_platform_icon(&window);
        // The initial size is the editor's, which takes over the system frame's
        // space. During the splash the frame has to fit in it as well.
        let frameless_size = initial_size.to_physical::<u32>(window.scale_factor());
        let framed_content_size = window.inner_size();
        let (_, framed_visible_size) = system_frame::measure_visible_rectangle(&window);
        let fit_in_frame = |length: u32, visible_length: u32, content_length: u32| {
            length.saturating_sub(visible_length.saturating_sub(content_length))
        };
        // The smallest size is the frameless window's too. Left as it is, it would
        // make a window saved at that size open larger by the frame.
        let minimum_size = MINIMUM_WINDOW_SIZE.to_physical::<u32>(window.scale_factor());
        window.set_min_inner_size(Some(PhysicalSize::new(
            fit_in_frame(
                minimum_size.width,
                framed_visible_size.width,
                framed_content_size.width,
            ),
            fit_in_frame(
                minimum_size.height,
                framed_visible_size.height,
                framed_content_size.height,
            ),
        )));
        let _ = window.request_inner_size(PhysicalSize::new(
            fit_in_frame(
                frameless_size.width,
                framed_visible_size.width,
                framed_content_size.width,
            ),
            fit_in_frame(
                frameless_size.height,
                framed_visible_size.height,
                framed_content_size.height,
            ),
        ));
        if let Some(position) = saved_position {
            system_frame::move_visible_rectangle_to(&window, position);
        }
        let window_placement = saved_placement.unwrap_or_else(|| {
            let (visible_position, visible_size) = system_frame::measure_visible_rectangle(&window);
            WindowPlacement::new(visible_position.map(Into::into), visible_size.into())
        });
        if window_placement.is_maximized {
            window.set_maximized(true);
        }
        let content_size = window.inner_size();
        let splash_size = (content_size.width.max(1), content_size.height.max(1));
        let splash_scale_factor = window.scale_factor() as f32;
        // Step 1b: the window's own frame, where the platform draws one. On
        // Windows the desktop compositor rounds the corners and draws the
        // one-pixel border, in the theme's line colour; elsewhere this does
        // nothing. It runs again whenever the theme resolves to something new,
        // and again when the system frame is removed.
        window_frame::apply(
            &window,
            window_frame::to_border_color(&pill_editor_core::style::palette()),
        );
        window_frame::reveal(&window);
        // Step 2: the editor's own instance, adapter and device. The UI is
        // drawn through the overlay surface: a DirectComposition visual on
        // Windows, a floating window on Linux and the BSDs, and the window's
        // own surface on macOS or when the other two are refused.
        // DirectComposition works over DX12, so Windows alone asks the
        // instance for DX12; every other platform asks for its own backends.
        // The project's renderer keeps its own instance inside the host.
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            #[cfg(windows)]
            backends: wgpu::Backends::DX12,
            #[cfg(target_os = "macos")]
            backends: wgpu::Backends::METAL,
            #[cfg(all(unix, not(target_os = "macos")))]
            backends: wgpu::Backends::VULKAN | wgpu::Backends::GL,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::default(),
            compatible_surface: None,
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))
        .map_err(|source| EditorError::AdapterRequest { source })?;
        let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("pill editor (egui)"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::default(),
            memory_hints: wgpu::MemoryHints::default(),
            trace: wgpu::Trace::Off,
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
        }))
        .map_err(|source| EditorError::DeviceRequest { source })?;
        // Step 3: the UI's renderer and the overlay, best effort. The overlay
        // must exist before the project's renderer creates its swapchain on
        // this window. A DirectComposition target cannot be created for a
        // window that is already composed, and attaching the renderer composes
        // it (`DCOMPOSITION_ERROR_WINDOW_ALREADY_COMPOSED`). Without any
        // overlay the UI is not drawn at all. The refusal is logged, and on
        // Windows the composition overlay is tried again every 120 frames.
        let egui_renderer = egui_wgpu::Renderer::new(
            &device,
            EDITOR_FORMAT,
            egui_wgpu::RendererOptions::default(),
        );
        let no_overlay = no_overlay_requested();
        let overlay = create_overlay(
            event_loop,
            no_overlay,
            &instance,
            &adapter,
            &device,
            Arc::clone(&window),
            splash_size,
        );
        // Step 4: the game viewport's window first - it carries the primary
        // surface, so the project renders through its own camera into a
        // child window the Game tab shows through. A refusal leaves the
        // primary on the main window and the Game tab merely mirrors what is
        // already drawn there.
        let game_surface = SurfaceWindow::open(event_loop, &window, "Pill Editor Game", "game")
            .map_err(|error| {
                warn!(
                    target: telemetry_target::EDITOR,
                    error = %error,
                    "game view window refused; the primary surface stays on the main window"
                )
            })
            .ok();
        let (primary_window, primary_size) = match &game_surface {
            Some(game) => (Arc::clone(&game.window), game.size()),
            None => (Arc::clone(&window), splash_size),
        };
        // Step 4b: the host: the project, its extensions and the egui shell
        // module, with the renderer attached to the primary window.
        let host_configuration = HostConfig::from_environment_for_editor_frontend("egui")
            .map_err(pill_core::error::HostError::from)?;
        // The window names the project, as the project's own settings file
        // spells it; the open scene is the document's state and is reported
        // through the scene-title log instead.
        window.set_title(&format!("Pill - {}", host_configuration.name));
        let project_name: std::sync::Arc<str> =
            std::sync::Arc::from(host_configuration.name.as_str());
        let (mut host, overlay, egui_renderer) = {
            // Step 4c: the splash. The host's start blocks in a cargo wait, so
            // the splash draws from inside the start. The tick must outlive the
            // call, so the splash owns the overlay and the egui renderer until
            // the host returns them for the editor's own frame.
            let splash = Rc::new(RefCell::new(SplashWindow::new(
                splash_size,
                splash_scale_factor,
                overlay,
                device.clone(),
                queue.clone(),
                egui_renderer,
                STARTUP_SPLASH_DELAY_SECONDS,
                false,
            )));
            let splash_for_tick = Rc::clone(&splash);
            // The splash follows the window rather than the size it opened at:
            // with the system frame up, the person can maximize or drag the
            // window while the modules build, and a splash sized for the old
            // window would leave the new area empty.
            let window_for_tick = Arc::clone(&window);
            // The event loop is not running, so a click on the window's close
            // button is noticed here rather than as a winit event.
            let close_request_watch = Rc::new(CloseRequestWatch::new(Arc::clone(&window)));
            let close_request_watch_in_tick = Rc::clone(&close_request_watch);
            let is_start_cancelled = |close_request_watch: &CloseRequestWatch| {
                close_request_watch.is_close_requested()
                    || super::terminal_interrupt::is_requested()
            };
            let mut is_stopping = false;
            let drawn_frame_count = std::rc::Rc::new(std::cell::Cell::new(0_u32));
            let drawn_frame_count_in_tick = std::rc::Rc::clone(&drawn_frame_count);
            let tick = Box::new(move || {
                super::window_messages::pump_window_messages();
                if is_stopping {
                    return;
                }
                // The window goes at once; the host's start then fails on the
                // stopped build and returns.
                if is_start_cancelled(&close_request_watch_in_tick) {
                    is_stopping = true;
                    debug!(
                        target: telemetry_target::EDITOR,
                        "asked to leave during the start; stopping the build"
                    );
                    window_for_tick.set_visible(false);
                    pill_development_host::stop_builds_for_exit();
                    return;
                }
                let inner_size = window_for_tick.inner_size();
                let mut splash = splash_for_tick.borrow_mut();
                splash.resize((inner_size.width.max(1), inner_size.height.max(1)));
                splash.draw();
                drawn_frame_count_in_tick.set(drawn_frame_count_in_tick.get() + 1);
            });
            let host_start = pill_development_host::setup_rendering_with_tick(
                host_configuration,
                primary_window,
                primary_size.0,
                primary_size.1,
                tick,
            );
            // A stopped start usually fails on the cancelled build, and that
            // failure is not worth reporting. One cancelled after its last
            // build still returns a host, which is released here.
            if is_start_cancelled(&close_request_watch) {
                window.set_visible(false);
                drop(host_start);
                debug!(target: telemetry_target::EDITOR, "start cancelled");
                return Ok(None);
            }
            let host = host_start?;
            let splash = Rc::into_inner(splash)
                .expect("the splash tick is dropped with the start")
                .into_inner();
            let splash_was_shown = splash.has_presented_frame();
            let (overlay, egui_renderer) = splash.into_ui_parts();
            if splash_was_shown {
                debug!(
                    target: telemetry_target::EDITOR,
                    modules = pill_development_host::startup_progress::snapshot().modules.len(),
                    frames = drawn_frame_count.get(),
                    "splash hidden"
                );
            }
            (host, overlay, egui_renderer)
        };
        // Step 4d: the editor opens at the size the window has now. The person
        // may have resized or maximized it, or moved it to another display,
        // while the modules built. The system frame stays until the first frame
        // of the editor is ready to fill its place too.
        let (_, visible_size) = system_frame::measure_visible_rectangle(&window);
        let size = (visible_size.width.max(1), visible_size.height.max(1));
        let scale_factor = window.scale_factor() as f32;
        // Logged only now, because the host's start applies the project's log
        // levels.
        debug!(
            target: telemetry_target::EDITOR,
            restored = saved_placement.is_some(),
            maximized = window_placement.is_maximized,
            "window placed"
        );
        if let Some(overlay) = &overlay {
            debug!(
                target: telemetry_target::EDITOR,
                window_surface = matches!(overlay.mode(), OverlayMode::WindowSurface),
                floating = matches!(overlay.mode(), OverlayMode::Floating),
                "overlay posture"
            );
        }
        debug!(
            target: telemetry_target::EDITOR,
            detached = game_surface.as_ref().is_some_and(|game| game.detached),
            width = primary_size.0,
            height = primary_size.1,
            "game surface attached"
        );
        // The gizmo tool's starting state: the project's own remembered
        // choice, the file's last-used values, or the defaults. The project's
        // directory name keys the per-project entry, and the executable is the
        // one place that knows it.
        let gizmo_project_name = std::env::var("PROJECT_PATH").ok().and_then(|path| {
            std::path::Path::new(&path)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
        });
        let gizmo_settings = match &gizmo_project_name {
            Some(project) => read_gizmo_settings(&layout_directory(), project),
            None => GizmoSettings::default(),
        };
        let viewport_settings = read_viewport_settings(&layout_directory());
        // The frontend owns the drags. The tool's mode, space and snapping
        // change through the shortcuts, the scripted channel and the recorded
        // `SetGizmoSettings` edits; the file's settings stand until one of them
        // changes something.
        let world = host.host_mut().engine_mut().world_mut();
        ensure_resource_with(world, || GizmoState {
            settings: gizmo_settings,
            tool_frame: None,
        });
        // The command resources the asset actions and the scripted channel
        // queue into: the registry, the inbox, the pending batches, the undo
        // history, the entity-pick request and the scene session. The shell
        // re-claims the same set on load.
        ensure_command_resources(world);
        // The `.theme` type is registered here even when the project installs
        // no theme, so the Assets tab can always create and show one.
        pill_ui_theme::register(world);
        // The Console tab's history and filters, filled each frame from the
        // telemetry capture ring.
        ensure_resource::<ConsoleState>(world);
        // The module panels: the registry, the queue modules register
        // through and the commands a panel asked for. All three exist before
        // the first frame, so a request a module queued at load has somewhere
        // to be bound and the shell has something to draw from.
        ensure_resource::<PanelRegistry>(world);
        ensure_resource::<PanelRegistrations>(world);
        ensure_resource::<PanelCommands>(world);
        // The shell's side of the OS clipboard: the shell queues a request
        // and the runner carries it out at the frame boundary, through the
        // Win32 clipboard on Windows and the session's clipboard tool
        // elsewhere.
        ensure_resource::<EditorClipboard>(world);
        // Step 5: the scene views' child windows and their renderer
        // surfaces, each with its own camera (navigation moves the active
        // viewport's). They start hidden: the first presented frame places the
        // first one at the dock's rectangle, or at the default layout's centre
        // while no shell reports the dock, and the others show when the dock
        // shows their tabs.
        let cameras = vec![SmoothedCamera::default(); DEFAULT_SCENE_VIEW_COUNT];
        let camera_snaps = vec![None; DEFAULT_SCENE_VIEW_COUNT];
        let mut views: Vec<Option<SceneView>> =
            (0..DEFAULT_SCENE_VIEW_COUNT).map(|_| None).collect();
        for view in 0..DEFAULT_SCENE_VIEW_COUNT {
            let Some(mut scene) = SceneView::open(event_loop, &window, view) else {
                continue;
            };
            scene.attach(&mut host, cameras[view].displayed(), viewport_settings.fov);
            views[view] = Some(scene);
        }
        // The editor starts in edit mode. The project's game systems and its
        // scripts stay still until the person presses Play, while the systems
        // that opted in to edit mode keep running - the shell's pass, the
        // renderer's frame build and the gizmo pass.
        host.host_mut()
            .engine_mut()
            .set_run_mode(pill_engine_core::RunMode::Editing);
        // The scene viewport's settings reach the renderer through the surface
        // camera resource: the grid starts on because its colour's alpha starts
        // above zero, and the viewport's background and grid colours come from
        // the editor settings file. The scene menu's Grid row and the viewport
        // toolbar's grid colour field toggle it by writing the grid colour's
        // alpha.
        {
            let world = host.host_mut().engine_mut().world_mut();
            let surface_cameras = ensure_resource::<SurfaceCameras>(world);
            write_viewport_settings(surface_cameras, &viewport_settings);
        }
        let mut editor = EditorWindow {
            window,
            device,
            queue,
            instance,
            adapter,
            host,
            views,
            game_surface,
            game_body_rect: None,
            popouts: std::collections::BTreeMap::new(),
            cameras,
            camera_snaps,
            game_input_captured: false,
            last_paused: false,
            applied_game_cursor: pill_engine_core::CursorRequest {
                mode: pill_engine_core::CursorMode::Free,
                visible: true,
            },
            active_view_index: 0,
            camera_drag: None,
            camera_flight: None,
            fly_speed: editor_settings::FLY_SPEED_DEFAULT,
            camera_speeds: CameraSpeeds::default(),
            camera_smoothing: CameraSmoothing::default(),
            flight_keys: FlightKeys::default(),
            frame_delta_seconds: 0.0,
            modifiers: KeyboardModifiers::default(),
            frame_start_modifiers: KeyboardModifiers::default(),
            keymap: KeymapPreset::default(),
            camera_dirty: vec![true; DEFAULT_SCENE_VIEW_COUNT],
            egui_renderer,
            overlay,
            #[cfg(windows)]
            overlay_retry_frame_index: 0,
            fallback_context: {
                // The fallback draws the same theme as the shell, so a
                // missing shell module does not flip the look.
                let fallback_context = egui::Context::default();
                pill_editor_core::style::apply_current_theme(&fallback_context);
                fallback_context
            },
            reported_fallback: false,
            reported_retry_button_rect: None,
            pending_events: Vec::new(),
            shell_events: Vec::new(),
            shell_cursor: None,
            notices: EditorNotices::default(),
            scene_cursor: vec![None; DEFAULT_SCENE_VIEW_COUNT],
            press_pick: None,
            outlined_entities: Vec::new(),
            last_selected_entities: Vec::new(),
            last_selected_asset_path: None,
            overlay_regions: Vec::new(),
            scene_rects: Vec::new(),
            gizmo_drag: None,
            gizmo_views: Vec::new(),
            element_handles: Vec::new(),
            element_kinds: Vec::new(),
            element_handle_map: gizmo::ElementHandleMap::new(),
            element_logged: None,
            marquee: None,
            hovered_handle: None,
            gizmo_hit_radius: GIZMO_HIT_RADIUS_DEFAULT,
            gizmo_scale: GIZMO_SCALE_DEFAULT,
            render_previews: false,
            pending_preview_paths_by_image_id: std::collections::HashMap::new(),
            badges: Vec::new(),
            icon_sheet: None,
            icon_sheet_built: false,
            published_icon_quad_counts: None,
            hot_badge: None,
            pressed_badge: None,
            published_badge_state: None,
            gizmo_guides_drawn: None,
            gizmo_logged: None,
            gizmo_label_logged: None,
            asset_entries: Vec::new(),
            walked_asset_listings: Vec::new(),
            standalone_types: Vec::new(),
            asset_listing_dirty: true,
            drop_preview_path: None,
            systems_cache: pill_editor_core::editor_state::SystemsCache::default(),
            recovery_document: pill_editor_core::layout::read_recovery(),
            written_recovery_text: None,
            last_recovery_check_at: None,
            scene_recovery_started: false,
            ime_allowed: false,
            ime_rect: None,
            asset_detail: None,
            asset_detail_path: None,
            editor_settings: StateFileWatch::new(layout_directory().join(EDITOR_SETTINGS_FILE)),
            keybindings: StateFileWatch::new(layout_directory().join(KEYBINDINGS_FILE)),
            keybindings_applied: false,
            log_buffer,
            editor_settings_document: serde_json::Map::new(),
            editor_settings_file_document: serde_json::Map::new(),
            editor_setting_previews: std::collections::BTreeMap::new(),
            viewport_settings,
            // The code default until the first poll resolves the layers. The
            // generation matches what `EditorShellState::new` installed, so a
            // project with no layers never re-applies at startup.
            theme: pill_editor_core::style::default_theme(),
            theme_generation: 1,
            theme_layers: vec![ThemeLayerSource::code_default()],
            theme_fonts: pill_editor_core::kit::style::ThemeFonts::default(),
            theme_watch: ThemeWatch::default(),
            fallback_theme_generation: 1,
            gizmo_project_name,
            project_name,
            last_written_gizmo_settings: None,
            last_written_hidden_gizmo_types: None,
            focused: true,
            occluded: false,
            overlay_placement: None,
            size,
            // The surfaces opened at the size the window had before the splash,
            // so the first frame gives them the current one.
            applied_size: None,
            has_system_frame: true,
            window_placement,
            settling_frame_count: SETTLING_FRAME_COUNT,
            resize_drag: None,
            press_pointer: None,
            left_button_down: false,
            shell_holds_left_button: false,
            scale_factor,
            frame_index: 0,
            last_frame_started_at: None,
            last_heartbeat_at: None,
            fps: 0.0,
            started_at: Instant::now(),
            claimed_pointer: false,
            claimed_keyboard: false,
            text_field_focused: false,
            last_cursor: egui::CursorIcon::Default,
            test_channel: TestChannel::from_environment(),
            scripted_drag: None,
            pending_render_graph_dump: false,
            scene_title: "untitled".to_string(),
            test_seconds: test_channel::auto_quit_seconds_from_environment(),
            quit_requested: false,
            cadence: {
                let cadence =
                    RedrawCadence::new(super::startup_settings().is_continuous_redraw_enabled);
                if cadence.draws_every_frame() {
                    debug!(
                        target: telemetry_target::EDITOR,
                        editor_setting = pill_editor_core::editor_settings::CONTINUOUS_REDRAW_KEY,
                        "redraw continuous"
                    );
                } else {
                    debug!(
                        target: telemetry_target::EDITOR,
                        idle_poll_ms = pill_editor_core::cadence::IDLE_POLL_INTERVAL.as_millis() as u64,
                        "redraw on demand"
                    );
                }
                cadence
            },
            demand: FrameDemand::default(),
            next_wake: FrameWake::Immediate,
            repaint_after: None,
            last_demand: FrameDemand::default(),
            polling: false,
            idle_frame_millis_max: 0.0,
            snapshot_changed_field: None,
            module_markers: std::collections::HashMap::new(),
            panel_requests: Vec::new(),
        };
        // A scripted run also gets the fixture tool the element framework's
        // suites drive. It is registered like any other tool, through the
        // registry, and a person's editor never sees it in the viewport toolbar.
        if editor.test_channel.is_some() {
            let world = editor.host.host_mut().engine_mut().world_mut();
            tool_fixture::register(world);
        }
        debug!(
            target: telemetry_target::EDITOR,
            width = size.0,
            height = size.1,
            scale_factor,
            "window created"
        );
        Ok(Some(editor))
    }

    /// Ends the session, drawing the closing splash while the host releases
    /// its modules.
    ///
    /// Dropping the host is what releases the modules, so the window drops
    /// inside the tick. Each module reports itself in its destructor, and
    /// every report draws one frame of the bar with that module's line.
    ///
    /// **The overlay's pixels are all the window shows.** While the window is
    /// visible and no frame is being presented, it shows the desktop
    /// compositor's backdrop, which is white. So the splash's first frame goes
    /// up before the release starts, because a gap there is a white flash that
    /// reads as a crash. The window is hidden before the overlay that feeds it
    /// is dropped, so it is never left visible with nothing to show.
    ///
    /// The window outlives the overlay and the egui renderer here. The splash
    /// owns both while the modules go, and drops them before the last handle
    /// to the window is released.
    pub(super) fn close(mut self) {
        let window = Arc::clone(&self.window);
        let egui_renderer = std::mem::replace(
            &mut self.egui_renderer,
            egui_wgpu::Renderer::new(
                &self.device,
                EDITOR_FORMAT,
                egui_wgpu::RendererOptions::default(),
            ),
        );
        let splash = Rc::new(RefCell::new(SplashWindow::new(
            self.size,
            self.scale_factor,
            self.overlay.take(),
            self.device.clone(),
            self.queue.clone(),
            egui_renderer,
            CLOSING_SPLASH_DELAY_SECONDS,
            true,
        )));
        let splash_for_tick = Rc::clone(&splash);
        let tick = Box::new(move || {
            super::window_messages::pump_window_messages();
            splash_for_tick.borrow_mut().draw();
        });
        // Step 1: the splash's first frame, so the window is never left holding
        // nothing between the last editor frame and the release.
        splash.borrow_mut().draw();
        // Step 2: the release, one frame per module report.
        pill_development_host::startup_progress::with_tick(tick, move || drop(self));
        // Step 2b: mark every module that is still unloading as released, so
        // the frame the compositor is left holding shows a finished bar rather
        // than one that is a module short.
        pill_development_host::startup_progress::finish_unloading();
        let splash = Rc::into_inner(splash)
            .expect("the closing splash tick is dropped with the host")
            .into_inner();
        // Step 3: one last frame, so what the compositor holds is the splash
        // and not a bar caught mid-release.
        let mut splash = splash;
        splash.draw();
        let splash_was_shown = splash.has_presented_frame();
        // Step 4: hide the window before the overlay goes away. A visible
        // window with no compositor content is the white flash; a hidden one
        // is simply gone.
        window.set_visible(false);
        drop(splash.into_ui_parts());
        if splash_was_shown {
            debug!(
                target: telemetry_target::EDITOR,
                modules = pill_development_host::startup_progress::snapshot().modules.len(),
                "splash hidden"
            );
        }
        drop(window);
    }
}
