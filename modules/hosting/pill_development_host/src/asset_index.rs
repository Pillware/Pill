//! The development host's index of the project's assets and of the resources
//! its modules ship: the world's [`AssetDatabase`].
//!
//! # Responsibilities
//!
//! - Build the index at startup from the directories the asset store reads
//!   ([`index_project_assets`]).
//! - Keep it current: after files change in the project's `res`
//!   ([`refresh_changed_assets`]) and after a module reload
//!   ([`follow_module_assets`]).
//! - Name the changed files that must not be loaded, because another file holds
//!   their guid ([`find_refused_copies`]).
//! - Warn once about each guid that two files claim.
//!
//! # Design
//!
//! The directories and their order come from
//! [`asset_directories`](pill_engine::asset_store::asset_directories), the same
//! list a read by path searches. A shipping build packs the same directories in
//! the same order, so a guid finds the same file in both.

// Standard library
use std::collections::BTreeSet;

// External crates
use pill_core::telemetry::telemetry_target;
use pill_core::{debug, info, warn};
use pill_engine::asset_store::asset_directories;
use pill_engine::{AssetDatabase, GuidConflict, ImportRegistry, World};

// =============================================================================
// Free Functions
// =============================================================================

/// Builds the world's [`AssetDatabase`], replacing any earlier one, and logs
/// what it indexed.
///
/// Call it once the project's directory is mounted and every module has
/// declared its resources and registered its asset types, because the types say
/// which file extensions are standalone assets.
pub(crate) fn index_project_assets(world: &mut World) {
    let registry = world
        .get_resource::<ImportRegistry>()
        .cloned()
        .unwrap_or_default();
    let directories = asset_directories();
    let database = AssetDatabase::from_directories(&directories, &registry);
    warn_new_conflicts(&database, &[]);
    info!(
        target: telemetry_target::ECS,
        directories = directories.len(),
        assets = database.len(),
        conflicts = database.conflicts().len(),
        "[assets] database indexed"
    );
    world.insert_resource(database);
}

/// Reads `changed_paths` again into the world's [`AssetDatabase`], in the order
/// given. Does nothing when the world has no database.
///
/// Each path is a source's path relative to `res`.
pub(crate) fn refresh_changed_assets(world: &mut World, changed_paths: &[String]) {
    let registry = world
        .get_resource::<ImportRegistry>()
        .cloned()
        .unwrap_or_default();
    let Some(database) = world.get_resource_mut::<AssetDatabase>() else {
        return;
    };
    let known_conflicts = database.conflicts().to_vec();
    for changed_path in changed_paths {
        database.refresh(changed_path, &registry);
    }
    warn_new_conflicts(database, &known_conflicts);
    debug!(
        target: telemetry_target::HOT_RELOAD,
        paths = changed_paths.len(),
        assets = database.len(),
        "[assets] database refreshed"
    );
}

/// Returns the paths of `changed_paths` whose guid another file already holds.
/// Empty when the world has no [`AssetDatabase`].
///
/// Such a file must not be loaded: the asset store keeps one asset per guid, so
/// the copy would take the guid and the file that owns it could not load.
pub(crate) fn find_refused_copies(world: &World, changed_paths: &[String]) -> BTreeSet<String> {
    let Some(database) = world.get_resource::<AssetDatabase>() else {
        return BTreeSet::new();
    };
    let registry = world
        .get_resource::<ImportRegistry>()
        .cloned()
        .unwrap_or_default();
    changed_paths
        .iter()
        .filter(|changed_path| database.find_guid_owner(changed_path, &registry).is_some())
        .cloned()
        .collect()
}

/// Reads the modules' resource directories again into the world's
/// [`AssetDatabase`] after a module reload. Does nothing when the world has no
/// database.
pub(crate) fn follow_module_assets(world: &mut World) {
    let registry = world
        .get_resource::<ImportRegistry>()
        .cloned()
        .unwrap_or_default();
    let Some(database) = world.get_resource_mut::<AssetDatabase>() else {
        return;
    };
    let known_conflicts = database.conflicts().to_vec();
    let directories = asset_directories();
    database.follow_module_directories(&directories, &registry);
    warn_new_conflicts(database, &known_conflicts);
    debug!(
        target: telemetry_target::HOT_RELOAD,
        directories = directories.len(),
        assets = database.len(),
        "[assets] database followed the reloaded modules"
    );
}

