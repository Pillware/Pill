//! The editor's value fields: the one set of controls every panel draws an
//! editable value with.
//!
//! # Responsibilities
//!
//! - [`draw_bool_field`], [`draw_number_field`], [`draw_text_field`], [`draw_choice_field`] and
//!   [`draw_color_field`]: one control per kind of value. Each one edits the value
//!   in place and reports the [`FieldEditPhase`] of the edit it made, and the
//!   caller decides what an edit writes.
//! - [`draw_read_only_field`]: a value nobody can edit.
//! - [`NumberShape`]: how a number is edited - whole or fractional, its
//!   bounds, and whether it is a slider or a drag value.
//! - [`ValueKind`] and [`draw_stored_value`]: a value a panel keeps as text
//!   (an editor setting, a project setting) drawn with the control its kind asks
//!   for, with a reset button beside it ([`draw_stored_value_row`]).
//! - [`add_stretched_drag_value`] and [`read_continuous_phase`]: the drag value that
//!   fills its column, and the phase a continuous control's response reports.
//! - [`format_color_hex`] and [`parse_color_hex`]: a colour field's hex code
//!   and the linear channels it stands for. A field spells a colour `RRGGBB`
//!   or `RRGGBBAA`; an editor setting file spells it `#rrggbbaa`, in lowercase.
//!
//! # Design
//!
//! The Inspector, the Editor Settings and Project Settings tabs and the module
//! panels draw the same value the same way, so a number looks and behaves
//! alike wherever it is edited. A panel converts its own model into one of
//! these calls; nothing here knows where a value is stored.
//!
//! A drag reports [`FieldEditPhase::Interactive`] on every frame it moves the
//! value and one [`FieldEditPhase::Committed`] on release. A panel whose write
//! is cheap and undoable (a component field) writes every frame; a panel that
//! writes a file writes only the committed edit. [`draw_stored_value`] keeps
//! the value being dragged, and the value just written, on screen until the
//! panel reads the new stored text, or for [`PENDING_VALUE_SECONDS`] when the
//! write is refused, so the control never shows the old value while the write
//! is on its way. A stored control reports [`StoredValueEdit::Preview`] on
//! every frame it is held and one [`StoredValueEdit::Write`] on release, which
//! is the live preview the Editor Settings tab uses.

// Standard library
use std::panic::Location;

// External crates
use egui::{Align, Layout, Response, Ui};

// Current crate
use crate::hooks::FieldEditPhase;
use crate::icons::{Icon, IconButton};
use crate::number_field::{
    add_axis_tab_cell, add_axis_tab_cell_in_state, add_number_field, add_number_field_in_state,
};
use crate::preview::{draw_in_preview_state, PreviewState};
use crate::slider::ValueSlider;
use crate::tag::{add_tag, Tag};
use crate::ui_debugger::{record_element, ElementRole, HelperOrigin};

// =============================================================================
// Constants
// =============================================================================

/// How far the picker colour kept while its popup is open may drift from the
/// field's channels and still count as the same colour. The picker's own round
/// trip through HSV moves a channel by far less; an undo or another editor
/// moves it by far more.
pub const COLOR_PICKER_MATCH_TOLERANCE: f32 = 1.0e-4;

/// How long a stored value keeps showing the text it just wrote, in seconds,
/// when the stored text does not change. A write that was refused shows the
/// stored value again after this.
pub const PENDING_VALUE_SECONDS: f64 = 1.0;

// =============================================================================
// Types
// =============================================================================

/// How a number is edited.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NumberShape {
    /// The smallest value the control accepts, if any.
    pub minimum: Option<f64>,
    /// The largest value the control accepts, if any.
    pub maximum: Option<f64>,
    /// Whether the control is a slider between both bounds rather than a drag
    /// value. A slider needs both bounds; without them the drag value is drawn.
    pub is_slider: bool,
    /// Whether the value is a whole number.
    pub is_whole: bool,
    /// The most digits a fractional value keeps after the decimal point.
    pub max_decimals: usize,
    /// How much the value moves per point the pointer drags.
    pub drag_speed: f64,
    /// The vector component the number is, counted from X. The field then
    /// shows that axis's tab inside its left edge.
    pub axis_index: Option<usize>,
}

impl NumberShape {
    /// A fractional number with no bounds, dragged in small steps.
    pub const FRACTIONAL: NumberShape = NumberShape {
        minimum: None,
        maximum: None,
        is_slider: false,
        is_whole: false,
        max_decimals: 9,
        drag_speed: 0.05,
        axis_index: None,
    };

    /// A whole number with no bounds, dragged one step per point.
    pub const WHOLE: NumberShape = NumberShape {
        minimum: None,
        maximum: None,
        is_slider: false,
        is_whole: true,
        max_decimals: 0,
        drag_speed: 1.0,
        axis_index: None,
    };

    /// Returns this shape as a slider from `minimum` to `maximum`. Bounds
    /// written the other way round are swapped.
    #[must_use]
    pub const fn with_slider(self, minimum: f64, maximum: f64) -> Self {
        let (low, high) = if minimum <= maximum {
            (minimum, maximum)
        } else {
            (maximum, minimum)
        };
        Self {
            minimum: Some(low),
            maximum: Some(high),
            is_slider: true,
            ..self
        }
    }

    /// Returns this shape with its values kept between `minimum` and
    /// `maximum`. `is_slider` is left as it was.
    #[must_use]
    pub const fn with_bounds(self, minimum: Option<f64>, maximum: Option<f64>) -> Self {
        Self {
            minimum,
            maximum,
            ..self
        }
    }

    /// Returns this shape with `max_decimals` digits after the decimal point.
    #[must_use]
    pub const fn with_max_decimals(self, max_decimals: usize) -> Self {
        Self {
            max_decimals,
            ..self
        }
    }

    /// Returns this shape with the tab of the axis `axis_index`, or with no
    /// tab for `None`.
    #[must_use]
    pub const fn with_axis_tab(self, axis_index: Option<usize>) -> Self {
        Self { axis_index, ..self }
    }

    /// Returns `number` kept inside the shape's bounds.
    pub fn clamp(&self, number: f64) -> f64 {
        let above_minimum = self.minimum.map_or(number, |minimum| number.max(minimum));
        self.maximum
            .map_or(above_minimum, |maximum| above_minimum.min(maximum))
    }

    /// Returns `number` as the text a stored value keeps: a whole number without
    /// a fraction, a fractional one rounded to the shape's digits.
    pub fn format(&self, number: f64) -> String {
        if self.is_whole {
            return format!("{}", number.round() as i64);
        }
        let digits = self.max_decimals.min(15) as i32;
        let scale = 10f64.powi(digits);
        format!("{}", (number * scale).round() / scale)
    }
}

/// The kind of a value a panel keeps as text, which picks its control.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ValueKind {
    /// `true` or `false`, drawn as a checkbox.
    Bool,
    /// A number, drawn as [`draw_number_field`] draws its shape. Text that is not a
    /// number (a blank value) is drawn as a text field, so it can be typed.
    Number(NumberShape),
    /// One line of text.
    Text,
    /// One of a fixed set of words, drawn as a dropdown.
    Choice(&'static [&'static str]),
}

/// What a stored value's row asks its panel to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoredValueEdit {
    /// Preview this text as the value without writing it, while a continuous
    /// control is still being dragged.
    Preview(String),
    /// Write this text as the value.
    Write(String),
    /// Remove the value, so its default applies again.
    Reset,
}

