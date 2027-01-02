//! The asset-browser work the editor executable does for the shell.
//!
//! # Responsibilities
//!
//! - Walk the asset tree into the listing the shell draws, and refresh it
//!   every `ASSET_REFRESH_FRAME_COUNT` frames or at once after a file command.
//! - Capture the selected asset's detail for the Inspector: its import
//!   settings and the reference fields its type declares.
//! - Ask the renderer for the previews of the tiles that are on screen.
//! - Show what a drag from the OS would do, and import the files it drops
//!   into the open folder.
//!
//! # Design
//!
//! The shell never touches the filesystem. It queues file commands and draws
//! what the snapshot carries. This module is the executable's side of that
//! split: it walks the tree into the listing and reads an asset's settings
//! through the import registry, so the shell only draws data it was handed.

// Standard library
use std::path::Path;

// External crates
use pill_engine_core::World;
use pill_renderer_api::editor::PreviewAsset;

// Current crate
use super::*;

// =============================================================================
// EditorWindow
// =============================================================================

impl EditorWindow {
    /// Moves the previews the renderer finished into the shell's textures, then
    /// asks the renderer for one more.
    ///
    /// Only one request is in flight at a time. The renderer draws one request
    /// per frame and reads back the pixels over the next frames, so a grid of
    /// tiles fills in over several frames instead of all at once. A tile keeps
    /// its texture until the listing changes or a new renderer generation takes
    /// over, and it asks again when its asset is edited. The list of tiles to
    /// ask for is the grid's own list of the tiles it drew this pass, so
    /// scrolling only pays for what is on screen.
    pub(super) fn apply_asset_previews(&mut self) {
        // Step 0: Track which renderer generation draws the previews. A
        // reloaded renderer is a new generation, and the pictures the old one
        // drew came from code that no longer runs, so those tiles ask again.
        {
            let world = self.host.host_mut().engine_mut().world_mut();
            let renderer_generation = world
                .get_resource::<pill_renderer_api::editor::PreviewGeneration>()
                .copied()
                .unwrap_or_default()
                .0;
            if let Some(shell_state) = world.get_resource_mut::<EditorShellState>() {
                shell_state
                    .previews
                    .clear_on_new_renderer(renderer_generation);
            }
        }
        // Step 1: Move the previews the renderer finished into the shell's
        // textures.
        let preview_images = {
            let world = self.host.host_mut().engine_mut().world_mut();
            world
                .get_resource_mut::<pill_renderer_api::editor::PreviewResults>()
                .map(|preview_results| preview_results.take())
                .unwrap_or_default()
        };
        if !preview_images.is_empty() {
            let preview_versions = self.preview_versions();
            let world = self.host.host_mut().engine_mut().world_mut();
            let Some(shell_state) = world.get_resource_mut::<EditorShellState>() else {
                return;
            };
            for image in preview_images {
                let Some(path) = self.pending_preview_paths_by_image_id.remove(&image.id) else {
                    continue;
                };
                // A refused preview carries no pixels: the tile keeps its type
                // icon, and the grid asks for the next tile instead of waiting
                // for this file forever.
                if image.is_empty() {
                    shell_state.previews.mark_refused(&path);
                    debug!(
                        target: telemetry_target::EDITOR,
                        path = path.as_str(),
                        id = image.id,
                        "preview refused"
                    );
                    continue;
                }
                let image_size = [image.width as usize, image.height as usize];
                let texture = shell_state.egui_context.load_texture(
                    format!("preview:{path}"),
                    egui::ColorImage::from_rgba_unmultiplied(image_size, &image.rgba),
                    egui::TextureOptions::LINEAR,
                );
                shell_state.previews.mark_ready(
                    &path,
                    texture,
                    preview_versions.get(&path).copied().flatten(),
                );
                debug!(
                    target: telemetry_target::EDITOR,
                    path = path.as_str(),
                    width = image.width,
                    height = image.height,
                    "preview ready"
                );
            }
        }
        if !self.render_previews || !self.pending_preview_paths_by_image_id.is_empty() {
            return;
        }
        // Step 2: Pick the next tile that still wants an image, from the tiles
        // the grid drew this pass, in draw order. A tile whose asset was edited
        // since its picture was drawn wants one again.
        let preview_versions = self.preview_versions();
        let waiting_keys: Vec<String> = {
            let world = self.host.host_mut().engine_mut().world_mut();
            let Some(shell_state) = world.get_resource::<EditorShellState>() else {
                return;
            };
            shell_state
                .previews
                .visible_tile_keys()
                .iter()
                .filter(|key| {
                    let content_version = preview_versions.get(*key).copied().flatten();
                    shell_state.previews.should_request(key)
                        || shell_state.previews.is_stale(key, content_version)
                })
                .cloned()
                .collect()
        };
        if waiting_keys.is_empty() {
            return;
        }
        // The listing's paths are relative to the asset root, or to their
        // module's own directory. A texture's preview needs that root to build
        // the absolute file name, and a mesh's preview is loaded by its path
        // below the root.
        let asset_root = self
            .host
            .host_mut()
            .asset_directory()
            .map(std::path::Path::to_path_buf);
        let Some(asset_root) = asset_root else {
            return;
        };
        // The first tile the listing can give a preview for. A row with none -
        // a folder, a scene, a file type the renderer cannot draw - is recorded
        // as refused below, so the grid stops asking for it on every pass.
        let mut skipped_keys = Vec::new();
        let mut next_preview = None;
        for key in waiting_keys {
            match previews::find_preview_asset(self.asset_entries.iter(), &key, &asset_root) {
                Some(asset) => {
                    next_preview = Some((key, asset));
                    break;
                }
                None => skipped_keys.push(key),
            }
        }
        if !skipped_keys.is_empty() {
            let world = self.host.host_mut().engine_mut().world_mut();
            if let Some(shell_state) = world.get_resource_mut::<EditorShellState>() {
                for key in &skipped_keys {
                    shell_state.previews.mark_refused(key);
                }
            }
            for key in &skipped_keys {
                debug!(
                    target: telemetry_target::EDITOR,
                    path = key.as_str(),
                    "preview skipped"
                );
            }
        }
        let Some((path, asset)) = next_preview else {
            return;
        };
        // Step 3: Ask the renderer to draw it. The id the request returns
        // names the tile while the request is in flight.
        //
        // A material and a mesh are drawn from the asset store, so an asset
        // that nothing has opened yet is loaded here first. The tree lists
        // files, and for most of them a tile is the first thing to open the
        // asset.
        let preview_file =
            previews::find_preview_store_path(self.asset_entries.iter(), &path, &asset_root);
        let id = {
            let world = self.host.host_mut().engine_mut().world_mut();
            load_preview_asset(world, &asset, preview_file.as_deref());
            pill_renderer_api::editor::ensure_preview_resources(world);
            let Some(preview_requests) =
                world.get_resource_mut::<pill_renderer_api::editor::PreviewRequests>()
            else {
                return;
            };
            preview_requests.request(asset)
        };
        self.pending_preview_paths_by_image_id
            .insert(id, path.clone());
        debug!(
            target: telemetry_target::EDITOR,
            path = path.as_str(),
            id,
            "preview requested"
        );
    }

