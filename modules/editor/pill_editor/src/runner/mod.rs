//! The native editor executable: the egui frontend's frame loop, its window
//! and its GPU device.
//!
//! # Responsibilities
//!
//! - Own the `winit` event loop, the main window, the scene views' child
//!   windows, and the editor's own GPU device that draws the UI.
//! - Host the project and its extensions - including the reloadable egui
//!   shell module - through `pill_development_host`.
//! - Drive one world frame per redraw: push the window events into the
//!   engine input, publish [`EditorShellInput`], run the host's frame (the
//!   shell's egui pass runs inside it), then draw the shell's
//!   [`EditorShellFrame`] through the composition overlay.
//! - Publish the shared selection as the renderer's outline set and the
//!   transform gizmo's handles for it, and turn scene clicks into picks whose
//!   answers move the selection or start a gizmo drag.
//!
//! # Design
//!
//! The window redraws only when asked to. Input, a changed editor snapshot, a
//! resize, or something moving draws the next frame at once; an idle editor
//! waits for the periodic poll instead of drawing. The boundary between this
//! executable and the shell module is plain data in the world (the shared
//! `pill_editor_core::boundary` resources), so the frontend and the reloadable
//! shell never share a type that could dangle across a reload. When no shell
//! module is loaded, the runner draws a small egui UI of its own.

// Standard library
use std::sync::Arc;
use std::time::Duration;

// External crates
use pill_core::platform::futures::block_on;
use pill_core::platform::Instant;
use pill_core::telemetry::telemetry_target;
use pill_core::{debug, info, warn};
use pill_development_host::{take_notices, HostConfig, HostNotice, RenderingHost};
use pill_editor_core::assets::{self, AssetDialog};
use pill_editor_core::boundary::{
    build_shell_frame, EditorShellFrame, EditorShellInput, EguiPopoutInputs, ShellBadge,
    ShellGizmoLabel, ShellMarquee, ShellRect, DEFAULT_SCENE_VIEW_COUNT, POPOUT_INITIAL_SIZE,
};
use pill_editor_core::cadence::{FrameDemand, FrameWake, RedrawCadence};
use pill_editor_core::camera::{
    self, CameraButton, CameraNavigation, CameraSpeeds, FlyAxes, KeyboardModifiers, OrbitCamera,
};
use pill_editor_core::camera_smoothing::{CameraSmoothing, SmoothedCamera};
use pill_editor_core::clipboard::{self, ClipboardAction, ClipboardRequest, EditorClipboard};
use pill_editor_core::commands::{
    ensure_command_resources, ensure_resource, ensure_resource_with, read_gizmo_settings,
    read_viewport_settings, write_gizmo_hidden_types, write_gizmo_settings, AssetPathForm,
    CommandInbox, CommandInvocation, CommandRegistrations, CommandRegistry, CommandTarget,
    EditorSettings, KeybindingsFile, KeymapPreset, PendingEditorCommands, ViewportSettings,
    BUILTIN_COMMAND_OWNER, EDITOR_SETTINGS_FILE, KEYBINDINGS_FILE,
};
use pill_editor_core::console::{ConsoleChannel, ConsoleLine, ConsoleState};
use pill_editor_core::drain::{self, HistoryDirection};
use pill_editor_core::editor_files;
use pill_editor_core::editor_settings::{self, EditorSettingsView};
use pill_editor_core::editor_state::{
    AssetDetail, AssetKind, AssetListing, AssetReferenceField, EditorCommand, EditorSelection,
    EditorSnapshot, ElementRef, EntityPickRequest, SelectionClick, StandaloneAssetType,
};
use pill_editor_core::egui;
use pill_editor_core::entities;
use pill_editor_core::gizmo::{
    self, GizmoGeometry, GizmoMode, GizmoSettings, GizmoSpace, GizmoState, HandleKind, HandleStates,
};
use pill_editor_core::history::CommandHistory;
use pill_editor_core::hooks::{EditorHookRegistry, EditorHookRequests, HookNotices};
use pill_editor_core::inspector;
use pill_editor_core::layout::{
    layout_directory, EditorPanel, WindowPlacement, BOTTOM_ROW_FRACTION, SIDE_COLUMN_FRACTION,
};
use pill_editor_core::navigation::{self, SceneCameraRequest};
use pill_editor_core::notices::{EditorNotices, Notification, ProblemRow};
use pill_editor_core::panels::{
    ModuleLiveness, PanelCommand, PanelCommands, PanelRegistrations, PanelRegistry, PanelRequest,
};
use pill_editor_core::placements::CommandDraws;
use pill_editor_core::previews;
use pill_editor_core::problems::{self as problem_parser, Severity};
use pill_editor_core::project_settings::{ProjectSettingsView, SettingProvenance};
use pill_editor_core::requests::{HistoryRequest, WindowControl, WindowEdge};
use pill_editor_core::scripted::{
    AssetEdit, CameraFlightAction, Dump, KeyChord, PaletteRequest, ScriptedCommand, ScriptedTarget,
    ToolbarAction, UiDebuggerRequest,
};
use pill_editor_core::session::{EditorShellState, RevealTarget};
use pill_editor_core::state_watch::StateFileWatch;
use pill_editor_core::style::{
    format_layer_names, merge_user_layer, ThemeLayer, ThemeLayerSource, UserThemeSelection,
};
use pill_editor_core::systems;
use pill_editor_core::tools;
use pill_editor_core::viewport::EditorViewportState;
use pill_editor_core::window_resize::WindowRect;
use pill_engine_core::common_components::TRANSFORM_SHARED_NAME;
use pill_engine_core::input::{ButtonState, KeyCode, Modifiers as EngineModifiers, MouseButton};
use pill_engine_core::Entity;
use pill_engine_core::FieldValue;
use pill_engine_core::InputEvent;
use pill_input::winit_events::translate_window_event;
use pill_player::{
    CameraBinding, CameraComponent, FrameDriver, SurfaceCameras, SurfaceId, SurfaceOptions,
    TransformComponent, WindowedFrameDriver,
};
use pill_renderer_api::debug_draw::{DebugDraw, DebugStyle, GizmoLine, GizmoTriangle};
use pill_renderer_api::editor::icons::{editor_icons_mut, IconQuad, IconShape, SHEET_TEXTURE_ID};
use pill_renderer_api::editor::{
    editor_view_surfaces, PickHit, PickRequests, PickResults, SelectionOutlines,
};
use pill_renderer_api::gizmos::{GizmoRegistry, GizmoSelection};
use pill_ui_theme::ThemeOverrides;
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
#[cfg(windows)]
use winit::platform::windows::WindowAttributesExtWindows;
use winit::raw_window_handle::HasWindowHandle;
use winit::window::{CursorGrabMode, Window, WindowId};

// Current crate
use crate::frontend::EditorError;

// The floating overlay's error type. Only the branch that builds that posture
// uses it, so the import is compiled only there.
#[cfg(all(unix, not(target_os = "macos")))]
use crate::overlay::OverlayError;
use crate::overlay::OverlayMode;
use crate::overlay::OverlaySurface;
use crate::test_channel::{self, TestChannel};
// The window's state and the helper types its methods take, imported here so
// the method modules read them through `use super::*`.
use editor_window::{
    CameraFlight, EditorWindow, MarqueeDrag, ScriptedDrag, ScriptedDragStage,
    THEME_FONT_FAMILY_COUNT,
};

// Each module below owns one concern. The window's state itself stays in this
// file.
mod assets_pipeline;
mod close_request;
mod editor_window;
mod element_tools;
mod frame;
mod game_capture;
#[cfg(target_os = "macos")]
mod macos_child_window;
mod scripted_channel;
mod splash_window;
mod system_frame;
mod terminal_interrupt;
mod tool_fixture;
mod transform_gizmo;
mod window_frame;
mod window_icon;
mod window_messages;
mod windows;

// What this file's methods use from the module that owns the element half.
use element_tools::SceneHandle;

// =============================================================================
// Constants
// =============================================================================

/// The environment variable that keeps the editor on the native Wayland
/// backend.
///
/// Only a non-Windows session chooses a display backend, and only that one can
/// be moved to X11, so the name exists where that choice does.
#[cfg(not(windows))]
pub const WAYLAND_ENVIRONMENT_VARIABLE: &str = "PILL_EDITOR_WAYLAND";

/// The shell module's crate name. It is the editor module under `editor/` that
/// draws the docked UI.
const SHELL_MODULE_NAME: &str = "pill_editor_shell";

/// The code-editor command the Problems rows and the Editor UI Debugger run
/// when the `code_editor_command` setting is empty: VS Code's command line,
/// reusing a window that is already open, with `--goto` reading the
/// `file:line` the runner appends.
const DEFAULT_CODE_EDITOR_COMMAND: &str = "code --reuse-window --goto";

/// The window's initial size in logical pixels.
const INITIAL_WINDOW_SIZE: LogicalSize<f64> = LogicalSize::new(1280.0, 800.0);

/// The window's minimum size in logical pixels: the dock's minimum layout
/// plus room for the menu bar, so a drag of the window's edge cannot leave the
/// panels unusable.
const MINIMUM_WINDOW_SIZE: LogicalSize<f64> = LogicalSize::new(960.0, 600.0);

/// The scene view's initial size in logical pixels.
const INITIAL_SCENE_SIZE: LogicalSize<f64> = LogicalSize::new(640.0, 480.0);

/// The margins of the scene view's rectangle while no shell module reports the
/// dock's own: the safe-mode fallback posture, in logical pixels. Only the
/// first view is placed there, and the other views stay hidden until their
/// tabs show.
const SCENE_DEFAULT_TOP_MARGIN_POINTS: f64 = 32.0;
const SCENE_DEFAULT_MARGIN_POINTS: f64 = 4.0;

/// How far, in logical points, a view's window extends past its tab body while
/// the composition overlay draws the UI above it.
///
/// The overlay paints the panel on top of the child window, so the window is
/// made larger to run under the tab body's padding and outline. Without that,
/// whatever is behind the viewport shows around its edge. Only the composition
/// overlay needs this.
///
/// With the window-surface overlay there is no UI drawn on top: the child
/// window covers the UI, so the same extra margin covers the tab bar and the
/// panels beside the view. That is why a view in that mode looks too large.
const COMPOSITION_VIEW_OVERSHOOT_POINTS: f64 = 16.0;

/// The gizmo's handle length as a fraction of the camera distance. This keeps
/// the handles the same size on screen at any distance.
const GIZMO_CAMERA_DISTANCE_FRACTION: f32 = 0.18;

/// Where along a straight handle the scripted grab presses it, as a
/// fraction of its length.
const GIZMO_PRESS_FRACTION: f32 = 0.92;

/// Frames between the run's own frame-rate heartbeats, for the person reading
/// the log.
const FRAME_HEARTBEAT_FRAME_COUNT: u64 = 210;

/// The wall-clock backstop for the same heartbeat, so a slow posture still
/// reports inside a measurement window.
const FRAME_HEARTBEAT_SECONDS: f32 = 2.0;

/// Frames between gizmo anchor logs while the handle layout stands still.
const GIZMO_HEARTBEAT_FRAME_COUNT: u64 = 210;

/// How far the axis constraint guide reaches on both sides of the gizmo, as
/// a fraction of the handle length. It is long enough to run past the edge of
/// any view.
const GIZMO_GUIDE_SPAN_HANDLE_LENGTHS: f32 = 200.0;

/// The default radius around a handle that the hover test uses, as a fraction
/// of the handle length. It is about as wide as the line the overlay draws.
/// The editor settings' `editor.gizmo_hit_radius` overrides it, and the hover and
/// the press both read the one value. `gizmo::hit_radius` adds the shared
/// pixel padding on top of it.
const GIZMO_HIT_RADIUS_DEFAULT: f32 = editor_settings::GIZMO_HIT_RADIUS_DEFAULT;

/// The gizmo scale an editor settings file without `editor.gizmo_scale` draws at:
/// the default handle size. The editor settings override it, and
/// `EditorWindow::handle_length` multiplies the base handle length by it.
const GIZMO_SCALE_DEFAULT: f32 = editor_settings::GIZMO_SCALE_DEFAULT;

/// One dash (and one gap) of the translation displacement line, as a
/// fraction of the handle length.
const GIZMO_DASH_FRACTION: f32 = 0.05;

/// Frames between periodic asset-listing refreshes. A file command refreshes
/// the listing at once instead of waiting for this cadence.
const ASSET_REFRESH_FRAME_COUNT: u64 = 120;

/// The time between two checks of whether the state saved for recovery changed,
/// which is also the most a crash can lose.
///
/// It is measured in time, not frames: a change must reach the file within the
/// same span on a software renderer, which draws only a few frames a second.
const RECOVERY_AUTOSAVE_INTERVAL: Duration = Duration::from_secs(1);

/// Frames between unconditional re-reads of the editor's state files - the
/// theme's layers poll on it, and the watchers in
/// [`pill_editor_core::state_watch`] do.
const STATE_FILE_POLL_FRAME_COUNT: u64 = pill_editor_core::state_watch::STATE_FILE_POLL_FRAME_COUNT;

/// How many asset rows the listing keeps, before the frame adds the module
/// group rows on top.
const ASSET_ROWS_MAX: usize = 256;

/// The format the editor draws in. The overlay's swapchain and egui's renderer
/// must both use it, and it is one the composition swapchains offer.
const EDITOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8UnormSrgb;

// =============================================================================
// Overlay Surface
// =============================================================================

/// The switches the editor settings file sets for this run: continuous redraw,
/// the UI overlay and detached view windows.
///
/// The file is read the first time a switch is asked for, before the first
/// window, and the answer holds for the whole run: each switch decides how
/// a window is built or how the frame loop runs, so an edit to the file
/// takes effect at the next start.
fn startup_settings() -> editor_settings::StartupSettings {
    static STARTUP_SETTINGS: std::sync::OnceLock<editor_settings::StartupSettings> =
        std::sync::OnceLock::new();
    *STARTUP_SETTINGS.get_or_init(|| {
        let state_directory = layout_directory();
        editor_settings::adopt_former_file(&state_directory);
        editor_settings::read_startup_settings(&state_directory)
    })
}

/// Whether the editor settings turn the UI overlay off, which puts the UI on the
/// window's own surface.
fn no_overlay_requested() -> bool {
    !startup_settings().is_ui_overlay_enabled
}

/// Picks the display backend the editor's windows need.
///
/// Every scene and game view is a child window of the editor window, placed in
/// the dock's rectangle and moved with the editor: the shell reports the
/// rectangle, and the view window is then told where to be. Wayland allows
/// neither. A client cannot choose a window's position, and a window cannot be
/// made a child of another. The compositor puts each view wherever it likes,
/// so a view would float outside the dock and stay there while the editor
/// moves.
///
/// The editor therefore runs as an X11 client: through XWayland on a Wayland
/// session, which supports both child windows and client placement. Setting
/// [`WAYLAND_ENVIRONMENT_VARIABLE`] keeps the native Wayland backend, for a
/// session where every view is popped out into its own window and the docked
/// views do not matter.
///
/// Windows has its own child windows and needs none of this.
fn choose_display_backend() {
    #[cfg(not(windows))]
    {
        // Step 1: an explicit request wins, and it is honoured with the
        // limitation named, because the views it produces do not stay in the
        // dock.
        if std::env::var_os(WAYLAND_ENVIRONMENT_VARIABLE).is_some() {
            if std::env::var_os("WAYLAND_DISPLAY").is_some() {
                warn!(
                    target: telemetry_target::EDITOR,
                    variable = WAYLAND_ENVIRONMENT_VARIABLE,
                    "wayland cannot place or nest the scene views; a docked view will not follow the window"
                );
            }
            return;
        }
        // Step 2: a session with no X display has nothing to fall back to, so
        // the native backend is the only one there is.
        if std::env::var_os("WAYLAND_DISPLAY").is_none() || std::env::var_os("DISPLAY").is_none() {
            return;
        }
        // Step 3: `winit` picks Wayland when it sees the variable and X11 when
        // it does not, so removing it must happen before the event loop is
        // created.
        std::env::remove_var("WAYLAND_DISPLAY");
        debug!(
            target: telemetry_target::EDITOR,
            variable = WAYLAND_ENVIRONMENT_VARIABLE,
            "running on x11: wayland cannot place or nest the scene views"
        );
    }
}

/// Build the UI surface for the posture the editor starts in.
///
/// The overlay that draws the UI above the scene is the normal case and the
/// window's own surface is the fallback. A refusal is logged once and the
/// editor keeps running, with the UI on the window surface.
///
/// `event_loop` is only used to create the floating overlay, so it goes unused
/// on the platforms whose overlay is not a window of its own (Windows and
/// macOS).
#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(unused_variables))]
fn create_overlay(
    event_loop: &ActiveEventLoop,
    no_overlay: bool,
    instance: &wgpu::Instance,
    adapter: &wgpu::Adapter,
    device: &wgpu::Device,
    window: Arc<Window>,
    surface_size: (u32, u32),
) -> Option<OverlaySurface> {
    if no_overlay {
        warn!(
            target: telemetry_target::EDITOR,
            editor_setting = editor_settings::UI_OVERLAY_KEY,
            "no overlay posture: the UI is drawn on the window surface"
        );
        return create_window_overlay(instance, adapter, device, window, surface_size);
    }
    // The overlay that paints above the scene exists on both platforms, but it
    // is not the same thing there. Windows uses a DirectComposition visual over
    // the editor window; Unix uses a transparent window of its own, posted
    // above the editor. Both are transparent where the shell drew nothing, and
    // neither takes input of its own, so the two postures look alike from the
    // frontend's side.
    //
    // Each platform's branch is the body's last expression, because on that
    // platform the other branches are compiled out.
    #[cfg(target_os = "macos")]
    {
        create_window_overlay(instance, adapter, device, window, surface_size)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        match create_floating_overlay(event_loop, instance, adapter, device, surface_size) {
            Ok(overlay) => Some(overlay),
            Err(error) => {
                warn!(
                    target: telemetry_target::EDITOR,
                    error = %error,
                    "the floating overlay was refused; drawing the UI on the window surface"
                );
                create_window_overlay(instance, adapter, device, window, surface_size)
            }
        }
    }
    #[cfg(windows)]
    match OverlaySurface::new_composition(
        instance,
        adapter,
        device,
        Arc::clone(&window),
        EDITOR_FORMAT,
        surface_size,
    ) {
        Ok(overlay) => Some(overlay),
        Err(error) => {
            warn!(
                target: telemetry_target::EDITOR,
                error = %error,
                "composition overlay unavailable; drawing the UI on the window surface"
            );
            create_window_overlay(instance, adapter, device, window, surface_size)
        }
    }
}

/// Builds the floating overlay window and its transparent surface.
///
/// The window is posted above the editor's and takes no input: it only shows
/// the UI, and every pointer event has to reach the window under it, which is
/// the editor window or one of the scene viewports. The window manager does
/// not manage it, because it must sit exactly over the editor's client area:
/// no decorations, no task list entry, and no movement of its own.
/// [`EditorWindow::sync_floating_overlay`] keeps it there.
///
/// # Errors
///
/// Returns the reason, which [`create_overlay`] logs before falling back to
/// the window surface, when the window cannot be created, cannot be made
/// transparent to the pointer, or has no premultiplied surface to draw into.
#[cfg(all(unix, not(target_os = "macos")))]
fn create_floating_overlay(
    event_loop: &ActiveEventLoop,
    instance: &wgpu::Instance,
    adapter: &wgpu::Adapter,
    device: &wgpu::Device,
    surface_size: (u32, u32),
) -> Result<OverlaySurface, OverlayError> {
    // Step 1: the window. It starts hidden so the first frame can place it
    // before it is ever shown, and it is transparent so the scene shows
    // through wherever the shell drew nothing.
    let window_attributes = Window::default_attributes()
        .with_title("Pill overlay")
        .with_transparent(true)
        .with_decorations(false)
        .with_active(false)
        .with_visible(false)
        .with_inner_size(LogicalSize::new(
            surface_size.0 as f64,
            surface_size.1 as f64,
        ));
    let override_attributes = {
        use winit::platform::x11::WindowAttributesExtX11;
        window_attributes.with_override_redirect(true)
    };
    let window = Arc::new(
        event_loop
            .create_window(override_attributes)
            .map_err(|error| format!("the floating window was refused: {error}"))?,
    );
    // Step 2: no input of its own. Without this the overlay would take
    // every click meant for the panels or the viewports under it.
    window
        .set_cursor_hittest(false)
        .map_err(|error| format!("the floating window cannot ignore the pointer: {error}"))?;
    // Step 3: the surface, which must carry premultiplied alpha; the posture
    // refuses to exist without it.
    OverlaySurface::new_floating(
        instance,
        adapter,
        device,
        window,
        EDITOR_FORMAT,
        surface_size,
    )
}

/// Build the window-surface overlay, logging the refusal that stops it.
fn create_window_overlay(
    instance: &wgpu::Instance,
    adapter: &wgpu::Adapter,
    device: &wgpu::Device,
    window: Arc<Window>,
    surface_size: (u32, u32),
) -> Option<OverlaySurface> {
    match OverlaySurface::new_window_surface(
        instance,
        adapter,
        device,
        window,
        EDITOR_FORMAT,
        surface_size,
    ) {
        Ok(overlay) => Some(overlay),
        Err(error) => {
            warn!(
                target: telemetry_target::EDITOR,
                error = %error,
                "window surface overlay unavailable; the UI will not be drawn"
            );
            None
        }
    }
}

// =============================================================================
// Run
// =============================================================================

/// Run the editor until the last window closes.
///
/// `log_buffer` is the console's capture ring. Every frame the editor copies
/// the lines it has not seen yet into the Console tab's history.
///
/// # Errors
///
/// Returns [`EditorError::EventLoopCreation`] when the platform refuses the
/// event loop, and [`EditorError::EventLoopRun`] when running it fails.
pub fn run(log_buffer: pill_core::telemetry::capture::LogBuffer) -> Result<(), EditorError> {
    // Step 1: the backend the view windows need, before `winit` reads it.
    choose_display_backend();
    // Step 2: the event loop and the application that owns the windows.
    let event_loop =
        EventLoop::new().map_err(|source| EditorError::EventLoopCreation { source })?;
    terminal_interrupt::watch();
    let mut application = EditorApplication {
        editor_window: None,
        log_buffer,
        wake_timer: WakeTimer::new(),
    };
    let outcome = event_loop
        .run_app(&mut application)
        .map_err(|source| EditorError::EventLoopRun { source });
    // Step 3: the quit. The host releases its modules as it drops, and the
    // closing splash draws that release, so the window goes through its own
    // shutdown rather than simply being dropped with the application.
    if let Some(editor) = application.editor_window.take() {
        editor.close();
    }
    outcome
}

/// The `winit` application: one editor window, created on resume.
struct EditorApplication {
    /// The window and its host, once the loop resumed.
    editor_window: Option<EditorWindow>,
    /// The telemetry capture ring the window's Console tab reads.
    log_buffer: pill_core::telemetry::capture::LogBuffer,
    /// The loop's timed wake, when the last frame asked for one.
    wake_timer: WakeTimer,
}

impl ApplicationHandler for EditorApplication {
    /// Create the editor window on the first resume.
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.editor_window.is_some() {
            return;
        }
        match EditorWindow::open(event_loop, self.log_buffer.clone()) {
            Ok(Some(window)) => {
                window.window.request_redraw();
                self.editor_window = Some(window);
            }
            // The person closed the window while the project was starting.
            Ok(None) => event_loop.exit(),
            Err(error) => {
                pill_core::error!(
                    target: telemetry_target::EDITOR,
                    error = %error,
                    "window creation failed"
                );
                event_loop.exit();
            }
        }
    }

    /// Handle one window event: only the main window draws frames, while the
    /// scene and game child windows report input.
    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        let Some(editor_window) = &mut self.editor_window else {
            return;
        };
        // Step 1: Find which of the editor's windows sent the event. An event
        // from a window the editor did not create is dropped.
        let is_main_window = window_id == editor_window.window.id();
        let child_view_index = editor_window.views.iter().position(|view| {
            view.as_ref()
                .is_some_and(|view| view.window.window.id() == window_id)
        });
        let is_game_window = editor_window
            .game_surface
            .as_ref()
            .is_some_and(|game| game.window.id() == window_id);
        // A popped-out tab's window belongs to that tab's own egui pass, never
        // to the main window: a click in it uses that window's coordinates.
        let popout_tab = editor_window
            .popouts
            .iter()
            .find(|(_tab, popout)| popout.window.id() == window_id)
            .map(|(tab, _popout)| tab.clone());
        if !is_main_window && child_view_index.is_none() && !is_game_window && popout_tab.is_none()
        {
            return;
        }
        // Step 2: Give a popped-out tab's window its own resize and close
        // handling. Its redraws ride the main window's frame.
        if let Some(tab) = &popout_tab {
            match &event {
                WindowEvent::Resized(size) => {
                    if let Some(popout) = editor_window.popouts.get_mut(tab) {
                        popout
                            .surface
                            .resize(&editor_window.device, (size.width, size.height));
                    }
                }
                WindowEvent::CloseRequested => {
                    editor_window.close_popout(tab);
                }
                _ => {}
            }
        }
        // Step 3: Handle the event itself - drawing, resizing, or turning
        // input into the engine's events.
        let is_redraw_requested = matches!(event, WindowEvent::RedrawRequested);
        match event {
            WindowEvent::CloseRequested => {
                // The window is not closed here. The request saves the layout
                // and sets the quit flag, which ends the next frame, and
                // `about_to_wait` runs the shutdown while the loop is still
                // turning. Closing the window straight away would destroy the
                // surface the closing splash draws the release into.
                if is_main_window {
                    editor_window.request_quit();
                }
            }
            WindowEvent::RedrawRequested => {
                if !is_main_window {
                    return;
                }
                match editor_window.run_frame(event_loop) {
                    Ok(should_exit) => {
                        if should_exit {
                            // The shutdown itself runs in `about_to_wait`, so
                            // the closing splash draws into a live window.
                            editor_window.quit_requested = true;
                        } else {
                            match editor_window.next_wake() {
                                FrameWake::Immediate if editor_window.occluded => {
                                    self.wake_timer
                                        .schedule(pill_editor_core::cadence::IDLE_POLL_INTERVAL);
                                }
                                FrameWake::Immediate => {
                                    self.wake_timer.clear();
                                    editor_window.window.request_redraw();
                                }
                                FrameWake::After(delay) => {
                                    // The loop sleeps instead of drawing:
                                    // input still wakes it, and the deadline
                                    // covers the host's own changes.
                                    self.wake_timer.schedule(delay);
                                }
                            }
                            event_loop.set_control_flow(self.wake_timer.control_flow());
                        }
                    }
                    Err(error) => {
                        pill_core::error!(
                            target: telemetry_target::EDITOR,
                            error = %error,
                            "frame failed"
                        );
                        event_loop.exit();
                    }
                }
            }
            WindowEvent::Resized(size) => {
                editor_window.demand.window_resized = true;
                if let Some(view) = child_view_index {
                    editor_window.resize_scene(view, size.width, size.height);
                } else if is_game_window {
                    editor_window.resize_game(size.width, size.height);
                } else if is_main_window {
                    // Only the main window's size reaches the shell: its
                    // logical screen is what every panel and popup is laid out
                    // in. A popped-out window's resize already re-sized its own
                    // surface above, and treating it as the main window's would
                    // shrink the shell to the pop-out's size.
                    editor_window.resize_main_window(size.width, size.height);
                }
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                editor_window.demand.window_resized = true;
                if is_main_window {
                    editor_window.scale_factor = editor_window.window.scale_factor() as f32;
                    let window_size = editor_window.window.inner_size();
                    editor_window.resize_main_window(window_size.width, window_size.height);
                }
            }
            WindowEvent::Occluded(occluded) => {
                if is_main_window {
                    editor_window.occluded = occluded;
                    if !occluded {
                        editor_window.window.request_redraw();
                    }
                }
            }
            WindowEvent::Focused(focused) => {
                // A window that loses focus will not report the matching
                // release, so no interaction may stay in progress. A game
                // capture ends with the focus: the keys reach the focused
                // window only, so a session that lost it no longer has input.
                if !focused {
                    editor_window.cancel_interactions("focus lost");
                    if is_main_window || is_game_window {
                        editor_window.release_game_input("focus");
                    }
                }
                if is_main_window {
                    editor_window.focused = focused;
                    // The floating overlay is a window of its own and is
                    // stacked above every window, so it has to go with the
                    // focus at once. Waiting for the next frame would leave it
                    // over whatever the person switched to, and an unfocused
                    // editor may not draw a frame for a while.
                    editor_window.sync_floating_overlay();
                }
            }
            other => {
                // The modifiers are read here, before the event is routed:
                // navigation chords match on them, and winit reports them on
                // the window that has focus.
                if let WindowEvent::ModifiersChanged(modifiers) = &other {
                    let modifier_state = modifiers.state();
                    editor_window.modifiers = KeyboardModifiers {
                        shift_held: modifier_state.shift_key(),
                        control_held: modifier_state.control_key(),
                        alt_held: modifier_state.alt_key(),
                    };
                }
                // A key the editor kept while the game holds the input is the
                // editor's alone; the routing below skips its press so the
                // game never sees it.
                let consumed_shortcut = match &other {
                    WindowEvent::KeyboardInput { event, .. } => {
                        editor_window.run_gizmo_shortcut(event)
                    }
                    _ => None,
                };
                // The held movement keys of a free-fly flight follow every key
                // event, so WASD/QE move the camera while its tools stand down.
                if let WindowEvent::KeyboardInput { event, .. } = &other {
                    editor_window.track_flight_key(event);
                }
                // A file dragged in from the OS. Every editor window reports
                // it, so the scene views cannot hide the drop, and the
                // executable turns it into an import. These events carry no
                // pointer or key state, so they are handled here and the rest
                // of this handler is skipped.
                let mut event_handled = false;
                match &other {
                    WindowEvent::HoveredFile(path) => {
                        editor_window.preview_drop(path);
                        event_handled = true;
                    }
                    WindowEvent::HoveredFileCancelled => {
                        editor_window.cancel_drop_preview();
                        event_handled = true;
                    }
                    WindowEvent::DroppedFile(path) => {
                        editor_window.drop_files(vec![path.clone()]);
                        event_handled = true;
                    }
                    _ => {}
                }
                if event_handled {
                    if editor_window.demand.has_any_reason() {
                        request_frame(editor_window, &mut self.wake_timer, event_loop);
                    }
                    return;
                }
                // A release the main window reports still finishes a gizmo drag
                // or a navigation that left its viewport's window, which is the
                // case while the pointer is over the editor's own UI. Pointer
                // capture is not available on every platform, so the release is
                // accepted whichever window it comes through.
                if let WindowEvent::MouseInput { state, button, .. } = &other {
                    if is_main_window && *state == winit::event::ElementState::Released {
                        if *button == winit::event::MouseButton::Left {
                            editor_window.release_scene(editor_window.active_view_index);
                            editor_window.end_camera_navigation();
                        }
                        if *button == winit::event::MouseButton::Right {
                            editor_window.finish_flight();
                        }
                    }
                }
                if let Some(view) = child_view_index {
                    editor_window.scene_window_event(view, &other);
                }
                // The scene and game windows' pointer positions are relative
                // to their own client areas, while the engine - which also
                // feeds the shell's egui pass - works in the main window's
                // client coordinates. The window's placed origin converts one
                // into the other, so hovering and clicking the overlay strip
                // works.
                let window_origin = match child_view_index {
                    Some(view) => editor_window.view_origin(view),
                    None if is_game_window => editor_window.game_origin(),
                    None => (0.0, 0.0),
                };
                // The focus rule: an event from the game's window becomes the
                // engine's input and never reaches the shell. An event from
                // the editor's own windows (the main window and the scene
                // views) goes to the shell, so a project system never receives
                // a keystroke meant for the Inspector. A popped-out tab's
                // window belongs to that tab and goes no further.
                for translated_event in translate_window_event(&other) {
                    let input_event = offset_pointer(translated_event, window_origin);
                    // The shell's pointer follows every editor window, so the
                    // next event knows where the pointer is even when the game's
                    // window reported the last move.
                    match &input_event {
                        InputEvent::CursorMoved { position } => {
                            editor_window.shell_cursor = Some(*position);
                        }
                        InputEvent::CursorLeft => editor_window.shell_cursor = None,
                        // The main window's left button is what a caption-strip
                        // resize anchors on; a press in a scene or game window
                        // belongs to that viewport's own gestures.
                        InputEvent::MouseButton {
                            button: MouseButton::Left,
                            state,
                        } if is_main_window => editor_window.track_left_button(*state),
                        _ => {}
                    }
                    // A pointer over the shell's own drawing belongs to the
                    // shell whichever window reported it: a dialog or an
                    // overlay chip can sit over the game's window, and the
                    // window it covers would otherwise take the press. For the
                    // game window the margin the shell grows its window by is
                    // the shell's too, so the splitters and the tab bar around
                    // it can be grabbed.
                    //
                    // While the game holds the input the shell claims nothing
                    // over its window: the game owns the mouse.
                    //
                    // A press the shell already holds - a splitter drag that
                    // began beside the game view - keeps the game window's
                    // pointer events until its release, because the window
                    // under the pointer is the game's once the drag crosses
                    // into it.
                    let pointer_over_ui = is_pointer_event(&input_event)
                        && if is_game_window {
                            editor_window.shell_holds_left_button
                                || editor_window.game_point_is_ui()
                        } else {
                            !editor_window.game_input_captured && editor_window.pointer_is_ui()
                        };
                    if is_game_window {
                        editor_window.capture_game_input_on_press(
                            &input_event,
                            is_game_window,
                            pointer_over_ui,
                        );
                    }
                    if let Some(consumed) = consumed_shortcut {
                        let is_consumed_press = matches!(
                            &input_event,
                            InputEvent::Key {
                                key,
                                state: ButtonState::Pressed,
                            } if is_game_window && *key == consumed
                        );
                        if is_consumed_press {
                            continue;
                        }
                    }
                    if let Some(tab) = &popout_tab {
                        editor_window.popout_event(tab, input_event);
                        continue;
                    }
                    let event_route = route_event(is_game_window, pointer_over_ui);
                    editor_window.shell_holds_left_button = track_shell_left_button(
                        editor_window.shell_holds_left_button,
                        &input_event,
                        event_route,
                    );
                    match event_route {
                        EventRoute::Game => {
                            // A pointer move the game takes is no longer over
                            // the shell's drawing, so egui lets go of the
                            // hover the margin gave it - the resize cursor
                            // included - instead of keeping it inside the game
                            // view.
                            if is_game_window
                                && matches!(&input_event, InputEvent::CursorMoved { .. })
                            {
                                editor_window.shell_events.push(InputEvent::CursorLeft);
                            }
                            editor_window.pending_events.push(input_event);
                        }
                        EventRoute::Shell => editor_window.shell_events.push(input_event),
                    }
                }
                // Input is what wakes a waiting loop: the event asks for the
                // frame that consumes it.
                editor_window.demand.input_arrived = true;
            }
        }
        // Step 4: Ask for the frame that consumes what happened. A redraw
        // request already is one.
        if editor_window.demand.has_any_reason() && !is_redraw_requested {
            request_frame(editor_window, &mut self.wake_timer, event_loop);
        }
    }

    /// Runs before the loop sleeps: the editor's shutdown, or a wake if its
    /// deadline has passed.
    ///
    /// The closing splash draws the host releasing its modules into the
    /// window, so the shutdown runs here, inside a running loop with the
    /// window still present. It does not wait for `run_app` to return, because
    /// by then the window is already being taken down. That is why every way
    /// out sets the quit flag instead of exiting the loop itself.
    ///
    /// The timed wake keeps an idle editor's Console tab and notices current
    /// without drawing frames the display never sees.
    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if terminal_interrupt::is_requested() {
            if let Some(editor) = &mut self.editor_window {
                debug!(
                    target: telemetry_target::EDITOR,
                    "interrupted from the terminal; quitting"
                );
                editor.request_quit();
            }
        }
        if self
            .editor_window
            .as_ref()
            .is_some_and(|editor| editor.quit_requested)
        {
            if let Some(editor) = self.editor_window.take() {
                editor.close();
            }
            event_loop.exit();
            return;
        }
        if self.wake_timer.take_due() {
            if let Some(editor) = &mut self.editor_window {
                editor.window.request_redraw();
            }
        }
        event_loop.set_control_flow(self.wake_timer.control_flow());
    }
}

