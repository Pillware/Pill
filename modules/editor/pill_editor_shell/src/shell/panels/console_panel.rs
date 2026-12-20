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
//! The rows come from `ConsoleView` in the frame's snapshot: every line of the
//! history the filters leave, shared rather than copied. The tab only reads that snapshot and edits the session's filter copy and its
//! wrap and selection, so drawing it never needs the history the executable
//! keeps.
//!
//! Laying out text is the tab's main cost, so the rows arrive as a stream: a
//! pass lays out only rows on screen, newest first and only so much text, and
//! the next passes bring the rest. The session's `ConsoleRowLayouts` holds each
//! row's line count, which sizes the rows that are not drawn.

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
    (3, "info", icons::Icon::Info),
    (2, "debug", icons::Icon::Bug),
];

/// The channel toggles, in row order: each one's name, the channel it shows
/// and its icon.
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

/// How many bytes of row text one pass may lay out, which bounds what a frame
/// costs when many rows appear at once. A development build takes about 20
/// milliseconds for this much text. The row that crosses the limit is still
/// finished, so a long block appears whole.
pub const CONSOLE_LAYOUT_BYTES_PER_PASS: usize = 1500;

/// The egui id of the wrapped rows' scroll area.
pub const CONSOLE_WRAPPED_ROWS_ID: &str = "console.rows";

/// The egui id of the unwrapped rows' scroll area.
pub const CONSOLE_UNWRAPPED_ROWS_ID: &str = "console.rows.unwrapped";

/// The Copy row of a console line's context menu.
pub const CONSOLE_COPY_LABEL: &str = "Copy";

/// Draws the Console tab: the filter row and the counts line above, the
/// rows below.
pub fn draw_console_panel(
    ui: &mut egui::Ui,
    editor_snapshot: &EditorSnapshot,
    console_filters: &mut ConsoleFilterSettings,
    console_session: &mut ConsoleSession,
    editor_clipboard: &mut EditorClipboard,
    overlay_regions: &mut Vec<ShellRect>,
) {
    let console_view = &editor_snapshot.console;
    draw_filter_row(ui, console_view, console_filters, console_session);
    // The copy chord is read after the filter row has drawn, so a focused
    // search field keeps Ctrl+C for its own copy.
    consume_console_copy_chord(ui, console_view, console_session, editor_clipboard);
    ui.separator();
    // The counts line reads as `visible of total`: how many lines the filters
    // leave out of the history. The history drops its oldest lines at its cap,
    // so `total` counts only the lines it kept.
    ui.label(
        egui::RichText::new(format!(
            "{} of {} lines (levels {}, channels {}, search {})",
            console_view.visible_line_count,
            console_view.total_line_count,
            console_view.levels.summary(),
            console_view.channels.summary(),
            if console_filters.search_text.trim().is_empty() {
                "-"
            } else {
                console_filters.search_text.as_str()
            }
        ))
        .small()
        .color(style::text()),
    );
    let copy_shortcut = find_command_shortcut(&editor_snapshot.commands, "editor.copy");
    draw_rows(
        ui,
        console_view,
        console_session,
        editor_clipboard,
        overlay_regions,
        copy_shortcut,
    );
}

/// Draws the filter row in one `editor.metrics.row_height` line: the four level toggles
/// with their counts, the two channel toggles, the search field, and the wrap
/// and clear buttons at the right edge.
pub fn draw_filter_row(
    ui: &mut egui::Ui,
    console_view: &ConsoleView,
    console_filters: &mut ConsoleFilterSettings,
    console_session: &mut ConsoleSession,
) {
    let console_metrics = style::editor_tokens().console;
    let row_metrics = style::editor_metrics();
    let (row_rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), row_metrics.row_height),
        egui::Sense::hover(),
    );
    // The left group holds the filters' toggles and the search field. A
    // second child, laid out from the right edge of the same rectangle,
    // holds the two actions, so they sit at the row's end whatever the panel's
    // width.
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
                    .active(console_filters.levels.shows(level))
                    .count(console_view.level_counts.count(level)),
            ),
        );
        if tooltip::on_hover_text(level_button, format!("show {level_name} lines")).clicked() {
            console_filters.levels.toggle(level);
        }
    }
    left_row.separator();
    for (channel_name, channel, channel_icon) in CONSOLE_CHANNELS {
        let channel_button = widgets::record_response(
            ElementRole::IconButton,
            Some(channel_name),
            left_row.add(
                icons::IconButton::new(channel_icon, channel_name)
                    .active(console_filters.channels.shows(channel)),
            ),
        );
        if channel_button.clicked() {
            match channel {
                ConsoleChannel::Engine => {
                    console_filters.channels.engine_enabled =
                        !console_filters.channels.engine_enabled
                }
                ConsoleChannel::Game => {
                    console_filters.channels.game_enabled = !console_filters.channels.game_enabled
                }
            }
        }
    }
    left_row.separator();
    left_row.label("Search");
    let search_id = left_row.make_persistent_id("console.search");
    left_row.allocate_ui(
        egui::vec2(console_metrics.search_width, row_metrics.row_height),
        |ui| {
            value_field::draw_text_field(ui, search_id, &mut console_filters.search_text, None);
        },
    );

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
    if tooltip::on_hover_text(clear_button, "clear the console history").clicked() {
        console_session.clear_requested = true;
        console_session.selection.clear();
    }
    let wrap_button = widgets::record_response(
        ElementRole::IconButton,
        Some(CONSOLE_WRAP_LABEL),
        right_row.add(
            icons::IconButton::new(icons::Icon::ArrowsOutLineHorizontal, CONSOLE_WRAP_LABEL)
                .active(console_session.should_wrap_rows),
        ),
    );
    if tooltip::on_hover_text(wrap_button, "wrap long lines").clicked() {
        console_session.should_wrap_rows = !console_session.should_wrap_rows;
    }
}

