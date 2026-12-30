//! The Spline Tool panel.
//!
//! # Responsibilities
//!
//! - [`draw_spline_tool_panel`]: list the entities that carry a spline, select
//!   one, show its values, and edit them through the same recorded commands
//!   the Inspector uses.
//! - [`build_reseed_window_request`]: the re-seed confirmation, a modal the
//!   shell owns and this panel draws.
//! - [`build_reseed_write`]: the write the confirmation applies when the
//!   person accepts the re-seed.
//!
//! # Design
//!
//! The panel is the example a module's editor crate is written against: it
//! names no type from another crate. A spline is found by the name of its
//! component (`archetype` holds the component names joined, as the Entities
//! tab shows them), and its values arrive as text through [`PanelContext`].
//! Nothing here can therefore outlive the module that registered it.

// Current crate
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
use pill_editor_shell::shell::*;

// =============================================================================
// Constants
// =============================================================================

/// The panel's registry id.
pub const SPLINE_PANEL_ID: &str = "shell.spline_tool";
/// The end of the spline component's registered type name.
pub const SPLINE_COMPONENT: &str = "Spline";
/// The re-seed confirmation's window id.
pub const RESEED_WINDOW_ID: &str = "spline.reseed";
/// How many control points a re-seed leaves in use.
pub const RESEED_POINT_COUNT: usize = 4;

/// The component field the control points live in.
pub const SPLINE_POINTS_FIELD: &str = "control_points";

/// How many control-point rows the panel draws. A spline can hold more points
/// than fit on screen; the rest stay reachable in the Inspector.
pub const SHOWN_POINT_COUNT: usize = 8;

// =============================================================================
// Types
// =============================================================================

/// The data behind the re-seed write: the entity it edits and the
/// control-point count it sets.
pub struct ReseedWrite {
    /// The entity the spline belongs to.
    pub entity: Entity,
    /// The control-point count the write sets.
    pub point_count: usize,
}

