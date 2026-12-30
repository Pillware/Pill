//! The editor's collapsible sections: a header bar with a foldout caret, an
//! optional icon and a title, and the rows below it that the header folds
//! away.
//!
//! # Responsibilities
//!
//! - [`draw_section_header`]: one section's header - a filled band across the
//!   panel with the caret, the icon, the title and an optional note - with
//!   space reserved at its right end for the caller's own buttons.
//! - [`draw_counted_section_header`]: the same header with a grey tag that
//!   counts the section's rows.
//! - [`draw_section`]: a header and its body, folded by a click on the header,
//!   with the fold state kept in a [`SectionSession`].
//! - [`draw_summarized_section_header`]: the same header with a small muted
//!   text at its right end that sums the section up, such as `8/8 enabled`.
//! - [`draw_nested_section_header`]: the header of a row nested inside a
//!   section - a caret, the row's name, its tags and the caller's buttons in
//!   the reserved actions space, with a fill under the pointer only.
//! - [`draw_section_heading`]: a small muted heading naming a group of rows
//!   inside a section, such as a run phase, with a line after it.
//! - [`expand_to_panel_width`] and [`build_panel_painter`]: how a band or a row
//!   reaches the panel's edges past the tab's padding.
//! - [`apply_section_click`] and [`apply_row_click`]: a click on either header
//!   folds or opens its rows and logs the change.
//! - [`SectionSession`]: which sections are folded, by key, kept in the shell's
//!   session so a reload of the shell keeps them.
//!
//! # Design
//!
//! The Inspector's component sections, the Preferences tab's groups and the
//! Project Settings tab's entries are the same element, so they look and fold
//! alike. A header's band is what marks where one section ends and the next
//! begins. The band covers the tab's padding as well, while its contents start
//! inside it.

// Standard library
use std::collections::BTreeSet;

// External crates
use egui::{Painter, Rect, Response, Shape, Stroke, Ui};

// Current crate
use pill_core::telemetry::telemetry_target;

use crate::icons::{paint_duotone, Icon};
use crate::tag::{add_tag, Tag};
use crate::ui_debugger::{record_element, show_frame, ElementRole, HelperOrigin};

// =============================================================================
// Types
// =============================================================================

/// Which sections are folded, by section key.
///
/// A key names one section across the whole editor (`preferences.editor`, a
/// component's type name), so two panels never share a fold state by
/// accident. A section is open until it is folded.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SectionSession {
    /// The keys of the folded sections.
    collapsed_section_keys: BTreeSet<String>,
    /// The keys of the nested rows that were opened. A row starts folded, so
    /// a list of rows opens only the rows the person asked for.
    opened_row_keys: BTreeSet<String>,
}

impl SectionSession {
    /// Returns whether the section named `section_key` is folded.
    pub fn is_section_collapsed(&self, section_key: &str) -> bool {
        self.collapsed_section_keys.contains(section_key)
    }

    /// Folds the section named `section_key` when it is open, and opens it
    /// when it is folded.
    pub fn toggle_section(&mut self, section_key: &str) {
        if !self.collapsed_section_keys.remove(section_key) {
            self.collapsed_section_keys.insert(section_key.to_string());
        }
    }

    /// Returns whether the nested row named `row_key` is folded.
    ///
    /// A row starts folded and stays open once [`Self::toggle_row`] opened it,
    /// which is the opposite of a section header.
    pub fn is_row_collapsed(&self, row_key: &str) -> bool {
        !self.opened_row_keys.contains(row_key)
    }

    /// Opens the nested row named `row_key` when it is folded, and folds it
    /// when it is open.
    pub fn toggle_row(&mut self, row_key: &str) {
        if !self.opened_row_keys.remove(row_key) {
            self.opened_row_keys.insert(row_key.to_string());
        }
    }
}

