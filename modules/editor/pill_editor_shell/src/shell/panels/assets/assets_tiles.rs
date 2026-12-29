//! The Assets tab's tiles: what a tile draws, the menus it offers and the
//! create and rename dialog.
//!
//! # Responsibilities
//!
//! - [`asset_tile`]: one grid tile - its preview or icon, its wrapped name, the
//!   highlight behind a selected or hovered tile, and the clicks, menu and
//!   drags it answers.
//! - [`asset_icon`], [`asset_type_icon`] and [`tile_name_job`]: the icon a row
//!   draws and the layout of its name.
//! - [`asset_menu_items`] and [`asset_container_menu`]: the menus a file tile
//!   and a container offer.
//! - [`asset_dialog_window`]: the create and rename dialogs.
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
pub const ASSETS_TILE_LABEL_ROWS: usize = 2;

// =============================================================================
// Types
// =============================================================================

/// The handles a grid tile writes through: the selection a click moves, the
/// dialog a menu entry opens, the commands it queues, the regions an open menu
/// marks as the UI's, the path a drag out reports and the previews it draws.
/// One bundle keeps [`asset_tile`]'s signature short enough for clippy's
/// argument budget.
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
pub fn remember_tile_rect(browser: &mut ProjectBrowser, path: &str, rect: egui::Rect) {
    let Some(logged_rect) =
        log_rect_once(&mut browser.tile_rects, true, path.to_owned(), rect, false)
    else {
        return;
    };
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        path,
        min_x = logged_rect.min.x,
        min_y = logged_rect.min.y,
        max_x = logged_rect.max.x,
        max_y = logged_rect.max.y,
        "assets tile rect"
    );
}

/// Logs a folder tree row's rectangle each time it moves, keyed by the folder,
/// so a test suite can right-click the row without reading pixels.
pub fn remember_tree_row_rect(browser: &mut ProjectBrowser, path: &str, rect: egui::Rect) {
    let Some(logged_rect) =
        log_rect_once(&mut browser.tree_rects, true, path.to_owned(), rect, false)
    else {
        return;
    };
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        path,
        min_x = logged_rect.min.x,
        min_y = logged_rect.min.y,
        max_x = logged_rect.max.x,
        max_y = logged_rect.max.y,
        "assets tree row rect"
    );
}

