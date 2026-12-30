//! The Assets tab's tiles: what a tile draws, the menus it offers and the
//! create and rename dialog.
//!
//! # Responsibilities
//!
//! - [`draw_asset_tile`]: one grid tile or list row - its content, the highlight
//!   behind a selected or hovered one, and the clicks, menu and drags it answers.
//! - [`paint_tile_content`] and [`paint_list_row_content`]: the preview or icon
//!   and the name of a tile and of a list row.
//! - [`asset_icon`], [`asset_type_icon`], [`build_asset_name_layout`] and
//!   [`tile_name_layout_job`]: the icon a row draws and the layout of its name.
//! - [`draw_asset_menu_items`], [`draw_asset_path_menu_items`] and
//!   [`draw_asset_container_menu`]: the menus a file tile and a container offer.
//! - [`draw_asset_dialog_window`]: the create and rename dialogs.
//! - [`remember_tile_rect`], [`remember_tree_row_rect`] and
//!   [`remember_pane_rect`]: the rectangles a test suite aims a drag or a
//!   right-click at.
//! - [`accept_asset_drop`]: queues the move a dropped tile asks for, unless
//!   the target folder names a read-only tree.
//! - [`AssetTileWrites`]: the handles a tile writes through.
//! - [`measure_tile_size`]: the cell a tile of one width takes.
//!
//! # Design
//!
//! The globs below are absolute paths, so a patch crate resolves them too.

// Current crate
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
use pill_editor_shell::shell::*;

// =============================================================================
// Constants
// =============================================================================

/// The rows a tile's name may wrap to before it gets an ellipsis; Unity's tiles
/// use two.
pub const ASSETS_TILE_LABEL_MAX_ROW_COUNT: usize = 2;

// =============================================================================
// Types
// =============================================================================

/// What a tile or a list row shows of one entry, whichever of the two it is.
pub struct AssetCellContent<'a> {
    /// The entry's name: a file's without its extension.
    pub shown_name: &'a str,
    /// The file's extension with its dot, drawn muted after the name. Empty for
    /// a folder and for a file without one.
    pub extension: &'a str,
    /// The icon of the entry's type.
    pub icon: icons::Icon,
    /// The rendered preview, once one exists.
    pub preview: Option<&'a egui::TextureHandle>,
    /// The colour of the name and the icon.
    pub color: egui::Color32,
    /// Whether the file is refused for its guid, which draws a warning.
    pub has_guid_conflict: bool,
}

/// The handles a grid tile writes through: the selection a click moves, the
/// dialog a menu entry opens, the commands it queues, the regions an open menu
/// marks as the UI's, the path a drag out reports and the previews it draws.
/// One bundle keeps [`draw_asset_tile`]'s argument count within clippy's limit.
pub struct AssetTileWrites<'a> {
    /// The shared selection the tile's clicks move.
    pub selection: &'a mut EditorSelection,
    /// The create/rename dialog the tile's menu can open.
    pub dialog: &'a mut Option<AssetDialog>,
    /// The recorded file commands the tile's menu queues.
    pub pending: &'a mut PendingEditorCommands,
    /// The regions an open menu marks so a click inside is never a scene pick.
    pub overlay_regions: &'a mut Vec<ShellRect>,
    /// The asset path a drag just took out of the window: the shell writes it
    /// once and the executable starts the system's drag with it.
    pub drag_out: &'a mut Option<String>,
    /// The preview state of every tile. A tile draws a texture when one exists
    /// and its type icon otherwise, and records itself as drawn so the
    /// executable asks only for the previews that are on screen.
    pub previews: &'a mut pill_editor_core::session::PreviewStates,
    /// The commands modules placed in an asset file's menu.
    pub placements: &'a mut PlacementHost<'a>,
}

// =============================================================================
// Free Functions
// =============================================================================

/// Logs a tile's rectangle each time it moves, so a test suite can drag a file
/// onto a drop target (an Inspector asset row, a folder) without reading
/// pixels.
pub fn remember_tile_rect(browser: &mut ProjectBrowser, asset_path: &str, tile_rect: egui::Rect) {
    let Some(logged_rect) = log_rect_once(
        &mut browser.tile_rects,
        true,
        asset_path.to_owned(),
        tile_rect,
        false,
    ) else {
        return;
    };
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        path = asset_path,
        min_x = logged_rect.min.x,
        min_y = logged_rect.min.y,
        max_x = logged_rect.max.x,
        max_y = logged_rect.max.y,
        "assets tile rect"
    );
}

/// Logs a folder tree row's rectangle each time it moves, keyed by the folder,
/// so a test suite can right-click the row without reading pixels.
pub fn remember_tree_row_rect(
    browser: &mut ProjectBrowser,
    folder_path: &str,
    row_rect: egui::Rect,
) {
    let Some(logged_rect) = log_rect_once(
        &mut browser.tree_rects,
        true,
        folder_path.to_owned(),
        row_rect,
        false,
    ) else {
        return;
    };
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        path = folder_path,
        min_x = logged_rect.min.x,
        min_y = logged_rect.min.y,
        max_x = logged_rect.max.x,
        max_y = logged_rect.max.y,
        "assets tree row rect"
    );
}