/// The loop's timed wake: the moment the next frame is owed.
///
/// `std::time::Instant` is the type `ControlFlow::WaitUntil` takes. This
/// frontend is native-only, so the platform clock's rule for the web does not
/// apply here: the deadline is never compared across targets.
#[allow(clippy::disallowed_types)]
struct WakeTimer {
    /// When the loop must wake, when it is waiting for a deadline.
    deadline: Option<std::time::Instant>,
}

#[allow(clippy::disallowed_types)]
impl WakeTimer {
    /// A timer with nothing scheduled.
    fn new() -> Self {
        Self { deadline: None }
    }

    /// Schedule the next wake `delay` from now.
    fn schedule(&mut self, delay: Duration) {
        self.deadline = Some(std::time::Instant::now() + delay);
    }

    /// Forget any scheduled wake: something asked for a frame now.
    fn clear(&mut self) {
        self.deadline = None;
    }

    /// Whether the deadline has passed, clearing it when it has.
    fn take_due(&mut self) -> bool {
        let Some(deadline) = self.deadline else {
            return false;
        };
        if std::time::Instant::now() >= deadline {
            self.deadline = None;
            return true;
        }
        false
    }

    /// What the loop should do until the next event.
    ///
    /// With nothing scheduled it still wakes every [`IDLE_POLL_INTERVAL`]: a
    /// minimised window may never be given the redraw it asked for, and the
    /// loop must still notice a terminal interrupt.
    ///
    /// [`IDLE_POLL_INTERVAL`]: pill_editor_core::cadence::IDLE_POLL_INTERVAL
    fn control_flow(&self) -> ControlFlow {
        match self.deadline {
            Some(deadline) => ControlFlow::WaitUntil(deadline),
            None => ControlFlow::wait_duration(pill_editor_core::cadence::IDLE_POLL_INTERVAL),
        }
    }
}

/// Asks for one frame now: clears the wake timer, requests a redraw, and
/// leaves the loop waiting for whatever asks next.
///
/// This is the only place that says what asking for a frame means.
/// `window_event` asks in two spots: once for a dropped file, which returns
/// early, and once at the end for everything else. Both come here, so the
/// rule changes in one place.
fn request_frame(
    editor_window: &EditorWindow,
    wake_timer: &mut WakeTimer,
    event_loop: &ActiveEventLoop,
) {
    wake_timer.clear();
    editor_window.window.request_redraw();
    event_loop.set_control_flow(ControlFlow::Wait);
}

// =============================================================================
// EditorWindow
// =============================================================================

impl EditorWindow {
    /// The navigation gesture a press means right now, if any: no gesture
    /// while a gizmo drag or another navigation owns the pointer.
    fn navigation_for(&self, button: CameraButton) -> Option<CameraNavigation> {
        if self.gizmo_drag.is_some() || self.camera_drag.is_some() {
            return None;
        }
        camera::find_navigation_binding(self.keymap, button, self.modifiers)
    }

    /// Handles a left press. A handle under the pointer starts its drag in
    /// this same press; only a miss queues the object pick.
    ///
    /// The CPU hit test answers first because the pick's answer arrives a
    /// frame later. Without it, a handle highlighted under the pointer could
    /// lose the press to the pick, which would clear the selection. The hover
    /// and the press read the same hitbox, so the highlight and the grab
    /// always agree.
    ///
    /// An element handle under the press selects instead of dragging: the
    /// tool layer's click rule applies, with the modifiers this press holds.
    /// A miss starts a marquee candidate when the active tool offers a kind
    /// that allows box select. A press that never moves is still a click, and
    /// its release asks the pick what is under the pixel.
    fn press_scene(&mut self, view: usize, x: f32, y: f32) {
        if self.gizmo_drag.is_none() {
            match self.scene_handle_at(view, x, y) {
                Some(SceneHandle::Element(handle)) => {
                    self.press_element(view, handle);
                    return;
                }
                Some(SceneHandle::Gizmo(handle)) => {
                    debug!(
                        target: telemetry_target::EDITOR,
                        view,
                        handle,
                        path = "handle",
                        "gizmo press"
                    );
                    self.set_hovered_handle(view, Some(handle));
                    self.begin_gizmo_drag(view, handle, x, y);
                    return;
                }
                None => {}
            }
        }
        if self.active_tool_allows_box_select() {
            self.begin_marquee(view, (x, y));
            return;
        }
        self.request_scene_pick(view, x, y);
    }

    /// Selects the element one handle of the active tool stands for, with the
    /// click the held modifiers name.
    fn press_element(&mut self, view: usize, element_handle: u32) {
        let Some(target) = self.element_handle_map.target(element_handle).cloned() else {
            warn!(
                target: telemetry_target::EDITOR,
                view,
                handle = element_handle,
                "element press refused: the handle belongs to no element"
            );
            return;
        };
        self.set_hovered_handle(view, Some(element_handle));
        let click =
            SelectionClick::from_modifiers(self.modifiers.shift_held, self.modifiers.control_held);
        debug!(
            target: telemetry_target::EDITOR,
            view,
            element = target.element_id,
            kind = target.kind_name.as_str(),
            handle = element_handle,
            "element press"
        );
        self.apply_element_click(target, click);
    }

    /// Queues a pick at one pixel of one scene view. The answer arrives in
    /// [`Self::drain_scene_picks`], which moves the selection or starts a
    /// drag.
    fn request_scene_pick(&mut self, view: usize, x: f32, y: f32) {
        let physical_x = x.max(0.0).round() as u32;
        let physical_y = y.max(0.0).round() as u32;
        let Some(request_id) = self.queue_scene_pick_at(view, physical_x, physical_y) else {
            return;
        };
        self.press_pick = Some(PressPick { request_id });
        debug!(
            target: telemetry_target::EDITOR,
            view,
            x = physical_x,
            y = physical_y,
            id = request_id,
            path = "pick",
            "pick requested"
        );
    }

    /// A left release in `view`: it ends the gizmo drag a press started -
    /// the drag applied its moves all along - and finishes a marquee.
    ///
    /// A marquee that never became a drag is a click on empty space, so its
    /// release queues the pick the press would have queued.
    fn release_scene(&mut self, view: usize) {
        if let Some(marquee) = self.take_marquee(view) {
            if marquee.live {
                self.apply_marquee(marquee);
                return;
            }
            self.request_scene_pick(view, marquee.press_position.0, marquee.press_position.1);
        }
        if self
            .gizmo_drag
            .as_ref()
            .is_some_and(|drag| drag.view_index == view)
        {
            self.end_gizmo_drag();
        }
    }

    /// Begin a camera navigation: the press records the anchor pixel every
    /// later move measures its delta against.
    fn begin_camera_navigation(
        &mut self,
        view: usize,
        navigation: CameraNavigation,
        start_point: (f32, f32),
    ) {
        if self.gizmo_drag.is_some() || self.camera_drag.is_some() {
            return;
        }
        self.camera_drag = Some(CameraDrag {
            view_index: view,
            navigation,
            last_pointer_point: start_point,
        });
        debug!(
            target: telemetry_target::EDITOR,
            view,
            navigation = camera_navigation_name(navigation),
            "camera navigation started"
        );
    }

    /// Apply one navigation move. The pixel delta since the last move is
    /// applied through the gesture's own limits.
    fn update_camera_navigation(&mut self, point: (f32, f32)) {
        let Some(mut camera_drag) = self.camera_drag.take() else {
            return;
        };
        let (delta_x, delta_y) = (
            point.0 - camera_drag.last_pointer_point.0,
            point.1 - camera_drag.last_pointer_point.1,
        );
        camera_drag.last_pointer_point = point;
        self.apply_camera_gesture(
            camera_drag.view_index,
            camera_drag.navigation,
            delta_x,
            delta_y,
        );
        if self.camera_drag.is_none() {
            self.camera_drag = Some(camera_drag);
        }
    }

    /// Move one view's camera by a gesture's pixel delta. The mouse drags and
    /// the scripted channel both call this.
    fn apply_camera_gesture(
        &mut self,
        view: usize,
        navigation: CameraNavigation,
        delta_x: f32,
        delta_y: f32,
    ) {
        if delta_x == 0.0 && delta_y == 0.0 {
            return;
        }
        let (_, height) = self.scene_pixel_size(view).unwrap_or((1.0, 1.0));
        let vertical_fov_radians = self.viewport_settings.fov.clamp(1.0, 179.0).to_radians();
        let gesture_speed = self.camera_speeds.find_gesture_speed(navigation);
        let (scaled_delta_x, scaled_delta_y) = (delta_x * gesture_speed, delta_y * gesture_speed);
        let camera = self.cameras[view].goal_around_pivot();
        match navigation {
            CameraNavigation::Orbit => camera.orbit(scaled_delta_x, scaled_delta_y),
            CameraNavigation::Pan => {
                let world_per_pixel = if camera.orthographic {
                    // An orthographic view has no perspective divide: a pixel is
                    // the same world distance everywhere on the screen.
                    camera.orthographic_height / height.max(1.0)
                } else {
                    2.0 * camera.distance * (vertical_fov_radians * 0.5).tan() / height.max(1.0)
                };
                camera.pan(scaled_delta_x, scaled_delta_y, world_per_pixel);
            }
            CameraNavigation::Dolly => camera.dolly(scaled_delta_y),
        }
    }

    /// End the navigation in flight, logging the gesture that finished.
    fn end_camera_navigation(&mut self) {
        let Some(camera_drag) = self.camera_drag.take() else {
            return;
        };
        debug!(
            target: telemetry_target::EDITOR,
            view = camera_drag.view_index,
            navigation = camera_navigation_name(camera_drag.navigation),
            "camera navigation ended"
        );
    }

    /// Zoom one view's camera by a wheel's line count.
    fn zoom_camera(&mut self, view: usize, wheel_lines: f32) {
        self.cameras[view]
            .goal_around_pivot()
            .zoom(wheel_lines * self.camera_speeds.zoom_speed);
        debug!(
            target: telemetry_target::EDITOR,
            view,
            lines = wheel_lines,
            distance = self.cameras[view].goal().distance,
            "camera zoom"
        );
    }

    /// Records an RMB press in a scene view as a free-fly candidate.
    fn begin_flight_press(&mut self, view: usize, point: (f32, f32)) {
        if self.camera_flight.is_some()
            || self.gizmo_drag.is_some()
            || self.camera_drag.is_some()
            || self.marquee.is_some()
        {
            return;
        }
        self.camera_flight = Some(CameraFlight {
            view_index: view,
            press_point: point,
            last_point: point,
            flying: false,
            fly_speed: self.fly_speed,
            speed_changed: false,
        });
        self.flight_keys.clear();
        debug!(
            target: telemetry_target::EDITOR,
            view, "camera flight press"
        );
    }

    /// Feeds one pointer move to the RMB flight in `view`, returning whether
    /// the flight took the move.
    fn update_flight_pointer(&mut self, view: usize, point: (f32, f32)) -> bool {
        let Some(flight) = self.camera_flight.as_ref() else {
            return false;
        };
        if flight.view_index != view {
            return false;
        }
        let is_flight_starting = !flight.flying;
        if is_flight_starting
            && !has_flight_started(
                flight.press_point,
                point,
                compute_flight_start_distance_pixels(self.scale_factor),
            )
        {
            return false;
        }
        if is_flight_starting {
            if let Some(flight) = self.camera_flight.as_mut() {
                flight.flying = true;
            }
            self.set_flight_cursor(view, true);
            debug!(
                target: telemetry_target::EDITOR,
                view, "camera flight started"
            );
        }
        let Some(flight) = self.camera_flight.as_mut() else {
            return false;
        };
        let delta_x = point.0 - flight.last_point.0;
        let delta_y = point.1 - flight.last_point.1;
        flight.last_point = point;
        let rotation_speed = self.camera_speeds.rotation_speed;
        self.cameras[view]
            .goal_from_eye()
            .change_view_in_flight(delta_x * rotation_speed, delta_y * rotation_speed);
        true
    }

    /// Confines or frees a scene view's cursor for a flight, and hides or
    /// shows it.
    fn set_flight_cursor(&self, view: usize, flying: bool) {
        let Some(window) = self
            .views
            .get(view)
            .and_then(|scene| scene.as_ref())
            .map(|scene| Arc::clone(&scene.window.window))
        else {
            return;
        };
        let grab_mode = if flying {
            CursorGrabMode::Confined
        } else {
            CursorGrabMode::None
        };
        if let Err(error) = window.set_cursor_grab(grab_mode) {
            warn!(
                target: telemetry_target::EDITOR,
                view,
                confined = flying,
                %error,
                "camera flight cursor grab refused"
            );
        }
        window.set_cursor_visible(!flying);
    }

    /// Tunes the speed multiplier of the flight in `view` by a wheel's line
    /// count, returning whether a flight took the wheel.
    fn change_flight_speed(&mut self, view: usize, lines: f32) -> bool {
        let Some(flight) = self.camera_flight.as_mut() else {
            return false;
        };
        if flight.view_index != view {
            return false;
        }
        flight.fly_speed = camera::compute_tuned_fly_speed(flight.fly_speed, lines);
        flight.speed_changed = true;
        let fly_speed = flight.fly_speed;
        debug!(
            target: telemetry_target::EDITOR,
            view, lines, fly_speed, "camera flight speed"
        );
        true
    }

    /// Ends the RMB free-fly gesture: restores the view's cursor and writes a
    /// wheel-tuned speed multiplier once.
    fn finish_flight(&mut self) {
        let Some(flight) = self.camera_flight.take() else {
            return;
        };
        self.flight_keys.clear();
        if flight.flying {
            self.set_flight_cursor(flight.view_index, false);
            debug!(
                target: telemetry_target::EDITOR,
                view = flight.view_index,
                "camera flight ended"
            );
        }
        if flight.speed_changed {
            self.fly_speed = flight.fly_speed;
            self.save_fly_speed(flight.fly_speed);
        }
    }

    /// Drops a free-fly gesture without saving anything, because no release is
    /// coming.
    fn cancel_flight(&mut self, cancel_reason: &str) {
        let Some(flight) = self.camera_flight.take() else {
            return;
        };
        self.flight_keys.clear();
        if flight.flying {
            self.set_flight_cursor(flight.view_index, false);
            debug!(
                target: telemetry_target::EDITOR,
                view = flight.view_index,
                reason = cancel_reason,
                "camera flight canceled"
            );
        }
    }

    /// Queues one editor settings write for the fly-speed multiplier the wheel set
    /// during a flight.
    fn save_fly_speed(&mut self, fly_speed: f32) {
        let fly_speed_text = editor_settings::format_fly_speed(fly_speed);
        let world = self.host.host_mut().engine_mut().world_mut();
        if let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() {
            pending.push(vec![EditorCommand::SetEditorSettings {
                values: vec![(editor_settings::FLY_SPEED_KEY.to_string(), fly_speed_text)],
            }]);
        }
        debug!(
            target: telemetry_target::EDITOR,
            fly_speed, "camera flight speed saved"
        );
    }

    /// Tracks a movement key while an RMB flight is held, so WASD/QE fly the
    /// camera and the tool shortcuts stand down.
    pub(super) fn track_flight_key(&mut self, event: &winit::event::KeyEvent) {
        if self.camera_flight.is_none() {
            return;
        }
        let winit::keyboard::PhysicalKey::Code(code) = event.physical_key else {
            return;
        };
        let Some(key) = pill_input::winit_events::key_code(code) else {
            return;
        };
        let pressed = event.state == winit::event::ElementState::Pressed;
        self.flight_keys.set_key(key, pressed);
    }

    /// Moves the camera of a flying view by its held keys this frame.
    fn advance_camera_flight(&mut self) {
        let Some((view, fly_speed)) = self
            .camera_flight
            .as_ref()
            .filter(|flight| flight.flying)
            .map(|flight| (flight.view_index, flight.fly_speed))
        else {
            return;
        };
        let axes = self.flight_keys.axes();
        if axes == FlyAxes::default() {
            return;
        }
        let boosted_fly_speed = camera::apply_shift_boost(fly_speed, self.modifiers.shift_held);
        let delta_seconds = self.frame_delta_seconds;
        self.cameras[view]
            .goal_from_eye()
            .move_in_flight(axes, delta_seconds, boosted_fly_speed);
    }

    /// Eases every view's camera toward the pose its gestures asked for, and
    /// marks the ones that moved for publishing.
    fn advance_camera_smoothing(&mut self) {
        for (camera, camera_dirty) in self.cameras.iter_mut().zip(&mut self.camera_dirty) {
            *camera_dirty |= camera.advance(self.frame_delta_seconds, &self.camera_smoothing);
        }
    }

    /// Update the hovered handle from the pointer's ray, tested against the
    /// handles the last frame drew. The radius follows the handle length, so it
    /// matches the drawn line rather than a fixed world distance, and the
    /// editor setting scales it. An element handle answers before the gizmo does,
    /// because the points draw on top of it.
    fn update_hover(&mut self, view: usize, point: (f32, f32)) {
        if self.gizmo_drag.is_some() || self.camera_drag.is_some() {
            return;
        }
        let hovered_handle = self
            .scene_handle_at(view, point.0, point.1)
            .map(|scene_handle| match scene_handle {
                SceneHandle::Element(handle) | SceneHandle::Gizmo(handle) => handle,
            });
        self.set_hovered_handle(view, hovered_handle);
    }

    /// The handle under one pixel of one view, by the CPU ray test.
    ///
    /// The hover highlight and the press both answer through this one call,
    /// so a handle that lights up under the pointer is a handle the press
    /// grabs.
    fn handle_at(&self, view: usize, x: f32, y: f32) -> Option<u32> {
        let view_gizmo = self.gizmo_views.get(view)?;
        if view_gizmo.geometry.lines.is_empty() && view_gizmo.geometry.triangles.is_empty() {
            return None;
        }
        let (ray_origin, ray_direction) = self.scene_ray(view, x, y)?;
        let hit_radius = gizmo::hit_radius(
            view_gizmo.handle_length,
            self.gizmo_hit_radius,
            view_gizmo.world_per_pixel,
        );
        gizmo::hit_test(&view_gizmo.geometry, ray_origin, ray_direction, hit_radius)
    }

    /// Record the hovered handle, logging the change once - the suite's
    /// window into the feedback states.
    ///
    /// An element handle logs its own tokens, so a suite can tell the tool's
    /// points from the transform gizmo's arms without decoding the id.
    fn set_hovered_handle(&mut self, view: usize, hovered_handle: Option<u32>) {
        if self.hovered_handle == hovered_handle {
            return;
        }
        let previous_hovered_handle = self.hovered_handle;
        self.hovered_handle = hovered_handle;
        let was_element = previous_hovered_handle
            .is_some_and(|handle| gizmo::element_handle_slot(handle).is_some());
        match hovered_handle {
            Some(handle) if gizmo::element_handle_slot(handle).is_some() => debug!(
                target: telemetry_target::EDITOR,
                view,
                handle,
                "element hover handle"
            ),
            Some(handle) => debug!(
                target: telemetry_target::EDITOR,
                view,
                handle,
                "gizmo hover handle"
            ),
            None if was_element => debug!(
                target: telemetry_target::EDITOR,
                view,
                "element hover none"
            ),
            None => debug!(
                target: telemetry_target::EDITOR,
                view,
                "gizmo hover none"
            ),
        }
    }

    /// Publish every view's camera binding whose camera moved: the renderer
    /// reads the binding, so a navigation shows on the next frame.
    fn publish_cameras(&mut self) {
        for view in 0..self.views.len() {
            if !self.camera_dirty[view] {
                continue;
            }
            let Some(surface_id) = self.views[view].as_ref().map(|scene| scene.surface_id) else {
                continue;
            };
            let camera_binding =
                build_camera_binding(self.cameras[view].displayed(), self.viewport_settings.fov);
            self.host
                .set_surface_camera(surface_id, Some(camera_binding));
            self.camera_dirty[view] = false;
        }
    }

    /// Whether the shell's pointer is over the shell's own drawing.
    ///
    /// The pointer is kept in the main window's physical pixels, and the
    /// regions in logical points, so the scale factor converts one into the
    /// other. A pointer the editor has never seen is over nothing.
    pub(super) fn pointer_is_ui(&self) -> bool {
        let Some(shell_cursor) = self.shell_cursor else {
            return false;
        };
        is_shell_ui_point(
            (shell_cursor.x, shell_cursor.y),
            self.scale_factor,
            None,
            &self.overlay_regions,
        )
    }

    /// Finds the logical body rectangle of a scene view whose window is a
    /// docked child the composition overlay grows past that body.
    fn find_docked_scene_body(&self, view: usize) -> Option<ShellRect> {
        let scene = self.views.get(view)?.as_ref()?;
        if scene.popped || scene.window.detached {
            return None;
        }
        scene.body_rect
    }

    /// Finds the logical body rectangle of the game window when it is a
    /// docked child the composition overlay grows past that body.
    fn find_docked_game_body(&self) -> Option<ShellRect> {
        let docked_child = self
            .game_surface
            .as_ref()
            .is_some_and(|game| !game.detached);
        self.game_body_rect.filter(|_| docked_child)
    }

    /// Whether a scene view's pointer is over the shell's own UI rather than
    /// the viewport: one of the overlay's chips, or the margin the composition
    /// overlay grows the view's window by, where the shell draws the tab bar
    /// and the splitters. The pointer's child-local pixels are offset by the
    /// view's origin into the main window's physical pixels.
    fn scene_point_is_ui(&self, view: usize) -> bool {
        let Some((x, y)) = self.scene_cursor[view] else {
            return false;
        };
        let (origin_x, origin_y) = self.view_origin(view);
        // The window under the pointer may be the scene's while the shell's
        // chrome is drawn over it: the composition overlay grows each view's
        // window past the viewport so no seam shows, and a splitter or the tab
        // bar sits in that margin. A press there belongs to the UI, or
        // starting a resize would also ask the scene what it hit and clear the
        // selection.
        is_shell_ui_point(
            (origin_x + x, origin_y + y),
            self.scale_factor,
            self.find_docked_scene_body(view),
            &self.overlay_regions,
        )
    }

    /// Whether the game viewport's pointer is over the shell's own UI rather
    /// than the project view: one of the overlay's chips, or the margin the
    /// composition overlay grows the game window by, where the shell draws the
    /// tab bar and the splitters around the viewport. While the game holds the
    /// input the shell claims nothing over its window.
    ///
    /// The pointer is the main window's client pixels, which is the space the
    /// game window's events are offset into; the body rectangle is in the
    /// shell's logical points.
    fn game_point_is_ui(&self) -> bool {
        let Some(shell_cursor) = self.shell_cursor else {
            return false;
        };
        is_game_pointer_over_ui(
            (shell_cursor.x, shell_cursor.y),
            self.scale_factor,
            self.find_docked_game_body(),
            self.game_input_captured,
            &self.overlay_regions,
        )
    }

    /// The scene view a scripted point in the main window falls in, when the
    /// shell's own UI does not own the point.
    ///
    /// A point over an overlay region, or in the margin the composition
    /// overlay grows a view's window by, belongs to the shell just as it does
    /// for a real pointer, so a scripted click or drag there is not a scene
    /// gesture.
    fn find_scene_view_at(&self, point: (f32, f32)) -> Option<usize> {
        for view in 0..self.views.len() {
            let Some(scene) = &self.views[view] else {
                continue;
            };
            if !scene.window.visible {
                continue;
            }
            let (origin_x, origin_y) = self.view_origin(view);
            let (width, height) = scene.window.size();
            let view_bounds = ShellRect {
                x: origin_x,
                y: origin_y,
                width: width as f32,
                height: height as f32,
            };
            if !view_bounds.contains(point.0, point.1) {
                continue;
            }
            return (!is_shell_ui_point(
                point,
                self.scale_factor,
                self.find_docked_scene_body(view),
                &self.overlay_regions,
            ))
            .then_some(view);
        }
        None
    }

    /// Queue one pick at an explicit surface pixel and return its id. The
    /// answer arrives in [`Self::drain_scene_picks`]. This is the half the
    /// click pick and the scripted gizmo grab share.
    fn queue_scene_pick_at(&mut self, view: usize, x: u32, y: u32) -> Option<u64> {
        let (width, height) = self.views.get(view)?.as_ref()?.window.size();
        let world = self.host.host_mut().engine_mut().world_mut();
        let pick_requests = ensure_resource::<PickRequests>(world);
        Some(pick_requests.request(to_scene_surface_id(view), width, height, x, y))
    }

    /// Apply the answers to scene picks. An entity moves the shared selection
    /// to it, and empty space clears the selection. The next publish derives
    /// the outline and the handles from the new selection.
    fn drain_scene_picks(&mut self) {
        let world = self.host.host_mut().engine_mut().world_mut();
        let Some(pick_results_resource) = world.get_resource_mut::<PickResults>() else {
            return;
        };
        let pick_results = pick_results_resource.take();
        for result in pick_results {
            let is_this_press = self
                .press_pick
                .as_ref()
                .is_some_and(|press| press.request_id == result.request.id);
            if !is_this_press {
                continue;
            }
            // The press pixel belonged to this answer, so a later answer must
            // not apply it again.
            self.press_pick = None;
            match result.hit {
                PickHit::Entity(entity) => {
                    debug!(
                        target: telemetry_target::EDITOR,
                        entity = %entity,
                        "scene pick entity"
                    );
                    // An armed Inspector row takes the click as its reference
                    // and leaves the selection alone: the person is naming a
                    // target, not changing what they are editing.
                    let armed_request = world
                        .get_resource_mut::<EntityPickRequest>()
                        .and_then(|request| request.take());
                    if let Some(armed_request) = armed_request {
                        let recorded_edit = inspector::build_entity_reference_write(
                            armed_request.entity,
                            &armed_request.component_type_name,
                            &armed_request.field_name,
                            Some(entity),
                        );
                        if let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() {
                            pending.push_recorded(
                                recorded_edit.commands,
                                recorded_edit.label,
                                Some(recorded_edit.coalesce_key),
                            );
                        }
                        debug!(
                            target: telemetry_target::EDITOR,
                            component = armed_request.component_type_name.as_str(),
                            field = armed_request.field_name.as_str(),
                            "inspector entity pick answered"
                        );
                    } else if let Some(selection) = world.get_resource_mut::<EditorSelection>() {
                        if selection.primary_entity() != Some(entity)
                            || selection.entities().len() != 1
                        {
                            selection.select_only(entity);
                            debug!(
                                target: telemetry_target::EDITOR,
                                entity = %entity,
                                "selection changed"
                            );
                        }
                    }
                }
                PickHit::Nothing => {
                    debug!(
                        target: telemetry_target::EDITOR,
                        "scene pick nothing"
                    );
                    if let Some(selection) = world.get_resource_mut::<EditorSelection>() {
                        selection.clear_entities();
                        selection.clear_elements();
                    }
                }
            }
        }
    }

