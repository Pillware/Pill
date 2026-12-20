//! The transform gizmo: its handles' geometry, its drags and their history.
//!
//! # Responsibilities
//!
//! - Publish the handles' geometry and their screen positions in pixels for
//!   the active tool, so the hover test can name the handle under a pixel.
//! - Run a drag: the press's ray, the per-move write, and the release that
//!   records one undoable step.
//! - Draw the guides an active drag shows.
//!
//! # Design
//!
//! The drag's math lives in `pill_editor_core::gizmo`. This module reads the
//! world and the view cameras, writes the transform fields and queues the
//! recorded history step. Every move is computed from the transform at the
//! press, not from the previous move, so a snapped drag cannot add up
//! rounding errors.
//!
//! On release, the press's value is written back before the history step is
//! queued. The recorded command takes its inverse from the world's current
//! value; without that write the inverse would be the final value, and the
//! first undo would change nothing.
//!
//! A drag over an element selection takes the other path: the same measurement
//! turns into one world transform per element, and the active tool writes them
//! into whatever component it owns. The gizmo therefore never learns a tool's
//! component, and a tool never does frame maths - it is handed the finished
//! transforms.

// Current crate
use super::*;

// =============================================================================
// Free Functions
// =============================================================================

/// Returns a drag's last measurement as the four numbers its end log shows.
fn drag_value_to_components(drag_value: gizmo::DragValue) -> [f32; 4] {
    match drag_value {
        gizmo::DragValue::Distance(distance) => [distance, 0.0, 0.0, 0.0],
        gizmo::DragValue::Angle(radians) => [radians, 0.0, 0.0, 0.0],
        gizmo::DragValue::Plane(first, second) => [first, second, 0.0, 0.0],
    }
}

// =============================================================================
// Editor Window
// =============================================================================

impl EditorWindow {
    /// Publishes the gizmo handles for the selection: their hover and drag
    /// states, the translation planes, the dynamic scale handles and the drag
    /// guides. The geometry uses the renderer contract's own primitives, each
    /// carrying its handle id.
    ///
    /// The geometry stored here is the same one the hover test reads, so a
    /// handle a drag grabs is always one that was on screen. Each handle keeps
    /// a constant size on screen: its length in the world follows the camera
    /// distance. Every scene view therefore gets its own copy, drawn on that
    /// view's surface alone. The debug drawing holds only one frame's worth of
    /// gizmo geometry, so nothing has to be cleared here.
    pub(super) fn publish_gizmo_geometry(&mut self) {
        // Step 1: read the frame's inputs. The borrow of the world must end
        // before the camera helpers run, because those borrow `self`.
        let (gizmo_settings, entity, transform, basis, frame_name, element_press) = {
            let world = self.host.host_mut().engine_mut().world_mut();
            let gizmo_state = world
                .get_resource::<GizmoState>()
                .copied()
                .unwrap_or_default();
            let selected_entity = world
                .get_resource::<EditorSelection>()
                .and_then(|selection| selection.primary_entity());
            match selected_entity.and_then(|entity| {
                read_transform(world, entity).map(|transform| (entity, transform))
            }) {
                Some((entity, transform)) => {
                    // The handles are drawn in the frame a press would drag
                    // in, so what is on screen and what a drag measures are
                    // the same axes.
                    let basis = gizmo_frame_basis(world, entity, gizmo_state, &transform);
                    let frame_name = active_tool_frame(world, entity, gizmo_state.tool_frame)
                        .map(|frame| frame.name);
                    let element_press =
                        element_drag_elements(world, entity).map(|(_, press)| press);
                    (
                        gizmo_state.settings,
                        entity,
                        transform,
                        basis,
                        frame_name,
                        element_press,
                    )
                }
                None => {
                    // No handles on screen. The next selection logs its
                    // anchor at once instead of waiting for the heartbeat.
                    self.gizmo_logged = None;
                    self.gizmo_views.clear();
                    self.hovered_handle = None;
                    return;
                }
            }
        };
        // Step 2: work out the handles' pivot and lengths in the active view.
        // A drag over an element selection pivots on the elements, so a turn
        // and a scale carry all of them.
        let gizmo_origin = match &element_press {
            Some(press) => element_pivot(press, transform.translation),
            None => transform.translation,
        };
        let view = self.active_view_index;
        let handle_length = self.handle_length(view, gizmo_origin);
        let handle_states = HandleStates {
            hovered_handle_id: self.hovered_handle,
            active_handle_id: self.gizmo_drag.as_ref().map(|drag| drag.handle_id),
        };
        // A scale drag grows or shrinks the dragged handles with the
        // scale factor it is applying. The length is always computed from the
        // scale at the press, never from the previous frame's, so it cannot
        // drift.
        let handle_lengths = match self.gizmo_drag.as_ref() {
            Some(drag) => match drag.handle_kind {
                HandleKind::Axis {
                    mode: GizmoMode::Scale,
                    axis,
                } => gizmo::scale_handle_lengths(
                    drag.reference_handle_length,
                    drag.original_transform.scale,
                    transform.scale,
                    axis,
                ),
                HandleKind::AllAxesScale => std::array::from_fn(|axis| {
                    gizmo::scale_handle_lengths(
                        drag.reference_handle_length,
                        drag.original_transform.scale,
                        transform.scale,
                        axis,
                    )[axis]
                }),
                _ => [handle_length; 3],
            },
            None => [handle_length; 3],
        };
        // Step 3: build one copy of the handles per scene view. Each view's
        // handles are sized for its own camera: the active view's lengths,
        // scaled by how much longer a handle has to be in that view to keep
        // the same size on screen.
        let mut view_gizmos = vec![ViewGizmo::default(); self.views.len()];
        let mut view_surfaces = Vec::with_capacity(self.views.len());
        for (view_index, scene_view) in self.views.iter().enumerate() {
            let Some(scene_view) = scene_view else {
                continue;
            };
            let view_handle_length = self.handle_length(view_index, gizmo_origin);
            let length_ratio = view_handle_length / handle_length.max(1e-6);
            view_gizmos[view_index] = ViewGizmo {
                geometry: gizmo::build_geometry_styled(
                    gizmo_settings.mode,
                    gizmo_origin,
                    basis,
                    handle_lengths.map(|length| length * length_ratio),
                    handle_states,
                ),
                handle_length: view_handle_length,
                world_per_pixel: self
                    .measure_world_per_pixel(view_index, gizmo_origin)
                    .unwrap_or(0.0),
            };
            view_surfaces.push((view_index, scene_view.surface_id));
        }
        let screen_anchor = self.project_to_screen(gizmo_origin);
        let guide_inputs = self.gizmo_drag.as_ref().map(|drag| {
            (
                drag.handle_kind,
                drag.basis,
                drag.start_pivot,
                drag.current_pivot,
                drag.reference_handle_length,
            )
        });
        let world = self.host.host_mut().engine_mut().world_mut();
        let debug_draw = ensure_resource_with::<DebugDraw>(world, || DebugDraw::new(true));
        // Each view's copy is drawn on that view's surface alone, so no view
        // shows handles sized for another view's camera.
        for (view_index, surface) in &view_surfaces {
            let geometry = &view_gizmos[*view_index].geometry;
            for (start, end, color, handle) in &geometry.lines {
                debug_draw.push_gizmo_line(GizmoLine {
                    start: *start,
                    end: *end,
                    color: *color,
                    handle: *handle,
                    surface: Some(*surface),
                });
            }
            for (corners, color, handle) in &geometry.triangles {
                debug_draw.push_gizmo_triangle(GizmoTriangle {
                    corners: *corners,
                    color: *color,
                    handle: *handle,
                    surface: Some(*surface),
                });
            }
        }
        if let Some((kind, drag_basis, start_pivot, current_pivot, reference)) = guide_inputs {
            draw_gizmo_guides(
                debug_draw,
                kind,
                drag_basis,
                start_pivot,
                current_pivot,
                reference,
            );
        }
        let guide_kind = self.gizmo_drag.as_ref().map(|drag| drag.handle_kind);
        let dotted = guide_kind.is_some_and(|kind| gizmo_drag_mode(kind) == GizmoMode::Translate);
        let dragged_axis = guide_kind.and_then(HandleKind::axis).map(|(_, axis)| axis);
        if self.gizmo_guides_drawn != Some(guide_kind.is_some()) {
            self.gizmo_guides_drawn = Some(guide_kind.is_some());
            match dragged_axis {
                Some(axis) => debug!(
                    target: telemetry_target::EDITOR,
                    axis = gizmo_axis_name(axis),
                    dotted,
                    "gizmo guides"
                ),
                None => debug!(
                    target: telemetry_target::EDITOR,
                    guides = guide_kind.is_some(),
                    dotted,
                    "gizmo guides"
                ),
            }
        }
        self.gizmo_views = view_gizmos;
        // Step 4: log the anchor on a change or on the periodic cadence. It
        // tells a developer, and the suite, where the handles are.
        if let Some((x, y)) = screen_anchor {
            // Every field the line reports that a command can change is in the
            // key, snapping too: a toggle then logs on its own frame instead of
            // waiting for the heartbeat, minutes away under a software renderer.
            let anchor_key = (
                entity,
                gizmo_settings.mode,
                gizmo_settings.space,
                frame_name.clone(),
                x as i32,
                y as i32,
                self.gizmo_scale.to_bits(),
                gizmo_settings.is_snapping(gizmo_settings.mode),
            );
            if self.gizmo_logged.as_ref() != Some(&anchor_key)
                || self.frame_index.is_multiple_of(GIZMO_HEARTBEAT_FRAME_COUNT)
            {
                self.gizmo_logged = Some(anchor_key);
                let handle_count = self.gizmo_views.get(view).map_or(0, |view_gizmo| {
                    view_gizmo.geometry.lines.len() + view_gizmo.geometry.triangles.len()
                });
                debug!(
                    target: telemetry_target::EDITOR,
                    entity = %entity,
                    mode = gizmo_mode_name(gizmo_settings.mode),
                    space = gizmo_space_name(gizmo_settings.space),
                    frame = frame_name.as_deref().unwrap_or("-"),
                    x,
                    y,
                    handles = handle_count,
                    snapped = gizmo_settings.is_snapping(gizmo_settings.mode),
                    length = handle_length,
                    "gizmo anchor"
                );
            }
        }
    }

