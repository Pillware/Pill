//! A floating panel that sits over a viewport: its geometry, its per-panel
//! anchor state and the draw that paints it.
//!
//! # Responsibilities
//!
//! - The panel's geometry ([`measure_panel_size`], [`build_panel_rect`],
//!   [`build_handle_rect`], [`build_row_rect`], [`compute_default_origin`],
//!   [`clamp_panel_origin`]): one width, a drag handle along the top edge and
//!   a column of equally tall rows.
//! - [`FloatingPanelSession`]: the origin each panel was dragged to, keyed by
//!   the panel's own key, and the rectangle the log already reported.
//! - [`draw_floating_panel`]: paint the background and the title, drag the
//!   panel by its handle clamped inside the viewport, draw the caller's rows,
//!   report the panel's rectangle as an overlay region and log the rectangles
//!   once per placement.
//!
//! # Design
//!
//! The file is plain geometry and one draw call over egui. The shell draws it
//! only in the widgets gallery; no viewport has a floating panel. It is kept in
//! the core so a panel's anchor survives a shell reload. A caller names each
//! panel with its own key and hands one drawing closure per row, so a panel
//! draws whatever widgets the caller gives it.
//!
//! The panel draws itself in the `panel_ui` it is given. Its rectangle joins
//! the caller's `overlay_regions` list, so a press anywhere on the panel - a
//! row or the gap between rows - belongs to the UI and never becomes a scene
//! pick. The panel's rectangle and every row's rectangle are logged whenever
//! the panel moves or changes size, so a scripted test can click the centre of
//! a logged row.

// Standard library
use std::collections::BTreeMap;

// External crates
use egui::{Pos2, Rect, Vec2};
use pill_core::telemetry::telemetry_target;

// Current crate
use crate::boundary::ShellRect;
use crate::session::LoggedRects;
use crate::style;

// =============================================================================
// Geometry
// =============================================================================

/// Returns the panel's size in points for `row_count` rows at `panel_width`:
/// the handle, the gap below it, the rows with a gap between them, and the
/// bottom inset.
pub fn measure_panel_size(row_count: usize, panel_width: f32) -> Vec2 {
    let panel_metrics = crate::style::editor_tokens().floating_panel;
    let row_count_f32 = row_count as f32;
    Vec2::new(
        panel_width,
        panel_metrics.handle_height
            + panel_metrics.item_gap
            + row_count_f32 * panel_metrics.item_height
            + (row_count_f32 - 1.0) * panel_metrics.item_gap
            + panel_metrics.padding,
    )
}

/// Returns the panel's rectangle when its top-left corner sits at
/// `panel_origin`.
pub fn build_panel_rect(panel_origin: Pos2, row_count: usize, panel_width: f32) -> Rect {
    Rect::from_min_size(panel_origin, measure_panel_size(row_count, panel_width))
}

/// Returns the drag handle's rectangle: the panel's top strip. It is the one
/// part of the panel where a press starts a drag instead of a click.
pub fn build_handle_rect(panel_origin: Pos2, panel_width: f32) -> Rect {
    let panel_metrics = crate::style::editor_tokens().floating_panel;
    Rect::from_min_size(
        panel_origin,
        Vec2::new(panel_width, panel_metrics.handle_height),
    )
}

/// Returns one row's rectangle inside the panel, by its place in the panel.
pub fn build_row_rect(row_index: usize, panel_origin: Pos2, panel_width: f32) -> Rect {
    let panel_metrics = crate::style::editor_tokens().floating_panel;
    Rect::from_min_size(
        Pos2::new(
            panel_origin.x + panel_metrics.padding,
            panel_origin.y
                + panel_metrics.handle_height
                + panel_metrics.item_gap
                + row_index as f32 * (panel_metrics.item_height + panel_metrics.item_gap),
        ),
        Vec2::new(
            panel_width - 2.0 * panel_metrics.padding,
            panel_metrics.item_height,
        ),
    )
}

