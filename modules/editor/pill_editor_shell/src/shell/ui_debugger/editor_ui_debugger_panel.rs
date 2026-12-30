//! The Editor UI Debugger tab: whether the debugger is on, its picker and the
//! element it has pinned.
//!
//! # Responsibilities
//!
//! - [`draw_editor_ui_debugger_panel`]: draws the debugger's state and its
//!   controls (the Turn on and Turn off buttons and the Pick an element
//!   toggle, which Escape cancels), then three foldable sections: the pinned
//!   element and its parent containers as selectable entries, the details of
//!   the selected entry and the style in effect.
//! - [`draw_debugger_entry_row`]: one entry as a row in columns - its role, the
//!   helper that drew it, its rectangle and its source line.
//! - [`build_debugger_entries`]: the pinned element and its parent containers
//!   as the tab's entries, each with the helper that drew it.
//! - [`log_ui_debugger_state`]: the one `editor ui debugger` line every
//!   control that flips the state logs.
//!
//! # Design
//!
//! The tab draws from [`EditorUiDebugger`], the session value the View menu,
//! F12 and the scripted channel flip, so every control shows the state the
//! picker and the overlay work from. The tab has no scroll area of its own:
//! the dock wraps every tab body in one.
//!
//! The details below the entry list follow the selected entry. Walking up
//! from a control to the row that holds it gives the row's own call site, the
//! shared helper that drew it, and a button that opens each line.
//!
//! The globs below are absolute paths, so a patch crate resolves them too.

// Current crate
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
use pill_editor_shell::shell::*;

// =============================================================================
// Constants
// =============================================================================

/// The section key of the pinned element's entry list.
pub const DEBUGGER_ENTRIES_SECTION: &str = "ui_debugger.entries";

/// The section key of the selected entry's details.
pub const DEBUGGER_DETAILS_SECTION: &str = "ui_debugger.details";

/// The section key of the style in effect.
pub const DEBUGGER_STYLE_SECTION: &str = "ui_debugger.style";

// =============================================================================
// Types
// =============================================================================

/// One entry the tab lists: the pinned element or one of its parent
/// containers.
#[derive(Clone, Debug)]
pub struct DebuggerEntry {
    /// The name the list prints in its label column: `element` for the pinned
    /// element, the container's role for a parent.
    pub role_name: String,
    /// The element's label or the container's name.
    pub name: String,
    /// The entry's rectangle.
    pub rect: egui::Rect,
    /// The line that called the helper that drew the entry.
    pub source_location: Option<SourceLocation>,
    /// The helper that drew the entry.
    pub drawn_by: Option<HelperOrigin>,
    /// A frame's inner and outer margins, when the entry is a frame.
    pub frame_margins: Option<(egui::Margin, egui::Margin)>,
}

// =============================================================================
// Free Functions
// =============================================================================