    /// Returns where the scale gizmo's centre cube stands in the world, or
    /// `None` while the gizmo is not a scale gizmo or nothing it can edit is
    /// selected.
    pub(super) fn scale_cube_position(&mut self) -> Option<[f32; 3]> {
        if self.gizmo_settings().mode != GizmoMode::Scale {
            return None;
        }
        let world = self.host.host_mut().engine_mut().world_mut();
        let entity = world
            .get_resource::<EditorSelection>()
            .and_then(|selection| selection.primary_entity())?;
        let translation = read_transform(world, entity)?.translation;
        Some(match element_drag_elements(world, entity) {
            Some((_, press)) => element_pivot(&press, translation),
            None => translation,
        })
    }

    /// Runs the command the active keymap binds to a pressed key; the tool
    /// commands switch the gizmo's mode.
    ///
    /// The command registry owns which key means what, so a preset or a
    /// keybindings override changes the editor without a restart. A key that
    /// neither an element tool takes nor the keymap binds does nothing here,
    /// so the rest of the editor and the game still receive it.
    ///
    /// Returns the key when the command ran while the game held the input. The
    /// press then belongs to the editor alone, and the caller keeps it from
    /// the game.
    pub(super) fn run_gizmo_shortcut(&mut self, event: &winit::event::KeyEvent) -> Option<KeyCode> {
        if self.camera_flight.is_some()
            || event.state != winit::event::ElementState::Pressed
            || event.repeat
        {
            return None;
        }
        let winit::keyboard::PhysicalKey::Code(code) = event.physical_key else {
            return None;
        };
        let key = pill_input::winit_events::key_code(code)?;
        let held_modifiers = to_engine_modifiers(self.modifiers);
        let was_captured = self.game_input_captured;
        let ran_command = self.run_bound_command(key, held_modifiers);
        (was_captured && ran_command).then_some(key)
    }

    /// Switches the gizmo's mode; the keyboard shortcuts and the scripted
    /// `gizmo` verb call this.
    ///
    /// The switch is queued as the same [`EditorCommand::SetGizmoSettings`] that
    /// the viewport toolbar rows, the viewport context menu and the
    /// Editor Settings tab queue. The editor API's tool event therefore has one
    /// source, and a shortcut cannot go around it.
    pub(super) fn set_gizmo_tool(&mut self, mode: GizmoMode) {
        let world = self.host.host_mut().engine_mut().world_mut();
        let current_mode = world
            .get_resource::<GizmoState>()
            .map(|gizmo_state| gizmo_state.settings.mode);
        if current_mode == Some(mode) {
            return;
        }
        if let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() {
            pending.push(vec![EditorCommand::SetGizmoSettings {
                mode: Some(mode),
                space: None,
                snap_translation_and_scale: None,
                snap_angle: None,
            }]);
        }
        debug!(
            target: telemetry_target::EDITOR,
            mode = gizmo_mode_name(mode),
            "gizmo tool"
        );
    }

    /// Returns the handle length, in world units, at `gizmo_origin` in
    /// `view`: a constant fraction of that view's camera distance scaled by
    /// the `editor.gizmo_scale` setting, clamped so the handles neither
    /// become too small to grab nor cover the scene.
    pub(super) fn handle_length(&self, view: usize, gizmo_origin: [f32; 3]) -> f32 {
        (gizmo::distance(self.cameras[view].displayed().eye(), gizmo_origin)
            * GIZMO_CAMERA_DISTANCE_FRACTION
            * self.gizmo_scale)
            .clamp(0.05, 50.0)
    }

