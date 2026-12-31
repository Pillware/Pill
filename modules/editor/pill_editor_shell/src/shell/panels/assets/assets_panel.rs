//! The Assets tab: the folder tree, the open folder's grid, and the bars
//! around them.
//!
//! # Responsibilities
//!
//! - [`draw_assets_panel`]: the tab's body and the panes inside it.
//! - [`draw_assets_tree`], [`draw_tree_heading`], [`draw_folder_tree_rows`] and
//!   [`draw_tree_row`]: the two roots' headings, the folders and files below
//!   them, their carets and the drag targets.
//! - [`draw_assets_path_bar`], [`draw_assets_zoom_bar`] and
//!   [`draw_assets_grid`]: the path strip with the count of entries, the item
//!   count with the tile size slider and the button that switches between tiles
//!   and a list, and the tiles or list rows.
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
/// left, and on the right the open folder's path over a grid of tiles. The
/// panes reach the tab's edges, with one line between them.
///
/// A tile dragged onto a folder row or a folder tile moves the file into that
/// folder. A folder's menu, and the empty space around the tiles, offer the
/// container menu: make an asset in that folder, or open the folder in the
/// file manager. A file's menu renames it, deletes it, shows it in the file
/// manager and copies its path.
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
    // panes are laid out inside this rectangle, which reaches past the tab's
    // padding to its edges. Whatever they leave bare - the path bar, the strip
    // beside the zoom bar, the space below the last tile - belongs to no widget
    // of its own. A right-click there opens the open
    // folder's container menu, the same one the grid's spare space offers. A
    // tile dropped there moves into the open folder.
    //
    // The tree, the tiles and every control register after this claim, so
    // their own menus and clicks win wherever they cover it.
    let tab_padding = f32::from(style::editor_tokens().dock.tab_body_padding);
    let padded_rect = ui.available_rect_before_wrap();
    ui.advance_cursor_after_rect(padded_rect);
    let tab_body_rect = padded_rect.expand(tab_padding);
    let mut body_ui = ui.new_child(egui::UiBuilder::new().max_rect(tab_body_rect));
    body_ui.set_clip_rect(ui.clip_rect().expand(tab_padding));
    let ui = &mut body_ui;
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
    // Step 3: draw the panes, with one line where two of them meet. The
    // container menu and a file's menu hold every action, so the bars carry no
    // buttons.
    let pane_line = egui::Stroke::new(assets_metrics.line_width, style::control());
    let tree_pane = egui::Panel::left("pill_editor_shell.assets_tree")
        .resizable(true)
        .show_separator_line(false)
        .frame(egui::Frame::NONE)
        .default_size(assets_metrics.tree_width)
        .size_range(assets_metrics.tree_width_min..=assets_metrics.tree_width_max)
        .show(ui, |ui| {
            draw_assets_tree(ui, snapshot, browser, writes);
        });
    let path_pane = egui::Panel::top("pill_editor_shell.assets_path")
        .show_separator_line(false)
        .frame(egui::Frame::NONE)
        .exact_size(assets_metrics.path_bar_height)
        .show(ui, |ui| {
            draw_assets_path_bar(ui, browser, snapshot.assets.len());
        });
    let zoom_pane = egui::Panel::bottom("pill_editor_shell.assets_zoom")
        .show_separator_line(false)
        .frame(egui::Frame::NONE)
        .exact_size(assets_metrics.zoom_bar_height)
        .show(ui, |ui| {
            draw_assets_zoom_bar(ui, snapshot, browser, writes.pending);
        });
    let grid_frame = egui::Frame::NONE.inner_margin(egui::Margin::symmetric(
        assets_metrics.grid_side_padding,
        assets_metrics.grid_top_padding,
    ));
    egui::CentralPanel::default()
        .frame(grid_frame)
        .show(ui, |ui| {
            draw_assets_grid(ui, snapshot, browser, writes, reveal);
            if browser.is_file_hovering
                && !assets::is_read_only_key(&snapshot.assets, &browser.folder)
            {
                paint_drop_strip(ui, &browser.folder);
            }
        });
    let half_line_width = assets_metrics.line_width * 0.5;
    let tree_rect = tree_pane.response.rect;
    let path_rect = path_pane.response.rect;
    let zoom_rect = zoom_pane.response.rect;
    ui.painter().vline(
        tree_rect.right() - half_line_width,
        tree_rect.y_range(),
        pane_line,
    );
    ui.painter().hline(
        path_rect.x_range(),
        path_rect.bottom() - half_line_width,
        pane_line,
    );
    ui.painter().hline(
        zoom_rect.x_range(),
        zoom_rect.top() + half_line_width,
        pane_line,
    );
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

