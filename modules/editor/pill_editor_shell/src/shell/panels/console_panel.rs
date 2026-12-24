//! The Console tab: the engine's and the project's recent log lines.
//!
//! # Responsibilities
//!
//! - Draw the filter row - the level toggles with their counts, the channel
//!   toggles, the search field, and the wrap and clear buttons - and the rows
//!   the filters leave.
//! - Edit the filters and the session in the shared state. The executable
//!   applies the filters to the history on the next frame, so the tab never
//!   touches the world.
//! - Draw each row the way the terminal prints a line: the dim time, the
//!   coloured level word, the coloured target, the message, its fields and a
//!   block's body behind the gutter.
//!
//! # Design
//!
//! The rows come from `ConsoleView` in the frame's snapshot: the newest
//! `CONSOLE_VIEW_ROWS` lines the filters leave, already owned strings. The
//! tab only reads that snapshot and edits the session's filter copy and its
//! wrap and selection, so drawing it never needs the history the executable
//! keeps.

// External crates
use pill_editor_core::clipboard::{ClipboardRequest, EditorClipboard};

// Current crate
// Deliberately unused in this compilation: a patch crate repeats this file's
// top-level `use` lines, so a name the body takes from a sibling module still
// resolves in the patch crate.
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
#[allow(unused_imports)]
use pill_editor_shell::shell::*;

/// The levels the filter row offers as toggles: the capture level each toggle
/// stands for, its name (which the UI debugger records) and its icon. `debug`
/// covers the trace and debug levels.
pub const CONSOLE_LEVELS: [(u8, &str, icons::Icon); 4] = [
    (5, "error", icons::Icon::XCircle),
    (4, "warn", icons::Icon::Warning),
    (3, "info", icons::Icon::InfoCircle),
    (2, "debug", icons::Icon::Bug),
];

/// The channel toggles, in row order: the channel each shows, its name and
/// its icon.
pub const CONSOLE_CHANNELS: [(&str, ConsoleChannel, icons::Icon); 2] = [
    ("engine", ConsoleChannel::Engine, icons::Icon::Gear),
    ("game", ConsoleChannel::Game, icons::Icon::Play),
];

/// The wrap button's label, which the UI debugger records.
pub const CONSOLE_WRAP_LABEL: &str = "wrap";

/// The clear button's label, which the UI debugger records.
pub const CONSOLE_CLEAR_LABEL: &str = "clear";

/// The text of the tab when no line matches the filters.
pub const CONSOLE_EMPTY_LABEL: &str = "No lines match";

/// The Copy row of a console line's context menu.
pub const CONSOLE_COPY_LABEL: &str = "Copy";

/// The search field's width in the filter row, in points.
pub const CONSOLE_SEARCH_WIDTH: f32 = 180.0;

/// The margin an unwrapped row adds past its widest line, in points, so the
/// longest line keeps a little air at the right edge.
pub const CONSOLE_UNWRAPPED_MARGIN: f32 = 16.0;

/// Draws the Console tab: the filter row and the counts line above, the
/// newest rows below.
pub fn console_panel(
    ui: &mut egui::Ui,
    snapshot: &EditorSnapshot,
    filters: &mut ConsoleFilterSettings,
    session: &mut ConsoleSession,
    clipboard: &mut EditorClipboard,
    regions: &mut Vec<ShellRect>,
) {
    let view = &snapshot.console;
    draw_filter_row(ui, view, filters, session);
    // The copy chord is read after the filter row has drawn, so a focused
    // search field keeps Ctrl+C for its own copy.
    consume_console_copy_chord(ui, view, session, clipboard);
    ui.separator();
    // The counts line reads as `visible of total`: how many lines the filters
    // leave out of the history. The history drops its oldest lines at its cap,
    // so `total` counts only the lines it kept.
    ui.label(
        egui::RichText::new(format!(
            "{} of {} lines (levels {}, channels {}, search {})",
            view.visible,
            view.total,
            view.levels.summary(),
            view.channels.summary(),
            if filters.search.trim().is_empty() {
                "-"
            } else {
                filters.search.as_str()
            }
        ))
        .small()
        .color(style::text()),
    );
    draw_rows(ui, view, session, clipboard, regions);
}

