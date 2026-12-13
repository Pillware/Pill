//! Gives an older project chain the sky pass the engine now expects it to
//! hold, once.
//!
//! # Responsibilities
//!
//! - Rewrite every loaded chain whose own file lives in the project being
//!   opened, when it already draws the PBR opaque pass and holds no sky pass
//!   ([`migrate_project_chains`]).
//!
//! # Design
//!
//! A chain that could draw a sky before this engine version writes its sky pass
//! through the scene, not through the file. Those chains now need the pass in
//! the file, so a project that showed a sky keeps showing one without its
//! author's attention.
//!
//! The migration runs once, at project load, before the first frame. Its marker
//! is the pass itself: a migrated chain holds a sky pass and is therefore no
//! longer eligible, so a second run changes nothing.
//!
//! It never edits module content, never edits a file outside the project the
//! process opened, and never patches the runtime without the file: the write
//! comes first, and a chain whose file cannot be written is left exactly as it
//! was - the log then says the scene draws no sky, and the two agree.

// Standard library
use std::path::{Path, PathBuf};

// External crates
use pill_engine::{asset_store, render_standalone, AssetManager, AssetReference};
use pill_rendering::{
    PipelinePassDocument, RenderPass, RenderingPipeline, RenderingPipelineDocument,
};

// Current crate
use crate::pipelines::pbr_pipeline::{insert_sky_pass, install, OPAQUE_PASS, SKY_PASS};

// =============================================================================
// Types
// =============================================================================

/// What [`migrate_project_chains`] changed, so the caller can say so.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct MigratedChains {
    /// The chain files that gained the sky pass, in the order they were found.
    pub migrated: Vec<PathBuf>,
    /// The chain files that could not be rewritten, each with the reason.
    pub refused: Vec<(PathBuf, String)>,
}

// =============================================================================
// Free Functions
// =============================================================================

/// Gives every eligible chain in `project_root` its sky pass, once.
///
/// A chain is eligible when its own file lives under `project_root`, it is not
/// module content, it runs the PBR opaque pass, and it holds no sky pass. The
/// pass it gains is the one [`install`] builds, directly after the opaque pass.
///
/// Idempotent: the pass's presence is the marker, so a second call finds
/// nothing to do.
pub fn migrate_project_chains(assets: &mut AssetManager, project_root: &Path) -> MigratedChains {
    let mut report = MigratedChains::default();

    // Step 1: The pass a chain gains has to exist first. Installing the chain
    // is idempotent, and it also gives the store the sky shader the pass names.
    if install(assets).is_err() {
        return report;
    }
    let Some(sky_pass_handle) = assets.handle_by_name::<RenderPass>(SKY_PASS) else {
        return report;
    };
    let Some(opaque_pass_handle) = assets.handle_by_name::<RenderPass>(OPAQUE_PASS) else {
        return report;
    };

    // Step 2: Every loaded chain, by the file it came from.
    let loaded_chains: Vec<(pill_engine::Handle<RenderingPipeline>, String)> = assets
        .iter_handles::<RenderingPipeline>()
        .filter_map(|(chain_handle, _)| {
            assets
                .name_of(chain_handle)
                .map(|name| (chain_handle, name.to_owned()))
        })
        .collect();
    for (chain_handle, name) in loaded_chains {
        let asset_path = Path::new(&name);
        if asset_store::is_module_asset(asset_path) {
            continue;
        }
        let Some(file) = asset_store::locate_file(asset_path) else {
            continue;
        };
        if !is_under(&file, project_root) {
            continue;
        }
        let Some(chain) = assets.get(chain_handle) else {
            continue;
        };
        // Only a chain shaped like the one the old sky path wrote into: it runs
        // the PBR opaque pass, and the pass it gains has a place to go.
        if !chain
            .passes
            .iter()
            .any(|entry| entry.pass == opaque_pass_handle)
        {
            continue;
        }
        if chain
            .passes
            .iter()
            .any(|entry| entry.pass == sky_pass_handle)
        {
            continue;
        }

        // Step 3: Build the migrated chain, write it, and only then hand it to
        // the runtime, so the file and the running process never disagree.
        let mut migrated_chain = chain.clone();
        if !insert_sky_pass(&mut migrated_chain, opaque_pass_handle, sky_pass_handle) {
            continue;
        }
        let Some(guid) = assets.guid_of(chain_handle) else {
            continue;
        };
        let document = chain_document(assets, &migrated_chain);
        let bytes = match render_standalone::<RenderingPipeline>(guid, &document) {
            Ok(bytes) => bytes,
            Err(error) => {
                report.refused.push((file, error.to_string()));
                continue;
            }
        };
        match asset_store::write_replacing(&file, &bytes) {
            Ok(()) => {
                if let Some(chain_slot) = assets.get_mut(chain_handle) {
                    *chain_slot = migrated_chain;
                }
                report.migrated.push(file);
            }
            // A root the process may not write leaves the chain alone, and the
            // runtime keeps the chain it loaded from that file.
            Err(error) => report.refused.push((file, error.to_string())),
        }
    }
    report
}