/// What a colour field reports for a frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorFieldResponse {
    /// Whether the picker or the hex code changed the channels.
    pub is_changed: bool,
    /// The picker popup's rectangle while it is open. A panel over a scene
    /// view claims it, so a press inside the picker is never a scene pick.
    pub picker_rect: Option<egui::Rect>,
}

/// The value a stored row shows while its own edit is on its way: the text
/// being dragged or just written, the stored text it started from, and when
/// the edit was committed.
#[derive(Clone, Debug, PartialEq)]
struct PendingValue {
    /// The text the control shows.
    shown_text: String,
    /// The stored text when the edit started.
    stored_text: String,
    /// When the edit was committed, in egui's input time, or `None` while it
    /// is still being dragged.
    committed_at: Option<f64>,
}

// =============================================================================
// Free Functions
// =============================================================================

/// Returns the phase a continuous control's `response` reports for this frame.
///
/// A drag reports `Interactive` while the pointer moves and one `Committed` on
/// release. A value typed into the control reports `Committed` on its own,
/// with no `Interactive` frame before it. A release frame with no new value
/// still reports the commit, so a caller hears exactly one end of the
/// interaction.
pub fn read_continuous_phase(response: &Response) -> Option<FieldEditPhase> {
    if response.changed() {
        return Some(if response.dragged() {
            FieldEditPhase::Interactive
        } else {
            FieldEditPhase::Committed
        });
    }
    response.drag_stopped().then_some(FieldEditPhase::Committed)
}

/// Adds a drag value that covers the whole width left in the row, the way every
/// value field runs to its column's right edge.
///
/// egui centres a drag value in a larger slot instead of stretching it, and
/// its smallest width is the style's interact width. This raises that width
/// to the room left for this one widget. The drag value is drawn with the
/// value field's look, its number at the left whatever way `ui` aligns its
/// widgets.
pub fn add_stretched_drag_value(ui: &mut Ui, drag_value: egui::DragValue<'_>) -> Response {
    crate::style::draw_in_field_style(ui, |ui| {
        ui.spacing_mut().interact_size.x = ui.available_width();
        // An empty part that takes the spare width keeps the number at the left.
        ui.add(drag_value.suffix(egui::Atom::grow()))
    })
}

/// Draws a checkbox for `is_checked`. A click reports one committed edit.
#[track_caller]
pub fn draw_bool_field(ui: &mut Ui, is_checked: &mut bool) -> Option<FieldEditPhase> {
    let response = crate::check_box::add_check_box(ui, is_checked, "");
    record_element(
        ElementRole::Checkbox,
        Some(if *is_checked { "true" } else { "false" }),
        response.rect,
        Location::caller(),
        HelperOrigin::new("draw_bool_field", file!(), line!()),
    );
    response.changed().then_some(FieldEditPhase::Committed)
}

/// Draws a checkbox in the fixed preview `preview_state`, for the widgets
/// gallery: `Hovered` and `Active` pick the box's hover and pressed looks and
/// `On` ticks the box.
#[track_caller]
pub fn draw_bool_field_in_state(
    ui: &mut Ui,
    is_checked: &mut bool,
    preview_state: PreviewState,
) -> Option<FieldEditPhase> {
    draw_in_preview_state(preview_state, || {
        let mut shown_state = *is_checked || preview_state.is_on();
        draw_bool_field(ui, &mut shown_state)
    })
}

/// Draws `number` as `shape` asks: a slider between its bounds, or a number
/// field that fills the column (drag to scrub, click to type), kept inside the
/// shape's bounds. A whole-number shape rounds what it writes.
#[track_caller]
pub fn draw_number_field(
    ui: &mut Ui,
    number: &mut f64,
    shape: &NumberShape,
) -> Option<FieldEditPhase> {
    draw_number_field_with_preview(ui, number, shape, None)
}

/// Draws `number` in the fixed preview `preview_state`, for the widgets
/// gallery: the same field or slider as [`draw_number_field`], with its hover,
/// active, invalid or refused look fixed.
#[track_caller]
pub fn draw_number_field_in_state(
    ui: &mut Ui,
    number: &mut f64,
    shape: &NumberShape,
    preview_state: PreviewState,
) -> Option<FieldEditPhase> {
    draw_in_preview_state(preview_state, || {
        draw_number_field_with_preview(ui, number, shape, Some(preview_state))
    })
}

/// Draws the number field or its slider form, optionally fixed to a preview
/// state.
#[track_caller]
fn draw_number_field_with_preview(
    ui: &mut Ui,
    number: &mut f64,
    shape: &NumberShape,
    preview_state: Option<PreviewState>,
) -> Option<FieldEditPhase> {
    let caller = Location::caller();
    // A number outside the bounds is shown at the nearest bound, without
    // reporting an edit until someone moves it.
    let mut edited_number = shape.clamp(*number);
    let slider_bounds = shape.minimum.zip(shape.maximum).filter(|_| shape.is_slider);
    let phase = match slider_bounds {
        // The slider records itself through its own helper, so the editor UI
        // debugger names the slider wherever it is drawn from.
        Some((minimum, maximum)) => {
            let max_decimals = if shape.is_whole {
                0
            } else {
                shape.max_decimals
            };
            // A slider's fill starts at its left edge, so the tab stands
            // before it instead of covering the fill.
            if let Some(axis_index) = shape.axis_index {
                match preview_state.or_else(crate::preview::active_preview_state) {
                    Some(preview_state) => {
                        add_axis_tab_cell_in_state(ui, axis_index, preview_state);
                    }
                    None => {
                        add_axis_tab_cell(ui, axis_index);
                    }
                }
            }
            let mut slider = ValueSlider::new(&mut edited_number, minimum..=maximum)
                .with_max_decimals(max_decimals);
            if let Some(preview_state) = preview_state {
                slider = slider.with_preview_state(preview_state);
            }
            crate::style::draw_in_field_style(ui, |ui| {
                crate::slider::add_value_slider(ui, slider).1
            })
        }
        None => {
            let (field_response, field_phase) = match preview_state {
                Some(preview_state) => {
                    add_number_field_in_state(ui, &mut edited_number, shape, preview_state)
                }
                None => add_number_field(ui, &mut edited_number, shape),
            };
            record_element(
                ElementRole::TextField,
                Some(&shape.format(edited_number)),
                field_response.rect,
                caller,
                HelperOrigin::new("draw_number_field", file!(), line!()),
            );
            field_phase
        }
    }?;
    *number = if shape.is_whole {
        edited_number.round()
    } else {
        edited_number
    };
    Some(phase)
}

/// Draws a text field in the fixed preview `preview_state`, for the widgets
/// gallery: the field keeps its look fixed whatever the pointer does.
#[track_caller]
pub fn draw_text_field_in_state(
    ui: &mut Ui,
    field_id: egui::Id,
    text: &mut String,
    multiline_row_count: Option<usize>,
    preview_state: PreviewState,
) -> Option<FieldEditPhase> {
    draw_in_preview_state(preview_state, || {
        draw_text_field(ui, field_id, text, multiline_row_count)
    })
}

