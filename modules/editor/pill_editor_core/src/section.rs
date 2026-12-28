//! The editor's collapsible sections: a header bar with a foldout caret, an
//! optional icon and a title, and the rows below it that the header folds
//! away.
//!
//! # Responsibilities
//!
//! - [`draw_section_header`]: one section's header - a separator line across
//!   the panel, the caret, the icon, the title and an optional note - with
//!   space reserved at its right end for the caller's own buttons.
//! - [`draw_section`]: a header and its body, folded by a click on the header,
//!   with the fold state kept in a [`SectionSession`].
//! - [`draw_nested_section_header`]: the same header for a row nested inside a
//!   section - no separator line, an optional trailing mark, and the caller's
//!   buttons in the reserved actions space.
//! - [`draw_section_heading`]: a small muted heading naming a group of rows
//!   inside a section, such as a run phase.
//! - [`apply_section_click`] and [`apply_row_click`]: the fold flip and log a
//!   click on either header causes.
//! - [`SectionSession`]: which sections are folded, by key, kept in the shell's
//!   session so a reload of the shell keeps them.
//!
//! # Design
//!
//! The Inspector's component sections, the Preferences tab's groups and the
//! Project Settings tab's entries are the same element, so they look and fold
//! alike. A header paints no fill: the separator line above it is what marks
//! where one section ends and the next begins.

// Standard library
use std::collections::BTreeSet;

// External crates
use egui::{Rect, Response, Ui};

// Current crate
use pill_core::telemetry::telemetry_target;

use crate::icons::{paint_duotone, Icon};
use crate::ui_debugger::{record_element, show_frame, ElementRole, HelperOrigin};

// =============================================================================
// Constants
// =============================================================================

/// The gap between a section's separator line and its header row, in points.
pub const SECTION_LINE_GAP: f32 = 3.0;

/// The side of a section header's foldout caret, in points.
pub const SECTION_CARET_SIZE: f32 = 12.0;

/// The side of a section header's icon, in points.
pub const SECTION_ICON_SIZE: f32 = 14.0;

/// The space left below an open section's last row, in points.
pub const SECTION_BOTTOM_GAP: f32 = 6.0;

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
    collapsed: BTreeSet<String>,
    /// The keys of the nested rows that were opened. A row starts folded, so
    /// a list of rows opens only the rows the person asked for.
    opened_rows: BTreeSet<String>,
}

impl SectionSession {
    /// Returns whether the section named `section_key` is folded.
    pub fn is_collapsed(&self, section_key: &str) -> bool {
        self.collapsed.contains(section_key)
    }

    /// Folds the section named `section_key` when it is open, and opens it
    /// when it is folded.
    pub fn toggle(&mut self, section_key: &str) {
        if !self.collapsed.remove(section_key) {
            self.collapsed.insert(section_key.to_string());
        }
    }

    /// Returns whether the nested row named `row_key` is folded.
    ///
    /// A row starts folded and stays open once [`Self::toggle_row`] opened it,
    /// which is the opposite of a section header.
    pub fn is_row_collapsed(&self, row_key: &str) -> bool {
        !self.opened_rows.contains(row_key)
    }

    /// Opens the nested row named `row_key` when it is folded, and folds it
    /// when it is open.
    pub fn toggle_row(&mut self, row_key: &str) {
        if !self.opened_rows.remove(row_key) {
            self.opened_rows.insert(row_key.to_string());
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

/// Draws one section's header: a separator line across the panel, then the
/// foldout caret, `icon` when given, `title` (painted as capitalized words,
/// [`crate::labels::format_display_label`]) and `note` (weak, after the
/// title), with no fill behind them.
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
            mark: None,
            is_collapsed,
            actions_width,
            separator: true,
        },
    )
}

/// Draws the header of a row nested inside a section: the foldout caret,
/// `title`, `note` (weak, after the title) and `mark` (a small muted icon
/// after the note), with no separator line above it.
///
/// `actions_width` points are reserved at the right end exactly as
/// [`draw_section_header`] reserves them, so a row can carry the switch that
/// belongs to it. `section_key` names the row's click area and its frame in
/// the editor UI debugger.
#[track_caller]
pub fn draw_nested_section_header(
    ui: &mut Ui,
    section_key: &str,
    title: &str,
    note: Option<&str>,
    mark: Option<Icon>,
    is_collapsed: bool,
    actions_width: f32,
) -> SectionHeader {
    draw_header_bar(
        ui,
        SectionHeaderBar {
            section_key,
            title,
            note,
            icon: None,
            mark,
            is_collapsed,
            actions_width,
            separator: false,
        },
    )
}

