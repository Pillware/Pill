//! The shell's unit tests.
//!
//! # Responsibilities
//!
//! - The tab bodies and the panel logic behind them: the asset browser's
//!   tree, path bar and grid, the tile icons, the addable component list, the
//!   shared selection's moves and the Inspector's rows and settings.
//! - The shared chrome: the popup's dismissal rule, the left-aligned row, the
//!   logged row placements and the floating toolbox's rows.
//! - The commands a module places: the data button, the module's own draw
//!   function, the menu rows and the commands each place offers.
//! - The caption strip's geometry: the window buttons, the drag zones, the
//!   resize bands and the play band.
//! - The prompts: the generic modal prompt's keys and busy state, and the
//!   quit prompt's answers built on it.
//!
//! # Design
//!
//! The shell declares this module as `#[cfg(test)] pub mod tests`, so the
//! module the host loads does not contain it, and `use super::*;` reaches
//! every shell item. A test that sends pointer events or key presses uses
//! [`run_pass_with`]; a test that only draws a body uses [`run_pass`].

// External crates
use pill_engine::Engine;

// Current crate
use super::*;

// =============================================================================
// Free functions
// =============================================================================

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
fn run_pass(context: &egui::Context, draw_ui: &mut dyn FnMut(&mut egui::Ui)) {
    let mut frame_output = context.run_ui(egui::RawInput::default(), draw_ui);
    frame_output.textures_delta.clear();
}

/// Runs one egui pass over a fixed 1280x720 screen with the given events.
///
/// The drag tests need presses, moves and releases, and [`run_pass`] sends no
/// events at all.
#[cfg(test)]
fn run_pass_with(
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
fn collect_painted_text_rects(shapes: &[egui::epaint::ClippedShape]) -> Vec<egui::Rect> {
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
fn collect_painted_texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<(String, egui::Rect)> {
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

/// Draws the Inspector tab in a fixed-size tab the way the dock draws it - a
/// vertical-only scroll area inside a panel - twice, and returns the painted
/// texts with their rectangles and the tab's rectangle.
#[cfg(test)]
fn draw_inspector_in_tab(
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
                                inspector_tab(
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

/// The assets the tree and the grid tests draw: a folder, a folder inside it,
/// a mesh and a shader source file.
///
/// A macro rather than a function because the patch scanner lists every
/// module-level function, and the inventory it writes is compiled into the
/// library as well as the tests. A plain function here would need the
/// `#[cfg(test)]` gate [`run_pass`] carries, so that its address is never
/// registered; a macro is not scanned at all.
macro_rules! browser_fixture {
    () => {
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
    };
}

// =============================================================================
// Tests
// =============================================================================

/// The artifact declares exactly one system, the shell pass. A second
/// declaration would run two egui passes per frame.
#[test]
fn the_shell_declares_one_system() {
    let mut engine = Engine::new();
    pill_engine::declarations::register_all_systems(&mut engine);
    let system_names: Vec<String> = engine
        .system_snapshots()
        .into_iter()
        .map(|snapshot| snapshot.name)
        .collect();
    assert_eq!(system_names, ["editor_shell"], "{system_names:?}");
}

/// A row's hover text is the tooltip its type declared, and the whole key when
/// the type declared none.
#[test]
fn a_settings_row_shows_the_tooltip_its_type_declared() {
    let decorators = [
        AssetFieldDecorator {
            key: "ambient_sinks".to_owned(),
            decorator: FieldDecorator::Tooltip("Voices for sounds in this scene.".to_owned()),
        },
        AssetFieldDecorator {
            key: "ear_separation".to_owned(),
            decorator: FieldDecorator::Range {
                min: 0.1,
                max: 10.0,
            },
        },
    ];

    assert_eq!(
        inspector_settings::settings_row_tooltip(&decorators, "ambient_sinks"),
        "Voices for sounds in this scene."
    );
    assert_eq!(
        inspector_settings::settings_row_tooltip(&decorators, "gain"),
        "gain",
        "an undeclared row keeps its key as the hover text"
    );
}

/// A row reports the range its type declared, and a row with no range reports
/// none.
#[test]
fn a_settings_row_reports_the_range_its_type_declared() {
    let decorators = [AssetFieldDecorator {
        key: "ear_separation".to_owned(),
        decorator: FieldDecorator::Range {
            min: 0.1,
            max: 10.0,
        },
    }];

    assert_eq!(
        inspector_settings::settings_row_range(&decorators, "ear_separation"),
        Some((0.1, 10.0))
    );
    assert_eq!(
        inspector_settings::settings_row_range(&decorators, "gain"),
        None,
        "a row without a range keeps its drag value"
    );
}

#[test]
fn entity_rows_list_the_worlds_entities() {
    let mut engine = Engine::new();
    engine
        .world_mut()
        .create_entity()
        .build()
        .expect("entity builds");
    let second_entity = engine
        .world_mut()
        .create_entity()
        .build()
        .expect("entity builds");
    let snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0, &[], Vec::new());
    let rows = entity_rows(&snapshot);
    assert_eq!(rows.len(), 2);
    let display_id = format!("{}v{}", second_entity.id(), second_entity.generation());
    assert!(
        rows.iter()
            .any(|(entity, label)| *entity == second_entity && label.contains(&display_id)),
        "the second entity's row carries its display id: {rows:?}"
    );
}

#[test]
fn the_systems_rows_name_the_worlds_systems() {
    let mut engine = Engine::new();
    engine.register_system("tick", || {});
    engine.register_system("render", || {});
    let snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0, &[], Vec::new());
    let rows: Vec<String> = snapshot
        .systems
        .iter()
        .map(systems::system_row_label)
        .collect();
    assert!(rows.iter().any(|row| row.contains("tick")), "{rows:?}");
    assert!(rows.iter().any(|row| row.contains("render")), "{rows:?}");
}

/// The Systems tab draws a system's state as a two-segment toggle: the
/// segment of the current state is filled, clicking the other segment queues
/// the recorded toggle for the picked state, and clicking the current segment
/// queues nothing.
#[test]
fn the_systems_toggle_queues_the_picked_state() {
    let mut engine = Engine::new();
    engine.register_system("tick", || {});
    let snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0, &[], Vec::new());
    let system = snapshot
        .systems
        .first()
        .cloned()
        .expect("the registered system is listed");
    assert!(system.enabled, "a registered system starts enabled");

    let egui_context = egui::Context::default();
    style::apply(&egui_context);
    let mut debugger = EditorUiDebugger::default();
    debugger.set_enabled(true);
    let mut pending = PendingEditorCommands::default();
    begin_pass(&debugger);
    run_pass_with(&egui_context, Vec::new(), &mut |ui| {
        egui::CentralPanel::default().show(ui, |ui| {
            systems_tab(ui, &snapshot, &mut pending);
        });
    });
    end_pass(&mut debugger);

    let toggle = debugger
        .elements
        .iter()
        .find(|recorded_element| recorded_element.role == ElementRole::ToggleButton)
        .expect("the systems row records its toggle");
    assert_eq!(
        toggle.label.as_deref(),
        Some(systems::system_state_label(system.enabled)),
        "the toggle records the label of the state it shows"
    );
    assert_eq!(
        toggle.drawn_by.map(|origin| origin.name),
        Some("add_toggle_button")
    );

    let off_position = egui::pos2(
        toggle.rect.left() + toggle.rect.width() * 0.25,
        toggle.rect.center().y,
    );
    run_pass_with(&egui_context, click_at(off_position), &mut |ui| {
        egui::CentralPanel::default().show(ui, |ui| {
            systems_tab(ui, &snapshot, &mut pending);
        });
    });
    assert_eq!(pending.batches.len(), 1, "the click queues one batch");
    assert_eq!(
        pending.batches[0].commands.as_slice(),
        &[EditorCommand::SetSystemEnabled {
            index: system.index,
            enabled: false,
        }]
    );
    assert_eq!(
        pending.batches[0].label,
        format!("system {} off", system.index)
    );

    let on_position = egui::pos2(
        toggle.rect.left() + toggle.rect.width() * 0.75,
        toggle.rect.center().y,
    );
    run_pass_with(&egui_context, click_at(on_position), &mut |ui| {
        egui::CentralPanel::default().show(ui, |ui| {
            systems_tab(ui, &snapshot, &mut pending);
        });
    });
    assert_eq!(
        pending.batches.len(),
        1,
        "clicking the segment that is already current queues nothing"
    );
}

/// The tree, the path bar and the grid agree on which folder is open.
///
/// Opening a folder expands its parent folders, but not the folder's own row,
/// because the folder's children are listed in the grid. The caret toggles a
/// row open and closed, and the path bar gets one segment for each folder from
/// the root down to the open folder.
#[test]
fn the_browser_opens_a_folder_and_the_tree_follows() {
    let assets = browser_fixture!();
    let mut browser = ProjectBrowser::default();
    assert!(browser.open("models/nested"));
    assert!(
        browser.is_expanded("models"),
        "the open folder's ancestor must be expanded, or its row is unreachable"
    );
    assert!(
        !browser.is_expanded("models/nested"),
        "opening a folder lists its children in the grid; it does not expand its row"
    );
    assert!(browser.toggle_expanded("models/nested"));
    assert!(browser.is_expanded("models/nested"));
    assert!(!browser.toggle_expanded("models/nested"));
    assert!(!browser.is_expanded("models/nested"));
    // The path bar draws one segment for each folder from the root down, and
    // each segment holds the full path up to that folder.
    let segments: Vec<String> = browser::breadcrumb(&browser.folder)
        .into_iter()
        .map(|(path, _label)| path)
        .collect();
    assert_eq!(
        segments,
        vec![
            String::new(),
            "models".to_string(),
            "models/nested".to_string()
        ],
        "every segment of the open folder must appear in the path bar"
    );
    assert_eq!(
        browser::children(&assets, "models")
            .iter()
            .map(|row| row.path.as_str())
            .collect::<Vec<_>>(),
        vec!["models/nested", "models/cube.obj"],
        "the grid lists the open folder's own children, folders first"
    );
}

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

/// Drawing every tab body is a smoke test: it checks that nothing panics, that
/// no tab queues a command, and that the only overlay region the pass claims
/// is the scene's frame counter. The name states the queuing check, not what
/// the tabs draw.
#[test]
fn drawing_every_tab_body_queues_nothing() {
    let mut engine = Engine::new();
    engine
        .world_mut()
        .create_entity()
        .build()
        .expect("entity builds");
    engine.register_system("tick", || {});
    let snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0, &[], Vec::new());
    let mut selection = EditorSelection::default();
    let mut dialog: Option<AssetDialog> = None;
    let mut pending = PendingEditorCommands::default();
    let mut draft: Option<preferences::PreferencesDraft> = None;
    let mut browser = ProjectBrowser::default();
    let mut drag_out: Option<String> = None;
    let context = egui::Context::default();
    style::apply(&context);
    let mut regions = Vec::new();
    let mut inspector_session = InspectorSession::default();
    let mut previews = pill_editor_core::session::PreviewStates::default();
    run_pass(&context, &mut |ui| {
        egui::CentralPanel::default().show(ui, |ui| {
            entities_tab(
                ui,
                &snapshot,
                &mut selection,
                &mut pending,
                &mut regions,
                &mut inspector_session,
                &mut PlacementHost {
                    commands: &[],
                    states: &pill_editor_core::placements::CommandStates::default(),
                    draws: &pill_editor_core::placements::CommandDraws::default(),
                    invocations: &mut Vec::new(),
                },
            );
            systems_tab(ui, &snapshot, &mut pending);
            inspector_tab(
                ui,
                &snapshot,
                &selection,
                &mut pending,
                &mut regions,
                &mut inspector_session,
                &mut PlacementHost {
                    commands: &[],
                    states: &pill_editor_core::placements::CommandStates::default(),
                    draws: &pill_editor_core::placements::CommandDraws::default(),
                    invocations: &mut Vec::new(),
                },
            );
            {
                let mut writes = AssetTileWrites {
                    selection: &mut selection,
                    dialog: &mut dialog,
                    pending: &mut pending,
                    overlay_regions: &mut regions,
                    drag_out: &mut drag_out,
                    previews: &mut previews,
                    unsaved_paths: &[],
                    placements: &mut PlacementHost {
                        commands: &[],
                        states: &pill_editor_core::placements::CommandStates::default(),
                        draws: &pill_editor_core::placements::CommandDraws::default(),
                        invocations: &mut Vec::new(),
                    },
                };
                assets_tab(ui, &snapshot, &mut browser, &mut writes);
            }
            preferences_tab(ui, &snapshot, &mut draft, &mut pending);
            scene_overlay(ui, 120.0, &mut regions);
        });
    });
    assert_eq!(regions.len(), 1, "the frame counter is the UI's region");
    assert!(
        pending.batches.is_empty(),
        "drawing every tab body queues no command"
    );
}

/// The Game view's body is the hole the child window fills, and a captured
/// game shows a hint naming its release key. The hint takes no space from the
/// view and claims nothing on the pointer's path.
#[test]
fn the_game_tab_shows_the_capture_hint_without_claiming_the_pointer() {
    let egui_context = egui::Context::default();
    style::apply(&egui_context);
    let capture = ShellGameCapture {
        release_key: "f1".to_string(),
    };
    let mut plain_rect = None;
    let mut captured_rect = None;
    let mut painted_texts = Vec::new();
    for _ in 0..2 {
        let mut frame_output = egui_context.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                plain_rect = Some(draw_game_tab(ui, None));
                captured_rect = Some(draw_game_tab(ui, Some(&capture)));
            });
        });
        frame_output.textures_delta.clear();
        painted_texts = collect_painted_texts(&frame_output.shapes);
    }
    assert_eq!(
        plain_rect, captured_rect,
        "the hint takes no space from the game view"
    );
    assert!(
        painted_texts
            .iter()
            .any(|(text, _)| *text == format_game_capture_hint(&capture)),
        "the capture hint was not painted: {painted_texts:?}"
    );
}

/// The Add list the popup and the component menu share offers only components
/// that are registered as addable and that the entity does not carry yet.
#[test]
fn the_addable_list_omits_the_components_the_entity_carries() {
    let mut engine = Engine::new();
    engine
        .world_mut()
        .create_entity()
        .build()
        .expect("entity builds");
    let mut snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0, &[], Vec::new());
    snapshot.components = vec![
        pill_editor_core::editor_state::RegisteredComponent {
            type_name: "demo::Carried".to_string(),
            addable: true,
        },
        pill_editor_core::editor_state::RegisteredComponent {
            type_name: "demo::Missing".to_string(),
            addable: true,
        },
        pill_editor_core::editor_state::RegisteredComponent {
            type_name: "demo::NotAddable".to_string(),
            addable: false,
        },
    ];
    let detail = EntityDetail {
        entity: Entity::from_raw(1, 0),
        components: vec![ComponentView {
            type_name: "demo::Carried".to_string(),
            persistable: false,
            editable: true,
            fields: Vec::new(),
            values: Vec::new(),
            asset_labels: Vec::new(),
            entity_labels: Vec::new(),
        }],
    };
    assert_eq!(
        addable_components(&snapshot, &detail),
        vec!["demo::Missing"],
        "a carried component is not offered again, and neither is a non-addable one"
    );
}