    /// Returns the content version of every listed asset that has a guid,
    /// keyed by the listing key.
    ///
    /// A tile records the version its picture was drawn from, so the browser
    /// can tell which pictures went out of date when an asset is edited. The
    /// registry's lookup takes no asset type: the editor asks by guid and gets
    /// the version from whichever type holds that asset.
    fn preview_versions(&self) -> std::collections::BTreeMap<String, Option<u64>> {
        // Step 1: the guids the listing carries, by the key the tile is named
        // by.
        let listing_key_guid_pairs: Vec<(String, pill_engine_core::AssetGuid)> = self
            .asset_entries
            .iter()
            .filter_map(|row| {
                let guid = row
                    .guid
                    .as_deref()
                    .and_then(pill_engine_core::AssetGuid::parse)?;
                Some((row.key(), guid))
            })
            .collect();
        if listing_key_guid_pairs.is_empty() {
            return std::collections::BTreeMap::new();
        }
        // Step 2: one lookup per row, in the asset store the renderer draws
        // from.
        let world = self.host.host().engine().world();
        let (Some(registry), Some(assets)) = (
            world.get_resource::<pill_engine_core::ImportRegistry>(),
            world.get_resource::<pill_engine_core::AssetManager>(),
        ) else {
            return std::collections::BTreeMap::new();
        };
        listing_key_guid_pairs
            .into_iter()
            .map(|(key, guid)| (key, registry.content_version(assets, guid)))
            .collect()
    }

