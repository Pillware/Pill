//! Runs one editor frame as a series of named phases.
//!
//! # Responsibilities
//!
//! - Run one editor frame in order: the frame rate sample, the window size,
//!   input, queued requests, published resources, the world frame, its
//!   answers, the presentation, and the scripted channel with the next wake.
//!   Each phase is a method of its own.
//! - Decide when the loop draws next, from the reasons this frame recorded,
//!   and the wake it leaves for the event loop to wait on.
//!
//! # Design
//!
//! Every phase takes the same `&mut self`, so splitting the frame into methods
//! makes the order easier to follow but separates no work. Each method name
//! says which step it performs, and `run_frame` lists the steps in order. The
//! rule that resources are published before the world frame runs and its answers
//! are consumed afterwards is stated once, in `run_frame`'s doc.

// Current crate
use super::*;

// =============================================================================
// EditorWindow
// =============================================================================

impl EditorWindow {
    /// Runs one editor frame, calling each phase method in order.
    ///
    /// Returns whether the run should end. The event loop is passed in because
    /// a scene view the dock opened this frame creates its child window
    /// through it.
    ///
    /// The order of the phases matters. The resources a pass reads are
    /// published before [`Self::run_world`], the answers that pass produced are
    /// consumed after it, and the presentation is the only phase that draws.
    /// The phases share state through fields and return values, never through
    /// another phase's local variable.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::Renderer`] when the world frame fails.
    pub(super) fn run_frame(&mut self, event_loop: &ActiveEventLoop) -> Result<bool, EditorError> {
        self.frame_index += 1;
        let frame_started_at = Instant::now();
        self.begin_frame(frame_started_at);
        self.apply_window_size();
        self.publish_frame_inputs();
        self.service_editor_requests();
        self.publish_frame_resources();
        self.run_world()?;
        self.consume_frame_answers();
        self.present_frame(event_loop);
        self.end_frame(frame_started_at);
        Ok(self.quit_requested)
    }

    /// Samples this frame's rate and logs the heartbeat line when one is due.
    /// The idle-frame maximum is reset when a line is logged, so each line
    /// reports the longest idle frame since the line before it.
    pub(super) fn begin_frame(&mut self, frame_started_at: Instant) {
        // Step 1: the frame rate heartbeat, for the person reading the log.
        self.frame_delta_seconds = 0.0;
        if let Some(last_frame_time) = self.last_frame_started_at {
            let delta_seconds = frame_started_at
                .duration_since(last_frame_time)
                .as_secs_f32();
            self.frame_delta_seconds = delta_seconds;
            self.fps = pill_editor_core::cadence::compute_smoothed_fps(self.fps, delta_seconds);
        }
        self.last_frame_started_at = Some(frame_started_at);
        if self.frame_index.is_multiple_of(FRAME_HEARTBEAT_FRAME_COUNT)
            || self.last_heartbeat_at.is_none_or(|at| {
                frame_started_at.duration_since(at).as_secs_f32() >= FRAME_HEARTBEAT_SECONDS
            })
        {
            self.last_heartbeat_at = Some(frame_started_at);
            let overlay_frame_count = self
                .overlay
                .as_ref()
                .map(OverlaySurface::frame_count)
                .unwrap_or(0);
            let idle_frame_millis_max = self.idle_frame_millis_max;
            self.idle_frame_millis_max = 0.0;
            debug!(
                target: telemetry_target::EDITOR,
                fps = self.fps,
                frame = self.frame_index,
                overlay_frames = overlay_frame_count,
                idle_frame_millis = idle_frame_millis_max,
                "frame heartbeat"
            );
        }
    }

