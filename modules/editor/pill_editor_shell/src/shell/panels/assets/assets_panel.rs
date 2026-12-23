//! The Assets tab: the folder tree, the open folder's grid, and the bars
//! around them.
//!
//! # Responsibilities
//!
//! - [`assets_panel`]: the tab's body, its count row and the panes inside it.
//! - [`assets_tree`] and [`folder_tree_rows`]: the folder rows, their carets
//!   and the drag targets.
//! - [`assets_path_bar`], [`assets_zoom_bar`] and [`assets_grid`]: the path
//!   strip, the item count with the tile size slider, and the tiles.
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
// Constants
// =============================================================================

/// The width the tree pane starts at, in points.
pub const ASSETS_TREE_WIDTH: f32 = 176.0;

/// The widths the splitter drags the tree pane through, in points.
pub const ASSETS_TREE_WIDTH_RANGE: std::ops::RangeInclusive<f32> = 96.0..=320.0;

/// The indent one tree level adds, in points.
pub const ASSETS_TREE_INDENT: f32 = 12.0;

/// The width a row's caret slot takes, in points: either the caret, or the
/// empty space that keeps a childless row's label in line with the others.
pub const ASSETS_TREE_CARET_WIDTH: f32 = 14.0;

/// The caret glyph's size, in points.
pub const ASSETS_TREE_CARET_SIZE: f32 = 10.0;

// =============================================================================
// Free Functions
// =============================================================================

