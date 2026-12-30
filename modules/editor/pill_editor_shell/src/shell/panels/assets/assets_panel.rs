//! The Assets tab: the folder tree, the open folder's grid, and the bars
//! around them.
//!
//! # Responsibilities
//!
//! - [`draw_assets_panel`]: the tab's body, its count row and the panes
//!   inside it.
//! - [`draw_assets_tree`] and [`draw_folder_tree_rows`]: the folder rows,
//!   their carets and the drag targets.
//! - [`draw_assets_path_bar`], [`draw_assets_zoom_bar`] and
//!   [`draw_assets_grid`]: the path strip, the item count with the tile size
//!   slider, and the tiles.
//!
//! # Design
//!
//! The two `use` lines below name this crate by its package path. A hot patch
//! builds a patch crate that replays this file's opening lines exactly as they
//! are, so an import written any other way would not resolve there.

// Current crate
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
use pill_editor_shell::shell::*;

// =============================================================================
// Free Functions
// =============================================================================

/// Draws the Assets tab: Unity's project panel. A folder tree sits on the
/// left, and on the right the open folder's path over a grid of tiles. A
/// count row across the top says how many entries the listing holds.
///
/// A tile dragged onto a folder row or a folder tile moves the file into that
/// folder. A folder's menu, and the empty space around the tiles, offer the
/// container menu: make an asset in that folder, or open the folder in the
/// file manager. A file's menu renames and deletes it.
#[pill_hot_fn]
pub fn draw_assets_panel(
    ui: &mut egui::Ui,
    snapshot: &EditorSnapshot,
    browser: &mut ProjectBrowser,
    writes: &mut AssetTileWrites<'_>,
    reveal: &mut RevealSession,
) {
    let assets_metrics = style::editor_tokens().assets;
    // Step 1: move the open folder to the nearest one the listing still
    // holds, so the grid never lists a path that is gone. That happens when
    // the folder was deleted or renamed, or the project reloaded onto another
    // tree; when nothing above it survived, the tab opens the asset root.
    browser.fall_back_to_existing_folder(&snapshot.assets);
    // Step 2: claim the tab's whole body before anything is drawn in it. The
    // panes are laid out inside this rectangle. Whatever they leave bare - the
    // count row, the strip beside the zoom bar, the space below the last tile
    // - belongs to no widget of its own. A right-click there opens the open
    // folder's container menu, the same one the grid's spare space offers. A
    // tile dropped there moves into the open folder.
    //
    // The tree, the tiles and every control register after this claim, so
    // their own menus and clicks win wherever they cover it.
    let tab_body_rect = ui.available_rect_before_wrap();
    let tab_body_response = ui.interact(
        tab_body_rect,
        ui.id().with("pill_editor_shell.assets_panel"),
        egui::Sense::click_and_drag(),
    );
    accept_asset_drop(
        &tab_body_response,
        &browser.folder,
        assets::is_read_only_key(&snapshot.assets, &browser.folder),
        writes.pending,
    );
    open_context_menu(
        "assets",
        &tab_body_response,
        writes.overlay_regions,
        &mut |ui| {
            draw_asset_container_menu(
                ui,
                snapshot,
                writes.selection,
                writes.dialog,
                writes.pending,
                &browser.folder,
            );
        },
    );
    // Step 3: draw the count row, then the panes. The row carries no
    // management buttons: a folder's menu creates an asset in it or opens it in
    // the file manager, and a file's menu renames and deletes it. All that is
    // left there is the count of entries the listing walk found.
    style::draw_tool_row(ui, |ui| {
        ui.label(egui::RichText::new(format!("{} entries", snapshot.assets.len())).weak());
    });
    ui.separator();
    egui::Panel::left("pill_editor_shell.assets_tree")
        .resizable(true)
        .default_size(assets_metrics.tree_width)
        .size_range(assets_metrics.tree_width_min..=assets_metrics.tree_width_max)
        .show(ui, |ui| {
            draw_assets_tree(
                ui,
                snapshot,
                browser,
                writes.selection,
                writes.dialog,
                writes.pending,
                writes.overlay_regions,
            );
        });
    egui::Panel::top("pill_editor_shell.assets_path").show(ui, |ui| {
        draw_assets_path_bar(ui, browser);
    });
    egui::Panel::bottom("pill_editor_shell.assets_zoom").show(ui, |ui| {
        draw_assets_zoom_bar(ui, &snapshot.assets, browser);
    });
    egui::CentralPanel::default().show(ui, |ui| {
        draw_assets_grid(ui, snapshot, browser, writes, reveal);
        if browser.is_file_hovering && !assets::is_read_only_key(&snapshot.assets, &browser.folder)
        {
            paint_drop_strip(ui, &browser.folder);
        }
    });
}

