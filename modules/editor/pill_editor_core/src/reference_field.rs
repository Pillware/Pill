//! The reference field panels use to pick an asset, an entity or one of a
//! settings document's references.
//!
//! # Responsibilities
//!
//! - [`draw_reference_field`]: one reference field - a framed box holding the
//!   reference's icon and name and the buttons at its right end, and, while it
//!   is open, its dropdown - and the [`ReferenceAction`] it asked for.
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
//! and closes on a press outside it. A pick or a clear closes it too. A single
//! click on a row's focus button leaves it open, so looking a reference up does
//! not throw the edit away, and a double click closes it.
//!
//! The picker state lives in the caller's session (a world resource), never in
//! egui's memory: the shell clears egui's data map on the first frame of every
//! generation, so a value kept there would be forgotten by a shell reload.

// External crates
use egui::{Response, Sense, Ui, Vec2};

// Current crate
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
const FOCUS_TOOLTIP: &str = "Show it in the panel that lists it";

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
    /// The key the field's focus button reveals: the key of the asset the
    /// listing holds, or the label of the live entity. `None` draws the button
    /// disabled. An unset reference draws no focus button at all, whatever this
    /// holds.
    pub focus_key: Option<String>,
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
    pub group_name: Option<&'static str>,
    /// The key the row's focus button reveals; `None` draws no focus button.
    pub focus_key: Option<String>,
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
    pub open_field_key: Option<String>,
    /// The text the open dropdown filters its rows by.
    pub search_text: String,
}

/// Draws a caller's own button between a reference field's name and the
/// buttons the field owns: the entity row's scene-pick button.
pub type ReferenceSideButton<'a> = &'a mut dyn FnMut(&mut Ui);

/// Handles an item dropped on a reference field: called with the ui that drew
/// the field and the field's response, and answers the value the drop chose.
pub type ReferenceDropHandler<'a, T> = &'a mut dyn FnMut(&mut Ui, &Response) -> Option<T>;

/// One reference field: the display its row shows and the rows its dropdown
/// offers.
pub struct ReferenceField<'a, T> {
    /// The id the field's dropdown and its rows build their own ids from.
    pub field_id: egui::Id,
    /// The key the picker state names the field by.
    pub field_key: &'a str,
    /// The name, icon and clear state the row shows.
    pub displayed_value: ReferenceValue<'a>,
    /// The hint the dropdown's search box shows.
    pub search_hint: &'a str,
    /// Whether the dropdown offers a `None` row that clears the reference.
    pub has_none_row: bool,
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

/// The rows a reference dropdown offers and the field it belongs to.
pub struct ReferenceDropdown<'a, T> {
    /// The id of the field whose dropdown this is.
    pub field_id: egui::Id,
    /// The key the open picker is named by.
    pub field_key: &'a str,
    /// The hint the search box shows.
    pub search_hint: &'a str,
    /// Whether the list offers a `None` row that clears the reference.
    pub has_none_row: bool,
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
    /// The whole field's response, its buttons included: its rectangle is the
    /// one a caller logs or aims a drop at.
    pub field_response: Response,
}

// =============================================================================
// Free Functions
// =============================================================================

/// Draws one reference field: one framed box as wide as the column, holding
/// the reference's icon, its name and the buttons at its right end, and, while
/// its dropdown is open, the dropdown under it.
///
/// A press anywhere on the box outside its buttons opens or closes the
/// dropdown.
///
/// At most one action is reported per frame. When the field's own controls
/// report more than one, the clear button wins over the focus button, and both
/// win over a drop. The dropdown is drawn only on a frame where none of them
/// asked for anything.
#[track_caller]
pub fn draw_reference_field<T: Clone>(
    ui: &mut Ui,
    reference_field: ReferenceField<'_, T>,
    reference_picker: &mut ReferencePickerState,
    overlay_regions: &mut Vec<ShellRect>,
) -> ReferenceFieldOutcome<T> {
    draw_reference_field_with_preview(ui, reference_field, reference_picker, overlay_regions, None)
}

/// Draws the reference field in the fixed preview `preview_state`, for the
/// widgets gallery: `Hovered` lights the field, and `Refused` or `Invalid`
/// paints the refused drop border.
pub fn draw_reference_field_in_state<T: Clone>(
    ui: &mut Ui,
    reference_field: ReferenceField<'_, T>,
    reference_picker: &mut ReferencePickerState,
    overlay_regions: &mut Vec<ShellRect>,
    preview_state: crate::preview::PreviewState,
) -> ReferenceFieldOutcome<T> {
    crate::preview::draw_in_preview_state(preview_state, || {
        draw_reference_field_with_preview(
            ui,
            reference_field,
            reference_picker,
            overlay_regions,
            Some(preview_state),
        )
    })
}