#[test]
fn the_assets_panel_wraps_a_long_tile_caption_and_queues_nothing() {
    let engine = Engine::new();
    let mut snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0, &[], Vec::new());
    snapshot.assets = browser_fixture!();
    let mut browser = ProjectBrowser::default();
    assert!(browser.open("models"));
    let mut selection = EditorSelection::default();
    let mut dialog: Option<AssetDialog> = None;
    let mut pending = PendingEditorCommands::default();
    let mut drag_out: Option<String> = None;
    let context = egui::Context::default();
    style::apply(&context);
    let mut regions = Vec::new();
    let mut caption_row_count = 0usize;
    let mut caption_width = 0.0f32;
    run_pass(&context, &mut |ui| {
        egui::CentralPanel::default().show(ui, |ui| {
            assets_tree(
                ui,
                &snapshot,
                &mut browser,
                &mut selection,
                &mut dialog,
                &mut pending,
                &mut regions,
            );
            assets_path_bar(ui, &mut browser);
            assets_zoom_bar(ui, &snapshot.assets, &mut browser);
            {
                let mut previews = pill_editor_core::session::PreviewStates::default();
                let mut writes = AssetTileWrites {
                    selection: &mut selection,
                    dialog: &mut dialog,
                    pending: &mut pending,
                    overlay_regions: &mut regions,
                    drag_out: &mut drag_out,
                    previews: &mut previews,
                    unsaved_paths: &[],
                    placements: &mut PlacementHost {
                        commands: &[],
                        states: &pill_editor_core::placements::CommandStates::default(),
                        draws: &pill_editor_core::placements::CommandDraws::default(),
                        invocations: &mut Vec::new(),
                    },
                };
                assets_grid(ui, &snapshot, &mut browser, &mut writes);
            }
            let font = egui::TextStyle::Small.resolve(ui.style());
            let job = tile_name_job(
                "a_name_that_is_much_too_long_for_a_tile.png",
                &font,
                egui::Color32::WHITE,
                40.0,
            );
            let galley = ui.painter().layout_job(job);
            caption_row_count = galley.rows.len();
            caption_width = galley.size().x;
        });
    });
    assert_eq!(
        caption_row_count, 2,
        "a long name wraps to the two caption rows"
    );
    assert!(
        caption_width <= 41.0,
        "the caption stays inside the tile: {caption_width}"
    );
    assert!(pending.batches.is_empty(), "drawing queues no commands");
    assert_eq!(regions.len(), 0, "the tiles draw no overlay regions");
    assert_eq!(
        browser::children(&snapshot.assets, "models")
            .iter()
            .map(|row| row.path.as_str())
            .collect::<Vec<_>>(),
        vec!["models/nested", "models/cube.obj"],
        "the grid lists the open folder's own children"
    );
}

#[test]
fn tiles_pick_an_icon_from_the_kind_and_the_extension() {
    let row = |path: &str, kind: &str| AssetListing {
        root: String::new(),
        path: path.to_string(),
        read_only: false,
        kind: AssetKind::parse(kind),
        standalone: false,
        has_meta: false,
        guid: None,
    };
    let icons_declared = editor_icons::IconRegistry::default();
    assert_eq!(
        asset_icon(&row("models", "folder"), &icons_declared),
        icons::Icon::Folder
    );
    assert_eq!(
        asset_icon(
            &row("models/cube.obj", "pill_rendering::Mesh"),
            &icons_declared
        ),
        icons::Icon::Cube
    );
    assert_eq!(
        asset_icon(
            &row("textures/skin.png", "pill_rendering::Texture"),
            &icons_declared
        ),
        icons::Icon::Image
    );
    assert_eq!(
        asset_icon(
            &row("textures/stone.material", "pill_rendering::Material"),
            &icons_declared
        ),
        icons::Icon::Sphere
    );
    assert_eq!(
        asset_icon(&row("shaders/code.wgsl", "file"), &icons_declared),
        icons::Icon::Code
    );
    assert_eq!(
        asset_icon(&row("config.ini", "file"), &icons_declared),
        icons::Icon::File
    );
}

#[test]
fn a_declared_asset_type_draws_its_declared_icon() {
    let mut icons_declared = editor_icons::IconRegistry::default();
    icons_declared.declare("demo::Sound", icons::Icon::Play);
    // The tile, the Inspector's asset rows and the reference fields all ask
    // this one rule.
    assert_eq!(
        asset_type_icon(&icons_declared, "demo::Sound"),
        icons::Icon::Play
    );
    let row = AssetListing {
        root: String::new(),
        path: "audio/hum.wav".to_string(),
        read_only: false,
        kind: AssetKind::parse("demo::Sound"),
        standalone: false,
        has_meta: false,
        guid: None,
    };
    assert_eq!(asset_icon(&row, &icons_declared), icons::Icon::Play);
    // An undeclared type takes the icon its last name segment names.
    assert_eq!(
        asset_type_icon(&icons_declared, "pill_rendering::Material"),
        icons::Icon::Sphere
    );
}

#[test]
fn an_asset_type_names_its_row_icon() {
    let icons_declared = editor_icons::IconRegistry::default();
    assert_eq!(
        asset_type_icon(&icons_declared, "pill_rendering::Mesh"),
        icons::Icon::Cube
    );
    assert_eq!(
        asset_type_icon(&icons_declared, "pill_rendering::Material"),
        icons::Icon::Sphere
    );
    assert_eq!(
        asset_type_icon(&icons_declared, "pill_rendering::Texture"),
        icons::Icon::Image
    );
    assert_eq!(
        asset_type_icon(&icons_declared, "pill_rendering::Shader"),
        icons::Icon::Code
    );
    // A type with no shape of its own falls back to the plain file icon.
    assert_eq!(
        asset_type_icon(&icons_declared, "demo::Sound"),
        icons::Icon::File
    );
    assert_eq!(asset_type_icon(&icons_declared, ""), icons::Icon::File);
}

#[test]
fn an_entity_row_draws_one_icon_per_component() {
    /// A row over a list of stored component type names.
    fn entry_with_component_types(component_types: &[&str]) -> EntityListEntry {
        EntityListEntry {
            entity: Entity::from_raw(1, 0),
            display: "1v0".to_string(),
            component_count: component_types.len(),
            archetype_label: component_types.join(", "),
            component_types: component_types
                .iter()
                .map(|name| (*name).to_string())
                .collect(),
        }
    }
    let mut snapshot = EditorSnapshot::default();
    snapshot.icons.declare("demo::Mystery", icons::Icon::Sun);
    // A declared component draws the icon its type declared, an undeclared one
    // the icon its name suggests, and both keep the components' own order.
    assert_eq!(
        entity_row_icons(
            &snapshot,
            &entry_with_component_types(&[
                "demo::Mystery",
                "pill_rendering::MeshRendererComponent",
                "pill_rendering::CameraComponent",
            ])
        ),
        vec![
            icons::Icon::Sun,
            icons::Icon::Cube,
            icons::Icon::MonitorPlay
        ]
    );
    assert!(entity_row_icons(&snapshot, &entry_with_component_types(&[])).is_empty());
}

/// An Entities row is one selectable element: its selection fill spans the
/// row, and the component icons sit inside it at the row's right edge, at the
/// same x whatever the label's length.
#[test]
fn an_entity_rows_icons_sit_inside_its_selectable_row_at_the_right_edge() {
    const TAB_WIDTH: f32 = 260.0;
    /// Every rectangle a pass filled with `fill`, at every nesting depth.
    fn collect_painted_fills(
        shapes: &[egui::epaint::ClippedShape],
        fill: egui::Color32,
    ) -> Vec<egui::Rect> {
        fn collect_nested(
            nested: &[egui::Shape],
            fill: egui::Color32,
            found: &mut Vec<egui::Rect>,
        ) {
            for shape in nested {
                match shape {
                    egui::Shape::Rect(rect) if rect.fill == fill => found.push(rect.rect),
                    egui::Shape::Vec(children) => collect_nested(children, fill, found),
                    _ => {}
                }
            }
        }
        let mut fills = Vec::new();
        for clipped in shapes {
            collect_nested(std::slice::from_ref(&clipped.shape), fill, &mut fills);
        }
        fills
    }
    let component_types = vec![
        "demo::Mystery".to_string(),
        "pill_rendering::CameraComponent".to_string(),
    ];
    let mut snapshot = EditorSnapshot::default();
    snapshot.icons.declare("demo::Mystery", icons::Icon::Sun);
    snapshot
        .icons
        .declare("pill_rendering::CameraComponent", icons::Icon::MonitorPlay);
    let short_entity = Entity::from_raw(1, 0);
    let long_entity = Entity::from_raw(2, 0);
    snapshot.entities = vec![
        EntityListEntry {
            entity: short_entity,
            display: "1v0".to_string(),
            component_count: component_types.len(),
            archetype_label: component_types.join(", "),
            component_types: component_types.clone(),
        },
        EntityListEntry {
            entity: long_entity,
            display: "2v0_long_name".to_string(),
            component_count: component_types.len(),
            archetype_label: component_types.join(", "),
            component_types,
        },
    ];
    let mut selection = EditorSelection::default();
    selection.set_entities(vec![short_entity, long_entity]);
    let egui_context = egui::Context::default();
    style::apply(&egui_context);
    let palette = style::palette();
    let mut pending = PendingEditorCommands::default();
    let mut regions = Vec::new();
    let mut session = InspectorSession::default();
    let mut tab_rect = egui::Rect::NOTHING;
    let mut painted_texts = Vec::new();
    let mut row_fills = Vec::new();
    for _ in 0..2 {
        let mut frame_output = egui_context.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.allocate_ui(egui::vec2(TAB_WIDTH, 200.0), |ui| {
                    tab_rect = ui.max_rect();
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                    entities_tab(
                        ui,
                        &snapshot,
                        &mut selection,
                        &mut pending,
                        &mut regions,
                        &mut session,
                        &mut PlacementHost {
                            commands: &[],
                            states: &pill_editor_core::placements::CommandStates::default(),
                            draws: &pill_editor_core::placements::CommandDraws::default(),
                            invocations: &mut Vec::new(),
                        },
                    );
                });
            });
        });
        frame_output.textures_delta.clear();
        painted_texts = collect_painted_texts(&frame_output.shapes);
        row_fills = collect_painted_fills(&frame_output.shapes, palette.selection);
    }
    row_fills.sort_by(|left, right| left.min.y.total_cmp(&right.min.y));
    assert_eq!(
        row_fills.len(),
        2,
        "each selected row paints one selection fill: {row_fills:?}"
    );
    assert!(
        pending.batches.is_empty(),
        "drawing the rows queues nothing"
    );
    let mut icon_right_edges = Vec::new();
    for (index, fill) in row_fills.iter().enumerate() {
        assert!(
            fill.width() >= tab_rect.width() - 16.0,
            "row {index}'s selection fill spans the tab: fill {fill:?} of tab {tab_rect:?}"
        );
        let row_texts: Vec<(String, egui::Rect)> = painted_texts
            .iter()
            .filter(|(_, rect)| rect.center().y >= fill.min.y && rect.center().y <= fill.max.y)
            .cloned()
            .collect();
        let icon_rects: Vec<egui::Rect> = [icons::Icon::Sun, icons::Icon::MonitorPlay]
            .iter()
            .map(|icon| {
                let (_, line_glyph) = icon.duotone();
                row_texts
                    .iter()
                    .find(|(text, _)| *text == line_glyph.to_string())
                    .map(|(_, rect)| *rect)
                    .unwrap_or_else(|| panic!("row {index} paints {icon:?}: {row_texts:?}"))
            })
            .collect();
        for icon_rect in &icon_rects {
            assert!(
                fill.contains_rect(*icon_rect),
                "row {index}'s icon {icon_rect:?} sits inside its selectable row {fill:?}"
            );
        }
        let right_edge = icon_rects
            .iter()
            .map(|rect| rect.max.x)
            .fold(f32::MIN, f32::max);
        icon_right_edges.push(right_edge);
    }
    assert!(
        (icon_right_edges[0] - icon_right_edges[1]).abs() <= 0.5,
        "the icon strip ends at one x whatever the label says: {icon_right_edges:?}"
    );
    let row_right_edge = row_fills[0].max.x;
    assert!(
        row_right_edge - icon_right_edges[0] <= 16.0,
        "the icon strip ends at the row's right edge: icons end at {}, row ends at {row_right_edge}",
        icon_right_edges[0]
    );
}

