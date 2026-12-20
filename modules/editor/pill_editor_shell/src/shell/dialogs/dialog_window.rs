//! The window every editor dialog is drawn in: a dark strip with the title on
//! the left and a close button on the right, then the caller's body.
//!
//! # Responsibilities
//!
//! - [`DialogWindow`] and [`draw_dialog_window`]: a dialog that floats over the
//!   editor and leaves the rest of it usable.
//! - [`draw_dialog_contents`]: the strip and the padded body alone, for a
//!   container that is not an egui window. The modal prompt
//!   ([`draw_prompt_window`]) draws itself with it.
//!
//! # Design
//!
//! egui's own title bar is not used: it centres the title and takes the fill of
//! an open button, which is lighter than the body. A dialog therefore has one
//! look whether it is modal or not. The caller owns whether the dialog is open;
//! these functions only report that the close button was clicked.
//!
//! The globs below are absolute paths, so a patch crate resolves them too.

// Current crate
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
#[allow(unused_imports)]
use pill_editor_shell::shell::*;

// =============================================================================
// Types
// =============================================================================

/// What one floating dialog shows around its body, and where it stands.
#[derive(Clone, Copy, Debug)]
pub struct DialogWindow<'a> {
    /// The dialog's identity. It must stay the same from frame to frame while
    /// the dialog is open, and differ between dialogs open at once.
    pub id: egui::Id,
    /// The title in the strip.
    pub title: &'a str,
    /// The body's least width, in points; `None` fits the body.
    pub body_width: Option<f32>,
    /// The height a movable dialog opens with, in points. While set, the dialog
    /// can be moved and resized; `None` keeps it centred at its body's size.
    pub movable_height: Option<f32>,
}

impl<'a> DialogWindow<'a> {
    /// A dialog centred over the editor, as large as its body.
    pub fn new(id: egui::Id, title: &'a str) -> Self {
        Self {
            id,
            title,
            body_width: None,
            movable_height: None,
        }
    }

    /// Keeps the body at least `body_width` points wide.
    pub fn with_body_width(mut self, body_width: f32) -> Self {
        self.body_width = Some(body_width);
        self
    }

