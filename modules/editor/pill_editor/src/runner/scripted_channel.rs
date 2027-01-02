//! The scripted test channel: the verbs, their dumps, and the injections.
//!
//! # Responsibilities
//!
//! - Read the commands a suite appends to `PILL_EDITOR_TEST_COMMANDS` and run
//!   each through [`run_scripted`](EditorWindow::run_scripted).
//! - Answer a command with a log line a suite can wait for, or refuse it
//!   through the one rejection token a suite treats as failure.
//! - Inject the input a suite cannot produce otherwise: keys, clicks and
//!   drags.
//!
//! # Design
//!
//! Test-only, though compiled into the editor: nothing here runs unless a
//! suite sets `PILL_EDITOR_TEST_COMMANDS`. The verb grammar is
//! `pill_editor_core::scripted`, which the browser editor shares too. This
//! module adds the native executable's dispatch and its dumps: each verb runs
//! the editor action the real control runs, and each dump reports state no
//! click can reach.
//!
//! A line is refused when its own target is wrong: a handle no entity answers
//! to, a field that is not editable, a value the field's kind cannot read, or
//! a drag asked to start while another is still running. Every refusal prints
//! the one rejection token, so a suite's typo fails like a malformed verb
//! instead of waiting out a timeout. A correct line that arrives before the
//! shell module attaches is not refused: it warns or does nothing, and the
//! same line works a moment later.

// Current crate
use super::*;
use pill_editor_core::tools;
use pill_renderer_api::gizmos::{GizmoOverrideMode, GizmoRegistry};

// =============================================================================
// Scripted Refusals
// =============================================================================

/// Refuses one scripted line, naming the line and why it cannot run.
///
/// Every refusal logs the same fixed message, whatever the cause: an unknown
/// verb, an unknown target, a missing or malformed argument, or a handle that
/// resolves to nothing. A suite can then tell a rejected line from a slow
/// answer without matching every message text. `EditorSession` raises on that
/// message at once instead of timing out.
fn reject_scripted_command(command: &str, reason: &str) {
    warn!(
        target: telemetry_target::EDITOR,
        command,
        reason,
        "scripted command rejected"
    );
}

/// Refuses a failed scripted step through [`reject_scripted_command`].
///
/// A handler that answers `Result<(), String>` fails for a reason about the
/// line itself: a handle that resolves to nothing, a field that is not
/// editable, or a value the field's kind cannot read. Neither this function
/// nor [`reject_scripted_command`] takes the window, so an arm of
/// [`EditorWindow::run_scripted`] can pass a handler's result here without
/// borrowing the window a second time.
fn reject_failed_scripted_step(scripted_line: &str, step_outcome: Result<(), String>) {
    if let Err(reason) = step_outcome {
        reject_scripted_command(scripted_line, &reason);
    }
}

// =============================================================================
// EditorWindow
// =============================================================================

impl EditorWindow {
    /// Advances a scripted drag by one frame: first the press, then the move,
    /// then the release. A held drag stops before the release. The line logged
    /// on the release tells a suite that the drag is over and the pointer is
    /// free again.
    ///
    /// If the press started inside a scene viewport, the press, move and
    /// release also reach the viewport's own handlers. That is how a suite
    /// drags a handle or selects with a marquee. Every stage finds the viewport
    /// from the press point, not the current pointer, so a pointer that leaves
    /// the viewport mid-drag keeps the same view.
    pub(super) fn advance_scripted_drag(&mut self) {
        let Some(drag) = self.scripted_drag.as_ref() else {
            return;
        };
        let (from, to, stage) = (drag.press_position, drag.move_position, drag.stage);
        if drag.is_held && stage == ScriptedDragStage::Release {
            return;
        }
        let scene_view = self.find_scene_view_at(from);
        match stage {
            ScriptedDragStage::Press => {
                self.queue_input(InputEvent::CursorMoved {
                    position: pill_core::math::Vector2f::new(from.0, from.1),
                });
                self.queue_input(InputEvent::MouseButton {
                    button: MouseButton::Left,
                    state: ButtonState::Pressed,
                });
                if let Some(view) = scene_view {
                    self.activate_view(view);
                    let (origin_x, origin_y) = self.view_origin(view);
                    self.press_scene(view, from.0 - origin_x, from.1 - origin_y);
                }
                if let Some(drag) = self.scripted_drag.as_mut() {
                    drag.stage = ScriptedDragStage::Move;
                }
            }
            ScriptedDragStage::Move => {
                self.queue_input(InputEvent::CursorMoved {
                    position: pill_core::math::Vector2f::new(to.0, to.1),
                });
                if let Some(view) = scene_view {
                    let (origin_x, origin_y) = self.view_origin(view);
                    self.scene_pointer_moved(view, (to.0 - origin_x, to.1 - origin_y));
                }
                if let Some(drag) = self.scripted_drag.as_mut() {
                    drag.stage = ScriptedDragStage::Release;
                }
            }
            ScriptedDragStage::Release => {
                self.queue_input(InputEvent::MouseButton {
                    button: MouseButton::Left,
                    state: ButtonState::Released,
                });
                if let Some(view) = scene_view {
                    self.release_scene(view);
                }
                self.scripted_drag = None;
                info!(
                    target: telemetry_target::EDITOR,
                    from_x = from.0,
                    from_y = from.1,
                    to_x = to.0,
                    to_y = to.1,
                    "pointer drag injected"
                );
            }
        }
    }

    /// Logs the asset listing's rows: the count first, then one line per row
    /// with its kind and flags. A suite reads the listing from these lines.
    pub(super) fn dump_assets(&mut self) {
        info!(
            target: telemetry_target::EDITOR,
            count = self.asset_entries.len(),
            "[test] assets"
        );
        for row in &self.asset_entries {
            // The suites' log patterns match these fields in this order, so a
            // new field goes last.
            info!(
                target: telemetry_target::EDITOR,
                path = row.key().as_str(),
                kind = row.kind.text(),
                standalone = row.standalone,
                has_meta = row.has_meta,
                root = row.root.as_str(),
                read_only = row.read_only,
                guid_owner = row.guid_owner.as_deref().unwrap_or_default(),
                "[test] asset"
            );
        }
    }

    /// Logs the Assets tab's open folder and the rows its grid lists there.
    /// A suite can check tree and grid navigation from these lines, with no
    /// pixel clicks.
    pub(super) fn dump_browser(&mut self) {
        let folder = {
            let world = self.host.host_mut().engine_mut().world_mut();
            match world.get_resource::<EditorShellState>() {
                Some(state) => state.browser.folder.clone(),
                None => String::new(),
            }
        };
        let browser_rows = pill_editor_core::browser::list_children(&self.asset_entries, &folder);
        info!(
            target: telemetry_target::EDITOR,
            folder = folder.as_str(),
            count = browser_rows.len(),
            "[test] browser"
        );
        for row in browser_rows {
            info!(
                target: telemetry_target::EDITOR,
                path = row.path.as_str(),
                kind = row.kind.text(),
                "[test] browser item"
            );
        }
    }

    /// Logs the redraw counters, for the suites.
    ///
    /// Two dumps separated by an idle stretch show which redraw mode the loop
    /// is in. When the loop waits instead of presenting every frame, the frame
    /// count grows at the idle poll's pace, not at the display's.
    pub(super) fn dump_cadence(&mut self) {
        let paused = self.host.host().engine().systems_paused();
        info!(
            target: telemetry_target::EDITOR,
            continuous = self.cadence.draws_every_frame(),
            frames = self.cadence.drawn_frame_count(),
            demanded = self.cadence.demanded_frame_count(),
            waits = self.cadence.wait_count(),
            paused,
            input = self.last_demand.input_arrived,
            scripted = self.last_demand.scripted_command_arrived,
            snapshot = self.last_demand.snapshot_changed,
            resized = self.last_demand.window_resized,
            repaint = self.last_demand.repaint_requested,
            animating = self.last_demand.animating,
            "[test] cadence"
        );
    }

    /// Logs the Console tab's filters, the counts those filters produce, and
    /// the first visible row, for the suites.
    pub(super) fn dump_console(&mut self) {
        let world = self.host.host_mut().engine_mut().world_mut();
        let Some(console_state) = world.get_resource::<ConsoleState>() else {
            return;
        };
        let console_view = console_state.view();
        // The per-channel counts prove that a project's own line reached the
        // history. The game channel only fills when something outside the
        // engine logs.
        let engine_line_count = console_state
            .lines
            .iter()
            .filter(|kept_line| kept_line.line.channel == ConsoleChannel::Engine)
            .count();
        let game_line_count = console_state.lines.len() - engine_line_count;
        let first_line_text = console_view
            .lines
            .first()
            .map(|line| format!("{} {}: {}", line.level_name(), line.target, line.message))
            .unwrap_or_default();
        let (selected_line_count, wrap) = world
            .get_resource::<EditorShellState>()
            .map(|shell_state| {
                (
                    shell_state.console_session.selection.selected_count(),
                    shell_state.console_session.should_wrap_rows,
                )
            })
            .unwrap_or((0, true));
        let level_list = console_view.levels.to_comma_separated_names();
        let channel_list = console_view.channels.to_comma_separated_names();
        info!(
            target: telemetry_target::EDITOR,
            level = console_view.levels.summary(),
            channel = console_view.channels.summary(),
            search = console_view.search_text.as_str(),
            total = console_view.total_line_count,
            visible = console_view.visible_line_count,
            engine = engine_line_count,
            game = game_line_count,
            first = first_line_text.as_str(),
            levels = level_list.as_str(),
            channels = channel_list.as_str(),
            selected = selected_line_count,
            wrap = wrap,
            "[test] console"
        );
    }

    /// Logs the entity list and each row's component names, for the suites. A
    /// collection test finds its subject this way.
    pub(super) fn dump_entities(&mut self) {
        let world = self.host.host_mut().engine_mut().world_mut();
        let entities = world
            .get_resource::<EditorSnapshot>()
            .map(|snapshot| snapshot.entities.clone())
            .unwrap_or_default();
        info!(
            target: telemetry_target::EDITOR,
            count = entities.len(),
            "[test] entities"
        );
        for entry in &entities {
            info!(
                target: telemetry_target::EDITOR,
                display = entry.display_label.as_str(),
                components = entry.archetype_label.as_str(),
                "[test] entity"
            );
        }
    }

    /// Logs one component field's value, for the scripted
    /// `dump field <entity> <component> <field>`. The entity is a display
    /// handle, and the component name may be abbreviated to its `::Name`
    /// suffix.
    pub(super) fn dump_field(&mut self, entity_text: &str, component: &str, field: &str) {
        let world = self.host.host_mut().engine_mut().world_mut();
        let resolved_target = resolve_display_entity(world, entity_text)
            .and_then(|entity| resolve_component_name(world, component).map(|name| (entity, name)));
        let Some((entity, component)) = resolved_target else {
            warn!(
                target: telemetry_target::EDITOR,
                entity = entity_text,
                component,
                field,
                "[test] field unreadable"
            );
            return;
        };
        match world.read_component_field(entity, &component, field) {
            Ok(value) => info!(
                target: telemetry_target::EDITOR,
                value = ?value,
                "[test] field"
            ),
            Err(_) => warn!(
                target: telemetry_target::EDITOR,
                entity = entity_text,
                component = component.as_str(),
                field,
                "[test] field unreadable"
            ),
        }
    }

    /// Requests a full render graph capture for the next drawn frame. The
    /// frame end writes the resulting document and logs the file it wrote.
    pub(super) fn dump_render_graph(&mut self) {
        self.host.request_render_graph_capture(1);
        self.pending_render_graph_dump = true;
    }

    /// Writes the capture requested by `dump render_graph` once the next frame
    /// has produced it.
    pub(super) fn write_pending_render_graph_dump(&mut self) {
        if !self.pending_render_graph_dump {
            return;
        }
        let Some(capture_json) = self.host.render_graph_capture_json() else {
            return;
        };
        self.pending_render_graph_dump = false;
        let path = pill_editor_core::layout::layout_directory().join("render_graph.json");
        let path_text = path.display().to_string();
        match std::fs::write(&path, capture_json.as_bytes()) {
            Ok(()) => info!(
                target: telemetry_target::EDITOR,
                path = path_text.as_str(),
                bytes = capture_json.len(),
                "[test] render graph"
            ),
            Err(error) => warn!(
                target: telemetry_target::EDITOR,
                path = path_text.as_str(),
                error = %error,
                "[test] render graph unwritten"
            ),
        }
    }

    /// Selects the G-buffer channel the editor's scene views show.
    pub(super) fn set_gbuffer_debug_view(
        &mut self,
        view: Option<pill_renderer_api::editor::GBufferDebugView>,
    ) {
        let world = self.host.host_mut().engine_mut().world_mut();
        let surface_cameras = ensure_resource::<SurfaceCameras>(world);
        surface_cameras.gbuffer_debug_view = view;
        info!(
            target: telemetry_target::EDITOR,
            view = view.map(|view| view.name()).unwrap_or("off"),
            "gbuffer debug view"
        );
    }

    /// Logs the selected G-buffer debug channel and the scene surfaces it
    /// draws on.
    pub(super) fn dump_gbuffer(&mut self) {
        let world = self.host.host_mut().engine_mut().world_mut();
        let cameras = world.get_resource::<SurfaceCameras>();
        let view = cameras.and_then(|cameras| cameras.gbuffer_debug_view);
        let surface_ids_text = match (view, cameras) {
            (Some(_), Some(cameras)) => editor_view_surfaces(cameras)
                .iter()
                .map(|surface| surface.0.to_string())
                .collect::<Vec<_>>()
                .join(","),
            _ => String::new(),
        };
        let readback = match view {
            Some(pill_renderer_api::editor::GBufferDebugView::Shadow)
            | Some(pill_renderer_api::editor::GBufferDebugView::Reflection)
            | Some(pill_renderer_api::editor::GBufferDebugView::Indirect)
            | Some(pill_renderer_api::editor::GBufferDebugView::Occlusion) => "role_tree",
            Some(pill_renderer_api::editor::GBufferDebugView::History) => "history_tree",
            Some(pill_renderer_api::editor::GBufferDebugView::GraphSummary) => "graph_overlay",
            Some(_) => "channel_view",
            None => "none",
        };
        info!(
            target: telemetry_target::EDITOR,
            view = view.map(|view| view.name()).unwrap_or("off"),
            readback,
            surfaces = %surface_ids_text,
            "[test] gbuffer debug view"
        );
    }

    /// Logs the scene grid's state: whether it is on, its finest level floor,
    /// and the surfaces the renderer draws it on. This is the same resolution
    /// the renderer makes from the same bindings.
    pub(super) fn dump_grid(&mut self) {
        let world = self.host.host_mut().engine_mut().world_mut();
        let cameras = world.get_resource::<SurfaceCameras>();
        let grid = cameras.map(|cameras| cameras.grid).unwrap_or_default();
        // The renderer draws the grid on the frame's view-bound editor views,
        // and only while the switch is on. With the switch off, the log line
        // carries no surfaces.
        let surface_ids_text = match cameras {
            Some(cameras) if grid.enabled => editor_view_surfaces(cameras)
                .iter()
                .map(|surface| surface.0.to_string())
                .collect::<Vec<_>>()
                .join(","),
            _ => String::new(),
        };
        info!(
            target: telemetry_target::EDITOR,
            enabled = grid.enabled,
            cell = ?grid.cell_size,
            surfaces = %surface_ids_text,
            "[test] scene grid"
        );
    }

    /// Logs the icons the loaded editor modules declared, and with `probe` set,
    /// the icon the named type resolves to.
    ///
    /// A surface draws the declared icon, so the probe answers the same
    /// question the Entities row, the Inspector and the Assets panel ask: use
    /// the declared icon when there is one, and otherwise guess from the type
    /// name.
    pub(super) fn dump_icons(&mut self, probe_type_name: Option<&str>) {
        let world = self.host.host_mut().engine_mut().world_mut();
        let declared_icons = pill_editor_core::editor_icons::icon_registry(world)
            .cloned()
            .unwrap_or_default();
        info!(
            target: telemetry_target::EDITOR,
            count = declared_icons.declarations().len(),
            "[test] icons"
        );
        for declaration in declared_icons.declarations() {
            info!(
                target: telemetry_target::EDITOR,
                r#type = declaration.type_name.as_str(),
                icon = declaration.icon.name(),
                badge = declaration.is_badge,
                "[test] icon declared"
            );
        }
        if let Some(type_name) = probe_type_name {
            let resolved_icon =
                pill_editor_core::editor_icons::resolve_component_icon(&declared_icons, type_name);
            info!(
                target: telemetry_target::EDITOR,
                r#type = type_name,
                icon = resolved_icon.name(),
                declared = declared_icons.find_icon(type_name).is_some(),
                "[test] icon resolved"
            );
        }
    }