/// Draws a text field for `text` that fills the column: one line, or
/// `multiline_row_count` rows when given.
///
/// While the field has focus, what is typed is kept as a draft. When the field
/// gives focus up and the draft differs from `text`, `text` takes the draft
/// and one committed edit is reported. Escape drops the draft and keeps
/// `text`. `field_id` names the field, so its draft is its own.
#[track_caller]
pub fn draw_text_field(
    ui: &mut Ui,
    field_id: egui::Id,
    text: &mut String,
    multiline_row_count: Option<usize>,
) -> Option<FieldEditPhase> {
    let draft_id = field_id.with("draft");
    let is_editing = ui.memory(|memory| memory.has_focus(field_id));
    let mut shown_text = if is_editing {
        ui.data(|memory_data| memory_data.get_temp::<String>(draft_id))
            .unwrap_or_else(|| text.clone())
    } else {
        text.clone()
    };
    let text_edit = match multiline_row_count {
        Some(rows) => egui::TextEdit::multiline(&mut shown_text).desired_rows(rows),
        None => egui::TextEdit::singleline(&mut shown_text),
    };
    let field_width = ui.available_width();
    let response = crate::style::draw_field_text_edit(
        ui,
        text_edit
            .id(field_id)
            .margin(crate::style::build_text_field_margin())
            .desired_width(field_width),
    );
    record_element(
        ElementRole::TextField,
        Some(text.as_str()),
        response.rect,
        Location::caller(),
        HelperOrigin::new("draw_text_field", file!(), line!()),
    );
    if response.has_focus() {
        ui.data_mut(|memory_data| memory_data.insert_temp(draft_id, shown_text.clone()));
    }
    if !response.lost_focus() {
        return None;
    }
    ui.data_mut(|memory_data| memory_data.remove::<String>(draft_id));
    let is_cancelled = ui.input(|input| input.key_pressed(egui::Key::Escape));
    if is_cancelled || shown_text == *text {
        return None;
    }
    *text = shown_text;
    Some(FieldEditPhase::Committed)
}

/// Draws `text` as a field nobody can edit: a dashed border, no fill and
/// muted text, as wide as the column. A text that does not fit is cut, and the
/// tooltip shows all of it.
pub fn draw_read_only_field(ui: &mut Ui, text: &str) -> Response {
    draw_read_only_field_in_state(ui, text, PreviewState::Idle)
}

/// Draws the read-only field in the fixed preview `preview_state`: `Invalid`
/// turns its dashed outline the danger colour.
pub fn draw_read_only_field_in_state(
    ui: &mut Ui,
    text: &str,
    preview_state: PreviewState,
) -> Response {
    let field_tokens = crate::style::editor_tokens().field;
    let (field_rect, field_response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), field_tokens.height),
        egui::Sense::hover(),
    );
    crate::outline::paint_dashed_outline_in_state(
        ui.painter(),
        field_rect,
        f32::from(field_tokens.corner_radius),
        egui::Stroke::new(field_tokens.border_width, crate::style::control_hover()),
        preview_state,
    );
    let side_padding = ui.spacing().button_padding.x;
    let mut text_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(field_rect.shrink2(egui::vec2(side_padding, 0.0)))
            .layout(Layout::left_to_right(Align::Center)),
    );
    text_ui.add(
        egui::Label::new(egui::RichText::new(text).color(crate::style::text_muted()))
            .truncate()
            .selectable(true)
            .show_tooltip_when_elided(false),
    );
    crate::tooltip::on_hover_text(field_response, text)
}

/// Draws a dropdown showing `selected_text` and listing `option_labels`, as
/// wide as the column. Returns the index of the option picked this frame, when
/// it is not `selected_index`.
#[track_caller]
pub fn draw_choice_field(
    ui: &mut Ui,
    field_id: egui::Id,
    selected_text: &str,
    option_labels: &[&str],
    selected_index: Option<usize>,
) -> Option<usize> {
    let mut picked_index = None;
    // The dropdown's button is a field; its list opens in a popup, which
    // starts from the context's style, so the rows get their own look.
    let dropdown = crate::style::draw_in_field_style(ui, |ui| {
        egui::ComboBox::from_id_salt(field_id)
            .selected_text(selected_text)
            .width(ui.available_width())
            .icon(paint_choice_chevron)
            .show_ui(ui, |ui| {
                crate::style::draw_in_menu_row_style(ui, |ui| {
                    for (option_index, option_label) in option_labels.iter().enumerate() {
                        let is_selected = selected_index == Some(option_index);
                        if ui.selectable_label(is_selected, *option_label).clicked() && !is_selected
                        {
                            picked_index = Some(option_index);
                        }
                    }
                });
            })
    });
    record_element(
        ElementRole::Button,
        Some(selected_text),
        dropdown.response.rect,
        Location::caller(),
        HelperOrigin::new("draw_choice_field", file!(), line!()),
    );
    picked_index
}

/// Paints the chevron at the end of a dropdown's box, for
/// [`egui::ComboBox::icon`]: every dropdown shows the same chevron whether its
/// list is open or not.
pub fn paint_choice_chevron(
    ui: &Ui,
    icon_rect: egui::Rect,
    _widget_visuals: &egui::style::WidgetVisuals,
    _is_open: bool,
) {
    let chevron_rect = egui::Rect::from_center_size(
        icon_rect.center(),
        egui::Vec2::splat(crate::style::icon_metrics().choice_chevron),
    );
    crate::icons::paint_duotone(
        ui.painter(),
        chevron_rect,
        Icon::CaretDown,
        crate::style::text_muted(),
    );
}

/// Draws a choice field in the fixed preview `preview_state`, for the widgets
/// gallery: the field keeps its look fixed whatever the pointer does.
#[track_caller]
pub fn draw_choice_field_in_state(
    ui: &mut Ui,
    field_id: egui::Id,
    selected_text: &str,
    option_labels: &[&str],
    selected_index: Option<usize>,
    preview_state: PreviewState,
) -> Option<usize> {
    draw_in_preview_state(preview_state, || {
        draw_choice_field(ui, field_id, selected_text, option_labels, selected_index)
    })
}

/// Draws a colour field: one framed box as wide as the column, with a swatch
/// of the colour at its left and the colour's hex code beside it.
///
/// A click on the swatch opens egui's colour picker in a popup under it. The
/// popup's rectangle comes back in the response, for a panel that must claim
/// it. The hex code is a text field: Enter or a click elsewhere applies a code
/// [`parse_color_hex`] accepts, and Escape or a code it refuses puts the
/// current colour back. The frame's border follows the field's state the way
/// a text field's does.
///
/// `channels` holds the colour as linear, unmultiplied channels, and
/// `channel_count` (3 or 4) says whether the field has alpha. `field_id` names
/// the field, so its popup and its draft text are its own.
#[track_caller]
pub fn draw_color_field(
    ui: &mut Ui,
    field_id: egui::Id,
    channels: &mut [f32; 4],
    channel_count: usize,
) -> ColorFieldResponse {
    let caller = Location::caller();
    crate::style::draw_in_field_style(ui, |ui| {
        draw_color_field_in_field_style(ui, field_id, channels, channel_count, caller)
    })
}

/// Draws a colour field in the fixed preview `preview_state`, for the widgets
/// gallery: the field keeps its look fixed whatever the pointer does.
#[track_caller]
pub fn draw_color_field_in_state(
    ui: &mut Ui,
    field_id: egui::Id,
    channels: &mut [f32; 4],
    channel_count: usize,
    preview_state: PreviewState,
) -> ColorFieldResponse {
    draw_in_preview_state(preview_state, || {
        draw_color_field(ui, field_id, channels, channel_count)
    })
}

