//! The shell tests' shared egui pass helpers.
//!
//! # Responsibilities
//!
//! - [`run_pass`] and [`run_pass_with`]: one egui pass over no input or over a
//!   fixed screen with events, clearing the texture deltas epaint would drop.
//! - [`collect_painted_text_rects`] and [`collect_painted_texts`]: the text
//!   shapes a pass painted and their rectangles.
//! - [`collect_painted_fills`]: the rectangles a pass filled, with each fill.
//! - [`collect_painted_stroke_rects`]: the rectangles a pass outlined, with
//!   the width of each outline.
//! - [`draw_inspector_in_tab`]: the Inspector panel drawn in a fixed-size panel.
//! - [`key_press`] and [`click_at`]: the synthetic key and pointer events.
//! - [`browser_fixture`]: the asset listing the Assets panel tests draw.
//!
//! # Design
//!
//! Every function carries `#[cfg(test)]`: the hot-patch scanner names every
//! module-level function it finds, and the library build does not contain
//! these, so an ungated one would leave the inventory naming a missing
//! function. The shell declares this module `#[cfg(test)]` as well.

// Current crate
// Unused in this build, but kept on purpose: the shell's patch-opening rule
// names both globs, and a generated patch replays this file's opening.
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
#[allow(unused_imports)]
use pill_editor_shell::shell::*;

/// Runs one egui pass for its side effects and discards the output.
///
/// A test has no GPU, so it never applies the texture updates the pass
/// produces. epaint panics in a debug build when a `TexturesDelta` with
/// unapplied updates is dropped, so the helper clears them first, which is
/// what epaint asks of a caller that ignores the updates.
///
/// The `#[cfg(test)]` gate keeps this helper out of the hot-patch function
/// inventory. Without it the inventory would hold the address of a function
/// the library build does not contain, and the library would not compile.
#[cfg(test)]
pub fn run_pass(context: &egui::Context, draw_ui: &mut dyn FnMut(&mut egui::Ui)) {
    let mut frame_output = context.run_ui(egui::RawInput::default(), draw_ui);
    frame_output.textures_delta.clear();
}

/// Runs one egui pass over a fixed 1280x720 screen with the given events.
///
/// The drag tests need presses, moves and releases, and [`run_pass`] sends no
/// events at all.
#[cfg(test)]
pub fn run_pass_with(
    context: &egui::Context,
    events: Vec<egui::Event>,
    draw_ui: &mut dyn FnMut(&mut egui::Ui),
) {
    let raw_input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1280.0, 720.0),
        )),
        events,
        ..Default::default()
    };
    let mut frame_output = context.run_ui(raw_input, draw_ui);
    frame_output.textures_delta.clear();
}

/// The bounding rectangles of the text shapes a pass painted, at every
/// nesting depth. A test reads from these where a control's text landed.
#[cfg(test)]
pub fn collect_painted_text_rects(shapes: &[egui::epaint::ClippedShape]) -> Vec<egui::Rect> {
    fn collect_nested(
        nested_shapes: &[egui::epaint::Shape],
        collected_rects: &mut Vec<egui::Rect>,
    ) {
        for shape in nested_shapes {
            match shape {
                egui::Shape::Text(text) => {
                    collected_rects.push(text.visual_bounding_rect());
                }
                egui::Shape::Vec(children) => collect_nested(children, collected_rects),
                _ => {}
            }
        }
    }
    let mut painted_text_rects = Vec::new();
    for clipped in shapes {
        collect_nested(
            std::slice::from_ref(&clipped.shape),
            &mut painted_text_rects,
        );
    }
    painted_text_rects
}

/// The text a pass painted, with each text's bounding rectangle, at every
/// nesting depth. A test reads from these what the tab wrote and where.
#[cfg(test)]
pub fn collect_painted_texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<(String, egui::Rect)> {
    fn collect_nested(
        nested_shapes: &[egui::epaint::Shape],
        collected_texts: &mut Vec<(String, egui::Rect)>,
    ) {
        for shape in nested_shapes {
            match shape {
                egui::Shape::Text(text) => {
                    collected_texts
                        .push((text.galley.text().to_string(), text.visual_bounding_rect()));
                }
                egui::Shape::Vec(children) => collect_nested(children, collected_texts),
                _ => {}
            }
        }
    }
    let mut painted_texts = Vec::new();
    for clipped in shapes {
        collect_nested(std::slice::from_ref(&clipped.shape), &mut painted_texts);
    }
    painted_texts
}

/// The rectangles a pass filled, with the fill colour of each, at every
/// nesting depth. A test reads from these where a stripe or a selection fill
/// landed.
#[cfg(test)]
pub fn collect_painted_fills(
    shapes: &[egui::epaint::ClippedShape],
) -> Vec<(egui::Rect, egui::Color32)> {
    fn collect_nested(
        nested_shapes: &[egui::Shape],
        collected_fills: &mut Vec<(egui::Rect, egui::Color32)>,
    ) {
        for shape in nested_shapes {
            match shape {
                egui::Shape::Rect(rect) if rect.fill.a() > 0 => {
                    collected_fills.push((rect.rect, rect.fill));
                }
                egui::Shape::Vec(children) => collect_nested(children, collected_fills),
                _ => {}
            }
        }
    }
    let mut painted_fills = Vec::new();
    for clipped in shapes {
        collect_nested(std::slice::from_ref(&clipped.shape), &mut painted_fills);
    }
    painted_fills
}