    /// Projects every visible entity into every visible scene view and
    /// publishes what each one shows: the shell's clickable badges and the
    /// icons a renderer draws in the scene's depth.
    ///
    /// Only this side can say where an entity appears on screen, because it
    /// owns the views' cameras and the renderer's projection terms. Each view
    /// shows at most [`pill_editor_core::boundary::BADGES_PER_VIEW_MAX`]
    /// badges. An entity behind the camera or outside the viewport is left
    /// out, so the overlay stays readable instead of covering the scene with
    /// chips. A badge on the scale gizmo's centre cube is left out too: it
    /// would hide the cube and take the presses meant for it.
    ///
    /// The icon and the colour come from the same snapshot the shell draws
    /// from, so a badge and an Inspector section never disagree about a type's
    /// icon. The icon sheet is rasterized once, on the first frame the editor
    /// draws.
    fn publish_icons(&mut self) {
        self.badges.clear();
        self.ensure_icon_sheet();
        // Read every translation once, so each view projects the same list
        // instead of reading the world again.
        let entity_translations = self.entity_translations();
        let badge_marks = self.badge_marks();
        let selected_entities = self.selected_entities();
        // The state the shell reported on its last pass. The renderer builds the
        // frame before the shell runs, so a hover or a press shows up in the
        // next publish rather than this one.
        let (hot_badge, pressed_badge) = self.hot_and_pressed_badges();
        let badge_state = BadgeState {
            hot_badge,
            pressed_badge,
        };
        let badge_size_pixels = self.badge_size_pixels();
        let scale_cube_position = self.scale_cube_position();
        self.report_badge_state(&badge_state, &selected_entities);
        let mut quads: std::collections::BTreeMap<SurfaceId, Vec<IconQuad>> =
            std::collections::BTreeMap::new();
        for view in 0..self.views.len() {
            let Some(scene) = self.views[view].as_ref() else {
                continue;
            };
            if !scene.window.visible {
                continue;
            }
            let surface_id = scene.surface_id;
            // The view's camera terms, taken once for every entity it places.
            let Some(projection) = self.screen_projection(view) else {
                continue;
            };
            let (width, height) = projection.size();
            let (origin_x, origin_y) = self.view_origin(view);
            let scale_cube_pixel =
                scale_cube_position.and_then(|position| projection.project(position));
            let mut drawn_count = 0usize;
            for &(entity, translation) in &entity_translations {
                if drawn_count >= pill_editor_core::boundary::BADGES_PER_VIEW_MAX {
                    break;
                }
                let Some((x, y)) = projection.project(translation) else {
                    continue;
                };
                if x < 0.0 || y < 0.0 || x > width || y > height {
                    continue;
                }
                let covers_scale_cube = scale_cube_pixel.is_some_and(|(cube_x, cube_y)| {
                    (x - cube_x).hypot(y - cube_y) < badge_size_pixels / 2.0
                });
                if covers_scale_cube {
                    continue;
                }
                self.badges.push(ShellBadge {
                    view_index: view,
                    x: (origin_x + x) / self.scale_factor,
                    y: (origin_y + y) / self.scale_factor,
                    entity,
                });
                if let Some(mark) = badge_marks.get(&entity) {
                    let (tint, brightness) = build_badge_style(
                        &badge_state,
                        entity,
                        selected_entities.contains(&entity),
                    );
                    quads.entry(surface_id).or_default().push(IconQuad {
                        world_position: translation,
                        size_pixels: badge_size_pixels,
                        uv: mark.uv,
                        shape: mark.shape,
                        tint,
                        brightness,
                    });
                }
                drawn_count += 1;
            }
        }
        self.publish_icon_quads(quads);
    }

    /// Builds the icon sheet once, on the first frame it is needed.
    fn ensure_icon_sheet(&mut self) {
        if self.icon_sheet_built {
            return;
        }
        self.icon_sheet_built = true;
        self.icon_sheet = pill_editor_core::icon_sheet::rasterize();
        match self.icon_sheet.as_ref() {
            Some(sheet) => pill_core::debug!(
                target: telemetry_target::EDITOR,
                width = sheet.width(),
                height = sheet.height(),
                revision = sheet.revision(),
                "icon sheet built"
            ),
            None => pill_core::warn!(
                target: telemetry_target::EDITOR,
                "icon sheet refused: the vendored faces did not load"
            ),
        }
    }

    /// The mark each badged entity shows: the icon its types resolve to, or the
    /// plain dot an entity gets when no declaration covers it.
    fn badge_marks(&self) -> std::collections::HashMap<Entity, BadgeMark> {
        let world = self.host.host().engine().world();
        let Some(snapshot) = world.get_resource::<pill_editor_core::editor_state::EditorSnapshot>()
        else {
            return std::collections::HashMap::new();
        };
        let mut badge_marks = std::collections::HashMap::new();
        for entry in &snapshot.entities {
            let mark = match pill_editor_core::editor_icons::resolve_badge_icon(
                &snapshot.icons,
                &entry.component_types,
                &entry.archetype_label,
            ) {
                Some(icon) => BadgeMark {
                    shape: IconShape::Sheet,
                    uv: self
                        .icon_sheet
                        .as_ref()
                        .map(|sheet| sheet.compute_cell_texture_coordinates(icon))
                        .unwrap_or([0.0; 4]),
                },
                None => BadgeMark {
                    shape: IconShape::Dot,
                    uv: [0.0; 4],
                },
            };
            badge_marks.insert(entry.entity, mark);
        }
        badge_marks
    }

    /// The entities the shared selection holds.
    fn selected_entities(&self) -> std::collections::HashSet<Entity> {
        self.host
            .host()
            .engine()
            .world()
            .get_resource::<pill_editor_core::editor_state::EditorSelection>()
            .map(|selection| selection.entities().iter().copied().collect())
            .unwrap_or_default()
    }

    /// The badge the pointer is over and the one it is pressing, as the shell's
    /// last pass reported them.
    fn hot_and_pressed_badges(&self) -> (Option<Entity>, Option<Entity>) {
        (self.hot_badge, self.pressed_badge)
    }

    /// Reports the pointer's badge state once per change, with the brightness
    /// the style gives the mark it names.
    ///
    /// The state reaches the icons a frame after the shell sees it, so this
    /// log line says when a hover or a press reached them. The brightness says
    /// what it did, and the editor suite asserts on these fields instead of on
    /// a pixel.
    fn report_badge_state(
        &mut self,
        badge_state: &BadgeState,
        selected_entities: &std::collections::HashSet<Entity>,
    ) {
        let published_badge_state = (badge_state.hot_badge, badge_state.pressed_badge);
        if self.published_badge_state == Some(published_badge_state) {
            return;
        }
        self.published_badge_state = Some(published_badge_state);
        let label = |entity: Option<Entity>| {
            entity
                .map(|entity| entity.to_string())
                .unwrap_or_else(|| "none".to_string())
        };
        let brightness = |entity: Option<Entity>| {
            entity
                .map(|entity| {
                    build_badge_style(badge_state, entity, selected_entities.contains(&entity)).1
                })
                .unwrap_or(1.0)
        };
        pill_core::debug!(
            target: telemetry_target::EDITOR,
            hot = %label(badge_state.hot_badge),
            hot_brightness = brightness(badge_state.hot_badge),
            pressed = %label(badge_state.pressed_badge),
            "badge state"
        );
    }

    /// The side of one icon's quad, in the surface's pixels.
    ///
    /// The icon size setting is in logical points, so it follows the display
    /// scale, and the sheet's margin is divided out so the mark itself draws at
    /// that size rather than at the cell's.
    fn badge_size_pixels(&self) -> f32 {
        let icon_size_points = self
            .host
            .host()
            .engine()
            .world()
            .get_resource::<pill_editor_core::editor_state::EditorSnapshot>()
            .map(|snapshot| snapshot.editor_settings.gizmo_icon_size)
            .unwrap_or(pill_editor_core::editor_settings::GIZMO_ICON_SIZE_DEFAULT);
        icon_size_points * self.scale_factor / pill_editor_core::icon_sheet::SHEET_MARK_FRACTION
    }

    /// Writes the sheet and the quads where a renderer reads them.
    fn publish_icon_quads(&mut self, quads: std::collections::BTreeMap<SurfaceId, Vec<IconQuad>>) {
        let sheet = self
            .icon_sheet
            .as_ref()
            .map(|sheet| pill_ui_frame::UiTexture {
                id: SHEET_TEXTURE_ID,
                width: sheet.width(),
                height: sheet.height(),
                revision: sheet.revision(),
                pixels: sheet.shared_pixels(),
                filter: pill_ui_frame::UiTextureFilter::Linear,
            });
        let surface_count = quads.len();
        let quad_count: usize = quads.values().map(Vec::len).sum();
        let world = self.host.host_mut().engine_mut().world_mut();
        let icons = editor_icons_mut(world);
        icons.sheet = sheet;
        icons.quads = quads;
        let published_icon_counts = (surface_count, quad_count);
        if self.published_icon_quad_counts == Some(published_icon_counts) {
            return;
        }
        self.published_icon_quad_counts = Some(published_icon_counts);
        pill_core::debug!(
            target: telemetry_target::EDITOR,
            surfaces = surface_count,
            quads = quad_count,
            sheet = self.icon_sheet.is_some(),
            "icon quads"
        );
    }

    /// Returns every live entity that carries a transform, with its world
    /// translation, in slot order.
    ///
    /// The transform's component id and the `translation` field's place in
    /// its row are resolved once. Each entity's three floats are then read
    /// straight from its row bytes, which keeps the loop cheap for a world of
    /// thousands of entities that the editor repeats every frame. The field
    /// layout is the one the generic field path reads, so the executable still
    /// needs no query of its own outside a frame. A transform whose
    /// `translation` is not three `f32`s yields no translations at all.
    fn entity_translations(&mut self) -> Vec<(Entity, [f32; 3])> {
        const TRANSLATION_BYTES: usize = 3 * std::mem::size_of::<f32>();
        let world = self.host.host_mut().engine_mut().world();
        let Some(transform_component_id) = world
            .resolve_component_id_by_name_any(TRANSFORM_SHARED_NAME)
            .ok()
            .flatten()
        else {
            return Vec::new();
        };
        let Some(translation_field) = world
            .component_field_layout(transform_component_id)
            .and_then(|fields| fields.iter().find(|field| field.name == "translation"))
        else {
            return Vec::new();
        };
        if translation_field.type_tag != "array:f32" || translation_field.size != TRANSLATION_BYTES
        {
            return Vec::new();
        }
        let byte_offset = translation_field.offset;
        world
            .live_entities()
            .into_iter()
            .filter_map(|entity| {
                let row = world.descriptor_component_bytes(entity, transform_component_id)?;
                let bytes = row.get(byte_offset..byte_offset + TRANSLATION_BYTES)?;
                let mut translation = [0.0f32; 3];
                for (axis, axis_bytes) in bytes.as_chunks::<4>().0.iter().enumerate() {
                    translation[axis] = f32::from_ne_bytes(*axis_bytes);
                }
                Some((entity, translation))
            })
            .collect()
    }

    /// Applies the recovery document a previous run left behind.
    ///
    /// The document is applied on the first frame where the shell's session
    /// exists, because the dock lives in that session. The shell builds its
    /// own default or saved dock when it loads, and the recovered arrangement
    /// replaces it before that frame draws. The selection is restored from
    /// display handles looked up in the live entity table: a recovered run
    /// spawns the same entities, so a run that does not spawn some of them
    /// selects fewer.
    fn apply_recovered_state(&mut self) {
        let Some(recovery_document) = self.recovery_document.take() else {
            return;
        };
        let world = self.host.host_mut().engine_mut().world_mut();
        let Some(shell_state) = world.get_resource_mut::<EditorShellState>() else {
            // The shell has not claimed its session yet: try again next frame.
            self.recovery_document = Some(recovery_document);
            return;
        };
        let surface_count = recovery_document.dock.state().surfaces_count();
        shell_state.dock = recovery_document.dock.clone();
        let mut selection = world
            .get_resource::<EditorSelection>()
            .cloned()
            .unwrap_or_default();
        let entities: Vec<Entity> = recovery_document
            .entities
            .iter()
            .filter_map(|handle| resolve_display_entity(world, handle))
            .collect();
        let restored_entity_count = entities.len();
        // A stored document may name more than one subject. The resource wins
        // over an entity, and an entity over an asset, matching the order
        // `EditorSelection::inspector_state` resolves a stored selection by.
        if let Some(resource) = recovery_document.resource.clone() {
            selection.select_resource(resource);
        } else if !entities.is_empty() {
            selection.set_entities(entities);
        } else if let Some(asset) = recovery_document.asset.clone() {
            selection.select_asset(asset);
        } else {
            selection.clear_all();
        }
        if let Some(resource) = world.get_resource_mut::<EditorSelection>() {
            *resource = selection;
        }
        debug!(
            target: telemetry_target::EDITOR,
            surfaces = surface_count,
            entities = restored_entity_count,
            "recovered editor state after an unclean exit"
        );
    }

    /// Saves what a run after a crash needs: the arrangement and the selection,
    /// and a copy of a scene with unsaved edits.
    ///
    /// Each is written only when it changed, and compared at most once per
    /// [`RECOVERY_AUTOSAVE_INTERVAL`]. The first check starts once the shell's
    /// session exists. The modules are loaded by then, so the components of a
    /// recovered scene are known.
    fn autosave_recovery(&mut self) {
        let is_check_due = self
            .last_recovery_check_at
            .is_none_or(|checked_at| checked_at.elapsed() >= RECOVERY_AUTOSAVE_INTERVAL);
        if !is_check_due {
            return;
        }
        let engine = self.host.host_mut().engine_mut();
        let world = engine.world_mut();
        let Some(shell_state) = world.get_resource::<EditorShellState>() else {
            return;
        };
        self.last_recovery_check_at = Some(Instant::now());
        let selection = world
            .get_resource::<EditorSelection>()
            .cloned()
            .unwrap_or_default();
        let document =
            pill_editor_core::layout::RecoveryDocument::capture(&shell_state.dock, &selection);
        // The whole text is compared, so a tab switch or a moved splitter
        // counts like any other change.
        let document_text = serde_json::to_string(&document).ok();
        if document_text != self.written_recovery_text {
            self.written_recovery_text = document_text;
            pill_editor_core::layout::write_recovery(&document);
        }
        if self.scene_recovery_started {
            pill_editor_core::scene_recovery::autosave_scene(engine);
        } else {
            self.scene_recovery_started = true;
            pill_editor_core::scene_recovery::start_scene_recovery(
                world,
                pill_editor_core::layout::layout_directory(),
            );
        }
    }

    /// Clears the Console's selected rows when a new entity or asset is
    /// selected.
    ///
    /// Ctrl+C copies the Console's rows while any are selected, and the shared
    /// selection otherwise. Clearing the rows makes it copy whichever the
    /// person selected last. A selection that only became empty keeps the rows,
    /// because nothing replaced them.
    fn clear_replaced_console_selection(&mut self) {
        let world = self.host.host_mut().engine_mut().world_mut();
        let Some(selection) = world.get_resource::<EditorSelection>() else {
            return;
        };
        if selection.entities() == self.last_selected_entities
            && selection.asset_path() == self.last_selected_asset_path.as_deref()
        {
            return;
        }
        self.last_selected_entities = selection.entities().to_vec();
        self.last_selected_asset_path = selection.asset_path().map(str::to_string);
        if self.last_selected_entities.is_empty() && self.last_selected_asset_path.is_none() {
            return;
        }
        if let Some(shell_state) = world.get_resource_mut::<EditorShellState>() {
            shell_state.console_session.selection.clear();
        }
    }

    /// Publish the shared selection as the renderer's outline set: the orange
    /// outline drawn around every selected entity, whether the Entities tab or
    /// a scene pick moved the selection. One resource write per change, before
    /// the frame that draws it.
    fn publish_selection_outline(&mut self) {
        let world = self.host.host_mut().engine_mut().world_mut();
        let selected_entities: Vec<Entity> = world
            .get_resource::<EditorSelection>()
            .map(|selection| selection.entities().to_vec())
            .unwrap_or_default();
        if selected_entities == self.outlined_entities {
            return;
        }
        self.outlined_entities = selected_entities.clone();
        let outlines = ensure_resource::<SelectionOutlines>(world);
        outlines.entities = selected_entities.clone();
        match selected_entities.last() {
            Some(entity) => debug!(
                target: telemetry_target::EDITOR,
                entity = %entity,
                count = selected_entities.len(),
                "outline set"
            ),
            None => debug!(
                target: telemetry_target::EDITOR,
                "outline cleared"
            ),
        }
    }

    /// Publish the shared selection as the entity set the engine's gizmo pass
    /// draws for. This is what a component's own gizmo sees as selected, no
    /// matter whether the Entities tab or a scene pick moved the selection. One
    /// resource write per change, before the frame that draws it.
    fn publish_gizmo_selection(&mut self) {
        let world = self.host.host_mut().engine_mut().world_mut();
        let selected_entities: Vec<Entity> = world
            .get_resource::<EditorSelection>()
            .map(|selection| selection.entities().to_vec())
            .unwrap_or_default();
        // The pointer's entity is never published, so a gizmo sees no hovered
        // entity: the pass takes `None` for it.
        let gizmo_selection = ensure_resource::<GizmoSelection>(world);
        let selection_changed = gizmo_selection.replace(selected_entities.clone(), None);
        if selection_changed {
            debug!(
                target: telemetry_target::EDITOR,
                count = selected_entities.len(),
                "gizmo selection"
            );
        }
    }

    /// Runs the command the active keymap binds to a chord, if any, and
    /// reports whether a command was bound.
    ///
    /// The registry is the only source of chords, so a preset or a keybindings
    /// override changes what a key does without a restart and without a second
    /// table in this executable. An id this executable does not implement is
    /// handed to the modules through [`Self::invoke_command`], which logs
    /// `[editor] command invoked`.
    fn run_bound_command(&mut self, key: KeyCode, modifiers: EngineModifiers) -> bool {
        // Nothing is bound until the keybindings document has been read once.
        // A key that arrives during the first frames would otherwise run the
        // built-in preset's binding, so a stray Space at window creation would
        // pause the engine before the project's own file replaced the table.
        if !self.keybindings_applied {
            return false;
        }
        // A focused text field keeps the keys it types and edits with: W must
        // not switch the tool, nor Ctrl+Z undo a scene edit, while a person
        // writes a value. A captured game takes the keys first, so a field left
        // focused behind it holds nothing back.
        if self.text_field_focused
            && !self.game_input_captured
            && is_text_field_chord(key, modifiers)
        {
            return false;
        }
        // A tool that owns an element selection hears the key before the
        // keybindings do: it can take the chord or answer with recorded
        // commands. Every other key falls through to the binding below. While
        // the game holds the input a tool hears nothing: the keys that reach
        // the keymap then are the game's.
        if !self.game_input_captured && self.tool_element_key(key) {
            return true;
        }
        let world = self.host.host_mut().engine_mut().world_mut();
        CommandRegistry::ensure(world);
        let resolved_command_id = world
            .get_resource::<CommandRegistry>()
            .and_then(|registry| registry.resolve(key, modifiers))
            .map(|spec| spec.id.clone());
        let Some(command) = resolved_command_id else {
            return false;
        };
        // While the game holds the input the editor keeps the release command
        // and Play/Pause on a chord with a modifier; every other key is the
        // game's.
        if self.game_input_captured && !game_capture::is_editor_shortcut_kept(&command, modifiers) {
            return false;
        }
        // While the editor UI debugger is picking, the picker owns the
        // editor's input: a shortcut does nothing except the debugger's own
        // toggle, which turns it off.
        if command != "editor.ui_debugger_toggle" && self.ui_debugger_picking() {
            return false;
        }
        if let Some(action) = command_action(&command) {
            debug!(
                target: telemetry_target::EDITOR,
                command = command.as_str(),
                "shortcut ran"
            );
            match action {
                CommandAction::GizmoTool(mode) => self.set_gizmo_tool(mode),
                CommandAction::Undo => self.scripted_undo(),
                CommandAction::Redo => self.scripted_redo(),
                CommandAction::PauseToggle => self.scripted_pause_toggle(),
                CommandAction::Step => self.scripted_step(),
                CommandAction::PlayToggle => self.scripted_play_toggle(),
                CommandAction::ToggleUiDebugger => self.toggle_ui_debugger(),
                CommandAction::GameInputRelease => self.release_game_input("shortcut"),
                CommandAction::ResetLayout => self.reset_layout(),
                CommandAction::Clipboard(clipboard_action) => {
                    self.queue_clipboard_action(clipboard_action)
                }
            }
        } else {
            // The registry only resolves ids something registered, so an id
            // this executable does not implement belongs to a module.
            self.invoke_command(CommandInvocation::without_target(command));
        }
        true
    }

    /// Puts the default dock layout back, for the shortcut and the scripted
    /// channel. The Window menu's row resets it in the shell.
    fn reset_layout(&mut self) {
        let world = self.host.host_mut().engine_mut().world_mut();
        let Some(shell_state) = world.get_resource_mut::<EditorShellState>() else {
            warn!(
                target: telemetry_target::EDITOR,
                "a layout reset needs the shell module's state"
            );
            return;
        };
        shell_state.dock.reset_to_default();
    }

    /// Puts every editor setting and shortcut back to its default, for the
    /// confirmed menu row and the scripted channel.
    ///
    /// The settings and keybindings files are put aside, and their watches apply
    /// the defaults from the next frame. The gizmo's tool, space and snapping
    /// live in the world and are written to the file whenever they change, so
    /// they are reset here too: a stale value would bring the file back.
    fn reset_factory_settings(&mut self) {
        // Step 1: put the files aside.
        let moved_file_count = match editor_settings::reset_state_files(&layout_directory()) {
            Ok(moved_file_count) => moved_file_count,
            Err(message) => {
                warn!(
                    target: telemetry_target::EDITOR,
                    error = message.as_str(),
                    "factory settings reset failed"
                );
                self.push_toast(
                    Notification::failure("Factory settings not restored").with_detail(message),
                );
                return;
            }
        };
        // Step 2: reset the gizmo and its tool.
        let gizmo_settings = GizmoSettings::default();
        let world = self.host.host_mut().engine_mut().world_mut();
        let tool_name = tools::BuiltinTool::from(gizmo_settings.mode).name();
        if let Err(message) = tools::activate_tool(world, Some(tool_name)) {
            warn!(
                target: telemetry_target::EDITOR,
                error = message.as_str(),
                "default tool not activated"
            );
        }
        if let Some(gizmo_state) = world.get_resource_mut::<GizmoState>() {
            gizmo_state.settings = gizmo_settings;
            gizmo_state.tool_frame = None;
        }
        self.last_written_gizmo_settings = Some(gizmo_settings);
        // Step 3: say what happened, and what still waits for a restart.
        debug!(
            target: telemetry_target::EDITOR,
            files = moved_file_count,
            "factory settings restored"
        );
        self.push_toast(
            Notification::success("Factory settings restored")
                .with_detail("Settings marked Restart change at the next start.".to_string()),
        );
    }

    /// Turns the editor UI debugger on or off from F12, and brings its tab
    /// forward when it turns on.
    ///
    /// The state lives in the shell's session, so the shell's own menu row and
    /// the scripted channel flip the same value and log the same line.
    fn toggle_ui_debugger(&mut self) {
        let enabled = {
            let world = self.host.host_mut().engine_mut().world_mut();
            let Some(shell_state) = world.get_resource_mut::<EditorShellState>() else {
                return;
            };
            shell_state.ui_debugger.toggle();
            let debugger = &shell_state.ui_debugger;
            debug!(
                target: telemetry_target::EDITOR,
                state = debugger.state_name(),
                picking = debugger.picking,
                "editor ui debugger"
            );
            debugger.enabled
        };
        if enabled {
            self.activate_panel(EditorPanel::EditorUiDebugger);
        }
    }

    /// Whether the editor UI debugger's picker holds the editor's input.
    fn ui_debugger_picking(&mut self) -> bool {
        let world = self.host.host_mut().engine_mut().world_mut();
        world
            .get_resource::<EditorShellState>()
            .is_some_and(|shell_state| shell_state.ui_debugger.picking)
    }

    /// Opens the source line the editor UI debugger asked to open.
    fn open_source(&mut self, source: &pill_editor_core::ui_debugger::SourceLocation) {
        let absolute_file_path = resolve_source_file_path(&source.file);
        match self.open_in_code_editor(&absolute_file_path.to_string_lossy(), Some(source.line)) {
            Ok((command, target)) => debug!(
                target: telemetry_target::EDITOR,
                command = command.as_str(),
                target = target.as_str(),
                "source opened"
            ),
            Err((command, error)) => warn!(
                target: telemetry_target::EDITOR,
                command = command.as_str(),
                error = error.as_str(),
                "source open failed"
            ),
        }
    }

    /// The first visible scene view, the scripted drag's default target.
    fn visible_scene_view(&self) -> Option<usize> {
        (0..self.views.len()).find(|view| {
            self.views[*view]
                .as_ref()
                .is_some_and(|scene| scene.window.visible)
        })
    }

    /// Resolve a scripted edit's target: the entity, the registered
    /// component name and the field's current value.
    ///
    /// # Errors
    ///
    /// Returns a message naming the entity, the component or the field that
    /// could not be found, which the scripted channel reports back.
    fn resolve_edit_target(
        &mut self,
        entity_text: &str,
        component_text: &str,
        field_name: &str,
    ) -> Result<(Entity, String, FieldValue), String> {
        let world = self.host.host_mut().engine_mut().world_mut();
        let Some(entity) = resolve_display_entity(world, entity_text) else {
            return Err(format!("no entity named '{entity_text}'"));
        };
        let Some(component_name) = resolve_component_name(world, component_text) else {
            return Err(format!("no component named '{component_text}'"));
        };
        let current_field_value = world
            .read_component_field(entity, &component_name, field_name)
            .map_err(|_| format!("'{component_name}' has no field '{field_name}'"))?;
        Ok((entity, component_name, current_field_value))
    }

    /// Queue the recorded step that writes `settings_document` to
    /// `asset_path`'s asset settings, labelled with `key_path_text`.
    fn queue_settings_value(
        &mut self,
        asset_path: &str,
        key_text: &str,
        settings_document: serde_json::Value,
    ) {
        let (edit, label) =
            inspector::build_asset_settings_edit(asset_path, settings_document, key_text);
        let coalesce_key = inspector::build_asset_settings_coalesce_key(asset_path, key_text);
        let world = self.host.host_mut().engine_mut().world_mut();
        if let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() {
            pending.push_recorded(vec![edit], label, Some(coalesce_key));
        }
    }

    /// Apply the command sets the loaded modules queued.
    ///
    /// A set is plain data, but its rows must be dropped with the module that
    /// registered them. Each owner is tied to that module's liveness marker, and
    /// a module-owned set whose marker is gone is forgotten, so a menu never
    /// offers a command that nothing answers.
    fn sync_commands(&mut self) {
        // Step 1: register what the modules queued, replacing their old sets.
        let (registrations, draw_requests) = {
            let world = self.host.host_mut().engine_mut().world_mut();
            world
                .get_resource_mut::<CommandRegistrations>()
                .map(|registrations| (registrations.drain(), registrations.drain_draws()))
                .unwrap_or_default()
        };
        for registration in registrations {
            // Holding the marker is what keeps the owner live until the
            // module unloads; the map's key is the owner's liveness.
            self.module_markers
                .entry(registration.command_owner.clone())
                .or_default();
            let command_count = registration.commands.len();
            let world = self.host.host_mut().engine_mut().world_mut();
            let Some(registry) = world.get_resource_mut::<CommandRegistry>() else {
                continue;
            };
            registry.register(&registration.command_owner, registration.commands);
            debug!(
                target: telemetry_target::EDITOR,
                owner = registration.command_owner.as_str(),
                commands = command_count,
                "command registered"
            );
        }
        // Step 2: bind the draw functions to the same markers, so a place
        // never calls into a module that unloaded.
        for request in draw_requests {
            let liveness_marker = self
                .module_markers
                .entry(request.source.to_string())
                .or_default();
            let world = self.host.host_mut().engine_mut().world_mut();
            let Some(draws) = world.get_resource_mut::<CommandDraws>() else {
                continue;
            };
            draws.register(&request, liveness_marker);
            debug!(
                target: telemetry_target::EDITOR,
                command = request.command_id,
                slot = request.slot.name(),
                source = request.source,
                "command draw registered"
            );
        }
        // Step 3: forget the sets whose module is gone. The built-ins belong
        // to no module and are kept.
        let live_owners: std::collections::BTreeSet<String> =
            self.module_markers.keys().cloned().collect();
        let world = self.host.host_mut().engine_mut().world_mut();
        if let Some(draws) = world.get_resource_mut::<CommandDraws>() {
            let dropped_count = draws.remove_unloaded_registrations();
            if dropped_count > 0 {
                debug!(
                    target: telemetry_target::EDITOR,
                    dropped = dropped_count,
                    "command draw dropped"
                );
            }
        }
        let Some(registry) = world.get_resource_mut::<CommandRegistry>() else {
            return;
        };
        let dropped_owners: Vec<String> = registry
            .command_owners()
            .filter(|owner| *owner != BUILTIN_COMMAND_OWNER && !live_owners.contains(*owner))
            .map(str::to_string)
            .collect();
        for owner in dropped_owners {
            registry.forget(&owner);
            debug!(
                target: telemetry_target::EDITOR,
                owner = owner.as_str(),
                "command owner dropped"
            );
        }
    }

    /// Hands one invocation to the modules and logs it.
    ///
    /// The module that owns the id takes it from
    /// [`pill_editor_core::commands::CommandInbox`] on its next update; one
    /// nobody takes ages out there.
    fn invoke_command(&mut self, invocation: CommandInvocation) {
        let target_label = command_target_label(&invocation.target);
        let command_id = invocation.id.clone();
        let world = self.host.host_mut().engine_mut().world_mut();
        if let Some(inbox) = world.get_resource_mut::<CommandInbox>() {
            inbox.push(invocation);
        }
        debug!(
            target: telemetry_target::EDITOR,
            command = command_id.as_str(),
            target = target_label.as_str(),
            "command invoked"
        );
    }

    /// Apply the module panels' registration requests.
    ///
    /// A request names a draw function that lives in the requesting module's
    /// image, so the executable ties it to that module's liveness marker. The
    /// registry hands the function out only while the marker is alive, and a
    /// reload drops the marker (see [`Self::fold_host_notices`]).
    fn sync_panels(&mut self) {
        let requests = {
            let world = self.host.host_mut().engine_mut().world_mut();
            world
                .get_resource_mut::<PanelRegistrations>()
                .map(|registrations| registrations.drain())
                .unwrap_or_default()
        };
        if requests.is_empty() {
            return;
        }
        for request in requests {
            let liveness_marker = self
                .module_markers
                .entry(request.source.to_string())
                .or_default();
            let slot = {
                let world = self.host.host_mut().engine_mut().world_mut();
                match world.get_resource_mut::<PanelRegistry>() {
                    Some(registry) => registry.register(
                        request.id,
                        request.title,
                        request.source,
                        request.draw,
                        liveness_marker,
                    ),
                    None => continue,
                }
            };
            debug!(
                target: telemetry_target::EDITOR,
                id = request.id,
                slot,
                source = request.source,
                "panel registered"
            );
            match self
                .panel_requests
                .iter_mut()
                .find(|known| known.id == request.id)
            {
                Some(known) => *known = request,
                None => self.panel_requests.push(request),
            }
        }
    }

    /// Carry out the clipboard request the shell queued.
    ///
    /// A write puts the payload on the OS clipboard. A read decodes what it
    /// carries and applies the paste as one recorded step. Anything that could
    /// not be pasted - an unregistered component, a field this build no longer
    /// carries - is named in a notice, because a paste that quietly dropped
    /// part of an entity is worse than one that says what it left out.
    fn apply_clipboard(&mut self) {
        let request = {
            let world = self.host.host_mut().engine_mut().world_mut();
            world
                .get_resource_mut::<EditorClipboard>()
                .and_then(|clipboard| clipboard.take_request())
        };
        let Some(request) = request else {
            return;
        };
        match request {
            ClipboardRequest::Write(text) => {
                self.write_os_clipboard(&text, true);
            }
            ClipboardRequest::CopySelection { selection, is_cut } => {
                self.copy_selection(&selection, is_cut);
            }
            ClipboardRequest::Read => self.apply_paste(),
        }
    }