/// Draws the reference field, optionally fixed to a preview state.
fn draw_reference_field_with_preview<T: Clone>(
    ui: &mut Ui,
    reference_field: ReferenceField<'_, T>,
    reference_picker: &mut ReferencePickerState,
    overlay_regions: &mut Vec<ShellRect>,
    preview_state: Option<crate::preview::PreviewState>,
) -> ReferenceFieldOutcome<T> {
    let reference_metrics = crate::style::editor_tokens().reference_field;
    let ReferenceField {
        field_id,
        field_key,
        displayed_value,
        focus_icon,
        search_hint,
        has_none_row,
        candidates,
        side_button,
        drop_handler,
    } = reference_field;
    let caller = std::panic::Location::caller();
    let drawn_by = HelperOrigin::new("draw_reference_field", file!(), line!());
    let field_tokens = crate::style::editor_tokens().field;
    let icon_size = style::icon_metrics().field;
    // Step 1: claim the field's box. Its buttons are added over it later, so a
    // press on one of them never reaches the box itself.
    let (field_rect, box_response) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), field_tokens.height),
        Sense::click(),
    );
    // Step 2: paint the box in the look of its state. egui reports no hover
    // while an item is dragged or while a button inside the box is hovered, so
    // the box asks for the pointer by itself and keeps its hover fill then.
    let is_open = reference_picker.open_field_key.as_deref() == Some(field_key);
    let is_drag_over = drop_handler.is_some() && egui::DragAndDrop::has_any_payload(ui.ctx());
    let is_pointer_over = ui.rect_contains_pointer(field_rect)
        && (is_drag_over || !ui.input(|input| input.pointer.any_down()));
    let field_visuals = style::draw_in_field_style(ui, |ui| {
        let widgets = &ui.visuals().widgets;
        if is_open {
            widgets.open
        } else if box_response.is_pointer_button_down_on() {
            widgets.active
        } else if is_pointer_over {
            widgets.hovered
        } else {
            widgets.inactive
        }
    });
    ui.painter().rect(
        field_rect,
        field_visuals.corner_radius,
        field_visuals.weak_bg_fill,
        field_visuals.bg_stroke,
        egui::StrokeKind::Inside,
    );
    record_element(
        ElementRole::Button,
        Some(displayed_value.text),
        field_rect,
        caller,
        drawn_by,
    );
    // Step 3: the icon and the name, in the room the buttons leave. The focus
    // button is drawn only while the reference holds a value: an unset
    // reference has nothing to show in another panel.
    let has_focus_button = displayed_value.is_set;
    let side_button_count = usize::from(displayed_value.is_clearable)
        + usize::from(side_button.is_some())
        + usize::from(has_focus_button);
    let side_button_size = Vec2::new(
        reference_metrics.side_button_width,
        reference_metrics.side_button_height,
    );
    let icon_rect = egui::Rect::from_center_size(
        egui::pos2(
            field_rect.left() + reference_metrics.left_padding + icon_size * 0.5,
            field_rect.center().y,
        ),
        Vec2::splat(icon_size),
    );
    let buttons_width =
        side_button_count as f32 * (side_button_size.x + reference_metrics.part_gap);
    let name_right = field_rect.right() - reference_metrics.right_padding - buttons_width;
    let name_rect = egui::Rect::from_min_max(
        egui::pos2(
            icon_rect.right() + reference_metrics.part_gap,
            field_rect.top(),
        ),
        egui::pos2(
            name_right.max(icon_rect.right() + reference_metrics.part_gap),
            field_rect.bottom(),
        ),
    );
    icons::paint_duotone(
        &ui.painter()
            .with_clip_rect(ui.clip_rect().intersect(field_rect)),
        icon_rect,
        displayed_value.icon,
        style::text_muted(),
    );
    let name_color = if displayed_value.is_muted {
        style::text_muted()
    } else {
        field_visuals.fg_stroke.color
    };
    let mut name_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(name_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    name_ui.add(
        egui::Label::new(egui::RichText::new(displayed_value.text).color(name_color))
            .truncate()
            .selectable(false)
            .show_tooltip_when_elided(false),
    );
    let field_response = tooltip::on_hover_text(box_response, displayed_value.text);
    if let Some(preview_state) = preview_state.filter(|state| {
        matches!(
            state,
            crate::preview::PreviewState::Refused | crate::preview::PreviewState::Invalid
        )
    }) {
        crate::outline::paint_drop_border_in_state(ui, field_response.rect, preview_state);
    }
    let mut action = match drop_handler {
        Some(handle_drop) => handle_drop(ui, &field_response).map(ReferenceAction::Pick),
        None => None,
    };
    // A disabled button takes no press, so the box receives it instead; that
    // press must not open the dropdown.
    let is_press_on_buttons = field_response
        .interact_pointer_pos()
        .is_some_and(|press_position| press_position.x > name_right);
    if field_response.clicked() && !is_press_on_buttons {
        reference_picker.open_field_key = match reference_picker.open_field_key.as_deref() {
            Some(open) if open == field_key => None,
            _ => Some(field_key.to_string()),
        };
        reference_picker.search_text.clear();
    }
    // Step 4: the buttons, each its own gap after what is before it.
    let buttons_rect = egui::Rect::from_min_max(
        egui::pos2(name_right + reference_metrics.part_gap, field_rect.top()),
        egui::pos2(
            field_rect.right() - reference_metrics.right_padding,
            field_rect.bottom(),
        ),
    );
    let mut buttons_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(buttons_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    buttons_ui.spacing_mut().item_spacing.x = reference_metrics.part_gap;
    if let Some(draw_side) = side_button {
        draw_side(&mut buttons_ui);
    }
    if has_focus_button {
        let focus_response = tooltip::on_hover_text(
            buttons_ui.add_enabled(
                displayed_value.focus_key.is_some(),
                icons::IconButton::new(focus_icon, "")
                    .icon_size(icon_size)
                    .fixed_size(side_button_size),
            ),
            FOCUS_TOOLTIP,
        );
        record_element(
            ElementRole::IconButton,
            Some(FOCUS_LABEL),
            focus_response.rect,
            caller,
            drawn_by,
        );
        if focus_response.clicked() {
            if let Some(focus_key) = displayed_value.focus_key.clone() {
                action = Some(ReferenceAction::Focus(focus_key));
            }
        }
    }
    if displayed_value.is_clearable {
        let clear_response = tooltip::on_hover_text(
            buttons_ui.add_enabled(
                displayed_value.is_set,
                icons::IconButton::new(Icon::X, "")
                    .icon_size(icon_size)
                    .fixed_size(side_button_size),
            ),
            CLEAR_TOOLTIP,
        );
        record_element(
            ElementRole::IconButton,
            Some(CLEAR_LABEL),
            clear_response.rect,
            caller,
            drawn_by,
        );
        if clear_response.clicked() {
            action = Some(ReferenceAction::Clear);
        }
    }
    if action.is_none() {
        let dropdown = ReferenceDropdown {
            field_id,
            field_key,
            search_hint,
            has_none_row,
            is_set: displayed_value.is_set,
            focus_icon,
            candidates,
        };
        action =
            draw_reference_dropdown(ui, dropdown, field_rect, reference_picker, overlay_regions);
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
    reference_picker: &mut ReferencePickerState,
    overlay_regions: &mut Vec<ShellRect>,
) -> Option<ReferenceAction<T>> {
    let reference_metrics = crate::style::editor_tokens().reference_field;
    if reference_picker.open_field_key.as_deref() != Some(dropdown.field_key) {
        return None;
    }
    let caller = std::panic::Location::caller();
    let drawn_by = HelperOrigin::new("draw_reference_dropdown", file!(), line!());
    let mut action = None;
    let popup_width = anchor.width().max(reference_metrics.popup_min_width);
    let popup = draw_floating_popup(
        ui,
        dropdown.field_id.with("reference_picker"),
        anchor,
        popup_width,
        overlay_regions,
        &mut |ui, _nested_popups| {
            ui.set_width(popup_width);
            let search_width = ui.available_width();
            let search_field = crate::style::draw_field_text_edit(
                ui,
                egui::TextEdit::singleline(&mut reference_picker.search_text)
                    .hint_text(dropdown.search_hint)
                    .margin(crate::style::build_text_field_margin())
                    .desired_width(search_width),
            );
            record_element(
                ElementRole::TextField,
                Some(dropdown.search_hint),
                search_field.rect,
                caller,
                drawn_by,
            );
            let lowercase_search_text = reference_picker.search_text.to_lowercase();
            egui::ScrollArea::vertical()
                .max_height(reference_metrics.picker_height)
                .show(ui, |ui| {
                    let row_width = ui.available_width();
                    let row_height = ui.spacing().interact_size.y;
                    if dropdown.has_none_row {
                        let none_row = ReferenceRow {
                            label: "None",
                            icon: None,
                            is_current: !dropdown.is_set,
                            is_pickable: true,
                            has_focus_button: false,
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
                    let mut current_group_name: Option<&'static str> = None;
                    let mut has_drawn_row = false;
                    for (index, candidate) in dropdown.candidates.iter().enumerate() {
                        if !candidate
                            .name
                            .to_lowercase()
                            .contains(&lowercase_search_text)
                        {
                            continue;
                        }
                        if !has_drawn_row || current_group_name != candidate.group_name {
                            // The first group shown needs no heading: it is the
                            // list's own section.
                            if has_drawn_row {
                                if let Some(group) = candidate.group_name {
                                    draw_reference_group_heading(ui, group);
                                }
                            }
                            current_group_name = candidate.group_name;
                            has_drawn_row = true;
                        }
                        let row = ReferenceRow {
                            label: &candidate.name,
                            icon: Some(candidate.icon),
                            is_current: candidate.is_current,
                            is_pickable: candidate.is_pickable,
                            has_focus_button: candidate.focus_key.is_some(),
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
                                if let Some(focus_key) = candidate.focus_key.as_deref() {
                                    action = Some(ReferenceAction::Focus(focus_key.to_string()));
                                }
                            }
                            ReferenceRowPress::FocusAndClose => {
                                if let Some(focus_key) = candidate.focus_key.as_deref() {
                                    action = Some(ReferenceAction::Focus(focus_key.to_string()));
                                    reference_picker.open_field_key = None;
                                }
                            }
                        }
                    }
                });
        },
    );
    if popup.pressed_outside {
        reference_picker.open_field_key = None;
    }
    if matches!(
        action,
        Some(ReferenceAction::Pick(_) | ReferenceAction::Clear)
    ) {
        reference_picker.open_field_key = None;
    }
    action
}

/// What [`draw_reference_row`] draws for one dropdown row: its icon, its name
/// and whether it has a focus button.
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
    /// Whether the row draws a focus button. The button's column is reserved
    /// either way, so every name and button lines up.
    has_focus_button: bool,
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
/// The row is one rectangle as wide as `row_width`. The current value's fill
/// covers the whole rectangle and its accent bar runs down the left edge. The
/// icon sits at the left, the name in a column after the icon and the focus
/// button in a column at the right edge. Every row's name and button therefore
/// line up whatever the row holds.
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
    let item_spacing_x = ui.spacing().item_spacing.x;
    let button_padding_x = ui.spacing().button_padding.x;
    let icon_side = ui.text_style_height(&egui::TextStyle::Button);
    // Step 1: allocate the row, then make only the part left of the focus
    // button column clickable, so a press in that column never picks the row.
    let (row_rect, _) = ui.allocate_exact_size(Vec2::new(row_width, row_height), Sense::hover());
    let focus_button_left =
        row_rect.right() - button_padding_x - reference_metrics.side_button_width;
    let name_rect = egui::Rect::from_min_max(
        egui::pos2(
            row_rect.left() + button_padding_x + icon_side + item_spacing_x,
            row_rect.top(),
        ),
        egui::pos2(focus_button_left - item_spacing_x, row_rect.bottom()),
    );
    let name_hit_rect = egui::Rect::from_min_max(
        row_rect.left_top(),
        egui::pos2(focus_button_left, row_rect.bottom()),
    );
    let name_response = ui.interact(name_hit_rect, row_id, Sense::click());
    // Step 2: paint the row's background, its icon and its name.
    let visuals = ui.visuals().clone();
    if row.is_current || (row.is_pickable && name_response.hovered()) {
        let row_fill = if row.is_current {
            visuals.selection.bg_fill
        } else {
            visuals.widgets.hovered.weak_bg_fill
        };
        ui.painter()
            .rect_filled(row_rect, egui::CornerRadius::ZERO, row_fill);
    }
    if row.is_current {
        style::paint_selected_row_bar(ui, row_rect);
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
                row_rect.left() + button_padding_x + icon_side * 0.5,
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
    let row_response = match row.note {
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
    if row.has_focus_button {
        let focus_button_rect = egui::Rect::from_min_max(
            egui::pos2(focus_button_left, row_rect.top()),
            egui::pos2(row_rect.right() - button_padding_x, row_rect.bottom()),
        );
        let mut focus_button_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(focus_button_rect)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        let focus_response = tooltip::on_hover_text(
            focus_button_ui.add(
                icons::IconButton::new(row.focus_icon, "")
                    .small_framed()
                    .fixed_size(Vec2::new(reference_metrics.side_button_width, row_height)),
            ),
            FOCUS_TOOLTIP,
        );
        record_element(
            ElementRole::IconButton,
            Some(FOCUS_LABEL),
            focus_response.rect,
            caller,
            drawn_by,
        );
        if focus_response.double_clicked() {
            return ReferenceRowPress::FocusAndClose;
        }
        if focus_response.clicked() {
            return ReferenceRowPress::Focus;
        }
    }
    if row_response.clicked() && row.is_pickable {
        return ReferenceRowPress::Pick;
    }
    ReferenceRowPress::None
}

/// Draws a dropdown group's heading: the group's name as a small muted label on
/// a line of its own, lined up with the rows' icons. It takes no press.
fn draw_reference_group_heading(ui: &mut Ui, group_name: &str) {
    let button_padding_x = ui.spacing().button_padding.x;
    ui.add_space(ui.spacing().item_spacing.y);
    ui.horizontal(|ui| {
        ui.add_space(button_padding_x);
        ui.add(egui::Label::new(
            egui::RichText::new(group_name)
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

    /// The screen the tests draw on.
    fn screen_rect() -> Rect {
        Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(600.0, 320.0))
    }

    /// The time the next pass draws at, one second after the pass before it, so
    /// a popup's fade-in has finished by the frame after the one that opened
    /// it.
    fn next_pass_seconds() -> f64 {
        static NEXT_PASS_SECONDS: std::sync::atomic::AtomicU64 =
            std::sync::atomic::AtomicU64::new(0);
        NEXT_PASS_SECONDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) as f64
    }

    /// One candidate named `candidate_name` whose pick reports the same name.
    fn make_candidate(
        candidate_name: &str,
        group_name: Option<&'static str>,
    ) -> ReferenceCandidate<String> {
        ReferenceCandidate {
            picked_value: candidate_name.to_string(),
            name: candidate_name.to_string(),
            icon: Icon::File,
            group_name,
            focus_key: Some(candidate_name.to_string()),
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
        reference_picker: &mut ReferencePickerState,
        candidates: &[ReferenceCandidate<String>],
        events: Vec<Event>,
    ) -> FieldPass {
        draw_configured_field_pass(
            egui_context,
            reference_picker,
            candidates,
            true,
            true,
            Some("materials/cube.material"),
            events,
        )
    }

    /// Draws one reference field in a fixed 420-point column.
    ///
    /// The reference is set when `is_set` is true and can be cleared when
    /// `is_clearable` is true. Its focus button reveals `focus_key`.
    fn draw_configured_field_pass(
        egui_context: &Context,
        reference_picker: &mut ReferencePickerState,
        candidates: &[ReferenceCandidate<String>],
        is_set: bool,
        is_clearable: bool,
        focus_key: Option<&str>,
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
                time: Some(next_pass_seconds()),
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
                                    field_key: "test.row",
                                    displayed_value: ReferenceValue {
                                        text: "materials/cube.material",
                                        icon: Icon::Sphere,
                                        is_muted: false,
                                        is_set,
                                        is_clearable,
                                        focus_key: focus_key.map(str::to_string),
                                    },
                                    focus_icon: Icon::FileMagnifyingGlass,
                                    search_hint: "Search assets",
                                    has_none_row: true,
                                    candidates,
                                    side_button: None,
                                    drop_handler: None,
                                },
                                reference_picker,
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

    /// A click at `click_position` in one frame: move, press and release.
    fn build_click_events(click_position: egui::Pos2) -> Vec<Event> {
        vec![
            Event::PointerMoved(click_position),
            Event::PointerButton {
                pos: click_position,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::default(),
            },
            Event::PointerButton {
                pos: click_position,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::default(),
            },
        ]
    }

    /// The rectangle of the element recorded as `role` with `element_label`.
    fn find_recorded_element_rect(
        elements: &[crate::ui_debugger::RecordedElement],
        role: ElementRole,
        element_label: &str,
    ) -> Rect {
        elements
            .iter()
            .find(|recorded_element| {
                recorded_element.role == role
                    && recorded_element.label.as_deref() == Some(element_label)
            })
            .unwrap_or_else(|| panic!("no {role:?} recorded as {element_label:?}"))
            .rect
    }

    /// The rectangles of the icon buttons a pass recorded with `button_label`.
    fn find_icon_button_rects(
        elements: &[crate::ui_debugger::RecordedElement],
        button_label: &str,
    ) -> Vec<Rect> {
        elements
            .iter()
            .filter(|recorded_element| {
                recorded_element.role == ElementRole::IconButton
                    && recorded_element.label.as_deref() == Some(button_label)
            })
            .map(|recorded_element| recorded_element.rect)
            .collect()
    }

    /// The rectangle of the dropdown row recorded for `row_label`.
    fn find_recorded_row_rect(
        elements: &[crate::ui_debugger::RecordedElement],
        row_label: &str,
    ) -> Rect {
        find_recorded_element_rect(elements, ElementRole::ListRow, row_label)
    }

    /// Every rectangle a pass filled with `fill_color`, at every nesting depth.
    fn collect_filled_rects(
        shapes: &[egui::epaint::ClippedShape],
        fill_color: egui::Color32,
    ) -> Vec<Rect> {
        fn collect_nested_filled_rects(
            nested_shapes: &[egui::epaint::Shape],
            fill_color: egui::Color32,
            found_rects: &mut Vec<Rect>,
        ) {
            for shape in nested_shapes {
                match shape {
                    egui::epaint::Shape::Rect(rect) if rect.fill == fill_color => {
                        found_rects.push(rect.rect)
                    }
                    egui::epaint::Shape::Vec(children) => {
                        collect_nested_filled_rects(children, fill_color, found_rects)
                    }
                    _ => {}
                }
            }
        }
        let mut filled_rects = Vec::new();
        for clipped_shape in shapes {
            collect_nested_filled_rects(
                std::slice::from_ref(&clipped_shape.shape),
                fill_color,
                &mut filled_rects,
            );
        }
        filled_rects
    }

    /// The rectangles of every text `text` a pass painted.
    fn collect_painted_text_rects(shapes: &[egui::epaint::ClippedShape], text: &str) -> Vec<Rect> {
        fn collect_nested_text_rects(
            nested_shapes: &[egui::epaint::Shape],
            text: &str,
            found_rects: &mut Vec<Rect>,
        ) {
            for shape in nested_shapes {
                match shape {
                    egui::epaint::Shape::Text(text_shape) if text_shape.galley.text() == text => {
                        found_rects.push(Rect::from_min_size(
                            text_shape.pos,
                            text_shape.galley.size(),
                        ));
                    }
                    egui::epaint::Shape::Vec(children) => {
                        collect_nested_text_rects(children, text, found_rects)
                    }
                    _ => {}
                }
            }
        }
        let mut text_rects = Vec::new();
        for clipped_shape in shapes {
            collect_nested_text_rects(
                std::slice::from_ref(&clipped_shape.shape),
                text,
                &mut text_rects,
            );
        }
        text_rects
    }

    /// Opens the test field's dropdown with `candidates` and draws the two
    /// frames it takes for the rows to appear. egui draws a new area's first
    /// frame as an invisible sizing pass, so the rows are drawn from the frame
    /// after it.
    fn draw_open_dropdown(
        egui_context: &Context,
        candidates: &[ReferenceCandidate<String>],
    ) -> FieldPass {
        let mut reference_picker = ReferencePickerState {
            open_field_key: Some("test.row".to_string()),
            search_text: String::new(),
        };
        draw_field_pass(egui_context, &mut reference_picker, candidates, Vec::new());
        draw_field_pass(egui_context, &mut reference_picker, candidates, Vec::new())
    }

    /// The field's focus button reveals the current reference and clicking the
    /// field opens its dropdown. A row's focus button reveals that row without
    /// closing the dropdown, and picking a row reports its value and closes it.
    #[test]
    fn a_reference_field_reports_its_pick_clear_and_focus() {
        let egui_context = Context::default();
        crate::style::apply_current_theme(&egui_context);
        let candidates = [
            make_candidate("materials/cube.material", None),
            make_candidate("pill.preview.material", Some(ENGINE_GROUP)),
        ];
        let mut reference_picker = ReferencePickerState::default();
        let untouched_pass = draw_field_pass(
            &egui_context,
            &mut reference_picker,
            &candidates,
            Vec::new(),
        );
        assert_eq!(
            untouched_pass.action, None,
            "an untouched field reports nothing"
        );
        assert_eq!(reference_picker.open_field_key, None);
        assert!(
            !untouched_pass
                .elements
                .iter()
                .any(|recorded_element| recorded_element.role == ElementRole::ListRow),
            "a closed dropdown draws no rows"
        );
        let field_focus_button_rects =
            find_icon_button_rects(&untouched_pass.elements, FOCUS_LABEL);
        assert_eq!(
            field_focus_button_rects.len(),
            1,
            "the field draws one focus button"
        );
        assert!(
            untouched_pass
                .field_rect
                .contains_rect(field_focus_button_rects[0]),
            "the focus button sits inside the field: {field_focus_button_rects:?}"
        );
        let field_focus_press_pass = draw_field_pass(
            &egui_context,
            &mut reference_picker,
            &candidates,
            build_click_events(field_focus_button_rects[0].center()),
        );
        assert_eq!(
            field_focus_press_pass.action,
            Some(ReferenceAction::Focus(
                "materials/cube.material".to_string()
            )),
            "the field's focus button reveals the current reference"
        );

        draw_field_pass(
            &egui_context,
            &mut reference_picker,
            &candidates,
            build_click_events(untouched_pass.field_rect.center()),
        );
        assert_eq!(
            reference_picker.open_field_key.as_deref(),
            Some("test.row"),
            "the click opens the dropdown"
        );

        // The dropdown's first frame is egui's invisible sizing pass, so the
        // rows are drawn from the frame after it.
        draw_field_pass(
            &egui_context,
            &mut reference_picker,
            &candidates,
            Vec::new(),
        );
        let open_pass = draw_field_pass(
            &egui_context,
            &mut reference_picker,
            &candidates,
            Vec::new(),
        );
        let row_rect = find_recorded_row_rect(&open_pass.elements, "materials/cube.material");
        assert_ne!(row_rect, Rect::NOTHING, "the open dropdown draws its rows");
        assert_ne!(
            find_recorded_row_rect(&open_pass.elements, "None"),
            Rect::NOTHING,
            "the dropdown offers None"
        );

        let row_focus_button_rect = find_icon_button_rects(&open_pass.elements, FOCUS_LABEL)
            .into_iter()
            .find(|rect| row_rect.contains(rect.center()))
            .expect("the row draws its focus button");
        let row_focus_press_pass = draw_field_pass(
            &egui_context,
            &mut reference_picker,
            &candidates,
            build_click_events(row_focus_button_rect.center()),
        );
        assert_eq!(
            row_focus_press_pass.action,
            Some(ReferenceAction::Focus(
                "materials/cube.material".to_string()
            ))
        );
        assert_eq!(
            reference_picker.open_field_key.as_deref(),
            Some("test.row"),
            "a focus leaves the dropdown open"
        );

        let pick_pass = draw_field_pass(
            &egui_context,
            &mut reference_picker,
            &candidates,
            build_click_events(row_rect.center()),
        );
        assert_eq!(
            pick_pass.action,
            Some(ReferenceAction::Pick("materials/cube.material".to_string()))
        );
        assert_eq!(
            reference_picker.open_field_key, None,
            "a pick closes the dropdown"
        );
    }

    /// The `None` row clears the reference, and the field's own clear button is
    /// disabled while the reference is unset.
    #[test]
    fn the_none_row_and_the_clear_button_clear_the_reference() {
        let egui_context = Context::default();
        crate::style::apply_current_theme(&egui_context);
        let candidates = [make_candidate("materials/cube.material", None)];
        let mut reference_picker = ReferencePickerState {
            open_field_key: Some("test.row".to_string()),
            search_text: String::new(),
        };
        draw_field_pass(
            &egui_context,
            &mut reference_picker,
            &candidates,
            Vec::new(),
        );
        let open_pass = draw_field_pass(
            &egui_context,
            &mut reference_picker,
            &candidates,
            Vec::new(),
        );
        let none_row_rect = find_recorded_row_rect(&open_pass.elements, "None");
        let clear_button_rect = find_icon_button_rects(&open_pass.elements, CLEAR_LABEL)[0];
        let field_focus_button_rect = find_icon_button_rects(&open_pass.elements, FOCUS_LABEL)[0];
        assert!(
            clear_button_rect.min.x >= field_focus_button_rect.right(),
            "the clear button is the row's last button: {clear_button_rect:?} after {field_focus_button_rect:?}"
        );
        let none_press_pass = draw_field_pass(
            &egui_context,
            &mut reference_picker,
            &candidates,
            build_click_events(none_row_rect.center()),
        );
        assert_eq!(none_press_pass.action, Some(ReferenceAction::Clear));
        assert_eq!(
            reference_picker.open_field_key, None,
            "a clear closes the dropdown"
        );

        let clear_press_pass = draw_field_pass(
            &egui_context,
            &mut reference_picker,
            &candidates,
            build_click_events(clear_button_rect.center()),
        );
        assert_eq!(
            clear_press_pass.action,
            Some(ReferenceAction::Clear),
            "the clear button clears the reference"
        );
        let unset_pass = draw_configured_field_pass(
            &egui_context,
            &mut reference_picker,
            &candidates,
            false,
            true,
            Some("materials/cube.material"),
            build_click_events(clear_button_rect.center()),
        );
        assert_eq!(
            unset_pass.action, None,
            "an unset reference has no clear button to press"
        );
    }

    /// A reference that cannot be cleared draws no clear button at all.
    #[test]
    fn a_reference_that_cannot_be_cleared_draws_no_x() {
        let egui_context = Context::default();
        crate::style::apply_current_theme(&egui_context);
        let candidates = [make_candidate("materials/cube.material", None)];
        let mut reference_picker = ReferencePickerState::default();
        let unclearable_pass = draw_configured_field_pass(
            &egui_context,
            &mut reference_picker,
            &candidates,
            true,
            false,
            Some("materials/cube.material"),
            Vec::new(),
        );
        assert!(
            find_icon_button_rects(&unclearable_pass.elements, CLEAR_LABEL).is_empty(),
            "a reference that cannot be cleared draws no X"
        );
        assert_eq!(
            find_icon_button_rects(&unclearable_pass.elements, FOCUS_LABEL).len(),
            1,
            "the field keeps its focus button"
        );
    }

    /// A row the caller marks as unpickable takes no click and keeps the
    /// dropdown open.
    #[test]
    fn an_unpickable_row_reports_nothing() {
        let egui_context = Context::default();
        crate::style::apply_current_theme(&egui_context);
        let candidates = [ReferenceCandidate {
            is_pickable: false,
            note: Some("Shipped with the engine, so its settings are read-only".to_string()),
            ..make_candidate("pill.preview.material", Some(ENGINE_GROUP))
        }];
        let mut reference_picker = ReferencePickerState {
            open_field_key: Some("test.row".to_string()),
            search_text: String::new(),
        };
        draw_field_pass(
            &egui_context,
            &mut reference_picker,
            &candidates,
            Vec::new(),
        );
        let open_pass = draw_field_pass(
            &egui_context,
            &mut reference_picker,
            &candidates,
            Vec::new(),
        );
        let row_rect = find_recorded_row_rect(&open_pass.elements, "pill.preview.material");
        let unpickable_press_pass = draw_field_pass(
            &egui_context,
            &mut reference_picker,
            &candidates,
            build_click_events(row_rect.center()),
        );
        assert_eq!(
            unpickable_press_pass.action, None,
            "an unpickable row takes no click"
        );
        assert_eq!(
            reference_picker.open_field_key.as_deref(),
            Some("test.row"),
            "the press landed on the row, not outside the dropdown"
        );
    }

    /// A press outside the dropdown closes it through the popup helper.
    #[test]
    fn a_press_outside_the_dropdown_closes_it() {
        let egui_context = Context::default();
        crate::style::apply_current_theme(&egui_context);
        let candidates = [make_candidate("materials/cube.material", None)];
        let mut reference_picker = ReferencePickerState {
            open_field_key: Some("test.row".to_string()),
            search_text: String::new(),
        };
        draw_field_pass(
            &egui_context,
            &mut reference_picker,
            &candidates,
            Vec::new(),
        );
        draw_field_pass(
            &egui_context,
            &mut reference_picker,
            &candidates,
            build_click_events(pos2(590.0, 310.0)),
        );
        assert_eq!(
            reference_picker.open_field_key, None,
            "a press away closes the dropdown"
        );
    }

    /// Every dropdown row is one rectangle as wide as the list, and every row
    /// name starts at the same x.
    #[test]
    fn every_dropdown_row_covers_the_lists_width() {
        let egui_context = Context::default();
        crate::style::apply_current_theme(&egui_context);
        let candidates = [
            make_candidate("materials/cube.material", None),
            make_candidate("pill.preview.material", Some(ENGINE_GROUP)),
        ];
        let open_pass = draw_open_dropdown(&egui_context, &candidates);
        let search_rect = find_recorded_element_rect(
            &open_pass.elements,
            ElementRole::TextField,
            "Search assets",
        );
        let row_rects = [
            find_recorded_row_rect(&open_pass.elements, "None"),
            find_recorded_row_rect(&open_pass.elements, "materials/cube.material"),
            find_recorded_row_rect(&open_pass.elements, "pill.preview.material"),
        ];
        for row_rect in row_rects {
            assert_eq!(
                (row_rect.min.x, row_rect.width()),
                (search_rect.min.x, search_rect.width()),
                "a row is as wide as the list: {row_rect:?} against {search_rect:?}"
            );
        }
        // The field paints the reference's name too, so only the names below it
        // are the rows'.
        let project_name_rects: Vec<Rect> =
            collect_painted_text_rects(&open_pass.shapes, "materials/cube.material")
                .into_iter()
                .filter(|name_rect| name_rect.top() >= open_pass.field_rect.bottom())
                .collect();
        let engine_name_rects =
            collect_painted_text_rects(&open_pass.shapes, "pill.preview.material");
        assert_eq!(
            project_name_rects.len(),
            1,
            "the project row paints its name once"
        );
        assert_eq!(
            engine_name_rects.len(),
            1,
            "the engine row paints its name once"
        );
        assert_eq!(
            project_name_rects[0].min.x, engine_name_rects[0].min.x,
            "both names start in one column"
        );
        assert!(
            project_name_rects[0].min.x > row_rects[1].min.x,
            "the name sits after the row's own left edge"
        );
    }

    /// Only the current value's row carries the selection fill, and it covers
    /// the whole row.
    #[test]
    fn the_current_row_carries_a_full_width_highlight() {
        let egui_context = Context::default();
        crate::style::apply_current_theme(&egui_context);
        let candidates = [
            ReferenceCandidate {
                is_current: true,
                ..make_candidate("materials/cube.material", None)
            },
            make_candidate("pill.preview.material", Some(ENGINE_GROUP)),
        ];
        let open_pass = draw_open_dropdown(&egui_context, &candidates);
        let current_row_rect =
            find_recorded_row_rect(&open_pass.elements, "materials/cube.material");
        let other_row_rect = find_recorded_row_rect(&open_pass.elements, "pill.preview.material");
        let none_row_rect = find_recorded_row_rect(&open_pass.elements, "None");
        let selection_filled_rects =
            collect_filled_rects(&open_pass.shapes, open_pass.selection_fill);
        assert!(
            selection_filled_rects.contains(&current_row_rect),
            "the current row is filled across its whole width: {selection_filled_rects:?}"
        );
        assert!(
            !selection_filled_rects.contains(&other_row_rect)
                && !selection_filled_rects.contains(&none_row_rect),
            "no other row is filled: {selection_filled_rects:?}"
        );
    }

    /// A group change draws its heading once, between the two groups, and the
    /// heading takes no press.
    #[test]
    fn a_group_change_draws_its_heading_once_between_the_groups() {
        let egui_context = Context::default();
        crate::style::apply_current_theme(&egui_context);
        let candidates = [
            make_candidate("materials/cube.material", None),
            make_candidate("pill.preview.material", Some(ENGINE_GROUP)),
        ];
        let open_pass = draw_open_dropdown(&egui_context, &candidates);
        let heading_rects = collect_painted_text_rects(&open_pass.shapes, ENGINE_GROUP);
        assert_eq!(heading_rects.len(), 1, "the group heading is painted once");
        // The field paints the reference's name too, so only the names below it
        // are the rows'.
        let project_name_rects: Vec<Rect> =
            collect_painted_text_rects(&open_pass.shapes, "materials/cube.material")
                .into_iter()
                .filter(|name_rect| name_rect.top() >= open_pass.field_rect.bottom())
                .collect();
        let engine_name_rects =
            collect_painted_text_rects(&open_pass.shapes, "pill.preview.material");
        assert!(
            heading_rects[0].min.y > project_name_rects[0].min.y
                && heading_rects[0].min.y < engine_name_rects[0].min.y,
            "the heading sits between the two groups: {heading_rects:?}"
        );

        let mut reference_picker = ReferencePickerState {
            open_field_key: Some("test.row".to_string()),
            search_text: String::new(),
        };
        draw_field_pass(
            &egui_context,
            &mut reference_picker,
            &candidates,
            Vec::new(),
        );
        let redrawn_pass = draw_field_pass(
            &egui_context,
            &mut reference_picker,
            &candidates,
            Vec::new(),
        );
        let redrawn_heading_rects = collect_painted_text_rects(&redrawn_pass.shapes, ENGINE_GROUP);
        let heading_press_pass = draw_field_pass(
            &egui_context,
            &mut reference_picker,
            &candidates,
            build_click_events(redrawn_heading_rects[0].center()),
        );
        assert_eq!(heading_press_pass.action, None, "a heading takes no press");
        assert_eq!(
            reference_picker.open_field_key.as_deref(),
            Some("test.row"),
            "the heading is inside the dropdown, so the press keeps it open"
        );
    }

    /// A field whose current reference has no focus target draws its focus
    /// button disabled, and a field with no reference draws none at all.
    #[test]
    fn the_fields_focus_button_follows_its_focus_target() {
        let egui_context = Context::default();
        crate::style::apply_current_theme(&egui_context);
        let candidates = [make_candidate("materials/cube.material", None)];
        let mut reference_picker = ReferencePickerState::default();
        let without_target_pass = draw_configured_field_pass(
            &egui_context,
            &mut reference_picker,
            &candidates,
            true,
            true,
            None,
            Vec::new(),
        );
        let focus_button_rects = find_icon_button_rects(&without_target_pass.elements, FOCUS_LABEL);
        assert_eq!(
            focus_button_rects.len(),
            1,
            "a set reference with no focus target keeps its focus button"
        );
        let disabled_focus_press_pass = draw_configured_field_pass(
            &egui_context,
            &mut reference_picker,
            &candidates,
            true,
            true,
            None,
            build_click_events(focus_button_rects[0].center()),
        );
        assert_eq!(
            disabled_focus_press_pass.action, None,
            "the disabled focus button reports nothing"
        );

        let unset_pass = draw_configured_field_pass(
            &egui_context,
            &mut reference_picker,
            &candidates,
            false,
            true,
            Some("materials/cube.material"),
            Vec::new(),
        );
        assert!(
            find_icon_button_rects(&unset_pass.elements, FOCUS_LABEL).is_empty(),
            "an unset reference has no focus button"
        );
    }

    /// A row with no focus target keeps the focus button column empty, so its
    /// name lines up with a row that has one, and a press there picks nothing.
    #[test]
    fn a_row_without_a_focus_target_keeps_its_column_empty() {
        let reference_metrics = crate::style::editor_tokens().reference_field;
        let egui_context = Context::default();
        crate::style::apply_current_theme(&egui_context);
        let candidates = [
            make_candidate("materials/cube.material", None),
            ReferenceCandidate {
                focus_key: None,
                ..make_candidate("pill.preview.material", Some(ENGINE_GROUP))
            },
        ];
        let mut reference_picker = ReferencePickerState {
            open_field_key: Some("test.row".to_string()),
            search_text: String::new(),
        };
        draw_field_pass(
            &egui_context,
            &mut reference_picker,
            &candidates,
            Vec::new(),
        );
        let open_pass = draw_field_pass(
            &egui_context,
            &mut reference_picker,
            &candidates,
            Vec::new(),
        );
        let focusable_row_rect =
            find_recorded_row_rect(&open_pass.elements, "materials/cube.material");
        let unfocusable_row_rect =
            find_recorded_row_rect(&open_pass.elements, "pill.preview.material");
        let row_rects = [focusable_row_rect, unfocusable_row_rect];
        let row_focus_button_rects: Vec<Rect> =
            find_icon_button_rects(&open_pass.elements, FOCUS_LABEL)
                .into_iter()
                .filter(|button_rect| {
                    row_rects
                        .iter()
                        .any(|row_rect| row_rect.contains(button_rect.center()))
                })
                .collect();
        assert_eq!(
            row_focus_button_rects.len(),
            1,
            "only the row with a focus target draws a button: {row_focus_button_rects:?}"
        );
        assert!(
            focusable_row_rect.contains(row_focus_button_rects[0].center()),
            "the row's focus button is the row that has one"
        );
        // The field paints the reference's name too, so only the names below it
        // are the rows'.
        let project_name_rects: Vec<Rect> =
            collect_painted_text_rects(&open_pass.shapes, "materials/cube.material")
                .into_iter()
                .filter(|name_rect| name_rect.top() >= open_pass.field_rect.bottom())
                .collect();
        let engine_name_rects =
            collect_painted_text_rects(&open_pass.shapes, "pill.preview.material");
        assert_eq!(
            project_name_rects[0].min.x, engine_name_rects[0].min.x,
            "the reserved column keeps every name in one column"
        );

        let empty_column_rect = egui::Rect::from_min_max(
            egui::pos2(
                unfocusable_row_rect.right() - reference_metrics.side_button_width,
                unfocusable_row_rect.top(),
            ),
            egui::pos2(unfocusable_row_rect.right(), unfocusable_row_rect.bottom()),
        );
        let empty_column_press_pass = draw_field_pass(
            &egui_context,
            &mut reference_picker,
            &candidates,
            build_click_events(empty_column_rect.center()),
        );
        assert_eq!(
            empty_column_press_pass.action, None,
            "the empty column picks nothing"
        );
        assert_eq!(
            reference_picker.open_field_key.as_deref(),
            Some("test.row"),
            "the empty column is inside the row, so the press keeps the list open"
        );
    }

    /// The Refused preview paints the refused drop border over the field.
    #[test]
    fn the_refused_preview_paints_the_drop_border() {
        let egui_context = Context::default();
        style::apply_current_theme(&egui_context);
        let mut reference_picker = ReferencePickerState::default();
        let candidates: Vec<ReferenceCandidate<u32>> = Vec::new();
        let mut field_rect = Rect::NOTHING;
        let mut frame_output = egui_context.run_ui(
            RawInput {
                screen_rect: Some(screen_rect()),
                ..RawInput::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let outcome = draw_reference_field_in_state(
                        ui,
                        ReferenceField {
                            field_id: egui::Id::new(
                                "pill_editor_core.reference_field_preview_test",
                            ),
                            field_key: "preview.row",
                            displayed_value: ReferenceValue {
                                text: "materials/cube.material",
                                icon: Icon::Sphere,
                                is_muted: false,
                                is_set: true,
                                is_clearable: false,
                                focus_key: None,
                            },
                            focus_icon: Icon::FileMagnifyingGlass,
                            search_hint: "Search assets",
                            has_none_row: true,
                            candidates: &candidates,
                            side_button: None,
                            drop_handler: None,
                        },
                        &mut reference_picker,
                        &mut Vec::new(),
                        crate::preview::PreviewState::Refused,
                    );
                    field_rect = outcome.field_response.rect;
                });
            },
        );
        frame_output.textures_delta.clear();
        assert!(
            frame_output
                .shapes
                .iter()
                .any(|clipped_shape| match &clipped_shape.shape {
                    egui::Shape::Rect(rect_shape) => {
                        rect_shape.rect == field_rect && rect_shape.stroke.color == style::danger()
                    }
                    _ => false,
                }),
            "the refused preview did not paint the danger border"
        );
    }
}
