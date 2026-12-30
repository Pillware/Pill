//! The Inspector's field controls: the component and resource values drawn
//! with the editor's shared value fields (`pill_editor_core::value_field`).
//!
//! # Responsibilities
//!
//! - `FieldEditResponse`: what one control reports for a frame - the value and
//!   the interaction phase it belongs to.
//! - `draw_decorated_scalar_edit`: one field's editor, drawn in the form the
//!   row model asked for. It returns the edit and leaves committing it to
//!   the caller.
//! - `Number`, `draw_integer_edit` and `draw_float_field`: a field's number
//!   seen through `f64`, drawn as a shared number field and turned back into
//!   its own kind.
//! - `draw_fixed_width_field`: a field, or one component of a vector, drawn
//!   at a fixed width, so a long value is cropped inside its field instead
//!   of widening the row.
//! - `draw_enum_edit`: a declared enum's variant dropdown.
//! - `draw_scalar_edit`: the plain editor for one scalar field.
//! - The read-only row, which the inspector's rows and the asset settings rows
//!   draw.
//! - `draw_inspector_color_field`: the shared colour field, with its picker claimed as an
//!   overlay region so a press inside it is never a scene pick.
//!
//! The two glob imports below use the package's absolute path, so a patch
//! crate resolves them too.

// Current crate
use pill_editor_core::hooks::FieldEditPhase;
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
use pill_editor_shell::shell::*;

// =============================================================================
// Types
// =============================================================================

/// The shape a single-precision float is dragged with: six digits after the
/// decimal point, so clicking into a field shows `0.1` rather than the
/// `0.100000001` the same value has as an `f64`.
pub const SINGLE_PRECISION: value_field::NumberShape =
    value_field::NumberShape::FRACTIONAL.with_max_decimals(6);

/// What one field control reports for a frame.
///
/// A continuous control reports [`FieldEditPhase::Interactive`] while it is
/// dragged and one [`FieldEditPhase::Committed`] on release; a one-shot control
/// reports one committed edit. The editor API's callbacks see the phase, so a
/// hook can react once when a drag ends rather than on every frame.
#[derive(Clone, Debug, PartialEq)]
pub struct FieldEditResponse {
    /// The value to write.
    pub field_value: FieldValue,
    /// The interaction phase the write belongs to.
    pub phase: FieldEditPhase,
}

impl FieldEditResponse {
    /// One committed edit of `field_value`.
    pub fn committed_edit(field_value: FieldValue) -> Self {
        Self {
            field_value,
            phase: FieldEditPhase::Committed,
        }
    }
}

/// Pairs the phase a shared value field reported with the field value it
/// wrote, or `None` when the control was not edited this frame.
pub fn build_field_edit(
    phase: Option<FieldEditPhase>,
    field_value: FieldValue,
) -> Option<FieldEditResponse> {
    phase.map(|phase| FieldEditResponse { field_value, phase })
}

/// A whole-number field value held as an `f64`, with a way to rebuild its own
/// `FieldValue`.
///
/// Every integer kind needs the same editor behaviour, so this type lets the
/// slider and the drag value be written once instead of once per kind. Each
/// kind carries its own bounds, so a `[Range]` wider than the kind clamps to
/// the kind's limit.
///
/// Public like every other item here, so a patch crate can reach it through
/// the shell's re-exports. The build script's inventory registers its
/// functions by qualified path.
pub struct Number {
    /// The value, as the editors read and write it.
    pub current_value: f64,
    /// The kind's own lower bound.
    pub kind_min: f64,
    /// The kind's own upper bound.
    pub kind_max: f64,
    /// The kind's `FieldValue` constructor for an edited value.
    pub rebuild_field_value: fn(f64) -> FieldValue,
}

