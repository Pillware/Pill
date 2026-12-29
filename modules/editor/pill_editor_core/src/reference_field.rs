//! The reference field every panel picks an asset, an entity or one of a
//! settings document's references with.
//!
//! # Responsibilities
//!
//! - [`draw_reference_field`]: one reference row - the reference's icon and
//!   name, the buttons beside it and, while it is open, its dropdown - and the
//!   [`ReferenceAction`] it asked for.
//! - [`draw_reference_dropdown`]: the dropdown alone, for a row that draws its
//!   own buttons (the import settings' list entries and append row).
//! - [`ReferenceField`], [`ReferenceValue`] and [`ReferenceCandidate`]: what a
//!   caller supplies - the value the row shows, the rows the dropdown offers,
//!   and the caller's own side button and drop handling.
//! - [`ReferencePickerState`]: which field's dropdown is open and its search
//!   text.
//!
//! # Design
//!
//! The control owns the layout, the dropdown, the search box and the buttons;
//! the caller owns what they mean - the candidates' values, the edit a pick
//! queues and the log it writes. One control therefore gives the Inspector's
//! asset field, its entity field and the import settings' reference picker one
//! look and one behaviour.
//!
//! The dropdown floats under the field through [`crate::popup::draw_floating_popup`]
//! and closes on a press outside it. A pick or a clear closes it too; a focus
//! leaves it open on a single click, so looking a reference up does not throw
//! the edit away, and closes it on a double click.
//!
//! The picker state lives in the caller's session (a world resource), never in
//! egui's memory: the shell clears egui's data map on the first frame of every
//! generation, so a value kept there would be forgotten by a shell reload.

// Current crate
use egui::{Response, Sense, Ui, Vec2};

use crate::boundary::ShellRect;
use crate::icons::{self, Icon};
use crate::popup::draw_floating_popup;
use crate::style;
use crate::tooltip;
use crate::ui_debugger::{record_element, ElementRole, HelperOrigin};

// =============================================================================
// Constants
// =============================================================================

/// The heading a candidate carries when its owner is the engine rather than
/// the project: a module's own resource or a store asset built in code.
pub const ENGINE_GROUP: &str = "Engine";

/// The hover text of the clear button.
const CLEAR_TOOLTIP: &str = "Clear the reference";

/// The label the editor UI debugger records the clear button with.
const CLEAR_LABEL: &str = "clear";

/// The hover text of a focus button.
const FOCUS_TOOLTIP: &str = "Show this asset in the panel that lists it";

/// The label the editor UI debugger records a focus button with.
const FOCUS_LABEL: &str = "focus";

// =============================================================================
// Types
// =============================================================================

/// The value a reference field's row shows.
pub struct ReferenceValue<'a> {
    /// The reference's name, drawn after its icon.
    pub text: &'a str,
    /// The icon before the name.
    pub icon: Icon,
    /// Whether the name is muted: an unset, missing or unknown reference.
    pub is_muted: bool,
    /// Whether the reference holds a value, so the clear button is enabled.
    pub is_set: bool,
    /// Whether the reference can be cleared at all: false draws no clear
    /// button, because the reference leaves through its row's own control.
    pub is_clearable: bool,
    /// The height of the row and its buttons, in points.
    pub row_height: f32,
    /// The key the field's focus button reveals: the key of the asset the
    /// listing holds, or the label of the live entity. `None` draws the button
    /// disabled, and no button at all while the reference is unset or cannot
    /// be cleared away.
    pub focus: Option<String>,
}

/// One row a reference field's dropdown offers.
pub struct ReferenceCandidate<T> {
    /// The value picking the row reports.
    pub picked_value: T,
    /// The name the row shows.
    pub name: String,
    /// The icon before the name.
    pub icon: Icon,
    /// The section the row belongs to, when its owner is not the project:
    /// [`ENGINE_GROUP`] for a module's resource or a store asset built in code.
    pub group: Option<&'static str>,
    /// The key the row's focus button reveals; `None` draws no focus button.
    pub focus: Option<String>,
    /// Whether the row is the field's current value.
    pub is_current: bool,
    /// Whether the row can be picked: an unpickable row is dimmed, takes no
    /// click and shows its `note` on hover.
    pub is_pickable: bool,
    /// The hover text that explains the row, when it has one.
    pub note: Option<String>,
}

/// What a reference field or its open dropdown asked for this frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReferenceAction<T> {
    /// Point the reference at the picked value.
    Pick(T),
    /// Clear the reference, so it holds none.
    Clear,
    /// Reveal the owner of this key in the panel that lists it.
    Focus(String),
}

/// The open reference dropdown and its search text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReferencePickerState {
    /// The key of the field whose dropdown is open, if one is.
    pub open_key: Option<String>,
    /// The text the open dropdown filters its rows by.
    pub search: String,
}

/// Draws a caller's own button between a reference field's name button and the
/// buttons the field owns: the entity row's scene-pick button.
pub type ReferenceSideButton<'a> = &'a mut dyn FnMut(&mut Ui);

/// Handles an item dropped on a reference field: called with the ui that drew
/// the field and the field's response, and answers the value the drop chose.
pub type ReferenceDropHandler<'a, T> = &'a mut dyn FnMut(&mut Ui, &Response) -> Option<T>;

