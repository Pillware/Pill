//! The caption strip: the title bar the editor draws for itself.
//!
//! # Responsibilities
//!
//! - The three window buttons at the strip's right: minimize, maximize or
//!   restore, and close.
//! - The window's title before those buttons: the open scene's name and the
//!   project's.
//! - The drag zones on the parts of the strip nothing else draws, which move
//!   the window and toggle maximize on a double click.
//! - The eight resize strips along the window's own edge.
//!
//! # Design
//!
//! The editor's window has no system frame (`with_decorations(false)`), so the
//! menu bar sits where a system window puts its icon and title, and everything
//! the frame would do is drawn here. Nothing here owns the window: a press or a
//! drag becomes one [`WindowControl`] on the frame's requests, and the
//! executable starts the platform's own move, resize or maximize loop. That
//! keeps the window's behaviour - snapping, the taskbar, the resize loop -
//! the platform's, and keeps the shell free of window handles.
//!
//! The strip is drawn in a foreground area above the menu bar, so the bar keeps
//! its own layout and the buttons sit over it. The drag zones are computed
//! around what the bar already draws rather than laid over it, so a press on a
//! menu title or a play control is never taken for a window drag.

// Current crate
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
use pill_editor_shell::shell::*;

// =============================================================================
// Constants
// =============================================================================

/// What the window's title shows for a scene no file backs.
pub const UNTITLED_SCENE_NAME: &str = "Untitled Scene";
/// What follows the scene's name while the scene has unsaved edits.
pub const UNSAVED_SCENE_MARK: &str = " *";

// =============================================================================
// Types
// =============================================================================

/// One window button of the caption strip, in the order the strip draws them
/// from its right edge: close, maximize or restore, minimize.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptionButton {
    /// Minimize the window.
    Minimize,
    /// Maximize the window, or restore it when it is already maximized.
    Maximize,
    /// Close the window.
    Close,
}

impl CaptionButton {
    /// Every button, from the strip's right edge leftwards.
    pub const ALL: [Self; 3] = [Self::Close, Self::Maximize, Self::Minimize];

