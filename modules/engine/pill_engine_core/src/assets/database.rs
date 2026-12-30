//! An index of every asset a project holds, by guid and by path, whether or
//! not it is loaded: [`AssetDatabase`].
//!
//! # Responsibilities
//!
//! - Index each asset in a project's `res` directory, and in the resource
//!   directories its modules ship, by guid and by path. A record holds the
//!   type the asset's header names and whether it is standalone
//!   ([`AssetRecord`]). The index is built from those directories
//!   ([`AssetDatabase::from_directories`]) or from a shipping pack
//!   ([`AssetDatabase::from_pack`]).
//! - Follow edits on disk one path at a time
//!   ([`AssetDatabase::refresh`]): a new file, a deleted one, and a file
//!   moved together with its `.meta`.
//! - Follow the modules' directories when a module reload changes them
//!   ([`AssetDatabase::follow_module_directories`]).
//! - Report a guid that two files claim, instead of indexing the asset twice
//!   ([`AssetDatabase::conflicts`]).
//!
//! # Design
//!
//! The [`AssetManager`](crate::AssetManager) knows which assets are loaded;
//! this index knows which ones exist. A reference names an asset by guid (see
//! [`AssetReference`](crate::AssetReference)), so resolving an asset that is
//! not loaded yet needs a step from its guid to its path. The import registry
//! takes that step ([`ImportRegistry::load_by_guid`]).
//!
//! The identity rules are the importer's (`metadata.rs`): one path is
//! one asset, and the guid is the one its `.meta` holds (or, for a standalone
//! file, the one in its own header). A guid that a second path claims is
//! refused, not moved.
//!
//! Several directories answer one path the way the asset store does: the first
//! directory that holds a file wins, and the project's comes before the
//! modules'. The source and its `.meta` are looked up separately, so a project
//! file that replaces a module's file and has no `.meta` keeps the guid the
//! module gave it. A pack holds the same merged tree, so both forms of the
//! index resolve a guid to the same path.
//!
//! The index reads only the identity out of a header -
//! `format_version`, `asset_type` and `guid` - and never decodes an asset's
//! settings. Indexing a large project therefore costs one small YAML read per
//! asset. A source with no `.meta` has no guid yet and is not indexed; the
//! write that gives it one is a change [`AssetDatabase::refresh`] picks up.
//!
//! [`ImportRegistry::load_by_guid`]: crate::ImportRegistry::load_by_guid

// Standard library
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

// Current crate
use crate::asset::AssetGuid;
use crate::asset_import_registry::ImportRegistry;
use crate::asset_metadata::METADATA_EXTENSION;
use crate::asset_store::AssetPack;
use crate::resource::Resource;

// =============================================================================
// AssetRecord
// =============================================================================

/// One asset the project holds, whether or not it is loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetRecord {
    /// The asset's stable identity.
    pub guid: AssetGuid,
    /// The path the asset loads under, relative to `res` and separated by `/`.
    pub path: String,
    /// The asset type the file's header names, in its current form
    /// (`pill_rendering::Mesh`). A header may use an older spelling, such as
    /// a name that still carries its module path, or a name the type declared
    /// it was stored under before.
    pub asset_type: String,
    /// Whether the file is the asset itself and holds its own header, rather
    /// than a source with a `.meta` sidecar.
    pub standalone: bool,
}

// =============================================================================
// GuidConflict
// =============================================================================

/// Two paths that claim one guid. The first path keeps it; the second is not
/// indexed.
///
/// The importer refuses the same conflict when a source is copied together
/// with its `.meta`: the copy needs a guid of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuidConflict {
    /// The guid both paths claim.
    pub guid: AssetGuid,
    /// The path that keeps the guid.
    pub kept: String,
    /// The path that also claims it and is not indexed.
    pub refused: String,
}

// =============================================================================
// AssetDatabase
// =============================================================================

/// Every asset of a project, indexed by guid and by path; see the module docs.
///
/// The host inserts it as a world resource when it mounts the project's
/// assets, and whatever resolves an asset by guid reads it from there.
#[derive(Debug, Default, Clone)]
pub struct AssetDatabase {
    /// The directories the index reads, in lookup order: the project's first,
    /// then the modules'. Empty for an index built from a pack.
    directories: Vec<PathBuf>,
    /// Every file found under a module's directory when it was last read,
    /// whether or not it is an asset.
    module_file_paths: BTreeSet<String>,
    /// Every indexed asset, keyed by path and kept sorted so listings are
    /// stable.
    records: BTreeMap<String, AssetRecord>,
    /// The path that holds each indexed guid.
    paths_by_guid: HashMap<AssetGuid, String>,
    /// One entry for each guid a second path claimed, added by the build and
    /// by each refresh.
    conflicts: Vec<GuidConflict>,
}