/// Draws the rows the filters leave, oldest first: wrapped at the panel's
/// width, or unwrapped at the widest line's width when the session turned
/// wrapping off.
pub fn draw_rows(
    ui: &mut egui::Ui,
    console_view: &ConsoleView,
    console_session: &mut ConsoleSession,
    editor_clipboard: &mut EditorClipboard,
    overlay_regions: &mut Vec<ShellRect>,
    copy_shortcut: Option<&str>,
) {
    let line_height = measure_console_line_height(ui);
    let mut console_row_pass = ConsoleRowPass {
        console_view,
        console_session,
        editor_clipboard,
        overlay_regions,
        line_height,
        copy_shortcut,
    };
    draw_scrolling_rows(ui, &mut console_row_pass);
}

/// What one pass over the console rows carries: the view, the tab's session
/// and clipboard, the frame's overlay regions and the text line's height.
///
/// One value rather than a list of arguments, because placing the rows, reading
/// their input and painting them all take the same pass.
pub struct ConsoleRowPass<'a> {
    /// The view the rows belong to: its lines are the displayed order a
    /// Shift-click extends over.
    pub console_view: &'a ConsoleView,
    /// The tab's session state: wrapping, the selection and a pending clear.
    pub console_session: &'a mut ConsoleSession,
    /// The editor's clipboard, where a copy queues its write.
    pub editor_clipboard: &'a mut EditorClipboard,
    /// The frame's overlay regions, which an open row menu claims.
    pub overlay_regions: &'a mut Vec<ShellRect>,
    /// The height of one text line, the monospace style's row height.
    pub line_height: f32,
    /// The keys the row menu shows beside Copy.
    pub copy_shortcut: Option<&'a str>,
}

/// Draws the rows in a list that stays scrolled to the bottom: wrapped at the
/// panel's width, or as wide as the widest line in a list that scrolls both
/// ways.
///
/// Only the rows on screen are drawn. New text is laid out newest first, up to
/// [`CONSOLE_LAYOUT_BYTES_PER_PASS`] in one pass, and the rest follows in the
/// next passes, so opening the tab never waits for every row.
pub fn draw_scrolling_rows(ui: &mut egui::Ui, console_row_pass: &mut ConsoleRowPass<'_>) {
    let should_wrap_rows = console_row_pass.console_session.should_wrap_rows;
    let scroll_area = if should_wrap_rows {
        egui::ScrollArea::vertical().id_salt(CONSOLE_WRAPPED_ROWS_ID)
    } else {
        egui::ScrollArea::both().id_salt(CONSOLE_UNWRAPPED_ROWS_ID)
    };
    keep_reading_position(ui, console_row_pass);
    scroll_area
        .stick_to_bottom(true)
        .auto_shrink([false, false])
        .show_viewport(ui, |ui, viewport| {
            let content_width = if should_wrap_rows {
                ui.available_width()
            } else {
                measure_unwrapped_content_width(ui, console_row_pass.console_view)
            };
            // A whole number of columns, so dragging the panel's edge lays the
            // rows out again once per character instead of once per point.
            let wrap_column_count = if should_wrap_rows {
                ((content_width / measure_monospace_advance_width(ui)) as usize).max(1)
            } else {
                usize::MAX
            };
            let (placed_rows, rows_height) =
                place_console_rows(ui, console_row_pass, wrap_column_count);

            // Fix the content's size first: the scrollbars read the content's
            // minimum rect, and the rows are painted at computed positions
            // rather than laid out by the cursor.
            let content_size = egui::vec2(content_width, rows_height.max(viewport.height()));
            let content_origin = ui.cursor().min;
            let _ = ui.allocate_exact_size(content_size, egui::Sense::hover());
            // The background sits under the rows, so a click on one picks the
            // row and a click on the empty space clears the selection.
            let background_response = ui.interact(
                egui::Rect::from_min_size(content_origin, content_size),
                ui.id().with("console.rows.background"),
                egui::Sense::click(),
            );
            if placed_rows.is_empty() {
                ui.painter().text(
                    content_origin,
                    egui::Align2::LEFT_TOP,
                    CONSOLE_EMPTY_LABEL,
                    egui::TextStyle::Body.resolve(ui.style()),
                    ui.visuals().weak_text_color(),
                );
            }

            let visible_rows = read_console_rows_input(
                ui,
                console_row_pass,
                &placed_rows,
                content_origin,
                content_width,
                viewport,
            );
            paint_visible_rows(ui, console_row_pass, &visible_rows, wrap_column_count);
            if background_response.clicked() {
                console_row_pass.console_session.selection.clear();
            }
        });
}

/// Moves the scroll offset up by the height of the rows a full history dropped
/// since the last pass, so the text a person scrolled back to stays where it
/// is. A list at the bottom is unaffected: it follows its newest row.
pub fn keep_reading_position(ui: &egui::Ui, console_row_pass: &mut ConsoleRowPass<'_>) {
    let Some(oldest_line) = console_row_pass.console_view.lines.first() else {
        return;
    };
    let console_session = &mut *console_row_pass.console_session;
    let dropped_line_count = console_session
        .row_layouts
        .forget_rows_before(oldest_line.sequence);
    if dropped_line_count == 0 {
        return;
    }
    let scroll_area_name = if console_session.should_wrap_rows {
        CONSOLE_WRAPPED_ROWS_ID
    } else {
        CONSOLE_UNWRAPPED_ROWS_ID
    };
    // `ScrollArea` salts its id with an `IdSalt`; a plain string gives another
    // id.
    let scroll_area_id = ui.make_persistent_id(egui::IdSalt::new(scroll_area_name));
    if let Some(mut scroll_state) = egui::scroll_area::State::load(ui.ctx(), scroll_area_id) {
        let dropped_height = dropped_line_count as f32 * console_row_pass.line_height;
        scroll_state.offset.y = (scroll_state.offset.y - dropped_height).max(0.0);
        scroll_state.store(ui.ctx(), scroll_area_id);
    }
}

/// One console row's place in the list.
pub struct PlacedConsoleRow {
    /// The row's index in the view's lines.
    pub row_index: usize,
    /// The row's top edge, in points: from the top of the list as
    /// [`place_console_rows`] returns it.
    pub top: f32,
    /// The layout the row's height comes from.
    pub row_layout: ConsoleRowLayout,
}

