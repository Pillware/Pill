//! The editor's tooltips: the kit's tooltip in the editor's own padding and
//! text size.
//!
//! # Responsibilities
//!
//! - [`on_hover_text`], [`on_hover_ui`] and [`on_disabled_hover_text`]: a
//!   tooltip above the widget it belongs to.
//! - [`on_hover_shortcut`]: a tooltip that shows a command's words and, after
//!   them in the muted grey, its shortcut.
//! - [`build_editor_tooltip_frame`]: the frame they are drawn in.
//!
//! # Design
//!
//! The kit's tooltip functions serve game UI as well, so the editor's padding
//! and text size are not set there. They come from the `editor.tooltip` tokens
//! and every editor tooltip goes through this module.

// External crates
use egui::{Frame, Label, Margin, Response, RichText, Style, TextStyle, Tooltip, Ui, WidgetText};

// Current crate
use crate::kit::tooltip::{build_aligned_tooltip, build_tooltip_frame};
use crate::style;

// =============================================================================
// Free Functions
// =============================================================================

/// Shows `text` above the widget `response` belongs to, while it is hovered.
///
/// Returns the response, so a call site can keep chaining.
pub fn on_hover_text(response: Response, text: impl Into<WidgetText>) -> Response {
    on_hover_ui(response, |ui| {
        ui.add(Label::new(text));
    })
}

/// Shows `words` with `shortcut` after them in the muted grey, above the
/// widget `response` belongs to, while it is hovered.
pub fn on_hover_shortcut(response: Response, words: &str, shortcut: &str) -> Response {
    on_hover_ui(response, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = style::editor_tokens().tooltip.shortcut_gap;
            ui.add(Label::new(words));
            ui.add(Label::new(
                RichText::new(shortcut).color(style::text_muted()),
            ));
        });
    })
}

/// Shows `add_contents` above the widget `response` belongs to, while it is
/// hovered.
pub fn on_hover_ui(response: Response, add_contents: impl FnOnce(&mut Ui)) -> Response {
    show_editor_tooltip(Tooltip::for_enabled(&response), &response, add_contents);
    response
}

/// Shows `text` above a disabled widget while the pointer rests on it.
pub fn on_disabled_hover_text(response: Response, text: impl Into<WidgetText>) -> Response {
    show_editor_tooltip(Tooltip::for_disabled(&response), &response, |ui| {
        ui.add(Label::new(text));
    });
    response
}

/// The kit's tooltip frame with the editor's padding.
pub fn build_editor_tooltip_frame(egui_style: &Style) -> Frame {
    let tooltip_metrics = style::editor_tokens().tooltip;
    build_tooltip_frame(egui_style).inner_margin(Margin::symmetric(
        tooltip_metrics.horizontal_padding,
        tooltip_metrics.vertical_padding,
    ))
}

/// Draws `add_contents` in `tooltip`, with the editor's frame, gap and text
/// size.
fn show_editor_tooltip(
    tooltip: Tooltip<'_>,
    response: &Response,
    add_contents: impl FnOnce(&mut Ui),
) {
    let tooltip_metrics = style::editor_tokens().tooltip;
    let tooltip_frame = build_editor_tooltip_frame(&response.ctx.global_style());
    build_aligned_tooltip(tooltip, tooltip_frame)
        .gap(tooltip_metrics.widget_gap)
        .show(|ui| {
            // Keep the area from shrinking a tooltip whose content changes, the
            // guard egui's own text tooltips carry.
            ui.set_max_width(ui.spacing().tooltip_width);
            if let Some(body_font) = ui.style_mut().text_styles.get_mut(&TextStyle::Body) {
                body_font.size = tooltip_metrics.text_size;
            }
            add_contents(ui);
        });
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// The editor's padding is its own, and the kit's frame, which game UI
    /// uses, keeps the popup's.
    #[test]
    fn an_editor_tooltip_has_its_own_padding() {
        let egui_style = Style::default();
        let tooltip_frame = build_editor_tooltip_frame(&egui_style);
        assert_eq!(tooltip_frame.inner_margin, Margin::symmetric(8, 5));
        assert_eq!(
            build_tooltip_frame(&egui_style).inner_margin,
            Frame::popup(&egui_style).inner_margin
        );
        assert_eq!(tooltip_frame.fill, build_tooltip_frame(&egui_style).fill);
    }
}
