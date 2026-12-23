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
use crate::ui_debugger::{show_frame, ElementRole};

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
/// foldout caret, `icon` when given, `title` and `note` (weak, after the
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
    let mut actions_rect = None;
    let caret = if is_collapsed {
        Icon::CaretRight
    } else {
        Icon::CaretDown
    };
    // The line separates this section from whatever is above it, across the
    // whole panel.
    let line_y = ui.cursor().top();
    let panel_rect = ui.max_rect();
    ui.painter().hline(
        panel_rect.x_range(),
        line_y,
        egui::Stroke::new(1.0, crate::style::line()),
    );
    ui.add_space(SECTION_LINE_GAP);
    let frame = show_frame(
        ui,
        ElementRole::Section,
        section_key,
        egui::Frame::new().inner_margin(egui::Margin::symmetric(0, 2)),
        |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                let (caret_rect, _) = ui.allocate_exact_size(
                    egui::vec2(SECTION_CARET_SIZE, SECTION_CARET_SIZE),
                    egui::Sense::hover(),
                );
                paint_duotone(ui.painter(), caret_rect, caret, crate::style::text_muted());
                if let Some(icon) = icon {
                    let (icon_rect, _) = ui.allocate_exact_size(
                        egui::vec2(SECTION_ICON_SIZE, SECTION_ICON_SIZE),
                        egui::Sense::hover(),
                    );
                    paint_duotone(ui.painter(), icon_rect, icon, ui.visuals().text_color());
                }
                ui.label(egui::RichText::new(title).strong());
                if let Some(note) = note {
                    ui.weak(note);
                }
                // The buttons' space is only reserved here; the caller draws
                // them once the header's click area exists.
                if actions_width > 0.0 {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let (reserved_rect, _) = ui.allocate_exact_size(
                            egui::vec2(actions_width, SECTION_ICON_SIZE),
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
            ui.id().with(("pill_editor_core.section", section_key)),
            egui::Sense::click(),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    SectionHeader {
        response,
        actions_rect,
    }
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
    if header.response.clicked() {
        sections.toggle(section_key);
        pill_core::info!(
            target: telemetry_target::EDITOR,
            section = section_key,
            collapsed = !is_collapsed,
            "section toggled"
        );
    }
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