/// What one section header reports for a frame.
pub struct SectionHeader {
    /// The whole header's click response; a click folds or opens the section,
    /// and a secondary click is the caller's, for a context menu.
    pub response: Response,
    /// The space reserved at the header's right end for the caller's buttons,
    /// when it asked for any.
    pub actions_rect: Option<Rect>,
}

// =============================================================================
// Free Functions
// =============================================================================

/// Returns `row_rect` widened to the edges of the panel `ui` draws in, past the
/// tab's padding.
pub fn expand_to_panel_width(ui: &Ui, row_rect: Rect) -> Rect {
    let tab_padding = f32::from(crate::style::editor_tokens().dock.tab_body_padding);
    let panel_x_range = ui.max_rect().x_range().expand(tab_padding);
    Rect::from_x_y_ranges(panel_x_range, row_rect.y_range())
}

/// Builds a painter that reaches the panel's side edges. A scroll area clips
/// its contents to the tab's padding, which would cut a band short.
pub fn build_panel_painter(ui: &Ui) -> Painter {
    let tab_padding = f32::from(crate::style::editor_tokens().dock.tab_body_padding);
    let clip_rect = ui.clip_rect().expand2(egui::vec2(tab_padding, 0.0));
    ui.painter().with_clip_rect(clip_rect)
}

/// Draws one section's header: a filled band across the panel, brighter under
/// the pointer, with the foldout caret, `icon` when given, `title` (painted as
/// capitalized words, [`crate::labels::format_display_label`]) and `note`
/// (weak, after the title).
///
/// `actions_width` points are reserved at the header's right end when it is
/// above zero; the caller draws its buttons there after this returns, so they
/// sit on top of the header's click area. `section_key` names the header's
/// click area, and the frame is recorded for the editor UI debugger under it.
#[track_caller]
pub fn draw_section_header(
    ui: &mut Ui,
    section_key: &str,
    title: &str,
    note: Option<&str>,
    icon: Option<Icon>,
    is_collapsed: bool,
    actions_width: f32,
) -> SectionHeader {
    draw_header_bar(
        ui,
        SectionHeaderBar {
            section_key,
            title,
            note,
            icon,
            tags: &[],
            is_collapsed,
            actions_width,
            summary: None,
            preview_state: None,
        },
    )
}

/// Draws one section's header in the fixed preview `preview_state` the widgets
/// gallery shows it in: an open header with no note, icon or reserved actions.
#[track_caller]
pub fn draw_section_header_in_state(
    ui: &mut Ui,
    section_key: &str,
    title: &str,
    preview_state: crate::preview::PreviewState,
) -> SectionHeader {
    draw_header_bar(
        ui,
        SectionHeaderBar {
            section_key,
            title,
            note: None,
            icon: None,
            tags: &[],
            is_collapsed: false,
            actions_width: 0.0,
            summary: None,
            preview_state: Some(preview_state),
        },
    )
}

/// Draws a section's header as [`draw_section_header`] does, with `row_count`
/// in a grey tag after the title and no space for buttons.
#[track_caller]
pub fn draw_counted_section_header(
    ui: &mut Ui,
    section_key: &str,
    title: &str,
    row_count: usize,
    icon: Option<Icon>,
    is_collapsed: bool,
) -> SectionHeader {
    draw_header_bar(
        ui,
        SectionHeaderBar {
            section_key,
            title,
            note: None,
            icon,
            tags: &[Tag::new(&row_count.to_string())],
            is_collapsed,
            actions_width: 0.0,
            summary: None,
            preview_state: None,
        },
    )
}

/// Draws a section's header as [`draw_section_header`] does, with `summary`
/// small and muted at its right end and no space for buttons.
#[track_caller]
pub fn draw_summarized_section_header(
    ui: &mut Ui,
    section_key: &str,
    title: &str,
    note: Option<&str>,
    icon: Option<Icon>,
    summary: &str,
    is_collapsed: bool,
) -> SectionHeader {
    draw_header_bar(
        ui,
        SectionHeaderBar {
            section_key,
            title,
            note,
            icon,
            tags: &[],
            is_collapsed,
            actions_width: 0.0,
            summary: Some(summary),
            preview_state: None,
        },
    )
}