    /// Refreshes the asset browser's rows when the refresh cadence is due or a
    /// file command marked them dirty, and picks up the live standalone types
    /// the create dialog offers.
    ///
    /// Returns whether the listing changed, so the captured asset detail is
    /// read again only when it may be stale.
    pub(super) fn refresh_asset_listing(&mut self) -> bool {
        if !(self.frame_index.is_multiple_of(ASSET_REFRESH_FRAME_COUNT) || self.asset_listing_dirty)
        {
            return false;
        }
        // Records whether a file command asked for this pass. The tiles'
        // images and the Inspector's capture must follow a command even when
        // the tree itself did not change.
        let requested_by_edit = self.asset_listing_dirty;
        self.asset_listing_dirty = false;
        // Step 1: Walk the tree into one row per file and folder, keeping at
        // most `ASSET_ROWS_MAX` rows.
        let listing_rows: Vec<AssetListing> = self
            .host
            .host_mut()
            .asset_entries()
            .into_iter()
            .take(ASSET_ROWS_MAX)
            .map(|asset_entry| AssetListing {
                root: asset_entry.root,
                path: asset_entry.path,
                read_only: asset_entry.read_only,
                kind: if asset_entry.is_directory {
                    AssetKind::Folder
                } else {
                    AssetKind::parse(&asset_entry.type_name.unwrap_or_else(|| "file".to_string()))
                },
                standalone: asset_entry.standalone,
                has_meta: asset_entry.guid.is_some(),
                guid: asset_entry.guid,
                guid_owner: asset_entry.guid_owner,
            })
            .collect();
        // Step 2: Keep the previews of the rows that did not change. The walk
        // runs on a cadence, so most passes find the tree exactly as it was.
        // Only a change to the tree or an edit can make a tile out of date.
        // Clearing every preview on each pass would make the tiles blink back
        // to their icons.
        let tree_moved = listing_rows != self.walked_asset_listings;
        // When the tree moved, keep the images of the rows that did not change.
        // A create or a delete touches one asset, and re-rendering every tile
        // for it would make the whole grid flicker. An edit that left the tree
        // alone names no asset, so every image may be stale.
        let unchanged_keys: std::collections::BTreeSet<String> = if tree_moved {
            listing_rows
                .iter()
                .filter(|row| {
                    self.walked_asset_listings.iter().any(|previous_row| {
                        previous_row.key() == row.key() && *previous_row == **row
                    })
                })
                .map(AssetListing::key)
                .collect()
        } else {
            std::collections::BTreeSet::new()
        };
        self.walked_asset_listings = listing_rows.clone();
        self.asset_entries = listing_rows;
        if tree_moved || requested_by_edit {
            let world = self.host.host_mut().engine_mut().world_mut();
            if let Some(shell_state) = world.get_resource_mut::<EditorShellState>() {
                if tree_moved {
                    shell_state.previews.retain_keys(&unchanged_keys);
                } else {
                    self.pending_preview_paths_by_image_id.clear();
                    shell_state.previews.clear();
                }
            }
        }
        // Step 3: Give every module root its own row under the extensions root.
        // The walk lists what is inside a root, and the tree can only open a
        // folder it has a row for. The extensions root itself needs no row,
        // because the panel draws that one from its own root list.
        let root_names: std::collections::BTreeSet<String> = self
            .asset_entries
            .iter()
            .map(|row| row.root.clone())
            .filter(|root| !root.is_empty())
            .collect();
        for root in root_names.into_iter().rev() {
            self.asset_entries.insert(
                0,
                AssetListing {
                    root,
                    path: String::new(),
                    read_only: true,
                    kind: AssetKind::Folder,
                    standalone: false,
                    has_meta: false,
                    guid: None,
                    guid_owner: None,
                },
            );
        }
        // Step 4: Refresh the standalone types the create dialog offers.
        let standalone_types =
            pill_development_host::standalone_types(self.host.host_mut().engine_mut().world());
        self.standalone_types = standalone_types
            .into_iter()
            .map(|standalone_type| StandaloneAssetType {
                type_name: standalone_type.type_name,
                display_name: standalone_type.display_name,
                extension: standalone_type.extension,
            })
            .collect();
        let listing_changed = tree_moved || requested_by_edit;
        if listing_changed {
            debug!(
                target: telemetry_target::EDITOR,
                count = self.asset_entries.len(),
                types = self.standalone_types.len(),
                "asset listing refreshed"
            );
        }
        listing_changed
    }