    /// Puts what `selection` holds on the OS clipboard, and queues the delete
    /// when it is a cut.
    ///
    /// Every field the payload cannot hold is named in a notice. A cut whose
    /// clipboard write failed deletes nothing, because the copy would be lost.
    fn copy_selection(&mut self, selection: &EditorSelection, is_cut: bool) {
        // Step 1: encode the selection as it is in the world now.
        let world = self.host.host_mut().engine_mut().world();
        let encoded_payload = match clipboard::encode_selection(world, selection) {
            Ok(Some(encoded_payload)) => encoded_payload,
            Ok(None) => return,
            Err(message) => {
                warn!(
                    target: telemetry_target::EDITOR,
                    error = message.as_str(),
                    "clipboard copy failed"
                );
                self.push_toast(Notification::warning("Clipboard").with_detail(message));
                return;
            }
        };
        if !self.write_os_clipboard(&encoded_payload.document_text, true) {
            return;
        }
        // Step 2: name what the clipboard does not hold.
        if !encoded_payload.uncarried_identifiers.is_empty() {
            let identifiers = encoded_payload.uncarried_identifiers.join(", ");
            warn!(
                target: telemetry_target::EDITOR,
                identifiers = identifiers.as_str(),
                "clipboard copy is incomplete"
            );
            self.push_toast(
                Notification::warning("Clipboard")
                    .with_detail(format!("not copied: {identifiers}")),
            );
        }
        // Step 3: a cut deletes the entities it copied, as one recorded step.
        if !is_cut {
            return;
        }
        if let Some((commands, label)) = clipboard::build_cut_commands(selection) {
            let world = self.host.host_mut().engine_mut().world_mut();
            if let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() {
                pending.push_recorded(commands, label, None);
            }
        }
    }

    /// Puts `clipboard_text` on the OS clipboard, reports the outcome and
    /// returns whether the clipboard holds the text.
    ///
    /// A failed write warns with the reason and, when `should_report_failure`
    /// is true, raises a toast for the person.
    fn write_os_clipboard(&mut self, clipboard_text: &str, should_report_failure: bool) -> bool {
        match crate::clipboard::write(clipboard_text) {
            Ok(()) => {
                debug!(
                    target: telemetry_target::EDITOR,
                    bytes = clipboard_text.len(),
                    writer = crate::clipboard::process_id(),
                    "clipboard written"
                );
                true
            }
            Err(message) => {
                warn!(
                    target: telemetry_target::EDITOR,
                    error = message.as_str(),
                    "clipboard write failed"
                );
                if should_report_failure {
                    self.push_toast(Notification::warning("Clipboard").with_detail(message));
                }
                false
            }
        }
    }

    /// Read the OS clipboard and apply what it carries, as one recorded step.
    fn apply_paste(&mut self) {
        // Step 1: Read the clipboard's text.
        let text = match crate::clipboard::read() {
            Ok(Some(text)) => text,
            Ok(None) => {
                self.push_toast(
                    Notification::warning("Nothing to paste").with_detail("The clipboard is empty"),
                );
                return;
            }
            Err(message) => {
                warn!(
                    target: telemetry_target::EDITOR,
                    error = message.as_str(),
                    "clipboard read failed"
                );
                self.push_toast(Notification::warning("Clipboard").with_detail(message));
                return;
            }
        };
        let world = self.host.host_mut().engine_mut().world_mut();
        // Step 2: Keep the raw text and decode what it carries.
        if let Some(clipboard) = world.get_resource_mut::<EditorClipboard>() {
            clipboard.last_read_text = text.clone();
        }
        let clipboard_payload = match clipboard::decode(&text) {
            Ok(clipboard_payload) => clipboard_payload,
            Err(message) => {
                warn!(
                    target: telemetry_target::EDITOR,
                    error = message.as_str(),
                    "clipboard payload refused"
                );
                self.push_toast(Notification::warning("Clipboard").with_detail(message));
                return;
            }
        };
        let selection = world
            .get_resource::<EditorSelection>()
            .cloned()
            .unwrap_or_default();
        let snapshot = world
            .get_resource::<EditorSnapshot>()
            .cloned()
            .unwrap_or_default();
        let engine = self.host.host_mut().engine_mut();
        let plan =
            match clipboard::build_paste_plan(engine, &clipboard_payload, &selection, &snapshot) {
                Ok(plan) => plan,
                Err(message) => {
                    warn!(
                        target: telemetry_target::EDITOR,
                        error = message.as_str(),
                        "clipboard paste refused"
                    );
                    self.push_toast(Notification::warning("Clipboard").with_detail(message));
                    return;
                }
            };
        // Step 3: Queue the paste as one recorded step, and report what could
        // not be pasted.
        let world = self.host.host_mut().engine_mut().world_mut();
        if !plan.commands.is_empty() {
            if let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() {
                pending.push_recorded(plan.commands, plan.label.clone(), None);
            }
        }
        if !plan.note.is_empty() {
            self.push_toast(Notification::warning("Clipboard").with_detail(plan.note.clone()));
        }
        debug!(
            target: telemetry_target::EDITOR,
            kind = clipboard_payload.kind(),
            label = plan.label.as_str(),
            skipped = plan.skipped_component_and_field_identifiers.len(),
            reader = crate::clipboard::process_id(),
            "clipboard pasted"
        );
        if !plan.skipped_component_and_field_identifiers.is_empty() {
            let message = format!(
                "skipped {}",
                plan.skipped_component_and_field_identifiers.join(", ")
            );
            self.push_toast(Notification::warning("Clipboard").with_detail(message));
        }
    }

    /// Apply the editor API's callback requests.
    ///
    /// A request names a callback that lives in the requesting module's image,
    /// so the executable ties it to that module's liveness marker. The
    /// registry hands a callback out only while the marker is alive, and a
    /// reload drops the marker (see [`Self::fold_host_notices`]).
    fn sync_hooks(&mut self) {
        let requests = {
            let world = self.host.host_mut().engine_mut().world_mut();
            world
                .get_resource_mut::<EditorHookRequests>()
                .map(|requests| requests.drain())
                .unwrap_or_default()
        };
        if requests.is_empty() {
            return;
        }
        for request in requests {
            let liveness_marker = self
                .module_markers
                .entry(request.callback_source().to_string())
                .or_default();
            {
                let world = self.host.host_mut().engine_mut().world_mut();
                let Some(registry) = world.get_resource_mut::<EditorHookRegistry>() else {
                    continue;
                };
                registry.register(
                    request.callback_source(),
                    request.event(),
                    request.callback(),
                    liveness_marker,
                );
            }
            debug!(
                target: telemetry_target::EDITOR,
                source = request.callback_source(),
                event = request.event().wire_name(),
                "hook registered"
            );
        }
    }

    /// Fold the notices the editor API's callbacks posted into the toast list.
    ///
    /// A notice written into [`EditorNotices`] by the shared core would be
    /// erased by this executable's next republish, so the drain collects them
    /// in its own queue and they take the same path as the editor's own
    /// toasts.
    fn apply_hook_notices(&mut self) {
        let notices = {
            let world = self.host.host_mut().engine_mut().world_mut();
            world
                .get_resource_mut::<HookNotices>()
                .map(|notices| notices.drain())
                .unwrap_or_default()
        };
        for notice in notices {
            self.push_toast(notice);
        }
    }

    /// Apply what the module panels asked for.
    ///
    /// The same contract `EditorCommand` follows: a panel queues a request, the
    /// executable applies it at the frame boundary, so a panel from a module
    /// never leaves the world half-edited.
    fn apply_panel_commands(&mut self) {
        let commands = {
            let world = self.host.host_mut().engine_mut().world_mut();
            world
                .get_resource_mut::<PanelCommands>()
                .map(|queue| queue.drain())
                .unwrap_or_default()
        };
        {
            let world = self.host.host_mut().engine_mut().world_mut();
            // Command invocations no module took within their lifetime are
            // dropped here, once per frame: a module that never takes one (it
            // unloaded, or the row outlived it) leaves nothing in the inbox.
            if let Some(inbox) = world.get_resource_mut::<CommandInbox>() {
                let dropped_count = inbox.age();
                if dropped_count > 0 {
                    debug!(
                        target: telemetry_target::EDITOR,
                        dropped = dropped_count,
                        "command invocation dropped"
                    );
                }
            }
        }
        for command in commands {
            match command {
                PanelCommand::SelectEntity(entity) => {
                    let world = self.host.host_mut().engine_mut().world_mut();
                    if let Some(selection) = world.get_resource_mut::<EditorSelection>() {
                        selection.select_only(entity);
                    }
                    debug!(
                        target: telemetry_target::EDITOR,
                        entity = %entity,
                        "panel selected an entity"
                    );
                }
                // The recorded edit path every inspector row takes, so a
                // panel's write is one undo step like any other.
                PanelCommand::SetField {
                    entity,
                    component,
                    field,
                    value,
                } => self.write_panel_field(entity, &component, &field, &value),
                PanelCommand::SetArrayElement {
                    entity,
                    component,
                    field,
                    index,
                    value,
                } => self.write_panel_element(entity, &component, &field, index, &value),
                // The windows belong to the shell, which applies these while
                // it draws; the executable has nothing to do with them.
                PanelCommand::OpenWindow(_) | PanelCommand::CloseWindow(_) => {}
                PanelCommand::Log(text) => info!(
                    target: telemetry_target::EDITOR,
                    text = text.as_str(),
                    "panel log"
                ),
                PanelCommand::Notify(notification) => self.push_toast(notification),
            }
        }
    }

    /// Write one component field from a panel, recorded.
    fn write_panel_field(
        &mut self,
        entity: Entity,
        component_name: &str,
        field_name: &str,
        value_text: &str,
    ) {
        let world = self.host.host_mut().engine_mut().world_mut();
        let Some(resolved_component_name) = resolve_component_name(world, component_name) else {
            warn!(
                target: telemetry_target::EDITOR,
                component = component_name,
                "panel field write: no such component"
            );
            return;
        };
        let current_field_value =
            match world.read_component_field(entity, &resolved_component_name, field_name) {
                Ok(current) => current,
                Err(_) => {
                    warn!(
                        target: telemetry_target::EDITOR,
                        component = resolved_component_name.as_str(),
                        field = field_name,
                        "panel field write: no such field"
                    );
                    return;
                }
            };
        // The same write the Inspector and the scripted channel make, so a
        // panel reaches an asset or entity reference field too.
        let recorded_edit = match inspector::build_field_write(
            entity,
            &resolved_component_name,
            field_name,
            &current_field_value,
            value_text,
        ) {
            Ok(recorded) => recorded,
            Err(message) => {
                warn!(
                    target: telemetry_target::EDITOR,
                    field = field_name,
                    error = message.as_str(),
                    "panel field write: value not understood"
                );
                return;
            }
        };
        if let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() {
            pending.push_recorded(
                recorded_edit.commands,
                recorded_edit.label,
                Some(recorded_edit.coalesce_key),
            );
        }
        debug!(
            target: telemetry_target::EDITOR,
            component = resolved_component_name.as_str(),
            field = field_name,
            value = value_text,
            "panel wrote a field"
        );
    }

    /// Write one array element from a panel, recorded.
    fn write_panel_element(
        &mut self,
        entity: Entity,
        component_name: &str,
        field_name: &str,
        index: usize,
        value_text: &str,
    ) {
        let world = self.host.host_mut().engine_mut().world_mut();
        let Some(resolved_component_name) = resolve_component_name(world, component_name) else {
            return;
        };
        let Ok(current_field_value) =
            world.read_component_field(entity, &resolved_component_name, field_name)
        else {
            warn!(
                target: telemetry_target::EDITOR,
                component = resolved_component_name.as_str(),
                field = field_name,
                "panel element write: no such field"
            );
            return;
        };
        // The same element write the scripted channel makes, so both use one
        // rule and one coalesce key.
        let recorded_edit = match inspector::build_element_write(
            entity,
            &resolved_component_name,
            field_name,
            &current_field_value,
            index,
            value_text,
        ) {
            Ok(recorded) => recorded,
            Err(message) => {
                warn!(
                    target: telemetry_target::EDITOR,
                    field = field_name,
                    error = message.as_str(),
                    "panel element write: value not understood"
                );
                return;
            }
        };
        if let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() {
            pending.push_recorded(
                recorded_edit.commands,
                recorded_edit.label,
                Some(recorded_edit.coalesce_key),
            );
        }
        debug!(
            target: telemetry_target::EDITOR,
            component = resolved_component_name.as_str(),
            field = field_name,
            index,
            value = value_text,
            "panel wrote an array element"
        );
    }

    /// Capture the editor snapshot the shell's tabs read, when the shell loaded
    /// and registered one.
    ///
    /// The asset listing refreshes on its slow cadence, or at once after a file
    /// command, because reading it touches the filesystem. The detail tier (the
    /// Inspector's data) is rebuilt for the current selection every frame: that
    /// is one entity's components, cheap to read, and it keeps the tab's values
    /// current.
    fn publish_snapshot(&mut self) {
        // Step 1: Refresh the asset listing and the selected asset's detail.
        let listing_refreshed = self.refresh_asset_listing();
        self.refresh_asset_detail(listing_refreshed);
        // Step 2: Capture this frame's snapshot.
        // The settings tab's rows, read before the engine borrow below: the
        // rows come from the host and the engine together, and the host hands
        // the engine out mutably for the rest of this capture.
        let project_settings_view = capture_project_settings(self.host.host());
        let engine = self.host.host_mut().engine_mut();
        if engine.world().get_resource::<EditorSnapshot>().is_none() {
            return;
        }
        let (detail, selected_details) = engine
            .world()
            .get_resource::<EditorSelection>()
            .map(|selection| EditorSnapshot::capture_selection_details(engine, selection))
            .unwrap_or_default();
        // The Systems tab's rows, rebuilt only when the registered system list
        // moved since the last frame.
        let systems = self.systems_cache.refresh(engine);
        let mut snapshot =
            EditorSnapshot::capture_engine_tiers_with_systems(engine, self.frame_index, systems);
        snapshot.primary_entity_detail = detail;
        // Every selected entity's detail: a shared-field edit
        // writes only the entities a component exists on, and a row's mixed
        // marker reads them.
        snapshot.selected_details = selected_details;
        snapshot.assets = self.asset_entries.clone();
        snapshot.engine_assets = engine_asset_rows(engine.world(), &self.asset_entries);
        snapshot.standalone_types = self.standalone_types.clone();
        snapshot.asset_detail = self.asset_detail.clone();
        // The scene views' cameras, so each viewport's navigation gizmo draws
        // its axes from the camera that view actually draws with. The cameras
        // are the executable's, so the shell can only learn them this way.
        snapshot.scene_view_cameras = self
            .cameras
            .iter()
            .map(|camera| navigation::SceneCameraView::from_camera(camera.displayed()))
            .collect();
        snapshot.editor_settings = EditorSettingsView::from_effective_and_stored_documents(
            &self.editor_settings_document,
            &self.editor_settings_file_document,
            self.gizmo_project_name.as_deref(),
        );
        snapshot.viewport = self.viewport_settings;
        snapshot.project_settings = project_settings_view;
        snapshot.focus_game_on_play =
            editor_settings::read_focus_game_on_play(&self.editor_settings_document);
        // The theme the shell installs. The executable owns the layers, so the
        // merged theme travels on the snapshot together with the generation
        // number that tells the shell whether to install it again.
        snapshot.theme = self.theme.clone();
        snapshot.theme_generation = self.theme_generation;
        snapshot.theme_layers = self.theme_layers.clone();
        snapshot.theme_fonts = self.theme_fonts.clone();
        let (undo_depth, redo_depth) = engine
            .world()
            .get_resource::<CommandHistory>()
            .map(|history| (history.undo_depth(), history.redo_depth()))
            .unwrap_or((0, 0));
        snapshot.undo_depth = undo_depth;
        snapshot.redo_depth = redo_depth;
        // Step 3: Compare this frame's capture with the stored snapshot,
        // field by field, and store it. The frame index is left out because it
        // belongs to this frame. So are the two tiers a frame fills itself: its
        // own log lines reach the console anyway, so counting them would make
        // every frame owe the next one. They are drawn by the idle poll instead,
        // which is what keeps an idle editor idle while its console still fills.
        let changed_fields = engine
            .world()
            .get_resource::<EditorSnapshot>()
            .map(|previous| previous.changed_fields(&snapshot))
            .unwrap_or_default();
        self.demand.snapshot_changed = !changed_fields.is_empty();
        // The changed field names answer the question "why is the editor
        // drawing every frame?". One line per new combination keeps the log
        // useful without streaming a line every frame.
        if self.demand.snapshot_changed
            && self.snapshot_changed_field.as_deref() != Some(changed_fields.as_str())
        {
            self.snapshot_changed_field = Some(changed_fields.clone());
            debug!(
                target: telemetry_target::EDITOR,
                fields = changed_fields.as_str(),
                "snapshot changed"
            );
        }
        if let Some(resource) = engine.world_mut().get_resource_mut::<EditorSnapshot>() {
            *resource = snapshot;
        }
    }

    /// Apply the batches the shell's asset actions and the scripted channel
    /// queued, then publish what the frame needs to follow them.
    ///
    /// The batches themselves are applied by the shared core drain
    /// ([`pill_editor_core::drain::apply_pending_batches`]), so the browser editor runs
    /// exactly this contract. The parts only this executable can do are the
    /// asset listing refresh a file batch asks for and the reveal, path copy and
    /// focus requests.
    fn apply_pending_commands(&mut self) {
        // Step 1: Carry out the requests only this side can: file-manager
        // reveals, path copies and focus changes.
        self.apply_reveals();
        self.apply_asset_path_copies();
        self.apply_focuses();
        // Step 2: Apply the queued batches through the shared drain.
        let now_millis = self.started_at.elapsed().as_millis() as u64;
        let drain_outcome =
            drain::apply_pending_batches(self.host.host_mut().engine_mut(), now_millis);
        if drain_outcome.files_changed {
            self.asset_listing_dirty = true;
        }
        if drain_outcome.settings_changed {
            // The Inspector's rows draw the document the command just wrote.
            // Forgetting the captured path makes the next frame read it again,
            // so a committed row shows its new value at once, and a reordered
            // list shows its new order.
            self.asset_detail_path = None;
        }
    }

    /// Checks the open scene's file for a change made outside the editor and
    /// shows the notification it raises.
    fn watch_scene_file(&mut self) {
        let now_millis = self.started_at.elapsed().as_millis() as u64;
        let engine = self.host.host_mut().engine_mut();
        if let Some(notification) =
            pill_editor_core::scene_file::watch_open_scene_file(engine, now_millis)
        {
            self.push_toast(notification);
        }
    }

    /// Carry out every camera request a scene view's navigation gizmo queued.
    ///
    /// The cameras are the executable's, so the shared drain cannot apply these:
    /// they travel on [`PendingEditorCommands`] the way the focus requests do,
    /// and are taken here. A request for a view that no longer exists is dropped
    /// with one line rather than a panic.
    fn apply_camera_requests(&mut self) {
        let requests = {
            let world = self.host.host_mut().engine_mut().world_mut();
            world
                .get_resource_mut::<PendingEditorCommands>()
                .map(|pending| pending.take_scene_camera_requests())
                .unwrap_or_default()
        };
        for (view_index, request) in requests {
            let view = view_index as usize;
            if view >= self.cameras.len() {
                warn!(
                    target: telemetry_target::EDITOR,
                    view = view_index,
                    request = request.describe().as_str(),
                    "navigation request refused: no such view"
                );
                continue;
            }
            match request {
                SceneCameraRequest::SnapToAxis { axis } => self.snap_camera_to_axis(view, axis),
                SceneCameraRequest::Orbit { delta_x, delta_y } => {
                    self.apply_camera_gesture(view, CameraNavigation::Orbit, delta_x, delta_y)
                }
                SceneCameraRequest::Pan { delta_x, delta_y } => {
                    self.apply_camera_gesture(view, CameraNavigation::Pan, delta_x, delta_y);
                    // The request is queued one frame before it is applied here,
                    // so this line is what says the goal's pivot has moved.
                    let pivot = self.cameras[view].goal().pivot;
                    debug!(
                        target: telemetry_target::EDITOR,
                        view,
                        pivot_x = pivot[0],
                        pivot_y = pivot[1],
                        pivot_z = pivot[2],
                        "navigation pan"
                    );
                }
                SceneCameraRequest::Zoom { lines } => {
                    self.cameras[view]
                        .goal_around_pivot()
                        .zoom(lines * self.camera_speeds.zoom_speed);
                    debug!(
                        target: telemetry_target::EDITOR,
                        view,
                        orthographic = self.cameras[view].displayed().orthographic,
                        "navigation zoom"
                    );
                }
                SceneCameraRequest::ToggleProjection => {
                    let camera = &mut self.cameras[view];
                    camera.toggle_projection();
                    self.camera_dirty[view] = true;
                    debug!(
                        target: telemetry_target::EDITOR,
                        view,
                        orthographic = camera.displayed().orthographic,
                        height = camera.goal().orthographic_height,
                        "navigation projection"
                    );
                }
            }
        }
    }

    /// Starts the smooth view that carries `view` into `axis`'s orthographic
    /// view.
    fn snap_camera_to_axis(&mut self, view: usize, axis: navigation::NavigationAxis) {
        let (yaw, pitch) = navigation::compute_axis_view_angles(axis);
        let current_camera = *self.cameras[view].displayed();
        let mut target_camera = *self.cameras[view].goal();
        // The top and bottom views look down the pole, so the yaw the view had
        // is the one it keeps.
        if !navigation::axis_keeps_yaw(axis) {
            target_camera.yaw = yaw;
        }
        target_camera.pitch = pitch;
        target_camera.orthographic = true;
        self.camera_snaps[view] = Some((
            navigation::CameraSnap::new(current_camera, target_camera),
            pill_core::platform::Instant::now(),
        ));
        self.camera_dirty[view] = true;
        debug!(
            target: telemetry_target::EDITOR,
            view,
            axis = axis.name(),
            seconds = navigation::SMOOTH_VIEW_SECONDS,
            "navigation snap started"
        );
    }

    /// Moves every view whose smooth view is still running toward its target,
    /// and finishes the ones that reached it.
    ///
    /// The progress comes from the clock rather than a frame count, so a slow
    /// frame does not stretch the animation and a fast one does not cut it short.
    fn advance_camera_snaps(&mut self) {
        let now = pill_core::platform::Instant::now();
        for view in 0..self.camera_snaps.len() {
            let Some((snap, started_at)) = self.camera_snaps[view].as_mut() else {
                continue;
            };
            let elapsed_seconds = now.duration_since(*started_at).as_secs_f32();
            snap.progress = (elapsed_seconds / navigation::SMOOTH_VIEW_SECONDS).clamp(0.0, 1.0);
            let (camera, landed) = snap.sample();
            self.cameras[view].set_camera(camera);
            self.camera_dirty[view] = true;
            if landed {
                self.camera_snaps[view] = None;
                debug!(
                    target: telemetry_target::EDITOR,
                    view,
                    orthographic = self.cameras[view].displayed().orthographic,
                    "navigation snap finished"
                );
            }
        }
    }

    /// Carry out every queued focus request: the panel that lists the target
    /// comes forward, its folder or list is opened and the target flashes,
    /// without the selection moving.
    ///
    /// The shell cannot do any of it. The selection is a world resource, the
    /// open folder and the flash live in the session the shell only borrows for
    /// one pass, and the panel that comes forward is the dock's. Handling it in
    /// one place also produces the one log line a suite can read.
    fn apply_focuses(&mut self) {
        let (focus_keys, entity_focuses) = {
            let world = self.host.host_mut().engine_mut().world_mut();
            match world.get_resource_mut::<PendingEditorCommands>() {
                Some(pending) => (
                    pending.take_focus_asset_keys(),
                    pending.take_entity_focuses(),
                ),
                None => (Vec::new(), Vec::new()),
            }
        };
        for key in focus_keys {
            self.activate_panel(EditorPanel::Assets);
            let assets_world = self.host.host_mut().engine_mut().world_mut();
            if let Some(state) = assets_world.get_resource_mut::<EditorShellState>() {
                let folder = key
                    .rsplit_once('/')
                    .map(|(parent, _)| parent.to_string())
                    .unwrap_or_default();
                state.browser.open_folder(&folder);
                state
                    .reveal
                    .start(RevealTarget::Asset(key.clone()), Instant::now());
            }
            debug!(
                target: telemetry_target::EDITOR,
                path = key.as_str(),
                "asset focused in the panel"
            );
        }
        for entity in entity_focuses {
            self.activate_panel(EditorPanel::Entities);
            let entities_world = self.host.host_mut().engine_mut().world_mut();
            if let Some(state) = entities_world.get_resource_mut::<EditorShellState>() {
                state
                    .reveal
                    .start(RevealTarget::Entity(entity), Instant::now());
            }
            debug!(
                target: telemetry_target::EDITOR,
                entity = %entity,
                "entity focused in the panel"
            );
        }
    }

    /// Open the platform's file manager for every queued reveal.
    ///
    /// The shell knows the project-relative path, while this side knows where
    /// the project lives and which file manager the OS has. The request
    /// therefore carries only a path, and the answer is an OS process. A refusal
    /// (no mounted directory, a path that left the root, a path that no longer
    /// exists) becomes a console line, never a panic.
    fn apply_reveals(&mut self) {
        let reveal_paths = {
            let world = self.host.host_mut().engine_mut().world_mut();
            world
                .get_resource_mut::<PendingEditorCommands>()
                .map(|pending| pending.take_reveal_asset_keys())
                .unwrap_or_default()
        };
        if reveal_paths.is_empty() {
            return;
        }
        for path in reveal_paths {
            match self.resolve_asset_file_path(&path) {
                Ok(target) => {
                    open_in_file_manager(&target);
                    debug!(
                        target: telemetry_target::EDITOR,
                        path = path.as_str(),
                        target = %target.display(),
                        "reveal"
                    );
                }
                Err(message) => warn!(
                    target: telemetry_target::EDITOR,
                    path = path.as_str(),
                    error = message.as_str(),
                    "reveal refused"
                ),
            }
        }
    }

    /// Put the path of every asset the shell asked for on the clipboard.
    ///
    /// The relative form is the asset's own key. The absolute form is refused
    /// for the same reasons a reveal is, and the person is told, because the
    /// clipboard then still holds its earlier text.
    fn apply_asset_path_copies(&mut self) {
        let path_copies = {
            let world = self.host.host_mut().engine_mut().world_mut();
            world
                .get_resource_mut::<PendingEditorCommands>()
                .map(|pending| pending.take_asset_path_copies())
                .unwrap_or_default()
        };
        for (asset_key, path_form) in path_copies {
            let copied_path = match path_form {
                AssetPathForm::Relative => Ok(asset_key.clone()),
                AssetPathForm::Absolute => self
                    .resolve_asset_file_path(&asset_key)
                    .map(|file_path| format_absolute_path(&file_path)),
            };
            match copied_path {
                Ok(path_text) => {
                    debug!(
                        target: telemetry_target::EDITOR,
                        path = path_text.as_str(),
                        "asset path copied"
                    );
                    self.write_os_clipboard(&path_text, true);
                }
                Err(message) => {
                    warn!(
                        target: telemetry_target::EDITOR,
                        path = asset_key.as_str(),
                        error = message.as_str(),
                        "asset path copy refused"
                    );
                    self.push_toast(Notification::warning("Path not copied").with_detail(message));
                }
            }
        }
    }

    /// Returns the file or folder on disk that `asset_key` names.
    ///
    /// A module's resources live outside the project's tree, so a key under the
    /// extensions root resolves against that module's own directory.
    ///
    /// # Errors
    ///
    /// Returns the reason when the host has no asset directory, the key leaves
    /// its root, or no loaded extension holds it.
    fn resolve_asset_file_path(&mut self, asset_key: &str) -> Result<std::path::PathBuf, String> {
        let asset_root = self
            .host
            .host_mut()
            .asset_directory()
            .map(std::path::Path::to_path_buf)
            .ok_or("the host knows no asset directory")?;
        let module_roots: Vec<(String, std::path::PathBuf)> =
            pill_engine_core::asset_store::module_roots()
                .into_iter()
                .map(|root| (root.module, root.directory))
                .collect();
        assets::resolve_reveal_target(&asset_root, &module_roots, asset_key)
    }

    /// Write a changed gizmo choice to the project's editor settings entry.
    ///
    /// The executable owns this write because it is the side that knows the
    /// project. The file coming back through the live reader is what keeps the
    /// snapshot's remembered entry accurate. An unchanged choice writes
    /// nothing.
    fn persist_gizmo_settings(&mut self) {
        let gizmo_settings = self
            .host
            .host_mut()
            .engine_mut()
            .world()
            .get_resource::<GizmoState>()
            .map(|gizmo_state| gizmo_state.settings);
        let Some(gizmo_settings) = gizmo_settings else {
            return;
        };
        if self.last_written_gizmo_settings == Some(gizmo_settings) {
            return;
        }
        self.last_written_gizmo_settings = Some(gizmo_settings);
        let Some(project_key) = self.gizmo_project_name.clone() else {
            return;
        };
        let state_directory = layout_directory();
        match write_gizmo_settings(&state_directory, &project_key, &gizmo_settings) {
            Ok(()) => debug!(
                target: telemetry_target::EDITOR,
                project = project_key.as_str(),
                mode = ?gizmo_settings.mode,
                snap = gizmo_settings.is_snapping(gizmo_settings.mode),
                snap_translation_and_scale = gizmo_settings.snap_translation_and_scale,
                snap_angle = gizmo_settings.snap_angle,
                "gizmo settings written"
            ),
            Err(error) => warn!(
                target: telemetry_target::EDITOR,
                error = error.as_str(),
                "gizmo settings write failed"
            ),
        }
    }

    /// Write the component gizmo types the editor hides to the editor settings
    /// file when the list moved.
    ///
    /// The list is what a reload and the next session start from, so the
    /// executable owns the write: a module reload replaces the registry's
    /// entries but not its switches, and a restart reads this file back.
    fn persist_gizmo_visibility(&mut self) {
        let hidden_types = self
            .host
            .host_mut()
            .engine_mut()
            .world()
            .get_resource::<pill_renderer_api::gizmos::GizmoRegistry>()
            .map(|registry| {
                registry
                    .hidden_types()
                    .map(str::to_string)
                    .collect::<Vec<String>>()
            });
        let Some(hidden_types) = hidden_types else {
            return;
        };
        if self.last_written_hidden_gizmo_types.as_ref() == Some(&hidden_types) {
            return;
        }
        let is_first_read = self.last_written_hidden_gizmo_types.is_none();
        self.last_written_hidden_gizmo_types = Some(hidden_types.clone());
        // The first observation is the empty registry the session starts with,
        // before `watch_editor_settings` applied the file; writing it back would
        // erase the list the file holds.
        if is_first_read && hidden_types.is_empty() {
            return;
        }
        let state_directory = layout_directory();
        match write_gizmo_hidden_types(&state_directory, &hidden_types) {
            Ok(()) => debug!(
                target: telemetry_target::EDITOR,
                hidden = hidden_types.len(),
                "gizmo visibility written"
            ),
            Err(error) => warn!(
                target: telemetry_target::EDITOR,
                error = error.as_str(),
                "gizmo visibility write failed"
            ),
        }
    }

