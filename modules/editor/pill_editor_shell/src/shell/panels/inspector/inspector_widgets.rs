//! The Inspector's field controls: the component and resource values drawn
//! with the editor's shared value fields (`pill_editor_core::value_field`).
//!
//! # Responsibilities
//!
//! - `FieldEditResponse`: what one control reports for a frame - the value and
//!   the interaction phase it belongs to.
//! - `scalar_edit_decorated`: one field's editor, drawn in the form the row
//!   model asked for. It returns the edit and leaves committing it to the
//!   caller.
//! - `Number`, `integer_edit` and `draw_float_field`: a field's number seen through
//!   `f64`, drawn as a shared number field and turned back into its own kind.
//! - `axis_slot` and `fixed_width_field`: a vector component's axis letter and
//!   its editor. Both use a fixed width, so a long value is cropped inside its
//!   field instead of widening the row.
//! - `enum_edit`: a declared enum's variant dropdown.
//! - `scalar_edit` and `component_rows`: the plain editor, and a component's
//!   fields as plain display rows.
//! - The read-only row and the value formatters, which the inspector's rows
//!   and the asset settings rows draw.
//! - `engine_badge`: the mark a picker row wears when its asset comes from the
//!   engine rather than the project.
//! - `draw_inspector_color_field`: the shared colour field, with its picker claimed as an
//!   overlay region so a press inside it is never a scene pick.
//!
//! The two glob imports below use the package's absolute path, so a patch
//! crate resolves them too.

// Current crate
use pill_editor_core::hooks::FieldEditPhase;
use pill_editor_shell::shell::panels::inspector::inspector_panel::{
    INSPECTOR_VECTOR_FIELD_HEIGHT, INSPECTOR_VECTOR_LABEL_WIDTH,
};
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
use pill_editor_shell::shell::*;

// =============================================================================
// Types
// =============================================================================

/// The shape a single-precision float is dragged with: six digits after the
/// decimal point, so clicking into a field shows `0.1` rather than the
/// `0.100000001` its `f64` form spells.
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
    pub value: FieldValue,
    /// The interaction phase the write belongs to.
    pub phase: FieldEditPhase,
}

impl FieldEditResponse {
    /// One committed edit of `value`.
    pub fn committed(value: FieldValue) -> Self {
        Self {
            value,
            phase: FieldEditPhase::Committed,
        }
    }
}

/// Pairs the phase a shared value field reported with the field value it
/// wrote, or `None` when the control was not edited this frame.
pub fn build_field_edit(
    phase: Option<FieldEditPhase>,
    edited_value: FieldValue,
) -> Option<FieldEditResponse> {
    phase.map(|phase| FieldEditResponse {
        value: edited_value,
        phase,
    })
}

/// One whole number seen through `f64`, with the way back into its own
/// `FieldValue`.
///
/// Every integer kind needs the same editor behaviour, so this type lets the
/// slider and the drag value be written once instead of once per kind. Each
/// kind carries its own bounds, so a `[Range]` wider than the kind clamps to
/// the kind's limit.
///
/// Public like every item here, so a patch crate can reach it through the
/// shell's re-exports; the build script's inventory registers its functions by
/// qualified path.
pub struct Number {
    /// The value, as the editors read and write it.
    pub current: f64,
    /// The kind's own lower bound.
    pub kind_min: f64,
    /// The kind's own upper bound.
    pub kind_max: f64,
    /// The kind's `FieldValue` constructor for an edited value.
    pub rebuild: fn(f64) -> FieldValue,
}

impl Number {
    /// Returns the number inside `value` with its kind's own bounds, or `None`
    /// for a kind without a numeric editor.
    pub fn of(value: &FieldValue) -> Option<Number> {
        Some(match value {
            FieldValue::I8(current) => Number {
                current: *current as f64,
                kind_min: i8::MIN as f64,
                kind_max: i8::MAX as f64,
                rebuild: |edited| FieldValue::I8(edited as i8),
            },
            FieldValue::I16(current) => Number {
                current: *current as f64,
                kind_min: i16::MIN as f64,
                kind_max: i16::MAX as f64,
                rebuild: |edited| FieldValue::I16(edited as i16),
            },
            FieldValue::I32(current) => Number {
                current: *current as f64,
                kind_min: i32::MIN as f64,
                kind_max: i32::MAX as f64,
                rebuild: |edited| FieldValue::I32(edited as i32),
            },
            FieldValue::I64(current) => Number {
                current: *current as f64,
                kind_min: i64::MIN as f64,
                kind_max: i64::MAX as f64,
                rebuild: |edited| FieldValue::I64(edited as i64),
            },
            FieldValue::U8(current) => Number {
                current: *current as f64,
                kind_min: u8::MIN as f64,
                kind_max: u8::MAX as f64,
                rebuild: |edited| FieldValue::U8(edited as u8),
            },
            FieldValue::U16(current) => Number {
                current: *current as f64,
                kind_min: u16::MIN as f64,
                kind_max: u16::MAX as f64,
                rebuild: |edited| FieldValue::U16(edited as u16),
            },
            FieldValue::U32(current) => Number {
                current: *current as f64,
                kind_min: u32::MIN as f64,
                kind_max: u32::MAX as f64,
                rebuild: |edited| FieldValue::U32(edited as u32),
            },
            FieldValue::U64(current) => Number {
                current: *current as f64,
                kind_min: u64::MIN as f64,
                kind_max: u64::MAX as f64,
                rebuild: |edited| FieldValue::U64(edited as u64),
            },
            FieldValue::Usize(current) => Number {
                current: *current as f64,
                kind_min: usize::MIN as f64,
                kind_max: usize::MAX as f64,
                rebuild: |edited| FieldValue::Usize(edited as usize),
            },
            FieldValue::Isize(current) => Number {
                current: *current as f64,
                kind_min: isize::MIN as f64,
                kind_max: isize::MAX as f64,
                rebuild: |edited| FieldValue::Isize(edited as isize),
            },
            _ => return None,
        })
    }

