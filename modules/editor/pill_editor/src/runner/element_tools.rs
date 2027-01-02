//! The active tool's elements: drawing them, picking them and selecting them.
//!
//! # Responsibilities
//!
//! - Publish what the active tool reports for the selected entity as point
//!   handles the pointer can hit, styled for selection and hover, and log the
//!   pixels each one projects to.
//! - Answer which handle a pixel of one scene view hits, and apply an element
//!   click to the shared selection as one recorded step.
//! - Run the marquee: the drag a press in empty space starts while the active
//!   tool offers a kind that allows box select.
//!
//! # Design
//!
//! The editor owns every generic part; a tool only reports where its elements
//! are, which kind each element is, and what a kind looks like
//! ([`pill_editor_core::tools`]). This module turns that report into the
//! frame's drawn handles, the handle-to-target map and the screen projections,
//! so a plain click, a Ctrl click, a Shift click or a marquee needs no tool
//! code at all - and a tool that reports nothing costs nothing.
//!
//! The hover and the press are both decided by a CPU hit test in this module,
//! against the exact pixels the handle was projected to. That is why the
//! handle that lights up under the pointer is the handle a press grabs. A
//! press that hits no handle is not an element press at all: the press handler
//! starts a marquee candidate or queues a scene pick, and a pick answers with
//! the entity under the pixel, never with a handle. An element press itself
//! ends in [`EditorWindow::apply_element_click`].
//!
//! The handles are rebuilt from the tool every frame and never cached across
//! one: a component edit can move or remove an element, and a handle that
//! outlived its element would select something that is no longer there.

// Current crate
use super::*;

// =============================================================================
// Constants
// =============================================================================

/// How far a press must travel, in pixels, before its drag counts as a
/// marquee instead of a click. While no move has gone this far along either
/// axis, the release is still the click that asks the scene what is under the
/// pointer.
pub(super) const MARQUEE_DRAG_PIXELS: f32 = 3.0;

// =============================================================================
// Types
// =============================================================================

/// What a scene pixel hits among the editor's own handles.
///
/// The element band and the gizmo's ids never overlap (`gizmo` keeps the
/// element band far above its own ids), so a handle id says which kind of
/// answer it is. This type carries that answer to the caller acting on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SceneHandle {
    /// One of the active tool's element handles.
    Element(u32),
    /// One of the transform gizmo's handles.
    Gizmo(u32),
}

// =============================================================================
// EditorWindow
// =============================================================================

