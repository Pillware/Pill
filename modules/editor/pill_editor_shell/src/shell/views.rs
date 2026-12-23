//! Geometry of the scene and game viewports, their overlay chips, and the
//! entity badges drawn over the scene.
//!
//! # Responsibilities
//!
//! - The measured scene body rectangle the frontend places the scene's child
//!   window at, and the game view's own rectangle.
//! - The per-viewport overlay chip (the frame counter) and the region it marks.
//! - The Game view's body and the hint naming the key that releases the game's
//!   input, which takes no pointer.
//! - The entity badges: the mark each entity gets, the shadow under it, and
//!   the pick region it marks.
//! - The value a gizmo drag shows beside its handles, and the chip it draws in.
//! - The marquee the executable holds open while a drag selects elements.
//!
//! The globs below are absolute paths: a generated patch crate replays this
//! file's top-level `use` lines, so a `super::`-relative glob would not
//! resolve there.

// Current crate
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
use pill_editor_shell::shell::*;

// =============================================================================
// Constants
// =============================================================================

/// A shell update slower than this logs its own `[editor] egui frame` line,
/// besides the 210-frame heartbeat. The limit is one whole 60 Hz frame
/// (16 milliseconds): a debug build's pass takes several milliseconds, so a
/// lower limit would log a line every frame. A pass that takes a whole frame
/// is worth its own record.
pub const SLOW_UPDATE_MICROS: u64 = 16_000;

/// The width of the scene's frame counter box, in logical points.
pub const SCENE_COUNTER_WIDTH: f32 = 76.0;

/// The height of the scene's frame counter box, in logical points.
pub const SCENE_COUNTER_HEIGHT: f32 = 20.0;

/// The gap, in logical points, between the frame counter box and the tab
/// body's bottom-right corner.
pub const SCENE_COUNTER_MARGIN: f32 = 8.0;

/// The space, in logical points, that a badge's mark leaves inside its
/// clickable rectangle. The icon size preference sets the mark's size, and
/// this padding makes up the rest of the rectangle.
pub const SCENE_BADGE_PADDING: f32 = 3.0;

/// How much of its full strength the marquee's fill draws at. The border
/// carries the rectangle; the fill only marks the area, so the points under it
/// stay readable.
pub const SCENE_MARQUEE_FILL_OPACITY: f32 = 0.14;

/// The width of the marquee's border, in logical points.
pub const SCENE_MARQUEE_STROKE_WIDTH: f32 = 1.0;

/// The gap, in logical points, between a drag label's point and the bottom of
/// its chip.
pub const SCENE_DRAG_LABEL_GAP: f32 = 6.0;

/// The space, in logical points, a drag label's text leaves inside its chip on
/// each side.
pub const SCENE_DRAG_LABEL_PADDING: egui::Vec2 = egui::vec2(6.0, 3.0);

/// The corner radius of a drag label's chip, in logical points.
pub const SCENE_DRAG_LABEL_CORNER: u8 = 4;

// =============================================================================
// Free Functions
// =============================================================================

/// Converts an egui rectangle into the boundary's plain rectangle.
pub fn shell_rect(rect: egui::Rect) -> ShellRect {
    ShellRect {
        x: rect.min.x,
        y: rect.min.y,
        width: rect.width(),
        height: rect.height(),
    }
}

/// Draws the marquee a drag in `view` is holding open, when one is.
///
/// The rectangle is in the main window's logical points, the space the shell
/// lays its overlay out in. It draws in the colour the scene already uses for
/// a selected entity's badge, so a rectangle and the marks inside it read as
/// one selection. It senses nothing: it is an indicator over a drag the
/// executable owns, and that drag's release reaches the viewport's own press
/// path.
pub fn scene_marquee(ui: &egui::Ui, marquee: Option<&ShellMarquee>, view: usize) {
    let Some(marquee) = marquee.filter(|marquee| marquee.view == view) else {
        return;
    };
    let rect = egui::Rect::from_min_size(
        egui::pos2(marquee.rect.x, marquee.rect.y),
        egui::vec2(marquee.rect.width, marquee.rect.height),
    );
    ui.painter().rect(
        rect,
        egui::CornerRadius::ZERO,
        icons::with_alpha(style::danger(), SCENE_MARQUEE_FILL_OPACITY),
        egui::Stroke::new(SCENE_MARQUEE_STROKE_WIDTH, style::danger()),
        egui::StrokeKind::Inside,
    );
}