    /// Returns `current` clamped into `low..=high` and rounded, ready for a
    /// whole-number widget.
    pub fn rounded(&self, low: f64, high: f64) -> f64 {
        self.current.clamp(low, high).round()
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Draws the editor for one scalar field, as the widget the row model chose:
/// a slider over a `[Range]`, a drag value with a `[Min]` floor, and the plain
/// editor for every other kind.
///
/// A whole-number slider or floor runs through `f64` and is rounded back,
/// which is exact for the 8- to 32-bit kinds and precise to the float mantissa
/// above that.
pub fn scalar_edit_decorated(
    ui: &mut egui::Ui,
    value: &FieldValue,
    widget: &inspector::FieldWidget,
) -> Option<FieldEditResponse> {
    use inspector::FieldWidget as Row;
    use value_field::NumberShape;
    match (value, widget) {
        (FieldValue::F32(current), Row::FloatSlider { min, max }) => draw_float_field(
            ui,
            f64::from(*current),
            &NumberShape::FRACTIONAL
                .with_slider(f64::from(*min), f64::from(*max))
                .with_max_decimals(4),
            |edited| FieldValue::F32(edited as f32),
        ),
        (FieldValue::F32(current), Row::FloatDrag { min }) => draw_float_field(
            ui,
            f64::from(*current),
            &SINGLE_PRECISION.with_bounds(Some(f64::from(*min)), None),
            |edited| FieldValue::F32(edited as f32),
        ),
        (FieldValue::F64(current), Row::FloatSlider { min, max }) => draw_float_field(
            ui,
            *current,
            &NumberShape::FRACTIONAL.with_slider(f64::from(*min), f64::from(*max)),
            FieldValue::F64,
        ),
        (FieldValue::F64(current), Row::FloatDrag { min }) => draw_float_field(
            ui,
            *current,
            &NumberShape::FRACTIONAL.with_bounds(Some(f64::from(*min)), None),
            FieldValue::F64,
        ),
        // Every whole-number kind shares one editor. The decorator picks the
        // widget, and the kind supplies its own bounds.
        (_, Row::IntegerSlider { min, max }) => {
            integer_edit(ui, &Number::of(value)?, Some((*min, *max)), None)
        }
        (_, Row::IntegerDrag { min }) => integer_edit(ui, &Number::of(value)?, None, Some(*min)),
        _ => scalar_edit(ui, value),
    }
}

/// Draws the axis letter of one vector component in its fixed-width slot. The
/// slot keeps every component's editor the same width, whatever width its own
/// glyph takes.
pub fn axis_slot(ui: &mut egui::Ui, axis: usize) {
    ui.add_sized(
        egui::vec2(INSPECTOR_VECTOR_LABEL_WIDTH, INSPECTOR_VECTOR_FIELD_HEIGHT),
        egui::Label::new(
            egui::RichText::new(inspector::axis_label(axis))
                .color(inspector::axis_color(axis))
                .small(),
        ),
    );
}

/// Draws the editor for one vector component at the width left in its group.
/// The width is claimed exactly, and anything the editor paints past it - a
/// long value, the part of a drag value you drag - is cropped instead of
/// widening the row. Every component of a vector therefore keeps the same
/// width, whatever its value.
///
/// The crop is the child `Ui`'s clip rectangle. It also limits where the child
/// responds to the pointer, so a press past the field's edge never reaches
/// this editor. `widget` is the decorator the row model chose, or `None` for
/// the plain editor. The field's content starts at its left edge
/// ([`control_layout`]).
pub fn fixed_width_field(
    ui: &mut egui::Ui,
    value: &FieldValue,
    widget: Option<&inspector::FieldWidget>,
) -> Option<FieldEditResponse> {
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), INSPECTOR_VECTOR_FIELD_HEIGHT),
        egui::Sense::hover(),
    );
    let mut field = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(control_layout()),
    );
    field.set_clip_rect(rect.intersect(ui.clip_rect()));
    match widget {
        Some(widget) => scalar_edit_decorated(&mut field, value, widget),
        None => scalar_edit(&mut field, value),
    }
}