/// Draws the header of a row nested inside a section: the foldout caret,
/// `title` and `tags` after it. The row has no band; it takes a rounded fill
/// under the pointer. `is_dimmed` mutes the title of a row that is off.
///
/// `actions_width` points are reserved at the right end exactly as
/// [`draw_section_header`] reserves them, so a row can carry the switch that
/// belongs to it. `row_key` names the row's click area and its frame in the
/// editor UI debugger.
#[track_caller]
pub fn draw_nested_section_header(
    ui: &mut Ui,
    row_key: &str,
    title: &str,
    is_dimmed: bool,
    tags: &[Tag<'_>],
    is_collapsed: bool,
    actions_width: f32,
) -> SectionHeader {
    let tokens = crate::style::editor_tokens();
    let section_metrics = tokens.section;
    let row_size = egui::vec2(ui.available_width(), tokens.metrics.list_row_height);
    let hover_shape_index = ui.painter().add(Shape::Noop);
    let mut actions_rect = None;
    let row_frame = show_frame(
        ui,
        ElementRole::Section,
        row_key,
        egui::Frame::new(),
        |ui| {
            // The row is claimed as one rectangle and its parts are laid out in
            // a child of it, so no part can make the row taller or wider.
            let (row_rect, _) = ui.allocate_exact_size(row_size, egui::Sense::hover());
            let mut contents_rect = row_rect;
            contents_rect.min.x += section_metrics.row_left_padding;
            contents_rect.max.x -= section_metrics.row_right_padding;
            if actions_width > 0.0 {
                let reserved_rect = contents_rect
                    .with_min_x((contents_rect.right() - actions_width).max(contents_rect.left()));
                contents_rect.max.x =
                    (reserved_rect.left() - section_metrics.row_part_gap).max(contents_rect.left());
                actions_rect = Some(reserved_rect);
            }
            let mut contents_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(contents_rect)
                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
            );
            contents_ui.spacing_mut().item_spacing.x = section_metrics.row_part_gap;
            let (caret_cell, _) = contents_ui.allocate_exact_size(
                egui::Vec2::splat(section_metrics.row_caret_cell),
                egui::Sense::hover(),
            );
            paint_duotone(
                contents_ui.painter(),
                Rect::from_center_size(caret_cell.center(), egui::Vec2::splat(tokens.icons.caret)),
                select_caret_icon(is_collapsed),
                crate::style::text_muted(),
            );
            // The tags follow the title, so a long title is cut to leave them
            // their room.
            let tags_width: f32 = tags
                .iter()
                .map(|tag| tag.measure_size(&contents_ui).x + section_metrics.row_part_gap)
                .sum();
            let title_color = if is_dimmed {
                crate::style::text_muted()
            } else {
                crate::style::text()
            };
            contents_ui.scope(|ui| {
                ui.set_max_width((ui.available_width() - tags_width).max(0.0));
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(crate::labels::format_display_label(title))
                            .color(title_color),
                    )
                    .selectable(false)
                    .truncate(),
                );
            });
            for tag in tags {
                add_tag(&mut contents_ui, *tag);
            }
        },
    );
    let response = ui
        .interact(
            row_frame.response.rect,
            ui.id().with(("pill_editor_core.section", row_key)),
            egui::Sense::click(),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    // The pointer over the row's own switch is still over the row.
    if ui.rect_contains_pointer(row_frame.response.rect) {
        ui.painter().set(
            hover_shape_index,
            Shape::rect_filled(
                row_frame.response.rect,
                egui::CornerRadius::same(section_metrics.row_corner_radius),
                crate::style::panel_raised(),
            ),
        );
    }
    SectionHeader {
        response,
        actions_rect,
    }
}