impl Resource for AssetDatabase {
    /// Infrastructure, not game state: Play leaves this value alone and
    /// Stop does not restore it.
    fn play_state() -> crate::resource::PlayState {
        crate::resource::PlayState::Keep
    }
}

impl AssetDatabase {
    /// An empty database.
    pub fn new() -> Self {
        Self::default()
    }

    /// Indexes every asset under `project_directory`, a project's `res`
    /// directory. [`Self::from_directories`] with no module directories.
    pub fn from_directory(project_directory: &Path, registry: &ImportRegistry) -> Self {
        Self::from_directories(&[project_directory.to_owned()], registry)
    }

    /// Indexes every asset under `directories`, in lookup order: the project's
    /// `res` directory first, then each module's resource directory. When two
    /// directories hold one relative path, the first one answers it.
    ///
    /// `registry` says which file extensions belong to standalone types, where
    /// the file itself holds the header. Every other file is indexed through
    /// its `.meta`, when it has one. Files are visited in path order, so when
    /// two paths claim one guid, the first path keeps it on every machine.
    pub fn from_directories(directories: &[PathBuf], registry: &ImportRegistry) -> Self {
        let mut database = Self::new();
        database.directories = directories.to_vec();
        database.module_file_paths = collect_module_file_paths(directories);
        let mut relative_paths = database.module_file_paths.clone();
        if let Some(project_directory) = directories.first() {
            relative_paths.extend(files_under(project_directory));
        }
        for relative_path in relative_paths {
            database.index_path_from_disk(&relative_path, registry);
        }
        database
    }

    /// Indexes every asset that a shipping pack carries: the `.meta` entries
    /// and the standalone asset files the pack holds.
    ///
    /// This needs no registry, because a shipping build indexes its pack before
    /// any module has registered a type. An entry whose `.meta` holds a readable
    /// header is a sourced asset. An entry without one is standalone when the
    /// entry itself is an asset header, so a binary source is skipped.
    pub fn from_pack(pack: &AssetPack) -> Self {
        let mut database = Self::new();
        // Step 1: Collect every entry that is not a `.meta` file or a
        // dot-file, in path order.
        let mut paths: Vec<&str> = pack
            .paths()
            .filter(|path| !is_metadata_path(path) && !is_hidden_path(path))
            .collect();
        paths.sort_unstable();
        // Step 2: Read each entry's identity from its `.meta` when that file
        // can be read, and from the entry itself when it cannot.
        for path in paths {
            let sidecar_identity = pack
                .get(&format!("{path}.{METADATA_EXTENSION}"))
                .and_then(|bytes| read_identity(bytes, None));
            let (identity, standalone) = match sidecar_identity {
                Some(identity) => (Some(identity), false),
                None => (
                    pack.get(path).and_then(|bytes| read_identity(bytes, None)),
                    true,
                ),
            };
            if let Some((asset_type, guid)) = identity {
                database.insert(AssetRecord {
                    guid,
                    path: path.to_owned(),
                    asset_type,
                    standalone,
                });
            }
        }
        database
    }

    /// Re-reads one path after the file changed on disk.
    ///
    /// `relative_path` is the source's path relative to its directory. The watcher
    /// reports a change to a `.meta` file under its source's path. A file that
    /// is gone, or that no longer has a header, leaves the index.
    ///
    /// A file moved together with its `.meta` looks like this: the new path
    /// claims a guid that the old path still holds. When the old path is gone
    /// from disk, the new path takes the guid over. While the old path still
    /// exists, the new one is refused as a conflict. A path refused in favour
    /// of one that gave its guid up is indexed in its place.
    pub fn refresh(&mut self, relative_path: &str, registry: &ImportRegistry) {
        // Step 1: Remove whatever this path added to the index before.
        let path = to_slash_path(relative_path);
        self.remove_path(&path);
        self.conflicts.retain(|conflict| conflict.refused != path);
        let mut released_paths = vec![path.clone()];
        // Step 2: Read the path again, and follow the guid to its new path
        // when the old one is gone.
        if let Some(record) = self.read_record(&path, registry) {
            // When a file is moved together with its `.meta`, the guid it
            // carries still belongs to the old path. If that path is gone from
            // disk, its record is dropped here so this record can take the
            // guid over.
            if let Some(owner_path) = self.paths_by_guid.get(&record.guid).cloned() {
                if self.find_file(&owner_path).is_none() {
                    self.remove_path(&owner_path);
                    released_paths.push(owner_path);
                }
            }
            self.insert(record);
        }
        // Step 3: Read again the paths refused in favour of a path removed
        // above. Each one takes the guid, or is refused again when the guid is
        // still held.
        let (released_conflicts, remaining_conflicts) = std::mem::take(&mut self.conflicts)
            .into_iter()
            .partition::<Vec<_>, _>(|conflict| {
                released_paths.contains(&conflict.kept) && conflict.refused != path
            });
        self.conflicts = remaining_conflicts;
        for conflict in released_conflicts {
            self.index_path_from_disk(&conflict.refused, registry);
        }
    }

