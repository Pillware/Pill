//! The Assets tab's project browser: the folder the grid lists, the folders
//! the tree has open, and the listing helpers the panes use.
//!
//! # Responsibilities
//!
//! - [`ProjectBrowser`]: the browser's session state - the folder the grid
//!   lists, the folders the tree shows open, and the tile size the grid
//!   draws.
//! - The panel's roots ([`ROOTS`], [`is_root_key`], [`find_root_of_folder`]):
//!   the project's own tree, and every extension's read-only resources beside
//!   it.
//! - The listing helpers the panes use: [`list_children`],
//!   [`list_child_folders`], [`build_breadcrumb`], [`split_parent_folder`],
//!   [`split_file_name`], [`split_asset_name`], [`format_asset_name`] and
//!   [`compute_tile_column_count`].
//! - [`resolve_relative_drop_folder`]: where a dropped file goes, checked so a
//!   folder outside the asset directory is refused instead of joined.
//!
//! # Design
//!
//! The snapshot lists every file and folder in one flat list of
//! [`AssetListing`] rows. Each row names the root it came from and its path
//! inside that root, so both panes build what they show from the same list:
//! the tree shows the folder rows, the grid keeps the open folder's direct
//! children, and the breadcrumb cuts the open folder's path into segments.
//! A row whose key is a root is never listed as another row's child, so the
//! extensions' rows reach the tree only through their own root row. The
//! listing helpers touch neither the screen nor the disk, which lets the tree,
//! the grid, the breadcrumb and the scripted channel agree on one state.

// Standard library
use std::collections::BTreeSet;
use std::ops::RangeInclusive;
use std::path::PathBuf;

// External crates
use pill_core::telemetry::telemetry_target;

// Current crate
use crate::editor_state::{AssetListing, EXTENSIONS_ROOT};
use crate::session::LoggedRects;

// =============================================================================
// Constants
// =============================================================================

/// The label of the project's root row. Inside the project's tree it is also
/// the breadcrumb's first segment.
pub const PROJECT_ROOT_LABEL: &str = "Assets";

/// The panel's roots, in the order the tree draws them: the project's own
/// assets first, then every extension's read-only resources.
pub const ROOTS: [AssetRoot; 2] = [
    AssetRoot {
        key: "",
        label: PROJECT_ROOT_LABEL,
        read_only: false,
    },
    AssetRoot {
        key: EXTENSIONS_ROOT,
        label: EXTENSIONS_ROOT,
        read_only: true,
    },
];

/// The tile size the grid starts at, in points.
pub const DEFAULT_TILE_SIZE_POINTS: f32 = 80.0;

/// The tile sizes the grid's slider covers, in points.
pub const TILE_SIZE_RANGE_POINTS: RangeInclusive<f32> = 56.0..=128.0;

// =============================================================================
// Types
// =============================================================================

/// One root of the Assets panel: the key that opening its row sets, and the
/// label the row shows.
///
/// A root sits at the panel's own level. It is not a folder inside another
/// root's tree: the tree draws both roots at the left edge, and a row whose
/// key is a root is never listed as another row's child.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AssetRoot {
    /// The key the root's row opens in the grid. Empty for the project's own
    /// tree.
    pub key: &'static str,
    /// The label the root's row and the breadcrumb's first segment show.
    pub label: &'static str,
    /// Whether everything below the root is an extension's resource that may
    /// be listed and inspected but never written into.
    pub read_only: bool,
}

/// The Assets tab's project browser: the state both panes share.
///
/// It lives for one session, like the viewport toolbar's state: a restart
/// starts the browser at the project's asset root. The state sits in the
/// shared `dylib` with the rest of the session, so a shell reload keeps the
/// folder the user was looking at.
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectBrowser {
    /// The folder the grid lists, as a path from the asset root: empty for the
    /// root itself.
    pub folder: String,
    /// The folders whose tree rows are open, so their children are shown.
    pub expanded_folders: BTreeSet<String>,
    /// The tile size the grid draws, in points.
    pub tile_size_points: f32,
    /// Whether a file from outside the editor is being dragged over one of its
    /// windows. The executable sets it, because only the windows hear of the
    /// drag; a drop then imports the file into [`Self::folder`].
    pub is_file_hovering: bool,
    /// Each tile's last logged rectangle, keyed by the tile's path. A
    /// rectangle is logged once per placement, so a test suite can drag a
    /// tile without reading pixels.
    pub tile_rects: LoggedRects<String>,
    /// Each folder tree row's last logged rectangle, keyed by the folder. A
    /// test suite right-clicks a row through it without reading pixels.
    pub tree_rects: LoggedRects<String>,
    /// The grid pane's last logged rectangle. A right-click on the empty space
    /// inside it opens the open folder's menu.
    pub pane_rect: LoggedRects<()>,
}