/// Draws the value a gizmo drag is showing beside its handles: a chip of
/// monospace text whose bottom centre sits [`SCENE_DRAG_LABEL_GAP`] points
/// above the drag's point.
///
/// The chip is painted, not laid out, so it takes no space in the tab body and
/// never senses a click: the drag it describes already owns the pointer. Its
/// rectangle joins the frame's overlay regions, so a press on the chip belongs
/// to the UI and never becomes a scene pick, and it is clamped inside the tab
/// body so a point near an edge keeps the value on screen. Only a scene view
/// draws it; the Game tab draws no overlay.
pub fn scene_drag_label(
    ui: &egui::Ui,
    label: Option<&ShellGizmoLabel>,
    view: usize,
    overlay_regions: &mut Vec<ShellRect>,
) {
    let Some(showing) = label.filter(|candidate| candidate.view == view) else {
        return;
    };
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let text_size = ui
        .painter()
        .layout_no_wrap(showing.text.clone(), font.clone(), style::text_strong())
        .size();
    let size = text_size + SCENE_DRAG_LABEL_PADDING * 2.0;
    let anchor = egui::pos2(showing.x, showing.y - SCENE_DRAG_LABEL_GAP);
    let mut rect =
        egui::Rect::from_min_size(egui::pos2(anchor.x - size.x * 0.5, anchor.y - size.y), size);
    let bounds = ui.max_rect();
    let shift_x = if rect.left() < bounds.left() {
        bounds.left() - rect.left()
    } else if rect.right() > bounds.right() {
        bounds.right() - rect.right()
    } else {
        0.0
    };
    let shift_y = if rect.top() < bounds.top() {
        bounds.top() - rect.top()
    } else if rect.bottom() > bounds.bottom() {
        bounds.bottom() - rect.bottom()
    } else {
        0.0
    };
    rect = rect.translate(egui::vec2(shift_x, shift_y));
    overlay_regions.push(shell_rect(rect));
    ui.painter().rect(
        rect,
        egui::CornerRadius::same(SCENE_DRAG_LABEL_CORNER),
        style::overlay(),
        egui::Stroke::new(1.0, style::overlay_border()),
        egui::StrokeKind::Inside,
    );
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        showing.text.as_str(),
        font,
        style::text_strong(),
    );
}

/// Returns a scene tab's body rectangle in logical points.
///
/// This is the tab body itself, not a grown one: how far a view's window may
/// extend past it depends on what draws above that window, which the frontend
/// knows and a shell module cannot. A composition overlay paints the UI over
/// the child window and grows the window to hide the seam; the window surface
/// has the child above the UI, where any growth covers the tab bar and the
/// panels beside it.
pub fn scene_body_rect(ui: &egui::Ui) -> ShellRect {
    shell_rect(ui.max_rect())
}

/// Draws a scene tab's overlay chip: the frame counter in the viewport's
/// bottom-right corner, painted from the theme.
///
/// The editor's composition overlay paints above the scene's child window, so
/// the counter shows over the viewport. Its rectangle joins the frame's
/// overlay regions, so a click on it belongs to the UI and is never read as a
/// scene pick.
pub fn scene_overlay(
    ui: &mut egui::Ui,
    frames_per_second: f32,
    overlay_regions: &mut Vec<ShellRect>,
) {
    let counter_rect = frame_counter_rect(ui);
    overlay_regions.push(shell_rect(counter_rect));
    // The counter is painted, not laid out, so it takes no space in the tab
    // body. Its rectangle still senses clicks.
    let _ = ui.interact(
        counter_rect,
        ui.id().with("scene_frame_counter"),
        egui::Sense::click(),
    );
    ui.painter().rect(
        counter_rect,
        egui::CornerRadius::same(5),
        style::overlay(),
        egui::Stroke::new(1.0, style::overlay_border()),
        egui::StrokeKind::Inside,
    );
    ui.painter().text(
        counter_rect.center(),
        egui::Align2::CENTER_CENTER,
        format!("{frames_per_second:.0} fps"),
        egui::TextStyle::Monospace.resolve(ui.style()),
        style::text_strong(),
    );
}

/// Returns the frame counter's rectangle: a box whose bottom-right corner sits
/// one margin inside the tab body's bottom-right corner.
pub fn frame_counter_rect(ui: &egui::Ui) -> egui::Rect {
    egui::Rect::from_min_size(
        egui::pos2(
            ui.max_rect().right() - SCENE_COUNTER_WIDTH - SCENE_COUNTER_MARGIN,
            ui.max_rect().bottom() - SCENE_COUNTER_HEIGHT - SCENE_COUNTER_MARGIN,
        ),
        egui::vec2(SCENE_COUNTER_WIDTH, SCENE_COUNTER_HEIGHT),
    )
}

/// The height of the Game view's capture hint chip, in logical points.
pub const GAME_CAPTURE_HINT_HEIGHT: f32 = 20.0;

/// The gap, in logical points, between the capture hint chip and the Game
/// view's edges.
pub const GAME_CAPTURE_HINT_MARGIN: f32 = 10.0;

/// The padding on each side of the capture hint chip's text, in logical
/// points.
const GAME_CAPTURE_HINT_PADDING: f32 = 6.0;