/// Paints the strip along the grid's bottom edge that names the folder a file
/// dragged in from outside the editor goes into.
///
/// The strip lies over the tiles instead of taking space from them, so no tile
/// moves when a drag starts.
pub fn paint_drop_strip(ui: &egui::Ui, folder_path: &str) {
    let assets_metrics = style::editor_tokens().assets;
    let grid_rect = ui.max_rect().shrink(assets_metrics.drop_strip_margin);
    let strip_rect = egui::Rect::from_min_max(
        egui::pos2(
            grid_rect.left(),
            grid_rect.bottom() - assets_metrics.drop_strip_height,
        ),
        grid_rect.max,
    );
    ui.painter().rect_filled(
        strip_rect,
        assets_metrics.drop_strip_corner_radius,
        style::panel(),
    );
    outline::paint_dashed_outline(
        ui.painter(),
        strip_rect,
        assets_metrics.drop_strip_corner_radius,
        egui::Stroke::new(
            style::editor_tokens().field.border_width,
            outline::select_drop_border_color(true),
        ),
    );
    ui.painter().text(
        strip_rect.center(),
        egui::Align2::CENTER_CENTER,
        format_drop_strip_text(folder_path),
        egui::FontId::proportional(assets_metrics.drop_strip_text_size),
        style::text(),
    );
}

/// Returns the drop strip's text for the open `folder_path`: its own name, or
/// the project's asset root for the empty path.
pub fn format_drop_strip_text(folder_path: &str) -> String {
    let folder_name = if folder_path.is_empty() {
        "Assets"
    } else {
        browser::split_file_name(folder_path)
    };
    format!("Drop into {folder_name}")
}

/// Draws the Assets tab's folder tree: the panel's two roots (the project's
/// assets and the extensions' read-only resources), then every folder below
/// them at its own indent. The open folder's row is highlighted.
///
/// A click on a row opens that folder in the grid and selects it, and the
/// create dialog's target folder follows that selection. The caret opens and
/// closes the row's children. A dropped tile moves its file into the row's
/// folder; the extensions side takes no drops at all.
///
/// A row's menu is the container menu: make an asset in that folder, or open it
/// in the file manager. The spare space below the rows offers the same menu for
/// the open folder.
pub fn draw_assets_tree(
    ui: &mut egui::Ui,
    snapshot: &EditorSnapshot,
    browser: &mut ProjectBrowser,
    selection: &mut EditorSelection,
    dialog: &mut Option<AssetDialog>,
    pending_editor_commands: &mut PendingEditorCommands,
    overlay_regions: &mut Vec<ShellRect>,
) {
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            style::draw_in_list_row_style(ui, |ui| {
                for root in browser::ROOTS {
                    // Both roots sit at the panel's own level: every extension's
                    // resources are listed beside the project's tree, not inside
                    // it.
                    let root_row = widgets::record_response(
                        ElementRole::ListRow,
                        Some(root.label),
                        draw_folder_drop_row(ui, root.key, root.read_only, &mut |ui| {
                            ui.selectable_label(
                                browser.folder == root.key,
                                icons::build_icon_label_text(icons::Icon::Folder, root.label),
                            )
                        }),
                    );
                    if root_row.clicked() {
                        browser.open_folder(root.key);
                    }
                    accept_asset_drop(&root_row, root.key, root.read_only, pending_editor_commands);
                    tooltip::on_hover_text(
                        root_row,
                        if root.read_only {
                            "The extensions' resources: listed and inspected, never written"
                        } else {
                            "The project's asset root"
                        },
                    );
                    draw_folder_tree_rows(
                        ui,
                        &snapshot.assets,
                        browser,
                        selection,
                        dialog,
                        pending_editor_commands,
                        overlay_regions,
                        snapshot,
                        root.key,
                        1,
                    );
                }
            });
            // The spare space under the rows opens the same container menu,
            // for the folder the grid has open.
            let spare_space_rect = ui.available_rect_before_wrap();
            let spare_space_response = ui.interact(
                spare_space_rect,
                ui.id().with("pill_editor_shell.assets_tree_space"),
                egui::Sense::click(),
            );
            let open_folder = browser.folder.clone();
            open_context_menu(
                "assets tree",
                &spare_space_response,
                overlay_regions,
                &mut |ui| {
                    draw_asset_container_menu(
                        ui,
                        snapshot,
                        selection,
                        dialog,
                        pending_editor_commands,
                        &open_folder,
                    );
                },
            );
        });
}

