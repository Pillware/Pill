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
//! Contents that open a popup of their own within the popup - a colour field's
//! picker, say - push that popup's rectangle into the nested rectangle list;
//! a press inside one of those rectangles keeps the floating popup open, so
//! choosing a colour inside the viewport toolbar's visibility popup does not
//! close that popup under it.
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
/// becomes a scene pick. `width` is the popup's width in points, its least
/// and its most: a row that stretches to the room left - a drag value, a
/// colour field - would otherwise widen an `Area`, which has no width limit,
/// to the whole screen. `contents` draws the popup's body. A nested popup the contents opens pushes
/// its rectangle into `nested_popups`, which keeps a press inside that popup
/// from counting as outside this one.
pub fn draw_floating_popup(
    ui: &egui::Ui,
    id: egui::Id,
    anchor: egui::Rect,
    width: f32,
    regions: &mut Vec<ShellRect>,
    contents: &mut dyn FnMut(&mut egui::Ui, &mut Vec<egui::Rect>),
) -> FloatingPopup {
    // Step 1: draw the popup under the anchor and claim its area.
    let mut nested_popups: Vec<egui::Rect> = Vec::new();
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
                    ui.set_width(width);
                    contents(ui, &mut nested_popups);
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
    // Step 2: decide whether this frame's press landed outside the anchor, the
    // popup and every popup the contents opened inside it.
    let press = ui.input(|input| (input.pointer.any_pressed(), input.pointer.interact_pos()));
    let pressed_outside = match press {
        (true, Some(at)) => {
            !anchor.contains(at)
                && !popup_rect.contains(at)
                && !nested_popups
                    .iter()
                    .any(|nested_popup| nested_popup.contains(at))
        }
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
                        &mut |ui, _nested_popups| {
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

    /// A popup keeps the width it was given even when its contents stretch to
    /// all the room left, the way a drag value or a colour field does.
    #[test]
    fn a_floating_popup_keeps_its_width_around_stretching_contents() {
        let egui_context = egui::Context::default();
        crate::style::apply(&egui_context);
        let anchor = egui::Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(120.0, 20.0));
        let popup_width = 190.0;
        let mut popup_rect = None;
        let mut frame_margins = 0.0;
        let mut frame_output = egui_context.run_ui(egui::RawInput::default(), |ui| {
            let mut regions: Vec<ShellRect> = Vec::new();
            let popup = draw_floating_popup(
                ui,
                egui::Id::new("pill_editor_core.test_wide_contents"),
                anchor,
                popup_width,
                &mut regions,
                &mut |ui, _nested_popups| {
                    ui.horizontal(|row_ui| {
                        row_ui.label("fov");
                        let mut number = 60.0;
                        crate::value_field::add_stretched_drag_value(
                            row_ui,
                            egui::DragValue::new(&mut number),
                        );
                    });
                },
            );
            popup_rect = Some(popup.response.rect);
            frame_margins = egui::Frame::popup(ui.style()).total_margin().sum().x;
        });
        frame_output.textures_delta.clear();
        let drawn_width = popup_rect.expect("the popup drew its rectangle").width();
        assert!(
            drawn_width <= popup_width + frame_margins + 1.0,
            "the popup is {drawn_width} wide, not at most {popup_width} plus its frame"
        );
    }

    /// A popup whose contents open a popup of their own keeps itself open when
    /// the press is inside that nested popup, and closes on a press away from
    /// both.
    #[test]
    fn a_press_in_a_nested_popup_keeps_the_floating_popup_open() {
        let egui_context = egui::Context::default();
        crate::style::apply(&egui_context);
        let anchor = egui::Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(120.0, 20.0));
        let nested_popup =
            egui::Rect::from_min_size(egui::pos2(300.0, 200.0), egui::vec2(80.0, 60.0));
        let press_at = |at: egui::Pos2| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::default(),
        };
        let run_nested_pass = |events: Vec<egui::Event>, answered: &mut Option<bool>| {
            let mut frame_output = egui_context.run_ui(
                egui::RawInput {
                    events,
                    ..egui::RawInput::default()
                },
                |ui| {
                    let mut regions: Vec<ShellRect> = Vec::new();
                    let popup = draw_floating_popup(
                        ui,
                        egui::Id::new("pill_editor_core.test_nested_picker"),
                        anchor,
                        120.0,
                        &mut regions,
                        &mut |ui, nested_popups| {
                            ui.label("a colour");
                            nested_popups.push(nested_popup);
                        },
                    );
                    *answered = Some(popup.pressed_outside);
                },
            );
            frame_output.textures_delta.clear();
        };
        let mut drew = None;
        run_nested_pass(Vec::new(), &mut drew);
        let mut nested_answer = None;
        run_nested_pass(vec![press_at(nested_popup.center())], &mut nested_answer);
        let mut away_answer = None;
        run_nested_pass(vec![press_at(egui::pos2(900.0, 600.0))], &mut away_answer);
        assert_eq!(
            nested_answer,
            Some(false),
            "a press in the nested popup keeps it open"
        );
        assert_eq!(away_answer, Some(true), "a press away from both closes it");
    }
}