/// Places every row below the one before it, from its last layout or an
/// estimate. Returns the rows, oldest first, and the height of them all.
pub fn place_console_rows(
    ui: &egui::Ui,
    console_row_pass: &mut ConsoleRowPass<'_>,
    wrap_column_count: usize,
) -> (Vec<PlacedConsoleRow>, f32) {
    let current_pass = ui.ctx().cumulative_pass_nr();
    let row_layouts = &mut console_row_pass.console_session.row_layouts;
    row_layouts.forget_hidden_rows(&console_row_pass.console_view.lines);
    let mut placed_rows = Vec::with_capacity(console_row_pass.console_view.lines.len());
    let mut next_row_top = 0.0;
    for (row_index, console_line) in console_row_pass.console_view.lines.iter().enumerate() {
        let row_layout =
            row_layouts.find_or_estimate(console_line, wrap_column_count, current_pass);
        placed_rows.push(PlacedConsoleRow {
            row_index,
            top: next_row_top,
            row_layout,
        });
        next_row_top += row_layout.line_count as f32 * console_row_pass.line_height;
    }
    (placed_rows, next_row_top)
}

/// Applies the input of the rows `viewport` shows and returns those rows,
/// oldest first, each with its rectangle on screen.
///
/// A row whose context menu is open takes input even when it has scrolled off,
/// so lines that keep arriving do not close the menu.
pub fn read_console_rows_input<'rows>(
    ui: &egui::Ui,
    console_row_pass: &mut ConsoleRowPass<'_>,
    placed_rows: &'rows [PlacedConsoleRow],
    content_origin: egui::Pos2,
    content_width: f32,
    viewport: egui::Rect,
) -> Vec<(&'rows PlacedConsoleRow, egui::Rect)> {
    let console_view = console_row_pass.console_view;
    let is_any_menu_open = egui::Popup::is_any_open(ui.ctx());
    let mut visible_rows = Vec::new();
    for placed_row in placed_rows {
        let console_line = &console_view.lines[placed_row.row_index];
        let row_height = placed_row.row_layout.line_count as f32 * console_row_pass.line_height;
        let is_visible =
            placed_row.top < viewport.max.y && placed_row.top + row_height > viewport.min.y;
        let row_id = ui.id().with(("console.row", console_line.sequence));
        let has_open_menu =
            is_any_menu_open && egui::Popup::is_id_open(ui.ctx(), row_id.with("popup"));
        if !is_visible && !has_open_menu {
            continue;
        }
        let row_rect = egui::Rect::from_min_size(
            content_origin + egui::vec2(0.0, placed_row.top),
            egui::vec2(content_width, row_height),
        );
        let row_response = ui.interact(row_rect, row_id, egui::Sense::click());
        apply_console_row_input(ui, console_row_pass, &row_response, console_line);
        if is_visible {
            visible_rows.push((placed_row, row_rect));
        }
    }
    visible_rows
}

/// Paints the rows on screen, newest first, and asks for another pass while
/// some of them still wait for their text.
///
/// A row whose text egui still holds is always painted. Past the pass's layout
/// budget, a row that needs new text shows only its background, and a row that
/// needs a new width keeps its old one.
pub fn paint_visible_rows(
    ui: &egui::Ui,
    console_row_pass: &mut ConsoleRowPass<'_>,
    visible_rows: &[(&PlacedConsoleRow, egui::Rect)],
    wrap_column_count: usize,
) {
    let console_view = console_row_pass.console_view;
    let current_pass = ui.ctx().cumulative_pass_nr();
    let advance_width = measure_monospace_advance_width(ui);
    let mut laid_out_byte_count = 0;
    let mut is_another_pass_needed = false;
    for (placed_row, row_rect) in visible_rows.iter().rev() {
        let console_line = &console_view.lines[placed_row.row_index];
        paint_console_row_background(
            ui,
            console_row_pass.console_session,
            console_line,
            placed_row.row_index,
            *row_rect,
        );
        let is_text_kept = placed_row.row_layout.is_text_kept(current_pass);
        let needs_layout =
            !is_text_kept || placed_row.row_layout.wrap_column_count != wrap_column_count;
        let can_lay_out = laid_out_byte_count < CONSOLE_LAYOUT_BYTES_PER_PASS;
        if needs_layout && !can_lay_out {
            is_another_pass_needed = true;
            if !is_text_kept {
                continue;
            }
        }
        let drawn_column_count = if can_lay_out {
            wrap_column_count
        } else {
            placed_row.row_layout.wrap_column_count
        };
        // The quarter column keeps rounding in the glyph positions from
        // wrapping a line one character early.
        let wrap_width = if drawn_column_count == usize::MAX {
            f32::INFINITY
        } else {
            (drawn_column_count as f32 + 0.25) * advance_width
        };
        let layout_job =
            build_row_layout_job(ui, console_line, wrap_width, console_row_pass.line_height);
        if needs_layout && can_lay_out {
            laid_out_byte_count += layout_job.text.len();
        }
        let galley = ui.painter().layout_job(layout_job);
        let line_count = galley.rows.len().max(1);
        // The rows below move on the next pass, which places them from the
        // recorded count.
        is_another_pass_needed |= line_count != placed_row.row_layout.line_count;
        console_row_pass
            .console_session
            .row_layouts
            .record_drawn_row(
                console_line.sequence,
                ConsoleRowLayout {
                    wrap_column_count: drawn_column_count,
                    line_count,
                    last_drawn_pass: Some(current_pass),
                },
            );
        ui.painter()
            .galley(row_rect.left_top(), galley, style::text());
    }
    if is_another_pass_needed {
        ui.ctx().request_repaint();
    }
}

/// The content width of the unwrapped layout: the widest row's columns at the
/// monospace advance plus the right margin, and never narrower than the panel.
pub fn measure_unwrapped_content_width(ui: &egui::Ui, console_view: &ConsoleView) -> f32 {
    let console_metrics = style::editor_tokens().console;
    ((console_view.widest_row_column_count as f32) * measure_monospace_advance_width(ui)
        + console_metrics.unwrapped_margin)
        .max(ui.available_width())
}

