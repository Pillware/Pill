//! Asset previews on the editor's side: the editor setting that turns them on, and
//! the preview each listing row asks for.
//!
//! # Responsibilities
//!
//! - [`RENDER_PREVIEWS_KEY`] and [`should_render_previews`]: the editor setting a
//!   person turns on or off in the Editor Settings tab.
//! - [`select_preview_asset`]: which renderer preview a listing row asks for,
//!   from its asset type, its file and its guid.
//! - [`find_preview_asset`]: the same choice for the key the panel names a row
//!   by.
//! - [`find_preview_store_path`]: the path the asset is loaded by before its
//!   preview can be drawn.
//!
//! # Design
//!
//! Nothing here renders. The renderer draws the preview and the executable
//! turns the returned pixels into an editor texture, so this module only
//! decides *what* to ask for.

// Standard library
use std::path::Path;

// External crates
use serde_json::{Map, Value};

// Current crate
use crate::editor_state::AssetListing;

// =============================================================================
// Constants
// =============================================================================

/// The editor settings key that holds whether rendered asset previews are on.
pub const RENDER_PREVIEWS_KEY: &str = "editor.render_asset_previews";

// =============================================================================
// Free Functions
// =============================================================================

/// Whether the editor settings document asks for rendered asset previews.
///
/// A stored `false` turns them off, whether it is a boolean or the text
/// `false` (letter case and surrounding spaces are ignored). Any other value
/// leaves them on, and a missing key does too, so a fresh editor settings file
/// renders previews.
pub fn should_render_previews(editor_settings_document: &Map<String, Value>) -> bool {
    match crate::editor_settings::lookup(editor_settings_document, RENDER_PREVIEWS_KEY) {
        Some(Value::Bool(enabled)) => *enabled,
        Some(Value::String(text)) => !text.trim().eq_ignore_ascii_case("false"),
        _ => true,
    }
}

/// The preview a listing row asks for, when its type is a texture, a material
/// or a mesh.
///
/// Returns `None` for every other type, for a texture of a module that is not
/// loaded, and for a material without a guid.
///
/// A texture is named by its full file path, because the renderer decodes the
/// file itself. A project may load the texture under a name of its own or not
/// load it at all, and the tile still shows it.
///
/// A material and a mesh are drawn from the asset store. The material is named
/// by the guid the listing holds for it. The mesh is named by its file's path
/// below the root it comes from, which is the name the store holds it under. A
/// file refused because another one holds its guid has no preview of those two
/// kinds: loading it would take the guid from the file that owns it.
pub fn select_preview_asset(
    listing_row: &AssetListing,
    asset_root: &Path,
) -> Option<pill_renderer_api::editor::PreviewAsset> {
    match listing_row.kind.type_leaf() {
        Some("Texture") => Some(pill_renderer_api::editor::PreviewAsset::Texture {
            path: resolve_preview_file_path(listing_row, asset_root)?
                .to_string_lossy()
                .into_owned(),
        }),
        Some("Material" | "Mesh") if listing_row.guid_owner.is_some() => None,
        Some("Material") => Some(pill_renderer_api::editor::PreviewAsset::Material {
            guid: listing_row.guid.clone()?,
        }),
        Some("Mesh") => Some(pill_renderer_api::editor::PreviewAsset::Mesh {
            path: listing_row.path.clone(),
        }),
        _ => None,
    }
}

/// The path to load a listing row's asset by, for an asset that has to be in
/// the store before its preview can be drawn.
///
/// A material and a mesh are drawn from the store, and the importer names an
/// asset after its path below the root that resolves it. An absolute path would
/// leave the asset without a name and the import would refuse it, so this
/// returns the row's own path, the same name the store holds a mesh under.
///
/// Returns `None` when no row has the key `listing_key`, or when the row names
/// a module that is not loaded. A module's resources do not live in the project
/// at all, so such a row has no path to load from.
pub fn find_preview_store_path<'a>(
    asset_listings: impl IntoIterator<Item = &'a AssetListing>,
    listing_key: &str,
    asset_root: &Path,
) -> Option<String> {
    let listing_row = asset_listings
        .into_iter()
        .find(|listing_row| listing_row.key() == listing_key)?;
    resolve_preview_file_path(listing_row, asset_root)?;
    Some(listing_row.path.clone())
}