/// Draws one level of the folder tree: a row for each folder directly under
/// `parent_folder_path`, followed by the children of every row the tree shows
/// expanded.
#[allow(clippy::too_many_arguments)]
pub fn draw_folder_tree_rows(
    ui: &mut egui::Ui,
    assets: &[AssetListing],
    browser: &mut ProjectBrowser,
    selection: &mut EditorSelection,
    dialog: &mut Option<AssetDialog>,
    pending_editor_commands: &mut PendingEditorCommands,
    overlay_regions: &mut Vec<ShellRect>,
    snapshot: &EditorSnapshot,
    parent_folder_path: &str,
    folder_depth: usize,
) {
    let assets_metrics = style::editor_tokens().assets;
    for folder in browser::list_child_folders(assets, parent_folder_path) {
        let key = folder.key();
        let path = key.as_str();
        let read_only = folder.read_only;
        let expanded = browser.is_folder_expanded(path);
        let has_children = !browser::list_child_folders(assets, path).is_empty();
        let mut caret_clicked = false;
        let mut row_clicked = false;
        ui.horizontal(|ui| {
            // A first-level folder sits `tree_first_indent` in; each level
            // below it adds `tree_indent`.
            ui.add_space(
                assets_metrics.tree_first_indent
                    + assets_metrics.tree_indent * folder_depth.saturating_sub(1) as f32,
            );
            if has_children {
                let icon = if expanded {
                    icons::Icon::CaretDown
                } else {
                    icons::Icon::CaretRight
                };
                let caret = egui::RichText::new(icon.glyph().to_string())
                    .family(egui::FontFamily::Name(icons::REGULAR_FAMILY.into()))
                    .size(assets_metrics.tree_caret_size);
                if widgets::record_response(
                    ElementRole::Button,
                    None,
                    ui.add(egui::Button::new(caret).frame(false)),
                )
                .clicked()
                {
                    caret_clicked = true;
                }
            } else {
                ui.add_space(assets_metrics.tree_caret_width);
            }
            let folder_label = browser::split_file_name(path);
            let label_response = widgets::record_response(
                ElementRole::ListRow,
                Some(folder_label),
                draw_folder_drop_row(ui, path, read_only, &mut |ui| {
                    ui.selectable_label(
                        browser.folder == path,
                        icons::build_icon_label_text(icons::Icon::Folder, folder_label),
                    )
                }),
            );
            if label_response.clicked() {
                row_clicked = true;
            }
            // The row is a container: its menu makes an asset inside that
            // folder, or opens the folder in the file manager.
            open_context_menu("assets tree", &label_response, overlay_regions, &mut |ui| {
                draw_asset_container_menu(
                    ui,
                    snapshot,
                    selection,
                    dialog,
                    pending_editor_commands,
                    path,
                );
            });
            // A module's resource tree takes no drops, because nothing may be
            // written into it.
            accept_asset_drop(&label_response, path, read_only, pending_editor_commands);
            let row_rect = label_response.rect;
            tooltip::on_hover_text(label_response, path);
            remember_tree_row_rect(browser, path, row_rect);
        });
        if caret_clicked {
            browser.toggle_folder_expansion(path);
        }
        if row_clicked {
            browser.open_folder(path);
            select_asset(selection, path);
        }
        if expanded {
            draw_folder_tree_rows(
                ui,
                assets,
                browser,
                selection,
                dialog,
                pending_editor_commands,
                overlay_regions,
                snapshot,
                path,
                folder_depth + 1,
            );
        }
    }
}