impl Number {
    /// Returns the number inside `field_value` with its kind's own bounds, or
    /// `None` for a kind without a numeric editor.
    pub fn from_field_value(field_value: &FieldValue) -> Option<Number> {
        Some(match field_value {
            FieldValue::I8(current) => Number {
                current_value: *current as f64,
                kind_min: i8::MIN as f64,
                kind_max: i8::MAX as f64,
                rebuild_field_value: |edited| FieldValue::I8(edited as i8),
            },
            FieldValue::I16(current) => Number {
                current_value: *current as f64,
                kind_min: i16::MIN as f64,
                kind_max: i16::MAX as f64,
                rebuild_field_value: |edited| FieldValue::I16(edited as i16),
            },
            FieldValue::I32(current) => Number {
                current_value: *current as f64,
                kind_min: i32::MIN as f64,
                kind_max: i32::MAX as f64,
                rebuild_field_value: |edited| FieldValue::I32(edited as i32),
            },
            FieldValue::I64(current) => Number {
                current_value: *current as f64,
                kind_min: i64::MIN as f64,
                kind_max: i64::MAX as f64,
                rebuild_field_value: |edited| FieldValue::I64(edited as i64),
            },
            FieldValue::U8(current) => Number {
                current_value: *current as f64,
                kind_min: u8::MIN as f64,
                kind_max: u8::MAX as f64,
                rebuild_field_value: |edited| FieldValue::U8(edited as u8),
            },
            FieldValue::U16(current) => Number {
                current_value: *current as f64,
                kind_min: u16::MIN as f64,
                kind_max: u16::MAX as f64,
                rebuild_field_value: |edited| FieldValue::U16(edited as u16),
            },
            FieldValue::U32(current) => Number {
                current_value: *current as f64,
                kind_min: u32::MIN as f64,
                kind_max: u32::MAX as f64,
                rebuild_field_value: |edited| FieldValue::U32(edited as u32),
            },
            FieldValue::U64(current) => Number {
                current_value: *current as f64,
                kind_min: u64::MIN as f64,
                kind_max: u64::MAX as f64,
                rebuild_field_value: |edited| FieldValue::U64(edited as u64),
            },
            FieldValue::Usize(current) => Number {
                current_value: *current as f64,
                kind_min: usize::MIN as f64,
                kind_max: usize::MAX as f64,
                rebuild_field_value: |edited| FieldValue::Usize(edited as usize),
            },
            FieldValue::Isize(current) => Number {
                current_value: *current as f64,
                kind_min: isize::MIN as f64,
                kind_max: isize::MAX as f64,
                rebuild_field_value: |edited| FieldValue::Isize(edited as isize),
            },
            _ => return None,
        })
    }

    /// Returns `current_value` clamped between `lower_bound` and `upper_bound`,
    /// and rounded, ready for a whole-number widget.
    pub fn round_within_bounds(&self, lower_bound: f64, upper_bound: f64) -> f64 {
        self.current_value.clamp(lower_bound, upper_bound).round()
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Draws the editor for one scalar field, using the widget the row model
/// chose: a slider over a `[Range]`, a drag value with a `[Min]` floor, or the
/// plain editor for every other kind.
///
/// A whole-number slider or floor runs through `f64` and is rounded back. That
/// is exact for the 8- to 32-bit kinds and precise only to the float mantissa
/// above that. `axis_index` names the vector component the field is, when it
/// is one.
pub fn draw_decorated_scalar_edit(
    ui: &mut egui::Ui,
    field_value: &FieldValue,
    field_widget: &inspector::FieldWidget,
    axis_index: Option<usize>,
) -> Option<FieldEditResponse> {
    use inspector::FieldWidget as Row;
    use value_field::NumberShape;
    match (field_value, field_widget) {
        (FieldValue::F32(current), Row::FloatSlider { min, max }) => draw_float_field(
            ui,
            f64::from(*current),
            &NumberShape::FRACTIONAL
                .with_slider(f64::from(*min), f64::from(*max))
                .with_max_decimals(4)
                .with_axis_tab(axis_index),
            |edited| FieldValue::F32(edited as f32),
        ),
        (FieldValue::F32(current), Row::FloatDrag { min }) => draw_float_field(
            ui,
            f64::from(*current),
            &SINGLE_PRECISION
                .with_bounds(Some(f64::from(*min)), None)
                .with_axis_tab(axis_index),
            |edited| FieldValue::F32(edited as f32),
        ),
        (FieldValue::F64(current), Row::FloatSlider { min, max }) => draw_float_field(
            ui,
            *current,
            &NumberShape::FRACTIONAL
                .with_slider(f64::from(*min), f64::from(*max))
                .with_axis_tab(axis_index),
            FieldValue::F64,
        ),
        (FieldValue::F64(current), Row::FloatDrag { min }) => draw_float_field(
            ui,
            *current,
            &NumberShape::FRACTIONAL
                .with_bounds(Some(f64::from(*min)), None)
                .with_axis_tab(axis_index),
            FieldValue::F64,
        ),
        // Every whole-number kind shares one editor. The decorator picks the
        // widget, and the kind supplies its own bounds.
        (_, Row::IntegerSlider { min, max }) => draw_integer_edit(
            ui,
            &Number::from_field_value(field_value)?,
            Some((*min, *max)),
            None,
            axis_index,
        ),
        (_, Row::IntegerDrag { min }) => draw_integer_edit(
            ui,
            &Number::from_field_value(field_value)?,
            None,
            Some(*min),
            axis_index,
        ),
        _ => draw_scalar_edit(ui, field_value, axis_index),
    }
}

/// Draws the editor for one vector component at the width left in its group.
/// The editor is given exactly that width and painted inside a clip
/// rectangle, so a long value or a drag handle is cut off at the field's edge
/// instead of widening the row. Every component of a vector then keeps the
/// same width, whatever its value.
///
/// The crop is the child `Ui`'s clip rectangle. It also limits where the child
/// responds to the pointer, so a press past the field's edge never reaches
/// this editor. `field_widget` is the decorator the row model chose, or `None`
/// for the plain editor. `axis_index` names the vector component, and the
/// field then shows its tab. The field's content starts at its left edge
/// ([`control_layout`]).
pub fn draw_fixed_width_field(
    ui: &mut egui::Ui,
    field_value: &FieldValue,
    field_widget: Option<&inspector::FieldWidget>,
    axis_index: Option<usize>,
) -> Option<FieldEditResponse> {
    let (field_rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), style::editor_metrics().row_height),
        egui::Sense::hover(),
    );
    let mut field_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(field_rect)
            .layout(control_layout()),
    );
    field_ui.set_clip_rect(field_rect.intersect(ui.clip_rect()));
    match field_widget {
        Some(widget) => draw_decorated_scalar_edit(&mut field_ui, field_value, widget, axis_index),
        None => draw_scalar_edit(&mut field_ui, field_value, axis_index),
    }
}