/// Draws the Assets tab's tree: the panel's two roots (the project's assets
/// and the extensions' read-only resources) as headings, then every folder and
/// file below them at its own indent. The current item's row is highlighted.
///
/// A click on a folder opens it in the grid and selects it, and the create
/// dialog's target folder follows that selection. A click on a file opens its
/// folder and selects the file. The caret opens and closes a folder's rows. A
/// dropped tile moves its file into the row's folder; the extensions side takes
/// no drops at all.
///
/// A folder's menu is the container menu: make an asset in that folder, or open
/// it in the file manager. A file's menu is its tile's. The spare space below
/// the rows offers the container menu for the open folder.
pub fn draw_assets_tree(
    ui: &mut egui::Ui,
    snapshot: &EditorSnapshot,
    browser: &mut ProjectBrowser,
    writes: &mut AssetTileWrites<'_>,
) {
    let assets_metrics = style::editor_tokens().assets;
    let current_path = find_current_tree_path(browser, writes.selection);
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // The rows are drawn edge to edge, so a guide line runs unbroken
            // from one to the next.
            ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
            ui.add_space(assets_metrics.tree_padding);
            for (root_index, root) in browser::ROOTS.iter().enumerate() {
                if root_index > 0 {
                    ui.add_space(assets_metrics.tree_heading_gap);
                }
                // Both roots sit at the panel's own level: every extension's
                // resources are listed beside the project's tree, not inside
                // it.
                let heading_response = draw_tree_heading(ui, root, browser.folder == root.key);
                if heading_response.clicked() {
                    browser.open_folder(root.key);
                }
                accept_asset_drop(&heading_response, root.key, root.read_only, writes.pending);
                tooltip::on_hover_text(
                    heading_response,
                    if root.read_only {
                        "The extensions' resources: listed and inspected, never written"
                    } else {
                        "The project's asset root"
                    },
                );
                draw_folder_tree_rows(
                    ui,
                    snapshot,
                    browser,
                    writes,
                    root.key,
                    &current_path,
                    &mut Vec::new(),
                );
            }
            ui.add_space(assets_metrics.tree_padding);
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
        });
}

/// Returns the path of the row the tree highlights: the selected asset while
/// its folder is the open one and shows its rows, and the open folder
/// otherwise.
pub fn find_current_tree_path(browser: &ProjectBrowser, selection: &EditorSelection) -> String {
    let is_open_folder_expanded = browser::ROOTS.iter().any(|root| root.key == browser.folder)
        || browser.is_folder_expanded(&browser.folder);
    selection
        .asset_path()
        .filter(|asset_path| {
            is_open_folder_expanded && browser::split_parent_folder(asset_path) == browser.folder
        })
        .unwrap_or(&browser.folder)
        .to_owned()
}

/// Draws one root of the tree as a small heading in capitals. A root is always
/// open, so it has no caret. `is_open` lights the root the grid lists.
pub fn draw_tree_heading(
    ui: &mut egui::Ui,
    root: &browser::AssetRoot,
    is_open: bool,
) -> egui::Response {
    let assets_metrics = style::editor_tokens().assets;
    let (heading_rect, allocated_heading) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), assets_metrics.tree_heading_height),
        egui::Sense::click(),
    );
    let heading_response =
        widgets::record_response(ElementRole::ListRow, Some(root.label), allocated_heading);
    paint_tree_drop_target(ui, &heading_response, root.key, root.read_only);
    let heading_font =
        style::resolve_named_text_style(ui.style(), style::SECTION_HEADING_TEXT_STYLE)
            .resolve(ui.style());
    let heading_color = if is_open || heading_response.hovered() {
        style::text_strong()
    } else {
        style::text_muted()
    };
    let heading_format = egui::TextFormat {
        extra_letter_spacing: style::editor_tokens().section.heading_letter_spacing,
        ..egui::TextFormat::simple(heading_font, heading_color)
    };
    let heading_galley = ui
        .painter()
        .layout_job(egui::text::LayoutJob::single_section(
            root.label.to_uppercase(),
            heading_format,
        ));
    ui.painter().galley(
        egui::pos2(
            heading_rect.left() + assets_metrics.tree_heading_indent,
            heading_rect.center().y - heading_galley.size().y * 0.5,
        ),
        heading_galley,
        heading_color,
    );
    heading_response
}