/// Draws [`draw_color_field`]'s field with the `Ui` already in the value
/// field's look, so the frame, the swatch's hover ring and the border read
/// the field's states. `caller` is the panel line the UI debugger names.
fn draw_color_field_in_field_style(
    ui: &mut Ui,
    field_id: egui::Id,
    channels: &mut [f32; 4],
    channel_count: usize,
    caller: &'static Location<'static>,
) -> ColorFieldResponse {
    let color_field_metrics = crate::style::editor_tokens().color_field;
    let mut is_changed = false;

    // Step 1: Claim the field's box, as tall as the other value fields, and
    // paint the fill a text field has, or the hovered field's fill under the
    // pointer. The border waits for the last step, because it shows the state
    // the swatch and the hex code end up in.
    let field_height = ui.spacing().interact_size.y;
    let (field_rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), field_height),
        egui::Sense::hover(),
    );
    let corner_radius = ui.visuals().widgets.inactive.corner_radius;
    let field_fill = if ui.rect_contains_pointer(field_rect) {
        ui.visuals().widgets.hovered.weak_bg_fill
    } else {
        ui.visuals().text_edit_bg_color()
    };
    ui.painter()
        .rect_filled(field_rect, corner_radius, field_fill);
    let border_shape_index = ui.painter().add(egui::Shape::Noop);

    // Step 2: Draw the swatch, the part a click opens the picker from.
    let swatch_side = (field_height - 2.0 * color_field_metrics.inset).max(0.0);
    let swatch_rect = egui::Rect::from_min_size(
        egui::pos2(
            field_rect.left() + color_field_metrics.inset,
            field_rect.center().y - swatch_side / 2.0,
        ),
        egui::vec2(swatch_side, swatch_side),
    );
    record_element(
        ElementRole::Button,
        Some("colour swatch"),
        swatch_rect,
        caller,
        HelperOrigin::new("draw_color_field", file!(), line!()),
    );
    let swatch_response = crate::tooltip::on_hover_text(
        ui.interact(swatch_rect, field_id.with("swatch"), egui::Sense::click()),
        "Click to pick the colour",
    );
    let alpha_channel = if channel_count >= 4 { channels[3] } else { 1.0 };
    let swatch_color = egui::Color32::from(egui::Rgba::from_rgba_unmultiplied(
        channels[0],
        channels[1],
        channels[2],
        alpha_channel,
    ));
    // A translucent colour is shown over egui's checkers, because the checkers
    // have no rounded form. An opaque colour gets the rounded swatch.
    if swatch_color.is_opaque() {
        ui.painter().rect_filled(
            swatch_rect,
            egui::CornerRadius::same(color_field_metrics.swatch_corner_radius),
            swatch_color,
        );
    } else {
        egui::widgets::color_picker::show_color_at(ui.painter(), swatch_color, swatch_rect);
    }
    // A faint ring inside the swatch keeps a colour close to the field's own
    // fill visible. A strong ring outside the swatch is drawn while its picker
    // is open, and the hover border while the pointer is over it.
    let swatch_corner_radius = egui::CornerRadius::same(color_field_metrics.swatch_corner_radius);
    ui.painter().rect_stroke(
        swatch_rect,
        swatch_corner_radius,
        egui::Stroke::new(1.0, crate::style::swatch_ring()),
        egui::StrokeKind::Inside,
    );
    let picker_id = field_id.with("picker");
    let outer_ring = if egui::Popup::is_id_open(ui.ctx(), picker_id) {
        egui::Stroke::new(1.0, crate::style::text_strong())
    } else if swatch_response.hovered() {
        ui.visuals().widgets.hovered.bg_stroke
    } else {
        egui::Stroke::NONE
    };
    ui.painter().rect_stroke(
        swatch_rect,
        swatch_corner_radius,
        outer_ring,
        egui::StrokeKind::Outside,
    );

    // Step 3: Show the picker while its popup is open.
    let kept_hue_id = picker_id.with("hsva");
    let alpha_mode = if channel_count >= 4 {
        egui::widgets::color_picker::Alpha::OnlyBlend
    } else {
        egui::widgets::color_picker::Alpha::Opaque
    };
    let picker = egui::Popup::menu(&swatch_response)
        .id(picker_id)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.spacing_mut().slider_width = color_field_metrics.picker_slider_width;
            // Keep the picker's colour while it is open, because a grey has no
            // hue: rebuilt from the channels every frame, the hue slider would
            // jump to red whenever the saturation reaches zero. A kept colour
            // that the channels no longer match (an undo) is rebuilt instead.
            let current_color = egui::Rgba::from_rgba_unmultiplied(
                channels[0],
                channels[1],
                channels[2],
                alpha_channel,
            );
            let mut picked_color = ui
                .data(|memory_data| memory_data.get_temp::<egui::ecolor::Hsva>(kept_hue_id))
                .filter(|kept_color| {
                    kept_color
                        .to_rgba_unmultiplied()
                        .iter()
                        .zip(channels.iter())
                        .take(channel_count)
                        .all(|(kept_channel, channel)| {
                            (kept_channel - channel).abs() < COLOR_PICKER_MATCH_TOLERANCE
                        })
                })
                .unwrap_or_else(|| egui::ecolor::Hsva::from(current_color));
            if egui::widgets::color_picker::color_picker_hsva_2d(ui, &mut picked_color, alpha_mode)
            {
                let picked_channels = picked_color.to_rgba_unmultiplied();
                channels[..channel_count].copy_from_slice(&picked_channels[..channel_count]);
                is_changed = true;
            }
            ui.data_mut(|memory_data| memory_data.insert_temp(kept_hue_id, picked_color));
        });
    let picker_rect = picker.as_ref().map(|picker| picker.response.rect);
    if picker.is_none() {
        ui.data_mut(|memory_data| memory_data.remove::<egui::ecolor::Hsva>(kept_hue_id));
    }

    // Step 4: Draw the hex code as a frameless text field beside the swatch.
    // While it has focus, the person's draft is kept, so a code the next frame
    // formats from the channels does not overwrite what they are typing.
    let hex_id = field_id.with("hex");
    let draft_id = hex_id.with("draft");
    let shown_color_hex = format_color_hex(channels, channel_count);
    let is_editing = ui.memory(|memory| memory.has_focus(hex_id));
    let mut hex_text = if is_editing {
        ui.data(|memory_data| memory_data.get_temp::<String>(draft_id))
            .unwrap_or_else(|| shown_color_hex.clone())
    } else {
        shown_color_hex.clone()
    };
    let text_rect = egui::Rect::from_min_max(
        egui::pos2(
            swatch_rect.right() + color_field_metrics.text_gap,
            field_rect.top(),
        ),
        egui::pos2(
            field_rect.right() - color_field_metrics.inset,
            field_rect.bottom(),
        ),
    );
    let hex_response = ui.put(
        text_rect,
        egui::TextEdit::singleline(&mut hex_text)
            .id(hex_id)
            .frame(egui::Frame::NONE)
            .desired_width(text_rect.width())
            .vertical_align(egui::Align::Center),
    );
    record_element(
        ElementRole::TextField,
        Some(&shown_color_hex),
        hex_response.rect,
        caller,
        HelperOrigin::new("draw_color_field", file!(), line!()),
    );
    if hex_response.has_focus() {
        ui.data_mut(|memory_data| memory_data.insert_temp(draft_id, hex_text.clone()));
    }

    // Step 5: Apply the code when the field gives up focus, unless Escape
    // gave it up.
    if hex_response.lost_focus() {
        ui.data_mut(|memory_data| memory_data.remove::<String>(draft_id));
        let is_cancelled = ui.input(|input| input.key_pressed(egui::Key::Escape));
        if !is_cancelled {
            if let Some(parsed_channels) = parse_color_hex(&hex_text, channels, channel_count) {
                *channels = parsed_channels;
                is_changed = true;
            }
        }
    }

    // Step 6: Paint the border in the state the field is in, the way a text
    // field picks it: the focused border while the hex code is typed in, the
    // open state's while the picker shows, the hovered state's under the
    // pointer and the resting state's otherwise.
    let widget_visuals = &ui.visuals().widgets;
    let border_stroke = if hex_response.has_focus() {
        crate::style::build_field_focus_stroke()
    } else if picker_rect.is_some() {
        widget_visuals.open.bg_stroke
    } else if ui.rect_contains_pointer(field_rect) {
        widget_visuals.hovered.bg_stroke
    } else {
        widget_visuals.inactive.bg_stroke
    };
    ui.painter().set(
        border_shape_index,
        egui::epaint::RectShape::stroke(
            field_rect,
            corner_radius,
            border_stroke,
            egui::StrokeKind::Inside,
        ),
    );
    ColorFieldResponse {
        is_changed,
        picker_rect,
    }
}