/// Draws the Editor UI Debugger tab.
///
/// While the debugger is off the tab says so and offers the one control that
/// turns it on. While it is on, the Pick button arms or cancels the picker and
/// the tab shows the pinned element, or says nothing is pinned yet.
#[pill_hot_fn]
pub fn draw_editor_ui_debugger_panel(
    ui: &mut egui::Ui,
    editor_ui_debugger: &mut EditorUiDebugger,
    shell_requests: &mut ShellRequests,
    sections: &mut section::SectionSession,
) {
    let debugger_metrics = style::editor_tokens().ui_debugger;
    // Step 1: The state and its controls.
    ui.add_space(debugger_metrics.body_padding);
    if !editor_ui_debugger.enabled {
        rows::draw_caption(ui, "The debugger is off.");
        ui.add_space(debugger_metrics.block_gap);
        let is_turned_on = ui
            .horizontal(|ui| {
                ui.add_space(debugger_metrics.side_padding);
                draw_debugger_button(ui, icons::Icon::Power, "Turn on", false)
            })
            .inner;
        if is_turned_on {
            editor_ui_debugger.set_enabled(true);
            log_ui_debugger_state(editor_ui_debugger);
        }
        return;
    }
    draw_debugger_controls(ui, editor_ui_debugger);
    let Some(pinned) = editor_ui_debugger.pinned_element.clone() else {
        return;
    };
    // Step 2: What is pinned: its role as a tag, then its name.
    draw_pinned_title(ui, &pinned);
    // Step 3: The element and its containers, one selectable entry each.
    let listed_entries = build_debugger_entries(&pinned);
    log_debugger_entries(&listed_entries);
    let level_noun = if listed_entries.len() == 1 {
        "level"
    } else {
        "levels"
    };
    let level_count = format!("{} {level_noun}", listed_entries.len());
    let is_collapsed = sections.is_section_collapsed(DEBUGGER_ENTRIES_SECTION);
    let header = section::draw_summarized_section_header(
        ui,
        DEBUGGER_ENTRIES_SECTION,
        "Element and Containers",
        None,
        Some(icons::Icon::Stack),
        &level_count,
        is_collapsed,
    );
    section::apply_section_click(&header, sections, DEBUGGER_ENTRIES_SECTION);
    if !is_collapsed {
        draw_debugger_entries(ui, &listed_entries, editor_ui_debugger);
    }
    ui.add_space(style::editor_tokens().section.bottom_gap);
    // Step 4: The selected entry's details.
    let selected_entry = listed_entries
        .get(editor_ui_debugger.selected_entry_index)
        .or_else(|| listed_entries.first());
    if let Some(selected_entry) = selected_entry {
        section::draw_section_with_note(
            ui,
            sections,
            DEBUGGER_DETAILS_SECTION,
            &format_role_words(&selected_entry.role_name),
            Some(selected_entry.name.as_str()),
            Some(icons::Icon::BoundingBox),
            &mut |ui| draw_entry_details(ui, selected_entry, shell_requests),
        );
    }
    // Step 5: The style the pinned element was drawn with.
    if let Some(style_snapshot) = editor_ui_debugger.style_snapshot.as_ref() {
        section::draw_section(
            ui,
            sections,
            DEBUGGER_STYLE_SECTION,
            "Style in Effect",
            Some(icons::Icon::SlidersHorizontal),
            &mut |ui| draw_style_details(ui, style_snapshot),
        );
    }
}

/// Draws one of the tab's buttons, as tall as a field. `is_on` marks a toggle
/// that is on. Returns whether it was clicked.
#[track_caller]
pub fn draw_debugger_button(
    ui: &mut egui::Ui,
    icon: icons::Icon,
    label: &str,
    is_on: bool,
) -> bool {
    let editor_tokens = style::editor_tokens();
    icons::add_icon_button(
        ui,
        icons::IconButton::new(icon, label)
            .icon_size(editor_tokens.icons.field)
            .fixed_height(editor_tokens.field.height)
            .active(is_on),
    )
    .clicked()
}

/// Draws the controls of a debugger that is on: the picker's toggle, the Turn
/// off button and, under them, what a click does.
pub fn draw_debugger_controls(ui: &mut egui::Ui, editor_ui_debugger: &mut EditorUiDebugger) {
    let debugger_metrics = style::editor_tokens().ui_debugger;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = debugger_metrics.side_padding;
        ui.add_space(debugger_metrics.side_padding);
        let pick_label = if editor_ui_debugger.picking {
            "Picking... (Esc cancels)"
        } else {
            "Pick an element"
        };
        if draw_debugger_button(
            ui,
            icons::Icon::Cursor,
            pick_label,
            editor_ui_debugger.picking,
        ) {
            if editor_ui_debugger.picking {
                editor_ui_debugger.cancel_pick();
            } else {
                editor_ui_debugger.begin_pick();
            }
            log_ui_debugger_state(editor_ui_debugger);
        }
        if draw_debugger_button(ui, icons::Icon::Power, "Turn off", false) {
            editor_ui_debugger.set_enabled(false);
            log_ui_debugger_state(editor_ui_debugger);
        }
    });
    ui.add_space(debugger_metrics.hint_gap);
    rows::draw_caption(
        ui,
        "Click any control in the editor to pin it. Ctrl+click opens its line.",
    );
    ui.add_space(debugger_metrics.side_padding);
}