/// Dragging an asset tile from the grid onto its Inspector asset row queues
/// the reference edit, through egui's drag-and-drop payload.
#[test]
fn a_dropped_asset_tile_queues_the_reference_edit() {
    const MESH_TYPE: &str = "pill_rendering::Mesh";
    /// Draw the grid and the asset row, one frame.
    #[allow(clippy::too_many_arguments)]
    fn draw(
        context: &egui::Context,
        events: Vec<egui::Event>,
        snapshot: &EditorSnapshot,
        browser: &mut ProjectBrowser,
        selection: &mut EditorSelection,
        dialog: &mut Option<AssetDialog>,
        pending: &mut PendingEditorCommands,
        regions: &mut Vec<ShellRect>,
        drag_out: &mut Option<String>,
        inspector_session: &mut InspectorSession,
        view: &ComponentView,
        entity: Entity,
    ) {
        run_pass_with(context, events, &mut |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.allocate_ui(egui::vec2(640.0, 300.0), |ui| {
                    let mut previews = pill_editor_core::session::PreviewStates::default();
                    let mut writes = AssetTileWrites {
                        selection,
                        dialog,
                        pending,
                        overlay_regions: regions,
                        drag_out,
                        previews: &mut previews,
                        unsaved_paths: &[],
                        placements: &mut PlacementHost {
                            commands: &[],
                            states: &pill_editor_core::placements::CommandStates::default(),
                            draws: &pill_editor_core::placements::CommandDraws::default(),
                            invocations: &mut Vec::new(),
                        },
                    };
                    assets_grid(ui, snapshot, browser, &mut writes);
                });
                inspector_fields::inspector_asset_row(
                    ui,
                    inspector_fields::AssetRowInput {
                        entity,
                        icons_declared: &snapshot.icons,
                        component: view,
                        index: 0,
                        field: "mesh",
                        asset_type: Some(MESH_TYPE),
                        tooltip: None,
                        targets: std::slice::from_ref(&entity),
                        details: &[],
                        assets: &snapshot.assets,
                        engine_assets: &[],
                    },
                    pending,
                    inspector_session,
                    regions,
                );
            });
        });
    }

    let engine = Engine::new();
    let mut snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0, &[], Vec::new());
    snapshot.assets = vec![AssetListing {
        root: String::new(),
        path: "cube.obj".to_string(),
        read_only: false,
        kind: AssetKind::parse(MESH_TYPE),
        standalone: false,
        has_meta: true,
        guid: None,
    }];
    let entity = Entity::from_raw(1, 0);
    let view = ComponentView {
        type_name: "demo::MeshRenderer".to_string(),
        persistable: false,
        editable: true,
        fields: Vec::new(),
        values: vec![FieldValue::Asset {
            asset_type: Some(MESH_TYPE.to_string()),
            index: u32::MAX,
            generation: u32::MAX,
        }],
        asset_labels: vec![Some(AssetReferenceLabel::Unset)],
        entity_labels: vec![None],
    };
    let mut browser = ProjectBrowser::default();
    let mut selection = EditorSelection::default();
    let mut dialog: Option<AssetDialog> = None;
    let mut pending = PendingEditorCommands::default();
    let mut regions: Vec<ShellRect> = Vec::new();
    let mut drag_out: Option<String> = None;
    let mut inspector_session = InspectorSession::default();
    let context = egui::Context::default();
    style::apply(&context);

    // One idle pass lays both ends out and records their rectangles.
    draw(
        &context,
        Vec::new(),
        &snapshot,
        &mut browser,
        &mut selection,
        &mut dialog,
        &mut pending,
        &mut regions,
        &mut drag_out,
        &mut inspector_session,
        &view,
        entity,
    );
    let tile = browser
        .tile_rects
        .iter()
        .find(|(path, _)| path == "cube.obj")
        .map(|(_, corners)| {
            egui::Rect::from_min_max(
                egui::pos2(corners[0], corners[1]),
                egui::pos2(corners[2], corners[3]),
            )
        })
        .expect("the tile drew");
    let row_rect = inspector_session
        .asset_row_rects
        .iter()
        .next()
        .map(|(_, rect)| rect)
        .expect("the asset row drew");
    let drag_start = tile.center();
    let drag_end = row_rect.center();

    // Press on the tile, move onto the row, then release, one frame each: the
    // same three frames and event shapes the input bridge produces for a
    // scripted drag.
    let press = egui::Event::PointerButton {
        pos: drag_start,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::default(),
    };
    let release = egui::Event::PointerButton {
        pos: drag_end,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::default(),
    };
    for events in [
        vec![egui::Event::PointerMoved(drag_start), press],
        vec![egui::Event::PointerMoved(drag_end)],
        vec![release],
    ] {
        draw(
            &context,
            events,
            &snapshot,
            &mut browser,
            &mut selection,
            &mut dialog,
            &mut pending,
            &mut regions,
            &mut drag_out,
            &mut inspector_session,
            &view,
            entity,
        );
    }

    assert_eq!(
        pending.batches.len(),
        1,
        "the drop queued one recorded edit"
    );
    assert!(
        matches!(
            pending.batches[0].commands.as_slice(),
            [EditorCommand::SetFieldAsset { field, reference: Some(path), .. }]
                if field == "mesh" && path == "cube.obj"
        ),
        "the drop points the field at the tile's asset: {:?}",
        pending.batches[0].commands
    );
}

/// Dragging a list row reorders the list.
///
/// The drop rewrites the whole array in one recorded step, so undo takes back
/// the reorder and not the file. A release on a row's picker button must count
/// as a drop on the list instead of being taken by the picker.
#[test]
fn a_dragged_row_reorders_the_list() {
    const PASS_TYPE: &str = "pill_rendering::RenderPass";
    const ASSET_PATH: &str = "pipelines/main.pipeline";

    #[cfg(test)]
    fn draw(
        context: &egui::Context,
        events: Vec<egui::Event>,
        document: &serde_json::Value,
        references: &[AssetReferenceField],
        pending: &mut PendingEditorCommands,
        inspector_session: &mut InspectorSession,
        regions: &mut Vec<ShellRect>,
    ) {
        let icons_declared = editor_icons::IconRegistry::default();
        run_pass_with(context, events, &mut |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.allocate_ui(egui::vec2(420.0, 300.0), |ui| {
                    inspector_settings::reference_list_rows(
                        ui,
                        ASSET_PATH,
                        document,
                        references,
                        &mut SettingsWalk {
                            assets: &[],
                            engine_assets: &[],
                            icons_declared: &icons_declared,
                            pending,
                            session: inspector_session,
                            overlay_regions: regions,
                            decorators: &[],
                            read_only: false,
                        },
                    );
                });
            });
        });
    }

    let document = serde_json::json!({
        "passes": [{ "guid": "a" }, { "guid": "b" }, { "guid": "c" }]
    });
    let references: Vec<AssetReferenceField> = ["a", "b", "c"]
        .iter()
        .enumerate()
        .map(|(index, guid)| AssetReferenceField {
            key: format!("passes[{index}]"),
            target: PASS_TYPE.to_string(),
            guid: Some((*guid).to_string()),
            nested: true,
            label: None,
        })
        .collect();
    let mut pending = PendingEditorCommands::default();
    let mut inspector_session = InspectorSession::default();
    let mut regions: Vec<ShellRect> = Vec::new();
    let context = egui::Context::default();
    style::apply(&context);

    // One idle pass lays the rows out and records their rectangles.
    draw(
        &context,
        Vec::new(),
        &document,
        &references,
        &mut pending,
        &mut inspector_session,
        &mut regions,
    );
    let row_rects: Vec<egui::Rect> = (0..3)
        .map(|index| {
            let key = format!("{ASSET_PATH}:passes[{index}]");
            inspector_session
                .settings_row_rects
                .get(&key)
                .expect("the row drew")
        })
        .collect();

    // Press on the first row's picker, move to the bottom edge of the third
    // row, then release, one frame each: the three frames and event shapes of
    // a scripted drag.
    let drag_start = egui::pos2(row_rects[0].right() - 40.0, row_rects[0].center().y);
    let drag_end = egui::pos2(row_rects[2].right() - 40.0, row_rects[2].bottom() - 1.0);
    let press = egui::Event::PointerButton {
        pos: drag_start,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::default(),
    };
    let release = egui::Event::PointerButton {
        pos: drag_end,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::default(),
    };
    for events in [
        vec![egui::Event::PointerMoved(drag_start), press],
        vec![egui::Event::PointerMoved(drag_end)],
        vec![release],
    ] {
        draw(
            &context,
            events,
            &document,
            &references,
            &mut pending,
            &mut inspector_session,
            &mut regions,
        );
    }

    assert_eq!(
        pending.batches.len(),
        1,
        "the drop queued one recorded edit"
    );
    let EditorCommand::SetAssetSettings { path, settings } = &pending.batches[0].commands[0] else {
        panic!(
            "the drop writes the settings document: {:?}",
            pending.batches[0].commands
        );
    };
    assert_eq!(path, ASSET_PATH);
    let pass_order: Vec<&str> = settings["passes"]
        .as_array()
        .expect("the list stays an array")
        .iter()
        .map(|entry| entry["guid"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(
        pass_order,
        vec!["b", "c", "a"],
        "the first row moved to the end"
    );
}

/// A row's label column has a fixed width, and the label is laid out from the
/// column's left edge, so the control begins at the same x whatever the label
/// says. A centred label would move with its own length. The control keeps the
/// row's own gap from the column.
#[test]
fn a_row_left_aligns_its_label_and_keeps_the_gap() {
    let context = egui::Context::default();
    style::apply(&context);
    // The control's offset from the row's left edge, for one label.
    let measure = |label: &str| -> f32 {
        let mut offset = 0.0;
        run_pass(&context, &mut |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.allocate_ui(egui::vec2(520.0, 120.0), |ui| {
                    let row_left = ui.cursor().left();
                    row_in(ui, WIDE_ROW_LABEL_WIDTH, label, None, &mut |ui| {
                        let response = ui
                            .add_sized(egui::vec2(80.0, ROW_HEIGHT), egui::Button::new("control"));
                        offset = response.rect.left() - row_left;
                    });
                });
            });
        });
        offset
    };
    let short_label_offset = measure("a");
    let long_label_offset = measure("a label long enough to fill its column");
    assert_eq!(
        short_label_offset, long_label_offset,
        "the control sits at one x whatever the label says"
    );
    assert!(
        short_label_offset >= WIDE_ROW_LABEL_WIDTH + ROW_LABEL_GAP - 0.5,
        "the control starts past the label column and its gap, got {short_label_offset}"
    );
}

/// A click on an entity row moves the shared selection; a second click on the
/// selected row is not a change.
#[test]
fn a_row_click_moves_the_shared_selection() {
    let mut engine = Engine::new();
    let entity = engine
        .world_mut()
        .create_entity()
        .build()
        .expect("entity builds");
    let mut selection = EditorSelection::default();
    assert!(select_entity(&mut selection, entity));
    assert_eq!(selection.primary(), Some(entity));
    // A second click on the selected row is not a change.
    assert!(!select_entity(&mut selection, entity));
}

#[test]
fn an_asset_row_click_moves_the_asset_selection() {
    let mut selection = EditorSelection::default();
    assert!(select_asset(&mut selection, "textures/rock.png"));
    assert_eq!(selection.asset.as_deref(), Some("textures/rock.png"));
    // A second click on the selected row is not a change.
    assert!(!select_asset(&mut selection, "textures/rock.png"));
}

/// A click on an entity row drops the selected asset and a click on an asset
/// tile drops the selected entity; clicking the already-selected subject again
/// changes nothing.
#[test]
fn an_entity_row_click_and_an_asset_tile_click_clear_the_other_slot() {
    let mut engine = Engine::new();
    let entity = engine
        .world_mut()
        .create_entity()
        .build()
        .expect("entity builds");
    let mut selection = EditorSelection::default();
    assert!(select_asset(&mut selection, "textures/rock.png"));
    assert!(select_entity(&mut selection, entity));
    assert_eq!(selection.inspector_state(), InspectorState::Entity(entity));
    assert_eq!(selection.asset, None, "the entity click dropped the asset");

    assert!(select_asset(&mut selection, "textures/rock.png"));
    assert_eq!(
        selection.inspector_state(),
        InspectorState::Asset("textures/rock.png".to_string())
    );
    assert!(
        selection.entities().is_empty(),
        "the asset click dropped the entity"
    );
    assert!(!select_asset(&mut selection, "textures/rock.png"));

    // A stored selection naming both an entity and the same asset: clicking
    // the asset is a move because it drops the entity.
    selection.select_only(entity);
    selection.asset = Some("textures/rock.png".to_string());
    assert!(select_asset(&mut selection, "textures/rock.png"));
    assert!(selection.entities().is_empty());
}

/// Nothing selected paints `No selection` centred in the tab.
#[test]
fn the_inspector_paints_no_selection_centred_in_the_tab() {
    let snapshot = EditorSnapshot::default();
    let selection = EditorSelection::default();
    let egui_context = egui::Context::default();
    style::apply(&egui_context);
    let (painted_texts, tab_rect) = draw_inspector_in_tab(&egui_context, &snapshot, &selection);
    let (_, label_rect) = painted_texts
        .iter()
        .find(|(text, _)| text.as_str() == "No selection")
        .expect("the none state paints `No selection`");
    let label_center = label_rect.center();
    let tab_center = tab_rect.center();
    assert!(
        (label_center.x - tab_center.x).abs() <= 1.5
            && (label_center.y - tab_center.y).abs() <= 1.5,
        "the label's center {label_center:?} is not the tab's center {tab_center:?}"
    );
}

/// One entity and a snapshot that holds both its detail and an asset's detail,
/// so a test can select either subject over the same snapshot.
#[cfg(test)]
fn inspector_subject_fixture() -> (Entity, EditorSnapshot) {
    use pill_editor_core::editor_state::{
        AssetDetail, AssetKind, AssetListing, ComponentFieldView, ComponentView, EntityDetail,
    };
    let mut engine = Engine::new();
    let entity = engine
        .world_mut()
        .create_entity()
        .build()
        .expect("entity builds");
    let mut snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0, &[], Vec::new());
    snapshot.detail = Some(EntityDetail {
        entity,
        components: vec![ComponentView {
            asset_labels: Vec::new(),
            entity_labels: Vec::new(),
            type_name: "tests::Health".to_string(),
            persistable: false,
            editable: true,
            fields: vec![ComponentFieldView {
                name: "current".to_string(),
                decorators: Vec::new(),
            }],
            values: vec![FieldValue::F32(3.0)],
        }],
    });
    snapshot.asset_detail = Some(AssetDetail {
        row: AssetListing {
            root: String::new(),
            path: "textures/rock.png".to_string(),
            read_only: false,
            kind: AssetKind::Type("file".to_string()),
            standalone: false,
            has_meta: false,
            guid: None,
        },
        settings: Some(serde_json::json!({ "mips": 4 })),
        references: Vec::new(),
        decorators: Vec::new(),
    });
    (entity, snapshot)
}

/// The entity state paints the entity header and no asset section.
#[test]
fn the_inspector_paints_only_the_entity_subject() {
    let (entity, snapshot) = inspector_subject_fixture();
    let egui_context = egui::Context::default();
    style::apply(&egui_context);
    let mut selection = EditorSelection::default();
    selection.select_only(entity);
    let (painted_texts, tab_rect) = draw_inspector_in_tab(&egui_context, &snapshot, &selection);
    let entity_header = format!("entity {entity}");
    assert!(
        painted_texts
            .iter()
            .any(|(text, _)| text.as_str() == entity_header.as_str()),
        "the entity state paints the entity header: {painted_texts:?}"
    );
    assert!(
        !painted_texts
            .iter()
            .any(|(text, _)| text.starts_with("asset ")),
        "the entity state paints no asset section: {painted_texts:?}"
    );
    assert!(
        painted_texts
            .iter()
            .all(|(_, rect)| tab_rect.contains_rect(*rect)),
        "the entity state paints inside the tab"
    );
}

/// The asset state paints the asset section and no entity header.
#[test]
fn the_inspector_paints_only_the_asset_subject() {
    let (entity, snapshot) = inspector_subject_fixture();
    assert_eq!(
        snapshot.detail.as_ref().map(|detail| detail.entity),
        Some(entity),
        "the snapshot carries the entity detail beside the asset detail"
    );
    let egui_context = egui::Context::default();
    style::apply(&egui_context);
    let mut selection = EditorSelection::default();
    selection.select_asset("textures/rock.png".to_string());
    let (painted_texts, tab_rect) = draw_inspector_in_tab(&egui_context, &snapshot, &selection);
    assert!(
        painted_texts
            .iter()
            .any(|(text, _)| text.as_str() == "asset textures/rock.png"),
        "the asset state paints the asset section: {painted_texts:?}"
    );
    assert!(
        !painted_texts
            .iter()
            .any(|(text, _)| text.starts_with("entity ")),
        "the asset state paints no entity header: {painted_texts:?}"
    );
    assert!(
        painted_texts
            .iter()
            .all(|(_, rect)| tab_rect.contains_rect(*rect)),
        "the asset state paints inside the tab"
    );
}

/// An asset the snapshot does not list says so instead of leaving the tab
/// empty.
#[test]
fn the_inspector_says_when_the_asset_is_not_listed() {
    let (_, snapshot) = inspector_subject_fixture();
    let egui_context = egui::Context::default();
    style::apply(&egui_context);
    let mut selection = EditorSelection::default();
    selection.select_asset("textures/missing.png".to_string());
    let (painted_texts, _tab_rect) = draw_inspector_in_tab(&egui_context, &snapshot, &selection);
    assert!(
        painted_texts
            .iter()
            .any(|(text, _)| text.as_str() == "asset textures/missing.png is not listed"),
        "an asset the snapshot does not list says so: {painted_texts:?}"
    );
}