    /// Reads the editor settings file and applies its settings whenever its text
    /// changes, and applies the Editor Settings tab's live previews over the
    /// file's document without writing it.
    ///
    /// The settings applied here are the camera keymap, the gizmo's scale and
    /// hit radius, the snapping steps, the hidden component types, the asset
    /// previews and the history limits. The snapshot's editor settings view, the
    /// live settings readers and the dump all read one effective document:
    /// the file's own document with this frame's previews laid over it.
    ///
    /// The file is read when its metadata moved, and once per
    /// [`pill_editor_core::state_watch::STATE_FILE_POLL_FRAME_COUNT`] regardless,
    /// so a coarse or unchanged timestamp still reaches the editor within a
    /// fraction of a second. The tool's mode, space and toggle keep whatever
    /// the world state holds, so the stale copy a persisting write leaves
    /// behind never moves the live tool. The snapping steps come from the
    /// file, one set for every project.
    fn watch_editor_settings(&mut self) {
        let file_update = self.editor_settings.poll(self.frame_index);
        let previews: std::collections::BTreeMap<String, String> = {
            let world = self.host.host_mut().engine_mut().world_mut();
            world
                .get_resource_mut::<PendingEditorCommands>()
                .map(PendingEditorCommands::take_editor_setting_previews)
                .unwrap_or_default()
                .into_iter()
                .collect()
        };
        let previews_changed = previews != self.editor_setting_previews;
        if file_update.is_none() && !previews_changed {
            return;
        }
        let file_changed = file_update.is_some();
        // Step 1: Parse the file's document when its text moved. It is the
        // base the live previews are overlaid on.
        if file_changed {
            let editor_settings_text = self.editor_settings.last_read_text().map(str::to_string);
            self.editor_settings_file_document = match editor_settings_text.as_deref() {
                Some(text) => match editor_settings::parse_document(text) {
                    Ok(document) => document,
                    Err(message) => {
                        // A file the editor cannot parse is shown as the
                        // defaults and said out loud; folding it into an empty
                        // document silently is how a corrupt file goes
                        // unnoticed.
                        warn!(
                            target: telemetry_target::EDITOR,
                            error = message.as_str(),
                            "editor settings refused"
                        );
                        serde_json::Map::new()
                    }
                },
                None => serde_json::Map::new(),
            };
        }
        if previews_changed {
            debug!(
                target: telemetry_target::EDITOR,
                keys = previews.len(),
                "editor setting preview"
            );
        }
        self.editor_setting_previews = previews;
        let overlaid_document = editor_settings::merge_editor_setting_previews(
            &self.editor_settings_file_document,
            &self.editor_setting_previews,
        );
        // A typed read that fails leaves every typed setting at its default:
        // the viewport's, the snapping steps and the history limits. It is
        // logged as a warning, because a file whose values all stop applying at
        // once otherwise looks like controls that do nothing.
        let file_settings = match serde_json::from_value::<EditorSettings>(
            serde_json::Value::Object(overlaid_document.clone()),
        ) {
            Ok(file_settings) => file_settings,
            Err(error) => {
                let message = error.to_string();
                warn!(
                    target: telemetry_target::EDITOR,
                    error = message.as_str(),
                    "editor settings values refused"
                );
                EditorSettings::default()
            }
        };
        self.editor_settings_document = overlaid_document;
        // Step 2: Apply the settings that change while the editor runs. The
        // keymap preset the file names drives the viewport navigation chords;
        // the default preset's table stands until the file says otherwise.
        let keymap = editor_settings::read_keymap_preset(&self.editor_settings_document);
        if keymap != self.keymap {
            self.keymap = keymap;
            debug!(
                target: telemetry_target::EDITOR,
                preset = %keymap,
                "camera keymap"
            );
        }
        // The gizmo's hit radius is an editor setting: the hover and the
        // press read this cached value, so one edit moves both.
        let gizmo_hit_radius =
            editor_settings::read_gizmo_hit_radius(&self.editor_settings_document);
        if (gizmo_hit_radius - self.gizmo_hit_radius).abs() > f32::EPSILON {
            self.gizmo_hit_radius = gizmo_hit_radius;
            debug!(
                target: telemetry_target::EDITOR,
                hit_radius = gizmo_hit_radius,
                "gizmo hit radius"
            );
        }
        // The gizmo's scale is an editor setting too: the next frame builds the
        // handles, projects the press's grab point and sizes the hover test
        // from this cached value.
        let gizmo_scale = editor_settings::read_gizmo_scale(&self.editor_settings_document);
        if (gizmo_scale - self.gizmo_scale).abs() > f32::EPSILON {
            self.gizmo_scale = gizmo_scale;
            debug!(
                target: telemetry_target::EDITOR,
                scale = gizmo_scale,
                "gizmo scale"
            );
        }
        // The free-fly speed multiplier is cached for the next flight, and a
        // wheel-tuned flight writes it back on release.
        let fly_speed = editor_settings::read_fly_speed(&self.editor_settings_document);
        if (fly_speed - self.fly_speed).abs() > f32::EPSILON {
            self.fly_speed = fly_speed;
            debug!(
                target: telemetry_target::EDITOR,
                fly_speed, "camera fly speed"
            );
        }
        // The gesture speeds apply from the next pointer move or wheel line.
        let camera_speeds = editor_settings::read_camera_speeds(&self.editor_settings_document);
        if camera_speeds != self.camera_speeds {
            self.camera_speeds = camera_speeds;
            debug!(
                target: telemetry_target::EDITOR,
                pan_speed = %camera_speeds.pan_speed,
                rotation_speed = %camera_speeds.rotation_speed,
                zoom_speed = %camera_speeds.zoom_speed,
                "camera speeds"
            );
        }
        // The smoothing times apply from the next frame, also to a camera that
        // is still easing.
        let camera_smoothing =
            editor_settings::read_camera_smoothing(&self.editor_settings_document);
        if camera_smoothing != self.camera_smoothing {
            self.camera_smoothing = camera_smoothing;
            let to_milliseconds = |seconds: f32| (seconds * 1000.0).round() as u32;
            debug!(
                target: telemetry_target::EDITOR,
                pan_milliseconds = to_milliseconds(camera_smoothing.pan_seconds),
                flight_milliseconds = to_milliseconds(camera_smoothing.flight_seconds),
                rotation_milliseconds = to_milliseconds(camera_smoothing.rotation_seconds),
                zoom_milliseconds = to_milliseconds(camera_smoothing.zoom_seconds),
                "camera smoothing"
            );
        }
        // Asset previews are the editor setting's to switch:
        // turning them off drops the images already made, so the tiles go back
        // to their icons rather than showing a stale picture.
        let render_previews = previews::should_render_previews(&self.editor_settings_document);
        if render_previews != self.render_previews {
            self.render_previews = render_previews;
            if !render_previews {
                self.pending_preview_paths_by_image_id.clear();
                if let Some(state) = self
                    .host
                    .host_mut()
                    .engine_mut()
                    .world_mut()
                    .get_resource_mut::<EditorShellState>()
                {
                    state.previews.clear();
                }
            } else if let Some(state) = self
                .host
                .host_mut()
                .engine_mut()
                .world_mut()
                .get_resource_mut::<EditorShellState>()
            {
                // Turning previews on asks again for everything a refusal left
                // behind, so a tile refused while the switch was off does not
                // stay blank for the session.
                state.previews.clear_refused();
            }
            debug!(
                target: telemetry_target::EDITOR,
                enabled = render_previews,
                "asset previews"
            );
        }
        // Step 3: Apply the history limits and the snapping steps.
        let world = self.host.host_mut().engine_mut().world_mut();
        let step_cap = file_settings
            .history_step_cap
            .unwrap_or(CommandHistory::DEFAULT_STEP_CAP);
        let memory_megabytes = file_settings
            .history_memory_budget_mb
            .unwrap_or(CommandHistory::DEFAULT_MEMORY_BUDGET_BYTES / (1024 * 1024));
        if let Some(history) = world.get_resource_mut::<CommandHistory>() {
            let trim_outcome = history.set_limits(step_cap, memory_megabytes * 1024 * 1024);
            if file_changed {
                debug!(
                    target: telemetry_target::EDITOR,
                    step_cap,
                    memory_mb = memory_megabytes,
                    "editor settings applied"
                );
            }
            if trim_outcome.dropped_step_count > 0 {
                debug!(
                    target: telemetry_target::EDITOR,
                    dropped = trim_outcome.dropped_step_count,
                    reason = ?trim_outcome.trim_reason,
                    "history trimmed"
                );
            }
        }
        if let (Some(state), Some(steps)) = (
            world.get_resource_mut::<GizmoState>(),
            file_settings.snapping_steps,
        ) {
            state.settings.translate_step = steps.translation;
            state.settings.rotate_step_degrees = steps.rotation_degrees;
            state.settings.scale_step = steps.scale;
        }
        // Step 3b: the scene viewport's settings: the camera's field of view,
        // the background colour and the grid's colour. A moved field of view
        // republishes every view's camera binding, and a grid whose colour
        // gained or lost its alpha moves the renderer's grid switch.
        let viewport_settings = ViewportSettings::from_editor_settings(&file_settings);
        if viewport_settings != self.viewport_settings {
            if viewport_settings.fov != self.viewport_settings.fov {
                self.camera_dirty.fill(true);
            }
            let previous_viewport_settings = self.viewport_settings;
            self.viewport_settings = viewport_settings;
            if let Some(surface_cameras) = world.get_resource_mut::<SurfaceCameras>() {
                write_viewport_settings(surface_cameras, &viewport_settings);
                if viewport_settings.is_grid_visible()
                    != previous_viewport_settings.is_grid_visible()
                {
                    debug!(
                        target: telemetry_target::EDITOR,
                        enabled = viewport_settings.is_grid_visible(),
                        "scene grid"
                    );
                }
            }
            debug!(
                target: telemetry_target::EDITOR,
                fov = viewport_settings.fov,
                background = ?viewport_settings.background,
                grid_colour = ?viewport_settings.grid_colour,
                grid_line_width = viewport_settings.grid_line_width,
                "viewport settings"
            );
        }
        // Step 4: the component gizmo types the file hides. Applying the list
        // here is what brings a hidden type back hidden after a reload, and
        // what a restart reads first.
        let hidden_types = editor_settings::read_hidden_gizmo_types(&self.editor_settings_document);
        if self.last_written_hidden_gizmo_types.as_ref() != Some(&hidden_types) {
            if let Some(gizmo_registry) = world.get_resource_mut::<GizmoRegistry>() {
                // Read the registered types first, so the loop below does not
                // borrow the registry while it changes.
                let registered_type_names: Vec<String> = gizmo_registry
                    .entries()
                    .iter()
                    .map(|entry| entry.type_name.clone())
                    .collect();
                // Every registered type takes the file's answer, which also
                // clears a hide the file no longer holds. Each real change logs
                // the same line the Editor Settings tab's own switch does.
                for type_name in &registered_type_names {
                    let visible = !hidden_types.iter().any(|hidden| hidden == type_name);
                    if gizmo_registry.is_type_visible(type_name) == visible {
                        continue;
                    }
                    gizmo_registry.set_type_visible(type_name, visible);
                    debug!(
                        target: telemetry_target::EDITOR,
                        gizmo_type = %type_name,
                        visible,
                        "gizmo type"
                    );
                }
            }
            self.last_written_hidden_gizmo_types = Some(hidden_types);
        }
    }

    /// Resolves the editor's theme again, and records a new generation when
    /// the result changed.
    ///
    /// The theme is the code default with the user's layer over it: the file
    /// the `theme` setting names, read from disk. A layer that cannot be
    /// read or merged logs a warning and the code default stays. A
    /// result that matches the theme already applied leaves the generation
    /// alone. The poll re-merges at least once per
    /// [`pill_editor_core::state_watch::STATE_FILE_POLL_FRAME_COUNT`] frames and
    /// whenever a stamp moves.
    fn watch_theme(&mut self) {
        let state_file_poll_due = self.frame_index.is_multiple_of(STATE_FILE_POLL_FRAME_COUNT);
        let state_directory = layout_directory();
        // Step 1: the user layer. The editor settings reader ran before this, so
        // the document is this frame's.
        let theme_setting =
            editor_settings::lookup(&self.editor_settings_document, editor_settings::THEME_KEY)
                .and_then(|theme_setting_value| theme_setting_value.as_str().map(str::to_string));
        let selection =
            UserThemeSelection::from_setting_text(theme_setting.as_deref(), &state_directory);
        let user_stamp = match &selection {
            UserThemeSelection::File(path) => FileStamp::from_path(path),
            _ => FileStamp::default(),
        };
        let user_layer_moved =
            selection != self.theme_watch.selection || user_stamp != self.theme_watch.user_stamp;
        self.theme_watch.selection = selection.clone();
        self.theme_watch.user_stamp = user_stamp;
        // A name an earlier build understood names no file now. There is
        // nothing to do about it beyond warning once per value.
        if let UserThemeSelection::LegacyName(name) = &selection {
            if self.theme_watch.legacy_logged.as_deref() != Some(name.as_str()) {
                self.theme_watch.legacy_logged = Some(name.clone());
                warn!(
                    target: telemetry_target::EDITOR,
                    "theme name '{name}' is not a file; no user layer"
                );
            }
        }
        // The font files the applied theme names are watched the same way,
        // with one stamp per family. An edit to a font re-installs it without
        // waiting for a theme change.
        let fonts_moved = self.stamp_fonts();
        // A moved input is a new read: its refusal, even one with the same
        // text, logs again.
        if user_layer_moved {
            self.theme_watch.clear_refusal("user");
            self.theme_watch.clear_refusal("merge:user");
        }
        if fonts_moved {
            self.theme_watch
                .logged_refusal_texts_by_input
                .retain(|slot, _| !slot.starts_with("font:"));
        }
        if !user_layer_moved && !fonts_moved && !state_file_poll_due {
            return;
        }
        // Step 2: the user layer's document. A file that does not parse is a
        // refused layer, not an empty one.
        // Each refusal logs once per distinct text: the poll re-reads an
        // unchanged broken file every cadence tick.
        let user_overrides = match &selection {
            UserThemeSelection::File(path) => match std::fs::read_to_string(path) {
                Ok(text) => match ThemeOverrides::from_yaml_str(&text) {
                    Ok(overrides) => {
                        self.theme_watch.clear_refusal("user");
                        Some(overrides)
                    }
                    Err(error) => {
                        let refusal_text = error.to_string();
                        if self.theme_watch.record_refusal("user", &refusal_text) {
                            warn!(
                                target: telemetry_target::EDITOR,
                                "theme refused layer=user: {refusal_text}"
                            );
                        }
                        None
                    }
                },
                Err(error) => {
                    let refusal_text = format!("`{}` could not be read: {error}", path.display());
                    if self.theme_watch.record_refusal("user", &refusal_text) {
                        warn!(
                            target: telemetry_target::EDITOR,
                            "theme refused layer=user: {refusal_text}"
                        );
                    }
                    None
                }
            },
            _ => None,
        };
        // Step 3: merge, and publish a new generation when the result
        // is not the theme already painted.
        let user_layer_info = match &selection {
            UserThemeSelection::File(path) => {
                Some(ThemeLayerSource::from_user_file(path.display().to_string()))
            }
            _ => None,
        };
        let user_layer_pair = user_layer_info.as_ref().zip(user_overrides.as_ref());
        let theme_merge =
            merge_user_layer(&pill_editor_core::style::default_theme(), user_layer_pair);
        // A merge refusal repeats on every poll while the file is unchanged,
        // so each text logs once.
        match &theme_merge.user_layer_refusal {
            Some(refusal_text) => {
                if self.theme_watch.record_refusal("merge:user", refusal_text) {
                    warn!(
                        target: telemetry_target::EDITOR,
                        "theme refused layer=user: {refusal_text}"
                    );
                }
            }
            None => self.theme_watch.clear_refusal("merge:user"),
        }
        // Step 4: the fonts the user's file names, relative to its directory.
        let user_directory = match &selection {
            UserThemeSelection::File(path) => path.parent().map(std::path::Path::to_path_buf),
            _ => None,
        };
        self.refresh_fonts(&theme_merge.theme, user_directory.as_deref());
        if theme_merge.theme == self.theme
            && theme_merge.layers == self.theme_layers
            && self.theme_watch.fonts == self.theme_fonts
        {
            return;
        }
        self.theme = theme_merge.theme;
        self.theme_layers = theme_merge.layers;
        self.theme_fonts = self.theme_watch.fonts.clone();
        self.theme_generation = self.theme_generation.wrapping_add(1);
        // The window's own border is part of the look: it takes the new
        // theme's line colour with every other edge.
        let border = window_frame::to_border_color(&pill_editor_core::style::build_theme_palette(
            &self.theme,
        ));
        window_frame::apply(&self.window, border);
        debug!(
            target: telemetry_target::EDITOR,
            layers = %format_layer_names(&self.theme_layers),
            generation = self.theme_generation,
            "theme resolved"
        );
    }

    /// Stamps each family's font file and reports whether one moved.
    ///
    /// One `stat` per family per poll; a moved stamp makes the poll run the
    /// merge, which re-reads the fonts and installs them again.
    fn stamp_fonts(&mut self) -> bool {
        let mut font_moved = false;
        for (index, font_path) in self.theme_watch.font_paths.iter().enumerate() {
            let stamp = font_path
                .as_deref()
                .map(FileStamp::from_path)
                .unwrap_or_default();
            if stamp != self.theme_watch.font_stamps[index] {
                font_moved = true;
            }
            self.theme_watch.font_stamps[index] = stamp;
        }
        font_moved
    }

    /// Reads the fonts `theme` names, as the bytes the UI kit installs.
    ///
    /// `user_directory` is the folder of the user's theme file, which the font
    /// paths are relative to. The code default names no font, so with no user
    /// file there is none to read. A font that cannot be read logs a warning
    /// and leaves its family to the built-in ones, with the family name still
    /// registered.
    fn refresh_fonts(
        &mut self,
        theme: &pill_ui_theme::Theme,
        user_directory: Option<&std::path::Path>,
    ) {
        let theme_paths: [&Option<String>; THEME_FONT_FAMILY_COUNT] = [
            &theme.fonts.body,
            &theme.fonts.display,
            &theme.fonts.monospace,
            &theme.fonts.semibold,
        ];
        let font_paths = theme_paths.map(|theme_path| {
            user_directory
                .zip(theme_path.as_ref())
                .map(|(directory, relative_path)| directory.join(relative_path))
        });
        let [body, display, monospace, semibold] = font_paths
            .each_ref()
            .map(|font_path| self.read_font_bytes(font_path.as_deref()?));
        self.theme_watch.fonts = pill_editor_core::kit::style::ThemeFonts {
            body,
            display,
            monospace,
            semibold,
        };
        self.theme_watch.font_paths = font_paths;
    }

    /// Reads the font file at `font_path`, or returns `None` with the refusal
    /// logged.
    ///
    /// A refusal logs once per file and text: the merge re-reads the fonts on
    /// every poll it runs.
    fn read_font_bytes(&mut self, font_path: &std::path::Path) -> Option<Vec<u8>> {
        let input_key = format!("font:user:{}", font_path.display());
        let refusal_text = match std::fs::read(font_path) {
            Ok(bytes) if !bytes.is_empty() => {
                self.theme_watch.clear_refusal(&input_key);
                return Some(bytes);
            }
            Ok(_) => format!("`{}` is empty", font_path.display()),
            Err(error) => format!("`{}` could not be read: {error}", font_path.display()),
        };
        if self.theme_watch.record_refusal(&input_key, &refusal_text) {
            warn!(
                target: telemetry_target::EDITOR,
                "font refused: {refusal_text}"
            );
        }
        None
    }

    /// Apply the keybindings file whenever it changes.
    ///
    /// The registry owns the preset and the overrides. This function reads the
    /// file, hands it over and reports what came back: the preset, the number
    /// of overrides, every problem the file had, and one line per chord that
    /// two commands now answer to. A missing or malformed file falls back to
    /// [`editor_default_keybindings`], so the default preset's table stands
    /// until the file names another.
    fn watch_keybindings(&mut self) {
        // Until the registry has applied a file, every frame re-reads it: a
        // file that could not be applied is retried rather than skipped as
        // unchanged. Once it has, the watch's own stamp rule takes over.
        let file_update = if self.keybindings_applied {
            self.keybindings.poll(self.frame_index)
        } else {
            self.keybindings.poll_now()
        };
        let Some(keybindings_text) = file_update else {
            return;
        };
        self.keybindings_applied = true;
        let keybindings_file = keybindings_text
            .as_deref()
            .and_then(|text| editor_files::parse_yaml::<KeybindingsFile>(text.as_bytes()).ok())
            .unwrap_or_else(editor_default_keybindings);
        let world = self.host.host_mut().engine_mut().world_mut();
        CommandRegistry::ensure(world);
        let (problems, preset, overrides, conflicts) = {
            let Some(registry) = world.get_resource_mut::<CommandRegistry>() else {
                return;
            };
            let problems = registry.apply_keybindings_file(&keybindings_file);
            let preset = registry.preset();
            let overrides = registry.chord_override_count();
            let conflicts: Vec<(String, String)> = registry
                .conflicts()
                .into_iter()
                .map(|(chord, ids)| (chord.to_string(), ids.join(",")))
                .collect();
            (problems, preset, overrides, conflicts)
        };
        debug!(
            target: telemetry_target::EDITOR,
            preset = %preset,
            overrides,
            "keybindings applied"
        );
        // Each problem and each conflicting chord is also a toast: a
        // rebinding that silently stops working is exactly what the overlay
        // is for.
        for problem in problems {
            warn!(
                target: telemetry_target::EDITOR,
                error = problem.as_str(),
                "keybinding not applied"
            );
            self.push_toast(Notification::warning("Keybinding not applied").with_detail(problem));
        }
        for (chord, commands) in conflicts {
            warn!(
                target: telemetry_target::EDITOR,
                chord = chord.as_str(),
                commands = commands.as_str(),
                "keybinding conflict"
            );
            self.push_toast(
                Notification::warning("Keybinding conflict")
                    .with_detail(format!("{chord} is bound to {commands}")),
            );
        }
    }

    /// Opens the Problems row at `problem_index` in the configured code editor.
    ///
    /// Both callers share this body: the frame-boundary drain when a shell pass
    /// asked for a row, and the scripted channel's `problem open`, which runs
    /// it at once so a suite's wait cannot race the spawn.
    ///
    /// The `code_editor_command` setting names the program and its flags.
    /// The row's `file:line` is appended as one argument, which the command's
    /// `--goto`-style flag reads. A missing or empty setting falls back to
    /// [`DEFAULT_CODE_EDITOR_COMMAND`].
    fn open_problem(&mut self, problem_index: usize) {
        debug!(
            target: telemetry_target::EDITOR,
            index = problem_index,
            problems = self.notices.problems.len(),
            "problem open requested"
        );
        let Some(problem_row) = self.notices.problems.get(problem_index).cloned() else {
            return;
        };
        let Some(file) = problem_row.problem.file_path.clone() else {
            return;
        };
        match self.open_in_code_editor(&file, problem_row.problem.line) {
            Ok((command, target)) => debug!(
                target: telemetry_target::EDITOR,
                command = command.as_str(),
                target = target.as_str(),
                "problem opened"
            ),
            Err((command, error)) => warn!(
                target: telemetry_target::EDITOR,
                command = command.as_str(),
                error = error.as_str(),
                "problem open failed"
            ),
        }
    }

    /// Opens `file:line` in the configured code editor.
    ///
    /// Returns the command it ran and the `file:line` argument on success, or
    /// the command and the spawn error on failure.
    ///
    /// The `code_editor_command` setting names the program and its flags.
    /// The `file:line` is appended as one argument, which is the form VS Code's
    /// `--goto` and the other editors' command lines take. A missing or empty
    /// setting falls back to [`DEFAULT_CODE_EDITOR_COMMAND`].
    fn open_in_code_editor(
        &self,
        file: &str,
        line: Option<u32>,
    ) -> Result<(String, String), (String, String)> {
        let file_line_argument = match line {
            Some(line) => format!("{file}:{line}"),
            None => file.to_string(),
        };
        let command = self
            .editor_settings
            .last_read_text()
            .and_then(|text| editor_files::parse_yaml::<EditorSettings>(text.as_bytes()).ok())
            .and_then(|editor_settings| editor_settings.code_editor_command)
            .filter(|command| !command.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_CODE_EDITOR_COMMAND.to_string());
        let mut command_parts = split_command(&command).into_iter();
        let Some(program) = command_parts.next() else {
            return Err((command, String::from("the command is empty")));
        };
        let resolved_program = resolve_editor_program(&program);
        match std::process::Command::new(&resolved_program)
            .args(command_parts)
            .arg(&file_line_argument)
            .spawn()
        {
            Ok(_child) => Ok((command, file_line_argument)),
            Err(error) => Err((command, error.to_string())),
        }
    }

    /// Fold the capture ring's new lines into the Console's history.
    ///
    /// One owned copy per line, capped by the model: the ring's own strings
    /// belong to `pill_core`, and the tab must outlive every reload that
    /// happened while the line was being written.
    fn publish_console_lines(&mut self) {
        // The handle is cloned out first: the world borrow below holds `self`
        // mutably, and the ring is a shared handle rather than the window's.
        let log_buffer = self.log_buffer.clone();
        let world = self.host.host_mut().engine_mut().world_mut();
        // The tab's filters and its clear request live in the shell session;
        // applying them here means this frame's snapshot already shows what the
        // person just chose.
        let (filters, clear_requested) = match world.get_resource::<EditorShellState>() {
            Some(shell_state) => (
                Some(shell_state.console_filters.clone()),
                shell_state.console_session.clear_requested,
            ),
            None => (None, false),
        };
        if let Some(filters) = filters {
            if let Some(state) = world.get_resource_mut::<ConsoleState>() {
                if state.filter_settings() != filters {
                    state.apply_filter_settings(&filters);
                }
                if clear_requested {
                    state.clear_lines();
                }
            }
        }
        if clear_requested {
            if let Some(shell_state) = world.get_resource_mut::<EditorShellState>() {
                shell_state.console_session.clear_requested = false;
                shell_state.console_session.selection.clear();
            }
        }
        let Some(console_state) = world.get_resource_mut::<ConsoleState>() else {
            return;
        };
        let after_sequence = console_state.last_sequence;
        for line in log_buffer.since(after_sequence) {
            let channel = ConsoleChannel::from_target(&line.target);
            console_state.push(ConsoleLine {
                sequence: line.seq,
                level: line.level,
                target: line.target,
                time: line.time,
                message: line.message,
                fields: line.fields,
                channel,
            });
        }
    }

    /// Report the open scene and its unsaved marker when they change.
    ///
    /// The title is recomputed every frame from the session resource and
    /// logged only when it changed, so the log names each state the document
    /// went through - which is what the editor suite waits for. The window's
    /// own title names the project and is set when the window opens, so nothing
    /// here touches it.
    fn report_scene_title(&mut self) {
        let title = {
            let world = self.host.host_mut().engine_mut().world_mut();
            world
                .get_resource::<pill_editor_core::scene_workflow::SceneSession>()
                .map(pill_editor_core::scene_workflow::SceneSession::scene_title)
                .unwrap_or_else(|| "untitled".to_string())
        };
        if title == self.scene_title {
            return;
        }
        debug!(
            target: telemetry_target::EDITOR,
            title = title.as_str(),
            "scene title"
        );
        self.scene_title = title;
    }

    /// Hand one asset to the OS as a file drag.
    ///
    /// The shell reports the asset's project-relative path, and the target needs
    /// a file on disk, so the path is resolved through the host's asset
    /// directory first. A drag the pointer started then blocks in OLE's modal
    /// loop, so nothing else happens on this thread until the person drops or
    /// cancels. The scripted channel passes `driven_by_pointer` as false,
    /// because its input never reaches the pointer, and that drag stops before
    /// the loop.
    fn start_drag_out(&mut self, asset_path: &str, driven_by_pointer: bool) {
        let Some(asset_directory) = self
            .host
            .host_mut()
            .asset_directory()
            .map(|directory| directory.to_path_buf())
        else {
            warn!(
                target: telemetry_target::EDITOR,
                path = asset_path,
                "drag out refused: no asset directory"
            );
            return;
        };
        // The listing's paths are relative to `res`; the file on disk is not.
        // An absolute path is already what the OS needs (the scripted channel
        // names one), so only a relative path is resolved through the root.
        let relative_path = asset_path.strip_prefix("res/").unwrap_or(asset_path);
        let absolute_path = if std::path::Path::new(relative_path).is_absolute() {
            std::path::PathBuf::from(relative_path)
        } else {
            asset_directory.join(relative_path)
        };
        match crate::drag_out::start(&absolute_path.to_string_lossy(), driven_by_pointer) {
            crate::drag_out::DragOutOutcome::Dropped(effect) => debug!(
                target: telemetry_target::EDITOR,
                path = %absolute_path.display(),
                effect = effect.code(),
                "drag out finished"
            ),
            crate::drag_out::DragOutOutcome::Cancelled => debug!(
                target: telemetry_target::EDITOR,
                path = %absolute_path.display(),
                "drag out cancelled"
            ),
            // A drag needs the pointer's button down; without it the modal
            // loop would never see the input that ends it.
            crate::drag_out::DragOutOutcome::NoButtonHeld => debug!(
                target: telemetry_target::EDITOR,
                path = %absolute_path.display(),
                "drag out skipped: no button held"
            ),
            // Only the Windows shell hands a file to the OS as a drag source.
            crate::drag_out::DragOutOutcome::Unsupported => debug!(
                target: telemetry_target::EDITOR,
                path = %absolute_path.display(),
                "drag out skipped: this platform has no file drag source"
            ),
            crate::drag_out::DragOutOutcome::Failed => {}
        }
        // A drag takes a frame of its own: the frame after it owes a redraw,
        // so the editor shows the result at once.
        self.demand.input_arrived = true;
    }

    /// Fold the host's queued notices into the editor's notice resource.
    ///
    /// Every notice becomes a toast line; a failure also becomes Problems rows
    /// for its module, and a clean reload clears the rows its module left
    /// behind. A reload or an applied patch also moves the theme's generation,
    /// so the shell runs its theme hook again with the code now loaded. The
    /// resource is rewritten only when something arrived, so the shell's read
    /// stays cheap.
    fn fold_host_notices(&mut self) {
        // Step 1: Take the notices the host queued; there is nothing to do
        // when it queued none.
        let notices = take_notices();
        if notices.is_empty() {
            return;
        }
        debug!(
            target: telemetry_target::EDITOR,
            count = notices.len(),
            "notices drained"
        );
        // Step 2: Turn each notice into a toast, and a failure into Problems
        // rows for its module.
        for notice in &notices {
            self.notices.push(build_host_notification(notice));
            match notice {
                HostNotice::ModuleFailed { module, output } => {
                    self.notices
                        .problems
                        .retain(|row| row.reporter_name != *module);
                    let problem_rows = problems_from_build_output(module, output);
                    // One line per parsed problem (bounded), so the log says
                    // what the panel holds and where each row would jump to.
                    for row in problem_rows.iter().take(10) {
                        debug!(
                            target: telemetry_target::EDITOR,
                            module = row.reporter_name.as_str(),
                            file = row.problem.file_path.as_deref().unwrap_or(""),
                            line = row.problem.line.unwrap_or(0),
                            text = row.problem.message.as_str(),
                            "problem"
                        );
                    }
                    self.notices.problems.extend(problem_rows);
                }
                HostNotice::Reloaded { module, .. } => {
                    self.notices
                        .problems
                        .retain(|row| row.reporter_name != *module);
                    // The swap means the old image is gone: its panels' draw
                    // functions and its hook callbacks are stale addresses.
                    // Dropping the marker makes both read "not loaded" until
                    // the new generation's requests arrive this same frame.
                    if self.module_markers.remove(module).is_some() {
                        debug!(
                            target: telemetry_target::EDITOR,
                            module = module.as_str(),
                            "panel source reloaded"
                        );
                    }
                    // A swapping module must not hold the keyboard and mouse:
                    // the input goes back to the editor for the reload.
                    self.release_game_input("reload");
                    // A reloaded shell brings its own theme hook, and the next
                    // install runs it.
                    self.theme_generation = self.theme_generation.wrapping_add(1);
                }
                // The reload changed the scene's own entities, so the scene
                // no longer matches its file and no undo brings the values
                // back.
                HostNotice::ComponentValuesReset { .. } => {
                    pill_editor_core::scene_workflow::record_irreversible_scene_change(
                        self.host.host_mut().engine_mut().world_mut(),
                    );
                }
                HostNotice::PatchFailed { function, detail } => {
                    self.notices
                        .problems
                        .retain(|row| row.reporter_name != *function);
                    self.notices.problems.push(ProblemRow {
                        reporter_name: function.clone(),
                        problem: problem_parser::Problem {
                            severity: Severity::Error,
                            message: detail.clone(),
                            file_path: None,
                            line: None,
                            column: None,
                        },
                    });
                }
                HostNotice::RolledBack {
                    function,
                    to_generation,
                    automatic,
                } => {
                    // The running implementation no longer matches the sources
                    // until the next good edit, so the rollback is a warning.
                    self.notices
                        .problems
                        .retain(|row| row.reporter_name != *function);
                    let message = if *automatic {
                        format!("rolled back to generation {to_generation} after repeated panics")
                    } else {
                        format!("rolled back to generation {to_generation}")
                    };
                    self.notices.problems.push(ProblemRow {
                        reporter_name: function.clone(),
                        problem: problem_parser::Problem {
                            severity: Severity::Warning,
                            message,
                            file_path: None,
                            line: None,
                            column: None,
                        },
                    });
                }
                // A patched body may be the shell's theme hook: the next
                // install runs whatever body is now loaded.
                HostNotice::PatchApplied { .. } => {
                    self.theme_generation = self.theme_generation.wrapping_add(1);
                }
            }
        }
        // Step 3: Publish the updated list to the shell.
        self.publish_notices();
    }