/// Gives a tree row the selection tint and the active border while an asset
/// that fits into its folder is dragged over it.
pub fn paint_tree_drop_target(
    ui: &egui::Ui,
    row_response: &egui::Response,
    folder_path: &str,
    read_only: bool,
) {
    if is_fitting_asset_over(row_response, folder_path, read_only) {
        ui.painter()
            .rect_filled(row_response.rect, 0.0, style::selection());
        paint_folder_drop_border(ui, row_response.rect, egui::CornerRadius::ZERO);
    }
}

/// Draws one level of the tree: a row for each folder and file directly under
/// `parent_folder_path`, folders first, each followed by the rows of its own
/// when the tree shows it expanded.
///
/// `ancestor_paths` holds the folders between the root and this level, outermost
/// first; each one's guide line is drawn beside these rows. `current_path` is
/// the highlighted row's.
pub fn draw_folder_tree_rows(
    ui: &mut egui::Ui,
    snapshot: &EditorSnapshot,
    browser: &mut ProjectBrowser,
    writes: &mut AssetTileWrites<'_>,
    parent_folder_path: &str,
    current_path: &str,
    ancestor_paths: &mut Vec<String>,
) {
    for listing in browser::list_children(&snapshot.assets, parent_folder_path) {
        let row_path = listing.key().to_string();
        let is_folder = browser::is_folder(listing);
        let is_expanded = is_folder && browser.is_folder_expanded(&row_path);
        let mark = if !is_folder {
            TreeRowMark::FileIcon(asset_icon(listing, &snapshot.icons))
        } else if browser::list_children(&snapshot.assets, &row_path).is_empty() {
            TreeRowMark::Empty
        } else {
            TreeRowMark::Caret { is_expanded }
        };
        let row_outcome = draw_tree_row(
            ui,
            &TreeRow {
                path: &row_path,
                is_read_only: listing.read_only,
                is_folder,
                mark,
                ancestor_paths,
                current_path,
            },
        );
        let row_response = row_outcome.response;
        // A folder's menu makes an asset inside it, or opens it in the file
        // manager. A file's menu acts on the selected file.
        if row_response.secondary_clicked() && !is_folder {
            select_asset(writes.selection, &row_path);
        }
        open_context_menu(
            "assets tree",
            &row_response,
            writes.overlay_regions,
            &mut |ui| {
                if is_folder {
                    draw_asset_container_menu(
                        ui,
                        snapshot,
                        writes.selection,
                        writes.dialog,
                        writes.pending,
                        &row_path,
                    );
                } else {
                    draw_asset_menu_items(
                        ui,
                        snapshot,
                        writes.selection,
                        writes.dialog,
                        writes.pending,
                        writes.placements,
                    );
                }
            },
        );
        if is_folder {
            // A module's resource tree takes no drops, because nothing may be
            // written into it.
            accept_asset_drop(&row_response, &row_path, listing.read_only, writes.pending);
            remember_tree_row_rect(browser, &row_path, row_response.rect);
        }
        if row_outcome.is_caret_clicked {
            browser.toggle_folder_expansion(&row_path);
        } else if row_response.clicked() {
            let opened_folder = if is_folder {
                row_path.as_str()
            } else {
                parent_folder_path
            };
            browser.open_folder(opened_folder);
            select_asset(writes.selection, &row_path);
        }
        tooltip::on_hover_text(row_response, &row_path);
        if is_expanded {
            ancestor_paths.push(row_path.clone());
            draw_folder_tree_rows(
                ui,
                snapshot,
                browser,
                writes,
                &row_path,
                current_path,
                ancestor_paths,
            );
            ancestor_paths.pop();
        }
    }
}

/// What stands before a tree row's name.
#[derive(Clone, Copy, Debug)]
pub enum TreeRowMark {
    /// The caret of a folder that holds something.
    Caret {
        /// Whether the folder's rows are shown.
        is_expanded: bool,
    },
    /// The type icon of a file.
    FileIcon(icons::Icon),
    /// Nothing: a folder that holds nothing.
    Empty,
}

