//! The number field: a value that is dragged to change it, or clicked to type
//! it, with an optional axis tab inside its left edge.
//!
//! # Responsibilities
//!
//! - [`add_number_field`]: draws the field, writes the value it was given and
//!   reports the phase of the edit.
//! - [`clear_number_drafts`]: drops every text that is still being typed.
//! - [`add_axis_tab_cell`]: the axis tab on its own, for a vector component
//!   whose control is not a number field.
//! - [`add_number_field_in_state`] and [`add_axis_tab_cell_in_state`]: the same
//!   two in a widgets-gallery preview state.
//!
//! # Design
//!
//! At rest the field is egui's drag value. While it is typed into, the field
//! is a text box over the same area with the same egui id, because the drag
//! value throws away a text it cannot read. The typed text is kept as a
//! [`NumberDraft`] under the field's id and is written when the field gives up
//! the keyboard focus. A text that is not a number stays, with a red border,
//! until it is corrected or Escape restores the value.

// External crates
use egui::text::{CCursor, CCursorRange};
use egui::{
    pos2, vec2, Align2, Color32, CornerRadius, Id, Margin, Rect, Response, Sense, Stroke,
    StrokeKind, Ui, Vec2,
};

// Current crate
use crate::hooks::FieldEditPhase;
use crate::inspector::axis_label;
use crate::preview::{active_preview_state, draw_in_preview_state, PreviewState};
use crate::style;
use crate::value_field::{add_stretched_drag_value, read_continuous_phase, NumberShape};

// =============================================================================
// Types
// =============================================================================

/// The text typed into a number field that has not been written yet.
#[derive(Clone, Debug, PartialEq)]
struct NumberDraft {
    /// The text as typed.
    text: String,
    /// The bits of the value the field held when the typing began. Bits, so
    /// that a value that is not a number still equals itself.
    original_bits: u64,
}

/// The colours of an axis tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct AxisTabColors {
    /// The tab's fill.
    fill: Color32,
    /// The axis letter.
    letter: Color32,
}

// =============================================================================
// Free Functions
// =============================================================================

/// Draws `number` as a field across the width left in `ui`, and reports the
/// phase of the edit it made to it.
///
/// A drag writes `number` on every frame it moves and commits on release. A
/// typed number is written once, when the field gives up the keyboard focus,
/// and kept inside the bounds of `number_shape`. Escape leaves `number` as it
/// was.
pub fn add_number_field(
    ui: &mut Ui,
    number: &mut f64,
    number_shape: &NumberShape,
) -> (Response, Option<FieldEditPhase>) {
    add_number_field_with_preview(ui, number, number_shape, None)
}

/// Draws `number` as a field in the fixed preview `preview_state`, for the
/// widgets gallery: the same field as [`add_number_field`], with its axis tab
/// filled under `Active` and its border the danger colour under `Invalid` or
/// `Refused`.
pub fn add_number_field_in_state(
    ui: &mut Ui,
    number: &mut f64,
    number_shape: &NumberShape,
    preview_state: PreviewState,
) -> (Response, Option<FieldEditPhase>) {
    draw_in_preview_state(preview_state, || {
        add_number_field_with_preview(ui, number, number_shape, Some(preview_state))
    })
}

/// Draws the number field, optionally fixed to a preview state.
fn add_number_field_with_preview(
    ui: &mut Ui,
    number: &mut f64,
    number_shape: &NumberShape,
    preview_state: Option<PreviewState>,
) -> (Response, Option<FieldEditPhase>) {
    let field_id = ui.next_auto_id();
    let kept_draft = find_number_draft(ui, field_id, *number);
    if is_typing_number(ui, field_id, *number) {
        add_typing_field(ui, field_id, kept_draft, number, number_shape)
    } else {
        add_resting_field(ui, number, number_shape, preview_state)
    }
}

/// Returns whether the number field `field_id` holding `number` is a text box
/// now: it has the keyboard focus, or keeps a text it could not read.
pub(crate) fn is_typing_number(ui: &Ui, field_id: Id, number: f64) -> bool {
    ui.memory(|memory| memory.has_focus(field_id))
        || find_number_draft(ui, field_id, number).is_some()
}