/// One reference field: the display its row shows and the rows its dropdown
/// offers.
pub struct ReferenceField<'a, T> {
    /// The id of the field's widgets: its buttons and its dropdown.
    pub field_id: egui::Id,
    /// The key the picker state names the field by.
    pub key: &'a str,
    /// The name, icon and clear state the row shows.
    pub display: ReferenceValue<'a>,
    /// The hint the dropdown's search box shows.
    pub search_hint: &'a str,
    /// Whether the dropdown offers a `None` row that clears the reference.
    pub allow_none: bool,
    /// The icon the field's focus button and its rows' focus buttons draw:
    /// [`Icon::FileMagnifyingGlass`] for an asset, [`Icon::MagnifyingGlass`]
    /// for an entity.
    pub focus_icon: Icon,
    /// The rows the dropdown offers, read only while its key is the open one,
    /// so a caller may leave the list empty while the dropdown is closed.
    pub candidates: &'a [ReferenceCandidate<T>],
    /// An extra button the caller draws between the name and the buttons the
    /// field owns.
    pub side_button: Option<ReferenceSideButton<'a>>,
    /// Handles an item dropped on the field.
    pub drop_handler: Option<ReferenceDropHandler<'a, T>>,
}

/// The rows a reference dropdown offers and the value its `None` row is for.
pub struct ReferenceDropdown<'a, T> {
    /// The id of the field whose dropdown this is.
    pub field_id: egui::Id,
    /// The key the open picker is named by.
    pub key: &'a str,
    /// The hint the search box shows.
    pub search_hint: &'a str,
    /// Whether the list offers a `None` row that clears the reference.
    pub allow_none: bool,
    /// Whether the reference holds a value: the `None` row is the current one
    /// when it does not.
    pub is_set: bool,
    /// The icon each row's focus button draws.
    pub focus_icon: Icon,
    /// The rows the dropdown offers, read only while its key is the open one,
    /// so a caller may leave the list empty while the dropdown is closed.
    pub candidates: &'a [ReferenceCandidate<T>],
}

/// What drawing a reference field answered this frame.
pub struct ReferenceFieldOutcome<T> {
    /// What the field or its open dropdown asked for this frame.
    pub action: Option<ReferenceAction<T>>,
    /// The name button's response: its rectangle is the field's, which a
    /// caller logs or aims a drop at.
    pub field_response: Response,
}

// =============================================================================
// Free Functions
// =============================================================================

/// Draws one reference field: the name button, the buttons beside it and,
/// while its dropdown is open, the dropdown under it.
///
/// The action is the first thing the field or its dropdown asked for this
/// frame: a drop on the field, a pick in the dropdown, a clear, or a focus.
#[track_caller]
pub fn draw_reference_field<T: Clone>(
    ui: &mut Ui,
    field: ReferenceField<'_, T>,
    picker: &mut ReferencePickerState,
    overlay_regions: &mut Vec<ShellRect>,
) -> ReferenceFieldOutcome<T> {
    let reference_metrics = crate::style::editor_tokens().reference_field;
    let ReferenceField {
        field_id,
        key,
        display,
        focus_icon,
        search_hint,
        allow_none,
        candidates,
        side_button,
        drop_handler,
    } = field;
    let caller = std::panic::Location::caller();
    let drawn_by = HelperOrigin::new("draw_reference_field", file!(), line!());
    let spacing = ui.spacing().item_spacing.x;
    // The focus button is drawn only while the reference holds a value: an
    // unset reference has nothing to show in another panel.
    let draws_focus = display.is_set;
    let side_buttons = usize::from(display.is_clearable)
        + usize::from(side_button.is_some())
        + usize::from(draws_focus);
    let field_width = (ui.available_width()
        - side_buttons as f32 * (reference_metrics.side_button_width + spacing))
        .max(reference_metrics.min_field_width);
    let color = if display.is_muted {
        style::text_muted()
    } else {
        style::text()
    };
    // egui reports no hover while an item is dragged, so the field finds out by
    // itself whether one is over it and keeps its hover fill.
    let expected_rect =
        egui::Rect::from_min_size(ui.cursor().min, Vec2::new(field_width, display.row_height));
    let is_drag_over = drop_handler.is_some()
        && egui::DragAndDrop::has_any_payload(ui.ctx())
        && ui.rect_contains_pointer(expected_rect);
    // The reference is a value, so its button is drawn as a field.
    let field_response = style::draw_in_field_style(ui, |ui| {
        if is_drag_over {
            let widgets = &mut ui.visuals_mut().widgets;
            widgets.inactive.weak_bg_fill = widgets.hovered.weak_bg_fill;
        }
        ui.add_sized(
            Vec2::new(field_width, display.row_height),
            egui::Button::new(icons::rich(display.icon, display.text).color(color)).truncate(),
        )
    });
    record_element(
        ElementRole::Button,
        Some(display.text),
        field_response.rect,
        caller,
        drawn_by,
    );
    let mut action = match drop_handler {
        Some(handle_drop) => handle_drop(ui, &field_response).map(ReferenceAction::Pick),
        None => None,
    };
    if field_response.clicked() {
        picker.open_key = match picker.open_key.as_deref() {
            Some(open) if open == key => None,
            _ => Some(key.to_string()),
        };
        picker.search.clear();
    }
    if let Some(draw_side) = side_button {
        draw_side(ui);
    }
    if draws_focus {
        let focus = tooltip::on_hover_text(
            ui.add_enabled(
                display.focus.is_some(),
                icons::IconButton::new(focus_icon, "")
                    .small_framed()
                    .fixed_size(Vec2::new(
                        reference_metrics.side_button_width,
                        display.row_height,
                    )),
            ),
            FOCUS_TOOLTIP,
        );
        record_element(
            ElementRole::IconButton,
            Some(FOCUS_LABEL),
            focus.rect,
            caller,
            drawn_by,
        );
        if focus.clicked() {
            if let Some(focus_key) = display.focus.clone() {
                action = Some(ReferenceAction::Focus(focus_key));
            }
        }
    }
    if display.is_clearable {
        let clear = tooltip::on_hover_text(
            ui.add_enabled(
                display.is_set,
                icons::IconButton::new(Icon::X, "")
                    .small_framed()
                    .fixed_size(Vec2::new(
                        reference_metrics.side_button_width,
                        display.row_height,
                    )),
            ),
            CLEAR_TOOLTIP,
        );
        record_element(
            ElementRole::IconButton,
            Some(CLEAR_LABEL),
            clear.rect,
            caller,
            drawn_by,
        );
        if clear.clicked() {
            action = Some(ReferenceAction::Clear);
        }
    }
    if action.is_none() {
        let dropdown = ReferenceDropdown {
            field_id,
            key,
            search_hint,
            allow_none,
            is_set: display.is_set,
            focus_icon,
            candidates,
        };
        action =
            draw_reference_dropdown(ui, dropdown, field_response.rect, picker, overlay_regions);
    }
    ReferenceFieldOutcome {
        action,
        field_response,
    }
}

