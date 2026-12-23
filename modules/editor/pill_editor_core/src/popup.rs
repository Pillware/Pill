//! The floating popup a control opens under itself: a picker, a dropdown or a
//! colour chooser.
//!
//! # Responsibilities
//!
//! - [`draw_floating_popup`]: draws a popup in a foreground area under an anchor,
//!   claims its rectangle for the frame's overlay regions and answers whether
//!   this frame's press landed outside it.
//! - [`FloatingPopup`]: the area the popup drew and that outside-press answer.
//!
//! # Design
//!
//! A popup floats over the rows below the control that opened it instead of
//! pushing them down, so its rectangle joins the frame's overlay regions
//! ([`ShellRect`]): a click inside it never becomes a scene pick.
//!
//! The rule that closes the popup lives here too, because only this code
//! knows the popup's rectangle: any press outside the popup and its anchor
//! closes it, whatever button it was. A list that only closes when an item is
//! picked fights the person who changed their mind. The press that opened the
//! popup landed on its anchor, so it never closes the popup it just opened.
//!
//! The popup is an egui `Area` in the context its caller passes; the shell
//! clears egui's data map on the first frame of every generation
//! (`pill_editor_shell::shell::pass::claim`), so nothing a popup kept there
//! outlives a shell reload.

// Current crate
use crate::boundary::ShellRect;
use crate::ui_debugger::{show_frame, ElementRole};

// =============================================================================
// Types
// =============================================================================

/// A floating popup as its caller sees it.
///
/// It carries the area the popup drew and whether this frame's press landed
/// outside it.
pub struct FloatingPopup {
    /// The area's own response: its rectangle is the popup's.
    pub response: egui::Response,
    /// Whether this frame pressed outside both the anchor and the popup. A
    /// picker uses it to close itself.
    pub pressed_outside: bool,
}

// =============================================================================
// Free Functions
// =============================================================================

/// Opens a floating popup under an anchor rectangle, claims its area and
/// answers whether a press landed outside it.
///
/// A popup draws in a foreground `Area` under the control it belongs to, so it
/// floats over the rows below instead of pushing them down. The popup's
/// rectangle joins the frame's overlay regions, so a click inside it never
/// becomes a scene pick. `width` is the popup's minimum width in points, and
/// `contents` draws the popup's body.
pub fn draw_floating_popup(
    ui: &egui::Ui,
    id: egui::Id,
    anchor: egui::Rect,
    width: f32,
    regions: &mut Vec<ShellRect>,
    contents: &mut dyn FnMut(&mut egui::Ui),
) -> FloatingPopup {
    // Step 1: draw the popup under the anchor and claim its area.
    let area = egui::Area::new(id)
        .order(egui::Order::Foreground)
        .fixed_pos(egui::pos2(anchor.left(), anchor.bottom() + 2.0))
        .show(ui.ctx(), |ui| {
            show_frame(
                ui,
                ElementRole::Frame,
                "popup",
                egui::Frame::popup(ui.style()),
                |ui| {
                    ui.set_min_width(width);
                    contents(ui);
                },
            );
        });
    let popup_rect = area.response.rect;
    regions.push(ShellRect {
        x: popup_rect.min.x,
        y: popup_rect.min.y,
        width: popup_rect.width(),
        height: popup_rect.height(),
    });
    // Step 2: decide whether this frame's press landed outside both the anchor
    // and the popup.
    let press = ui.input(|input| (input.pointer.any_pressed(), input.pointer.interact_pos()));
    let pressed_outside = match press {
        (true, Some(at)) => !anchor.contains(at) && !popup_rect.contains(at),
        _ => false,
    };
    FloatingPopup {
        response: area.response,
        pressed_outside,
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// The rule every picker gets from [`draw_floating_popup`]: a press outside the
    /// popup and its anchor closes it, and a press on either one keeps it open.
    #[test]
    fn a_press_outside_a_floating_popup_is_reported_outside() {
        let egui_context = egui::Context::default();
        crate::style::apply(&egui_context);
        let anchor = egui::Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(120.0, 20.0));
        let press_at = |at: egui::Pos2| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::default(),
        };
        let mut popup_rect = None;
        let run_pass = |events: Vec<egui::Event>,
                        answered: &mut Option<bool>,
                        popup_rect: &mut Option<egui::Rect>| {
            let mut frame_output = egui_context.run_ui(
                egui::RawInput {
                    events,
                    ..egui::RawInput::default()
                },
                |ui| {
                    let mut regions: Vec<ShellRect> = Vec::new();
                    let popup = draw_floating_popup(
                        ui,
                        egui::Id::new("pill_editor_core.test_picker"),
                        anchor,
                        120.0,
                        &mut regions,
                        &mut |ui| {
                            ui.label("a candidate");
                        },
                    );
                    assert_eq!(regions.len(), 1, "the popup claims its rectangle");
                    *answered = Some(popup.pressed_outside);
                    *popup_rect = Some(popup.response.rect);
                },
            );
            frame_output.textures_delta.clear();
        };
        // Each press gets its own frame: `any_pressed` reports only the frame a
        // press starts in, and the popup keeps its rectangle from one frame to
        // the next.
        let mut drew = None;
        run_pass(Vec::new(), &mut drew, &mut popup_rect);
        let rect = popup_rect.expect("the popup drew its rectangle");
        let mut on_anchor = None;
        run_pass(vec![press_at(anchor.center())], &mut on_anchor, &mut None);
        let mut inside = None;
        run_pass(vec![press_at(rect.center())], &mut inside, &mut None);
        let mut outside = None;
        run_pass(
            vec![press_at(egui::pos2(900.0, 600.0))],
            &mut outside,
            &mut None,
        );

        assert_eq!(on_anchor, Some(false), "the press that opened it keeps it");
        assert_eq!(inside, Some(false), "a press inside the list keeps it");
        assert_eq!(outside, Some(true), "a press away from it closes it");
    }
}