#[test]
fn the_inspector_lists_the_selections_components_and_fields() {
    use pill_editor_core::editor_state::ComponentView;
    use pill_editor_core::editor_state::{ComponentFieldView, EntityDetail};
    let mut engine = Engine::new();
    let entity = engine
        .world_mut()
        .create_entity()
        .build()
        .expect("entity builds");
    let detail = EntityDetail {
        entity,
        components: vec![
            ComponentView {
                asset_labels: Vec::new(),
                entity_labels: Vec::new(),
                type_name: "tests::Health".to_string(),
                persistable: false,
                editable: true,
                fields: vec![ComponentFieldView {
                    name: "current".to_string(),
                    decorators: Vec::new(),
                }],
                values: vec![FieldValue::F32(3.0)],
            },
            ComponentView {
                asset_labels: Vec::new(),
                entity_labels: Vec::new(),
                type_name: "tests::Marker".to_string(),
                persistable: false,
                editable: false,
                fields: Vec::new(),
                values: Vec::new(),
            },
        ],
    };
    let rows = component_rows(&detail);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].0, "tests::Health");
    assert_eq!(rows[0].1, vec![("current".to_string(), "3".to_string())]);
    // A component with no fields lists no field rows.
    assert_eq!(rows[1].0, "tests::Marker");
    assert!(rows[1].1.is_empty());

    // The tab draws each subject without panicking.
    let mut snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0, &[], Vec::new());
    snapshot.detail = Some(detail);
    snapshot.asset_detail = Some(pill_editor_core::editor_state::AssetDetail {
        row: pill_editor_core::editor_state::AssetListing {
            root: String::new(),
            path: "textures/rock.png".to_string(),
            read_only: false,
            kind: pill_editor_core::editor_state::AssetKind::Type("file".to_string()),
            standalone: false,
            has_meta: false,
            guid: None,
        },
        settings: Some(serde_json::json!({
            "texture_type": "Color",
            "mips": 4,
            "flip_v": false,
            "waves": [{ "amplitude": 1.0 }],
        })),
        references: Vec::new(),
        decorators: Vec::new(),
    });
    let mut selection = EditorSelection::default();
    let mut pending = PendingEditorCommands::default();
    let context = egui::Context::default();
    style::apply(&context);
    let mut regions = Vec::new();
    let mut inspector_session = InspectorSession::default();
    // One subject per pass: the entity state draws the components, then the
    // asset state draws the import settings.
    for draw_asset in [false, true] {
        if draw_asset {
            selection.select_asset("textures/rock.png".to_string());
        } else {
            selection.select_only(entity);
        }
        run_pass(&context, &mut |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                inspector_tab(
                    ui,
                    &snapshot,
                    &selection,
                    &mut pending,
                    &mut regions,
                    &mut inspector_session,
                    &mut PlacementHost {
                        commands: &[],
                        states: &pill_editor_core::placements::CommandStates::default(),
                        draws: &pill_editor_core::placements::CommandDraws::default(),
                        invocations: &mut Vec::new(),
                    },
                );
            });
        });
    }
    assert!(pending.batches.is_empty(), "drawing queues no edits");
}

/// An Inspector `[Range]` field draws the value slider, and a click on its
/// track queues the value under the pointer.
#[test]
fn the_inspector_range_slider_queues_the_value_under_the_pointer() {
    use pill_editor_core::editor_state::{ComponentFieldView, ComponentView, EntityDetail};
    let mut engine = Engine::new();
    let entity = engine
        .world_mut()
        .create_entity()
        .build()
        .expect("entity builds");
    let detail = EntityDetail {
        entity,
        components: vec![ComponentView {
            asset_labels: Vec::new(),
            entity_labels: Vec::new(),
            type_name: "tests::Health".to_string(),
            persistable: false,
            editable: true,
            fields: vec![ComponentFieldView {
                name: "current".to_string(),
                decorators: vec![pill_engine::component_registry::FieldDecorator::Range {
                    min: 0.0,
                    max: 10.0,
                }],
            }],
            values: vec![FieldValue::F32(0.0)],
        }],
    };
    let mut snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0, &[], Vec::new());
    snapshot.detail = Some(detail);
    let mut selection = EditorSelection::default();
    selection.select_only(entity);
    let mut pending = PendingEditorCommands::default();
    let egui_context = egui::Context::default();
    style::apply(&egui_context);
    let mut debugger = EditorUiDebugger::default();
    debugger.set_enabled(true);
    let mut regions = Vec::new();
    let mut inspector_session = InspectorSession::default();
    begin_pass(&debugger);
    run_pass_with(&egui_context, Vec::new(), &mut |ui| {
        egui::CentralPanel::default().show(ui, |ui| {
            inspector_tab(
                ui,
                &snapshot,
                &selection,
                &mut pending,
                &mut regions,
                &mut inspector_session,
                &mut PlacementHost {
                    commands: &[],
                    states: &pill_editor_core::placements::CommandStates::default(),
                    draws: &pill_editor_core::placements::CommandDraws::default(),
                    invocations: &mut Vec::new(),
                },
            );
        });
    });
    end_pass(&mut debugger);

    let slider = debugger
        .elements
        .iter()
        .find(|recorded_element| recorded_element.role == ElementRole::Slider)
        .expect("the range row records its value slider");
    assert_eq!(
        slider.label.as_deref(),
        Some("0"),
        "the slider records the value text it shows"
    );
    assert_eq!(
        slider.drawn_by.map(|origin| origin.name),
        Some("add_value_slider")
    );

    let pick_position = egui::pos2(
        slider.rect.left() + slider.rect.width() * 0.3,
        slider.rect.center().y,
    );
    run_pass_with(&egui_context, click_at(pick_position), &mut |ui| {
        egui::CentralPanel::default().show(ui, |ui| {
            inspector_tab(
                ui,
                &snapshot,
                &selection,
                &mut pending,
                &mut regions,
                &mut inspector_session,
                &mut PlacementHost {
                    commands: &[],
                    states: &pill_editor_core::placements::CommandStates::default(),
                    draws: &pill_editor_core::placements::CommandDraws::default(),
                    invocations: &mut Vec::new(),
                },
            );
        });
    });
    assert_eq!(pending.batches.len(), 1, "the click queues one batch");
    assert_eq!(
        pending.batches[0].commands.as_slice(),
        &[EditorCommand::SetField {
            entity,
            component: "tests::Health".to_string(),
            field: "current".to_string(),
            value: FieldValue::F32(3.0),
        }]
    );
}

#[test]
fn field_values_format_for_display() {
    assert_eq!(format_field_value(&FieldValue::F32(1.5)), "1.5");
    assert_eq!(format_field_value(&FieldValue::U32(7)), "7");
    assert_eq!(format_field_value(&FieldValue::Bool(true)), "true");
    assert_eq!(
        format_field_value(&FieldValue::Text("hi".to_string())),
        "hi"
    );
}

/// A list entry's key (`passes[2]`) names the list family it belongs to, and a
/// plain key names no family.
///
/// The settings walk uses the family to skip a list's raw array, so its guids
/// are never drawn as JSON rows.
#[test]
fn a_reference_keys_family_is_what_a_list_row_belongs_to() {
    let list_entry = AssetReferenceField {
        key: "passes[2]".to_string(),
        target: "demo::RenderPass".to_string(),
        guid: None,
        nested: true,
        label: None,
    };
    assert_eq!(
        inspector_settings::reference_family(&list_entry),
        Some("passes")
    );
    let plain_key_field = AssetReferenceField {
        key: "shader".to_string(),
        ..list_entry
    };
    assert_eq!(inspector_settings::reference_family(&plain_key_field), None);
}

/// A row's rectangle is logged once per placement. A jitter smaller than a
/// point and a row that scrolls out and back log nothing new; a real move
/// logs again.
#[test]
fn a_rows_placement_is_logged_once_per_place() {
    let mut logged_rects = LoggedRects::default();
    let rect = egui::Rect::from_min_max(egui::pos2(10.0, 20.0), egui::pos2(110.0, 40.0));
    assert!(inspector_fields::record_row_placement(&mut logged_rects, "row", rect).is_some());
    assert!(inspector_fields::record_row_placement(&mut logged_rects, "row", rect).is_none());
    let jittered = rect.translate(egui::vec2(0.2, -0.3));
    assert!(
        inspector_fields::record_row_placement(&mut logged_rects, "row", jittered).is_none(),
        "a fraction of a point is the same placement"
    );
    let moved = rect.translate(egui::vec2(0.0, 12.0));
    assert!(
        inspector_fields::record_row_placement(&mut logged_rects, "row", moved).is_some(),
        "a real move logs"
    );
}

/// Every component of a vector keeps the same width. A value too long for its
/// field is cropped inside it instead of widening the row, so the axis labels
/// beside it never move.
#[test]
fn a_vectors_components_keep_one_width() {
    let field_values = [
        FieldValue::F32(1.0),
        FieldValue::F32(-123_456.75),
        FieldValue::F32(0.000_125),
    ];
    let context = egui::Context::default();
    style::apply(&context);
    let mut widths = Vec::new();
    run_pass(&context, &mut |ui| {
        egui::CentralPanel::default().show(ui, |ui| {
            ui.set_max_width(360.0);
            for value in &field_values {
                let row = ui.horizontal_wrapped(|ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(INSPECTOR_VECTOR_FIELD_WIDTH, INSPECTOR_VECTOR_FIELD_HEIGHT),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            axis_slot(ui, 1);
                            fixed_width_field(ui, value, None);
                        },
                    );
                });
                widths.push(row.response.rect.width());
            }
        });
    });
    assert_eq!(
        widths[0], widths[1],
        "a long value widens the row: {widths:?}"
    );
    assert_eq!(
        widths[0], widths[2],
        "a value with many decimals widens the row: {widths:?}"
    );
    assert!(
        widths[0] <= INSPECTOR_VECTOR_FIELD_WIDTH + 8.0,
        "the row stays the width of its group: {widths:?}"
    );
    // The same value in a plain row does grow the row. That growth is what the
    // fixed-width field in a vector row prevents.
    let mut plain_width = 0.0f32;
    run_pass(&context, &mut |ui| {
        egui::CentralPanel::default().show(ui, |ui| {
            ui.set_max_width(360.0);
            let row = ui.horizontal_wrapped(|ui| {
                axis_slot(ui, 1);
                scalar_edit(ui, &field_values[1]);
            });
            plain_width = row.response.rect.width();
        });
    });
    assert!(
        plain_width > widths[1],
        "an unconstrained editor already fits its value ({plain_width} vs {})",
        widths[1]
    );
}

/// The floating toolbox draws one ordinary button per row, as wide as the row.
///
/// The panel therefore reads as one column of controls. The active row takes
/// the theme's selection colour, and a click on a row still queues that row's
/// command.
#[test]
fn the_toolbox_rows_fill_their_width() {
    /// Draw the toolbox over a viewport-sized screen, one frame.
    fn draw(
        context: &egui::Context,
        events: Vec<egui::Event>,
        snapshot: &EditorSnapshot,
        toolbox: &mut ToolboxSession,
        pending: &mut PendingEditorCommands,
        regions: &mut Vec<ShellRect>,
    ) {
        run_pass_with(context, events, &mut |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let mut viewer = EditorTabViewer {
                    snapshot,
                    selection: &mut EditorSelection::default(),
                    ui_debugger: &mut EditorUiDebugger::default(),
                    asset_dialog: &mut None,
                    hot_badge: None,
                    pressed_badge: None,
                    pending,
                    preferences_draft: &mut None,
                    toolbox,
                    navigation: &mut NavigationSession::default(),
                    browser: &mut ProjectBrowser::default(),
                    inspector: &mut InspectorSession::default(),
                    scene_rects: Vec::new(),
                    game_rect: None,
                    overlay_regions: Vec::new(),
                    frames_per_second: 60.0,
                    active_tabs: &[],
                    deferred: &mut FrameRequests::default(),
                    console_filters: &mut ConsoleFilterSettings::default(),
                    requests: &mut ShellRequests::default(),
                    stats: &mut StatisticsSession::default(),
                    panels: &PanelRegistry::default(),
                    panel_budget: &mut PanelBudget::default(),
                    panel_commands: &mut Vec::new(),
                    command_states: &pill_editor_core::placements::CommandStates::default(),
                    command_draws: &pill_editor_core::placements::CommandDraws::default(),
                    panel_entities: &[],
                    panel_detail: None,
                    panel_answer: None,
                    panel_window_requests: &mut Vec::new(),
                    pending_panel_window: None,
                    pending_panel_window_used: false,
                    clipboard: &mut pill_editor_core::clipboard::EditorClipboard::default(),
                    previews: &mut pill_editor_core::session::PreviewStates::default(),
                    badges: &[],
                    marquee: None,
                    gizmo_label: None,
                    game_capture: None,
                    unsaved_asset_paths: &[],
                };
                toolbox_overlay(&mut viewer, ui, 0);
                *regions = std::mem::take(&mut viewer.overlay_regions);
            });
        });
    }

    let engine = Engine::new();
    let snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0, &[], Vec::new());
    let mut toolbox = ToolboxSession::default();
    let mut pending = PendingEditorCommands::default();
    let mut regions: Vec<ShellRect> = Vec::new();
    let context = egui::Context::default();
    style::apply(&context);
    let palette = style::palette();

    // One idle pass lays the panel out and records each row's face.
    draw(
        &context,
        Vec::new(),
        &snapshot,
        &mut toolbox,
        &mut pending,
        &mut regions,
    );
    let toolbox_state = toolbox::ToolboxState {
        gizmo: snapshot.gizmo,
        grid: snapshot.grid_enabled,
        gizmos: snapshot.gizmos_enabled,
        frame: snapshot.gizmo_frame.as_deref(),
        component_tools: &snapshot.component_tools,
    };
    let tool_rows = toolbox::rows(&toolbox_state);
    let faces: Vec<egui::Rect> = (0..tool_rows.len())
        .map(|index| {
            toolbox
                .face(0, index)
                .expect("every row drew its face this pass")
        })
        .collect();
    // The panel is placed one margin in from the viewport's corner, and the
    // viewport itself sits inside the central panel's margin. The test
    // therefore works the origin out from the first row it drew instead of
    // assuming the screen's corner.
    let origin = faces[0].min
        - egui::vec2(
            toolbox::TOOLBOX_PADDING,
            toolbox::TOOLBOX_HANDLE_HEIGHT + toolbox::TOOLBOX_ITEM_GAP,
        );
    for (index, (item, face)) in tool_rows.iter().zip(&faces).enumerate() {
        let row_rect = toolbox::item_rect(index, origin);
        assert!(
            row_rect.contains_rect(*face),
            "{}'s button {face:?} is not inside its row {row_rect:?}",
            item.name(&toolbox_state)
        );
        assert!(
            (face.width() - row_rect.width()).abs() < 0.5,
            "{}'s button takes the whole row's width: {face:?} in {row_rect:?}",
            item.name(&toolbox_state)
        );
    }

    // The active row (the default tool) is painted with the theme's selection
    // colour by egui's own button, and a row at rest is not.
    let first_face = faces[0];
    let neutral_face = faces[1];
    let selection_fill = palette.selection;
    let mut frame_output = context.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 720.0),
            )),
            ..Default::default()
        },
        |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let mut viewer = EditorTabViewer {
                    snapshot: &snapshot,
                    selection: &mut EditorSelection::default(),
                    ui_debugger: &mut EditorUiDebugger::default(),
                    asset_dialog: &mut None,
                    hot_badge: None,
                    pressed_badge: None,
                    pending: &mut PendingEditorCommands::default(),
                    preferences_draft: &mut None,
                    toolbox: &mut toolbox,
                    navigation: &mut NavigationSession::default(),
                    browser: &mut ProjectBrowser::default(),
                    inspector: &mut InspectorSession::default(),
                    scene_rects: Vec::new(),
                    game_rect: None,
                    overlay_regions: Vec::new(),
                    frames_per_second: 60.0,
                    active_tabs: &[],
                    deferred: &mut FrameRequests::default(),
                    console_filters: &mut ConsoleFilterSettings::default(),
                    requests: &mut ShellRequests::default(),
                    stats: &mut StatisticsSession::default(),
                    panels: &PanelRegistry::default(),
                    panel_budget: &mut PanelBudget::default(),
                    panel_commands: &mut Vec::new(),
                    command_states: &pill_editor_core::placements::CommandStates::default(),
                    command_draws: &pill_editor_core::placements::CommandDraws::default(),
                    panel_entities: &[],
                    panel_detail: None,
                    panel_answer: None,
                    panel_window_requests: &mut Vec::new(),
                    pending_panel_window: None,
                    pending_panel_window_used: false,
                    clipboard: &mut pill_editor_core::clipboard::EditorClipboard::default(),
                    previews: &mut pill_editor_core::session::PreviewStates::default(),
                    badges: &[],
                    marquee: None,
                    gizmo_label: None,
                    game_capture: None,
                    unsaved_asset_paths: &[],
                };
                toolbox_overlay(&mut viewer, ui, 0);
            });
        },
    );
    frame_output.textures_delta.clear();
    // A painted fill counts for a row when it covers that row's width, so the
    // panel's own background (narrower than a row) never matches.
    let is_row_painted = |face: egui::Rect, fill: egui::Color32| {
        frame_output
            .shapes
            .iter()
            .any(|clipped| match &clipped.shape {
                egui::Shape::Rect(rect) => {
                    rect.fill == fill
                        && rect.rect.intersects(face)
                        && rect.rect.width() >= face.width() - 2.0
                }
                _ => false,
            })
    };
    assert!(
        is_row_painted(first_face, selection_fill),
        "the active row's button takes the selection colour"
    );
    assert!(
        !is_row_painted(neutral_face, selection_fill),
        "a row at rest is not painted as the selection"
    );

    // A press and a release on the face still queue the row's command.
    let center = first_face.center();
    let press = egui::Event::PointerButton {
        pos: center,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::default(),
    };
    let release = egui::Event::PointerButton {
        pos: center,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::default(),
    };
    for events in [
        vec![egui::Event::PointerMoved(center), press],
        vec![release],
    ] {
        draw(
            &context,
            events,
            &snapshot,
            &mut toolbox,
            &mut pending,
            &mut regions,
        );
    }
    assert_eq!(
        pending.batches.len(),
        1,
        "the click queued one recorded batch"
    );
    assert!(
        matches!(
            pending.batches[0].commands[0],
            EditorCommand::SetGizmoTool { .. }
        ),
        "the row queues its gizmo command: {:?}",
        pending.batches[0].commands
    );
}

