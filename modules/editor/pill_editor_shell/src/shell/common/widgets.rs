//! Recorded wrappers for the egui widgets the shell draws directly, and the
//! shared rules a widget reports its rectangle and reveal flash with.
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

/// Flashes `rect` when the element shows the target `flash` names: scrolls it
/// into view once and outlines it in the fading selection colour.
///
/// The caller tests the target before calling, so this helper only owns the
/// scroll-once and stroke rules both reveal surfaces share.
pub fn paint_reveal_flash(
    ui: &egui::Ui,
    response: &egui::Response,
    flash: &mut RevealFlash,
    part_left: f32,
    rect: egui::Rect,
    corner: egui::CornerRadius,
) {
    let row_metrics = style::metrics();
    if !flash.has_scrolled {
        response.scroll_to_me(Some(egui::Align::Center));
        flash.has_scrolled = true;
    }
    let stroke = egui::Stroke::new(
        row_metrics.reveal_stroke_width,
        icons::with_alpha(ui.visuals().selection.stroke.color, part_left),
    );
    ui.painter()
        .rect_stroke(rect, corner, stroke, egui::StrokeKind::Inside);
}