/// Draws the Game tab's body: measures the hole the game's child window fills
/// and puts the capture hint over it while the game holds the input.
///
/// The hint adds no overlay region and senses no pointer: while the game holds
/// the keyboard and mouse, nothing the shell draws over its window may take a
/// press.
pub fn draw_game_tab(ui: &mut egui::Ui, capture: Option<&ShellGameCapture>) -> ShellRect {
    let game_rect = scene_body_rect(ui);
    if let Some(capture) = capture {
        draw_game_capture_hint(ui, capture);
    }
    game_rect
}

/// Formats the capture hint's words: the key that releases the game's input.
pub fn format_game_capture_hint(capture: &ShellGameCapture) -> String {
    format!("{} releases input", capture.release_key)
}

/// Draws the capture hint chip in the Game view's bottom-left corner.
pub fn draw_game_capture_hint(ui: &mut egui::Ui, capture: &ShellGameCapture) {
    let hint = format_game_capture_hint(capture);
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let hint_width = ui
        .painter()
        .layout_no_wrap(hint.clone(), font.clone(), style::text_strong())
        .size()
        .x;
    let chip_rect = egui::Rect::from_min_size(
        egui::pos2(
            ui.max_rect().left() + GAME_CAPTURE_HINT_MARGIN,
            ui.max_rect().bottom() - GAME_CAPTURE_HINT_HEIGHT - GAME_CAPTURE_HINT_MARGIN,
        ),
        egui::vec2(
            hint_width + GAME_CAPTURE_HINT_PADDING * 2.0,
            GAME_CAPTURE_HINT_HEIGHT,
        ),
    );
    ui.painter().rect(
        chip_rect,
        egui::CornerRadius::same(5),
        style::overlay(),
        egui::Stroke::new(1.0, style::overlay_border()),
        egui::StrokeKind::Inside,
    );
    ui.painter().text(
        chip_rect.center(),
        egui::Align2::CENTER_CENTER,
        hint.as_str(),
        font,
        style::text_strong(),
    );
}

/// Draws one scene view's entity badges: for each point the executable
/// projected, an invisible interaction rectangle the renderer's own mark sits
/// under.
///
/// The mark is drawn by the renderer, depth-tested, so geometry in front of an
/// entity dims its icon the way it dims a gizmo. This side keeps what only the
/// UI can own: the rectangle that answers a hover and a click, which is the
/// `editor.gizmo_icon_size` preference wide plus its padding, and the frame's
/// overlay region, so a click on a badge selects its entity instead of pressing
/// the scene behind it.
///
/// The state a hover and a press produce leaves through the frame
/// ([`EditorShellFrame::hot_badge`] and its pressed sibling), which the
/// executable applies to the next icons it publishes.
pub fn scene_badges(viewer: &mut EditorTabViewer<'_>, ui: &mut egui::Ui, view: usize) {
    // Step 1: collect this view's badges. A view with none draws nothing.
    let badges: Vec<ShellBadge> = viewer
        .badges
        .iter()
        .filter(|badge| badge.view == view)
        .copied()
        .collect();
    if badges.is_empty() {
        return;
    }
    // Step 2: one interaction rectangle per badge.
    //
    // The snapshot has already parsed the icon size preference and clamped it
    // to its range, so this only sizes the rectangle the mark sits under.
    let icon_size = viewer.snapshot.preferences.gizmo_icon_size;
    let badge_size = icon_size + SCENE_BADGE_PADDING * 2.0;
    let mut picked_entity = None;
    for badge in badges {
        let rect = egui::Rect::from_center_size(
            egui::pos2(badge.x, badge.y),
            egui::Vec2::splat(badge_size),
        );
        let response = ui.interact(
            rect,
            egui::Id::new(("pill_editor_shell.scene_badge", badge.entity)),
            egui::Sense::click(),
        );
        if response.hovered() {
            viewer.hot_badge = Some(badge.entity);
        }
        if response.is_pointer_button_down_on() {
            viewer.pressed_badge = Some(badge.entity);
        }
        let badge_key = format!("{view}:{}", badge.entity);
        viewer.inspector.badge_seen.insert(badge_key.clone());
        if remember_moved_rect(&mut viewer.inspector.badge_rects, &badge_key, rect) {
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                view = badge.view,
                entity = %badge.entity,
                min_x = rect.min.x,
                min_y = rect.min.y,
                max_x = rect.max.x,
                max_y = rect.max.y,
                "scene badge rect"
            );
        }
        if response.clicked() {
            picked_entity = Some(badge.entity);
        }
        viewer.overlay_regions.push(shell_rect(rect));
    }
    // Step 3: select the entity whose badge was clicked.
    if let Some(entity) = picked_entity {
        select_entity(viewer.selection, entity);
        pill_core::info!(
            target: telemetry_target::EDITOR,
            entity = %entity,
            "scene badge"
        );
    }
}