    /// Captures the selected asset's detail for the Inspector's asset section,
    /// when the selection or the listing changed.
    ///
    /// Reading the settings document touches the disk, so the capture follows
    /// the listing's cadence instead of running every frame. A settings write
    /// forgets the captured path, so the Inspector re-reads the document the
    /// command wrote.
    pub(super) fn refresh_asset_detail(&mut self, listing_changed: bool) {
        let selected_asset_path = {
            let world = self.host.host_mut().engine_mut().world_mut();
            world
                .get_resource::<EditorSelection>()
                .and_then(|selection| selection.asset_path().map(str::to_string))
        };
        if !listing_changed && selected_asset_path == self.asset_detail_path {
            return;
        }
        self.asset_detail_path = selected_asset_path.clone();
        self.asset_detail = selected_asset_path.map(|key| {
            // A selection the listing no longer holds - an asset deleted
            // between two refreshes - reads as a plain file row at its own
            // path.
            let row = self
                .asset_entries
                .iter()
                .find(|row| row.key() == key)
                .cloned()
                .unwrap_or_else(|| AssetListing {
                    root: String::new(),
                    path: key.clone(),
                    read_only: false,
                    kind: AssetKind::Type("file".to_string()),
                    standalone: false,
                    has_meta: false,
                    guid: None,
                    guid_owner: None,
                });
            // The settings document is read by its path inside the asset root.
            // The store searches every mounted root, so a module's resource
            // reads like a project asset.
            let settings_document = if row.kind.is_folder() {
                None
            } else {
                self.read_asset_settings(&row.path)
            };
            let references = self.asset_reference_fields(row.kind.text(), &settings_document);
            let decorators = self.asset_field_decorators(row.kind.text());
            AssetDetail {
                listing_row: row,
                import_settings_document: settings_document,
                references,
                decorators,
            }
        });
    }

    /// Returns how the asset type's document fields draw, as the type that
    /// registered the asset declared them.
    ///
    /// A settings asset can say that a value is a range or carries an
    /// explanation. The type that registers the asset declares this in the
    /// document it defines, so the Inspector can draw the row the type asked
    /// for without knowing the type. A type that declares nothing gets plain
    /// rows.
    pub(super) fn asset_field_decorators(
        &mut self,
        asset_type_name: &str,
    ) -> Vec<pill_editor_core::editor_state::AssetFieldDecorator> {
        let world = self.host.host_mut().engine_mut().world_mut();
        let Some(registry) = world.get_resource::<pill_engine_core::ImportRegistry>() else {
            return Vec::new();
        };
        registry
            .field_decorators(asset_type_name)
            .iter()
            .map(
                |(key, decorator)| pill_editor_core::editor_state::AssetFieldDecorator {
                    key: key.clone(),
                    decorator: decorator.clone(),
                },
            )
            .collect()
    }

    /// Returns the reference fields the asset's type declares, expanded against
    /// its document: one entry per picker the Inspector draws, carrying the
    /// guid the document holds now.
    ///
    /// The registry names each field and the type it points at, such as
    /// `shader`. A name ending in `.*` stands for a group whose size only the
    /// document knows, and this function expands two groups: `textures.*`
    /// comes from the shader the material uses, and `passes.*` from the
    /// rendering chain's own pass list. Any other group fails a debug
    /// assertion.
    ///
    /// Returns an empty list when the asset has no settings document, or when
    /// no import registry holds a registered type.
    pub(super) fn asset_reference_fields(
        &mut self,
        asset_type_name: &str,
        settings_document: &Option<serde_json::Value>,
    ) -> Vec<AssetReferenceField> {
        let Some(settings_document) = settings_document.as_ref() else {
            return Vec::new();
        };
        let world = self.host.host_mut().engine_mut().world_mut();
        let Some(registry) = world
            .get_resource::<pill_engine_core::ImportRegistry>()
            .cloned()
        else {
            return Vec::new();
        };
        let declared_fields = registry.reference_fields(asset_type_name).to_vec();
        let mut reference_fields = Vec::new();
        for (key, target) in declared_fields {
            let Some(reference_family) = key.strip_suffix(".*") else {
                let field_value = settings_document.get(&key);
                let guid = reference_guid(field_value);
                reference_fields.push(AssetReferenceField {
                    key,
                    target_type_name: target,
                    label: self.asset_label(&guid),
                    guid,
                    nested: !matches!(field_value, Some(serde_json::Value::String(_))),
                });
                continue;
            };
            match reference_family {
                "textures" => {
                    for slot in self.shader_texture_slots(&Some(settings_document.clone())) {
                        let slot_value = settings_document
                            .get("textures")
                            .and_then(|texture_map| texture_map.get(&slot));
                        let guid = reference_guid(slot_value);
                        reference_fields.push(AssetReferenceField {
                            key: format!("textures.{slot}"),
                            target_type_name: target.clone(),
                            label: self.asset_label(&guid),
                            guid,
                            nested: false,
                        });
                    }
                }
                "passes" => {
                    let pass_entries = settings_document
                        .get(reference_family)
                        .and_then(|pass_list| pass_list.as_array())
                        .cloned()
                        .unwrap_or_default();
                    for (index, pass_entry) in pass_entries.iter().enumerate() {
                        let guid = reference_guid(Some(pass_entry));
                        reference_fields.push(AssetReferenceField {
                            key: format!("passes[{index}]"),
                            target_type_name: target.clone(),
                            label: self.asset_label(&guid),
                            guid,
                            nested: true,
                        });
                    }
                }
                other => debug_assert!(false, "unexpanded reference family `{other}`"),
            }
        }
        reference_fields
    }