/// The Preferences tab's first draw seeds its draft buffers and queues no
/// command.
#[test]
fn the_preferences_tab_seeds_its_draft_and_queues_nothing() {
    /// Draws the Preferences tab for one frame with the given events.
    fn draw(
        context: &egui::Context,
        events: Vec<egui::Event>,
        snapshot: &EditorSnapshot,
        draft: &mut Option<preferences::PreferencesDraft>,
        pending: &mut PendingEditorCommands,
    ) {
        run_pass_with(context, events, &mut |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.set_max_width(420.0);
                preferences_tab(ui, snapshot, draft, pending);
            });
        });
    }

    let engine = Engine::new();
    let snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0, &[], Vec::new());
    let mut draft: Option<preferences::PreferencesDraft> = None;
    let mut pending = PendingEditorCommands::default();
    let context = egui::Context::default();
    style::apply(&context);
    draw(&context, Vec::new(), &snapshot, &mut draft, &mut pending);
    assert!(draft.is_some(), "the tab seeded its buffers");
    assert!(pending.batches.is_empty(), "drawing queues nothing");
}

/// The label column is a share of the panel's width within its bounds, so
/// every row of one panel starts its control at the same x.
#[test]
fn the_label_column_scales_with_the_panel_within_its_bounds() {
    let context = egui::Context::default();
    let mut widths = Vec::new();
    for panel_width in [150.0_f32, 360.0, 2000.0] {
        run_pass(&context, &mut |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.allocate_ui(egui::vec2(panel_width, 40.0), |ui| {
                    widths.push(label_column_width(ui));
                });
            });
        });
    }
    assert_eq!(
        widths[0], LABEL_COLUMN_MIN_WIDTH,
        "a narrow panel keeps the narrowest column; the fields take the squeeze"
    );
    assert!(
        (widths[1] - 360.0 * LABEL_COLUMN_FRACTION).abs() < 20.0,
        "a common panel gives its share: {widths:?}"
    );
    assert_eq!(
        widths[2], LABEL_COLUMN_MAX_WIDTH,
        "a wide panel stops at the cap"
    );
}

/// In a panel narrower than the label column plus roomy fields, a row keeps
/// its label column and squashes its fields. A scalar row and a three-axis row
/// both end inside the panel instead of running past its edge.
#[test]
fn a_narrow_panel_squashes_fields_and_keeps_labels() {
    const PANEL_WIDTH: f32 = 230.0;
    let context = egui::Context::default();
    style::apply(&context);
    let field_values = [
        FieldValue::F32(1.5),
        FieldValue::F32(-123_456.75),
        FieldValue::F32(0.25),
    ];
    let mut label_width = 0.0f32;
    let mut row_rights = Vec::new();
    let mut panel_right = 0.0f32;
    run_pass(&context, &mut |ui| {
        egui::CentralPanel::default().show(ui, |ui| {
            ui.allocate_ui(egui::vec2(PANEL_WIDTH, 200.0), |ui| {
                panel_right = ui.max_rect().right();
                label_width = label_column_width(ui);
                let scalar_row = ui.horizontal(|ui| {
                    label_cell(ui, "gravity_scale", None);
                    label_gap(ui);
                    fixed_width_field(ui, &field_values[1], None);
                });
                row_rights.push(scalar_row.response.rect.right());
                let vector_rows = ui.vertical(|ui| {
                    vector_row(
                        ui,
                        "linear_velocity",
                        None,
                        field_values.len(),
                        &mut |ui, axis| {
                            fixed_width_field(ui, &field_values[axis], None);
                        },
                    );
                });
                row_rights.push(vector_rows.response.rect.right());
            });
        });
    });
    assert_eq!(
        label_width, LABEL_COLUMN_MIN_WIDTH,
        "the labels keep their column"
    );
    for right in &row_rights {
        assert!(
            *right <= panel_right + 0.5,
            "a row runs past the panel's edge: rows end at {row_rights:?}, the panel at {panel_right}"
        );
    }
}

/// The Inspector, drawn the way the dock draws a tab in a narrow tab - a
/// vertical-only scroll area and the body's margin - lays every row out inside
/// the tab. Nothing reaches past its right edge, where the dock would clip it.
#[test]
fn a_narrow_inspector_tab_lays_everything_out_inside_the_tab() {
    use pill_editor_core::editor_state::{
        AssetDetail, AssetKind, AssetListing, ComponentFieldView, ComponentView, EntityDetail,
    };
    const TAB_WIDTH: f32 = 215.0;
    let mut engine = Engine::new();
    let entity = engine
        .world_mut()
        .create_entity()
        .build()
        .expect("entity builds");
    let field = |name: &str| ComponentFieldView {
        name: name.to_string(),
        decorators: Vec::new(),
    };
    let floats = |components: &[f32]| {
        FieldValue::Array(
            components
                .iter()
                .map(|value| FieldValue::F32(*value))
                .collect(),
        )
    };
    let detail = EntityDetail {
        entity,
        components: vec![
            ComponentView {
                asset_labels: Vec::new(),
                entity_labels: Vec::new(),
                type_name: "tests::TransformComponent".to_string(),
                persistable: true,
                editable: true,
                fields: vec![field("translation"), field("rotation"), field("scale")],
                values: vec![
                    floats(&[0.0, 0.0, 0.0]),
                    floats(&[0.4, 0.8, 0.2, 0.1]),
                    floats(&[1.0, 1.0, 1.0]),
                ],
            },
            ComponentView {
                asset_labels: Vec::new(),
                entity_labels: Vec::new(),
                type_name: "tests::MeshRendererComponent".to_string(),
                persistable: true,
                editable: true,
                fields: vec![field("mesh"), field("material")],
                values: vec![FieldValue::unset_asset(), FieldValue::unset_asset()],
            },
        ],
    };
    let mut snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0, &[], Vec::new());
    snapshot.detail = Some(detail);
    snapshot.asset_detail = Some(AssetDetail {
        row: AssetListing {
            root: String::new(),
            path: "settings/pill_physics.physics_settings".to_string(),
            read_only: false,
            kind: AssetKind::Type("pill_physics::PhysicsSettingsAsset".to_string()),
            standalone: true,
            has_meta: false,
            guid: None,
        },
        settings: Some(serde_json::json!({
            "debug_draw": true,
            "fixed_timestep": 0.016666668,
            "gravity": [0.0, -9.81, 0.0],
            "interpolate": false,
            "max_substeps": 8,
        })),
        references: Vec::new(),
        decorators: Vec::new(),
    });
    let mut pending = PendingEditorCommands::default();
    let context = egui::Context::default();
    style::apply(&context);
    let mut regions = Vec::new();
    let mut inspector_session = InspectorSession::default();
    // One subject per pass: the entity state and the asset state each fit the
    // narrow tab on their own.
    for draw_asset in [false, true] {
        let mut selection = EditorSelection::default();
        if draw_asset {
            selection.select_asset("settings/pill_physics.physics_settings".to_string());
        } else {
            selection.select_only(entity);
        }
        let mut tab_right = 0.0f32;
        let mut content_right = 0.0f32;
        // Two passes: an egui scroll area takes its size from the pass before,
        // so the first pass cannot see the finished size.
        for _ in 0..2 {
            run_pass(&context, &mut |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.allocate_ui(egui::vec2(TAB_WIDTH, 700.0), |ui| {
                        tab_right = ui.max_rect().right();
                        egui::ScrollArea::new([false, true]).show(ui, |ui| {
                            egui::Frame::new()
                                .inner_margin(egui::Margin::same(4))
                                .show(ui, |ui| {
                                    ui.style_mut().wrap_mode =
                                        Some(egui::TextWrapMode::Truncate);
                                    inspector_tab(
                                        ui,
                                        &snapshot,
                                        &selection,
                                        &mut pending,
                                        &mut regions,
                                        &mut inspector_session,
                                        &mut PlacementHost {
                                            commands: &[],
                                            states:
                                                &pill_editor_core::placements::CommandStates::default(),
                                            draws:
                                                &pill_editor_core::placements::CommandDraws::default(),
                                            invocations: &mut Vec::new(),
                                        },
                                    );
                                    content_right = ui.min_rect().right();
                                });
                        });
                    });
                });
            });
        }
        assert!(
            content_right <= tab_right + 0.5,
            "the {} Inspector's content ends at {content_right}, past the tab's edge at {tab_right}",
            if draw_asset { "asset" } else { "entity" }
        );
    }
}

/// Draws `draw_tab` the way the dock draws a tab body: a vertical-only scroll
/// area and the body's margin, in a tab that is `tab_width` points wide. It
/// draws two passes and returns the content's right edge and the tab's.
#[cfg(test)]
fn narrow_tab_extent(
    context: &egui::Context,
    tab_width: f32,
    draw_tab: &mut dyn FnMut(&mut egui::Ui),
) -> (f32, f32) {
    let mut tab_right = 0.0f32;
    let mut content_right = 0.0f32;
    for _ in 0..2 {
        run_pass(context, &mut |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.allocate_ui(egui::vec2(tab_width, 700.0), |ui| {
                    tab_right = ui.max_rect().right();
                    egui::ScrollArea::new([false, true]).show(ui, |ui| {
                        egui::Frame::new()
                            .inner_margin(egui::Margin::same(4))
                            .show(ui, |ui| {
                                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                                draw_tab(ui);
                                content_right = ui.min_rect().right();
                            });
                    });
                });
            });
        });
    }
    (content_right, tab_right)
}

/// Every tab body drawn in a narrow tab stays inside it: the Entities,
/// Systems, Assets and Preferences tabs squash or shorten what does not fit
/// instead of reaching past the edge, where the dock would clip it.
#[test]
fn every_narrow_tab_body_stays_inside_the_tab() {
    const TAB_WIDTH: f32 = 215.0;
    let mut engine = Engine::new();
    engine
        .world_mut()
        .create_entity()
        .build()
        .expect("entity builds");
    engine.register_system("a_system_with_a_rather_long_name_for_its_row", || {});
    let snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0, &[], Vec::new());
    let mut selection = EditorSelection::default();
    let mut dialog: Option<AssetDialog> = None;
    let mut pending = PendingEditorCommands::default();
    let mut draft: Option<preferences::PreferencesDraft> = None;
    let mut browser = ProjectBrowser::default();
    let mut drag_out: Option<String> = None;
    let mut regions = Vec::new();
    let mut inspector_session = InspectorSession::default();
    let mut previews = pill_editor_core::session::PreviewStates::default();
    let context = egui::Context::default();
    style::apply(&context);

    let mut extents = Vec::new();
    extents.push((
        "entities",
        narrow_tab_extent(&context, TAB_WIDTH, &mut |ui| {
            entities_tab(
                ui,
                &snapshot,
                &mut selection,
                &mut pending,
                &mut regions,
                &mut inspector_session,
                &mut PlacementHost {
                    commands: &[],
                    states: &pill_editor_core::placements::CommandStates::default(),
                    draws: &pill_editor_core::placements::CommandDraws::default(),
                    invocations: &mut Vec::new(),
                },
            );
        }),
    ));
    extents.push((
        "systems",
        narrow_tab_extent(&context, TAB_WIDTH, &mut |ui| {
            systems_tab(ui, &snapshot, &mut pending);
        }),
    ));
    extents.push((
        "assets",
        narrow_tab_extent(&context, TAB_WIDTH, &mut |ui| {
            let mut writes = AssetTileWrites {
                selection: &mut selection,
                dialog: &mut dialog,
                pending: &mut pending,
                overlay_regions: &mut regions,
                drag_out: &mut drag_out,
                previews: &mut previews,
                unsaved_paths: &[],
                placements: &mut PlacementHost {
                    commands: &[],
                    states: &pill_editor_core::placements::CommandStates::default(),
                    draws: &pill_editor_core::placements::CommandDraws::default(),
                    invocations: &mut Vec::new(),
                },
            };
            assets_tab(ui, &snapshot, &mut browser, &mut writes);
        }),
    ));
    extents.push((
        "preferences",
        narrow_tab_extent(&context, TAB_WIDTH, &mut |ui| {
            preferences_tab(ui, &snapshot, &mut draft, &mut pending);
        }),
    ));
    for (tab, (content_right, tab_right)) in &extents {
        assert!(
            *content_right <= *tab_right + 0.5,
            "the {tab} tab's content ends at {content_right}, past the tab's edge at {tab_right}"
        );
    }
}

