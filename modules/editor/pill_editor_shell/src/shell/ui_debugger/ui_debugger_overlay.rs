//! The editor UI debugger's picker and layout overlay.
//!
//! # Responsibilities
//!
//! - [`draw_ui_debugger_blocker`]: while picking, the full-window surface that
//!   swallows the editor's input and turns a click into a pin (plus an open
//!   request for Ctrl+click and a cancel for Esc).
//! - [`paint_ui_debugger_overlay`]: what is drawn over the UI - the element
//!   under the pointer while picking, and the pinned element with its frame
//!   margins, its item spacing and the outlines of its parent containers.
//! - [`find_element_at`] and [`build_overlay_rects`]: the pick search and the
//!   overlay's geometry, pure so the tests check them without an egui pass.
//!
//! # Design
//!
//! egui hit-tests a pass against the widgets the pass before it registered, so
//! the blocker draws on every picking pass: the pass that starts picking
//! registers the surface the next pass's click hits. The pick reads
//! [`EditorUiDebugger::elements`], the elements of the last pass that
//! finished - the pass whose widgets the click hit.
//!
//! Both functions run at the end of the pass, after every other surface, so
//! the blocker stands above pop-ups and the overlay paints above the blocker.
//! The overlay paints through a layer painter of its own and is not clipped by
//! the panels it crosses.
//!
//! The globs below are absolute paths, so a patch crate resolves them too.

// External crates
use egui::{Pos2, Rect, Stroke, StrokeKind, Vec2};

// Current crate
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
use pill_editor_shell::shell::*;

// =============================================================================
// Types
// =============================================================================

/// What one rectangle of the layout overlay marks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayBand {
    /// The pinned element's own rectangle.
    Pinned,
    /// A parent container's outline.
    Parent,
    /// The selected parent container's outline.
    SelectedParent,
    /// A frame's outer margin, as a band around the frame.
    OuterMargin,
    /// A frame's inner margin, as a band inside the frame.
    InnerMargin,
    /// The layout's item spacing, as a band beside the selected rectangle.
    Spacing,
}

/// One rectangle the layout overlay paints.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverlayRect {
    /// The rectangle to fill or outline.
    pub rect: Rect,
    /// What the rectangle marks.
    pub band: OverlayBand,
}

// =============================================================================
// Pick search
// =============================================================================

/// The innermost recorded element of window `view` whose rectangle contains
/// `point`.
///
/// The innermost element is the smallest one: a label cell inside its row, the
/// row inside its section, the section inside its tab. `view` is the window
/// the pointer is in: `0` is the main window and `index + 1` is a pop-out.
#[must_use]
pub fn find_element_at(
    elements: &[RecordedElement],
    point: Pos2,
    view: u64,
) -> Option<RecordedElement> {
    elements
        .iter()
        .filter(|recorded| recorded.view == view && recorded.rect.contains(point))
        .min_by(|left, right| left.rect.area().total_cmp(&right.rect.area()))
        .cloned()
}

/// The element or container of window `view` a pick at `point` pins: the
/// innermost recorded element, or, when the pass recorded no element there,
/// the innermost container the click is in.
///
/// A panel, a tab or an extension's window whose controls the shell did not
/// record still pins the container around them, so a click is never a no-op.
#[must_use]
pub fn find_pick_at(
    elements: &[RecordedElement],
    containers: &[RecordedElement],
    point: Pos2,
    view: u64,
) -> Option<RecordedElement> {
    find_element_at(elements, point, view).or_else(|| find_element_at(containers, point, view))
}

// =============================================================================
// Overlay geometry
// =============================================================================

/// The rectangles the layout overlay draws for a pinned element.
///
/// `selected` is the tab's entry: `0` is the element itself and `index + 1` is
/// `pinned.parents[index]`. The selected entry's margins and the element's
/// item spacing are the bands; every parent gets an outline.
#[must_use]
pub fn build_overlay_rects(
    pinned: &RecordedElement,
    selected: usize,
    item_spacing: Vec2,
) -> Vec<OverlayRect> {
    let mut drawn = Vec::new();
    for (index, parent) in pinned.parents.iter().enumerate().rev() {
        let highlighted = selected == index + 1;
        let band = if highlighted {
            OverlayBand::SelectedParent
        } else {
            OverlayBand::Parent
        };
        drawn.push(OverlayRect {
            rect: parent.rect,
            band,
        });
        if highlighted {
            let content = shrink_rect(parent.rect, parent.inner_margin);
            drawn.extend(collect_surround_strips(
                parent.rect,
                content,
                OverlayBand::InnerMargin,
            ));
            drawn.extend(collect_surround_strips(
                grow_rect(parent.rect, parent.outer_margin),
                parent.rect,
                OverlayBand::OuterMargin,
            ));
        }
    }
    drawn.push(OverlayRect {
        rect: pinned.rect,
        band: OverlayBand::Pinned,
    });
    if selected == 0 {
        drawn.push(OverlayRect {
            rect: build_spacing_band(pinned.rect, item_spacing),
            band: OverlayBand::Spacing,
        });
    }
    drawn
}