    /// Returns what a reference row shows for the asset `guid` names: the
    /// listing's path when the listing holds the file, otherwise the name the
    /// store loaded it under, or `None` when neither knows the guid.
    ///
    /// A rendering chain's built-in passes are built in code, so the file walk
    /// never lists them. A reference row names such an asset by its guid, so
    /// the guid is the only thing this lookup can match.
    pub(super) fn asset_label(&mut self, guid: &Option<String>) -> Option<String> {
        let guid = guid.as_deref()?;
        if let Some(path) = self
            .asset_entries
            .iter()
            .find(|row| row.guid.as_deref() == Some(guid))
            .map(|row| row.path.clone())
        {
            return Some(path);
        }
        let asset_guid = pill_engine_core::AssetGuid::parse(guid)?;
        let world = self.host.host_mut().engine_mut().world_mut();
        let registry = world
            .get_resource::<pill_engine_core::ImportRegistry>()
            .cloned()?;
        let asset_manager = world.get_resource::<pill_engine_core::AssetManager>()?;
        registry
            .loaded_by_guid(asset_manager, asset_guid)
            .map(|(_type_name, name, _index, _generation)| name)
    }

    /// Returns the texture slots declared by the shader a material document
    /// names.
    ///
    /// A material's rows are the shader's texture slots. `RendererMaterial`
    /// builds the texture bind group from the slots the shader declares, so the
    /// Inspector reads the same source. The document names the shader by guid,
    /// the listing turns that guid into a path, and the shader's metadata file
    /// there declares the slots.
    ///
    /// Returns an empty list when the document names no shader, when the shader
    /// is not in the listing, or when its metadata cannot be read.
    pub(super) fn shader_texture_slots(
        &mut self,
        settings_document: &Option<serde_json::Value>,
    ) -> Vec<String> {
        let Some(shader_reference) = settings_document
            .as_ref()
            .and_then(|document| document.get("shader"))
        else {
            return Vec::new();
        };
        let guid = match shader_reference {
            serde_json::Value::String(guid) => guid.clone(),
            other => match other.get("guid").and_then(|guid| guid.as_str()) {
                Some(guid) => guid.to_owned(),
                None => return Vec::new(),
            },
        };
        let Some(path) = self
            .asset_entries
            .iter()
            .find(|row| row.guid.as_deref() == Some(guid.as_str()))
            .map(|row| row.path.clone())
        else {
            return Vec::new();
        };
        let Some(shader_settings) = self.read_asset_settings(&path) else {
            return Vec::new();
        };
        shader_settings
            .get("textures")
            .and_then(|slots| slots.as_array())
            .map(|slots| {
                slots
                    .iter()
                    .filter_map(|slot| slot.get("name")?.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Returns the settings document an asset's editable rows build on, read
    /// through the import registry - the same reader the `SetAssetSettings`
    /// command uses.
    ///
    /// Returns `None` when the path is not inside the asset root, when no
    /// registered type imports it, or when its document cannot be read.
    pub(super) fn read_asset_settings(&mut self, path: &str) -> Option<serde_json::Value> {
        let world = self.host.host_mut().engine_mut().world_mut();
        let registry = world
            .get_resource::<pill_engine_core::ImportRegistry>()?
            .clone();
        let relative_path = pill_engine_core::asset_metadata::checked_relative(path).ok()?;
        registry.settings_json(&relative_path).ok()
    }

    /// Shows what a drag from the OS is carrying. A toast names the file and
    /// the folder the drop would go into, so the person sees where it will go
    /// before letting go. The toast is not shown again while the same path
    /// stays the dragged one.
    pub(super) fn preview_drop(&mut self, path: &std::path::Path) {
        if self.drop_preview_path.as_deref() == Some(path) {
            return;
        }
        self.drop_preview_path = Some(path.to_path_buf());
        self.set_file_hovering(true);
        let folder = self.drop_folder();
        let file_name = path
            .file_name()
            .map(|file_name| file_name.to_string_lossy().to_string())
            .unwrap_or_else(|| path.display().to_string());
        debug!(
            target: telemetry_target::EDITOR,
            path = %path.display(),
            folder = folder.as_str(),
            "drop preview"
        );
        self.push_toast(
            Notification::info(format!("Drop {file_name}")).with_detail(format!("into {folder}")),
        );
    }

    /// Clears the drop preview when the drag has left every window.
    pub(super) fn cancel_drop_preview(&mut self) {
        self.set_file_hovering(false);
        if self.drop_preview_path.take().is_some() {
            debug!(
                target: telemetry_target::EDITOR,
                "drop preview cancelled"
            );
        }
    }

    /// Tells the Assets tab whether a file from outside the editor is over one
    /// of its windows, which is when the tab names the folder a drop goes into.
    fn set_file_hovering(&mut self, is_file_hovering: bool) {
        let world = self.host.host_mut().engine_mut().world_mut();
        if let Some(shell_state) =
            world.get_resource_mut::<pill_editor_core::session::EditorShellState>()
        {
            shell_state.browser.is_file_hovering = is_file_hovering;
        }
    }

    /// Returns the Assets folder a drop goes into, as a store path: the
    /// session's open folder below `res`, or `res` itself for the root.
    pub(super) fn drop_folder(&mut self) -> String {
        let world = self.host.host_mut().engine_mut().world_mut();
        let folder = world
            .get_resource::<pill_editor_core::session::EditorShellState>()
            .map(|shell_state| shell_state.browser.folder.clone())
            .unwrap_or_default();
        if folder.is_empty() {
            "res".to_string()
        } else {
            format!("res/{folder}")
        }
    }

    /// Imports the paths a drop delivered into the open folder.
    ///
    /// A dropped folder is refused, and the toast names it: importing copies
    /// files, and a directory would need a recursive walk with its own
    /// refusals. The refusal is a toast as well as a log line. The kept files
    /// become one recorded `ImportFiles` step, so undo takes them off the disk
    /// again.
    pub(super) fn drop_files(&mut self, dropped_paths: Vec<std::path::PathBuf>) {
        self.drop_preview_path = None;
        self.set_file_hovering(false);
        // Step 1: Work out where the files go, refusing the drop when the host
        // has no asset directory.
        let Some(asset_root) = self
            .host
            .host_mut()
            .asset_directory()
            .map(|directory| directory.to_path_buf())
        else {
            warn!(
                target: telemetry_target::EDITOR,
                "drop refused: the host knows no asset directory"
            );
            self.push_toast(
                Notification::warning("Drop refused")
                    .with_detail("The project has no asset directory"),
            );
            return;
        };
        let folder = self.drop_folder();
        let sub_folder = match pill_editor_core::browser::resolve_relative_drop_folder(&folder) {
            Ok(relative) => relative,
            Err(message) => {
                warn!(
                    target: telemetry_target::EDITOR,
                    folder = folder.as_str(),
                    "drop refused: {message}"
                );
                self.push_toast(Notification::warning("Drop refused").with_detail(message));
                return;
            }
        };
        let destination = if sub_folder.as_os_str().is_empty() {
            asset_root.clone()
        } else {
            asset_root.join(&sub_folder)
        };
        // Step 2: Split the drop into files and folders, refusing a folder by
        // name.
        let mut sources = Vec::new();
        for path in dropped_paths {
            if path.is_dir() {
                debug!(
                    target: telemetry_target::EDITOR,
                    path = %path.display(),
                    "drop refused: folder"
                );
                self.push_toast(Notification::warning("Drop refused").with_detail(format!(
                        "{} is a folder; drop its files instead",
                        path.file_name()
                            .map(|name| name.to_string_lossy().to_string())
                            .unwrap_or_else(|| path.display().to_string())
                    )));
                continue;
            }
            sources.push(path.display().to_string());
        }
        if sources.is_empty() {
            return;
        }
        // Step 3: Record one undoable import for every kept file.
        let world = self.host.host_mut().engine_mut().world_mut();
        if let Some(pending_commands) = world.get_resource_mut::<PendingEditorCommands>() {
            pending_commands.push_recorded(
                vec![EditorCommand::ImportFiles {
                    sources: sources.clone(),
                    destination: destination.display().to_string(),
                }],
                "import files",
                None,
            );
        }
        self.asset_listing_dirty = true;
        debug!(
            target: telemetry_target::EDITOR,
            count = sources.len(),
            folder = folder.as_str(),
            "files dropped"
        );
        self.push_toast(
            Notification::info(format!("Importing {} file(s)", sources.len()))
                .with_detail(format!("into {folder}")),
        );
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Loads the asset a preview draws, when the asset store does not hold it yet.
///
/// A texture preview reads its file directly, so nothing has to be loaded for
/// it. A material and a mesh are drawn from the store through the renderer's
/// own rendering chain, so the asset has to be there first. The tree lists
/// files, and for most of them a tile is the first thing to open the asset.
///
/// `asset_file` is the path the store names the asset under, not the absolute
/// file: the importer derives an asset's name from its path, and an absolute
/// path leaves it nameless. A failure is logged rather than reported, because
/// the tile's own refusal already says the preview could not be drawn.
fn load_preview_asset(
    world: &mut World,
    asset: &pill_renderer_api::editor::PreviewAsset,
    asset_file: Option<&str>,
) {
    let (Some(registry), Some(asset_database)) = (
        world
            .get_resource::<pill_engine_core::ImportRegistry>()
            .cloned(),
        world
            .get_resource::<pill_engine_core::AssetDatabase>()
            .cloned(),
    ) else {
        return;
    };
    let metadata_policy = pill_engine_core::MetadataPolicy::ReadIfPresent;
    let preview_asset_load = match asset {
        PreviewAsset::Texture { .. } => Ok(()),
        // A material is loaded from its file when the listing has one: the
        // file is what the tree shows, and a document the database has not
        // indexed yet still imports by path. The guid is the fallback for a
        // material that exists only as a document in the store.
        PreviewAsset::Material { guid } => {
            let file_load = match asset_file {
                Some(asset_file) => {
                    match world.get_resource_mut::<pill_engine_core::AssetManager>() {
                        Some(assets) => registry
                            .load_by_path(assets, Path::new(asset_file), metadata_policy)
                            .map(|_| ())
                            .map_err(|error| error.to_string()),
                        None => Err("the world has no asset store".to_owned()),
                    }
                }
                None => Ok(()),
            };
            file_load.and_then(|()| {
                let Some(guid) = pill_engine_core::AssetGuid::parse(guid) else {
                    return Ok(());
                };
                let is_loaded = world
                    .get_resource::<pill_engine_core::AssetManager>()
                    .is_some_and(|assets| registry.loaded_by_guid(assets, guid).is_some());
                if is_loaded {
                    return Ok(());
                }
                let assets = world
                    .get_resource_mut::<pill_engine_core::AssetManager>()
                    .ok_or_else(|| "the world has no asset store".to_owned())?;
                registry
                    .load_by_guid(assets, &asset_database, guid, metadata_policy)
                    .map(|_| ())
                    .map_err(|error| error.to_string())
            })
        }
        PreviewAsset::Mesh { .. } => match asset_file {
            Some(asset_file) => match world.get_resource_mut::<pill_engine_core::AssetManager>() {
                Some(assets) => registry
                    .load_by_path(assets, Path::new(asset_file), metadata_policy)
                    .map(|_| ())
                    .map_err(|error| error.to_string()),
                None => Err("the world has no asset store".to_owned()),
            },
            None => Ok(()),
        },
    };
    if let Err(error) = preview_asset_load {
        debug!(
            target: telemetry_target::EDITOR,
            error = error.as_str(),
            "preview asset not loaded"
        );
    }
}
