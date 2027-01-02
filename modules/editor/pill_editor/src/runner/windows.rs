//! The editor's windows: surfaces, child windows, popouts and presentation.
//!
//! # Responsibilities
//!
//! - Create and place each scene view's child window and the game view's, and
//!   keep every renderer surface bound to the window that shows it.
//! - Create and close the popped-out tab windows, and present each tab's frame
//!   in its own window.
//! - Present one editor frame through the overlay, drawing the fallback UI
//!   while no shell module is loaded.
//!
//! # Design
//!
//! A view's window and its renderer surface are handled together, because a
//! surface only draws into the window it is bound to.
//!
//! Drawing the UI is best effort. An overlay above the scene is the normal
//! posture: a composition visual on Windows, and a floating window on Linux
//! and the BSDs. The window's own surface is the fallback, and macOS always
//! draws there. On Windows, creating the composition overlay is retried every
//! 120 frames instead of giving up on it.

// Current crate
use super::*;

impl EditorWindow {
    /// Client origin on screen on macOS, which positions child windows in
    /// screen coordinates; zero elsewhere.
    fn child_screen_offset(&self) -> (i32, i32) {
        #[cfg(target_os = "macos")]
        {
            self.window
                .inner_position()
                .map_or((0, 0), |origin| (origin.x, origin.y))
        }
        #[cfg(not(target_os = "macos"))]
        {
            (0, 0)
        }
    }

    /// Keeps the floating overlay window over the editor's client area.
    ///
    /// The overlay is a window of its own, so nothing moves it with the editor
    /// window: it is placed at the client origin and sized to the client area
    /// whenever either changes, and it is shown only while the editor is
    /// focused. An unmanaged window is stacked above every other window, so
    /// leaving it up while the editor is in the background would paint the UI
    /// over whatever the person switched to.
    ///
    /// Every other posture draws into a window the editor already owns, and
    /// this does nothing there.
    pub(super) fn sync_floating_overlay(&mut self) {
        let Some(window) = self
            .overlay
            .as_ref()
            .and_then(OverlaySurface::floating_window)
            .cloned()
        else {
            return;
        };
        // Step 1: the client area's screen origin. A window manager that has
        // not placed the editor yet reports no inner position, and those
        // frames return here without moving the overlay.
        let Some(origin) = self.window.inner_position().ok() else {
            return;
        };
        // Step 2: move and resize only when something changed, so a still
        // frame costs nothing beyond reading the origin and the size.
        let placement = (origin.x, origin.y, self.size.0, self.size.1);
        if self.overlay_placement != Some(placement) {
            window.set_outer_position(PhysicalPosition::new(origin.x, origin.y));
            let _ = window
                .request_inner_size(PhysicalSize::new(placement.2.max(1), placement.3.max(1)));
            self.overlay_placement = Some(placement);
        }
        // Step 3: hide it with the editor. `set_visible(true)` also raises an
        // X11 window, so it comes back above the scene viewports every time.
        window.set_visible(self.focused);
    }

    /// Handles a resize of the main window, in physical pixels.
    ///
    /// The new size is only recorded here. [`Self::apply_window_size`] gives it
    /// to the surfaces on the frame that draws at it, so a burst of size events
    /// costs one reconfiguration and the frame that follows places the scene
    /// views from the shell's own rectangles.
    pub(super) fn resize_main_window(&mut self, width: u32, height: u32) {
        self.size = (width.max(1), height.max(1));
    }

    /// Applies the size the window reported to the surfaces that follow it.
    ///
    /// The primary surface lives on the game view's window when one exists, so
    /// only the fallback posture sizes the primary from the main window. The
    /// overlay is a surface of its own and always follows the main window; its
    /// own `resize` ignores a size it already carries.
    ///
    /// While the window still wears the system frame, the frame is laid out at
    /// the size the content has once that frame is gone. The surfaces keep
    /// their size while the editor settles behind the splash, because resizing
    /// the overlay would clear the splash off it.
    pub(super) fn apply_window_size(&mut self) {
        if self.has_system_frame {
            let (_, visible_size) = system_frame::measure_visible_rectangle(&self.window);
            self.size = (visible_size.width.max(1), visible_size.height.max(1));
        }
        let size = self.size;
        if self.is_settling_behind_splash() || self.applied_size == Some(size) {
            return;
        }
        self.applied_size = Some(size);
        if self.game_surface.is_none() {
            self.host.resize_surface(SurfaceId::PRIMARY, size.0, size.1);
        }
        if let Some(overlay) = &mut self.overlay {
            overlay.resize(&self.device, size);
        }
    }

    /// Remembers where the window is, for the next run to open it there.
    ///
    /// A maximized window keeps the rectangle it had before, which it returns
    /// to. A minimized or full-screen one changes nothing, because it reports
    /// no rectangle a person chose.
    pub(super) fn record_window_placement(&mut self) {
        // Measured before the state is read, so a window that is maximized in
        // between does not pass its full-screen rectangle off as the normal one.
        let (visible_position, visible_size) =
            system_frame::measure_visible_rectangle(&self.window);
        if self.window.is_minimized() == Some(true) || self.window.fullscreen().is_some() {
            return;
        }
        if system_frame::read_is_maximized(&self.window) {
            self.window_placement.is_maximized = true;
            return;
        }
        self.window_placement =
            WindowPlacement::new(visible_position.map(Into::into), visible_size.into());
    }

    /// Saves where the window is, for the next run to open it there.
    pub(super) fn save_window_placement(&mut self) {
        self.record_window_placement();
        let mut window_placement = self.window_placement;
        if window_placement.is_maximized {
            if let Some(monitor) = self.window.current_monitor() {
                window_placement =
                    window_placement.move_to_display(read_display_rectangle(&monitor));
            }
        }
        pill_editor_core::layout::save_window_placement(&window_placement);
        debug!(
            target: telemetry_target::EDITOR,
            width = window_placement.size.0,
            height = window_placement.size.1,
            maximized = window_placement.is_maximized,
            "window placement saved"
        );
    }

    /// Whether this frame runs behind the splash instead of being presented.
    ///
    /// Only the composition overlay allows it: it covers the scene and game
    /// windows, so the splash stays in front while they are placed and filled.
    pub(super) fn is_settling_behind_splash(&self) -> bool {
        self.settling_frame_count > 0 && self.overlay_is_composition()
    }