/// One row of the tree, as [`draw_tree_row`] draws it.
pub struct TreeRow<'a> {
    /// The path of the folder or file.
    pub path: &'a str,
    /// Whether the row belongs to a tree nothing may be written into.
    pub is_read_only: bool,
    /// Whether the row is a folder, which takes a dropped asset.
    pub is_folder: bool,
    /// What stands before the name.
    pub mark: TreeRowMark,
    /// The folders between the root and the row, outermost first.
    pub ancestor_paths: &'a [String],
    /// The path of the highlighted row.
    pub current_path: &'a str,
}

/// What one tree row reports for a frame.
pub struct TreeRowOutcome {
    /// The whole row's response.
    pub response: egui::Response,
    /// Whether the click landed on the row's caret.
    pub is_caret_clicked: bool,
}

/// Draws one folder or file row across the tree: a guide line per folder it is
/// in, its caret or type icon and its name, a file's with its extension muted
/// after it. The current row takes the selection
/// colours, and the line of the folder that holds it is drawn brighter.
pub fn draw_tree_row(ui: &mut egui::Ui, tree_row: &TreeRow<'_>) -> TreeRowOutcome {
    let assets_metrics = style::editor_tokens().assets;
    let (row_name, extension) = if tree_row.is_folder {
        (browser::split_file_name(tree_row.path), "")
    } else {
        browser::split_asset_name(tree_row.path)
    };
    let is_current = tree_row.path == tree_row.current_path;
    // Step 1: Claim the row, then its caret over it, so a press on the caret
    // folds the row instead of opening the folder.
    let (row_rect, allocated_row) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), assets_metrics.tree_row_height),
        egui::Sense::click(),
    );
    let row_response =
        widgets::record_response(ElementRole::ListRow, Some(row_name), allocated_row);
    let compute_slot_left = |level: usize| {
        row_rect.left()
            + assets_metrics.tree_first_indent
            + assets_metrics.tree_indent * level as f32
    };
    let slot_left = compute_slot_left(tree_row.ancestor_paths.len());
    let slot_rect = egui::Rect::from_min_size(
        egui::pos2(slot_left, row_rect.top()),
        egui::vec2(assets_metrics.tree_caret_width, row_rect.height()),
    );
    let caret_response = matches!(tree_row.mark, TreeRowMark::Caret { .. }).then(|| {
        widgets::record_response(
            ElementRole::Button,
            None,
            ui.interact(
                slot_rect,
                ui.id().with(("assets_tree_caret", tree_row.path)),
                egui::Sense::click(),
            ),
        )
    });
    // Step 2: The row's fill, then the guide lines over it.
    if is_current {
        style::paint_selected_row(ui, row_rect);
    } else if ui.rect_contains_pointer(row_rect) {
        ui.painter()
            .rect_filled(row_rect, 0.0, style::panel_raised());
    }
    if tree_row.is_folder {
        paint_tree_drop_target(ui, &row_response, tree_row.path, tree_row.is_read_only);
    }
    let current_folder = browser::split_parent_folder(tree_row.current_path);
    for (level, ancestor_path) in tree_row.ancestor_paths.iter().enumerate() {
        let guide_color = if ancestor_path == current_folder {
            assets_metrics.tree_guide_current
        } else {
            assets_metrics.tree_guide
        };
        ui.painter().vline(
            compute_slot_left(level) + assets_metrics.tree_caret_width * 0.5,
            row_rect.y_range(),
            egui::Stroke::new(assets_metrics.line_width, style::to_egui_color(guide_color)),
        );
    }
    // Step 3: The caret or the type icon, then the name.
    let mark_color = if is_current || caret_response.as_ref().is_some_and(egui::Response::hovered) {
        style::text_strong()
    } else {
        style::text_muted()
    };
    let icon_metrics = style::icon_metrics();
    let shown_mark = match tree_row.mark {
        TreeRowMark::Caret { is_expanded: true } => {
            Some((icons::Icon::CaretDown, icon_metrics.caret))
        }
        TreeRowMark::Caret { is_expanded: false } => {
            Some((icons::Icon::CaretRight, icon_metrics.caret))
        }
        TreeRowMark::FileIcon(icon) => Some((icon, icon_metrics.field)),
        TreeRowMark::Empty => None,
    };
    if let Some((icon, icon_size)) = shown_mark {
        icons::paint_duotone(
            ui.painter(),
            egui::Rect::from_center_size(slot_rect.center(), egui::Vec2::splat(icon_size)),
            icon,
            mark_color,
        );
    }
    let name_left = slot_rect.right() + assets_metrics.tree_part_gap;
    let name_right = (row_rect.right() - assets_metrics.tree_row_right_padding).max(name_left);
    let name_color = if is_current {
        style::text_strong()
    } else {
        style::text()
    };
    let mut name_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(egui::Rect::from_x_y_ranges(
                name_left..=name_right,
                row_rect.y_range(),
            ))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let name_layout_job = build_asset_name_layout(
        row_name,
        extension,
        &egui::FontSelection::Default.resolve(name_ui.style()),
        name_color,
    );
    name_ui.add(
        egui::Label::new(name_layout_job)
            .selectable(false)
            .truncate()
            .show_tooltip_when_elided(false),
    );
    TreeRowOutcome {
        response: row_response,
        is_caret_clicked: caret_response.is_some_and(|caret| caret.clicked()),
    }
}