/// Returns where the panel starts before it is dragged: one margin in from the
/// viewport's top-left corner.
pub fn compute_default_origin(viewport_rect: Rect) -> Pos2 {
    let panel_metrics = crate::style::editor_tokens().floating_panel;
    Pos2::new(
        viewport_rect.left() + panel_metrics.margin,
        viewport_rect.top() + panel_metrics.margin,
    )
}

/// Returns the origin a drag may use: `requested_origin` moved back inside
/// `viewport_rect`, one margin clear of its edges, for a panel of `row_count`
/// rows at `panel_width`.
///
/// A viewport smaller than the panel cannot hold it. The clamp then pins the
/// panel's top-left corner at its starting position, so the right or bottom
/// part may stick out; the handle and the first rows stay reachable.
pub fn clamp_panel_origin(
    requested_origin: Pos2,
    viewport_rect: Rect,
    row_count: usize,
    panel_width: f32,
) -> Pos2 {
    let panel_metrics = crate::style::editor_tokens().floating_panel;
    let panel_dimensions = measure_panel_size(row_count, panel_width);
    let minimum_origin = compute_default_origin(viewport_rect);
    let maximum_origin = Pos2::new(
        (viewport_rect.right() - panel_dimensions.x - panel_metrics.margin).max(minimum_origin.x),
        (viewport_rect.bottom() - panel_dimensions.y - panel_metrics.margin).max(minimum_origin.y),
    );
    Pos2::new(
        requested_origin.x.clamp(minimum_origin.x, maximum_origin.x),
        requested_origin.y.clamp(minimum_origin.y, maximum_origin.y),
    )
}

// =============================================================================
// Session
// =============================================================================

/// The floating viewport panels' session state. A drag moves one panel, and
/// the log reports each new placement once.
///
/// Session-scoped, like the dock's floating tabs' positions: a restart starts
/// every panel at its default corner.
#[derive(Default)]
pub struct FloatingPanelSession {
    /// One origin per panel, in logical points, by the panel's key. A key with
    /// no entry keeps the default corner, so the panel follows the viewport
    /// until the person drags it.
    origins: BTreeMap<usize, Pos2>,
    /// Per panel, the rectangle the log already reported, so the rect lines
    /// appear once per placement. A drag is a new placement on each frame that
    /// moves the panel.
    logged_rects: LoggedRects<usize>,
}

impl FloatingPanelSession {
    /// Returns the placed origin of the panel `panel_key` names, or `None` when
    /// the panel has not been dragged.
    pub fn get_origin(&self, panel_key: usize) -> Option<Pos2> {
        self.origins.get(&panel_key).copied()
    }

    /// Moves the panel `panel_key` names to `origin`.
    pub fn set_origin(&mut self, panel_key: usize, origin: Pos2) {
        self.origins.insert(panel_key, origin);
    }
}

// =============================================================================
// Drawing
// =============================================================================

/// One floating panel the caller draws: its key, its title and its width.
pub struct FloatingPanel<'a> {
    /// The key the session keeps this panel's origin under. One session
    /// carries several panels, one per key.
    pub key: usize,
    /// The title the drag handle shows.
    pub title: &'a str,
    /// The panel's width in points.
    pub width: f32,
}

/// One row a floating panel draws: its name in the rect log and the caller's
/// drawing closure.
pub struct FloatingPanelRow<'a> {
    /// The row's name in the logged rectangles.
    pub name: &'a str,
    /// Draws the row's widget inside `ui`, whose maximum rectangle is the
    /// row's place in the panel. Returns the face the widget drew, so a caller
    /// can click the centre of the logged button.
    pub draw: &'a mut dyn FnMut(&mut egui::Ui) -> Option<Rect>,
}

/// What one [`draw_floating_panel`] pass drew, in logical points.
pub struct FloatingPanelOutcome {
    /// The panel's rectangle.
    pub bounds: Rect,
    /// The drag handle's rectangle.
    pub handle_bounds: Rect,
    /// One rectangle per row, in row order.
    pub row_bounds: Vec<Rect>,
    /// One face per row, in row order: what the row's widget reported it drew.
    pub widget_bounds: Vec<Option<Rect>>,
}