/// Logs the grid pane's rectangle each time it moves: the area where a
/// right-click on empty space opens the container menu.
pub fn remember_pane_rect(browser: &mut ProjectBrowser, rect: egui::Rect) {
    let Some(logged_rect) = log_rect_once(&mut browser.pane_rect, true, (), rect, false) else {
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

/// Returns whether an asset dragged over `response` would move into `folder`:
/// false over a read-only folder, and for an asset that already lives there.
pub fn is_fitting_asset_over(response: &egui::Response, folder: &str, read_only: bool) -> bool {
    !read_only
        && response
            .dnd_hover_payload::<String>()
            .is_some_and(|dragged_asset| assets::drop_destination(&dragged_asset, folder).is_some())
}

/// Draws one folder row of the tree through `add_row` and, while an asset that
/// fits is dragged over it, gives it the selection tint and the active border.
///
/// The tint lies behind the row, so its place in the paint order is reserved
/// before the row is drawn.
pub fn draw_folder_drop_row(
    ui: &mut egui::Ui,
    folder: &str,
    read_only: bool,
    add_row: &mut dyn FnMut(&mut egui::Ui) -> egui::Response,
) -> egui::Response {
    let tint_shape_index = ui.painter().add(egui::Shape::Noop);
    let response = add_row(ui);
    if is_fitting_asset_over(&response, folder, read_only) {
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

/// Queues the move a tile dropped on `response` asks for, unless `folder`
/// names a read-only tree.
pub fn accept_asset_drop(
    response: &egui::Response,
    folder: &str,
    read_only: bool,
    pending: &mut PendingEditorCommands,
) {
    if let Some(dragged_asset) = response.dnd_release_payload::<String>() {
        accept_dropped_asset(&dragged_asset, folder, read_only, pending);
    }
}

/// Queues the move of `dragged_asset` into `folder`, unless the folder is
/// read-only or the asset already lives there.
pub fn accept_dropped_asset(
    dragged_asset: &str,
    folder: &str,
    read_only: bool,
    pending: &mut PendingEditorCommands,
) {
    if read_only {
        return;
    }
    if let Some(to) = assets::drop_destination(dragged_asset, folder) {
        assets::queue_move(pending, dragged_asset, &to);
    }
}

/// Draws one grid tile: its preview or type icon, its wrapped name, the
/// highlight behind a selected or hovered tile, and the clicks, menu and drags
/// it answers. A double click opens a folder, or a scene in the editor.
pub fn asset_tile(
    ui: &mut egui::Ui,
    row: &AssetListing,
    cell: egui::Vec2,
    browser: &mut ProjectBrowser,
    snapshot: &EditorSnapshot,
    writes: &mut AssetTileWrites<'_>,
    flash: Option<(&mut RevealFlash, f32)>,
) {
    let icon_metrics = style::icon_metrics();
    let assets_metrics = style::editor_tokens().assets;
    // Step 1: claim the cell, remember its rectangle, and paint the highlight
    // a selected or hovered tile gets.
    let (rect, tile_response) = ui.allocate_exact_size(cell, egui::Sense::click_and_drag());
    let key = row.key();
    let response = widgets::record_response(
        ElementRole::Tile,
        Some(browser::file_name(&key)),
        tile_response,
    );
    remember_tile_rect(browser, &key, rect);
    let visuals = ui.visuals().clone();
    let selected = writes.selection.asset() == Some(key.as_str());
    let is_drop_target =
        browser::is_folder(row) && is_fitting_asset_over(&response, &key, row.read_only);
    if selected || is_drop_target || response.hovered() {
        let fill = if selected || is_drop_target {
            visuals.selection.bg_fill
        } else {
            visuals.widgets.hovered.weak_bg_fill
        };
        ui.painter()
            .rect_filled(rect, assets_metrics.tile_corner_radius, fill);
    }
    if is_drop_target {
        paint_folder_drop_border(ui, rect, assets_metrics.tile_corner_radius.into());
    }
    // Step 2: draw the preview image, or the type icon alone, then the name
    // under it.
    let icon_side = (cell.x - assets_metrics.tile_gap - assets_metrics.tile_icon_inset * 2.0)
        .max(assets_metrics.tile_icon_min_size);
    let icon_rect = egui::Rect::from_min_size(
        egui::pos2(
            rect.center().x - icon_side * 0.5,
            rect.min.y + assets_metrics.tile_icon_inset,
        ),
        egui::vec2(icon_side, icon_side),
    );
    let tint = if selected {
        visuals.selection.stroke.color
    } else {
        visuals.text_color()
    };
    // A finished preview fills the tile's picture area. The type icon stays in
    // the preview's bottom-left corner, so a person still sees what the file
    // is; until a preview exists, the icon alone is drawn.
    let preview = writes.previews.ready(&key).cloned();
    writes.previews.push_visible(&key);
    match preview {
        Some(preview) => {
            let size = preview.size_vec2();
            let scale = (icon_rect.width() / size.x).min(icon_rect.height() / size.y);
            let drawn = egui::Rect::from_center_size(icon_rect.center(), size * scale);
            ui.painter().image(
                preview.id(),
                drawn,
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                egui::Color32::WHITE,
            );
            let badge = egui::Rect::from_min_size(
                egui::pos2(drawn.min.x, drawn.max.y - icon_metrics.asset_badge),
                egui::Vec2::splat(icon_metrics.asset_badge),
            );
            icons::paint_duotone(ui.painter(), badge, asset_icon(row, &snapshot.icons), tint);
        }
        None => icons::paint_duotone(
            ui.painter(),
            icon_rect,
            asset_icon(row, &snapshot.icons),
            tint,
        ),
    }
    let font = egui::TextStyle::Small.resolve(ui.style());
    let job = tile_name_job(
        browser::file_name(&key),
        &font,
        visuals.text_color(),
        cell.x - assets_metrics.tile_gap,
    );
    let label = ui.painter().layout_job(job);
    let label_origin = egui::pos2(
        rect.center().x - label.size().x * 0.5,
        icon_rect.max.y + assets_metrics.tile_label_gap,
    );
    ui.painter()
        .galley(label_origin, label, visuals.text_color());
    // A reveal flashes the tile a focus request named: it is scrolled into
    // view once and outlined in the selection colour, faded as the flash runs
    // out. The selection stays where it was.
    if let Some((flash, part_left)) = flash {
        if matches!(&flash.target, RevealTarget::Asset(target) if *target == key) {
            paint_reveal_flash(
                ui,
                &response,
                flash,
                part_left,
                rect,
                assets_metrics.tile_corner_radius.into(),
            );
        }
    }
    // Step 3: answer the clicks - select the row, open a folder, open a scene.
    if response.clicked() {
        select_asset(writes.selection, &key);
    }
    if response.double_clicked() && browser::is_folder(row) {
        browser.open(&key);
    }
    // A scene tile opens on the second click, like a document elsewhere. It
    // queues the File menu's Open Scene command, so a click and the menu share
    // one implementation.
    if response.double_clicked()
        && !browser::is_folder(row)
        && row.path.to_ascii_lowercase().ends_with(".scene")
    {
        let command = pill_editor_core::editor_state::EditorCommand::SceneOpen {
            path: row.path.clone(),
        };
        writes.pending.push(vec![command]);
    }
    // Step 4: select the tile on a right-click, then open its menu. A folder
    // tile offers the container's menu; a file tile offers rename and delete. A
    // module's file opens no menu at all: its contents may not be written, and
    // it is no folder to open.
    if response.secondary_clicked() {
        select_asset(writes.selection, &key);
    }
    if browser::is_folder(row) || !row.read_only {
        context_menu(
            "assets tile",
            &response,
            writes.overlay_regions,
            &mut |ui| {
                if browser::is_folder(row) {
                    asset_container_menu(
                        ui,
                        snapshot,
                        writes.selection,
                        writes.dialog,
                        writes.pending,
                        &key,
                    );
                } else {
                    asset_menu_items(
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
        accept_asset_drop(&response, &key, row.read_only, writes.pending);
    }
    // A module's file is not a drag source either: the payload would name a
    // path that no file command may change.
    if !row.read_only {
        response.dnd_set_drag_payload(key.clone());
    }
    // A file dragged past the window edge leaves the editor: the tile reports
    // its path once and the executable starts the system drag. Once the pointer
    // has left the window its release never arrives, so a drag out looks like
    // "button still down, no pointer position".
    if response.dragged() && writes.drag_out.is_none() && !browser::is_folder(row) {
        let left_window =
            ui.input(|input| input.pointer.any_down() && input.pointer.hover_pos().is_none());
        if left_window {
            *writes.drag_out = Some(row.path.clone());
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                path = row.path.as_str(),
                "drag out requested"
            );
        }
    }
    tooltip::on_hover_text(response, key.as_str());
}

/// Returns the icon a row's tile draws: a folder icon, an asset type's icon by
/// the type the registry declares and then its last type-name segment, or a
/// plain file's icon by its extension.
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

/// Returns the icon for an asset type: the icon the type declares, or the one
/// its last type-name segment has always named.
///
/// A tile of that type, an Inspector asset row and an asset-reference field all
/// draw it, so a declared type looks the same in all of them.
pub fn asset_type_icon(
    icons_declared: &editor_icons::IconRegistry,
    asset_type: &str,
) -> icons::Icon {
    if let Some(icon) = icons_declared.icon_of(asset_type) {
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

/// Returns the layout job for a tile's name: wrapped to
/// [`ASSETS_TILE_LABEL_ROWS`] rows at `width` points, broken inside a word when
/// it must (a long file name has no spaces), with an ellipsis where the last
/// row runs out.
pub fn tile_name_job(
    text: &str,
    font: &egui::FontId,
    color: egui::Color32,
    width: f32,
) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::simple(text.to_string(), font.clone(), color, width);
    job.wrap.max_rows = ASSETS_TILE_LABEL_ROWS;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('…');
    job
}

/// Draws the menu a file tile offers: rename and delete, then the commands
/// modules placed in a file's menu for this asset's extension. Creating an
/// asset and opening a folder belong to a container's menu
/// ([`asset_container_menu`]), so a file's menu never carries them.
pub fn asset_menu_items(
    ui: &mut egui::Ui,
    snapshot: &EditorSnapshot,
    selection: &EditorSelection,
    dialog: &mut Option<AssetDialog>,
    pending: &mut PendingEditorCommands,
    placements: &mut PlacementHost<'_>,
) {
    let rename_row = MenuRow::new("Rename Asset...").with_icon(icons::Icon::PencilSimple);
    if add_menu_row(ui, rename_row).clicked() {
        assets::open_rename(dialog, selection, &snapshot.assets);
        ui.close();
    }
    add_menu_separator(ui);
    let delete_row = MenuRow::new("Delete Asset")
        .with_icon(icons::Icon::Trash)
        .with_enabled(assets::can_delete(selection, &snapshot.assets))
        .with_destructive_look();
    if add_menu_row(ui, delete_row).clicked() {
        assets::delete_selection(pending, selection, &snapshot.assets);
        ui.close();
    }
    // The commands modules placed in a file's menu, for the extension of the
    // file this menu belongs to.
    let Some(key) = selection.asset() else {
        return;
    };
    let Some(extension) = std::path::Path::new(key)
        .extension()
        .and_then(std::ffi::OsStr::to_str)
        .map(|extension| format!(".{}", extension.to_lowercase()))
    else {
        return;
    };
    let target = CommandTarget::Asset(key.to_string());
    let slot = UiSlot::asset_context_menu(&extension);
    placements.draw_menu_section(ui, &slot, &target, &|slot| {
        slot.matches_extension(&extension)
    });
}

/// Draws the menu a container offers: the grid's empty strip and a folder tile.
/// A folder can have an asset created in it and can be opened in the system's
/// file manager.
///
/// A module's folder can be opened but not written into: its resources are
/// shown and inspected, never created beside.
pub fn asset_container_menu(
    ui: &mut egui::Ui,
    snapshot: &EditorSnapshot,
    selection: &EditorSelection,
    dialog: &mut Option<AssetDialog>,
    pending: &mut PendingEditorCommands,
    folder: &str,
) {
    if !assets::is_read_only_key(&snapshot.assets, folder)
        && add_menu_row(
            ui,
            MenuRow::new("Create New Asset...").with_icon(icons::Icon::Plus),
        )
        .clicked()
    {
        assets::open_create(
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
        pending.reveal(folder.to_owned());
        pill_core::debug!(
            target: telemetry_target::EDITOR,
            path = folder,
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
/// Public because [`run_frame`]'s generated hot patch calls it through the
/// package path.
///
/// While the dialog is open, its rectangle joins the frame's overlay regions, so
/// a click on a button or in its name field belongs to the dialog and never
/// becomes a scene pick behind it.
pub fn asset_dialog_window(
    context: &egui::Context,
    dialog: &mut Option<AssetDialog>,
    pending: &mut PendingEditorCommands,
    snapshot: &EditorSnapshot,
    overlay_regions: &mut Vec<ShellRect>,
) {
    let Some(current) = dialog.as_ref() else {
        return;
    };
    // Step 1: work out the title from the collision, then draw the dialog's
    // body and its buttons. An existing name is asked about first: the same
    // window adds a warning and the keep-the-guid checkbox, and its submit
    // button reads Replace.
    let collision = assets::create_collision(current, &snapshot.standalone_types, &snapshot.assets);
    let (title, submit_label) = match current {
        AssetDialog::Create { .. } if collision.is_some() => ("Replace Asset", "Replace"),
        AssetDialog::Create { .. } => ("Create Asset", "Create"),
        AssetDialog::Rename { .. } => ("Rename Asset", "Rename"),
    };
    let mut submit = false;
    let mut cancel = false;
    let window = egui::Window::new(title)
        .id(egui::Id::new("pill_editor_shell.asset_dialog"))
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .collapsible(false)
        .resizable(false)
        .show(context, |ui| {
            let Some(current) = dialog.as_mut() else {
                return;
            };
            match current {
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
                    for info in &snapshot.standalone_types {
                        let chosen = *type_name == info.type_name;
                        let marker = if chosen { ">" } else { " " };
                        let option_label =
                            format!("{marker} {} (.{})", info.display_name, info.extension);
                        if widgets::record_response(
                            ElementRole::ListRow,
                            Some(option_label.as_str()),
                            ui.selectable_label(chosen, option_label.as_str()),
                        )
                        .clicked()
                        {
                            *type_name = info.type_name.clone();
                        }
                    }
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.label("Name");
                        let name_field = ui.text_edit_singleline(name);
                        widgets::record_response(ElementRole::TextField, Some("name"), name_field);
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
                    if let Some(path) = collision.as_deref() {
                        ui.separator();
                        ui.label(
                            egui::RichText::new(format!("{path} already exists."))
                                .color(style::warning()),
                        );
                        let mut keep = overwrite.unwrap_or(true);
                        // Showing the warning is also the answer to it: the
                        // keep-the-guid default goes into `overwrite` at once.
                        // The checkbox only moves the choice away from that
                        // default, and an unset `overwrite` would make the
                        // queued create fail with "already exists" - the
                        // refusal the warning exists to avoid.
                        if overwrite.is_none() {
                            *overwrite = Some(keep);
                        }
                        let keep_checkbox = widgets::record_response(
                            ElementRole::Checkbox,
                            Some("Keep the existing guid"),
                            style::draw_in_check_box_style(ui, keep, |ui| {
                                ui.checkbox(&mut keep, "Keep the existing guid")
                            }),
                        );
                        if tooltip::on_hover_text(
                            keep_checkbox,
                            "Other assets that reference this one stay valid. Untick to write a fresh guid.",
                        )
                        .changed()
                        {
                            *overwrite = Some(keep);
                        }
                    }
                }
                AssetDialog::Rename { from, name } => {
                    ui.label(format!("Rename {from}"));
                    ui.separator();
                    ui.label("New name");
                    let rename_field = ui.text_edit_singleline(name);
                    widgets::record_response(
                        ElementRole::TextField,
                        Some("new name"),
                        rename_field,
                    );
                    ui.label(
                        egui::RichText::new("The file keeps its extension.")
                            .weak()
                            .italics(),
                    );
                }
            }
            ui.separator();
            // Stock buttons, submit first, so the action the dialog exists for
            // is the first the pointer meets.
            ui.horizontal(|ui| {
                if widgets::record_response(
                    ElementRole::Button,
                    Some(submit_label),
                    ui.button(submit_label),
                )
                .clicked()
                {
                    submit = true;
                }
                if widgets::record_response(
                    ElementRole::Button,
                    Some("Cancel"),
                    ui.button("Cancel"),
                )
                .clicked()
                {
                    cancel = true;
                }
            });
        });
    // Step 2: claim the window's rectangle, so a press inside it is the UI's.
    if let Some(window) = window {
        claim_pointer(window.response.rect, overlay_regions);
    }
    // Step 3: run the answer the buttons recorded.
    if submit {
        match dialog.as_ref() {
            Some(AssetDialog::Create { .. }) => {
                assets::submit_create(dialog, pending);
            }
            Some(AssetDialog::Rename { .. }) => {
                assets::submit_rename(dialog, pending);
            }
            None => {}
        }
    }
    if cancel {
        assets::cancel(dialog);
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