/// Draws the row that names the pinned element: its role as a tag and its
/// label after it.
pub fn draw_pinned_title(ui: &mut egui::Ui, pinned_element: &RecordedElement) {
    let debugger_metrics = style::editor_tokens().ui_debugger;
    let role_words = format_role_words(pinned_element.role.name());
    let name_text_style =
        style::resolve_named_text_style(ui.style(), style::ENTITY_NAME_TEXT_STYLE);
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), debugger_metrics.title_height),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_min_height(debugger_metrics.title_height);
            ui.add_space(debugger_metrics.side_padding);
            tag::add_tag(ui, tag::Tag::new(&role_words));
            ui.add(
                egui::Label::new(
                    egui::RichText::new(pinned_element.label.as_deref().unwrap_or(""))
                        .text_style(name_text_style)
                        .color(style::text_strong()),
                )
                .truncate(),
            );
        },
    );
}

/// Logs one `ui debugger row` line per entry, with its rectangle and the line
/// that drew it.
pub fn log_debugger_entries(listed_entries: &[DebuggerEntry]) {
    for (index, listed_entry) in listed_entries.iter().enumerate() {
        let source_location = listed_entry.source_location.as_ref();
        pill_core::debug!(
            target: telemetry_target::EDITOR,
            index,
            role = listed_entry.role_name.as_str(),
            x = listed_entry.rect.min.x,
            y = listed_entry.rect.min.y,
            width = listed_entry.rect.width(),
            height = listed_entry.rect.height(),
            file = source_location.map_or("", |source| source.file.as_str()),
            line = source_location.map_or(0, |source| source.line),
            drawn_by = listed_entry.drawn_by.map_or("", |origin| origin.name),
            "ui debugger row"
        );
    }
}

/// Draws the entry list and selects the entry a click landed on.
pub fn draw_debugger_entries(
    ui: &mut egui::Ui,
    listed_entries: &[DebuggerEntry],
    editor_ui_debugger: &mut EditorUiDebugger,
) {
    ui.add_space(style::editor_tokens().ui_debugger.body_padding);
    let mut clicked_entry_index = None;
    style::draw_in_list_row_style(ui, |ui| {
        for (index, listed_entry) in listed_entries.iter().enumerate() {
            let is_selected = index == editor_ui_debugger.selected_entry_index;
            if draw_debugger_entry_row(ui, index, listed_entry, is_selected).clicked() {
                clicked_entry_index = Some(index);
            }
        }
    });
    if let Some(index) = clicked_entry_index {
        editor_ui_debugger.select_entry(index);
    }
}

/// Draws one entry as a row across the panel, its texts in four columns: the
/// role, the helper that drew it, its position and size, and the file and line
/// that called the helper, with the whole path in its tooltip.
pub fn draw_debugger_entry_row(
    ui: &mut egui::Ui,
    entry_index: usize,
    debugger_entry: &DebuggerEntry,
    is_selected: bool,
) -> egui::Response {
    let debugger_metrics = style::editor_tokens().ui_debugger;
    let row_height = style::editor_metrics().list_row_height;
    let (content_rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), row_height),
        egui::Sense::hover(),
    );
    let row_rect = section::expand_to_panel_width(ui, content_rect);
    let row_response = widgets::record_response(
        ElementRole::ListRow,
        Some(debugger_entry.role_name.as_str()),
        ui.interact(
            content_rect,
            ui.id().with(("ui_debugger.entry", entry_index)),
            egui::Sense::click(),
        ),
    );
    // Step 1: The row's fill, edge to edge.
    let panel_painter = section::build_panel_painter(ui);
    if is_selected {
        panel_painter.rect_filled(row_rect, 0.0, style::selection());
        let mut bar_ui = ui.new_child(egui::UiBuilder::new().max_rect(row_rect));
        bar_ui.set_clip_rect(panel_painter.clip_rect());
        style::paint_selected_row_bar(&bar_ui, row_rect);
    } else if row_response.hovered() {
        panel_painter.rect_filled(row_rect, 0.0, style::panel_raised());
    }
    // Step 2: The columns. The rectangle's column takes what the others leave.
    let role_left = row_rect.left() + debugger_metrics.entry_left_padding;
    let helper_left = role_left + debugger_metrics.role_column_width + debugger_metrics.column_gap;
    let rect_left =
        helper_left + debugger_metrics.helper_column_width + debugger_metrics.column_gap;
    let source_right = row_rect.right() - debugger_metrics.entry_right_padding;
    let source_left = source_right - debugger_metrics.source_column_width;
    let build_column_rect = |left: f32, right: f32| {
        egui::Rect::from_x_y_ranges(left..=right.max(left), row_rect.y_range())
    };
    let (role_color, value_color) = if is_selected {
        (style::text_strong(), style::text_strong())
    } else {
        (style::text_muted(), style::text())
    };
    let label_text_style = style::resolve_named_text_style(ui.style(), style::LABEL_TEXT_STYLE);
    let cell_layout = egui::Layout::left_to_right(egui::Align::Center);
    draw_entry_cell(
        ui,
        build_column_rect(role_left, helper_left - debugger_metrics.column_gap),
        cell_layout,
        egui::RichText::new(format_role_words(&debugger_entry.role_name))
            .text_style(label_text_style)
            .color(role_color),
    );
    draw_entry_cell(
        ui,
        build_column_rect(helper_left, rect_left - debugger_metrics.column_gap),
        cell_layout,
        egui::RichText::new(debugger_entry.drawn_by.map_or("-", |origin| origin.name))
            .color(value_color),
    );
    draw_entry_cell(
        ui,
        build_column_rect(rect_left, source_left - debugger_metrics.column_gap),
        cell_layout,
        egui::RichText::new(format!(
            "{}   {}",
            format_position(debugger_entry.rect.min),
            format_size(debugger_entry.rect.size())
        ))
        .color(value_color),
    );
    if let Some(source) = find_source_line(debugger_entry) {
        let source_response = draw_entry_cell(
            ui,
            build_column_rect(source_left.max(rect_left), source_right),
            egui::Layout::right_to_left(egui::Align::Center),
            egui::RichText::new(format_file_line(source))
                .small()
                .color(style::text_muted()),
        );
        tooltip::on_hover_text(source_response, source.target());
    }
    row_response
}