/// A stretched drag value takes the whole width it is given rather than
/// sitting centred in it at its natural size, so a vector's fields and a
/// scalar row's field reach the edge of their slot.
#[test]
fn a_stretched_drag_value_fills_its_slot() {
    const SLOT_WIDTH: f32 = 90.0;
    let context = egui::Context::default();
    style::apply(&context);
    let mut field_width = 0.0f32;
    let mut value = 0.25f32;
    run_pass(&context, &mut |ui| {
        egui::CentralPanel::default().show(ui, |ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(SLOT_WIDTH, INSPECTOR_VECTOR_FIELD_HEIGHT),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    field_width = stretched_drag_value(ui, egui::DragValue::new(&mut value))
                        .rect
                        .width();
                },
            );
        });
    });
    assert!(
        field_width >= SLOT_WIDTH - 1.0,
        "the field is {field_width} wide in a {SLOT_WIDTH}-point slot"
    );
}

/// A field drawn in a row's slot fits inside the row's height with the same
/// room above and below it, so no field is cut at its top or bottom edge.
#[test]
fn a_field_fits_its_row_with_even_padding() {
    let context = egui::Context::default();
    style::apply(&context);
    let mut slot_rect = egui::Rect::NOTHING;
    let mut field_rect = egui::Rect::NOTHING;
    let mut value = 1.0f32;
    run_pass(&context, &mut |ui| {
        egui::CentralPanel::default().show(ui, |ui| {
            let response = ui.allocate_ui_with_layout(
                egui::vec2(120.0, ROW_HEIGHT),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| stretched_drag_value(ui, egui::DragValue::new(&mut value)).rect,
            );
            slot_rect = response.response.rect;
            field_rect = response.inner;
        });
    });
    assert!(
        field_rect.top() >= slot_rect.top() && field_rect.bottom() <= slot_rect.bottom(),
        "the field {field_rect:?} reaches outside its row {slot_rect:?}"
    );
    let room_above = field_rect.top() - slot_rect.top();
    let room_below = slot_rect.bottom() - field_rect.bottom();
    assert!(
        (room_above - room_below).abs() <= 1.0,
        "the field sits off centre: {room_above} above, {room_below} below"
    );
}

/// One press of `key`, with no modifier held. A test sends this in place of
/// the editor's input bridge, which also fills in the physical key of every
/// key event; here `physical_key` stays unset.
///
/// Gated like [`run_pass`], so the hot-patch inventory never names it.
#[cfg(test)]
fn key_press(key: egui::Key) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

/// A prompt answers Enter and Escape with the buttons bound to them, draws
/// the caller's body, and answers nothing on a frame with no input.
#[test]
fn a_prompt_answers_its_keys_with_their_buttons() {
    let context = egui::Context::default();
    let buttons = [
        PromptButton::new("Keep"),
        PromptButton::destructive("Discard"),
        PromptButton::new("Cancel"),
    ];
    let prompt = Prompt::new(egui::Id::new("test.prompt"), "Question", 300.0, &buttons)
        .with_enter(0)
        .with_escape(2);
    for (events, expected_answer) in [
        (vec![key_press(egui::Key::Enter)], Some(0)),
        (vec![key_press(egui::Key::Escape)], Some(2)),
        (Vec::new(), None),
    ] {
        let mut answer = None;
        let mut body_drawn = false;
        run_pass_with(&context, events, &mut |ui| {
            answer = prompt_window(ui.ctx(), &prompt, &mut |_ui| body_drawn = true);
        });
        assert_eq!(answer, expected_answer);
        assert!(body_drawn, "the prompt draws the caller's body");
    }
}

/// A busy prompt still draws its body but takes no answer, and a key bound to
/// a button the prompt does not have answers nothing.
#[test]
fn a_busy_prompt_and_an_unbound_key_answer_nothing() {
    let context = egui::Context::default();
    let buttons = [PromptButton::new("Apply")];
    let busy_prompt = Prompt::new(egui::Id::new("test.busy"), "Busy", 300.0, &buttons)
        .with_enter(0)
        .with_busy_text("Working");
    let unbound_prompt =
        Prompt::new(egui::Id::new("test.unbound"), "Unbound", 300.0, &buttons).with_enter(3);
    for prompt in [busy_prompt, unbound_prompt] {
        let mut answer = Some(usize::MAX);
        let mut body_drawn = false;
        run_pass_with(&context, vec![key_press(egui::Key::Enter)], &mut |ui| {
            answer = prompt_window(ui.ctx(), &prompt, &mut |_ui| body_drawn = true);
        });
        assert_eq!(answer, None, "{}", prompt.title);
        assert!(body_drawn, "{}", prompt.title);
    }
}

/// The quit prompt answers Enter with Save and quit and Escape with Cancel,
/// and records nothing while it is closed or while a save it started runs.
#[test]
fn the_quit_prompt_records_the_answer_its_keys_stand_for() {
    let context = egui::Context::default();
    let mut unsaved_work = UnsavedWork::default();
    unsaved_work.report(
        "test",
        vec![UnsavedItem {
            source: "test".to_string(),
            label: "cube - edited outside the editor".to_string(),
            asset_path: Some("models/cube.obj".to_string()),
        }],
    );
    for (prompt_state, key, expected_answer) in [
        (QuitPromptState::Closed, egui::Key::Enter, None),
        (
            QuitPromptState::Asking,
            egui::Key::Enter,
            Some(QuitAnswer::SaveAndQuit),
        ),
        (
            QuitPromptState::Asking,
            egui::Key::Escape,
            Some(QuitAnswer::Cancel),
        ),
        (
            QuitPromptState::Saving { frames_waited: 0 },
            egui::Key::Enter,
            None,
        ),
    ] {
        unsaved_work.set_prompt(prompt_state);
        run_pass_with(&context, vec![key_press(key)], &mut |ui| {
            quit_prompt_window(ui.ctx(), &mut unsaved_work);
        });
        assert_eq!(
            unsaved_work.take_answer(),
            expected_answer,
            "{prompt_state:?} answered {key:?}"
        );
    }
}

/// Only the button that loses the unsaved work is drawn as destructive.
#[test]
fn only_quitting_without_saving_is_destructive() {
    for (button, answer) in QUIT_PROMPT_BUTTONS.iter().zip(QUIT_PROMPT_ANSWERS) {
        assert_eq!(
            button.destructive,
            answer == QuitAnswer::QuitWithoutSaving,
            "{}",
            button.label
        );
    }
}

/// A command a module placed on a component header draws from data, follows
/// the state published for its target, and reports that target on a click.
#[test]
fn a_placed_command_draws_from_data_and_reports_its_target() {
    let context = egui::Context::default();
    style::apply(&context);
    let entity = Entity::from_raw(3, 0);
    let slot = UiSlot::inspector_component_header("ModuleTest");
    let target = CommandTarget::Entity {
        entity,
        component: Some("pill_test::ModuleTest".to_string()),
    };
    let command = CommandView {
        id: "test_editor.open".to_string(),
        title: "Open".to_string(),
        menu_path: Vec::new(),
        separator_before: false,
        owner: "test_editor".to_string(),
        icon: Some(icons::Icon::CheckCircle),
        placements: vec![slot.clone()],
    };
    let states = CommandStates::default();
    let draws = CommandDraws::default();
    let mut invocations: Vec<CommandInvocation> = Vec::new();

    // Step 1: the button draws, and its rectangle is what a click aims at.
    let mut drawn_rect = None;
    run_pass(&context, &mut |ui| {
        drawn_rect = draw_placed_command(
            ui,
            &command,
            &slot,
            &target,
            &states,
            &draws,
            &mut invocations,
        );
    });
    let center = drawn_rect
        .expect("a visible command draws a button")
        .center();
    assert!(invocations.is_empty(), "drawing reports no click");

    // Step 2: a click reports the command and the target it was drawn for.
    let click = vec![
        egui::Event::PointerMoved(center),
        egui::Event::PointerButton {
            pos: center,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::default(),
        },
        egui::Event::PointerButton {
            pos: center,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::default(),
        },
    ];
    run_pass_with(&context, click, &mut |ui| {
        draw_placed_command(
            ui,
            &command,
            &slot,
            &target,
            &states,
            &draws,
            &mut invocations,
        );
    });
    assert_eq!(
        invocations,
        vec![CommandInvocation {
            id: "test_editor.open".to_string(),
            target: target.clone(),
        }]
    );

    // Step 3: a hidden command draws nothing and reserves nothing.
    let mut hidden = CommandStates::default();
    hidden.publish(
        "test_editor.open",
        std::collections::HashMap::from([(target.clone(), CommandState::hidden())]),
    );
    invocations.clear();
    let mut drawn_rect = None;
    run_pass(&context, &mut |ui| {
        drawn_rect = draw_placed_command(
            ui,
            &command,
            &slot,
            &target,
            &hidden,
            &draws,
            &mut invocations,
        );
    });
    assert!(drawn_rect.is_none(), "a hidden command draws nothing");
}

// =============================================================================
// A module's own draw function
// =============================================================================

/// How many times the test draw function below ran.
static DRAWN_COMMAND_CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// A registered draw function is the exception the place uses instead of the
/// data button, and its click reports through the same invocation path.
#[test]
fn a_registered_draw_function_replaces_the_data_button() {
    let context = egui::Context::default();
    style::apply(&context);
    let entity = Entity::from_raw(4, 0);
    let slot = UiSlot::inspector_component_header("ModuleTest");
    let target = CommandTarget::Entity {
        entity,
        component: Some("pill_test::ModuleTest".to_string()),
    };
    let command = CommandView {
        id: "test_editor.drawn".to_string(),
        title: "Drawn".to_string(),
        menu_path: Vec::new(),
        separator_before: false,
        owner: "test_editor".to_string(),
        icon: Some(icons::Icon::CheckCircle),
        placements: vec![slot.clone()],
    };
    // A closure that touches only a static captures nothing, so it can be
    // the fn pointer the registry stores.
    let test_drawer: fn(&mut egui::Ui, &mut CommandDrawContext<'_>) = |ui, context| {
        DRAWN_COMMAND_CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if ui.button("drawn").clicked() {
            context.invoke();
        }
    };
    let mut draws = CommandDraws::default();
    let module_liveness = std::sync::Arc::new(pill_editor_core::panels::ModuleLiveness::default());
    draws.register(
        &pill_editor_core::placements::CommandDrawRequest {
            id: "test_editor.drawn",
            slot: slot.clone(),
            source: "test_editor",
            draw: test_drawer,
        },
        &module_liveness,
    );
    let states = CommandStates::default();
    let mut invocations: Vec<CommandInvocation> = Vec::new();
    let calls_before = DRAWN_COMMAND_CALLS.load(std::sync::atomic::Ordering::Relaxed);

    // Step 1: the module drew it, so the place reports no rectangle of its own.
    let mut drawn_rect = Some(egui::Rect::NOTHING);
    run_pass(&context, &mut |ui| {
        drawn_rect = draw_placed_command(
            ui,
            &command,
            &slot,
            &target,
            &states,
            &draws,
            &mut invocations,
        );
    });
    assert!(drawn_rect.is_none(), "a module draw reports no rectangle");
    assert_eq!(
        DRAWN_COMMAND_CALLS.load(std::sync::atomic::Ordering::Relaxed),
        calls_before + 1,
        "the registered draw ran instead of the data button"
    );
    assert!(invocations.is_empty(), "drawing reports no click");

    // Step 2: its own button reports the click through the same path.
    let click = vec![
        egui::Event::PointerMoved(egui::pos2(10.0, 10.0)),
        egui::Event::PointerButton {
            pos: egui::pos2(10.0, 10.0),
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::default(),
        },
        egui::Event::PointerButton {
            pos: egui::pos2(10.0, 10.0),
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::default(),
        },
    ];
    run_pass_with(&context, click, &mut |ui| {
        draw_placed_command(
            ui,
            &command,
            &slot,
            &target,
            &states,
            &draws,
            &mut invocations,
        );
    });
    assert_eq!(
        invocations,
        vec![CommandInvocation {
            id: "test_editor.drawn".to_string(),
            target,
        }]
    );
}

// =============================================================================
// The remaining places
// =============================================================================