/// Returns the caret of a foldable header: right while it is folded, down
/// while it is open.
fn select_caret_icon(is_collapsed: bool) -> Icon {
    if is_collapsed {
        Icon::CaretRight
    } else {
        Icon::CaretDown
    }
}

/// What one header bar draws: its key, its text, its icons and what stands at
/// its right end.
struct SectionHeaderBar<'a> {
    section_key: &'a str,
    title: &'a str,
    note: Option<&'a str>,
    icon: Option<Icon>,
    tags: &'a [Tag<'a>],
    is_collapsed: bool,
    actions_width: f32,
    summary: Option<&'a str>,
    preview_state: Option<crate::preview::PreviewState>,
}

/// Draws one section's header bar. Every section header function above goes
/// through it.
#[track_caller]
fn draw_header_bar(ui: &mut Ui, header_bar: SectionHeaderBar<'_>) -> SectionHeader {
    let tokens = crate::style::editor_tokens();
    let section_metrics = tokens.section;
    let caret_size = tokens.icons.caret;
    let icon_size = tokens.icons.header;
    let mut actions_rect = None;
    let summary_galley = header_bar.summary.map(|summary| {
        ui.painter().layout_no_wrap(
            summary.to_owned(),
            egui::TextStyle::Small.resolve(ui.style()),
            crate::style::text_muted(),
        )
    });
    let summary_width = summary_galley.as_ref().map_or(0.0, |galley| {
        galley.size().x + section_metrics.summary_right_padding
    });
    // The band lies behind the contents, but its colours depend on the pointer,
    // which is known only once the header is laid out. Its place in the paint
    // order is taken here and filled at the end.
    let panel_painter = build_panel_painter(ui);
    ui.add_space(section_metrics.separator_width);
    let band_shape_index = panel_painter.add(Shape::Noop);
    let header_frame = show_frame(
        ui,
        ElementRole::Section,
        header_bar.section_key,
        egui::Frame::new(),
        |ui| {
            ui.set_min_width(ui.available_width());
            let header_size = egui::vec2(ui.available_width(), section_metrics.header_height);
            ui.allocate_ui_with_layout(
                header_size,
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_min_height(section_metrics.header_height);
                    ui.spacing_mut().item_spacing.x = section_metrics.part_gap;
                    ui.add_space(section_metrics.side_padding);
                    let (caret_rect, _) = ui.allocate_exact_size(
                        egui::vec2(caret_size, caret_size),
                        egui::Sense::hover(),
                    );
                    paint_duotone(
                        ui.painter(),
                        caret_rect,
                        select_caret_icon(header_bar.is_collapsed),
                        crate::style::text_muted(),
                    );
                    if let Some(icon) = header_bar.icon {
                        let (icon_rect, _) = ui.allocate_exact_size(
                            egui::vec2(icon_size, icon_size),
                            egui::Sense::hover(),
                        );
                        paint_duotone(ui.painter(), icon_rect, icon, ui.visuals().text_color());
                    }
                    // The title and the note share what the tags and the reserved
                    // buttons leave, so a long title truncates instead of pushing
                    // the buttons past the panel's edge. The title paints as
                    // capitalized words; the section key keeps identifying it.
                    let item_spacing_x = ui.spacing().item_spacing.x;
                    let tags_width: f32 = header_bar
                        .tags
                        .iter()
                        .map(|tag| tag.measure_size(ui).x + item_spacing_x)
                        .sum();
                    let reserved_width = header_bar.actions_width
                        + section_metrics.side_padding
                        + tags_width
                        + summary_width
                        + item_spacing_x * 2.0;
                    let text_width = (ui.available_width() - reserved_width).max(0.0);
                    ui.allocate_ui_with_layout(
                        egui::vec2(text_width, ui.available_height()),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(crate::labels::format_display_label(
                                        header_bar.title,
                                    ))
                                    .strong(),
                                )
                                .truncate(),
                            );
                            if let Some(note) = header_bar.note {
                                ui.add(
                                    egui::Label::new(egui::RichText::new(note).weak()).truncate(),
                                );
                            }
                        },
                    );
                    for tag in header_bar.tags {
                        add_tag(ui, *tag);
                    }
                    // The buttons' space is only reserved here; the caller draws
                    // them once the header's click area exists.
                    if header_bar.actions_width > 0.0 {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.add_space(section_metrics.side_padding);
                            let (reserved_rect, _) = ui.allocate_exact_size(
                                egui::vec2(header_bar.actions_width, icon_size),
                                egui::Sense::hover(),
                            );
                            actions_rect = Some(reserved_rect);
                        });
                    }
                },
            );
        },
    );
    let mut response = ui
        .interact(
            header_frame.response.rect,
            ui.id()
                .with(("pill_editor_core.section", header_bar.section_key)),
            egui::Sense::click(),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if let Some(preview_state) = header_bar.preview_state {
        crate::preview::apply_preview_state(&mut response, preview_state);
    }
    let mut band_rect = expand_to_panel_width(ui, header_frame.response.rect);
    band_rect.min.y -= section_metrics.separator_width;
    let (fill_color, line_color) = select_band_colors(response.hovered());
    let line_y = band_rect.top() + section_metrics.separator_width / 2.0;
    let band_shape = Shape::Vec(vec![
        Shape::rect_filled(band_rect, 0.0, fill_color),
        Shape::hline(
            band_rect.x_range(),
            line_y,
            Stroke::new(section_metrics.separator_width, line_color),
        ),
    ]);
    panel_painter.set(band_shape_index, band_shape);
    if let Some(summary_galley) = summary_galley {
        let header_rect = header_frame.response.rect;
        let summary_position = egui::pos2(
            header_rect.right() - summary_width,
            header_rect.center().y - summary_galley.size().y * 0.5,
        );
        ui.painter()
            .galley(summary_position, summary_galley, crate::style::text_muted());
    }
    SectionHeader {
        response,
        actions_rect,
    }
}