    /// Publishes this frame's inputs, and the state the shell's pass reads.
    ///
    /// The window events routed to the game become engine input, and the
    /// cameras, the icons and the badges the frame draws are published. The
    /// shell's own input record is filled here, before the pass that reads it.
    /// The host's notices, the open scene's title and each popped-out window's
    /// input record are updated here as well.
    pub(super) fn publish_frame_inputs(&mut self) {
        // A border-band resize in flight moves the window to follow this
        // frame's pointer first, so the rest of the frame works with the
        // window in its new place.
        self.step_resize_drag();
        // Step 2: the window events the focus rule routed to the game's window
        // become engine input events. The editor's own windows feed the shell's
        // egui pass instead, so neither side sees the other's keys and clicks.
        for event in self.pending_events.drain(..) {
            self.host.host_mut().engine_mut().push_input_event(event);
        }
        // Step 2a: each camera eases toward the pose a navigation or a flight
        // asked for, and every camera that moved is published again, so the
        // renderer draws the frame with it.
        self.advance_camera_flight();
        self.advance_camera_smoothing();
        self.publish_cameras();
        // Step 2b: a scripted drag in flight takes its next stage - the
        // press, the move and the release, one per frame.
        self.advance_scripted_drag();
        // Step 2c: fold what the host did since the last frame into this
        // frame's notices. Every notice becomes a toast. A module failure, a
        // failed patch and a rollback also add Problems rows, and a clean
        // reload clears the rows its module left.
        self.fold_host_notices();
        // Step 2d: where each visible entity appears in each visible scene
        // view, for the shell's badges and the renderer's icons.
        self.publish_icons();
        // Step 2e: the document's title is reported when it changes, so the log
        // names the scene the session holds. The window's own title names the
        // project instead.
        self.report_scene_title();
        // Step 2f: read the marquee the shell draws over a viewport, the value
        // the gizmo drag shows beside its handles, and the game capture hint.
        // They are read before the shell input record below borrows the world
        // from `self`.
        let marquee = self.shell_marquee();
        let gizmo_label = self.shell_gizmo_label();
        let game_capture = self.shell_game_capture();
        // Step 2g: fill the shell boundary's input record for this frame.
        if let Some(shell_input) = self
            .host
            .host_mut()
            .engine_mut()
            .world_mut()
            .get_resource_mut::<EditorShellInput>()
        {
            // The modifier state is pushed first, so the bridge starts from
            // the keys that are held rather than from nothing.
            let mut events = Vec::with_capacity(self.shell_events.len() + 1);
            events.push(InputEvent::ModifiersChanged {
                modifiers: EngineModifiers {
                    shift: self.modifiers.shift_held,
                    control: self.modifiers.control_held,
                    alt: self.modifiers.alt_held,
                    super_key: false,
                },
            });
            events.append(&mut self.shell_events);
            // A paste chord in this frame's events carries the OS clipboard's
            // text into egui, so a focused text field pastes.
            let paste_text = has_paste_chord(&events).then(|| {
                crate::clipboard::read()
                    .ok()
                    .flatten()
                    .filter(|text| !text.is_empty())
            });
            *shell_input = EditorShellInput {
                window_size: pill_core::math::Vector2f::new(
                    self.size.0 as f32 / self.scale_factor,
                    self.size.1 as f32 / self.scale_factor,
                ),
                scale_factor: self.scale_factor,
                focused: self.focused,
                // The strip draws the maximize or the restore glyph from this,
                // and a maximized window registers no resize bands.
                maximized: self.window.is_maximized(),
                // This window has no system frame, so the shell draws the
                // window buttons, the drag zones and the resize bands.
                has_caption: true,
                // The strip names the project where a system title bar would.
                project_name: std::sync::Arc::clone(&self.project_name),
                elapsed_seconds: self.started_at.elapsed().as_secs_f64(),
                frames_per_second: self.fps,
                input_events: events,
                cursor_position: self.shell_cursor,
                paste_text: paste_text.flatten(),
                badges: self.badges.clone(),
                marquee,
                gizmo_label,
                game_capture,
                // Only the scripted channel needs the shell's row geometry
                // logged, so a person's editor logs none of it.
                is_scripted_run: self.test_channel.is_some(),
            };
        }
        // Step 2h: refresh each popped-out window's input record with its
        // geometry, focus and frame rate for this frame. The record's events
        // are appended as that window reports them, and cleared once the frame
        // that read them has been presented, so no event is replayed.
        self.publish_popout_geometry();
    }

    /// Applies what the editor asked for since the last frame.
    ///
    /// The queued [`EditorCommand`]s are applied here, at the frame boundary
    /// their contract names. The other pending work follows: camera requests,
    /// hook notices, the saved settings files, the console, the recovery
    /// document, the module command sets and panels and the clipboard. All of
    /// it runs before the snapshot is taken, so the tabs draw
    /// this frame's state and not a frame-old one.
    pub(super) fn service_editor_requests(&mut self) {
        // Step 3: publish the viewport state a module callback reads, before
        // anything applies, so a callback run by a command queued last frame
        // sees this frame's pointer.
        self.publish_viewport_state();
        // Step 3a: bind the callbacks the loaded modules registered, before
        // anything applies, so a command applied below already reaches the
        // module's callback.
        self.sync_hooks();
        // Step 3b: apply the engine mutations the shell's assets actions and
        // the scripted channel queued - the frame boundary the
        // `EditorCommand` contract names. A failed command never aborts the
        // rest of the batch.
        self.apply_pending_commands();
        // The cameras the navigation gizmo asked to move, and any snap still
        // animating. Both belong to this executable, so they are applied beside
        // the command drain rather than through it.
        self.apply_camera_requests();
        self.advance_camera_snaps();
        // The notices those callbacks posted take the executable's toast path,
        // so the editor's next rewrite of the notice list cannot erase them.
        self.apply_hook_notices();
        // Step 3c: write the gizmo's settings and its hidden component types
        // back when they changed, then read the live preference, theme and
        // keybinding files. The console takes the log ring's new lines and
        // applies the Console tab's filters to them. All of it is before the
        // snapshot, so the tabs show the state this frame's edits left.
        self.persist_gizmo_settings();
        self.persist_gizmo_visibility();
        self.watch_preferences();
        self.watch_theme();
        self.watch_keybindings();
        self.publish_console_lines();
        // Step 3d: apply the recovery document a killed run left behind, before
        // the shell pass reads the dock. Save the arrangement and selection
        // again when they change, checked on a slow timer. Then register the
        // command sets and panels the loaded modules queued, and apply what the
        // panels drawn last frame asked for. All of it is before the snapshot,
        // so a tab's title is never one frame behind.
        self.apply_recovered_state();
        self.autosave_recovery();
        // The commands the loaded modules queued, before the panels whose
        // rows draw them.
        self.sync_commands();
        self.sync_panels();
        self.apply_panel_commands();
        // The clipboard request the shell queued in the last frame. The OS half
        // belongs to this executable, so it is applied here like every other
        // queued request.
        self.apply_clipboard();
    }

