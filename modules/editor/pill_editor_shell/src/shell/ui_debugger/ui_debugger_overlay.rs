//! The editor UI debugger's picker and layout overlay.
//!
//! # Responsibilities
//!
//! - [`draw_ui_debugger_blocker`]: while picking, the full-window surface that
//!   blocks the editor's input and turns a click into a pin (Ctrl+click also
//!   asks to open the source line, and Esc cancels).
//! - [`paint_ui_debugger_overlay`]: what is drawn over the UI - the element
//!   under the pointer while picking, and the pinned element with its item
//!   spacing, the outlines of its parent containers and the selected parent's
//!   frame margins.
//! - [`find_element_at`] and [`build_overlay_rects`]: the pick search and the
//!   overlay's geometry, pure so the tests check them without an egui pass.
//!
//! # Design
//!
//! egui hit-tests a pass against the widgets the pass before it registered, so
//! the blocker draws on every picking pass. The pass that turns picking on
//! registers the surface the next pass's click hits. The pick reads
//! [`EditorUiDebugger::elements`], the elements recorded by the last pass that
//! finished, which is the pass whose widgets the click hit.
//!
//! [`draw_ui_debugger_blocker`] and [`paint_ui_debugger_overlay`] run at the
//! end of the pass, after every other surface, so the blocker stands above
//! pop-ups and the overlay paints above the blocker. The overlay paints
//! through a layer painter of its own and is not clipped by the panels it
//! crosses.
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
    /// The layout's item spacing, as a band beside the pinned element's
    /// rectangle.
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

/// Returns the innermost recorded element in window `view_index` whose
/// rectangle contains `point`.
///
/// The innermost element is the smallest one: a label cell inside its row, the
/// row inside its section, the section inside its tab. `view_index` names the
/// window the pointer is in: `0` is the main window, and a pop-out's index
/// plus one.
#[must_use]
pub fn find_element_at(
    recorded_elements: &[RecordedElement],
    point: Pos2,
    view_index: u64,
) -> Option<RecordedElement> {
    recorded_elements
        .iter()
        .filter(|recorded| recorded.view_index == view_index && recorded.rect.contains(point))
        .min_by(|left, right| left.rect.area().total_cmp(&right.rect.area()))
        .cloned()
}

/// Returns the element or container a pick in window `view_index` at `point`
/// pins.
///
/// This is the innermost recorded element. When the pass recorded no element
/// there, it is the innermost container the click is in. A panel, a tab or an
/// extension's window whose controls the shell did not record still pins the
/// container around them, so a click is never a no-op.
#[must_use]
pub fn find_pick_at(
    recorded_elements: &[RecordedElement],
    recorded_containers: &[RecordedElement],
    point: Pos2,
    view_index: u64,
) -> Option<RecordedElement> {
    find_element_at(recorded_elements, point, view_index)
        .or_else(|| find_element_at(recorded_containers, point, view_index))
}

// =============================================================================
// Overlay geometry
// =============================================================================

/// Returns the rectangles the layout overlay draws for a pinned element.
///
/// `selected_entry_index` is the entry the tab selected: `0` is the element
/// itself, and `index + 1` is `pinned_element.parents[index]`. Every parent
/// gets an outline. The selected parent also gets its inner and outer margin
/// bands, and the element gets a band for the layout's item spacing.
#[must_use]
pub fn build_overlay_rects(
    pinned_element: &RecordedElement,
    selected_entry_index: usize,
    item_spacing: Vec2,
) -> Vec<OverlayRect> {
    let mut overlay_rects = Vec::new();
    for (index, parent) in pinned_element.parents.iter().enumerate().rev() {
        let highlighted = selected_entry_index == index + 1;
        let band = if highlighted {
            OverlayBand::SelectedParent
        } else {
            OverlayBand::Parent
        };
        overlay_rects.push(OverlayRect {
            rect: parent.rect,
            band,
        });
        if highlighted {
            let content_rect = shrink_rect(parent.rect, parent.inner_margin);
            overlay_rects.extend(collect_surround_strips(
                parent.rect,
                content_rect,
                OverlayBand::InnerMargin,
            ));
            overlay_rects.extend(collect_surround_strips(
                grow_rect(parent.rect, parent.outer_margin),
                parent.rect,
                OverlayBand::OuterMargin,
            ));
        }
    }
    overlay_rects.push(OverlayRect {
        rect: pinned_element.rect,
        band: OverlayBand::Pinned,
    });
    if selected_entry_index == 0 {
        overlay_rects.push(OverlayRect {
            rect: build_spacing_band(pinned_element.rect, item_spacing),
            band: OverlayBand::Spacing,
        });
    }
    overlay_rects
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
    let mut push_strip = |rect: Rect| {
        if rect.width() > 0.0 && rect.height() > 0.0 {
            strips.push(OverlayRect { rect, band });
        }
    };
    push_strip(Rect::from_min_max(
        bounds.min,
        egui::pos2(bounds.max.x, hole.min.y),
    ));
    push_strip(Rect::from_min_max(
        egui::pos2(bounds.min.x, hole.max.y),
        bounds.max,
    ));
    push_strip(Rect::from_min_max(
        egui::pos2(bounds.min.x, hole.min.y),
        egui::pos2(hole.min.x, hole.max.y),
    ));
    push_strip(Rect::from_min_max(
        egui::pos2(hole.max.x, hole.min.y),
        egui::pos2(bounds.max.x, hole.max.y),
    ));
    strips
}