/// Draws one column's text of an entry row in `cell_rect`, cut at the column's
/// end.
pub fn draw_entry_cell(
    ui: &mut egui::Ui,
    cell_rect: egui::Rect,
    cell_layout: egui::Layout,
    cell_text: egui::RichText,
) -> egui::Response {
    let mut cell_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(cell_rect)
            .layout(cell_layout),
    );
    cell_ui.add(
        egui::Label::new(cell_text)
            .selectable(false)
            .truncate()
            .show_tooltip_when_elided(false),
    )
}

/// Draws the selected entry's details: its position and size, the line that
/// called its helper, the helper itself and, for a frame, its margins.
pub fn draw_entry_details(
    ui: &mut egui::Ui,
    debugger_entry: &DebuggerEntry,
    shell_requests: &mut ShellRequests,
) {
    ui.add_space(style::editor_tokens().ui_debugger.body_padding);
    draw_detail_row(ui, "Rect", &format_position(debugger_entry.rect.min), None);
    draw_detail_row(ui, "Size", &format_size(debugger_entry.rect.size()), None);
    match find_source_line(debugger_entry) {
        Some(source) => draw_source_row(
            ui,
            "Source",
            &format_file_line(source),
            source,
            shell_requests,
        ),
        None => draw_detail_row(
            ui,
            "Source",
            "None",
            Some("No line called a helper for it, so there is no line to open"),
        ),
    }
    match debugger_entry.drawn_by {
        Some(origin) => draw_source_row(
            ui,
            "Helper",
            origin.name,
            &origin.location(),
            shell_requests,
        ),
        None => draw_detail_row(
            ui,
            "Helper",
            "None",
            Some("Resolved to no helper, so there is no line to open"),
        ),
    }
    if let Some((inner_margin, outer_margin)) = debugger_entry.frame_margins {
        draw_detail_row(ui, "Inner Margin", &format_margin(inner_margin), None);
        draw_detail_row(ui, "Outer Margin", &format_margin(outer_margin), None);
    }
}

/// Draws one row of the details: its label, `value_text` and, after it, `note`
/// small and muted.
pub fn draw_detail_row(ui: &mut egui::Ui, label: &str, value_text: &str, note: Option<&str>) {
    let label_width = style::editor_tokens().ui_debugger.detail_label_width;
    rows::draw_row_in(ui, label_width, label, None, &mut |ui| {
        ui.label(value_text);
        if let Some(note) = note {
            let note_text = egui::RichText::new(note).small().color(style::text_muted());
            ui.add(egui::Label::new(note_text).truncate());
        }
    });
}

