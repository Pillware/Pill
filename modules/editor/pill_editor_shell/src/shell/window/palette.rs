//! The command palette: a searchable popup over every registered command.
//!
//! # Responsibilities
//!
//! - Draw the popup while it is open: the query field, the matching rows and
//!   the row the arrow keys select.
//! - Run the selected row through [`run_menu_action`], the same call a menu
//!   entry makes, so a palette run and a menu click run the same code.
//! - Report the popup's rectangle as an overlay region, so a click on the
//!   popup never becomes a scene pick.
//!
//! # Design
//!
//! The popup's state lives in `PaletteState`, which the shared session keeps.
//! The scripted channel sets a query, a run request or a close on it; this
//! file draws the result and writes back what the user picked. That is why a
//! test can drive the palette without sending key presses.

// Current crate
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
use pill_editor_shell::shell::*;

/// The largest number of matching rows the popup draws.
pub const PALETTE_ROW_COUNT: usize = 12;

/// The commands whose titles contain `search_query`, in the order the list has
/// them.
///
/// The match ignores case and the spaces around `search_query`, so an empty
/// query matches every command. This function filters by title only. The
/// window then drops the rows that have no action, which needs the frame's
/// snapshot and selection.
pub fn find_matching_commands<'a>(
    commands: &'a [CommandView],
    search_query: &str,
) -> Vec<&'a CommandView> {
    let normalized_query = search_query.trim().to_lowercase();
    commands
        .iter()
        .filter(|command| {
            normalized_query.is_empty() || command.title.to_lowercase().contains(&normalized_query)
        })
        .collect()
}

/// Draw the palette when it is open and run the row it was asked to run.
pub fn draw_palette_window(
    egui_context: &egui::Context,
    palette_state: &mut PaletteState,
    menubar_session: &mut MenubarSession,
    viewer: &mut EditorPanelViewer<'_>,
) {
    let palette_metrics = style::editor_tokens().command_palette;
    if !palette_state.open {
        return;
    }
    // Step 1: Keep the commands whose titles match and that have an action the
    // model can run.
    let (runnable_commands, unresolved_commands): (Vec<&CommandView>, Vec<&CommandView>) =
        find_matching_commands(&viewer.snapshot.commands, &palette_state.query)
            .into_iter()
            .partition(|row| {
                menubar::build_command_action(row, viewer.snapshot, viewer.selection).is_some()
            });
    let command_rows: Vec<CommandView> = runnable_commands.into_iter().cloned().collect();
    palette_state.selected_index = palette_state
        .selected_index
        .min(command_rows.len().saturating_sub(1));
    // Step 2: Report each query change once, so a suite can wait for the
    // filter result instead of reading the screen. A matching command that the
    // model has no action for is named here and gets no row, so the popup
    // never offers a row it cannot run.
    if palette_state.logged_query.as_deref() != Some(palette_state.query.as_str()) {
        palette_state.logged_query = Some(palette_state.query.clone());
        for row in &unresolved_commands {
            pill_core::warn!(
                target: telemetry_target::EDITOR,
                command = row.id.as_str(),
                "command has no action"
            );
        }
        pill_core::debug!(
            target: telemetry_target::EDITOR,
            query = palette_state.query.as_str(),
            matches = command_rows.len(),
            first = command_rows.first().map_or("", |row| row.title.as_str()),
            "palette query"
        );
    }
    // Step 3: Draw the window, and follow the keys and clicks it reports.
    let mut clicked_row_index = None;
    let window_response = egui::Window::new("Command Palette")
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .anchor(
            egui::Align2::CENTER_TOP,
            egui::vec2(0.0, palette_metrics.top),
        )
        .default_width(palette_metrics.width)
        .show(egui_context, |ui| {
            ui.set_width(palette_metrics.width);
            let query_field_response = style::draw_field_text_edit(
                ui,
                egui::TextEdit::singleline(&mut palette_state.query)
                    .hint_text("Search commands")
                    .margin(style::build_text_field_margin())
                    .desired_width(f32::INFINITY),
            );
            let recorded_query_field_response = widgets::record_response(
                ElementRole::TextField,
                Some("Search commands"),
                query_field_response,
            );
            if !recorded_query_field_response.has_focus() {
                recorded_query_field_response.request_focus();
            }
            // The arrow keys move the selection and wrap around at either
            // end. Enter sets the same run request a click sets, and Escape
            // closes the popup.
            let (arrow_down_pressed, arrow_up_pressed, enter_pressed, escape_pressed) =
                ui.input(|input| {
                    (
                        input.key_pressed(egui::Key::ArrowDown),
                        input.key_pressed(egui::Key::ArrowUp),
                        input.key_pressed(egui::Key::Enter),
                        input.key_pressed(egui::Key::Escape),
                    )
                });
            if arrow_down_pressed && !command_rows.is_empty() {
                palette_state.selected_index =
                    (palette_state.selected_index + 1) % command_rows.len();
            }
            if arrow_up_pressed && !command_rows.is_empty() {
                palette_state.selected_index =
                    (palette_state.selected_index + command_rows.len() - 1) % command_rows.len();
            }
            if enter_pressed {
                palette_state.run_requested = true;
            }
            if escape_pressed {
                palette_state.open = false;
                palette_state.run_requested = false;
            }
            ui.separator();
            style::draw_in_menu_row_style(ui, |ui| {
                for (index, row) in command_rows.iter().take(PALETTE_ROW_COUNT).enumerate() {
                    let row_label = format!("{}  -  {}", row.title, row.id);
                    if widgets::record_response(
                        ElementRole::ListRow,
                        Some(row_label.as_str()),
                        ui.add(egui::Button::selectable(
                            index == palette_state.selected_index,
                            row_label.as_str(),
                        )),
                    )
                    .clicked()
                    {
                        clicked_row_index = Some(index);
                    }
                }
            });
            if command_rows.is_empty() {
                ui.weak("No matching command");
            }
        });
    if let Some(index) = clicked_row_index {
        palette_state.selected_index = index;
        palette_state.run_requested = true;
    }
    // Step 4: Report the popup's rectangle as an overlay region, then run the
    // row the palette was asked to run.
    if let Some(response) = window_response {
        let palette_rect = response.response.rect;
        claim_overlay_region(palette_rect, &mut viewer.overlay_regions);
        pill_core::debug!(
            target: telemetry_target::EDITOR,
            x = palette_rect.min.x,
            y = palette_rect.min.y,
            width = palette_rect.width(),
            height = palette_rect.height(),
            "palette rect"
        );
    }
    if std::mem::take(&mut palette_state.run_requested) {
        run_selected_row(palette_state, menubar_session, viewer, &command_rows);
    }
}

/// Run the row at the palette's selection and close the popup.
///
/// Nothing else happens when no row is selected, which is the case while the
/// query matches no command that has an action.
pub fn run_selected_row(
    palette_state: &mut PaletteState,
    menubar_session: &mut MenubarSession,
    viewer: &mut EditorPanelViewer<'_>,
    command_rows: &[CommandView],
) {
    let Some(selected_row) = command_rows.get(palette_state.selected_index) else {
        palette_state.open = false;
        return;
    };
    let row_label = selected_row.title.clone();
    let Some(menu_action) =
        menubar::build_command_action(selected_row, viewer.snapshot, viewer.selection)
    else {
        palette_state.open = false;
        return;
    };
    palette_state.open = false;
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        command = selected_row.id.as_str(),
        "palette closed"
    );
    run_menu_action(
        "palette",
        row_label.as_str(),
        menu_action,
        menubar_session,
        viewer,
    );
}