/// Draws `current` as a shared number field shaped by `shape`, and turns an
/// edit back into its field value with `rebuild`.
pub fn draw_float_field(
    ui: &mut egui::Ui,
    current: f64,
    shape: &value_field::NumberShape,
    rebuild: fn(f64) -> FieldValue,
) -> Option<FieldEditResponse> {
    let mut edited = current;
    let phase = value_field::draw_number_field(ui, &mut edited, shape);
    build_field_edit(phase, rebuild(edited))
}

/// Draws the whole-number editor for `number`: a slider over `range`, a drag
/// value with `floor`, or a plain drag value. All three are kept inside the
/// kind's own bounds.
pub fn integer_edit(
    ui: &mut egui::Ui,
    number: &Number,
    range: Option<(f32, f32)>,
    floor: Option<f32>,
) -> Option<FieldEditResponse> {
    use value_field::NumberShape;
    let within_kind = |bound: f32| f64::from(bound).clamp(number.kind_min, number.kind_max);
    let shape = match (range, floor) {
        (Some((low, high)), _) => {
            NumberShape::WHOLE.with_slider(within_kind(low), within_kind(high))
        }
        (None, Some(floor)) => {
            NumberShape::WHOLE.with_bounds(Some(within_kind(floor)), Some(number.kind_max))
        }
        (None, None) => {
            NumberShape::WHOLE.with_bounds(Some(number.kind_min), Some(number.kind_max))
        }
    };
    let mut edited = number.current;
    let phase = value_field::draw_number_field(ui, &mut edited, &shape);
    build_field_edit(phase, (number.rebuild)(edited.round()))
}

/// Draws the editor for one scalar field: a checkbox for a boolean, a drag
/// value for a number (drag to scrub, click to type) and a dropdown for an
/// enum. Returns `None` when the kind has no editor, and the caller then draws
/// the value as read-only text.
pub fn scalar_edit(ui: &mut egui::Ui, value: &FieldValue) -> Option<FieldEditResponse> {
    match value {
        FieldValue::Bool(current) => {
            let mut edited = *current;
            let phase = value_field::draw_bool_field(ui, &mut edited);
            build_field_edit(phase, FieldValue::Bool(edited))
        }
        FieldValue::F32(current) => {
            draw_float_field(ui, f64::from(*current), &SINGLE_PRECISION, |edited| {
                FieldValue::F32(edited as f32)
            })
        }
        FieldValue::F64(current) => draw_float_field(
            ui,
            *current,
            &value_field::NumberShape::FRACTIONAL,
            FieldValue::F64,
        ),
        FieldValue::Enum {
            type_tag,
            discriminant,
        } => enum_edit(ui, type_tag, *discriminant).map(FieldEditResponse::committed),
        // Every whole-number kind shares one drag value here. A kind without a
        // numeric editor answers `None`.
        other => integer_edit(ui, &Number::of(other)?, None, None),
    }
}