/// Draws `current_value` as a shared number field shaped by `number_shape`,
/// and turns an edit back into its field value with `rebuild_field_value`.
pub fn draw_float_field(
    ui: &mut egui::Ui,
    current_value: f64,
    number_shape: &value_field::NumberShape,
    rebuild_field_value: fn(f64) -> FieldValue,
) -> Option<FieldEditResponse> {
    let mut edited_value = current_value;
    let phase = value_field::draw_number_field(ui, &mut edited_value, number_shape);
    build_field_edit(phase, rebuild_field_value(edited_value))
}

/// Draws the whole-number editor for `number`: a slider over `slider_range`, a
/// drag value with a `drag_floor` lower bound, or a plain drag value. All
/// three are kept inside the kind's own bounds. `axis_index` names the vector
/// component the field is, when it is one.
pub fn draw_integer_edit(
    ui: &mut egui::Ui,
    number: &Number,
    slider_range: Option<(f32, f32)>,
    drag_floor: Option<f32>,
    axis_index: Option<usize>,
) -> Option<FieldEditResponse> {
    use value_field::NumberShape;
    let clamp_within_kind = |bound: f32| f64::from(bound).clamp(number.kind_min, number.kind_max);
    let number_shape = match (slider_range, drag_floor) {
        (Some((low, high)), _) => {
            NumberShape::WHOLE.with_slider(clamp_within_kind(low), clamp_within_kind(high))
        }
        (None, Some(floor)) => {
            NumberShape::WHOLE.with_bounds(Some(clamp_within_kind(floor)), Some(number.kind_max))
        }
        (None, None) => {
            NumberShape::WHOLE.with_bounds(Some(number.kind_min), Some(number.kind_max))
        }
    };
    let mut edited_value = number.current_value;
    let phase = value_field::draw_number_field(
        ui,
        &mut edited_value,
        &number_shape.with_axis_tab(axis_index),
    );
    build_field_edit(phase, (number.rebuild_field_value)(edited_value.round()))
}