    /// Returns how many world units one physical pixel of `view` covers at
    /// `point`: the perspective scale grows with the point's depth from the
    /// eye, while an orthographic view has one scale everywhere. `None` when
    /// the view has no window.
    pub(super) fn measure_world_per_pixel(&self, view: usize, point: [f32; 3]) -> Option<f32> {
        let (width, height) = self.scene_pixel_size(view)?;
        let camera = self.cameras[view].displayed();
        if camera.orthographic {
            return Some(camera.orthographic_height / height.max(1.0));
        }
        let (tangent, _) = projection_terms(width, height, self.viewport_settings.fov);
        Some(2.0 * gizmo::distance(camera.eye(), point) * tangent / height.max(1.0))
    }

    /// Returns the value label the gizmo drag in flight shows beside its
    /// handles, or `None` when no drag runs or none has moved yet.
    ///
    /// A translation points at the midpoint of the displacement line the
    /// guides draw; a turn or a scale points at the top of the gizmo, one
    /// handle length above its pivot on screen. The point is in the main
    /// window's logical points, like a badge's, and a changed label is logged
    /// once for the suites.
    pub(super) fn shell_gizmo_label(&mut self) -> Option<ShellGizmoLabel> {
        let Some(label) = self.drag_label() else {
            self.gizmo_label_logged = None;
            return None;
        };
        let key = (
            label.text.clone(),
            label.x.round() as i32,
            label.y.round() as i32,
        );
        if self.gizmo_label_logged.as_ref() != Some(&key) {
            self.gizmo_label_logged = Some(key);
            debug!(
                target: telemetry_target::EDITOR,
                view = label.view_index,
                x = label.x,
                y = label.y,
                text = label.text.as_str(),
                "gizmo drag label"
            );
        }
        Some(label)
    }

    /// The value label the drag in flight shows, without logging it.
    fn drag_label(&self) -> Option<ShellGizmoLabel> {
        let drag = self.gizmo_drag.as_ref()?;
        let readout = drag.readout?;
        let (x, y) = match readout {
            gizmo::DragReadout::Translate { .. } | gizmo::DragReadout::Plane { .. } => {
                let midpoint = [
                    (drag.start_pivot[0] + drag.current_pivot[0]) * 0.5,
                    (drag.start_pivot[1] + drag.current_pivot[1]) * 0.5,
                    (drag.start_pivot[2] + drag.current_pivot[2]) * 0.5,
                ];
                self.project_to_screen_in_view(drag.view_index, midpoint)?
            }
            gizmo::DragReadout::Rotate { .. } | gizmo::DragReadout::Scale { .. } => {
                let (pivot_x, pivot_y) =
                    self.project_to_screen_in_view(drag.view_index, drag.current_pivot)?;
                let world_per_pixel =
                    self.measure_world_per_pixel(drag.view_index, drag.current_pivot)?;
                (
                    pivot_x,
                    pivot_y - drag.reference_handle_length / world_per_pixel.max(1e-6),
                )
            }
        };
        let (origin_x, origin_y) = self.view_origin(drag.view_index);
        Some(ShellGizmoLabel {
            view_index: drag.view_index,
            x: (origin_x + x) / self.scale_factor,
            y: (origin_y + y) / self.scale_factor,
            text: gizmo::format_drag_readout(readout),
        })
    }

    /// Returns one scene view's surface size in physical pixels, or `None`
    /// when that view has no window.
    pub(super) fn scene_pixel_size(&self, view: usize) -> Option<(f32, f32)> {
        let scene_view = self.views.get(view)?.as_ref()?;
        let (width, height) = scene_view.window.size();
        Some((width as f32, height as f32))
    }

    /// Returns the cursor ray through one physical pixel of one scene view's
    /// surface, or `None` when the view has no window or the ray has no
    /// length.
    ///
    /// The ray is built from the editor camera's basis and the vertical field
    /// of view of the camera in the renderer contract. Those are the same
    /// numbers the renderer projects with, so a pick and a drag agree about
    /// what a pixel looks at.
    pub(super) fn scene_ray(&self, view: usize, x: f32, y: f32) -> Option<([f32; 3], [f32; 3])> {
        let (width, height) = self.scene_pixel_size(view)?;
        let (tangent, aspect) = projection_terms(width, height, self.viewport_settings.fov);
        let camera = self.cameras[view].displayed();
        let forward = camera.forward();
        let right = camera.right();
        let up = gizmo::cross(right, forward);
        let ndc_x = x / width * 2.0 - 1.0;
        let ndc_y = 1.0 - y / height * 2.0;
        let direction = gizmo::add(
            forward,
            gizmo::add(
                gizmo::scale(right, ndc_x * tangent * aspect),
                gizmo::scale(up, ndc_y * tangent),
            ),
        );
        gizmo::normalize(direction).map(|direction| (camera.eye(), direction))
    }

    /// Returns where a world point appears on the active scene view's
    /// surface, in physical pixels. Returns `None` when the view has no
    /// window or the point is at or behind the camera.
    pub(super) fn project_to_screen(&self, point: [f32; 3]) -> Option<(f32, f32)> {
        self.project_to_screen_in_view(self.active_view_index, point)
    }

    /// Returns where a world point appears on one scene view's surface, in
    /// physical pixels. Returns `None` when the view has no window or the
    /// point is at or behind the camera.
    pub(super) fn project_to_screen_in_view(
        &self,
        view: usize,
        point: [f32; 3],
    ) -> Option<(f32, f32)> {
        self.screen_projection(view)?.project(point)
    }

    /// The camera and surface terms that place a world point on one scene
    /// view, captured once so a caller projecting many points does not
    /// recompute them per point. Returns `None` when the view has no window.
    pub(super) fn screen_projection(&self, view: usize) -> Option<ScreenProjection> {
        let (width, height) = self.scene_pixel_size(view)?;
        let (tangent, aspect) = projection_terms(width, height, self.viewport_settings.fov);
        let camera = self.cameras[view].displayed();
        let forward = camera.forward();
        let right = camera.right();
        Some(ScreenProjection {
            eye: camera.eye(),
            forward,
            right,
            up: gizmo::cross(right, forward),
            tangent,
            aspect,
            width,
            height,
        })
    }