/// Formats linear colour channels as the hex code a colour field shows:
/// `RRGGBB` for three channels, `RRGGBBAA` for four.
///
/// The channels are stored linear and a hex code is read as sRGB, so each
/// colour channel is gamma-encoded first; alpha is linear in both and is only
/// scaled. A channel outside 0 to 1 (an HDR colour) is clamped in the code.
pub fn format_color_hex(channels: &[f32; 4], channel_count: usize) -> String {
    let red = egui::ecolor::gamma_u8_from_linear_f32(channels[0]);
    let green = egui::ecolor::gamma_u8_from_linear_f32(channels[1]);
    let blue = egui::ecolor::gamma_u8_from_linear_f32(channels[2]);
    if channel_count >= 4 {
        let alpha = egui::ecolor::linear_u8_from_linear_f32(channels[3]);
        format!("{red:02X}{green:02X}{blue:02X}{alpha:02X}")
    } else {
        format!("{red:02X}{green:02X}{blue:02X}")
    }
}

/// Reads six or eight hex digits, of either case, into linear colour channels
/// over `base_channels`.
///
/// Six digits replace the colour channels and keep `base_channels`' alpha;
/// eight replace the alpha too. Returns `None` for any other length or a
/// character that is not a hex digit.
pub(crate) fn read_color_hex_digits(digits: &str, base_channels: &[f32; 4]) -> Option<[f32; 4]> {
    if !matches!(digits.len(), 6 | 8) || !digits.chars().all(|digit| digit.is_ascii_hexdigit()) {
        return None;
    }
    let parse_byte_at =
        |position: usize| u8::from_str_radix(&digits[position..position + 2], 16).ok();
    let mut channels = *base_channels;
    channels[0] = egui::ecolor::linear_f32_from_gamma_u8(parse_byte_at(0)?);
    channels[1] = egui::ecolor::linear_f32_from_gamma_u8(parse_byte_at(2)?);
    channels[2] = egui::ecolor::linear_f32_from_gamma_u8(parse_byte_at(4)?);
    if digits.len() == 8 {
        channels[3] = f32::from(parse_byte_at(6)?) / 255.0;
    }
    Some(channels)
}

/// Parses a typed hex code into the linear channels it stands for.
///
/// The code may start with `#` and may use either case. It holds six digits,
/// or eight when the field has alpha; six digits keep the current alpha.
/// Returns `None` when the code names the colour already shown (so focusing
/// the field and leaving it writes nothing), or when it cannot be read.
pub fn parse_color_hex(
    typed_text: &str,
    current_channels: &[f32; 4],
    channel_count: usize,
) -> Option<[f32; 4]> {
    let typed_code = typed_text
        .trim()
        .trim_start_matches('#')
        .to_ascii_uppercase();
    let shown_color_hex = format_color_hex(current_channels, channel_count);
    let names_shown_color = typed_code == shown_color_hex
        || (typed_code.len() == 6 && shown_color_hex.starts_with(&typed_code));
    let has_valid_length = typed_code.len() == 6 || (typed_code.len() == 8 && channel_count >= 4);
    if names_shown_color || !has_valid_length {
        return None;
    }
    read_color_hex_digits(&typed_code, current_channels)
}

/// Draws a value its panel keeps as text with the control `value_kind` asks
/// for and returns the edit the row asks for.
///
/// `stored_text` is the value as the panel last read it. While a drag runs,
/// and for up to [`PENDING_VALUE_SECONDS`] after an edit commits, the control
/// shows the edited text instead, so the value does not jump back while the
/// write is on its way. The edited text is dropped as soon as the stored text
/// changes. A dragged continuous control reports a [`StoredValueEdit::Preview`]
/// on every frame it is held (including frames with no pointer movement) and
/// one [`StoredValueEdit::Write`] on release, so a panel can preview live and
/// write once per drag. `field_id` names the value, so its pending text is its
/// own.
#[track_caller]
pub fn draw_stored_value(
    ui: &mut Ui,
    field_id: egui::Id,
    value_kind: &ValueKind,
    stored_text: &str,
) -> Option<StoredValueEdit> {
    // Step 1: Pick the text to show: the pending edit while it is fresh and
    // the stored text has not moved, the stored text otherwise.
    let pending_id = field_id.with("pending");
    let now = ui.input(|input| input.time);
    let pending_value = ui
        .data(|memory_data| memory_data.get_temp::<PendingValue>(pending_id))
        .filter(|pending| {
            let is_fresh = pending
                .committed_at
                .is_none_or(|committed_at| now - committed_at < PENDING_VALUE_SECONDS);
            is_fresh && pending.stored_text == stored_text && pending.shown_text != stored_text
        });
    if pending_value.is_none() {
        ui.data_mut(|memory_data| memory_data.remove::<PendingValue>(pending_id));
    }
    let shown_text = pending_value
        .as_ref()
        .map_or(stored_text, |pending| pending.shown_text.as_str())
        .to_string();

    // Step 2: Draw the control and turn its edit into text.
    let (edited_text, edit_phase) = match value_kind {
        ValueKind::Bool => {
            let mut is_checked = shown_text.trim().eq_ignore_ascii_case("true");
            let checkbox_phase = draw_bool_field(ui, &mut is_checked);
            (is_checked.to_string(), checkbox_phase)
        }
        ValueKind::Number(shape) => match shown_text.trim().parse::<f64>() {
            Ok(mut number) => {
                let phase = draw_number_field(ui, &mut number, shape);
                (shape.format(number), phase)
            }
            // Blank or unreadable text stays typeable rather than turning into
            // a zero nobody wrote.
            Err(_) => {
                let mut typed_number_text = shown_text.clone();
                let typed_phase =
                    draw_text_field(ui, field_id.with("text"), &mut typed_number_text, None);
                (typed_number_text, typed_phase)
            }
        },
        ValueKind::Text => {
            let mut typed_text = shown_text.clone();
            let text_phase = draw_text_field(ui, field_id.with("text"), &mut typed_text, None);
            (typed_text, text_phase)
        }
        ValueKind::Choice(option_labels) => {
            let trimmed_text = shown_text.trim();
            let selected_index = option_labels
                .iter()
                .position(|label| label.eq_ignore_ascii_case(trimmed_text));
            let picked_index = draw_choice_field(
                ui,
                field_id.with("choice"),
                trimmed_text,
                option_labels,
                selected_index,
            );
            match picked_index {
                Some(index) => (
                    option_labels[index].to_string(),
                    Some(FieldEditPhase::Committed),
                ),
                None => (shown_text.clone(), None),
            }
        }
    };

    // Step 3: Keep the edit on screen, and hand the panel what the control
    // asks for this frame.
    let Some(reported_phase) = edit_phase else {
        // A held drag with no pointer movement this frame still previews the
        // value it is holding.
        let held_drag = pending_value.filter(|pending| pending.committed_at.is_none())?;
        return Some(StoredValueEdit::Preview(held_drag.shown_text));
    };
    let committed_at = (reported_phase == FieldEditPhase::Committed).then_some(now);
    let starting_stored_text =
        pending_value.map_or_else(|| stored_text.to_string(), |pending| pending.stored_text);
    ui.data_mut(|memory_data| {
        memory_data.insert_temp(
            pending_id,
            PendingValue {
                shown_text: edited_text.clone(),
                stored_text: starting_stored_text,
                committed_at,
            },
        );
    });
    match reported_phase {
        FieldEditPhase::Interactive => Some(StoredValueEdit::Preview(edited_text)),
        FieldEditPhase::Committed => {
            (edited_text != stored_text).then_some(StoredValueEdit::Write(edited_text))
        }
    }
}