/// `rect` without its margin: the content area a frame's inner margin leaves.
pub fn shrink_rect(rect: Rect, margin: egui::Margin) -> Rect {
    Rect::from_min_max(
        egui::pos2(
            rect.min.x + margin.left as f32,
            rect.min.y + margin.top as f32,
        ),
        egui::pos2(
            rect.max.x - margin.right as f32,
            rect.max.y - margin.bottom as f32,
        ),
    )
}

/// `rect` grown by its margin: the area a frame's outer margin covers.
pub fn grow_rect(rect: Rect, margin: egui::Margin) -> Rect {
    Rect::from_min_max(
        egui::pos2(
            rect.min.x - margin.left as f32,
            rect.min.y - margin.top as f32,
        ),
        egui::pos2(
            rect.max.x + margin.right as f32,
            rect.max.y + margin.bottom as f32,
        ),
    )
}

/// The four strips between `bounds` and `hole`, in paint order: top, bottom,
/// left, right. A strip with no thickness is left out.
pub fn collect_surround_strips(bounds: Rect, hole: Rect, band: OverlayBand) -> Vec<OverlayRect> {
    let mut strips = Vec::new();
    let mut push = |rect: Rect| {
        if rect.width() > 0.0 && rect.height() > 0.0 {
            strips.push(OverlayRect { rect, band });
        }
    };
    push(Rect::from_min_max(
        bounds.min,
        egui::pos2(bounds.max.x, hole.min.y),
    ));
    push(Rect::from_min_max(
        egui::pos2(bounds.min.x, hole.max.y),
        bounds.max,
    ));
    push(Rect::from_min_max(
        egui::pos2(bounds.min.x, hole.min.y),
        egui::pos2(hole.min.x, hole.max.y),
    ));
    push(Rect::from_min_max(
        egui::pos2(hole.max.x, hole.min.y),
        egui::pos2(bounds.max.x, hole.max.y),
    ));
    strips
}

/// The strip one `item_spacing` wide beside `rect`: the gap the layout leaves
/// between two items.
pub fn build_spacing_band(rect: Rect, item_spacing: Vec2) -> Rect {
    Rect::from_min_max(
        egui::pos2(rect.max.x, rect.min.y),
        egui::pos2(rect.max.x + item_spacing.x.max(0.0), rect.max.y),
    )
}

// =============================================================================
// Drawing
// =============================================================================

/// Draws the picker's input blocker while picking and turns a click into a pin.
///
/// While picking, the whole window is one click-sensing surface above every
/// other: its rectangle joins `overlay_regions`, so the executable routes each
/// press to the shell and the scene refuses a pick. A left click pins the
/// innermost recorded element under the pointer and leaves picking; Ctrl+click
/// pins it and asks the executable to open its source line. Esc leaves picking.
#[pill_hot_fn]
pub fn draw_ui_debugger_blocker(
    ui: &mut egui::Ui,
    debugger: &mut EditorUiDebugger,
    requests: &mut ShellRequests,
    overlay_regions: &mut Vec<ShellRect>,
    view: u64,
) {
    if !debugger.picking {
        return;
    }
    let window = ui.ctx().content_rect();
    overlay_regions.push(shell_rect(window));
    let response = egui::Area::new(egui::Id::new("pill_editor_shell.ui_debugger_blocker"))
        .order(egui::Order::Foreground)
        .fixed_pos(window.min)
        .show(ui.ctx(), |ui| {
            ui.allocate_exact_size(window.size(), egui::Sense::click())
                .1
        })
        .inner;
    if ui.input(|input| input.key_pressed(egui::Key::Escape)) {
        debugger.cancel_pick();
        log_ui_debugger_state(debugger);
        return;
    }
    if !response.clicked() {
        return;
    }
    let Some(pointer) = response.interact_pointer_pos() else {
        return;
    };
    let Some(pinned) = find_pick_at(&debugger.elements, &debugger.containers, pointer, view) else {
        return;
    };
    let wants_open = ui.input(|input| input.modifiers.command || input.modifiers.ctrl);
    let style_snapshot = UiStyleSnapshot::capture(ui.style().as_ref());
    let source = pinned.source.clone();
    pill_editor_shell::shell::log_ui_debugger_pin(&pinned);
    debugger.pin(pinned, style_snapshot);
    log_ui_debugger_state(debugger);
    if wants_open {
        queue_open_location(&source, requests);
    }
}