    /// Begins a drag from a handle pick. The press pixel's ray records the
    /// parameter or angle that every later move is measured against.
    pub(super) fn begin_gizmo_drag(
        &mut self,
        view: usize,
        handle: u32,
        press_x: f32,
        press_y: f32,
    ) {
        let Some(handle_kind) = gizmo::handle_kind(handle) else {
            warn!(
                target: telemetry_target::EDITOR,
                handle,
                "gizmo drag refused: unknown handle"
            );
            return;
        };
        // Step 1: read the press's inputs. The basis is built here, so a drag
        // measures its deltas in the same tool frame the handles were drawn
        // in. The drag's subject (the entity or its selected elements)
        // decides what a move writes.
        let (entity, original, basis, subject) = {
            let world = self.host.host_mut().engine_mut().world_mut();
            let gizmo_state = world
                .get_resource::<GizmoState>()
                .copied()
                .unwrap_or_default();
            let selected_entity = world
                .get_resource::<EditorSelection>()
                .and_then(|selection| selection.primary_entity());
            let Some(entity) = selected_entity else {
                return;
            };
            let Some(original) = read_transform(world, entity) else {
                return;
            };
            let basis = gizmo_frame_basis(world, entity, gizmo_state, &original);
            let subject = match element_drag_elements(world, entity) {
                Some((kind, press)) => DragSubject::Elements {
                    kind,
                    press,
                    moves: None,
                },
                None => DragSubject::Entity,
            };
            (entity, original, basis, subject)
        };
        let Some((ray_origin, ray_direction)) = self.scene_ray(view, press_x, press_y) else {
            return;
        };
        // Step 2: an element drag pivots on the selection's average position,
        // so a turn or a scale carries every element around it; an entity drag
        // pivots on the object's own origin.
        let gizmo_origin = match &subject {
            DragSubject::Elements { press, .. } => element_pivot(press, original.translation),
            DragSubject::Entity => original.translation,
        };
        let (start_measurement, start_plane) = match handle_kind {
            HandleKind::Axis {
                mode: GizmoMode::Rotate,
                axis,
            } => {
                let Some(point) =
                    gizmo::ray_plane_point(gizmo_origin, basis[axis], ray_origin, ray_direction)
                else {
                    warn!(
                        target: telemetry_target::EDITOR,
                        "gizmo drag refused: the ray is parallel to the ring"
                    );
                    return;
                };
                (gizmo::plane_angle(gizmo_origin, basis[axis], point), None)
            }
            HandleKind::Axis { axis, .. } => {
                let Some(press_distance_along_axis) = gizmo::closest_distance_along_axis(
                    gizmo_origin,
                    basis[axis],
                    ray_origin,
                    ray_direction,
                ) else {
                    warn!(
                        target: telemetry_target::EDITOR,
                        "gizmo drag refused: the ray is parallel to the axis"
                    );
                    return;
                };
                (press_distance_along_axis, None)
            }
            HandleKind::Plane { first, second } => {
                // The plane is the one the pair lies in. Its normal is the
                // remaining axis, in world space and local space alike.
                let normal = basis[3 - first - second];
                let Some(point) =
                    gizmo::ray_plane_point(gizmo_origin, normal, ray_origin, ray_direction)
                else {
                    warn!(
                        target: telemetry_target::EDITOR,
                        "gizmo drag refused: the ray is parallel to the plane"
                    );
                    return;
                };
                let (along_first, along_second) =
                    gizmo::plane_coordinates(gizmo_origin, basis[first], basis[second], point);
                (0.0, Some((along_first, along_second)))
            }
            HandleKind::AllAxesScale => {
                let Some(press_offset) =
                    self.measure_view_plane_offset(view, gizmo_origin, ray_origin, ray_direction)
                else {
                    warn!(
                        target: telemetry_target::EDITOR,
                        "gizmo drag refused: the ray misses the view plane"
                    );
                    return;
                };
                (press_offset, None)
            }
        };
        let reference_handle_length = self.handle_length(view, gizmo_origin);
        // A camera still easing would move the handles under a still pointer.
        self.cameras[view].stop();
        self.gizmo_drag = Some(GizmoDrag {
            view_index: view,
            handle_id: handle,
            handle_kind,
            entity,
            original_transform: original,
            basis,
            start_measurement,
            start_plane,
            start_pivot: gizmo_origin,
            current_pivot: gizmo_origin,
            reference_handle_length,
            last_drag_value: None,
            readout: None,
            last_written_field_and_values: None,
            subject,
        });
        // The grabbed handle is the active one from here on, so it draws
        // dimmed for as long as the drag runs.
        self.set_hovered_handle(view, Some(handle));
        match handle_kind.plane() {
            Some((first, second)) => debug!(
                target: telemetry_target::EDITOR,
                mode = gizmo_mode_name(GizmoMode::Translate),
                plane = gizmo_plane_name(first, second),
                entity = %entity,
                handle,
                "gizmo drag started"
            ),
            None => debug!(
                target: telemetry_target::EDITOR,
                mode = gizmo_mode_name(gizmo_drag_mode(handle_kind)),
                axis = find_dragged_axis_name(handle_kind),
                entity = %entity,
                handle,
                "gizmo drag started"
            ),
        }
    }

    /// Returns how far right and up of `gizmo_origin` the cursor ray points in
    /// `view`, as one distance in world units: the measure of the drag that
    /// scales every axis.
    fn measure_view_plane_offset(
        &self,
        view: usize,
        gizmo_origin: [f32; 3],
        ray_origin: [f32; 3],
        ray_direction: [f32; 3],
    ) -> Option<f32> {
        let camera = self.cameras.get(view)?.displayed();
        gizmo::measure_view_plane_offset(
            gizmo_origin,
            camera.right(),
            camera.forward(),
            ray_origin,
            ray_direction,
        )
    }