/// Draws the dropdown of the field `dropdown` names under `anchor`, while that
/// field's key is the open one.
///
/// A row that draws its own buttons - the import settings' list entries and
/// append row - calls this itself, so every dropdown in the editor is the same
/// list. The dropdown closes on a pick or a clear and on a press outside it.
#[track_caller]
pub fn draw_reference_dropdown<T: Clone>(
    ui: &mut Ui,
    dropdown: ReferenceDropdown<'_, T>,
    anchor: egui::Rect,
    picker: &mut ReferencePickerState,
    overlay_regions: &mut Vec<ShellRect>,
) -> Option<ReferenceAction<T>> {
    let reference_metrics = crate::style::editor_tokens().reference_field;
    if picker.open_key.as_deref() != Some(dropdown.key) {
        return None;
    }
    let caller = std::panic::Location::caller();
    let drawn_by = HelperOrigin::new("draw_reference_dropdown", file!(), line!());
    let mut action = None;
    let width = anchor.width().max(reference_metrics.popup_min_width);
    let popup = draw_floating_popup(
        ui,
        dropdown.field_id.with("reference_picker"),
        anchor,
        width,
        overlay_regions,
        &mut |ui, _nested_popups| {
            ui.set_width(width);
            let search_width = ui.available_width();
            let search_field = crate::style::draw_field_text_edit(
                ui,
                egui::TextEdit::singleline(&mut picker.search)
                    .hint_text(dropdown.search_hint)
                    .desired_width(search_width),
            );
            record_element(
                ElementRole::TextField,
                Some(dropdown.search_hint),
                search_field.rect,
                caller,
                drawn_by,
            );
            let search = picker.search.to_lowercase();
            egui::ScrollArea::vertical()
                .max_height(reference_metrics.picker_height)
                .show(ui, |ui| {
                    let row_width = ui.available_width();
                    let row_height = ui.spacing().interact_size.y;
                    if dropdown.allow_none {
                        let none_row = ReferenceRow {
                            label: "None",
                            icon: None,
                            is_current: !dropdown.is_set,
                            is_pickable: true,
                            has_focus: false,
                            focus_icon: dropdown.focus_icon,
                            note: None,
                        };
                        let none_row_id = dropdown.field_id.with("reference_row.none");
                        if draw_reference_row(ui, none_row_id, row_width, row_height, none_row)
                            == ReferenceRowPress::Pick
                        {
                            action = Some(ReferenceAction::Clear);
                        }
                    }
                    let mut shown_group: Option<&'static str> = None;
                    let mut drew_row = false;
                    for (index, candidate) in dropdown.candidates.iter().enumerate() {
                        if !candidate.name.to_lowercase().contains(&search) {
                            continue;
                        }
                        if !drew_row || shown_group != candidate.group {
                            // The first group shown needs no heading: it is the
                            // list's own section.
                            if drew_row {
                                if let Some(group) = candidate.group {
                                    draw_reference_group_heading(ui, group);
                                }
                            }
                            shown_group = candidate.group;
                            drew_row = true;
                        }
                        let row = ReferenceRow {
                            label: &candidate.name,
                            icon: Some(candidate.icon),
                            is_current: candidate.is_current,
                            is_pickable: candidate.is_pickable,
                            has_focus: candidate.focus.is_some(),
                            focus_icon: dropdown.focus_icon,
                            note: candidate.note.as_deref(),
                        };
                        let row_id = dropdown.field_id.with(("reference_row", index));
                        match draw_reference_row(ui, row_id, row_width, row_height, row) {
                            ReferenceRowPress::None => {}
                            ReferenceRowPress::Pick => {
                                if candidate.is_pickable {
                                    action =
                                        Some(ReferenceAction::Pick(candidate.picked_value.clone()));
                                }
                            }
                            ReferenceRowPress::Focus => {
                                if let Some(focus_key) = candidate.focus.as_deref() {
                                    action = Some(ReferenceAction::Focus(focus_key.to_string()));
                                }
                            }
                            ReferenceRowPress::FocusAndClose => {
                                if let Some(focus_key) = candidate.focus.as_deref() {
                                    action = Some(ReferenceAction::Focus(focus_key.to_string()));
                                    picker.open_key = None;
                                }
                            }
                        }
                    }
                });
        },
    );
    if popup.pressed_outside {
        picker.open_key = None;
    }
    if matches!(
        action,
        Some(ReferenceAction::Pick(_) | ReferenceAction::Clear)
    ) {
        picker.open_key = None;
    }
    action
}

/// One row a reference dropdown offers: its icon, its name and the room for
/// its focus button.
struct ReferenceRow<'a> {
    /// The name the row shows.
    label: &'a str,
    /// The icon before the name; `None` keeps the icon column empty.
    icon: Option<Icon>,
    /// Whether the row is the field's current value.
    is_current: bool,
    /// Whether the row's name takes a press: an unpickable row is muted and
    /// takes no click.
    is_pickable: bool,
    /// Whether the row reserves its focus button column: a candidate without a
    /// focus target keeps the column empty, so every name and button lines up.
    has_focus: bool,
    /// The icon the row's focus button draws.
    focus_icon: Icon,
    /// The hover text that explains the row, when it has one.
    note: Option<&'a str>,
}