/// The strip `item_spacing.x` wide beside `rect`: the gap the layout leaves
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
/// other. Its rectangle joins `overlay_regions`, so the executable routes each
/// press to the shell and the scene refuses a pick. A left click pins the
/// innermost recorded element or container under the pointer and leaves
/// picking. Ctrl+click also asks the executable to open the source line. Esc
/// leaves picking.
#[pill_hot_fn]
pub fn draw_ui_debugger_blocker(
    ui: &mut egui::Ui,
    editor_ui_debugger: &mut EditorUiDebugger,
    shell_requests: &mut ShellRequests,
    overlay_regions: &mut Vec<ShellRect>,
    view_index: u64,
) {
    if !editor_ui_debugger.picking {
        return;
    }
    let window_content_rect = ui.ctx().content_rect();
    overlay_regions.push(to_shell_rect(window_content_rect));
    let blocker_response = egui::Area::new(egui::Id::new("pill_editor_shell.ui_debugger_blocker"))
        .order(egui::Order::Foreground)
        .fixed_pos(window_content_rect.min)
        .show(ui.ctx(), |ui| {
            ui.allocate_exact_size(window_content_rect.size(), egui::Sense::click())
                .1
        })
        .inner;
    if ui.input(|input| input.key_pressed(egui::Key::Escape)) {
        editor_ui_debugger.cancel_pick();
        log_ui_debugger_state(editor_ui_debugger);
        return;
    }
    if !blocker_response.clicked() {
        return;
    }
    let Some(pointer) = blocker_response.interact_pointer_pos() else {
        return;
    };
    let Some(pinned_element) = find_pick_at(
        &editor_ui_debugger.elements,
        &editor_ui_debugger.containers,
        pointer,
        view_index,
    ) else {
        return;
    };
    let should_open_source_location =
        ui.input(|input| input.modifiers.command || input.modifiers.ctrl);
    let style_snapshot = UiStyleSnapshot::capture(ui.style().as_ref());
    let source_location = pinned_element.source.clone();
    pill_editor_shell::shell::log_ui_debugger_pin(&pinned_element);
    editor_ui_debugger.pin(pinned_element, style_snapshot);
    log_ui_debugger_state(editor_ui_debugger);
    if should_open_source_location {
        queue_open_location(&source_location, shell_requests);
    }
}

