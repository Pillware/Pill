//! The Assets tab's tiles: what a tile draws, the menus it offers and the
//! create and rename dialog.
//!
//! # Responsibilities
//!
//! - [`draw_asset_tile`]: one grid tile - its preview or icon, its wrapped name,
//!   the highlight behind a selected or hovered tile, and the clicks, menu and
//!   drags it answers.
//! - [`asset_icon`], [`asset_type_icon`] and [`tile_name_layout_job`]: the icon
//!   a row draws and the layout of its name.
//! - [`draw_asset_menu_items`] and [`draw_asset_container_menu`]: the menus a
//!   file tile and a container offer.
//! - [`draw_asset_dialog_window`]: the create and rename dialogs.
//! - [`remember_tile_rect`], [`remember_tree_row_rect`] and
//!   [`remember_pane_rect`]: the rectangles a test suite aims a drag or a
//!   right-click at.
//! - [`accept_asset_drop`]: queues the move a dropped tile asks for, unless
//!   the target folder names a read-only tree.
//! - [`AssetTileWrites`]: the handles a tile writes through.
//! - The tile metrics: the cell padding, the name band, the icon inset, the
//!   highlight's corner radius, the name's row count and the preview's badge.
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

/// Draws one folder row of the tree through `add_row` and, while an asset that
/// fits is dragged over it, gives it the selection tint and the active border.
///
/// The tint lies behind the row, so its place in the paint order is reserved
/// before the row is drawn.
pub fn draw_folder_drop_row(
    ui: &mut egui::Ui,
    destination_folder_path: &str,
    read_only: bool,
    add_row: &mut dyn FnMut(&mut egui::Ui) -> egui::Response,
) -> egui::Response {
    let tint_shape_index = ui.painter().add(egui::Shape::Noop);
    let response = add_row(ui);
    if is_fitting_asset_over(&response, destination_folder_path, read_only) {
        let corner_radius = ui.visuals().widgets.hovered.corner_radius;
        ui.painter().set(
            tint_shape_index,
            egui::epaint::RectShape::filled(response.rect, corner_radius, style::selection()),
        );
        paint_folder_drop_border(ui, response.rect, corner_radius);
    }
    response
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

/// Draws one grid tile: its preview or type icon, its wrapped name, the
/// highlight behind a selected or hovered tile, and the clicks, menu and drags
/// it answers. A double click opens a folder, or a scene in the editor.
pub fn draw_asset_tile(
    ui: &mut egui::Ui,
    row: &AssetListing,
    cell_size: egui::Vec2,
    browser: &mut ProjectBrowser,
    snapshot: &EditorSnapshot,
    writes: &mut AssetTileWrites<'_>,
    tile_flash: Option<(&mut RevealFlash, f32)>,
) {
    let icon_metrics = style::icon_metrics();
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
            visuals.widgets.hovered.weak_bg_fill
        };
        ui.painter()
            .rect_filled(tile_rect, assets_metrics.tile_corner_radius, tile_fill);
    }
    if is_drop_target {
        paint_folder_drop_border(ui, tile_rect, assets_metrics.tile_corner_radius.into());
    }
    // Step 2: draw the preview image, or the type icon alone, then the name
    // under it.
    let icon_side_points =
        (cell_size.x - assets_metrics.tile_gap - assets_metrics.tile_icon_inset * 2.0)
            .max(assets_metrics.tile_icon_min_size);
    let icon_rect = egui::Rect::from_min_size(
        egui::pos2(
            tile_rect.center().x - icon_side_points * 0.5,
            tile_rect.min.y + assets_metrics.tile_icon_inset,
        ),
        egui::vec2(icon_side_points, icon_side_points),
    );
    let icon_tint = if selected {
        visuals.selection.stroke.color
    } else {
        visuals.text_color()
    };
    // A finished preview fills the tile's picture area. The type icon stays in
    // the preview's bottom-left corner, so a person still sees what the file
    // is; until a preview exists, the icon alone is drawn.
    let preview_texture = writes.previews.get_ready_texture(&asset_key).cloned();
    writes.previews.push_visible(&asset_key);
    match preview_texture {
        Some(preview) => {
            let preview_size = preview.size_vec2();
            let preview_scale =
                (icon_rect.width() / preview_size.x).min(icon_rect.height() / preview_size.y);
            let preview_rect =
                egui::Rect::from_center_size(icon_rect.center(), preview_size * preview_scale);
            ui.painter().image(
                preview.id(),
                preview_rect,
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                egui::Color32::WHITE,
            );
            let badge_rect = egui::Rect::from_min_size(
                egui::pos2(
                    preview_rect.min.x,
                    preview_rect.max.y - icon_metrics.asset_badge,
                ),
                egui::Vec2::splat(icon_metrics.asset_badge),
            );
            icons::paint_duotone(
                ui.painter(),
                badge_rect,
                asset_icon(row, &snapshot.icons),
                icon_tint,
            );
        }
        None => icons::paint_duotone(
            ui.painter(),
            icon_rect,
            asset_icon(row, &snapshot.icons),
            icon_tint,
        ),
    }
    let name_font = egui::TextStyle::Small.resolve(ui.style());
    let tile_name_layout_job = tile_name_layout_job(
        browser::split_file_name(&asset_key),
        &name_font,
        visuals.text_color(),
        cell_size.x - assets_metrics.tile_gap,
    );
    let label_galley = ui.painter().layout_job(tile_name_layout_job);
    let label_origin = egui::pos2(
        tile_rect.center().x - label_galley.size().x * 0.5,
        icon_rect.max.y + assets_metrics.tile_label_gap,
    );
    ui.painter()
        .galley(label_origin, label_galley, visuals.text_color());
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
    // tile offers the container's menu; a file tile offers rename and delete. A
    // module's file opens no menu at all: its contents may not be written, and
    // it is no folder to open.
    if response.secondary_clicked() {
        select_asset(writes.selection, &asset_key);
    }
    if browser::is_folder(row) || !row.read_only {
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
    }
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
    tooltip::on_hover_text(response, asset_key.as_str());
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
        "RenderPass" => icons::Icon::Faders,
        _ => icons::Icon::File,
    }
}