/// Returns the text typed into the number field `field_id` that is not written
/// yet.
///
/// A text left behind belongs to the value it was typed over. Once an undo or
/// another panel changed that value, the text is out of date and is not
/// returned.
fn find_number_draft(ui: &Ui, field_id: Id, number: f64) -> Option<NumberDraft> {
    let is_focused = ui.memory(|memory| memory.has_focus(field_id));
    ui.data(|memory_data| memory_data.get_temp::<NumberDraft>(build_draft_id(field_id)))
        .filter(|draft| is_focused || draft.original_bits == number.to_bits())
}

/// Drops the text of every number field that is being typed into, without
/// writing it.
///
/// A field's text is kept under its egui id, and a panel that shows another
/// subject draws that subject's fields with the same ids. The panel calls this
/// when its subject changes, so no text reaches the wrong value.
pub fn clear_number_drafts(egui_context: &egui::Context) {
    egui_context.data_mut(|memory_data| memory_data.remove_by_type::<NumberDraft>());
}

/// Adds an axis tab as a cell of its own, before the control of a vector
/// component that is not a number field.
pub fn add_axis_tab_cell(ui: &mut Ui, axis_index: usize) -> Response {
    add_axis_tab_cell_in_state(ui, axis_index, PreviewState::Idle)
}

/// Adds an axis tab in the fixed preview `preview_state`: `Active` fills the
/// tab with the axis colour, the look the tab takes while its value is
/// dragged.
pub fn add_axis_tab_cell_in_state(
    ui: &mut Ui,
    axis_index: usize,
    preview_state: PreviewState,
) -> Response {
    let editor_tokens = style::editor_tokens();
    let (tab_rect, response) = ui.allocate_exact_size(
        vec2(
            editor_tokens.inspector.axis_tab_width,
            editor_tokens.field.height,
        ),
        Sense::hover(),
    );
    paint_axis_tab(
        ui,
        tab_rect,
        CornerRadius::same(editor_tokens.field.corner_radius),
        axis_index,
        preview_state == PreviewState::Active,
    );
    response
}

/// The id a field's typed text is kept under.
fn build_draft_id(field_id: Id) -> Id {
    field_id.with("number_draft")
}

/// Draws the field while nothing is typed into it: egui's drag value, with
/// room for the axis tab before the number.
///
/// The tab lies on top of the drag value, so a drag that starts on the tab
/// moves the value too.
fn add_resting_field(
    ui: &mut Ui,
    number: &mut f64,
    number_shape: &NumberShape,
    preview_state: Option<PreviewState>,
) -> (Response, Option<FieldEditPhase>) {
    let mut drag_value = egui::DragValue::new(number).speed(number_shape.drag_speed);
    drag_value = if number_shape.is_whole {
        drag_value.fixed_decimals(0)
    } else {
        drag_value.max_decimals(number_shape.max_decimals)
    };
    if number_shape.minimum.is_some() || number_shape.maximum.is_some() {
        drag_value = drag_value.range(
            number_shape.minimum.unwrap_or(f64::NEG_INFINITY)
                ..=number_shape.maximum.unwrap_or(f64::INFINITY),
        );
    }
    if number_shape.axis_index.is_some() {
        let reserved_tab_width = (measure_text_offset() - ui.spacing().button_padding.x).max(0.0);
        drag_value = drag_value.prefix(egui::Atom::custom(
            Id::new("axis_tab_room"),
            vec2(reserved_tab_width, 0.0),
        ));
    }
    let response = add_stretched_drag_value(ui, drag_value);
    if let Some(axis_index) = number_shape.axis_index {
        paint_inner_axis_tab(
            ui,
            response.rect,
            axis_index,
            response.dragged() || active_preview_state() == Some(PreviewState::Active),
        );
    }
    if matches!(
        preview_state,
        Some(PreviewState::Invalid | PreviewState::Refused)
    ) {
        let field_style = style::editor_tokens().field;
        ui.painter().rect_stroke(
            response.rect.intersect(ui.max_rect()),
            field_style.corner_radius,
            Stroke::new(field_style.border_width, style::danger()),
            StrokeKind::Inside,
        );
    }
    let phase = read_continuous_phase(&response);
    (response, phase)
}