    /// Applies one move of the drag in flight. It reads the ray again, takes
    /// the delta against the press, snaps it when the tool snaps, and writes
    /// the value straight into the world. A move records no undo entry.
    ///
    /// Every write is computed from the transform at the press, never from
    /// the previous frame's value, so a snapped or clamped drag cannot add up
    /// rounding errors. The drag also keeps the basis its handles were built
    /// in, so a local-space drag follows the object's own axes.
    pub(super) fn update_gizmo_drag(&mut self, cursor_x: f32, cursor_y: f32) {
        let Some(drag) = self.gizmo_drag.clone() else {
            return;
        };
        let (view, handle_kind, entity) = (drag.view_index, drag.handle_kind, drag.entity);
        let (original, basis) = (drag.original_transform, drag.basis);
        let (start_measurement, start_plane) = (drag.start_measurement, drag.start_plane);
        let reference_handle_length = drag.reference_handle_length;
        let Some((ray_origin, ray_direction)) = self.scene_ray(view, cursor_x, cursor_y) else {
            return;
        };
        let gizmo_settings = self.gizmo_settings();
        let gizmo_origin = drag.start_pivot;
        // An element drag measures the same way and then hands the finished
        // world transforms to the tool, so the tool never does frame maths.
        if matches!(drag.subject, DragSubject::Elements { .. }) {
            self.update_element_drag(&drag, ray_origin, ray_direction);
            return;
        }
        let (written, pivot, readout) = match handle_kind {
            HandleKind::Axis {
                mode: GizmoMode::Rotate,
                axis,
            } => {
                let Some(point) =
                    gizmo::ray_plane_point(gizmo_origin, basis[axis], ray_origin, ray_direction)
                else {
                    return;
                };
                let delta = gizmo::wrap_angle(
                    gizmo::plane_angle(gizmo_origin, basis[axis], point) - start_measurement,
                );
                let degrees = if gizmo_settings.snap_angle {
                    gizmo::snap_to_step(delta.to_degrees(), gizmo_settings.rotate_step_degrees)
                } else {
                    delta.to_degrees()
                };
                // The axis comes from the drag's own basis, so a local-mode
                // drag turns around the object's axis and a world-mode drag
                // around the world's.
                let turn_rotation = gizmo::axis_angle_quaternion(basis[axis], degrees.to_radians());
                let combined_rotation = rotate_by_turn(turn_rotation, original.rotation);
                let written = self.write_rotation(entity, combined_rotation);
                (
                    written.then_some(combined_rotation),
                    gizmo_origin,
                    gizmo::DragReadout::Rotate { degrees },
                )
            }
            HandleKind::Axis {
                mode: GizmoMode::Translate,
                axis,
            } => {
                let Some(distance_along_axis) = gizmo::closest_distance_along_axis(
                    gizmo_origin,
                    basis[axis],
                    ray_origin,
                    ray_direction,
                ) else {
                    return;
                };
                let mut delta = distance_along_axis - start_measurement;
                if gizmo_settings.snap_translation_and_scale {
                    delta = gizmo::snap_to_step(delta, gizmo_settings.translate_step);
                }
                // The displacement is along the handle's axis, not one world
                // component. In local space the two differ as soon as the
                // object is rotated.
                let translation =
                    gizmo::add(original.translation, gizmo::scale(basis[axis], delta));
                let written = self.write_translation(entity, translation);
                (
                    written.then_some([translation[0], translation[1], translation[2], 1.0]),
                    translation,
                    gizmo::DragReadout::Translate {
                        axis,
                        distance: delta,
                    },
                )
            }
            HandleKind::Axis {
                mode: GizmoMode::Scale,
                axis,
            } => {
                let Some(distance_along_axis) = gizmo::closest_distance_along_axis(
                    gizmo_origin,
                    basis[axis],
                    ray_origin,
                    ray_direction,
                ) else {
                    return;
                };
                let scale_factor = 1.0
                    + (distance_along_axis - start_measurement) / reference_handle_length.max(1e-4);
                let mut axis_scale = original.scale[axis] * scale_factor;
                if gizmo_settings.snap_translation_and_scale {
                    axis_scale = gizmo::snap_to_step(axis_scale, gizmo_settings.scale_step);
                }
                // A zero or negative scale would make the mesh degenerate, so
                // the drag stops at the smallest positive value instead.
                let axis_scale = axis_scale.max(0.01);
                // The label shows the factor the snapped, clamped scale came
                // to, so snapping moves the number it prints.
                let effective_factor = if original.scale[axis].abs() > 1e-6 {
                    axis_scale / original.scale[axis]
                } else {
                    scale_factor
                };
                let mut updated_scale = original.scale;
                updated_scale[axis] = axis_scale;
                let written = self.write_scale(entity, updated_scale);
                (
                    written.then_some([axis_scale, 0.0, 0.0, 0.0]),
                    gizmo_origin,
                    gizmo::DragReadout::Scale {
                        factor: effective_factor,
                    },
                )
            }
            HandleKind::Plane { first, second } => {
                let Some((start_first, start_second)) = start_plane else {
                    return;
                };
                let normal = basis[3 - first - second];
                let Some(point) =
                    gizmo::ray_plane_point(gizmo_origin, normal, ray_origin, ray_direction)
                else {
                    return;
                };
                let (along_first, along_second) =
                    gizmo::plane_coordinates(gizmo_origin, basis[first], basis[second], point);
                let (mut delta_first, mut delta_second) =
                    (along_first - start_first, along_second - start_second);
                if gizmo_settings.snap_translation_and_scale {
                    delta_first = gizmo::snap_to_step(delta_first, gizmo_settings.translate_step);
                    delta_second = gizmo::snap_to_step(delta_second, gizmo_settings.translate_step);
                }
                let translation = gizmo::add(
                    gizmo::add(
                        original.translation,
                        gizmo::scale(basis[first], delta_first),
                    ),
                    gizmo::scale(basis[second], delta_second),
                );
                let written = self.write_translation(entity, translation);
                (
                    written.then_some([delta_first, delta_second, 0.0, 0.0]),
                    translation,
                    gizmo::DragReadout::Plane {
                        first_axis: first,
                        second_axis: second,
                        first: delta_first,
                        second: delta_second,
                    },
                )
            }
            HandleKind::AllAxesScale => {
                let Some(scale_factor) =
                    self.measure_all_axes_scale_factor(&drag, ray_origin, ray_direction)
                else {
                    return;
                };
                // The scale stays above zero, so the mesh never becomes
                // degenerate.
                let updated_scale = original
                    .scale
                    .map(|axis_scale| (axis_scale * scale_factor).max(0.01));
                let written = self.write_scale(entity, updated_scale);
                (
                    written.then_some([updated_scale[0], updated_scale[1], updated_scale[2], 0.0]),
                    gizmo_origin,
                    gizmo::DragReadout::Scale {
                        factor: scale_factor,
                    },
                )
            }
        };
        if let Some(drag) = self.gizmo_drag.as_mut() {
            if let Some(written) = written {
                drag.last_drag_value = Some(written);
                drag.readout = Some(readout);
            }
            drag.current_pivot = pivot;
        }
    }

    /// Returns the factor the drag of the centre cube reaches with the cursor
    /// ray, snapped when the tool snaps and never below 0.01. `None` when the
    /// ray misses the view plane.
    fn measure_all_axes_scale_factor(
        &mut self,
        drag: &GizmoDrag,
        ray_origin: [f32; 3],
        ray_direction: [f32; 3],
    ) -> Option<f32> {
        let view_plane_offset = self.measure_view_plane_offset(
            drag.view_index,
            drag.start_pivot,
            ray_origin,
            ray_direction,
        )?;
        let measured_factor = 1.0
            + (view_plane_offset - drag.start_measurement) / drag.reference_handle_length.max(1e-4);
        let gizmo_settings = self.gizmo_settings();
        let snapped_factor = if gizmo_settings.snap_translation_and_scale {
            gizmo::snap_to_step(measured_factor, gizmo_settings.scale_step)
        } else {
            measured_factor
        };
        Some(snapped_factor.max(0.01))
    }