impl Default for ProjectBrowser {
    fn default() -> Self {
        Self {
            folder: String::new(),
            expanded_folders: BTreeSet::new(),
            tile_size_points: DEFAULT_TILE_SIZE_POINTS,
            is_file_hovering: false,
            tile_rects: LoggedRects::default(),
            tree_rects: LoggedRects::default(),
            pane_rect: LoggedRects::default(),
        }
    }
}

impl ProjectBrowser {
    /// Opens `folder` in the grid and returns whether the open folder changed.
    ///
    /// A change logs the `[editor] browser folder` line the suites watch. The
    /// folder's ancestors open in the tree even when nothing changed, so the
    /// tree shows the folder the grid lists.
    pub fn open_folder(&mut self, folder: &str) -> bool {
        let trimmed_folder = folder.trim_matches('/').to_string();
        self.expand_ancestors(&trimmed_folder);
        if self.folder == trimmed_folder {
            return false;
        }
        self.folder = trimmed_folder;
        pill_core::debug!(
            target: telemetry_target::EDITOR,
            path = self.folder.as_str(),
            "browser folder"
        );
        true
    }

    /// Opens a closed folder's tree row, or closes an open one, and returns
    /// whether the folder is now open.
    pub fn toggle_folder_expansion(&mut self, folder: &str) -> bool {
        if self.expanded_folders.contains(folder) {
            self.expanded_folders.remove(folder);
            false
        } else {
            self.expanded_folders.insert(folder.to_string());
            true
        }
    }

    /// Returns whether the tree shows `folder` open.
    pub fn is_folder_expanded(&self, folder: &str) -> bool {
        self.expanded_folders.contains(folder)
    }

    /// Opens every ancestor of `path` in the tree, so the tree shows the
    /// folder that holds it.
    pub fn expand_ancestors(&mut self, path: &str) {
        let mut ancestor = split_parent_folder(path);
        while !ancestor.is_empty() {
            self.expanded_folders.insert(ancestor.to_string());
            ancestor = split_parent_folder(ancestor);
        }
    }