/// `chain` as its file holds it, with each pass by the guid it is stored under.
fn chain_document(assets: &AssetManager, chain: &RenderingPipeline) -> RenderingPipelineDocument {
    RenderingPipelineDocument {
        passes: chain
            .passes
            .iter()
            .map(|entry| PipelinePassDocument {
                pass: AssetReference::from_handle(assets, entry.pass)
                    .unwrap_or_else(AssetReference::unset),
                enabled: entry.enabled,
            })
            .collect(),
    }
}

/// Whether `file` is inside `project_root`, by their resolved paths so a
/// relative root and an absolute file compare.
fn is_under(file: &Path, project_root: &Path) -> bool {
    let root = project_root
        .canonicalize()
        .unwrap_or_else(|_| project_root.to_path_buf());
    let file = file.canonicalize().unwrap_or_else(|_| file.to_path_buf());
    file.starts_with(root)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use pill_engine::{AssetGuid, StandaloneAsset};

    /// The mounts are process-wide, so these tests take turns.
    static MIGRATION_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn migration_test_lock() -> std::sync::MutexGuard<'static, ()> {
        MIGRATION_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Writes `text` as `relative` under `root`, creating the folders.
    fn write_file(root: &Path, relative: &str, text: &str) {
        let path = root.join(relative);
        std::fs::create_dir_all(path.parent().expect("a parent folder")).expect("the folders");
        std::fs::write(&path, text).expect("the file");
    }

    /// A chain file that runs the pass stored under `pass_guid` and nothing
    /// else.
    fn chain_file_text(guid: AssetGuid, pass_guid: AssetGuid) -> String {
        format!(
            "format_version: 1\nasset_type: {}\nguid: {guid}\nasset:\n  passes:\n  - guid: {pass_guid}\n    enabled: true\n",
            RenderingPipeline::metadata_type_name()
        )
    }

    /// A store holding the opaque pass, a mounted project, and the chain its
    /// file names.
    fn project_with_chain(
        chain_relative: &str,
        include_opaque_pass: bool,
    ) -> (
        AssetManager,
        PathBuf,
        pill_engine::Handle<RenderingPipeline>,
    ) {
        let root = std::env::temp_dir().join(format!(
            "pill-chain-migration-{}",
            AssetGuid::random().expect("a fresh guid")
        ));
        std::fs::create_dir_all(&root).expect("the project folder");

        let mut assets = AssetManager::new();
        crate::declare_crate_roots();
        install(&mut assets).expect("the chain installs");
        let opaque_pass_handle = assets
            .handle_by_name::<RenderPass>(OPAQUE_PASS)
            .expect("the opaque pass");
        let opaque_pass_guid = assets
            .guid_of(opaque_pass_handle)
            .expect("the opaque pass is keyed by a guid");
        let chain_guid = AssetGuid::random().expect("a fresh guid");
        write_file(
            &root,
            chain_relative,
            &chain_file_text(chain_guid, opaque_pass_guid),
        );

        asset_store::mount_directory(&root);
        let chain_handle = assets
            .import_standalone::<RenderingPipeline>(Path::new(chain_relative))
            .expect("the chain imports")
            .handle;
        if !include_opaque_pass {
            assets
                .get_mut(chain_handle)
                .expect("the chain is loaded")
                .passes
                .clear();
        }
        (assets, root, chain_handle)
    }

    /// An older chain gains the sky pass once, in its own file, and the chain
    /// the store holds agrees with the file.
    #[test]
    fn an_older_chain_gains_the_sky_pass_once() {
        let _lock = migration_test_lock();
        let (mut assets, root, chain_handle) =
            project_with_chain("res/pipelines/project.pipeline", true);
        let chain_file = root.join("res/pipelines/project.pipeline");

        let report = migrate_project_chains(&mut assets, &root);

        assert_eq!(report.migrated, vec![chain_file.clone()]);
        assert!(report.refused.is_empty());
        let sky_pass_handle = assets
            .handle_by_name::<RenderPass>(SKY_PASS)
            .expect("the sky pass");
        let opaque_pass_handle = assets
            .handle_by_name::<RenderPass>(OPAQUE_PASS)
            .expect("the opaque pass");
        let chain = assets.get(chain_handle).expect("the chain is loaded");
        assert_eq!(chain.passes.len(), 2);
        assert_eq!(
            chain.passes[0].pass, opaque_pass_handle,
            "the opaque pass keeps its place"
        );
        assert_eq!(
            chain.passes[1].pass, sky_pass_handle,
            "the sky pass lands directly after it"
        );
        let written = std::fs::read_to_string(&chain_file).expect("the file is there");
        assert!(
            written.contains(&assets.guid_of(sky_pass_handle).unwrap().to_string()),
            "the file names the sky pass: {written}"
        );

        // The pass's presence is the marker: a second run changes nothing.
        let second_report = migrate_project_chains(&mut assets, &root);
        assert!(second_report.migrated.is_empty());
        assert_eq!(
            std::fs::read_to_string(&chain_file).expect("the file is there"),
            written,
            "the second run leaves the file byte-identical"
        );
        asset_store::mount_directory("");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A chain that does not run the opaque pass, and one that already holds
    /// the sky pass, are left alone.
    #[test]
    fn a_chain_that_is_not_pbr_shaped_or_already_migrated_is_left_alone() {
        let _lock = migration_test_lock();
        let (mut assets, root, chain_handle) =
            project_with_chain("res/pipelines/project.pipeline", false);
        let chain_file = root.join("res/pipelines/project.pipeline");
        let before = std::fs::read_to_string(&chain_file).expect("the file is there");

        let report = migrate_project_chains(&mut assets, &root);

        assert!(report.migrated.is_empty());
        assert_eq!(
            std::fs::read_to_string(&chain_file).expect("the file is there"),
            before,
            "a chain with no opaque pass keeps its file"
        );
        assert!(assets
            .get(chain_handle)
            .expect("the chain is loaded")
            .passes
            .is_empty());
        asset_store::mount_directory("");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A file the process may not write leaves both the file and the runtime
    /// chain as they were, and says which file it was.
    #[test]
    fn an_unwritable_chain_file_is_refused_and_left_alone() {
        let _lock = migration_test_lock();
        let (mut assets, root, chain_handle) =
            project_with_chain("res/pipelines/project.pipeline", true);
        let chain_file = root.join("res/pipelines/project.pipeline");
        let before = std::fs::read_to_string(&chain_file).expect("the file is there");
        let opaque_pass_handle = assets
            .handle_by_name::<RenderPass>(OPAQUE_PASS)
            .expect("the opaque pass");
        let sky_pass_handle = assets
            .handle_by_name::<RenderPass>(SKY_PASS)
            .expect("the sky pass");

        // A read-only file is what a shared checkout or a version-control
        // sandbox looks like, and every platform refuses the replacement.
        let original_permissions = std::fs::metadata(&chain_file)
            .expect("the file's metadata")
            .permissions();
        let mut read_only_permissions = original_permissions.clone();
        read_only_permissions.set_readonly(true);
        std::fs::set_permissions(&chain_file, read_only_permissions).expect("a read-only file");

        let report = migrate_project_chains(&mut assets, &root);

        std::fs::set_permissions(&chain_file, original_permissions)
            .expect("the permissions the file had");

        assert!(report.migrated.is_empty());
        assert_eq!(report.refused.len(), 1);
        assert_eq!(report.refused[0].0, chain_file);
        assert_eq!(
            std::fs::read_to_string(&chain_file).expect("the file is there"),
            before,
            "the file is left exactly as it was"
        );
        let chain = assets.get(chain_handle).expect("the chain is loaded");
        assert_eq!(
            chain.passes.len(),
            1,
            "the runtime chain is not patched when the file cannot be"
        );
        assert_eq!(chain.passes[0].pass, opaque_pass_handle);
        assert_ne!(chain.passes[0].pass, sky_pass_handle);
        asset_store::mount_directory("");
        let _ = std::fs::remove_dir_all(&root);
    }
}