/// Draws the path strip above the grid: the asset root, then one segment per
/// part of the open folder, and `entry_count`, how many entries the whole
/// listing holds, at the right end. Every segment but the last is a link, so
/// one click moves back up to that ancestor.
pub fn draw_assets_path_bar(ui: &mut egui::Ui, browser: &mut ProjectBrowser, entry_count: usize) {
    let assets_metrics = style::editor_tokens().assets;
    let bar_size = egui::vec2(ui.available_width(), assets_metrics.path_bar_height);
    let (bar_rect, _) = ui.allocate_exact_size(bar_size, egui::Sense::hover());
    let count_galley = ui.painter().layout_no_wrap(
        format!("{entry_count} entries"),
        egui::TextStyle::Small.resolve(ui.style()),
        style::text_muted(),
    );
    let count_left = bar_rect.right() - assets_metrics.bar_padding - count_galley.size().x;
    let count_top = bar_rect.center().y - count_galley.size().y * 0.5;
    ui.painter().galley(
        egui::pos2(count_left, count_top),
        count_galley,
        style::text_muted(),
    );
    // The segments are cut before the count, so a deep path never covers it.
    let segments_rect = egui::Rect::from_min_max(
        egui::pos2(
            bar_rect.left() + assets_metrics.path_bar_left_padding,
            bar_rect.top(),
        ),
        egui::pos2(count_left - assets_metrics.path_part_gap, bar_rect.bottom()),
    );
    let mut segments_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(segments_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    segments_ui.set_clip_rect(ui.clip_rect().intersect(segments_rect));
    segments_ui.spacing_mut().item_spacing.x = assets_metrics.path_part_gap;
    let segments = browser::build_breadcrumb(&browser.folder);
    let last_segment_index = segments.len().saturating_sub(1);
    for (index, (path, label)) in segments.iter().enumerate() {
        if index > 0 {
            let (chevron_rect, _) = segments_ui.allocate_exact_size(
                egui::Vec2::splat(assets_metrics.path_chevron_size),
                egui::Sense::hover(),
            );
            icons::paint_duotone(
                segments_ui.painter(),
                chevron_rect,
                icons::Icon::CaretRight,
                style::line_strong(),
            );
        }
        if draw_path_segment(&mut segments_ui, label, index == last_segment_index).clicked() {
            browser.open_folder(path);
        }
    }
}

/// Draws one folder of the path bar. The open folder's name is strong and takes
/// no press; an ancestor's is muted and lights up under the pointer.
pub fn draw_path_segment(ui: &mut egui::Ui, label: &str, is_open_folder: bool) -> egui::Response {
    let assets_metrics = style::editor_tokens().assets;
    let name_galley = ui.painter().layout_no_wrap(
        label.to_owned(),
        egui::TextStyle::Body.resolve(ui.style()),
        style::text_muted(),
    );
    let segment_size = name_galley.size() + egui::vec2(assets_metrics.path_name_padding * 2.0, 0.0);
    let sense = if is_open_folder {
        egui::Sense::hover()
    } else {
        egui::Sense::click()
    };
    let (segment_rect, segment_response) = ui.allocate_exact_size(segment_size, sense);
    let is_lit = !is_open_folder && segment_response.hovered();
    if is_lit {
        ui.painter().rect_filled(
            segment_rect,
            egui::CornerRadius::same(assets_metrics.path_name_corner_radius),
            style::control(),
        );
    }
    let name_color = if is_open_folder || is_lit {
        style::text_strong()
    } else {
        style::text_muted()
    };
    ui.painter().galley_with_override_text_color(
        segment_rect.min + egui::vec2(assets_metrics.path_name_padding, 0.0),
        name_galley,
        name_color,
    );
    if is_open_folder {
        segment_response
    } else {
        widgets::record_response(ElementRole::Button, Some(label), segment_response)
    }
}

/// Draws the strip under the grid: how many items the open folder lists
/// directly, the button that switches between tiles and a list, and the tile
/// size slider, which resizes every tile as it moves.
///
/// The switch queues an editor setting, so the choice survives a restart. The
/// slider is disabled while the list shows, because it sizes only tiles.
pub fn draw_assets_zoom_bar(
    ui: &mut egui::Ui,
    snapshot: &EditorSnapshot,
    browser: &mut ProjectBrowser,
    pending: &mut PendingEditorCommands,
) {
    let is_list_view = snapshot.editor_settings.assets_list_view;
    let assets_metrics = style::editor_tokens().assets;
    let bar_size = egui::vec2(ui.available_width(), assets_metrics.zoom_bar_height);
    let (bar_rect, _) = ui.allocate_exact_size(bar_size, egui::Sense::hover());
    let mut bar_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(bar_rect.shrink2(egui::vec2(assets_metrics.bar_padding, 0.0)))
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    bar_ui.spacing_mut().item_spacing.x = assets_metrics.zoom_part_gap;
    // Step 1: The slider, at the right end.
    let mut tile_size = f64::from(browser.tile_size_points);
    let tile_size_slider = bar_ui
        .add_enabled_ui(!is_list_view, |ui| {
            ui.spacing_mut().interact_size.y = assets_metrics.zoom_slider_height;
            ui.add(
                slider::ValueSlider::new(
                    &mut tile_size,
                    f64::from(*browser::TILE_SIZE_RANGE_POINTS.start())
                        ..=f64::from(*browser::TILE_SIZE_RANGE_POINTS.end()),
                )
                .with_max_decimals(0)
                .with_value_text_shown(false)
                .with_width(assets_metrics.zoom_slider_width),
            )
        })
        .inner;
    browser.tile_size_points = tile_size as f32;
    tooltip::on_hover_text(
        widgets::record_response(ElementRole::Slider, Some("tile size"), tile_size_slider),
        "Tile size",
    );
    // Step 2: The switch, which carries the icon of the view a click opens.
    let (view_icon, view_tooltip) = if is_list_view {
        (icons::Icon::GridFour, "Show as tiles")
    } else {
        (icons::Icon::ListBullets, "Show as list")
    };
    let view_button = icons::IconButton::new(view_icon, "")
        .fixed_size(egui::Vec2::splat(assets_metrics.view_button_size))
        .icon_size(assets_metrics.view_icon_size);
    let view_response = tooltip::on_hover_text(
        icons::add_icon_button(&mut bar_ui, view_button),
        view_tooltip,
    );
    if view_response.clicked() {
        let shows_list_next = !is_list_view;
        pending.push(vec![EditorCommand::SetEditorSettings {
            values: vec![(
                editor_settings::ASSETS_LIST_VIEW_KEY.to_string(),
                shows_list_next.to_string(),
            )],
        }]);
    }
    // Step 3: The count, in the room that is left.
    let item_count = browser::list_children(&snapshot.assets, &browser.folder).len();
    let count_text = if item_count == 1 {
        "1 item".to_owned()
    } else {
        format!("{item_count} items")
    };
    bar_ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.add(
            egui::Label::new(
                egui::RichText::new(count_text)
                    .small()
                    .color(style::text_muted()),
            )
            .truncate(),
        );
    });
}