    /// Moves the open folder to the nearest one the listing still holds, when
    /// the open folder has vanished: it was deleted or renamed, or the project
    /// reloaded onto another tree. Returns whether the open folder changed.
    pub fn fall_back_to_existing_folder(&mut self, assets: &[AssetListing]) -> bool {
        // Step 1: check that the open folder still exists. A root always
        // does: the panel draws its row itself, so no listing row can vanish.
        if self.folder.is_empty() {
            return false;
        }
        let folder_exists = is_root_key(&self.folder)
            || assets
                .iter()
                .any(|row| is_folder(row) && row.key() == self.folder);
        if folder_exists {
            return false;
        }
        // Step 2: climb to the nearest ancestor the listing still holds.
        let mut fallback_folder = split_parent_folder(&self.folder).to_string();
        while !fallback_folder.is_empty() {
            if is_root_key(&fallback_folder)
                || assets
                    .iter()
                    .any(|row| is_folder(row) && row.key() == fallback_folder)
            {
                return self.open_folder(&fallback_folder);
            }
            fallback_folder = split_parent_folder(&fallback_folder).to_string();
        }
        // Step 3: nothing above it survived, so open the asset root.
        self.open_folder("")
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Returns whether `key` is one of the panel's roots.
pub fn is_root_key(key: &str) -> bool {
    ROOTS.iter().any(|root| root.key == key)
}

/// Returns the root `folder` belongs to: the extensions root for everything
/// under [`EXTENSIONS_ROOT`], the project's tree for anything else.
pub fn find_root_of_folder(folder: &str) -> AssetRoot {
    ROOTS
        .iter()
        .copied()
        .rfind(|root| {
            !root.key.is_empty()
                && (folder == root.key || folder.starts_with(&format!("{}/", root.key)))
        })
        .unwrap_or(ROOTS[0])
}

/// Returns whether a row is a folder: the one kind the tree and the grid treat
/// differently.
pub fn is_folder(row: &AssetListing) -> bool {
    row.kind.is_folder()
}

/// Returns the folder a path lives in: its parent, or empty for the asset
/// root.
pub fn split_parent_folder(path: &str) -> &str {
    match path.rsplit_once('/') {
        Some((parent, _)) => parent,
        None => "",
    }
}

/// Returns a path's own name: its last `/`-separated segment.
pub fn split_file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Splits the own name of the file at `path` into the name the editor shows and
/// its last extension with the dot, so `materials/pill.pbr.material` is
/// `pill.pbr` and `.material`.
///
/// A name that is only an extension, such as `.gitignore`, stays whole and has
/// an empty extension. A folder's name has no extension, so a folder uses
/// [`split_file_name`].
pub fn split_asset_name(path: &str) -> (&str, &str) {
    let file_name = split_file_name(path);
    match file_name.rfind('.') {
        Some(dot_index) if dot_index > 0 => file_name.split_at(dot_index),
        _ => (file_name, ""),
    }
}

/// Returns the name the editor shows for the file at `path`, without its
/// extension: the first half of [`split_asset_name`].
pub fn format_asset_name(path: &str) -> &str {
    split_asset_name(path).0
}

/// Returns whether `path` is a direct child of `folder`. The empty folder is
/// the asset root.
pub fn is_direct_child(path: &str, folder: &str) -> bool {
    split_parent_folder(path) == folder
}

/// Returns the direct children of `folder`: folders first, then files, each
/// group in case-insensitive name order. Both panes list rows in this order.
///
/// A root's row is never a child, because the panel draws its roots at its own
/// level. That keeps the project's tree to the project's own content.
pub fn list_children<'a>(assets: &'a [AssetListing], folder: &str) -> Vec<&'a AssetListing> {
    let mut child_rows: Vec<&AssetListing> = assets
        .iter()
        .filter(|row| {
            let key = row.key();
            !key.is_empty() && !is_root_key(&key) && is_direct_child(&key, folder)
        })
        .collect();
    sort_rows(&mut child_rows);
    child_rows
}

/// Returns the direct child folders of `folder`, in the order
/// [`list_children`] lists them.
pub fn list_child_folders<'a>(assets: &'a [AssetListing], folder: &str) -> Vec<&'a AssetListing> {
    let mut child_folder_rows: Vec<&AssetListing> = assets
        .iter()
        .filter(|row| {
            let key = row.key();
            is_folder(row) && !is_root_key(&key) && is_direct_child(&key, folder)
        })
        .collect();
    sort_rows(&mut child_folder_rows);
    child_folder_rows
}

/// Builds the breadcrumb of `folder`: the root it belongs to, then one
/// `(path, label)` pair per segment. Each path holds the segments up to it, so
/// a click on a label can open that ancestor.
pub fn build_breadcrumb(folder: &str) -> Vec<(String, String)> {
    let root = find_root_of_folder(folder);
    let mut segments = vec![(root.key.to_string(), root.label.to_string())];
    let mut cumulative_path = root.key.to_string();
    // The root's segment is already in place, so only the part after it is
    // split.
    let path_below_root = if root.key.is_empty() {
        folder
    } else {
        folder
            .strip_prefix(root.key)
            .unwrap_or(folder)
            .trim_start_matches('/')
    };
    for segment in path_below_root
        .split('/')
        .filter(|segment| !segment.is_empty())
    {
        if !cumulative_path.is_empty() {
            cumulative_path.push('/');
        }
        cumulative_path.push_str(segment);
        segments.push((cumulative_path.clone(), segment.to_string()));
    }
    segments
}

/// Returns how many tiles fit across `available_width_points` when each cell
/// takes `cell_width_points`. The count is never zero, so a narrow pane still
/// draws its rows.
pub fn compute_tile_column_count(available_width_points: f32, cell_width_points: f32) -> usize {
    // A zero, negative or non-finite cell width gives no sensible column
    // count.
    if !cell_width_points.is_finite() || cell_width_points <= 0.0 {
        return 1;
    }
    ((available_width_points / cell_width_points).floor() as usize).max(1)
}