/// Draws the style the pinned element was drawn with: the sizes, then each
/// colour as a swatch and its code.
pub fn draw_style_details(ui: &mut egui::Ui, style_snapshot: &UiStyleSnapshot) {
    let debugger_metrics = style::editor_tokens().ui_debugger;
    ui.add_space(debugger_metrics.body_padding);
    for (label, size_text) in style_snapshot.list_sizes() {
        draw_detail_row(ui, label, &size_text, None);
    }
    for (label, color) in style_snapshot.list_colors() {
        rows::draw_row_in(
            ui,
            debugger_metrics.detail_label_width,
            label,
            None,
            &mut |ui| {
                ui.spacing_mut().item_spacing.x = debugger_metrics.swatch_gap;
                let (swatch_rect, _) = ui.allocate_exact_size(
                    egui::Vec2::splat(debugger_metrics.swatch_size),
                    egui::Sense::hover(),
                );
                ui.painter().rect(
                    swatch_rect,
                    debugger_metrics.swatch_corner_radius,
                    color,
                    egui::Stroke::new(
                        style::editor_tokens().field.border_width,
                        style::icon_disabled(),
                    ),
                    egui::StrokeKind::Inside,
                );
                ui.label(format_color_code(color));
            },
        );
    }
}

/// Returns the line that called the helper that drew `debugger_entry`, or
/// `None` when the entry names no file or no line to open.
#[must_use]
pub fn find_source_line(debugger_entry: &DebuggerEntry) -> Option<&SourceLocation> {
    debugger_entry
        .source_location
        .as_ref()
        .filter(|source| source.line > 0 && !source.file.is_empty())
}

/// Returns a role's wire name as words: `label-cell` becomes `Label Cell`.
#[must_use]
pub fn format_role_words(role_name: &str) -> String {
    labels::format_display_label(&role_name.replace('-', " "))
}

/// Returns the file's own name and the line, as `systems_panel.rs:61`.
#[must_use]
pub fn format_file_line(source_location: &SourceLocation) -> String {
    let short_text = source_location.to_short_text();
    match short_text.rsplit_once('/') {
        Some((_, file_line)) => file_line.to_owned(),
        None => short_text,
    }
}

/// Lists the pinned element and its parent containers as the tab's entries:
/// the element first, then the containers innermost outwards.
#[must_use]
pub fn build_debugger_entries(pinned_element: &RecordedElement) -> Vec<DebuggerEntry> {
    let mut listed_rows = Vec::with_capacity(pinned_element.parents.len() + 1);
    listed_rows.push(DebuggerEntry {
        role_name: String::from("element"),
        name: pinned_element
            .label
            .clone()
            .unwrap_or_else(|| pinned_element.role.name().to_string()),
        rect: pinned_element.rect,
        source_location: Some(pinned_element.source.clone()),
        drawn_by: pinned_element.drawn_by,
        frame_margins: None,
    });
    for parent in &pinned_element.parents {
        listed_rows.push(DebuggerEntry {
            role_name: parent.role.name().to_string(),
            name: parent.name.clone(),
            rect: parent.rect,
            source_location: parent.source.clone(),
            drawn_by: parent.drawn_by,
            frame_margins: (parent.role == ElementRole::Frame)
                .then_some((parent.inner_margin, parent.outer_margin)),
        });
    }
    listed_rows
}