    /// Reads the modules' directories again after a module reload.
    ///
    /// `directories` is the new list in lookup order, the project's first, as
    /// [`Self::from_directories`] takes it. Only the paths a module's directory
    /// held before or holds now are read, so the cost does not grow with the
    /// project's own assets.
    pub fn follow_module_directories(
        &mut self,
        directories: &[PathBuf],
        registry: &ImportRegistry,
    ) {
        let current_file_paths = collect_module_file_paths(directories);
        self.directories = directories.to_vec();
        let previous_file_paths =
            std::mem::replace(&mut self.module_file_paths, current_file_paths.clone());
        for relative_path in previous_file_paths.union(&current_file_paths) {
            self.refresh(relative_path, registry);
        }
    }

    /// The path that holds the guid the file at `relative_path` claims, when
    /// that is another file which still exists.
    ///
    /// The file is read from disk, so this answers for one the index has not
    /// seen yet. `None` means the file may take its guid, or has none.
    pub fn find_guid_owner(&self, relative_path: &str, registry: &ImportRegistry) -> Option<&str> {
        let path = to_slash_path(relative_path);
        let record = self.read_record(&path, registry)?;
        let owner_path = self.paths_by_guid.get(&record.guid)?;
        (*owner_path != path && self.find_file(owner_path).is_some()).then_some(owner_path.as_str())
    }

    /// The asset with `guid`, if one is indexed.
    pub fn by_guid(&self, guid: AssetGuid) -> Option<&AssetRecord> {
        self.records.get(self.paths_by_guid.get(&guid)?)
    }

    /// The asset at `path` (relative to `res`, either separator), if indexed.
    pub fn by_path(&self, path: &str) -> Option<&AssetRecord> {
        self.records.get(&to_slash_path(path))
    }

    /// Every indexed asset, in path order.
    pub fn records(&self) -> impl Iterator<Item = &AssetRecord> {
        self.records.values()
    }

    /// Every indexed asset of type `asset_type`, in path order.
    ///
    /// A name matches with or without its module path, so a caller may pass
    /// either spelling.
    pub fn records_of_type<'a>(
        &'a self,
        asset_type: &'a str,
    ) -> impl Iterator<Item = &'a AssetRecord> + 'a {
        self.records.values().filter(move |record| {
            crate::type_names::names_same_type(&record.asset_type, asset_type)
        })
    }

    /// The conflicts found so far, one entry for each guid that a second path
    /// claimed.
    pub fn conflicts(&self) -> &[GuidConflict] {
        &self.conflicts
    }

    /// How many assets are indexed.
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// Whether nothing is indexed.
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Reads `relative_path` from disk and indexes it, when it carries a
    /// header.
    fn index_path_from_disk(&mut self, relative_path: &str, registry: &ImportRegistry) {
        if let Some(record) = self.read_record(relative_path, registry) {
            self.insert(record);
        }
    }

    /// The file that answers `relative_path`: the one in the first directory
    /// that holds it.
    fn find_file(&self, relative_path: &str) -> Option<PathBuf> {
        self.directories
            .iter()
            .map(|directory| directory.join(relative_path))
            .find(|file_path| file_path.is_file())
    }

    /// Builds the record for `relative_path`, or returns `None` when no
    /// directory holds the file or it has no readable header.
    ///
    /// The header is read from the file itself when its type is standalone, and
    /// from its `.meta` otherwise.
    fn read_record(&self, relative_path: &str, registry: &ImportRegistry) -> Option<AssetRecord> {
        let source_path = self.find_file(relative_path)?;
        let standalone = is_standalone(relative_path, registry);
        let header_path = if standalone {
            source_path
        } else {
            self.find_file(&format!("{relative_path}.{METADATA_EXTENSION}"))?
        };
        let bytes = std::fs::read(header_path).ok()?;
        let (asset_type, guid) = read_identity(&bytes, Some(registry))?;
        Some(AssetRecord {
            guid,
            path: to_slash_path(relative_path),
            asset_type,
            standalone,
        })
    }

    /// Adds `record`. When another path already holds its guid, records a
    /// conflict instead and does not index the asset.
    fn insert(&mut self, record: AssetRecord) {
        if let Some(owner_path) = self.paths_by_guid.get(&record.guid) {
            if owner_path != &record.path {
                self.conflicts.push(GuidConflict {
                    guid: record.guid,
                    kept: owner_path.clone(),
                    refused: record.path,
                });
                return;
            }
        }
        self.paths_by_guid.insert(record.guid, record.path.clone());
        self.records.insert(record.path.clone(), record);
    }

    /// Drops the record at `path`, when there is one, and the guid entry that
    /// points at it.
    fn remove_path(&mut self, path: &str) {
        if let Some(record) = self.records.remove(path) {
            if self
                .paths_by_guid
                .get(&record.guid)
                .is_some_and(|owner_path| owner_path == path)
            {
                self.paths_by_guid.remove(&record.guid);
            }
        }
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Returns the path of every file under the modules' directories, which are
/// all of `directories` but the first.
fn collect_module_file_paths(directories: &[PathBuf]) -> BTreeSet<String> {
    directories
        .iter()
        .skip(1)
        .flat_map(|directory| files_under(directory))
        .collect()
}

/// Returns the `asset_type` and the `guid` of a header that this engine can
/// read, or `None` when it cannot.
///
/// The rules for what a header must contain live in
/// [`asset_metadata::read_header`](crate::asset_metadata::read_header), so the
/// index and the importer accept the same format versions and the same guids.
/// The index needs only the identity, not the body, and has nobody to report a
/// refusal to, so a refused header becomes `None`.
///
/// `registry` is the one that knows which types declared other names they were
/// stored under. A shipping build indexes its pack before any module registers
/// a type, so it passes `None` and records the name the file spells with only
/// its module path shortened.
fn read_identity(bytes: &[u8], registry: Option<&ImportRegistry>) -> Option<(String, AssetGuid)> {
    let (header, _) = crate::asset_metadata::read_header(bytes).ok()?;
    // Store the type in its current form, so every reader of a record sees one
    // spelling whatever form the file was written with. A name that still
    // carries its module path is shortened. A name the type declares it was
    // stored under before gives way to the current name, when a registry is at
    // hand.
    let asset_type =
        match registry.and_then(|registry| registry.current_type_name(&header.asset_type)) {
            Some(current) => current.to_owned(),
            None => crate::type_names::crate_qualified_name(&header.asset_type).into_owned(),
        };
    Some((asset_type, header.guid))
}

/// Whether the extension of `path` belongs to a standalone type.
fn is_standalone(path: &str, registry: &ImportRegistry) -> bool {
    Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| registry.is_standalone_extension(extension))
}