/// Paints a row's background: the selection's fill and bar when the row is
/// selected, else the stripe on every second row (the second, the fourth and
/// so on).
pub fn paint_console_row_background(
    ui: &egui::Ui,
    console_session: &ConsoleSession,
    console_line: &ConsoleLine,
    row_index: usize,
    row_rect: egui::Rect,
) {
    if console_session.selection.contains(console_line.sequence) {
        style::paint_selected_row(ui, row_rect);
    } else if row_index % 2 == 1 {
        ui.painter()
            .rect_filled(row_rect, egui::CornerRadius::ZERO, style::log_stripe());
    }
}

/// Applies a row's input: a click selects the line, a Shift-click extends the
/// range from the anchor, a Ctrl-click toggles the line, and the context
/// menu's Copy puts the selection on the clipboard.
pub fn apply_console_row_input(
    ui: &egui::Ui,
    console_row_pass: &mut ConsoleRowPass<'_>,
    row_response: &egui::Response,
    console_line: &ConsoleLine,
) {
    let mut copy_clicked = false;
    let copy_shortcut = console_row_pass.copy_shortcut;
    open_context_menu(
        "console",
        row_response,
        &mut *console_row_pass.overlay_regions,
        &mut |ui| {
            let copy_row = MenuRow::new(CONSOLE_COPY_LABEL).with_shortcut(copy_shortcut);
            if add_menu_row(ui, copy_row).clicked() {
                copy_clicked = true;
                ui.close();
            }
        },
    );
    if copy_clicked {
        queue_console_copy(
            console_row_pass.console_view,
            console_row_pass.console_session,
            console_row_pass.editor_clipboard,
        );
    }
    if !row_response.clicked() {
        return;
    }
    let modifiers = ui.input(|input| input.modifiers);
    if modifiers.shift {
        let displayed_sequences: Vec<u64> = console_row_pass
            .console_view
            .lines
            .iter()
            .map(|line| line.sequence)
            .collect();
        console_row_pass
            .console_session
            .selection
            .select_range(console_line.sequence, &displayed_sequences);
    } else if modifiers.command {
        console_row_pass
            .console_session
            .selection
            .toggle_one(console_line.sequence);
    } else {
        console_row_pass
            .console_session
            .selection
            .select_one(console_line.sequence);
    }
}

/// Consumes Ctrl+C for the console's selection when no widget holds the
/// keyboard focus: a focused text field keeps the chord for its own copy.
pub fn consume_console_copy_chord(
    ui: &egui::Ui,
    console_view: &ConsoleView,
    console_session: &ConsoleSession,
    editor_clipboard: &mut EditorClipboard,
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
        queue_console_copy(console_view, console_session, editor_clipboard);
    }
}

/// Queues the selected lines' terminal text for the OS clipboard.
pub fn queue_console_copy(
    console_view: &ConsoleView,
    console_session: &ConsoleSession,
    editor_clipboard: &mut EditorClipboard,
) {
    let selected_text =
        console::format_selected_lines(&console_view.lines, &console_session.selection);
    if selected_text.is_empty() {
        return;
    }
    editor_clipboard.request = Some(ClipboardRequest::Write(selected_text));
}

/// The advance width of one monospace character, in points: the width the
/// style's monospace font gives `"M"`. An unwrapped row's content width is
/// `widest_row_column_count` of these.
pub fn measure_monospace_advance_width(ui: &egui::Ui) -> f32 {
    let font = ui
        .style()
        .text_styles
        .get(&egui::TextStyle::Monospace)
        .cloned()
        .unwrap_or_else(|| {
            egui::FontId::monospace(style::editor_tokens().console.fallback_text_size)
        });
    ui.painter()
        .layout_no_wrap("M".to_string(), font, style::text())
        .size()
        .x
}

/// Builds the layout job of one console row at `max_width` points: the time
/// dimmed, the padded level word in its level colour, the target in the target
/// colour, then the message, its fields with dimmed names and a block's body
/// lines behind the gutter.
pub fn build_row_layout_job(
    ui: &egui::Ui,
    console_line: &ConsoleLine,
    max_width: f32,
    line_height: f32,
) -> egui::text::LayoutJob {
    let font = ui
        .style()
        .text_styles
        .get(&egui::TextStyle::Monospace)
        .cloned()
        .unwrap_or_else(|| {
            egui::FontId::monospace(style::editor_tokens().console.fallback_text_size)
        });
    let build_text_format_for_colour = |color: egui::Color32| egui::TextFormat {
        font_id: font.clone(),
        color,
        line_height: Some(line_height),
        ..Default::default()
    };
    let dim_text_format = build_text_format_for_colour(style::log_dim());
    let plain_text_format = build_text_format_for_colour(style::text());
    let target_text_format = build_text_format_for_colour(style::log_target());
    let level_text_format = build_text_format_for_colour(console_level_colour(console_line.level));

    let mut layout_job = egui::text::LayoutJob::default();
    layout_job.wrap.max_width = max_width;
    layout_job.wrap.break_anywhere = true;
    let fields_text = console::format_fields_text(&console_line.fields);
    let heading = console::split_heading_without_fields(console_line, &fields_text);
    let body = console::split_message_body(&console_line.message);

    append_run(&mut layout_job, &console_line.time, &dim_text_format);
    if !console_line.time.is_empty() {
        append_run(&mut layout_job, " ", &dim_text_format);
    }
    append_run(
        &mut layout_job,
        console::format_level_label(console_line.level),
        &level_text_format,
    );
    append_run(&mut layout_job, " ", &plain_text_format);
    append_run(&mut layout_job, &console_line.target, &target_text_format);
    if !heading.is_empty() {
        append_run(&mut layout_job, "  ", &plain_text_format);
        append_run(&mut layout_job, heading, &plain_text_format);
    }
    if !console_line.fields.is_empty() {
        if heading.is_empty() {
            append_run(&mut layout_job, "  ", &plain_text_format);
        } else {
            append_run(
                &mut layout_job,
                pill_core::telemetry::FIELD_SEPARATOR,
                &dim_text_format,
            );
        }
        for (field_index, field) in console_line.fields.iter().enumerate() {
            if field_index > 0 {
                append_run(&mut layout_job, " ", &plain_text_format);
            }
            append_run(&mut layout_job, &field.name, &dim_text_format);
            append_run(&mut layout_job, "=", &dim_text_format);
            append_run(&mut layout_job, &field.rendered_value, &plain_text_format);
        }
    }
    if !body.is_empty() {
        for body_line in body.lines() {
            append_run(&mut layout_job, "\n", &plain_text_format);
            append_run(
                &mut layout_job,
                console::CONSOLE_BLOCK_GUTTER,
                &dim_text_format,
            );
            append_run(&mut layout_job, body_line, &plain_text_format);
        }
    }
    layout_job
}