/// Draws the open folder's entries, its folders first and then its files: as
/// tiles, each an icon with its own name under it, or as a list with one entry
/// per row, as the editor settings ask. The pane below the last row takes a
/// dropped tile into the open folder, and a right-click there opens the
/// container menu of the open folder.
pub fn draw_assets_grid(
    ui: &mut egui::Ui,
    snapshot: &EditorSnapshot,
    browser: &mut ProjectBrowser,
    writes: &mut AssetTileWrites<'_>,
    reveal: &mut RevealSession,
) {
    let is_list_view = snapshot.editor_settings.assets_list_view;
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
            // Each cell holds its own padding, so the tiles sit edge to edge.
            // egui's item spacing would add a gutter between tiles and push a
            // full row's last column past the pane's width.
            ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
            let (cell_size, column_count) = if is_list_view {
                let row_height = style::editor_tokens().assets.list_row_height;
                (egui::vec2(ui.available_width(), row_height), 1)
            } else {
                let tile_size = measure_tile_size(browser.tile_size_points);
                let tile_column_count =
                    browser::compute_tile_column_count(ui.available_width(), tile_size.x);
                (tile_size, tile_column_count)
            };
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
                ui.label(
                    egui::RichText::new("This folder is empty")
                        .small()
                        .color(style::text_muted()),
                );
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

    /// The tree highlights the selected file while its folder shows its rows,
    /// and the open folder when the file's row is hidden.
    #[test]
    fn the_tree_highlights_the_selected_file_or_its_folder() {
        let mut browser = ProjectBrowser::default();
        assert!(browser.open_folder("models"));
        let mut selection = EditorSelection::default();
        select_asset(&mut selection, "models/cube.obj");
        assert_eq!(find_current_tree_path(&browser, &selection), "models");
        browser.toggle_folder_expansion("models");
        assert_eq!(
            find_current_tree_path(&browser, &selection),
            "models/cube.obj"
        );
        assert!(browser.open_folder(""));
        assert_eq!(find_current_tree_path(&browser, &selection), "");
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
                    draw_assets_tree(ui, &snapshot, &mut browser, &mut writes);
                    draw_assets_path_bar(ui, &mut browser, snapshot.assets.len());
                    draw_assets_zoom_bar(ui, &snapshot, &mut browser, writes.pending);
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
                    "a_name_that_is_much_too_long_for_a_tile",
                    ".png",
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

    /// Runs one pass of the zoom bar and the grid over the `models` folder and
    /// returns the texts it painted.
    fn run_browser_pass(
        egui_context: &egui::Context,
        events: Vec<egui::Event>,
        snapshot: &EditorSnapshot,
        browser: &mut ProjectBrowser,
        selection: &mut EditorSelection,
        pending: &mut PendingEditorCommands,
    ) -> Vec<(String, egui::Rect)> {
        let raw_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(480.0, 320.0),
            )),
            events,
            ..Default::default()
        };
        let mut frame_output = egui_context.run_ui(raw_input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                draw_assets_zoom_bar(ui, snapshot, browser, pending);
                let mut writes = AssetTileWrites {
                    selection: &mut *selection,
                    dialog: &mut None,
                    pending: &mut *pending,
                    overlay_regions: &mut Vec::new(),
                    drag_out: &mut None,
                    previews: &mut pill_editor_core::session::PreviewStates::default(),
                    placements: &mut PlacementHost {
                        commands: &[],
                        states: &pill_editor_core::placements::CommandStates::default(),
                        draws: &pill_editor_core::placements::CommandDraws::default(),
                        invocations: &mut Vec::new(),
                    },
                };
                draw_assets_grid(
                    ui,
                    snapshot,
                    browser,
                    &mut writes,
                    &mut RevealSession::default(),
                );
            });
        });
        frame_output.textures_delta.clear();
        collect_painted_texts(&frame_output.shapes)
    }

    /// The list gives every entry a row of its own as wide as the pane, with
    /// the name and its extension at the left, and a click on a row selects its
    /// asset as a click on a tile does.
    #[test]
    fn the_list_view_draws_full_width_rows_that_select_on_click() {
        let engine = Engine::new();
        let mut snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        snapshot.assets = browser_fixture();
        snapshot.editor_settings.assets_list_view = true;
        let mut browser = ProjectBrowser::default();
        assert!(browser.open_folder("models"));
        let mut selection = EditorSelection::default();
        let mut pending = PendingEditorCommands::default();
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut painted_texts = Vec::new();
        for _ in 0..2 {
            painted_texts = run_browser_pass(
                &egui_context,
                Vec::new(),
                &snapshot,
                &mut browser,
                &mut selection,
                &mut pending,
            );
        }
        let find_row_rect = |key: &str| {
            browser
                .tile_rects
                .get(&key.to_string())
                .expect("the row records its rectangle")
        };
        let folder_rect = find_row_rect("models/nested");
        let file_rect = find_row_rect("models/cube.obj");
        assert_eq!(folder_rect.x_range(), file_rect.x_range());
        assert_eq!(folder_rect.bottom(), file_rect.top());
        let find_text_rect = |text: &str| {
            painted_texts
                .iter()
                .find(|(painted_text, _)| painted_text == text)
                .unwrap_or_else(|| panic!("{text} is not painted: {painted_texts:?}"))
                .1
        };
        assert!(file_rect.contains_rect(find_text_rect("cube.obj")));
        assert!(folder_rect.contains_rect(find_text_rect("nested")));
        for event in click_events_at(file_rect.center()) {
            run_browser_pass(
                &egui_context,
                vec![event],
                &snapshot,
                &mut browser,
                &mut selection,
                &mut pending,
            );
        }
        assert_eq!(selection.asset_path(), Some("models/cube.obj"));
    }

    /// A tile keeps a short extension beside the name, and moves one that does
    /// not fit there onto the second row as a whole.
    #[test]
    fn a_tile_never_breaks_inside_an_extension_that_fits_a_row() {
        let engine = Engine::new();
        let mut snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        snapshot.assets = browser_fixture();
        let mut render_pass_listing = snapshot
            .assets
            .iter()
            .find(|listing| listing.path == "models/cube.obj")
            .expect("the fixture holds the mesh")
            .clone();
        render_pass_listing.path = "models/shadow.render_pass".to_string();
        snapshot.assets.push(render_pass_listing);
        let mut browser = ProjectBrowser::default();
        assert!(browser.open_folder("models"));
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let painted_texts = run_browser_pass(
            &egui_context,
            Vec::new(),
            &snapshot,
            &mut browser,
            &mut EditorSelection::default(),
            &mut PendingEditorCommands::default(),
        );
        for expected_text in ["cube.obj", "shadow\n.render_pass"] {
            assert!(
                painted_texts.iter().any(|(text, _)| text == expected_text),
                "{expected_text:?} is not painted: {painted_texts:?}"
            );
        }
    }

    /// The button beside the slider queues the setting for the view that is
    /// not showing.
    #[test]
    fn the_view_button_queues_the_other_view() {
        let engine = Engine::new();
        let mut snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        snapshot.assets = browser_fixture();
        let assets_metrics = style::editor_tokens().assets;
        for is_list_view in [false, true] {
            snapshot.editor_settings.assets_list_view = is_list_view;
            let mut pending = PendingEditorCommands::default();
            let egui_context = egui::Context::default();
            style::apply_current_theme(&egui_context);
            let mut bar_rect = egui::Rect::NOTHING;
            let mut draw_bar = |events: Vec<egui::Event>| {
                run_pass_with(&egui_context, events, &mut |ui| {
                    bar_rect = egui::Rect::from_min_size(
                        ui.available_rect_before_wrap().min,
                        egui::vec2(ui.available_width(), assets_metrics.zoom_bar_height),
                    );
                    draw_assets_zoom_bar(
                        ui,
                        &snapshot,
                        &mut ProjectBrowser::default(),
                        &mut pending,
                    );
                });
                bar_rect
            };
            let drawn_bar_rect = draw_bar(Vec::new());
            let button_center = egui::pos2(
                drawn_bar_rect.right()
                    - assets_metrics.bar_padding
                    - assets_metrics.zoom_slider_width
                    - assets_metrics.zoom_part_gap
                    - assets_metrics.view_button_size * 0.5,
                drawn_bar_rect.center().y,
            );
            for event in click_events_at(button_center) {
                draw_bar(vec![event]);
            }
            let [batch] = pending.batches.as_slice() else {
                panic!("one click queues one batch: {:?}", pending.batches);
            };
            let [EditorCommand::SetEditorSettings { values }] = batch.commands.as_slice() else {
                panic!("the batch writes the setting: {batch:?}");
            };
            assert_eq!(
                values.as_slice(),
                [(
                    editor_settings::ASSETS_LIST_VIEW_KEY.to_string(),
                    (!is_list_view).to_string()
                )]
            );
        }
    }
}