/// The file a listing row's preview uses: its path below the project's asset
/// root, or below its own module's directory. A module's resources do not
/// live in the project at all.
///
/// Returns `None` when the row names a module that is not loaded. The
/// project's tree cannot stand in for it.
fn resolve_preview_file_path(
    listing_row: &AssetListing,
    asset_root: &Path,
) -> Option<std::path::PathBuf> {
    if listing_row.root.is_empty() {
        return Some(asset_root.join(&listing_row.path));
    }
    pill_engine::asset_store::module_roots()
        .into_iter()
        .find(|module_root| module_root.module == listing_row.root)
        .map(|module_root| module_root.directory.join(&listing_row.path))
}

/// The preview of the listing row that `listing_key` names, or `None` when no
/// row has that key or the row has no preview.
///
/// `listing_key` is what the panel names a row by. It is the path for the
/// project's own tree. For a module's file, the extensions root and the
/// module's name come before the path.
/// That way, a module's texture and a project file that share a relative path
/// cannot be confused.
pub fn find_preview_asset<'a>(
    asset_listings: impl IntoIterator<Item = &'a AssetListing>,
    listing_key: &str,
    asset_root: &Path,
) -> Option<pill_renderer_api::editor::PreviewAsset> {
    asset_listings
        .into_iter()
        .find(|listing_row| listing_row.key() == listing_key)
        .and_then(|listing_row| select_preview_asset(listing_row, asset_root))
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor_state::AssetKind;

    fn build_listing_row(path: &str, kind: &str, guid: Option<&str>) -> AssetListing {
        AssetListing {
            root: String::new(),
            path: path.to_string(),
            read_only: false,
            kind: AssetKind::parse(kind),
            standalone: false,
            has_meta: guid.is_some(),
            guid: guid.map(str::to_string),
            guid_owner: None,
        }
    }

    /// A refused copy is never loaded for its preview. A texture's preview reads
    /// the file itself, so it stays.
    #[test]
    fn a_refused_copy_is_not_loaded_for_a_preview() {
        for (path, kind, has_preview) in [
            ("models/copy.obj", "pill_rendering::Mesh", false),
            ("materials/copy.material", "pill_rendering::Material", false),
            ("textures/copy.png", "pill_rendering::Texture", true),
        ] {
            let mut listing_row = build_listing_row(path, kind, Some("a1"));
            assert!(select_preview_asset(&listing_row, Path::new("res")).is_some());
            listing_row.guid_owner = Some("models/original.obj".to_string());
            let preview_asset = select_preview_asset(&listing_row, Path::new("res"));
            assert_eq!(preview_asset.is_some(), has_preview, "{path}");
        }
    }

    /// The editor setting reads a boolean or a string. A missing key renders the
    /// previews, and only a stored `false` - as a boolean or as the text
    /// `false` - turns them off.
    #[test]
    fn the_preview_setting_reads_booleans_and_strings_and_defaults_on() {
        let mut editor_settings_document = Map::new();
        assert!(should_render_previews(&editor_settings_document));
        crate::editor_settings::set_key(
            &mut editor_settings_document,
            RENDER_PREVIEWS_KEY,
            Value::Bool(true),
        )
        .unwrap();
        assert!(should_render_previews(&editor_settings_document));
        crate::editor_settings::set_key(
            &mut editor_settings_document,
            RENDER_PREVIEWS_KEY,
            Value::Bool(false),
        )
        .unwrap();
        assert!(!should_render_previews(&editor_settings_document));
        crate::editor_settings::set_key(
            &mut editor_settings_document,
            RENDER_PREVIEWS_KEY,
            Value::String(" TRUE ".to_string()),
        )
        .unwrap();
        assert!(should_render_previews(&editor_settings_document));
        crate::editor_settings::set_key(
            &mut editor_settings_document,
            RENDER_PREVIEWS_KEY,
            Value::String("false".to_string()),
        )
        .unwrap();
        assert!(!should_render_previews(&editor_settings_document));
        // Anything that is not the text `false`, ignoring case and spaces,
        // leaves the previews on. A typo must not take the feature away from
        // someone who asked for it.
        crate::editor_settings::set_key(
            &mut editor_settings_document,
            RENDER_PREVIEWS_KEY,
            Value::String("yes".to_string()),
        )
        .unwrap();
        assert!(should_render_previews(&editor_settings_document));
    }

    /// A row's preview comes from its type's last segment. A texture and a
    /// mesh name their file below the asset root. A material names its guid,
    /// and a row whose type has no preview asks for nothing.
    #[test]
    fn a_row_names_the_preview_its_type_asks_for() {
        let asset_root = Path::new("C:/project/res");
        let asset_listings = vec![
            build_listing_row("textures/stone.png", "demo::Texture", Some("aa")),
            build_listing_row("materials/red.material", "demo::Material", Some("bb")),
            build_listing_row("models/cube.obj", "demo::Mesh", Some("cc")),
            build_listing_row("models/loose.obj", "demo::Mesh", None),
            build_listing_row("scenes/main.scene", "demo::Scene", Some("dd")),
        ];
        assert_eq!(
            find_preview_asset(&asset_listings, "textures/stone.png", asset_root),
            Some(pill_renderer_api::editor::PreviewAsset::Texture {
                path: asset_root
                    .join("textures/stone.png")
                    .to_string_lossy()
                    .into_owned()
            })
        );
        assert_eq!(
            find_preview_asset(&asset_listings, "materials/red.material", asset_root),
            Some(pill_renderer_api::editor::PreviewAsset::Material {
                guid: "bb".to_string()
            })
        );
        assert_eq!(
            find_preview_asset(&asset_listings, "models/cube.obj", asset_root),
            Some(pill_renderer_api::editor::PreviewAsset::Mesh {
                path: "models/cube.obj".to_string()
            })
        );
        // A mesh is drawn from the store, so its preview names it under the name
        // the store holds it by, and the editor loads the file for it.
        assert_eq!(
            find_preview_asset(&asset_listings, "models/loose.obj", asset_root),
            Some(pill_renderer_api::editor::PreviewAsset::Mesh {
                path: "models/loose.obj".to_string()
            })
        );
        assert!(find_preview_asset(&asset_listings, "scenes/main.scene", asset_root).is_none());
        assert!(find_preview_asset(&asset_listings, "textures/missing.png", asset_root).is_none());
    }

    /// A preview loads its asset by the row's own path, not by the absolute
    /// file: the importer names an asset after its path below the root that
    /// resolves it, so an absolute path would leave the asset nameless and the
    /// load refusing it.
    #[test]
    fn a_preview_loads_its_asset_by_the_rows_own_path() {
        let asset_root = Path::new("C:/project/res");
        let asset_listings = vec![
            build_listing_row("materials/red.material", "demo::Material", Some("bb")),
            build_listing_row("models/cube.obj", "demo::Mesh", Some("cc")),
        ];
        assert_eq!(
            find_preview_store_path(&asset_listings, "models/cube.obj", asset_root),
            Some("models/cube.obj".to_string())
        );
        assert_eq!(
            find_preview_store_path(&asset_listings, "materials/red.material", asset_root),
            Some("materials/red.material".to_string())
        );
        // A module row whose module is not loaded has no path to load from,
        // and one that is loaded is named by its path below that module's root.
        let mut module_row = build_listing_row("textures/sky.png", "demo::Texture", Some("aa"));
        module_row.root = "a-module-that-is-not-loaded".to_owned();
        let listing_key = module_row.key();
        assert_eq!(
            find_preview_store_path(&[module_row], &listing_key, asset_root),
            None
        );
    }

    /// A module row's key starts with the extensions root. A row naming a
    /// module that is not loaded asks for nothing rather than reading the
    /// project's tree at the same path.
    #[test]
    fn a_modules_file_never_resolves_into_the_projects_tree() {
        let asset_root = Path::new("C:/project/res");
        let mut module_row = build_listing_row("textures/sky.png", "demo::Texture", Some("aa"));
        module_row.root = "a-module-that-is-not-loaded".to_owned();
        let listing_key = module_row.key();
        assert_eq!(
            listing_key,
            "extensions/a-module-that-is-not-loaded/textures/sky.png"
        );
        assert_eq!(select_preview_asset(&module_row, asset_root), None);
        assert_eq!(
            find_preview_asset(&[module_row], &listing_key, asset_root),
            None
        );
    }
}