/// Draws the filter row in one [`ROW_HEIGHT`] line: the four level toggles
/// with their counts, the two channel toggles, the search field, and the wrap
/// and clear buttons at the right edge.
pub fn draw_filter_row(
    ui: &mut egui::Ui,
    view: &ConsoleView,
    filters: &mut ConsoleFilterSettings,
    session: &mut ConsoleSession,
) {
    let (row_rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), ROW_HEIGHT),
        egui::Sense::hover(),
    );
    // The left group carries the filters' toggles and the search field; a
    // child laid out in the same rectangle from the right edge carries the
    // two actions, so they sit at the row's end whatever the panel's width.
    let mut left_row = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(row_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    for (level, level_name, level_icon) in CONSOLE_LEVELS {
        let level_button = widgets::record_response(
            ElementRole::IconButton,
            Some(level_name),
            left_row.add(
                icons::IconButton::new(level_icon, level_name)
                    .active(filters.levels.shows(level))
                    .count(view.level_counts.count(level)),
            ),
        );
        if kit::tooltip::on_hover_text(level_button, format!("show {level_name} lines")).clicked() {
            filters.levels.toggle(level);
        }
    }
    left_row.separator();
    for (channel_name, channel, channel_icon) in CONSOLE_CHANNELS {
        let channel_button = widgets::record_response(
            ElementRole::IconButton,
            Some(channel_name),
            left_row.add(
                icons::IconButton::new(channel_icon, channel_name)
                    .active(filters.channels.shows(channel)),
            ),
        );
        if channel_button.clicked() {
            match channel {
                ConsoleChannel::Engine => filters.channels.engine = !filters.channels.engine,
                ConsoleChannel::Game => filters.channels.game = !filters.channels.game,
            }
        }
    }
    left_row.separator();
    left_row.label("Search");
    let search_id = left_row.make_persistent_id("console.search");
    left_row.allocate_ui(egui::vec2(CONSOLE_SEARCH_WIDTH, ROW_HEIGHT), |ui| {
        value_field::draw_text_field(ui, search_id, &mut filters.search, None);
    });

    let mut right_row = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(row_rect)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    let clear_button = widgets::record_response(
        ElementRole::IconButton,
        Some(CONSOLE_CLEAR_LABEL),
        right_row.add(icons::IconButton::new(
            icons::Icon::Broom,
            CONSOLE_CLEAR_LABEL,
        )),
    );
    if kit::tooltip::on_hover_text(clear_button, "clear the console history").clicked() {
        session.clear_requested = true;
        session.selection.clear();
    }
    let wrap_button = widgets::record_response(
        ElementRole::IconButton,
        Some(CONSOLE_WRAP_LABEL),
        right_row.add(
            icons::IconButton::new(icons::Icon::ArrowsOutLineHorizontal, CONSOLE_WRAP_LABEL)
                .active(session.wrap),
        ),
    );
    if kit::tooltip::on_hover_text(wrap_button, "wrap long lines").clicked() {
        session.wrap = !session.wrap;
    }
}

/// Draws the rows the filters leave, oldest first: wrapped at the panel's
/// width, or unwrapped at the widest line's width when the session turned
/// wrapping off.
pub fn draw_rows(
    ui: &mut egui::Ui,
    view: &ConsoleView,
    session: &mut ConsoleSession,
    clipboard: &mut EditorClipboard,
    regions: &mut Vec<ShellRect>,
) {
    let line_height = measure_console_line_height(ui);
    let mut pass = ConsoleRowPass {
        view,
        session,
        clipboard,
        regions,
        line_height,
    };
    if pass.session.wrap {
        draw_wrapped_rows(ui, &mut pass);
    } else {
        draw_unwrapped_rows(ui, &mut pass);
    }
}

/// What one pass over the console rows carries: the view, the tab's session
/// and clipboard, the frame's overlay regions and the text line's height.
///
/// One value rather than a list of arguments, because the wrapped rows and the
/// unwrapped rows hand the same pass to each row they draw.
pub struct ConsoleRowPass<'a> {
    /// The view the rows belong to: its lines are the displayed order a
    /// Shift-click extends over.
    pub view: &'a ConsoleView,
    /// The tab's session state: wrapping, the selection and a pending clear.
    pub session: &'a mut ConsoleSession,
    /// The editor's clipboard, where a copy queues its write.
    pub clipboard: &'a mut EditorClipboard,
    /// The frame's overlay regions, which an open row menu claims.
    pub regions: &'a mut Vec<ShellRect>,
    /// The height of one text line, the monospace style's row height.
    pub line_height: f32,
}

/// Draws the rows wrapped at the panel's width, in a list that stays scrolled
/// to the bottom.
pub fn draw_wrapped_rows(ui: &mut egui::Ui, pass: &mut ConsoleRowPass<'_>) {
    egui::ScrollArea::vertical()
        .id_salt("console.rows")
        .stick_to_bottom(true)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for (row_index, line) in pass.view.lines.iter().enumerate() {
                draw_console_row(ui, pass, line, row_index);
            }
            if pass.view.lines.is_empty() {
                ui.weak(CONSOLE_EMPTY_LABEL);
            }
            // A click on the empty space the rows leave below clears the
            // selection.
            let leftover_size = ui.available_size_before_wrap();
            if leftover_size.x > 1.0 && leftover_size.y > 1.0 {
                let leftover_response = ui.allocate_rect(
                    egui::Rect::from_min_size(ui.cursor().min, leftover_size),
                    egui::Sense::click(),
                );
                if leftover_response.clicked() {
                    pass.session.selection.clear();
                }
            }
        });
}

/// Draws one wrapped console row across the panel's width.
pub fn draw_console_row(
    ui: &mut egui::Ui,
    pass: &mut ConsoleRowPass<'_>,
    line: &ConsoleLine,
    row_index: usize,
) {
    let row_width = ui.available_width();
    let job = build_row_job(ui, line, row_width, pass.line_height);
    let galley = ui.painter().layout_job(job);
    let row_size = egui::vec2(row_width, galley.size().y.max(pass.line_height));
    let (rect, response) = ui.allocate_exact_size(row_size, egui::Sense::click());
    // The row's input comes before its background, so the selection a click
    // makes paints on the pass that received the click.
    apply_console_row_input(ui, pass, &response, line);
    paint_console_row_background(ui, pass.session, line, row_index, rect);
    ui.painter().galley(rect.left_top(), galley, style::text());
}

/// The content width of the unwrapped layout: the widest row's columns at the
/// monospace advance plus the right margin, and never narrower than the panel.
pub fn measure_unwrapped_content_width(ui: &egui::Ui, view: &ConsoleView) -> f32 {
    ((view.widest_columns as f32) * measure_monospace_advance(ui) + CONSOLE_UNWRAPPED_MARGIN)
        .max(ui.available_width())
}