/// The rectangles a pass outlined, with the width of each outline, at every
/// nesting depth. A test reads from these where a reveal flashed its outline.
#[cfg(test)]
pub fn collect_painted_stroke_rects(
    shapes: &[egui::epaint::ClippedShape],
) -> Vec<(egui::Rect, f32)> {
    fn collect_nested(
        nested_shapes: &[egui::epaint::Shape],
        collected_strokes: &mut Vec<(egui::Rect, f32)>,
    ) {
        for shape in nested_shapes {
            match shape {
                egui::Shape::Rect(rect) if rect.stroke.width > 0.0 => {
                    collected_strokes.push((rect.rect, rect.stroke.width));
                }
                egui::Shape::Vec(children) => collect_nested(children, collected_strokes),
                _ => {}
            }
        }
    }
    let mut painted_strokes = Vec::new();
    for clipped in shapes {
        collect_nested(std::slice::from_ref(&clipped.shape), &mut painted_strokes);
    }
    painted_strokes
}

/// Draws the Inspector tab in a fixed-size tab the way the dock draws it - a
/// vertical-only scroll area inside a panel - twice, and returns the painted
/// texts with their rectangles and the tab's rectangle.
#[cfg(test)]
pub fn draw_inspector_in_tab(
    egui_context: &egui::Context,
    snapshot: &EditorSnapshot,
    selection: &EditorSelection,
) -> (Vec<(String, egui::Rect)>, egui::Rect) {
    let mut pending = PendingEditorCommands::default();
    let mut regions = Vec::new();
    let mut inspector_session = InspectorSession::default();
    let mut tab_rect = egui::Rect::NOTHING;
    let mut painted_texts = Vec::new();
    for _ in 0..2 {
        let mut frame_output = egui_context.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.allocate_ui(egui::vec2(320.0, 600.0), |ui| {
                    tab_rect = ui.max_rect();
                    egui::ScrollArea::new([false, true]).show(ui, |ui| {
                        egui::Frame::new()
                            .inner_margin(egui::Margin::same(4))
                            .show(ui, |ui| {
                                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                                inspector_panel(
                                    ui,
                                    snapshot,
                                    selection,
                                    &mut pending,
                                    &mut regions,
                                    &mut inspector_session,
                                    &mut PlacementHost {
                                        commands: &[],
                                        states:
                                            &pill_editor_core::placements::CommandStates::default(),
                                        draws: &pill_editor_core::placements::CommandDraws::default(
                                        ),
                                        invocations: &mut Vec::new(),
                                    },
                                );
                            });
                    });
                });
            });
        });
        frame_output.textures_delta.clear();
        painted_texts = collect_painted_texts(&frame_output.shapes);
    }
    (painted_texts, tab_rect)
}

/// One press of `key`, with no modifier held. A test sends this in place of
/// the editor's input bridge, which also fills in the physical key of every
/// key event; here `physical_key` stays unset.
///
/// Gated like [`run_pass`], so the hot-patch inventory never names it.
#[cfg(test)]
pub fn key_press(key: egui::Key) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

/// A pointer click at `pos`: the press and the release the tests send.
#[cfg(test)]
pub fn click_at(pos: egui::Pos2) -> Vec<egui::Event> {
    vec![
        egui::Event::PointerMoved(pos),
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::default(),
        },
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::default(),
        },
    ]
}

/// The assets the tree and the grid tests draw: a folder, a folder inside it,
/// a mesh and a shader source file.
///
/// Gated like [`run_pass`], so the hot-patch inventory never names it.
#[cfg(test)]
pub fn browser_fixture() -> Vec<AssetListing> {
    vec![
        AssetListing {
            root: String::new(),
            path: "models".to_string(),
            read_only: false,
            kind: AssetKind::Folder,
            standalone: false,
            has_meta: false,
            guid: None,
        },
        AssetListing {
            root: String::new(),
            path: "models/nested".to_string(),
            read_only: false,
            kind: AssetKind::Folder,
            standalone: false,
            has_meta: false,
            guid: None,
        },
        AssetListing {
            root: String::new(),
            path: "models/cube.obj".to_string(),
            read_only: false,
            kind: AssetKind::parse("pill_rendering::Mesh"),
            standalone: false,
            has_meta: true,
            guid: None,
        },
        AssetListing {
            root: String::new(),
            path: "shaders/code.wgsl".to_string(),
            read_only: false,
            kind: AssetKind::parse("file"),
            standalone: false,
            has_meta: false,
            guid: None,
        },
    ]
}