/// Paints the layout overlay. While picking it outlines the element under the
/// pointer. For a pinned element it draws the pinned rectangle, an outline for
/// every parent container with the selected parent's margin bands, and the
/// item spacing band.
///
/// The overlay is drawn in a tooltip-layer painter of its own, so it sits
/// above every surface and no panel clips it.
#[pill_hot_fn]
pub fn paint_ui_debugger_overlay(
    ui: &egui::Ui,
    editor_ui_debugger: &EditorUiDebugger,
    view_index: u64,
) {
    if !editor_ui_debugger.enabled {
        return;
    }
    let painter = ui.ctx().layer_painter(egui::LayerId::new(
        egui::Order::Tooltip,
        egui::Id::new("pill_editor_shell.ui_debugger_overlay"),
    ));
    if editor_ui_debugger.picking {
        let pointer = ui.input(|input| input.pointer.hover_pos());
        if let Some(hovered_element) = pointer.and_then(|point| {
            find_pick_at(
                &editor_ui_debugger.elements,
                &editor_ui_debugger.containers,
                point,
                view_index,
            )
        }) {
            painter.rect_stroke(
                hovered_element.rect,
                0.0,
                Stroke::new(2.0, style::accent_hot()),
                StrokeKind::Outside,
            );
        }
        let window_content_rect = ui.ctx().content_rect();
        let ui_debugger_metrics = style::editor_tokens().ui_debugger;
        painter.text(
            window_content_rect.min + egui::Vec2::from(ui_debugger_metrics.hint_offset),
            egui::Align2::LEFT_TOP,
            "click to pin · Ctrl+click to open the line · Esc to cancel",
            egui::FontId::proportional(ui_debugger_metrics.hint_text_size),
            style::text(),
        );
    }
    let Some(pinned_element) = editor_ui_debugger.pinned_element.as_ref() else {
        return;
    };
    if pinned_element.view_index != view_index {
        return;
    }
    let item_spacing = ui.style().spacing.item_spacing;
    for overlay_rect in build_overlay_rects(
        pinned_element,
        editor_ui_debugger.selected_entry_index,
        item_spacing,
    ) {
        paint_overlay_rect(&painter, overlay_rect);
    }
}

/// Turns egui's hover callstack overlay on while picking, in a build that
/// carries the callstack feature on a native target.
///
/// The overlay is egui's own: a pin that resolved to no helper line shows the
/// call stack egui captured for the widget under the pointer. The flag is
/// written only when it differs from the wanted value. Outside picking the
/// wanted value is false, so a pass that is not picking clears the flag once
/// and then only reads the style.
pub fn sync_ui_debugger_hover_callstack(egui_context: &egui::Context, picking: bool) {
    let should_show_hover_callstack =
        CALLSTACK_AVAILABLE && !cfg!(target_arch = "wasm32") && picking;
    if egui_context.global_style().debug.debug_on_hover == should_show_hover_callstack {
        return;
    }
    egui_context.all_styles_mut(|style| style.debug.debug_on_hover = should_show_hover_callstack);
}