/// Draws the rows unwrapped: every row as wide as the widest line, in a scroll
/// area that moves both ways, laying out and painting only the rows whose
/// range meets the viewport.
pub fn draw_unwrapped_rows(ui: &mut egui::Ui, pass: &mut ConsoleRowPass<'_>) {
    let content_width = measure_unwrapped_content_width(ui, pass.view);
    let row_heights: Vec<f32> = pass
        .view
        .lines
        .iter()
        .map(|line| display_line_count(line) as f32 * pass.line_height)
        .collect();
    let total_height: f32 = row_heights.iter().sum();

    egui::ScrollArea::both()
        .id_salt("console.rows.unwrapped")
        .stick_to_bottom(true)
        .auto_shrink([false, false])
        .show_viewport(ui, |ui, viewport| {
            let content_origin = ui.cursor().min;
            // Fix the content's size first: the scrollbars read the content's
            // minimum rect, and the rows are painted at computed positions
            // rather than laid out by the cursor.
            let _ = ui.allocate_exact_size(
                egui::vec2(content_width, total_height),
                egui::Sense::hover(),
            );
            // The background sits under the rows, so a click on one picks the
            // row and a click on the empty space clears the selection.
            let background = ui.interact(
                egui::Rect::from_min_size(content_origin, egui::vec2(content_width, total_height)),
                ui.id().with("console.rows.background"),
                egui::Sense::click(),
            );
            let mut row_top = 0.0;
            for (row_index, line) in pass.view.lines.iter().enumerate() {
                let row_height = row_heights[row_index];
                let row_content_rect = egui::Rect::from_min_size(
                    egui::pos2(0.0, row_top),
                    egui::vec2(content_width, row_height),
                );
                let row_rect = egui::Rect::from_min_size(
                    content_origin + egui::vec2(0.0, row_top),
                    egui::vec2(content_width, row_height),
                );
                row_top += row_height;
                if !viewport.intersects(row_content_rect) {
                    continue;
                }
                let response = ui.interact(
                    row_rect,
                    ui.id().with(("console.row", line.seq)),
                    egui::Sense::click(),
                );
                apply_console_row_input(ui, pass, &response, line);
                paint_console_row_background(ui, pass.session, line, row_index, row_rect);
                let job = build_row_job(ui, line, content_width, pass.line_height);
                let galley = ui.painter().layout_job(job);
                ui.painter()
                    .galley(row_rect.left_top(), galley, style::text());
            }
            if background.clicked() {
                pass.session.selection.clear();
            }
        });
}

/// Paints a row's background: the selection's fill and bar when the row is
/// selected, else the stripe on every second row (the second, the fourth and
/// so on).
pub fn paint_console_row_background(
    ui: &egui::Ui,
    session: &ConsoleSession,
    line: &ConsoleLine,
    row_index: usize,
    rect: egui::Rect,
) {
    if session.selection.contains(line.seq) {
        style::selected_row(ui, rect);
    } else if row_index % 2 == 1 {
        ui.painter()
            .rect_filled(rect, egui::CornerRadius::ZERO, style::log_stripe());
    }
}

/// Applies a row's input: a click selects the line, a Shift-click extends the
/// range from the anchor, a Ctrl-click toggles the line, and the context
/// menu's Copy puts the selection on the clipboard.
pub fn apply_console_row_input(
    ui: &egui::Ui,
    pass: &mut ConsoleRowPass<'_>,
    response: &egui::Response,
    line: &ConsoleLine,
) {
    let mut copy_clicked = false;
    context_menu("console", response, &mut *pass.regions, &mut |ui| {
        if widgets::record_response(
            ElementRole::Button,
            Some(CONSOLE_COPY_LABEL),
            ui.button(CONSOLE_COPY_LABEL),
        )
        .clicked()
        {
            copy_clicked = true;
            ui.close();
        }
    });
    if copy_clicked {
        queue_console_copy(pass.view, pass.session, pass.clipboard);
    }
    if !response.clicked() {
        return;
    }
    let modifiers = ui.input(|input| input.modifiers);
    if modifiers.shift {
        let displayed_sequences: Vec<u64> = pass.view.lines.iter().map(|line| line.seq).collect();
        pass.session
            .selection
            .select_range(line.seq, &displayed_sequences);
    } else if modifiers.command {
        pass.session.selection.toggle_one(line.seq);
    } else {
        pass.session.selection.select_one(line.seq);
    }
}

/// Consumes Ctrl+C for the console's selection when no widget holds the
/// keyboard focus: a focused text field keeps the chord for its own copy.
pub fn consume_console_copy_chord(
    ui: &egui::Ui,
    view: &ConsoleView,
    session: &ConsoleSession,
    clipboard: &mut EditorClipboard,
) {
    if ui.memory(|memory| memory.focused().is_some()) {
        return;
    }
    let pressed = ui.input_mut(|input| {
        input.consume_shortcut(&egui::KeyboardShortcut::new(
            egui::Modifiers::COMMAND,
            egui::Key::C,
        ))
    });
    if pressed {
        queue_console_copy(view, session, clipboard);
    }
}

/// Queues the selected lines' terminal text for the OS clipboard.
pub fn queue_console_copy(
    view: &ConsoleView,
    session: &ConsoleSession,
    clipboard: &mut EditorClipboard,
) {
    let text = console::copy_selected_text(&view.lines, &session.selection);
    if text.is_empty() {
        return;
    }
    clipboard.request = Some(ClipboardRequest::Write(text));
}

/// The display lines of `line`: its heading plus one per body line, the count
/// the unwrapped layout gives the row's height.
pub fn display_line_count(line: &ConsoleLine) -> usize {
    1 + console::split_message_body(&line.message).lines().count()
}