/// Draws the path strip above the grid: the asset root, then one segment per
/// part of the open folder. Every segment but the last is a link, so one
/// click moves back up to that ancestor.
pub fn draw_assets_path_bar(ui: &mut egui::Ui, browser: &mut ProjectBrowser) {
    ui.horizontal(|ui| {
        let segments = browser::build_breadcrumb(&browser.folder);
        let last_segment_index = segments.len().saturating_sub(1);
        for (index, (path, label)) in segments.iter().enumerate() {
            if index > 0 {
                ui.label(egui::RichText::new(">").weak());
            }
            if index == last_segment_index {
                ui.label(egui::RichText::new(label).strong());
            } else if widgets::record_response(
                ElementRole::Button,
                Some(label.as_str()),
                ui.link(label),
            )
            .clicked()
            {
                browser.open_folder(path);
            }
        }
    });
}

/// Draws the strip under the grid: how many items the open folder lists
/// directly, and the tile size slider, which resizes every tile as it moves.
pub fn draw_assets_zoom_bar(
    ui: &mut egui::Ui,
    assets: &[AssetListing],
    browser: &mut ProjectBrowser,
) {
    ui.horizontal(|ui| {
        let item_count = browser::list_children(assets, &browser.folder).len();
        ui.label(egui::RichText::new(format!("{item_count} items")).weak());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let mut tile_size = f64::from(browser.tile_size_points);
            let tile_size_slider = widgets::record_response(
                ElementRole::Slider,
                Some("tile size"),
                ui.add(
                    slider::ValueSlider::new(
                        &mut tile_size,
                        f64::from(*browser::TILE_SIZE_RANGE_POINTS.start())
                            ..=f64::from(*browser::TILE_SIZE_RANGE_POINTS.end()),
                    )
                    .with_max_decimals(0)
                    .with_value_text_shown(false)
                    .with_width(ui.spacing().slider_width),
                ),
            );
            browser.tile_size_points = tile_size as f32;
            tooltip::on_hover_text(tile_size_slider, "Tile size");
        });
    });
}