/// Draws the field while a text is typed into it, or while it keeps a text it
/// could not read.
fn add_typing_field(
    ui: &mut Ui,
    field_id: Id,
    kept_draft: Option<NumberDraft>,
    number: &mut f64,
    number_shape: &NumberShape,
) -> (Response, Option<FieldEditPhase>) {
    let draft_id = build_draft_id(field_id);

    // Step 1: start from the value with its whole text selected, so the first
    // key replaces it.
    let mut draft = kept_draft.unwrap_or_else(|| {
        let text = number_shape.format(*number);
        let mut text_state =
            egui::text_edit::TextEditState::load(ui.ctx(), field_id).unwrap_or_default();
        text_state.cursor.set_char_range(Some(CCursorRange::two(
            CCursor::new(0),
            CCursor::new(text.chars().count()),
        )));
        text_state.store(ui.ctx(), field_id);
        NumberDraft {
            text,
            original_bits: number.to_bits(),
        }
    });

    // Step 2: draw the text box over the whole field, its text starting where
    // the number does at rest.
    let field_width = ui.available_width();
    let side_padding = ui.spacing().button_padding.x;
    let left_padding = if number_shape.axis_index.is_some() {
        measure_text_offset()
    } else {
        side_padding
    };
    let text_style = ui.style().drag_value_text_style.clone();
    let response = style::draw_field_text_edit(
        ui,
        egui::TextEdit::singleline(&mut draft.text)
            .id(field_id)
            .font(text_style)
            .margin(Margin {
                left: left_padding as i8,
                right: side_padding as i8,
                ..Margin::ZERO
            })
            .desired_width(field_width),
    );
    if let Some(axis_index) = number_shape.axis_index {
        paint_inner_axis_tab(
            ui,
            response.rect,
            axis_index,
            active_preview_state() == Some(PreviewState::Active),
        );
    }
    let typed_number = parse_number(&draft.text);
    if typed_number.is_none() {
        let field_style = style::editor_tokens().field;
        ui.painter().rect_stroke(
            response.rect.intersect(ui.max_rect()),
            field_style.corner_radius,
            Stroke::new(field_style.border_width, style::danger()),
            StrokeKind::Inside,
        );
    }

    // Step 3: keep the text while it is being typed or cannot be read, and
    // write it once the typing ends.
    //
    // `Response::has_focus` also asks whether the editor's window is the active
    // one. Switching to another window must not write a half-typed number, so
    // the field asks egui's memory instead.
    let is_cancelled = ui.input(|input| input.key_pressed(egui::Key::Escape));
    let is_typing = ui.memory(|memory| memory.has_focus(field_id));
    let is_kept = !is_cancelled && (is_typing || typed_number.is_none());
    if is_kept {
        ui.data_mut(|memory_data| memory_data.insert_temp(draft_id, draft));
        return (response, None);
    }
    ui.data_mut(|memory_data| memory_data.remove::<NumberDraft>(draft_id));
    let written_number = typed_number
        .filter(|_| !is_cancelled && draft.text != number_shape.format(*number))
        .map(|typed_number| number_shape.clamp(typed_number));
    let phase = written_number.map(|written_number| {
        *number = written_number;
        FieldEditPhase::Committed
    });
    (response, phase)
}

/// Returns the number `number_text` spells, or `None` when it spells no finite
/// number. Spaces are ignored, and the typographic minus sign counts as a
/// minus.
fn parse_number(number_text: &str) -> Option<f64> {
    let normalized_text: String = number_text
        .chars()
        .filter(|character| !character.is_whitespace())
        .map(|character| {
            if character == '\u{2212}' {
                '-'
            } else {
                character
            }
        })
        .collect();
    normalized_text
        .parse::<f64>()
        .ok()
        .filter(|number| number.is_finite())
}

/// The distance from a field's left edge to its number when the field has an
/// axis tab: the border, the tab and the space after it.
fn measure_text_offset() -> f32 {
    let editor_tokens = style::editor_tokens();
    editor_tokens.field.border_width
        + editor_tokens.inspector.axis_tab_width
        + editor_tokens.inspector.axis_tab_gap
}

/// The axis tab's rectangle in `field_rect`: against the left edge, inside the
/// field's border.
fn locate_axis_tab(field_rect: Rect) -> Rect {
    let editor_tokens = style::editor_tokens();
    let border_width = editor_tokens.field.border_width;
    Rect::from_min_size(
        field_rect.min + Vec2::splat(border_width),
        vec2(
            editor_tokens.inspector.axis_tab_width,
            field_rect.height() - border_width * 2.0,
        ),
    )
}