    /// Publishes the viewport state a module callback reads.
    ///
    /// The active view and the pointer belong to this executable, so they reach
    /// the editor API through a resource. The pointer is stored in the scene
    /// window's physical pixels and published in logical points. The rectangle
    /// is the one the shell drew on its last pass, because this frame's pass
    /// runs after this phase.
    pub(super) fn publish_viewport_state(&mut self) {
        let active_view_index = self.active_view_index;
        let pointer_in_view = self
            .scene_cursor
            .get(active_view_index)
            .copied()
            .flatten()
            .map(|(x, y)| (x / self.scale_factor, y / self.scale_factor));
        let viewport_state = EditorViewportState {
            active_view_index: Some(active_view_index),
            pointer_position_in_view: pointer_in_view,
            active_view_rect: self.scene_rects.get(active_view_index).copied().flatten(),
            view_count: self.views.len(),
        };
        let world = self.host.host_mut().engine_mut().world_mut();
        EditorViewportState::ensure(world);
        if let Some(slot) = world.get_resource_mut::<EditorViewportState>() {
            *slot = viewport_state;
        }
    }

    /// Copies the scene cameras when a play session starts and puts them back
    /// when it stops.
    ///
    /// Stopping a session restores the entities and the editor's own state, but
    /// not the views' cameras, because they belong to this executable. Without
    /// this copy, Stop would leave the person looking from wherever the game
    /// left the camera.
    pub(super) fn track_play_cameras(&mut self) {
        let run_mode = self.host.host().engine().run_mode();
        if self.last_run_mode == Some(run_mode) {
            return;
        }
        self.last_run_mode = Some(run_mode);
        match run_mode {
            pill_engine_core::RunMode::Playing => {
                self.play_cameras = Some(self.cameras.clone());
            }
            pill_engine_core::RunMode::Editing => {
                if let Some(cameras) = self.play_cameras.take() {
                    self.cameras = cameras;
                    // The restored poses have to reach the renderer, which
                    // reads them from the surface bindings.
                    self.camera_dirty = vec![true; self.camera_dirty.len()];
                    info!(
                        target: telemetry_target::EDITOR,
                        views = self.cameras.len(),
                        "play restored the cameras"
                    );
                }
            }
        }
    }

    /// Publishes the resources the frame reads, before it runs.
    pub(super) fn publish_frame_resources(&mut self) {
        // Step 4: the frame's snapshot for the shell's data tabs, when the
        // shell loaded and registered its resources.
        self.publish_snapshot();
        // Step 4a: the cameras follow a play session. The pose is copied before
        // the game moves it, and a restored pose reaches the renderer on the
        // next frame's camera publish.
        self.track_play_cameras();
        // Step 4b: a capture ends with the session it belonged to: Stop and
        // Pause hand the input back to the editor.
        self.track_game_capture();
        // Step 5: publish the world resources the frame draws and picks with.
        // The selection's outline set and the same selection as the engine's
        // gizmo pass sees it are written only when they change. Then come the
        // gizmo handles for that selection and the active tool's element
        // handles.
        self.publish_selection_outline();
        self.publish_gizmo_selection();
        self.publish_gizmo_geometry();
        self.publish_element_handles();
    }

    /// Runs the world frame; the shell's egui pass runs inside it.
    ///
    /// # Errors
    ///
    /// Returns [`EditorError::Renderer`] when the host's frame fails.
    pub(super) fn run_world(&mut self) -> Result<(), EditorError> {
        // Step 6: run the world frame. The shell's egui pass runs inside it as
        // a system in the engine's `post_project` phase, and writes the shell
        // frame resource that the presentation draws.
        self.host.run_frame().map_err(EditorError::Renderer)?;
        Ok(())
    }