/// Draws one details row that names a line of code: `value_text`, the line's
/// short path small and muted and, on native builds, the button that asks the
/// executable to open it.
pub fn draw_source_row(
    ui: &mut egui::Ui,
    row_label: &str,
    value_text: &str,
    source_location: &SourceLocation,
    shell_requests: &mut ShellRequests,
) {
    let editor_tokens = style::editor_tokens();
    #[cfg_attr(target_arch = "wasm32", allow(unused_mut))]
    let mut open_requested = false;
    rows::draw_row_in(
        ui,
        editor_tokens.ui_debugger.detail_label_width,
        row_label,
        None,
        &mut |ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                #[cfg(not(target_arch = "wasm32"))]
                {
                    let open_button = icons::IconButton::new(icons::Icon::ArrowSquareOut, "")
                        .icon_size(editor_tokens.icons.field);
                    open_requested = tooltip::on_hover_text(
                        icons::add_icon_button(ui, open_button),
                        "Open this line in the code editor.",
                    )
                    .clicked();
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.label(value_text);
                    let path_text = egui::RichText::new(source_location.to_short_text())
                        .small()
                        .color(style::text_muted());
                    tooltip::on_hover_text(
                        ui.add(
                            egui::Label::new(path_text)
                                .truncate()
                                .show_tooltip_when_elided(false),
                        ),
                        source_location.target(),
                    );
                });
            });
        },
    );
    #[cfg(not(target_arch = "wasm32"))]
    if open_requested {
        queue_open_location(source_location, shell_requests);
    }
    #[cfg(target_arch = "wasm32")]
    let _ = shell_requests;
}

/// Queues one source line for the executable to open in its configured code
/// editor, and logs the request.
///
/// Returns `false` when the source location has no file or no line, so there
/// is nothing to open.
pub fn queue_open_location(
    source_location: &SourceLocation,
    shell_requests: &mut ShellRequests,
) -> bool {
    if source_location.line == 0 || source_location.file.is_empty() {
        return false;
    }
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        file = source_location.file.as_str(),
        line = source_location.line,
        "ui debugger source open"
    );
    shell_requests.open_source = Some(source_location.clone());
    true
}