/// A pointer click at `pos`: the press and the release the tests send.
#[cfg(test)]
fn click_at(pos: egui::Pos2) -> Vec<egui::Event> {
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

/// One registered command carrying the placements named, as the frame's
/// snapshot carries it.
#[cfg(test)]
fn placed_command_view(id: &str, placements: Vec<UiSlot>) -> CommandView {
    CommandView {
        id: id.to_string(),
        title: "Placed".to_string(),
        menu_path: Vec::new(),
        separator_before: false,
        owner: "test_editor".to_string(),
        icon: Some(icons::Icon::CheckCircle),
        placements,
    }
}

/// The command ids of `rows`, keeping the order the place offered them in.
#[cfg(test)]
fn row_ids(rows: Vec<CommandView>) -> Vec<String> {
    rows.into_iter().map(|row| row.id).collect()
}

/// A menu row draws from data, a click on it reports the command and its
/// target, and the published state can grey it out or take it away.
#[test]
fn a_menu_row_invokes_with_its_target_and_a_state_can_disable_or_hide_it() {
    let context = egui::Context::default();
    style::apply(&context);
    let entity = Entity::from_raw(7, 0);
    let slot = UiSlot::component_context_menu("ModuleTest");
    let target = CommandTarget::Entity {
        entity,
        component: Some("pill_test::ModuleTest".to_string()),
    };
    let command = placed_command_view("test_editor.menu", vec![slot.clone()]);
    let draws = CommandDraws::default();
    let states = CommandStates::default();
    let mut invocations = Vec::new();

    // Step 1: the row draws, and the rectangle it drew is where a click lands.
    let mut drawn = false;
    let mut row_rect = egui::Rect::NOTHING;
    run_pass(&context, &mut |ui| {
        drawn = draw_placed_menu_row(
            ui,
            &command,
            &slot,
            &target,
            &states,
            &draws,
            &mut invocations,
        );
        row_rect = ui.min_rect();
    });
    assert!(drawn, "a visible command draws a row");
    assert!(invocations.is_empty(), "drawing reports no click");
    run_pass_with(&context, click_at(row_rect.center()), &mut |ui| {
        draw_placed_menu_row(
            ui,
            &command,
            &slot,
            &target,
            &states,
            &draws,
            &mut invocations,
        );
    });
    assert_eq!(
        invocations,
        vec![CommandInvocation {
            id: command.id.clone(),
            target: target.clone(),
        }]
    );

    // Step 2: a disabled row keeps its place and reports no click.
    let mut disabled = CommandStates::default();
    disabled.publish(
        &command.id,
        std::collections::HashMap::from([(target.clone(), CommandState::disabled())]),
    );
    invocations.clear();
    let mut row_rect = egui::Rect::NOTHING;
    run_pass(&context, &mut |ui| {
        drawn = draw_placed_menu_row(
            ui,
            &command,
            &slot,
            &target,
            &disabled,
            &draws,
            &mut invocations,
        );
        row_rect = ui.min_rect();
    });
    assert!(drawn, "a disabled command still takes its row");
    run_pass_with(&context, click_at(row_rect.center()), &mut |ui| {
        draw_placed_menu_row(
            ui,
            &command,
            &slot,
            &target,
            &disabled,
            &draws,
            &mut invocations,
        );
    });
    assert!(invocations.is_empty(), "a disabled row reports no click");

    // Step 3: a hidden row takes no place at all.
    let mut hidden = CommandStates::default();
    hidden.publish(
        &command.id,
        std::collections::HashMap::from([(target.clone(), CommandState::hidden())]),
    );
    let mut drawn = true;
    run_pass(&context, &mut |ui| {
        drawn = draw_placed_menu_row(
            ui,
            &command,
            &slot,
            &target,
            &hidden,
            &draws,
            &mut invocations,
        );
    });
    assert!(!drawn, "a hidden command takes no row");
}

/// Each place offers exactly the commands placed in it, in registration order,
/// and a state hidden for one target leaves the other targets alone.
#[test]
fn each_place_offers_only_the_commands_placed_there() {
    let entity = Entity::from_raw(8, 0);
    let entity_target = CommandTarget::Entity {
        entity,
        component: None,
    };
    let component_target = CommandTarget::Entity {
        entity,
        component: Some("pill_test::ModuleTest".to_string()),
    };
    let asset_target = CommandTarget::Asset("scenes/main.scene".to_string());
    let view_target = CommandTarget::View(0);
    let commands = vec![
        placed_command_view(
            "menu.bar",
            vec![UiSlot::MenuBar {
                path: vec!["Edit".to_string()],
            }],
        ),
        placed_command_view(
            "header",
            vec![UiSlot::inspector_component_header("ModuleTest")],
        ),
        placed_command_view(
            "component.menu",
            vec![UiSlot::component_context_menu("ModuleTest")],
        ),
        placed_command_view(
            "component.menu.late",
            vec![UiSlot::component_context_menu("ModuleTest")],
        ),
        placed_command_view("entity.menu", vec![UiSlot::entity_context_menu()]),
        placed_command_view("asset.menu", vec![UiSlot::asset_context_menu(".scene")]),
        placed_command_view("toolbox", vec![UiSlot::ViewportToolbox]),
    ];
    let states = CommandStates::default();
    assert_eq!(
        row_ids(component_menu_rows(
            &commands,
            &states,
            "ModuleTest",
            &component_target
        )),
        vec!["component.menu", "component.menu.late"],
        "a component's menu lists its own rows in registration order"
    );
    assert_eq!(
        row_ids(entity_menu_rows(&commands, &states, &entity_target)),
        vec!["entity.menu"]
    );
    assert_eq!(
        row_ids(asset_menu_rows(&commands, &states, ".scene", &asset_target)),
        vec!["asset.menu"]
    );
    assert_eq!(
        row_ids(toolbox_rows(&commands, &states, &view_target)),
        vec!["toolbox"]
    );

    // A state hidden for one view leaves every other view's row in place.
    let mut hidden = CommandStates::default();
    hidden.publish(
        "toolbox",
        std::collections::HashMap::from([(view_target.clone(), CommandState::hidden())]),
    );
    assert!(
        toolbox_rows(&commands, &hidden, &view_target).is_empty(),
        "a hidden row takes no place"
    );
    assert_eq!(
        row_ids(toolbox_rows(&commands, &hidden, &CommandTarget::View(1))),
        vec!["toolbox"],
        "the same command stays on another view"
    );
}

// =============================================================================
// Caption strip
// =============================================================================

/// The three window buttons take the right end of the strip at full height,
/// close first, so the close button sits where the platform's own does.
#[test]
fn the_window_buttons_take_the_right_end_of_the_strip() {
    let strip = caption_strip(egui::Rect::from_min_size(
        egui::pos2(0.0, 0.0),
        egui::vec2(800.0, 600.0),
    ));
    assert_eq!(strip.height(), menubar::MENU_BAR_HEIGHT);
    let cells = button_cells(strip);
    let button_names: Vec<&str> = cells.iter().map(|(button, _)| button.name()).collect();
    assert_eq!(button_names, ["close", "maximize", "minimize"]);
    assert_eq!(cells[0].1.right(), strip.right(), "close ends the strip");
    for (_, cell) in cells {
        assert_eq!(cell.width(), CAPTION_BUTTON_WIDTH);
        assert_eq!(cell.top(), strip.top());
        assert_eq!(cell.bottom(), strip.bottom());
    }
}

/// The strip's drag zones are the gaps between what the bar already draws, so
/// a press on a title or a play control is never a window drag.
#[test]
fn the_drag_zones_are_the_gaps_between_the_menus_and_the_play_controls() {
    let strip = caption_strip(egui::Rect::from_min_size(
        egui::pos2(0.0, 0.0),
        egui::vec2(800.0, 600.0),
    ));
    let buttons_left = button_cells(strip)[2].1.min.x;
    let mut menubar_session = MenubarSession::default();
    // The six titles, placed edge to edge as the bar places them, and the play
    // controls centred over the strip.
    for index in 0..menubar::MENU_TITLE_COUNT {
        let left = 36.0 + index as f32 * 44.0;
        menubar_session.geometry.remember_exact(
            MenubarSlot::Title(index),
            egui::Rect::from_min_max(egui::pos2(left, 4.0), egui::pos2(left + 44.0, 26.0)),
        );
    }
    menubar_session.geometry.remember_exact(
        MenubarSlot::Toolbar,
        egui::Rect::from_min_max(egui::pos2(360.0, 4.0), egui::pos2(440.0, 26.0)),
    );
    let zones = drag_zones(&menubar_session, strip, buttons_left);
    let spans: Vec<(f32, f32)> = zones
        .iter()
        .map(|zone| (zone.left(), zone.right()))
        .collect();
    assert_eq!(
        spans,
        vec![(0.0, 36.0), (300.0, 360.0), (440.0, buttons_left)],
        "the strip's left end, the gap after the titles, and the gap after the controls"
    );
    assert!(zones
        .iter()
        .all(|zone| zone.top() == strip.top() && zone.bottom() == strip.bottom()));
}

/// A strip with no menu geometry recorded yet is one drag zone up to the
/// buttons: the first frame still moves the window.
#[test]
fn a_strip_with_nothing_drawn_yet_is_one_drag_zone() {
    let strip = caption_strip(egui::Rect::from_min_size(
        egui::pos2(0.0, 0.0),
        egui::vec2(800.0, 600.0),
    ));
    let buttons_left = button_cells(strip)[2].1.min.x;
    let zones = drag_zones(&MenubarSession::default(), strip, buttons_left);
    assert_eq!(zones.len(), 1);
    assert_eq!(zones[0].left(), strip.left());
    assert_eq!(zones[0].right(), buttons_left);
}

/// The top resize band stops at the window buttons and the top-right corner
/// takes no band, so a press on the close button is never a resize.
#[test]
fn the_top_resize_band_stops_at_the_window_buttons() {
    let screen = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
    let buttons_left = button_cells(caption_strip(screen))[2].1.min.x;
    let north = edge_strip(WindowEdge::North, screen, buttons_left);
    assert_eq!((north.left(), north.right()), (0.0, buttons_left));
    assert_eq!(north.height(), CAPTION_RESIZE_BORDER);
    let corner = edge_strip(WindowEdge::NorthEast, screen, buttons_left);
    assert_eq!(corner.width(), 0.0, "the close button owns the corner");
    let south_east = edge_strip(WindowEdge::SouthEast, screen, buttons_left);
    assert_eq!(south_east.right(), screen.right());
    assert_eq!(south_east.bottom(), screen.bottom());
    assert_eq!(south_east.width(), CAPTION_RESIZE_BORDER);
}

/// The accent line is the strip's whole width and its bottom five points, so
/// a theme can colour the title bar's edge without colouring the bar.
#[test]
fn the_caption_accent_line_takes_the_strips_bottom_edge() {
    let strip = caption_strip(egui::Rect::from_min_size(
        egui::pos2(0.0, 0.0),
        egui::vec2(800.0, 600.0),
    ));
    let line = caption_accent_rect(strip);
    assert_eq!(line.left(), strip.left());
    assert_eq!(line.right(), strip.right());
    assert_eq!(line.bottom(), strip.bottom());
    assert_eq!(line.height(), CAPTION_ACCENT_HEIGHT);
}

/// The play band is the strip's full height and the controls' own width plus
/// the padding on each side, so the buttons sit in a block of the bar.
#[test]
fn the_play_band_wraps_the_controls_at_the_strips_height() {
    let strip = caption_strip(egui::Rect::from_min_size(
        egui::pos2(0.0, 0.0),
        egui::vec2(800.0, 600.0),
    ));
    let toolbar = egui::Rect::from_min_max(egui::pos2(360.0, 4.0), egui::pos2(440.0, 26.0));
    let band = play_band_rect(strip, toolbar);
    assert_eq!(band.left(), 360.0 - PLAY_BAND_PADDING);
    assert_eq!(band.right(), 440.0 + PLAY_BAND_PADDING);
    assert_eq!(band.top(), strip.top());
    assert_eq!(band.bottom(), strip.bottom());
}

/// The band is rounded on its top two corners only, so it meets the line along
/// the strip's edge without a seam.
#[test]
fn the_play_band_rounds_its_top_corners_alone() {
    let corners = play_band_corners(egui::CornerRadius {
        nw: 4,
        ne: 4,
        sw: 4,
        se: 4,
    });
    assert_eq!((corners.nw, corners.ne), (4, 4));
    assert_eq!((corners.sw, corners.se), (0, 0));
}

/// The project's name sits inside the last drag zone, one gap short of the
/// window buttons, and a strip with no room for that gap leaves it undrawn.
#[test]
fn the_project_name_fills_the_gap_before_the_window_buttons() {
    let strip = caption_strip(egui::Rect::from_min_size(
        egui::pos2(0.0, 0.0),
        egui::vec2(800.0, 600.0),
    ));
    let buttons_left = button_cells(strip)[2].1.min.x;
    let title = caption_title_rect(strip, 440.0, buttons_left);
    assert_eq!(title.left(), 440.0 + CAPTION_TITLE_GAP);
    assert_eq!(title.right(), buttons_left - CAPTION_TITLE_GAP);
    assert_eq!(title.top(), strip.top());
    assert_eq!(title.bottom(), strip.bottom());
    assert_eq!(
        caption_title_rect(strip, buttons_left - 4.0, buttons_left),
        egui::Rect::NOTHING,
        "a strip with no room for the gap draws no name"
    );
}

/// The row helpers record the elements they draw, each carrying the line of
/// the test that called the helper and the row as its parent container.
#[test]
fn the_row_helpers_record_their_elements_inside_the_row() {
    let mut debugger = EditorUiDebugger::default();
    debugger.set_enabled(true);
    let egui_context = egui::Context::default();
    begin_pass(&debugger);
    let row_line = line!() + 2;
    run_pass(&egui_context, &mut |ui| {
        rows::row(ui, "Strength", None, &mut |control| {
            control.label("7");
        });
    });
    end_pass(&mut debugger);

    let recorded = &debugger.elements;
    assert_eq!(recorded.len(), 2, "the label cell and the control column");
    assert_eq!(recorded[0].role, ElementRole::LabelCell);
    assert_eq!(recorded[0].label.as_deref(), Some("Strength"));
    assert_eq!(recorded[0].source.line, row_line);
    assert_eq!(
        recorded[0].drawn_by.map(|origin| origin.name),
        Some("row"),
        "the label cell names the helper that drew it"
    );
    assert_eq!(recorded[1].role, ElementRole::ControlColumn);
    assert_eq!(recorded[1].source.line, row_line);
    assert_eq!(recorded[1].drawn_by.map(|origin| origin.name), Some("row"));
    let row_parent = recorded[0].parents.first().expect("the row is the parent");
    assert_eq!(row_parent.role, ElementRole::Row);
    assert_eq!(row_parent.name, "Strength");
    assert_eq!(
        row_parent.drawn_by.map(|origin| origin.name),
        Some("row"),
        "the row names the helper that opened it"
    );
    assert_ne!(
        row_parent.rect,
        egui::Rect::NOTHING,
        "the row's rect is filled in"
    );
    assert!(row_parent.rect.contains_rect(recorded[0].rect));
    assert!(row_parent.rect.contains_rect(recorded[1].rect));
}

/// An icon button added through the helper records the button and the line
/// that called it.
#[test]
fn the_icon_button_helper_records_the_button_it_adds() {
    let mut debugger = EditorUiDebugger::default();
    debugger.set_enabled(true);
    let egui_context = egui::Context::default();
    let mut fonts = egui::FontDefinitions::default();
    icons::append_font_definitions(&mut fonts);
    egui_context.set_fonts(fonts);
    begin_pass(&debugger);
    let button_line = line!() + 2;
    run_pass(&egui_context, &mut |ui| {
        icons::add_icon_button(
            ui,
            icons::IconButton::new(icons::Icon::Trash, "Delete Entity"),
        );
    });
    end_pass(&mut debugger);

    assert_eq!(debugger.elements.len(), 1);
    assert_eq!(debugger.elements[0].role, ElementRole::IconButton);
    assert_eq!(debugger.elements[0].label.as_deref(), Some("Delete Entity"));
    assert_eq!(debugger.elements[0].source.line, button_line);
    assert_eq!(
        debugger.elements[0].drawn_by.map(|origin| origin.name),
        Some("add_icon_button"),
        "the button names the helper that added it"
    );
    assert!(debugger.elements[0].rect.width() > 0.0);
}

/// A control that fills its column keeps its content at the column's left
/// edge: a stretched drag value's number starts at the field's left instead
/// of sitting centred in it.
#[test]
fn a_row_control_keeps_its_content_at_the_columns_left_edge() {
    let egui_context = egui::Context::default();
    style::apply(&egui_context);
    let mut distance = 42.0f32;
    let mut field_rect = egui::Rect::NOTHING;
    let mut frame_output = egui_context.run_ui(egui::RawInput::default(), |ui| {
        egui::CentralPanel::default().show(ui, |ui| {
            ui.allocate_ui(egui::vec2(400.0, 60.0), |ui| {
                row_in(ui, 100.0, "Distance", None, &mut |control_ui| {
                    field_rect =
                        stretched_drag_value(control_ui, egui::DragValue::new(&mut distance)).rect;
                });
            });
        });
    });
    frame_output.textures_delta.clear();
    let painted_text_rects = collect_painted_text_rects(&frame_output.shapes);
    let number_rect = painted_text_rects
        .into_iter()
        .find(|rect| {
            field_rect.x_range().contains(rect.center().x)
                && field_rect.y_range().contains(rect.center().y)
        })
        .expect("the drag value paints its number inside its field");
    let left_gap = number_rect.left() - field_rect.left();
    let right_gap = field_rect.right() - number_rect.right();
    assert!(
        left_gap < 24.0,
        "the number starts {left_gap} points from the field's left edge, in a {field_rect:?} field"
    );
    assert!(
        right_gap > left_gap * 4.0,
        "the number sits left in the field: {left_gap} points on the left, {right_gap} on the right"
    );
}

/// A vector row's component field fills its slot and keeps its number at the
/// slot's left edge, the same as a scalar row's control.
#[test]
fn a_vector_field_keeps_its_number_at_the_slots_left_edge() {
    let egui_context = egui::Context::default();
    style::apply(&egui_context);
    let component_values = [
        FieldValue::F32(1.5),
        FieldValue::F32(-2.25),
        FieldValue::F32(0.75),
    ];
    let mut field_rects: Vec<egui::Rect> = Vec::new();
    let mut frame_output = egui_context.run_ui(egui::RawInput::default(), |ui| {
        egui::CentralPanel::default().show(ui, |ui| {
            ui.allocate_ui(egui::vec2(420.0, 80.0), |ui| {
                vector_row(ui, "Position", None, 3, &mut |slot_ui, axis| {
                    field_rects.push(egui::Rect::from_min_size(
                        slot_ui.cursor().min,
                        egui::vec2(slot_ui.available_width(), INSPECTOR_VECTOR_FIELD_HEIGHT),
                    ));
                    fixed_width_field(slot_ui, &component_values[axis], None);
                });
            });
        });
    });
    frame_output.textures_delta.clear();
    let painted_text_rects = collect_painted_text_rects(&frame_output.shapes);
    for (axis, field_rect) in field_rects.iter().enumerate() {
        let number_rect = painted_text_rects
            .iter()
            .find(|rect| {
                field_rect.x_range().contains(rect.center().x)
                    && field_rect.y_range().contains(rect.center().y)
            })
            .unwrap_or_else(|| panic!("component {axis} paints its number inside its field"));
        let left_gap = number_rect.left() - field_rect.left();
        let right_gap = field_rect.right() - number_rect.right();
        assert!(
            left_gap < 12.0,
            "component {axis}'s number starts {left_gap} points from the field's left edge"
        );
        assert!(
            right_gap > left_gap * 4.0,
            "component {axis}'s number sits left in the field: {left_gap} points on the left, {right_gap} on the right"
        );
    }
}

/// While the debugger is off the helpers record nothing at all.
#[test]
fn nothing_is_recorded_while_the_debugger_is_off() {
    let mut debugger = EditorUiDebugger::default();
    let egui_context = egui::Context::default();
    begin_pass(&debugger);
    run_pass(&egui_context, &mut |ui| {
        rows::row(ui, "Strength", None, &mut |control| {
            control.label("7");
        });
        rows::value_row(ui, "Speed", "1.0");
    });
    end_pass(&mut debugger);

    assert!(debugger.elements.is_empty());
}

/// The navigation gizmo draws a coloured axis line from its centre to every
/// visible ball that is off the centre, and only a positive ball carries its
/// letter; a negative ball is a plain dimmed circle.
#[test]
fn the_navigation_gizmo_draws_axis_lines_and_plain_negative_balls() {
    fn collect_lines(
        shapes: &[egui::epaint::ClippedShape],
    ) -> Vec<([egui::Pos2; 2], egui::Stroke)> {
        fn walk(shapes: &[egui::Shape], found_segments: &mut Vec<([egui::Pos2; 2], egui::Stroke)>) {
            for shape in shapes {
                match shape {
                    egui::Shape::LineSegment { points, stroke } => {
                        found_segments.push((*points, *stroke))
                    }
                    egui::Shape::Vec(children) => walk(children, found_segments),
                    _ => {}
                }
            }
        }
        let mut collected = Vec::new();
        for clipped in shapes {
            walk(std::slice::from_ref(&clipped.shape), &mut collected);
        }
        collected
    }

    let camera = navigation::SceneCameraView {
        yaw: 0.0,
        pitch: 0.0,
        ..navigation::SceneCameraView::default()
    };
    let snapshot = EditorSnapshot {
        scene_view_cameras: vec![camera],
        ..EditorSnapshot::default()
    };
    let egui_context = egui::Context::default();
    style::apply(&egui_context);
    let mut drawn_layout = None;
    let mut painted_frame = None;
    for _ in 0..2 {
        let mut pending = PendingEditorCommands::default();
        let mut navigation_session = NavigationSession::default();
        let mut rendered = egui_context.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let mut viewer = EditorTabViewer {
                    snapshot: &snapshot,
                    selection: &mut EditorSelection::default(),
                    ui_debugger: &mut EditorUiDebugger::default(),
                    asset_dialog: &mut None,
                    hot_badge: None,
                    pressed_badge: None,
                    pending: &mut pending,
                    preferences_draft: &mut None,
                    toolbox: &mut ToolboxSession::default(),
                    navigation: &mut navigation_session,
                    browser: &mut ProjectBrowser::default(),
                    inspector: &mut InspectorSession::default(),
                    scene_rects: Vec::new(),
                    game_rect: None,
                    overlay_regions: Vec::new(),
                    frames_per_second: 60.0,
                    active_tabs: &[],
                    deferred: &mut FrameRequests::default(),
                    console_filters: &mut ConsoleFilterSettings::default(),
                    requests: &mut ShellRequests::default(),
                    stats: &mut StatisticsSession::default(),
                    panels: &PanelRegistry::default(),
                    panel_budget: &mut PanelBudget::default(),
                    panel_commands: &mut Vec::new(),
                    command_states: &pill_editor_core::placements::CommandStates::default(),
                    command_draws: &pill_editor_core::placements::CommandDraws::default(),
                    panel_entities: &[],
                    panel_detail: None,
                    panel_answer: None,
                    panel_window_requests: &mut Vec::new(),
                    pending_panel_window: None,
                    pending_panel_window_used: false,
                    clipboard: &mut pill_editor_core::clipboard::EditorClipboard::default(),
                    previews: &mut pill_editor_core::session::PreviewStates::default(),
                    badges: &[],
                    marquee: None,
                    gizmo_label: None,
                    game_capture: None,
                    unsaved_asset_paths: &[],
                };
                let viewport = ui.max_rect();
                navigation_overlay(&mut viewer, ui, 0);
                drawn_layout = Some(navigation::NavigationLayout::at(viewport, &camera));
            });
        });
        rendered.textures_delta.clear();
        painted_frame = Some(rendered);
    }
    let layout = drawn_layout.expect("the pass recorded the layout");
    let frame_output = painted_frame.expect("the pass ran");
    let painted_segments = collect_lines(&frame_output.shapes);
    let painted_texts = collect_painted_texts(&frame_output.shapes);
    let mut side_balls = 0;
    for ball in layout.balls.iter().filter(|ball| ball.visible) {
        let ball_centre = layout.centre + ball.offset;
        if ball.offset.length() > navigation::NAVIGATION_BALL_RADIUS {
            side_balls += 1;
            let axis_color = inspector::axis_color(ball.axis.color_index());
            let found = painted_segments.iter().any(|(points, stroke)| {
                if (points[0] - layout.centre).length() >= 0.01
                    || (points[1] - ball_centre).length() >= 0.01
                {
                    return false;
                }
                let alpha = stroke.color.a() as u32;
                if alpha == 0 {
                    return false;
                }
                // `Color32` stores premultiplied channels, so the hue is read
                // back by dividing the alpha out.
                let unpremultiply = |channel: u8| (channel as u32 * 255 + alpha / 2) / alpha;
                unpremultiply(stroke.color.r()).abs_diff(axis_color.r() as u32) <= 2
                    && unpremultiply(stroke.color.g()).abs_diff(axis_color.g() as u32) <= 2
                    && unpremultiply(stroke.color.b()).abs_diff(axis_color.b() as u32) <= 2
                    && (ball.axis.is_negative() == (alpha < 255))
            });
            assert!(
                found,
                "{} has no coloured line from the centre to its ball",
                ball.axis.name()
            );
        }
        let letter_at_ball = painted_texts.iter().any(|(text, rect)| {
            *text == ball.axis.letter() && (rect.center() - ball_centre).length() < 4.0
        });
        assert_eq!(
            letter_at_ball,
            ball.axis.shows_letter(),
            "{} letter at its ball",
            ball.axis.name()
        );
    }
    assert!(
        side_balls >= 4,
        "the view down -Z shows four side balls: {side_balls}"
    );

    // Each row is one icon button: its icon is painted inside its rectangle and
    // no plain text glyph stands in for it.
    for (row, rect) in &layout.rows {
        let (_, line_glyph) = row.select_icon(camera.orthographic).duotone();
        let icon_painted = painted_texts.iter().any(|(text, painted_rect)| {
            *text == line_glyph.to_string() && rect.expand(1.0).contains_rect(*painted_rect)
        });
        assert!(
            icon_painted,
            "{} paints its icon inside its row {rect:?}: {painted_texts:?}",
            row.name()
        );
        let plain_glyph = painted_texts.iter().any(|(text, painted_rect)| {
            matches!(text.as_str(), "P" | "O" | "+" | "-" | "o") && rect.intersects(*painted_rect)
        });
        assert!(
            !plain_glyph,
            "{} paints a plain text glyph: {painted_texts:?}",
            row.name()
        );
    }
}

