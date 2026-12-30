//! The Inspector's resource section: the rows of one editable world resource.
//!
//! # Responsibilities
//!
//! - [`draw_resource_section`]: draw the resource's heading and note, then one
//!   row per editable field, through the row and scalar controls the component
//!   rows use.
//! - [`queue_resource_field_edit`]: queue one field write as a recorded
//!   `SetResourceField`.
//!
//! # Design
//!
//! The snapshot builds the rows from the resource's curated field table,
//! listed in `pill_editor_core::resources`, which is the same table the write
//! path uses. The tab can therefore never show a field a write would refuse.
//! Each commit becomes one recorded command, which is what makes a resource
//! edit undoable like any other edit.

// Current crate
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
use pill_editor_shell::shell::*;

// =============================================================================
// Free Functions
// =============================================================================

/// Draws one editable resource: the resource's label as a heading with the
/// icon its type declares, a note that every edit here is one undo step, then
/// one row per editable field.
pub fn draw_resource_section(
    ui: &mut egui::Ui,
    declared_icon_registry: &editor_icons::IconRegistry,
    resource_view: &ResourceView,
    pending_editor_commands: &mut PendingEditorCommands,
) {
    ui.horizontal(|ui| {
        let icon_side = ui.text_style_height(&egui::TextStyle::Heading);
        let (icon_rect, _) =
            ui.allocate_exact_size(egui::Vec2::splat(icon_side), egui::Sense::hover());
        icons::paint_duotone(
            ui.painter(),
            icon_rect,
            editor_icons::resolve_resource_icon(declared_icon_registry, &resource_view.name),
            style::text(),
        );
        ui.heading(resource_view.label.as_str());
    });
    ui.label("A world resource. Every edit here is one undo step.");
    ui.separator();
    for field in &resource_view.fields {
        draw_row(ui, field.label.as_str(), None, &mut |ui| {
            // The shared scalar control picks the widget: a checkbox for a
            // boolean and a drag value for every number kind. An enum field
            // edits too, because the resource's table stores it as a `U32`
            // discriminant.
            if let Some(edited) = draw_scalar_edit(ui, &field.field_value, None) {
                queue_resource_field_edit(
                    pending_editor_commands,
                    resource_view,
                    field,
                    edited.field_value,
                );
                return;
            }
            // A kind with no control - text, an array, a list, an asset or
            // entity reference, an opaque value - shows its text form.
            ui.monospace(inspector::format_field_value_text(&field.field_value));
        });
    }
}

/// Queues one field write as a recorded `SetResourceField`.
pub fn queue_resource_field_edit(
    pending_editor_commands: &mut PendingEditorCommands,
    resource_view: &ResourceView,
    resource_field: &ResourceFieldView,
    field_value: FieldValue,
) {
    let (command, label) = inspector::build_resource_field_edit(
        &resource_view.name,
        &resource_field.field_name,
        field_value,
    );
    pending_editor_commands.push_recorded(
        vec![command],
        label,
        Some(inspector::build_resource_coalesce_key(
            &resource_view.name,
            &resource_field.field_name,
        )),
    );
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// Every kind the shared scalar control edits is editable in a resource,
    /// because each row hands its value to that control. A text field keeps
    /// the read-only fallback.
    #[test]
    fn every_numeric_kind_a_resource_carries_is_editable() {
        for field_value in [
            FieldValue::Bool(true),
            FieldValue::F32(1.0),
            FieldValue::F64(1.0),
            FieldValue::I8(1),
            FieldValue::I32(1),
            FieldValue::U16(1),
            FieldValue::U64(1),
            FieldValue::Isize(1),
        ] {
            assert_ne!(
                inspector::choose_field_widget(&field_value),
                inspector::FieldWidget::ReadOnly,
                "{field_value:?} reaches a control, so the row routes it through `scalar_edit`"
            );
        }
        assert_eq!(
            inspector::choose_field_widget(&FieldValue::Text("x".to_string())),
            inspector::FieldWidget::ReadOnly,
            "text keeps the painted fallback"
        );
    }
}