/// Paints the layout overlay: the element under the pointer while picking and
/// the pinned element with its margins, spacing and parent outlines.
///
/// The overlay is drawn in a tooltip-layer painter of its own, so it sits
/// above every surface and no panel clips it.
#[pill_hot_fn]
pub fn paint_ui_debugger_overlay(ui: &egui::Ui, debugger: &EditorUiDebugger, view: u64) {
    if !debugger.enabled {
        return;
    }
    let painter = ui.ctx().layer_painter(egui::LayerId::new(
        egui::Order::Tooltip,
        egui::Id::new("pill_editor_shell.ui_debugger_overlay"),
    ));
    if debugger.picking {
        let pointer = ui.input(|input| input.pointer.hover_pos());
        if let Some(hovered) = pointer
            .and_then(|point| find_pick_at(&debugger.elements, &debugger.containers, point, view))
        {
            painter.rect_stroke(
                hovered.rect,
                0.0,
                Stroke::new(2.0, style::accent_hot()),
                StrokeKind::Outside,
            );
        }
        let window = ui.ctx().content_rect();
        let ui_debugger_metrics = style::editor_tokens().ui_debugger;
        painter.text(
            window.min + egui::Vec2::from(ui_debugger_metrics.hint_offset),
            egui::Align2::LEFT_TOP,
            "click to pin · Ctrl+click to open the line · Esc to cancel",
            egui::FontId::proportional(ui_debugger_metrics.hint_text_size),
            style::text(),
        );
    }
    let Some(pinned) = debugger.pinned.as_ref() else {
        return;
    };
    if pinned.view != view {
        return;
    }
    let item_spacing = ui.style().spacing.item_spacing;
    for band in build_overlay_rects(pinned, debugger.selected, item_spacing) {
        paint_band(&painter, band);
    }
}

/// Turns egui's hover callstack overlay on while picking, in a build that
/// carries the callstack feature on a native target.
///
/// The overlay is egui's own: a pin that resolved to no helper line shows the
/// call stack egui captured for the widget under the pointer. The flag is
/// written only while it differs from the wanted value, and the wanted value
/// is false outside picking, so a pass that is not picking clears it once and
/// then costs one style read.
pub fn sync_ui_debugger_hover_callstack(ctx: &egui::Context, picking: bool) {
    let wanted = CALLSTACK_AVAILABLE && !cfg!(target_arch = "wasm32") && picking;
    if ctx.global_style().debug.debug_on_hover == wanted {
        return;
    }
    ctx.all_styles_mut(|style| style.debug.debug_on_hover = wanted);
}

