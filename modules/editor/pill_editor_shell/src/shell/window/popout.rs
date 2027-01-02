//! The frame around a panel that has a window of its own.
//!
//! # Responsibilities
//!
//! - [`draw_popout_frame`]: the title strip with the Redock button, and the
//!   panel body under it with the fill, padding and scrolling the dock gives a
//!   docked panel.

// Current crate
// A generated patch replays this file's opening lines, and any shell sibling
// its body names resolves through these globs.
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
#[allow(unused_imports)]
use pill_editor_shell::shell::*;

/// Draws one panel's own window: a strip in the tab strip's colour with the
/// panel's title and the Redock button, then the body. Returns whether Redock
/// was clicked.
///
/// The panels are laid out for a docked tab: some draw past
/// `editor.dock.tab_body_padding` to reach the tab's edges. The body therefore
/// gets the dock's own padding and fill, or those panels would be cut off at
/// the window's edges. `has_background` and `scroll_directions` are the answers
/// the dock gets for the same tab from [`EditorPanelViewer`].
#[pill_hot_fn]
pub fn draw_popout_frame(
    ui: &mut egui::Ui,
    title: egui::WidgetText,
    has_background: bool,
    scroll_directions: [bool; 2],
    draw_body: &mut dyn FnMut(&mut egui::Ui),
) -> bool {
    let dock_metrics = style::editor_tokens().dock;
    // Step 1: draw the strip, as tall as the dock's own.
    let strip_frame = egui::Frame::NONE
        .fill(style::frame())
        .inner_margin(egui::Margin::symmetric(dock_metrics.strip_side_padding, 0));
    let redock_clicked = egui::Panel::top("pill_editor_shell.popout_strip")
        .exact_size(dock_metrics.tab_height + f32::from(dock_metrics.tab_top_margin))
        .show_separator_line(false)
        .frame(strip_frame)
        .show(ui, |ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let redock_response = tooltip::on_hover_text(
                    icons::add_icon_button(
                        ui,
                        icons::IconButton::new(icons::Icon::ArrowSquareIn, ""),
                    ),
                    "Redock",
                );
                // The title takes the room the button leaves, so a long one is
                // shortened instead of covering it.
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.visuals_mut().override_text_color = Some(style::text_strong());
                    ui.add(egui::Label::new(title).truncate().selectable(false));
                });
                redock_response.clicked()
            })
            .inner
        })
        .inner;
    // Step 2: draw the body the way the dock draws a tab's body.
    let body_frame = if has_background {
        egui::Frame::NONE.fill(style::panel())
    } else {
        egui::Frame::NONE
    };
    egui::CentralPanel::default()
        .frame(body_frame)
        .show(ui, |ui| {
            egui::ScrollArea::new(scroll_directions).show(ui, |ui| {
                egui::Frame::NONE
                    .inner_margin(egui::Margin::same(dock_metrics.tab_body_padding))
                    .show(ui, |ui| {
                        ui.expand_to_include_rect(ui.available_rect_before_wrap());
                        draw_body(ui);
                    });
            });
        });
    redock_clicked
}

#[cfg(test)]
mod tests {
    // Current crate
    use super::*;
    use pill_editor_shell::shell::test_support::collect_painted_fills;

    /// Draws one popped-out window of 520x720 points and returns the body's
    /// rectangle and every fill the pass painted.
    fn draw_test_window(has_background: bool) -> (egui::Rect, Vec<(egui::Rect, egui::Color32)>) {
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut body_rect = egui::Rect::NOTHING;
        let raw_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(520.0, 720.0),
            )),
            ..Default::default()
        };
        let mut frame_output = egui_context.run_ui(raw_input, |ui| {
            draw_popout_frame(
                ui,
                "Assets".into(),
                has_background,
                [false, true],
                &mut |ui| body_rect = ui.max_rect(),
            );
        });
        frame_output.textures_delta.clear();
        (body_rect, collect_painted_fills(&frame_output.shapes))
    }

    /// The body keeps the dock's padding on every side, so a panel that draws
    /// past it reaches the window's edges and no further.
    #[test]
    fn the_body_has_the_docks_padding() {
        let dock_metrics = style::editor_tokens().dock;
        let padding = f32::from(dock_metrics.tab_body_padding);
        let strip_height = dock_metrics.tab_height + f32::from(dock_metrics.tab_top_margin);
        let (body_rect, _) = draw_test_window(true);
        assert_eq!(
            body_rect.expand(padding),
            egui::Rect::from_min_max(egui::pos2(0.0, strip_height), egui::pos2(520.0, 720.0))
        );
    }

    /// The body is filled with the panel colour, except for a viewport, which
    /// the scene's window shows through.
    #[test]
    fn only_a_panel_with_a_background_is_filled() {
        let has_panel_fill = |painted_fills: &[(egui::Rect, egui::Color32)]| {
            painted_fills
                .iter()
                .any(|(rect, color)| rect.width() >= 520.0 && *color == style::panel())
        };
        assert!(has_panel_fill(&draw_test_window(true).1));
        assert!(!has_panel_fill(&draw_test_window(false).1));
    }
}
