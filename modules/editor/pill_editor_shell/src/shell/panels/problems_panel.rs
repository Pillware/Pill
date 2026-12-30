//! The Problems tab: one row per problem, grouped by the module or function
//! that reported it.
//!
//! # Responsibilities
//!
//! - [`draw_problems_panel`]: one collapsible section per module or function,
//!   with a count tag and one row per problem the executable collected from a
//!   failed build, a failed patch or a rollback.
//! - [`draw_problem_row`]: one row - the severity icon, the location and the
//!   message - which reacts to the pointer only when it names a file.
//! - Turn a click on a row that names a file into an open request for the
//!   executable, which knows the `code_editor_command` preference and may
//!   spawn a process.
//!
//! # Design
//!
//! The rows arrive in the frame's snapshot (`EditorSnapshot.problems`). The
//! executable builds both the rows and the toasts that report a failed build
//! from the same host notices, so a row and its toast never say different
//! things. The tab is read-only: the only things it changes are its sections'
//! fold state and the open request it hands back.

// Current crate
// Deliberately unused in this compilation. A patch crate repeats this file's
// top-level `use` lines, so a name the body takes from a sibling module still
// resolves in the patch crate.
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
#[allow(unused_imports)]
use pill_editor_shell::shell::*;

/// The words an empty Problems tab shows in its centre.
pub const PROBLEMS_EMPTY_LABEL: &str = "No problems";

/// Draws the Problems tab: one collapsible section per module or function, each
/// with its rows, or a centred note when there is no problem.
///
/// `problem_open_request` is set to the index of the row the user clicked in
/// `editor_snapshot.problems`, when that row names a file. It is left as it
/// was otherwise. The executable turns the index into the location it opens
/// in the code editor.
pub fn draw_problems_panel(
    ui: &mut egui::Ui,
    editor_snapshot: &EditorSnapshot,
    section_session: &mut section::SectionSession,
    problem_open_request: &mut Option<usize>,
) {
    // Step 1: Show a note when the executable reported nothing.
    if editor_snapshot.problems.is_empty() {
        draw_empty_problems_note(ui);
        return;
    }
    // Step 2: Group the rows by the module or function that reported them,
    // keeping the order the rows have in the snapshot. A module that fails
    // again drops its old rows and gets its new ones at the end.
    let mut problem_groups: Vec<(&str, Vec<usize>)> = Vec::new();
    for (index, row) in editor_snapshot.problems.iter().enumerate() {
        match problem_groups
            .iter_mut()
            .find(|(module, _)| *module == row.reporter_name)
        {
            Some((_, indices)) => indices.push(index),
            None => problem_groups.push((row.reporter_name.as_str(), vec![index])),
        }
    }
    // Step 3: Draw one section per group. The rows touch each other, so the
    // space around a group is its own token rather than the row spacing.
    let group_padding = style::editor_tokens().problems.group_padding;
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for (module, indices) in problem_groups {
                let section_key = format!("problems.{module}");
                let is_collapsed = section_session.is_section_collapsed(&section_key);
                let section_header = section::draw_counted_section_header(
                    ui,
                    &section_key,
                    module,
                    indices.len(),
                    Some(icons::Icon::Code),
                    is_collapsed,
                );
                section::apply_section_click(&section_header, section_session, &section_key);
                if is_collapsed {
                    continue;
                }
                ui.add_space(group_padding);
                for index in indices {
                    if draw_problem_row(ui, &editor_snapshot.problems[index]).clicked() {
                        *problem_open_request = Some(index);
                    }
                }
                ui.add_space(group_padding);
            }
        });
}