    /// Lets the person move and resize the dialog, which opens `height` points
    /// tall.
    pub fn with_movable_height(mut self, height: f32) -> Self {
        self.movable_height = Some(height);
        self
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Draws `dialog` around the caller's `body` and returns whether its close
/// button was clicked.
///
/// The dialog's rectangle joins `overlay_regions`, so a click on it is the UI's
/// and never a scene pick.
pub fn draw_dialog_window(
    egui_context: &egui::Context,
    dialog: &DialogWindow<'_>,
    overlay_regions: &mut Vec<ShellRect>,
    body: &mut dyn FnMut(&mut egui::Ui),
) -> bool {
    let mut window = egui::Window::new(dialog.title)
        .id(dialog.id)
        .title_bar(false)
        .frame(egui::Frame::window(&egui_context.global_style()).inner_margin(0));
    window = match dialog.movable_height {
        Some(height) => window.resizable(true).default_height(height),
        None => window
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO),
    };
    if let Some(body_width) = dialog.body_width {
        window = window.default_width(body_width);
    }
    let window_response = window.show(egui_context, |ui| {
        draw_dialog_contents(ui, dialog.title, dialog.body_width, true, body)
    });
    if let Some(shown_window) = &window_response {
        claim_overlay_region(shown_window.response.rect, overlay_regions);
    }
    window_response.and_then(|shown_window| shown_window.inner) == Some(true)
}

/// Draws a dialog's title strip and, under it, `body` with the theme's window
/// margin around it. Returns whether the close button was clicked.
///
/// The container must have no margin of its own, so the strip reaches its
/// edges. `body_width` is the body's least width without the margin. A button
/// that is not `is_close_enabled` is drawn disabled and reports nothing.
pub fn draw_dialog_contents(
    ui: &mut egui::Ui,
    title: &str,
    body_width: Option<f32>,
    is_close_enabled: bool,
    body: &mut dyn FnMut(&mut egui::Ui),
) -> bool {
    let body_margin = ui.spacing().window_margin;
    if let Some(body_width) = body_width {
        ui.set_min_width(body_width + body_margin.sum().x);
    }
    // The strip and the body meet without a gap; the body gets the theme's
    // spacing back.
    let item_spacing = ui.spacing().item_spacing;
    ui.spacing_mut().item_spacing.y = 0.0;
    let is_close_clicked = draw_dialog_title_strip(ui, title, is_close_enabled);
    egui::Frame::NONE.inner_margin(body_margin).show(ui, |ui| {
        ui.spacing_mut().item_spacing = item_spacing;
        if let Some(body_width) = body_width {
            ui.set_min_width(body_width);
        }
        body(ui);
    });
    is_close_clicked
}

/// Draws a dialog's title strip across `ui`'s width, in the menu bar's height
/// and the tab strips' colour: the title at the left, above the body's own left
/// edge, and the close button at the right. Returns whether the button was
/// clicked.
pub fn draw_dialog_title_strip(ui: &mut egui::Ui, title: &str, is_close_enabled: bool) -> bool {
    let strip_size = egui::vec2(ui.available_width(), style::editor_tokens().menu_bar.height);
    let (strip_rect, _) = ui.allocate_exact_size(strip_size, egui::Sense::hover());
    // The strip rounds its upper corners with the window, so its fill stays
    // inside the outline.
    let strip_corner_radius = egui::CornerRadius {
        sw: 0,
        se: 0,
        ..ui.visuals().window_corner_radius
    };
    ui.painter()
        .rect_filled(strip_rect, strip_corner_radius, style::frame());
    let mut content_rect = strip_rect;
    content_rect.min.x += ui.spacing().window_margin.leftf();
    content_rect.max.x -= ui.spacing().item_spacing.x;
    let mut strip_row = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(content_rect)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    let close_response = tooltip::on_hover_text(
        icons::add_icon_button_enabled(
            &mut strip_row,
            is_close_enabled,
            icons::IconButton::new(icons::Icon::X, ""),
        ),
        "Close",
    );
    // The title takes the room the button leaves, so a long one is shortened
    // instead of covering it.
    strip_row.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
        let title_text = egui::RichText::new(title)
            .text_style(egui::TextStyle::Button)
            .color(style::text_strong());
        ui.add(egui::Label::new(title_text).truncate().selectable(false));
    });
    close_response.clicked()
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::test_support::*;

    /// Draws `dialog` until its size settles and returns the close button's
    /// rectangle, the title's and every fill the last pass painted.
    fn draw_settled_dialog(
        egui_context: &egui::Context,
        dialog: &DialogWindow<'_>,
    ) -> (egui::Rect, egui::Rect, Vec<(egui::Rect, egui::Color32)>) {
        style::apply_current_theme(egui_context);
        // Without the fade-in, the fills keep the theme's exact colours.
        egui_context.all_styles_mut(|style| style.animation_time = 0.0);
        let mut close_button_rect = egui::Rect::NOTHING;
        let mut title_rect = egui::Rect::NOTHING;
        let mut painted_fills = Vec::new();
        // A centred window stands by its size from the pass before.
        for _ in 0..3 {
            let mut editor_ui_debugger = EditorUiDebugger::default();
            editor_ui_debugger.set_enabled(true);
            begin_pass(&editor_ui_debugger);
            let raw_input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 720.0),
                )),
                ..Default::default()
            };
            let mut frame_output = egui_context.run_ui(raw_input, |ui| {
                draw_dialog_window(ui.ctx(), dialog, &mut Vec::new(), &mut |ui| {
                    ui.label("Body");
                });
            });
            frame_output.textures_delta.clear();
            end_pass(&mut editor_ui_debugger);
            close_button_rect = editor_ui_debugger
                .elements
                .iter()
                .find(|recorded| recorded.role == ElementRole::IconButton)
                .expect("the strip draws its close button")
                .rect;
            painted_fills = collect_painted_fills(&frame_output.shapes);
            visit_painted_shapes(&frame_output.shapes, |shape| {
                if let egui::Shape::Text(text) = shape {
                    if text.galley.text() == dialog.title {
                        title_rect = text.visual_bounding_rect();
                    }
                }
            });
        }
        (close_button_rect, title_rect, painted_fills)
    }

    /// The strip has the tab strips' colour and covers the dialog, with the title
    /// at its left edge and the close button at its right.
    #[test]
    fn the_strip_is_dark_with_its_title_on_the_left() {
        let egui_context = egui::Context::default();
        let dialog =
            DialogWindow::new(egui::Id::new("test.dialog"), "Title").with_body_width(300.0);
        let (close_button_rect, title_rect, painted_fills) =
            draw_settled_dialog(&egui_context, &dialog);
        let window_margin = egui_context.global_style().spacing.window_margin;
        let strip_rect = painted_fills
            .iter()
            .find(|(_, color)| *color == style::frame())
            .expect("the strip is filled")
            .0;
        assert_eq!(strip_rect.width(), 300.0 + window_margin.sum().x);
        assert!(strip_rect.contains_rect(close_button_rect));
        assert!(title_rect.left() - strip_rect.left() < window_margin.leftf() * 2.0);
        assert!(strip_rect.right() - close_button_rect.right() < window_margin.leftf() * 2.0);
    }

    /// A click on the close button is reported for a centred dialog and for a
    /// movable one, and a frame without a click reports nothing.
    #[test]
    fn the_close_button_is_reported() {
        let centred = DialogWindow::new(egui::Id::new("test.centred"), "Centred");
        let movable = DialogWindow::new(egui::Id::new("test.movable"), "Movable")
            .with_body_width(300.0)
            .with_movable_height(200.0);
        for dialog in [centred, movable] {
            let egui_context = egui::Context::default();
            let (close_button_rect, ..) = draw_settled_dialog(&egui_context, &dialog);
            for (events, expected_close) in [
                (Vec::new(), false),
                (click_events_at(close_button_rect.center()), true),
            ] {
                let mut is_close_clicked = false;
                run_pass_with(&egui_context, events, &mut |ui| {
                    is_close_clicked =
                        draw_dialog_window(ui.ctx(), &dialog, &mut Vec::new(), &mut |ui| {
                            ui.label("Body");
                        });
                });
                assert_eq!(is_close_clicked, expected_close, "{}", dialog.title);
            }
        }
    }
}
