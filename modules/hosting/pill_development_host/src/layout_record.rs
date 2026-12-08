//! Remembers what each declared resource's layout is made of, and compares it
//! with the previous load's record so the host can drop values whose layout
//! changed.
//!
//! # Responsibilities
//!
//! - Reads the layout declaration of every resource a generation claimed, and
//!   fingerprints the declared files' contents and the declared crates'
//!   versions from the workspace lockfile.
//! - Writes that record after a successful load, beside the artifact stamps,
//!   and reads it back before the next load.
//! - Reports which declared resources now differ from what the record holds, so
//!   the reload can drop exactly those and let the module rebuild them.
//!
//! # Design
//!
//! A resource value outlives the module that inserted it. A reload keeps it and
//! only re-points its function table at the new image, which is sound exactly
//! while the two images agree on the type's layout. Once a field is added,
//! removed or retyped, the bytes of a kept value no longer match the new
//! layout, so the value has to be dropped and rebuilt instead.
//!
//! The module cannot stamp this itself: the wrapper crate the host generates is
//! a manifest and one `src/lib.rs`, with no build script. The host builds the
//! module, so the host is the one place that knows both the sources and the
//! binary, and it writes the record right after a load.
//!
//! The fingerprint must compare across two separately built artifacts, so it is
//! FNV-1a over the file contents and the declared versions. `DefaultHasher` is
//! not stable across compilers, which is the same reason the engine's schema
//! hash is FNV.
//!
//! A record declares the resource by the full path of its Rust type. A
//! reloaded generation gives the same type a new `TypeId`, so nothing else is
//! stable enough to match on.

// Standard library
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

// External crates
use serde::{Deserialize, Serialize};

// Current crate
use pill_engine::{KeptLayoutDeclaration, ResourceId, World};

// =============================================================================
// Constants
// =============================================================================

/// Version of the record format.
///
/// A record written by a different version is discarded instead of compared: a
/// change to what is hashed would otherwise read as "every layout changed" and
/// drop every declared resource once.
pub(crate) const LAYOUT_RECORD_VERSION: u32 = 1;

/// Directory under the workspace root that holds one record per subject.
const LAYOUT_RECORD_DIRECTORY: &str = "pill_standalone_temp/layout_records";

/// FNV-1a 64-bit offset basis.
const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;

/// FNV-1a 64-bit prime.
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Hash for a file that cannot be read at all.
///
/// It differs from any hash real file contents produce, so a source that goes
/// missing reads as a change, and one that comes back reads as a change again.
const MISSING_SOURCE_HASH: u64 = 0;

// =============================================================================
// Types
// =============================================================================

/// Where a subject's record lives, and what its declared paths resolve against.
///
/// A declaration names its sources relative to the crate that declares the
/// resource, which is the parent of the watched `src` directory. The record is
/// keyed by the subject, so one module's record never answers for another's.
#[derive(Debug, Clone, Copy)]
pub(crate) struct LayoutRecordTarget<'a> {
    /// Root of the engine workspace. Both the lockfile and the record
    /// directory sit under it.
    workspace_root: &'a Path,
    /// Crate root of the subject. A declared source path is resolved against
    /// it.
    source_directory: &'a Path,
    /// Subject name. The record file is named after it, with a `.json`
    /// extension.
    record_key: &'a str,
}

impl<'a> LayoutRecordTarget<'a> {
    /// Builds a target from the values a module configuration carries.
    ///
    /// `watch_directory` is the `src` directory the host watches, so its parent
    /// is the crate root that declared source paths resolve against. A path
    /// with no file name, such as a filesystem root or one ending in `..`, is
    /// used as it is.
    pub(crate) fn new(
        workspace_root: &'a Path,
        watch_directory: &'a Path,
        record_key: &'a str,
    ) -> Self {
        let source_directory = match watch_directory.file_name() {
            Some(_) => watch_directory.parent().unwrap_or(watch_directory),
            None => watch_directory,
        };
        Self {
            workspace_root,
            source_directory,
            record_key,
        }
    }