/// Draws a stored value's control with a reset button at the right end of the
/// column, and returns what the row asks its panel to do.
///
/// The reset button removes the value so its default applies again; it is
/// drawn disabled when `is_resettable` is false (nothing is stored), so every
/// row's control keeps the same width. `reset_tooltip` says what a reset does.
/// `tag` stands between the control and the button, such as `Restart` on a
/// value read only at the start, and is left out of a column too narrow for it
/// and the control.
///
/// The button is the shared [`IconButton`] with the reset arc icon, a square of
/// `editor.icon_button.size`, so every row keeps the same control width and
/// right edge.
#[track_caller]
pub fn draw_stored_value_row(
    ui: &mut Ui,
    field_id: egui::Id,
    value_kind: &ValueKind,
    stored_text: &str,
    is_resettable: bool,
    reset_tooltip: &str,
    tag: Option<Tag<'_>>,
) -> Option<StoredValueEdit> {
    let caller = Location::caller();
    let editor_tokens = crate::style::editor_tokens();
    let row_height = editor_tokens.field.height;
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        let reset_response = ui.add_enabled(
            is_resettable,
            IconButton::new(Icon::ArrowArcLeft, "")
                .icon_size(editor_tokens.icons.field)
                .fixed_size(egui::Vec2::splat(editor_tokens.icon_button.size)),
        );
        record_element(
            ElementRole::IconButton,
            Some("reset"),
            reset_response.rect,
            caller,
            HelperOrigin::new("draw_stored_value_row", file!(), line!()),
        );
        let is_reset = crate::tooltip::on_hover_text(reset_response, reset_tooltip).clicked();
        // The least a control needs is a checkbox, which is as wide as the row
        // is tall.
        let room_for_tag = ui.available_width() - ui.spacing().item_spacing.x - row_height;
        if let Some(tag) = tag.filter(|tag| tag.measure_size(ui).x <= room_for_tag) {
            add_tag(ui, tag);
        }
        let row_edit = ui
            .allocate_ui_with_layout(
                egui::vec2(ui.available_width(), row_height),
                Layout::left_to_right(Align::Center),
                |ui| draw_stored_value(ui, field_id, value_kind, stored_text),
            )
            .inner;
        if is_reset {
            ui.data_mut(|memory_data| memory_data.remove::<PendingValue>(field_id.with("pending")));
            return Some(StoredValueEdit::Reset);
        }
        row_edit
    })
    .inner
}