    /// Applies one move of an element drag. It measures the pointer against
    /// the press the same way an entity drag does, turns the result into world
    /// transforms for every dragged element, and passes them to the active
    /// tool to write.
    ///
    /// The tool owns the component the elements live in, so nothing here names
    /// a field and a move records nothing in the history. The release queues
    /// the single recorded step, through the same write an undo replays.
    fn update_element_drag(
        &mut self,
        drag: &GizmoDrag,
        ray_origin: [f32; 3],
        ray_direction: [f32; 3],
    ) {
        let DragSubject::Elements { kind, press, .. } = &drag.subject else {
            return;
        };
        let gizmo_settings = self.gizmo_settings();
        let (origin, basis, reference_handle_length) =
            (drag.start_pivot, drag.basis, drag.reference_handle_length);
        let (drag_value, readout) = match drag.handle_kind {
            HandleKind::Axis {
                mode: GizmoMode::Rotate,
                axis,
            } => {
                let Some(point) =
                    gizmo::ray_plane_point(origin, basis[axis], ray_origin, ray_direction)
                else {
                    return;
                };
                let delta = gizmo::wrap_angle(
                    gizmo::plane_angle(origin, basis[axis], point) - drag.start_measurement,
                );
                let degrees = if gizmo_settings.snap_angle {
                    gizmo::snap_to_step(delta.to_degrees(), gizmo_settings.rotate_step_degrees)
                } else {
                    delta.to_degrees()
                };
                (
                    gizmo::DragValue::Angle(degrees.to_radians()),
                    gizmo::DragReadout::Rotate { degrees },
                )
            }
            HandleKind::Axis {
                mode: GizmoMode::Translate,
                axis,
            } => {
                let Some(translate_along) = gizmo::closest_distance_along_axis(
                    origin,
                    basis[axis],
                    ray_origin,
                    ray_direction,
                ) else {
                    return;
                };
                let mut axis_delta = translate_along - drag.start_measurement;
                if gizmo_settings.snap_translation_and_scale {
                    axis_delta = gizmo::snap_to_step(axis_delta, gizmo_settings.translate_step);
                }
                (
                    gizmo::DragValue::Distance(axis_delta),
                    gizmo::DragReadout::Translate {
                        axis,
                        distance: axis_delta,
                    },
                )
            }
            HandleKind::Axis {
                mode: GizmoMode::Scale,
                axis,
            } => {
                let Some(scale_along) = gizmo::closest_distance_along_axis(
                    origin,
                    basis[axis],
                    ray_origin,
                    ray_direction,
                ) else {
                    return;
                };
                let measured_factor = 1.0
                    + (scale_along - drag.start_measurement) / reference_handle_length.max(1e-4);
                // Snapping rounds the factor, not each element's own scale, so
                // every element grows by the same amount.
                let snapped_factor = if gizmo_settings.snap_translation_and_scale {
                    gizmo::snap_to_step(measured_factor, gizmo_settings.scale_step)
                } else {
                    measured_factor
                };
                let scale_factor = snapped_factor.max(0.01);
                (
                    gizmo::DragValue::Distance((scale_factor - 1.0) * reference_handle_length),
                    gizmo::DragReadout::Scale {
                        factor: scale_factor,
                    },
                )
            }
            HandleKind::Plane { first, second } => {
                let Some((start_first, start_second)) = drag.start_plane else {
                    return;
                };
                let normal = basis[3 - first - second];
                let Some(point) = gizmo::ray_plane_point(origin, normal, ray_origin, ray_direction)
                else {
                    return;
                };
                let (along_first, along_second) =
                    gizmo::plane_coordinates(origin, basis[first], basis[second], point);
                let (mut delta_first, mut delta_second) =
                    (along_first - start_first, along_second - start_second);
                if gizmo_settings.snap_translation_and_scale {
                    delta_first = gizmo::snap_to_step(delta_first, gizmo_settings.translate_step);
                    delta_second = gizmo::snap_to_step(delta_second, gizmo_settings.translate_step);
                }
                (
                    gizmo::DragValue::Plane(delta_first, delta_second),
                    gizmo::DragReadout::Plane {
                        first_axis: first,
                        second_axis: second,
                        first: delta_first,
                        second: delta_second,
                    },
                )
            }
            HandleKind::AllAxesScale => {
                let Some(scale_factor) =
                    self.measure_all_axes_scale_factor(drag, ray_origin, ray_direction)
                else {
                    return;
                };
                (
                    gizmo::DragValue::Distance((scale_factor - 1.0) * reference_handle_length),
                    gizmo::DragReadout::Scale {
                        factor: scale_factor,
                    },
                )
            }
        };
        let moves = gizmo::compute_element_moves(
            drag.handle_kind,
            origin,
            basis,
            reference_handle_length,
            press,
            drag_value,
        );
        if moves.is_empty() {
            return;
        }
        // Step 2: the tool writes the world transforms, live and unrecorded.
        // The registry is copied first so the write can borrow the world
        // mutably.
        let written = {
            let world = self.host.host_mut().engine_mut().world_mut();
            let registry = tools::tool_registry_mut(world).clone();
            registry.set_element_transforms(drag.entity, &moves, world)
        };
        let moved_elements: Vec<(u64, tools::ElementTransform)> = moves
            .iter()
            .map(|movement| (movement.element_id, movement.transform))
            .collect();
        let pivot = element_pivot(&moved_elements, origin);
        if let Some(active_drag) = self.gizmo_drag.as_mut() {
            if written {
                active_drag.subject = DragSubject::Elements {
                    kind: kind.clone(),
                    press: press.clone(),
                    moves: Some(moves),
                };
                active_drag.last_drag_value = Some(drag_value_to_components(drag_value));
                active_drag.readout = Some(readout);
            }
            active_drag.current_pivot = pivot;
        }
    }

    /// Writes a translation straight into the world. Returns false when a
    /// component refused the write.
    pub(super) fn write_translation(&mut self, entity: Entity, translation: [f32; 3]) -> bool {
        let written = self.write_transform_field(entity, "translation", &translation);
        if written {
            self.note_gizmo_write("translation", &translation);
        }
        written
    }

    /// Writes a rotation straight into the world. Returns false when a
    /// component refused the write.
    pub(super) fn write_rotation(&mut self, entity: Entity, rotation: [f32; 4]) -> bool {
        let written = self.write_transform_field(entity, "rotation", &rotation);
        if written {
            self.note_gizmo_write("rotation", &rotation);
        }
        written
    }

    /// Writes a scale straight into the world. Returns false when a component
    /// refused the write.
    pub(super) fn write_scale(&mut self, entity: Entity, scale: [f32; 3]) -> bool {
        let written = self.write_transform_field(entity, "scale", &scale);
        if written {
            self.note_gizmo_write("scale", &scale);
        }
        written
    }

    /// Notes what the drag in flight last wrote, so its release can record
    /// one step for it. A restore has no drag in flight and notes nothing.
    pub(super) fn note_gizmo_write(
        &mut self,
        transform_field: &'static str,
        component_values: &[f32],
    ) {
        if let Some(drag) = self.gizmo_drag.as_mut() {
            drag.last_written_field_and_values = Some((transform_field, component_values.to_vec()));
        }
    }

    /// Writes one transform field's components, in order, and returns false
    /// when any of them was refused.
    ///
    /// A refusal is logged here, where the entity, the field and the element
    /// index are still known. Callers only see a `false`, which becomes
    /// `ended without a move` and reads the same as a drag that never moved.
    pub(super) fn write_transform_field(
        &mut self,
        entity: Entity,
        transform_field: &str,
        component_values: &[f32],
    ) -> bool {
        let world = self.host.host_mut().engine_mut().world_mut();
        let mut written = true;
        for (index, value) in component_values.iter().enumerate() {
            if let Err(error) = world.write_component_array_element(
                entity,
                TRANSFORM_SHARED_NAME,
                transform_field,
                index,
                FieldValue::F32(*value),
            ) {
                warn!(
                    target: telemetry_target::EDITOR,
                    entity = %entity,
                    field = %transform_field,
                    index,
                    error = %error,
                    "gizmo write refused"
                );
                written = false;
            }
        }
        written
    }

    /// Writes the whole transform from before the press back, so a cancelled
    /// drag leaves the object exactly where it started. Returns false when
    /// any of the three writes was refused, so the cancel can say so instead
    /// of reporting a clean restore.
    pub(super) fn restore_transform(
        &mut self,
        entity: Entity,
        transform: &TransformComponent,
    ) -> bool {
        let mut restored = self.write_translation(entity, transform.translation);
        restored &= self.write_rotation(entity, transform.rotation);
        restored &= self.write_scale(entity, transform.scale);
        restored
    }