impl EditorWindow {
    /// Publishes the active tool's elements as this frame's handles.
    ///
    /// Each handle is drawn as a debug-draw point, so it keeps the same pixel
    /// size in every scene view. The same frame stores each handle's world
    /// position, kind and handle id, which the press, the hover and the
    /// marquee read. A tool that reports nothing clears all of them, so
    /// nothing from an earlier tool can still be pressed.
    pub(super) fn publish_element_handles(&mut self) {
        // Step 1: read the frame's inputs and drop the world borrow before any
        // camera helper borrows `self`. The subject is the entity the element
        // selection belongs to, or the primary when nothing is selected yet.
        let frame_element_report = {
            let world = self.host.host_mut().engine_mut().world_mut();
            let tool_registry = world.get_resource::<tools::ToolRegistry>();
            let selection = world.get_resource::<EditorSelection>();
            match (tool_registry, selection) {
                (Some(tool_registry), Some(selection)) => {
                    let selected_elements = selection.elements().clone();
                    selection
                        .elements()
                        .element_owner()
                        .or_else(|| selection.primary_entity())
                        .filter(|entity| tool_registry.active_tool_reports_elements(*entity, world))
                        .map(|entity| {
                            let element_kinds = tool_registry.collect_active_kinds(entity, world);
                            let reported_elements =
                                tool_registry.collect_active_elements(entity, world);
                            (entity, reported_elements, element_kinds, selected_elements)
                        })
                }
                _ => None,
            }
        };
        let Some((entity, reported_elements, element_kinds, selected_elements)) =
            frame_element_report
        else {
            self.element_handles.clear();
            self.element_kinds.clear();
            self.element_handle_map = gizmo::ElementHandleMap::new();
            self.element_logged = None;
            // A hover that pointed at an element handle belongs to handles
            // that are no longer drawn, so it is dropped with them. Leaving it
            // set would report an interaction nothing on screen owns.
            if self
                .hovered_handle
                .is_some_and(|handle| gizmo::element_handle_slot(handle).is_some())
            {
                self.hovered_handle = None;
            }
            return;
        };
        // Step 2: build the handles and hand them to the debug drawing the
        // renderer reads, beside the transform gizmo's own handles.
        let handle_states = HandleStates {
            hovered_handle_id: self.hovered_handle,
            active_handle_id: None,
        };
        let (element_handles, element_handle_map) = tools::build_element_handles(
            &reported_elements,
            &element_kinds,
            entity,
            &selected_elements,
            handle_states,
        );
        if !element_handles.is_empty() {
            let world = self.host.host_mut().engine_mut().world_mut();
            let debug_draw = ensure_resource_with::<DebugDraw>(world, || DebugDraw::new(true));
            for element_handle in &element_handles {
                debug_draw.gizmo_point(
                    element_handle.transform.translation,
                    element_handle.size_pixels,
                    element_handle.shape,
                    element_handle.color,
                    element_handle.handle_id,
                );
            }
        }
        // Step 3: log the pixels each handle projects to in the active view,
        // on a change or on the heartbeat. The editor's step suites read those
        // pixels to hover, click and drag the handles.
        let active_view_index = self.active_view_index;
        let log_rows: Vec<(u64, i32, i32, bool)> = element_handles
            .iter()
            .map(|element| {
                let (x, y) = self
                    .project_to_screen_in_view(active_view_index, element.transform.translation)
                    .map(|(x, y)| (x.round() as i32, y.round() as i32))
                    .unwrap_or((-1, -1));
                (element.element_id, x, y, element.selected)
            })
            .collect();
        let log_signature = (active_view_index, log_rows.clone());
        if self.element_logged.as_ref() != Some(&log_signature)
            || self.frame_index.is_multiple_of(GIZMO_HEARTBEAT_FRAME_COUNT)
        {
            self.element_logged = Some(log_signature);
            debug!(
                target: telemetry_target::EDITOR,
                entity = %entity,
                kind_count = element_kinds.len(),
                handles = element_handles.len(),
                "element handles"
            );
            for (element, (_, x, y, selected)) in element_handles.iter().zip(&log_rows) {
                debug!(
                    target: telemetry_target::EDITOR,
                    view = active_view_index,
                    kind = element.kind.as_str(),
                    element = element.element_id,
                    handle = element.handle_id,
                    x,
                    y,
                    selected,
                    "element handle"
                );
            }
        }
        self.element_handles = element_handles;
        self.element_kinds = element_kinds;
        self.element_handle_map = element_handle_map;
        // A hover on an element that this frame no longer reports is dropped
        // with it, so the hover state names something that is on screen.
        if let Some(handle) = self.hovered_handle {
            if gizmo::element_handle_slot(handle).is_some()
                && !self
                    .element_handles
                    .iter()
                    .any(|element| element.handle_id == handle)
            {
                self.hovered_handle = None;
            }
        }
    }

    /// The element handle under one pixel of one scene view.
    ///
    /// The pixel test is the square [`tools::ElementHandle::covers_pixel`]
    /// describes; where widened squares overlap, the handle nearest the eye
    /// answers, the last reported handle winning a tie. A handle that lights
    /// up under the pointer is the handle a press selects.
    pub(super) fn element_handle_at(&self, view_index: usize, x: f32, y: f32) -> Option<u32> {
        let centres: Vec<Option<(f32, f32)>> = self
            .element_handles
            .iter()
            .map(|element| {
                self.project_to_screen_in_view(view_index, element.transform.translation)
            })
            .collect();
        tools::pick_element_handle(
            &self.element_handles,
            &centres,
            self.cameras[view_index].displayed().eye(),
            x,
            y,
        )
    }

    /// What one pixel of one scene view hits. An element handle wins over a
    /// gizmo handle, because the element points draw on top of the gizmo.
    pub(super) fn scene_handle_at(&self, view_index: usize, x: f32, y: f32) -> Option<SceneHandle> {
        if let Some(handle) = self.element_handle_at(view_index, x, y) {
            return Some(SceneHandle::Element(handle));
        }
        self.handle_at(view_index, x, y).map(SceneHandle::Gizmo)
    }

    /// Whether the active tool offers a kind a marquee may select, which is
    /// what makes a press in empty space start one.
    pub(super) fn active_tool_allows_box_select(&self) -> bool {
        self.element_kinds.iter().any(|kind| kind.allows_box_select)
    }

    /// Applies one element click to the shared selection as one recorded step,
    /// using this frame's report order for a range.
    pub(super) fn apply_element_click(
        &mut self,
        element_handle_target: gizmo::ElementHandleTarget,
        click: SelectionClick,
    ) {
        let element_report = self.element_report();
        self.apply_element_click_with(element_handle_target, click, &element_report);
    }