/// What one header bar draws: its key, its text, its icons and whether the
/// separator line above it draws.
struct SectionHeaderBar<'a> {
    section_key: &'a str,
    title: &'a str,
    note: Option<&'a str>,
    icon: Option<Icon>,
    mark: Option<Icon>,
    is_collapsed: bool,
    actions_width: f32,
    separator: bool,
}

/// The gap between a header's note and its mark icon, in points.
const SECTION_MARK_GAP: f32 = 4.0;

/// Draws one header bar for [`draw_section_header`] and
/// [`draw_nested_section_header`].
#[track_caller]
fn draw_header_bar(ui: &mut Ui, bar: SectionHeaderBar<'_>) -> SectionHeader {
    let mut actions_rect = None;
    let caret = if bar.is_collapsed {
        Icon::CaretRight
    } else {
        Icon::CaretDown
    };
    if bar.separator {
        // The line separates this section from whatever is above it, across
        // the whole panel.
        let line_y = ui.cursor().top();
        let panel_rect = ui.max_rect();
        ui.painter().hline(
            panel_rect.x_range(),
            line_y,
            egui::Stroke::new(1.0, crate::style::line()),
        );
        ui.add_space(SECTION_LINE_GAP);
    }
    let frame = show_frame(
        ui,
        ElementRole::Section,
        bar.section_key,
        egui::Frame::new().inner_margin(egui::Margin::symmetric(0, 2)),
        |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                let (caret_rect, _) = ui.allocate_exact_size(
                    egui::vec2(SECTION_CARET_SIZE, SECTION_CARET_SIZE),
                    egui::Sense::hover(),
                );
                paint_duotone(ui.painter(), caret_rect, caret, crate::style::text_muted());
                if let Some(icon) = bar.icon {
                    let (icon_rect, _) = ui.allocate_exact_size(
                        egui::vec2(SECTION_ICON_SIZE, SECTION_ICON_SIZE),
                        egui::Sense::hover(),
                    );
                    paint_duotone(ui.painter(), icon_rect, icon, ui.visuals().text_color());
                }
                // The title and the note share what the mark and the reserved
                // buttons leave, so a long title truncates instead of pushing
                // the buttons past the panel's edge. The title paints as
                // capitalized words; the section key keeps identifying it.
                let mark_width = if bar.mark.is_some() {
                    SECTION_MARK_GAP + SECTION_ICON_SIZE
                } else {
                    0.0
                };
                let gap = ui.spacing().item_spacing.x;
                let text_width =
                    (ui.available_width() - bar.actions_width - mark_width - gap * 2.0).max(0.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(text_width, ui.available_height()),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(crate::labels::format_display_label(bar.title))
                                    .strong(),
                            )
                            .truncate(),
                        );
                        if let Some(note) = bar.note {
                            ui.add(egui::Label::new(egui::RichText::new(note).weak()).truncate());
                        }
                    },
                );
                if let Some(mark) = bar.mark {
                    ui.add_space(SECTION_MARK_GAP);
                    let (mark_rect, _) = ui.allocate_exact_size(
                        egui::vec2(SECTION_ICON_SIZE, SECTION_ICON_SIZE),
                        egui::Sense::hover(),
                    );
                    paint_duotone(ui.painter(), mark_rect, mark, crate::style::text_muted());
                }
                // The buttons' space is only reserved here; the caller draws
                // them once the header's click area exists.
                if bar.actions_width > 0.0 {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let (reserved_rect, _) = ui.allocate_exact_size(
                            egui::vec2(bar.actions_width, SECTION_ICON_SIZE),
                            egui::Sense::hover(),
                        );
                        actions_rect = Some(reserved_rect);
                    });
                }
            });
        },
    );
    let response = ui
        .interact(
            frame.response.rect,
            ui.id().with(("pill_editor_core.section", bar.section_key)),
            egui::Sense::click(),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    SectionHeader {
        response,
        actions_rect,
    }
}

/// Applies a click on a section header to `sections` and logs the change:
/// the section named `section_key` folds or opens.
pub fn apply_section_click(
    header: &SectionHeader,
    sections: &mut SectionSession,
    section_key: &str,
) {
    if !header.response.clicked() {
        return;
    }
    let is_collapsed = sections.is_collapsed(section_key);
    sections.toggle(section_key);
    log_section_toggle(section_key, !is_collapsed);
}