/// Draws the Assets tab: Unity's project panel. A folder tree sits on the
/// left, and on the right the open folder's path over a grid of tiles. A
/// count row across the top says how many entries the listing holds. A tile
/// dragged onto a folder row or a folder tile moves the file into that
/// folder. A folder's menu, and the strip under the tiles, offer the
/// container menu: make an asset in that folder, or open the folder in the
/// file manager. A file's menu renames and deletes it.
#[pill_hot_fn]
pub fn assets_panel(
    ui: &mut egui::Ui,
    snapshot: &EditorSnapshot,
    browser: &mut ProjectBrowser,
    writes: &mut AssetTileWrites<'_>,
) {
    // Step 1: move the open folder to the nearest one the listing still
    // holds, so the grid never lists a path that is gone. That happens when
    // the folder was deleted or renamed, or the project reloaded onto another
    // tree; when nothing above it survived, the tab opens the asset root.
    browser.settle(&snapshot.assets);
    // Step 2: claim the tab's whole body before anything is drawn in it. The
    // panes are laid out inside this rectangle, so whatever they leave bare -
    // the count row, the strip beside the zoom bar, the space below the last
    // tile - belongs to no widget of its own. A right-click there opens the
    // open folder's container menu, the same one the grid's spare space
    // offers, and a tile dropped there moves into the open folder. The tree,
    // the tiles and every control register after this claim, so their own
    // menus and clicks win wherever they cover it.
    let tab_body_rect = ui.available_rect_before_wrap();
    let tab_body_response = ui.interact(
        tab_body_rect,
        ui.id().with("pill_editor_shell.assets_panel"),
        egui::Sense::click_and_drag(),
    );
    if let Some(dragged) = tab_body_response.dnd_release_payload::<String>() {
        if let Some(to) = assets::drop_destination(&dragged, &browser.folder) {
            assets::queue_move(writes.pending, &dragged, &to);
        }
    }
    context_menu(
        "assets",
        &tab_body_response,
        writes.overlay_regions,
        &mut |ui| {
            asset_container_menu(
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
    // management buttons - a folder's menu creates an asset in it or opens it
    // in the file manager, and a file's menu renames and deletes it - so all
    // that is left there is the count of entries the listing walk found.
    ui.horizontal_wrapped(|ui| {
        ui.label(egui::RichText::new(format!("{} entries", snapshot.assets.len())).weak());
    });
    ui.separator();
    egui::Panel::left("pill_editor_shell.assets_tree")
        .resizable(true)
        .default_size(ASSETS_TREE_WIDTH)
        .size_range(ASSETS_TREE_WIDTH_RANGE)
        .show(ui, |ui| {
            assets_tree(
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
        assets_path_bar(ui, browser);
    });
    egui::Panel::bottom("pill_editor_shell.assets_zoom").show(ui, |ui| {
        assets_zoom_bar(ui, &snapshot.assets, browser);
    });
    egui::CentralPanel::default().show(ui, |ui| {
        assets_grid(ui, snapshot, browser, writes);
    });
}

/// Draws the Assets tab's folder tree: the panel's two roots - the project's
/// assets and the extensions' read-only resources - then every folder below
/// them at its own indent, with the open folder's row highlighted.
///
/// A row click opens that folder in the grid and selects it, and the create
/// dialog's target folder follows that selection. The caret opens and closes
/// the row's children. A dropped tile moves its file into the row's folder,
/// except on the extensions side, which takes no drops at all. A row's menu is
/// the container's: make an asset in that folder, or open it in the file
/// manager. The spare space below the rows offers the same for the open
/// folder.
pub fn assets_tree(
    ui: &mut egui::Ui,
    snapshot: &EditorSnapshot,
    browser: &mut ProjectBrowser,
    selection: &mut EditorSelection,
    dialog: &mut Option<AssetDialog>,
    pending: &mut PendingEditorCommands,
    overlay_regions: &mut Vec<ShellRect>,
) {
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for root in browser::ROOTS {
                // Both roots sit at the panel's own level: every extension's
                // resources are listed beside the project's tree, not inside
                // it.
                let root_row = widgets::record_response(
                    ElementRole::ListRow,
                    Some(root.label),
                    ui.selectable_label(
                        browser.folder == root.key,
                        icons::rich(icons::Icon::Folder, root.label),
                    ),
                );
                if root_row.clicked() {
                    browser.open(root.key);
                }
                if let Some(dragged) = root_row.dnd_release_payload::<String>() {
                    if !root.read_only {
                        if let Some(to) = assets::drop_destination(&dragged, root.key) {
                            assets::queue_move(pending, &dragged, &to);
                        }
                    }
                }
                kit::tooltip::on_hover_text(
                    root_row,
                    if root.read_only {
                        "The extensions' resources: listed and inspected, never written"
                    } else {
                        "The project's asset root"
                    },
                );
                folder_tree_rows(
                    ui,
                    &snapshot.assets,
                    browser,
                    selection,
                    dialog,
                    pending,
                    overlay_regions,
                    snapshot,
                    root.key,
                    1,
                );
            }
            // The spare space under the rows opens the same container menu,
            // for the folder the grid has open.
            let spare_space_rect = ui.available_rect_before_wrap();
            let spare_space_response = ui.interact(
                spare_space_rect,
                ui.id().with("pill_editor_shell.assets_tree_space"),
                egui::Sense::click(),
            );
            let open_folder = browser.folder.clone();
            context_menu(
                "assets tree",
                &spare_space_response,
                overlay_regions,
                &mut |ui| {
                    asset_container_menu(ui, snapshot, selection, dialog, pending, &open_folder);
                },
            );
        });
}

/// Draws one level of the folder tree: a row per folder directly under
/// `parent` and, for each row the tree shows expanded, that row's own
/// children under it.
#[allow(clippy::too_many_arguments)]
pub fn folder_tree_rows(
    ui: &mut egui::Ui,
    assets: &[AssetListing],
    browser: &mut ProjectBrowser,
    selection: &mut EditorSelection,
    dialog: &mut Option<AssetDialog>,
    pending: &mut PendingEditorCommands,
    overlay_regions: &mut Vec<ShellRect>,
    snapshot: &EditorSnapshot,
    parent: &str,
    depth: usize,
) {
    for folder in browser::child_folders(assets, parent) {
        let key = folder.key();
        let path = key.as_str();
        let read_only = folder.read_only;
        let expanded = browser.is_expanded(path);
        let has_children = !browser::child_folders(assets, path).is_empty();
        let mut caret_clicked = false;
        let mut row_clicked = false;
        let mut dropped_asset = None;
        ui.horizontal(|ui| {
            ui.add_space(ASSETS_TREE_INDENT * depth as f32);
            if has_children {
                let icon = if expanded {
                    icons::Icon::CaretDown
                } else {
                    icons::Icon::CaretRight
                };
                let caret = egui::RichText::new(icon.glyph().to_string())
                    .family(egui::FontFamily::Name(icons::FAMILY.into()))
                    .size(ASSETS_TREE_CARET_SIZE);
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
                ui.add_space(ASSETS_TREE_CARET_WIDTH);
            }
            let folder_label = browser::file_name(path);
            let label = widgets::record_response(
                ElementRole::ListRow,
                Some(folder_label),
                ui.selectable_label(
                    browser.folder == path,
                    icons::rich(icons::Icon::Folder, folder_label),
                ),
            );
            if label.clicked() {
                row_clicked = true;
            }
            // The row is a container: its menu makes an asset inside that
            // folder, or opens the folder in the file manager.
            context_menu("assets tree", &label, overlay_regions, &mut |ui| {
                asset_container_menu(ui, snapshot, selection, dialog, pending, path);
            });
            // A module's resource tree takes no drops, because nothing may be
            // written into it.
            if let Some(dragged) = label.dnd_release_payload::<String>() {
                if !read_only {
                    dropped_asset = Some(dragged);
                }
            }
            let row_rect = label.rect;
            kit::tooltip::on_hover_text(label, path);
            remember_tree_row_rect(browser, path, row_rect);
        });
        if caret_clicked {
            browser.toggle_expanded(path);
        }
        if row_clicked {
            browser.open(path);
            select_asset(selection, path);
        }
        if let Some(dragged) = dropped_asset {
            if let Some(to) = assets::drop_destination(&dragged, path) {
                assets::queue_move(pending, &dragged, &to);
            }
        }
        if expanded {
            folder_tree_rows(
                ui,
                assets,
                browser,
                selection,
                dialog,
                pending,
                overlay_regions,
                snapshot,
                path,
                depth + 1,
            );
        }
    }
}

/// Draws the path strip over the grid: the asset root, then one segment per
/// part of the open folder. Every segment but the last is a link, so one
/// click moves back up to that ancestor.
pub fn assets_path_bar(ui: &mut egui::Ui, browser: &mut ProjectBrowser) {
    ui.horizontal(|ui| {
        let segments = browser::breadcrumb(&browser.folder);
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
                browser.open(path);
            }
        }
    });
}