    /// Path of this subject's record file.
    pub(crate) fn record_path(&self) -> PathBuf {
        self.workspace_root
            .join(LAYOUT_RECORD_DIRECTORY)
            .join(format!("{}.json", self.record_key))
    }

    /// Path of the workspace lockfile.
    ///
    /// Every artifact resolves its dependencies through this one file, so it is
    /// the authority on a declared crate's version.
    fn cargo_lock_path(&self) -> PathBuf {
        self.workspace_root.join("Cargo.lock")
    }
}

/// One declared source file and the hash of its contents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SourceDigest {
    /// The path as the resource declared it.
    pub(crate) path: String,
    /// FNV-1a of the file's contents, or [`MISSING_SOURCE_HASH`] when the file
    /// could not be read.
    pub(crate) hash: u64,
}

/// One declared crate and the versions the lockfile resolved for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct DependencyVersion {
    /// The crate name as the resource declared it.
    pub(crate) name: String,
    /// The versions the lockfile lists for the crate, sorted and without
    /// duplicates, or empty when the lockfile lists none.
    pub(crate) versions: Vec<String>,
}

/// One resource's declared layout, as one load saw it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ResourceLayoutRecord {
    /// Full path of the declaring Rust type.
    pub(crate) resource: String,
    /// The declared sources with their content hashes.
    pub(crate) sources: Vec<SourceDigest>,
    /// The declared crates with their resolved versions.
    pub(crate) dependencies: Vec<DependencyVersion>,
    /// One hash over both lists, which is what a later load compares.
    pub(crate) fingerprint: u64,
}

/// Every declared resource one subject claimed when it loaded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct LayoutRecord {
    /// Format version the record was written with.
    pub(crate) version: u32,
    /// One entry per resource that declared a layout, sorted by resource.
    pub(crate) resources: Vec<ResourceLayoutRecord>,
}

impl LayoutRecord {
    /// An empty record. It lists no resources, so a load that compares against
    /// it finds nothing to change and keeps every value.
    fn empty() -> Self {
        Self {
            version: LAYOUT_RECORD_VERSION,
            resources: Vec::new(),
        }
    }

    /// The entry recorded for one declaring type.
    fn layout_of(&self, resource_type_path: &str) -> Option<&ResourceLayoutRecord> {
        self.resources
            .iter()
            .find(|entry| entry.resource == resource_type_path)
    }
}

/// One declared resource whose layout differs from what the record holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LayoutChange {
    /// Full path of the declaring type, for the warning.
    pub(crate) resource: String,
    /// The resource's world id, so the caller can release and drop it.
    pub(crate) id: ResourceId,
    /// Declared sources whose content differs, or that appeared or vanished.
    pub(crate) changed_sources: Vec<String>,
    /// Declared crates whose resolved version differs.
    pub(crate) changed_dependencies: Vec<String>,
}

// =============================================================================
// Fingerprinting
// =============================================================================