    /// Adds one to the notice revision and replaces the world's
    /// [`EditorNotices`] with the current list, so the shell redraws from the
    /// new revision.
    fn publish_notices(&mut self) {
        self.notices.revision = self.notices.revision.wrapping_add(1);
        let world = self.host.host_mut().engine_mut().world_mut();
        match world.get_resource_mut::<EditorNotices>() {
            Some(resource) => *resource = self.notices.clone(),
            None => warn!(
                target: telemetry_target::EDITOR,
                "notices resource missing"
            ),
        }
    }

    /// Queue one notification the editor itself raised, and publish it to the
    /// shell.
    ///
    /// The host's notices arrive through `fold_host_notices`, which returns
    /// early when the host said nothing; an editor warning (a keybinding
    /// conflict, a refused drop) has to reach the same event list and the
    /// world resource on its own, or the stack would only ever show reloads.
    fn push_toast(&mut self, notification: Notification) {
        self.notices.push(notification);
        self.publish_notices();
    }

    /// Float a dock tab into its own egui window, through the shell's state.
    fn undock_panel(&mut self, tab: EditorPanel) {
        let world = self.host.host_mut().engine_mut().world_mut();
        let Some(shell_state) = world.get_resource_mut::<EditorShellState>() else {
            warn!(
                target: telemetry_target::EDITOR,
                "undock needs the shell module's state"
            );
            return;
        };
        // The tab must leave the dock as it enters the window: a tab drawn
        // in two surfaces in one frame breaks egui's per-widget layer
        // invariant. `detach_tab` both removes it and creates the window.
        let dock = shell_state.dock.state_mut();
        let Some(tab_path) = dock.find_tab(&tab) else {
            warn!(
                target: telemetry_target::EDITOR,
                panel = tab.wire_name(),
                "undock needs the panel in the dock"
            );
            return;
        };
        let window_rect =
            egui::Rect::from_min_size(egui::pos2(220.0, 160.0), egui::vec2(360.0, 480.0));
        let surface_index = dock.detach_tab(tab_path, window_rect);
        debug!(
            target: telemetry_target::EDITOR,
            panel = tab.wire_name(),
            surface = surface_index.0,
            "panel undocked"
        );
    }

    /// Bring a dock tab to the front of its group, through the shell's
    /// state: the scripted channel's stand-in for clicking a tab button.
    /// The game viewport depends on it - only the tab that is drawn reports
    /// a rectangle - and so do the suite's checks of the other tabs.
    fn activate_panel(&mut self, tab: EditorPanel) {
        let world = self.host.host_mut().engine_mut().world_mut();
        let Some(shell_state) = world.get_resource_mut::<EditorShellState>() else {
            warn!(
                target: telemetry_target::EDITOR,
                "panel activation needs the shell module's state"
            );
            return;
        };
        if pill_editor_core::layout::activate_panel(shell_state.dock.state_mut(), tab) {
            debug!(
                target: telemetry_target::EDITOR,
                panel = tab.wire_name(),
                "panel activated"
            );
        } else if tab.module_slot().is_some() {
            // A module panel starts outside the dock: the layout is the user's,
            // and a panel that registers later joins the focused leaf rather
            // than rewriting their arrangement.
            shell_state.dock.state_mut().push_to_focused_leaf(tab);
            debug!(
                target: telemetry_target::EDITOR,
                panel = tab.wire_name(),
                "module panel docked"
            );
        } else {
            // A scene view's tab is docked the moment it is asked for, and the
            // menu naming a tab the dock no longer holds is a request to show
            // it again: both come back to the focused leaf instead of being
            // dropped.
            shell_state.dock.state_mut().push_to_focused_leaf(tab);
            pill_editor_core::layout::activate_panel(shell_state.dock.state_mut(), tab);
            if tab.scene_view_index().is_some() {
                debug!(
                    target: telemetry_target::EDITOR,
                    panel = tab.wire_name(),
                    "scene panel docked"
                );
            } else {
                debug!(
                    target: telemetry_target::EDITOR,
                    panel = tab.wire_name(),
                    "panel docked"
                );
            }
        }
    }

    /// Drain what the shell pass asked for, from the frame it left.
    ///
    /// The pass raises its asks while it draws, and `settle_pass` moves them
    /// onto [`EditorShellFrame`]. This phase answers them after the pass and
    /// before presentation: undo and redo through the scripted channel, a dock
    /// tab through the shared activation, a Problems row through
    /// [`Self::open_problem`], and a quit through the frame's flag.
    fn drain_shell_requests(&mut self) {
        let (requests, quit_requested) = {
            let world = self.host.host_mut().engine_mut().world_mut();
            let quit_requested = world
                .get_resource::<EditorShellFrame>()
                .is_some_and(|frame| frame.quit_requested);
            // One take for every ask: the frame's value is cleared as a whole,
            // so no request is answered twice or left for the next frame.
            let requests = world
                .get_resource_mut::<EditorShellFrame>()
                .map(|frame| frame.requests.drain())
                .unwrap_or_default();
            (requests, quit_requested)
        };
        for request in requests.history_requests {
            match request {
                HistoryRequest::Undo => self.scripted_undo(),
                HistoryRequest::Redo => self.scripted_redo(),
            }
        }
        if let Some(tab) = requests.pending_panel {
            self.activate_panel(tab);
        }
        if let Some(index) = requests.problem_open_index {
            self.open_problem(index);
        }
        if let Some(source) = requests.open_source {
            self.open_source(&source);
        }
        if requests.factory_reset_requested {
            self.reset_factory_settings();
        }
        // The commands a place asked a module to run, in click order.
        for invocation in requests.invocations {
            self.invoke_command(invocation);
        }
        // The caption strip's window controls. A drag or a resize hands the
        // pointer to the platform's own loop, so it is applied last, after
        // every other ask of the frame is in.
        if !requests.window_controls.is_empty() {
            self.apply_window_controls(&requests.window_controls);
        }
        if quit_requested {
            debug!(
                target: telemetry_target::EDITOR,
                "quit requested"
            );
            self.request_quit();
        }
    }

    /// Applies the window controls the caption strip asked for.
    ///
    /// The shell draws the title strip, but the window is this executable's, so
    /// each press arrives here.
    ///
    /// A drag starts the platform's own move loop, which follows the pointer
    /// until the button is released. A resize starts a drag that the frame loop
    /// steps instead, so the UI keeps drawing while the window changes size. The
    /// three buttons minimize the window, maximize or restore it, or close it.
    fn apply_window_controls(&mut self, controls: &[WindowControl]) {
        // The platform's move loop takes the pointer until it is released, so
        // only the first drag of a frame can be applied. A second one would
        // start a second loop in the same press.
        let mut pointer_handed_over = false;
        for control in controls {
            match *control {
                WindowControl::Drag => {
                    if pointer_handed_over {
                        continue;
                    }
                    pointer_handed_over = true;
                    debug!(
                        target: telemetry_target::EDITOR,
                        "window drag"
                    );
                    if let Err(error) = self.window.drag_window() {
                        warn!(
                            target: telemetry_target::EDITOR,
                            error = %error,
                            "the window drag was refused"
                        );
                    }
                }
                WindowControl::Resize(edge) => self.begin_resize_drag(edge),
                WindowControl::Minimize => {
                    debug!(
                        target: telemetry_target::EDITOR,
                        control = "minimize",
                        "window control"
                    );
                    self.window.set_minimized(true);
                }
                WindowControl::ToggleMaximize => {
                    let maximized = self.window.is_maximized();
                    debug!(
                        target: telemetry_target::EDITOR,
                        control = "maximize",
                        maximized = !maximized,
                        "window control"
                    );
                    self.window.set_maximized(!maximized);
                }
                WindowControl::Close => {
                    debug!(
                        target: telemetry_target::EDITOR,
                        control = "close",
                        "window control"
                    );
                    self.request_quit();
                }
            }
        }
    }

    /// Leave the editor: write the dock layout and the window's place, then set
    /// the quit flag.
    ///
    /// Every way out - the menu, the window's close request, the scripted
    /// channel, the test deadline - comes through here, so the layout a restart
    /// loads is always the one the last session ended with.
    fn request_quit(&mut self) {
        // The dock's module tabs name slots; the ids they stood for are what
        // the next run needs, so they are written first.
        let panel_ids: Vec<String> = {
            let world = self.host.host_mut().engine_mut().world_mut();
            world
                .get_resource::<PanelRegistry>()
                .map(|registry| {
                    registry
                        .registrations()
                        .iter()
                        .map(|entry| entry.id.clone())
                        .collect()
                })
                .unwrap_or_default()
        };
        let world = self.host.host_mut().engine_mut().world_mut();
        if let Some(state) = world.get_resource_mut::<EditorShellState>() {
            state.dock.set_panel_ids(panel_ids);
            let surface_count = state.dock.state().surfaces_count();
            pill_editor_core::layout::save(&state.dock);
            debug!(
                target: telemetry_target::EDITOR,
                surfaces = surface_count,
                "layout saved"
            );
        }
        self.save_window_placement();
        // The run is ending on purpose: there is nothing left to recover, except
        // an earlier scene the person was offered and did not answer about.
        pill_editor_core::layout::remove_recovery();
        let world = self.host.host_mut().engine_mut().world_mut();
        pill_editor_core::scene_recovery::finish_scene_recovery(world);
        self.quit_requested = true;
    }
}

// =============================================================================
// Badges
// =============================================================================

/// The mark one badged entity shows.
///
/// The renderer draws it, so this is plain data: which cell of the sheet to
/// sample, or the dot an entity no declaration covers gets.
#[derive(Clone, Copy, Debug)]
struct BadgeMark {
    /// What the quad draws.
    shape: IconShape,
    /// The sheet's cell for the icon: left, top, right and bottom.
    uv: [f32; 4],
}

/// What the pointer is doing with a badge this frame.
#[derive(Clone, Copy, Debug, Default)]
struct BadgeState {
    /// The badge the pointer is over.
    hot_badge: Option<Entity>,
    /// The badge the pointer is pressing.
    pressed_badge: Option<Entity>,
}

/// How much of its colour an idle badge keeps.
const IDLE_BADGE_BRIGHTNESS: f32 = 0.8;
/// How much of its colour a badge under the pointer keeps.
const HOVERED_BADGE_BRIGHTNESS: f32 = 1.0;
/// How much of its colour a badge being pressed keeps: less than an idle one,
/// so the press reads as the mark being pushed in.
const PRESSED_BADGE_BRIGHTNESS: f32 = 0.45;

/// The style one badge is drawn in: the colour of its mark, and how much of
/// that colour it keeps.
///
/// A selected entity keeps the scene's selection orange whatever the pointer
/// does. Otherwise a hover takes the strong text colour and the rest the
/// ordinary one. The brightness carries the rest of the state: a hovered mark
/// is full, an idle one fainter and a pressed one a darker grey still. Where
/// scene geometry covers a badge, the renderer's dimmed pass draws it dimmer.
fn build_badge_style(badge_state: &BadgeState, entity: Entity, selected: bool) -> ([f32; 4], f32) {
    if selected {
        return (pill_renderer_api::editor::SELECTION_COLOR, 1.0);
    }
    let (colour, brightness) = if badge_state.pressed_badge == Some(entity) {
        (pill_editor_core::style::text(), PRESSED_BADGE_BRIGHTNESS)
    } else if badge_state.hot_badge == Some(entity) {
        (
            pill_editor_core::style::text_strong(),
            HOVERED_BADGE_BRIGHTNESS,
        )
    } else {
        (pill_editor_core::style::text(), IDLE_BADGE_BRIGHTNESS)
    };
    (pill_editor_core::style::to_linear_color(colour), brightness)
}

// =============================================================================
// Scene Views
// =============================================================================

/// One scene view's copy of the transform gizmo.
///
/// The handles keep one size on screen, so their length in the world follows
/// each view's own camera: a view zoomed in draws shorter handles than one
/// zoomed out. Each copy is drawn on its view's surface alone.
#[derive(Clone, Debug, Default)]
pub(super) struct ViewGizmo {
    /// The handles drawn in the view, the ones its hover test and press read.
    geometry: GizmoGeometry,
    /// How long the handles are in the world, in world units. The hit test's
    /// radius follows it.
    handle_length: f32,
    /// How many world units one physical pixel spans at the gizmo's origin in
    /// the view: the hit test's pixel padding converts with it.
    world_per_pixel: f32,
}

/// One scene view: its child window and its renderer surface.
struct SceneView {
    /// The child window the project's renderer presents the scene into.
    window: SurfaceWindow,
    /// The renderer surface id the scene draws through.
    surface_id: SurfaceId,
    /// The dock's rectangle for the viewport body, in the shell's logical
    /// points, from the last placement. The window is grown past it, and a
    /// press in that margin belongs to the shell's chrome.
    body_rect: Option<ShellRect>,
    /// Whether `window` was created for a popped-out tab:
    /// a top-level window the view follows to another monitor, rather than
    /// the child window the dock places. A detached window the *platform*
    /// forced is not a popped-out one, which is why the flag exists apart from
    /// `SurfaceWindow::detached`.
    popped: bool,
}

impl SceneView {
    /// Create the `view`-th scene view's child window.
    ///
    /// A refusal is logged and leaves that view without a window.
    fn open(
        event_loop: &ActiveEventLoop,
        main_window: &Window,
        view_index: usize,
    ) -> Option<SceneView> {
        let title = format!("Pill Editor Scene {}", view_index + 1);
        let window = SurfaceWindow::open(event_loop, main_window, &title, "scene")
            .map_err(|error| {
                warn!(
                    target: telemetry_target::EDITOR,
                    error = %error,
                    "scene view window refused"
                )
            })
            .ok()?;
        Some(SceneView {
            window,
            surface_id: to_scene_surface_id(view_index),
            body_rect: None,
            popped: false,
        })
    }

    /// Attach the view's surface to the window it has now and publish the
    /// view's camera binding for that surface.
    ///
    /// The one attach path: the startup window, a popped-out top-level and a
    /// redocked child all come through here, so the camera publish cannot be
    /// forgotten on one of them.
    fn attach_surface_to_window(
        &mut self,
        host: &mut RenderingHost,
        camera: &OrbitCamera,
        rebound: bool,
        vertical_fov: f32,
    ) {
        let window_size = self.window.size();
        match host.attach_surface(
            self.surface_id,
            Arc::clone(&self.window.window),
            window_size.0,
            window_size.1,
            SurfaceOptions::default(),
        ) {
            Ok(()) => {
                host.set_surface_camera(
                    self.surface_id,
                    Some(build_camera_binding(camera, vertical_fov)),
                );
                if rebound {
                    debug!(
                        target: telemetry_target::EDITOR,
                        surface = self.surface_id.0,
                        popped = self.popped,
                        "scene view rebound"
                    );
                } else {
                    debug!(
                        target: telemetry_target::EDITOR,
                        surface = self.surface_id.0,
                        detached = self.window.detached,
                        "scene surface attached"
                    );
                }
            }
            Err(error) => warn!(
                target: telemetry_target::EDITOR,
                surface = self.surface_id.0,
                error = %error,
                "scene surface refused; the scene view stays empty"
            ),
        }
    }

    /// Attach the view to the window it was opened with.
    fn attach(&mut self, host: &mut RenderingHost, camera: &OrbitCamera, vertical_fov: f32) {
        self.attach_surface_to_window(host, camera, false, vertical_fov);
    }

    /// Move the view onto `window` and attach to it: a popped-out view needs a
    /// top-level window, and a redocked one needs a child of the editor window
    /// again. The surface's previous window is dropped by the host when the new
    /// one replaces it.
    fn rebind_window(
        &mut self,
        host: &mut RenderingHost,
        window: SurfaceWindow,
        popped: bool,
        camera: &OrbitCamera,
        vertical_fov: f32,
    ) {
        self.window = window;
        self.popped = popped;
        self.attach_surface_to_window(host, camera, true, vertical_fov);
    }
}

/// The scene views' surface ids: view `n` draws through surface `n + 1`, so
/// each view keeps its surface however many views the person opens. Surface
/// 0 is the renderer's primary, which the game window carries.
fn to_scene_surface_id(view_index: usize) -> SurfaceId {
    SurfaceId(1 + view_index as u32)
}

// =============================================================================
// Shell Input
// =============================================================================

/// Returns the engine's form of the held keyboard modifiers.
fn to_engine_modifiers(keyboard_modifiers: KeyboardModifiers) -> EngineModifiers {
    EngineModifiers {
        shift: keyboard_modifiers.shift_held,
        control: keyboard_modifiers.control_held,
        alt: keyboard_modifiers.alt_held,
        super_key: false,
    }
}

/// Whether one frame's shell events carry a paste chord: V pressed while Ctrl
/// is held without Alt.
///
/// `held_modifiers` are the ones held before the first event. The list's own
/// modifier changes are followed from there, so a plain V never pastes.
fn has_paste_chord(held_modifiers: EngineModifiers, events: &[InputEvent]) -> bool {
    let mut current_modifiers = held_modifiers;
    for event in events {
        match event {
            InputEvent::ModifiersChanged { modifiers } => current_modifiers = *modifiers,
            InputEvent::Key {
                key: KeyCode::KeyV,
                state: ButtonState::Pressed,
            } if current_modifiers.control && !current_modifiers.alt => return true,
            _ => {}
        }
    }
    false
}

/// Returns the OS clipboard's text when `events` carry a paste chord.
///
/// egui pastes only text it is handed, so the clipboard's text travels in the
/// frame's input. An empty or unreadable clipboard pastes nothing.
fn read_paste_text(held_modifiers: KeyboardModifiers, events: &[InputEvent]) -> Option<String> {
    if !has_paste_chord(to_engine_modifiers(held_modifiers), events) {
        return None;
    }
    crate::clipboard::read()
        .ok()
        .flatten()
        .filter(|text| !text.is_empty())
}

/// Whether a focused text field uses this chord itself, to type or to edit.
///
/// Without Ctrl or Alt that is every key except the function keys. With Ctrl
/// it is the text editing chords alone, so the play and save chords keep
/// working while a field has the focus.
fn is_text_field_chord(key: KeyCode, modifiers: EngineModifiers) -> bool {
    if modifiers.alt || modifiers.super_key {
        return false;
    }
    if modifiers.control {
        return matches!(
            key,
            KeyCode::KeyA
                | KeyCode::KeyC
                | KeyCode::KeyV
                | KeyCode::KeyX
                | KeyCode::KeyY
                | KeyCode::KeyZ
                | KeyCode::ArrowLeft
                | KeyCode::ArrowRight
                | KeyCode::ArrowUp
                | KeyCode::ArrowDown
                | KeyCode::Home
                | KeyCode::End
                | KeyCode::Backspace
                | KeyCode::Delete
        );
    }
    !matches!(
        key,
        KeyCode::F1
            | KeyCode::F2
            | KeyCode::F3
            | KeyCode::F4
            | KeyCode::F5
            | KeyCode::F6
            | KeyCode::F7
            | KeyCode::F8
            | KeyCode::F9
            | KeyCode::F10
            | KeyCode::F11
            | KeyCode::F12
    )
}

// =============================================================================
// Editor Notices
// =============================================================================

/// How many component types a notification about reset values names.
const RESET_TYPES_IN_NOTIFICATION: usize = 3;

/// The notification a host notice becomes: a success for a reload or a live
/// patch, a warning for a rollback or for lost component values and a failure for a failed build or patch,
/// with what to know about it as the detail line.
fn build_host_notification(notice: &HostNotice) -> Notification {
    match notice {
        HostNotice::ModuleFailed { module, .. } => {
            Notification::failure(format!("{module} reload failed"))
                .with_detail("The previous generation still runs. The Problems panel lists why.")
        }
        HostNotice::Reloaded { module, build_ms } => {
            if *build_ms == 0 {
                Notification::success(format!("{module} reloaded"))
            } else {
                Notification::success(format!("{module} reloaded in {build_ms} ms"))
            }
        }
        HostNotice::ComponentValuesReset {
            module,
            reset_types,
        } => {
            // The log names every component; the notification has room for a few.
            let mut reset_descriptions: Vec<String> = reset_types
                .iter()
                .take(RESET_TYPES_IN_NOTIFICATION)
                .map(|reset_type| format!("{} ({})", reset_type.type_name, reset_type.entity_count))
                .collect();
            if reset_types.len() > RESET_TYPES_IN_NOTIFICATION {
                reset_descriptions.push(format!(
                    "and {} more",
                    reset_types.len() - RESET_TYPES_IN_NOTIFICATION
                ));
            }
            Notification::warning(format!("{module} reset component values to their defaults"))
                .with_detail(format!(
                    "The stored values do not fit the new layout. Entities affected: {}.",
                    reset_descriptions.join(", ")
                ))
        }
        HostNotice::PatchApplied {
            function,
            milliseconds,
        } => Notification::success(format!("{function} patched live in {milliseconds:.0} ms")),
        HostNotice::PatchFailed { function, detail } => {
            Notification::failure(format!("{function} patch failed")).with_detail(detail.clone())
        }
        HostNotice::RolledBack {
            function,
            to_generation,
            automatic,
        } => {
            let rollback_notification = Notification::warning(format!(
                "{function} rolled back to generation {to_generation}"
            ));
            if *automatic {
                rollback_notification.with_detail("It panicked repeatedly.")
            } else {
                rollback_notification
            }
        }
    }
}

/// The Problems rows a module's failed build output becomes.
///
/// The build text is parsed for compiler diagnostics; when none is
/// recognisable - a linker error, a foreign toolchain's wording - the first
/// non-empty line is kept as one row, so a failure never shows as nothing.
fn problems_from_build_output(module_name: &str, build_output: &str) -> Vec<ProblemRow> {
    let parsed_problems = problem_parser::parse_build_output(build_output);
    if parsed_problems.is_empty() {
        let message = build_output
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("build failed")
            .to_string();
        return vec![ProblemRow {
            reporter_name: module_name.to_string(),
            problem: problem_parser::Problem {
                severity: Severity::Error,
                message,
                file_path: None,
                line: None,
                column: None,
            },
        }];
    }
    parsed_problems
        .into_iter()
        .map(|problem| ProblemRow {
            reporter_name: module_name.to_string(),
            problem,
        })
        .collect()
}

// =============================================================================
// Windows
// =============================================================================

/// One popped-out tab's window: the window, its own
/// swapchain and its own egui renderer.
///
/// A pop-out is a plain top-level window, not a child: the point of popping a
/// panel out is putting it on another monitor, where a child window cannot go.
struct PopoutWindow {
    /// The window the pass is presented into.
    window: Arc<Window>,
    /// The window's swapchain, in the opaque window posture.
    surface: OverlaySurface,
    /// egui's renderer for this window. Its textures belong to this renderer,
    /// which is why each pop-out owns one: two renderers cannot share a
    /// texture namespace across swapchains.
    renderer: egui_wgpu::Renderer,
    /// Whether a frame has reached the swapchain yet: the first success logs
    /// the suite's `[editor] popout presented` line.
    presented: bool,
}

/// One view surface's window: a child of the main window when the platform
/// allows one, the detached top-level fallback otherwise.
struct SurfaceWindow {
    /// The child window - or the detached fallback - the renderer presents
    /// into.
    window: Arc<Window>,
    /// Whether this is the detached fallback rather than a child window.
    detached: bool,
    /// Whether the window is shown; a window starts hidden and a placement
    /// shows it, because the dock may not show its tab yet.
    visible: bool,
    /// The last placed rectangle in physical pixels, so redundant moves
    /// and resizes are skipped.
    placed_rect: Option<(i32, i32, u32, u32)>,
    /// The client-area origin in the parent's coordinates the last
    /// placement applied, in physical pixels. Pointer events this window
    /// reports are relative to it; a resize clears `placed` but never moves
    /// the window, so the origin survives that.
    origin: (i32, i32),
    #[cfg(target_os = "macos")]
    parent: Option<objc2::rc::Retained<objc2_app_kit::NSWindow>>,
}

impl SurfaceWindow {
    /// Create a view window: a child of the main window when the platform
    /// allows one, the detached fallback otherwise.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::WindowCreation`] when the detached fallback
    /// cannot be created; a refused child window only logs before the fallback
    /// is tried.
    fn open(
        event_loop: &ActiveEventLoop,
        main_window: &Window,
        title: &str,
        window_kind: &str,
    ) -> Result<SurfaceWindow, EditorError> {
        // Step 1: prefer a child window, so the view is composited inside
        // the editor's content area. winit takes the parent as a raw
        // handle; without one there is no child to try.
        let detached_forced = startup_settings().should_detach_views;
        let child_attributes = (!detached_forced).then(|| {
            main_window.window_handle().ok().map(|window_handle| {
                // SAFETY: `main` is alive - the caller passes it by reference
                // and the editor owns it for the whole run - so the raw handle
                // it yields names a valid window for `create_window` below.
                unsafe {
                    Window::default_attributes()
                        .with_title(title)
                        .with_decorations(false)
                        .with_parent_window(Some(window_handle.as_raw()))
                        .with_inner_size(INITIAL_SCENE_SIZE)
                        .with_visible(false)
                }
            })
        });
        let child_attributes = child_attributes.flatten();
        if detached_forced {
            warn!(
                target: telemetry_target::EDITOR,
                editor_setting = editor_settings::DETACHED_VIEWS_KEY,
                "child {window_kind} window forced off; using the detached fallback"
            );
        }
        if let Some(child_attributes) = child_attributes {
            match event_loop.create_window(child_attributes) {
                Ok(window) => {
                    return Ok(SurfaceWindow {
                        window: Arc::new(window),
                        detached: false,
                        visible: false,
                        placed_rect: None,
                        origin: (0, 0),
                        #[cfg(target_os = "macos")]
                        parent: macos_child_window::to_appkit_window(main_window),
                    })
                }
                Err(error) => {
                    warn!(
                        target: telemetry_target::EDITOR,
                        error = %error,
                        "child {window_kind} window refused, using the detached fallback"
                    );
                }
            }
        }
        // Step 2: the detached fallback is a required, working path on
        // every platform.
        let detached_window_attributes = Window::default_attributes()
            .with_title(format!("{title} (detached)"))
            .with_inner_size(INITIAL_SCENE_SIZE)
            // The fallback is a top-level window, so a scripted run opens it
            // inactive too. A child window has no activation to lose.
            .with_active(!test_channel::scripted_channel_is_open())
            .with_visible(false);
        let window = event_loop
            .create_window(detached_window_attributes)
            .map_err(|source| EditorError::WindowCreation { source })?;
        Ok(SurfaceWindow {
            window: Arc::new(window),
            detached: true,
            visible: false,
            placed_rect: None,
            origin: (0, 0),
            #[cfg(target_os = "macos")]
            parent: None,
        })
    }

    /// Place the window at a rectangle in physical pixels, showing it if it
    /// was hidden and skipping redundant moves.
    ///
    /// `screen_owned` is a popped-out view's window. The pop-out owns a screen
    /// rectangle on whatever monitor it is on, so the position always applies,
    /// and the client origin is read back after the move because decorations
    /// make it differ from the outer position. A docked view ignores the
    /// position when the platform forced it to the detached fallback: it is its
    /// own top-level window then. A docked child takes its origin from the
    /// rectangle's own corner.
    fn place(
        &mut self,
        x: i32,
        y: i32,
        width_pixels: u32,
        height_pixels: u32,
        screen_owned: bool,
        screen_offset_pixels: (i32, i32),
    ) {
        // A placement means the dock shows this window's tab again after a
        // switch or an undock; a hidden window still sits where it was, so
        // only the visibility changes.
        if !self.visible {
            self.set_shown(true);
            self.visible = true;
        }
        let screen_rect = (
            x + screen_offset_pixels.0,
            y + screen_offset_pixels.1,
            width_pixels,
            height_pixels,
        );
        if self.placed_rect == Some(screen_rect) {
            return;
        }
        if self.placed_rect.map(|placed| (placed.2, placed.3))
            != Some((width_pixels, height_pixels))
        {
            let _ = self
                .window
                .request_inner_size(PhysicalSize::new(width_pixels.max(1), height_pixels.max(1)));
        }
        if screen_owned {
            self.window.set_outer_position(PhysicalPosition::new(x, y));
        } else if !self.detached {
            self.window
                .set_outer_position(PhysicalPosition::new(screen_rect.0, screen_rect.1));
        }
        // The client origin is what a pointer event from this window is
        // relative to: a docked child's is the rectangle's corner, and a
        // screen-owned one's is read back. Both are recorded outside the
        // placement cache, because a resize clears the cache and never moves
        // the window.
        if screen_owned {
            if let Ok(inner) = self.window.inner_position() {
                self.origin = (inner.x, inner.y);
            }
        } else if !self.detached {
            self.origin = (x, y);
        }
        self.placed_rect = Some(screen_rect);
    }

    /// Show or hide the window. A macOS child is ordered without becoming key
    /// and attached to its parent, because winit's `set_visible` makes the
    /// child key and detaches it instead.
    fn set_shown(&self, shown: bool) {
        #[cfg(target_os = "macos")]
        if let (Some(parent), Some(child)) = (
            &self.parent,
            macos_child_window::to_appkit_window(&self.window),
        ) {
            if shown {
                macos_child_window::show_child(parent, &child);
            } else {
                macos_child_window::hide_child(parent, &child);
            }
            return;
        }
        self.window.set_visible(shown);
    }

    /// Create a top-level window for a popped-out scene view: decorated, so the
    /// person can move and close it like any window.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::WindowCreation`] when the platform refuses the
    /// window.
    fn open_top_level(
        event_loop: &ActiveEventLoop,
        title: &str,
    ) -> Result<SurfaceWindow, EditorError> {
        let window_attributes = Window::default_attributes()
            .with_title(title)
            .with_inner_size(INITIAL_SCENE_SIZE)
            .with_visible(false);
        let window = event_loop
            .create_window(window_attributes)
            .map_err(|source| EditorError::WindowCreation { source })?;
        Ok(SurfaceWindow {
            window: Arc::new(window),
            detached: true,
            visible: false,
            placed_rect: None,
            origin: (0, 0),
            #[cfg(target_os = "macos")]
            parent: None,
        })
    }

    /// Hide the window: the dock no longer shows its tab, so nothing may
    /// paint in its rectangle.
    fn hide(&mut self) {
        if self.visible {
            self.set_shown(false);
            self.visible = false;
        }
    }

    /// The window's current physical size.
    fn size(&self) -> (u32, u32) {
        let size = self.window.inner_size();
        (size.width.max(1), size.height.max(1))
    }
}

/// Whether the shell's own drawing, rather than a viewport, owns a point in
/// the main window's physical pixels.
///
/// The point belongs to the shell when it lies in one of the frame's overlay
/// regions, or outside the logical body of a docked viewport window whose
/// composition overlay grows past that body. The shell draws the tab bar and
/// the splitters in that margin, so a press there never reaches the scene or
/// the game behind it. `viewport_body` is the docked viewport window's body
/// rectangle. It is `None` when the point came through the shell's own window
/// or the viewport has no grown margin.
fn is_shell_ui_point(
    point: (f32, f32),
    scale_factor: f32,
    viewport_body: Option<ShellRect>,
    overlay_regions: &[ShellRect],
) -> bool {
    let logical_point = (point.0 / scale_factor, point.1 / scale_factor);
    overlay_regions
        .iter()
        .any(|region| region.contains(logical_point.0, logical_point.1))
        || viewport_body.is_some_and(|body| !body.contains(logical_point.0, logical_point.1))
}