// The parameters are the ones `draw_stored_value_row` takes plus the preview
// state; a struct grouping them would only rename the same list.
/// Draws a stored value's row in the fixed preview `preview_state`, for the
/// widgets gallery: the row's control keeps its look fixed whatever the
/// pointer does.
#[allow(clippy::too_many_arguments)]
#[track_caller]
pub fn draw_stored_value_row_in_state(
    ui: &mut Ui,
    field_id: egui::Id,
    value_kind: &ValueKind,
    stored_text: &str,
    is_resettable: bool,
    reset_tooltip: &str,
    tag: Option<Tag<'_>>,
    preview_state: PreviewState,
) -> Option<StoredValueEdit> {
    draw_in_preview_state(preview_state, || {
        draw_stored_value_row(
            ui,
            field_id,
            value_kind,
            stored_text,
            is_resettable,
            reset_tooltip,
            tag,
        )
    })
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_debugger::{begin_pass, end_pass, EditorUiDebugger};
    use egui::{pos2, Context, RawInput, Rect, Vec2};

    /// The width of the column the tests below draw in, in points.
    const COLUMN_WIDTH: f32 = 160.0;

    /// Draws `add_contents` in a column [`COLUMN_WIDTH`] wide for one frame and
    /// returns the column's rectangle.
    fn draw_column_pass(egui_context: &Context, add_contents: &mut dyn FnMut(&mut Ui)) -> Rect {
        let mut column_rect = Rect::NOTHING;
        let mut frame_output = egui_context.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(400.0, 200.0))),
                ..RawInput::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    column_rect = ui
                        .allocate_ui_with_layout(
                            egui::vec2(COLUMN_WIDTH, 26.0),
                            Layout::left_to_right(Align::Center),
                            |ui| add_contents(ui),
                        )
                        .response
                        .rect;
                });
            },
        );
        frame_output.textures_delta.clear();
        column_rect
    }

    /// A whole-number shape writes no fraction, and a fractional one keeps at
    /// most its digits.
    #[test]
    fn a_number_formats_as_its_shape_asks() {
        assert_eq!(NumberShape::WHOLE.format(20.4), "20");
        assert_eq!(NumberShape::FRACTIONAL.format(0.07), "0.07");
        assert_eq!(NumberShape::FRACTIONAL.format(1.0), "1");
        assert_eq!(
            NumberShape::FRACTIONAL.with_max_decimals(2).format(0.12345),
            "0.12"
        );
    }

    /// A shape's bounds keep a value inside them, and a slider's bounds are put
    /// in ascending order.
    #[test]
    fn a_shape_keeps_values_inside_its_bounds() {
        let lower_bounded_shape = NumberShape::FRACTIONAL.with_bounds(Some(0.0), None);
        assert_eq!(lower_bounded_shape.clamp(-2.0), 0.0);
        assert_eq!(lower_bounded_shape.clamp(7.0), 7.0);
        let slider_shape = NumberShape::FRACTIONAL.with_slider(2.5, 0.5);
        assert_eq!(
            (slider_shape.minimum, slider_shape.maximum),
            (Some(0.5), Some(2.5))
        );
        assert!(slider_shape.is_slider);
        assert_eq!(slider_shape.clamp(9.0), 2.5);
    }

    /// A stretched drag value takes the whole width it is given rather than
    /// sitting centred in it at its natural size.
    #[test]
    fn a_number_field_fills_its_column() {
        let egui_context = Context::default();
        let mut number = 0.25f64;
        let mut field_rect = Rect::NOTHING;
        draw_column_pass(&egui_context, &mut |ui| {
            let field_left = ui.cursor().left();
            draw_number_field(ui, &mut number, &NumberShape::FRACTIONAL);
            field_rect =
                Rect::from_min_max(pos2(field_left, 0.0), pos2(ui.min_rect().right(), 1.0));
        });
        assert!(
            field_rect.width() >= COLUMN_WIDTH - 1.0,
            "the field is {} wide in a {COLUMN_WIDTH}-point column",
            field_rect.width()
        );
    }

    /// A dragged stored number previews its value on every held frame and
    /// writes once on release.
    #[test]
    fn a_dragged_stored_number_previews_and_writes_once_on_release() {
        let bounded_shape = NumberShape::FRACTIONAL
            .with_bounds(Some(0.0), Some(10.0))
            .with_max_decimals(2);
        assert_drag_writes_on_release(&ValueKind::Number(bounded_shape));
        assert_drag_writes_on_release(&ValueKind::Number(bounded_shape.with_slider(0.0, 10.0)));
    }

    /// Drags the stored value `5` drawn as `kind`, and checks that the drag
    /// only previews and that the release writes the dragged value once.
    fn assert_drag_writes_on_release(kind: &ValueKind) {
        let egui_context = Context::default();
        crate::style::apply_current_theme(&egui_context);
        let row_id = egui::Id::new("value_field_preview_test");
        let stored_text = "5";
        let draw_frame = |events: Vec<egui::Event>| -> (Option<StoredValueEdit>, Rect) {
            let mut edit = None;
            let mut frame_column_rect = Rect::NOTHING;
            let mut frame_output = egui_context.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(400.0, 200.0))),
                    events,
                    ..RawInput::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        let allocated = ui.allocate_ui_with_layout(
                            egui::vec2(COLUMN_WIDTH, 26.0),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                edit = draw_stored_value_row(
                                    ui,
                                    row_id,
                                    kind,
                                    stored_text,
                                    true,
                                    "reset",
                                    None,
                                );
                            },
                        );
                        frame_column_rect = allocated.response.rect;
                    });
                },
            );
            frame_output.textures_delta.clear();
            (edit, frame_column_rect)
        };
        let (first_edit, column_rect) = draw_frame(Vec::new());
        assert_eq!(first_edit, None);
        let press_position = pos2(
            column_rect.left() + COLUMN_WIDTH * 0.3,
            column_rect.center().y,
        );
        let moved_position = press_position + Vec2::new(40.0, 0.0);
        let (press_edit, _) = draw_frame(vec![
            egui::Event::PointerMoved(press_position),
            egui::Event::PointerButton {
                pos: press_position,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            },
        ]);
        assert!(
            matches!(press_edit, None | Some(StoredValueEdit::Preview(_))),
            "a press reports nothing written: {press_edit:?}"
        );
        let (drag_edit, _) = draw_frame(vec![egui::Event::PointerMoved(moved_position)]);
        let Some(StoredValueEdit::Preview(preview_text)) = drag_edit else {
            panic!("dragging should preview the value, got {drag_edit:?}");
        };
        assert_ne!(preview_text, stored_text);
        let (held_edit, _) = draw_frame(Vec::new());
        assert!(
            matches!(held_edit, Some(StoredValueEdit::Preview(_))),
            "a held drag keeps previewing: {held_edit:?}"
        );
        let (release_edit, _) = draw_frame(vec![egui::Event::PointerButton {
            pos: moved_position,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::default(),
        }]);
        assert!(
            matches!(release_edit, Some(StoredValueEdit::Write(_))),
            "releasing writes once: {release_edit:?}"
        );
        let (after_edit, _) = draw_frame(Vec::new());
        assert_eq!(after_edit, None, "the drag ended");
    }

    /// A stored value nobody touches reports nothing to write, whatever its
    /// kind, including a number whose text is blank.
    #[test]
    fn an_untouched_stored_value_writes_nothing() {
        let egui_context = Context::default();
        crate::style::apply_current_theme(&egui_context);
        let rows: [(ValueKind, &str); 5] = [
            (ValueKind::Bool, "true"),
            (ValueKind::Number(NumberShape::FRACTIONAL), "0.07"),
            (ValueKind::Number(NumberShape::WHOLE), ""),
            (ValueKind::Text, "code"),
            (ValueKind::Choice(&["blender", "unity"]), "unity"),
        ];
        for (row_index, (kind, stored_text)) in rows.iter().enumerate() {
            let mut edit = None;
            draw_column_pass(&egui_context, &mut |ui| {
                edit = draw_stored_value_row(
                    ui,
                    egui::Id::new(("value_field_test", row_index)),
                    kind,
                    stored_text,
                    true,
                    "reset",
                    None,
                );
            });
            assert_eq!(edit, None, "{kind:?} with {stored_text:?}");
        }
    }

    /// The reset button is a square of the icon button's size, centred on the
    /// field beside it, and the UI debugger records it as `reset`.
    #[test]
    fn the_reset_button_is_a_square_centred_on_its_field() {
        let egui_context = Context::default();
        crate::style::apply_current_theme(&egui_context);
        let mut debugger = EditorUiDebugger::default();
        debugger.set_enabled(true);
        begin_pass(&debugger);
        draw_column_pass(&egui_context, &mut |ui| {
            let edit = draw_stored_value_row(
                ui,
                egui::Id::new("value_field_test_reset_size"),
                &ValueKind::Text,
                "code",
                true,
                "remove the value",
                None,
            );
            assert_eq!(edit, None, "an untouched row reported an edit");
        });
        end_pass(&mut debugger);
        let reset_element = debugger
            .elements
            .iter()
            .find(|recorded_element| recorded_element.label.as_deref() == Some("reset"))
            .expect("the reset button is recorded under its label");
        assert_eq!(reset_element.role, ElementRole::IconButton);
        let field_element = debugger
            .elements
            .iter()
            .find(|recorded_element| recorded_element.role == ElementRole::TextField)
            .expect("the field is recorded");
        let button_side = crate::style::editor_tokens().icon_button.size;
        assert_eq!(reset_element.rect.size(), Vec2::splat(button_side));
        let height_difference = reset_element.rect.center().y - field_element.rect.center().y;
        assert!(
            height_difference.abs() <= 0.5,
            "the reset button sits {height_difference} off its field's middle"
        );
    }

    /// A tag never covers the control: it shows in a column with room for both
    /// and is left out of a narrower one.
    #[test]
    fn a_tag_is_left_out_of_a_column_too_narrow_for_it() {
        let egui_context = Context::default();
        crate::style::apply_current_theme(&egui_context);
        for (row_width, is_tag_expected) in [(COLUMN_WIDTH, true), (COLUMN_WIDTH * 0.5, false)] {
            let mut debugger = EditorUiDebugger::default();
            debugger.set_enabled(true);
            begin_pass(&debugger);
            draw_column_pass(&egui_context, &mut |ui| {
                ui.set_max_width(row_width);
                draw_stored_value_row(
                    ui,
                    egui::Id::new(("value_field_test_tag", is_tag_expected)),
                    &ValueKind::Bool,
                    "true",
                    true,
                    "remove the value",
                    Some(Tag::new("Restart")),
                );
            });
            end_pass(&mut debugger);
            let is_tag_drawn = debugger
                .elements
                .iter()
                .any(|recorded_element| recorded_element.role == ElementRole::Tag);
            assert_eq!(is_tag_drawn, is_tag_expected, "in {row_width} points");
        }
    }

    /// A click on the reset button reports a reset while a value is stored, and
    /// a reset button with nothing stored is disabled and takes no click.
    #[test]
    fn the_reset_button_resets_only_while_a_value_is_stored() {
        let egui_context = Context::default();
        crate::style::apply_current_theme(&egui_context);
        for is_resettable in [true, false] {
            let row_id = egui::Id::new(("value_field_test_reset_click", is_resettable));
            let mut debugger = EditorUiDebugger::default();
            debugger.set_enabled(true);
            begin_pass(&debugger);
            draw_column_pass(&egui_context, &mut |ui| {
                draw_stored_value_row(
                    ui,
                    row_id,
                    &ValueKind::Text,
                    "code",
                    is_resettable,
                    "remove the value",
                    None,
                );
            });
            end_pass(&mut debugger);
            let reset_rect = debugger
                .elements
                .iter()
                .find(|recorded_element| recorded_element.label.as_deref() == Some("reset"))
                .expect("the reset button is recorded under its label")
                .rect;
            let click_position = reset_rect.center();
            let mut edit = None;
            let mut frame_output = egui_context.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(400.0, 200.0))),
                    events: vec![
                        egui::Event::PointerMoved(click_position),
                        egui::Event::PointerButton {
                            pos: click_position,
                            button: egui::PointerButton::Primary,
                            pressed: true,
                            modifiers: egui::Modifiers::default(),
                        },
                        egui::Event::PointerButton {
                            pos: click_position,
                            button: egui::PointerButton::Primary,
                            pressed: false,
                            modifiers: egui::Modifiers::default(),
                        },
                    ],
                    ..RawInput::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        ui.allocate_ui_with_layout(
                            egui::vec2(COLUMN_WIDTH, 26.0),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                edit = draw_stored_value_row(
                                    ui,
                                    row_id,
                                    &ValueKind::Text,
                                    "code",
                                    is_resettable,
                                    "remove the value",
                                    None,
                                );
                            },
                        );
                    });
                },
            );
            frame_output.textures_delta.clear();
            if is_resettable {
                assert_eq!(edit, Some(StoredValueEdit::Reset));
            } else {
                assert_eq!(edit, None, "a disabled reset button took the click");
            }
        }
    }

    /// A colour's hex code is the sRGB form of its linear channels, with alpha
    /// only when the field has a fourth channel.
    #[test]
    fn a_colour_formats_as_its_srgb_hex_code() {
        assert_eq!(format_color_hex(&[1.0, 1.0, 1.0, 1.0], 3), "FFFFFF");
        assert_eq!(format_color_hex(&[1.0, 0.0, 0.0, 1.0], 3), "FF0000");
        // Linear 0.5 is sRGB 188, which is why a mid grey reads as BC.
        assert_eq!(format_color_hex(&[0.5, 0.5, 0.5, 1.0], 3), "BCBCBC");
        assert_eq!(format_color_hex(&[1.0, 1.0, 1.0, 0.5], 4), "FFFFFF80");
        assert_eq!(
            format_color_hex(&[4.0, -1.0, 0.0, 1.0], 3),
            "FF0000",
            "an HDR channel is clamped in the code"
        );
    }

    /// A typed code becomes linear channels; a code that names the colour
    /// already shown, or one the field cannot read, changes nothing.
    #[test]
    fn a_typed_hex_code_parses_into_linear_channels() {
        let white = [1.0, 1.0, 1.0, 1.0];
        assert_eq!(
            parse_color_hex(" #ff0000 ", &white, 3),
            Some([1.0, 0.0, 0.0, 1.0])
        );
        assert_eq!(
            parse_color_hex("FFFFFF", &white, 3),
            None,
            "the shown colour"
        );
        assert_eq!(parse_color_hex("#fffff", &white, 3), None, "five digits");
        assert_eq!(parse_color_hex("GG0000", &white, 3), None, "not hex");
        assert_eq!(
            parse_color_hex("FF000080", &white, 3),
            None,
            "eight digits on a field without alpha"
        );

        let translucent = [1.0, 1.0, 1.0, 0.25];
        let kept_alpha = parse_color_hex("000000", &translucent, 4).expect("six digits parse");
        assert_eq!(
            kept_alpha,
            [0.0, 0.0, 0.0, 0.25],
            "six digits keep the alpha"
        );
        let typed_alpha = parse_color_hex("00000080", &translucent, 4).expect("eight digits parse");
        assert!((typed_alpha[3] - 128.0 / 255.0).abs() < 1.0e-6);
    }

    /// The colour field fills the column at a value field's height, changes
    /// nothing when nobody touches it, and opens no popup on its own.
    #[test]
    fn a_colour_field_fills_its_column_and_edits_nothing_by_itself() {
        let egui_context = Context::default();
        let mut channels = [1.0f32, 1.0, 1.0, 1.0];
        let mut response = ColorFieldResponse {
            is_changed: true,
            picker_rect: None,
        };
        let column_rect = draw_column_pass(&egui_context, &mut |ui| {
            response = draw_color_field(
                ui,
                egui::Id::new("value_field_test_color"),
                &mut channels,
                3,
            );
        });
        assert!(!response.is_changed, "an untouched field reports no change");
        assert_eq!(channels, [1.0, 1.0, 1.0, 1.0]);
        assert!(response.picker_rect.is_none(), "the picker starts closed");
        assert!(
            (column_rect.width() - COLUMN_WIDTH).abs() <= 1.0,
            "the field is {} wide in a {COLUMN_WIDTH} column",
            column_rect.width()
        );
    }

    /// The check box's preview states pick the box's looks: `On` ticks a box
    /// whose value is false and records it as ticked.
    #[test]
    fn an_on_preview_ticks_the_check_box() {
        let egui_context = Context::default();
        crate::style::apply_current_theme(&egui_context);
        let mut debugger = EditorUiDebugger::default();
        debugger.set_enabled(true);
        let mut is_checked = false;
        begin_pass(&debugger);
        let mut frame_output = egui_context.run_ui(RawInput::default(), |ui| {
            draw_bool_field_in_state(ui, &mut is_checked, PreviewState::On);
        });
        frame_output.textures_delta.clear();
        end_pass(&mut debugger);
        assert!(!is_checked, "a preview cell writes nothing back");
        assert_eq!(
            debugger.elements[0].label.as_deref(),
            Some("true"),
            "the On preview did not tick the box"
        );
    }

    /// The number stands at the field's left padding, also in a layout that
    /// centres its widgets.
    #[test]
    fn a_stretched_drag_value_shows_its_number_at_the_left() {
        let egui_context = Context::default();
        crate::style::apply_current_theme(&egui_context);
        let mut number = 1.5f64;
        let mut field_rect = Rect::NOTHING;
        let mut frame_output = egui_context.run_ui(RawInput::default(), |ui| {
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                field_rect = add_stretched_drag_value(ui, egui::DragValue::new(&mut number)).rect;
            });
        });
        frame_output.textures_delta.clear();
        let text_left = frame_output
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) => Some(text.pos.x),
                _ => None,
            })
            .expect("the field drew its number");
        assert!(
            text_left - field_rect.left() < 12.0,
            "the number starts at {text_left} in {field_rect:?}"
        );
    }
}