/// Returns the fill and the top line's colour of a section header's band.
fn select_band_colors(is_hovered: bool) -> (egui::Color32, egui::Color32) {
    if is_hovered {
        (crate::style::control(), crate::style::control_hover())
    } else {
        (crate::style::panel_raised(), crate::style::line())
    }
}

/// Applies a click on a section header to `section_session` and logs the
/// change: the section named `section_key` folds or opens.
pub fn apply_section_click(
    section_header: &SectionHeader,
    section_session: &mut SectionSession,
    section_key: &str,
) {
    if !section_header.response.clicked() {
        return;
    }
    let is_collapsed = section_session.is_section_collapsed(section_key);
    section_session.toggle_section(section_key);
    log_section_toggle(section_key, !is_collapsed);
}

/// Applies a click on a nested row's header to `section_session` and logs the
/// change: the row named `row_key` folds or opens.
pub fn apply_row_click(
    row_header: &SectionHeader,
    section_session: &mut SectionSession,
    row_key: &str,
) {
    if !row_header.response.clicked() {
        return;
    }
    let is_collapsed = section_session.is_row_collapsed(row_key);
    section_session.toggle_row(row_key);
    log_section_toggle(row_key, !is_collapsed);
}

/// Logs one fold change, under the key the fold state uses.
fn log_section_toggle(section_key: &str, is_collapsed: bool) {
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        section = section_key,
        collapsed = is_collapsed,
        "section toggled"
    );
}