/// Logs the grid pane's rectangle each time it moves: the area where a
/// right-click on empty space opens the container menu.
pub fn remember_pane_rect(browser: &mut ProjectBrowser, pane_rect: egui::Rect) {
    let Some(logged_rect) = log_rect_once(&mut browser.pane_rect, true, (), pane_rect, false)
    else {
        return;
    };
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        min_x = logged_rect.min.x,
        min_y = logged_rect.min.y,
        max_x = logged_rect.max.x,
        max_y = logged_rect.max.y,
        "assets pane rect"
    );
}

/// Returns whether an asset dragged over `response` can move into
/// `destination_folder_path`. The answer is false for a read-only folder and
/// for an asset that already lives in that folder.
pub fn is_fitting_asset_over(
    response: &egui::Response,
    destination_folder_path: &str,
    read_only: bool,
) -> bool {
    !read_only
        && response
            .dnd_hover_payload::<String>()
            .is_some_and(|dragged_asset| {
                assets::resolve_drop_destination(&dragged_asset, destination_folder_path).is_some()
            })
}

/// Paints the solid border of a folder row or tile a fitting asset is over.
pub fn paint_folder_drop_border(
    ui: &egui::Ui,
    folder_rect: egui::Rect,
    corner_radius: egui::CornerRadius,
) {
    ui.painter().rect_stroke(
        folder_rect,
        corner_radius,
        egui::Stroke::new(
            style::editor_tokens().field.border_width,
            outline::select_drop_border_color(true),
        ),
        egui::StrokeKind::Inside,
    );
}

/// Queues the move a tile dropped on `response` asks for, unless
/// `destination_folder_path` names a read-only tree.
pub fn accept_asset_drop(
    response: &egui::Response,
    destination_folder_path: &str,
    read_only: bool,
    pending: &mut PendingEditorCommands,
) {
    if let Some(dragged_asset) = response.dnd_release_payload::<String>() {
        accept_dropped_asset(&dragged_asset, destination_folder_path, read_only, pending);
    }
}

/// Queues the move of `dragged_asset_path` into `destination_folder_path`,
/// unless the folder is read-only or the asset already lives there.
pub fn accept_dropped_asset(
    dragged_asset_path: &str,
    destination_folder_path: &str,
    read_only: bool,
    pending: &mut PendingEditorCommands,
) {
    if read_only {
        return;
    }
    if let Some(to) = assets::resolve_drop_destination(dragged_asset_path, destination_folder_path)
    {
        assets::queue_move(pending, dragged_asset_path, &to);
    }
}

/// Returns the cell a tile `tile_width` points wide takes: its icon, the lines
/// of its name and the padding around them.
pub fn measure_tile_size(tile_width: f32) -> egui::Vec2 {
    let assets_metrics = style::editor_tokens().assets;
    let name_height =
        assets_metrics.tile_label_line_height * ASSETS_TILE_LABEL_MAX_ROW_COUNT as f32;
    egui::vec2(
        tile_width,
        tile_width * assets_metrics.tile_icon_ratio
            + assets_metrics.tile_label_gap
            + name_height
            + assets_metrics.tile_vertical_padding * 2.0,
    )
}