/// Whether `path` names a `.meta` sidecar.
fn is_metadata_path(path: &str) -> bool {
    Path::new(path)
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case(METADATA_EXTENSION))
}

/// Whether any part of `path` is a dot-file or a dot-directory.
///
/// `write_beside` writes a metadata update next to its source as
/// `.<file>.meta.<pid>-<seq>.tmp`, and a crash can leave one of those files
/// behind. It holds the asset's own header, so indexing it would take the guid
/// away from the asset it was written for. `files_under` skips dot-files on
/// disk, and a pack has to skip them too.
fn is_hidden_path(path: &str) -> bool {
    path.split('/').any(|component| component.starts_with('.'))
}

/// Returns `path` with `/` separators, the form the index uses as a key.
fn to_slash_path(path: &str) -> String {
    path.replace('\\', "/")
}

/// Returns every file under `root` as a `/`-separated relative path, sorted,
/// with `.meta` files and dot-files left out. A directory that cannot be read
/// contributes nothing.
fn files_under(root: &Path) -> Vec<String> {
    let mut files = Vec::new();
    let mut pending_directories = vec![String::new()];
    while let Some(directory) = pending_directories.pop() {
        let Ok(entries) = std::fs::read_dir(root.join(&directory)) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let relative_path = if directory.is_empty() {
                name
            } else {
                format!("{directory}/{name}")
            };
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => pending_directories.push(relative_path),
                Ok(kind) if kind.is_file() && !is_metadata_path(&relative_path) => {
                    files.push(relative_path)
                }
                _ => {}
            }
        }
    }
    files.sort();
    files
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asset::{Asset, AssetLoadResult, AssetManager};
    use crate::asset_metadata::{ImportedAsset, MetadataPolicy};
    use crate::asset_standalone::StandaloneAsset;
    use crate::asset_store::{mount_directory, mounted_directory_test_lock};
    use crate::World;
    use serde::{Deserialize, Serialize};
    use std::path::PathBuf;
    use trait_type_map::impl_trait_accessible;

    /// An imported test asset: the text of a `.note` file.
    #[derive(Debug)]
    struct Note(String);
    impl Asset for Note {
        fn former_shared_names() -> &'static [&'static str] {
            &["pill_legacy::Note"]
        }
    }
    impl_trait_accessible!(dyn Asset; Note);

    impl ImportedAsset for Note {
        type ImportSettings = NoteSettings;
        const SOURCE_EXTENSIONS: &'static [&'static str] = &["note"];

        fn metadata_type_name() -> &'static str {
            "pill_engine::Note"
        }

        fn import(_name: &str, bytes: &[u8], _settings: &NoteSettings) -> AssetLoadResult<Self> {
            Ok(Self(String::from_utf8_lossy(bytes).into_owned()))
        }
    }

    /// The note's (empty) import settings.
    #[derive(Debug, Clone, Default, Serialize, Deserialize)]
    struct NoteSettings {}

    /// A standalone test asset: the `.card` file is the asset itself.
    #[derive(Debug)]
    struct Card;
    impl Asset for Card {}
    impl_trait_accessible!(dyn Asset; Card);

    impl StandaloneAsset for Card {
        type Document = CardDocument;
        const FILE_EXTENSION: &'static str = "card";

        fn metadata_type_name() -> &'static str {
            "pill_engine::Card"
        }

        fn from_document(
            _name: &str,
            _document: CardDocument,
            _assets: &AssetManager,
        ) -> AssetLoadResult<Self> {
            Ok(Self)
        }
    }

    /// The card's (empty) document.
    #[derive(Debug, Default, Serialize, Deserialize)]
    struct CardDocument {}

    const NOTE_GUID: &str = "000000000000000000000000000000a1";
    const CARD_GUID: &str = "000000000000000000000000000000c1";

    /// A scratch `res` directory and a world with both test types registered.
    /// The directory stays mounted while the test holds the lock.
    struct Scratch {
        root: PathBuf,
        world: World,
        _mount_guard: std::sync::MutexGuard<'static, ()>,
    }

    impl Scratch {
        fn new(label: &str) -> Self {
            let mount_guard = mounted_directory_test_lock();
            let root = std::env::temp_dir().join(format!(
                "pill-asset-database-{label}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            mount_directory(&root);
            let mut world = World::new();
            world.register_imported_asset::<Note>();
            world.register_standalone_asset::<Card>();
            Self {
                root,
                world,
                _mount_guard: mount_guard,
            }
        }

        fn write(&self, relative_path: &str, text: &str) {
            let path = self.root.join(relative_path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }

        /// Writes a note at `relative_path` together with a `.meta` that holds
        /// `guid`.
        fn write_note(&self, relative_path: &str, guid: &str) {
            self.write(relative_path, "hello");
            self.write(
                &format!("{relative_path}.meta"),
                &build_header(Note::metadata_type_name(), guid, "settings"),
            );
        }

        fn registry(&self) -> ImportRegistry {
            self.world.get_resource::<ImportRegistry>().unwrap().clone()
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    /// Builds a header document naming `asset_type` and `guid`, with an empty
    /// body under `body_field`.
    fn build_header(asset_type: &str, guid: &str, body_field: &str) -> String {
        format!(
            r#"{{"format_version": 1, "asset_type": "{asset_type}", "guid": "{guid}", "{body_field}": {{}}}}"#
        )
    }

    fn guid(guid_text: &str) -> AssetGuid {
        AssetGuid::parse(guid_text).unwrap()
    }

    #[test]
    fn a_directory_indexes_sourced_and_standalone_assets() {
        let scratch = Scratch::new("index");
        scratch.write_note("notes/a.note", NOTE_GUID);
        scratch.write(
            "cards/b.card",
            &build_header(Card::metadata_type_name(), CARD_GUID, "asset"),
        );
        // A source without a `.meta` has no guid yet, and a `.meta` is never
        // an asset of its own.
        scratch.write("notes/unpaired.note", "no sidecar");

        let database = AssetDatabase::from_directory(&scratch.root, &scratch.registry());
        assert_eq!(database.len(), 2);
        let note = database
            .by_guid(guid(NOTE_GUID))
            .expect("the note is indexed");
        assert_eq!(note.path, "notes/a.note");
        assert_eq!(note.asset_type, "pill_engine::Note");
        assert!(!note.standalone);
        let card = database
            .by_path("cards\\b.card")
            .expect("either separator works");
        assert_eq!(card.guid, guid(CARD_GUID));
        assert!(card.standalone);
        assert_eq!(database.records_of_type("pill_engine::Card").count(), 1);
    }

    /// The header keeps the module path the type name was written with. The
    /// index records the current name anyway, and a lookup answers to either
    /// spelling.
    #[test]
    fn an_old_module_path_spelling_still_names_its_type() {
        const NOTE_NAME_WITH_MODULE_PATH: &str = "pill_engine::asset_database::tests::Note";
        let scratch = Scratch::new("old-spelling");
        scratch.write("notes/a.note", "hello");
        scratch.write(
            "notes/a.note.meta",
            &build_header(NOTE_NAME_WITH_MODULE_PATH, NOTE_GUID, "settings"),
        );

        let database = AssetDatabase::from_directory(&scratch.root, &scratch.registry());
        let note = database
            .by_guid(guid(NOTE_GUID))
            .expect("the note is indexed");
        assert_eq!(
            note.asset_type, "pill_engine::Note",
            "the index records the current name whatever the file spells"
        );
        assert_eq!(
            database.records_of_type(NOTE_NAME_WITH_MODULE_PATH).count(),
            1
        );
        assert_eq!(database.records_of_type("pill_engine::Note").count(), 1);
    }

    /// A header may name the type with a name it declared it was stored under
    /// before. The index records the current name, so a lookup by that name
    /// finds the asset.
    #[test]
    fn a_declared_former_name_is_indexed_under_the_current_name() {
        let scratch = Scratch::new("former-name");
        scratch.write("notes/a.note", "hello");
        scratch.write(
            "notes/a.note.meta",
            &build_header("pill_legacy::Note", NOTE_GUID, "settings"),
        );

        let database = AssetDatabase::from_directory(&scratch.root, &scratch.registry());
        let note = database
            .by_guid(guid(NOTE_GUID))
            .expect("the note is indexed");
        assert_eq!(note.asset_type, "pill_engine::Note");
        assert_eq!(database.records_of_type("pill_engine::Note").count(), 1);
    }

    #[test]
    fn a_guid_claimed_twice_keeps_the_first_path() {
        let scratch = Scratch::new("duplicate");
        scratch.write_note("a.note", NOTE_GUID);
        scratch.write_note("b.note", NOTE_GUID);

        let database = AssetDatabase::from_directory(&scratch.root, &scratch.registry());
        assert_eq!(database.by_guid(guid(NOTE_GUID)).unwrap().path, "a.note");
        assert!(database.by_path("b.note").is_none());
        assert_eq!(
            database.conflicts(),
            &[GuidConflict {
                guid: guid(NOTE_GUID),
                kept: "a.note".to_owned(),
                refused: "b.note".to_owned(),
            }]
        );
    }

    #[test]
    fn refresh_follows_a_new_file_a_move_and_a_delete() {
        let scratch = Scratch::new("refresh");
        let registry = scratch.registry();
        let mut database = AssetDatabase::from_directory(&scratch.root, &registry);
        assert!(database.is_empty());

        // New: a note and its `.meta` appear.
        scratch.write_note("a.note", NOTE_GUID);
        database.refresh("a.note", &registry);
        assert_eq!(database.by_guid(guid(NOTE_GUID)).unwrap().path, "a.note");

        // Moved with its `.meta`: the watcher reports the new path first. It
        // takes the guid over because the old path is gone.
        std::fs::create_dir_all(scratch.root.join("moved")).unwrap();
        std::fs::rename(
            scratch.root.join("a.note"),
            scratch.root.join("moved/a.note"),
        )
        .unwrap();
        std::fs::rename(
            scratch.root.join("a.note.meta"),
            scratch.root.join("moved/a.note.meta"),
        )
        .unwrap();
        database.refresh("moved/a.note", &registry);
        database.refresh("a.note", &registry);
        assert_eq!(
            database.by_guid(guid(NOTE_GUID)).unwrap().path,
            "moved/a.note"
        );
        assert!(database.by_path("a.note").is_none());
        assert!(database.conflicts().is_empty());

        // Deleted: it leaves the index.
        std::fs::remove_file(scratch.root.join("moved/a.note")).unwrap();
        database.refresh("moved/a.note", &registry);
        assert!(database.by_guid(guid(NOTE_GUID)).is_none());
    }

    #[test]
    fn a_copy_with_its_meta_is_refused_while_the_original_exists() {
        let scratch = Scratch::new("copy");
        let registry = scratch.registry();
        scratch.write_note("a.note", NOTE_GUID);
        let mut database = AssetDatabase::from_directory(&scratch.root, &registry);
        scratch.write_note("copy.note", NOTE_GUID);
        assert_eq!(
            database.find_guid_owner("copy.note", &registry),
            Some("a.note")
        );
        assert_eq!(database.find_guid_owner("a.note", &registry), None);
        database.refresh("copy.note", &registry);
        assert_eq!(database.by_guid(guid(NOTE_GUID)).unwrap().path, "a.note");
        assert_eq!(database.conflicts().len(), 1);
    }

    #[test]
    fn an_unloaded_asset_loads_by_guid_and_by_path_to_the_same_handle() {
        let mut scratch = Scratch::new("load");
        scratch.write_note("a.note", NOTE_GUID);
        let registry = scratch.registry();
        let database = AssetDatabase::from_directory(&scratch.root, &registry);
        let assets = scratch.world.get_resource_mut::<AssetManager>().unwrap();
        assert!(assets.handle_by_guid::<Note>(guid(NOTE_GUID)).is_none());

        let by_guid = registry
            .load_by_guid(
                assets,
                &database,
                guid(NOTE_GUID),
                MetadataPolicy::ReadIfPresent,
            )
            .expect("the guid resolves to a path and imports");
        assert!(!by_guid.previously_loaded());
        let by_path = registry
            .load_by_path(assets, Path::new("a.note"), MetadataPolicy::ReadIfPresent)
            .expect("the path imports");
        assert!(by_path.previously_loaded());
        assert_eq!(
            (by_guid.index, by_guid.generation),
            (by_path.index, by_path.generation)
        );
        let note_handle = registry
            .load_handle_by_guid::<Note>(
                assets,
                &database,
                guid(NOTE_GUID),
                MetadataPolicy::ReadIfPresent,
            )
            .expect("the typed form finds the same asset");
        assert_eq!(
            (note_handle.index(), note_handle.generation()),
            (by_path.index, by_path.generation)
        );
        assert_eq!(
            assets.get(note_handle).map(|note| note.0.as_str()),
            Some("hello")
        );
    }

    #[test]
    fn a_handle_names_its_asset_through_the_registry() {
        let mut scratch = Scratch::new("identity");
        scratch.write_note("a.note", NOTE_GUID);
        let registry = scratch.registry();
        let database = AssetDatabase::from_directory(&scratch.root, &registry);
        let assets = scratch.world.get_resource_mut::<AssetManager>().unwrap();
        let loaded = registry
            .load_by_guid(
                assets,
                &database,
                guid(NOTE_GUID),
                MetadataPolicy::ReadIfPresent,
            )
            .unwrap();
        let note_type = Note::metadata_type_name();
        let identity = registry
            .asset_identity(assets, note_type, loaded.index, loaded.generation)
            .expect("a live handle has an identity");
        assert_eq!(identity.guid, Some(guid(NOTE_GUID)));
        assert_eq!(identity.name.as_deref(), Some("a.note"));
        assert!(
            registry
                .asset_identity(assets, note_type, loaded.index, loaded.generation + 1)
                .is_none(),
            "a stale handle has none"
        );
        assert_eq!(
            assets.registered_asset_type(std::any::type_name::<Note>()),
            Some(std::any::type_name::<Note>()),
            "a type without a shared name is registered under its Rust type name"
        );
    }

    #[test]
    fn an_unknown_guid_or_a_wrong_type_is_an_error() {
        let mut scratch = Scratch::new("errors");
        scratch.write_note("a.note", NOTE_GUID);
        let registry = scratch.registry();
        let database = AssetDatabase::from_directory(&scratch.root, &registry);
        let assets = scratch.world.get_resource_mut::<AssetManager>().unwrap();
        let unknown = registry.load_by_guid(
            assets,
            &database,
            guid(CARD_GUID),
            MetadataPolicy::ReadIfPresent,
        );
        assert!(matches!(
            unknown,
            Err(crate::ErasedImportError::UnknownGuid { .. })
        ));
        let wrong_type = registry.load_handle_by_guid::<Card>(
            assets,
            &database,
            guid(NOTE_GUID),
            MetadataPolicy::ReadIfPresent,
        );
        assert!(matches!(
            wrong_type,
            Err(crate::ErasedImportError::WrongType { .. })
        ));
    }

    #[test]
    fn a_pack_indexes_its_meta_entries() {
        let pack_bytes = build_pack(&[
            ("a.note", b"hello".to_vec()),
            (
                "a.note.meta",
                build_header(Note::metadata_type_name(), NOTE_GUID, "settings").into_bytes(),
            ),
            ("loose.txt", b"not an asset".to_vec()),
            (
                "b.card",
                build_header(Card::metadata_type_name(), CARD_GUID, "asset").into_bytes(),
            ),
        ]);
        let pack = AssetPack::parse(pack_bytes).unwrap();
        let database = AssetDatabase::from_pack(&pack);
        assert_eq!(
            database.len(),
            2,
            "the note and the standalone card; the loose text is not an asset"
        );
        let note = database.by_guid(guid(NOTE_GUID)).unwrap();
        assert_eq!((note.path.as_str(), note.standalone), ("a.note", false));
        let card = database.by_guid(guid(CARD_GUID)).unwrap();
        assert_eq!((card.path.as_str(), card.standalone), ("b.card", true));
    }

    /// A metadata document that a crashed `write_beside` left behind is a
    /// dot-file, and a dot-file is not an asset. It must not be indexed and
    /// must not take the guid that its own asset holds.
    #[test]
    fn a_packed_metadata_temp_file_does_not_steal_the_guid() {
        let meta = build_header(Note::metadata_type_name(), NOTE_GUID, "settings").into_bytes();
        let pack_bytes = build_pack(&[
            ("textures/.a.note.meta.4242-0.tmp", meta.clone()),
            ("textures/a.note", b"hello".to_vec()),
            ("textures/a.note.meta", meta),
        ]);
        let pack = AssetPack::parse(pack_bytes).unwrap();
        let database = AssetDatabase::from_pack(&pack);

        assert_eq!(database.len(), 1, "only the note is an asset");
        let note = database.by_guid(guid(NOTE_GUID)).unwrap();
        assert_eq!(note.path, "textures/a.note");
        assert!(
            database.conflicts().is_empty(),
            "the temp file must not claim the guid first"
        );
    }

    /// The path that kept a guid is deleted, so the copy it had refused takes
    /// the guid over.
    #[test]
    fn a_refused_copy_takes_the_guid_when_the_original_is_deleted() {
        let scratch = Scratch::new("released");
        let registry = scratch.registry();
        scratch.write_note("a.note", NOTE_GUID);
        scratch.write_note("copy.note", NOTE_GUID);
        let mut database = AssetDatabase::from_directory(&scratch.root, &registry);
        assert_eq!(database.conflicts().len(), 1);

        std::fs::remove_file(scratch.root.join("a.note")).unwrap();
        database.refresh("a.note", &registry);

        assert_eq!(database.by_guid(guid(NOTE_GUID)).unwrap().path, "copy.note");
        assert!(database.conflicts().is_empty());
    }

    /// A module's asset resolves by guid, and a project file at the same path
    /// answers it with the guid the module gave the asset.
    #[test]
    fn module_directories_are_indexed_after_the_projects() {
        let scratch = Scratch::new("module-directories");
        let project_directory = scratch.root.join("project");
        let module_directory = scratch.root.join("module");
        scratch.write_note("module/a.note", NOTE_GUID);
        scratch.write(
            "module/b.card",
            &build_header(Card::metadata_type_name(), CARD_GUID, "asset"),
        );
        scratch.write("project/a.note", "the project's own text");

        let database = AssetDatabase::from_directories(
            &[project_directory, module_directory],
            &scratch.registry(),
        );

        assert_eq!(database.by_guid(guid(NOTE_GUID)).unwrap().path, "a.note");
        assert_eq!(database.by_guid(guid(CARD_GUID)).unwrap().path, "b.card");
        assert!(database.conflicts().is_empty());
    }

    /// A module reload that adds, moves or removes files, or adds a directory,
    /// shows up in the index, and the project's own assets stay in it.
    #[test]
    fn the_index_follows_the_modules_directories() {
        const PROJECT_GUID: &str = "000000000000000000000000000000d1";
        const ADDED_GUID: &str = "000000000000000000000000000000e1";
        let scratch = Scratch::new("module-reload");
        let registry = scratch.registry();
        let mut directories = vec![scratch.root.join("project"), scratch.root.join("module")];
        scratch.write_note("project/own.note", PROJECT_GUID);
        scratch.write_note("module/a.note", NOTE_GUID);
        let mut database = AssetDatabase::from_directories(&directories, &registry);

        // Moved within the module, while a second module brings a directory.
        std::fs::remove_dir_all(scratch.root.join("module")).unwrap();
        scratch.write_note("module/z.note", NOTE_GUID);
        scratch.write_note("second/added.note", ADDED_GUID);
        directories.push(scratch.root.join("second"));
        database.follow_module_directories(&directories, &registry);
        assert_eq!(database.by_guid(guid(NOTE_GUID)).unwrap().path, "z.note");
        assert_eq!(
            database.by_guid(guid(ADDED_GUID)).unwrap().path,
            "added.note"
        );
        assert!(database.conflicts().is_empty());

        // Both modules' directories are gone.
        directories.truncate(1);
        database.follow_module_directories(&directories, &registry);
        assert!(database.by_guid(guid(NOTE_GUID)).is_none());
        assert_eq!(
            database.by_guid(guid(PROJECT_GUID)).unwrap().path,
            "own.note"
        );
        assert_eq!(database.len(), 1);
    }

    /// Builds the bytes of a version-1 pack that holds `files`, laid out the
    /// way the pack writer does (see the pack format section of `store.rs`).
    fn build_pack(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let mut index_length = 0usize;
        for (path, _) in files {
            index_length += 4 + path.len() + 16;
        }
        let header_length = crate::asset_store::ASSET_PACK_MAGIC.len() + 8;
        let mut offset = header_length + index_length;
        let mut bytes = crate::asset_store::ASSET_PACK_MAGIC.to_vec();
        bytes.extend_from_slice(&crate::asset_store::ASSET_PACK_VERSION.to_le_bytes());
        bytes.extend_from_slice(&(files.len() as u32).to_le_bytes());
        for (path, content) in files {
            bytes.extend_from_slice(&(path.len() as u32).to_le_bytes());
            bytes.extend_from_slice(path.as_bytes());
            bytes.extend_from_slice(&(offset as u64).to_le_bytes());
            bytes.extend_from_slice(&(content.len() as u64).to_le_bytes());
            offset += content.len();
        }
        for (_, content) in files {
            bytes.extend_from_slice(content);
        }
        bytes
    }
}