/// Draws a small muted heading that names a group of rows inside a section,
/// such as the run phases of the Systems tab, with a line that fills the rest
/// of the row. A heading does not fold.
///
/// The heading is drawn in capitals and spaced by
/// `editor.section.heading_letter_spacing`; the UI debugger records it as
/// given.
#[track_caller]
pub fn draw_section_heading(ui: &mut Ui, heading: &str) {
    let section_metrics = crate::style::editor_tokens().section;
    let heading_text_style = crate::style::resolve_named_text_style(
        ui.style(),
        crate::style::SECTION_HEADING_TEXT_STYLE,
    );
    let heading_font = heading_text_style.resolve(ui.style());
    let heading_format = egui::TextFormat {
        extra_letter_spacing: section_metrics.heading_letter_spacing,
        ..egui::TextFormat::simple(heading_font, crate::style::text_muted())
    };
    let heading_galley = ui
        .painter()
        .layout_job(egui::text::LayoutJob::single_section(
            heading.to_uppercase(),
            heading_format,
        ));
    let (heading_rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), section_metrics.heading_height),
        egui::Sense::hover(),
    );
    let text_left = heading_rect.left() + section_metrics.heading_side_padding;
    let line_left = text_left + heading_galley.size().x + section_metrics.heading_line_gap;
    let line_right = heading_rect.right() - section_metrics.heading_side_padding;
    ui.painter().galley(
        egui::pos2(
            text_left,
            heading_rect.center().y - heading_galley.size().y * 0.5,
        ),
        heading_galley,
        crate::style::text_muted(),
    );
    if line_left < line_right {
        ui.painter().hline(
            line_left..=line_right,
            heading_rect.center().y,
            Stroke::new(section_metrics.separator_width, crate::style::line()),
        );
    }
    record_element(
        ElementRole::SectionHeading,
        Some(heading),
        heading_rect,
        std::panic::Location::caller(),
        HelperOrigin::new("draw_section_heading", file!(), line!()),
    );
}

/// Draws one collapsible section: its header, and `add_contents` below it
/// while the section is open. A click on the header folds or opens it, and the
/// fold state is kept in `section_session` under `section_key`.
///
/// Returns the header's response, for a caller that attaches a context menu to
/// it.
#[track_caller]
pub fn draw_section(
    ui: &mut Ui,
    section_session: &mut SectionSession,
    section_key: &str,
    title: &str,
    icon: Option<Icon>,
    add_contents: &mut dyn FnMut(&mut Ui),
) -> Response {
    draw_section_with_note(
        ui,
        section_session,
        section_key,
        title,
        None,
        icon,
        add_contents,
    )
}