/// Draws one entry of the open folder in a cell of `cell_size`: a grid tile, or
/// a list row while the editor settings ask for the list. Both get the same
/// highlight when selected or hovered, and answer the same clicks, menu and
/// drags. A double click opens a folder, or a scene in the editor.
pub fn draw_asset_tile(
    ui: &mut egui::Ui,
    row: &AssetListing,
    cell_size: egui::Vec2,
    browser: &mut ProjectBrowser,
    snapshot: &EditorSnapshot,
    writes: &mut AssetTileWrites<'_>,
    tile_flash: Option<(&mut RevealFlash, f32)>,
) {
    let assets_metrics = style::editor_tokens().assets;
    // Step 1: claim the cell, remember its rectangle, and paint the highlight
    // a selected or hovered tile gets.
    let (tile_rect, tile_response) =
        ui.allocate_exact_size(cell_size, egui::Sense::click_and_drag());
    let asset_key = row.key();
    let response = widgets::record_response(
        ElementRole::Tile,
        Some(browser::split_file_name(&asset_key)),
        tile_response,
    );
    remember_tile_rect(browser, &asset_key, tile_rect);
    let visuals = ui.visuals().clone();
    let selected = writes.selection.asset_path() == Some(asset_key.as_str());
    let is_drop_target =
        browser::is_folder(row) && is_fitting_asset_over(&response, &asset_key, row.read_only);
    if selected || is_drop_target || response.hovered() {
        let tile_fill = if selected || is_drop_target {
            visuals.selection.bg_fill
        } else {
            style::panel_raised()
        };
        ui.painter()
            .rect_filled(tile_rect, assets_metrics.tile_corner_radius, tile_fill);
    }
    if is_drop_target {
        paint_folder_drop_border(ui, tile_rect, assets_metrics.tile_corner_radius.into());
    }
    // Step 2: draw the entry's content in the look the editor settings ask for.
    let content_color = if selected {
        style::text_strong()
    } else {
        visuals.text_color()
    };
    let preview_texture = writes.previews.get_ready_texture(&asset_key).cloned();
    writes.previews.push_visible(&asset_key);
    let (shown_name, extension) = if browser::is_folder(row) {
        (browser::split_file_name(&asset_key), "")
    } else {
        browser::split_asset_name(&asset_key)
    };
    // A file refused for its guid carries a warning; the tooltip says why.
    let guid_conflict = assets::describe_guid_conflict(row);
    let content = AssetCellContent {
        shown_name,
        extension,
        icon: asset_icon(row, &snapshot.icons),
        preview: preview_texture.as_ref(),
        color: content_color,
        has_guid_conflict: guid_conflict.is_some(),
    };
    if snapshot.editor_settings.assets_list_view {
        paint_list_row_content(ui, tile_rect, &content);
    } else {
        paint_tile_content(ui, tile_rect, &content);
    }
    // A reveal flashes the tile a focus request named: it is scrolled into
    // view once and outlined in the selection colour, faded as the flash runs
    // out. The selection stays where it was.
    if let Some((flash, part_left)) = tile_flash {
        if matches!(&flash.target, RevealTarget::Asset(target) if *target == asset_key) {
            paint_reveal_flash(
                ui,
                &response,
                flash,
                part_left,
                tile_rect,
                assets_metrics.tile_corner_radius.into(),
            );
        }
    }
    // Step 3: answer the clicks - select the row, open a folder, open a scene.
    if response.clicked() {
        select_asset(writes.selection, &asset_key);
    }
    if response.double_clicked() && browser::is_folder(row) {
        browser.open_folder(&asset_key);
    }
    // A scene tile opens on the second click, like a document elsewhere. It
    // queues the File menu's Open Scene command, so a click and the menu share
    // one implementation.
    if response.double_clicked()
        && !browser::is_folder(row)
        && row.path.to_ascii_lowercase().ends_with(".scene")
    {
        let scene_open_command = pill_editor_core::editor_state::EditorCommand::SceneOpen {
            path: row.path.clone(),
        };
        writes.pending.push(vec![scene_open_command]);
    }
    // Step 4: select the tile on a right-click, then open its menu. A folder
    // tile offers the container's menu; a file tile offers the file's.
    if response.secondary_clicked() {
        select_asset(writes.selection, &asset_key);
    }
    open_context_menu(
        "assets tile",
        &response,
        writes.overlay_regions,
        &mut |ui| {
            if browser::is_folder(row) {
                draw_asset_container_menu(
                    ui,
                    snapshot,
                    writes.selection,
                    writes.dialog,
                    writes.pending,
                    &asset_key,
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
    // Step 5: carry the tile. A folder tile is a drop target, and every writable
    // tile is a drag source, so a file moves by dragging its tile onto a
    // folder. A module's folder takes no drop, because nothing may be written
    // into it.
    if browser::is_folder(row) {
        accept_asset_drop(&response, &asset_key, row.read_only, writes.pending);
    }
    // A module's file is not a drag source either: the payload would name a
    // path that no file command may change.
    if !row.read_only {
        response.dnd_set_drag_payload(asset_key.clone());
    }
    // A file dragged past the window edge leaves the editor: the tile reports
    // its path once and the executable starts the system drag. Once the pointer
    // has left the window its release never arrives, so a drag out looks like
    // "button still down, no pointer position".
    if response.dragged() && writes.drag_out.is_none() && !browser::is_folder(row) {
        let pointer_left_window =
            ui.input(|input| input.pointer.any_down() && input.pointer.hover_pos().is_none());
        if pointer_left_window {
            *writes.drag_out = Some(row.path.clone());
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                path = row.path.as_str(),
                "drag out requested"
            );
        }
    }
    let hover_text = match guid_conflict {
        Some(conflict_description) => format!("{asset_key}\n{conflict_description}"),
        None => asset_key,
    };
    tooltip::on_hover_text(response, hover_text.as_str());
}

/// Paints a grid tile's content into `tile_rect`: the preview or the type icon,
/// and the wrapped name under it.
///
/// A finished preview fills the tile's picture area. The type icon stays in the
/// preview's bottom-left corner, so a person still sees what the file is; until
/// a preview exists, the icon alone is drawn.
pub fn paint_tile_content(ui: &egui::Ui, tile_rect: egui::Rect, content: &AssetCellContent<'_>) {
    let assets_metrics = style::editor_tokens().assets;
    let icon_side_points = tile_rect.width() * assets_metrics.tile_icon_ratio;
    let icon_rect = egui::Rect::from_min_size(
        egui::pos2(
            tile_rect.center().x - icon_side_points * 0.5,
            tile_rect.min.y + assets_metrics.tile_vertical_padding,
        ),
        egui::Vec2::splat(icon_side_points),
    );
    match content.preview {
        Some(preview) => {
            let preview_rect = paint_preview(ui, icon_rect, preview);
            let badge_size = style::icon_metrics().asset_badge;
            let badge_rect = egui::Rect::from_min_size(
                egui::pos2(preview_rect.min.x, preview_rect.max.y - badge_size),
                egui::Vec2::splat(badge_size),
            );
            icons::paint_duotone(ui.painter(), badge_rect, content.icon, content.color);
        }
        None => icons::paint_duotone(ui.painter(), icon_rect, content.icon, content.color),
    }
    // The warning takes the corner opposite the type icon's.
    if content.has_guid_conflict {
        let badge_size = style::icon_metrics().asset_badge;
        let conflict_badge_rect = egui::Rect::from_min_size(
            egui::pos2(icon_rect.max.x - badge_size, icon_rect.min.y),
            egui::Vec2::splat(badge_size),
        );
        icons::paint_duotone(
            ui.painter(),
            conflict_badge_rect,
            icons::Icon::Warning,
            style::warning(),
        );
    }
    // An extension that does not fit beside the name goes whole onto the second
    // row, because the wrap would otherwise break inside it.
    let name_font = egui::TextStyle::Small.resolve(ui.style());
    let row_width = tile_rect.width() - assets_metrics.tile_side_padding * 2.0;
    let measure_width = |text: &str| {
        ui.painter()
            .layout_no_wrap(text.to_string(), name_font.clone(), content.color)
            .size()
            .x
    };
    let name_width = measure_width(content.shown_name);
    let extension_width = measure_width(content.extension);
    let is_extension_on_second_row = name_width + extension_width > row_width
        && name_width <= row_width
        && extension_width <= row_width;
    let extension_text = if is_extension_on_second_row {
        format!("\n{}", content.extension)
    } else {
        content.extension.to_string()
    };
    let name_layout_job = tile_name_layout_job(
        content.shown_name,
        &extension_text,
        &name_font,
        content.color,
        row_width,
    );
    let name_galley = ui.painter().layout_job(name_layout_job);
    let name_origin = egui::pos2(
        tile_rect.center().x,
        icon_rect.max.y + assets_metrics.tile_label_gap,
    );
    ui.painter().galley(name_origin, name_galley, content.color);
}

/// Paints a list row's content into `row_rect`: the preview or the type icon at
/// the left and the name beside it, on one line, with an ellipsis when it does
/// not fit.
pub fn paint_list_row_content(ui: &egui::Ui, row_rect: egui::Rect, content: &AssetCellContent<'_>) {
    let assets_metrics = style::editor_tokens().assets;
    let content_rect = row_rect.shrink2(egui::vec2(assets_metrics.list_row_side_padding, 0.0));
    // Step 1: the picture, which is too small to carry a type badge.
    let icon_rect = egui::Align2::LEFT_CENTER.align_size_within_rect(
        egui::Vec2::splat(assets_metrics.list_icon_size),
        content_rect,
    );
    match content.preview {
        Some(preview) => {
            paint_preview(ui, icon_rect, preview);
        }
        None => icons::paint_duotone(ui.painter(), icon_rect, content.icon, content.color),
    }
    // Step 2: the warning of a file refused for its guid, at the right edge.
    let mut name_right = content_rect.right();
    if content.has_guid_conflict {
        let conflict_badge_rect = egui::Align2::RIGHT_CENTER.align_size_within_rect(
            egui::Vec2::splat(style::icon_metrics().asset_badge),
            content_rect,
        );
        icons::paint_duotone(
            ui.painter(),
            conflict_badge_rect,
            icons::Icon::Warning,
            style::warning(),
        );
        name_right = conflict_badge_rect.left() - assets_metrics.list_part_gap;
    }
    // Step 3: the name, in the room the picture and the warning leave.
    let name_left = icon_rect.right() + assets_metrics.list_part_gap;
    let mut name_layout_job = build_asset_name_layout(
        content.shown_name,
        content.extension,
        &egui::TextStyle::Small.resolve(ui.style()),
        content.color,
    );
    name_layout_job.wrap =
        egui::text::TextWrapping::truncate_at_width((name_right - name_left).max(0.0));
    let name_galley = ui.painter().layout_job(name_layout_job);
    let name_top = content_rect.center().y - name_galley.size().y * 0.5;
    ui.painter()
        .galley(egui::pos2(name_left, name_top), name_galley, content.color);
}

/// Paints `preview` as large as `picture_rect` allows without stretching it,
/// centred there, and returns the rectangle it covers.
pub fn paint_preview(
    ui: &egui::Ui,
    picture_rect: egui::Rect,
    preview: &egui::TextureHandle,
) -> egui::Rect {
    let preview_size = preview.size_vec2();
    let preview_scale =
        (picture_rect.width() / preview_size.x).min(picture_rect.height() / preview_size.y);
    let preview_rect =
        egui::Rect::from_center_size(picture_rect.center(), preview_size * preview_scale);
    ui.painter().image(
        preview.id(),
        preview_rect,
        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
        egui::Color32::WHITE,
    );
    preview_rect
}

/// Returns the icon a row's tile draws.
///
/// A folder gets the folder icon. Any other row first asks its asset type: the
/// icon the registry declares, then the one the type's last name segment
/// names. If that is still the plain file icon, the extension decides between
/// image, model, code and plain file.
pub fn asset_icon(row: &AssetListing, icons_declared: &editor_icons::IconRegistry) -> icons::Icon {
    if browser::is_folder(row) {
        return icons::Icon::Folder;
    }
    let type_icon = asset_type_icon(icons_declared, row.kind.text());
    if !matches!(type_icon, icons::Icon::File) {
        return type_icon;
    }
    let extension = row
        .path
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "png" | "jpg" | "jpeg" | "bmp" | "tga" | "hdr" => icons::Icon::Image,
        "obj" | "gltf" | "glb" => icons::Icon::Cube,
        "hlsl" | "wgsl" | "glsl" | "frag" | "vert" | "comp" => icons::Icon::Code,
        _ => icons::Icon::File,
    }
}

/// Returns the icon for an asset type. The type's declared icon wins; without
/// one, the last type-name segment names a fixed icon.
///
/// A tile of that type, an Inspector asset row and an asset-reference field all
/// draw it, so a declared type looks the same in all of them.
pub fn asset_type_icon(
    icons_declared: &editor_icons::IconRegistry,
    asset_type: &str,
) -> icons::Icon {
    if let Some(icon) = icons_declared.find_icon(asset_type) {
        return icon;
    }
    match asset_type.rsplit("::").next().unwrap_or(asset_type) {
        "Mesh" => icons::Icon::Cube,
        "Texture" => icons::Icon::Image,
        "Material" => icons::Icon::Sphere,
        "Shader" => icons::Icon::Code,
        "RenderPass" => icons::Icon::Cards,
        // The Scene tab's own icon.
        "Scene" => icons::Icon::GridFour,
        "ThemeOverrides" => icons::Icon::Palette,
        _ => icons::Icon::File,
    }
}

/// Returns the layout of an asset's name in `name_color` followed by its
/// `extension` in the muted text colour. The caller sets how the text wraps.
pub fn build_asset_name_layout(
    asset_name: &str,
    extension: &str,
    name_font: &egui::FontId,
    name_color: egui::Color32,
) -> egui::text::LayoutJob {
    let mut layout_job = egui::text::LayoutJob::default();
    for (text, text_color) in [(asset_name, name_color), (extension, style::text_muted())] {
        if !text.is_empty() {
            layout_job.append(
                text,
                0.0,
                egui::TextFormat::simple(name_font.clone(), text_color),
            );
        }
    }
    layout_job
}

/// Returns the layout job for a tile's name and its muted `extension`.
///
/// The name wraps to [`ASSETS_TILE_LABEL_MAX_ROW_COUNT`] rows at
/// `wrap_width_points` points, and breaks inside a word when it must (a long
/// file name has no spaces). An ellipsis marks the text the last row cuts off.
/// Each row is centred on the point the name is painted at.
pub fn tile_name_layout_job(
    tile_name: &str,
    extension: &str,
    name_font: &egui::FontId,
    name_color: egui::Color32,
    wrap_width_points: f32,
) -> egui::text::LayoutJob {
    let mut job = build_asset_name_layout(tile_name, extension, name_font, name_color);
    job.wrap.max_width = wrap_width_points;
    job.halign = egui::Align::Center;
    for text_section in &mut job.sections {
        text_section.format.line_height =
            Some(style::editor_tokens().assets.tile_label_line_height);
    }
    job.wrap.max_rows = ASSETS_TILE_LABEL_MAX_ROW_COUNT;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('…');
    job
}

/// Draws the menu the selected file offers: rename, the rows about its path
/// ([`draw_asset_path_menu_items`]) and delete, then the commands modules placed
/// in a file's menu for this asset's extension. Creating an asset belongs to a
/// container's menu ([`draw_asset_container_menu`]).
///
/// A module's file may not be written, so its menu holds the path rows alone.
pub fn draw_asset_menu_items(
    ui: &mut egui::Ui,
    snapshot: &EditorSnapshot,
    selection: &EditorSelection,
    dialog: &mut Option<AssetDialog>,
    pending: &mut PendingEditorCommands,
    placements: &mut PlacementHost<'_>,
) {
    let Some(asset_key) = selection.asset_path() else {
        return;
    };
    if assets::is_read_only_key(&snapshot.assets, asset_key) {
        draw_asset_path_menu_items(ui, pending, asset_key);
        return;
    }
    let rename_row = MenuRow::new("Rename Asset...").with_icon(icons::Icon::PencilSimple);
    if add_menu_row(ui, rename_row).clicked() {
        assets::open_rename_dialog(dialog, selection, &snapshot.assets);
        ui.close();
    }
    add_menu_separator(ui);
    draw_asset_path_menu_items(ui, pending, asset_key);
    add_menu_separator(ui);
    let delete_row = MenuRow::new("Delete Asset")
        .with_icon(icons::Icon::Trash)
        .with_enabled(assets::can_delete_selected_asset(
            selection,
            &snapshot.assets,
        ))
        .with_destructive_look();
    if add_menu_row(ui, delete_row).clicked() {
        assets::delete_selected_asset(pending, selection, &snapshot.assets);
        ui.close();
    }
    // The commands modules placed in a file's menu, for the extension of the
    // file this menu belongs to.
    let Some(extension) = std::path::Path::new(asset_key)
        .extension()
        .and_then(std::ffi::OsStr::to_str)
        .map(|extension| format!(".{}", extension.to_lowercase()))
    else {
        return;
    };
    let command_target = CommandTarget::Asset(asset_key.to_string());
    let ui_slot = UiSlot::asset_context_menu(&extension);
    placements.draw_menu_section(ui, &ui_slot, &command_target, &|slot| {
        slot.matches_extension(&extension)
    });
}

/// Draws the menu rows about where the file `asset_key` is: show it in the
/// system's file manager, and copy its path below the asset root or its full
/// path. Nothing here changes the file.
pub fn draw_asset_path_menu_items(
    ui: &mut egui::Ui,
    pending: &mut PendingEditorCommands,
    asset_key: &str,
) {
    let reveal_row = MenuRow::new("Show in File Explorer").with_icon(icons::Icon::FolderOpen);
    if add_menu_row(ui, reveal_row).clicked() {
        pending.reveal_asset(asset_key);
        pill_core::debug!(
            target: telemetry_target::EDITOR,
            path = asset_key,
            "reveal queued"
        );
        ui.close();
    }
    for (row_label, path_form) in [
        ("Copy Relative Path", AssetPathForm::Relative),
        ("Copy Absolute Path", AssetPathForm::Absolute),
    ] {
        let copy_row = MenuRow::new(row_label).with_icon(icons::Icon::Copy);
        if add_menu_row(ui, copy_row).clicked() {
            pending.copy_asset_path(asset_key, path_form);
            ui.close();
        }
    }
}

/// Draws the menu a container offers: the grid's empty strip and a folder tile.
/// A folder can have an asset created in it and can be opened in the system's
/// file manager.
///
/// A module's folder can be opened but not written into: its resources are
/// shown and inspected, but no new asset is created in it.
pub fn draw_asset_container_menu(
    ui: &mut egui::Ui,
    snapshot: &EditorSnapshot,
    selection: &EditorSelection,
    dialog: &mut Option<AssetDialog>,
    pending: &mut PendingEditorCommands,
    folder_path: &str,
) {
    if !assets::is_read_only_key(&snapshot.assets, folder_path)
        && add_menu_row(
            ui,
            MenuRow::new("Create New Asset...").with_icon(icons::Icon::Plus),
        )
        .clicked()
    {
        assets::open_create_dialog(
            dialog,
            selection,
            &snapshot.assets,
            &snapshot.standalone_types,
        );
        ui.close();
    }
    let reveal_row =
        MenuRow::new("Open Folder in File Explorer").with_icon(icons::Icon::FolderOpen);
    if add_menu_row(ui, reveal_row).clicked() {
        pending.reveal_asset(folder_path.to_owned());
        pill_core::debug!(
            target: telemetry_target::EDITOR,
            path = folder_path,
            "reveal queued"
        );
        ui.close();
    }
}

/// Draws the create or rename dialog over the dock while one is open.
///
/// The create dialog lists the live standalone types and a name field; the
/// rename dialog shows the current path and the new name. Their buttons run the
/// shared submit helpers, which queue the recorded batch and close the dialog.
///
/// Public because the generated hot patch for [`run_frame`] calls it through
/// the package path.
///
/// While the dialog is open, its rectangle joins the frame's overlay regions.
/// A click on a button or in its name field therefore belongs to the dialog
/// and never becomes a scene pick behind it.
pub fn draw_asset_dialog_window(
    egui_context: &egui::Context,
    dialog: &mut Option<AssetDialog>,
    pending: &mut PendingEditorCommands,
    snapshot: &EditorSnapshot,
    overlay_regions: &mut Vec<ShellRect>,
) {
    let Some(current_dialog) = dialog.as_ref() else {
        return;
    };
    // Step 1: work out the title from the collision, then draw the dialog's
    // body and its buttons. When the name already exists, the same window adds
    // a warning and the keep-the-guid checkbox, and its submit button reads
    // Replace.
    let collision_path =
        assets::find_create_collision(current_dialog, &snapshot.standalone_types, &snapshot.assets);
    let (title, submit_label) = match current_dialog {
        AssetDialog::Create { .. } if collision_path.is_some() => ("Replace Asset", "Replace"),
        AssetDialog::Create { .. } => ("Create Asset", "Create"),
        AssetDialog::Rename { .. } => ("Rename Asset", "Rename"),
    };
    let mut submit_pressed = false;
    let mut cancel_pressed = false;
    let dialog_window = DialogWindow::new(egui::Id::new("pill_editor_shell.asset_dialog"), title);
    let is_close_clicked = draw_dialog_window(
        egui_context,
        &dialog_window,
        overlay_regions,
        &mut |ui| {
            let Some(current_dialog) = dialog.as_mut() else {
                return;
            };
            match current_dialog {
                AssetDialog::Create {
                    folder,
                    type_name,
                    name,
                    kind,
                    overwrite,
                } => {
                    ui.label(format!(
                        "In res{}{}",
                        if folder.is_empty() { "" } else { "/" },
                        folder
                    ));
                    ui.separator();
                    if snapshot.standalone_types.is_empty() {
                        ui.label("No asset types are loaded.");
                    }
                    for standalone_type in &snapshot.standalone_types {
                        let chosen = *type_name == standalone_type.type_name;
                        let marker = if chosen { ">" } else { " " };
                        let option_label = format!(
                            "{marker} {} (.{})",
                            standalone_type.display_name, standalone_type.extension
                        );
                        if widgets::record_response(
                            ElementRole::ListRow,
                            Some(option_label.as_str()),
                            ui.selectable_label(chosen, option_label.as_str()),
                        )
                        .clicked()
                        {
                            *type_name = standalone_type.type_name.clone();
                        }
                    }
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.label("Name");
                        let name_field_response = ui.text_edit_singleline(name);
                        widgets::record_response(
                            ElementRole::TextField,
                            Some("name"),
                            name_field_response,
                        );
                    });
                    if *kind != assets::CreateKind::Asset {
                        ui.label(
                            egui::RichText::new(match kind {
                                assets::CreateKind::EmptyScene => {
                                    "Creates an empty scene and opens it."
                                }
                                assets::CreateKind::SaveWorld => {
                                    "Writes the current world to this file."
                                }
                                assets::CreateKind::Asset => "",
                            })
                            .weak()
                            .italics(),
                        );
                    }
                    if let Some(path) = collision_path.as_deref() {
                        ui.separator();
                        ui.label(
                            egui::RichText::new(format!("{path} already exists."))
                                .color(style::warning()),
                        );
                        let mut keep_existing_guid = overwrite.unwrap_or(true);
                        // Taking the keep-the-guid default sets `overwrite` as
                        // soon as the warning appears, so it is never left
                        // unset. Ticking or unticking the checkbox sets it
                        // again. An unset `overwrite` would make the queued
                        // create fail with "already exists", the refusal this
                        // warning exists to avoid.
                        if overwrite.is_none() {
                            *overwrite = Some(keep_existing_guid);
                        }
                        let keep_checkbox_response = widgets::record_response(
                            ElementRole::Checkbox,
                            Some("Keep the existing guid"),
                            check_box::add_check_box(
                                ui,
                                &mut keep_existing_guid,
                                "Keep the existing guid",
                            ),
                        );
                        if tooltip::on_hover_text(
                            keep_checkbox_response,
                            "Other assets that reference this one stay valid. Untick to write a fresh guid.",
                        )
                        .changed()
                        {
                            *overwrite = Some(keep_existing_guid);
                        }
                    }
                }
                AssetDialog::Rename { from, name } => {
                    ui.label(format!("Rename {from}"));
                    ui.separator();
                    ui.label("New name");
                    let rename_field_response = ui.text_edit_singleline(name);
                    widgets::record_response(
                        ElementRole::TextField,
                        Some("new name"),
                        rename_field_response,
                    );
                    ui.label(
                        egui::RichText::new("The file keeps its extension.")
                            .weak()
                            .italics(),
                    );
                }
            }
            ui.separator();
            // Submit comes first, so the dialog's main action is the first
            // button in reading order.
            let dialog_buttons = [PromptButton::new(submit_label), PromptButton::new("Cancel")];
            match draw_prompt_buttons(ui, &dialog_buttons) {
                Some(0) => submit_pressed = true,
                Some(_) => cancel_pressed = true,
                None => {}
            }
        },
    );
    // Step 2: run the answer the buttons recorded.
    if submit_pressed {
        match dialog.as_ref() {
            Some(AssetDialog::Create { .. }) => {
                assets::submit_create_dialog(dialog, pending);
            }
            Some(AssetDialog::Rename { .. }) => {
                assets::submit_rename_dialog(dialog, pending);
            }
            None => {}
        }
    }
    if cancel_pressed || is_close_clicked {
        assets::cancel_dialog(dialog);
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// The extension follows the name in the muted colour, and an entry without
    /// one is the name alone.
    #[test]
    fn an_asset_name_is_followed_by_its_muted_extension() {
        let name_font = egui::FontId::default();
        let layout_job = build_asset_name_layout("cube", ".obj", &name_font, style::text());
        assert_eq!(layout_job.text, "cube.obj");
        let section_colors: Vec<egui::Color32> = layout_job
            .sections
            .iter()
            .map(|section| section.format.color)
            .collect();
        assert_eq!(section_colors, [style::text(), style::text_muted()]);
        let folder_layout_job = build_asset_name_layout("nested", "", &name_font, style::text());
        assert_eq!(folder_layout_job.sections.len(), 1);
    }
    use pill_engine::Engine;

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
            guid_owner: None,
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
            guid_owner: None,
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
        assert_eq!(
            asset_type_icon(&icons_declared, "pill_rendering::RenderPass"),
            icons::Icon::Cards
        );
        assert_eq!(
            asset_type_icon(&icons_declared, "pill_engine::Scene"),
            panel_icon(EditorPanel::Scene(0))
        );
        assert_eq!(
            asset_type_icon(&icons_declared, "pill_ui_theme::ThemeOverrides"),
            icons::Icon::Palette
        );
        // A type with no shape of its own falls back to the plain file icon.
        assert_eq!(
            asset_type_icon(&icons_declared, "demo::Sound"),
            icons::Icon::File
        );
        assert_eq!(asset_type_icon(&icons_declared, ""), icons::Icon::File);
    }

    /// Draws the file menu for `asset_key` and returns the texts it painted.
    fn draw_file_menu(asset_key: &str, read_only: bool) -> Vec<String> {
        let mut snapshot = EditorSnapshot::capture_engine_tiers(&Engine::new(), 0);
        snapshot.assets = vec![AssetListing {
            root: String::new(),
            path: asset_key.to_string(),
            read_only,
            kind: AssetKind::parse("pill_rendering::Mesh"),
            standalone: false,
            has_meta: false,
            guid: None,
            guid_owner: None,
        }];
        let mut selection = EditorSelection::default();
        selection.select_asset(asset_key.to_string());
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut frame_output = egui_context.run_ui(egui::RawInput::default(), |ui| {
            draw_asset_menu_items(
                ui,
                &snapshot,
                &selection,
                &mut None,
                &mut PendingEditorCommands::default(),
                &mut PlacementHost {
                    commands: &[],
                    states: &pill_editor_core::placements::CommandStates::default(),
                    draws: &pill_editor_core::placements::CommandDraws::default(),
                    invocations: &mut Vec::new(),
                },
            );
        });
        frame_output.textures_delta.clear();
        pill_editor_shell::shell::test_support::collect_painted_texts(&frame_output.shapes)
            .into_iter()
            .map(|(painted_text, _)| painted_text)
            .collect()
    }

    /// A module's file offers its path and nothing that would write it.
    #[test]
    fn a_read_only_file_offers_the_path_rows_alone() {
        let path_labels = [
            "Show in File Explorer",
            "Copy Relative Path",
            "Copy Absolute Path",
        ];
        let writable_texts = draw_file_menu("models/cube.obj", false);
        let read_only_texts = draw_file_menu("models/cube.obj", true);
        for path_label in path_labels {
            assert!(writable_texts.iter().any(|text| text == path_label));
            assert!(read_only_texts.iter().any(|text| text == path_label));
        }
        for write_label in ["Rename Asset...", "Delete Asset"] {
            assert!(writable_texts.iter().any(|text| text == write_label));
            assert!(!read_only_texts.iter().any(|text| text == write_label));
        }
    }

    #[test]
    fn a_drop_into_a_writable_folder_queues_one_move_and_a_read_only_one_queues_nothing() {
        let mut pending = PendingEditorCommands::default();
        accept_dropped_asset("textures/rock.png", "models", false, &mut pending);
        assert_eq!(pending.batches.len(), 1);
        assert_eq!(
            pending.batches[0].commands,
            vec![EditorCommand::MoveAssetFile {
                from: "textures/rock.png".to_string(),
                to: "models/rock.png".to_string(),
            }]
        );
        let mut read_only_pending = PendingEditorCommands::default();
        accept_dropped_asset(
            "textures/rock.png",
            "extensions/pill_demo",
            true,
            &mut read_only_pending,
        );
        assert!(
            read_only_pending.batches.is_empty(),
            "a read-only tree takes no drops"
        );
        accept_dropped_asset("models/rock.png", "models", false, &mut read_only_pending);
        assert!(
            read_only_pending.batches.is_empty(),
            "a drop into the file's own folder queues nothing"
        );
    }
}