/// Draws the editor for one scalar field: a checkbox for a boolean, a drag
/// value for a number (drag to scrub, click to type) and a dropdown for an
/// enum. Returns `None` when the kind has no editor, and the caller then draws
/// the value as read-only text.
///
/// `axis_index` names the vector component the field is, when it is one. A
/// number shows the axis's tab inside its field; a checkbox and a dropdown get
/// it before them.
pub fn draw_scalar_edit(
    ui: &mut egui::Ui,
    field_value: &FieldValue,
    axis_index: Option<usize>,
) -> Option<FieldEditResponse> {
    if let (Some(axis_index), FieldValue::Bool(_) | FieldValue::Enum { .. }) =
        (axis_index, field_value)
    {
        number_field::add_axis_tab_cell(ui, axis_index);
    }
    match field_value {
        FieldValue::Bool(current) => {
            let mut edited_value = *current;
            let phase = value_field::draw_bool_field(ui, &mut edited_value);
            build_field_edit(phase, FieldValue::Bool(edited_value))
        }
        FieldValue::F32(current) => {
            let number_shape = SINGLE_PRECISION.with_axis_tab(axis_index);
            draw_float_field(ui, f64::from(*current), &number_shape, |edited| {
                FieldValue::F32(edited as f32)
            })
        }
        FieldValue::F64(current) => draw_float_field(
            ui,
            *current,
            &value_field::NumberShape::FRACTIONAL.with_axis_tab(axis_index),
            FieldValue::F64,
        ),
        FieldValue::Enum {
            type_tag,
            discriminant,
        } => draw_enum_edit(ui, type_tag, *discriminant).map(FieldEditResponse::committed_edit),
        // Every whole-number kind shares one drag value here. A kind without a
        // numeric editor answers `None`.
        other => draw_integer_edit(
            ui,
            &Number::from_field_value(other)?,
            None,
            None,
            axis_index,
        ),
    }
}

/// Draws a declared enum's dropdown, listing the variants its field tag
/// names. Returns the picked variant's value when it differs from the current
/// one, and `None` when nothing changed or the tag cannot be read.
///
/// A row holding a discriminant no variant declares shows the number, so the
/// stored value stays visible until a variant is picked.
pub fn draw_enum_edit(
    ui: &mut egui::Ui,
    type_tag: &'static str,
    discriminant: i64,
) -> Option<FieldValue> {
    let enum_tag = pill_engine::parse_enum_tag(type_tag)?;
    let selected_text = enum_tag
        .variant_name(discriminant)
        .map_or_else(|| discriminant.to_string(), str::to_string);
    let option_labels: Vec<&str> = enum_tag
        .variants
        .iter()
        .map(|(variant_name, _)| *variant_name)
        .collect();
    let selected_index = enum_tag
        .variants
        .iter()
        .position(|(_, variant_discriminant)| *variant_discriminant == discriminant);
    let field_id = ui.next_auto_id();
    let picked_index = value_field::draw_choice_field(
        ui,
        field_id,
        &selected_text,
        &option_labels,
        selected_index,
    )?;
    Some(FieldValue::Enum {
        type_tag,
        discriminant: enum_tag.variants[picked_index].1,
    })
}

/// Draws one read-only (name, value) row: the shared label column, then the
/// value in a read-only field ([`value_field::draw_read_only_field`]).
///
/// The label is also its own tooltip, because the fixed label column truncates
/// a long name.
pub fn draw_read_only_row(ui: &mut egui::Ui, label: &str, value_text: &str) {
    draw_row(ui, label, Some(label), &mut |ui| {
        value_field::draw_read_only_field(ui, value_text);
    });
}

/// Draws one (name, text) row that reports something instead of showing a
/// value: the shared label column, then the text in the muted text colour.
///
/// The label is also its own tooltip, because the fixed label column truncates
/// a long name. A text too long for the row is truncated with its own
/// tooltip, so it never pushes the row wider.
pub fn draw_text_row(ui: &mut egui::Ui, label: &str, value_text: &str) {
    draw_row(ui, label, Some(label), &mut |ui| {
        let muted_value_text = egui::RichText::new(value_text).color(style::text_muted());
        tooltip::on_hover_text(
            ui.add(egui::Label::new(muted_value_text).truncate()),
            value_text,
        );
    });
}

/// Draws the drop border on the field `response` drew: the active border when
/// `does_asset_fit` accepts the dragged asset's listing key, and the danger
/// border while a dragged entity is over it.
pub fn paint_asset_drop_border(
    ui: &egui::Ui,
    response: &egui::Response,
    does_asset_fit: &dyn Fn(&str) -> bool,
) {
    if let Some(dragged_asset) = response.dnd_hover_payload::<String>() {
        outline::paint_drop_border(ui, response.rect, does_asset_fit(&dragged_asset));
    } else if response.dnd_hover_payload::<DraggedEntity>().is_some() {
        outline::paint_drop_border(ui, response.rect, false);
    }
}