    /// Turns the drag that just ended into one recorded step, so `Ctrl+Z`
    /// after a drag undoes it the way it undoes every other edit.
    ///
    /// The press's value is written back first. That write is required: the
    /// recorded command takes its inverse from the world's current value,
    /// which the drag has already overwritten with the final one. Without the
    /// write, the step would record the final value as its starting point,
    /// and the first undo would use up a history entry and change nothing.
    pub(super) fn record_gizmo_drag(&mut self, drag: &GizmoDrag, mode: GizmoMode) {
        // An element drag records the moves the tool already took: the command
        // carries the world transforms, and the applier reads the press's own
        // transforms off the tool for its inverse.
        if let DragSubject::Elements { kind, press, moves } = &drag.subject {
            let Some(moves) = moves else {
                return;
            };
            let press_moves: Vec<tools::ElementMove> = press
                .iter()
                .map(|(element, transform)| tools::ElementMove {
                    element_id: *element,
                    transform: *transform,
                })
                .collect();
            let world = self.host.host_mut().engine_mut().world_mut();
            // The same reason the entity path writes its press value back: the
            // recorded command takes its inverse from the world's current
            // value, which the drag has already overwritten.
            let registry = tools::tool_registry_mut(world).clone();
            registry.set_element_transforms(drag.entity, &press_moves, world);
            let label = format!("gizmo {}", gizmo_mode_name(mode));
            let command = EditorCommand::SetElementTransforms {
                entity: drag.entity,
                kind: kind.clone(),
                moves: moves.clone(),
            };
            if let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() {
                pending.push_recorded(vec![command], label, None);
            }
            debug!(
                target: telemetry_target::EDITOR,
                entity = %drag.entity,
                kind = kind.as_str(),
                elements = moves.len(),
                "element drag recorded"
            );
            return;
        }
        let Some((transform_field, component_values)) = drag.last_written_field_and_values.as_ref()
        else {
            return;
        };
        let pressed_values = match *transform_field {
            "rotation" => drag.original_transform.rotation.to_vec(),
            "scale" => drag.original_transform.scale.to_vec(),
            _ => drag.original_transform.translation.to_vec(),
        };
        let Some(edits) = gizmo::collect_released_drag_edits(&pressed_values, component_values)
        else {
            return;
        };
        self.write_transform_field(drag.entity, transform_field, &pressed_values);
        let recorded_commands = edits
            .into_iter()
            .map(|(index, component_value)| {
                inspector::build_element_edit(
                    drag.entity,
                    TRANSFORM_SHARED_NAME,
                    transform_field,
                    index,
                    FieldValue::F32(component_value),
                )
                .0
            })
            .collect();
        let label = format!("gizmo {}", gizmo_mode_name(mode));
        let world = self.host.host_mut().engine_mut().world_mut();
        if let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() {
            pending.push_recorded(recorded_commands, label, None);
        }
        debug!(
            target: telemetry_target::EDITOR,
            entity = %drag.entity,
            field = %transform_field,
            "gizmo drag recorded"
        );
    }

    /// Ends the drag in flight and reports what it wrote. The guides and the
    /// active highlight go with it, so the handles are drawn in their idle or
    /// hovered look on the next frame.
    pub(super) fn end_gizmo_drag(&mut self) {
        let Some(drag) = self.gizmo_drag.take() else {
            return;
        };
        let gizmo_settings = self.gizmo_settings();
        let mode = gizmo_drag_mode(drag.handle_kind);
        match (drag.handle_kind.plane(), drag.last_drag_value) {
            (Some((first, second)), Some(value)) => debug!(
                target: telemetry_target::EDITOR,
                mode = gizmo_mode_name(mode),
                plane = gizmo_plane_name(first, second),
                entity = %drag.entity,
                value = ?value,
                snapped = gizmo_settings.is_snapping(mode),
                "gizmo drag ended"
            ),
            (Some((first, second)), None) => debug!(
                target: telemetry_target::EDITOR,
                mode = gizmo_mode_name(mode),
                plane = gizmo_plane_name(first, second),
                entity = %drag.entity,
                "gizmo drag ended without a move"
            ),
            (None, Some(value)) => debug!(
                target: telemetry_target::EDITOR,
                mode = gizmo_mode_name(mode),
                axis = find_dragged_axis_name(drag.handle_kind),
                entity = %drag.entity,
                value = ?value,
                snapped = gizmo_settings.is_snapping(mode),
                "gizmo drag ended"
            ),
            (None, None) => debug!(
                target: telemetry_target::EDITOR,
                mode = gizmo_mode_name(mode),
                axis = find_dragged_axis_name(drag.handle_kind),
                entity = %drag.entity,
                "gizmo drag ended without a move"
            ),
        }
        self.record_gizmo_drag(&drag, mode);
        self.set_hovered_handle(drag.view_index, None);
    }

    /// Cancels the drag in flight. The transform from before the press is
    /// written back and the drag is dropped, so losing the focus leaves no
    /// half-applied move (and no guides) behind.
    pub(super) fn cancel_gizmo_drag(&mut self) {
        let Some(drag) = self.gizmo_drag.take() else {
            return;
        };
        // An element drag is undone through the tool that wrote it, so the
        // press's transforms come back the same way every other element write
        // goes out.
        let restored = match &drag.subject {
            DragSubject::Elements { press, .. } => {
                let press_moves: Vec<tools::ElementMove> = press
                    .iter()
                    .map(|(element, transform)| tools::ElementMove {
                        element_id: *element,
                        transform: *transform,
                    })
                    .collect();
                let world = self.host.host_mut().engine_mut().world_mut();
                let registry = tools::tool_registry_mut(world).clone();
                registry.set_element_transforms(drag.entity, &press_moves, world)
            }
            DragSubject::Entity => self.restore_transform(drag.entity, &drag.original_transform),
        };
        if !restored {
            warn!(
                target: telemetry_target::EDITOR,
                entity = %drag.entity,
                "gizmo drag restore failed"
            );
        }
        debug!(
            target: telemetry_target::EDITOR,
            mode = gizmo_mode_name(gizmo_drag_mode(drag.handle_kind)),
            entity = %drag.entity,
            "gizmo drag canceled"
        );
        self.set_hovered_handle(drag.view_index, None);
    }

    /// Drops every interaction in flight. The focus was lost, so no press or
    /// release is coming to finish them.
    pub(super) fn cancel_interactions(&mut self, reason: &str) {
        self.cancel_flight(reason);
        if self.camera_drag.take().is_some() {
            debug!(
                target: telemetry_target::EDITOR,
                reason,
                "camera navigation canceled"
            );
        }
        self.cancel_gizmo_drag();
        self.cancel_marquee(reason);
        self.press_pick = None;
        // The button's release is going to another window, so a border-band
        // resize would never be told the press ended.
        self.left_button_down = false;
        self.press_pointer = None;
        self.end_resize_drag(reason);
        self.set_hovered_handle(self.active_view_index, None);
    }