/// Draws a declared enum's dropdown, listing the variants its field tag
/// names. Returns the picked variant's value when it differs from the current
/// one, and `None` when nothing changed or the tag cannot be read.
///
/// A row holding a discriminant no variant declares shows the number, so the
/// stored value stays visible until a variant is picked.
pub fn enum_edit(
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
/// value.
///
/// The label is also its own tooltip, because the fixed label column truncates
/// a long name. A value too long for the row is truncated with its own
/// tooltip, so it never pushes the row wider.
pub fn read_only_row(ui: &mut egui::Ui, label: &str, value: &str) {
    row(ui, label, Some(label), &mut |ui| {
        kit::tooltip::on_hover_text(ui.add(egui::Label::new(value).truncate()), value);
    });
}

/// Returns a field value as display text. Kinds without their own formatting
/// fall back to their debug form.
pub fn format_field_value(value: &FieldValue) -> String {
    match value {
        FieldValue::F32(number) => format!("{number}"),
        FieldValue::F64(number) => format!("{number}"),
        FieldValue::I8(number) => format!("{number}"),
        FieldValue::I16(number) => format!("{number}"),
        FieldValue::I32(number) => format!("{number}"),
        FieldValue::I64(number) => format!("{number}"),
        FieldValue::U8(number) => format!("{number}"),
        FieldValue::U16(number) => format!("{number}"),
        FieldValue::U32(number) => format!("{number}"),
        FieldValue::U64(number) => format!("{number}"),
        FieldValue::Usize(number) => format!("{number}"),
        FieldValue::Bool(current) => format!("{current}"),
        FieldValue::Text(text) => text.clone(),
        FieldValue::Enum { discriminant, .. } => value
            .enum_variant_name()
            .map_or_else(|| discriminant.to_string(), str::to_string),
        other => format!("{other:?}"),
    }
}

/// Returns the Inspector's rows for `detail`: one (type name, field rows) pair
/// per component, and each field row a (name, formatted value) pair.
pub fn component_rows(detail: &EntityDetail) -> Vec<(String, Vec<(String, String)>)> {
    detail
        .components
        .iter()
        .map(|component| {
            let fields = component
                .fields
                .iter()
                .zip(&component.values)
                .map(|(descriptor, value)| (descriptor.name.to_string(), format_field_value(value)))
                .collect();
            (component.type_name.clone(), fields)
        })
        .collect()
}

/// The badge a picker puts on a row whose asset is not one of the project's
/// own files: a store asset built in code (a rendering chain's built-in pass, the
/// renderer's default material) or a file under a module root.
///
/// Public like every helper the shell re-exports, so a patch crate reaches it
/// through the package path.
pub fn engine_badge(ui: &mut egui::Ui) {
    let background = ui.visuals().extreme_bg_color;
    ui.label(
        egui::RichText::new("engine")
            .small()
            .color(style::text_muted())
            .background_color(background),
    );
}

/// Draws the shared colour field (`value_field::draw_color_field`) and adds its open
/// picker's rectangle to `overlay_regions`, so a press inside the picker is
/// never a scene pick. Returns whether the picker or the hex code changed
/// `channels` this frame.
#[track_caller]
pub fn draw_inspector_color_field(
    ui: &mut egui::Ui,
    field_id: egui::Id,
    channels: &mut [f32; 4],
    channel_count: usize,
    overlay_regions: &mut Vec<ShellRect>,
) -> bool {
    let response = value_field::draw_color_field(ui, field_id, channels, channel_count);
    if let Some(picker_rect) = response.picker_rect {
        claim_pointer(picker_rect, overlay_regions);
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

    #[test]
    fn field_values_format_for_display() {
        assert_eq!(format_field_value(&FieldValue::F32(1.5)), "1.5");
        assert_eq!(format_field_value(&FieldValue::U32(7)), "7");
        assert_eq!(format_field_value(&FieldValue::Bool(true)), "true");
        assert_eq!(
            format_field_value(&FieldValue::Text("hi".to_string())),
            "hi"
        );
    }

    /// A stretched drag value takes the whole width it is given rather than
    /// sitting centred in it at its natural size, so a vector's fields and a
    /// scalar row's field reach the edge of their slot.
    #[test]
    fn a_stretched_drag_value_fills_its_slot() {
        const SLOT_WIDTH: f32 = 90.0;
        let context = egui::Context::default();
        style::apply(&context);
        let mut field_width = 0.0f32;
        let mut value = 0.25f32;
        run_pass(&context, &mut |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(SLOT_WIDTH, INSPECTOR_VECTOR_FIELD_HEIGHT),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        field_width =
                            add_stretched_drag_value(ui, egui::DragValue::new(&mut value))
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
        let context = egui::Context::default();
        style::apply(&context);
        let mut slot_rect = egui::Rect::NOTHING;
        let mut field_rect = egui::Rect::NOTHING;
        let mut value = 1.0f32;
        run_pass(&context, &mut |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let response = ui.allocate_ui_with_layout(
                    egui::vec2(120.0, ROW_HEIGHT),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| add_stretched_drag_value(ui, egui::DragValue::new(&mut value)).rect,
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
        const COLUMN_WIDTH: f32 = 160.0;
        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let mut channels = [1.0f32, 1.0, 1.0, 1.0];
        let mut is_changed = true;
        let mut field_rect = egui::Rect::NOTHING;
        let mut regions: Vec<ShellRect> = Vec::new();
        run_pass(&egui_context, &mut |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let response = ui.allocate_ui_with_layout(
                    egui::vec2(COLUMN_WIDTH, ROW_HEIGHT),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        is_changed = draw_inspector_color_field(
                            ui,
                            egui::Id::new("pill_editor_shell.test_color_field"),
                            &mut channels,
                            3,
                            &mut regions,
                        );
                    },
                );
                field_rect = response.response.rect;
            });
        });
        assert!(!is_changed, "an untouched field reports no change");
        assert_eq!(channels, [1.0, 1.0, 1.0, 1.0]);
        assert!(regions.is_empty(), "a closed picker claims no region");
        assert!(
            (field_rect.width() - COLUMN_WIDTH).abs() <= 1.0,
            "the field is {} wide in a {COLUMN_WIDTH} column",
            field_rect.width()
        );
    }
}