/// Draws the shared colour field (`value_field::draw_color_field`) and adds its open
/// picker's rectangle to `overlay_regions`, so a press inside the picker is
/// never a scene pick. Returns whether the picker or the hex code changed
/// `channels` this frame.
#[track_caller]
pub fn draw_inspector_color_field(
    ui: &mut egui::Ui,
    field_id: egui::Id,
    colour_channels: &mut [f32; 4],
    channel_count: usize,
    overlay_regions: &mut Vec<ShellRect>,
) -> bool {
    let response = value_field::draw_color_field(ui, field_id, colour_channels, channel_count);
    if let Some(picker_rect) = response.picker_rect {
        claim_overlay_region(picker_rect, overlay_regions);
    }
    response.is_changed
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::test_support::*;

    /// A stretched drag value takes the whole width it is given rather than
    /// sitting centred in it at its natural size, so a vector's fields and a
    /// scalar row's field reach the edge of their slot.
    #[test]
    fn a_stretched_drag_value_fills_its_slot() {
        const SLOT_WIDTH: f32 = 90.0;
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut field_width = 0.0f32;
        let mut field_value = 0.25f32;
        run_pass(&egui_context, &mut |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(SLOT_WIDTH, style::editor_metrics().row_height),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        field_width =
                            add_stretched_drag_value(ui, egui::DragValue::new(&mut field_value))
                                .rect
                                .width();
                    },
                );
            });
        });
        assert!(
            field_width >= SLOT_WIDTH - 1.0,
            "the field is {field_width} wide in a {SLOT_WIDTH}-point slot"
        );
    }

    /// A field drawn in a row's slot fits inside the row's height with the same
    /// room above and below it, so no field is cut at its top or bottom edge.
    #[test]
    fn a_field_fits_its_row_with_even_padding() {
        let row_metrics = style::editor_metrics();
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut slot_rect = egui::Rect::NOTHING;
        let mut field_rect = egui::Rect::NOTHING;
        let mut field_value = 1.0f32;
        run_pass(&egui_context, &mut |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let response = ui.allocate_ui_with_layout(
                    egui::vec2(120.0, row_metrics.row_height),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| add_stretched_drag_value(ui, egui::DragValue::new(&mut field_value)).rect,
                );
                slot_rect = response.response.rect;
                field_rect = response.inner;
            });
        });
        assert!(
            field_rect.top() >= slot_rect.top() && field_rect.bottom() <= slot_rect.bottom(),
            "the field {field_rect:?} reaches outside its row {slot_rect:?}"
        );
        let room_above = field_rect.top() - slot_rect.top();
        let room_below = slot_rect.bottom() - field_rect.bottom();
        assert!(
            (room_above - room_below).abs() <= 1.0,
            "the field sits off centre: {room_above} above, {room_below} below"
        );
    }

    /// The colour field fills the control column's width at a value field's
    /// height, changes nothing when nobody touches it, and opens no popup on
    /// its own.
    #[test]
    fn a_colour_field_fills_its_column_and_edits_nothing_by_itself() {
        let row_metrics = style::editor_metrics();
        const COLUMN_WIDTH: f32 = 160.0;
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut colour_channels = [1.0f32, 1.0, 1.0, 1.0];
        let mut is_changed = true;
        let mut field_rect = egui::Rect::NOTHING;
        let mut overlay_regions: Vec<ShellRect> = Vec::new();
        run_pass(&egui_context, &mut |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let response = ui.allocate_ui_with_layout(
                    egui::vec2(COLUMN_WIDTH, row_metrics.row_height),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        is_changed = draw_inspector_color_field(
                            ui,
                            egui::Id::new("pill_editor_shell.test_color_field"),
                            &mut colour_channels,
                            3,
                            &mut overlay_regions,
                        );
                    },
                );
                field_rect = response.response.rect;
            });
        });
        assert!(!is_changed, "an untouched field reports no change");
        assert_eq!(colour_channels, [1.0, 1.0, 1.0, 1.0]);
        assert!(
            overlay_regions.is_empty(),
            "a closed picker claims no region"
        );
        assert!(
            (field_rect.width() - COLUMN_WIDTH).abs() <= 1.0,
            "the field is {} wide in a {COLUMN_WIDTH} column",
            field_rect.width()
        );
    }
}