/// Draws one floating panel inside `panel_ui`: its background and title, the
/// drag handle that moves it inside the viewport, then the caller's rows.
///
/// The panel's rectangle joins `overlay_regions`. The panel's and each row's
/// rectangles are logged once per placement, and the panel's origin is logged
/// when a drag stops.
pub fn draw_floating_panel(
    panel_ui: &mut egui::Ui,
    panel: &FloatingPanel<'_>,
    rows: &mut [FloatingPanelRow<'_>],
    session: &mut FloatingPanelSession,
    overlay_regions: &mut Vec<ShellRect>,
) -> FloatingPanelOutcome {
    let panel_metrics = crate::style::editor_tokens().floating_panel;
    // Step 1: Place the panel at its dragged origin or at the viewport's
    // default corner, clamped to the viewport.
    let viewport_rect = panel_ui.max_rect();
    let row_count = rows.len();
    let mut panel_origin = clamp_panel_origin(
        session
            .get_origin(panel.key)
            .unwrap_or_else(|| compute_default_origin(viewport_rect)),
        viewport_rect,
        row_count,
        panel.width,
    );
    // Step 2: Drag the panel by its handle, which is the one part of the panel
    // a press drags. A click on a row below it still reaches the row's widget.
    let handle_bounds = build_handle_rect(panel_origin, panel.width);
    let handle_response = panel_ui.interact(
        handle_bounds,
        panel_ui.id().with(("floating-panel", panel.key)),
        egui::Sense::drag(),
    );
    if handle_response.dragged() {
        panel_origin = clamp_panel_origin(
            panel_origin + handle_response.drag_delta(),
            viewport_rect,
            row_count,
            panel.width,
        );
        session.set_origin(panel.key, panel_origin);
    }
    if handle_response.drag_stopped() {
        pill_core::debug!(
            target: telemetry_target::EDITOR,
            panel = panel.key,
            x = panel_origin.x,
            y = panel_origin.y,
            "floating panel moved"
        );
    }
    // Step 3: Paint the panel's background and title.
    let panel_bounds = build_panel_rect(panel_origin, row_count, panel.width);
    panel_ui.painter().rect(
        panel_bounds,
        egui::CornerRadius::same(panel_metrics.corner_radius),
        style::overlay(),
        egui::Stroke::new(panel_metrics.border_width, style::overlay_border()),
        egui::StrokeKind::Inside,
    );
    panel_ui.painter().text(
        egui::pos2(panel_bounds.center().x, handle_bounds.center().y),
        egui::Align2::CENTER_CENTER,
        panel.title,
        egui::TextStyle::Small.resolve(panel_ui.style()),
        style::text_muted(),
    );
    // Step 4: Draw the caller's rows, each in its own scoped ui sized to the
    // row's rectangle.
    let mut row_bounds = Vec::with_capacity(row_count);
    let mut widget_bounds = Vec::with_capacity(row_count);
    for (index, row) in rows.iter_mut().enumerate() {
        let row_rect = build_row_rect(index, panel_origin, panel.width);
        row_bounds.push(row_rect);
        let widget_rect = panel_ui
            .scope_builder(egui::UiBuilder::new().max_rect(row_rect), |row_ui| {
                (row.draw)(row_ui)
            })
            .inner;
        widget_bounds.push(widget_rect);
    }
    // Step 5: Record the panel's rectangle as an overlay region, and log the
    // panel and its rows once per placement.
    overlay_regions.push(ShellRect::from_rect(panel_bounds));
    if session.logged_rects.remember_exact(panel.key, panel_bounds) {
        pill_core::debug!(
            target: telemetry_target::EDITOR,
            panel = panel.key,
            x = panel_bounds.min.x,
            y = panel_bounds.min.y,
            width = panel_bounds.width(),
            height = panel_bounds.height(),
            "floating panel rect"
        );
        for (row_name, row_rect) in std::iter::once(("handle", handle_bounds)).chain(
            rows.iter()
                .zip(row_bounds.iter())
                .map(|(row, row_rect)| (row.name, *row_rect)),
        ) {
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                panel = panel.key,
                item = row_name,
                x = row_rect.min.x,
                y = row_rect.min.y,
                width = row_rect.width(),
                height = row_rect.height(),
                "floating panel item"
            );
        }
    }
    FloatingPanelOutcome {
        bounds: panel_bounds,
        handle_bounds,
        row_bounds,
        widget_bounds,
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Modifiers, PointerButton, RawInput};

    /// A viewport that does not start at the screen's corner, so a clamp that
    /// fell back to zero would fail the tests below.
    fn viewport() -> Rect {
        Rect::from_min_size(Pos2::new(100.0, 50.0), Vec2::new(800.0, 600.0))
    }

    #[test]
    fn the_geometry_stacks_the_handle_and_the_rows() {
        let panel_metrics = crate::style::editor_tokens().floating_panel;
        let viewport_rect = viewport();
        assert_eq!(
            compute_default_origin(viewport_rect),
            Pos2::new(110.0, 60.0)
        );
        let panel_bounds = build_panel_rect(compute_default_origin(viewport_rect), 2, 128.0);
        assert_eq!(panel_bounds.width(), 128.0);
        let row_bounds: Vec<Rect> = (0..2)
            .map(|index| build_row_rect(index, compute_default_origin(viewport_rect), 128.0))
            .collect();
        assert!(panel_bounds.contains_rect(row_bounds[0]));
        assert!(panel_bounds.contains_rect(row_bounds[1]));
        assert_eq!(
            row_bounds[1].min.y - row_bounds[0].max.y,
            panel_metrics.item_gap,
            "two rows sit one gap apart"
        );
        assert!(
            build_handle_rect(compute_default_origin(viewport_rect), 128.0)
                .max
                .y
                <= row_bounds[0].min.y
        );
    }

    #[test]
    fn the_clamp_keeps_the_panel_inside_and_pins_it_on_a_small_viewport() {
        let panel_metrics = crate::style::editor_tokens().floating_panel;
        let viewport_rect = viewport();
        let panel_origin = clamp_panel_origin(Pos2::new(5000.0, 5000.0), viewport_rect, 2, 128.0);
        let panel_dimensions = measure_panel_size(2, 128.0);
        assert!(
            panel_origin.x + panel_dimensions.x
                <= viewport_rect.right() - panel_metrics.margin + 1e-3
        );
        assert!(
            panel_origin.y + panel_dimensions.y
                <= viewport_rect.bottom() - panel_metrics.margin + 1e-3
        );
        let tiny_viewport = Rect::from_min_size(Pos2::new(0.0, 0.0), Vec2::new(40.0, 40.0));
        assert_eq!(
            clamp_panel_origin(Pos2::new(20.0, 20.0), tiny_viewport, 4, 128.0),
            compute_default_origin(tiny_viewport),
            "a viewport smaller than the panel pins it at its default corner"
        );
    }

    /// Draws a two-row panel for one egui pass and returns what it drew.
    fn draw_pass(
        egui_context: &egui::Context,
        events: Vec<Event>,
        session: &mut FloatingPanelSession,
        overlay_regions: &mut Vec<ShellRect>,
    ) -> FloatingPanelOutcome {
        let mut pass_outcome = None;
        let raw_input = RawInput {
            screen_rect: Some(viewport()),
            events,
            ..RawInput::default()
        };
        let mut frame_output = egui_context.run_ui(raw_input, |ui_context| {
            egui::CentralPanel::default().show(ui_context, |ui| {
                let mut draw_first_row = |first_row_ui: &mut egui::Ui| {
                    let first_button = first_row_ui.add_sized(
                        first_row_ui.max_rect().size(),
                        egui::Button::new("first row"),
                    );
                    Some(first_button.rect)
                };
                let mut draw_second_row = |second_row_ui: &mut egui::Ui| {
                    let second_button = second_row_ui.add_sized(
                        second_row_ui.max_rect().size(),
                        egui::Button::new("second row"),
                    );
                    Some(second_button.rect)
                };
                let mut rows = vec![
                    FloatingPanelRow {
                        name: "first",
                        draw: &mut draw_first_row,
                    },
                    FloatingPanelRow {
                        name: "second",
                        draw: &mut draw_second_row,
                    },
                ];
                let panel = FloatingPanel {
                    key: 3,
                    title: "Panel",
                    width: 128.0,
                };
                pass_outcome = Some(draw_floating_panel(
                    ui,
                    &panel,
                    &mut rows,
                    session,
                    overlay_regions,
                ));
            });
        });
        frame_output.textures_delta.clear();
        pass_outcome.expect("the panel drew")
    }

    #[test]
    fn a_drawn_panel_reports_its_region_and_its_rows() {
        let egui_context = egui::Context::default();
        let mut session = FloatingPanelSession::default();
        let mut overlay_regions = Vec::new();
        let pass_outcome = draw_pass(
            &egui_context,
            Vec::new(),
            &mut session,
            &mut overlay_regions,
        );
        assert_eq!(pass_outcome.row_bounds.len(), 2);
        assert_eq!(pass_outcome.widget_bounds.len(), 2);
        assert!(pass_outcome
            .widget_bounds
            .iter()
            .all(|widget_rect| widget_rect.is_some()));
        assert!(
            pass_outcome.row_bounds[0].min.y > pass_outcome.handle_bounds.max.y,
            "the rows sit below the handle"
        );
        assert_eq!(overlay_regions.len(), 1);
        let region = overlay_regions[0];
        assert_eq!(region.x, pass_outcome.bounds.min.x);
        assert_eq!(region.width, pass_outcome.bounds.width());
        assert_eq!(region.height, pass_outcome.bounds.height());
    }

    #[test]
    fn a_handle_drag_moves_the_panel_and_the_clamp_holds_it_inside() {
        let panel_metrics = crate::style::editor_tokens().floating_panel;
        let egui_context = egui::Context::default();
        let mut session = FloatingPanelSession::default();
        let mut overlay_regions = Vec::new();
        let mut pass_outcome = draw_pass(
            &egui_context,
            Vec::new(),
            &mut session,
            &mut overlay_regions,
        );
        let start_panel_min = pass_outcome.bounds.min;
        let grab_position = pass_outcome.handle_bounds.center();
        let press_events = vec![
            Event::PointerMoved(grab_position),
            Event::PointerButton {
                pos: grab_position,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ];
        pass_outcome = draw_pass(
            &egui_context,
            press_events,
            &mut session,
            &mut overlay_regions,
        );
        assert_eq!(
            pass_outcome.bounds.min, start_panel_min,
            "the press alone moves nothing"
        );
        let moved_events = vec![Event::PointerMoved(grab_position + Vec2::new(120.0, 80.0))];
        pass_outcome = draw_pass(
            &egui_context,
            moved_events,
            &mut session,
            &mut overlay_regions,
        );
        let moved_by = pass_outcome.bounds.min - start_panel_min;
        assert!(
            (moved_by.x - 120.0).abs() <= 2.0 && (moved_by.y - 80.0).abs() <= 2.0,
            "the dragged panel moved by ({}, {}), not (120, 80)",
            moved_by.x,
            moved_by.y
        );
        // A drag well past the viewport's far edge stops at the margin.
        let far_events = vec![Event::PointerMoved(
            grab_position + Vec2::new(5000.0, 5000.0),
        )];
        pass_outcome = draw_pass(
            &egui_context,
            far_events,
            &mut session,
            &mut overlay_regions,
        );
        let viewport_rect = viewport();
        assert!(pass_outcome.bounds.right() <= viewport_rect.right() - panel_metrics.margin + 40.0);
        assert!(
            pass_outcome.bounds.bottom() <= viewport_rect.bottom() - panel_metrics.margin + 40.0
        );
    }
}