/// Folds `bytes` into an FNV-1a hash.
fn fnv1a(mut hash: u64, bytes: &[u8]) -> u64 {
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

/// Hash of one file's contents, or [`MISSING_SOURCE_HASH`] when it cannot be
/// read.
///
/// A file of length zero hashes to the offset basis, never to the sentinel, so
/// "empty" and "missing" stay apart.
pub(crate) fn hash_source_file(source_directory: &Path, declared_path: &str) -> u64 {
    match std::fs::read(source_directory.join(declared_path)) {
        Ok(contents) => fnv1a(FNV_OFFSET_BASIS, &contents),
        Err(_) => MISSING_SOURCE_HASH,
    }
}

/// One hash over a layout's sources and dependencies.
///
/// Both lists are sorted first, sources by path and crates by name, so the
/// order a resource declares them in cannot change the fingerprint. Adding a
/// crate to the lockfile that no resource declares changes nothing.
fn fold_layout(sources: &[SourceDigest], dependencies: &[DependencyVersion]) -> u64 {
    let mut sorted_sources: Vec<&SourceDigest> = sources.iter().collect();
    sorted_sources.sort_by(|left, right| left.path.cmp(&right.path));
    let mut sorted_dependencies: Vec<&DependencyVersion> = dependencies.iter().collect();
    sorted_dependencies.sort_by(|left, right| left.name.cmp(&right.name));

    let mut hash = fnv1a(FNV_OFFSET_BASIS, b"pill-layout-v1");
    for source in sorted_sources {
        hash = fnv1a(hash, source.path.as_bytes());
        hash = fnv1a(hash, &source.hash.to_le_bytes());
    }
    for dependency in sorted_dependencies {
        hash = fnv1a(hash, dependency.name.as_bytes());
        for version in &dependency.versions {
            hash = fnv1a(hash, version.as_bytes());
        }
    }
    hash
}

/// The versions the workspace lockfile resolves for each package.
///
/// A package can appear more than once when two dependents pin different
/// versions, so each name maps to a list. The lockfile is read once per
/// comparison or write, not once per resource.
#[derive(Debug, Default)]
pub(crate) struct LockfileVersions {
    versions_by_package: BTreeMap<String, Vec<String>>,
}

impl LockfileVersions {
    /// Reads the lockfile at `lockfile_path`.
    ///
    /// A missing or unparsable lockfile yields an empty map, so every declared
    /// crate reads as "not in the lockfile", the same answer a crate that was
    /// never there gets. A load never fails because of it.
    pub(crate) fn read(lockfile_path: &Path) -> Self {
        let Ok(lockfile_text) = std::fs::read_to_string(lockfile_path) else {
            return Self::default();
        };
        let Ok(lockfile_document) = lockfile_text.parse::<toml_edit::DocumentMut>() else {
            return Self::default();
        };
        let mut versions_by_package: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let Some(packages) = lockfile_document
            .get("package")
            .and_then(|item| item.as_array_of_tables())
        else {
            return Self::default();
        };
        for package in packages {
            let name = package.get("name").and_then(|field| field.as_str());
            let version = package.get("version").and_then(|field| field.as_str());
            if let (Some(name), Some(version)) = (name, version) {
                versions_by_package
                    .entry(name.to_owned())
                    .or_default()
                    .push(version.to_owned());
            }
        }
        for versions in versions_by_package.values_mut() {
            versions.sort();
            versions.dedup();
        }
        Self {
            versions_by_package,
        }
    }

    /// The versions resolved for `package_name`, empty when the lockfile lists
    /// none.
    fn package_versions(&self, package_name: &str) -> Vec<String> {
        self.versions_by_package
            .get(package_name)
            .cloned()
            .unwrap_or_default()
    }
}

/// Builds one resource's record from its declaration. Each declared file is
/// read as it is at the time of the call.
pub(crate) fn measure_resource_layout(
    declaration: &KeptLayoutDeclaration,
    source_directory: &Path,
    lockfile: &LockfileVersions,
) -> ResourceLayoutRecord {
    let sources: Vec<SourceDigest> = declaration
        .sources
        .iter()
        .map(|path| SourceDigest {
            path: path.clone(),
            hash: hash_source_file(source_directory, path),
        })
        .collect();
    let dependencies: Vec<DependencyVersion> = declaration
        .dependencies
        .iter()
        .map(|dependency_name| DependencyVersion {
            name: dependency_name.clone(),
            versions: lockfile.package_versions(dependency_name),
        })
        .collect();
    ResourceLayoutRecord {
        resource: declaration.declaring_type_name.clone(),
        fingerprint: fold_layout(&sources, &dependencies),
        sources,
        dependencies,
    }
}

// =============================================================================
// Reading and writing the record
// =============================================================================

/// Reads a subject's record.
///
/// A missing, unreadable or version-mismatched record reads as empty: the next
/// load then finds nothing to compare against and keeps every value instead of
/// dropping one.
pub(crate) fn read_record(target: &LayoutRecordTarget<'_>) -> LayoutRecord {
    let Ok(record_text) = std::fs::read_to_string(target.record_path()) else {
        return LayoutRecord::empty();
    };
    let Ok(record) = serde_json::from_str::<LayoutRecord>(&record_text) else {
        return LayoutRecord::empty();
    };
    if record.version != LAYOUT_RECORD_VERSION {
        return LayoutRecord::empty();
    }
    record
}

/// Writes a subject's record for the resources the generation claims.
///
/// Best effort, like the artifact stamp: a record that cannot be written leaves
/// the next load treating every declared resource as undeclared, which keeps
/// the values instead of dropping them.
pub(crate) fn write_record(
    world: &World,
    target: &LayoutRecordTarget<'_>,
    claimed_resource_ids: &[ResourceId],
) {
    // Step 1: Measure every claimed resource that declared a layout.
    let lockfile = LockfileVersions::read(&target.cargo_lock_path());
    let mut resources = Vec::new();
    for id in claimed_resource_ids {
        let Some(declaration) = world.kept_layout_declaration(*id) else {
            continue;
        };
        resources.push(measure_resource_layout(
            &declaration,
            target.source_directory,
            &lockfile,
        ));
    }
    resources.sort_by(|left, right| left.resource.cmp(&right.resource));
    let record = LayoutRecord {
        version: LAYOUT_RECORD_VERSION,
        resources,
    };
    // Step 2: Serialize the record and write it to its file.
    let Ok(record_json) = serde_json::to_string_pretty(&record) else {
        return;
    };
    let record_path = target.record_path();
    if let Some(parent) = record_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(record_path, record_json);
}

/// Compares each claimed resource's current layout with the record, reporting
/// the ones that changed.
///
/// Only resources that declared a layout are compared. A resource with no
/// declaration, or one the record does not list, is not a change: its value is
/// kept whenever the new generation registers the type again. A record that
/// lists a resource the current generation no longer registers is ignored for
/// the same reason, because the retirement path drops those values.
pub(crate) fn changed_layouts(
    world: &World,
    target: &LayoutRecordTarget<'_>,
    recorded_layout: &LayoutRecord,
    claimed_resource_ids: &[ResourceId],
) -> Vec<LayoutChange> {
    // Step 1: Collect the claimed resources that declared a layout. A
    // generation with none is the common case, and it must not read the
    // lockfile.
    let declarations: Vec<(ResourceId, KeptLayoutDeclaration)> = claimed_resource_ids
        .iter()
        .filter_map(|id| {
            world
                .kept_layout_declaration(*id)
                .map(|declaration| (*id, declaration))
        })
        .collect();
    if declarations.is_empty() {
        return Vec::new();
    }
    // Step 2: Measure each declaration and compare its fingerprint with the
    // record.
    let lockfile = LockfileVersions::read(&target.cargo_lock_path());
    let mut changes = Vec::new();
    for (id, declaration) in &declarations {
        let current = measure_resource_layout(declaration, target.source_directory, &lockfile);
        let Some(previous) = recorded_layout.layout_of(&current.resource) else {
            continue;
        };
        if previous.fingerprint == current.fingerprint {
            continue;
        }
        let changed_sources = changed_source_paths(previous, &current);
        let changed_dependencies = changed_dependency_names(previous, &current);
        changes.push(LayoutChange {
            resource: current.resource,
            id: *id,
            changed_sources,
            changed_dependencies,
        });
    }
    // Step 3: Sort by resource so the caller sees the changes in a stable
    // order.
    changes.sort_by(|left, right| left.resource.cmp(&right.resource));
    changes
}

/// The declared sources whose hash differs between two measurements.
fn changed_source_paths(
    previous: &ResourceLayoutRecord,
    current: &ResourceLayoutRecord,
) -> Vec<String> {
    let hash_of = |record: &ResourceLayoutRecord, path: &str| -> Option<u64> {
        record
            .sources
            .iter()
            .find(|source| source.path == path)
            .map(|source| source.hash)
    };
    let mut changed_paths: Vec<String> = current
        .sources
        .iter()
        .filter(|source| hash_of(previous, &source.path) != Some(source.hash))
        .map(|source| source.path.clone())
        .collect();
    changed_paths.extend(
        previous
            .sources
            .iter()
            .filter(|source| hash_of(current, &source.path).is_none())
            .map(|source| source.path.clone()),
    );
    changed_paths.sort();
    changed_paths.dedup();
    changed_paths
}

/// The declared crates whose resolved versions differ between two measurements.
fn changed_dependency_names(
    previous: &ResourceLayoutRecord,
    current: &ResourceLayoutRecord,
) -> Vec<String> {
    let versions_of = |record: &ResourceLayoutRecord, name: &str| -> Vec<String> {
        record
            .dependencies
            .iter()
            .find(|dependency| dependency.name == name)
            .map(|dependency| dependency.versions.clone())
            .unwrap_or_default()
    };
    let mut changed_names: Vec<String> = current
        .dependencies
        .iter()
        .filter(|dependency| versions_of(previous, &dependency.name) != dependency.versions)
        .map(|dependency| dependency.name.clone())
        .collect();
    changed_names.extend(
        previous
            .dependencies
            .iter()
            .filter(|dependency| versions_of(current, &dependency.name).is_empty())
            .filter(|dependency| !dependency.versions.is_empty())
            .map(|dependency| dependency.name.clone()),
    );
    changed_names.sort();
    changed_names.dedup();
    changed_names
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::ScratchDirectory;

    /// A declaration of the fixture type `fixture::Witness`, naming the sources
    /// and crates the arguments list.
    fn witness_declaration(sources: &[&str], dependencies: &[&str]) -> KeptLayoutDeclaration {
        KeptLayoutDeclaration {
            declaring_type_name: "fixture::Witness".to_owned(),
            sources: sources.iter().map(|path| (*path).to_owned()).collect(),
            dependencies: dependencies.iter().map(|name| (*name).to_owned()).collect(),
        }
    }

    /// Two loads of unchanged files produce the same fingerprint, and an edited
    /// file produces a different one.
    #[test]
    fn a_source_edit_changes_the_fingerprint() {
        let scratch_directory = ScratchDirectory::new("source_edit");
        scratch_directory.write("src/witness.rs", "pub struct Witness;");
        let lockfile = LockfileVersions::default();

        let first_load = measure_resource_layout(
            &witness_declaration(&["src/witness.rs"], &[]),
            scratch_directory.path(),
            &lockfile,
        );
        let second_unchanged_load = measure_resource_layout(
            &witness_declaration(&["src/witness.rs"], &[]),
            scratch_directory.path(),
            &lockfile,
        );
        assert_eq!(first_load.fingerprint, second_unchanged_load.fingerprint);

        scratch_directory.write("src/witness.rs", "pub struct Witness { extra: u32 }");
        let after_edit_load = measure_resource_layout(
            &witness_declaration(&["src/witness.rs"], &[]),
            scratch_directory.path(),
            &lockfile,
        );
        assert_ne!(first_load.fingerprint, after_edit_load.fingerprint);
    }

    /// A change to a declared crate's version changes the fingerprint. The
    /// order a resource lists its sources in does not change it.
    #[test]
    fn a_dependency_version_changes_the_fingerprint_but_declaration_order_does_not() {
        let scratch_directory = ScratchDirectory::new("dependency_version");
        scratch_directory.write("src/first.rs", "first");
        scratch_directory.write("src/second.rs", "second");
        scratch_directory.write(
            "Cargo.lock",
            "[[package]]\nname = \"fixture_dependency\"\nversion = \"1.0.0\"\n",
        );
        let lockfile = LockfileVersions::read(&scratch_directory.path().join("Cargo.lock"));

        let forward_order_load = measure_resource_layout(
            &witness_declaration(&["src/first.rs", "src/second.rs"], &["fixture_dependency"]),
            scratch_directory.path(),
            &lockfile,
        );
        let reversed_order_load = measure_resource_layout(
            &witness_declaration(&["src/second.rs", "src/first.rs"], &["fixture_dependency"]),
            scratch_directory.path(),
            &lockfile,
        );
        assert_eq!(
            forward_order_load.fingerprint,
            reversed_order_load.fingerprint
        );

        scratch_directory.write(
            "Cargo.lock",
            "[[package]]\nname = \"fixture_dependency\"\nversion = \"1.1.0\"\n",
        );
        let upgraded_lockfile =
            LockfileVersions::read(&scratch_directory.path().join("Cargo.lock"));
        let upgraded_version_load = measure_resource_layout(
            &witness_declaration(&["src/first.rs", "src/second.rs"], &["fixture_dependency"]),
            scratch_directory.path(),
            &upgraded_lockfile,
        );
        assert_ne!(
            forward_order_load.fingerprint,
            upgraded_version_load.fingerprint
        );
    }

    /// A record written by one load reads back unchanged, and one written with
    /// another format version reads as no record at all.
    #[test]
    fn a_record_round_trips_through_the_file_and_an_old_version_is_discarded() {
        let scratch_directory = ScratchDirectory::new("record_round_trip");
        scratch_directory.write("module/src/witness.rs", "contents");
        std::fs::create_dir_all(scratch_directory.path().join("module/src"))
            .expect("the crate root");
        let watch_directory = scratch_directory.path().join("module/src");
        let target =
            LayoutRecordTarget::new(scratch_directory.path(), &watch_directory, "fixture_module");

        let witness_layout_record = ResourceLayoutRecord {
            resource: "fixture::Witness".to_owned(),
            sources: vec![SourceDigest {
                path: "src/witness.rs".to_owned(),
                hash: hash_source_file(target.source_directory, "src/witness.rs"),
            }],
            dependencies: Vec::new(),
            fingerprint: 7,
        };
        let record = LayoutRecord {
            version: LAYOUT_RECORD_VERSION,
            resources: vec![witness_layout_record.clone()],
        };
        std::fs::create_dir_all(target.record_path().parent().expect("a record directory"))
            .expect("a record directory");
        std::fs::write(
            target.record_path(),
            serde_json::to_string(&record).expect("a serialized record"),
        )
        .expect("a written record");

        assert_eq!(read_record(&target), record);

        let other_version_record = LayoutRecord {
            version: LAYOUT_RECORD_VERSION + 1,
            resources: vec![witness_layout_record],
        };
        std::fs::write(
            target.record_path(),
            serde_json::to_string(&other_version_record).expect("a serialized record"),
        )
        .expect("a written record");
        assert_eq!(read_record(&target), LayoutRecord::empty());
    }

    /// The target resolves declared paths against the crate root, which is the
    /// parent of the watched `src` directory.
    #[test]
    fn the_source_directory_is_the_crate_root_of_the_watched_src_directory() {
        let workspace_root = Path::new("modules");
        let watch_directory = Path::new("../examples/local/project_rs/src");
        let target = LayoutRecordTarget::new(workspace_root, watch_directory, "project_rs");

        assert_eq!(
            target.source_directory,
            Path::new("../examples/local/project_rs")
        );
        assert_eq!(
            target.record_path(),
            Path::new("modules/pill_standalone_temp/layout_records/project_rs.json")
        );
    }
}