    /// Starts a resize the pointer drives, for the band the shell reported.
    ///
    /// The drag anchors on the point the button went down at, not on where the
    /// pointer has already moved to: the shell reports a band's drag only once
    /// the pointer has travelled, and the window must follow from the press.
    /// The whole window rectangle is taken as its client area, because the
    /// main window has no system frame.
    pub(super) fn begin_resize_drag(&mut self, edge: WindowEdge) {
        if self.resize_drag.is_some() {
            return;
        }
        let Some(press) = self.press_pointer else {
            return;
        };
        let Ok(position) = self.window.outer_position() else {
            return;
        };
        let size = self.window.outer_size();
        let pointer = (
            position.x + press.x.round() as i32,
            position.y + press.y.round() as i32,
        );
        let rect = pill_editor_core::window_resize::WindowRect {
            x: position.x,
            y: position.y,
            width: size.width,
            height: size.height,
        };
        self.resize_drag = Some(pill_editor_core::window_resize::ResizeDrag::new(
            edge,
            rect,
            pointer,
            scaled_minimum_window_size(self.scale_factor),
        ));
        debug!(
            target: telemetry_target::EDITOR,
            edge = edge.wire_name(),
            "window resize drag started"
        );
    }

    /// Moves the window with the pointer while a border-band drag is held.
    ///
    /// The pointer arrives in the client area's pixels, so the screen point is
    /// rebuilt from the window's own origin every frame. A drag on the west or
    /// north edge moves that origin, so a point kept from the previous frame
    /// would make the dragged edge drift away from the pointer. A drag whose
    /// button is no longer held ends here, because the release can arrive
    /// between two frames.
    pub(super) fn step_resize_drag(&mut self) {
        if self.resize_drag.is_none() {
            return;
        }
        if !self.left_button_down {
            self.end_resize_drag("released");
            return;
        }
        let Some(drag) = self.resize_drag else {
            return;
        };
        let Some(cursor) = self.shell_cursor else {
            return;
        };
        let Ok(position) = self.window.outer_position() else {
            return;
        };
        let pointer = (
            position.x + cursor.x.round() as i32,
            position.y + cursor.y.round() as i32,
        );
        let target = drag.compute_rect_at(pointer);
        // Step 1: the position, for the edges that move the window. It goes
        // first, so the size request below applies to the moved window.
        if position.x != target.x || position.y != target.y {
            self.window
                .set_outer_position(PhysicalPosition::new(target.x, target.y));
        }
        // Step 2: the size. Asking for the size the window already has would
        // only wake it for a change that is not one.
        let current = self.window.outer_size();
        if current.width != target.width || current.height != target.height {
            let _ = self
                .window
                .request_inner_size(PhysicalSize::new(target.width, target.height));
        }
    }

    /// Ends the resize drag in flight, if there is one.
    pub(super) fn end_resize_drag(&mut self, reason: &str) {
        let Some(drag) = self.resize_drag.take() else {
            return;
        };
        let size = self.window.inner_size();
        debug!(
            target: telemetry_target::EDITOR,
            edge = drag.edge().wire_name(),
            reason,
            width = size.width,
            height = size.height,
            "window resize drag ended"
        );
    }

    /// Records where the left button went down, and whether it is still held.
    ///
    /// A border-band resize anchors on the press point. The shell reports the
    /// band's drag only once the pointer has travelled past its own drag
    /// threshold, so the window has to follow from where the button went down,
    /// not from where the pointer already is.
    pub(super) fn track_left_button(&mut self, button_state: ButtonState) {
        match button_state {
            ButtonState::Pressed => {
                self.left_button_down = true;
                self.press_pointer = self.shell_cursor;
            }
            ButtonState::Released => {
                self.left_button_down = false;
                self.press_pointer = None;
            }
        }
    }

    /// Returns one scene view's client-area origin in physical pixels: a
    /// docked view's position in the main window's client coordinates, or a
    /// popped-out view's position on screen.
    ///
    /// A resize never moves the window, so the origin stays valid even after
    /// the layout clears the placement cache. A drag across a separator
    /// therefore never makes the pointer jump.
    pub(super) fn view_origin(&self, view_index: usize) -> (f32, f32) {
        match &self.views[view_index] {
            Some(scene) => (scene.window.origin.0 as f32, scene.window.origin.1 as f32),
            None => (0.0, 0.0),
        }
    }

    /// Handles a resize of one scene view's window.
    ///
    /// The view's surface reconfigures with the window; without that, the
    /// scene would be drawn at the old size inside the tab. The placement cache
    /// is cleared, so the next layout pass re-applies the dock's rectangle.
    pub(super) fn resize_scene(&mut self, view_index: usize, width: u32, height: u32) {
        let Some(scene) = &mut self.views[view_index] else {
            return;
        };
        scene.window.placed_rect = None;
        let (width, height) = (width.max(1), height.max(1));
        self.host.resize_surface(scene.surface_id, width, height);
        debug!(
            target: telemetry_target::EDITOR,
            width,
            height,
            view = view_index,
            "scene surface resized"
        );
    }

    /// Handles a resize of the game window.
    ///
    /// The primary surface reconfigures with its window, as the scene view
    /// surfaces do; without that, the project would be drawn at the old size
    /// inside the Game tab. The placement cache is cleared, so the next layout
    /// pass re-applies the dock's rectangle.
    pub(super) fn resize_game(&mut self, width: u32, height: u32) {
        let Some(game) = &mut self.game_surface else {
            return;
        };
        game.placed_rect = None;
        let (width, height) = (width.max(1), height.max(1));
        self.host.resize_surface(SurfaceId::PRIMARY, width, height);
        debug!(
            target: telemetry_target::EDITOR,
            width,
            height,
            "game surface resized"
        );
    }

    /// Returns the game window's client-area origin, in physical pixels: the
    /// point a pointer event from the game window is offset by into the main
    /// window's client coordinates.
    pub(super) fn game_origin(&self) -> (f32, f32) {
        match &self.game_surface {
            Some(game) => (game.origin.0 as f32, game.origin.1 as f32),
            None => (0.0, 0.0),
        }
    }

    /// Opens the scene views the dock reports that this editor does not hold
    /// yet.
    ///
    /// The shell reports one slot per view index the dock carries, so a view
    /// the person just added is the list's last slot. Each new view gets its
    /// own window, surface and camera here, the same three the startup views
    /// get, and starts hidden: the placement that follows this frame shows it.
    pub(super) fn ensure_scene_views(
        &mut self,
        dock_view_count: usize,
        event_loop: &ActiveEventLoop,
    ) {
        let wanted_view_count = dock_view_count.min(pill_editor_core::boundary::SCENE_VIEWS_MAX);
        while self.views.len() < wanted_view_count {
            let view_index = self.views.len();
            self.cameras.push(SmoothedCamera::default());
            self.camera_snaps.push(None);
            self.camera_dirty.push(true);
            self.scene_cursor.push(None);
            let opened_scene = SceneView::open(event_loop, &self.window, view_index);
            if let Some(mut scene) = opened_scene {
                scene.attach(
                    &mut self.host,
                    self.cameras[view_index].displayed(),
                    self.viewport_settings.fov,
                );
                debug!(
                    target: telemetry_target::EDITOR,
                    view = view_index,
                    surface = scene.surface_id.0,
                    "scene view opened"
                );
                self.views.push(Some(scene));
            } else {
                // A view whose window could not be created still gets its
                // slots: the dock keeps its tab, and that tab shows only the
                // UI's chips.
                self.views.push(None);
            }
        }
    }

