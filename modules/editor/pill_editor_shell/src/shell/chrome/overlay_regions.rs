//! The rectangles the frame reports as the UI's, so a press on them is never
//! a scene pick.
//!
//! # Responsibilities
//!
//! - [`claim_pointer`]: adds one floating surface's rectangle to the frame's
//!   overlay regions.
//! - [`mark_menu_region`]: adds an open context menu's rectangle.
//! - [`floating_popup`]: draws a picker popup under its anchor, claims its
//!   area and answers whether a press landed outside it.
//! - [`empty_area`]: the empty strip under a panel's rows, where its menu
//!   opens away from any row.
//!
//! The globs below are absolute paths, so a patch crate resolves them too.

// Current crate
// Unused here on purpose: a patch crate repeats this file's opening lines, so
// the glob must be present for a patched body that names a sibling in the
// shell.
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
#[allow(unused_imports)]
use pill_editor_shell::shell::*;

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

/// Returns the size of the empty strip under a panel's rows, where the panel's
/// own context menu opens away from any row.
pub fn empty_area(ui: &egui::Ui) -> egui::Vec2 {
    egui::Vec2::new(ui.available_width(), 32.0)
}

/// Claims one floating surface's rectangle for the UI.
///
/// The create and rename dialog, the About window, a picker popup under a
/// field and an open menu push their rectangle through here, so a press inside
/// them is the UI's and never a scene pick. One helper keeps the conversion
/// from an egui rectangle to a [`ShellRect`] in one place.
pub fn claim_pointer(rect: egui::Rect, regions: &mut Vec<ShellRect>) {
    regions.push(ShellRect {
        x: rect.min.x,
        y: rect.min.y,
        width: rect.width(),
        height: rect.height(),
    });
}

/// Adds an open context menu's rectangle to the frame's overlay regions.
///
/// A menu floats over whatever it was opened on, and a menu near the screen
/// edge can hang over a scene viewport, so a click inside it must never reach
/// the scene behind it. `opened` is `None` on the frames the menu is closed.
///
/// Public like every helper the shell re-exports, so a patch crate reaches it
/// through the package path.
pub fn mark_menu_region(opened: Option<egui::InnerResponse<()>>, regions: &mut Vec<ShellRect>) {
    if let Some(menu) = opened {
        claim_pointer(menu.response.rect, regions);
    }
}

/// Opens a floating popup under an anchor rectangle, claims its area and
/// answers whether a press landed outside it.
///
/// A picker draws in a foreground `Area` under the field it belongs to, so it
/// floats over the rows below instead of pushing them down. The popup's
/// rectangle joins the frame's overlay regions, so a click inside it never
/// becomes a scene pick. `width` is the popup's minimum width in points, and
/// `contents` draws the popup's body.
///
/// The rule that closes the popup lives here too, because only this code knows
/// the popup's rectangle: any press outside the popup and its anchor closes
/// it, whatever button it was. A list that only closes when an item is picked
/// fights the person who changed their mind. The press that opened a picker
/// landed on its anchor, so it never closes the popup it just opened.
pub fn floating_popup(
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
    claim_pointer(area.response.rect, regions);
    // Step 2: decide whether this frame's press landed outside both the anchor
    // and the popup.
    let press = ui.input(|input| (input.pointer.any_pressed(), input.pointer.interact_pos()));
    let pressed_outside = match press {
        (true, Some(at)) => !anchor.contains(at) && !area.response.rect.contains(at),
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
    use crate::shell::test_support::*;

    /// The rule all three pickers (asset, entity and reference) get from
    /// `overlay_regions::floating_popup`: a press outside the popup and its anchor
    /// closes it, and a press on either one keeps it open.
    #[test]
    fn a_press_outside_a_floating_popup_is_reported_outside() {
        let context = egui::Context::default();
        style::apply(&context);
        let anchor = egui::Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(120.0, 20.0));
        let press_at = |at: egui::Pos2| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::default(),
        };
        let draw = |ui: &mut egui::Ui| {
            let mut regions: Vec<ShellRect> = Vec::new();
            let popup = floating_popup(
                ui,
                egui::Id::new("pill_editor_shell.test_picker"),
                anchor,
                120.0,
                &mut regions,
                &mut |ui| {
                    ui.label("a candidate");
                },
            );
            assert_eq!(regions.len(), 1, "the popup claims its rectangle");
            popup
        };

        let mut popup_rect = None;
        let mut on_anchor = None;
        let mut outside = None;
        let mut inside = None;
        // Each press gets its own frame: `any_pressed` reports only the frame a
        // press starts in, and the popup keeps its rectangle from one frame to the
        // next.
        run_pass_with(&context, Vec::new(), &mut |ui| {
            popup_rect = Some(draw(ui).response.rect);
        });
        run_pass_with(&context, vec![press_at(anchor.center())], &mut |ui| {
            on_anchor = Some(draw(ui).pressed_outside)
        });
        let rect = popup_rect.expect("the popup drew its rectangle");
        run_pass_with(&context, vec![press_at(rect.center())], &mut |ui| {
            inside = Some(draw(ui).pressed_outside)
        });
        run_pass_with(
            &context,
            vec![press_at(egui::pos2(900.0, 600.0))],
            &mut |ui| outside = Some(draw(ui).pressed_outside),
        );

        assert_eq!(on_anchor, Some(false), "the press that opened it keeps it");
        assert_eq!(inside, Some(false), "a press inside the list keeps it");
        assert_eq!(outside, Some(true), "a press away from it closes it");
    }
}