    /// Applies one element click against an explicit report order.
    ///
    /// The pointer path passes this frame's handles, and the scripted channel
    /// passes the report it just read, so neither depends on the other's
    /// frame. The active tool is asked first, and it may select what it likes,
    /// queue recorded commands, or stop the press. Only
    /// [`tools::PressResponse::Default`] lets the editor's own rule run; that
    /// is how a component tool overrides a click without the editor knowing
    /// anything about it. A refusal changes nothing and logs why.
    pub(super) fn apply_element_click_with(
        &mut self,
        element_handle_target: gizmo::ElementHandleTarget,
        click: SelectionClick,
        element_report: &[ElementRef],
    ) {
        let clicked_element = ElementRef {
            entity: element_handle_target.entity,
            id: element_handle_target.element_id,
        };
        let world = self.host.host_mut().engine_mut().world_mut();
        // Step 1: offer the press to the tool, with what is selected now. The
        // answer is taken before the editor's own rule runs, so a tool can
        // select what it likes, queue recorded commands, or stop the press.
        let selected_element_ids: Vec<u64> = world
            .get_resource::<EditorSelection>()
            .map(|selection| {
                selection
                    .elements()
                    .elements()
                    .iter()
                    .map(|element| element.id)
                    .collect()
            })
            .unwrap_or_default();
        let tool_registry = tools::tool_registry_mut(world).clone();
        let press_response = tool_registry.respond_to_element_press(
            element_handle_target.entity,
            element_handle_target.element_id,
            &element_handle_target.kind_name,
            click,
            &selected_element_ids,
            world,
        );
        match press_response {
            tools::PressResponse::Default => {}
            tools::PressResponse::Consume => {
                debug!(
                    target: telemetry_target::EDITOR,
                    entity = %element_handle_target.entity,
                    element = element_handle_target.element_id,
                    "element press consumed"
                );
                return;
            }
            tools::PressResponse::Select(ids) => {
                let elements: Vec<ElementRef> = ids
                    .into_iter()
                    .map(|id| ElementRef {
                        entity: element_handle_target.entity,
                        id,
                    })
                    .collect();
                let element_count = elements.len();
                queue_element_selection(world, element_handle_target.kind_name.clone(), elements);
                debug!(
                    target: telemetry_target::EDITOR,
                    entity = %element_handle_target.entity,
                    element = element_handle_target.element_id,
                    count = element_count,
                    "element press selected"
                );
                return;
            }
            tools::PressResponse::Commands(commands) => {
                let command_count = commands.len();
                queue_tool_commands(world, commands);
                debug!(
                    target: telemetry_target::EDITOR,
                    entity = %element_handle_target.entity,
                    element = element_handle_target.element_id,
                    commands = command_count,
                    "element press commands queued"
                );
                return;
            }
        }
        // Step 2: the editor's own rule, which is the replace, add and range
        // behaviour every click has when no tool overrides it.
        let Some(selection) = world.get_resource::<EditorSelection>() else {
            return;
        };
        let next_selection = match selection.elements_for_click(
            click,
            clicked_element,
            &element_handle_target.kind_name,
            element_report,
        ) {
            Ok(next) => next,
            Err(refusal) => {
                warn!(
                    target: telemetry_target::EDITOR,
                    entity = %element_handle_target.entity,
                    kind = element_handle_target.kind_name.as_str(),
                    reason = %refusal,
                    "element selection refused"
                );
                return;
            }
        };
        let element_kind = next_selection.kind().to_string();
        let elements = next_selection.elements().to_vec();
        let element_count = elements.len();
        queue_element_selection(world, element_kind, elements);
        debug!(
            target: telemetry_target::EDITOR,
            entity = %element_handle_target.entity,
            kind = element_handle_target.kind_name.as_str(),
            element = element_handle_target.element_id,
            count = element_count,
            shift = click == SelectionClick::Range,
            add = click == SelectionClick::Add,
            "element clicked"
        );
    }

    /// The elements this frame's handles stand for, in the tool's report
    /// order.
    pub(super) fn element_report(&self) -> Vec<ElementRef> {
        self.element_handles
            .iter()
            .map(|element| ElementRef {
                entity: element.entity,
                id: element.element_id,
            })
            .collect()
    }

    /// Starts a marquee at a press in empty space. The drag only becomes a
    /// marquee once the pointer moves at least [`MARQUEE_DRAG_PIXELS`] pixels
    /// along one axis. Until then it is still the click that asks what is
    /// under the pixel.
    pub(super) fn begin_marquee(&mut self, view_index: usize, point: (f32, f32)) {
        self.marquee = Some(MarqueeDrag {
            view_index,
            press_position: point,
            pointer_position: point,
            live: false,
        });
    }