/// Draws one problem's row across the panel: the severity icon, the location
/// in the monospace face, then the message. A location or a message that does
/// not fit is cut, and the row's tooltip then holds both in full.
///
/// Only a row whose problem names a file brightens under the pointer and can
/// be clicked, because a click opens that file.
pub fn draw_problem_row(ui: &mut egui::Ui, problem_row: &ProblemRow) -> egui::Response {
    let editor_tokens = style::editor_tokens();
    let problems_metrics = editor_tokens.problems;
    let problem = &problem_row.problem;
    let has_file = problem.file_path.is_some();
    // Step 1: Take the row's space and its reaction to the pointer.
    let row_sense = if has_file {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let row_size = egui::vec2(ui.available_width(), problems_metrics.row_height);
    let (content_rect, row_response) = ui.allocate_exact_size(row_size, row_sense);
    let row_rect = section::expand_to_panel_width(ui, content_rect);
    let row_painter = section::build_panel_painter(ui);
    let is_highlighted = has_file && row_response.hovered();
    let (location_color, message_color) = if is_highlighted {
        row_painter.rect_filled(row_rect, 0.0, style::panel_raised());
        (style::text(), style::text_strong())
    } else {
        (style::text_muted(), style::text())
    };
    // Step 2: Draw the severity icon at the row's left end.
    let (severity_icon, severity_color) = select_severity_look(problem.severity);
    let icon_size = editor_tokens.icons.problem;
    let icon_center = egui::pos2(
        row_rect.left() + problems_metrics.left_padding + icon_size / 2.0,
        row_rect.center().y,
    );
    let icon_rect = egui::Rect::from_center_size(icon_center, egui::Vec2::splat(icon_size));
    icons::paint_duotone(&row_painter, icon_rect, severity_icon, severity_color);
    // Step 3: Draw the location in its column. The column keeps its width when
    // there is no location, so the messages line up.
    let location = format_problem_location(problem);
    let location_font = egui::FontId::monospace(problems_metrics.location_text_size);
    let location_left = icon_rect.right() + problems_metrics.part_gap;
    let shortened_location = shorten_location(&location, &|candidate| {
        let candidate_galley =
            row_painter.layout_no_wrap(candidate.to_owned(), location_font.clone(), location_color);
        candidate_galley.size().x <= problems_metrics.location_width
    });
    let location_galley = build_cut_line(
        &row_painter,
        &shortened_location,
        location_font,
        location_color,
        problems_metrics.location_width,
    );
    let is_location_cut = shortened_location != location || location_galley.elided;
    if !location.is_empty() {
        paint_line_centered(
            &row_painter,
            location_galley,
            location_left,
            row_rect,
            location_color,
        );
    }
    // Step 4: Draw the message in what is left of the row.
    let message_left = location_left + problems_metrics.location_width + problems_metrics.part_gap;
    let message_width = row_rect.right() - problems_metrics.right_padding - message_left;
    let message_galley = build_cut_line(
        &row_painter,
        &problem.message,
        egui::TextStyle::Body.resolve(ui.style()),
        message_color,
        message_width,
    );
    let is_message_cut = message_galley.elided;
    paint_line_centered(
        &row_painter,
        message_galley,
        message_left,
        row_rect,
        message_color,
    );
    // Step 5: Record the row, and give the cut texts back in a tooltip.
    let row_label = format!("{} {location} {}", problem.severity.name(), problem.message);
    let recorded_response =
        widgets::record_response(ElementRole::ListRow, Some(row_label.as_str()), row_response);
    if !is_location_cut && !is_message_cut {
        return recorded_response;
    }
    let full_text = if location.is_empty() {
        problem.message.clone()
    } else {
        format!("{location}\n{}", problem.message)
    };
    tooltip::on_hover_text(recorded_response, full_text)
}

/// Returns the icon and the colour that show how serious a problem is.
pub fn select_severity_look(severity: problems::Severity) -> (icons::Icon, egui::Color32) {
    match severity {
        problems::Severity::Error => (icons::Icon::XCircle, style::danger()),
        problems::Severity::Warning => (icons::Icon::Warning, style::warning()),
        problems::Severity::Note => (icons::Icon::Info, style::text_muted()),
    }
}

/// Formats where a problem is: `file:line` when it has both, the file alone
/// when it has no line, and nothing when it has no file.
pub fn format_problem_location(problem: &problems::Problem) -> String {
    match (&problem.file_path, problem.line) {
        (Some(file), Some(line)) => format!("{file}:{line}"),
        (Some(file), None) => file.clone(),
        (None, _) => String::new(),
    }
}

/// Shortens `location` from its start, folder by folder, until `does_fit`
/// accepts it, so the file's name and line stay readable. If even the last
/// attempt does not fit, it is returned anyway.
pub fn shorten_location(location: &str, does_fit: &dyn Fn(&str) -> bool) -> String {
    if does_fit(location) {
        return location.to_owned();
    }
    let mut shortened_location = location.to_owned();
    for (separator_index, _) in location.match_indices(['/', '\\']) {
        shortened_location = format!("…{}", &location[separator_index..]);
        if does_fit(&shortened_location) {
            break;
        }
    }
    shortened_location
}

/// Lays `line_text` out on one line, cut with an ellipsis at `cut_width`.
pub fn build_cut_line(
    painter: &egui::Painter,
    line_text: &str,
    text_font: egui::FontId,
    text_color: egui::Color32,
    cut_width: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut line_job =
        egui::text::LayoutJob::simple_singleline(line_text.to_owned(), text_font, text_color);
    line_job.wrap = egui::text::TextWrapping::truncate_at_width(cut_width.max(0.0));
    painter.layout_job(line_job)
}

/// Paints one laid out line from `line_left`, centred in the height of `row_rect`.
pub fn paint_line_centered(
    painter: &egui::Painter,
    line_galley: std::sync::Arc<egui::Galley>,
    line_left: f32,
    row_rect: egui::Rect,
    text_color: egui::Color32,
) {
    let line_top = row_rect.center().y - line_galley.size().y / 2.0;
    painter.galley(egui::pos2(line_left, line_top), line_galley, text_color);
}

/// Draws what an empty Problems tab shows: a green check and the words, in the
/// centre of the tab.
pub fn draw_empty_problems_note(ui: &mut egui::Ui) {
    let editor_tokens = style::editor_tokens();
    let icon_size = editor_tokens.icons.problem;
    let empty_gap = editor_tokens.problems.empty_gap;
    let text_color = style::text_muted();
    let label_galley = ui.painter().layout_no_wrap(
        PROBLEMS_EMPTY_LABEL.to_owned(),
        egui::TextStyle::Body.resolve(ui.style()),
        text_color,
    );
    let (tab_rect, _) = ui.allocate_exact_size(ui.available_size(), egui::Sense::hover());
    let note_width = icon_size + empty_gap + label_galley.size().x;
    let note_left = tab_rect.center().x - note_width / 2.0;
    let icon_center = egui::pos2(note_left + icon_size / 2.0, tab_rect.center().y);
    let icon_rect = egui::Rect::from_center_size(icon_center, egui::Vec2::splat(icon_size));
    icons::paint_duotone(
        ui.painter(),
        icon_rect,
        icons::Icon::CheckCircle,
        style::success(),
    );
    paint_line_centered(
        ui.painter(),
        label_galley,
        icon_rect.right() + empty_gap,
        tab_rect,
        text_color,
    );
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::test_support::*;

    /// Builds a problem row reported by `game`.
    fn build_problem_row(problem_message: &str, problem_file: Option<&str>) -> ProblemRow {
        ProblemRow {
            reporter_name: "game".to_owned(),
            problem: problems::Problem {
                severity: problems::Severity::Error,
                message: problem_message.to_owned(),
                file_path: problem_file.map(str::to_owned),
                line: problem_file.map(|_| 24),
                column: None,
            },
        }
    }

    /// Runs one pass of the tab in a 600 pt wide screen and returns the texts
    /// and fills it painted.
    #[allow(clippy::type_complexity)]
    fn draw_problems_pass(
        egui_context: &egui::Context,
        editor_snapshot: &EditorSnapshot,
        problem_open_request: &mut Option<usize>,
        input_events: Vec<egui::Event>,
    ) -> (Vec<(String, egui::Rect)>, Vec<(egui::Rect, egui::Color32)>) {
        let raw_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(600.0, 300.0),
            )),
            events: input_events,
            ..Default::default()
        };
        let mut section_session = section::SectionSession::default();
        let mut frame_output = egui_context.run_ui(raw_input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                draw_problems_panel(
                    ui,
                    editor_snapshot,
                    &mut section_session,
                    problem_open_request,
                );
            });
        });
        frame_output.textures_delta.clear();
        (
            collect_painted_texts(&frame_output.shapes),
            collect_painted_fills(&frame_output.shapes),
        )
    }

    /// Returns the rectangle `expected_text` was painted in.
    fn find_text_rect(painted_texts: &[(String, egui::Rect)], expected_text: &str) -> egui::Rect {
        painted_texts
            .iter()
            .find(|(painted, _)| painted == expected_text)
            .unwrap_or_else(|| panic!("the pass painted no {expected_text:?}: {painted_texts:?}"))
            .1
    }

    /// The messages of all rows start at one x, with and without a location,
    /// and two rows are a row height apart. The painted rectangles are glyph
    /// bounds, so they differ from the layout by up to two points.
    #[test]
    fn rows_line_up_and_keep_the_location_column() {
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let editor_snapshot = EditorSnapshot {
            problems: vec![
                build_problem_row("first", Some("src/spin.rs")),
                build_problem_row("second", None),
            ],
            ..Default::default()
        };
        let (painted_texts, _) =
            draw_problems_pass(&egui_context, &editor_snapshot, &mut None, Vec::new());
        let problems_metrics = style::editor_tokens().problems;
        let location_rect = find_text_rect(&painted_texts, "src/spin.rs:24");
        let first_message_rect = find_text_rect(&painted_texts, "first");
        let second_message_rect = find_text_rect(&painted_texts, "second");
        let column_step = problems_metrics.location_width + problems_metrics.part_gap;
        assert!((first_message_rect.left() - location_rect.left() - column_step).abs() < 2.0);
        assert!((second_message_rect.left() - first_message_rect.left()).abs() < 1.0);
        let row_step = second_message_rect.center().y - first_message_rect.center().y;
        assert!((row_step - problems_metrics.row_height).abs() < 0.5);
        find_text_rect(&painted_texts, "2");
    }

    /// A message longer than the row is cut inside the panel.
    #[test]
    fn a_long_message_is_cut_with_an_ellipsis() {
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let editor_snapshot = EditorSnapshot {
            problems: vec![build_problem_row(&"long words ".repeat(40), None)],
            ..Default::default()
        };
        let mut is_message_cut = false;
        let mut frame_output = egui_context.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let message_galley = build_cut_line(
                    ui.painter(),
                    &editor_snapshot.problems[0].problem.message,
                    egui::TextStyle::Body.resolve(ui.style()),
                    style::text(),
                    200.0,
                );
                is_message_cut = message_galley.elided;
                assert!(message_galley.size().x <= 200.0);
                assert_eq!(message_galley.rows.len(), 1);
            });
        });
        frame_output.textures_delta.clear();
        assert!(is_message_cut);
        let (painted_texts, _) =
            draw_problems_pass(&egui_context, &editor_snapshot, &mut None, Vec::new());
        assert!(painted_texts.iter().all(|(_, rect)| rect.right() <= 600.0));
    }

    /// A row with a file brightens and opens; a row without one does neither.
    #[test]
    fn only_a_row_with_a_file_reacts_to_the_pointer() {
        for (file, expected_request) in [(Some("src/spin.rs"), Some(0)), (None, None)] {
            let egui_context = egui::Context::default();
            style::apply_current_theme(&egui_context);
            let editor_snapshot = EditorSnapshot {
                problems: vec![build_problem_row("message", file)],
                ..Default::default()
            };
            let mut problem_open_request = None;
            let (painted_texts, _) = draw_problems_pass(
                &egui_context,
                &editor_snapshot,
                &mut problem_open_request,
                Vec::new(),
            );
            let row_center = find_text_rect(&painted_texts, "message").center();
            let (_, painted_fills) = draw_problems_pass(
                &egui_context,
                &editor_snapshot,
                &mut problem_open_request,
                click_events_at(row_center),
            );
            assert_eq!(problem_open_request, expected_request);
            let is_row_bright = painted_fills
                .iter()
                .any(|(rect, color)| rect.contains(row_center) && *color == style::panel_raised());
            assert_eq!(is_row_bright, file.is_some());
        }
    }

    /// A location loses its leading folders, never the file's name.
    #[test]
    fn a_long_location_keeps_the_file_name() {
        let does_fit = |candidate: &str| candidate.chars().count() <= 14;
        assert_eq!(
            shorten_location("src/spin.rs:24", &does_fit),
            "src/spin.rs:24"
        );
        assert_eq!(
            shorten_location("examples\\cube\\src\\spin.rs:24", &does_fit),
            "…\\spin.rs:24"
        );
        assert_eq!(
            shorten_location("src/a_very_long_file.rs:24", &does_fit),
            "…/a_very_long_file.rs:24"
        );
    }

    /// An empty tab says so in its centre.
    #[test]
    fn an_empty_tab_shows_its_note_in_the_centre() {
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let (painted_texts, _) = draw_problems_pass(
            &egui_context,
            &EditorSnapshot::default(),
            &mut None,
            Vec::new(),
        );
        let label_rect = find_text_rect(&painted_texts, PROBLEMS_EMPTY_LABEL);
        assert!((label_rect.center().y - 150.0).abs() < 2.0);
        let icon_and_gap_width =
            style::editor_tokens().icons.problem + style::editor_tokens().problems.empty_gap;
        assert!((label_rect.center().x - icon_and_gap_width / 2.0 - 300.0).abs() < 1.0);
    }
}