/// Warns about each guid conflict in `database` that `known_conflicts` does not
/// hold.
///
/// The refused file needs a guid of its own, which a `.meta` copied along with
/// its source does not have.
fn warn_new_conflicts(database: &AssetDatabase, known_conflicts: &[GuidConflict]) {
    for conflict in database.conflicts() {
        if known_conflicts.contains(conflict) {
            continue;
        }
        warn!(
            target: telemetry_target::ECS,
            guid = %conflict.guid,
            kept = conflict.kept.as_str(),
            refused = conflict.refused.as_str(),
            "[assets] two files claim one guid; the second is not indexed"
        );
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::lock_asset_mounts;
    use pill_engine::asset_store::{
        declare_module_root, forget_all_module_roots, mount_directory, AssetPack,
    };
    use pill_engine::{AssetGuid, AssetRecord};
    use std::path::Path;

    /// Writes a sourced asset and its `.meta` holding `guid` below `directory`.
    fn write_sourced_asset(directory: &Path, relative_path: &str, guid: &str) {
        let source_path = directory.join(relative_path);
        std::fs::create_dir_all(source_path.parent().unwrap()).unwrap();
        std::fs::write(&source_path, "source").unwrap();
        std::fs::write(
            directory.join(format!("{relative_path}.meta")),
            format!(
                r#"{{"format_version": 1, "asset_type": "pill_test::Note", "guid": "{guid}", "settings": {{}}}}"#
            ),
        )
        .unwrap();
    }

    /// One project indexed from its directories and from the pack a shipping
    /// build writes holds the same records, whether a file belongs to the
    /// project, to a module, or to both. A module directory declared later
    /// reaches the index through [`follow_module_assets`].
    #[test]
    fn the_directory_index_and_the_pack_index_agree() {
        let _mounted = lock_asset_mounts();
        let scratch_directory =
            std::env::temp_dir().join(format!("pill-asset-index-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&scratch_directory);
        let project_directory = scratch_directory.join("project");
        let first_module = scratch_directory.join("first");
        let second_module = scratch_directory.join("second");
        let guids: Vec<String> = (1..=5).map(|number| format!("{number:032x}")).collect();
        write_sourced_asset(&project_directory, "notes/own.note", &guids[0]);
        // The project replaces this file and gives it no `.meta`.
        std::fs::write(project_directory.join("notes/replaced.note"), "own").unwrap();
        write_sourced_asset(&first_module, "notes/replaced.note", &guids[1]);
        write_sourced_asset(&first_module, "notes/shipped.note", &guids[2]);
        write_sourced_asset(&second_module, "notes/shipped.note", &guids[3]);
        // This copy claims a guid the project's file holds.
        write_sourced_asset(&second_module, "notes/z_copy.note", &guids[0]);
        write_sourced_asset(&second_module, "notes/late.note", &guids[4]);

        forget_all_module_roots();
        mount_directory(&project_directory);
        declare_module_root("pill_first", &first_module, &[]);
        let mut world = World::new();
        index_project_assets(&mut world);
        let late_guid = AssetGuid::parse(&guids[4]).unwrap();
        let read_database = |world: &World| world.get_resource::<AssetDatabase>().unwrap().clone();
        assert!(read_database(&world).by_guid(late_guid).is_none());
        declare_module_root("pill_second", &second_module, &[]);
        follow_module_assets(&mut world);
        forget_all_module_roots();

        let pack_path = scratch_directory.join("assets.pillpack");
        pill_assets::write_asset_pack_with_roots(
            &project_directory,
            &[first_module, second_module],
            &pack_path,
        )
        .unwrap();
        let pack = AssetPack::parse(std::fs::read(&pack_path).unwrap()).unwrap();
        let pack_database = AssetDatabase::from_pack(&pack);

        let directory_database = read_database(&world);
        let collect_records = |database: &AssetDatabase| -> Vec<AssetRecord> {
            database.records().cloned().collect()
        };
        assert_eq!(
            collect_records(&directory_database),
            collect_records(&pack_database)
        );
        assert_eq!(directory_database.conflicts(), pack_database.conflicts());
        assert_eq!(directory_database.conflicts().len(), 1);
        assert_eq!(
            find_refused_copies(
                &world,
                &["notes/own.note".to_owned(), "notes/z_copy.note".to_owned()]
            ),
            BTreeSet::from(["notes/z_copy.note".to_owned()])
        );
        for (guid, expected_path) in [
            (&guids[0], Some("notes/own.note")),
            (&guids[1], Some("notes/replaced.note")),
            (&guids[2], Some("notes/shipped.note")),
            (&guids[3], None),
            (&guids[4], Some("notes/late.note")),
        ] {
            assert_eq!(
                directory_database
                    .by_guid(AssetGuid::parse(guid).unwrap())
                    .map(|record| record.path.as_str()),
                expected_path
            );
        }
        std::fs::remove_dir_all(&scratch_directory).unwrap();
    }
}