/// Logs the `editor ui debugger` line for a control that flipped the state.
pub fn log_ui_debugger_state(editor_ui_debugger: &EditorUiDebugger) {
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        state = editor_ui_debugger.state_name(),
        picking = editor_ui_debugger.picking,
        "editor ui debugger"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::test_support::*;

    /// Runs one pass over the debugger tab.
    fn draw(editor_ui_debugger: &mut EditorUiDebugger, shell_requests: &mut ShellRequests) {
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut frame_output = egui_context.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                draw_editor_ui_debugger_panel(
                    ui,
                    editor_ui_debugger,
                    shell_requests,
                    &mut section::SectionSession::default(),
                );
            });
        });
        frame_output.textures_delta.clear();
    }

    fn add_icon_button_origin() -> HelperOrigin {
        HelperOrigin::new(
            "add_icon_button",
            "modules/editor/pill_editor_core/src/icons.rs",
            466,
        )
    }

    fn row_in_origin() -> HelperOrigin {
        HelperOrigin::new(
            "row_in",
            "modules/editor/pill_editor_shell/src/shell/common/rows.rs",
            225,
        )
    }

    fn build_pinned_element(element_source_location: SourceLocation) -> RecordedElement {
        let mut row = RecordedContainer::new(
            ElementRole::Row,
            "Strength".to_string(),
            Some(source_location()),
            Some(row_in_origin()),
        );
        row.rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(200.0, 24.0));
        let mut frame =
            RecordedContainer::new(ElementRole::Frame, "section".to_string(), None, None);
        frame.rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(200.0, 100.0));
        frame.inner_margin = egui::Margin::symmetric(4, 2);
        frame.outer_margin = egui::Margin::same(3);
        RecordedElement {
            rect: egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(80.0, 24.0)),
            role: ElementRole::IconButton,
            label: Some("on".to_string()),
            source: element_source_location,
            drawn_by: Some(add_icon_button_origin()),
            parents: vec![row, frame],
            view_index: 0,
        }
    }

    fn source_location() -> SourceLocation {
        SourceLocation {
            file: "modules/editor/pill_editor_shell/src/shell/panels/systems_panel.rs".to_string(),
            line: 61,
        }
    }

    #[test]
    fn the_debugger_tab_draws_off_and_on() {
        let mut debugger = EditorUiDebugger::default();
        let mut requests = ShellRequests::default();
        draw(&mut debugger, &mut requests);
        debugger.set_enabled(true);
        draw(&mut debugger, &mut requests);
        debugger.begin_pick();
        draw(&mut debugger, &mut requests);
        debugger.pin(
            build_pinned_element(source_location()),
            UiStyleSnapshot::capture(&egui::Style::default()),
        );
        draw(&mut debugger, &mut requests);
        debugger.select_entry(1);
        draw(&mut debugger, &mut requests);
    }

    #[test]
    fn the_entries_name_the_helper_that_drew_each_one() {
        let recorded = build_pinned_element(source_location());
        let listed_rows = build_debugger_entries(&recorded);
        assert_eq!(listed_rows.len(), 3, "the element and its two containers");
        assert_eq!(listed_rows[0].role_name, "element");
        assert_eq!(
            listed_rows[0].drawn_by.map(|origin| origin.name),
            Some("add_icon_button")
        );
        assert_eq!(
            find_source_line(&listed_rows[0]).map(format_file_line),
            Some("systems_panel.rs:61".to_string())
        );
        assert_eq!(listed_rows[1].role_name, "row");
        assert_eq!(
            listed_rows[1].drawn_by.map(|origin| origin.name),
            Some("row_in"),
            "the row names the shared helper that drew it"
        );
        assert_eq!(
            listed_rows[1]
                .source_location
                .as_ref()
                .map(|source| source.to_short_text()),
            Some("shell/panels/systems_panel.rs:61".to_string())
        );
        assert!(listed_rows[1].frame_margins.is_none());
        assert_eq!(listed_rows[2].role_name, "frame");
        assert!(
            listed_rows[2].frame_margins.is_some(),
            "a frame lists its margins"
        );
    }

    /// A role's wire name is shown as words.
    #[test]
    fn a_role_is_shown_as_words() {
        assert_eq!(format_role_words("label-cell"), "Label Cell");
        assert_eq!(format_role_words("row"), "Row");
    }

    #[test]
    fn a_pin_without_a_helper_line_draws_and_queues_nothing() {
        let mut debugger = EditorUiDebugger::default();
        let mut requests = ShellRequests::default();
        debugger.set_enabled(true);
        debugger.pin(
            build_pinned_element(SourceLocation {
                file: String::new(),
                line: 0,
            }),
            UiStyleSnapshot::capture(&egui::Style::default()),
        );
        draw(&mut debugger, &mut requests);
        assert!(
            !queue_open_location(
                &debugger
                    .pinned_element
                    .as_ref()
                    .expect("the pin is held")
                    .source,
                &mut requests
            ),
            "a pin with no line has nothing to open"
        );
        assert!(requests.open_source.is_none());
    }

    #[test]
    fn opening_a_pinned_element_queues_its_line() {
        let mut requests = ShellRequests::default();
        let recorded = build_pinned_element(source_location());
        assert!(queue_open_location(&recorded.source, &mut requests));
        assert_eq!(requests.open_source, Some(source_location()));
    }

    #[test]
    fn opening_a_helper_queues_the_helpers_own_line() {
        let mut requests = ShellRequests::default();
        let origin = row_in_origin();
        assert!(queue_open_location(&origin.location(), &mut requests));
        assert_eq!(
            requests.open_source.map(|source| source.to_short_text()),
            Some("shell/common/rows.rs:225".to_string())
        );
    }

    /// An icon button added through the helper records the button and the line
    /// that called it.
    #[test]
    fn the_icon_button_helper_records_the_button_it_adds() {
        let mut debugger = EditorUiDebugger::default();
        debugger.set_enabled(true);
        let egui_context = egui::Context::default();
        let mut fonts = egui::FontDefinitions::default();
        icons::append_font_definitions(&mut fonts);
        egui_context.set_fonts(fonts);
        begin_pass(&debugger);
        let button_line = line!() + 2;
        run_pass(&egui_context, &mut |ui| {
            icons::add_icon_button(
                ui,
                icons::IconButton::new(icons::Icon::Trash, "Delete Entity"),
            );
        });
        end_pass(&mut debugger);

        assert_eq!(debugger.elements.len(), 1);
        assert_eq!(debugger.elements[0].role, ElementRole::IconButton);
        assert_eq!(debugger.elements[0].label.as_deref(), Some("Delete Entity"));
        assert_eq!(debugger.elements[0].source.line, button_line);
        assert_eq!(
            debugger.elements[0].drawn_by.map(|origin| origin.name),
            Some("add_icon_button"),
            "the button names the helper that added it"
        );
        assert!(debugger.elements[0].rect.width() > 0.0);
    }
}