/// What pressing one dropdown row asked for this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReferenceRowPress {
    /// Nothing in the row was pressed.
    None,
    /// The row's name was pressed.
    Pick,
    /// The row's focus button was pressed.
    Focus,
    /// The row's focus button was double clicked: focus it and close the list.
    FocusAndClose,
}

/// Draws one dropdown row across the list's width.
///
/// The row is one rectangle as wide as `row_width`: the current value's fill
/// and accent bar span it, the icon sits at its left, the name in one column
/// after the icon and the focus button in one column at its right edge. Every
/// row's name and button therefore line up whatever the row holds.
#[track_caller]
fn draw_reference_row(
    ui: &mut Ui,
    row_id: egui::Id,
    row_width: f32,
    row_height: f32,
    row: ReferenceRow<'_>,
) -> ReferenceRowPress {
    let reference_metrics = crate::style::editor_tokens().reference_field;
    let caller = std::panic::Location::caller();
    let drawn_by = HelperOrigin::new("draw_reference_row", file!(), line!());
    let spacing = ui.spacing().item_spacing.x;
    let padding = ui.spacing().button_padding.x;
    let icon_side = ui.text_style_height(&egui::TextStyle::Button);
    // Step 1: claim the row, then interact with the part of it that is the
    // row's own press, so the focus button column is not the row's.
    let (row_rect, _) = ui.allocate_exact_size(Vec2::new(row_width, row_height), Sense::hover());
    let focus_left = row_rect.right() - padding - reference_metrics.side_button_width;
    let name_rect = egui::Rect::from_min_max(
        egui::pos2(
            row_rect.left() + padding + icon_side + spacing,
            row_rect.top(),
        ),
        egui::pos2(focus_left - spacing, row_rect.bottom()),
    );
    let name_hit = egui::Rect::from_min_max(
        row_rect.left_top(),
        egui::pos2(focus_left, row_rect.bottom()),
    );
    let name_response = ui.interact(name_hit, row_id, Sense::click());
    // Step 2: paint the row's background, its icon and its name.
    let visuals = ui.visuals().clone();
    if row.is_current || (row.is_pickable && name_response.hovered()) {
        let fill = if row.is_current {
            visuals.selection.bg_fill
        } else {
            visuals.widgets.hovered.weak_bg_fill
        };
        ui.painter()
            .rect_filled(row_rect, egui::CornerRadius::ZERO, fill);
    }
    if row.is_current {
        style::selected_row_bar(ui, row_rect);
    }
    let name_color = if row.is_current {
        visuals.selection.stroke.color
    } else if row.is_pickable {
        visuals.text_color()
    } else {
        style::text_muted()
    };
    if let Some(icon) = row.icon {
        let icon_rect = egui::Rect::from_center_size(
            egui::pos2(
                row_rect.left() + padding + icon_side * 0.5,
                row_rect.center().y,
            ),
            Vec2::splat(icon_side),
        );
        icons::paint_duotone(ui.painter(), icon_rect, icon, name_color);
    }
    let mut name_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(name_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    name_ui.add(egui::Label::new(egui::RichText::new(row.label).color(name_color)).truncate());
    let pressed_row = match row.note {
        Some(note) => tooltip::on_hover_text(name_response, note),
        None => name_response,
    };
    record_element(
        ElementRole::ListRow,
        Some(row.label),
        row_rect,
        caller,
        drawn_by,
    );
    // Step 3: the row's focus button, in its own column at the row's right
    // edge. The column is reserved whether or not the row has one.
    if row.has_focus {
        let focus_rect = egui::Rect::from_min_max(
            egui::pos2(focus_left, row_rect.top()),
            egui::pos2(row_rect.right() - padding, row_rect.bottom()),
        );
        let mut focus_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(focus_rect)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        let focus = tooltip::on_hover_text(
            focus_ui.add(
                icons::IconButton::new(row.focus_icon, "")
                    .small_framed()
                    .fixed_size(Vec2::new(reference_metrics.side_button_width, row_height)),
            ),
            FOCUS_TOOLTIP,
        );
        record_element(
            ElementRole::IconButton,
            Some(FOCUS_LABEL),
            focus.rect,
            caller,
            drawn_by,
        );
        if focus.double_clicked() {
            return ReferenceRowPress::FocusAndClose;
        }
        if focus.clicked() {
            return ReferenceRowPress::Focus;
        }
    }
    if pressed_row.clicked() && row.is_pickable {
        return ReferenceRowPress::Pick;
    }
    ReferenceRowPress::None
}

/// Draws a dropdown group's heading: a muted label over the group's name,
/// lined up with the rows' icons, so it narrows no row and takes no press.
fn draw_reference_group_heading(ui: &mut Ui, group: &str) {
    let padding = ui.spacing().button_padding.x;
    ui.add_space(ui.spacing().item_spacing.y);
    ui.horizontal(|ui| {
        ui.add_space(padding);
        ui.add(egui::Label::new(
            egui::RichText::new(group)
                .small()
                .color(style::text_muted()),
        ));
    });
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_debugger::{begin_pass, end_pass, EditorUiDebugger};
    use egui::{pos2, Context, Event, Modifiers, PointerButton, RawInput, Rect};

    /// The screen the click tests draw on.
    fn screen_rect() -> Rect {
        Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(600.0, 320.0))
    }

    /// The time the next pass draws at, one second after the pass before it, so
    /// a popup's fade-in has finished by the frame after the one that opened
    /// it.
    fn next_pass_time() -> f64 {
        static PASS_TIME: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        PASS_TIME.fetch_add(1, std::sync::atomic::Ordering::Relaxed) as f64
    }

    /// One candidate named `name` whose pick reports the same name.
    fn make_candidate(name: &str, group: Option<&'static str>) -> ReferenceCandidate<String> {
        ReferenceCandidate {
            picked_value: name.to_string(),
            name: name.to_string(),
            icon: Icon::File,
            group,
            focus: Some(name.to_string()),
            is_current: false,
            is_pickable: true,
            note: None,
        }
    }

    /// What one pass of the test field answered, recorded and painted.
    struct FieldPass {
        /// What the field or its dropdown asked for this frame.
        action: Option<ReferenceAction<String>>,
        /// The name button's rectangle.
        field_rect: Rect,
        /// The elements the pass recorded for the editor UI debugger.
        elements: Vec<crate::ui_debugger::RecordedElement>,
        /// The shapes the pass painted.
        shapes: Vec<egui::epaint::ClippedShape>,
        /// The selection fill the pass drew a current row with.
        selection_fill: egui::Color32,
    }

    /// Draws one reference field in a fixed 420-point column whose reference is
    /// set.
    fn draw_field_pass(
        egui_context: &Context,
        picker: &mut ReferencePickerState,
        candidates: &[ReferenceCandidate<String>],
        events: Vec<Event>,
    ) -> FieldPass {
        draw_field_pass_with(
            egui_context,
            picker,
            candidates,
            true,
            true,
            Some("materials/cube.material"),
            events,
        )
    }

    /// Draws one reference field in a fixed 420-point column whose reference is
    /// set when `is_set` is true and unset otherwise, can be cleared when
    /// `is_clearable` is true, and whose focus button reveals `focus`.
    fn draw_field_pass_with(
        egui_context: &Context,
        picker: &mut ReferencePickerState,
        candidates: &[ReferenceCandidate<String>],
        is_set: bool,
        is_clearable: bool,
        focus: Option<&str>,
        events: Vec<Event>,
    ) -> FieldPass {
        let mut debugger = EditorUiDebugger::default();
        debugger.set_enabled(true);
        let mut action = None;
        let mut field_rect = Rect::NOTHING;
        let mut selection_fill = style::selection();
        begin_pass(&debugger);
        let mut frame_output = egui_context.run_ui(
            RawInput {
                screen_rect: Some(screen_rect()),
                time: Some(next_pass_time()),
                events,
                ..RawInput::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.allocate_ui_with_layout(
                        Vec2::new(420.0, 30.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            let outcome = draw_reference_field(
                                ui,
                                ReferenceField {
                                    field_id: egui::Id::new(
                                        "pill_editor_core.reference_field_test",
                                    ),
                                    key: "test.row",
                                    display: ReferenceValue {
                                        text: "materials/cube.material",
                                        icon: Icon::Sphere,
                                        is_muted: false,
                                        is_set,
                                        is_clearable,
                                        row_height: 26.0,
                                        focus: focus.map(str::to_string),
                                    },
                                    focus_icon: Icon::FileMagnifyingGlass,
                                    search_hint: "Search assets",
                                    allow_none: true,
                                    candidates,
                                    side_button: None,
                                    drop_handler: None,
                                },
                                picker,
                                &mut Vec::new(),
                            );
                            action = outcome.action;
                            field_rect = outcome.field_response.rect;
                            selection_fill = ui.visuals().selection.bg_fill;
                        },
                    );
                });
            },
        );
        frame_output.textures_delta.clear();
        end_pass(&mut debugger);
        FieldPass {
            action,
            field_rect,
            elements: debugger.elements,
            shapes: frame_output.shapes,
            selection_fill,
        }
    }

    /// A click at `click_at` in one frame: move, press and release.
    fn build_click_events(click_at: egui::Pos2) -> Vec<Event> {
        vec![
            Event::PointerMoved(click_at),
            Event::PointerButton {
                pos: click_at,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::default(),
            },
            Event::PointerButton {
                pos: click_at,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::default(),
            },
        ]
    }

    /// The rectangle of the element `role` wears with `label`.
    fn find_recorded_element_rect(
        elements: &[crate::ui_debugger::RecordedElement],
        role: ElementRole,
        label: &str,
    ) -> Rect {
        elements
            .iter()
            .find(|recorded| recorded.role == role && recorded.label.as_deref() == Some(label))
            .unwrap_or_else(|| panic!("no {role:?} recorded as {label:?}"))
            .rect
    }

    /// The rectangles of the icon buttons a pass recorded with `label`.
    fn find_icon_buttons(
        elements: &[crate::ui_debugger::RecordedElement],
        label: &str,
    ) -> Vec<Rect> {
        elements
            .iter()
            .filter(|recorded| {
                recorded.role == ElementRole::IconButton && recorded.label.as_deref() == Some(label)
            })
            .map(|recorded| recorded.rect)
            .collect()
    }

    /// The rectangle of the dropdown row recorded for `label`.
    fn find_recorded_row_rect(
        elements: &[crate::ui_debugger::RecordedElement],
        label: &str,
    ) -> Rect {
        find_recorded_element_rect(elements, ElementRole::ListRow, label)
    }

    /// Every rectangle a pass filled with `fill`, at every nesting depth.
    fn collect_painted_fills(
        shapes: &[egui::epaint::ClippedShape],
        fill: egui::Color32,
    ) -> Vec<Rect> {
        fn collect_nested(
            nested: &[egui::epaint::Shape],
            fill: egui::Color32,
            found: &mut Vec<Rect>,
        ) {
            for shape in nested {
                match shape {
                    egui::epaint::Shape::Rect(rect) if rect.fill == fill => found.push(rect.rect),
                    egui::epaint::Shape::Vec(children) => collect_nested(children, fill, found),
                    _ => {}
                }
            }
        }
        let mut fills = Vec::new();
        for clipped in shapes {
            collect_nested(std::slice::from_ref(&clipped.shape), fill, &mut fills);
        }
        fills
    }

    /// The rectangles of every text `text` a pass painted.
    fn collect_painted_text_rects(shapes: &[egui::epaint::ClippedShape], text: &str) -> Vec<Rect> {
        fn collect_nested(nested: &[egui::epaint::Shape], text: &str, found: &mut Vec<Rect>) {
            for shape in nested {
                match shape {
                    egui::epaint::Shape::Text(text_shape) if text_shape.galley.text() == text => {
                        found.push(Rect::from_min_size(
                            text_shape.pos,
                            text_shape.galley.size(),
                        ));
                    }
                    egui::epaint::Shape::Vec(children) => collect_nested(children, text, found),
                    _ => {}
                }
            }
        }
        let mut rects = Vec::new();
        for clipped in shapes {
            collect_nested(std::slice::from_ref(&clipped.shape), text, &mut rects);
        }
        rects
    }

    /// Opens the test field's dropdown with `candidates` and draws the two
    /// frames it takes to settle: egui draws a new area's first frame as an
    /// invisible sizing pass, so its rows are where they are drawn from the
    /// frame after that one.
    fn draw_open_dropdown(
        egui_context: &Context,
        candidates: &[ReferenceCandidate<String>],
    ) -> FieldPass {
        let mut picker = ReferencePickerState {
            open_key: Some("test.row".to_string()),
            search: String::new(),
        };
        draw_field_pass(egui_context, &mut picker, candidates, Vec::new());
        draw_field_pass(egui_context, &mut picker, candidates, Vec::new())
    }

    /// Clicking the field opens its dropdown, the focus button reveals a row's
    /// owner without closing it, a row reports that row's value and closes the
    /// dropdown, and the field's clear button reports its own action.
    #[test]
    fn a_reference_field_reports_its_pick_clear_and_focus() {
        let egui_context = Context::default();
        crate::style::apply(&egui_context);
        let candidates = [
            make_candidate("materials/cube.material", None),
            make_candidate("pill.preview.material", Some(ENGINE_GROUP)),
        ];
        let mut picker = ReferencePickerState::default();
        let untouched = draw_field_pass(&egui_context, &mut picker, &candidates, Vec::new());
        assert_eq!(untouched.action, None, "an untouched field reports nothing");
        assert_eq!(picker.open_key, None);
        assert!(
            !untouched
                .elements
                .iter()
                .any(|recorded| recorded.role == ElementRole::ListRow),
            "a closed dropdown draws no rows"
        );
        let field_focus = find_icon_buttons(&untouched.elements, FOCUS_LABEL);
        assert_eq!(
            field_focus.len(),
            1,
            "the field draws its focus button at the row's end"
        );
        assert!(
            field_focus[0].min.x >= untouched.field_rect.right(),
            "the focus button sits after the name button: {field_focus:?}"
        );
        let field_focus_press = draw_field_pass(
            &egui_context,
            &mut picker,
            &candidates,
            build_click_events(field_focus[0].center()),
        );
        assert_eq!(
            field_focus_press.action,
            Some(ReferenceAction::Focus(
                "materials/cube.material".to_string()
            )),
            "the field's focus button reveals the current reference"
        );

        draw_field_pass(
            &egui_context,
            &mut picker,
            &candidates,
            build_click_events(untouched.field_rect.center()),
        );
        assert_eq!(
            picker.open_key.as_deref(),
            Some("test.row"),
            "the click opens the dropdown"
        );

        // The dropdown's first frame is egui's invisible sizing pass, so the
        // rows are where they are drawn from the frame after it.
        draw_field_pass(&egui_context, &mut picker, &candidates, Vec::new());
        let open = draw_field_pass(&egui_context, &mut picker, &candidates, Vec::new());
        let row_rect = find_recorded_row_rect(&open.elements, "materials/cube.material");
        assert_ne!(row_rect, Rect::NOTHING, "the open dropdown draws its rows");
        assert_ne!(
            find_recorded_row_rect(&open.elements, "None"),
            Rect::NOTHING,
            "the dropdown offers None"
        );

        let row_focus = find_icon_buttons(&open.elements, FOCUS_LABEL)
            .into_iter()
            .find(|rect| row_rect.contains(rect.center()))
            .expect("the row draws its focus button");
        let focus = draw_field_pass(
            &egui_context,
            &mut picker,
            &candidates,
            build_click_events(row_focus.center()),
        );
        assert_eq!(
            focus.action,
            Some(ReferenceAction::Focus(
                "materials/cube.material".to_string()
            ))
        );
        assert_eq!(
            picker.open_key.as_deref(),
            Some("test.row"),
            "a focus leaves the dropdown open"
        );

        let picked = draw_field_pass(
            &egui_context,
            &mut picker,
            &candidates,
            build_click_events(row_rect.center()),
        );
        assert_eq!(
            picked.action,
            Some(ReferenceAction::Pick("materials/cube.material".to_string()))
        );
        assert_eq!(picker.open_key, None, "a pick closes the dropdown");
    }

    /// The `None` row clears the reference, and the field's own clear button is
    /// disabled while the reference is unset.
    #[test]
    fn the_none_row_and_the_clear_button_clear_the_reference() {
        let egui_context = Context::default();
        crate::style::apply(&egui_context);
        let candidates = [make_candidate("materials/cube.material", None)];
        let mut picker = ReferencePickerState {
            open_key: Some("test.row".to_string()),
            search: String::new(),
        };
        draw_field_pass(&egui_context, &mut picker, &candidates, Vec::new());
        let open = draw_field_pass(&egui_context, &mut picker, &candidates, Vec::new());
        let none_rect = find_recorded_row_rect(&open.elements, "None");
        let clear_rect = find_icon_buttons(&open.elements, CLEAR_LABEL)[0];
        let field_focus = find_icon_buttons(&open.elements, FOCUS_LABEL)[0];
        assert!(
            clear_rect.min.x >= field_focus.right(),
            "the clear button is the row's last button: {clear_rect:?} after {field_focus:?}"
        );
        let none = draw_field_pass(
            &egui_context,
            &mut picker,
            &candidates,
            build_click_events(none_rect.center()),
        );
        assert_eq!(none.action, Some(ReferenceAction::Clear));
        assert_eq!(picker.open_key, None, "a clear closes the dropdown");

        let clear = draw_field_pass(
            &egui_context,
            &mut picker,
            &candidates,
            build_click_events(clear_rect.center()),
        );
        assert_eq!(
            clear.action,
            Some(ReferenceAction::Clear),
            "the clear button clears the reference"
        );
        let unset = draw_field_pass_with(
            &egui_context,
            &mut picker,
            &candidates,
            false,
            true,
            Some("materials/cube.material"),
            build_click_events(clear_rect.center()),
        );
        assert_eq!(
            unset.action, None,
            "an unset reference has no clear button to press"
        );
    }

    /// A reference that cannot be cleared draws no clear button at all.
    #[test]
    fn a_reference_that_cannot_be_cleared_draws_no_x() {
        let egui_context = Context::default();
        crate::style::apply(&egui_context);
        let candidates = [make_candidate("materials/cube.material", None)];
        let mut picker = ReferencePickerState::default();
        let cleared = draw_field_pass_with(
            &egui_context,
            &mut picker,
            &candidates,
            true,
            false,
            Some("materials/cube.material"),
            Vec::new(),
        );
        assert!(
            find_icon_buttons(&cleared.elements, CLEAR_LABEL).is_empty(),
            "a reference that cannot be cleared draws no X"
        );
        assert_eq!(
            find_icon_buttons(&cleared.elements, FOCUS_LABEL).len(),
            1,
            "the field keeps its focus button"
        );
    }

    /// A row the caller marks as unpickable takes no click and keeps the
    /// dropdown open.
    #[test]
    fn an_unpickable_row_reports_nothing() {
        let egui_context = Context::default();
        crate::style::apply(&egui_context);
        let candidates = [ReferenceCandidate {
            is_pickable: false,
            note: Some("Shipped with the engine, so its settings are read-only".to_string()),
            ..make_candidate("pill.preview.material", Some(ENGINE_GROUP))
        }];
        let mut picker = ReferencePickerState {
            open_key: Some("test.row".to_string()),
            search: String::new(),
        };
        draw_field_pass(&egui_context, &mut picker, &candidates, Vec::new());
        let open = draw_field_pass(&egui_context, &mut picker, &candidates, Vec::new());
        let row_rect = find_recorded_row_rect(&open.elements, "pill.preview.material");
        let unpickable = draw_field_pass(
            &egui_context,
            &mut picker,
            &candidates,
            build_click_events(row_rect.center()),
        );
        assert_eq!(unpickable.action, None, "an unpickable row takes no click");
        assert_eq!(
            picker.open_key.as_deref(),
            Some("test.row"),
            "the press landed on the row, not outside the dropdown"
        );
    }

    /// A press outside the dropdown closes it through the popup helper.
    #[test]
    fn a_press_outside_the_dropdown_closes_it() {
        let egui_context = Context::default();
        crate::style::apply(&egui_context);
        let candidates = [make_candidate("materials/cube.material", None)];
        let mut picker = ReferencePickerState {
            open_key: Some("test.row".to_string()),
            search: String::new(),
        };
        draw_field_pass(&egui_context, &mut picker, &candidates, Vec::new());
        draw_field_pass(
            &egui_context,
            &mut picker,
            &candidates,
            build_click_events(pos2(590.0, 310.0)),
        );
        assert_eq!(picker.open_key, None, "a press away closes the dropdown");
    }

    /// Every dropdown row is one rectangle as wide as the list, and every row
    /// name starts at the same x.
    #[test]
    fn every_dropdown_row_spans_the_lists_width() {
        let egui_context = Context::default();
        crate::style::apply(&egui_context);
        let candidates = [
            make_candidate("materials/cube.material", None),
            make_candidate("pill.preview.material", Some(ENGINE_GROUP)),
        ];
        let open = draw_open_dropdown(&egui_context, &candidates);
        let search_rect =
            find_recorded_element_rect(&open.elements, ElementRole::TextField, "Search assets");
        let rows = [
            find_recorded_row_rect(&open.elements, "None"),
            find_recorded_row_rect(&open.elements, "materials/cube.material"),
            find_recorded_row_rect(&open.elements, "pill.preview.material"),
        ];
        for row in rows {
            assert_eq!(
                (row.min.x, row.width()),
                (search_rect.min.x, search_rect.width()),
                "a row is as wide as the list: {row:?} against {search_rect:?}"
            );
        }
        let project_name = collect_painted_text_rects(&open.shapes, "materials/cube.material");
        let engine_name = collect_painted_text_rects(&open.shapes, "pill.preview.material");
        assert_eq!(
            project_name.len(),
            1,
            "the project row paints its name once"
        );
        assert_eq!(engine_name.len(), 1, "the engine row paints its name once");
        assert_eq!(
            project_name[0].min.x, engine_name[0].min.x,
            "both names start in one column"
        );
        assert!(
            project_name[0].min.x > rows[1].min.x,
            "the name sits after the row's own left edge"
        );
    }

    /// Only the current value's row carries the selection fill, and it spans
    /// the whole row.
    #[test]
    fn the_current_row_carries_a_full_width_highlight() {
        let egui_context = Context::default();
        crate::style::apply(&egui_context);
        let candidates = [
            ReferenceCandidate {
                is_current: true,
                ..make_candidate("materials/cube.material", None)
            },
            make_candidate("pill.preview.material", Some(ENGINE_GROUP)),
        ];
        let open = draw_open_dropdown(&egui_context, &candidates);
        let current_rect = find_recorded_row_rect(&open.elements, "materials/cube.material");
        let other_rect = find_recorded_row_rect(&open.elements, "pill.preview.material");
        let none_rect = find_recorded_row_rect(&open.elements, "None");
        let fills = collect_painted_fills(&open.shapes, open.selection_fill);
        assert!(
            fills.contains(&current_rect),
            "the current row is filled across its whole width: {fills:?}"
        );
        assert!(
            !fills.contains(&other_rect) && !fills.contains(&none_rect),
            "no other row is filled: {fills:?}"
        );
    }

    /// A group change draws its heading once, between the two groups, and the
    /// heading takes no press.
    #[test]
    fn a_group_change_draws_its_heading_once_between_the_groups() {
        let egui_context = Context::default();
        crate::style::apply(&egui_context);
        let candidates = [
            make_candidate("materials/cube.material", None),
            make_candidate("pill.preview.material", Some(ENGINE_GROUP)),
        ];
        let open = draw_open_dropdown(&egui_context, &candidates);
        let headings = collect_painted_text_rects(&open.shapes, ENGINE_GROUP);
        assert_eq!(headings.len(), 1, "the group heading is painted once");
        let project_rect = collect_painted_text_rects(&open.shapes, "materials/cube.material");
        let engine_rect = collect_painted_text_rects(&open.shapes, "pill.preview.material");
        assert!(
            headings[0].min.y > project_rect[0].min.y && headings[0].min.y < engine_rect[0].min.y,
            "the heading sits between the two groups: {headings:?}"
        );

        let mut picker = ReferencePickerState {
            open_key: Some("test.row".to_string()),
            search: String::new(),
        };
        draw_field_pass(&egui_context, &mut picker, &candidates, Vec::new());
        let redrawn = draw_field_pass(&egui_context, &mut picker, &candidates, Vec::new());
        let redrawn_headings = collect_painted_text_rects(&redrawn.shapes, ENGINE_GROUP);
        let heading_press = draw_field_pass(
            &egui_context,
            &mut picker,
            &candidates,
            build_click_events(redrawn_headings[0].center()),
        );
        assert_eq!(heading_press.action, None, "a heading takes no press");
        assert_eq!(
            picker.open_key.as_deref(),
            Some("test.row"),
            "the heading is inside the dropdown, so the press keeps it open"
        );
    }

    /// A field whose current reference has no focus target draws its focus
    /// button disabled, and a field with no reference draws none at all.
    #[test]
    fn the_fields_focus_button_follows_its_focus_target() {
        let egui_context = Context::default();
        crate::style::apply(&egui_context);
        let candidates = [make_candidate("materials/cube.material", None)];
        let mut picker = ReferencePickerState::default();
        let without_target = draw_field_pass_with(
            &egui_context,
            &mut picker,
            &candidates,
            true,
            true,
            None,
            Vec::new(),
        );
        let buttons = find_icon_buttons(&without_target.elements, FOCUS_LABEL);
        assert_eq!(
            buttons.len(),
            1,
            "a set reference with no focus target keeps its focus button"
        );
        let press = draw_field_pass_with(
            &egui_context,
            &mut picker,
            &candidates,
            true,
            true,
            None,
            build_click_events(buttons[0].center()),
        );
        assert_eq!(
            press.action, None,
            "the disabled focus button reports nothing"
        );

        let unset = draw_field_pass_with(
            &egui_context,
            &mut picker,
            &candidates,
            false,
            true,
            Some("materials/cube.material"),
            Vec::new(),
        );
        assert!(
            find_icon_buttons(&unset.elements, FOCUS_LABEL).is_empty(),
            "an unset reference has no focus button"
        );
    }

    /// A row with no focus target keeps the focus button column empty, so its
    /// name lines up with a row that has one, and a press there picks nothing.
    #[test]
    fn a_row_without_a_focus_target_keeps_its_column_empty() {
        let reference_metrics = crate::style::editor_tokens().reference_field;
        let egui_context = Context::default();
        crate::style::apply(&egui_context);
        let candidates = [
            make_candidate("materials/cube.material", None),
            ReferenceCandidate {
                focus: None,
                ..make_candidate("pill.preview.material", Some(ENGINE_GROUP))
            },
        ];
        let mut picker = ReferencePickerState {
            open_key: Some("test.row".to_string()),
            search: String::new(),
        };
        draw_field_pass(&egui_context, &mut picker, &candidates, Vec::new());
        let open = draw_field_pass(&egui_context, &mut picker, &candidates, Vec::new());
        let with_focus = find_recorded_row_rect(&open.elements, "materials/cube.material");
        let without_focus = find_recorded_row_rect(&open.elements, "pill.preview.material");
        let rows = [with_focus, without_focus];
        let row_focus: Vec<Rect> = find_icon_buttons(&open.elements, FOCUS_LABEL)
            .into_iter()
            .filter(|rect| rows.iter().any(|row| row.contains(rect.center())))
            .collect();
        assert_eq!(
            row_focus.len(),
            1,
            "only the row with a focus target draws a button: {row_focus:?}"
        );
        assert!(
            with_focus.contains(row_focus[0].center()),
            "the row's focus button is the row that has one"
        );
        let project_name = collect_painted_text_rects(&open.shapes, "materials/cube.material");
        let engine_name = collect_painted_text_rects(&open.shapes, "pill.preview.material");
        assert_eq!(
            project_name[0].min.x, engine_name[0].min.x,
            "the reserved column keeps every name in one column"
        );

        let empty_column = egui::Rect::from_min_max(
            egui::pos2(
                without_focus.right() - reference_metrics.side_button_width,
                without_focus.top(),
            ),
            egui::pos2(without_focus.right(), without_focus.bottom()),
        );
        let press = draw_field_pass(
            &egui_context,
            &mut picker,
            &candidates,
            build_click_events(empty_column.center()),
        );
        assert_eq!(press.action, None, "the empty column picks nothing");
        assert_eq!(
            picker.open_key.as_deref(),
            Some("test.row"),
            "the empty column is inside the row, so the press keeps the list open"
        );
    }
}