/// Returns the folder dropped files are copied into, relative to the asset
/// root. `folder` is the browser's open folder written as a path from `res`.
///
/// `res` itself is the asset root, so it becomes an empty relative path. Every
/// other folder goes through the same validator every asset command uses. A
/// folder that climbs out of the root (`res/../..`) is therefore refused
/// instead of joined onto it, so no file is copied outside the project.
///
/// # Errors
///
/// The validator's message when the folder is not a path inside the asset
/// directory.
pub fn resolve_relative_drop_folder(folder: &str) -> Result<PathBuf, String> {
    let relative_folder = match folder {
        "res" => "",
        other => other.strip_prefix("res/").unwrap_or(other),
    };
    if relative_folder.is_empty() {
        return Ok(PathBuf::new());
    }
    pill_engine::asset_metadata::checked_relative(relative_folder)
}

/// Sorts rows with folders first, then by name without regard to case.
///
/// The name is read from the row's key, not from its path: a module root's row
/// carries an empty path, so the key is the only place its name exists.
fn sort_rows(rows: &mut [&AssetListing]) {
    rows.sort_by_cached_key(|row| (!is_folder(row), split_file_name(&row.key()).to_lowercase()));
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor_state::AssetKind;

    #[test]
    fn an_asset_name_drops_the_last_extension_only() {
        assert_eq!(split_asset_name("models/cube.obj"), ("cube", ".obj"));
        assert_eq!(split_asset_name("folder.v2/readme"), ("readme", ""));
        assert_eq!(split_asset_name(".gitignore"), (".gitignore", ""));
        assert_eq!(format_asset_name("models/cube.obj"), "cube");
        assert_eq!(format_asset_name("materials/pill.pbr.material"), "pill.pbr");
        assert_eq!(format_asset_name("folder.v2/readme"), "readme");
        assert_eq!(format_asset_name(".gitignore"), ".gitignore");
    }

    fn make_asset_row(path: &str, kind_label: &str) -> AssetListing {
        AssetListing {
            root: String::new(),
            path: path.to_string(),
            read_only: false,
            kind: AssetKind::parse(kind_label),
            standalone: kind_label == "Material",
            has_meta: false,
            guid: None,
            guid_owner: None,
        }
    }

    fn make_asset_rows() -> Vec<AssetListing> {
        vec![
            make_asset_row("models", "folder"),
            make_asset_row("models/cube.obj", "Mesh"),
            make_asset_row("models/plane.obj", "Mesh"),
            make_asset_row("models/nested", "folder"),
            make_asset_row("models/nested/deep.obj", "Mesh"),
            make_asset_row("shaders", "folder"),
            make_asset_row("shaders/code.wgsl", "file"),
            make_asset_row("config.ini", "file"),
            make_asset_row("textures", "folder"),
            make_asset_row("textures/skin.png", "Texture"),
            make_asset_row("textures/stone.material", "Material"),
        ]
    }

    /// A folder row of an extension's read-only resources, at `path` inside the
    /// root of `module_name`.
    fn make_module_row(module_name: &str, path: &str) -> AssetListing {
        AssetListing {
            root: module_name.to_string(),
            path: path.to_string(),
            read_only: true,
            kind: AssetKind::Folder,
            standalone: false,
            has_meta: false,
            guid: None,
            guid_owner: None,
        }
    }

    /// An extension's module and one folder inside it, as the host lists them.
    fn make_asset_rows_with_module() -> Vec<AssetListing> {
        let mut assets = make_asset_rows();
        assets.push(make_module_row("pill_rendering", ""));
        assets.push(make_module_row("pill_rendering", "materials"));
        assets
    }

    /// Only the exact label `folder` makes a row a folder. A type path that
    /// ends in `Folder`, or a near miss of the label, is a file: the grid lists
    /// it as one, and the asset actions may write to it.
    #[test]
    fn only_the_folder_label_makes_a_folder() {
        assert!(is_folder(&make_asset_row("models", "folder")));
        assert!(!is_folder(&make_asset_row(
            "models/odd.folder",
            "demo::Folder"
        )));
        assert!(!is_folder(&make_asset_row("models/odd.folder", "Folder")));
        assert!(!is_folder(&make_asset_row("models/odd.folder", "folders")));
        assert!(!is_folder(&make_asset_row("models/odd.folder", "file")));
    }

    /// The panel has two roots, and an extension's resources sit under their
    /// own root rather than inside the project's tree.
    #[test]
    fn the_extensions_root_sits_beside_the_project_tree() {
        let assets = make_asset_rows_with_module();

        let top_level_keys: Vec<String> = list_children(&assets, "")
            .iter()
            .map(|row| row.key())
            .collect();
        assert_eq!(
            top_level_keys,
            vec!["models", "shaders", "textures", "config.ini"]
        );
        assert!(top_level_keys.iter().all(|key| !is_root_key(key)));

        let module_keys: Vec<String> = list_children(&assets, EXTENSIONS_ROOT)
            .iter()
            .map(|row| row.key())
            .collect();
        assert_eq!(module_keys, vec!["extensions/pill_rendering"]);

        let module_child_keys: Vec<String> = list_children(&assets, "extensions/pill_rendering")
            .iter()
            .map(|row| row.key())
            .collect();
        assert_eq!(
            module_child_keys,
            vec!["extensions/pill_rendering/materials".to_string()]
        );

        // A browser opened inside a module's tree keeps the folder it lists.
        let mut browser = ProjectBrowser::default();
        assert!(browser.open_folder("extensions/pill_rendering/materials"));
        assert!(!browser.fall_back_to_existing_folder(&assets));
    }

    /// A root has no row of its own, so it never falls back. A folder whose
    /// module unloaded moves to the root that held it.
    #[test]
    fn the_extensions_root_outlives_the_rows_below_it() {
        let mut browser = ProjectBrowser::default();
        assert!(browser.open_folder(EXTENSIONS_ROOT));
        assert!(!browser.fall_back_to_existing_folder(&make_asset_rows()));

        assert!(browser.open_folder("extensions/unloaded/defaults"));
        assert!(browser.fall_back_to_existing_folder(&make_asset_rows()));
        assert_eq!(browser.folder, EXTENSIONS_ROOT);
    }

    /// The breadcrumb starts at the root the folder belongs to, and its first
    /// segment opens that root.
    #[test]
    fn the_breadcrumb_names_the_root_the_folder_belongs_to() {
        let segments = build_breadcrumb("extensions/pill_rendering/materials");
        let segment_paths: Vec<&str> = segments.iter().map(|(path, _)| path.as_str()).collect();
        let segment_labels: Vec<&str> = segments.iter().map(|(_, label)| label.as_str()).collect();
        assert_eq!(
            segment_paths,
            vec![
                "extensions",
                "extensions/pill_rendering",
                "extensions/pill_rendering/materials",
            ]
        );
        assert_eq!(
            segment_labels,
            vec!["extensions", "pill_rendering", "materials"]
        );
        assert_eq!(
            build_breadcrumb(EXTENSIONS_ROOT),
            vec![(EXTENSIONS_ROOT.to_string(), EXTENSIONS_ROOT.to_string())]
        );
        assert_eq!(find_root_of_folder("models/nested").key, "");
        assert_eq!(find_root_of_folder(EXTENSIONS_ROOT).key, EXTENSIONS_ROOT);
    }

    #[test]
    fn children_keep_folders_first_then_names() {
        let assets = make_asset_rows();
        let child_paths: Vec<&str> = list_children(&assets, "")
            .iter()
            .map(|row| row.path.as_str())
            .collect();
        assert_eq!(
            child_paths,
            vec!["models", "shaders", "textures", "config.ini"]
        );
        let model_child_paths: Vec<&str> = list_children(&assets, "models")
            .iter()
            .map(|row| row.path.as_str())
            .collect();
        assert_eq!(
            model_child_paths,
            vec!["models/nested", "models/cube.obj", "models/plane.obj"]
        );
    }

    #[test]
    fn child_folders_are_the_tree_rows() {
        let assets = make_asset_rows();
        let child_folder_paths: Vec<&str> = list_child_folders(&assets, "models")
            .iter()
            .map(|row| row.path.as_str())
            .collect();
        assert_eq!(child_folder_paths, vec!["models/nested"]);
        assert_eq!(list_child_folders(&assets, "").len(), 3);
        assert!(list_child_folders(&assets, "shaders").is_empty());
    }

    #[test]
    fn breadcrumb_starts_at_the_root_and_accumulates() {
        let segments = build_breadcrumb("models/nested");
        let segment_paths: Vec<&str> = segments.iter().map(|(path, _)| path.as_str()).collect();
        let segment_labels: Vec<&str> = segments.iter().map(|(_, label)| label.as_str()).collect();
        assert_eq!(segment_paths, vec!["", "models", "models/nested"]);
        assert_eq!(segment_labels, vec!["Assets", "models", "nested"]);
        assert_eq!(build_breadcrumb("").len(), 1);
    }

    #[test]
    fn parents_and_names_come_off_the_slashes() {
        assert_eq!(split_parent_folder("models/cube.obj"), "models");
        assert_eq!(split_parent_folder("config.ini"), "");
        assert_eq!(split_file_name("models/nested/deep.obj"), "deep.obj");
        assert_eq!(split_file_name("models"), "models");
        assert!(is_direct_child("models/cube.obj", "models"));
        assert!(!is_direct_child("models/nested/deep.obj", "models"));
    }

    #[test]
    fn opening_a_folder_expands_its_ancestors() {
        let mut browser = ProjectBrowser::default();
        assert!(browser.open_folder("models/nested"));
        assert!(browser.is_folder_expanded("models"));
        assert!(!browser.is_folder_expanded("models/nested"));
        assert_eq!(browser.folder, "models/nested");
        // Opening the same folder again moves nothing.
        assert!(!browser.open_folder("/models/nested/"));
    }

    #[test]
    fn a_vanished_folder_falls_back_to_its_nearest_ancestor() {
        let mut browser = ProjectBrowser::default();
        browser.open_folder("models/nested");
        let assets = vec![
            make_asset_row("models", "folder"),
            make_asset_row("models/cube.obj", "Mesh"),
            make_asset_row("config.ini", "file"),
        ];
        assert!(browser.fall_back_to_existing_folder(&assets));
        assert_eq!(browser.folder, "models");
        // A tree that lacks the folder entirely falls back to the asset root.
        let mut browser_in_missing_tree = ProjectBrowser::default();
        browser_in_missing_tree.open_folder("gone/deeper");
        assert!(browser_in_missing_tree.fall_back_to_existing_folder(&assets));
        assert_eq!(browser_in_missing_tree.folder, "");
        // A root never falls back.
        assert!(!browser_in_missing_tree.fall_back_to_existing_folder(&assets));
    }

    #[test]
    fn toggling_a_tree_row_flips_its_state() {
        let mut browser = ProjectBrowser::default();
        assert!(browser.toggle_folder_expansion("models"));
        assert!(browser.is_folder_expanded("models"));
        assert!(!browser.toggle_folder_expansion("models"));
        assert!(!browser.is_folder_expanded("models"));
    }

    #[test]
    fn tile_columns_fit_the_pane_and_never_reach_zero() {
        assert_eq!(compute_tile_column_count(400.0, 80.0), 5);
        assert_eq!(compute_tile_column_count(79.0, 80.0), 1);
        assert_eq!(compute_tile_column_count(0.0, 80.0), 1);
        assert_eq!(compute_tile_column_count(400.0, 0.0), 1);
    }

    #[test]
    fn a_drop_in_the_root_folder_is_the_asset_root() {
        assert_eq!(resolve_relative_drop_folder("res"), Ok(PathBuf::new()));
    }

    #[test]
    fn a_drop_in_a_named_folder_stays_under_the_root() {
        assert_eq!(
            resolve_relative_drop_folder("res/models/nested"),
            Ok(PathBuf::from("models/nested"))
        );
    }

    #[test]
    fn a_drop_folder_that_climbs_out_is_refused() {
        for folder in ["res/../..", "res/models/../../..", "../..", "/res/models"] {
            assert!(
                resolve_relative_drop_folder(folder).is_err(),
                "`{folder}` was accepted as a drop folder"
            );
        }
    }
}