/// Draws the strip under the grid: how many items the open folder lists
/// directly, and the tile size slider, which resizes every tile as it moves.
pub fn assets_zoom_bar(ui: &mut egui::Ui, assets: &[AssetListing], browser: &mut ProjectBrowser) {
    ui.horizontal(|ui| {
        let item_count = browser::children(assets, &browser.folder).len();
        ui.label(egui::RichText::new(format!("{item_count} items")).weak());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let mut tile_size = f64::from(browser.tile_size);
            let tile_size_slider = widgets::record_response(
                ElementRole::Slider,
                Some("tile size"),
                ui.add(
                    slider::ValueSlider::new(
                        &mut tile_size,
                        f64::from(*browser::TILE_SIZE_RANGE.start())
                            ..=f64::from(*browser::TILE_SIZE_RANGE.end()),
                    )
                    .with_max_decimals(0)
                    .show_value(false)
                    .with_width(ui.spacing().slider_width),
                ),
            );
            browser.tile_size = tile_size as f32;
            kit::tooltip::on_hover_text(tile_size_slider, "Tile size");
        });
    });
}

/// Draws the open folder's tiles: its folders first, then its files, each an
/// icon with its own name under it. The pane below the last row takes a
/// dropped tile into the open folder, and a right-click there opens the
/// container menu of the open folder.
pub fn assets_grid(
    ui: &mut egui::Ui,
    snapshot: &EditorSnapshot,
    browser: &mut ProjectBrowser,
    writes: &mut AssetTileWrites<'_>,
) {
    let cell = egui::vec2(
        browser.tile_size + ASSETS_TILE_GAP,
        browser.tile_size + ASSETS_TILE_LABEL_HEIGHT,
    );
    let open_folder = browser.folder.clone();
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // The gap lives inside each cell, so the tiles sit edge to edge.
            // egui's item spacing would add a gutter between tiles and push a
            // full row's last column past the pane's width.
            ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
            let column_count = browser::tile_columns(ui.available_width(), cell.x);
            let child_rows = browser::children(&snapshot.assets, &open_folder);
            // Step 1: claim the pane behind the tiles. A right-click anywhere
            // the tiles do not cover - the gap after a row's last tile, the
            // space under the last row, whatever a short folder leaves -
            // opens the container menu, and a tile dropped there moves into
            // the open folder. Tiles register after this claim, so a tile sits
            // on top and its own menu wins.
            //
            // The claimed rectangle reaches past the visible pane down to the
            // last row: a folder with more rows than the panel shows keeps its
            // lower rows outside the scroll area's visible slice, and a gap in
            // one of those rows has to answer too.
            let pane_rect = ui.available_rect_before_wrap();
            let row_count = child_rows.len().div_ceil(column_count.max(1));
            let covered_rect = egui::Rect::from_min_size(
                pane_rect.min,
                egui::vec2(
                    pane_rect.width().max(column_count as f32 * cell.x),
                    pane_rect.height().max(row_count as f32 * cell.y),
                ),
            );
            let pane_response = ui.interact(
                covered_rect,
                ui.id().with("pill_editor_shell.assets_pane"),
                egui::Sense::click_and_drag(),
            );
            remember_pane_rect(browser, covered_rect);
            if let Some(dragged) = pane_response.dnd_release_payload::<String>() {
                if let Some(to) = assets::drop_destination(&dragged, &open_folder) {
                    assets::queue_move(writes.pending, &dragged, &to);
                }
            }
            context_menu(
                "assets",
                &pane_response,
                writes.overlay_regions,
                &mut |ui| {
                    asset_container_menu(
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
                        asset_tile(ui, entry, cell, browser, snapshot, writes);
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
    use crate::shell::assets_tiles::ASSETS_TILE_REVEAL_STROKE_WIDTH;
    use crate::shell::test_support::*;
    use pill_engine::Engine;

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

    #[test]
    fn the_assets_panel_wraps_a_long_tile_caption_and_queues_nothing() {
        let engine = Engine::new();
        let mut snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0, &[], Vec::new());
        snapshot.assets = browser_fixture();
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
                        reveal: &mut RevealSession::default(),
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

    /// A focus request's reveal outlines the asset's tile in the selection
    /// colour, scrolling it into view once, and the selection stays where it
    /// was.
    #[test]
    fn a_flashing_asset_tile_is_outlined_and_the_selection_stays() {
        let engine = Engine::new();
        let mut snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0, &[], Vec::new());
        snapshot.assets = browser_fixture();
        let mut browser = ProjectBrowser::default();
        assert!(browser.open("models"));
        let mut selection = EditorSelection::default();
        let mut dialog: Option<AssetDialog> = None;
        let mut pending = PendingEditorCommands::default();
        let mut drag_out: Option<String> = None;
        let mut regions = Vec::new();
        let mut previews = pill_editor_core::session::PreviewStates::default();
        let mut reveal = RevealSession::default();
        reveal.start(
            RevealTarget::Asset("models/cube.obj".to_string()),
            pill_core::platform::Instant::now(),
        );
        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let mut strokes = Vec::new();
        for _ in 0..2 {
            let mut frame_output = egui_context.run_ui(egui::RawInput::default(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let mut writes = AssetTileWrites {
                        selection: &mut selection,
                        dialog: &mut dialog,
                        pending: &mut pending,
                        overlay_regions: &mut regions,
                        drag_out: &mut drag_out,
                        previews: &mut previews,
                        unsaved_paths: &[],
                        reveal: &mut reveal,
                        placements: &mut PlacementHost {
                            commands: &[],
                            states: &pill_editor_core::placements::CommandStates::default(),
                            draws: &pill_editor_core::placements::CommandDraws::default(),
                            invocations: &mut Vec::new(),
                        },
                    };
                    assets_grid(ui, &snapshot, &mut browser, &mut writes);
                });
            });
            frame_output.textures_delta.clear();
            strokes = collect_painted_stroke_rects(&frame_output.shapes);
        }
        let corners = browser
            .tile_rects
            .iter()
            .find(|(path, _)| path == "models/cube.obj")
            .map(|(_, corners)| *corners)
            .expect("the tile records its rectangle");
        let tile_rect = egui::Rect::from_min_max(
            egui::pos2(corners[0], corners[1]),
            egui::pos2(corners[2], corners[3]),
        );
        assert!(
            strokes.iter().any(
                |(rect, width)| *rect == tile_rect && *width == ASSETS_TILE_REVEAL_STROKE_WIDTH
            ),
            "the flashing tile is outlined: {strokes:?} against {tile_rect:?}"
        );
        assert_eq!(
            selection.asset, None,
            "the reveal leaves the selection alone"
        );
        assert!(
            reveal
                .current
                .as_ref()
                .expect("the flash still runs")
                .has_scrolled,
            "the reveal scrolled its tile into view"
        );
    }
}