/// Returns the layout job for a tile's name.
///
/// The name wraps to [`ASSETS_TILE_LABEL_MAX_ROW_COUNT`] rows at
/// `wrap_width_points` points, and breaks inside a word when it must (a long
/// file name has no spaces). An ellipsis marks the text the last row cuts off.
pub fn tile_name_layout_job(
    tile_name: &str,
    name_font: &egui::FontId,
    name_color: egui::Color32,
    wrap_width_points: f32,
) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::simple(
        tile_name.to_string(),
        name_font.clone(),
        name_color,
        wrap_width_points,
    );
    job.wrap.max_rows = ASSETS_TILE_LABEL_MAX_ROW_COUNT;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('…');
    job
}

/// Draws the menu a file tile offers: rename and delete, then the commands
/// modules placed in a file's menu for this asset's extension. Creating an
/// asset and opening a folder belong to a container's menu
/// ([`draw_asset_container_menu`]), so a file's menu never carries them.
pub fn draw_asset_menu_items(
    ui: &mut egui::Ui,
    snapshot: &EditorSnapshot,
    selection: &EditorSelection,
    dialog: &mut Option<AssetDialog>,
    pending: &mut PendingEditorCommands,
    placements: &mut PlacementHost<'_>,
) {
    let rename_row = MenuRow::new("Rename Asset...").with_icon(icons::Icon::PencilSimple);
    if add_menu_row(ui, rename_row).clicked() {
        assets::open_rename_dialog(dialog, selection, &snapshot.assets);
        ui.close();
    }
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
    let Some(asset_key) = selection.asset_path() else {
        return;
    };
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
    let dialog_window_response = egui::Window::new(title)
        .id(egui::Id::new("pill_editor_shell.asset_dialog"))
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .collapsible(false)
        .resizable(false)
        .show(egui_context, |ui| {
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
                        let option_label =
                            format!("{marker} {} (.{})", standalone_type.display_name, standalone_type.extension);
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
                        widgets::record_response(ElementRole::TextField, Some("name"), name_field_response);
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
                            style::draw_in_check_box_style(ui, keep_existing_guid, |ui| {
                                ui.checkbox(&mut keep_existing_guid, "Keep the existing guid")
                            }),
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
            ui.horizontal(|ui| {
                if widgets::record_response(
                    ElementRole::Button,
                    Some(submit_label),
                    ui.button(submit_label),
                )
                .clicked()
                {
                    submit_pressed = true;
                }
                if widgets::record_response(
                    ElementRole::Button,
                    Some("Cancel"),
                    ui.button("Cancel"),
                )
                .clicked()
                {
                    cancel_pressed = true;
                }
            });
        });
    // Step 2: claim the window's rectangle, so a press inside it is the UI's.
    if let Some(window) = dialog_window_response {
        claim_overlay_region(window.response.rect, overlay_regions);
    }
    // Step 3: run the answer the buttons recorded.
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
    if cancel_pressed {
        assets::cancel_dialog(dialog);
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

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