    /// Places the first scene view at the dock's default layout's center
    /// inside the client area.
    ///
    /// This is the fallback posture's placement, used while no shell module is
    /// loaded: nothing reports the dock's rectangles then, and the scene has to
    /// show somewhere behind the safe-mode panel. A loaded shell always reports
    /// them, and those rectangles are the only other placement this editor
    /// makes, so a view is never put at a guessed rectangle and then moved on
    /// the next frame; that would make a resize look like the view jumping.
    /// The other views stay hidden until their tabs show.
    fn place_default_view(&mut self) {
        let screen_offset = self.child_screen_offset();
        let Some(Some(scene)) = self.views.first_mut() else {
            return;
        };
        let (width, height) = (self.size.0 as i32, self.size.1 as i32);
        let margin = (SCENE_DEFAULT_MARGIN_POINTS * self.scale_factor as f64) as i32;
        let side = (width as f64 * SIDE_COLUMN_FRACTION as f64) as i32;
        let top = (SCENE_DEFAULT_TOP_MARGIN_POINTS * self.scale_factor as f64) as i32 + margin;
        let bottom = (height as f64 * BOTTOM_ROW_FRACTION as f64) as i32;
        let left = side + margin;
        let width = (width - 2 * side - 2 * margin).max(1) as u32;
        let height = (height - top - bottom - margin).max(1) as u32;
        // Logged when it moves, not per frame: the fallback posture places the
        // view on every frame it draws.
        if scene.window.placed_rect != Some((left, top, width, height)) {
            debug!(
                target: telemetry_target::EDITOR,
                x = left,
                y = top,
                width,
                height,
                "scene view placed at the default rectangle"
            );
        }
        scene
            .window
            .place(left, top, width, height, false, screen_offset);
    }

    /// Gives a popped-out scene view its top-level window and places it at the
    /// pop-out's screen position.
    ///
    /// The first call replaces the view's child window with a top-level one,
    /// because a child window can never reach another monitor. Later calls
    /// only follow the pop-out as it moves.
    pub(super) fn pop_view_window(
        &mut self,
        event_loop: &ActiveEventLoop,
        view_index: usize,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
    ) {
        let needs_window = self
            .views
            .get(view_index)
            .and_then(|scene| scene.as_ref())
            .is_some_and(|scene| !scene.popped);
        if needs_window {
            let title = format!("Pill Editor Scene {} (popped out)", view_index + 1);
            match SurfaceWindow::open_top_level(event_loop, &title) {
                Ok(window) => {
                    let host = &mut self.host;
                    let camera = *self.cameras[view_index].displayed();
                    if let Some(Some(scene)) = self.views.get_mut(view_index) {
                        scene.rebind_window(
                            host,
                            window,
                            true,
                            &camera,
                            self.viewport_settings.fov,
                        );
                    }
                }
                Err(error) => {
                    warn!(
                        target: telemetry_target::EDITOR,
                        view = view_index,
                        error = %error,
                        "popped-out scene window refused"
                    );
                    return;
                }
            }
        }
        if let Some(Some(scene)) = self.views.get_mut(view_index) {
            scene.window.place(x, y, width, height, true, (0, 0));
        }
    }

    /// Gives a scene view its child window back when its tab returns to the
    /// dock.
    ///
    /// A view the platform forced onto a detached window is left alone: that
    /// window is the view's dock window, not a pop-out's.
    pub(super) fn ensure_view_docked(&mut self, event_loop: &ActiveEventLoop, view_index: usize) {
        let popped = self
            .views
            .get(view_index)
            .and_then(|scene| scene.as_ref())
            .is_some_and(|scene| scene.popped);
        if !popped {
            return;
        }
        let title = format!("Pill Editor Scene {}", view_index + 1);
        match SurfaceWindow::open(event_loop, &self.window, &title, "scene") {
            Ok(window) => {
                let host = &mut self.host;
                let camera = *self.cameras[view_index].displayed();
                if let Some(Some(scene)) = self.views.get_mut(view_index) {
                    scene.rebind_window(host, window, false, &camera, self.viewport_settings.fov);
                }
            }
            Err(error) => warn!(
                target: telemetry_target::EDITOR,
                view = view_index,
                error = %error,
                "scene view redock refused"
            ),
        }
    }

    /// Places one scene view at the dock's scene rectangle, converted from
    /// logical points to the client area's physical pixels.
    pub(super) fn place_view_rect(
        &mut self,
        view_index: usize,
        rect: ShellRect,
        viewport_rects: &[ShellRect],
    ) {
        let (x, y, width, height) = self.view_rect_pixels(rect, viewport_rects);
        let screen_offset = self.child_screen_offset();
        let Some(scene) = &mut self.views[view_index] else {
            return;
        };
        scene.body_rect = Some(rect);
        scene
            .window
            .place(x, y, width, height, false, screen_offset);
    }

    /// Places the game window at the dock's game rectangle, converted from
    /// logical points to the client area's physical pixels.
    pub(super) fn place_game_rect(&mut self, rect: ShellRect, viewport_rects: &[ShellRect]) {
        let (x, y, width, height) = self.view_rect_pixels(rect, viewport_rects);
        let screen_offset = self.child_screen_offset();
        self.game_body_rect = Some(rect);
        let Some(game) = &mut self.game_surface else {
            return;
        };
        game.place(x, y, width, height, false, screen_offset);
    }

    /// Converts a dock rectangle from logical points to the client area's
    /// physical pixels, clamped inside the client area.
    ///
    /// The dock's rectangle can overshoot the window while a split is being
    /// dragged.
    ///
    /// A view's window is grown by [`COMPOSITION_VIEW_OVERSHOOT_POINTS`] only
    /// while the composition overlay draws the UI above it. In the
    /// window-surface posture the view window is above the UI, so a grown
    /// window hides the tab bar and the edge of the panel next to it - the view
    /// looks too large and slightly out of place. A side that borders another
    /// viewport in `viewport_rects` grows only halfway across the gap
    /// (`grow_view_rect`), so two views side by side never paint over each
    /// other.
    pub(super) fn view_rect_pixels(
        &self,
        rect: ShellRect,
        viewport_rects: &[ShellRect],
    ) -> (i32, i32, u32, u32) {
        let rect = if self.overlay_is_composition() {
            grow_view_rect(
                rect,
                COMPOSITION_VIEW_OVERSHOOT_POINTS as f32,
                viewport_rects,
            )
        } else {
            rect
        };
        scale_view_rect_to_client_pixels(rect, self.scale_factor, self.size)
    }