    /// Returns the wire name of this button, for log lines and widget ids.
    pub fn wire_name(self) -> &'static str {
        match self {
            Self::Minimize => "minimize",
            Self::Maximize => "maximize",
            Self::Close => "close",
        }
    }

    /// Returns the control a press on this button asks the executable for.
    pub fn control(self) -> WindowControl {
        match self {
            Self::Minimize => WindowControl::Minimize,
            Self::Maximize => WindowControl::ToggleMaximize,
            Self::Close => WindowControl::Close,
        }
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Returns the fill the close button takes while the pointer is over it or the
/// button is held.
///
/// The theme's danger role: a close control is a destructive action, and the red
/// a platform draws for it is a look the theme is entitled to restyle, so the
/// shell asks for the role instead of naming a colour of its own.
pub fn caption_close_hover_colour() -> egui::Color32 {
    style::danger()
}

/// Returns the strip the caption occupies: the top of the window's client
/// area, as tall as the menu bar under it.
#[must_use]
pub fn caption_strip(window_content_rect: egui::Rect) -> egui::Rect {
    let menu_bar_metrics = style::editor_tokens().menu_bar;
    egui::Rect::from_min_max(
        window_content_rect.min,
        egui::pos2(
            window_content_rect.right(),
            window_content_rect.top() + menu_bar_metrics.height,
        ),
    )
}

/// Returns each window button's cell in `caption_strip_rect`, in
/// [`CaptionButton::ALL`] order - the rightmost cell first.
#[must_use]
pub fn button_cells(caption_strip_rect: egui::Rect) -> [(CaptionButton, egui::Rect); 3] {
    let caption_metrics = style::editor_tokens().caption;
    let mut cells = [(CaptionButton::Close, egui::Rect::NOTHING); 3];
    let mut right = caption_strip_rect.right();
    for (slot, button) in cells.iter_mut().zip(CaptionButton::ALL) {
        let left = right - caption_metrics.button_width;
        *slot = (
            button,
            egui::Rect::from_min_max(
                egui::pos2(left, caption_strip_rect.top()),
                egui::pos2(right, caption_strip_rect.bottom()),
            ),
        );
        right = left;
    }
    cells
}

/// Draws the caption over the menu bar: the window buttons at the strip's
/// right, then the drag zones on the parts of the strip nothing else drew.
///
/// The buttons go to the executable as [`WindowControl`] requests; a press
/// draws its wash and glyph here, in the frame it happened, because the window
/// acts on the request one stage later.
pub fn draw_caption_bar(
    egui_context: &egui::Context,
    menubar_session: &MenubarSession,
    shell_input: &EditorShellInput,
    viewer: &mut EditorPanelViewer<'_>,
) {
    let caption_strip_rect = caption_strip(egui_context.content_rect());
    let cells = button_cells(caption_strip_rect);
    // The drag zones end where the buttons begin.
    let buttons_left = cells
        .iter()
        .map(|(_, rect)| rect.min.x)
        .fold(f32::INFINITY, f32::min);
    let zones = drag_zones(menubar_session, caption_strip_rect, buttons_left);
    // The line along the strip's bottom edge, which a running session alone
    // draws: it is how the window says a game is live.
    let accent_line_colour = pill_editor_core::style::select_caption_line_color(
        &viewer.snapshot.theme,
        viewer.snapshot.run_mode,
    );
    egui::Area::new(egui::Id::new("pill_editor_shell.caption"))
        .fixed_pos(caption_strip_rect.min)
        .order(egui::Order::Foreground)
        .show(egui_context, |ui| {
            // Step 0: the accent line along the strip's bottom edge, first so
            // the buttons paint over it.
            paint_caption_accent_line(ui, caption_strip_rect, accent_line_colour);
            // Step 1: the window buttons, right to left.
            for (button, rect) in cells {
                if draw_window_button(ui, button, rect, shell_input.maximized) {
                    viewer.shell_requests.queue_window_control(button.control());
                }
            }
            // Step 2: the empty strip moves the window, and a double click
            // maximizes or restores it.
            for (index, rect) in zones.iter().copied().enumerate() {
                let response = ui.interact(
                    rect,
                    egui::Id::new(("pill_editor_shell.caption_drag", index)),
                    egui::Sense::click_and_drag(),
                );
                if response.drag_started() {
                    viewer
                        .shell_requests
                        .queue_window_control(WindowControl::Drag);
                } else if response.double_clicked() {
                    viewer
                        .shell_requests
                        .queue_window_control(WindowControl::ToggleMaximize);
                }
            }
            // Step 3: the scene's and the project's name, where a system title
            // bar would put a title. It is painted over the last drag zone and senses nothing, so
            // a drag that starts on it still moves the window.
            if let Some(zone) = zones.last() {
                draw_caption_title(
                    ui,
                    caption_title_rect(caption_strip_rect, zone.left(), buttons_left),
                    viewer.snapshot.scene_name.as_deref(),
                    viewer.snapshot.is_scene_unsaved,
                    &shell_input.project_name,
                );
            }
        });
}

/// Returns the band the accent line fills: the strip's whole width, its bottom
/// `editor.caption.accent_height` points.
#[must_use]
pub fn caption_accent_rect(caption_strip_rect: egui::Rect) -> egui::Rect {
    let caption_metrics = style::editor_tokens().caption;
    egui::Rect::from_min_max(
        egui::pos2(
            caption_strip_rect.left(),
            caption_strip_rect.bottom() - caption_metrics.accent_height,
        ),
        caption_strip_rect.max,
    )
}

/// Paints the line along the strip's bottom edge, when `accent_colour` is
/// `Some`.
///
/// The strip keeps the panel's own colour and is plain chrome while the editor
/// is being edited. `accent_colour` is given only while a session runs
/// ([`pill_editor_core::style::select_caption_line_color`]), which is how the window says a
/// game is live. The line is drawn before the buttons, so a hovered button's
/// wash covers its own end of it.
pub fn paint_caption_accent_line(
    ui: &egui::Ui,
    caption_strip_rect: egui::Rect,
    accent_colour: Option<egui::Color32>,
) {
    let Some(line_colour) = accent_colour else {
        return;
    };
    ui.painter()
        .rect_filled(caption_accent_rect(caption_strip_rect), 0.0, line_colour);
}

/// Returns the rectangle the window's title is right-aligned in: the room
/// between what the strip already draws and the window buttons.
///
/// `drawn_until_x` is where the last thing the bar drew ends - the play
/// controls, or the last menu title when there are none - and the title takes
/// the space from there to the buttons, one gap short at each end. A strip too
/// narrow for the gap leaves an empty rectangle, and the title is not drawn.
#[must_use]
pub fn caption_title_rect(
    caption_strip_rect: egui::Rect,
    drawn_until_x: f32,
    buttons_left: f32,
) -> egui::Rect {
    let caption_metrics = style::editor_tokens().caption;
    let left = drawn_until_x + caption_metrics.title_gap;
    let right = buttons_left - caption_metrics.title_gap;
    if right <= left {
        return egui::Rect::NOTHING;
    }
    egui::Rect::from_min_max(
        egui::pos2(left, caption_strip_rect.top()),
        egui::pos2(right, caption_strip_rect.bottom()),
    )
}

/// Draws the window's title in `title_rect`, right-aligned: the open scene's
/// name, a vertical line and the project's name.
///
/// The scene's name and the line are dimmer than the project's name. A
/// `scene_name` of `None` reads "Untitled Scene", and [`UNSAVED_SCENE_MARK`]
/// follows the name while `is_scene_unsaved` is set. When the room is short the
/// scene's name is cut first and then left out with its line, and a project's
/// name too long for the rectangle is cut with an ellipsis. The mark keeps its
/// room, so it shows after a name that is cut.
///
/// Nothing about it is interactive: a window's title is part of the strip a
/// drag moves, not a control.
pub fn draw_caption_title(
    ui: &mut egui::Ui,
    title_rect: egui::Rect,
    scene_name: Option<&str>,
    is_scene_unsaved: bool,
    project_name: &str,
) {
    if title_rect.width() <= 0.0 || title_rect.height() <= 0.0 {
        return;
    }
    let caption_metrics = style::editor_tokens().caption;
    // The name reads as a title, not as a label on a panel: the strip's own
    // text colour, one step quieter than a menu title's.
    let project_name_colour = ui.visuals().weak_text_color();
    let scene_name_colour = project_name_colour.gamma_multiply(caption_metrics.scene_name_opacity);
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(title_rect)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    child.spacing_mut().item_spacing.x = caption_metrics.title_gap;
    // Step 1: the project's name, at the right.
    if !project_name.is_empty() {
        draw_caption_name(&mut child, project_name, project_name_colour);
        let separator_room = caption_metrics.title_separator_width + caption_metrics.title_gap;
        if child.available_width() < separator_room + caption_metrics.scene_name_min_width {
            return;
        }
        // Step 2: the line between the two names.
        let (separator_rect, _) = child.allocate_exact_size(
            egui::vec2(
                caption_metrics.title_separator_width,
                caption_metrics.title_separator_height,
            ),
            egui::Sense::hover(),
        );
        child
            .painter()
            .rect_filled(separator_rect, 0.0, scene_name_colour);
    }
    // Step 3: the unsaved mark and then the scene's name, in the room left of
    // the line. The strip is laid out from the right, so the mark takes its
    // room before the name is cut to the rest.
    if is_scene_unsaved {
        child.spacing_mut().item_spacing.x = 0.0;
        child.add(
            egui::Label::new(egui::RichText::new(UNSAVED_SCENE_MARK).color(scene_name_colour))
                .selectable(false)
                .extend(),
        );
    }
    draw_caption_name(
        &mut child,
        scene_name.unwrap_or(UNTITLED_SCENE_NAME),
        scene_name_colour,
    );
}

/// Draws one name of the window's title, cut with an ellipsis when it does not
/// fit the room `ui` has left.
pub fn draw_caption_name(ui: &mut egui::Ui, name: &str, text_colour: egui::Color32) {
    ui.add(
        egui::Label::new(egui::RichText::new(name).color(text_colour))
            .selectable(false)
            .truncate(),
    );
}

/// Registers the resize strips along the window's edge.
///
/// The strips are drawn after the window's contents and take no room inside
/// the window: they sit on the outermost `editor.caption.resize_border` points
/// of the client area. A maximized window cannot be resized, so it registers
/// none, and the top band stops at the window buttons so they stay clickable.
pub fn register_caption_edges(
    egui_context: &egui::Context,
    shell_input: &EditorShellInput,
    viewer: &mut EditorPanelViewer<'_>,
) {
    let caption_metrics = style::editor_tokens().caption;
    if shell_input.maximized {
        return;
    }
    let window_content_rect = egui_context.content_rect();
    let caption_strip_rect = caption_strip(window_content_rect);
    let buttons_left = button_cells(caption_strip_rect)
        .iter()
        .map(|(_, rect)| rect.min.x)
        .fold(f32::INFINITY, f32::min);
    egui::Area::new(egui::Id::new("pill_editor_shell.caption_edges"))
        .fixed_pos(window_content_rect.min)
        .order(egui::Order::Foreground)
        .show(egui_context, |ui| {
            for edge in WindowEdge::ALL {
                let edge_rect = edge_strip(edge, window_content_rect, buttons_left);
                if edge_rect.width() < caption_metrics.resize_border
                    || edge_rect.height() < caption_metrics.resize_border
                {
                    continue;
                }
                let response = ui.interact(
                    edge_rect,
                    egui::Id::new(("pill_editor_shell.caption_edge", edge.wire_name())),
                    egui::Sense::drag(),
                );
                if response.hovered() {
                    ui.ctx().set_cursor_icon(edge_cursor(edge));
                }
                if response.drag_started() {
                    pill_core::debug!(
                        target: telemetry_target::EDITOR,
                        edge = edge.wire_name(),
                        "window resize"
                    );
                    viewer
                        .shell_requests
                        .queue_window_control(WindowControl::Resize(edge));
                }
            }
        });
}

/// Returns the band one edge or corner takes along the window's edge.
///
/// `buttons_left` is where the window buttons begin: the top band stops there
/// so the buttons keep the pointer, and the top-right corner has no band of
/// its own, which is where the platform's own close button sits too.
#[must_use]
pub fn edge_strip(
    window_edge: WindowEdge,
    window_content_rect: egui::Rect,
    buttons_left: f32,
) -> egui::Rect {
    let caption_metrics = style::editor_tokens().caption;
    let resize_border_width = caption_metrics.resize_border;
    let left = window_content_rect.left();
    let right = window_content_rect.right();
    let top = window_content_rect.top();
    let bottom = window_content_rect.bottom();
    let (min_x, max_x, min_y, max_y) = match window_edge {
        WindowEdge::West => (left, left + resize_border_width, top, bottom),
        WindowEdge::East => (right - resize_border_width, right, top, bottom),
        WindowEdge::North => (
            left,
            buttons_left.min(right),
            top,
            top + resize_border_width,
        ),
        WindowEdge::South => (left, right, bottom - resize_border_width, bottom),
        WindowEdge::NorthWest => (
            left,
            left + resize_border_width,
            top,
            top + resize_border_width,
        ),
        // The platform's own close button sits in the top-right corner too, so
        // the corner takes no band: the buttons keep the pointer.
        WindowEdge::NorthEast => (buttons_left, buttons_left, top, top + resize_border_width),
        WindowEdge::SouthWest => (
            left,
            left + resize_border_width,
            bottom - resize_border_width,
            bottom,
        ),
        WindowEdge::SouthEast => (
            right - resize_border_width,
            right,
            bottom - resize_border_width,
            bottom,
        ),
    };
    egui::Rect::from_min_max(egui::pos2(min_x, min_y), egui::pos2(max_x, max_y))
}

/// Returns the strip's drag zones: the parts of it left over once the menu
/// titles and the play controls are taken out.
///
/// The zones are the gaps, so a press on a title or a play control is never a
/// window drag. A gap narrower than `editor.caption.drag_zone_min` registers
/// nothing.
#[must_use]
pub fn drag_zones(
    menubar_session: &MenubarSession,
    caption_strip_rect: egui::Rect,
    buttons_left: f32,
) -> Vec<egui::Rect> {
    let caption_metrics = style::editor_tokens().caption;
    // Step 1: what the strip already draws, in the order it sits.
    let mut drawn_rects: Vec<egui::Rect> = (0..menubar::MENU_TITLE_COUNT)
        .filter_map(|index| menubar_session.slot_rects.get(&MenubarSlot::Title(index)))
        .collect();
    drawn_rects.extend(menubar_session.slot_rects.get(&MenubarSlot::Toolbar));
    drawn_rects.sort_by(|a, b| a.min.x.total_cmp(&b.min.x));
    // Step 2: the gaps between them, up to the window buttons.
    let drag_region = egui::Rect::from_min_max(
        caption_strip_rect.min,
        egui::pos2(
            buttons_left.min(caption_strip_rect.right()),
            caption_strip_rect.bottom(),
        ),
    );
    let mut zones = Vec::new();
    let mut cursor_x = drag_region.left();
    for rect in drawn_rects {
        let drawn_left_x = rect.left().max(drag_region.left());
        let drawn_right_x = rect.right().min(drag_region.right());
        if drawn_right_x <= drawn_left_x {
            continue;
        }
        if drawn_left_x - cursor_x >= caption_metrics.drag_zone_min {
            zones.push(egui::Rect::from_min_max(
                egui::pos2(cursor_x, drag_region.top()),
                egui::pos2(drawn_left_x, drag_region.bottom()),
            ));
        }
        cursor_x = cursor_x.max(drawn_right_x);
    }
    if drag_region.right() - cursor_x >= caption_metrics.drag_zone_min {
        zones.push(egui::Rect::from_min_max(
            egui::pos2(cursor_x, drag_region.top()),
            egui::pos2(drag_region.right(), drag_region.bottom()),
        ));
    }
    zones
}

/// Draws one window button and reports whether it was pressed.
pub fn draw_window_button(
    ui: &egui::Ui,
    caption_button: CaptionButton,
    button_rect: egui::Rect,
    maximized: bool,
) -> bool {
    let response = widgets::record_response(
        ElementRole::Button,
        Some(caption_button.wire_name()),
        ui.interact(
            button_rect,
            egui::Id::new((
                "pill_editor_shell.caption_button",
                caption_button.wire_name(),
            )),
            egui::Sense::click(),
        ),
    );
    let visuals = ui.visuals();
    let text_colour = visuals.text_color();
    // The wash stays on while the button is held, like the platform's own, so a
    // press dragged off the button still reads as pressed.
    let is_button_hovered_or_held = response.hovered() || response.is_pointer_button_down_on();
    // Step 1: the wash. Close turns the theme's danger colour with the strong
    // text on it, like the platform's red close button; the other two lift one
    // step of the theme's own button fill. No wash at rest.
    let (button_fill_colour, glyph_colour) = match (caption_button, is_button_hovered_or_held) {
        (CaptionButton::Close, true) => (
            Some(caption_close_hover_colour()),
            pill_editor_core::style::text_strong(),
        ),
        (_, true) => (Some(visuals.widgets.hovered.weak_bg_fill), text_colour),
        (_, false) => (None, text_colour),
    };
    if let Some(fill_colour) = button_fill_colour {
        ui.painter().rect_filled(button_rect, 0.0, fill_colour);
    }
    // Step 2: the glyph, drawn rather than set in a font so it matches the
    // platform's own at any scale factor.
    paint_caption_button_glyph(
        ui.painter(),
        caption_button,
        button_rect.center(),
        maximized,
        glyph_colour,
    );
    response
        .on_hover_cursor(egui::CursorIcon::Default)
        .clicked()
}

/// Paints one button's glyph centred on `button_centre`.
pub fn paint_caption_button_glyph(
    painter: &egui::Painter,
    caption_button: CaptionButton,
    button_centre: egui::Pos2,
    maximized: bool,
    glyph_colour: egui::Color32,
) {
    let caption_metrics = style::editor_tokens().caption;
    let stroke = egui::Stroke::new(caption_metrics.glyph_stroke_width, glyph_colour);
    let half_glyph_side = caption_metrics.glyph_side * 0.5;
    match caption_button {
        CaptionButton::Minimize => {
            painter.line_segment(
                [
                    egui::pos2(button_centre.x - half_glyph_side, button_centre.y),
                    egui::pos2(button_centre.x + half_glyph_side, button_centre.y),
                ],
                stroke,
            );
        }
        CaptionButton::Maximize if maximized => {
            // The restore glyph: the square of the window to come, with the
            // band of the one it replaces showing behind its top and right.
            let restore_offset = caption_metrics.restore_offset;
            let front_square = egui::Rect::from_min_size(
                egui::pos2(
                    button_centre.x - half_glyph_side,
                    button_centre.y - half_glyph_side + restore_offset,
                ),
                egui::vec2(
                    caption_metrics.glyph_side - restore_offset,
                    caption_metrics.glyph_side - restore_offset,
                ),
            );
            painter.line_segment(
                [
                    egui::pos2(
                        button_centre.x - half_glyph_side + restore_offset,
                        button_centre.y - half_glyph_side,
                    ),
                    egui::pos2(
                        button_centre.x + half_glyph_side,
                        button_centre.y - half_glyph_side,
                    ),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(
                        button_centre.x + half_glyph_side,
                        button_centre.y - half_glyph_side,
                    ),
                    egui::pos2(
                        button_centre.x + half_glyph_side,
                        button_centre.y + half_glyph_side - restore_offset,
                    ),
                ],
                stroke,
            );
            painter.rect_stroke(front_square, 0.0, stroke, egui::StrokeKind::Inside);
        }
        CaptionButton::Maximize => {
            let glyph_square = egui::Rect::from_center_size(
                button_centre,
                egui::vec2(caption_metrics.glyph_side, caption_metrics.glyph_side),
            );
            painter.rect_stroke(glyph_square, 0.0, stroke, egui::StrokeKind::Inside);
        }
        CaptionButton::Close => {
            painter.line_segment(
                [
                    egui::pos2(
                        button_centre.x - half_glyph_side,
                        button_centre.y - half_glyph_side,
                    ),
                    egui::pos2(
                        button_centre.x + half_glyph_side,
                        button_centre.y + half_glyph_side,
                    ),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(
                        button_centre.x - half_glyph_side,
                        button_centre.y + half_glyph_side,
                    ),
                    egui::pos2(
                        button_centre.x + half_glyph_side,
                        button_centre.y - half_glyph_side,
                    ),
                ],
                stroke,
            );
        }
    }
}

/// Returns the cursor icon to show while `window_edge` is under the pointer.
pub fn edge_cursor(window_edge: WindowEdge) -> egui::CursorIcon {
    match window_edge {
        WindowEdge::North | WindowEdge::South => egui::CursorIcon::ResizeVertical,
        WindowEdge::West | WindowEdge::East => egui::CursorIcon::ResizeHorizontal,
        WindowEdge::NorthWest | WindowEdge::SouthEast => egui::CursorIcon::ResizeNwSe,
        WindowEdge::NorthEast | WindowEdge::SouthWest => egui::CursorIcon::ResizeNeSw,
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// The three window buttons take the right end of the strip at full height,
    /// close first, so the close button sits where the platform's own does.
    #[test]
    fn the_window_buttons_take_the_right_end_of_the_strip() {
        let caption_metrics = style::editor_tokens().caption;
        let menu_bar_metrics = style::editor_tokens().menu_bar;
        let caption_strip_rect = caption_strip(egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(800.0, 600.0),
        ));
        assert_eq!(caption_strip_rect.height(), menu_bar_metrics.height);
        let cells = button_cells(caption_strip_rect);
        let button_names: Vec<&str> = cells.iter().map(|(button, _)| button.wire_name()).collect();
        assert_eq!(button_names, ["close", "maximize", "minimize"]);
        assert_eq!(
            cells[0].1.right(),
            caption_strip_rect.right(),
            "close ends the strip"
        );
        for (_, cell) in cells {
            assert_eq!(cell.width(), caption_metrics.button_width);
            assert_eq!(cell.top(), caption_strip_rect.top());
            assert_eq!(cell.bottom(), caption_strip_rect.bottom());
        }
    }

    /// The strip's drag zones are the gaps between what the bar already draws, so
    /// a press on a title or a play control is never a window drag.
    #[test]
    fn the_drag_zones_are_the_gaps_between_the_menus_and_the_play_controls() {
        let caption_strip_rect = caption_strip(egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(800.0, 600.0),
        ));
        let buttons_left = button_cells(caption_strip_rect)[2].1.min.x;
        let mut menubar_session = MenubarSession::default();
        // The titles, placed edge to edge as the bar places them, and the play
        // controls centred over the strip.
        for index in 0..menubar::MENU_TITLE_COUNT {
            let left = 36.0 + index as f32 * 44.0;
            menubar_session.slot_rects.remember_exact(
                MenubarSlot::Title(index),
                egui::Rect::from_min_max(egui::pos2(left, 4.0), egui::pos2(left + 44.0, 26.0)),
            );
        }
        menubar_session.slot_rects.remember_exact(
            MenubarSlot::Toolbar,
            egui::Rect::from_min_max(egui::pos2(360.0, 4.0), egui::pos2(440.0, 26.0)),
        );
        let zones = drag_zones(&menubar_session, caption_strip_rect, buttons_left);
        let regions: Vec<(f32, f32)> = zones
            .iter()
            .map(|zone| (zone.left(), zone.right()))
            .collect();
        assert_eq!(
            regions,
            vec![(0.0, 36.0), (168.0, 360.0), (440.0, buttons_left)],
            "the strip's left end, the gap after the titles, and the gap after the controls"
        );
        assert!(zones
            .iter()
            .all(|zone| zone.top() == caption_strip_rect.top()
                && zone.bottom() == caption_strip_rect.bottom()));
    }

    /// A strip with no menu geometry recorded yet is one drag zone up to the
    /// buttons: the first frame still moves the window.
    #[test]
    fn a_strip_with_nothing_drawn_yet_is_one_drag_zone() {
        let caption_strip_rect = caption_strip(egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(800.0, 600.0),
        ));
        let buttons_left = button_cells(caption_strip_rect)[2].1.min.x;
        let zones = drag_zones(&MenubarSession::default(), caption_strip_rect, buttons_left);
        assert_eq!(zones.len(), 1);
        assert_eq!(zones[0].left(), caption_strip_rect.left());
        assert_eq!(zones[0].right(), buttons_left);
    }

    /// The top resize band stops at the window buttons and the top-right corner
    /// takes no band, so a press on the close button is never a resize.
    #[test]
    fn the_top_resize_band_stops_at_the_window_buttons() {
        let caption_metrics = style::editor_tokens().caption;
        let window_content_rect =
            egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let buttons_left = button_cells(caption_strip(window_content_rect))[2].1.min.x;
        let north_strip = edge_strip(WindowEdge::North, window_content_rect, buttons_left);
        assert_eq!(
            (north_strip.left(), north_strip.right()),
            (0.0, buttons_left)
        );
        assert_eq!(north_strip.height(), caption_metrics.resize_border);
        let north_east_strip = edge_strip(WindowEdge::NorthEast, window_content_rect, buttons_left);
        assert_eq!(
            north_east_strip.width(),
            0.0,
            "the close button owns the corner"
        );
        let south_east_strip = edge_strip(WindowEdge::SouthEast, window_content_rect, buttons_left);
        assert_eq!(south_east_strip.right(), window_content_rect.right());
        assert_eq!(south_east_strip.bottom(), window_content_rect.bottom());
        assert_eq!(south_east_strip.width(), caption_metrics.resize_border);
    }

    /// The accent line is the strip's whole width and its bottom five points, so
    /// a theme can colour the title bar's edge without colouring the bar.
    #[test]
    fn the_caption_accent_line_takes_the_strips_bottom_edge() {
        let caption_metrics = style::editor_tokens().caption;
        let caption_strip_rect = caption_strip(egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(800.0, 600.0),
        ));
        let accent_line_rect = caption_accent_rect(caption_strip_rect);
        assert_eq!(accent_line_rect.left(), caption_strip_rect.left());
        assert_eq!(accent_line_rect.right(), caption_strip_rect.right());
        assert_eq!(accent_line_rect.bottom(), caption_strip_rect.bottom());
        assert_eq!(accent_line_rect.height(), caption_metrics.accent_height);
    }

    /// The project's name sits inside the last drag zone, one gap short of the
    /// window buttons, and a strip with no room for that gap leaves it undrawn.
    #[test]
    fn the_project_name_fills_the_gap_before_the_window_buttons() {
        let caption_metrics = style::editor_tokens().caption;
        let caption_strip_rect = caption_strip(egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(800.0, 600.0),
        ));
        let buttons_left = button_cells(caption_strip_rect)[2].1.min.x;
        let title_rect = caption_title_rect(caption_strip_rect, 440.0, buttons_left);
        assert_eq!(title_rect.left(), 440.0 + caption_metrics.title_gap);
        assert_eq!(title_rect.right(), buttons_left - caption_metrics.title_gap);
        assert_eq!(title_rect.top(), caption_strip_rect.top());
        assert_eq!(title_rect.bottom(), caption_strip_rect.bottom());
        assert_eq!(
            caption_title_rect(caption_strip_rect, buttons_left - 4.0, buttons_left),
            egui::Rect::NOTHING,
            "a strip with no room for the gap draws no name"
        );
    }

    /// Draws the title in a rectangle `width` points wide and returns each text
    /// it painted with its left edge and colour, from left to right.
    fn collect_painted_names(
        width: f32,
        scene_name: Option<&str>,
        is_scene_unsaved: bool,
    ) -> Vec<(String, f32, egui::Color32)> {
        let egui_context = egui::Context::default();
        let title_rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(width, 32.0));
        let mut frame_output = egui_context.run_ui(egui::RawInput::default(), |ui| {
            draw_caption_title(ui, title_rect, scene_name, is_scene_unsaved, "cube");
        });
        let mut painted_names: Vec<_> = frame_output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) => Some((
                    text.galley.job.text.clone(),
                    text.pos.x,
                    text.galley.job.sections[0].format.color,
                )),
                _ => None,
            })
            .collect();
        frame_output.textures_delta.clear();
        painted_names.sort_by(|first, second| first.1.total_cmp(&second.1));
        painted_names
    }

    /// The scene's name stands left of the project's in a dimmer colour, a
    /// scene without a file has a placeholder name, and a title with little
    /// room keeps the project's name alone.
    #[test]
    fn the_title_names_the_scene_before_the_project() {
        let painted_names = collect_painted_names(400.0, Some("level"), false);
        assert_eq!(painted_names.len(), 2, "{painted_names:?}");
        assert_eq!(
            (painted_names[0].0.as_str(), painted_names[1].0.as_str()),
            ("level", "cube")
        );
        assert!(
            painted_names[0].2.a() < painted_names[1].2.a(),
            "the scene's name is the dimmer one: {painted_names:?}"
        );
        assert_eq!(
            collect_painted_names(400.0, None, false)[0].0,
            UNTITLED_SCENE_NAME
        );
        assert_eq!(
            collect_painted_names(60.0, Some("level"), false)
                .iter()
                .map(|(name, ..)| name.as_str())
                .collect::<Vec<_>>(),
            ["cube"]
        );
    }

    /// The unsaved mark stands between the scene's name and the project's, for
    /// a scene with a file and for one without, and a name cut for room keeps
    /// the whole mark after it.
    #[test]
    fn an_unsaved_scene_is_marked_after_its_name() {
        for (scene_name, painted_name) in [(Some("level"), "level"), (None, UNTITLED_SCENE_NAME)] {
            let painted_texts: Vec<_> = collect_painted_names(400.0, scene_name, true)
                .into_iter()
                .map(|(text, ..)| text)
                .collect();
            assert_eq!(painted_texts, [painted_name, UNSAVED_SCENE_MARK, "cube"]);
        }
        let egui_context = egui::Context::default();
        let title_rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(140.0, 32.0));
        let long_scene_name = "a scene name far too long for the title";
        let mut frame_output = egui_context.run_ui(egui::RawInput::default(), |ui| {
            draw_caption_title(ui, title_rect, Some(long_scene_name), true, "cube");
        });
        let mut elided_texts: Vec<_> = frame_output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) => {
                    assert!(title_rect.contains_rect(text.visual_bounding_rect()));
                    Some((text.galley.job.text.clone(), text.galley.elided))
                }
                _ => None,
            })
            .collect();
        frame_output.textures_delta.clear();
        elided_texts.sort();
        assert_eq!(
            elided_texts,
            [
                (UNSAVED_SCENE_MARK.to_string(), false),
                (long_scene_name.to_string(), true),
                ("cube".to_string(), false),
            ]
        );
    }
}