    /// Feeds one move to a marquee, making it live on the move that reaches
    /// the drag threshold.
    pub(super) fn update_marquee(&mut self, view_index: usize, point: (f32, f32)) {
        let Some(drag) = self
            .marquee
            .as_mut()
            .filter(|drag| drag.view_index == view_index)
        else {
            return;
        };
        drag.pointer_position = point;
        if drag.live {
            return;
        }
        if (point.0 - drag.press_position.0).abs() < MARQUEE_DRAG_PIXELS
            && (point.1 - drag.press_position.1).abs() < MARQUEE_DRAG_PIXELS
        {
            return;
        }
        drag.live = true;
        let (press_position, pointer_position) = (drag.press_position, drag.pointer_position);
        debug!(
            target: telemetry_target::EDITOR,
            view = view_index,
            from_x = press_position.0,
            from_y = press_position.1,
            to_x = pointer_position.0,
            to_y = pointer_position.1,
            state = "started",
            "element marquee"
        );
    }

    /// Takes the marquee open for `view`, if any, so the release can decide
    /// what it was.
    pub(super) fn take_marquee(&mut self, view_index: usize) -> Option<MarqueeDrag> {
        self.marquee.take_if(|drag| drag.view_index == view_index)
    }

    /// Applies a live marquee. The elements of one kind that the rectangle
    /// covers become the selection, in one recorded step.
    pub(super) fn apply_marquee(&mut self, drag: MarqueeDrag) {
        let mut projected_elements = Vec::new();
        for element in &self.element_handles {
            let Some((x, y)) =
                self.project_to_screen_in_view(drag.view_index, element.transform.translation)
            else {
                continue;
            };
            projected_elements.push(tools::ProjectedElement {
                element: ElementRef {
                    entity: element.entity,
                    id: element.element_id,
                },
                kind: element.kind.clone(),
                x,
                y,
            });
        }
        let rect = tools::MarqueeRect::from_corners(drag.press_position, drag.pointer_position);
        let marquee_selection =
            tools::build_marquee_selection(&projected_elements, rect, &self.element_kinds);
        let element_kind = marquee_selection.kind().to_string();
        let elements = marquee_selection.elements().to_vec();
        let element_count = elements.len();
        let world = self.host.host_mut().engine_mut().world_mut();
        if let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() {
            // An empty selection is recorded too. A marquee over nothing is
            // the clear a person expects, in one undoable step.
            pending.push_recorded(
                vec![EditorCommand::SetElementSelection {
                    kind: element_kind,
                    elements,
                }],
                "box select elements",
                None,
            );
        }
        debug!(
            target: telemetry_target::EDITOR,
            view = drag.view_index,
            count = element_count,
            state = "released",
            "element marquee"
        );
    }

    /// Drops the marquee in flight because no release is coming.
    pub(super) fn cancel_marquee(&mut self, cancellation_reason: &str) {
        if let Some(drag) = self.marquee.take() {
            debug!(
                target: telemetry_target::EDITOR,
                view = drag.view_index,
                reason = cancellation_reason,
                state = "canceled",
                "element marquee"
            );
        }
    }

    /// The marquee the shell draws over a viewport, in the main window's
    /// logical points like its badges, or `None` when no live drag is open.
    pub(super) fn shell_marquee(&self) -> Option<ShellMarquee> {
        let drag = self.marquee.as_ref().filter(|drag| drag.live)?;
        let (origin_x, origin_y) = self.view_origin(drag.view_index);
        let rect = tools::MarqueeRect::from_corners(drag.press_position, drag.pointer_position);
        Some(ShellMarquee {
            view_index: drag.view_index,
            rect: ShellRect {
                x: (origin_x + rect.min_x) / self.scale_factor,
                y: (origin_y + rect.min_y) / self.scale_factor,
                width: (rect.max_x - rect.min_x) / self.scale_factor,
                height: (rect.max_y - rect.min_y) / self.scale_factor,
            },
        })
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Queues one recorded element-selection step.
///
/// No coalesce key: every plain, add and range click, every tool answer and
/// every clear is its own undo step, which is the gesture rule the transform
/// gizmo follows.
pub(super) fn queue_element_selection(
    world: &mut pill_engine_core::World,
    element_kind: String,
    elements: Vec<ElementRef>,
) {
    if let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() {
        pending.push_recorded(
            vec![EditorCommand::SetElementSelection {
                kind: element_kind,
                elements,
            }],
            "select elements",
            None,
        );
    }
}

/// Queues the commands a tool answered a press or a key with, as one recorded
/// step.
pub(super) fn queue_tool_commands(
    world: &mut pill_engine_core::World,
    commands: Vec<EditorCommand>,
) {
    if commands.is_empty() {
        return;
    }
    if let Some(pending) = world.get_resource_mut::<PendingEditorCommands>() {
        pending.push_recorded(commands, "tool edit", None);
    }
}