impl ReseedWrite {
    /// Turns the confirmation into the recorded panel command that applies it.
    pub fn into_command(self) -> PanelCommand {
        PanelCommand::SetField {
            entity: self.entity,
            component: SPLINE_COMPONENT.to_string(),
            field: "control_point_count".to_string(),
            value: self.point_count.to_string(),
        }
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Draws the panel's tab, or the re-seed confirmation's body when the draw is
/// for that window.
pub fn draw_spline_tool_panel(ui: &mut egui::Ui, panel_context: &mut PanelContext<'_>) {
    // Step 1: the re-seed confirmation draws its own body and nothing else.
    if panel_context.window_id == Some(RESEED_WINDOW_ID) {
        draw_reseed_body(ui, panel_context);
        return;
    }
    // Step 2: list the entities that carry a spline; a row selects one.
    ui.heading("Spline Tool");
    ui.label("Edits a spline through the editor's recorded commands.");
    ui.separator();
    let spline_rows: Vec<PanelEntityRow> = panel_context
        .entities
        .iter()
        .filter(|row| row.archetype_label.contains(SPLINE_COMPONENT))
        .cloned()
        .collect();
    if spline_rows.is_empty() {
        ui.label("No entity carries a spline.");
        return;
    }
    for row in &spline_rows {
        let selected = panel_context.selected_entity == Some(row.entity);
        let row_label = format!("{} ({})", row.display_label, row.entity);
        if widgets::record_response(
            ElementRole::ListRow,
            Some(row_label.as_str()),
            ui.selectable_label(selected, row_label.as_str()),
        )
        .clicked()
        {
            panel_context
                .commands
                .push(PanelCommand::SelectEntity(row.entity));
        }
    }
    let Some(detail) = panel_context.selected_entity_detail else {
        ui.separator();
        ui.label("Select a spline to edit it.");
        return;
    };
    let Some(component) = detail
        .components
        .iter()
        .find(|component| component.type_name == SPLINE_COMPONENT)
    else {
        ui.separator();
        ui.label("The selected entity carries no spline.");
        return;
    };
    ui.separator();
    // Step 3: draw the control points. The engine expands a struct array into
    // one row per leaf (`control_points[0].x`), so a point arrives as three
    // ordinary fields and the same recorded write path serves it. No struct
    // value has to cross this crate's boundary.
    let point_count = spline_point_count(component);
    if point_count > 0 {
        ui.label(format!("{point_count} control points"));
        for point_index in 0..point_count.min(SHOWN_POINT_COUNT) {
            draw_row(ui, &format!("point {point_index}"), None, &mut |ui| {
                // The three coordinates share the column in equal slots. Each
                // is the shared number field the Inspector draws a float with.
                let item_gap = ui.spacing().item_spacing.x;
                let slot_width = ((ui.available_width() - 2.0 * item_gap) / 3.0).max(0.0);
                let slot_height = ui.spacing().interact_size.y;
                for axis_index in 0..3 {
                    let Some(field) = point_leaf(component, point_index, axis_index) else {
                        continue;
                    };
                    // The row holds its value as text, in the Inspector's form.
                    // A leaf that is not a float has no number field.
                    let Ok(coordinate) = field.value_text.parse::<f64>() else {
                        continue;
                    };
                    let field_name = field.name.clone();
                    let mut edited_coordinate = coordinate;
                    let phase = ui
                        .allocate_ui_with_layout(
                            egui::vec2(slot_width, slot_height),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                value_field::draw_number_field(
                                    ui,
                                    &mut edited_coordinate,
                                    &SINGLE_PRECISION,
                                )
                            },
                        )
                        .inner;
                    if phase.is_some() && edited_coordinate != coordinate {
                        panel_context.commands.push(build_point_write_command(
                            detail.entity,
                            field_name.as_str(),
                            edited_coordinate as f32,
                        ));
                    }
                }
            });
        }
    }
    // Step 4: offer the re-seed, then apply the answer the modal took. The
    // shell hands an answer over for one draw only.
    if widgets::record_response(
        ElementRole::Button,
        Some("Re-seed..."),
        ui.button("Re-seed..."),
    )
    .clicked()
    {
        panel_context
            .commands
            .push(PanelCommand::OpenWindow(build_reseed_window_request()));
    }
    if let Some(answer) = panel_context.window_answer {
        if answer.window_id == RESEED_WINDOW_ID && answer.accepted {
            panel_context
                .commands
                .push(build_reseed_write(detail.entity).into_command());
        }
    }
}

/// Returns how many control points the selected spline's rows describe.
///
/// The count comes from the rows themselves: every element of the array is
/// named `control_points[i].<axis>`, so the highest index seen plus one is the
/// number the panel offers.
pub fn spline_point_count(component: &PanelComponentValues) -> usize {
    let mut point_count = 0;
    for field in &component.fields {
        if let Some(element_index) = field_element_index(field.name.as_str()) {
            point_count = point_count.max(element_index + 1);
        }
    }
    point_count
}

/// Returns the field row of one control point's axis, where 0 is x, 1 is y and
/// 2 is z, when the component describes it.
pub fn point_leaf(
    component: &PanelComponentValues,
    point_index: usize,
    axis_index: usize,
) -> Option<&PanelFieldValue> {
    let axis_suffix = ["x", "y", "z"].get(axis_index)?;
    component
        .fields
        .iter()
        .find(|field| field.name == format!("{SPLINE_POINTS_FIELD}[{point_index}].{axis_suffix}"))
}

/// Builds the write one control-point row queues when its drag value changes.
///
/// `field_name` is the row's name (`control_points[0].x`), so the write is an
/// ordinary recorded scalar edit - the same one an Inspector row queues.
pub fn build_point_write_command(
    entity: Entity,
    field_name: &str,
    coordinate: f32,
) -> PanelCommand {
    PanelCommand::SetField {
        entity,
        component: SPLINE_COMPONENT.to_string(),
        field: field_name.to_string(),
        value: format!("{coordinate}"),
    }
}

/// Returns the element index a `control_points[i]` row names:
/// `control_points[3].y` gives 3.
///
/// Public because the function inventory names it by path, and that inventory
/// is included at this crate's root, which cannot name a private function.
pub fn field_element_index(field_name: &str) -> Option<usize> {
    let element_text = field_name
        .strip_prefix(SPLINE_POINTS_FIELD)?
        .strip_prefix('[')?;
    let (element_index, _) = element_text.split_once(']')?;
    element_index.parse().ok()
}

/// Draws the re-seed confirmation's body.
///
/// The shell draws the window's buttons and reads Enter and Escape. This body
/// states the question and the entity it applies to.
pub fn draw_reseed_body(ui: &mut egui::Ui, panel_context: &mut PanelContext<'_>) {
    ui.label(format!(
        "Re-seed the spline to {} control points?",
        RESEED_POINT_COUNT
    ));
    match panel_context.selected_entity {
        Some(entity) => ui.monospace(format!("entity {entity}")),
        None => ui.label("no spline selected"),
    };
}

/// Builds the request for the re-seed window. It is a modal, so the editor
/// waits for an answer.
pub fn build_reseed_window_request() -> PanelWindowRequest {
    PanelWindowRequest {
        id: RESEED_WINDOW_ID.to_string(),
        title: "Re-seed spline".to_string(),
        width: 360.0,
        height: 140.0,
        modal: true,
    }
}

/// Builds the re-seed write for one entity.
pub fn build_reseed_write(entity: Entity) -> ReseedWrite {
    ReseedWrite {
        entity,
        point_count: RESEED_POINT_COUNT,
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds the component rows a panel receives for a two-point spline.
    fn points_component() -> PanelComponentValues {
        let mut fields = vec![PanelFieldValue {
            name: "control_point_count".to_string(),
            value_text: "2".to_string(),
        }];
        for index in 0..2 {
            for axis in ["x", "y", "z"] {
                fields.push(PanelFieldValue {
                    name: format!("control_points[{index}].{axis}"),
                    value_text: format!("{}.{}", index + 1, axis.len()),
                });
            }
        }
        PanelComponentValues {
            type_name: SPLINE_COMPONENT.to_string(),
            fields,
        }
    }

    /// Each point gets one row, and each row reads that point's own field
    /// leaves.
    #[test]
    fn control_points_become_one_row_per_point() {
        let component = points_component();
        assert_eq!(spline_point_count(&component), 2);
        let y_of_second = point_leaf(&component, 1, 1).expect("second point's y leaf");
        assert_eq!(y_of_second.name, "control_points[1].y");
        // A point the component does not describe is simply absent.
        assert!(point_leaf(&component, 2, 0).is_none());
    }

    /// A row's write is the recorded scalar edit an Inspector row queues.
    #[test]
    fn a_control_point_row_queues_a_recorded_field_write() {
        let entity = Entity::from_raw(7, 0);
        match build_point_write_command(entity, "control_points[0].x", 2.5) {
            PanelCommand::SetField {
                entity: written,
                component,
                field,
                value,
            } => {
                assert_eq!(written, entity);
                assert_eq!(component, SPLINE_COMPONENT);
                assert_eq!(field, "control_points[0].x");
                assert_eq!(value, "2.5");
            }
            other => panic!("a control-point row queued {other:?}"),
        }
    }

    /// Checks the element index the panel counts rows from.
    #[test]
    fn element_indices_come_from_the_expanded_leaf_names() {
        assert_eq!(field_element_index("control_points[3].y"), Some(3));
        assert_eq!(field_element_index("control_point_count"), None);
        assert_eq!(field_element_index("points[0].x"), None);
    }
}