/// Appends one coloured run to a layout job. An empty run adds nothing, so a
/// line with no time or no message keeps no stray space.
pub fn append_run(
    layout_job: &mut egui::text::LayoutJob,
    run_text: &str,
    text_format: &egui::TextFormat,
) {
    if run_text.is_empty() {
        return;
    }
    layout_job.append(run_text, 0.0, text_format.clone());
}

/// The height of one console text line, in points: the monospace style's row
/// height. Every row's text format sets the same height, so a wrapped row and
/// the row-height arithmetic of an unwrapped one count the same lines.
pub fn measure_console_line_height(ui: &egui::Ui) -> f32 {
    ui.text_style_height(&egui::TextStyle::Monospace)
}

/// Returns the colour of a level's word from the palette's log colours: trace
/// for levels 0 and 1, debug for 2, warn for 4, error for 5 and info for any
/// other level.
pub fn console_level_colour(console_level: u8) -> egui::Color32 {
    match console_level {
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
    fn make_console_line(
        line_sequence: u64,
        console_level: u8,
        log_target: &str,
        log_message: &str,
    ) -> ConsoleLine {
        ConsoleLine {
            sequence: line_sequence,
            level: console_level,
            target: log_target.to_string(),
            time: String::new(),
            message: log_message.to_string(),
            fields: Vec::new(),
            channel: ConsoleChannel::from_target(log_target),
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
        editor_snapshot: &EditorSnapshot,
        console_filters: &mut ConsoleFilterSettings,
        console_session: &mut ConsoleSession,
        editor_clipboard: &mut EditorClipboard,
        input_events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let mut overlay_regions = Vec::new();
        draw_console_pass_with_regions(
            egui_context,
            editor_snapshot,
            console_filters,
            console_session,
            editor_clipboard,
            &mut overlay_regions,
            input_events,
        )
    }

    /// One pass of the Console tab with the caller's overlay regions, so a
    /// test reads the rectangles a row's menu claimed.
    fn draw_console_pass_with_regions(
        egui_context: &egui::Context,
        editor_snapshot: &EditorSnapshot,
        console_filters: &mut ConsoleFilterSettings,
        console_session: &mut ConsoleSession,
        editor_clipboard: &mut EditorClipboard,
        overlay_regions: &mut Vec<ShellRect>,
        input_events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let raw_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 720.0),
            )),
            events: input_events,
            ..Default::default()
        };
        let mut frame_output = egui_context.run_ui(raw_input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                draw_console_panel(
                    ui,
                    editor_snapshot,
                    console_filters,
                    console_session,
                    editor_clipboard,
                    overlay_regions,
                );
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
        let mut painted_text_colours = Vec::new();
        visit_painted_shapes(shapes, |shape| {
            if let egui::Shape::Text(text) = shape {
                let colours = text
                    .galley
                    .job
                    .sections
                    .iter()
                    .map(|section| section.format.color)
                    .collect();
                painted_text_colours.push((text.galley.text().to_string(), colours));
            }
        });
        painted_text_colours
    }

    /// The rectangle the recorded icon button `label` occupied in the last
    /// pass; fails with the recorded labels when it was not recorded.
    fn find_recorded_control(
        editor_ui_debugger: &EditorUiDebugger,
        control_label: &str,
    ) -> egui::Rect {
        editor_ui_debugger
            .elements
            .iter()
            .find(|recorded| {
                recorded.role == ElementRole::IconButton
                    && recorded.label.as_deref() == Some(control_label)
            })
            .map(|recorded| recorded.rect)
            .unwrap_or_else(|| {
                let recorded_labels: Vec<&str> = editor_ui_debugger
                    .elements
                    .iter()
                    .filter_map(|recorded| recorded.label.as_deref())
                    .collect();
                panic!("no icon button recorded as `{control_label}`: {recorded_labels:?}")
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
        let editor_snapshot = snapshot_with_lines(vec![error_line, warning_line, info_line]);

        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut console_filters = ConsoleFilterSettings::default();
        let mut console_session = ConsoleSession::default();
        let mut editor_clipboard = EditorClipboard::default();
        let mut editor_ui_debugger = EditorUiDebugger::default();
        editor_ui_debugger.set_enabled(true);
        begin_pass(&editor_ui_debugger);
        let frame_output = draw_console_pass(
            &egui_context,
            &editor_snapshot,
            &mut console_filters,
            &mut console_session,
            &mut editor_clipboard,
            Vec::new(),
        );
        end_pass(&mut editor_ui_debugger);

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
            let rect = find_recorded_control(&editor_ui_debugger, label);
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
        let painted_texts = collect_painted_texts(&frame_output.shapes);
        for (label, count_text) in control_labels {
            if count_text.is_empty() {
                continue;
            }
            assert!(
                painted_texts.iter().any(|(text, _)| text == label),
                "the level toggle `{label}` paints its name: {painted_texts:?}"
            );
        }
        assert!(
            painted_texts.iter().any(|(text, _)| text == "0"),
            "the debug toggle shows its zero count: {painted_texts:?}"
        );
    }

    /// A line paints its time, padded level word, target, message and fields
    /// as one row, each part in the console's own colour.
    #[test]
    fn a_line_paints_the_terminal_colours() {
        let mut console_line = make_console_line(1, 3, "engine::engine", "tick | count=2");
        console_line.time = "[09:05:07:042]".to_string();
        console_line.fields = vec![LogField {
            name: "count".to_string(),
            rendered_value: "2".to_string(),
        }];
        let editor_snapshot = snapshot_with_lines(vec![console_line]);

        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut console_filters = ConsoleFilterSettings::default();
        let mut console_session = ConsoleSession::default();
        let mut editor_clipboard = EditorClipboard::default();
        let frame_output = draw_console_pass(
            &egui_context,
            &editor_snapshot,
            &mut console_filters,
            &mut console_session,
            &mut editor_clipboard,
            Vec::new(),
        );

        let painted_text_colours = collect_text_colours(&frame_output.shapes);
        let (row_text, row_colours) = painted_text_colours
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
        let mut console_line = make_console_line(
            1,
            4,
            "engine::hot_reload",
            "Modules to build: | total=2\n1. pill_spline\n2. project",
        );
        console_line.time = "[09:05:07:043]".to_string();
        console_line.fields = vec![LogField {
            name: "total".to_string(),
            rendered_value: "2".to_string(),
        }];
        let editor_snapshot = snapshot_with_lines(vec![console_line]);

        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut console_filters = ConsoleFilterSettings::default();
        let mut console_session = ConsoleSession::default();
        let mut editor_clipboard = EditorClipboard::default();
        let frame_output = draw_console_pass(
            &egui_context,
            &editor_snapshot,
            &mut console_filters,
            &mut console_session,
            &mut editor_clipboard,
            Vec::new(),
        );

        let painted_texts = collect_painted_texts(&frame_output.shapes);
        assert!(
            painted_texts.iter().any(|(text, _)| text
                == "[09:05:07:043] WARN  engine::hot_reload  Modules to build: | total=2\n│ 1. pill_spline\n│ 2. project"),
            "the block's heading and guttered body: {painted_texts:?}"
        );
    }

    /// Every second row paints its stripe across the panel, and the rows on
    /// either side of it do not.
    #[test]
    fn every_second_row_paints_its_stripe() {
        let lines: Vec<ConsoleLine> = (1..=3u64)
            .map(|sequence| {
                let mut console_line = make_console_line(sequence, 3, "engine::ecs", "tick");
                console_line.time = format!("[09:05:07:04{sequence}]");
                console_line
            })
            .collect();
        let editor_snapshot = snapshot_with_lines(lines);

        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut console_filters = ConsoleFilterSettings::default();
        let mut console_session = ConsoleSession::default();
        let mut editor_clipboard = EditorClipboard::default();
        let frame_output = draw_console_pass(
            &egui_context,
            &editor_snapshot,
            &mut console_filters,
            &mut console_session,
            &mut editor_clipboard,
            Vec::new(),
        );

        let painted_texts = collect_painted_texts(&frame_output.shapes);
        let find_row_rect = |time: &str| {
            painted_texts
                .iter()
                .find(|(text, _)| text.starts_with(time))
                .map(|(_, rect)| *rect)
                .unwrap_or_else(|| panic!("no row painted its time {time}: {painted_texts:?}"))
        };
        let first_row_rect = find_row_rect("[09:05:07:041]");
        let second_row_rect = find_row_rect("[09:05:07:042]");
        let third_row_rect = find_row_rect("[09:05:07:043]");

        let stripes: Vec<egui::Rect> = collect_painted_fills(&frame_output.shapes)
            .into_iter()
            .filter(|(_, fill)| *fill == style::log_stripe())
            .map(|(rect, _)| rect)
            .collect();
        assert_eq!(stripes.len(), 1, "the second row alone paints a stripe");
        let stripe = stripes[0];
        assert!(
            stripe.min.y <= second_row_rect.min.y && second_row_rect.max.y <= stripe.max.y,
            "the stripe covers the second row: {stripe:?} around {second_row_rect:?}"
        );
        assert!(
            stripe.width() > 200.0,
            "the stripe covers the panel's width: {stripe:?}"
        );
        assert!(
            third_row_rect.min.y >= stripe.max.y - 0.5,
            "the first and third rows sit outside the stripe: {first_row_rect:?}, {third_row_rect:?}, {stripe:?}"
        );
    }

    /// The wrap toggle flips the session's wrap flag, and the clear button
    /// sets the clear request and drops the selection.
    #[test]
    fn the_wrap_and_clear_buttons_change_the_session() {
        let editor_snapshot =
            snapshot_with_lines(vec![make_console_line(1, 3, "engine::ecs", "tick")]);

        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut console_filters = ConsoleFilterSettings::default();
        let mut console_session = ConsoleSession::default();
        let mut editor_clipboard = EditorClipboard::default();
        assert!(console_session.should_wrap_rows, "the rows wrap at first");
        console_session.selection.select_one(1);

        let mut editor_ui_debugger = EditorUiDebugger::default();
        editor_ui_debugger.set_enabled(true);
        begin_pass(&editor_ui_debugger);
        draw_console_pass(
            &egui_context,
            &editor_snapshot,
            &mut console_filters,
            &mut console_session,
            &mut editor_clipboard,
            Vec::new(),
        );
        end_pass(&mut editor_ui_debugger);
        let wrap_position = find_recorded_control(&editor_ui_debugger, CONSOLE_WRAP_LABEL).center();
        let clear_position =
            find_recorded_control(&editor_ui_debugger, CONSOLE_CLEAR_LABEL).center();

        draw_console_pass(
            &egui_context,
            &editor_snapshot,
            &mut console_filters,
            &mut console_session,
            &mut editor_clipboard,
            click_events_at(wrap_position),
        );
        assert!(
            !console_session.should_wrap_rows,
            "the wrap button turns wrapping off"
        );
        draw_console_pass(
            &egui_context,
            &editor_snapshot,
            &mut console_filters,
            &mut console_session,
            &mut editor_clipboard,
            click_events_at(wrap_position),
        );
        assert!(
            console_session.should_wrap_rows,
            "a second click turns wrapping back on"
        );

        draw_console_pass(
            &egui_context,
            &editor_snapshot,
            &mut console_filters,
            &mut console_session,
            &mut editor_clipboard,
            click_events_at(clear_position),
        );
        assert!(
            console_session.clear_requested,
            "the clear button asks for the history to be emptied"
        );
        assert!(
            console_session.selection.is_empty(),
            "the clear button drops the selection"
        );
    }

    /// A pointer click at `pos` with `modifiers` held: the modifier state
    /// first, as the input bridge sends it, then the press and the release.
    fn build_click_with_modifiers(
        position: egui::Pos2,
        modifiers: egui::Modifiers,
    ) -> Vec<egui::Event> {
        let mut input_events = vec![egui::Event::ModifiersChanged(modifiers)];
        input_events.extend(click_events_at(position));
        input_events
    }

    /// A right-click at `pos`: the press and the release of the secondary
    /// button.
    fn build_right_click_at(position: egui::Pos2) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(position),
            egui::Event::PointerButton {
                pos: position,
                button: egui::PointerButton::Secondary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            },
            egui::Event::PointerButton {
                pos: position,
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
    fn find_painted_rect(frame_output: &egui::FullOutput, expected_text: &str) -> egui::Rect {
        let painted_texts = collect_painted_texts(&frame_output.shapes);
        painted_texts
            .iter()
            .find(|(painted_text, _)| painted_text == expected_text)
            .map(|(_, rect)| *rect)
            .unwrap_or_else(|| panic!("no text `{expected_text}` was painted: {painted_texts:?}"))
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
        style::apply_current_theme(&egui_context);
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
        let (long_panel_width, long_content_width) = measured_widths[0];
        let (short_panel_width, short_content_width) = measured_widths[1];
        assert_eq!(
            short_content_width, short_panel_width,
            "a short line's content width is the panel's width"
        );
        assert!(
            long_content_width > long_panel_width,
            "the long line widens the content past the panel: {long_content_width} against {long_panel_width}"
        );
    }

    /// A long list lays out and paints only the rows its viewport shows, and
    /// the list stays scrolled to the bottom.
    #[test]
    fn only_the_visible_rows_are_painted_in_a_long_list() {
        let lines: Vec<ConsoleLine> = (0..180u64)
            .map(|index| {
                let mut console_line =
                    make_console_line(index + 1, 3, "engine::ecs", &format!("tick {index}"));
                console_line.time = "[09:05:07:042]".to_string();
                console_line
            })
            .collect();
        let editor_snapshot = snapshot_with_lines(lines);

        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut console_filters = ConsoleFilterSettings::default();
        let mut console_session = ConsoleSession::default();
        let mut editor_clipboard = EditorClipboard::default();
        console_session.should_wrap_rows = false;
        for _ in 0..3 {
            let frame_output = draw_console_pass(
                &egui_context,
                &editor_snapshot,
                &mut console_filters,
                &mut console_session,
                &mut editor_clipboard,
                Vec::new(),
            );
            let painted_row_count = collect_painted_texts(&frame_output.shapes)
                .into_iter()
                .filter(|(text, _)| text.starts_with("[09:05:07:042]"))
                .count();
            assert!(
                painted_row_count > 5,
                "the viewport shows a run of rows: {painted_row_count} painted"
            );
            assert!(
                painted_row_count < 120,
                "a long list paints only the rows its viewport shows: {painted_row_count} painted"
            );
        }
        let latest_output = draw_console_pass(
            &egui_context,
            &editor_snapshot,
            &mut console_filters,
            &mut console_session,
            &mut editor_clipboard,
            Vec::new(),
        );
        let painted_texts = collect_painted_texts(&latest_output.shapes);
        assert!(
            painted_texts
                .iter()
                .any(|(text, _)| text.contains("tick 179")),
            "the list sticks to the bottom, showing its newest rows: {painted_texts:?}"
        );
        assert!(
            !painted_texts
                .iter()
                .any(|(text, _)| text.contains("tick 0")),
            "the oldest row scrolled out of the viewport: {painted_texts:?}"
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
        style::apply_current_theme(&egui_context);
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
        let first_row_position =
            find_painted_rect(&frame_output, "INFO  engine::ecs  first row").center();
        let third_row_position =
            find_painted_rect(&frame_output, "INFO  engine::ecs  third row").center();

        let selected_output = draw_console_pass(
            &egui_context,
            &snapshot,
            &mut filters,
            &mut session,
            &mut clipboard,
            click_events_at(first_row_position),
        );
        assert_eq!(session.selection.selected_count(), 1);
        assert!(session.selection.contains(1), "a click selects its row");
        let fills = collect_painted_fills(&selected_output.shapes);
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
            build_click_with_modifiers(third_row_position, egui::Modifiers::SHIFT),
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
            build_click_with_modifiers(third_row_position, egui::Modifiers::COMMAND),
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
            click_events_at(egui::pos2(100.0, 600.0)),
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
        style::apply_current_theme(&egui_context);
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
        let search_field_rect = debugger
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
            click_events_at(search_field_rect.center()),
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
        style::apply_current_theme(&egui_context);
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
        draw_console_pass_with_regions(
            &egui_context,
            &snapshot,
            &mut filters,
            &mut session,
            &mut clipboard,
            &mut regions,
            build_right_click_at(row_position),
        );
        let menu_output = draw_console_pass_with_regions(
            &egui_context,
            &snapshot,
            &mut filters,
            &mut session,
            &mut clipboard,
            &mut regions,
            Vec::new(),
        );
        let copy_position = find_painted_rect(&menu_output, CONSOLE_COPY_LABEL).center();
        draw_console_pass_with_regions(
            &egui_context,
            &snapshot,
            &mut filters,
            &mut session,
            &mut clipboard,
            &mut regions,
            click_events_at(copy_position),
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

    /// Rows long enough that one pass's layout budget covers only some of the
    /// rows the test screen shows.
    fn snapshot_with_long_rows() -> EditorSnapshot {
        snapshot_with_lines(
            (0..180u64)
                .map(|index| {
                    let message = format!("row {index} {}", "x".repeat(300));
                    make_console_line(index + 1, 3, "engine::ecs", &message)
                })
                .collect(),
        )
    }

    /// The row numbers a pass painted, from the messages
    /// [`snapshot_with_long_rows`] writes.
    fn collect_painted_row_numbers(frame_output: &egui::FullOutput) -> Vec<u64> {
        let mut painted_row_numbers: Vec<u64> = collect_painted_texts(&frame_output.shapes)
            .into_iter()
            .filter_map(|(text, _)| {
                let after_target = text.split_once("  row ")?.1.to_string();
                after_target.split(' ').next()?.parse().ok()
            })
            .collect();
        painted_row_numbers.sort_unstable();
        painted_row_numbers
    }

    /// Opening the tab lays out a few rows per pass, newest first, until the
    /// screen is full, and then asks for no more passes. Reopening it does the
    /// same, because egui drops the text while the tab is hidden.
    #[test]
    fn the_rows_stream_in_newest_first() {
        let editor_snapshot = snapshot_with_long_rows();
        for should_wrap_rows in [true, false] {
            let egui_context = egui::Context::default();
            style::apply_current_theme(&egui_context);
            let mut console_filters = ConsoleFilterSettings::default();
            let mut console_session = ConsoleSession {
                should_wrap_rows,
                ..Default::default()
            };
            let mut editor_clipboard = EditorClipboard::default();
            let mut draw_passes = |pass_count: usize| -> Vec<Vec<u64>> {
                (0..pass_count)
                    .map(|_| {
                        let frame_output = draw_console_pass(
                            &egui_context,
                            &editor_snapshot,
                            &mut console_filters,
                            &mut console_session,
                            &mut editor_clipboard,
                            Vec::new(),
                        );
                        collect_painted_row_numbers(&frame_output)
                    })
                    .collect()
            };
            // The first pass of all starts at the top of the list, before the
            // scroll area knows the content's height.
            let full_screen_rows = draw_passes(20).pop().unwrap_or_default();
            assert_eq!(full_screen_rows.last(), Some(&179));
            assert!(
                (10..100).contains(&full_screen_rows.len()),
                "only the rows on screen are painted: {full_screen_rows:?}"
            );
            assert!(
                !egui_context.has_requested_repaint(),
                "a full screen asks for no more passes"
            );

            // A hidden tab: passes that do not draw the rows.
            for _ in 0..2 {
                run_pass(&egui_context, &mut |_ui| {});
            }
            let painted_by_pass = draw_passes(20);
            assert!(
                painted_by_pass[0].len() * 2 < full_screen_rows.len(),
                "the first pass lays out a part of the screen: {:?}",
                painted_by_pass[0]
            );
            assert_eq!(painted_by_pass[0].last(), Some(&179), "newest first");
            assert!(
                painted_by_pass
                    .windows(2)
                    .all(|passes| passes[0].len() <= passes[1].len()),
                "a painted row stays painted: {painted_by_pass:?}"
            );
            assert_eq!(painted_by_pass.last(), Some(&full_screen_rows));
        }
    }

    /// Scrolling up reaches the oldest line of a full history, and the line
    /// being read keeps its place while new lines push old ones out.
    #[test]
    fn older_rows_are_reachable_and_keep_their_place() {
        let make_numbered_line = |sequence: u64| {
            make_console_line(sequence, 3, "engine::ecs", &format!("row {sequence} end"))
        };
        for should_wrap_rows in [true, false] {
            let mut console_state = ConsoleState::default();
            for sequence in 1..=console::CONSOLE_LINES_MAX as u64 {
                console_state.push(make_numbered_line(sequence));
            }
            let egui_context = egui::Context::default();
            style::apply_current_theme(&egui_context);
            let mut console_filters = ConsoleFilterSettings::default();
            let mut console_session = ConsoleSession {
                should_wrap_rows,
                ..Default::default()
            };
            let mut editor_clipboard = EditorClipboard::default();
            let mut draw_settled = |console_state: &ConsoleState, scroll_points: f32| {
                let editor_snapshot = EditorSnapshot {
                    console: console_state.view(),
                    ..Default::default()
                };
                let pointer_event = egui::Event::PointerMoved(egui::pos2(400.0, 400.0));
                let wheel_event = egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, scroll_points),
                    phase: egui::TouchPhase::Move,
                    modifiers: egui::Modifiers::NONE,
                };
                let mut input_events = vec![pointer_event, wheel_event];
                let mut frame_output = None;
                for _ in 0..30 {
                    frame_output = Some(draw_console_pass(
                        &egui_context,
                        &editor_snapshot,
                        &mut console_filters,
                        &mut console_session,
                        &mut editor_clipboard,
                        std::mem::take(&mut input_events),
                    ));
                }
                frame_output.expect("the loop drew a pass")
            };

            let newest_row_numbers =
                collect_painted_row_numbers(&draw_settled(&console_state, 0.0));
            assert_eq!(newest_row_numbers.last(), Some(&2000));
            let oldest_row_numbers =
                collect_painted_row_numbers(&draw_settled(&console_state, 1.0e6));
            assert_eq!(oldest_row_numbers.first(), Some(&1));

            // Scroll down a little, then let 20 new lines push out the oldest.
            let output_before = draw_settled(&console_state, -2000.0);
            let read_row_number = collect_painted_row_numbers(&output_before)[5];
            assert!(read_row_number > 20);
            let read_text = format!("INFO  engine::ecs  row {read_row_number} end");
            let top_before = find_painted_rect(&output_before, &read_text).top();
            for new_line_sequence in 2001..=2020 {
                console_state.push(make_numbered_line(new_line_sequence));
            }
            let output_after = draw_settled(&console_state, 0.0);
            let top_after = find_painted_rect(&output_after, &read_text).top();
            assert!(
                (top_before - top_after).abs() < 0.5,
                "the read row moved from {top_before} to {top_after}"
            );
        }
    }
}