/// The tab's colours for the X, Y or Z axis, or a grey pair for any other
/// component. While its value is dragged the tab is filled with the axis
/// colour, and the letter is dark on it.
fn select_axis_tab_colors(axis_index: usize, is_dragged: bool) -> AxisTabColors {
    let (resting_fill, resting_letter, dragged_fill) = match axis_index {
        0 => (style::axis_x_fill(), style::axis_x_text(), style::axis_x()),
        1 => (style::axis_y_fill(), style::axis_y_text(), style::axis_y()),
        2 => (style::axis_z_fill(), style::axis_z_text(), style::axis_z()),
        _ => (
            style::tag_neutral_fill(),
            style::text(),
            style::text_muted(),
        ),
    };
    if is_dragged {
        AxisTabColors {
            fill: dragged_fill,
            letter: style::well(),
        }
    } else {
        AxisTabColors {
            fill: resting_fill,
            letter: resting_letter,
        }
    }
}

/// Paints the axis tab inside the left edge of the field at `field_rect`, its
/// left corners following the field's.
fn paint_inner_axis_tab(ui: &Ui, field_rect: Rect, axis_index: usize, is_dragged: bool) {
    let field_style = style::editor_tokens().field;
    let inner_radius = field_style
        .corner_radius
        .saturating_sub(field_style.border_width.round() as u8);
    paint_axis_tab(
        ui,
        locate_axis_tab(field_rect),
        CornerRadius {
            nw: inner_radius,
            sw: inner_radius,
            ne: 0,
            se: 0,
        },
        axis_index,
        is_dragged,
    );
}