    /// Presses one handle of the active tool for the scripted channel. The
    /// press pixel is the handle's grab point projected, so the pick that
    /// answers it proves the same geometry the renderer draws.
    pub(super) fn start_synthetic_gizmo_drag(
        &mut self,
        handle: u32,
        pixel_delta: Option<(f32, f32)>,
    ) {
        // Step 1: refuse the request when it cannot run. That covers an
        // unknown handle, another drag in flight, no visible view, and no
        // selected entity with a transform.
        let Some(handle_kind) = gizmo::handle_kind(handle) else {
            warn!(
                target: telemetry_target::EDITOR,
                handle,
                "gizmo drag refused: unknown handle"
            );
            return;
        };
        if self.gizmo_drag.is_some() {
            debug!(
                target: telemetry_target::EDITOR,
                "gizmo drag refused: one is already in flight"
            );
            return;
        }
        let Some(view) = self.visible_scene_view() else {
            warn!(
                target: telemetry_target::EDITOR,
                "gizmo drag refused: no scene view is visible"
            );
            return;
        };
        let (origin, basis) = {
            let world = self.host.host_mut().engine_mut().world_mut();
            let gizmo_state = world
                .get_resource::<GizmoState>()
                .copied()
                .unwrap_or_default();
            let selected_entity = world
                .get_resource::<EditorSelection>()
                .and_then(|selection| selection.primary_entity());
            let Some(entity) = selected_entity else {
                warn!(
                    target: telemetry_target::EDITOR,
                    "gizmo drag refused: nothing is selected"
                );
                return;
            };
            let Some(transform) = read_transform(world, entity) else {
                warn!(
                    target: telemetry_target::EDITOR,
                    entity = %entity,
                    "gizmo drag refused: the entity has no transform"
                );
                return;
            };
            let basis = gizmo_frame_basis(world, entity, gizmo_state, &transform);
            let origin = match element_drag_elements(world, entity) {
                Some((_, press)) => element_pivot(&press, transform.translation),
                None => transform.translation,
            };
            (origin, basis)
        };
        // Step 2: project the handle's own grab point into the view's pixels.
        // Each handle is grabbed where its geometry carries it. A rotation
        // ring is grabbed at its radius on the diagonal between two axes,
        // clear of the other two rings. A plane square is grabbed at its
        // centre, a straight handle just short of its tip, and the cube that
        // scales every axis at the origin.
        let handle_length = self.handle_length(view, origin);
        let grab_point = match handle_kind {
            HandleKind::Axis { axis, .. } => match gizmo_drag_mode(handle_kind) {
                GizmoMode::Rotate => gizmo::add(
                    origin,
                    gizmo::scale(
                        gizmo::normalize(gizmo::add(basis[(axis + 1) % 3], basis[(axis + 2) % 3]))
                            .unwrap_or(basis[axis]),
                        handle_length,
                    ),
                ),
                _ => gizmo::add(
                    origin,
                    gizmo::scale(basis[axis], handle_length * GIZMO_PRESS_FRACTION),
                ),
            },
            HandleKind::Plane { first, second } => gizmo::add(
                origin,
                gizmo::add(
                    gizmo::scale(basis[first], handle_length * gizmo::PLANE_OFFSET),
                    gizmo::scale(basis[second], handle_length * gizmo::PLANE_OFFSET),
                ),
            ),
            HandleKind::AllAxesScale => origin,
        };
        let Some((x, y)) = self.project_to_screen_in_view(view, grab_point) else {
            warn!(
                target: telemetry_target::EDITOR,
                "gizmo drag refused: the handle is behind the camera"
            );
            return;
        };
        // Step 3: press the handle the CPU hit test finds at the grab pixel,
        // then run the drag. A scripted grab needs no GPU pick: the CPU test is
        // the one a real press uses, and it answers without waiting a frame.
        match handle_kind.plane() {
            Some((first, second)) => debug!(
                target: telemetry_target::EDITOR,
                plane = gizmo_plane_name(first, second),
                x,
                y,
                "gizmo drag press"
            ),
            None => debug!(
                target: telemetry_target::EDITOR,
                axis = find_dragged_axis_name(handle_kind),
                x,
                y,
                "gizmo drag press"
            ),
        }
        // The grab pixel projects onto the handle's own geometry. The CPU hit
        // test answers with the handle a real press would grab, so the scripted
        // press and a click reach the same handle.
        if !matches!(self.scene_handle_at(view, x, y), Some(SceneHandle::Gizmo(grabbed)) if grabbed == handle)
        {
            warn!(
                target: telemetry_target::EDITOR,
                handle,
                x,
                y,
                "gizmo drag refused: the grab pixel hit no handle"
            );
            return;
        }
        debug!(
            target: telemetry_target::EDITOR,
            handle,
            "scene pick handle"
        );
        debug!(
            target: telemetry_target::EDITOR,
            view,
            handle,
            path = "handle",
            "gizmo press"
        );
        self.set_hovered_handle(view, Some(handle));
        self.begin_gizmo_drag(view, handle, x, y);
        if let Some((delta_x, delta_y)) = pixel_delta {
            if self.gizmo_drag.is_some() {
                // One frame's press, move and release, through the same
                // projections a real drag uses.
                self.update_gizmo_drag(x + delta_x, y + delta_y);
                self.end_gizmo_drag();
            } else {
                warn!(
                    target: telemetry_target::EDITOR,
                    "gizmo drag refused the scripted press"
                );
            }
        }
    }

    /// Returns the gizmo settings from the world, or the defaults when no
    /// state exists.
    pub(super) fn gizmo_settings(&mut self) -> GizmoSettings {
        let world = self.host.host_mut().engine_mut().world_mut();
        world
            .get_resource::<GizmoState>()
            .map(|gizmo_state| gizmo_state.settings)
            .unwrap_or_default()
    }
}

/// One scene view's camera basis and projection terms, in the surface's
/// physical pixels.
///
/// Built by [`EditorWindow::screen_projection`]. Every point a frame projects
/// into the same view shares these terms, so they are captured once rather
/// than recomputed for each point.
#[derive(Clone, Copy, Debug)]
pub(super) struct ScreenProjection {
    eye: [f32; 3],
    forward: [f32; 3],
    right: [f32; 3],
    up: [f32; 3],
    tangent: f32,
    aspect: f32,
    width: f32,
    height: f32,
}

impl ScreenProjection {
    /// Where `point` appears on the view's surface, in physical pixels, or
    /// `None` when it is at or behind the camera.
    pub(super) fn project(&self, point: [f32; 3]) -> Option<(f32, f32)> {
        let eye_to_point = gizmo::subtract(point, self.eye);
        let depth = gizmo::dot(eye_to_point, self.forward);
        if depth <= 1e-4 {
            return None;
        }
        let ndc_x = gizmo::dot(eye_to_point, self.right) / (depth * self.tangent * self.aspect);
        let ndc_y = gizmo::dot(eye_to_point, self.up) / (depth * self.tangent);
        Some((
            (ndc_x + 1.0) * 0.5 * self.width,
            (1.0 - ndc_y) * 0.5 * self.height,
        ))
    }

    /// The surface's size, in physical pixels.
    pub(super) fn size(&self) -> (f32, f32) {
        (self.width, self.height)
    }
}