    /// Logs every component gizmo's registration and last frame's drawing.
    ///
    /// The line also names the surfaces that show the drawing: the frame's
    /// editor views, the surfaces that draw the editor's own items. A game's
    /// own surface is never one of them, so the game view never shows a gizmo.
    pub(super) fn dump_gizmos(&mut self) {
        let world = self.host.host_mut().engine_mut().world_mut();
        let surface_ids_text = world
            .get_resource::<SurfaceCameras>()
            .map(|cameras| {
                editor_view_surfaces(cameras)
                    .iter()
                    .map(|surface| surface.0.to_string())
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .unwrap_or_default();
        let Some(registry) = world.get_resource::<GizmoRegistry>() else {
            info!(
                target: telemetry_target::EDITOR,
                count = 0,
                hidden = 0,
                enabled = false,
                surfaces = %surface_ids_text,
                "[test] gizmos"
            );
            return;
        };
        info!(
            target: telemetry_target::EDITOR,
            count = registry.len(),
            hidden = registry.hidden_types().count(),
            enabled = registry.is_enabled(),
            surfaces = %surface_ids_text,
            "[test] gizmos"
        );
        for entry in registry.entries() {
            // Which of the type's drawings is the one on screen: its own
            // declaration, an override that replaced it, or both when an
            // override adds to it.
            let drawing = registry.drawing(&entry.type_name);
            let (source, source_owner) = match drawing {
                Some(plan) => match plan.overridden() {
                    Some(over) => {
                        let source = if plan.declared().is_some() {
                            "declared+override"
                        } else {
                            "override"
                        };
                        (source, over.owner.as_str())
                    }
                    None => ("declared", ""),
                },
                None => ("hidden", ""),
            };
            info!(
                target: telemetry_target::EDITOR,
                gizmo_type = %entry.type_name,
                owner = %entry.owner,
                when = %entry.when.label(),
                visible = registry.is_type_visible(&entry.type_name),
                drew = entry.drew_last_frame(),
                source,
                source_owner,
                "[test] gizmo"
            );
        }
        // Overrides are listed on their own lines: one may name a type nothing
        // declares, and the pass draws it all the same. An entry whose
        // override replaced its declaration reports `source=override`.
        for gizmo_override in registry.overrides() {
            let declared = registry
                .entries()
                .iter()
                .any(|entry| entry.type_name == gizmo_override.type_name);
            info!(
                target: telemetry_target::EDITOR,
                gizmo_type = %gizmo_override.type_name,
                owner = %gizmo_override.owner,
                mode = match gizmo_override.mode {
                    GizmoOverrideMode::Replace => "replace",
                    GizmoOverrideMode::Add => "add",
                },
                when = %gizmo_override.when.label(),
                visible = registry.is_type_visible(&gizmo_override.type_name),
                drew = gizmo_override.drew_last_frame(),
                declared,
                "[test] gizmo override"
            );
        }
    }

    /// Logs every scene view's camera: where it looks, how far the eye is, and
    /// which projection it draws with. The navigation gizmo moves these, so a
    /// suite reads the result here rather than inferring it from pixels.
    pub(super) fn dump_cameras(&mut self) {
        info!(
            target: telemetry_target::EDITOR,
            count = self.cameras.len(),
            "[test] cameras"
        );
        for (view, smoothed_camera) in self.cameras.iter().enumerate() {
            let camera = smoothed_camera.displayed();
            info!(
                target: telemetry_target::EDITOR,
                view,
                yaw = camera.yaw,
                pitch = camera.pitch,
                distance = camera.distance,
                orthographic = camera.orthographic,
                height = camera.orthographic_height,
                pivot_x = camera.pivot[0],
                pivot_y = camera.pivot[1],
                pivot_z = camera.pivot[2],
                settled = smoothed_camera.is_settled(),
                "[test] camera"
            );
        }
    }

    /// Logs the play session's state: the run mode, the pause flag, whether
    /// the game holds the input, and the world's restore epoch, which
    /// increases on every Stop.
    pub(super) fn dump_play(&mut self) {
        let capture = self.game_input_captured;
        let cursor = super::game_capture::cursor_mode_log_name(self.applied_game_cursor.mode);
        let cursor_visible = self.applied_game_cursor.visible;
        let engine = self.host.host_mut().engine_mut();
        let mode = match engine.run_mode() {
            pill_engine_core::RunMode::Editing => "editing",
            pill_engine_core::RunMode::Playing => "playing",
        };
        // The document's undo stack is set aside at Play and restored at Stop,
        // so a suite compares these values across a session to check that the
        // session leaves the history as it found it.
        let (undo, redo) = engine
            .world()
            .get_resource::<CommandHistory>()
            .map(|history| (history.undo_depth(), history.redo_depth()))
            .unwrap_or((0, 0));
        info!(
            target: telemetry_target::EDITOR,
            mode,
            paused = engine.systems_paused(),
            capture,
            cursor,
            cursor_visible,
            restore_epoch = engine.world().restore_epoch(),
            undo,
            redo,
            "[test] play"
        );
    }

    /// Logs the module panels, for the suites.
    pub(super) fn dump_panels(&mut self) {
        let world = self.host.host_mut().engine_mut().world_mut();
        let Some(registry) = world.get_resource::<PanelRegistry>() else {
            return;
        };
        let panel_budget = world
            .get_resource::<EditorShellState>()
            .map(|state| state.panel_budget.clone())
            .unwrap_or_default();
        info!(
            target: telemetry_target::EDITOR,
            count = registry.len(),
            live = registry
                .registrations()
                .iter()
                .filter(|registration| registration.is_alive())
                .count(),
            "[test] panels"
        );
        for (slot, registration) in registry.registrations().iter().enumerate() {
            let timing = panel_budget.get(slot as u16);
            info!(
                target: telemetry_target::EDITOR,
                slot,
                id = registration.id.as_str(),
                source = registration.source.as_str(),
                alive = registration.is_alive(),
                epoch = registration.epoch,
                micros = timing.map(|timing| timing.mean_microseconds).unwrap_or(0.0),
                passes = timing.map(|timing| timing.pass_count).unwrap_or(0),
                slow = panel_budget.is_slow(slot as u16),
                title = registry.format_panel_title(slot as u16).as_str(),
                "[test] panel"
            );
        }
    }

    /// Logs the editor settings file's rows as the Editor Settings tab's view holds
    /// them, then the project key and whether the file remembers it. This is
    /// the tab's exact data, so a suite can check a save or a tool choice
    /// without reading the tab's pixels.
    pub(super) fn dump_editor_settings(&mut self) {
        let editor_settings_view = EditorSettingsView::from_document(
            &self.editor_settings_document,
            self.gizmo_project_name.as_deref(),
        );
        info!(
            target: telemetry_target::EDITOR,
            keymap_preset = editor_settings_view.find_row_text("keymap_preset"),
            gizmo_scale = editor_settings_view.find_row_text(editor_settings::GIZMO_SCALE_KEY),
            gizmo_icon_size = editor_settings_view.find_row_text(editor_settings::GIZMO_ICON_SIZE_KEY),
            fly_speed = editor_settings_view.find_row_text(editor_settings::FLY_SPEED_KEY),
            code_editor_command = editor_settings_view.find_row_text("code_editor_command"),
            snapping_translation = editor_settings_view.find_row_text("snapping_steps.translation"),
            snapping_rotation_degrees = editor_settings_view.find_row_text("snapping_steps.rotation_degrees"),
            snapping_scale = editor_settings_view.find_row_text("snapping_steps.scale"),
            history_step_cap = editor_settings_view.find_row_text("history_step_cap"),
            history_memory_budget_mb = editor_settings_view.find_row_text("history_memory_budget_mb"),
            "[test] editor settings"
        );
        info!(
            target: telemetry_target::EDITOR,
            project = editor_settings_view.project_name.as_deref().unwrap_or("-"),
            remembered = editor_settings_view.project_remembered,
            mode = ?editor_settings_view.project_gizmo_settings.mode,
            space = ?editor_settings_view.project_gizmo_settings.space,
            snap_translation_and_scale = ?editor_settings_view.project_gizmo_settings.snap_translation_and_scale,
            snap_angle = ?editor_settings_view.project_gizmo_settings.snap_angle,
            "[test] editor settings project"
        );
    }

    /// Logs the Problems count and the first forty rows, for the suites.
    ///
    /// Each row carries its index in the panel, so a suite can open the row it
    /// matched instead of assuming which row came first. Forty rows is enough
    /// that a build's own warnings cannot push a project's error past the end:
    /// the shared workspace reports its dead code and unused imports before
    /// that error.
    pub(super) fn dump_problems(&mut self) {
        info!(
            target: telemetry_target::EDITOR,
            count = self.notices.problems.len(),
            "[test] problems"
        );
        for (index, row) in self.notices.problems.iter().take(40).enumerate() {
            info!(
                target: telemetry_target::EDITOR,
                module = row.reporter_name.as_str(),
                severity = row.problem.severity.name(),
                file = row.problem.file_path.as_deref().unwrap_or(""),
                line = row.problem.line.unwrap_or(0),
                index = index,
                text = row.problem.message.as_str(),
                "[test] problem row"
            );
        }
    }

    /// Logs the editable resources and their values, for the suites.
    pub(super) fn dump_resources(&mut self) {
        let world = self.host.host_mut().engine_mut().world_mut();
        let resources = world
            .get_resource::<EditorSnapshot>()
            .map(|snapshot| snapshot.resources.clone())
            .unwrap_or_default();
        info!(
            target: telemetry_target::EDITOR,
            count = resources.len(),
            "[test] resources"
        );
        for resource_view in &resources {
            info!(
                target: telemetry_target::EDITOR,
                name = resource_view.name.as_str(),
                label = resource_view.label.as_str(),
                fields = resource_view.fields.len(),
                "[test] resource"
            );
            for field in &resource_view.fields {
                info!(
                    target: telemetry_target::EDITOR,
                    resource = resource_view.name.as_str(),
                    field = field.field_name.as_str(),
                    label = field.label.as_str(),
                    value = inspector::format_field_value_text(&field.field_value).as_str(),
                    "[test] resource field"
                );
            }
        }
    }

    /// Logs the placed rectangle of every scene view, in the main window's
    /// physical pixels, for the suite's scripted clicks. The game view's
    /// rectangle follows when the game window exists.
    pub(super) fn dump_scenes(&mut self) {
        for view in 0..self.views.len() {
            let Some(scene) = &self.views[view] else {
                continue;
            };
            let (origin_x, origin_y) = self.view_origin(view);
            let (width, height) = scene.window.size();
            debug!(
                target: telemetry_target::EDITOR,
                view,
                x = origin_x as i32,
                y = origin_y as i32,
                width,
                height,
                visible = scene.window.visible,
                "scene view rect"
            );
        }
        if let Some(game) = &self.game_surface {
            let (width, height) = game.size();
            debug!(
                target: telemetry_target::EDITOR,
                x = game.origin.0,
                y = game.origin.1,
                width,
                height,
                visible = game.visible,
                "game view rect"
            );
        }
    }

    /// Logs the selected entities, primary last, the selected asset and the
    /// selected elements (`dump selection`).
    ///
    /// An element row carries the world translation the active tool reports for
    /// it, which is how a suite reads what a drag wrote. An element no tool
    /// reports has no transform to show, and its three numbers are `nan`.
    pub(super) fn dump_selection(&mut self) {
        let world = self.host.host_mut().engine_mut().world_mut();
        let (entities, asset, element_kind, elements) = world
            .get_resource::<EditorSelection>()
            .map(|selection| {
                (
                    selection.entities().to_vec(),
                    selection.asset_path().map(str::to_string),
                    selection.elements().kind().to_string(),
                    selection.elements().elements().to_vec(),
                )
            })
            .unwrap_or_default();
        // A copy of the registry, so the report can read the world it lives in.
        let reported_elements: Vec<tools::ToolElement> = match (
            world.get_resource::<tools::ToolRegistry>().cloned(),
            elements.first(),
        ) {
            (Some(registry), Some(first)) => registry.collect_active_elements(first.entity, world),
            _ => Vec::new(),
        };
        info!(
            target: telemetry_target::EDITOR,
            count = entities.len(),
            asset = asset.as_deref().unwrap_or("none"),
            primary = entities
                .last()
                .map(|entity| entity.to_string())
                .unwrap_or_else(|| "none".to_string())
                .as_str(),
            elements = elements.len(),
            "[test] selection"
        );
        for entity in &entities {
            info!(
                target: telemetry_target::EDITOR,
                entity = %entity,
                "[test] selected entity"
            );
        }
        for element in &elements {
            let translation = reported_elements
                .iter()
                .find(|row| row.id == element.id)
                .map(|row| row.transform.translation)
                .unwrap_or([f32::NAN; 3]);
            info!(
                target: telemetry_target::EDITOR,
                entity = %element.entity,
                id = element.id,
                kind = element_kind.as_str(),
                x = translation[0],
                y = translation[1],
                z = translation[2],
                "[test] selected element"
            );
        }
    }

    /// Logs the live standalone types the create dialog offers. A suite reads
    /// the first one to drive a create.
    pub(super) fn dump_standalone_types(&mut self) {
        for standalone_type in &self.standalone_types {
            info!(
                target: telemetry_target::EDITOR,
                type_name = standalone_type.type_name.as_str(),
                display = standalone_type.display_name.as_str(),
                extension = standalone_type.extension.as_str(),
                "[test] standalone type"
            );
        }
    }

    /// Logs the Statistics tab's numbers, for the suites.
    pub(super) fn dump_stats(&mut self) {
        let world = self.host.host_mut().engine_mut().world_mut();
        let Some(shell_state) = world.get_resource::<EditorShellState>() else {
            return;
        };
        let stats = &shell_state.statistics_session;
        info!(
            target: telemetry_target::EDITOR,
            fps = stats.frames_per_second,
            shell_us = stats.shell_mean_microseconds,
            passes = stats.shell_pass_count,
            panels = stats.panel_timings.len(),
            "[test] stats"
        );
        for entry in &stats.panel_timings {
            info!(
                target: telemetry_target::EDITOR,
                name = entry.panel.wire_name(),
                us = entry.mean_microseconds,
                passes = entry.pass_count,
                "[test] stats panel"
            );
        }
    }

    /// Logs every registered system with the state the Systems tab draws, and
    /// puts the engine's pause flag on the count line. This is the tab's exact
    /// data, so a suite can check a toggle or a pause without reading the
    /// tab's pixels.
    pub(super) fn dump_systems(&mut self) {
        let (systems, paused) = {
            let world = self.host.host_mut().engine_mut().world_mut();
            match world.get_resource::<EditorSnapshot>() {
                Some(snapshot) => (snapshot.systems.clone(), snapshot.paused),
                None => (Vec::new(), false),
            }
        };
        info!(
            target: telemetry_target::EDITOR,
            count = systems.len(),
            paused,
            "[test] systems"
        );
        for system in &systems {
            // The access lists travel as one comma-separated field each, so a
            // row stays one log line whatever the system touches.
            let component_reads = system.component_reads.join(", ");
            let component_writes = system.component_writes.join(", ");
            let resource_reads = system.resource_reads.join(", ");
            let resource_writes = system.resource_writes.join(", ");
            info!(
                target: telemetry_target::EDITOR,
                index = system.index,
                name = system.name.as_str(),
                owner = system.owner_label.as_str(),
                enabled = system.enabled,
                hot_patchable = system.hot_patchable,
                ambiguous = system.name_is_ambiguous,
                phase = system.phase.label(),
                order = system.order,
                run_in_edit_mode = system.run_in_edit_mode,
                uses_commands = system.uses_commands,
                component_reads = component_reads.as_str(),
                component_writes = component_writes.as_str(),
                resource_reads = resource_reads.as_str(),
                resource_writes = resource_writes.as_str(),
                "[test] system"
            );
        }
    }

    /// Logs the dock's layout for the suite's assertions: the surface count,
    /// one line per leaf (a dock area that holds a group of tabs) and one line
    /// per popped-out tab.
    pub(super) fn dump_dock(&mut self) {
        let world = self.host.host_mut().engine_mut().world_mut();
        let Some(shell_state) = world.get_resource::<EditorShellState>() else {
            warn!(
                target: telemetry_target::EDITOR,
                "dump needs the shell module's state"
            );
            return;
        };
        let surfaces = shell_state.dock.state().surfaces_count();
        info!(
            target: telemetry_target::EDITOR,
            surfaces,
            "egui dock dump"
        );
        // One line per leaf, so a suite can tell a restored layout from the
        // default. A leaf line names the tabs its group holds and which one is
        // in front.
        let leaves: Vec<(usize, usize, String, String)> = shell_state
            .dock
            .state()
            .iter_all_nodes()
            .filter_map(|(path, node)| match node {
                pill_editor_core::egui_dock::Node::Leaf(leaf) => {
                    let panel_names = leaf
                        .tabs
                        .iter()
                        .map(|tab| tab.wire_name())
                        .collect::<Vec<_>>()
                        .join(",");
                    let active_panel_name = leaf
                        .tabs
                        .get(leaf.active.0)
                        .map_or_else(String::new, |tab| tab.wire_name().to_string());
                    Some((path.surface.0, path.node.0, active_panel_name, panel_names))
                }
                _ => None,
            })
            .collect();
        for (surface, node, active_panel_name, panel_names) in leaves {
            info!(
                target: telemetry_target::EDITOR,
                surface,
                node,
                active = %active_panel_name,
                panels = %panel_names,
                "egui dock leaf"
            );
        }
        // Popped-out tabs are not in the tree, so they get their own lines.
        // A suite reads which tabs left the dock and which came back.
        let popouts: Vec<String> = shell_state
            .dock
            .popouts()
            .iter()
            .map(|tab| tab.wire_name())
            .collect();
        for tab in popouts {
            info!(
                target: telemetry_target::EDITOR,
                panel = tab.as_str(),
                "egui dock popout"
            );
        }
    }

    /// Logs the theme the editor paints with (`dump theme`): the layers it was
    /// merged from, the generation that produced it, and the accent, panel and
    /// corner values it resolved. It then logs a `[test] editor tokens` line
    /// with a few of the editor section's tokens. That line's
    /// `installed_panel_title_icon_gap` is read from the record the shell
    /// installed, which lays out its tab titles every frame.
    ///
    /// These are the values the executable hands the shell, so a suite can
    /// check a layer change without reading the tab's pixels.
    pub(super) fn dump_theme(&mut self) {
        let user_layer_path = self
            .theme_layers
            .iter()
            .find(|layer_info| layer_info.layer == ThemeLayer::User)
            .map_or("none", ThemeLayerSource::path_text);
        info!(
            target: telemetry_target::EDITOR,
            layers = %format_layer_names(&self.theme_layers),
            user = %user_layer_path,
            generation = self.theme_generation,
            accent = %self.theme.palette.accent.hex(),
            panel = %self.theme.palette.panel.hex(),
            corner = self.theme.shape.corner_radius,
            "[test] theme"
        );
        let editor_tokens = &self.theme.editor;
        info!(
            target: telemetry_target::EDITOR,
            generation = self.theme_generation,
            row_height = editor_tokens.metrics.row_height,
            tab_height = editor_tokens.dock.tab_height,
            menu_bar_height = editor_tokens.menu_bar.height,
            toolbar_item_height = editor_tokens.toolbar.item_height,
            line_hover = %editor_tokens.palette.line_hover.hex(),
            panel_title_icon_gap = editor_tokens.panel_title.icon_gap,
            installed_panel_title_icon_gap =
                pill_editor_core::style::editor_tokens().panel_title.icon_gap,
            "[test] editor tokens"
        );
    }

    /// Logs the active viewport, the interaction state, the hovered handle and
    /// every view's camera. These are the inputs to navigation and viewport
    /// routing, and a suite can read them with no pixel clicks.
    pub(super) fn dump_viewport(&mut self) {
        let hovered_handle_text = self
            .hovered_handle
            .map(|handle| handle.to_string())
            .unwrap_or_else(|| "-".to_string());
        // The shell's own frame counter. A suite that waits for "a frame ran
        // since N" asks for one dump instead of waiting for the rows
        // heartbeat, which prints once every 212 frames.
        let frame = self
            .host
            .host_mut()
            .engine_mut()
            .world_mut()
            .get_resource::<EditorShellState>()
            .map_or(0, |state| state.frame_index);
        info!(
            target: telemetry_target::EDITOR,
            active = self.active_view_index,
            interaction = self.interaction_name(),
            hovered = hovered_handle_text.as_str(),
            keymap = %self.keymap,
            frame,
            "[test] viewport"
        );
        // The value a callback reads: the same state, published as a resource
        // at the frame boundary, with the pointer in logical points. A suite
        // that moves the pointer and dumps again proves the publish, not just
        // the runner's own fields.
        let published_viewport = self
            .host
            .host_mut()
            .engine_mut()
            .world()
            .get_resource::<EditorViewportState>()
            .copied()
            .unwrap_or_default();
        let pointer_text = published_viewport
            .pointer_position_in_view
            .map(|(x, y)| format!("{x:.1},{y:.1}"))
            .unwrap_or_else(|| "-".to_string());
        let rect_text = published_viewport
            .active_view_rect
            .map(|rect| {
                format!(
                    "{:.1},{:.1},{:.1},{:.1}",
                    rect.x, rect.y, rect.width, rect.height
                )
            })
            .unwrap_or_else(|| "-".to_string());
        info!(
            target: telemetry_target::EDITOR,
            active = published_viewport.active_view_index.map_or(-1, |view| view as i64),
            pointer = pointer_text.as_str(),
            rect = rect_text.as_str(),
            views = published_viewport.view_count,
            "[test] viewport state"
        );
        for (view, smoothed_camera) in self.cameras.iter().enumerate().take(self.views.len()) {
            let camera = smoothed_camera.displayed();
            let eye = camera.eye();
            let pivot = camera.pivot;
            info!(
                target: telemetry_target::EDITOR,
                view,
                eye = format!("{:.3},{:.3},{:.3}", eye[0], eye[1], eye[2]).as_str(),
                pivot = format!("{:.3},{:.3},{:.3}", pivot[0], pivot[1], pivot[2]).as_str(),
                distance = camera.distance,
                yaw = camera.yaw,
                pitch = camera.pitch,
                settled = smoothed_camera.is_settled(),
                "[test] viewport camera"
            );
        }
    }

    /// Logs the panel windows on screen, for the suites.
    pub(super) fn dump_windows(&mut self) {
        let world = self.host.host_mut().engine_mut().world_mut();
        let windows = world
            .get_resource::<EditorShellState>()
            .map(|state| state.panel_windows.windows.clone())
            .unwrap_or_default();
        info!(
            target: telemetry_target::EDITOR,
            count = windows.len(),
            "[test] windows"
        );
        for window in &windows {
            info!(
                target: telemetry_target::EDITOR,
                id = window.id.as_str(),
                source = window.source.as_str(),
                slot = window.slot,
                modal = window.modal,
                "[test] window"
            );
        }
    }

    /// Injects a full left click at a point of the window's client area, in
    /// the window's physical pixels.
    ///
    /// The click enters through the same input path as a real one, so the
    /// shell's egui pass sees it first: an overlay widget under the point takes
    /// it, and a point with no widget reaches the scene. The press and the
    /// release arrive in one input frame. The engine reports both edges of
    /// that frame, and the egui bridge passes them on in order.
    pub(super) fn inject_click(&mut self, x: f32, y: f32) {
        // Step 1: Queue the press and the release, as one input frame.
        let position = pill_core::math::Vector2f::new(x, y);
        self.queue_input(InputEvent::CursorMoved { position });
        self.queue_input(InputEvent::MouseButton {
            button: MouseButton::Left,
            state: ButtonState::Pressed,
        });
        self.queue_input(InputEvent::MouseButton {
            button: MouseButton::Left,
            state: ButtonState::Released,
        });
        info!(
            target: telemetry_target::EDITOR,
            x,
            y,
            "click injected"
        );
        // Step 2: A click inside a visible scene viewport that the shell's own
        // UI does not own activates that view and sends the same press a
        // window event sends, so the viewport reports what is under the point.
        // The pick moves the shared selection, and the outline follows it. An
        // overlay region - a chip, the viewport toolbar or an open menu - and
        // the margin the composition overlay adds to the view's window both
        // belong to the UI, not the scene.
        if let Some(view) = self.find_scene_view_at((x, y)) {
            let (origin_x, origin_y) = self.view_origin(view);
            info!(
                target: telemetry_target::EDITOR,
                view,
                x,
                y,
                "scene view click"
            );
            // A scripted click is a press and a release in one command.
            // The pick answers later, with the button already up, so a
            // handle under the point does not start a drag.
            self.activate_view(view);
            self.press_scene(view, x - origin_x, y - origin_y);
            self.release_scene(view);
        }
    }

    /// Injects a keyboard chord through the same input path a real key enters:
    /// the modifiers, the press, the typed text and the release, in the order
    /// a window reports them.
    ///
    /// The editor's own tool shortcuts read winit events, not the engine's
    /// input stream, so the chord also runs the handler a real press runs.
    /// Without that, `key w` would reach the shell but never switch the tool.
    pub(super) fn inject_key(&mut self, chord: &KeyChord) {
        // Step 1: Queue the modifiers, the press, the typed text and the
        // release, in the order a window reports them.
        let held_modifiers = EngineModifiers {
            shift: chord.has_shift_key,
            control: chord.has_control_key,
            alt: chord.has_alt_key,
            super_key: chord.has_super_key,
        };
        self.queue_input(InputEvent::ModifiersChanged {
            modifiers: held_modifiers,
        });
        self.queue_input(InputEvent::Key {
            key: chord.key,
            state: ButtonState::Pressed,
        });
        if let Some(character) = chord.typed_character() {
            self.queue_input(InputEvent::TextInput {
                text: character.to_string(),
            });
        }
        self.queue_input(InputEvent::Key {
            key: chord.key,
            state: ButtonState::Released,
        });
        // The chord releases its modifiers as it ends, so a later injection
        // does not inherit a held Control from this one.
        self.queue_input(InputEvent::ModifiersChanged {
            modifiers: EngineModifiers {
                shift: false,
                control: false,
                alt: false,
                super_key: false,
            },
        });
        info!(
            target: telemetry_target::EDITOR,
            chord = chord.label().as_str(),
            "key injected"
        );
        // Step 2: Run the command the chord stands for. A real press runs the
        // same one: the command the keybinding registry resolves, with the
        // modifiers the chord named.
        self.run_bound_command(
            chord.key,
            EngineModifiers {
                shift: chord.has_shift_key,
                control: chord.has_control_key,
                alt: chord.has_alt_key,
                super_key: chord.has_super_key,
            },
        );
    }

    /// Injects a full right click at a point of the window's client area,
    /// through the same input path a real click enters.
    ///
    /// The shell's egui pass hit-tests and routes it, so a context menu opens
    /// over whatever is under the pointer. It never reaches the scene.
    pub(super) fn inject_rclick(&mut self, x: f32, y: f32) {
        let position = pill_core::math::Vector2f::new(x, y);
        self.queue_input(InputEvent::CursorMoved { position });
        self.queue_input(InputEvent::MouseButton {
            button: MouseButton::Right,
            state: ButtonState::Pressed,
        });
        self.queue_input(InputEvent::MouseButton {
            button: MouseButton::Right,
            state: ButtonState::Released,
        });
        info!(
            target: telemetry_target::EDITOR,
            x,
            y,
            "right click injected"
        );
    }

    /// Returns the viewport interaction state's name. Only one owner holds the
    /// pointer at a time, so the dump can say which one has it.
    pub(super) fn interaction_name(&self) -> &'static str {
        if self.camera_drag.is_some() {
            return "navigating";
        }
        match self.gizmo_drag.as_ref().map(|drag| drag.handle_kind) {
            Some(HandleKind::Plane { .. }) => "dragging-plane",
            Some(HandleKind::Axis { .. }) => "dragging-axis",
            Some(HandleKind::AllAxesScale) => "dragging-all-axes",
            None if self.hovered_handle.is_some() => "hovering",
            None => "idle",
        }
    }

    /// Runs the scripted commands appended since the last frame.
    ///
    /// The grammar lives in [`pill_editor_core::scripted`]. This parses each
    /// line and dispatches it, and a line that does not parse is refused at
    /// once, so a suite sees the failure instead of waiting out a timeout.
    ///
    /// The commands one line queued are applied before the next line runs. A
    /// suite's append reaches the loop as one batch, so without that order a
    /// line that edits and then reads would see the value from before its own
    /// edit.
    pub(super) fn poll_test_channel(&mut self) {
        // Step 1: Read the batch the channel appended.
        let scripted_lines = match &mut self.test_channel {
            Some(channel) => channel.poll(),
            None => return,
        };
        // Step 2: Parse and run each line, then apply what it queued.
        for line in scripted_lines {
            // A scripted line arrives between frames. The loop must not stay
            // asleep over it.
            self.demand.scripted_command_arrived = true;
            match ScriptedCommand::parse(&line) {
                Ok(command) => self.run_scripted(&line, command),
                Err(error) => reject_scripted_command(&line, &error.reason),
            }
            self.apply_pending_commands();
        }
    }

    /// Queues one scripted event for the engine and for the shell's own list.
    ///
    /// A scripted click or key stands in for a user's, so the UI has to see it
    /// the way a real event arrives, through the shell's list. The game still
    /// receives what a user's event would.
    pub(super) fn queue_input(&mut self, event: InputEvent) {
        if let InputEvent::CursorMoved { position } = event {
            // The scripted pointer is the shell's pointer too, so the position
            // the next frame starts from must match what the shell just saw.
            self.shell_cursor = Some(position);
        }
        if let InputEvent::MouseButton {
            button: MouseButton::Left,
            state,
        } = &event
        {
            // A scripted press anchors a caption-strip resize the same way a
            // real one does.
            self.track_left_button(*state);
        }
        self.host
            .host_mut()
            .engine_mut()
            .push_input_event(event.clone());
        self.shell_events.push(event);
    }

    /// Runs one parsed scripted command.
    ///
    /// The matching here holds no grammar: each arm names the action it
    /// queues, so the verbs and their arguments are parsed in one place, the
    /// core parser.
    pub(super) fn run_scripted(&mut self, scripted_line: &str, command: ScriptedCommand) {
        match command {
            ScriptedCommand::Quit => {
                info!(target: telemetry_target::EDITOR, "quit requested");
                self.request_quit();
            }
            ScriptedCommand::Undock(tab) => self.undock_panel(tab),
            ScriptedCommand::ActivatePanel(tab) => self.activate_panel(tab),
            ScriptedCommand::Palette(request) => self.scripted_palette(request),
            ScriptedCommand::ConsoleFilter(level) => self.scripted_console_filter(&level),
            ScriptedCommand::ConsoleLevels(level_names_text) => {
                self.scripted_console_levels(&level_names_text)
            }
            ScriptedCommand::ConsoleChannels(channel_names_text) => {
                self.scripted_console_channels(&channel_names_text)
            }
            ScriptedCommand::ConsoleClear => self.scripted_console_clear(),
            ScriptedCommand::ConsoleSearch(text) => self.scripted_console_search(text),
            ScriptedCommand::ProblemOpen(index) => self.scripted_problem_open(index),
            ScriptedCommand::SafeModeRetry => self.retry_shell_module(),
            ScriptedCommand::PanelUnload(source) => self.scripted_panel_unload(&source),
            ScriptedCommand::PanelRestore(source) => self.scripted_panel_restore(&source),
            ScriptedCommand::PanelWindow { slot, id } => self.scripted_panel_window(slot, &id),
            ScriptedCommand::PanelField {
                component,
                field,
                value,
            } => reject_failed_scripted_step(
                scripted_line,
                self.scripted_panel_field(&component, &field, &value),
            ),
            ScriptedCommand::Command { id, target } => reject_failed_scripted_step(
                scripted_line,
                self.scripted_command_invocation(&id, &target),
            ),
            ScriptedCommand::Click { x, y } => self.inject_click(x, y),
            ScriptedCommand::RightClick { x, y } => self.inject_rclick(x, y),
            ScriptedCommand::Drag { from, to } => reject_failed_scripted_step(
                scripted_line,
                self.start_scripted_drag(from, to, false),
            ),
            ScriptedCommand::DragHold { from, to } => {
                reject_failed_scripted_step(scripted_line, self.start_scripted_drag(from, to, true))
            }
            ScriptedCommand::DragRelease => match self.scripted_drag.as_mut() {
                Some(drag) => drag.is_held = false,
                None => reject_scripted_command(scripted_line, "no scripted drag is held"),
            },
            ScriptedCommand::GizmoDrag { target, delta } => {
                match self.scripted_gizmo_handle(&target) {
                    Some(handle) => self.start_synthetic_gizmo_drag(handle, Some(delta)),
                    None => reject_scripted_command(
                        scripted_line,
                        "gizmo drag needs a known axis or plane",
                    ),
                }
            }
            ScriptedCommand::DragElement { id, delta } => {
                reject_failed_scripted_step(scripted_line, self.scripted_drag_element(id, delta))
            }
            ScriptedCommand::ElementMenu { item } => {
                reject_failed_scripted_step(scripted_line, self.scripted_element_menu(&item))
            }
            ScriptedCommand::GizmoPress { target } => match self.scripted_gizmo_handle(&target) {
                Some(handle) => self.start_synthetic_gizmo_drag(handle, None),
                None => reject_scripted_command(
                    scripted_line,
                    "gizmo press needs a known axis or plane",
                ),
            },
            ScriptedCommand::GizmoRelease => {
                reject_failed_scripted_step(scripted_line, self.scripted_gizmo_release())
            }
            ScriptedCommand::GizmoTool(mode) => self.set_gizmo_tool(mode),
            ScriptedCommand::GBuffer(view) => self.set_gbuffer_debug_view(view),
            ScriptedCommand::Key(chord) => self.inject_key(&chord),
            ScriptedCommand::Dump(dump) => match dump {
                Dump::Dock => self.dump_dock(),
                Dump::Scenes => self.dump_scenes(),
                Dump::Viewport => self.dump_viewport(),
                Dump::Grid => self.dump_grid(),
                Dump::RenderGraph => self.dump_render_graph(),
                Dump::GBuffer => self.dump_gbuffer(),
                Dump::Gizmos => self.dump_gizmos(),
                Dump::Icons { probe } => self.dump_icons(probe.as_deref()),
                Dump::Cameras => self.dump_cameras(),
                Dump::Play => self.dump_play(),
                Dump::Assets => self.dump_assets(),
                Dump::Browser => self.dump_browser(),
                Dump::StandaloneTypes => self.dump_standalone_types(),
                Dump::Systems => self.dump_systems(),
                Dump::Tools => self.dump_tools(),
                Dump::Elements => self.dump_elements(),
                Dump::EditorSettings => self.dump_editor_settings(),
                Dump::ProjectSettings => self.dump_project_settings(),
                Dump::Theme => self.dump_theme(),
                Dump::Console => self.dump_console(),
                Dump::Problems => self.dump_problems(),
                Dump::Stats => self.dump_stats(),
                Dump::Cadence => self.dump_cadence(),
                Dump::Panels => self.dump_panels(),
                Dump::Windows => self.dump_windows(),
                Dump::Resources => self.dump_resources(),
                Dump::Entities => self.dump_entities(),
                Dump::Selection => self.dump_selection(),
                Dump::EditorUiDebugger => self.dump_ui_debugger(),
                Dump::Field {
                    entity,
                    component,
                    field,
                } => self.dump_field(&entity, &component, &field),
            },
            ScriptedCommand::Browser(folder) => self.scripted_browser(&folder),
            ScriptedCommand::Camera { navigation, delta } => {
                self.scripted_camera(navigation, delta.0, delta.1)
            }
            ScriptedCommand::CameraZoom(lines) => self.zoom_camera(self.active_view_index, lines),
            ScriptedCommand::CameraFlight { action } => {
                reject_failed_scripted_step(scripted_line, self.scripted_camera_flight(action))
            }
            ScriptedCommand::Hover { view, x, y } => {
                reject_failed_scripted_step(scripted_line, self.scripted_hover(view, x, y))
            }
            ScriptedCommand::HoverUi { x, y } => self.scripted_hover_ui(x, y),
            ScriptedCommand::Drop(path) => self.drop_files(vec![std::path::PathBuf::from(path)]),
            ScriptedCommand::HoverFile(path) => self.preview_drop(std::path::Path::new(&path)),
            ScriptedCommand::DragOut(path) => self.start_drag_out(&path, false),
            ScriptedCommand::SelectAsset(path) => self.scripted_select_asset(&path),
            ScriptedCommand::SelectEntity(entity_text) => reject_failed_scripted_step(
                scripted_line,
                self.scripted_select_entity(&entity_text),
            ),
            ScriptedCommand::SelectAdd(entity_text) => reject_failed_scripted_step(
                scripted_line,
                self.scripted_select_extend(&entity_text, SelectionClick::Add),
            ),
            ScriptedCommand::SelectRange(entity_text) => reject_failed_scripted_step(
                scripted_line,
                self.scripted_select_extend(&entity_text, SelectionClick::Range),
            ),
            ScriptedCommand::SelectResource(name) => self.scripted_select_resource(&name),
            ScriptedCommand::UiDebugger(request) => self.scripted_ui_debugger(request),
            ScriptedCommand::Tool(name) => {
                reject_failed_scripted_step(scripted_line, self.scripted_tool(name))
            }
            ScriptedCommand::Extensions { enabled } => self.scripted_extensions(enabled),
            ScriptedCommand::SelectElement { ids, add } => {
                reject_failed_scripted_step(scripted_line, self.scripted_select_elements(ids, add))
            }
            ScriptedCommand::EditResource {
                resource,
                field,
                value,
            } => reject_failed_scripted_step(
                scripted_line,
                self.scripted_edit_resource(&resource, &field, &value),
            ),
            ScriptedCommand::Toolbar(action) => self.scripted_toolbar(action),
            ScriptedCommand::SceneNew => self.scripted_scene(EditorCommand::SceneNew),
            ScriptedCommand::SceneOpen(path) => {
                self.scripted_scene(EditorCommand::SceneOpen { path })
            }
            ScriptedCommand::SceneSave(path) => match path {
                Some(path) => self.scripted_scene(EditorCommand::SceneSaveAs { path }),
                None => self.scripted_scene(EditorCommand::SceneSave),
            },
            ScriptedCommand::SceneReplaceFile => {
                self.scripted_scene(EditorCommand::SceneReplaceFile)
            }
            ScriptedCommand::SceneKeepOpen => self.scripted_scene(EditorCommand::SceneKeepOpen),
            ScriptedCommand::SceneRecover => self.scripted_scene(EditorCommand::SceneRecover),
            ScriptedCommand::SceneDiscardRecovery => {
                self.scripted_scene(EditorCommand::SceneDiscardRecovery)
            }
            ScriptedCommand::DialogSetName(text) => self.scripted_dialog_set_name(&text),
            ScriptedCommand::DialogSubmit => self.scripted_dialog_submit(),
            ScriptedCommand::EditAsset(edit) => self.scripted_asset_edit(edit),
            ScriptedCommand::PickEntity {
                entity,
                component,
                field,
            } => reject_failed_scripted_step(
                scripted_line,
                self.scripted_pick_entity(&entity, &component, &field),
            ),
            ScriptedCommand::EditSet {
                entity,
                component,
                field,
                value,
            } => reject_failed_scripted_step(
                scripted_line,
                self.scripted_edit_set(&entity, &component, &field, &value),
            ),
            ScriptedCommand::EditArray {
                entity,
                component,
                field,
                index,
                value,
            } => reject_failed_scripted_step(
                scripted_line,
                self.scripted_edit_array(&entity, &component, &field, index, &value),
            ),
            ScriptedCommand::EditSelection {
                component,
                field,
                value,
            } => reject_failed_scripted_step(
                scripted_line,
                self.scripted_edit_selection(&component, &field, &value),
            ),
            ScriptedCommand::EditAssetSettings { path, key, value } => reject_failed_scripted_step(
                scripted_line,
                self.scripted_asset_settings(&path, &key, &value),
            ),
            ScriptedCommand::EditSystem { index, enabled } => {
                self.scripted_edit_system(index, enabled)
            }
            ScriptedCommand::EditEditorSetting { key, value } => {
                self.scripted_edit_editor_setting(&key, &value)
            }
            ScriptedCommand::PreviewEditorSetting { key, value } => {
                self.scripted_preview_editor_setting(&key, &value)
            }
            ScriptedCommand::EditProjectSetting { path, value, local } => {
                reject_failed_scripted_step(
                    scripted_line,
                    self.scripted_edit_project_setting(&path, &value, local),
                )
            }
            ScriptedCommand::ResetProjectSetting { path } => reject_failed_scripted_step(
                scripted_line,
                self.scripted_reset_project_setting(&path),
            ),
            ScriptedCommand::EditComponent {
                entity,
                component,
                add,
            } => reject_failed_scripted_step(
                scripted_line,
                self.scripted_component_edit(&entity, &component, add),
            ),
            ScriptedCommand::Undo => self.scripted_undo(),
            ScriptedCommand::Redo => self.scripted_redo(),
            ScriptedCommand::Copy => self.queue_clipboard_action(ClipboardAction::Copy),
            ScriptedCommand::Cut => self.queue_clipboard_action(ClipboardAction::Cut),
            ScriptedCommand::Paste => self.queue_clipboard_action(ClipboardAction::Paste),
            ScriptedCommand::PauseToggle => self.scripted_pause_toggle(),
            ScriptedCommand::Play => self.scripted_play(),
            ScriptedCommand::Stop => self.scripted_stop(),
            ScriptedCommand::PlayToggle => self.scripted_play_toggle(),
            ScriptedCommand::GameInputCapture => {
                reject_failed_scripted_step(scripted_line, self.scripted_game_input_capture())
            }
            ScriptedCommand::GameInputRelease => self.scripted_game_input_release(),
            ScriptedCommand::NewSceneView => {
                reject_failed_scripted_step(scripted_line, self.scripted_new_scene_view())
            }
            ScriptedCommand::ResetLayout => self.reset_layout(),
            ScriptedCommand::ResetFactorySettings => self.reset_factory_settings(),
            ScriptedCommand::Popout { panel, redock } => {
                reject_failed_scripted_step(scripted_line, self.scripted_popout(panel, redock))
            }
            ScriptedCommand::Step => self.scripted_step(),
            ScriptedCommand::EntityCreate => self.scripted_entity_create(),
            ScriptedCommand::EntityDelete => self.scripted_entity_delete(),
            ScriptedCommand::SnapToggle => {
                let gizmo_settings = self.gizmo_settings();
                let next_snapping = !gizmo_settings.is_snapping(gizmo_settings.mode);
                self.scripted_gizmo_tool(None, None, Some(next_snapping), Some(next_snapping))
            }
            ScriptedCommand::SpaceToggle => self.scripted_space_cycle(),
        }
    }

    /// Queues one `edit asset` command as the recorded edit the Assets tab's
    /// actions also queue.
    pub(super) fn scripted_asset_edit(&mut self, asset_edit: AssetEdit) {
        let (edit_command, label) = match asset_edit {
            AssetEdit::Create {
                type_name,
                folder,
                name,
            } => (
                EditorCommand::CreateStandaloneAsset {
                    folder: if folder == "-" { String::new() } else { folder },
                    name: name.clone(),
                    type_name,
                    overwrite: None,
                },
                format!("create asset {name}"),
            ),
            AssetEdit::Delete { path } => (
                EditorCommand::DeleteAssetFile { path: path.clone() },
                format!("delete asset {path}"),
            ),
            AssetEdit::Move { from, to } => (
                EditorCommand::MoveAssetFile {
                    from: from.clone(),
                    to,
                },
                format!("move asset {from}"),
            ),
            AssetEdit::Meta { path } => (
                EditorCommand::WriteAssetMeta { path: path.clone() },
                format!("write meta {path}"),
            ),
        };
        let world = self.host.host_mut().engine_mut().world_mut();
        if let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() {
            pending.push_recorded(vec![edit_command], label, None);
        }
    }

    /// Runs one scripted asset-settings edit (`edit asset-settings <path>
    /// <key> <value>`). It queues the same recorded `SetAssetSettings` batch
    /// the Inspector's settings rows queue. The text is parsed against the
    /// kind of the value the key path holds today.
    ///
    /// # Errors
    ///
    /// Returns a message when the key path is malformed, when the asset at
    /// `path` has no settings document, when the text is not a value of that
    /// kind, or when the key path cannot be reached in the document.
    pub(super) fn scripted_asset_settings(
        &mut self,
        asset_path: &str,
        key: &str,
        value_text: &str,
    ) -> Result<(), String> {
        let key_path = inspector::parse_settings_key_path(key)?;
        let Some(document) = self.read_asset_settings(asset_path) else {
            return Err(format!(
                "no asset at '{asset_path}' has a settings document"
            ));
        };
        // A leaf the document does not hold yet is read as text. That happens
        // for a slot with no reference yet, whose picker value is a guid
        // string.
        let leaf_kind = inspector::find_settings_leaf(&document, &key_path)
            .cloned()
            .unwrap_or_else(|| serde_json::Value::String(String::new()));
        let parsed_value = inspector::parse_settings_value(value_text, &leaf_kind)?;
        let mut patched_document = document;
        // The same inserting rule the Inspector's settings rows use.
        inspector::patch_or_insert_settings_leaf(&mut patched_document, &key_path, parsed_value)?;
        self.queue_settings_value(asset_path, key, patched_document);
        Ok(())
    }

    /// Opens a folder in the Assets tab's browser (`root` opens the asset
    /// root), through the shell's session state. It stands in for a click in
    /// the folder tree.
    pub(super) fn scripted_browser(&mut self, folder: &str) {
        let folder = if folder == "root" { "" } else { folder };
        let world = self.host.host_mut().engine_mut().world_mut();
        let Some(shell_state) = world.get_resource_mut::<EditorShellState>() else {
            warn!(
                target: telemetry_target::EDITOR,
                "browser navigation needs the shell module's state"
            );
            return;
        };
        if !shell_state.browser.open_folder(folder) {
            info!(
                target: telemetry_target::EDITOR,
                folder,
                "browser folder unchanged"
            );
        }
    }

    /// Drives one step of a scene view's RMB free-fly gesture through the
    /// executable's own entry points, for the suites.
    pub(super) fn scripted_camera_flight(
        &mut self,
        action: CameraFlightAction,
    ) -> Result<(), String> {
        match action {
            CameraFlightAction::Press { x, y } => {
                let press_view = self
                    .find_scene_view_at((x, y))
                    .ok_or_else(|| "camera fly press needs a point in a scene view".to_string())?;
                let (press_origin_x, press_origin_y) = self.view_origin(press_view);
                let point = (x - press_origin_x, y - press_origin_y);
                self.activate_view(press_view);
                self.scene_cursor[press_view] = Some(point);
                self.begin_flight_press(press_view, point);
                Ok(())
            }
            CameraFlightAction::Move { x, y } => {
                let move_view = self
                    .find_scene_view_at((x, y))
                    .ok_or_else(|| "camera fly move needs a point in a scene view".to_string())?;
                let (move_origin_x, move_origin_y) = self.view_origin(move_view);
                self.scene_pointer_moved(move_view, (x - move_origin_x, y - move_origin_y));
                Ok(())
            }
            CameraFlightAction::Release => {
                self.finish_flight();
                Ok(())
            }
            CameraFlightAction::Wheel { lines: wheel_lines } => {
                let wheel_view = self.active_view_index;
                if !self.change_flight_speed(wheel_view, wheel_lines) {
                    return Err(
                        "camera fly wheel needs an RMB flight in the active view".to_string()
                    );
                }
                Ok(())
            }
            CameraFlightAction::Keys { axes } => {
                self.flight_keys.set_axes(FlyAxes {
                    forward_axis: axes[0],
                    right_axis: axes[1],
                    up_axis: axes[2],
                });
                Ok(())
            }
        }
    }

    /// Applies a scripted camera gesture to the active viewport, through the
    /// same math a drag uses.
    pub(super) fn scripted_camera(
        &mut self,
        navigation: CameraNavigation,
        delta_x: f32,
        delta_y: f32,
    ) {
        let view = self.active_view_index;
        self.apply_camera_gesture(view, navigation, delta_x, delta_y);
        info!(
            target: telemetry_target::EDITOR,
            view,
            navigation = camera_navigation_name(navigation),
            "camera gesture applied"
        );
    }

    /// Runs one clipboard command, for its chord and for the scripted
    /// `command editor.copy/cut/paste`. It queues the same request the Edit
    /// menu's rows queue.
    pub(super) fn queue_clipboard_action(&mut self, action: ClipboardAction) {
        let world = self.host.host_mut().engine_mut().world_mut();
        let selection = world
            .get_resource::<EditorSelection>()
            .cloned()
            .unwrap_or_default();
        let snapshot = world
            .get_resource::<EditorSnapshot>()
            .cloned()
            .unwrap_or_default();
        let summary = match world.get_resource_mut::<EditorClipboard>() {
            Some(clipboard) => clipboard::queue_request(clipboard, action, &selection, &snapshot),
            None => None,
        };
        info!(
            target: telemetry_target::EDITOR,
            action = match action {
                ClipboardAction::Copy => "copy",
                ClipboardAction::Cut => "cut",
                ClipboardAction::Paste => "paste",
            },
            payload = summary.as_deref().unwrap_or("nothing"),
            "clipboard queued"
        );
    }

    /// Runs `edit add <entity> <component>` or `edit remove <entity>
    /// <component>` from the scripted channel. It queues the same recorded
    /// component attach or detach the Inspector's menu items queue.
    ///
    /// # Errors
    ///
    /// Returns a message when the display handle names no entity or the
    /// component name resolves to no component.
    pub(super) fn scripted_component_edit(
        &mut self,
        entity_text: &str,
        component_text: &str,
        add: bool,
    ) -> Result<(), String> {
        let world = self.host.host_mut().engine_mut().world_mut();
        let Some(entity) = resolve_display_entity(world, entity_text) else {
            return Err(format!("no entity named '{entity_text}'"));
        };
        let Some(component) = resolve_component_name(world, component_text) else {
            return Err(format!("no component named '{component_text}'"));
        };
        let (edit, label) = if add {
            inspector::build_component_add(entity, &component)
        } else {
            inspector::build_component_remove(entity, &component)
        };
        if let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() {
            pending.push_recorded(vec![edit], label, None);
        }
        info!(
            target: telemetry_target::EDITOR,
            component = component.as_str(),
            add,
            "component edit queued"
        );
        Ok(())
    }

    /// Runs `console filter <level>`, which sets the Console tab's level
    /// toggles to that level and every level above it. The next frame applies
    /// the set to the history.
    pub(super) fn scripted_console_filter(&mut self, level: &str) {
        let Some(console_level) = pill_editor_core::console::parse_level_name(level) else {
            debug!(
                target: telemetry_target::EDITOR,
                level,
                "console filter ignored"
            );
            return;
        };
        let world = self.host.host_mut().engine_mut().world_mut();
        if let Some(state) = world.get_resource_mut::<EditorShellState>() {
            state.console_filters.levels =
                pill_editor_core::console::ConsoleLevels::from_minimum_level(console_level);
        }
        info!(
            target: telemetry_target::EDITOR,
            level,
            "console filter"
        );
    }

    /// Runs `console levels <list>`, which sets the Console tab's level
    /// toggles to the comma-separated list.
    pub(super) fn scripted_console_levels(&mut self, level_names_text: &str) {
        let Some(levels) = pill_editor_core::console::ConsoleLevels::parse(level_names_text) else {
            debug!(
                target: telemetry_target::EDITOR,
                levels = level_names_text,
                "console levels ignored"
            );
            return;
        };
        let world = self.host.host_mut().engine_mut().world_mut();
        if let Some(state) = world.get_resource_mut::<EditorShellState>() {
            state.console_filters.levels = levels;
        }
        info!(
            target: telemetry_target::EDITOR,
            levels = level_names_text,
            "console levels"
        );
    }

    /// Runs `console channels <list>`, which sets the Console tab's channel
    /// toggles to the comma-separated list.
    pub(super) fn scripted_console_channels(&mut self, channel_names_text: &str) {
        let Some(channels) = pill_editor_core::console::ConsoleChannels::parse(channel_names_text)
        else {
            debug!(
                target: telemetry_target::EDITOR,
                channels = channel_names_text,
                "console channels ignored"
            );
            return;
        };
        let world = self.host.host_mut().engine_mut().world_mut();
        if let Some(state) = world.get_resource_mut::<EditorShellState>() {
            state.console_filters.channels = channels;
        }
        info!(
            target: telemetry_target::EDITOR,
            channels = channel_names_text,
            "console channels"
        );
    }

    /// Runs `console clear`, which asks for the console's history to be
    /// emptied and drops the line selection. The next frame empties it.
    pub(super) fn scripted_console_clear(&mut self) {
        let world = self.host.host_mut().engine_mut().world_mut();
        if let Some(state) = world.get_resource_mut::<EditorShellState>() {
            state.console_session.clear_requested = true;
            state.console_session.selection.clear();
        }
        info!(target: telemetry_target::EDITOR, "console clear");
    }

    /// Runs `console search <text>`, which sets the Console tab's substring
    /// filter.
    pub(super) fn scripted_console_search(&mut self, search_text: String) {
        let world = self.host.host_mut().engine_mut().world_mut();
        if let Some(state) = world.get_resource_mut::<EditorShellState>() {
            state.console_filters.search_text = search_text.clone();
        }
        info!(
            target: telemetry_target::EDITOR,
            search = search_text.as_str(),
            "console search"
        );
    }

    /// Sets the open dialog's name field, as typing into the window's text
    /// field does.
    pub(super) fn scripted_dialog_set_name(&mut self, dialog_name: &str) {
        let world = self.host.host_mut().engine_mut().world_mut();
        if let Some(state) = world.get_resource_mut::<EditorShellState>() {
            match state.asset_dialog.as_mut() {
                Some(AssetDialog::Create { name: field, .. })
                | Some(AssetDialog::Rename { name: field, .. }) => {
                    *field = dialog_name.to_string();
                }
                None => warn!(
                    target: telemetry_target::EDITOR,
                    "dialog set without an open dialog"
                ),
            }
        }
    }

    /// Runs the open dialog's submit button.
    ///
    /// The dialog is taken out of the session, submitted, and put back,
    /// because the submit also needs the pending command queue. The world
    /// cannot lend two mutable resources at once.
    pub(super) fn scripted_dialog_submit(&mut self) {
        // Step 1: Take the dialog out of the shell state, so the session is
        // free while the submit runs.
        let mut dialog = {
            let world = self.host.host_mut().engine_mut().world_mut();
            world
                .get_resource_mut::<EditorShellState>()
                .and_then(|state| state.asset_dialog.take())
        };
        if dialog.is_none() {
            warn!(
                target: telemetry_target::EDITOR,
                "dialog submit without an open dialog"
            );
            return;
        }
        // Step 2: Submit it against the pending command queue.
        {
            let world = self.host.host_mut().engine_mut().world_mut();
            if let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() {
                match dialog.as_ref() {
                    Some(AssetDialog::Create { .. }) => {
                        assets::submit_create_dialog(&mut dialog, pending);
                    }
                    Some(AssetDialog::Rename { .. }) => {
                        assets::submit_rename_dialog(&mut dialog, pending);
                    }
                    None => {}
                }
            }
        }
        // Step 3: Store the dialog back as the submit left it. An accepted
        // submit leaves none, so the window closes.
        let world = self.host.host_mut().engine_mut().world_mut();
        if let Some(shell_state) = world.get_resource_mut::<EditorShellState>() {
            shell_state.asset_dialog = dialog;
        }
    }

    /// Runs one scripted array-element edit (`edit array <entity> <component>
    /// <field> <index> <value>`). It queues the same recorded
    /// `SetArrayElement` batch an inspector element widget queues.
    ///
    /// # Errors
    ///
    /// Returns a message when the target does not resolve - no entity, no
    /// component or no such field - when the index is outside the array, or
    /// when the text does not parse against the element's kind.
    pub(super) fn scripted_edit_array(
        &mut self,
        entity_text: &str,
        component_text: &str,
        field: &str,
        index: usize,
        value_text: &str,
    ) -> Result<(), String> {
        let (entity, component, current_value) =
            self.resolve_edit_target(entity_text, component_text, field)?;
        let recorded_edit = inspector::build_element_write(
            entity,
            &component,
            field,
            &current_value,
            index,
            value_text,
        )?;
        let world = self.host.host_mut().engine_mut().world_mut();
        if let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() {
            pending.push_recorded(
                recorded_edit.commands,
                recorded_edit.label,
                Some(recorded_edit.coalesce_key),
            );
        }
        Ok(())
    }

    /// Runs `reset setting <path>`, which queues the same reset the tab's row
    /// action queues: the key leaves both settings files.
    ///
    /// # Errors
    ///
    /// Returns a message when the host was not configured from a project
    /// directory, so there is no settings file to reset.
    pub(super) fn scripted_reset_project_setting(
        &mut self,
        setting_path: &str,
    ) -> Result<(), String> {
        let Some(directory) = self
            .host
            .host()
            .project_directory()
            .map(|directory| directory.display().to_string())
        else {
            return Err("the editor runs no project, so it has no settings file".to_string());
        };
        let world = self.host.host_mut().engine_mut().world_mut();
        if let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() {
            pending.push(vec![EditorCommand::ResetProjectSetting {
                directory,
                write_path: pill_editor_core::project_settings::base_write_path(setting_path),
                local: None,
            }]);
        }
        info!(
            target: telemetry_target::EDITOR,
            setting = setting_path,
            "project setting reset queued"
        );
        Ok(())
    }

    /// Logs every declared project setting the way the Project Settings tab
    /// draws it: the entry, the path, the value in effect and where it comes
    /// from, one line per setting.
    ///
    /// The rows are the tab's own data, so a suite can check a write or a reset
    /// without reading the tab's pixels.
    pub(super) fn dump_project_settings(&mut self) {
        let settings_view = capture_project_settings(self.host.host());
        info!(
            target: telemetry_target::EDITOR,
            directory = settings_view.project_directory.as_deref().unwrap_or("-"),
            entries = settings_view.entry_names().len(),
            rows = settings_view.rows.len(),
            refusal = settings_view.refusal.as_deref().unwrap_or("-"),
            "[test] settings"
        );
        for row in &settings_view.rows {
            info!(
                target: telemetry_target::EDITOR,
                entry = row.entry_name.as_str(),
                path = row.full_path.as_str(),
                value = row.effective_text.as_str(),
                default = row.default_text.as_str(),
                project = row.project_text.as_deref().unwrap_or("-"),
                local = row.local_text.as_deref().unwrap_or("-"),
                source = row.provenance.icon(),
                timing = row.timing.as_str(),
                "[test] setting"
            );
        }
    }

    /// Runs one scripted editor settings row (`edit editor_setting <key> <value...>`):
    /// the same `SetEditorSettings` batch the Editor Settings tab queues when a row's
    /// value is committed, holding just that row. The value is everything
    /// after the key, so a text value keeps its spaces.
    pub(super) fn scripted_edit_editor_setting(&mut self, key: &str, value: &str) {
        let world = self.host.host_mut().engine_mut().world_mut();
        if let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() {
            pending.push(vec![EditorCommand::SetEditorSettings {
                values: vec![(key.to_string(), value.to_string())],
            }]);
        }
        info!(
            target: telemetry_target::EDITOR,
            key,
            value,
            "editor setting edit queued"
        );
    }

    /// Queues one live setting preview, the same pair a dragged
    /// Editor Settings row queues each frame, without writing the file.
    pub(super) fn scripted_preview_editor_setting(&mut self, key: &str, value: &str) {
        let world = self.host.host_mut().engine_mut().world_mut();
        if let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() {
            pending.push_editor_setting_preview(key.to_string(), value.to_string());
        }
        info!(
            target: telemetry_target::EDITOR,
            key, value, "editor setting preview queued"
        );
    }

    /// Runs `edit setting <path> <value> [local]`, which queues the same
    /// `SetProjectSetting` the tab's buttons queue.
    ///
    /// # Errors
    ///
    /// Returns a message when the host was not configured from a project
    /// directory, so there is no settings file to write.
    pub(super) fn scripted_edit_project_setting(
        &mut self,
        setting_path: &str,
        value: &str,
        local: bool,
    ) -> Result<(), String> {
        let Some(directory) = self
            .host
            .host()
            .project_directory()
            .map(|directory| directory.display().to_string())
        else {
            return Err("the editor runs no project, so it has no settings file".to_string());
        };
        let world = self.host.host_mut().engine_mut().world_mut();
        if let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() {
            pending.push(vec![EditorCommand::SetProjectSetting {
                directory,
                write_path: pill_editor_core::project_settings::base_write_path(setting_path),
                value: value.to_string(),
                local,
            }]);
        }
        info!(
            target: telemetry_target::EDITOR,
            setting = setting_path,
            value,
            local,
            "project setting edit queued"
        );
        Ok(())
    }

    /// Runs one scripted resource-field edit (`edit resource <name> <field>
    /// <value>`): it queues the same recorded `SetResourceField` batch the
    /// Inspector's resource rows queue. The text is parsed against the field's
    /// current kind.
    ///
    /// # Errors
    ///
    /// Returns a message when the resource has no such editable field, or when
    /// the text does not parse against the field's current kind.
    pub(super) fn scripted_edit_resource(
        &mut self,
        resource: &str,
        field: &str,
        value_text: &str,
    ) -> Result<(), String> {
        let world = self.host.host_mut().engine_mut().world_mut();
        let current_value = world.get_resource::<GizmoState>().and_then(|state| {
            pill_editor_core::gizmo::read_resource_field(&state.settings, resource, field).ok()
        });
        let Some(current_value) = current_value else {
            return Err(format!("'{resource}' has no editable field '{field}'"));
        };
        let parsed_value = inspector::parse_field_value(value_text, &current_value)?;
        let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() else {
            return Ok(());
        };
        let (command, label) = inspector::build_resource_field_edit(resource, field, parsed_value);
        pending.push_recorded(
            vec![command],
            label,
            Some(inspector::build_resource_coalesce_key(resource, field)),
        );
        info!(
            target: telemetry_target::EDITOR,
            resource,
            field,
            value = value_text,
            "resource edit queued"
        );
        Ok(())
    }

    /// Runs one scripted whole-field edit over the whole selection
    /// (`edit selection <component> <field> <value>`): the recorded batch an
    /// Inspector row queues when several entities are selected.
    ///
    /// The value is parsed against the primary entity's field. The write
    /// reaches every selected entity whose detail carries the component, so
    /// one recorded step covers the whole set and undoes in one step.
    ///
    /// # Errors
    ///
    /// Returns a message when nothing is selected, when the target does not
    /// resolve against the primary entity, or when the text does not name a
    /// value for the field.
    pub(super) fn scripted_edit_selection(
        &mut self,
        component_text: &str,
        field: &str,
        value_text: &str,
    ) -> Result<(), String> {
        let (primary_entity, selected_details) = {
            let world = self.host.host_mut().engine_mut().world_mut();
            let Some(primary_entity) = world
                .get_resource::<EditorSelection>()
                .and_then(|selection| selection.primary_entity())
            else {
                return Err("edit selection needs a selected entity".to_string());
            };
            let selected_details = world
                .get_resource::<EditorSnapshot>()
                .map(|snapshot| snapshot.selected_details.clone())
                .unwrap_or_default();
            (primary_entity, selected_details)
        };
        let (entity, component, current_value) =
            self.resolve_edit_target(&primary_entity.to_string(), component_text, field)?;
        let selection_targets =
            inspector::collect_selection_targets(&selected_details, entity, &component);
        let recorded_edit = inspector::build_selection_field_write(
            &selection_targets,
            entity,
            &component,
            field,
            &current_value,
            value_text,
        )?;
        let written_command_count = recorded_edit.commands.len();
        let world = self.host.host_mut().engine_mut().world_mut();
        if let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() {
            pending.push_recorded(
                recorded_edit.commands,
                recorded_edit.label,
                Some(recorded_edit.coalesce_key),
            );
        }
        info!(
            target: telemetry_target::EDITOR,
            component = component.as_str(),
            field,
            entities = written_command_count,
            "selection field edit queued"
        );
        Ok(())
    }

    /// Runs one scripted whole-field edit (`edit set <entity> <component>
    /// <field> <value>`): the same recorded field edit an inspector widget
    /// queues, which is a `SetComponentField` or its asset or entity reference variant.
    /// The text is parsed against the field's current kind.
    ///
    /// # Errors
    ///
    /// Returns a message when the target does not resolve, or when the text
    /// does not name a value for the field.
    pub(super) fn scripted_edit_set(
        &mut self,
        entity_text: &str,
        component_text: &str,
        field: &str,
        value_text: &str,
    ) -> Result<(), String> {
        let (entity, component, current_value) =
            self.resolve_edit_target(entity_text, component_text, field)?;
        let recorded_edit =
            inspector::build_field_write(entity, &component, field, &current_value, value_text)?;
        let world = self.host.host_mut().engine_mut().world_mut();
        if let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() {
            pending.push_recorded(
                recorded_edit.commands,
                recorded_edit.label,
                Some(recorded_edit.coalesce_key),
            );
        }
        Ok(())
    }

    /// Runs `edit system <index> on|off` from the scripted channel: the same
    /// recorded, undoable toggle the Systems tab's on/off buttons queue.
    pub(super) fn scripted_edit_system(&mut self, index: usize, enabled: bool) {
        let (edit, label) = systems::build_system_toggle(index, enabled);
        let world = self.host.host_mut().engine_mut().world_mut();
        if let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() {
            pending.push_recorded(vec![edit], label, None);
        }
        info!(
            target: telemetry_target::EDITOR,
            index,
            enabled,
            "system edit queued"
        );
    }

    /// Runs `editor.entity_create` from the scripted channel: the recorded
    /// edit that creates one empty entity, as the Entities menu's New Entity
    /// does.
    pub(super) fn scripted_entity_create(&mut self) {
        let (command, label) = entities::build_entity_create_step();
        let world = self.host.host_mut().engine_mut().world_mut();
        if let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() {
            pending.push_recorded(vec![command], label, None);
        }
        info!(
            target: telemetry_target::EDITOR,
            "new entity queued"
        );
    }

    /// Runs `editor.entity_delete`: the selected entity's recorded delete, with
    /// the destroy and the selection clear as one step. When the selection
    /// holds no entity, it logs a note and does nothing.
    pub(super) fn scripted_entity_delete(&mut self) {
        // An element selection belongs to the active tool: Delete removes
        // those elements through the tool and leaves the entity alone, which is
        // what makes a point delete undoable as one step.
        if self.delete_selected_elements() {
            return;
        }
        let (entity, selected_asset_path) = {
            let world = self.host.host_mut().engine_mut().world_mut();
            world
                .get_resource::<EditorSelection>()
                .map(|selection| {
                    (
                        selection.primary_entity(),
                        selection.asset_path().map(str::to_string),
                    )
                })
                .unwrap_or((None, None))
        };
        let Some(entity) = entity else {
            info!(
                target: telemetry_target::EDITOR,
                "delete entity skipped nothing selected"
            );
            return;
        };
        let (commands, label) = entities::build_entity_delete_step(entity, selected_asset_path);
        let world = self.host.host_mut().engine_mut().world_mut();
        if let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() {
            pending.push_recorded(commands, label, None);
        }
        info!(
            target: telemetry_target::EDITOR,
            entity = %entity,
            "delete entity queued"
        );
    }

    /// Runs `drag element <id> <dx> <dy> <dz>`: a direct nudge of one element
    /// by a world delta, queued as the recorded write a gizmo drag ends with.
    ///
    /// The element's new transform comes from the active tool's own report, so
    /// the editor never guesses where a tool keeps its data, and the write
    /// queues the same `SetElementTransforms` command a gizmo drag ends with.
    ///
    /// # Errors
    ///
    /// Returns a message when nothing is selected, when the tool reports no
    /// elements, or when it reports no element with that id.
    pub(super) fn scripted_drag_element(&mut self, id: u64, delta: [f32; 3]) -> Result<(), String> {
        let world = self.host.host_mut().engine_mut().world_mut();
        let Some((entity, element_kind, _selected)) = tools::find_element_selection_subject(world)
        else {
            return Err("drag element needs a selected entity to own the elements".to_string());
        };
        let registry = tools::tool_registry_mut(world).clone();
        let reported_elements = registry.collect_active_elements(entity, world);
        let Some(element) = reported_elements.iter().find(|element| element.id == id) else {
            return Err(format!("the active tool reports no element {id}"));
        };
        let element_move = tools::ElementMove {
            element_id: id,
            transform: tools::ElementTransform {
                translation: gizmo::add(element.transform.translation, delta),
                ..element.transform
            },
        };
        let translation = element_move.transform.translation;
        if let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() {
            pending.push_recorded(
                vec![EditorCommand::SetElementTransforms {
                    entity,
                    kind: element_kind,
                    moves: vec![element_move],
                }],
                "nudge element",
                None,
            );
        }
        info!(
            target: telemetry_target::EDITOR,
            entity = %entity,
            element = id,
            x = translation[0],
            y = translation[1],
            z = translation[2],
            "element nudge queued"
        );
        Ok(())
    }

    /// Runs `element menu <item>`: the row of the active tool's element context
    /// menu a click on it queues.
    ///
    /// The row is checked against the rows the tool offers first, so a line that
    /// names a row the tool does not offer is refused instead of queueing a
    /// request nothing answers. The queued command is the same one the menu
    /// draws, and the frame boundary hands it back to the tool, which decides
    /// what it does.
    ///
    /// # Errors
    ///
    /// Returns a message when nothing is selected, when the tool adds no rows,
    /// or when it does not offer that row.
    pub(super) fn scripted_element_menu(&mut self, item: &str) -> Result<(), String> {
        let world = self.host.host_mut().engine_mut().world_mut();
        let Some((entity, element_kind, selected)) = tools::find_element_selection_subject(world)
        else {
            return Err("element menu needs a selected entity to own the elements".to_string());
        };
        let registry = tools::tool_registry_mut(world).clone();
        if !registry
            .collect_element_menu_entries(entity, &element_kind, &selected, world)
            .iter()
            .any(|entry| entry.id == item)
        {
            return Err(format!(
                "the active tool offers no menu row '{item}' for this selection"
            ));
        }
        if let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() {
            pending.push_recorded(
                vec![EditorCommand::RunElementMenu {
                    item: item.to_string(),
                }],
                format!("tool {item}"),
                None,
            );
        }
        info!(
            target: telemetry_target::EDITOR,
            entity = %entity,
            item,
            "element menu queued"
        );
        Ok(())
    }

    /// Logs what the active tool reports (`dump elements`): one line per
    /// element with its world place, then one line per menu row it offers.
    ///
    /// A run with no selected entity logs the count line with no entity and
    /// stops, so a suite can tell "nothing selected" from "the tool reports
    /// nothing".
    pub(super) fn dump_elements(&mut self) {
        let world = self.host.host_mut().engine_mut().world_mut();
        let element_subject = tools::find_element_selection_subject(world);
        let Some((entity, element_kind, selected)) = element_subject else {
            info!(
                target: telemetry_target::EDITOR,
                count = 0,
                entity = "none",
                "[test] elements"
            );
            return;
        };
        let registry = tools::tool_registry_mut(world).clone();
        let reported_elements = registry.collect_active_elements(entity, world);
        let reported_kinds = registry.collect_active_kinds(entity, world);
        info!(
            target: telemetry_target::EDITOR,
            entity = %entity,
            count = reported_elements.len(),
            kinds = reported_kinds.len(),
            kind = element_kind.as_str(),
            selected = selected.len(),
            "[test] elements"
        );
        for element in &reported_elements {
            let translation = element.transform.translation;
            info!(
                target: telemetry_target::EDITOR,
                entity = %entity,
                id = element.id,
                kind = element.kind.as_str(),
                x = translation[0],
                y = translation[1],
                z = translation[2],
                selected = selected.contains(&element.id),
                "[test] element"
            );
        }
        for entry in registry.collect_element_menu_entries(entity, &element_kind, &selected, world)
        {
            info!(
                target: telemetry_target::EDITOR,
                item = entry.id.as_str(),
                label = entry.label.as_str(),
                "[test] element menu"
            );
        }
    }

    /// Queues the tool's recorded removal of the element selection, and returns
    /// whether there was one to remove.
    ///
    /// The batch removes the elements and then clears the selection, in that
    /// order. The undo runs the other way round: it puts the full selection back
    /// first and re-inserts the elements after it. A run with no element
    /// selection, or a tool that cannot remove, returns `false` and leaves
    /// Delete to the entity rule.
    pub(super) fn delete_selected_elements(&mut self) -> bool {
        let world = self.host.host_mut().engine_mut().world_mut();
        let Some((entity, element_kind, selected)) = tools::find_element_selection_subject(world)
        else {
            return false;
        };
        if selected.is_empty() {
            return false;
        }
        let registry = tools::tool_registry_mut(world).clone();
        if !registry.active_tool_removes_elements(entity, world) {
            return false;
        }
        if let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() {
            pending.push_recorded(
                vec![
                    EditorCommand::RemoveElements {
                        entity,
                        kind: element_kind.clone(),
                        elements: selected.clone(),
                    },
                    EditorCommand::SetElementSelection {
                        kind: String::new(),
                        elements: Vec::new(),
                    },
                ],
                "delete elements",
                None,
            );
        }
        info!(
            target: telemetry_target::EDITOR,
            entity = %entity,
            kind = element_kind.as_str(),
            count = selected.len(),
            "delete elements queued"
        );
        true
    }

    /// Offers one key press to the active tool's element selection, and returns
    /// whether the tool took it.
    ///
    /// The tool hears the key before the keybindings do, so a component tool can
    /// own a chord while its element selection is up. Every other key - and
    /// every key with no element selection - falls through to the editor.
    pub(super) fn tool_element_key(&mut self, key: KeyCode) -> bool {
        let key_name = pill_editor_core::scripted::key_code_name(key);
        let world = self.host.host_mut().engine_mut().world_mut();
        let Some((entity, element_kind, selected)) = tools::find_element_selection_subject(world)
        else {
            return false;
        };
        if selected.is_empty() {
            return false;
        }
        let registry = tools::tool_registry_mut(world).clone();
        let key_response =
            registry.respond_to_element_key(entity, &element_kind, key_name, &selected, world);
        match key_response {
            tools::KeyResponse::Default => false,
            tools::KeyResponse::Consume => {
                info!(
                    target: telemetry_target::EDITOR,
                    entity = %entity,
                    kind = element_kind.as_str(),
                    key = key_name,
                    "element key consumed"
                );
                true
            }
            tools::KeyResponse::Commands(commands) => {
                let command_count = commands.len();
                crate::runner::element_tools::queue_tool_commands(world, commands);
                info!(
                    target: telemetry_target::EDITOR,
                    entity = %entity,
                    kind = element_kind.as_str(),
                    key = key_name,
                    commands = command_count,
                    "element key commands queued"
                );
                true
            }
        }
    }

    /// Resolves a scripted handle name to its handle id. `x`/`y`/`z` name the
    /// active tool's axes, `xy`/`xz`/`yz` name the translation planes, which
    /// only the translate tool offers, and `all` names the scale tool's cube
    /// that scales every axis.
    pub(super) fn scripted_gizmo_handle(&mut self, handle_name: &str) -> Option<u32> {
        let gizmo_settings = self.gizmo_settings();
        if let Some(axis) = parse_gizmo_axis(handle_name) {
            return Some(gizmo::axis_handle_id(gizmo_settings.mode, axis));
        }
        if handle_name == "all" {
            return (gizmo_settings.mode == GizmoMode::Scale)
                .then_some(gizmo::ALL_AXES_SCALE_HANDLE_ID);
        }
        let (first_axis, second_axis) = match handle_name {
            "xy" => (0, 1),
            "xz" => (0, 2),
            "yz" => (1, 2),
            _ => return None,
        };
        if gizmo_settings.mode != GizmoMode::Translate {
            warn!(
                target: telemetry_target::EDITOR,
                mode = gizmo_mode_name(gizmo_settings.mode),
                "plane handles belong to the translate tool"
            );
            return None;
        }
        Some(gizmo::plane_handle_id(first_axis, second_axis))
    }

    /// Finishes the drag a `gizmo press` started, like a mouse release.
    ///
    /// # Errors
    ///
    /// Returns a message when no gizmo drag is in flight.
    pub(super) fn scripted_gizmo_release(&mut self) -> Result<(), String> {
        if self.gizmo_drag.is_none() {
            return Err("gizmo release needs a drag in flight".to_string());
        }
        self.end_gizmo_drag();
        Ok(())
    }

    /// Runs `editor.tool_space_toggle` from the scripted channel: it queues the
    /// same `CycleGizmoSpace` edit the viewport toolbar's space cell queues, so
    /// a suite switches a tool between world and local axes the way a click
    /// does.
    pub(super) fn scripted_space_cycle(&mut self) {
        let world = self.host.host_mut().engine_mut().world_mut();
        if let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() {
            pending.push(vec![EditorCommand::CycleGizmoSpace]);
        }
    }

    /// Runs `command editor.tool_snap_toggle` from the scripted channel: it
    /// queues the same `SetGizmoSettings` edit the viewport toolbar rows and the
    /// viewport menu queue. The edit is applied but never recorded, because a
    /// tool choice is a control, not an edit.
    pub(super) fn scripted_gizmo_tool(
        &mut self,
        mode: Option<GizmoMode>,
        space: Option<GizmoSpace>,
        snap_translation_and_scale: Option<bool>,
        snap_angle: Option<bool>,
    ) {
        let world = self.host.host_mut().engine_mut().world_mut();
        if let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() {
            pending.push(vec![EditorCommand::SetGizmoSettings {
                mode,
                space,
                snap_translation_and_scale,
                snap_angle,
            }]);
        }
    }

    /// Moves one view's pointer and updates the hovered handle, standing in for
    /// a real pointer move.
    ///
    /// # Errors
    ///
    /// Returns a message when `view` is not a scene view index.
    pub(super) fn scripted_hover(&mut self, view: usize, x: f32, y: f32) -> Result<(), String> {
        if view >= self.views.len() {
            return Err(format!("there is no scene view {view}"));
        }
        self.scene_cursor[view] = Some((x, y));
        self.update_hover(view, (x, y));
        info!(
            target: telemetry_target::EDITOR,
            view,
            x,
            y,
            "hover injected"
        );
        Ok(())
    }

    /// Moves the shell's own pointer, as a real move arrives.
    ///
    /// egui learns a pointer position only from an event, so a suite that wants
    /// a tooltip or a resize cursor moves the pointer here. The stored cursor
    /// keeps the position on later frames, just like a real move that has
    /// stopped moving.
    pub(super) fn scripted_hover_ui(&mut self, x: f32, y: f32) {
        let position = pill_core::math::Vector2f::new(x, y);
        self.shell_cursor = Some(position);
        self.shell_events.push(InputEvent::CursorMoved { position });
        self.demand.input_arrived = true;
        info!(
            target: telemetry_target::EDITOR,
            x,
            y,
            "pointer hovered"
        );
    }

    /// Docks one more scene view, as the Window menu asks: the tab goes where
    /// the menu would put it, and the executable's activation path brings it to
    /// the front.
    ///
    /// # Errors
    ///
    /// Returns a message when every scene view is already open. A shell that
    /// has not attached yet only warns, and the same line works once it has.
    pub(super) fn scripted_new_scene_view(&mut self) -> Result<(), String> {
        let scene_view_choice = {
            let world = self.host.host_mut().engine_mut().world_mut();
            world.get_resource::<EditorShellState>().map(|state| {
                (
                    state.dock.next_scene_view(),
                    state.dock.can_open_scene_view(),
                )
            })
        };
        // A shell that is not attached yet is a passing moment, not a refused
        // line, because the same command works once it is.
        let Some((tab, has_room)) = scene_view_choice else {
            warn!(
                target: telemetry_target::EDITOR,
                "scene view needs the shell module's state"
            );
            return Ok(());
        };
        if !has_room {
            return Err(format!(
                "the editor shows at most {} scene views",
                pill_editor_core::boundary::SCENE_VIEWS_MAX
            ));
        }
        self.activate_panel(tab);
        info!(
            target: telemetry_target::EDITOR,
            panel = tab.wire_name().as_str(),
            view = tab.scene_view_index().unwrap_or_default(),
            "scene view added"
        );
        Ok(())
    }

    /// Runs `palette <query>`, `palette run` or `palette close` from the
    /// scripted channel.
    ///
    /// This touches only the palette's model state. The shell's pass draws the
    /// popup and runs the selected row, so a scripted run and a click take the
    /// same action path.
    pub(super) fn scripted_palette(&mut self, request: PaletteRequest) {
        let world = self.host.host_mut().engine_mut().world_mut();
        let Some(shell_state) = world.get_resource_mut::<EditorShellState>() else {
            return;
        };
        match request {
            PaletteRequest::Query(query) => {
                shell_state.palette_state.open = true;
                shell_state.palette_state.query = query;
                shell_state.palette_state.selected_index = 0;
                shell_state.palette_state.logged_query = None;
                info!(
                    target: telemetry_target::EDITOR,
                    query = shell_state.palette_state.query.as_str(),
                    "palette opened"
                );
            }
            PaletteRequest::Run => shell_state.palette_state.run_requested = true,
            PaletteRequest::Close => {
                shell_state.palette_state.open = false;
                shell_state.palette_state.run_requested = false;
                info!(
                    target: telemetry_target::EDITOR,
                    "palette dismissed"
                );
            }
        }
    }

    /// Runs `command <id> [entity <name> | asset <path>]` for a command a
    /// module registered.
    ///
    /// The line names its subject with the `NvG` display handle a dump prints
    /// (`3v1`), or with an asset key; this resolves that to the handle the
    /// module reads, so a module never parses a display string.
    ///
    /// # Errors
    ///
    /// Returns a message when nothing registers `id`, when the line names an
    /// entity that does not exist, or when the command inbox resource is
    /// missing.
    pub(super) fn scripted_command_invocation(
        &mut self,
        id: &str,
        target: &ScriptedTarget,
    ) -> Result<(), String> {
        let command_target = {
            let world = self.host.host_mut().engine_mut().world_mut();
            let is_registered = world
                .get_resource::<CommandRegistry>()
                .is_some_and(|registry| registry.command(id).is_some());
            if !is_registered {
                return Err(format!("no command is registered as {id}"));
            }
            match target {
                ScriptedTarget::None => CommandTarget::None,
                ScriptedTarget::Entity(name) => {
                    let Some(entity) = resolve_display_entity(world, name) else {
                        return Err(format!("no entity named '{name}'"));
                    };
                    CommandTarget::Entity {
                        entity,
                        component: None,
                    }
                }
                ScriptedTarget::Asset(key) => CommandTarget::Asset(key.clone()),
            }
        };
        let inbox_present = self
            .host
            .host()
            .engine()
            .world()
            .get_resource::<CommandInbox>()
            .is_some();
        if !inbox_present {
            return Err("the command inbox is missing".to_string());
        }
        self.invoke_command(CommandInvocation {
            id: id.to_string(),
            target: command_target,
        });
        Ok(())
    }

    /// Queues the component-field write a module panel's own row would queue
    /// (`panel field <component> <field> <value>`).
    ///
    /// The row is a drag value that no scripted click can press, so the write
    /// is queued in the shared `PanelCommands` queue.
    /// [`Self::apply_panel_commands`] applies that queue at the next frame
    /// boundary. A test therefore drives the panel's own path - the queue, the
    /// recorded field edit and its undo step - instead of a second write path.
    ///
    /// # Errors
    ///
    /// Returns a message when the selection holds no primary entity.
    pub(super) fn scripted_panel_field(
        &mut self,
        component: &str,
        field: &str,
        value: &str,
    ) -> Result<(), String> {
        let world = self.host.host_mut().engine_mut().world_mut();
        let Some(entity) = world
            .get_resource::<EditorSelection>()
            .and_then(|selection| selection.primary_entity())
        else {
            return Err("panel field needs a selected entity".to_string());
        };
        let mut is_queued = false;
        if let Some(commands) = world.get_resource_mut::<PanelCommands>() {
            commands.push(PanelCommand::SetField {
                entity,
                component: component.to_string(),
                field: field.to_string(),
                value: value.to_string(),
            });
            is_queued = true;
        }
        if is_queued {
            info!(
                target: telemetry_target::EDITOR,
                entity = %entity,
                component,
                field,
                value,
                "panel field queued"
            );
        }
        Ok(())
    }

    /// Runs `panel restore <source>`, which binds that module's panels again.
    ///
    /// The requests the executable kept are registered against a fresh liveness
    /// marker (the token that says whether a module is still loaded), which is
    /// what a module's re-registration after a reload does.
    pub(super) fn scripted_panel_restore(&mut self, source: &str) {
        // Step 1: Report a source that is still bound and stop.
        if self.module_markers.contains_key(source) {
            info!(
                target: telemetry_target::EDITOR,
                source,
                restored = 0,
                "panel source restored"
            );
            return;
        }
        // Step 2: Register the kept requests against a fresh liveness marker.
        let liveness_marker = ModuleLiveness::new();
        let kept_requests: Vec<PanelRequest> = self
            .panel_requests
            .iter()
            .copied()
            .filter(|request| request.source == source)
            .collect();
        let world = self.host.host_mut().engine_mut().world_mut();
        let mut restored = 0;
        if let Some(registry) = world.get_resource_mut::<PanelRegistry>() {
            for request in &kept_requests {
                registry.register(
                    request.id,
                    request.title,
                    request.source,
                    request.draw,
                    &liveness_marker,
                );
                restored += 1;
            }
        }
        // Step 3: Remember the marker and report the count.
        if restored > 0 {
            self.module_markers
                .insert(source.to_string(), liveness_marker);
        }
        info!(
            target: telemetry_target::EDITOR,
            source,
            restored,
            "panel source restored"
        );
    }

    /// Runs `panel unload <source>`, which drops one module's liveness marker.
    ///
    /// This does what a module unload does: it drops the marker, and the
    /// registry keeps the panel while nothing may draw it. The tab then reads
    /// "module not loaded", and neither the panel's draw function nor the
    /// module's editor-API callbacks are handed out.
    pub(super) fn scripted_panel_unload(&mut self, source: &str) {
        let dropped = self.module_markers.remove(source).is_some();
        info!(
            target: telemetry_target::EDITOR,
            source,
            dropped,
            "panel source unloaded"
        );
    }

    /// Runs `panel window <slot> <id>`, which asks a panel to open one of its
    /// windows.
    ///
    /// The panel decides what the id means, so this drives the same code its
    /// button does.
    pub(super) fn scripted_panel_window(&mut self, slot: u16, id: &str) {
        let world = self.host.host_mut().engine_mut().world_mut();
        let Some(shell_state) = world.get_resource_mut::<EditorShellState>() else {
            warn!(
                target: telemetry_target::EDITOR,
                "panel window request needs the shell module's state"
            );
            return;
        };
        shell_state.pending_panel_window = Some((slot, id.to_string()));
        info!(
            target: telemetry_target::EDITOR,
            slot,
            window = id,
            "panel window requested"
        );
    }

    /// Runs `editor.pause_toggle` from the scripted channel: it queues the flip
    /// of the engine's pause flag, applied but never recorded. The play bar's
    /// Pause/Resume button and shortcut queue the same command.
    pub(super) fn scripted_pause_toggle(&mut self) {
        let paused = self.host.host_mut().engine_mut().systems_paused();
        let world = self.host.host_mut().engine_mut().world_mut();
        if let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() {
            pending.push(vec![systems::build_pause_toggle_command(paused)]);
        }
        info!(
            target: telemetry_target::EDITOR,
            paused = !paused,
            "pause toggled"
        );
    }

    /// Runs `editor.play` from the scripted channel: the same queued
    /// `EnterPlay` the toolbar's Play button queues.
    pub(super) fn scripted_play(&mut self) {
        self.queue_play_command(EditorCommand::EnterPlay);
    }

    /// Runs `editor.stop` from the scripted channel: the same queued `ExitPlay`
    /// the toolbar's Stop button queues.
    pub(super) fn scripted_stop(&mut self) {
        self.queue_play_command(EditorCommand::ExitPlay);
    }

    /// Runs `editor.play_toggle`: Play while editing, Stop while playing.
    pub(super) fn scripted_play_toggle(&mut self) {
        let run_mode = self.host.host_mut().engine_mut().run_mode();
        let command = match run_mode {
            pill_engine_core::RunMode::Editing => EditorCommand::EnterPlay,
            pill_engine_core::RunMode::Playing => EditorCommand::ExitPlay,
        };
        self.queue_play_command(command);
    }

    /// Runs `editor.game_input_capture` from the scripted channel: the same
    /// capture a click in the Game view starts.
    ///
    /// # Errors
    ///
    /// Returns a message when no session is playing or its systems are paused:
    /// a click catches nothing then, and neither does this.
    pub(super) fn scripted_game_input_capture(&mut self) -> Result<(), String> {
        let (run_mode, paused) = {
            let engine = self.host.host().engine();
            (engine.run_mode(), engine.systems_paused())
        };
        if run_mode != pill_engine_core::RunMode::Playing {
            return Err("the game input capture needs a playing session".to_string());
        }
        if paused {
            return Err("the game input capture needs running systems".to_string());
        }
        self.enter_game_capture("script");
        Ok(())
    }

    /// Runs `editor.game_input_release` from the scripted channel: the same
    /// release the F1 command runs.
    pub(super) fn scripted_game_input_release(&mut self) {
        self.release_game_input("script");
    }

    /// Queues one play command for the frame boundary to apply.
    fn queue_play_command(&mut self, command: EditorCommand) {
        let world = self.host.host_mut().engine_mut().world_mut();
        if let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() {
            pending.push(vec![command]);
        }
    }

    /// Arms an entity reference row (`pick entity <entity> <component>
    /// <field>`): the same `ArmEntityPick` the row's target button queues, so
    /// the next scene press names the field's reference.
    ///
    /// # Errors
    ///
    /// Returns a message when the target does not resolve, or when the field
    /// does not hold an entity reference.
    pub(super) fn scripted_pick_entity(
        &mut self,
        entity_text: &str,
        component_text: &str,
        field: &str,
    ) -> Result<(), String> {
        let (entity, component, current_value) =
            self.resolve_edit_target(entity_text, component_text, field)?;
        if !matches!(current_value, FieldValue::Entity { .. }) {
            return Err(format!("'{field}' does not hold an entity reference"));
        }
        let command = EditorCommand::ArmEntityPick {
            entity,
            component,
            field: field.to_owned(),
        };
        let world = self.host.host_mut().engine_mut().world_mut();
        if let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() {
            pending.push(vec![command]);
        }
        Ok(())
    }

    /// Runs `popout <tab>` or `popout <tab> redock`: the same dock move the tab
    /// menu makes, driven from the scripted channel.
    ///
    /// # Errors
    ///
    /// Returns a message for the game view, which is the primary surface's
    /// window, and when the tab is already docked or already out.
    pub(super) fn scripted_popout(&mut self, tab: EditorPanel, redock: bool) -> Result<(), String> {
        if tab == EditorPanel::Game {
            return Err("the game view is the primary surface's window".to_string());
        }
        let world = self.host.host_mut().engine_mut().world_mut();
        // A shell that is not attached yet is a passing moment, not a refused
        // line.
        let Some(shell_state) = world.get_resource_mut::<EditorShellState>() else {
            warn!(
                target: telemetry_target::EDITOR,
                "popout needs the shell module's state"
            );
            return Ok(());
        };
        let did_move = if redock {
            shell_state.dock.redock(tab)
        } else {
            shell_state.dock.pop_out(tab)
        };
        if did_move {
            info!(
                target: telemetry_target::EDITOR,
                panel = tab.wire_name().as_str(),
                redock,
                "popout moved"
            );
        } else {
            return Err(format!(
                "the {} panel is already {}",
                tab.wire_name(),
                if redock { "docked" } else { "out" }
            ));
        }
        Ok(())
    }

    /// Runs `problem open <index>`, the same action a click on the row takes.
    ///
    /// The row opens at once, not at the next frame boundary. A suite that sends
    /// this line waits for the editor it launched, and one frame of delay would
    /// make the assertion race the launch. The body is the one the frame
    /// boundary calls, so the two paths differ only in when they run.
    pub(super) fn scripted_problem_open(&mut self, index: usize) {
        info!(
            target: telemetry_target::EDITOR,
            index,
            "problem open scripted"
        );
        self.open_problem(index);
    }

    /// Runs `editor.redo` from the scripted channel: it calls the same history
    /// helper the native and the browser editors call, which queues the next
    /// step's forward batch.
    pub(super) fn scripted_redo(&mut self) {
        drain::step_history(self.host.host_mut().engine_mut(), HistoryDirection::Redo);
    }

    /// Runs `scene new`, `scene open` or `scene save` from the scripted channel:
    /// the same command the File menu queues, applied at the next frame
    /// boundary.
    ///
    /// Document commands are not recorded, because they replace the world
    /// instead of editing it, so the batch is queued unrecorded.
    pub(super) fn scripted_scene(&mut self, command: EditorCommand) {
        let world = self.host.host_mut().engine_mut().world_mut();
        if let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() {
            pending.push(vec![command]);
        }
    }

    /// Sets the scripted asset selection: the same shared resource an Assets row
    /// click writes. The line is logged so a suite can watch either path.
    pub(super) fn scripted_select_asset(&mut self, path: &str) {
        let world = self.host.host_mut().engine_mut().world_mut();
        if let Some(selection) = world.get_resource_mut::<EditorSelection>() {
            selection.select_asset(path.to_string());
        }
        info!(
            target: telemetry_target::EDITOR,
            path,
            "asset selected"
        );
    }

    /// Sets the scripted entity selection: the same recorded step the Entities
    /// tab's row click queues, resolved against the live entity table.
    ///
    /// A screen-space click cannot re-select an entity that a gizmo drag moved,
    /// but the handle a pick logged still resolves here.
    ///
    /// # Errors
    ///
    /// Returns a message when the display handle names no entity.
    pub(super) fn scripted_select_entity(&mut self, entity_text: &str) -> Result<(), String> {
        // A plain click is the reset form of the same rule, so the two scripted
        // verbs and the pointer path share one path.
        self.scripted_select_extend(entity_text, SelectionClick::Reset)
    }

    /// Extends the scripted selection (`select add` / `select range`): the set a
    /// Ctrl- or Shift-click on the Entities list produces, recorded as the same
    /// single `SetSelection` step the row click queues.
    ///
    /// The click rule itself lives in the core's `EditorSelection::clicked`, so
    /// the pointer path and this channel cannot disagree about what a click
    /// means. What the modifiers do is the shell's `click_from_modifiers`.
    ///
    /// # Errors
    ///
    /// Returns a message when the display handle names no entity.
    pub(super) fn scripted_select_extend(
        &mut self,
        entity_text: &str,
        click: SelectionClick,
    ) -> Result<(), String> {
        let world = self.host.host_mut().engine_mut().world_mut();
        let Some(entity) = resolve_display_entity(world, entity_text) else {
            return Err(format!("no entity named '{entity_text}'"));
        };
        // The Entities list's row order, which a range click reads.
        let entity_rows: Vec<Entity> = world
            .get_resource::<EditorSnapshot>()
            .map(|snapshot| snapshot.entities.iter().map(|row| row.entity).collect())
            .unwrap_or_default();
        let Some(selection) = world.get_resource::<EditorSelection>() else {
            return Ok(());
        };
        let entities = selection.entities_for_click(click, entity, &entity_rows);
        let count = entities.len();
        let label = match click {
            SelectionClick::Reset if count <= 1 => "select entity",
            _ => "select entities",
        };
        if let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() {
            pending.push_recorded(
                vec![EditorCommand::SetSelection {
                    entities,
                    asset: None,
                }],
                label,
                Some("editor.selection".to_string()),
            );
        }
        info!(
            target: telemetry_target::EDITOR,
            entity = %entity,
            count,
            "selection changed"
        );
        Ok(())
    }

    /// Runs `select element <ids>` / `select element add <id>`: the recorded
    /// element selection a tool's own click makes.
    ///
    /// While a tool reports elements, every id is looked up in that report and
    /// clicked through the same rule a pointer press uses. The first id is the
    /// click the line names and the rest extend it, and an id of another kind
    /// logs the same refusal a Ctrl-click across kinds does. Without a reporting
    /// tool the ids are taken as given, under the kind the current selection
    /// carries.
    ///
    /// # Errors
    ///
    /// Returns a message when no entity is selected to own the elements, and
    /// when a reporting tool does not report one of the ids.
    pub(super) fn scripted_select_elements(
        &mut self,
        ids: Vec<u64>,
        should_add_to_selection: bool,
    ) -> Result<(), String> {
        // Step 1: Read the owner and the active tool's report in one borrow.
        // The element selection's own owner wins: a tool edits the elements of
        // the entity it was entered on.
        let (element_owner, reported_elements) = {
            let world = self.host.host_mut().engine_mut().world_mut();
            let Some(selection) = world.get_resource::<EditorSelection>() else {
                return Ok(());
            };
            let Some(element_owner) = selection
                .elements()
                .element_owner()
                .or_else(|| selection.primary_entity())
            else {
                return Err(
                    "select element needs a selected entity to own the elements".to_string()
                );
            };
            let reported_elements = match world.get_resource::<tools::ToolRegistry>() {
                Some(registry) if registry.active_tool_reports_elements(element_owner, world) => {
                    registry.collect_active_elements(element_owner, world)
                }
                _ => Vec::new(),
            };
            (element_owner, reported_elements)
        };
        if reported_elements.is_empty() {
            return self.scripted_select_unreported_elements(
                element_owner,
                ids,
                should_add_to_selection,
            );
        }
        // Step 2: Apply the ids in the order given, through the click rule.
        // The report supplies the order a range click reads, exactly as the
        // pointer's own path passes it.
        let element_report: Vec<ElementRef> = reported_elements
            .iter()
            .map(|element| ElementRef {
                entity: element_owner,
                id: element.id,
            })
            .collect();
        for (index, id) in ids.iter().enumerate() {
            let Some(element) = reported_elements.iter().find(|element| element.id == *id) else {
                return Err(format!("the active tool reports no element {id}"));
            };
            let click = if should_add_to_selection || index > 0 {
                SelectionClick::Add
            } else {
                SelectionClick::Reset
            };
            self.apply_element_click_with(
                gizmo::ElementHandleTarget {
                    entity: element_owner,
                    element_id: element.id,
                    kind_name: element.kind.clone(),
                },
                click,
                &element_report,
            );
        }
        Ok(())
    }

    /// The element selection of a run with no reporting tool: the ids are
    /// taken as given, under the kind the current selection names.
    ///
    /// # Errors
    ///
    /// Never returns an error today: a missing selection resource is treated
    /// as nothing to select. The owner has already been resolved by the
    /// caller.
    fn scripted_select_unreported_elements(
        &mut self,
        element_owner: Entity,
        ids: Vec<u64>,
        should_add_to_selection: bool,
    ) -> Result<(), String> {
        let world = self.host.host_mut().engine_mut().world_mut();
        let Some(selection) = world.get_resource::<EditorSelection>() else {
            return Ok(());
        };
        let element_kind = if selection.elements().kind().is_empty() {
            "element".to_string()
        } else {
            selection.elements().kind().to_string()
        };
        let mut elements: Vec<ElementRef> = if should_add_to_selection {
            selection.elements().elements().to_vec()
        } else {
            Vec::new()
        };
        for id in &ids {
            let element = ElementRef {
                entity: element_owner,
                id: *id,
            };
            if !elements.contains(&element) {
                elements.push(element);
            }
        }
        let count = elements.len();
        if let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() {
            pending.push_recorded(
                vec![EditorCommand::SetElementSelection {
                    kind: element_kind,
                    elements,
                }],
                "select elements",
                Some("editor.elements".to_string()),
            );
        }
        info!(
            target: telemetry_target::EDITOR,
            entity = %element_owner,
            count,
            "element selection queued"
        );
        Ok(())
    }

    /// Runs `tool <name>` / `tool none`: the same activation a viewport
    /// toolbar row makes.
    ///
    /// A built-in's name also queues the gizmo-mode command its row would, so
    /// the scripted channel, the viewport toolbar and the shortcuts all end in
    /// the same place. An unknown name is refused with the list of registered
    /// tools.
    ///
    /// # Errors
    ///
    /// Returns the registry's refusal when no tool has that name.
    pub(super) fn scripted_tool(&mut self, tool_name: Option<String>) -> Result<(), String> {
        let world = self.host.host_mut().engine_mut().world_mut();
        tools::activate_tool(world, tool_name.as_deref())?;
        let active_tool_name = tools::tool_registry_mut(world)
            .active_tool_name()
            .map(str::to_string);
        // A built-in tool is a gizmo mode, so activating one queues the same
        // command its viewport toolbar row does. Any other tool's effect is its
        // element reporting, which the next frame's publish reads.
        if let Some(mode) = active_tool_name
            .as_deref()
            .and_then(tools::BuiltinTool::from_name)
            .map(tools::BuiltinTool::gizmo_mode)
        {
            if let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() {
                pending.push_recorded(
                    vec![EditorCommand::SetGizmoSettings {
                        mode: Some(mode),
                        space: None,
                        snap_translation_and_scale: None,
                        snap_angle: None,
                    }],
                    format!("tool {}", tools::BuiltinTool::from(mode).name()),
                    Some("editor.tool".to_string()),
                );
            }
        }
        info!(
            target: telemetry_target::EDITOR,
            tool = active_tool_name.as_deref().unwrap_or("none"),
            "tool activated"
        );
        Ok(())
    }

    /// Logs the registered tools and which one is active (`dump tools`).
    ///
    /// Every extension is listed under the tool it extends, with its order among
    /// that tool's extensions and whether it is attached to the current
    /// selection right now. `attached` is the field to compare between two
    /// entities: an extension that requires a component is attached only to an
    /// entity that carries it.
    pub(super) fn dump_tools(&mut self) {
        let world = self.host.host_mut().engine_mut().world_mut();
        let registry = tools::tool_registry_mut(world).clone();
        let active_tool_name = registry.active_tool_name().map(str::to_string);
        let element_subject = tools::find_element_selection_subject(world);
        info!(
            target: telemetry_target::EDITOR,
            count = registry.tools().len(),
            active = active_tool_name.as_deref().unwrap_or("none"),
            extensions = registry.extensions().len(),
            "[test] tools"
        );
        for tool in registry.tools() {
            info!(
                target: telemetry_target::EDITOR,
                name = tool.name.as_str(),
                label = tool.label.as_str(),
                shortcut = tool.shortcut.as_deref().unwrap_or("none"),
                global = tool.is_global,
                active = active_tool_name.as_deref() == Some(tool.name.as_str()),
                "[test] tool"
            );
            for extension in registry
                .extensions()
                .iter()
                .filter(|extension| extension.base_tool_name.eq_ignore_ascii_case(&tool.name))
            {
                let attached = element_subject.as_ref().is_some_and(|(entity, _, _)| {
                    registry.is_extension_attached(&extension.name, *entity, world)
                });
                info!(
                    target: telemetry_target::EDITOR,
                    name = extension.name.as_str(),
                    base = extension.base_tool_name.as_str(),
                    order = extension.order,
                    requires = extension.required_component_name.as_deref().unwrap_or("none"),
                    kinds = extension.applicable_kinds.join(","),
                    keys = extension.keys.join(","),
                    attached,
                    "[test] tool extension"
                );
            }
        }
    }

    /// Runs `select resource <name>`: the recorded selection a resource row
    /// makes.
    pub(super) fn scripted_select_resource(&mut self, resource_name: &str) {
        let world = self.host.host_mut().engine_mut().world_mut();
        let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() else {
            return;
        };
        pending.push_recorded(
            vec![EditorCommand::SelectResource {
                resource: Some(resource_name.to_string()),
            }],
            format!("select resource {resource_name}"),
            None,
        );
        info!(
            target: telemetry_target::EDITOR,
            resource = resource_name,
            "resource selection queued"
        );
    }

    /// Runs `editor_ui_debugger on|off|pick`: the state the palette, F12
    /// and the debugger tab's own button share.
    ///
    /// The state lives in the shell's session, so the next shell pass draws
    /// for it. The line is logged so a suite can watch the change.
    pub(super) fn scripted_ui_debugger(&mut self, request: UiDebuggerRequest) {
        let world = self.host.host_mut().engine_mut().world_mut();
        let Some(shell_state) = world.get_resource_mut::<EditorShellState>() else {
            return;
        };
        match request {
            UiDebuggerRequest::TurnOn => shell_state.ui_debugger.set_enabled(true),
            UiDebuggerRequest::TurnOff => shell_state.ui_debugger.set_enabled(false),
            UiDebuggerRequest::Pick => shell_state.ui_debugger.begin_pick(),
        }
        let debugger = &shell_state.ui_debugger;
        info!(
            target: telemetry_target::EDITOR,
            state = debugger.state_name(),
            picking = debugger.picking,
            "editor ui debugger"
        );
    }

    /// Runs `dump editor_ui_debugger`: whether the debugger is on or picking,
    /// and the pinned element with its parent containers and source lines.
    pub(super) fn dump_ui_debugger(&mut self) {
        let world = self.host.host_mut().engine_mut().world_mut();
        let Some(debugger) = world
            .get_resource::<EditorShellState>()
            .map(|shell_state| shell_state.ui_debugger.clone())
        else {
            return;
        };
        let pinned = debugger.pinned_element.as_ref();
        let pinned_source =
            pinned.map_or("none".to_string(), |pinned| pinned.source.to_short_text());
        info!(
            target: telemetry_target::EDITOR,
            enabled = debugger.enabled,
            picking = debugger.picking,
            role = pinned.map_or("none", |pinned| pinned.role.name()),
            label = pinned.and_then(|pinned| pinned.label.as_deref()).unwrap_or("none"),
            source = pinned_source.as_str(),
            x = pinned.map_or(0.0, |pinned| pinned.rect.min.x),
            y = pinned.map_or(0.0, |pinned| pinned.rect.min.y),
            width = pinned.map_or(0.0, |pinned| pinned.rect.width()),
            height = pinned.map_or(0.0, |pinned| pinned.rect.height()),
            selected = debugger.selected_entry_index,
            parents = pinned.map_or(0, |pinned| pinned.parents.len()),
            drawn_by = pinned
                .and_then(|pinned| pinned.drawn_by)
                .map_or("none", |origin| origin.name),
            "[test] editor ui debugger"
        );
        for (index, parent) in pinned
            .into_iter()
            .flat_map(|pinned| pinned.parents.iter().enumerate())
        {
            info!(
                target: telemetry_target::EDITOR,
                index,
                role = parent.role.name(),
                name = parent.name.as_str(),
                source = parent
                    .source
                    .as_ref()
                    .map_or("none".to_string(), |source| source.to_short_text())
                    .as_str(),
                x = parent.rect.min.x,
                y = parent.rect.min.y,
                width = parent.rect.width(),
                height = parent.rect.height(),
                drawn_by = parent.drawn_by.map_or("none", |origin| origin.name),
                "[test] ui debugger parent"
            );
        }
    }

    /// Runs `editor.step` from the scripted channel: it queues one single step,
    /// applied but never recorded. The play bar's Step button queues the same
    /// `StepOnce` command.
    pub(super) fn scripted_step(&mut self) {
        let world = self.host.host_mut().engine_mut().world_mut();
        if let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() {
            pending.push(vec![EditorCommand::StepOnce]);
        }
        info!(target: telemetry_target::EDITOR, "step queued");
    }

    /// Runs `extensions on|off`: registers or drops the fixture tool's two
    /// extensions.
    ///
    /// Every other suite area drives the plain fixture tool, so the extensions
    /// arrive only when an area asks for them. The registration is the one a
    /// module's editor crate makes at load time, which is why what it logs about
    /// a chord clash is the same line.
    pub(super) fn scripted_extensions(&mut self, enabled: bool) {
        let world = self.host.host_mut().engine_mut().world_mut();
        crate::runner::tool_fixture::set_extensions(world, enabled);
        let extension_count = tools::tool_registry_mut(world).extensions().len();
        info!(
            target: telemetry_target::EDITOR,
            enabled,
            extensions = extension_count,
            "tool extensions"
        );
    }

    /// Runs one Assets toolbar button from the scripted channel, through the
    /// same core helpers the buttons call, enablement rules included.
    pub(super) fn scripted_toolbar(&mut self, action: ToolbarAction) {
        // Step 1: Clone out the rows, the types and the selection the helpers
        // read, because the world's mutable resources are borrowed below.
        let (asset_rows, standalone_types, selected_asset_path) = {
            let world = self.host.host_mut().engine_mut().world_mut();
            let (asset_rows, standalone_types) = match world.get_resource::<EditorSnapshot>() {
                Some(snapshot) => (snapshot.assets.clone(), snapshot.standalone_types.clone()),
                None => (Vec::new(), Vec::new()),
            };
            let selected_asset_path = world
                .get_resource::<EditorSelection>()
                .and_then(|selection| selection.asset_path().map(str::to_string));
            (asset_rows, standalone_types, selected_asset_path)
        };
        // Step 2: Build a selection view for the shared asset helpers. Only the
        // asset subject belongs to them, and the entity set is empty because
        // nothing here acts on entities.
        let mut selection = EditorSelection::default();
        if let Some(path) = selected_asset_path {
            selection.select_asset(path);
        }
        // Step 3: Run the chosen button through its shared helper.
        match action {
            ToolbarAction::Create => {
                let world = self.host.host_mut().engine_mut().world_mut();
                if let Some(state) = world.get_resource_mut::<EditorShellState>() {
                    assets::open_create_dialog(
                        &mut state.asset_dialog,
                        &selection,
                        &asset_rows,
                        &standalone_types,
                    );
                }
            }
            ToolbarAction::Rename => {
                let world = self.host.host_mut().engine_mut().world_mut();
                if let Some(state) = world.get_resource_mut::<EditorShellState>() {
                    assets::open_rename_dialog(&mut state.asset_dialog, &selection, &asset_rows);
                }
            }
            ToolbarAction::Delete => {
                let world = self.host.host_mut().engine_mut().world_mut();
                if let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() {
                    assets::delete_selected_asset(pending, &selection, &asset_rows);
                }
            }
            ToolbarAction::Meta => {
                let world = self.host.host_mut().engine_mut().world_mut();
                if let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() {
                    assets::write_selected_asset_meta(pending, &selection, &asset_rows);
                }
            }
        }
    }

    /// Runs `editor.undo` from the scripted channel. The shared core helper pops
    /// the newest step and queues its inverse, applied but never recorded, and
    /// the browser editor and the native editor use the same helper.
    pub(super) fn scripted_undo(&mut self) {
        drain::step_history(self.host.host_mut().engine_mut(), HistoryDirection::Undo);
    }

    /// Queues a scripted left-button drag. The press, the move and the release
    /// arrive one per frame through [`Self::advance_scripted_drag`], the spacing
    /// egui's drag detection needs. The events enter through the same input path
    /// a real drag enters, so a panel's drag handle reacts exactly as it does for
    /// a user.
    ///
    /// # Errors
    ///
    /// Returns a message when a scripted drag is already in flight.
    pub(super) fn start_scripted_drag(
        &mut self,
        from: (f32, f32),
        to: (f32, f32),
        is_held: bool,
    ) -> Result<(), String> {
        if self.scripted_drag.is_some() {
            return Err("a scripted drag is already in flight".to_string());
        }
        self.scripted_drag = Some(ScriptedDrag {
            press_position: from,
            move_position: to,
            stage: ScriptedDragStage::Press,
            is_held,
        });
        info!(
            target: telemetry_target::EDITOR,
            from_x = from.0,
            from_y = from.1,
            to_x = to.0,
            to_y = to.1,
            "pointer drag queued"
        );
        Ok(())
    }
}
