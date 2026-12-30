//! The Editor UI Debugger tab: whether the debugger is on, its picker and the
//! element it has pinned.
//!
//! # Responsibilities
//!
//! - [`draw_editor_ui_debugger_panel`]: draws the debugger's state and its
//!   controls (the Turn on and Turn off buttons and the Pick an element
//!   toggle, which Escape cancels), the pinned element and its parent
//!   containers as selectable entries, and the details of the selected entry.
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
//! shared helper that drew it, and an Open button for each.
//!
//! The globs below are absolute paths, so a patch crate resolves them too.

// Current crate
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
use pill_editor_shell::shell::*;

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
) {
    let row_metrics = style::editor_metrics();
    ui.heading("Editor UI Debugger");
    ui.label(
        egui::RichText::new(
            "Inspect the editor's own UI: pick an element and read its layout and the line of code that drew it.",
        )
        .weak(),
    );
    ui.add_space(style::editor_tokens().ui_debugger.block_gap);
    if !editor_ui_debugger.enabled {
        ui.label(egui::RichText::new("The debugger is off.").weak());
        if ui.button("Turn on").clicked() {
            editor_ui_debugger.set_enabled(true);
            log_ui_debugger_state(editor_ui_debugger);
        }
        return;
    }
    style::draw_tool_row(ui, |ui| {
        let pick_label = if editor_ui_debugger.picking {
            "Picking... (Esc cancels)"
        } else {
            "Pick an element"
        };
        if ui
            .add(egui::Button::selectable(
                editor_ui_debugger.picking,
                pick_label,
            ))
            .clicked()
        {
            if editor_ui_debugger.picking {
                editor_ui_debugger.cancel_pick();
            } else {
                editor_ui_debugger.begin_pick();
            }
            log_ui_debugger_state(editor_ui_debugger);
        }
        if ui.button("Turn off").clicked() {
            editor_ui_debugger.set_enabled(false);
            log_ui_debugger_state(editor_ui_debugger);
        }
    });
    ui.add_space(style::editor_tokens().ui_debugger.block_gap);
    let Some(pinned) = editor_ui_debugger.pinned_element.clone() else {
        let hint = if editor_ui_debugger.picking {
            "Click any control in the editor to pin it. Ctrl+click opens its line."
        } else {
            "Nothing is pinned yet: press Pick an element, then click a control in the editor."
        };
        ui.label(egui::RichText::new(hint).weak());
        return;
    };
    ui.label(
        egui::RichText::new(format!(
            "{} {}",
            pinned.role.name(),
            pinned.label.as_deref().unwrap_or("")
        ))
        .strong(),
    );
    ui.add_space(style::editor_tokens().ui_debugger.block_gap);
    ui.label(egui::RichText::new("Element and containers").strong());
    let listed_rows = build_debugger_entries(&pinned);
    let mut clicked_entry = None;
    for (index, listed) in listed_rows.iter().enumerate() {
        let entry_text = format_entry_text(listed);
        pill_core::debug!(
            target: telemetry_target::EDITOR,
            index,
            role = listed.role_name.as_str(),
            x = listed.rect.min.x,
            y = listed.rect.min.y,
            width = listed.rect.width(),
            height = listed.rect.height(),
            file = listed.source_location.as_ref().map_or("", |source| source.file.as_str()),
            line = listed.source_location.as_ref().map_or(0, |source| source.line),
            drawn_by = listed.drawn_by.map_or("", |origin| origin.name),
            "ui debugger row"
        );
        rows::draw_row_in(
            ui,
            row_metrics.row_label_width,
            listed.role_name.as_str(),
            None,
            &mut |ui| {
                if ui
                    .selectable_label(
                        index == editor_ui_debugger.selected_entry_index,
                        entry_text.as_str(),
                    )
                    .clicked()
                {
                    clicked_entry = Some(index);
                }
            },
        );
    }
    if let Some(index) = clicked_entry {
        editor_ui_debugger.select_entry(index);
    }
    let selected = listed_rows
        .get(editor_ui_debugger.selected_entry_index)
        .or_else(|| listed_rows.first());
    if let Some(selected) = selected {
        ui.add_space(style::editor_tokens().ui_debugger.block_gap);
        ui.label(egui::RichText::new(format!("{} {}", selected.role_name, selected.name)).strong());
        draw_text_row(ui, "rect", format_rect(selected.rect).as_str());
        draw_text_row(ui, "size", format_size(selected.rect.size()).as_str());
        let source_location = selected
            .source_location
            .as_ref()
            .filter(|source| source.line > 0 && !source.file.is_empty());
        match source_location {
            Some(source) => draw_source_row(ui, "source", None, source, shell_requests),
            None => {
                ui.label(
                    egui::RichText::new(
                        "No helper line: this element resolved to no helper, so there is no line to open.",
                    )
                    .weak(),
                );
            }
        }
        if let Some(origin) = selected.drawn_by {
            draw_source_row(
                ui,
                "helper",
                Some(origin.name),
                &origin.location(),
                shell_requests,
            );
        }
        if let Some((inner_margin, outer_margin)) = selected.frame_margins {
            draw_text_row(ui, "  inner margin", format_margin(inner_margin).as_str());
            draw_text_row(ui, "  outer margin", format_margin(outer_margin).as_str());
        }
    }
    if let Some(style_snapshot) = editor_ui_debugger.style_snapshot.as_ref() {
        ui.add_space(style::editor_tokens().ui_debugger.block_gap);
        ui.label(egui::RichText::new("Style in effect").strong());
        for (label, text) in style_snapshot.summary() {
            draw_text_row(ui, label, text.as_str());
        }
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

/// Returns the text one entry's selectable row prints: the helper that drew
/// it, its rectangle, and the line that called that helper.
#[must_use]
pub fn format_entry_text(debugger_entry: &DebuggerEntry) -> String {
    let mut entry_text = String::new();
    if let Some(origin) = debugger_entry.drawn_by {
        entry_text.push_str(origin.name);
        entry_text.push_str("  ");
    }
    entry_text.push_str(format_rect(debugger_entry.rect).as_str());
    if let Some(source) = debugger_entry.source_location.as_ref() {
        entry_text.push_str("  ");
        entry_text.push_str(source.to_short_text().as_str());
    }
    entry_text
}

/// Draws one `file:line` row, with an Open button on native builds that the
/// executable answers.
///
/// `helper_name` is the helper the row opens, printed before the line; `None`
/// prints the line alone.
pub fn draw_source_row(
    ui: &mut egui::Ui,
    row_label: &str,
    helper_name: Option<&str>,
    source_location: &SourceLocation,
    shell_requests: &mut ShellRequests,
) {
    let row_metrics = style::editor_metrics();
    #[cfg_attr(target_arch = "wasm32", allow(unused_mut))]
    let mut open_requested = false;
    rows::draw_row_in(
        ui,
        row_metrics.row_label_width,
        row_label,
        None,
        &mut |ui| {
            if let Some(named) = helper_name {
                ui.strong(named);
            }
            ui.monospace(source_location.to_short_text());
            #[cfg(not(target_arch = "wasm32"))]
            if ui.button("Open").clicked() {
                open_requested = true;
            }
        },
    );
    #[cfg(not(target_arch = "wasm32"))]
    if open_requested {
        queue_open_location(source_location, shell_requests);
    }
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
                draw_editor_ui_debugger_panel(ui, editor_ui_debugger, shell_requests);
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
            format_entry_text(&listed_rows[0]),
            "add_icon_button  10, 20  (80 x 24)  shell/panels/systems_panel.rs:61"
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
