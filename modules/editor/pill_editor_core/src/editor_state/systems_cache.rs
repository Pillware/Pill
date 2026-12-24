//! The Systems tab's cached tier: the system rows resolve their access names
//! once per change of the registered system list.
//!
//! # Responsibilities
//!
//! - [`SystemsCache`]: keeps the last built rows beside the light engine
//!   snapshot and the extension names they were built from, and rebuilds only
//!   when one of those changed.
//!
//! # Design
//!
//! [`Engine::system_snapshots`] is the cheap per-frame view of the system list;
//! [`Engine::system_details`] resolves every access id to a name, which is the
//! expensive half. Comparing the snapshots the rows were built from with the
//! engine's current ones costs one cheap capture, and the rows share their name
//! lists through `Arc<[String]>`, so a frame that changes nothing hands the
//! same lists out again instead of copying them.

// External crates
use pill_engine::Engine;

// Current crate
use super::{build_system_summaries, SystemSummary};

// =============================================================================
// SystemsCache
// =============================================================================

/// The Systems tab's rows and the engine state they were built from.
#[derive(Clone, Debug, Default)]
pub struct SystemsCache {
    /// The light snapshots the rows were built from.
    snapshots: Vec<pill_engine::SystemSnapshot>,
    /// The extension names the owner labels were built with.
    extension_names: Vec<String>,
    /// The rows built from the two fields above.
    summaries: Vec<SystemSummary>,
}

impl SystemsCache {
    /// Returns this frame's system tier, rebuilding it only when the
    /// registered system list or the extension names changed.
    pub fn refresh(&mut self, engine: &Engine, extension_names: &[String]) -> Vec<SystemSummary> {
        let snapshots = engine.system_snapshots();
        let extension_names_changed = extension_names != self.extension_names.as_slice();
        if snapshots != self.snapshots || extension_names_changed {
            self.summaries =
                build_system_summaries(&snapshots, &engine.system_details(), extension_names);
            self.snapshots = snapshots;
            self.extension_names = extension_names.to_vec();
        }
        self.summaries.clone()
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// One resource the test's system reads, so its name list is never empty
    /// and an `Arc` comparison tells reused rows from rebuilt ones.
    struct Budget;
    impl pill_engine::Resource for Budget {}

    /// A cache hands the same resolved names out again while the system list
    /// stays as it was, and rebuilds after a registration or a toggle.
    #[test]
    fn the_cache_reuses_its_rows_until_the_system_list_changes() {
        let mut engine = Engine::new();
        engine.set_ecs_diagnostics_interval(None);
        engine.world_mut().register_resource::<Budget>();
        engine.register_system("tick", |_budget: pill_engine::Res<Budget>| {});

        let mut cache = SystemsCache::default();
        let first = cache.refresh(&engine, &[]);
        assert_eq!(first.len(), 1);
        let second = cache.refresh(&engine, &[]);
        assert_eq!(second.len(), 1);
        assert!(
            Arc::ptr_eq(&first[0].resource_reads, &second[0].resource_reads),
            "an unchanged system list reuses the names it already resolved"
        );

        engine.register_system("render", || {});
        let after_registration = cache.refresh(&engine, &[]);
        assert_eq!(
            after_registration.len(),
            2,
            "a registration rebuilds the rows"
        );
        assert!(
            !Arc::ptr_eq(
                &first[0].resource_reads,
                &after_registration[0].resource_reads
            ),
            "a rebuilt row carries newly resolved names"
        );

        assert!(engine.set_system_enabled("tick", false));
        let after_toggle = cache.refresh(&engine, &[]);
        assert!(!after_toggle[0].enabled, "a toggle rebuilds the rows");
    }
}