    /// Consumes the answers this frame's pass produced.
    pub(super) fn consume_frame_answers(&mut self) {
        // Step 7: answers to scene picks that arrived during the frame move
        // the shared selection. The outline is published again on the next
        // frame.
        self.drain_scene_picks();
        // Step 7a: the cursor the session asked for reaches the game view's
        // window after the frame has run; a released capture keeps a free,
        // visible cursor.
        self.apply_game_cursor();
        // Step 7b: the asset previews the renderer read back, and the next one
        // to ask for.
        self.apply_asset_previews();
        // Step 7c: answer the requests the shell pass left in its frame. Those
        // are undo and redo (both through the scripted channel's own paths), a
        // dock tab, a Problems row, an open-source line from the UI debugger,
        // a command a place asked a module to run, the window controls and a
        // quit. The whole list is taken in one go, so each request is answered
        // once.
        self.drain_shell_requests();
    }

    /// Draws this frame's output: the shell frame through the overlay (or the
    /// fallback UI while no shell module is loaded), and each popped-out
    /// window. No later phase draws.
    pub(super) fn present_frame(&mut self, event_loop: &ActiveEventLoop) {
        // Step 8: draw this frame's output.
        self.present_ui(event_loop);
    }

    /// Runs the scripted channel and the quit deadline, then decides the next
    /// wake.
    pub(super) fn end_frame(&mut self, frame_started_at: Instant) {
        // Step 9: the scripted channel, then the auto-quit deadline set by
        // `PILL_EDITOR_TEST_SECONDS`.
        self.poll_test_channel();
        self.write_pending_render_graph_dump();
        if let Some(seconds) = self.test_seconds {
            if self.started_at.elapsed().as_secs_f64() >= seconds {
                info!(
                    target: telemetry_target::EDITOR,
                    "test deadline reached; quitting"
                );
                self.request_quit();
            }
        }
        // Step 10: decide what the loop does next - draw again at once when
        // anything asked for a frame, or sleep until the idle poll. Either way
        // this frame's demand is cleared now.
        let frame_millis = frame_started_at.elapsed().as_secs_f32() * 1000.0;
        if self.polling {
            self.idle_frame_millis_max = self.idle_frame_millis_max.max(frame_millis);
        }
        self.decide_next_wake(frame_millis);
        // End the `UI refresh` Tracy frame. It is a secondary frame, not a
        // primary one. The engine already marks one primary frame per world
        // frame, and the editor runs exactly one of those per redraw, so a
        // primary mark here would split every redraw into two frames. This span
        // covers the whole redraw, presentation included.
        pill_core::profile_secondary_frame_mark!("UI refresh");
    }

    /// Decides when the loop draws next, from what asked for this frame.
    ///
    /// `frame_millis` is how long this frame took, in milliseconds. The demand
    /// is cleared here instead of at the start of the next frame, so an event
    /// that arrives in between sets it again and gets its own frame. egui's
    /// repaint request counts as a reason to draw too, so whatever egui asked to
    /// redraw gets its frame.
    ///
    /// A frame that leaves the loop sleeping logs `[editor] frame idle` once per
    /// transition, with this frame's cost.
    pub(super) fn decide_next_wake(&mut self, frame_millis: f32) {
        let frame_demand = FrameDemand {
            animating: self.animating(),
            repaint_requested: self.repaint_after.is_some(),
            ..self.demand
        };
        self.cadence.record_frame(frame_demand);
        self.last_demand = frame_demand;
        self.next_wake = self.cadence.decide_next_wake(frame_demand);
        let polling = matches!(self.next_wake, FrameWake::After(_));
        if polling {
            self.cadence.record_wait();
        }
        if polling && !self.polling {
            debug!(
                target: telemetry_target::EDITOR,
                poll_millis = pill_editor_core::cadence::IDLE_POLL_INTERVAL.as_millis() as u64,
                frame_millis,
                "frame idle"
            );
        }
        self.polling = polling;
        self.demand = FrameDemand::default();
        self.repaint_after = None;
    }

    /// Whether something is moving, so the next frame is already owed.
    ///
    /// A paused project stops animating, but a camera navigation, a camera
    /// still easing to its goal and a scripted drag still move something.
    pub(super) fn animating(&self) -> bool {
        let systems_running = !self.host.host().engine().systems_paused();
        systems_running
            || self.camera_drag.is_some()
            || self.cameras.iter().any(|camera| !camera.is_settled())
            || self
                .camera_flight
                .as_ref()
                .is_some_and(|flight| flight.flying)
            || self.scripted_drag.is_some()
    }

    /// The wake the last frame left for the loop.
    pub(super) fn next_wake(&self) -> FrameWake {
        self.next_wake
    }
}