/// Draws the open folder's tiles: its folders first, then its files, each an
/// icon with its own name under it. The pane below the last row takes a
/// dropped tile into the open folder, and a right-click there opens the
/// container menu of the open folder.
pub fn draw_assets_grid(
    ui: &mut egui::Ui,
    snapshot: &EditorSnapshot,
    browser: &mut ProjectBrowser,
    writes: &mut AssetTileWrites<'_>,
    reveal: &mut RevealSession,
) {
    let assets_metrics = style::editor_tokens().assets;
    let cell_size = egui::vec2(
        browser.tile_size_points + assets_metrics.tile_gap,
        browser.tile_size_points + assets_metrics.tile_label_height,
    );
    let open_folder = browser.folder.clone();
    let mut flash = reveal.poll_flash(pill_core::platform::Instant::now());
    if flash.is_some() {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(
                REVEAL_REPAINT_MILLISECONDS,
            ));
    }
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // The gap lives inside each cell, so the tiles sit edge to edge.
            // egui's item spacing would add a gutter between tiles and push a
            // full row's last column past the pane's width.
            ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
            let column_count =
                browser::compute_tile_column_count(ui.available_width(), cell_size.x);
            let child_rows = browser::list_children(&snapshot.assets, &open_folder);
            // Step 1: claim the pane behind the tiles. A right-click anywhere
            // the tiles do not cover opens the container menu, and a tile
            // dropped there moves into the open folder. That includes the gap
            // after a row's last tile, the space under the last row, and
            // whatever a short folder leaves. Tiles register after this claim,
            // so a tile sits on top and its own menu wins.
            //
            // The claimed rectangle reaches past the visible pane down to the
            // last row. A folder with more rows than the panel shows keeps
            // those lower rows outside the scroll area's visible slice, and a
            // gap in one of them has to answer too.
            let pane_rect = ui.available_rect_before_wrap();
            let row_count = child_rows.len().div_ceil(column_count.max(1));
            let covered_rect = egui::Rect::from_min_size(
                pane_rect.min,
                egui::vec2(
                    pane_rect.width().max(column_count as f32 * cell_size.x),
                    pane_rect.height().max(row_count as f32 * cell_size.y),
                ),
            );
            let pane_response = ui.interact(
                covered_rect,
                ui.id().with("pill_editor_shell.assets_pane"),
                egui::Sense::click_and_drag(),
            );
            remember_pane_rect(browser, covered_rect);
            accept_asset_drop(
                &pane_response,
                &open_folder,
                assets::is_read_only_key(&snapshot.assets, &open_folder),
                writes.pending,
            );
            open_context_menu(
                "assets",
                &pane_response,
                writes.overlay_regions,
                &mut |ui| {
                    draw_asset_container_menu(
                        ui,
                        snapshot,
                        writes.selection,
                        writes.dialog,
                        writes.pending,
                        &open_folder,
                    );
                },
            );
            // Step 2: draw the tiles, or the line that says the folder is
            // empty.
            if child_rows.is_empty() {
                ui.label(egui::RichText::new("This folder is empty").weak());
            }
            for row in child_rows.chunks(column_count) {
                ui.horizontal(|ui| {
                    for entry in row {
                        let tile_flash = flash
                            .as_mut()
                            .map(|(flash, part_left)| (&mut **flash, *part_left));
                        draw_asset_tile(
                            ui, entry, cell_size, browser, snapshot, writes, tile_flash,
                        );
                    }
                });
            }
        });
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::test_support::*;
    use pill_engine::Engine;

    #[test]
    fn the_drop_strip_names_the_open_folder() {
        assert_eq!(format_drop_strip_text(""), "Drop into Assets");
        assert_eq!(format_drop_strip_text("models/nested"), "Drop into nested");
    }

    /// The tree, the path bar and the grid agree on which folder is open.
    ///
    /// Opening a folder expands its parent folders, but not the folder's own row,
    /// because the folder's children are listed in the grid. The caret toggles a
    /// row open and closed, and the path bar gets one segment for each folder from
    /// the root down to the open folder.
    #[test]
    fn the_browser_opens_a_folder_and_the_tree_follows() {
        let assets = browser_fixture();
        let mut browser = ProjectBrowser::default();
        assert!(browser.open_folder("models/nested"));
        assert!(
            browser.is_folder_expanded("models"),
            "the open folder's ancestor must be expanded, or its row is unreachable"
        );
        assert!(
            !browser.is_folder_expanded("models/nested"),
            "opening a folder lists its children in the grid; it does not expand its row"
        );
        assert!(browser.toggle_folder_expansion("models/nested"));
        assert!(browser.is_folder_expanded("models/nested"));
        assert!(!browser.toggle_folder_expansion("models/nested"));
        assert!(!browser.is_folder_expanded("models/nested"));
        // The path bar draws one segment for each folder from the root down, and
        // each segment holds the full path up to that folder.
        let segments: Vec<String> = browser::build_breadcrumb(&browser.folder)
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
            browser::list_children(&assets, "models")
                .iter()
                .map(|row| row.path.as_str())
                .collect::<Vec<_>>(),
            vec!["models/nested", "models/cube.obj"],
            "the grid lists the open folder's own children, folders first"
        );
    }

    #[test]
    fn the_assets_panel_wraps_a_long_tile_caption_and_queues_nothing() {
        let engine = Engine::new();
        let mut snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        snapshot.assets = browser_fixture();
        let mut browser = ProjectBrowser::default();
        assert!(browser.open_folder("models"));
        let mut selection = EditorSelection::default();
        let mut dialog: Option<AssetDialog> = None;
        let mut pending_editor_commands = PendingEditorCommands::default();
        let mut drag_out: Option<String> = None;
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut overlay_regions = Vec::new();
        let mut caption_row_count = 0usize;
        let mut caption_width = 0.0f32;
        run_pass(&egui_context, &mut |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                draw_assets_tree(
                    ui,
                    &snapshot,
                    &mut browser,
                    &mut selection,
                    &mut dialog,
                    &mut pending_editor_commands,
                    &mut overlay_regions,
                );
                draw_assets_path_bar(ui, &mut browser);
                draw_assets_zoom_bar(ui, &snapshot.assets, &mut browser);
                {
                    let mut previews = pill_editor_core::session::PreviewStates::default();
                    let mut writes = AssetTileWrites {
                        selection: &mut selection,
                        dialog: &mut dialog,
                        pending: &mut pending_editor_commands,
                        overlay_regions: &mut overlay_regions,
                        drag_out: &mut drag_out,
                        previews: &mut previews,
                        placements: &mut PlacementHost {
                            commands: &[],
                            states: &pill_editor_core::placements::CommandStates::default(),
                            draws: &pill_editor_core::placements::CommandDraws::default(),
                            invocations: &mut Vec::new(),
                        },
                    };
                    draw_assets_grid(
                        ui,
                        &snapshot,
                        &mut browser,
                        &mut writes,
                        &mut RevealSession::default(),
                    );
                }
                let font = egui::TextStyle::Small.resolve(ui.style());
                let layout_job = tile_name_layout_job(
                    "a_name_that_is_much_too_long_for_a_tile.png",
                    &font,
                    egui::Color32::WHITE,
                    40.0,
                );
                let galley = ui.painter().layout_job(layout_job);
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
        assert!(
            pending_editor_commands.batches.is_empty(),
            "drawing queues no commands"
        );
        assert_eq!(
            overlay_regions.len(),
            0,
            "the tiles draw no overlay regions"
        );
        assert_eq!(
            browser::list_children(&snapshot.assets, "models")
                .iter()
                .map(|row| row.path.as_str())
                .collect::<Vec<_>>(),
            vec!["models/nested", "models/cube.obj"],
            "the grid lists the open folder's own children"
        );
    }

    /// A focus request's reveal outlines the asset's tile in the selection
    /// colour, scrolling it into view once, and the selection stays where it
    /// was.
    #[test]
    fn a_flashing_asset_tile_is_outlined_and_the_selection_stays() {
        let row_metrics = style::editor_metrics();
        let engine = Engine::new();
        let mut snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        snapshot.assets = browser_fixture();
        let mut browser = ProjectBrowser::default();
        assert!(browser.open_folder("models"));
        let mut selection = EditorSelection::default();
        let mut dialog: Option<AssetDialog> = None;
        let mut pending_editor_commands = PendingEditorCommands::default();
        let mut drag_out: Option<String> = None;
        let mut overlay_regions = Vec::new();
        let mut previews = pill_editor_core::session::PreviewStates::default();
        let mut reveal = RevealSession::default();
        reveal.start(
            RevealTarget::Asset("models/cube.obj".to_string()),
            pill_core::platform::Instant::now(),
        );
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut strokes = Vec::new();
        for _ in 0..2 {
            let mut frame_output = egui_context.run_ui(egui::RawInput::default(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let mut writes = AssetTileWrites {
                        selection: &mut selection,
                        dialog: &mut dialog,
                        pending: &mut pending_editor_commands,
                        overlay_regions: &mut overlay_regions,
                        drag_out: &mut drag_out,
                        previews: &mut previews,
                        placements: &mut PlacementHost {
                            commands: &[],
                            states: &pill_editor_core::placements::CommandStates::default(),
                            draws: &pill_editor_core::placements::CommandDraws::default(),
                            invocations: &mut Vec::new(),
                        },
                    };
                    draw_assets_grid(ui, &snapshot, &mut browser, &mut writes, &mut reveal);
                });
            });
            frame_output.textures_delta.clear();
            strokes = collect_painted_stroke_rects(&frame_output.shapes);
        }
        let tile_rect = browser
            .tile_rects
            .get(&"models/cube.obj".to_string())
            .expect("the tile records its rectangle");
        assert!(
            strokes.iter().any(
                |(rect, width)| *rect == tile_rect && *width == row_metrics.reveal_stroke_width
            ),
            "the flashing tile is outlined: {strokes:?} against {tile_rect:?}"
        );
        assert_eq!(
            selection.asset_path(),
            None,
            "the reveal leaves the selection alone"
        );
        assert!(
            reveal
                .current_flash
                .as_ref()
                .expect("the flash still runs")
                .has_scrolled,
            "the reveal scrolled its tile into view"
        );
    }
}