/// Draws one collapsible section as [`draw_section`] does, with `note` shown
/// weak after the title (a state the section is in, such as `(off)`).
#[track_caller]
pub fn draw_section_with_note(
    ui: &mut Ui,
    section_session: &mut SectionSession,
    section_key: &str,
    title: &str,
    note: Option<&str>,
    icon: Option<Icon>,
    add_contents: &mut dyn FnMut(&mut Ui),
) -> Response {
    let is_collapsed = section_session.is_section_collapsed(section_key);
    let section_header = draw_section_header(ui, section_key, title, note, icon, is_collapsed, 0.0);
    apply_section_click(&section_header, section_session, section_key);
    if !is_collapsed {
        add_contents(ui);
        ui.add_space(crate::style::editor_tokens().section.bottom_gap);
    }
    section_header.response
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{pos2, Context, RawInput, Vec2};

    /// Draws one section for one frame and returns whether its body was drawn.
    fn draw_section_pass(egui_context: &Context, section_session: &mut SectionSession) -> bool {
        let mut is_body_drawn = false;
        let mut frame_output = egui_context.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(400.0, 200.0))),
                ..RawInput::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    draw_section(
                        ui,
                        section_session,
                        "tests.section",
                        "Section",
                        Some(Icon::Gear),
                        &mut |_| is_body_drawn = true,
                    );
                });
            },
        );
        frame_output.textures_delta.clear();
        is_body_drawn
    }

    /// A section starts open, and a toggle folds it and opens it again.
    #[test]
    fn a_section_starts_open_and_folds_on_toggle() {
        let mut section_session = SectionSession::default();
        assert!(!section_session.is_section_collapsed("preferences.editor"));
        section_session.toggle_section("preferences.editor");
        assert!(section_session.is_section_collapsed("preferences.editor"));
        assert!(
            !section_session.is_section_collapsed("preferences.project"),
            "keys are separate"
        );
        section_session.toggle_section("preferences.editor");
        assert!(!section_session.is_section_collapsed("preferences.editor"));
    }

    /// A nested row starts folded and stays open once opened, unlike a section
    /// header, which starts open.
    #[test]
    fn a_row_starts_folded_and_opens_on_toggle() {
        let mut section_session = SectionSession::default();
        assert!(section_session.is_row_collapsed("systems.system.0"));
        assert!(
            !section_session.is_section_collapsed("systems.system.0"),
            "a row key is not a section key"
        );
        section_session.toggle_row("systems.system.0");
        assert!(!section_session.is_row_collapsed("systems.system.0"));
        assert!(
            section_session.is_row_collapsed("systems.system.1"),
            "row keys are separate"
        );
        section_session.toggle_row("systems.system.0");
        assert!(section_session.is_row_collapsed("systems.system.0"));
        section_session.toggle_section("preferences.editor");
        assert!(section_session.is_section_collapsed("preferences.editor"));
        assert!(
            section_session.is_row_collapsed("preferences.editor"),
            "a section toggle leaves the row fold state alone"
        );
        section_session.toggle_row("preferences.editor");
        assert!(
            section_session.is_section_collapsed("preferences.editor"),
            "a row toggle leaves the section fold state alone"
        );
        assert!(!section_session.is_row_collapsed("preferences.editor"));
    }

    /// A section header is `editor.section.header_height` tall, whatever its
    /// contents measure.
    #[test]
    fn a_section_header_is_the_header_height() {
        let egui_context = Context::default();
        crate::style::apply_current_theme(&egui_context);
        let mut header_rect = Rect::NOTHING;
        let mut frame_output = egui_context.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(400.0, 200.0))),
                ..RawInput::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    header_rect = draw_section_header(
                        ui,
                        "tests.header",
                        "Header",
                        None,
                        Some(Icon::Gear),
                        false,
                        0.0,
                    )
                    .response
                    .rect;
                });
            },
        );
        frame_output.textures_delta.clear();
        assert_eq!(
            header_rect.height(),
            crate::style::editor_tokens().section.header_height
        );
    }

    /// The band covers the tab's padding on both sides and brightens under the
    /// pointer.
    #[test]
    fn a_section_band_reaches_the_panel_edges_and_brightens_under_the_pointer() {
        let egui_context = Context::default();
        crate::style::apply_current_theme(&egui_context);
        let mut section_session = SectionSession::default();
        let tab_padding = f32::from(crate::style::editor_tokens().dock.tab_body_padding);
        let mut find_band_fill = |pointer_position: egui::Pos2| {
            let mut content_rect = Rect::NOTHING;
            let mut band_rect_and_fill = None;
            // The first pass lays the header out, so the second one knows what
            // the pointer is over.
            for _ in 0..2 {
                let mut frame_output = egui_context.run_ui(
                    RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            pos2(0.0, 0.0),
                            Vec2::new(400.0, 200.0),
                        )),
                        events: vec![egui::Event::PointerMoved(pointer_position)],
                        ..RawInput::default()
                    },
                    |ui| {
                        egui::CentralPanel::default().show(ui, |ui| {
                            egui::ScrollArea::vertical().show(ui, |ui| {
                                content_rect = ui.max_rect();
                                draw_section(
                                    ui,
                                    &mut section_session,
                                    "tests.band",
                                    "Band",
                                    None,
                                    &mut |_| {},
                                );
                            });
                        });
                    },
                );
                frame_output.textures_delta.clear();
                band_rect_and_fill = frame_output.shapes.iter().find_map(|clipped_shape| {
                    let Shape::Vec(shapes) = &clipped_shape.shape else {
                        return None;
                    };
                    let Some(Shape::Rect(band_shape)) = shapes.first() else {
                        return None;
                    };
                    assert!(clipped_shape
                        .clip_rect
                        .x_range()
                        .contains(band_shape.rect.left()));
                    assert!(clipped_shape
                        .clip_rect
                        .x_range()
                        .contains(band_shape.rect.right()));
                    Some((band_shape.rect, band_shape.fill))
                });
            }
            let (band_rect, fill_color) = band_rect_and_fill.expect("the header paints a band");
            assert_eq!(band_rect.left(), content_rect.left() - tab_padding);
            assert_eq!(band_rect.right(), content_rect.right() + tab_padding);
            fill_color
        };
        assert_eq!(
            find_band_fill(pos2(200.0, 180.0)),
            crate::style::panel_raised()
        );
        assert_eq!(find_band_fill(pos2(200.0, 20.0)), crate::style::control());
    }

    /// The preview states pick the band colours the live pointer does:
    /// `Hovered` brightens the band and `Idle` keeps it at rest.
    #[test]
    fn the_preview_states_pick_the_section_band_colours() {
        let egui_context = Context::default();
        crate::style::apply_current_theme(&egui_context);
        let find_preview_band_fill = |preview_state: crate::preview::PreviewState| {
            let mut band_fill = None;
            // The first pass lays the header out; the second reads its band.
            for _ in 0..2 {
                let mut frame_output = egui_context.run_ui(
                    RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            pos2(0.0, 0.0),
                            Vec2::new(400.0, 200.0),
                        )),
                        ..RawInput::default()
                    },
                    |ui| {
                        egui::CentralPanel::default().show(ui, |ui| {
                            egui::ScrollArea::vertical().show(ui, |ui| {
                                draw_section_header_in_state(
                                    ui,
                                    "tests.preview",
                                    "Preview",
                                    preview_state,
                                );
                            });
                        });
                    },
                );
                frame_output.textures_delta.clear();
                band_fill = frame_output.shapes.iter().find_map(|clipped_shape| {
                    let Shape::Vec(shapes) = &clipped_shape.shape else {
                        return None;
                    };
                    let Shape::Rect(band_shape) = shapes.first()? else {
                        return None;
                    };
                    Some(band_shape.fill)
                });
            }
            band_fill.expect("the header paints a band")
        };
        assert_eq!(
            find_preview_band_fill(crate::preview::PreviewState::Idle),
            crate::style::panel_raised()
        );
        assert_eq!(
            find_preview_band_fill(crate::preview::PreviewState::Hovered),
            crate::style::control()
        );
    }

    /// A heading that names a group of rows paints in capitals, in the
    /// SemiBold family.
    #[test]
    fn a_section_heading_draws_in_the_semibold_family() {
        let egui_context = Context::default();
        crate::style::apply_current_theme(&egui_context);
        let mut frame_output = egui_context.run_ui(RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                draw_section_heading(ui, "Pre-project");
            });
        });
        frame_output.textures_delta.clear();
        let heading_family = frame_output.shapes.iter().find_map(|clipped_shape| {
            let egui::Shape::Text(text) = &clipped_shape.shape else {
                return None;
            };
            (text.galley.text() == "PRE-PROJECT")
                .then(|| text.galley.job.sections[0].format.font_id.family.clone())
        });
        assert_eq!(
            heading_family,
            Some(egui::FontFamily::Name(
                crate::kit::style::SEMIBOLD_FAMILY.into()
            ))
        );
    }

    /// An open section draws its body and a folded one does not.
    #[test]
    fn a_folded_section_draws_no_body() {
        let egui_context = Context::default();
        // The caret and the icon paint from the icon fonts the style binds.
        crate::style::apply_current_theme(&egui_context);
        let mut section_session = SectionSession::default();
        assert!(draw_section_pass(&egui_context, &mut section_session));
        section_session.toggle_section("tests.section");
        assert!(!draw_section_pass(&egui_context, &mut section_session));
    }
}