/// Applies a click on a nested row's header to `sections` and logs the
/// change: the row named `row_key` folds or opens.
pub fn apply_row_click(header: &SectionHeader, sections: &mut SectionSession, row_key: &str) {
    if !header.response.clicked() {
        return;
    }
    let is_collapsed = sections.is_row_collapsed(row_key);
    sections.toggle_row(row_key);
    log_section_toggle(row_key, !is_collapsed);
}

/// Logs one fold change, under the key the fold state uses.
fn log_section_toggle(section_key: &str, collapsed: bool) {
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        section = section_key,
        collapsed,
        "section toggled"
    );
}

/// Draws a small muted heading that names a group of rows inside a section,
/// such as the run phases of the Systems tab. A heading does not fold.
#[track_caller]
pub fn draw_section_heading(ui: &mut Ui, heading: &str) {
    let response = ui.label(egui::RichText::new(heading).color(crate::style::text_muted()));
    record_element(
        ElementRole::SectionHeading,
        Some(heading),
        response.rect,
        std::panic::Location::caller(),
        HelperOrigin::new("draw_section_heading", file!(), line!()),
    );
}

/// Draws one collapsible section: its header, and `add_contents` below it
/// while the section is open. A click on the header folds or opens it, and the
/// fold state is kept in `sections` under `section_key`.
///
/// Returns the header's response, for a caller that attaches a context menu to
/// it.
#[track_caller]
pub fn draw_section(
    ui: &mut Ui,
    sections: &mut SectionSession,
    section_key: &str,
    title: &str,
    icon: Option<Icon>,
    add_contents: &mut dyn FnMut(&mut Ui),
) -> Response {
    draw_section_with_note(ui, sections, section_key, title, None, icon, add_contents)
}

/// Draws one collapsible section as [`draw_section`] does, with `note` shown
/// weak after the title (a state the section is in, such as `(off)`).
#[track_caller]
pub fn draw_section_with_note(
    ui: &mut Ui,
    sections: &mut SectionSession,
    section_key: &str,
    title: &str,
    note: Option<&str>,
    icon: Option<Icon>,
    add_contents: &mut dyn FnMut(&mut Ui),
) -> Response {
    let is_collapsed = sections.is_collapsed(section_key);
    let header = draw_section_header(ui, section_key, title, note, icon, is_collapsed, 0.0);
    apply_section_click(&header, sections, section_key);
    if !is_collapsed {
        add_contents(ui);
        ui.add_space(SECTION_BOTTOM_GAP);
    }
    header.response
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{pos2, Context, RawInput, Vec2};

    /// Draws one section for one frame and returns whether its body was drawn.
    fn draw_section_pass(egui_context: &Context, sections: &mut SectionSession) -> bool {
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
                        sections,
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
        let mut sections = SectionSession::default();
        assert!(!sections.is_collapsed("preferences.editor"));
        sections.toggle("preferences.editor");
        assert!(sections.is_collapsed("preferences.editor"));
        assert!(
            !sections.is_collapsed("preferences.project"),
            "keys are separate"
        );
        sections.toggle("preferences.editor");
        assert!(!sections.is_collapsed("preferences.editor"));
    }

    /// A nested row starts folded and stays open once opened, unlike a section
    /// header, which starts open.
    #[test]
    fn a_row_starts_folded_and_opens_on_toggle() {
        let mut sections = SectionSession::default();
        assert!(sections.is_row_collapsed("systems.system.0"));
        assert!(
            !sections.is_collapsed("systems.system.0"),
            "a row key is not a section key"
        );
        sections.toggle_row("systems.system.0");
        assert!(!sections.is_row_collapsed("systems.system.0"));
        assert!(
            sections.is_row_collapsed("systems.system.1"),
            "row keys are separate"
        );
        sections.toggle_row("systems.system.0");
        assert!(sections.is_row_collapsed("systems.system.0"));
        sections.toggle("preferences.editor");
        assert!(sections.is_collapsed("preferences.editor"));
        assert!(
            sections.is_row_collapsed("preferences.editor"),
            "a section toggle leaves the row fold state alone"
        );
        sections.toggle_row("preferences.editor");
        assert!(
            sections.is_collapsed("preferences.editor"),
            "a row toggle leaves the section fold state alone"
        );
        assert!(!sections.is_row_collapsed("preferences.editor"));
    }

    /// An open section draws its body and a folded one does not.
    #[test]
    fn a_folded_section_draws_no_body() {
        let egui_context = Context::default();
        // The caret and the icon paint from the icon fonts the style binds.
        crate::style::apply(&egui_context);
        let mut sections = SectionSession::default();
        assert!(draw_section_pass(&egui_context, &mut sections));
        sections.toggle("tests.section");
        assert!(!draw_section_pass(&egui_context, &mut sections));
    }
}