/// The advance width of one monospace character, in points: the width the
/// style's monospace font gives `"M"`. An unwrapped row's content width is
/// `widest_columns` of these.
pub fn measure_monospace_advance(ui: &egui::Ui) -> f32 {
    let font = ui
        .style()
        .text_styles
        .get(&egui::TextStyle::Monospace)
        .cloned()
        .unwrap_or_else(|| egui::FontId::monospace(12.0));
    ui.painter()
        .layout_no_wrap("M".to_string(), font, style::text())
        .size()
        .x
}

/// Builds the layout job of one console row at `max_width` points: the time
/// dimmed, the padded level word in its level colour, the target in the target
/// colour, then the message, its fields with dimmed names and a block's body
/// lines behind the gutter.
pub fn build_row_job(
    ui: &egui::Ui,
    line: &ConsoleLine,
    max_width: f32,
    line_height: f32,
) -> egui::text::LayoutJob {
    let font = ui
        .style()
        .text_styles
        .get(&egui::TextStyle::Monospace)
        .cloned()
        .unwrap_or_else(|| egui::FontId::monospace(12.0));
    let format_for = |color: egui::Color32| egui::TextFormat {
        font_id: font.clone(),
        color,
        line_height: Some(line_height),
        ..Default::default()
    };
    let dim = format_for(style::log_dim());
    let plain = format_for(style::text());
    let target = format_for(style::log_target());
    let level = format_for(console_level_colour(line.level));

    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = max_width;
    job.wrap.break_anywhere = true;
    let fields_text = console::format_fields_text(&line.fields);
    let heading = console::split_heading_without_fields(line, &fields_text);
    let body = console::split_message_body(&line.message);

    append_run(&mut job, &line.time, &dim);
    if !line.time.is_empty() {
        append_run(&mut job, " ", &dim);
    }
    append_run(&mut job, console::format_level_label(line.level), &level);
    append_run(&mut job, " ", &plain);
    append_run(&mut job, &line.target, &target);
    if !heading.is_empty() {
        append_run(&mut job, "  ", &plain);
        append_run(&mut job, heading, &plain);
    }
    if !line.fields.is_empty() {
        if heading.is_empty() {
            append_run(&mut job, "  ", &plain);
        } else {
            append_run(&mut job, pill_core::telemetry::FIELD_SEPARATOR, &dim);
        }
        for (field_index, field) in line.fields.iter().enumerate() {
            if field_index > 0 {
                append_run(&mut job, " ", &plain);
            }
            append_run(&mut job, &field.name, &dim);
            append_run(&mut job, "=", &dim);
            append_run(&mut job, &field.rendered_value, &plain);
        }
    }
    if !body.is_empty() {
        for body_line in body.lines() {
            append_run(&mut job, "\n", &plain);
            append_run(&mut job, console::CONSOLE_BLOCK_GUTTER, &dim);
            append_run(&mut job, body_line, &plain);
        }
    }
    job
}

/// Appends one coloured run to a layout job. An empty run adds nothing, so a
/// line with no time or no message keeps no stray space.
pub fn append_run(job: &mut egui::text::LayoutJob, text: &str, format: &egui::TextFormat) {
    if text.is_empty() {
        return;
    }
    job.append(text, 0.0, format.clone());
}

/// The height of one console text line, in points: the monospace style's row
/// height. Every row's text format sets the same height, so a wrapped row and
/// the row-height arithmetic of an unwrapped one count the same lines.
pub fn measure_console_line_height(ui: &egui::Ui) -> f32 {
    ui.text_style_height(&egui::TextStyle::Monospace)
}