/// Returns `rect` grown by `overshoot` on every side, except where another
/// viewport in `viewport_rects` lies beside that side.
///
/// The composition overlay hides a grown window's margin under the panel's
/// padding and outline, but nothing hides it over another viewport. Both
/// viewports are child windows, so the margin would paint over the
/// neighbour's edge. A side that faces a viewport within the margin grows by
/// at most half the gap between the two, so the two windows meet under the
/// splitter between them. `viewport_rects` may hold `rect` itself; it is
/// skipped.
fn grow_view_rect(view_rect: ShellRect, overshoot: f32, viewport_rects: &[ShellRect]) -> ShellRect {
    let rect_right = view_rect.x + view_rect.width;
    let rect_bottom = view_rect.y + view_rect.height;
    let [mut left_growth, mut top_growth, mut right_growth, mut bottom_growth] = [overshoot; 4];
    for other in viewport_rects.iter().filter(|other| **other != view_rect) {
        let other_right = other.x + other.width;
        let other_bottom = other.y + other.height;
        // Step 1: a neighbour counts only when it overlaps the strip the
        // margin would cover on that side, corners included.
        let shares_rows =
            other.y < rect_bottom + overshoot && other_bottom > view_rect.y - overshoot;
        let shares_columns =
            other.x < rect_right + overshoot && other_right > view_rect.x - overshoot;
        // Step 2: limit the side to half the gap, so neither window reaches
        // into the other.
        if shares_rows && other.x >= rect_right - 0.5 && other.x < rect_right + overshoot {
            right_growth = right_growth.min(((other.x - rect_right) * 0.5).max(0.0));
        }
        if shares_rows && other_right <= view_rect.x + 0.5 && other_right > view_rect.x - overshoot
        {
            left_growth = left_growth.min(((view_rect.x - other_right) * 0.5).max(0.0));
        }
        if shares_columns && other.y >= rect_bottom - 0.5 && other.y < rect_bottom + overshoot {
            bottom_growth = bottom_growth.min(((other.y - rect_bottom) * 0.5).max(0.0));
        }
        if shares_columns
            && other_bottom <= view_rect.y + 0.5
            && other_bottom > view_rect.y - overshoot
        {
            top_growth = top_growth.min(((view_rect.y - other_bottom) * 0.5).max(0.0));
        }
    }
    ShellRect {
        x: view_rect.x - left_growth,
        y: view_rect.y - top_growth,
        width: view_rect.width + left_growth + right_growth,
        height: view_rect.height + top_growth + bottom_growth,
    }
}

/// A shell rectangle in logical points as the child window's own client
/// pixels: scaled, rounded, kept at least one pixel wide, and clamped inside
/// the window so a viewport that overhangs an edge never asks for pixels the
/// window does not have.
fn scale_view_rect_to_client_pixels(
    view_rect: ShellRect,
    scale_factor: f32,
    window_size_pixels: (u32, u32),
) -> (i32, i32, u32, u32) {
    let scale = scale_factor as f64;
    let x = (view_rect.x as f64 * scale).round() as i32;
    let y = (view_rect.y as f64 * scale).round() as i32;
    let width = (view_rect.width as f64 * scale).round().max(1.0) as i32;
    let height = (view_rect.height as f64 * scale).round().max(1.0) as i32;
    let (client_width, client_height) = (window_size_pixels.0 as i32, window_size_pixels.1 as i32);
    let x = x.clamp(0, (client_width - 1).max(0));
    let y = y.clamp(0, (client_height - 1).max(0));
    let width = width.min((client_width - x).max(1)) as u32;
    let height = height.min((client_height - y).max(1)) as u32;
    (x, y, width, height)
}

// =============================================================================
// Event Routing
// =============================================================================

/// Where one translated window event belongs, by the focus rule.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum EventRoute {
    /// The game's window: the project's systems receive it.
    Game,
    /// One of the editor's windows: only the shell sees it, so a keystroke
    /// meant for the Inspector never drives the game.
    Shell,
}

/// Whether a pointer event from the game window belongs to the shell rather
/// than the project view.
///
/// The shell claims the pointer over its own drawing: an overlay chip or a
/// dialog it draws over the game window, or the margin the composition overlay
/// grows the game window by, where the shell draws the tab bar and the
/// splitters around the viewport. While the game holds the input the shell
/// claims nothing over its window: the game owns the mouse, margin included.
fn is_game_pointer_over_ui(
    cursor: (f32, f32),
    scale_factor: f32,
    game_body: Option<ShellRect>,
    game_input_captured: bool,
    overlay_regions: &[ShellRect],
) -> bool {
    !game_input_captured && is_shell_ui_point(cursor, scale_factor, game_body, overlay_regions)
}

/// The focus rule in one place: the game's window feeds the game, every
/// editor window feeds the shell.
///
/// A pointer over the shell's own drawing is the exception, and it outranks
/// the window the event came through. The shell draws its dialogs and chips
/// over the scene and game views, so a press on one of them has to reach egui
/// even when the window underneath reported it. Keys are never routed this way:
/// a chord meant for the game must not be taken by a dialog the pointer
/// happens to rest on.
fn route_event(is_game_window: bool, pointer_over_ui: bool) -> EventRoute {
    if pointer_over_ui {
        EventRoute::Shell
    } else if is_game_window {
        EventRoute::Game
    } else {
        EventRoute::Shell
    }
}

/// Whether the shell holds the left button after one routed event.
///
/// A left press the shell received starts the hold and a left release ends it,
/// whichever window reported the release. A release that reaches no editor
/// window - the button let go outside every window - leaves the hold set; the
/// next press and release clear it, because while held that press goes to the
/// shell too.
fn track_shell_left_button(
    shell_holds_left_button: bool,
    event: &InputEvent,
    event_route: EventRoute,
) -> bool {
    match event {
        InputEvent::MouseButton {
            button: MouseButton::Left,
            state: ButtonState::Pressed,
        } => event_route == EventRoute::Shell,
        InputEvent::MouseButton {
            button: MouseButton::Left,
            state: ButtonState::Released,
        } => false,
        _ => shell_holds_left_button,
    }
}

/// Whether this event is the pointer's, and so can be claimed by the UI.
///
/// Keys, text and modifiers are never claimed: they belong to whichever window
/// has the focus, which is the focus rule's whole point.
fn is_pointer_event(event: &InputEvent) -> bool {
    matches!(
        event,
        InputEvent::CursorMoved { .. }
            | InputEvent::CursorLeft
            | InputEvent::MouseButton { .. }
            | InputEvent::MouseWheel { .. }
            | InputEvent::MouseMotion { .. }
    )
}

/// Shift a pointer event the scene window reported into the main window's
/// client coordinates. Only cursor positions move: buttons and wheels carry
/// no position of their own, and egui reads the cursor's for them.
fn offset_pointer(event: InputEvent, (delta_x, delta_y): (f32, f32)) -> InputEvent {
    if delta_x == 0.0 && delta_y == 0.0 {
        return event;
    }
    match event {
        InputEvent::CursorMoved { position } => InputEvent::CursorMoved {
            position: pill_core::math::Vector2f::new(position.x + delta_x, position.y + delta_y),
        },
        other => other,
    }
}

// =============================================================================
// Camera
// =============================================================================

/// Writes the scene viewport's settings into the renderer's surface camera
/// resource: the grid's visibility, line colour and line width, and the colour the
/// editor's views clear their background to. The grid's cell size stays what
/// the renderer was given.
fn write_viewport_settings(
    surface_cameras: &mut SurfaceCameras,
    viewport_settings: &ViewportSettings,
) {
    surface_cameras.grid.enabled = viewport_settings.is_grid_visible();
    surface_cameras.grid.colour = viewport_settings.grid_colour;
    surface_cameras.grid.line_width = viewport_settings.grid_line_width;
    surface_cameras.background = Some(viewport_settings.background);
}

/// The camera binding the scene surface draws through: the view's orbit
/// camera as a camera transform, never a world entity.
fn build_camera_binding(camera: &OrbitCamera, vertical_fov_degrees: f32) -> CameraBinding {
    CameraBinding::View {
        camera: CameraComponent {
            orthographic: camera.orthographic,
            orthographic_height: camera.orthographic_height,
            vertical_fov: vertical_fov_degrees,
            ..CameraComponent::default()
        },
        transform: TransformComponent {
            translation: camera.eye(),
            rotation: camera.rotation(),
            ..Default::default()
        },
    }
}

/// The Hamilton product of two `[x, y, z, w]` quaternions.
///
/// A drag composes its turn onto the orientation the object had at the press,
/// so the order matters: the turn applies first.
fn rotate_by_turn(turn_rotation: [f32; 4], rotation: [f32; 4]) -> [f32; 4] {
    gizmo::quaternion_product(turn_rotation, rotation)
}

/// A camera navigation drag in flight.
struct CameraDrag {
    /// The view whose camera the drag moves.
    view_index: usize,
    /// The gesture the press matched.
    navigation: CameraNavigation,
    /// The last pointer position, in the view's physical pixels: every move
    /// applies its delta since this one.
    last_pointer_point: (f32, f32),
}

/// The pointer travel, in logical points, past which a held RMB press becomes
/// a free-fly flight instead of a still click.
///
/// It is wider than egui's click distance, so a still press still reaches the
/// shell as a secondary click and opens the scene context menu.
pub const FLIGHT_START_DISTANCE_POINTS: f32 = 8.0;

/// Returns the pointer travel in physical pixels that starts a flight at
/// `scale_factor`.
pub fn compute_flight_start_distance_pixels(scale_factor: f32) -> f32 {
    FLIGHT_START_DISTANCE_POINTS * scale_factor
}

/// Returns whether a pointer move from `press_point` to `current_point` has
/// travelled far enough from an RMB press to start a flight.
pub fn has_flight_started(
    press_point: (f32, f32),
    current_point: (f32, f32),
    start_distance_pixels: f32,
) -> bool {
    let delta_x = current_point.0 - press_point.0;
    let delta_y = current_point.1 - press_point.1;
    delta_x * delta_x + delta_y * delta_y >= start_distance_pixels * start_distance_pixels
}

/// The display name of a camera navigation gesture.
fn camera_navigation_name(navigation: CameraNavigation) -> &'static str {
    match navigation {
        CameraNavigation::Orbit => "orbit",
        CameraNavigation::Pan => "pan",
        CameraNavigation::Dolly => "dolly",
    }
}

// =============================================================================
// Scripted Dump Helpers
// =============================================================================

/// Resolve an `NvG` display handle against the live entity table, so a
/// scripted dump can never address an entity the world does not hold.
fn resolve_display_entity(world: &pill_engine_core::World, display_handle: &str) -> Option<Entity> {
    let (id, generation) = display_handle.split_once('v')?;
    let id: u64 = id.parse().ok()?;
    let generation: u32 = generation.parse().ok()?;
    world
        .entity_rows()
        .into_iter()
        .find(|row| row.entity.id() == id && row.entity.generation() == generation)
        .map(|row| row.entity)
}

/// Resolve a component type name that may be abbreviated to its `::Name`
/// suffix; an ambiguous abbreviation resolves to nothing.
fn resolve_component_name(world: &pill_engine_core::World, component_name: &str) -> Option<String> {
    let suffix = format!("::{component_name}");
    let mut matches = world
        .registered_components()
        .into_iter()
        .filter(|(registered, _)| registered == component_name || registered.ends_with(&suffix))
        .map(|(registered, _)| registered);
    let first_match = matches.next()?;
    if matches.any(|candidate| candidate != first_match) {
        return None;
    }
    Some(first_match)
}

// =============================================================================
// Gizmo Geometry
// =============================================================================

/// The wire name of a tool mode, for logs and suite tokens.
fn gizmo_mode_name(mode: GizmoMode) -> &'static str {
    match mode {
        GizmoMode::Translate => "translate",
        GizmoMode::Rotate => "rotate",
        GizmoMode::Scale => "scale",
    }
}

/// The wire name of a gizmo space.
fn gizmo_space_name(space: GizmoSpace) -> &'static str {
    match space {
        GizmoSpace::World => "world",
        GizmoSpace::Local => "local",
    }
}

/// The wire name of one axis, for logs and suite tokens.
fn gizmo_axis_name(axis: usize) -> &'static str {
    match axis {
        0 => "x",
        1 => "y",
        _ => "z",
    }
}

/// Parse a scripted axis name.
fn parse_gizmo_axis(axis_name: &str) -> Option<usize> {
    match axis_name {
        "x" => Some(0),
        "y" => Some(1),
        "z" => Some(2),
        _ => None,
    }
}

/// Read one entity's transform as plain arrays; `None` when the entity is
/// not alive, carries no transform, or a field does not read back as floats.
fn read_transform(world: &pill_engine_core::World, entity: Entity) -> Option<TransformComponent> {
    let read = |field: &str| -> Option<Vec<f32>> {
        let field_value = world
            .read_component_field(entity, TRANSFORM_SHARED_NAME, field)
            .ok()?;
        let FieldValue::Array(elements) = field_value else {
            return None;
        };
        elements
            .iter()
            .map(|element| match element {
                FieldValue::F32(value) => Some(*value),
                _ => None,
            })
            .collect()
    };
    let translation: [f32; 3] = read("translation")?.try_into().ok()?;
    let rotation: [f32; 4] = read("rotation")?.try_into().ok()?;
    let scale: [f32; 3] = read("scale")?.try_into().ok()?;
    Some(TransformComponent {
        translation,
        rotation,
        scale,
    })
}

/// The frame the gizmo's axes are measured in.
fn gizmo_basis(space: GizmoSpace, transform: &TransformComponent) -> [[f32; 3]; 3] {
    if space == GizmoSpace::World {
        return gizmo::AXES;
    }
    [
        gizmo::rotate_vector(transform.rotation, gizmo::AXES[0]),
        gizmo::rotate_vector(transform.rotation, gizmo::AXES[1]),
        gizmo::rotate_vector(transform.rotation, gizmo::AXES[2]),
    ]
}

/// The frame the gizmo's axes are measured in, a tool's own frame included.
///
/// A frame the active tool offers for the selection wins over the settings, so
/// the handles are drawn in the frame's axes and a drag along one of them
/// produces the world displacement that frame implies.
fn gizmo_frame_basis(
    world: &pill_engine_core::World,
    entity: Entity,
    gizmo_state: GizmoState,
    transform: &TransformComponent,
) -> [[f32; 3]; 3] {
    match active_tool_frame(world, entity, gizmo_state.tool_frame) {
        Some(frame) => gizmo::basis_from_rotation(frame.rotation),
        None => gizmo_basis(gizmo_state.settings.space, transform),
    }
}

/// The tool frame the gizmo is in, when the active tool still offers it.
///
/// The frames belong to the current selection, so a frame index is resolved
/// against the report rather than remembered here; a selection the tool no
/// longer answers for leaves no frame, and the settings' own space applies.
fn active_tool_frame(
    world: &pill_engine_core::World,
    entity: Entity,
    tool_frame: Option<u8>,
) -> Option<tools::CoordinateFrame> {
    let tool_frame_index = tool_frame? as usize;
    let registry = world.get_resource::<tools::ToolRegistry>()?;
    let editor_selection = world.get_resource::<EditorSelection>();
    let (selection_owner, selected_element_ids) = match editor_selection {
        Some(selection) => (
            selection.elements().element_owner().unwrap_or(entity),
            selection
                .elements()
                .elements()
                .iter()
                .map(|element| element.id)
                .collect::<Vec<u64>>(),
        ),
        None => (entity, Vec::new()),
    };
    registry
        .collect_active_frames(selection_owner, &selected_element_ids, world)
        .into_iter()
        .nth(tool_frame_index)
}

/// The elements a gizmo drag addresses, with the transforms they have now.
///
/// `None` when nothing is selected in the element slot, the selection belongs
/// to another entity, the active tool writes no elements back, or it reports
/// none of the selected ones.
fn element_drag_elements(
    world: &pill_engine_core::World,
    entity: Entity,
) -> Option<(String, Vec<(u64, tools::ElementTransform)>)> {
    let editor_selection = world.get_resource::<EditorSelection>()?;
    let element_selection = editor_selection.elements();
    if element_selection.is_empty() || element_selection.element_owner() != Some(entity) {
        return None;
    }
    let registry = world.get_resource::<tools::ToolRegistry>()?;
    if !registry.active_tool_moves_elements(entity, world) {
        return None;
    }
    let selected_element_ids: Vec<u64> = element_selection
        .elements()
        .iter()
        .map(|element| element.id)
        .collect();
    let press: Vec<(u64, tools::ElementTransform)> = registry
        .collect_active_elements(entity, world)
        .into_iter()
        .filter(|element| selected_element_ids.contains(&element.id))
        .map(|element| (element.id, element.transform))
        .collect();
    if press.is_empty() {
        return None;
    }
    Some((element_selection.kind().to_string(), press))
}

/// The point a set of dragged elements is pivoted on: the average of their
/// translations, or `fallback_pivot` when the set is empty.
fn element_pivot(
    elements: &[(u64, tools::ElementTransform)],
    fallback_pivot: [f32; 3],
) -> [f32; 3] {
    let translations: Vec<[f32; 3]> = elements
        .iter()
        .map(|(_, transform)| transform.translation)
        .collect();
    gizmo::selection_pivot(&translations).unwrap_or(fallback_pivot)
}

/// The tangent of half the vertical field of view, and the aspect ratio.
fn projection_terms(
    width_pixels: f32,
    height_pixels: f32,
    vertical_fov_degrees: f32,
) -> (f32, f32) {
    let clamped_vertical_fov_degrees = vertical_fov_degrees.clamp(1.0, 179.0);
    let tangent = (clamped_vertical_fov_degrees.to_radians() * 0.5).tan();
    (tangent, (width_pixels / height_pixels).max(1e-3))
}

// =============================================================================
// Commands
// =============================================================================

/// What a registry command id does in this executable.
///
/// The registry owns the ids, the titles and the chords; this maps an id to
/// the action it runs, so a rebinding reaches the same code a menu row or a
/// scripted command does. A command with no action here stays inert.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CommandAction {
    /// Select a gizmo tool.
    GizmoTool(GizmoMode),
    /// Step the history back one entry.
    Undo,
    /// Step the history forward one entry.
    Redo,
    /// Flip the engine's pause flag.
    PauseToggle,
    /// Advance exactly one frame.
    Step,
    /// Start a play session, or stop the one that is running.
    PlayToggle,
    /// Turn the editor UI debugger on or off.
    ToggleUiDebugger,
    /// Give the keyboard and mouse back to the editor.
    GameInputRelease,
    /// Put the default dock layout back.
    ResetLayout,
    /// Copy or cut the selection, or paste what the OS clipboard holds.
    Clipboard(ClipboardAction),
}

/// What an invocation is about, as the log line spells it.
fn command_target_label(target: &CommandTarget) -> String {
    match target {
        CommandTarget::None => "none".to_string(),
        CommandTarget::Entity { entity, component } => match component {
            Some(component) => format!("entity {entity} ({component})"),
            None => format!("entity {entity}"),
        },
        CommandTarget::Asset(key) => format!("asset {key}"),
        CommandTarget::View(view) => format!("view {view}"),
    }
}

/// Split a command line into a program and its arguments.
///
/// Whitespace separates the parts, except inside one pair of double quotes:
/// a program path with a space in it (`"C:\Program Files\...\python.exe"`)
/// has to stay one argument, or the spawn looks for `C:\Program`.
fn split_command(command_line: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current_part = String::new();
    let mut quoted = false;
    for character in command_line.chars() {
        match character {
            '"' => quoted = !quoted,
            whitespace if whitespace.is_whitespace() && !quoted => {
                if !current_part.is_empty() {
                    parts.push(std::mem::take(&mut current_part));
                }
            }
            other => current_part.push(other),
        }
    }
    if !current_part.is_empty() {
        parts.push(current_part);
    }
    parts
}

/// The absolute source file a recorded `file!()` path names.
///
/// A shell module's `file!()` path is relative to the Cargo workspace root it
/// was built from (`modules/`) and the editor may be started with any working
/// directory, so a relative path is joined to that root - this crate's own
/// build location two directories up, the same way
/// `pill_development_host` finds it. A path that is already absolute stays as
/// it is.
fn resolve_source_file_path(source_file_path: &str) -> std::path::PathBuf {
    let path = std::path::Path::new(source_file_path);
    if path.is_absolute() {
        return path.to_path_buf();
    }
    let workspace_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(std::path::Path::parent)
        .map(std::path::Path::to_path_buf)
        .unwrap_or_default();
    workspace_root.join(path)
}

/// The program a code-editor command starts, resolved the way a shell resolves
/// a bare name.
///
/// Windows' `CreateProcess` appends only `.exe` to a bare name, so `code`
/// would start VS Code's application (`Code.exe`) instead of the `code.cmd`
/// command-line shim beside it that hands the request to the VS Code window
/// that is already running. Searching `PATH` directory by directory with the
/// `PATHEXT` extensions finds the shim `cmd` would run. A program that names a
/// path or carries an extension is the person's own and stays as it is.
fn resolve_editor_program(program: &str) -> String {
    #[cfg(target_os = "windows")]
    {
        if program.contains(['/', '\\']) || std::path::Path::new(program).extension().is_some() {
            return program.to_string();
        }
        let Some(path_variable) = std::env::var_os("PATH") else {
            return program.to_string();
        };
        let path_extensions =
            std::env::var("PATHEXT").unwrap_or_else(|_| String::from(".COM;.EXE;.BAT;.CMD"));
        find_program_on_path(program, &path_variable, &path_extensions)
            .map(|found| found.to_string_lossy().into_owned())
            .unwrap_or_else(|| program.to_string())
    }
    #[cfg(not(target_os = "windows"))]
    {
        program.to_string()
    }
}

/// The file `cmd` would run for a bare `program`: each `PATH` directory in
/// order, each `PATHEXT` extension in order.
#[cfg(any(target_os = "windows", test))]
fn find_program_on_path(
    program: &str,
    path_variable: &std::ffi::OsStr,
    path_extensions: &str,
) -> Option<std::path::PathBuf> {
    let extensions: Vec<&str> = path_extensions
        .split(';')
        .map(|extension| extension.trim().trim_start_matches('.'))
        .filter(|extension| !extension.is_empty())
        .collect();
    for directory in std::env::split_paths(path_variable) {
        if directory.as_os_str().is_empty() {
            continue;
        }
        for extension in &extensions {
            let program_path = directory.join(format!("{program}.{extension}"));
            if program_path.is_file() {
                return Some(program_path);
            }
        }
    }
    None
}

/// The action a command id runs, if this executable implements it.
fn command_action(command_id: &str) -> Option<CommandAction> {
    match command_id {
        "editor.tool_translate" => Some(CommandAction::GizmoTool(GizmoMode::Translate)),
        "editor.tool_rotate" => Some(CommandAction::GizmoTool(GizmoMode::Rotate)),
        "editor.tool_scale" => Some(CommandAction::GizmoTool(GizmoMode::Scale)),
        "editor.undo" => Some(CommandAction::Undo),
        "editor.redo" => Some(CommandAction::Redo),
        "editor.pause_toggle" => Some(CommandAction::PauseToggle),
        "editor.step" => Some(CommandAction::Step),
        "editor.play_toggle" => Some(CommandAction::PlayToggle),
        "editor.ui_debugger_toggle" => Some(CommandAction::ToggleUiDebugger),
        "editor.game_input_release" => Some(CommandAction::GameInputRelease),
        "editor.reset_layout" => Some(CommandAction::ResetLayout),
        "editor.copy" => Some(CommandAction::Clipboard(ClipboardAction::Copy)),
        "editor.cut" => Some(CommandAction::Clipboard(ClipboardAction::Cut)),
        "editor.paste" => Some(CommandAction::Clipboard(ClipboardAction::Paste)),
        _ => None,
    }
}

/// The bindings the editor starts with when there is no keybindings file.
///
/// The preset is named, so removing a file that chose another one goes back to
/// the default.
fn editor_default_keybindings() -> KeybindingsFile {
    KeybindingsFile {
        preset: Some(KeymapPreset::default()),
        ..Default::default()
    }
}

// =============================================================================
// State Files
// =============================================================================

/// A state file's metadata: what a frame compares to decide whether the file
/// needs reading at all.
///
/// The theme's layers keep their own stamps - they name a selection to
/// re-resolve rather than a document to read - and the rule itself lives in
/// [`pill_editor_core::state_watch`], where the two plain watchers share it.
type FileStamp = pill_editor_core::state_watch::FileStamp;

// =============================================================================
// Scene Presses and Drags
// =============================================================================

/// One gizmo drag in flight.
///
/// The press records where the drag started: the axis parameter, ring angle or
/// in-plane coordinates the cursor ray named, the transform it began from, and
/// the basis its handles were built in.
///
/// Every move then applies a delta to those recorded values, so nothing jumps on
/// the first pixel. The start pivot stays fixed for the displacement line, while
/// the current pivot follows the object.
#[derive(Clone, Debug)]
struct GizmoDrag {
    /// The scene view the drag belongs to: every move re-reads that view's
    /// ray.
    view_index: usize,
    /// The handle id the drag holds: its axis, or its plane's pair.
    handle_id: u32,
    /// What the handle addresses.
    handle_kind: HandleKind,
    /// The entity being dragged.
    entity: Entity,
    /// The transform at the press; every move is computed from it, so a
    /// snapped drag cannot accumulate rounding.
    original_transform: TransformComponent,
    /// The frame the handles were built in (the world axes, a tool's own
    /// frame, or the object's rotated ones): a drag follows these for its
    /// whole life.
    basis: [[f32; 3]; 3],
    /// The axis parameter (translate, scale), ring angle (rotate) or distance
    /// across the view (scaling every axis) at the press; unused by a plane
    /// drag.
    start_measurement: f32,
    /// The in-plane coordinates at the press; `None` for a single axis.
    start_plane: Option<(f32, f32)>,
    /// The gizmo's world pivot when the drag began: the displacement line's
    /// fixed end.
    start_pivot: [f32; 3],
    /// The pivot now, so the line's other end follows every move.
    current_pivot: [f32; 3],
    /// How long the handles were at the press, in world units: the scale
    /// drag's reference and the guides' dash length.
    reference_handle_length: f32,
    /// The value written on the previous move, for the end log.
    last_drag_value: Option<[f32; 4]>,
    /// What the last move did, as the label beside the gizmo shows it.
    readout: Option<gizmo::DragReadout>,
    /// The transform field the last move wrote and the values it wrote there:
    /// the release turns these into one recorded step.
    last_written_field_and_values: Option<(&'static str, Vec<f32>)>,
    /// Whether the drag moves the entity's transform or a tool's elements.
    subject: DragSubject,
}

/// What a gizmo drag edits: the entity's own transform, or the elements the
/// active tool reports for it.
///
/// A drag over an element selection moves those elements, and the tool writes
/// them back; with no tool that writes elements, the same press moves the
/// entity.
#[derive(Clone, Debug)]
enum DragSubject {
    /// The entity's transform component.
    Entity,
    /// The active tool's elements of the selection.
    Elements {
        /// The kind the dragged elements belong to.
        kind: String,
        /// Every dragged element with the transform it had at the press, in
        /// the tool's own order.
        press: Vec<(u64, tools::ElementTransform)>,
        /// The moves the latest pointer position produced, when one wrote.
        moves: Option<Vec<tools::ElementMove>>,
    },
}

/// The pick a scene press asked, named by the request id its answer will
/// carry.
struct PressPick {
    /// The pick request the answer is matched by.
    request_id: u64,
}

/// The tool mode a handle's drag edits: a plane square translates, and the
/// cube at the origin scales.
fn gizmo_drag_mode(kind: HandleKind) -> GizmoMode {
    match kind {
        HandleKind::Axis { mode, .. } => mode,
        HandleKind::Plane { .. } => GizmoMode::Translate,
        HandleKind::AllAxesScale => GizmoMode::Scale,
    }
}

/// The name the drag logs give the axis a handle drags: `all` for a handle
/// that has no axis of its own.
fn find_dragged_axis_name(kind: HandleKind) -> &'static str {
    kind.axis().map_or("all", |(_, axis)| gizmo_axis_name(axis))
}

/// The display name of a plane handle, as the axis pair it spans.
fn gizmo_plane_name(first_axis: usize, second_axis: usize) -> &'static str {
    match (first_axis, second_axis) {
        (0, 1) => "xy",
        (0, 2) => "xz",
        _ => "yz",
    }
}

/// Draw the drag guides: the axis constraint line through a single-axis
/// handle's axis and, for a translation drag, the dotted line from the press's
/// pivot to the current one.
///
/// They are plain debug lines, not gizmo geometry, so they carry no handle id:
/// a pick never names them and they cannot be grabbed. They are marked as the
/// editor's own drawing, which keeps them off a game surface, where the viewport
/// shows the project's frame rather than the editor's drag. The axis guide uses
/// the handle's own colour; the displacement line stays neutral so it never
/// reads as a fourth axis. Both are dimmed where geometry hides them, so a drag
/// behind an object still reads.
fn draw_gizmo_guides(
    debug_draw: &mut DebugDraw,
    kind: HandleKind,
    basis: [[f32; 3]; 3],
    start_pivot: [f32; 3],
    current_pivot: [f32; 3],
    reference_handle_length: f32,
) {
    let style = |color: [f32; 4]| DebugStyle {
        color,
        depth: pill_renderer_api::DebugDepth::Dimmed {
            hidden: Default::default(),
        },
        editor_only: true,
        ..DebugStyle::default()
    };
    if let Some((_, axis)) = kind.axis() {
        let span = reference_handle_length * GIZMO_GUIDE_SPAN_HANDLE_LENGTHS;
        let (guide_start, guide_end) = gizmo::build_axis_guide(current_pivot, basis[axis], span);
        let mut color = gizmo::AXIS_COLORS[axis];
        color[3] = 0.9;
        debug_draw.line(guide_start, guide_end, style(color));
    }
    if gizmo_drag_mode(kind) == GizmoMode::Translate {
        let dash = reference_handle_length * GIZMO_DASH_FRACTION;
        for (from, to) in gizmo::build_dotted_segments(start_pivot, current_pivot, dash) {
            debug_draw.line(from, to, style([0.92, 0.92, 0.92, 0.85]));
        }
    }
}

// =============================================================================
// Asset Helpers
// =============================================================================

/// The guid a settings reference holds, in either spelling: the value itself
/// when the document writes a bare guid, or the object form's `guid`.
fn reference_guid(reference_value: Option<&serde_json::Value>) -> Option<String> {
    match reference_value? {
        serde_json::Value::String(guid) => Some(guid.clone()),
        other => other
            .get("guid")
            .and_then(|guid| guid.as_str())
            .map(str::to_owned),
    }
}

/// The store's own assets that no file in the project backs - a rendering chain's
/// built-in passes, the renderer's default material - in the form the pickers
/// offer them.
///
/// An asset the listing already holds is left out, because the file names that
/// same asset and two rows for one asset would be two ways to pick one thing.
fn engine_asset_rows(
    world: &pill_engine_core::World,
    listing: &[AssetListing],
) -> Vec<pill_editor_core::editor_state::EngineAsset> {
    let Some(registry) = world
        .get_resource::<pill_engine_core::ImportRegistry>()
        .cloned()
    else {
        return Vec::new();
    };
    let Some(asset_manager) = world.get_resource::<pill_engine_core::AssetManager>() else {
        return Vec::new();
    };
    registry
        .loaded_assets(asset_manager)
        .into_iter()
        .filter(|(_kind, guid, name)| {
            let guid = guid.map(|guid| guid.to_string());
            !listing_shows_asset(listing, guid.as_deref(), name)
        })
        .map(
            |(kind, guid, name)| pill_editor_core::editor_state::EngineAsset {
                type_name: kind,
                name,
                guid: guid.map(|guid| guid.to_string()),
            },
        )
        .collect()
}

