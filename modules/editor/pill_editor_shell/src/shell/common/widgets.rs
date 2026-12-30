//! Recorded wrappers for the egui widgets the shell draws directly, and the
//! shared reveal flash paint the panels use.
//!
//! # Responsibilities
//!
//! - [`record_response`]: record one widget the shell drew straight from egui,
//!   under the shell line that drew it, so the editor UI debugger can pin it.
//! - [`paint_reveal_flash`] and `editor.metrics.reveal_stroke_width`: the one reveal flash
//!   paint, shared by the panels that scroll a focused item into view.
//!
//! # Design
//!
//! A widget drawn straight from egui has no shared shell helper, so the pinned
//! element names the calling line and no helper. The wrapper takes the
//! response the widget already returned and hands it back unchanged: the
//! widget, its layout and its interaction stay exactly what the shell draws,
//! and the recorder sees it only while the debugger is on.

// Current crate
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
#[allow(unused_imports)]
use pill_editor_shell::shell::*;

// =============================================================================
// Free Functions
// =============================================================================

/// Records `response` as a widget of `role` drawn by the calling shell line,
/// and hands the response back.
///
/// `label` is the text the widget shows, when it shows one; the debugger's
/// entry list and tab print it beside the role.
#[track_caller]
pub fn record_response(
    role: ElementRole,
    label: Option<&str>,
    response: egui::Response,
) -> egui::Response {
    record_widget(role, label, response.rect, std::panic::Location::caller());
    response
}

/// Flashes `element_rect` when its element is the target `flash` names:
/// scrolls it into view once and outlines it in the fading selection colour.
///
/// The caller tests the target before calling, so this helper only owns the
/// scroll-once and stroke rules both reveal surfaces share.
/// `flash_remaining_fraction` is the part of the flash still to run, from 0 to
/// 1, and sets the outline's opacity.
pub fn paint_reveal_flash(
    ui: &egui::Ui,
    element_response: &egui::Response,
    flash: &mut RevealFlash,
    flash_remaining_fraction: f32,
    element_rect: egui::Rect,
    corner: egui::CornerRadius,
) {
    let row_metrics = style::editor_metrics();
    if !flash.has_scrolled {
        element_response.scroll_to_me(Some(egui::Align::Center));
        flash.has_scrolled = true;
    }
    let stroke = egui::Stroke::new(
        row_metrics.reveal_stroke_width,
        icons::scale_alpha(
            ui.visuals().selection.stroke.color,
            flash_remaining_fraction,
        ),
    );
    ui.painter()
        .rect_stroke(element_rect, corner, stroke, egui::StrokeKind::Inside);
}