/// Paints one axis tab: its fill in `tab_rect` and the axis letter in its
/// middle.
fn paint_axis_tab(
    ui: &Ui,
    tab_rect: Rect,
    corner_radius: CornerRadius,
    axis_index: usize,
    is_dragged: bool,
) {
    let axis_tab_colors = select_axis_tab_colors(axis_index, is_dragged);
    let letter_font = style::resolve_named_text_style(ui.style(), style::AXIS_LETTER_TEXT_STYLE)
        .resolve(ui.style());
    ui.painter()
        .rect_filled(tab_rect, corner_radius, axis_tab_colors.fill);
    ui.painter().text(
        pos2(tab_rect.center().x, tab_rect.center().y),
        Align2::CENTER_CENTER,
        axis_label(axis_index),
        letter_font,
        axis_tab_colors.letter,
    );
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, Event, Key, Modifiers, PointerButton, Pos2, RawInput};

    /// The field's rectangle in every test pass.
    const FIELD_RECT: Rect = Rect {
        min: pos2(20.0, 20.0),
        max: pos2(100.0, 45.0),
    };

    /// One test field: its egui state, its value and how it is edited.
    struct FieldFixture {
        egui_context: Context,
        number: f64,
        number_shape: NumberShape,
    }

    /// What one pass over the field produced.
    struct FieldPass {
        phase: Option<FieldEditPhase>,
        field_rect: Rect,
        shapes: Vec<egui::epaint::ClippedShape>,
    }

    impl FieldFixture {
        /// Creates a field for `number` in the editor's style.
        fn new(number: f64, number_shape: NumberShape) -> Self {
            let egui_context = Context::default();
            style::apply_current_theme(&egui_context);
            Self {
                egui_context,
                number,
                number_shape,
            }
        }

        /// Draws the field in one pass with `events`, the editor's window
        /// being the active one.
        fn draw(&mut self, events: Vec<Event>) -> FieldPass {
            self.draw_in_window(events, true)
        }

        /// Draws the field in one pass with `events`, in a window that is the
        /// active one when `is_window_active` is.
        fn draw_in_window(&mut self, events: Vec<Event>, is_window_active: bool) -> FieldPass {
            let mut phase = None;
            let mut field_rect = Rect::NOTHING;
            let mut pass_output = self.egui_context.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 200.0))),
                    events,
                    focused: is_window_active,
                    ..RawInput::default()
                },
                |ui| {
                    let mut field_ui = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(FIELD_RECT)
                            .layout(egui::Layout::left_to_right(egui::Align::Center)),
                    );
                    let (response, field_phase) =
                        add_number_field(&mut field_ui, &mut self.number, &self.number_shape);
                    phase = field_phase;
                    field_rect = response.rect;
                },
            );
            pass_output.textures_delta.clear();
            FieldPass {
                phase,
                field_rect,
                shapes: pass_output.shapes,
            }
        }

        /// Clicks the field, selects its whole text and types `text` over it.
        fn type_text(&mut self, text: &str) -> FieldPass {
            let click_position = FIELD_RECT.center();
            self.draw(Vec::new());
            self.draw(vec![
                Event::PointerMoved(click_position),
                build_button_event(click_position, true),
            ]);
            self.draw(vec![build_button_event(click_position, false)]);
            self.draw(Vec::new());
            self.draw(vec![Event::Text(text.to_string())])
        }

        /// Presses and releases `key`, then draws the pass that sees the
        /// focus it took away.
        fn press_key(&mut self, key: Key) -> FieldPass {
            let mut key_events = Vec::new();
            for pressed in [true, false] {
                key_events.push(Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: Modifiers::default(),
                });
            }
            self.draw(key_events)
        }
    }

    impl FieldPass {
        /// Whether the pass painted a border in the danger colour.
        fn has_danger_border(&self) -> bool {
            self.has_border(style::danger())
        }

        /// Whether the pass painted a border in `border_color`.
        fn has_border(&self, border_color: Color32) -> bool {
            self.shapes.iter().any(|clipped_shape| {
                matches!(
                    &clipped_shape.shape,
                    egui::Shape::Rect(rect_shape) if rect_shape.stroke.color == border_color
                )
            })
        }
    }

    /// Builds the press or the release of the primary button at `position`.
    fn build_button_event(position: Pos2, pressed: bool) -> Event {
        Event::PointerButton {
            pos: position,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::default(),
        }
    }

    #[test]
    fn a_typed_number_is_written_once_when_typing_ends() {
        let mut fixture = FieldFixture::new(1.0, NumberShape::FRACTIONAL);
        let typing_pass = fixture.type_text("2.5");
        assert_eq!(typing_pass.phase, None);
        assert!(!typing_pass.has_danger_border());
        assert!(typing_pass.has_border(style::field_border_active()));
        assert_eq!(fixture.number, 1.0, "the value waits for the typing to end");
        let end_pass = fixture.press_key(Key::Enter);
        assert_eq!(end_pass.phase, Some(FieldEditPhase::Committed));
        assert_eq!(fixture.number, 2.5);
        assert_eq!(fixture.draw(Vec::new()).phase, None);
    }

    /// Switching to another window writes nothing, and the text is still there
    /// when the editor is active again.
    #[test]
    fn a_background_window_keeps_the_typed_text() {
        let mut fixture = FieldFixture::new(1.0, NumberShape::FRACTIONAL);
        fixture.type_text("2.5");
        assert_eq!(fixture.draw_in_window(Vec::new(), false).phase, None);
        assert_eq!(fixture.number, 1.0);
        fixture.draw(Vec::new());
        fixture.press_key(Key::Enter);
        assert_eq!(fixture.number, 2.5);
    }

    /// A text that is no number keeps the value, turns the border red and
    /// stays in the field after the focus is gone.
    #[test]
    fn an_unreadable_text_stays_with_a_red_border() {
        let mut fixture = FieldFixture::new(1.0, NumberShape::FRACTIONAL);
        assert!(fixture.type_text("12..5").has_danger_border());
        let end_pass = fixture.press_key(Key::Enter);
        assert_eq!(end_pass.phase, None);
        let later_pass = fixture.draw(Vec::new());
        assert!(later_pass.has_danger_border());
        assert_eq!(fixture.number, 1.0);

        // Another change of the value makes the text out of date.
        fixture.number = 3.0;
        assert!(!fixture.draw(Vec::new()).has_danger_border());
    }

    #[test]
    fn escape_restores_the_value() {
        for text in ["12..5", "7"] {
            let mut fixture = FieldFixture::new(1.0, NumberShape::FRACTIONAL);
            fixture.type_text(text);
            let escape_pass = fixture.press_key(Key::Escape);
            assert_eq!(escape_pass.phase, None, "{text}");
            assert_eq!(fixture.number, 1.0, "{text}");
            assert!(!fixture.draw(Vec::new()).has_danger_border(), "{text}");
        }
    }

    #[test]
    fn a_forgotten_text_is_not_written() {
        let mut fixture = FieldFixture::new(1.0, NumberShape::FRACTIONAL);
        fixture.type_text("12..5");
        fixture.press_key(Key::Enter);
        clear_number_drafts(&fixture.egui_context);
        assert!(!fixture.draw(Vec::new()).has_danger_border());
        assert_eq!(fixture.number, 1.0);
    }

    #[test]
    fn a_typed_number_stays_inside_the_bounds() {
        let number_shape = NumberShape::FRACTIONAL.with_bounds(Some(0.0), Some(10.0));
        let mut fixture = FieldFixture::new(1.0, number_shape);
        fixture.type_text("99");
        fixture.press_key(Key::Enter);
        assert_eq!(fixture.number, 10.0);
    }

    /// The text box takes the same place as the drag value it replaces, so a
    /// field does not jump when it is clicked.
    #[test]
    fn typing_keeps_the_fields_rectangle() {
        for axis_index in [None, Some(0)] {
            let number_shape = NumberShape::FRACTIONAL.with_axis_tab(axis_index);
            let mut fixture = FieldFixture::new(1.0, number_shape);
            let resting_rect = fixture.draw(Vec::new()).field_rect;
            let typing_rect = fixture.type_text("2").field_rect;
            assert_eq!(resting_rect, typing_rect, "{axis_index:?}");
        }
    }

    /// A drag that starts on the axis tab changes the value like a drag on the
    /// number does.
    #[test]
    fn a_drag_from_the_axis_tab_changes_the_value() {
        let number_shape = NumberShape::FRACTIONAL.with_axis_tab(Some(0));
        let mut fixture = FieldFixture::new(1.0, number_shape);
        let field_rect = fixture.draw(Vec::new()).field_rect;
        let tab_center = locate_axis_tab(field_rect).center();
        fixture.draw(vec![
            Event::PointerMoved(tab_center),
            build_button_event(tab_center, true),
        ]);
        let drag_position = tab_center + vec2(40.0, 0.0);
        let drag_pass = fixture.draw(vec![Event::PointerMoved(drag_position)]);
        assert_eq!(drag_pass.phase, Some(FieldEditPhase::Interactive));
        assert!(fixture.number > 1.0, "{}", fixture.number);
        let release_pass = fixture.draw(vec![build_button_event(drag_position, false)]);
        assert_eq!(release_pass.phase, Some(FieldEditPhase::Committed));
    }

    #[test]
    fn the_axis_tab_sits_inside_the_fields_border() {
        let tab_rect = locate_axis_tab(FIELD_RECT);
        assert_eq!(tab_rect.min, FIELD_RECT.min + vec2(1.0, 1.0));
        assert_eq!(tab_rect.size(), vec2(16.0, 23.0));
        assert_eq!(measure_text_offset(), 23.0);
    }

    #[test]
    fn the_axis_tab_fills_with_its_color_while_dragged() {
        let resting_fills = [
            style::axis_x_fill(),
            style::axis_y_fill(),
            style::axis_z_fill(),
        ];
        let dragged_fills = [style::axis_x(), style::axis_y(), style::axis_z()];
        for axis_index in 0..3 {
            let resting_colors = select_axis_tab_colors(axis_index, false);
            let dragged_colors = select_axis_tab_colors(axis_index, true);
            assert_eq!(resting_colors.fill, resting_fills[axis_index]);
            assert_eq!(dragged_colors.fill, dragged_fills[axis_index]);
            assert_eq!(dragged_colors.letter, style::well());
        }
    }

    #[test]
    fn a_number_is_read_without_its_spaces() {
        assert_eq!(parse_number(" 1 000.5 "), Some(1000.5));
        assert_eq!(parse_number("\u{2212}2"), Some(-2.0));
        assert_eq!(parse_number(""), None);
        assert_eq!(parse_number("12..5"), None);
        assert_eq!(parse_number("inf"), None);
    }

    /// The preview states pick the axis tab colours the live drag does:
    /// `Active` fills the tab with the axis colour and `Idle` keeps the resting
    /// fill.
    #[test]
    fn the_preview_states_pick_the_axis_tab_colours() {
        let egui_context = Context::default();
        style::apply_current_theme(&egui_context);
        let mut painted_tabs = Vec::new();
        let mut frame_output = egui_context.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 200.0))),
                ..RawInput::default()
            },
            |ui| {
                for preview_state in [PreviewState::Idle, PreviewState::Active] {
                    let response = add_axis_tab_cell_in_state(ui, 0, preview_state);
                    painted_tabs.push((preview_state, response.rect));
                }
            },
        );
        frame_output.textures_delta.clear();
        let find_fill_at = |tab_rect: Rect| {
            frame_output
                .shapes
                .iter()
                .find_map(|clipped_shape| match &clipped_shape.shape {
                    egui::Shape::Rect(rect_shape) if rect_shape.rect == tab_rect => {
                        Some(rect_shape.fill)
                    }
                    _ => None,
                })
        };
        assert_eq!(find_fill_at(painted_tabs[0].1), Some(style::axis_x_fill()));
        assert_eq!(find_fill_at(painted_tabs[1].1), Some(style::axis_x()));
    }
}