    /// Whether the overlay in use is the composition visual.
    ///
    /// The composition visual is drawn over the whole window, above the scene
    /// and game windows. The window surface is the main window itself, which a
    /// child window covers.
    pub(super) fn overlay_is_composition(&self) -> bool {
        matches!(
            self.overlay.as_ref().map(OverlaySurface::mode),
            Some(OverlayMode::Composition)
        )
    }

    /// Hides one scene view's window because its tab is not shown this pass:
    /// another tab of its group is active, or the tab was closed.
    pub(super) fn hide_view(&mut self, view_index: usize) {
        if let Some(scene) = &mut self.views[view_index] {
            scene.window.hide();
        }
    }

    /// Hides the game window because its tab is not shown this pass, so no
    /// child window can paint over the tab that is.
    pub(super) fn hide_game(&mut self) {
        if let Some(game) = &mut self.game_surface {
            game.hide();
        }
    }

    /// Routes one scene window's event.
    ///
    /// A press over the shell's own UI (an overlay chip, or the margin the
    /// composition overlay grows the window by) belongs to the shell. Any
    /// other press activates the viewport, then starts camera navigation on
    /// its chord or presses the scene: a gizmo drag, an element click, a
    /// marquee or a pick. A move routes to [`Self::scene_pointer_moved`], and
    /// a release ends whatever it started.
    ///
    /// The viewport that owns an interaction keeps it: winit reports a drag's
    /// moves to the window whose press started it, even when the pointer
    /// leaves that window. A gizmo drag or a navigation that crosses a
    /// viewport's edge therefore carries on, and no other viewport takes the
    /// pointer mid-drag.
    pub(super) fn scene_window_event(&mut self, view_index: usize, event: &WindowEvent) {
        match event {
            WindowEvent::CursorMoved { position, .. } => {
                self.scene_pointer_moved(view_index, (position.x as f32, position.y as f32));
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let pressed = *state == winit::event::ElementState::Pressed;
                let button = match button {
                    winit::event::MouseButton::Left => CameraButton::Left,
                    winit::event::MouseButton::Middle => CameraButton::Middle,
                    winit::event::MouseButton::Right => CameraButton::Right,
                    _ => return,
                };
                if !pressed {
                    if button == CameraButton::Left {
                        self.release_scene(view_index);
                    }
                    if self
                        .camera_drag
                        .as_ref()
                        .is_some_and(|drag| drag.view_index == view_index)
                    {
                        self.end_camera_navigation();
                    }
                    if button == CameraButton::Right
                        && self
                            .camera_flight
                            .as_ref()
                            .is_some_and(|flight| flight.view_index == view_index)
                    {
                        self.finish_flight();
                    }
                    return;
                }
                // A press over the shell's own UI belongs to the shell: one of
                // the overlay's chips, or the margin the composition overlay
                // grows the view's window by. It neither activates the viewport
                // nor reaches the scene.
                if self.scene_point_is_ui(view_index) {
                    return;
                }
                self.activate_view(view_index);
                let Some(point) = self.scene_cursor[view_index] else {
                    return;
                };
                if let Some(navigation) = self.navigation_for(button) {
                    self.begin_camera_navigation(view_index, navigation, point);
                    return;
                }
                if button == CameraButton::Left {
                    self.press_scene(view_index, point.0, point.1);
                } else if button == CameraButton::Right {
                    self.begin_flight_press(view_index, point);
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let lines = match delta {
                    winit::event::MouseScrollDelta::LineDelta(_, lines) => *lines,
                    winit::event::MouseScrollDelta::PixelDelta(position) => {
                        position.y as f32 / 40.0
                    }
                };
                if lines == 0.0 {
                    return;
                }
                // While RMB is held the wheel tunes the free-fly speed. Without
                // it, the wheel zooms the viewport it arrived over; it does not
                // make that viewport active, because only a click does.
                if !self.change_flight_speed(view_index, lines) {
                    self.zoom_camera(view_index, lines);
                }
            }
            _ => {}
        }
    }

    /// Routes one pointer move to the scene's own handlers, wherever it came
    /// from: a real window event or the scripted channel's drag. A navigation,
    /// a gizmo drag or a marquee in flight takes the move; otherwise the hover
    /// follows the pointer.
    ///
    /// The gesture's owner keeps the pointer: winit reports a drag's moves to
    /// the window whose press started it, and the scripted channel drives the
    /// same methods, so a drag that crosses the viewport's edge carries on.
    pub(super) fn scene_pointer_moved(&mut self, view_index: usize, point: (f32, f32)) {
        self.scene_cursor[view_index] = Some(point);
        if self.update_flight_pointer(view_index, point) {
            return;
        }
        if let Some(drag) = &self.camera_drag {
            if drag.view_index == view_index {
                self.update_camera_navigation(point);
                return;
            }
        }
        if let Some(drag) = &self.gizmo_drag {
            if drag.view_index == view_index {
                self.update_gizmo_drag(point.0, point.1);
            }
            return;
        }
        if self
            .marquee
            .as_ref()
            .is_some_and(|drag| drag.view_index == view_index)
        {
            self.update_marquee(view_index, point);
            return;
        }
        self.update_hover(view_index, point);
    }

    /// Makes `view_index` the active viewport: the one that camera navigation,
    /// the gizmo's handle length and the scripted viewport commands address.
    ///
    /// Only a press inside a scene view reaches here, so a click on the
    /// editor's own UI never activates a viewport.
    pub(super) fn activate_view(&mut self, view_index: usize) {
        if self.active_view_index == view_index {
            return;
        }
        self.active_view_index = view_index;
        debug!(
            target: telemetry_target::EDITOR,
            view = view_index,
            "active viewport"
        );
    }

    /// Reconciles the popped-out windows with the shell's frames and paints
    /// them.
    ///
    /// The shell reports one frame per popped-out tab, so those frames are the
    /// windows. A tab that appears gets a window, a tab that disappears has its
    /// window closed, and every other frame is painted into its own window
    /// through its own renderer. The pass itself already ran in the shell, so
    /// nothing here reads egui's context.
    pub(super) fn present_popouts(
        &mut self,
        event_loop: &ActiveEventLoop,
        frames: &mut [pill_editor_core::boundary::PopoutFrame],
    ) {
        for frame in frames.iter() {
            if self.popouts.contains_key(&frame.panel_name) {
                continue;
            }
            self.open_popout(event_loop, &frame.panel_name, &frame.title);
        }
        // A tab that redocked (or was closed) loses its window.
        let live_panels: Vec<String> = frames
            .iter()
            .map(|frame| frame.panel_name.clone())
            .collect();
        let stale_panels: Vec<String> = self
            .popouts
            .keys()
            .filter(|tab| !live_panels.contains(tab))
            .cloned()
            .collect();
        for tab in stale_panels {
            if self.popouts.remove(&tab).is_some() {
                debug!(
                    target: telemetry_target::EDITOR,
                    panel = tab.as_str(),
                    "popout closed"
                );
            }
        }
        for frame in frames.iter() {
            let Some(popout) = self.popouts.get(&frame.panel_name) else {
                continue;
            };
            // A popped-out Scene tab reports its viewport in the pop-out's own
            // coordinates. The view's window follows it onto that window's
            // screen position, which is what lets it cross monitors.
            if frame.frame.scene_rects.iter().all(|rect| rect.is_none()) {
                continue;
            }
            let scale_factor = popout.window.scale_factor() as f32;
            let origin = popout
                .window
                .inner_position()
                .unwrap_or(PhysicalPosition::new(0, 0));
            let placements: Vec<(usize, i32, i32, u32, u32)> = frame
                .frame
                .scene_rects
                .iter()
                .enumerate()
                .filter_map(|(view, rect)| {
                    let rect = (*rect)?;
                    Some((
                        view,
                        origin.x + (rect.x * scale_factor) as i32,
                        origin.y + (rect.y * scale_factor) as i32,
                        (rect.width * scale_factor).max(1.0) as u32,
                        (rect.height * scale_factor).max(1.0) as u32,
                    ))
                })
                .collect();
            for (view, x, y, width, height) in placements {
                self.pop_view_window(event_loop, view, x, y, width, height);
            }
        }
        for frame in frames.iter_mut() {
            let Some(popout) = self.popouts.get_mut(&frame.panel_name) else {
                continue;
            };
            let textures = std::mem::take(&mut frame.frame.textures_delta);
            match popout.surface.render(
                &self.device,
                &self.queue,
                &mut popout.renderer,
                &frame.frame.meshes,
                textures,
                frame.frame.pixels_per_point,
            ) {
                Ok(has_drawn) => {
                    // The suite's only signal that the window is live. It is
                    // logged once, so a broken painter shows up as a missing
                    // line instead of a window that was never painted.
                    if has_drawn && !popout.presented {
                        popout.presented = true;
                        debug!(
                            target: telemetry_target::EDITOR,
                            panel = frame.panel_name.as_str(),
                            "popout presented"
                        );
                    }
                }
                Err(error) => warn!(
                    target: telemetry_target::EDITOR,
                    panel = frame.panel_name.as_str(),
                    error = %error,
                    "popout frame failed"
                ),
            }
        }
    }

    /// Opens one popped-out tab's window, a plain top-level window with its own
    /// swapchain and its own egui renderer.
    pub(super) fn open_popout(
        &mut self,
        event_loop: &ActiveEventLoop,
        panel_name: &str,
        title: &str,
    ) {
        let window_attributes = Window::default_attributes()
            .with_title(title)
            // A scripted run's pop-out opens inactive, like the main window:
            // the suite reads it through the channel, and the person at the
            // machine keeps the focus.
            .with_active(!test_channel::scripted_channel_is_open())
            .with_inner_size(LogicalSize::new(
                POPOUT_INITIAL_SIZE.0,
                POPOUT_INITIAL_SIZE.1,
            ));
        let window = match event_loop.create_window(window_attributes) {
            Ok(window) => window,
            Err(error) => {
                warn!(
                    target: telemetry_target::EDITOR,
                    panel = panel_name,
                    error = %error,
                    "popout window refused"
                );
                return;
            }
        };
        let window = Arc::new(window);
        let size = window.inner_size();
        let surface = match OverlaySurface::new_window_surface(
            &self.instance,
            &self.adapter,
            &self.device,
            Arc::clone(&window),
            EDITOR_FORMAT,
            (size.width.max(1), size.height.max(1)),
        ) {
            Ok(surface) => surface,
            Err(error) => {
                warn!(
                    target: telemetry_target::EDITOR,
                    panel = panel_name,
                    error = %error,
                    "popout surface refused"
                );
                return;
            }
        };
        let renderer = egui_wgpu::Renderer::new(
            &self.device,
            EDITOR_FORMAT,
            egui_wgpu::RendererOptions::default(),
        );
        debug!(
            target: telemetry_target::EDITOR,
            panel = panel_name,
            width = size.width,
            height = size.height,
            "popout opened"
        );
        self.popouts.insert(
            panel_name.to_string(),
            PopoutWindow {
                window,
                surface,
                renderer,
                presented: false,
            },
        );
    }

    /// Refreshes each popped-out window's input record with its geometry, its
    /// focus and this frame's rate. The record's events were appended earlier,
    /// as the window reported them.
    pub(super) fn publish_popout_geometry(&mut self) {
        if self.popouts.is_empty() {
            return;
        }
        let popout_geometries: Vec<(String, f32, f32, f32, bool)> = self
            .popouts
            .iter()
            .map(|(tab, popout)| {
                let scale_factor = popout.window.scale_factor() as f32;
                let size = popout.window.inner_size();
                (
                    tab.clone(),
                    size.width as f32 / scale_factor.max(0.01),
                    size.height as f32 / scale_factor.max(0.01),
                    scale_factor,
                    popout.window.has_focus(),
                )
            })
            .collect();
        let elapsed_seconds = self.started_at.elapsed().as_secs_f64();
        let frames_per_second = self.fps;
        let frame_start_modifiers = self.frame_start_modifiers;
        let world = self.host.host_mut().engine_mut().world_mut();
        let Some(popout_inputs) = world.get_resource_mut::<EguiPopoutInputs>() else {
            return;
        };
        for (tab, width, height, scale_factor, focused) in popout_geometries {
            let record = popout_inputs.inputs_by_panel.entry(tab).or_default();
            record.window_size = pill_core::math::Vector2f::new(width.max(1.0), height.max(1.0));
            record.scale_factor = scale_factor;
            record.focused = focused;
            record.elapsed_seconds = elapsed_seconds;
            record.frames_per_second = frames_per_second;
            record.paste_text = read_paste_text(frame_start_modifiers, &record.input_events);
        }
    }

    /// Closes `panel_name`'s window and redocks its tab. Closing a window is a
    /// redock, so the tab is never lost that way.
    pub(super) fn close_popout(&mut self, panel_name: &str) {
        if self.popouts.remove(panel_name).is_none() {
            return;
        }
        // The tab comes back through the dock's own redock rule, matched by
        // wire name: a popout window is keyed by its tab's wire name, so this
        // side turns the name back into the tab.
        let world = self.host.host_mut().engine_mut().world_mut();
        if let Some(state) = world.get_resource_mut::<EditorShellState>() {
            if let Some(editor_panel) = EditorPanel::from_wire_name(panel_name) {
                state.dock.redock(editor_panel);
            }
        }
        debug!(
            target: telemetry_target::EDITOR,
            panel = panel_name,
            "popout closed"
        );
    }

    /// Appends one event to `panel_name`'s input record, and keeps the window's
    /// own cursor position alongside it.
    pub(super) fn popout_event(&mut self, panel_name: &str, event: InputEvent) {
        let cursor = match &event {
            InputEvent::CursorMoved { position } => Some(*position),
            InputEvent::CursorLeft => None,
            _ => None,
        };
        let world = self.host.host_mut().engine_mut().world_mut();
        let Some(popout_inputs) = world.get_resource_mut::<EguiPopoutInputs>() else {
            return;
        };
        let record = popout_inputs
            .inputs_by_panel
            .entry(panel_name.to_string())
            .or_default();
        match &event {
            InputEvent::CursorMoved { .. } => record.cursor_position = cursor,
            InputEvent::CursorLeft => record.cursor_position = None,
            _ => {}
        }
        record.input_events.push(event);
    }

    /// Clears every popped-out window's event list once the frame that read it
    /// has been presented, so no event is replayed into a second pass.
    pub(super) fn clear_popout_events(&mut self) {
        if self.popouts.is_empty() {
            return;
        }
        let world = self.host.host_mut().engine_mut().world_mut();
        if let Some(inputs) = world.get_resource_mut::<EguiPopoutInputs>() {
            for record in inputs.inputs_by_panel.values_mut() {
                record.input_events.clear();
            }
        }
    }

    /// Draws one editor frame: the shell's frame through the overlay, or the
    /// runner's own fallback UI while no shell module is loaded.
    ///
    /// With no overlay at all, only the popped-out windows are painted; the
    /// main window's frame is skipped, and creating the composition overlay is
    /// retried.
    pub(super) fn present_ui(&mut self, event_loop: &ActiveEventLoop) {
        // Step 0: the floating overlay follows the editor window, and the
        // frame about to be drawn is where it must already be.
        self.sync_floating_overlay();
        // Step 1: take the shell's frame, or build the runner's own minimal
        // one while no shell module is loaded. Only the shell reports the
        // dock's rectangles, so which one this is decides whether a scene view
        // may be placed at all.
        let (frame, dock_reported_rects) = {
            let world = self.host.host_mut().engine_mut().world_mut();
            match world.get_resource_mut::<EditorShellFrame>() {
                Some(resource) => (std::mem::take(&mut *resource), true),
                None => (self.fallback_frame(), false),
            }
        };
        let EditorShellFrame {
            meshes,
            textures_delta: textures,
            pixels_per_point,
            wants_pointer,
            wants_keyboard,
            text_field_focused,
            cursor_icon,
            clipboard_text,
            scene_rects,
            game_rect,
            overlay_regions,
            ime_allowed,
            ime_rect,
            drag_out,
            // The pass's asks are drained at the frame boundary (Step 7c), not
            // while the frame is presented.
            requests: _,
            // The menu bar's quit is drained at the frame boundary (Step 7c),
            // not while the frame is presented.
            quit_requested: _,
            // egui's repaint request: the redraw decision at the end of the
            // frame counts it as a reason to draw.
            repaint_after,
            // One frame per popped-out tab; each is painted into its own
            // window below.
            mut popout_frames,
            hot_badge,
            pressed_badge,
        } = frame;
        self.repaint_after = repaint_after;
        // The badge the pointer is over and the one it is pressing. The renderer
        // draws the marks before the shell's next pass runs, so these reach it
        // on the frame after they change - which is why a change here asks for
        // that frame rather than waiting for the next unrelated redraw.
        let badges_changed = self.hot_badge != hot_badge || self.pressed_badge != pressed_badge;
        self.hot_badge = hot_badge;
        self.pressed_badge = pressed_badge;
        if badges_changed {
            self.demand.scene_badge_changed = true;
        }
        // Each scene viewport follows its dock rectangle, so the views track
        // the layout while a splitter is dragged, and a viewport whose tab is
        // not shown hides its window. The list has one slot per view the dock
        // holds, so a view the person just added opens here, on the frame its
        // tab first drew. A view whose tab was closed keeps its window hidden
        // instead of losing it.
        //
        // Without a dock - the fallback UI of a shell that never loaded - no
        // rectangle is reported, and the first view keeps the default layout's
        // centre so the scene still shows behind the panel. That placement is
        // only for this posture: any other placement comes from the rectangle
        // the dock reported, so a view is never put at a guessed position and
        // then moved off it on the next frame.
        self.ensure_scene_views(scene_rects.len(), event_loop);
        // Every viewport shown this pass, so a window never grows over the
        // viewport beside it.
        let viewport_rects: Vec<ShellRect> = scene_rects
            .iter()
            .flatten()
            .copied()
            .chain(game_rect)
            .collect();
        if dock_reported_rects {
            for view_index in 0..self.views.len() {
                match scene_rects.get(view_index).copied().flatten() {
                    Some(rect) => {
                        // A view whose tab is back in the dock needs its child
                        // window again.
                        self.ensure_view_docked(event_loop, view_index);
                        self.place_view_rect(view_index, rect, &viewport_rects);
                    }
                    None => self.hide_view(view_index),
                }
            }
        } else {
            self.place_default_view();
        }
        // The game viewport follows its own rectangle the same way: the
        // primary surface's window sits where the Game tab's body is, and it
        // disappears while another tab of its group is active.
        match game_rect {
            Some(rect) => self.place_game_rect(rect, &viewport_rects),
            None => self.hide_game(),
        }
        // The chips the shell drew over the viewports, kept for scene click
        // routing: a click inside one belongs to the UI, not the scene.
        self.overlay_regions = overlay_regions;
        // The viewport rectangles are kept for the viewport state a callback
        // reads, which is published before the next frame's draw.
        self.scene_rects = scene_rects;
        // Step 2: log the change when egui starts or stops claiming the
        // pointer or the keyboard.
        if wants_pointer != self.claimed_pointer || wants_keyboard != self.claimed_keyboard {
            debug!(
                target: telemetry_target::EDITOR,
                pointer = wants_pointer,
                keyboard = wants_keyboard,
                "egui input claims changed"
            );
            self.claimed_pointer = wants_pointer;
            self.claimed_keyboard = wants_keyboard;
        }
        self.text_field_focused = text_field_focused
            || popout_frames
                .iter()
                .any(|popout_frame| popout_frame.frame.text_field_focused);
        self.apply_cursor_icon(cursor_icon);
        // An IME (input method editor) the shell asked for: the window takes
        // the candidate window, and the caret's rectangle places it. A text
        // field that loses focus turns it off again.
        self.apply_ime(ime_allowed, ime_rect);
        // A tile dragged past the window edge goes to the OS as a file drag
        // (an OLE drag). The drag's modal loop runs on the editor's thread
        // until the person drops or cancels it, so nothing else happens there
        // until then.
        if let Some(path) = drag_out {
            self.start_drag_out(&path, true);
        }
        if let Some(text) = clipboard_text {
            // egui's own copy (a text field's selection) goes through the
            // same clipboard writer the editor's structured copy uses.
            self.write_os_clipboard(&text, false);
        }
        // Step 2b: the popped-out windows - create the ones the shell reported
        // for the first time, close the ones it stopped reporting, and paint
        // each frame into its own window.
        self.present_popouts(event_loop, &mut popout_frames);
        // Step 3: draw through the overlay; retry a missing overlay rarely,
        // so a transient compositor failure recovers.
        if self.overlay.is_none() {
            self.retry_overlay();
        }
        let is_settling = self.is_settling_behind_splash();
        let Some(overlay) = &mut self.overlay else {
            return;
        };
        if is_settling {
            crate::overlay::apply_texture_changes(
                &self.device,
                &self.queue,
                &mut self.egui_renderer,
                textures,
            );
        } else if let Err(error) = overlay.render(
            &self.device,
            &self.queue,
            &mut self.egui_renderer,
            &meshes,
            textures,
            pixels_per_point,
        ) {
            warn!(
                target: telemetry_target::EDITOR,
                error = %error,
                "overlay frame failed"
            );
        }
        // The popped-out windows' events have been through their passes, so
        // the next frame starts with none.
        self.clear_popout_events();
    }

    /// Builds the safe-mode panel's frame, used while no shell module is
    /// loaded: the build errors that stopped it, each with its `file:line`,
    /// and a Retry button that asks the host to rebuild the module. The scene
    /// keeps rendering behind the panel, because the editor's own frame is
    /// untouched.
    pub(super) fn fallback_frame(&mut self) -> EditorShellFrame {
        // The fallback uses the same theme the shell does, so a theme change
        // has to reach this posture too: the theme is applied again whenever
        // its generation moves.
        if self.fallback_theme_generation != self.theme_generation {
            self.fallback_theme_generation = self.theme_generation;
            pill_editor_core::style::apply_theme(
                &self.fallback_context,
                &self.theme,
                &self.theme_layers,
                self.theme_generation,
                &self.theme_fonts,
            );
        }
        if !self.reported_fallback {
            self.reported_fallback = true;
            debug!(
                target: telemetry_target::EDITOR,
                module = SHELL_MODULE_NAME,
                problems = self.notices.problems.len(),
                "safe mode"
            );
        }
        let logical_width = self.size.0 as f32 / self.scale_factor;
        let logical_height = self.size.1 as f32 / self.scale_factor;
        let fallback_context = self.fallback_context.clone();
        // The shell module owns the world's `EditorShellInput`, so without it
        // nothing else takes the events the window collected for the UI.
        let fallback_input = EditorShellInput {
            window_size: pill_core::math::Vector2f::new(logical_width, logical_height),
            scale_factor: self.scale_factor,
            focused: self.focused,
            elapsed_seconds: self.started_at.elapsed().as_secs_f64(),
            input_events: std::mem::take(&mut self.shell_events),
            cursor_position: self.shell_cursor,
            ..Default::default()
        };
        let held_modifiers = fallback_context.input(|input| input.modifiers);
        let raw_input = pill_editor_core::input::build_raw_input(&fallback_input, held_modifiers);
        let mut retry_requested = false;
        let mut retry_button_rect = egui::Rect::NOTHING;
        let problems: Vec<(String, String, String)> = self
            .notices
            .problems
            .iter()
            .map(|row| {
                let source_location = match (&row.problem.file_path, row.problem.line) {
                    (Some(file), Some(line)) => format!("{file}:{line}"),
                    (Some(file), None) => file.clone(),
                    _ => "-".to_string(),
                };
                (
                    row.reporter_name.clone(),
                    source_location,
                    format!("{} {}", row.problem.severity.name(), row.problem.message),
                )
            })
            .collect();
        let egui_output = fallback_context.run_ui(raw_input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.heading("Pill Editor - safe mode");
                ui.label(format!(
                    "the shell module ({SHELL_MODULE_NAME}) is not loaded; the scene \
                     keeps rendering behind this panel"
                ));
                ui.separator();
                if problems.is_empty() {
                    ui.weak("no build error was reported");
                } else {
                    egui::ScrollArea::vertical()
                        .max_height(360.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            for (module, location, text) in &problems {
                                ui.label(egui::RichText::new(module).strong());
                                ui.label(
                                    egui::RichText::new(format!("  {location}  {text}"))
                                        .monospace(),
                                );
                            }
                        });
                }
                ui.separator();
                let retry_button = ui.add(egui::Button::new("Retry"));
                retry_button_rect = retry_button.rect;
                if pill_editor_core::tooltip::on_hover_text(
                    retry_button,
                    "rebuild and load the shell module",
                )
                .clicked()
                {
                    retry_requested = true;
                }
            });
        });
        // The button's place, so a scripted run can press it as a person does.
        if self.test_channel.is_some() && self.reported_retry_button_rect != Some(retry_button_rect)
        {
            self.reported_retry_button_rect = Some(retry_button_rect);
            debug!(
                target: telemetry_target::EDITOR,
                x = retry_button_rect.min.x,
                y = retry_button_rect.min.y,
                width = retry_button_rect.width(),
                height = retry_button_rect.height(),
                "safe mode retry button"
            );
        }
        if retry_requested {
            self.retry_shell_module();
        }
        build_shell_frame(&fallback_context, egui_output)
    }

    /// Tries to create the composition overlay again, at most once every 120
    /// frames.
    ///
    /// The window-surface posture is never retried: it is used when
    /// `editor.ui_overlay: false` asks for it or when the composition overlay
    /// is refused, and macOS always uses it. The composition overlay is the
    /// posture that failed, so it is the one worth another attempt - and it
    /// only exists where DirectComposition does, which is Windows.
    pub(super) fn retry_overlay(&mut self) {
        #[cfg(windows)]
        self.retry_composition_overlay();
    }

    /// One attempt at the composition overlay, on the retry schedule.
    #[cfg(windows)]
    fn retry_composition_overlay(&mut self) {
        if self.frame_index < self.overlay_retry_frame_index + 120 {
            return;
        }
        self.overlay_retry_frame_index = self.frame_index;
        match OverlaySurface::new_composition(
            &self.instance,
            &self.adapter,
            &self.device,
            Arc::clone(&self.window),
            EDITOR_FORMAT,
            self.size,
        ) {
            Ok(overlay) => {
                debug!(
                    target: telemetry_target::EDITOR,
                    "composition overlay created"
                );
                self.overlay = Some(overlay);
            }
            Err(error) => {
                warn!(
                    target: telemetry_target::EDITOR,
                    error = %error,
                    "composition overlay still unavailable"
                );
            }
        }
    }

    /// Asks the host to rebuild the shell module and logs the outcome.
    ///
    /// `retry_extension` runs the same load a first start would, or asks a
    /// loaded generation to rebuild as if its sources had been saved, so a fix
    /// made while the editor is in safe mode takes effect without a restart.
    pub(super) fn retry_shell_module(&mut self) {
        let retry_outcome = self.host.host_mut().retry_extension(SHELL_MODULE_NAME);
        match retry_outcome {
            Ok(()) => {
                debug!(
                    target: telemetry_target::EDITOR,
                    module = SHELL_MODULE_NAME,
                    "safe mode retry requested"
                );
                // The next frame looks the shell up again; a generation that
                // loaded in the meantime takes over without another step.
                self.reported_fallback = false;
            }
            Err(error) => warn!(
                target: telemetry_target::EDITOR,
                module = SHELL_MODULE_NAME,
                error = error.as_str(),
                "safe mode retry failed"
            ),
        }
    }

    /// Sets the cursor shape egui asked for, when it maps onto one of winit's
    /// shapes; any other icon leaves the cursor as it is.
    ///
    /// The resize shapes matter as much as the pointing hand: the dock asks
    /// for one over a splitter, and without it the wider grab area around the
    /// splitter is invisible to the person dragging it.
    pub(super) fn apply_cursor_icon(&mut self, icon: egui::CursorIcon) {
        if icon != self.last_cursor {
            debug!(
                target: telemetry_target::EDITOR,
                icon = format!("{icon:?}").as_str(),
                "cursor icon"
            );
            self.last_cursor = icon;
        }
        let shape = match icon {
            egui::CursorIcon::Default => winit::window::CursorIcon::Default,
            egui::CursorIcon::PointingHand => winit::window::CursorIcon::Pointer,
            egui::CursorIcon::Text => winit::window::CursorIcon::Text,
            egui::CursorIcon::Crosshair => winit::window::CursorIcon::Crosshair,
            egui::CursorIcon::Grab => winit::window::CursorIcon::Grab,
            egui::CursorIcon::Grabbing => winit::window::CursorIcon::Grabbing,
            egui::CursorIcon::ResizeHorizontal => winit::window::CursorIcon::EwResize,
            egui::CursorIcon::ResizeVertical => winit::window::CursorIcon::NsResize,
            egui::CursorIcon::ResizeNeSw => winit::window::CursorIcon::NeswResize,
            egui::CursorIcon::ResizeNwSe => winit::window::CursorIcon::NwseResize,
            egui::CursorIcon::ResizeEast => winit::window::CursorIcon::EResize,
            egui::CursorIcon::ResizeWest => winit::window::CursorIcon::WResize,
            egui::CursorIcon::ResizeNorth => winit::window::CursorIcon::NResize,
            egui::CursorIcon::ResizeSouth => winit::window::CursorIcon::SResize,
            egui::CursorIcon::ResizeColumn => winit::window::CursorIcon::ColResize,
            egui::CursorIcon::ResizeRow => winit::window::CursorIcon::RowResize,
            _ => return,
        };
        self.window.set_cursor(shape);
        // The OS draws the cursor of the window the pointer is over, and the
        // composition overlay grows each viewport's child window over the
        // shell's splitters and tab bar: the shape goes to those windows too,
        // so the grab band beside a viewport shows it.
        for view in self.views.iter().flatten() {
            view.window.window.set_cursor(shape);
        }
        if let Some(game) = &self.game_surface {
            game.window.set_cursor(shape);
        }
    }

    /// Applies the shell's IME (input method editor) state to the main window.
    ///
    /// egui decides when a text field wants the input method, and where its
    /// caret is. This executable owns the window, so it is the only place that
    /// can pass those decisions to the platform. The rectangle is in logical
    /// points, the unit the window's IME cursor area takes.
    pub(super) fn apply_ime(
        &mut self,
        ime_allowed: bool,
        ime_rect: Option<pill_editor_core::boundary::ShellRect>,
    ) {
        let window = self.window.clone();
        if ime_allowed != self.ime_allowed {
            window.set_ime_allowed(ime_allowed);
            self.ime_allowed = ime_allowed;
            debug!(
                target: telemetry_target::EDITOR,
                allowed = ime_allowed,
                "ime allowed changed"
            );
        }
        if !ime_allowed {
            return;
        }
        if let Some(rect) = ime_rect {
            if self.ime_rect != Some((rect.x, rect.y, rect.width, rect.height)) {
                self.ime_rect = Some((rect.x, rect.y, rect.width, rect.height));
                window.set_ime_cursor_area(
                    winit::dpi::LogicalPosition::new(rect.x as f64, rect.y as f64),
                    winit::dpi::LogicalSize::new(rect.width as f64, rect.height as f64),
                );
                debug!(
                    target: telemetry_target::EDITOR,
                    x = rect.x,
                    y = rect.y,
                    width = rect.width,
                    height = rect.height,
                    "ime cursor area"
                );
            }
        }
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// The smallest window a border-band drag may leave, in logical points.
///
/// A pointer-driven drag can otherwise shrink the window below the four-point
/// band that grabs it, and a window that narrow cannot be pulled back out.
const MIN_WINDOW_POINTS: (f32, f32) = (320.0, 240.0);

/// Returns the rectangle `monitor` covers on the desktop, in physical pixels.
pub(super) fn read_display_rectangle(monitor: &winit::monitor::MonitorHandle) -> WindowRect {
    let (position, size) = (monitor.position(), monitor.size());
    WindowRect {
        x: position.x,
        y: position.y,
        width: size.width,
        height: size.height,
    }
}

/// Returns the smallest window a border-band drag may leave, in physical
/// pixels at `scale_factor`.
fn scaled_minimum_window_size(scale_factor: f32) -> (u32, u32) {
    let scale = scale_factor.max(1.0);
    (
        (MIN_WINDOW_POINTS.0 * scale) as u32,
        (MIN_WINDOW_POINTS.1 * scale) as u32,
    )
}