/// Paints one overlay rectangle: a translucent fill for a margin or spacing
/// band, an outline for a rectangle.
pub fn paint_band(painter: &egui::Painter, band: OverlayRect) {
    let (colour, fill) = match band.band {
        OverlayBand::Pinned => (style::accent(), false),
        OverlayBand::Parent => (style::text_muted(), false),
        OverlayBand::SelectedParent => (style::accent_hot(), false),
        OverlayBand::OuterMargin => (style::success().gamma_multiply(0.5), true),
        OverlayBand::InnerMargin => (style::warning().gamma_multiply(0.5), true),
        OverlayBand::Spacing => (style::danger().gamma_multiply(0.5), true),
    };
    if fill {
        painter.rect_filled(band.rect, 0.0, colour);
    } else {
        let width = if band.band == OverlayBand::Pinned {
            2.0
        } else {
            1.0
        };
        painter.rect_stroke(
            band.rect,
            0.0,
            Stroke::new(width, colour),
            StrokeKind::Inside,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_container(
        role: ElementRole,
        name: &str,
        rect: Rect,
        inner_margin: egui::Margin,
        outer_margin: egui::Margin,
    ) -> RecordedContainer {
        let mut built = RecordedContainer::new(role, name.to_string(), None, None);
        built.rect = rect;
        built.inner_margin = inner_margin;
        built.outer_margin = outer_margin;
        built
    }

    fn build_element(rect: Rect, parents: Vec<RecordedContainer>) -> RecordedElement {
        RecordedElement {
            rect,
            role: ElementRole::Row,
            label: Some("Strength".to_string()),
            source: SourceLocation {
                file: "shell/common/rows.rs".to_string(),
                line: 165,
            },
            drawn_by: None,
            parents,
            view: 0,
        }
    }

    // A wide row and the label cell within that row.
    fn build_elements() -> Vec<RecordedElement> {
        vec![
            build_element(
                Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(200.0, 24.0)),
                Vec::new(),
            ),
            build_element(
                Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(60.0, 24.0)),
                Vec::new(),
            ),
        ]
    }

    #[test]
    fn the_pick_chooses_the_innermost_element_under_the_pointer() {
        let elements = build_elements();
        let picked =
            find_element_at(&elements, egui::pos2(20.0, 20.0), 0).expect("the pointer is on both");
        assert_eq!(
            picked.rect.width(),
            60.0,
            "the label cell is the smaller element"
        );
        let beside =
            find_element_at(&elements, egui::pos2(150.0, 20.0), 0).expect("the row is under it");
        assert_eq!(beside.rect.width(), 200.0);
        assert!(find_element_at(&elements, egui::pos2(500.0, 500.0), 0).is_none());
        assert!(
            find_element_at(&elements, egui::pos2(20.0, 20.0), 1).is_none(),
            "another window's elements are never picked"
        );
    }

    #[test]
    fn an_element_covers_a_pick_where_one_is_recorded() {
        let elements = build_elements();
        let containers = vec![build_element(
            Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(400.0, 300.0)),
            Vec::new(),
        )];
        let pinned = find_pick_at(&elements, &containers, egui::pos2(20.0, 20.0), 0)
            .expect("an element covers the point");
        assert_eq!(
            pinned.rect.width(),
            60.0,
            "the element wins where one covers the point"
        );
    }

    #[test]
    fn a_pick_no_element_covers_falls_back_to_the_container() {
        let elements = build_elements();
        let containers = vec![build_element(
            Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(400.0, 300.0)),
            Vec::new(),
        )];
        let pinned = find_pick_at(&elements, &containers, egui::pos2(300.0, 200.0), 0)
            .expect("the container covers the point no element covers");
        assert_eq!(pinned.rect.width(), 400.0);
        assert!(
            find_pick_at(&elements, &containers, egui::pos2(500.0, 500.0), 0).is_none(),
            "a point outside every rectangle pins nothing"
        );
    }

    #[test]
    fn a_pinned_element_with_no_parents_draws_its_rect_and_a_spacing_band() {
        let elements = build_elements();
        let row_rect = elements[0].rect;
        let drawn = build_overlay_rects(&elements[0], 0, egui::vec2(8.0, 4.0));
        assert_eq!(drawn.len(), 2);
        assert_eq!(
            (drawn[0].band, drawn[0].rect),
            (OverlayBand::Pinned, row_rect)
        );
        assert_eq!(drawn[1].band, OverlayBand::Spacing);
        assert_eq!(
            drawn[1].rect.width(),
            8.0,
            "the band is one item spacing wide"
        );
    }

    #[test]
    fn selecting_a_frame_parent_draws_its_margin_bands() {
        let frame_rect = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(200.0, 100.0));
        let containers = vec![build_container(
            ElementRole::Frame,
            "inspector section",
            frame_rect,
            egui::Margin::symmetric(4, 2),
            egui::Margin::same(3),
        )];
        let recorded = build_element(
            Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(50.0, 20.0)),
            containers,
        );
        let drawn = build_overlay_rects(&recorded, 1, Vec2::ZERO);
        assert!(
            drawn
                .iter()
                .any(|band| band.band == OverlayBand::SelectedParent && band.rect == frame_rect),
            "the selected parent is outlined"
        );
        let inner_strips: Vec<Rect> = drawn
            .iter()
            .filter(|band| band.band == OverlayBand::InnerMargin)
            .map(|band| band.rect)
            .collect();
        assert_eq!(inner_strips.len(), 4, "four strips around the frame inside");
        assert!(
            inner_strips
                .iter()
                .all(|strip| frame_rect.contains_rect(*strip)),
            "the inner margin band sits inside the frame"
        );
        let outer_strips: Vec<Rect> = drawn
            .iter()
            .filter(|band| band.band == OverlayBand::OuterMargin)
            .map(|band| band.rect)
            .collect();
        assert_eq!(
            outer_strips.len(),
            4,
            "four strips around the frame outside"
        );
        assert!(
            outer_strips
                .iter()
                .all(|strip| !frame_rect.contains_rect(*strip)),
            "the outer margin band sits outside the frame"
        );
        assert!(
            !drawn.iter().any(|band| band.band == OverlayBand::Spacing),
            "the spacing band belongs to the element, not the parent"
        );
    }

    #[test]
    fn every_parent_container_gets_an_outline() {
        let containers = vec![
            build_container(
                ElementRole::Section,
                "Transform",
                Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(300.0, 150.0)),
                egui::Margin::ZERO,
                egui::Margin::ZERO,
            ),
            build_container(
                ElementRole::PanelBody,
                "Inspector",
                Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(320.0, 400.0)),
                egui::Margin::ZERO,
                egui::Margin::ZERO,
            ),
        ];
        let recorded = build_element(
            Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(50.0, 20.0)),
            containers,
        );
        let drawn: Vec<OverlayBand> = build_overlay_rects(&recorded, 0, Vec2::ZERO)
            .into_iter()
            .filter(|band| matches!(band.band, OverlayBand::Parent | OverlayBand::SelectedParent))
            .map(|band| band.band)
            .collect();
        assert_eq!(drawn, vec![OverlayBand::Parent, OverlayBand::Parent]);
    }
}