/// Paints one overlay rectangle with a translucent fill for a margin or
/// spacing band, or an outline for the pinned element or a parent container.
pub fn paint_overlay_rect(painter: &egui::Painter, overlay_rect: OverlayRect) {
    let (colour, is_filled) = match overlay_rect.band {
        OverlayBand::Pinned => (style::accent(), false),
        OverlayBand::Parent => (style::text_muted(), false),
        OverlayBand::SelectedParent => (style::accent_hot(), false),
        OverlayBand::OuterMargin => (style::success().gamma_multiply(0.5), true),
        OverlayBand::InnerMargin => (style::warning().gamma_multiply(0.5), true),
        OverlayBand::Spacing => (style::danger().gamma_multiply(0.5), true),
    };
    if is_filled {
        painter.rect_filled(overlay_rect.rect, 0.0, colour);
    } else {
        let stroke_width_points = if overlay_rect.band == OverlayBand::Pinned {
            2.0
        } else {
            1.0
        };
        painter.rect_stroke(
            overlay_rect.rect,
            0.0,
            Stroke::new(stroke_width_points, colour),
            StrokeKind::Inside,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_container(
        role: ElementRole,
        container_name: &str,
        rect: Rect,
        inner_margin: egui::Margin,
        outer_margin: egui::Margin,
    ) -> RecordedContainer {
        let mut recorded_container =
            RecordedContainer::new(role, container_name.to_string(), None, None);
        recorded_container.rect = rect;
        recorded_container.inner_margin = inner_margin;
        recorded_container.outer_margin = outer_margin;
        recorded_container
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
            view_index: 0,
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
        let recorded_elements = build_elements();
        let picked_element = find_element_at(&recorded_elements, egui::pos2(20.0, 20.0), 0)
            .expect("the pointer is on both");
        assert_eq!(
            picked_element.rect.width(),
            60.0,
            "the label cell is the smaller element"
        );
        let element_beside_label_cell =
            find_element_at(&recorded_elements, egui::pos2(150.0, 20.0), 0)
                .expect("the row is under it");
        assert_eq!(element_beside_label_cell.rect.width(), 200.0);
        assert!(find_element_at(&recorded_elements, egui::pos2(500.0, 500.0), 0).is_none());
        assert!(
            find_element_at(&recorded_elements, egui::pos2(20.0, 20.0), 1).is_none(),
            "another window's elements are never picked"
        );
    }

    #[test]
    fn an_element_covers_a_pick_where_one_is_recorded() {
        let recorded_elements = build_elements();
        let recorded_containers = vec![build_element(
            Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(400.0, 300.0)),
            Vec::new(),
        )];
        let pinned_element = find_pick_at(
            &recorded_elements,
            &recorded_containers,
            egui::pos2(20.0, 20.0),
            0,
        )
        .expect("an element covers the point");
        assert_eq!(
            pinned_element.rect.width(),
            60.0,
            "the element wins where one covers the point"
        );
    }

    #[test]
    fn a_pick_no_element_covers_falls_back_to_the_container() {
        let recorded_elements = build_elements();
        let recorded_containers = vec![build_element(
            Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(400.0, 300.0)),
            Vec::new(),
        )];
        let pinned_element = find_pick_at(
            &recorded_elements,
            &recorded_containers,
            egui::pos2(300.0, 200.0),
            0,
        )
        .expect("the container covers the point no element covers");
        assert_eq!(pinned_element.rect.width(), 400.0);
        assert!(
            find_pick_at(
                &recorded_elements,
                &recorded_containers,
                egui::pos2(500.0, 500.0),
                0
            )
            .is_none(),
            "a point outside every rectangle pins nothing"
        );
    }

    #[test]
    fn a_pinned_element_with_no_parents_draws_its_rect_and_a_spacing_band() {
        let recorded_elements = build_elements();
        let row_rect = recorded_elements[0].rect;
        let overlay_rects = build_overlay_rects(&recorded_elements[0], 0, egui::vec2(8.0, 4.0));
        assert_eq!(overlay_rects.len(), 2);
        assert_eq!(
            (overlay_rects[0].band, overlay_rects[0].rect),
            (OverlayBand::Pinned, row_rect)
        );
        assert_eq!(overlay_rects[1].band, OverlayBand::Spacing);
        assert_eq!(
            overlay_rects[1].rect.width(),
            8.0,
            "the band is one item spacing wide"
        );
    }

    #[test]
    fn selecting_a_frame_parent_draws_its_margin_bands() {
        let frame_rect = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(200.0, 100.0));
        let recorded_containers = vec![build_container(
            ElementRole::Frame,
            "inspector section",
            frame_rect,
            egui::Margin::symmetric(4, 2),
            egui::Margin::same(3),
        )];
        let recorded_element = build_element(
            Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(50.0, 20.0)),
            recorded_containers,
        );
        let overlay_rects = build_overlay_rects(&recorded_element, 1, Vec2::ZERO);
        assert!(
            overlay_rects.iter().any(|overlay_rect| overlay_rect.band
                == OverlayBand::SelectedParent
                && overlay_rect.rect == frame_rect),
            "the selected parent is outlined"
        );
        let inner_strips: Vec<Rect> = overlay_rects
            .iter()
            .filter(|overlay_rect| overlay_rect.band == OverlayBand::InnerMargin)
            .map(|overlay_rect| overlay_rect.rect)
            .collect();
        assert_eq!(inner_strips.len(), 4, "four strips around the frame inside");
        assert!(
            inner_strips
                .iter()
                .all(|strip| frame_rect.contains_rect(*strip)),
            "the inner margin band sits inside the frame"
        );
        let outer_strips: Vec<Rect> = overlay_rects
            .iter()
            .filter(|overlay_rect| overlay_rect.band == OverlayBand::OuterMargin)
            .map(|overlay_rect| overlay_rect.rect)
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
            !overlay_rects
                .iter()
                .any(|overlay_rect| overlay_rect.band == OverlayBand::Spacing),
            "the spacing band belongs to the element, not the parent"
        );
    }

    #[test]
    fn every_parent_container_gets_an_outline() {
        let recorded_containers = vec![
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
        let recorded_element = build_element(
            Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(50.0, 20.0)),
            recorded_containers,
        );
        let overlay_bands: Vec<OverlayBand> = build_overlay_rects(&recorded_element, 0, Vec2::ZERO)
            .into_iter()
            .filter(|overlay_rect| {
                matches!(
                    overlay_rect.band,
                    OverlayBand::Parent | OverlayBand::SelectedParent
                )
            })
            .map(|overlay_rect| overlay_rect.band)
            .collect();
        assert_eq!(
            overlay_bands,
            vec![OverlayBand::Parent, OverlayBand::Parent]
        );
    }
}