/// The frame counter sits in the viewport's bottom-right corner, clear of the
/// navigation gizmo in the top-right corner.
#[test]
fn the_frame_counter_sits_in_the_viewports_bottom_right_corner() {
    let egui_context = egui::Context::default();
    style::apply(&egui_context);
    let mut body_rect = egui::Rect::NOTHING;
    let mut counter_rect = egui::Rect::NOTHING;
    run_pass_with(&egui_context, Vec::new(), &mut |ui| {
        egui::CentralPanel::default().show(ui, |ui| {
            body_rect = ui.max_rect();
            counter_rect = frame_counter_rect(ui);
        });
    });
    assert!(
        (counter_rect.max.x - (body_rect.right() - SCENE_COUNTER_MARGIN)).abs() < 0.01,
        "the counter's right edge is one margin in: {counter_rect:?} of {body_rect:?}"
    );
    assert!(
        (counter_rect.max.y - (body_rect.bottom() - SCENE_COUNTER_MARGIN)).abs() < 0.01,
        "the counter's bottom edge is one margin in: {counter_rect:?} of {body_rect:?}"
    );
    assert!(
        (counter_rect.width() - SCENE_COUNTER_WIDTH).abs() < 0.01
            && (counter_rect.height() - SCENE_COUNTER_HEIGHT).abs() < 0.01,
        "the counter keeps its size: {counter_rect:?}"
    );
    let figure =
        navigation::NavigationLayout::at(body_rect, &navigation::SceneCameraView::default());
    assert!(
        !counter_rect.intersects(figure.circle),
        "the counter {counter_rect:?} overlaps the navigation circle {:?}",
        figure.circle
    );
}

/// A gizmo drag's label paints its value in a chip above the drag's point,
/// inside the tab body, and marks the chip as the UI's region so a press on it
/// never becomes a scene pick.
#[test]
fn a_gizmo_drag_label_paints_above_its_point() {
    let egui_context = egui::Context::default();
    style::apply(&egui_context);
    let label = ShellGizmoLabel {
        view: 0,
        x: 300.0,
        y: 200.0,
        text: "X 1.25".to_string(),
    };
    let mut regions = Vec::new();
    let mut body_rect = egui::Rect::NOTHING;
    let mut frame_output = egui_context.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 720.0),
            )),
            ..Default::default()
        },
        |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                body_rect = ui.max_rect();
                scene_drag_label(ui, Some(&label), 0, &mut regions);
            });
        },
    );
    frame_output.textures_delta.clear();
    let painted_texts = collect_painted_texts(&frame_output.shapes);
    let (_, text_rect) = painted_texts
        .iter()
        .find(|(painted_text, _)| painted_text == "X 1.25")
        .expect("the label's text was painted");
    assert!(
        text_rect.max.y < label.y,
        "the text sits above the drag's point: {text_rect:?} of {}",
        label.y
    );
    assert!(
        body_rect.contains_rect(*text_rect),
        "the label's text stays inside the tab body"
    );
    assert_eq!(regions.len(), 1, "the label's chip is the UI's region");
    assert!(
        regions[0].contains(label.x, label.y - views::SCENE_DRAG_LABEL_GAP),
        "the chip covers the point it hangs above: {:?}",
        regions[0]
    );
}

/// A label for another view paints nothing, and a drag point near the tab
/// body's top-left edge clamps its chip inside the body.
#[test]
fn a_gizmo_drag_label_stays_inside_the_tab_body_near_an_edge() {
    let egui_context = egui::Context::default();
    style::apply(&egui_context);
    let other_view = ShellGizmoLabel {
        view: 1,
        x: 300.0,
        y: 200.0,
        text: "Y 2.00".to_string(),
    };
    let edge_label = ShellGizmoLabel {
        view: 0,
        x: 4.0,
        y: 1.0,
        text: "Z 0.50".to_string(),
    };
    let mut regions = Vec::new();
    let mut body_rect = egui::Rect::NOTHING;
    let mut other_output = egui_context.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 720.0),
            )),
            ..Default::default()
        },
        |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                scene_drag_label(ui, Some(&other_view), 0, &mut regions);
            });
        },
    );
    other_output.textures_delta.clear();
    assert!(
        collect_painted_texts(&other_output.shapes).is_empty(),
        "a label of another view paints nothing"
    );
    assert!(
        regions.is_empty(),
        "a label of another view marks no region"
    );
    let mut edge_output = egui_context.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 720.0),
            )),
            ..Default::default()
        },
        |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                body_rect = ui.max_rect();
                scene_drag_label(ui, Some(&edge_label), 0, &mut regions);
            });
        },
    );
    edge_output.textures_delta.clear();
    let painted_texts = collect_painted_texts(&edge_output.shapes);
    let (_, text_rect) = painted_texts
        .iter()
        .find(|(painted_text, _)| painted_text == "Z 0.50")
        .expect("the edge label's text was painted");
    assert!(
        body_rect.contains_rect(*text_rect),
        "the clamped chip stays inside the tab body"
    );
    assert_eq!(regions.len(), 1, "the edge chip is the UI's region");
    assert!(
        regions[0].x >= body_rect.left() - 0.01 && regions[0].y >= body_rect.top() - 0.01,
        "the clamped chip starts inside the body: {:?} of {body_rect:?}",
        regions[0]
    );
}