/// The Project Settings tab's rows. Each row is one declared setting, with the
/// value every source holds.
///
/// The declarations come from the host (`host`, `engine`, `editor`) and from
/// the engine's registry, which every module with a settings surface registers
/// in. The values come from three places: the two settings documents the host
/// read, the process environment, and the resolved values the run applies. A
/// row is built even for an entry the run has not loaded, because its
/// declared default is still worth showing. That is why the tab lists a module
/// the project disables too, marked by its `enabled` row.
fn capture_project_settings(host: &pill_development_host::DevHost) -> ProjectSettingsView {
    let Some(project_directory) = host.project_directory() else {
        return ProjectSettingsView::default();
    };
    let Some(project_settings) = host.project_settings() else {
        return ProjectSettingsView {
            project_directory: Some(project_directory.display().to_string()),
            refusal: Some("the project's settings are not readable".to_string()),
            ..ProjectSettingsView::default()
        };
    };
    let mut schemas: Vec<pill_engine_core::ModuleSettingsSchema> =
        pill_development_host::declared_settings_schemas().to_vec();
    for schema in host.engine().module_settings_schemas() {
        // A module registers its surface once per generation; a reload leaves
        // one entry, but the same name arriving twice must not double its rows.
        if schemas.iter().all(|known| known.module != schema.module) {
            schemas.push(schema);
        }
    }
    let resolved_settings = project_settings.resolved();
    let mut project_setting_rows = Vec::new();
    for schema in &schemas {
        for spec in schema.settings {
            let setting_path = spec.path();
            let module_name = schema.module;
            let resolved_value = resolved_settings.value(module_name, setting_path.as_str());
            let project_text = project_settings
                .project_document()
                .value_at(module_name, setting_path.as_str())
                .map(pill_editor_core::project_settings::describe_value);
            let local_text = project_settings
                .local_document()
                .value_at(module_name, setting_path.as_str())
                .map(pill_editor_core::project_settings::describe_value);
            let environment_variable = spec.environment_variable(module_name);
            let environment = std::env::var(environment_variable.as_str())
                .ok()
                .map(|variable_value| format!("{environment_variable}={variable_value}"));
            project_setting_rows.push(pill_editor_core::project_settings::ProjectSettingRow {
                entry_name: module_name.to_string(),
                group: spec.group.to_string(),
                path: setting_path.clone(),
                full_path: spec.full_path(module_name),
                description: spec.description.to_string(),
                kind: spec.kind(),
                minimum: spec.minimum,
                maximum: spec.maximum,
                timing: spec.timing,
                default_text: pill_editor_core::project_settings::describe_value(
                    &spec.default.value(),
                ),
                project_text,
                local_text,
                environment_override: environment,
                effective_text: pill_editor_core::project_settings::describe_value(
                    &resolved_value
                        .map(|resolved| resolved.value.clone())
                        .unwrap_or_else(|| spec.default.value()),
                ),
                embedded_device_only: spec.embedded_device_only,
                provenance: match resolved_value.map(|resolved| resolved.source.clone()) {
                    Some(pill_engine_core::SettingSource::Project) => SettingProvenance::Project,
                    Some(pill_engine_core::SettingSource::Local) => SettingProvenance::Local,
                    Some(pill_engine_core::SettingSource::Environment) => {
                        SettingProvenance::Environment
                    }
                    // The resolver reports an embedded device config's and a build target's own
                    // values by name; the tab shows which embedded device or target set
                    // the value in effect.
                    Some(pill_engine_core::SettingSource::EmbeddedDevice(name)) => {
                        SettingProvenance::EmbeddedDevice(name.clone())
                    }
                    Some(pill_engine_core::SettingSource::Target(name)) => {
                        SettingProvenance::Target(name.clone())
                    }
                    Some(pill_engine_core::SettingSource::Default) | None => {
                        SettingProvenance::Default
                    }
                },
            });
        }
    }
    ProjectSettingsView {
        project_directory: Some(project_directory.display().to_string()),
        layers: pill_editor_core::project_settings::offered_layers(
            project_settings.project_overrides(),
            project_settings.local_overrides(),
        ),
        embedded_device_config_names:
            pill_editor_core::project_settings::list_embedded_device_config_names(
                host.workspace_root(),
            ),
        rows: project_setting_rows,
        refusal: None,
    }
}

/// Whether the listing already shows the store asset `asset_name` carries.
///
/// One asset is one row: a guid the file declares, or the path the store holds
/// it under. A code-built asset has neither and keeps its own row.
fn listing_shows_asset(
    listing: &[AssetListing],
    asset_guid: Option<&str>,
    asset_name: &str,
) -> bool {
    if let Some(guid) = asset_guid {
        return listing.iter().any(|row| row.guid.as_deref() == Some(guid));
    }
    listing
        .iter()
        .any(|row| row.path == asset_name || row.path.ends_with(&format!("/{asset_name}")))
}

// =============================================================================
// File Manager
// =============================================================================

/// Ask the platform's file manager to show `target`: Windows and macOS select
/// the file beside its siblings, and the FreeDesktop helper opens the folder
/// that holds it.
///
/// A spawn the OS refuses is not worth failing a frame over: the caller has
/// already logged what it asked for, and no window is in a state to report it.
fn open_in_file_manager(target_path: &std::path::Path) {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        let native_target_path = to_native_path(target_path);
        let mut command = std::process::Command::new("explorer");
        if target_path.is_dir() {
            command.arg(&native_target_path);
        } else {
            // Explorer parses `/select,<path>` itself and wants the path quoted,
            // not the whole token. A token quoted whole is rejected, and
            // Explorer falls back to the default folder. A raw argument is the
            // only way to put exactly that text on the command line, because
            // Rust would otherwise quote the token as one word.
            command.raw_arg(format!("/select,\"{}\"", native_target_path.display()));
        }
        let _ = command.spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open")
            .arg("-R")
            .arg(target_path)
            .spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        // The FreeDesktop helper takes a folder: a file's parent is what a
        // select-in-place request shows on a desktop without `-R`.
        let parent_directory = target_path.parent().unwrap_or(target_path);
        let _ = std::process::Command::new("xdg-open")
            .arg(parent_directory)
            .spawn();
    }
}

/// Returns the full path of `file_path` as text another program accepts: from
/// the drive or root, with the platform's own separators, and without the
/// `\\?\` prefix Windows gives a canonical path.
fn format_absolute_path(file_path: &std::path::Path) -> String {
    let absolute_path = std::path::absolute(file_path).unwrap_or_else(|_| file_path.to_path_buf());
    let path_text = absolute_path.display().to_string();
    match path_text.strip_prefix(r"\\?\") {
        Some(plain_path) if !plain_path.starts_with("UNC") => plain_path.to_owned(),
        _ => path_text,
    }
}

/// Rebuilds `target_path` from its components, so its text carries the
/// platform's own separators.
///
/// A reveal target is joined from a `/`-separated relative path, and
/// `Path::display` prints the string the path was built from. On Windows the
/// same path can therefore read `res/materials/cube.material`, which
/// Explorer's `/select,` rejects before opening the user's Documents folder
/// instead.
///
/// Only the Windows reveal path and its test build the string, so the helper
/// is compiled there and under `test`.
#[cfg(any(windows, test))]
fn to_native_path(target_path: &std::path::Path) -> std::path::PathBuf {
    target_path.components().collect()
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// A press of V, the last event of a paste chord.
    const PASTE_KEY_PRESS: InputEvent = InputEvent::Key {
        key: KeyCode::KeyV,
        state: ButtonState::Pressed,
    };

    /// Ctrl held alone.
    const CONTROL_HELD: EngineModifiers = EngineModifiers {
        shift: false,
        control: true,
        alt: false,
        super_key: false,
    };

    #[test]
    fn only_ctrl_v_is_a_paste_chord() {
        let nothing_held = EngineModifiers::default();
        assert!(!has_paste_chord(nothing_held, &[PASTE_KEY_PRESS]));
        assert!(has_paste_chord(CONTROL_HELD, &[PASTE_KEY_PRESS]));
        // Ctrl pressed or released inside the frame counts from its place in
        // the list.
        let control_pressed = InputEvent::ModifiersChanged {
            modifiers: CONTROL_HELD,
        };
        let control_released = InputEvent::ModifiersChanged {
            modifiers: nothing_held,
        };
        assert!(has_paste_chord(
            nothing_held,
            &[control_pressed, PASTE_KEY_PRESS, control_released.clone()]
        ));
        assert!(!has_paste_chord(
            CONTROL_HELD,
            &[control_released, PASTE_KEY_PRESS]
        ));
    }

    #[test]
    fn a_focused_field_keeps_typing_and_editing_keys_only() {
        let nothing_held = EngineModifiers::default();
        assert!(is_text_field_chord(KeyCode::KeyW, nothing_held));
        assert!(is_text_field_chord(KeyCode::Delete, nothing_held));
        assert!(is_text_field_chord(KeyCode::KeyZ, CONTROL_HELD));
        assert!(!is_text_field_chord(KeyCode::KeyS, CONTROL_HELD));
        assert!(!is_text_field_chord(KeyCode::KeyP, CONTROL_HELD));
        assert!(!is_text_field_chord(KeyCode::F10, nothing_held));
    }

    /// A reveal's path reaches the file manager with the platform's own
    /// separators: Explorer's `/select,` refuses a `/` and opens the user's
    /// Documents folder instead.
    #[test]
    fn a_reveal_path_is_rebuilt_from_its_components() {
        let target = std::path::Path::new("res").join("materials/unlit.material");
        let native = to_native_path(&target);
        assert_eq!(
            native.components().count(),
            target.components().count(),
            "every segment survives"
        );
        #[cfg(target_os = "windows")]
        assert!(
            !native.to_string_lossy().contains('/'),
            "a `/` makes Explorer fall back to Documents: {native:?}"
        );
    }

    #[test]
    #[cfg(target_os = "windows")]
    fn a_copied_absolute_path_is_the_plain_windows_path() {
        for file_path in [
            r"C:\game\modules/../res/models/cube.obj",
            r"\\?\C:\game\res\models\cube.obj",
        ] {
            assert_eq!(
                format_absolute_path(std::path::Path::new(file_path)),
                r"C:\game\res\models\cube.obj"
            );
        }
    }

    /// A bare program name takes the `PATHEXT` match in the first `PATH`
    /// directory that holds one: `code.cmd`, the command-line shim, wins over
    /// `code.exe` in a later directory - the layout VS Code installs.
    #[test]
    fn a_bare_program_resolves_to_the_shim_before_the_application() {
        let root = std::env::temp_dir().join(format!("pill_editor_program_{}", std::process::id()));
        let shim_directory = root.join("bin");
        let application_directory = root.join("app");
        std::fs::create_dir_all(&shim_directory).expect("the shim directory creates");
        std::fs::create_dir_all(&application_directory).expect("the application directory creates");
        std::fs::write(shim_directory.join("code.cmd"), "shim").expect("the shim writes");
        std::fs::write(application_directory.join("code.exe"), "app").expect("the app writes");
        let path_variable = std::env::join_paths([&shim_directory, &application_directory])
            .expect("the test directories join into a PATH");
        let resolved_program_path = find_program_on_path("code", &path_variable, ".exe;.cmd");
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(
            resolved_program_path,
            Some(shim_directory.join("code.cmd")),
            "the shim in the first PATH directory is what cmd would run"
        );
    }

    /// A program that names a path or carries an extension is the person's own
    /// and stays untouched.
    #[test]
    fn a_program_with_a_path_or_extension_is_left_as_it_is() {
        assert_eq!(resolve_editor_program("code.cmd"), "code.cmd");
        assert_eq!(resolve_editor_program("/usr/bin/code"), "/usr/bin/code");
        assert_eq!(
            resolve_editor_program("C:\\Tools\\code.exe"),
            "C:\\Tools\\code.exe"
        );
    }

    /// A recorded `file!()` path is joined to the workspace root the shell was
    /// built from; a path that is already absolute stays as it is.
    #[test]
    fn a_source_file_path_is_absolute_against_the_workspace_root() {
        let relative_file = resolve_source_file_path("editor/pill_editor_shell/src/shell.rs");
        assert!(relative_file.is_absolute(), "{relative_file:?}");
        assert!(
            relative_file.ends_with("editor/pill_editor_shell/src/shell.rs"),
            "{relative_file:?}"
        );
        let absolute_file = std::env::temp_dir().join("shell.rs");
        assert_eq!(
            resolve_source_file_path(&absolute_file.to_string_lossy()),
            absolute_file,
            "an absolute path is handed on unchanged"
        );
    }

    /// A store asset a listing row already backs is not offered again: the
    /// renderer's default material is the case that matters, because the file
    /// that ships it and the name the store holds it under differ.
    #[test]
    fn a_listing_row_stands_for_the_store_asset_it_backs() {
        let row = |path: &str, guid: Option<&str>| AssetListing {
            root: String::new(),
            path: path.to_string(),
            read_only: false,
            kind: AssetKind::parse("Material"),
            standalone: false,
            has_meta: guid.is_some(),
            guid: guid.map(str::to_string),
            guid_owner: None,
        };
        let listing = [
            row("materials/pill.pbr.material", None),
            row("materials/unlit.material", Some("6a1e")),
            row("shaders/pbr_fragment.hlsl", Some("7b2f")),
        ];

        assert!(
            listing_shows_asset(&listing, None, "materials/pill.pbr.material"),
            "the store's own path is the same row"
        );
        assert!(
            listing_shows_asset(&listing, Some("6a1e"), "anything"),
            "a guid the file declares is the row, whatever the store names it"
        );
        assert!(
            !listing_shows_asset(&listing, None, "pill.pbr.opaque"),
            "a pass built in code has no file, so its row stays"
        );
        assert!(
            !listing_shows_asset(&listing, Some("ffff"), "pill.pbr.sky"),
            "a guid no file declares leaves the store's row alone"
        );
    }

    /// The focus rule: a key or click from the game's window is the game's,
    /// and one from any editor window is the shell's alone.
    #[test]
    fn only_the_game_window_feeds_the_game() {
        assert_eq!(route_event(true, false), EventRoute::Game);
        assert_eq!(route_event(false, false), EventRoute::Shell);
    }

    /// The game input release command is the executable's own action, so the
    /// key reaches the runner rather than falling through to a module.
    #[test]
    fn the_release_command_maps_to_its_action() {
        assert_eq!(
            command_action("editor.game_input_release"),
            Some(CommandAction::GameInputRelease)
        );
    }

    /// The clipboard chords run the Edit menu's own actions.
    #[test]
    fn the_clipboard_commands_map_to_their_actions() {
        for (command_id, clipboard_action) in [
            ("editor.copy", ClipboardAction::Copy),
            ("editor.cut", ClipboardAction::Cut),
            ("editor.paste", ClipboardAction::Paste),
        ] {
            assert_eq!(
                command_action(command_id),
                Some(CommandAction::Clipboard(clipboard_action))
            );
        }
    }

    /// A still RMB press stays a click, and the pointer must travel past the
    /// click distance before the flight starts.
    #[test]
    fn a_flight_starts_only_after_enough_pointer_travel() {
        assert!(!has_flight_started(
            (10.0, 10.0),
            (12.0, 10.0),
            compute_flight_start_distance_pixels(1.0)
        ));
        assert!(has_flight_started(
            (10.0, 10.0),
            (10.0 + compute_flight_start_distance_pixels(1.0), 10.0),
            compute_flight_start_distance_pixels(1.0)
        ));
        assert!(
            compute_flight_start_distance_pixels(2.0) > compute_flight_start_distance_pixels(1.0)
        );
    }

    /// A pointer over the shell's own drawing belongs to the shell even when
    /// the game's window reported it: the shell draws its dialog over that
    /// window, and the window underneath would otherwise take the press.
    #[test]
    fn a_pointer_over_the_ui_outranks_the_window_it_came_through() {
        assert_eq!(route_event(true, true), EventRoute::Shell);
        assert_eq!(route_event(false, true), EventRoute::Shell);
    }

    /// A left press the shell takes holds the pointer until a left release
    /// from any window: a splitter drag that ends over the game view still
    /// ends. A press the game takes, and other buttons, start no hold.
    #[test]
    fn the_shell_holds_its_left_press_until_the_release() {
        let left_press = InputEvent::MouseButton {
            button: MouseButton::Left,
            state: ButtonState::Pressed,
        };
        let left_release = InputEvent::MouseButton {
            button: MouseButton::Left,
            state: ButtonState::Released,
        };
        let right_press = InputEvent::MouseButton {
            button: MouseButton::Right,
            state: ButtonState::Pressed,
        };
        let cursor_move = InputEvent::CursorMoved {
            position: pill_core::math::Vector2f::new(10.0, 20.0),
        };
        assert!(track_shell_left_button(
            false,
            &left_press,
            EventRoute::Shell
        ));
        assert!(!track_shell_left_button(
            false,
            &left_press,
            EventRoute::Game
        ));
        assert!(track_shell_left_button(
            true,
            &cursor_move,
            EventRoute::Shell
        ));
        assert!(track_shell_left_button(
            true,
            &right_press,
            EventRoute::Shell
        ));
        assert!(!track_shell_left_button(
            false,
            &right_press,
            EventRoute::Shell
        ));
        assert!(!track_shell_left_button(
            true,
            &left_release,
            EventRoute::Shell
        ));
        assert!(!track_shell_left_button(
            true,
            &left_release,
            EventRoute::Game
        ));
    }

    /// Only the pointer's own events can be claimed by the UI; a key keeps the
    /// focus rule, so a chord meant for the game is never taken by a dialog the
    /// pointer happens to rest on.
    #[test]
    fn only_pointer_events_can_be_claimed_by_the_ui() {
        let moved = InputEvent::CursorMoved {
            position: pill_core::math::Vector2f::new(10.0, 20.0),
        };
        let pressed = InputEvent::MouseButton {
            button: MouseButton::Left,
            state: ButtonState::Pressed,
        };
        let key = InputEvent::Key {
            key: KeyCode::Escape,
            state: ButtonState::Pressed,
        };
        assert!(is_pointer_event(&moved));
        assert!(is_pointer_event(&pressed));
        assert!(is_pointer_event(&InputEvent::CursorLeft));
        assert!(
            !is_pointer_event(&key),
            "a key belongs to the focused window, not the pointer"
        );
    }

    /// A rectangle inside the window scales with the display and ends up where
    /// the shell drew it.
    #[test]
    fn a_view_rect_scales_with_the_display() {
        let view_rect = ShellRect {
            x: 100.0,
            y: 50.0,
            width: 300.0,
            height: 200.0,
        };
        assert_eq!(
            scale_view_rect_to_client_pixels(view_rect, 1.0, (1280, 800)),
            (100, 50, 300, 200)
        );
        assert_eq!(
            scale_view_rect_to_client_pixels(view_rect, 2.0, (2560, 1600)),
            (200, 100, 600, 400)
        );
        // A fractional scale rounds each edge rather than truncating it.
        assert_eq!(
            scale_view_rect_to_client_pixels(view_rect, 1.5, (1920, 1200)),
            (150, 75, 450, 300)
        );
    }

    /// A viewport that overhangs the window's edge is clipped to what the
    /// window has, and never collapses to zero.
    #[test]
    fn a_view_rect_is_clipped_to_the_window() {
        let overhanging_view_rect = ShellRect {
            x: 1200.0,
            y: 780.0,
            width: 400.0,
            height: 300.0,
        };
        assert_eq!(
            scale_view_rect_to_client_pixels(overhanging_view_rect, 1.0, (1280, 800)),
            (1200, 780, 80, 20)
        );
        // A rectangle entirely past the edge keeps one pixel of each side
        // instead of asking for a zero-sized child window.
        let past_edge_view_rect = ShellRect {
            x: 5000.0,
            y: 5000.0,
            width: 10.0,
            height: 10.0,
        };
        assert_eq!(
            scale_view_rect_to_client_pixels(past_edge_view_rect, 1.0, (1280, 800)),
            (1279, 799, 1, 1)
        );
        // A sub-pixel rectangle still reserves one pixel.
        let sub_pixel_view_rect = ShellRect {
            x: 4.0,
            y: 4.0,
            width: 0.1,
            height: 0.1,
        };
        assert_eq!(
            scale_view_rect_to_client_pixels(sub_pixel_view_rect, 1.0, (1280, 800)),
            (4, 4, 1, 1)
        );
    }

    /// A view grows its full margin where no viewport is beside it, and only
    /// half the gap towards a viewport that is, so two views side by side
    /// never paint over each other.
    #[test]
    fn a_view_rect_grows_only_halfway_towards_a_neighbouring_viewport() {
        let left_view = ShellRect {
            x: 0.0,
            y: 40.0,
            width: 400.0,
            height: 300.0,
        };
        let right_view = ShellRect {
            x: 404.0,
            y: 40.0,
            width: 400.0,
            height: 300.0,
        };
        let viewport_rects = [left_view, right_view];
        let grown_left = grow_view_rect(left_view, 16.0, &viewport_rects);
        assert_eq!(grown_left.x, -16.0, "the free left side takes the margin");
        assert_eq!(grown_left.y, 24.0, "the free top side takes the margin");
        assert_eq!(
            grown_left.height, 332.0,
            "the free bottom side takes the margin"
        );
        assert_eq!(
            grown_left.x + grown_left.width,
            402.0,
            "the right side stops halfway across the gap"
        );
        let grown_right = grow_view_rect(right_view, 16.0, &viewport_rects);
        assert_eq!(
            grown_right.x, 402.0,
            "the left side stops halfway across the gap"
        );
        assert_eq!(grown_right.x + grown_right.width, 820.0);
        // A view alone keeps the whole margin on every side.
        let grown_alone = grow_view_rect(left_view, 16.0, &[left_view]);
        assert_eq!(
            grown_alone,
            ShellRect {
                x: -16.0,
                y: 24.0,
                width: 432.0,
                height: 332.0,
            }
        );
        // A view far away is not a neighbour.
        let far_view = ShellRect {
            x: 900.0,
            ..right_view
        };
        assert_eq!(
            grow_view_rect(left_view, 16.0, &[left_view, far_view]),
            grown_alone
        );
    }

    /// A view stacked under another grows halfway across the gap between them,
    /// the same rule as side by side.
    #[test]
    fn a_view_rect_grows_only_halfway_towards_a_viewport_below() {
        let top_view = ShellRect {
            x: 0.0,
            y: 0.0,
            width: 400.0,
            height: 200.0,
        };
        let bottom_view = ShellRect {
            x: 0.0,
            y: 230.0,
            width: 400.0,
            height: 200.0,
        };
        let grown_top = grow_view_rect(top_view, 16.0, &[top_view, bottom_view]);
        assert_eq!(
            grown_top.y + grown_top.height,
            216.0,
            "a 30 point gap is wider than the margin"
        );
        let close_bottom = ShellRect {
            y: 210.0,
            ..bottom_view
        };
        let grown_top_beside_close = grow_view_rect(top_view, 16.0, &[top_view, close_bottom]);
        assert_eq!(
            grown_top_beside_close.y + grown_top_beside_close.height,
            205.0,
            "a 10 point gap is split"
        );
    }

    /// A press in the margin the composition overlay grows a viewport window
    /// by belongs to the shell's chrome - the tab bar or a splitter - so it
    /// must not reach the scene. A press inside the body does, at every
    /// display scale, and a scripted point in the same main-window pixels
    /// resolves the same way.
    #[test]
    fn a_press_in_the_grown_margin_is_ui() {
        let viewport_body = ShellRect {
            x: 116.0,
            y: 66.0,
            width: 300.0,
            height: 200.0,
        };
        // The window's origin is the body's corner less the 16-point margin.
        let grown_origin = (100.0_f32, 50.0_f32);
        for scale in [1.0_f32, 1.25, 1.5, 2.0] {
            let origin = (grown_origin.0 * scale, grown_origin.1 * scale);
            // 8 points into the margin, beside and above the body's corner.
            let in_margin = (origin.0 + 8.0 * scale, origin.1 + 8.0 * scale);
            assert!(
                is_shell_ui_point(in_margin, scale, Some(viewport_body), &[]),
                "a press in the margin at scale {scale} is the UI's"
            );
            assert_eq!(
                (!is_shell_ui_point(in_margin, scale, Some(viewport_body), &[])).then_some(0),
                None,
                "a scripted point in the margin at scale {scale} is not in the view"
            );
            // 24 points in: past the margin, inside the body.
            let in_body = (origin.0 + 24.0 * scale, origin.1 + 24.0 * scale);
            assert!(
                !is_shell_ui_point(in_body, scale, Some(viewport_body), &[]),
                "a press in the body at scale {scale} is the scene's"
            );
            assert_eq!(
                (!is_shell_ui_point(in_body, scale, Some(viewport_body), &[])).then_some(0),
                Some(0),
                "a scripted point in the body at scale {scale} is in the view"
            );
            // Above the body but horizontally inside it: still the tab bar.
            let in_tab_bar = (origin.0 + 160.0 * scale, origin.1 + 8.0 * scale);
            assert!(
                is_shell_ui_point(in_tab_bar, scale, Some(viewport_body), &[]),
                "a press in the tab bar at scale {scale} is the UI's"
            );
        }
    }

    /// A pointer event in the margin the composition overlay grows the game
    /// window by belongs to the shell's chrome - the tab bar or a splitter - so
    /// it must not reach the game. A pointer inside the body does, at every
    /// display scale, and while the game holds the input the margin is the
    /// game's like the rest of its window.
    #[test]
    fn a_game_pointer_in_the_grown_margin_is_ui() {
        let game_body = ShellRect {
            x: 116.0,
            y: 66.0,
            width: 300.0,
            height: 200.0,
        };
        for scale in [1.0_f32, 1.25, 1.5, 2.0] {
            // 8 points into the margin, beside and above the body's corner.
            let in_margin = (108.0 * scale, 58.0 * scale);
            assert!(
                is_game_pointer_over_ui(in_margin, scale, Some(game_body), false, &[]),
                "a pointer in the margin at scale {scale} is the shell's"
            );
            // 8 points inside the body's corner.
            let in_body = (124.0 * scale, 74.0 * scale);
            assert!(
                !is_game_pointer_over_ui(in_body, scale, Some(game_body), false, &[]),
                "a pointer in the body at scale {scale} is the game's"
            );
            // Above the body but horizontally inside it: the tab bar.
            let in_tab_bar = (160.0 * scale, 58.0 * scale);
            assert!(
                is_game_pointer_over_ui(in_tab_bar, scale, Some(game_body), false, &[]),
                "a pointer in the tab bar at scale {scale} is the shell's"
            );
            assert!(
                !is_game_pointer_over_ui(in_margin, scale, Some(game_body), true, &[]),
                "while captured the margin at scale {scale} is the game's"
            );
            let chip = ShellRect {
                x: 150.0,
                y: 100.0,
                width: 40.0,
                height: 20.0,
            };
            let on_chip = (160.0 * scale, 110.0 * scale);
            assert!(
                is_game_pointer_over_ui(on_chip, scale, Some(game_body), false, &[chip]),
                "a chip over the body at scale {scale} is the shell's"
            );
            assert!(
                !is_game_pointer_over_ui(on_chip, scale, Some(game_body), true, &[chip]),
                "while captured even a chip at scale {scale} is the game's"
            );
        }
        assert!(
            !is_game_pointer_over_ui((108.0, 58.0), 1.0, None, false, &[]),
            "a detached game window has no grown margin"
        );
    }

    /// The change detector compares the two captures field by field, so an
    /// empty answer means "nothing to draw". The tiers a frame feeds itself are
    /// not part of the comparison.
    #[test]
    fn a_snapshot_only_demands_a_frame_when_a_drawn_field_moved() {
        let snapshot = EditorSnapshot::default();
        assert_eq!(snapshot.changed_fields(&snapshot), "");

        // The frame index is this frame's, so two captures a frame apart are
        // the same data.
        let revision_snapshot = EditorSnapshot {
            frame_index: 42,
            ..Default::default()
        };
        assert_eq!(snapshot.changed_fields(&revision_snapshot), "");

        // The two tiers a frame itself fills are bounded-latency data: its own
        // log lines reach the console, and treating them as a reason to draw
        // would make every frame owe the next one.
        let console_snapshot = EditorSnapshot {
            console: pill_editor_core::console::ConsoleView {
                search_text: "render".to_string(),
                visible_line_count: 3,
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(snapshot.changed_fields(&console_snapshot), "");

        // A field a tab draws does demand one, and is named.
        let paused = EditorSnapshot {
            paused: true,
            ..Default::default()
        };
        assert_eq!(snapshot.changed_fields(&paused), "paused");
        let titled = EditorSnapshot {
            scene_title: "level.scene*".to_string(),
            ..Default::default()
        };
        assert_eq!(snapshot.changed_fields(&titled), "scene");
    }

    /// A badge's style follows the pointer: a hover brightens the idle mark, a
    /// press darkens it without changing its colour, and the selection's
    /// colour answers whatever the pointer does.
    #[test]
    fn a_badge_style_follows_the_pointer() {
        let entity = Entity::from_raw(7, 0);
        let other_entity = Entity::from_raw(9, 0);
        let idle = build_badge_style(&BadgeState::default(), entity, false);
        let hovered = build_badge_style(
            &BadgeState {
                hot_badge: Some(entity),
                ..Default::default()
            },
            entity,
            false,
        );
        let hovered_elsewhere = build_badge_style(
            &BadgeState {
                hot_badge: Some(other_entity),
                ..Default::default()
            },
            entity,
            false,
        );
        let pressed = build_badge_style(
            &BadgeState {
                hot_badge: Some(entity),
                pressed_badge: Some(entity),
            },
            entity,
            false,
        );
        assert_eq!(
            hovered_elsewhere, idle,
            "a badge the pointer is not over keeps its idle style"
        );
        assert_eq!(
            idle.0,
            pill_editor_core::style::to_linear_color(pill_editor_core::style::text())
        );
        assert!(
            pressed.1 < idle.1 && idle.1 < hovered.1,
            "a hover brightens the mark and a press darkens it: {} {} {}",
            idle.1,
            hovered.1,
            pressed.1
        );
        assert_eq!(
            hovered.0,
            pill_editor_core::style::to_linear_color(pill_editor_core::style::text_strong())
        );
        assert_eq!(pressed.0, idle.0, "a press keeps the mark's own grey");

        // The selection outranks both, so a selected mark never changes colour
        // under the pointer.
        let selected = build_badge_style(&BadgeState::default(), entity, true);
        let selected_pressed = build_badge_style(
            &BadgeState {
                hot_badge: Some(entity),
                pressed_badge: Some(entity),
            },
            entity,
            true,
        );
        assert_eq!(selected, selected_pressed, "the selected style wins");
        assert_eq!(selected.0, pill_renderer_api::editor::SELECTION_COLOR);

        // A cleared hover returns the mark to the idle style.
        assert_eq!(
            build_badge_style(&BadgeState::default(), entity, false),
            idle
        );
    }

    /// A state file is read when its metadata moves, and not before - the
    /// editor setting and keybinding watchers run every drawn frame.
    #[test]
    fn a_state_file_stamp_follows_the_file() {
        let path =
            std::env::temp_dir().join(format!("pill_state_stamp_{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        assert_eq!(
            FileStamp::from_path(&path),
            FileStamp::default(),
            "a missing file stamps as the default"
        );

        std::fs::write(&path, "{}").expect("write");
        let first_stamp = FileStamp::from_path(&path);
        assert_ne!(first_stamp, FileStamp::default());
        assert_eq!(
            FileStamp::from_path(&path),
            first_stamp,
            "an untouched file keeps its stamp"
        );

        // A rewrite that changes the length moves the stamp. A same-length one
        // inside a single timestamp tick does not - the filesystem reports the
        // same metadata - which is why the watchers also re-read every
        // `STATE_FILE_POLL_FRAME_COUNT` frames instead of trusting the stamp alone.
        std::fs::write(&path, "[ ]").expect("write");
        assert_ne!(FileStamp::from_path(&path), first_stamp);
        let _ = std::fs::remove_file(&path);
    }
}