/// Returns the colour of a level's word: the palette's log colours, the same
/// colours a toast uses for its notice level, so one level reads the same
/// everywhere.
pub fn console_level_colour(level: u8) -> egui::Color32 {
    match level {
        0..=1 => style::log_trace(),
        2 => style::log_debug(),
        4 => style::log_warn(),
        5 => style::log_error(),
        _ => style::log_info(),
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::test_support::*;
    use pill_core::telemetry::capture::LogField;

    /// One console row with no time and no fields, for a test view.
    fn make_console_line(sequence: u64, level: u8, target: &str, message: &str) -> ConsoleLine {
        ConsoleLine {
            seq: sequence,
            level,
            target: target.to_string(),
            time: String::new(),
            message: message.to_string(),
            fields: Vec::new(),
            channel: ConsoleChannel::of_target(target),
        }
    }

    /// The snapshot whose Console view holds `lines`, with the filters wide
    /// open.
    fn snapshot_with_lines(lines: Vec<ConsoleLine>) -> EditorSnapshot {
        let mut console_state = ConsoleState::default();
        for line in lines {
            console_state.push(line);
        }
        EditorSnapshot {
            console: console_state.view(),
            ..Default::default()
        }
    }

    /// One pass of the Console tab over the test screen; returns the pass's
    /// output for text and fill checks.
    fn draw_console_pass(
        egui_context: &egui::Context,
        snapshot: &EditorSnapshot,
        filters: &mut ConsoleFilterSettings,
        session: &mut ConsoleSession,
        clipboard: &mut EditorClipboard,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let mut regions = Vec::new();
        draw_console_pass_in(
            egui_context,
            snapshot,
            filters,
            session,
            clipboard,
            &mut regions,
            events,
        )
    }

    /// One pass of the Console tab with the caller's overlay regions, so a
    /// test reads the rectangles a row's menu claimed.
    fn draw_console_pass_in(
        egui_context: &egui::Context,
        snapshot: &EditorSnapshot,
        filters: &mut ConsoleFilterSettings,
        session: &mut ConsoleSession,
        clipboard: &mut EditorClipboard,
        regions: &mut Vec<ShellRect>,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let raw_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 720.0),
            )),
            events,
            ..Default::default()
        };
        let mut frame_output = egui_context.run_ui(raw_input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                console_panel(ui, snapshot, filters, session, clipboard, regions);
            });
        });
        frame_output.textures_delta.clear();
        frame_output
    }

    /// The texts a pass painted, each with the colours of its runs, so a test
    /// reads which part of a row is dim and which is coloured.
    fn collect_text_colours(
        shapes: &[egui::epaint::ClippedShape],
    ) -> Vec<(String, Vec<egui::Color32>)> {
        fn collect_nested(
            nested_shapes: &[egui::Shape],
            collected: &mut Vec<(String, Vec<egui::Color32>)>,
        ) {
            for shape in nested_shapes {
                match shape {
                    egui::Shape::Text(text) => {
                        let colours = text
                            .galley
                            .job
                            .sections
                            .iter()
                            .map(|section| section.format.color)
                            .collect();
                        collected.push((text.galley.text().to_string(), colours));
                    }
                    egui::Shape::Vec(children) => collect_nested(children, collected),
                    _ => {}
                }
            }
        }
        let mut painted = Vec::new();
        for clipped in shapes {
            collect_nested(std::slice::from_ref(&clipped.shape), &mut painted);
        }
        painted
    }

    /// The rectangle the recorded icon button `label` occupied in the last
    /// pass; fails with the recorded labels when it was not recorded.
    fn find_recorded_control(debugger: &EditorUiDebugger, label: &str) -> egui::Rect {
        debugger
            .elements
            .iter()
            .find(|recorded| {
                recorded.role == ElementRole::IconButton && recorded.label.as_deref() == Some(label)
            })
            .map(|recorded| recorded.rect)
            .unwrap_or_else(|| {
                let labels: Vec<&str> = debugger
                    .elements
                    .iter()
                    .filter_map(|recorded| recorded.label.as_deref())
                    .collect();
                panic!("no icon button recorded as `{label}`: {labels:?}")
            })
    }

    /// The filter row draws the four level toggles with their counts, the two
    /// channel toggles and the wrap and clear buttons in one row, recording
    /// each control for the UI debugger.
    #[test]
    fn the_filter_row_records_its_controls_in_one_row() {
        let mut error_line = make_console_line(1, 5, "engine::ecs", "gpu error");
        error_line.time = "[09:05:07:042]".to_string();
        let mut warning_line = make_console_line(2, 4, "engine::ecs", "shader warning");
        warning_line.time = "[09:05:07:043]".to_string();
        let mut info_line = make_console_line(3, 3, "engine::ecs", "reload finished");
        info_line.time = "[09:05:07:044]".to_string();
        let snapshot = snapshot_with_lines(vec![error_line, warning_line, info_line]);

        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let mut filters = ConsoleFilterSettings::default();
        let mut session = ConsoleSession::default();
        let mut clipboard = EditorClipboard::default();
        let mut debugger = EditorUiDebugger::default();
        debugger.set_enabled(true);
        begin_pass(&debugger);
        let frame_output = draw_console_pass(
            &egui_context,
            &snapshot,
            &mut filters,
            &mut session,
            &mut clipboard,
            Vec::new(),
        );
        end_pass(&mut debugger);

        let control_labels = [
            ("error", "5"),
            ("warn", "4"),
            ("info", "3"),
            ("debug", "2"),
            ("engine", ""),
            ("game", ""),
            ("wrap", ""),
            ("clear", ""),
        ];
        let mut row_center = None;
        for (label, _) in control_labels {
            let rect = find_recorded_control(&debugger, label);
            match row_center {
                None => row_center = Some(rect.center().y),
                Some(center) => assert!(
                    (rect.center().y - center).abs() < 1.0,
                    "the `{label}` control sits in the one filter row: {rect:?} against y {center}"
                ),
            }
        }

        // Each level toggle paints its count beside its name; the label the
        // debugger records stays the toggle's name alone.
        let painted = collect_painted_texts(&frame_output.shapes);
        for (label, count_text) in control_labels {
            if count_text.is_empty() {
                continue;
            }
            assert!(
                painted.iter().any(|(text, _)| text == label),
                "the level toggle `{label}` paints its name: {painted:?}"
            );
        }
        assert!(
            painted.iter().any(|(text, _)| text == "0"),
            "the debug toggle shows its zero count: {painted:?}"
        );
    }

    /// A line paints its time, padded level word, target, message and fields
    /// as one row, each part in the console's own colour.
    #[test]
    fn a_line_paints_the_terminal_colours() {
        let mut line = make_console_line(1, 3, "engine::engine", "tick | count=2");
        line.time = "[09:05:07:042]".to_string();
        line.fields = vec![LogField {
            name: "count".to_string(),
            rendered_value: "2".to_string(),
        }];
        let snapshot = snapshot_with_lines(vec![line]);

        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let mut filters = ConsoleFilterSettings::default();
        let mut session = ConsoleSession::default();
        let mut clipboard = EditorClipboard::default();
        let frame_output = draw_console_pass(
            &egui_context,
            &snapshot,
            &mut filters,
            &mut session,
            &mut clipboard,
            Vec::new(),
        );

        let painted_rows = collect_text_colours(&frame_output.shapes);
        let (row_text, row_colours) = painted_rows
            .iter()
            .find(|(text, _)| text.starts_with("[09:05:07:042]"))
            .expect("the row paints its time first");
        assert_eq!(
            row_text,
            "[09:05:07:042] INFO  engine::engine  tick | count=2"
        );
        for expected in [
            style::log_dim(),
            style::log_info(),
            style::log_target(),
            style::text(),
        ] {
            assert!(
                row_colours.contains(&expected),
                "the row paints the colour {expected:?}: {row_colours:?}"
            );
        }
    }

    /// A multi-line message paints its heading on the timestamp's line and its
    /// body lines behind the gutter.
    #[test]
    fn a_block_paints_its_body_behind_the_gutter() {
        let mut line = make_console_line(
            1,
            4,
            "engine::hot_reload",
            "Modules to build: | total=2\n1. pill_spline\n2. project",
        );
        line.time = "[09:05:07:043]".to_string();
        line.fields = vec![LogField {
            name: "total".to_string(),
            rendered_value: "2".to_string(),
        }];
        let snapshot = snapshot_with_lines(vec![line]);

        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let mut filters = ConsoleFilterSettings::default();
        let mut session = ConsoleSession::default();
        let mut clipboard = EditorClipboard::default();
        let frame_output = draw_console_pass(
            &egui_context,
            &snapshot,
            &mut filters,
            &mut session,
            &mut clipboard,
            Vec::new(),
        );

        let painted = collect_painted_texts(&frame_output.shapes);
        assert!(
            painted.iter().any(|(text, _)| text
                == "[09:05:07:043] WARN  engine::hot_reload  Modules to build: | total=2\n│ 1. pill_spline\n│ 2. project"),
            "the block's heading and guttered body: {painted:?}"
        );
    }

    /// Every second row paints its stripe across the panel, and the rows on
    /// either side of it do not.
    #[test]
    fn every_second_row_paints_its_stripe() {
        let lines: Vec<ConsoleLine> = (1..=3u64)
            .map(|sequence| {
                let mut line = make_console_line(sequence, 3, "engine::ecs", "tick");
                line.time = format!("[09:05:07:04{sequence}]");
                line
            })
            .collect();
        let snapshot = snapshot_with_lines(lines);

        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let mut filters = ConsoleFilterSettings::default();
        let mut session = ConsoleSession::default();
        let mut clipboard = EditorClipboard::default();
        let frame_output = draw_console_pass(
            &egui_context,
            &snapshot,
            &mut filters,
            &mut session,
            &mut clipboard,
            Vec::new(),
        );

        let painted = collect_painted_texts(&frame_output.shapes);
        let row_rect = |time: &str| {
            painted
                .iter()
                .find(|(text, _)| text.starts_with(time))
                .map(|(_, rect)| *rect)
                .unwrap_or_else(|| panic!("no row painted its time {time}: {painted:?}"))
        };
        let first_row = row_rect("[09:05:07:041]");
        let second_row = row_rect("[09:05:07:042]");
        let third_row = row_rect("[09:05:07:043]");

        let stripes: Vec<egui::Rect> = collect_painted_fills(&frame_output.shapes)
            .into_iter()
            .filter(|(_, fill)| *fill == style::log_stripe())
            .map(|(rect, _)| rect)
            .collect();
        assert_eq!(stripes.len(), 1, "the second row alone paints a stripe");
        let stripe = stripes[0];
        assert!(
            stripe.min.y <= second_row.min.y && second_row.max.y <= stripe.max.y,
            "the stripe spans the second row: {stripe:?} around {second_row:?}"
        );
        assert!(
            stripe.width() > 200.0,
            "the stripe spans the panel's width: {stripe:?}"
        );
        assert!(
            third_row.min.y >= stripe.max.y - 0.5,
            "the first and third rows sit outside the stripe: {first_row:?}, {third_row:?}, {stripe:?}"
        );
    }

    /// The wrap toggle flips the session's wrap flag, and the clear button
    /// sets the clear request and drops the selection.
    #[test]
    fn the_wrap_and_clear_buttons_change_the_session() {
        let snapshot = snapshot_with_lines(vec![make_console_line(1, 3, "engine::ecs", "tick")]);

        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let mut filters = ConsoleFilterSettings::default();
        let mut session = ConsoleSession::default();
        let mut clipboard = EditorClipboard::default();
        assert!(session.wrap, "the rows wrap at first");
        session.selection.select_one(1);

        let mut debugger = EditorUiDebugger::default();
        debugger.set_enabled(true);
        begin_pass(&debugger);
        draw_console_pass(
            &egui_context,
            &snapshot,
            &mut filters,
            &mut session,
            &mut clipboard,
            Vec::new(),
        );
        end_pass(&mut debugger);
        let wrap_position = find_recorded_control(&debugger, CONSOLE_WRAP_LABEL).center();
        let clear_position = find_recorded_control(&debugger, CONSOLE_CLEAR_LABEL).center();

        draw_console_pass(
            &egui_context,
            &snapshot,
            &mut filters,
            &mut session,
            &mut clipboard,
            click_at(wrap_position),
        );
        assert!(!session.wrap, "the wrap button turns wrapping off");
        draw_console_pass(
            &egui_context,
            &snapshot,
            &mut filters,
            &mut session,
            &mut clipboard,
            click_at(wrap_position),
        );
        assert!(session.wrap, "a second click turns wrapping back on");

        draw_console_pass(
            &egui_context,
            &snapshot,
            &mut filters,
            &mut session,
            &mut clipboard,
            click_at(clear_position),
        );
        assert!(
            session.clear_requested,
            "the clear button asks for the history to be emptied"
        );
        assert!(
            session.selection.is_empty(),
            "the clear button drops the selection"
        );
    }

    /// A pointer click at `pos` with `modifiers` held: the modifier state
    /// first, as the input bridge sends it, then the press and the release.
    fn build_click_with_modifiers(pos: egui::Pos2, modifiers: egui::Modifiers) -> Vec<egui::Event> {
        let mut events = vec![egui::Event::ModifiersChanged(modifiers)];
        events.extend(click_at(pos));
        events
    }

    /// A right-click at `pos`: the press and the release of the secondary
    /// button.
    fn build_right_click_at(pos: egui::Pos2) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Secondary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            },
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Secondary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            },
        ]
    }

    /// A Ctrl+C press: the command modifier held and the C key pressed.
    fn copy_chord() -> Vec<egui::Event> {
        vec![
            egui::Event::ModifiersChanged(egui::Modifiers::COMMAND),
            egui::Event::Key {
                key: egui::Key::C,
                physical_key: Some(egui::Key::C),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            },
        ]
    }

    /// The rectangle the text `text` was painted in during the last pass.
    fn find_painted_rect(frame_output: &egui::FullOutput, text: &str) -> egui::Rect {
        let painted = collect_painted_texts(&frame_output.shapes);
        painted
            .iter()
            .find(|(painted_text, _)| painted_text == text)
            .map(|(_, rect)| *rect)
            .unwrap_or_else(|| panic!("no text `{text}` was painted: {painted:?}"))
    }

    /// With wrapping off the scroll area is as wide as the longest line, and
    /// with short lines it is just the panel's width.
    #[test]
    fn the_unwrapped_scroll_is_as_wide_as_the_longest_line() {
        let mut long_line = make_console_line(1, 3, "engine::ecs", &"x".repeat(400));
        long_line.time = "[09:05:07:042]".to_string();
        let long_snapshot = snapshot_with_lines(vec![long_line]);
        let short_snapshot =
            snapshot_with_lines(vec![make_console_line(1, 3, "engine::ecs", "tick")]);

        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let mut measured_widths = Vec::new();
        for snapshot in [&long_snapshot, &short_snapshot] {
            let mut measured_content_width = 0.0;
            let mut measured_panel_width = 0.0;
            let mut frame_output = egui_context.run_ui(egui::RawInput::default(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.allocate_ui(egui::vec2(500.0, 300.0), |ui| {
                        measured_panel_width = ui.available_width();
                        measured_content_width =
                            measure_unwrapped_content_width(ui, &snapshot.console);
                    });
                });
            });
            frame_output.textures_delta.clear();
            measured_widths.push((measured_panel_width, measured_content_width));
        }
        let (long_panel, long_width) = measured_widths[0];
        let (short_panel, short_width) = measured_widths[1];
        assert_eq!(
            short_width, short_panel,
            "a short line's content width is the panel's width"
        );
        assert!(
            long_width > long_panel,
            "the long line widens the content past the panel: {long_width} against {long_panel}"
        );
    }

    /// A long list lays out and paints only the rows its viewport shows, and
    /// the list stays scrolled to the bottom.
    #[test]
    fn only_the_visible_rows_are_painted_in_a_long_list() {
        let lines: Vec<ConsoleLine> = (0..180u64)
            .map(|index| {
                let mut line =
                    make_console_line(index + 1, 3, "engine::ecs", &format!("tick {index}"));
                line.time = "[09:05:07:042]".to_string();
                line
            })
            .collect();
        let snapshot = snapshot_with_lines(lines);

        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let mut filters = ConsoleFilterSettings::default();
        let mut session = ConsoleSession::default();
        let mut clipboard = EditorClipboard::default();
        session.wrap = false;
        for _ in 0..3 {
            let frame_output = draw_console_pass(
                &egui_context,
                &snapshot,
                &mut filters,
                &mut session,
                &mut clipboard,
                Vec::new(),
            );
            let painted_rows = collect_painted_texts(&frame_output.shapes)
                .into_iter()
                .filter(|(text, _)| text.starts_with("[09:05:07:042]"))
                .count();
            assert!(
                painted_rows > 5,
                "the viewport shows a run of rows: {painted_rows} painted"
            );
            assert!(
                painted_rows < 120,
                "a long list paints only the rows its viewport shows: {painted_rows} painted"
            );
        }
        let latest_output = draw_console_pass(
            &egui_context,
            &snapshot,
            &mut filters,
            &mut session,
            &mut clipboard,
            Vec::new(),
        );
        let painted = collect_painted_texts(&latest_output.shapes);
        assert!(
            painted.iter().any(|(text, _)| text.contains("tick 179")),
            "the list sticks to the bottom, showing its newest rows: {painted:?}"
        );
        assert!(
            !painted.iter().any(|(text, _)| text.contains("tick 0")),
            "the oldest row scrolled out of the viewport: {painted:?}"
        );
    }

    /// A click selects a line, a Shift-click extends the range from the
    /// anchor, a Ctrl-click toggles one line, and a click on empty space
    /// clears the selection; a selected row paints the selection fill and bar.
    #[test]
    fn a_click_selects_a_row_and_the_modifiers_extend_it() {
        let snapshot = snapshot_with_lines(vec![
            make_console_line(1, 3, "engine::ecs", "first row"),
            make_console_line(2, 3, "engine::ecs", "second row"),
            make_console_line(3, 3, "engine::ecs", "third row"),
        ]);

        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let mut filters = ConsoleFilterSettings::default();
        let mut session = ConsoleSession::default();
        let mut clipboard = EditorClipboard::default();
        let frame_output = draw_console_pass(
            &egui_context,
            &snapshot,
            &mut filters,
            &mut session,
            &mut clipboard,
            Vec::new(),
        );
        let first_row = find_painted_rect(&frame_output, "INFO  engine::ecs  first row").center();
        let third_row = find_painted_rect(&frame_output, "INFO  engine::ecs  third row").center();

        let selected = draw_console_pass(
            &egui_context,
            &snapshot,
            &mut filters,
            &mut session,
            &mut clipboard,
            click_at(first_row),
        );
        assert_eq!(session.selection.selected_count(), 1);
        assert!(session.selection.contains(1), "a click selects its row");
        let fills = collect_painted_fills(&selected.shapes);
        assert!(
            fills.iter().any(|(_, fill)| *fill == style::selection()),
            "the selected row paints the selection fill"
        );
        assert!(
            fills
                .iter()
                .any(|(_, fill)| *fill == style::selection_bar()),
            "the selected row paints the selection bar"
        );

        draw_console_pass(
            &egui_context,
            &snapshot,
            &mut filters,
            &mut session,
            &mut clipboard,
            build_click_with_modifiers(third_row, egui::Modifiers::SHIFT),
        );
        assert_eq!(
            session.selection.selected_count(),
            3,
            "Shift extends the range"
        );
        for sequence in 1..=3 {
            assert!(session.selection.contains(sequence));
        }

        draw_console_pass(
            &egui_context,
            &snapshot,
            &mut filters,
            &mut session,
            &mut clipboard,
            build_click_with_modifiers(third_row, egui::Modifiers::COMMAND),
        );
        assert!(
            !session.selection.contains(3),
            "Ctrl-click toggles one line"
        );
        assert_eq!(session.selection.selected_count(), 2);

        // A click on the empty space below the rows clears the selection.
        draw_console_pass(
            &egui_context,
            &snapshot,
            &mut filters,
            &mut session,
            &mut clipboard,
            click_at(egui::pos2(100.0, 600.0)),
        );
        assert!(
            session.selection.is_empty(),
            "a click on empty space clears the selection"
        );
    }

    /// Ctrl+C queues the selected lines' terminal text for the clipboard,
    /// with the filter row's search field still keeping the chord for itself
    /// while it holds the keyboard focus.
    #[test]
    fn ctrl_c_queues_the_selected_lines_text() {
        let mut line = make_console_line(1, 3, "engine::engine", "tick");
        line.time = "[09:05:07:042]".to_string();
        let snapshot = snapshot_with_lines(vec![line]);

        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let mut filters = ConsoleFilterSettings::default();
        let mut session = ConsoleSession::default();
        let mut clipboard = EditorClipboard::default();
        session.selection.select_one(1);

        draw_console_pass(
            &egui_context,
            &snapshot,
            &mut filters,
            &mut session,
            &mut clipboard,
            copy_chord(),
        );
        assert_eq!(
            clipboard.request,
            Some(ClipboardRequest::Write(
                "[09:05:07:042] INFO  engine::engine  tick".to_string()
            )),
            "Ctrl+C queues the selected row's terminal text"
        );

        // A focused search field keeps the chord: the console must not copy.
        clipboard.request = None;
        let mut debugger = EditorUiDebugger::default();
        debugger.set_enabled(true);
        begin_pass(&debugger);
        draw_console_pass(
            &egui_context,
            &snapshot,
            &mut filters,
            &mut session,
            &mut clipboard,
            Vec::new(),
        );
        end_pass(&mut debugger);
        let search_field = debugger
            .elements
            .iter()
            .find(|recorded| recorded.role == ElementRole::TextField)
            .expect("the filter row records its search field")
            .rect;
        draw_console_pass(
            &egui_context,
            &snapshot,
            &mut filters,
            &mut session,
            &mut clipboard,
            click_at(search_field.center()),
        );
        draw_console_pass(
            &egui_context,
            &snapshot,
            &mut filters,
            &mut session,
            &mut clipboard,
            copy_chord(),
        );
        assert_eq!(
            clipboard.request, None,
            "a focused search field keeps the copy chord"
        );
    }

    /// The context menu a row opens offers Copy, which queues the selected
    /// lines' terminal text for the clipboard and claims the menu's rectangle
    /// as an overlay region.
    #[test]
    fn the_row_menu_copy_queues_the_selection() {
        let mut line = make_console_line(1, 3, "engine::engine", "tick");
        line.time = "[09:05:07:042]".to_string();
        let snapshot = snapshot_with_lines(vec![line]);

        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let mut filters = ConsoleFilterSettings::default();
        let mut session = ConsoleSession::default();
        let mut clipboard = EditorClipboard::default();
        let mut regions = Vec::new();
        session.selection.select_one(1);

        let frame_output = draw_console_pass(
            &egui_context,
            &snapshot,
            &mut filters,
            &mut session,
            &mut clipboard,
            Vec::new(),
        );
        let row_position =
            find_painted_rect(&frame_output, "[09:05:07:042] INFO  engine::engine  tick").center();
        draw_console_pass_in(
            &egui_context,
            &snapshot,
            &mut filters,
            &mut session,
            &mut clipboard,
            &mut regions,
            build_right_click_at(row_position),
        );
        let menu_output = draw_console_pass_in(
            &egui_context,
            &snapshot,
            &mut filters,
            &mut session,
            &mut clipboard,
            &mut regions,
            Vec::new(),
        );
        let copy_position = find_painted_rect(&menu_output, CONSOLE_COPY_LABEL).center();
        draw_console_pass_in(
            &egui_context,
            &snapshot,
            &mut filters,
            &mut session,
            &mut clipboard,
            &mut regions,
            click_at(copy_position),
        );
        assert_eq!(
            clipboard.request,
            Some(ClipboardRequest::Write(
                "[09:05:07:042] INFO  engine::engine  tick".to_string()
            )),
            "the menu's Copy queues the selected row's terminal text"
        );
        assert!(
            !regions.is_empty(),
            "the open menu claims its rectangle as an overlay region"
        );
    }
}
