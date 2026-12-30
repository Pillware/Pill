//! The Systems tab's cache: the system rows resolve their access names once per
//! change of the registered system list.
//!
//! # Responsibilities
//!
//! - [`SystemsCache`]: keeps the last built rows beside the engine snapshots
//!   they were built from, and rebuilds them only when those snapshots changed.
//!
//! # Design
//!
//! [`Engine::system_snapshots`] is the cheap per-frame view of the system list.
//! [`Engine::system_details`] resolves every access id to a name, which is the
//! expensive part. Each frame, the cache compares the snapshots its rows were
//! built from with the engine's current ones, which costs one cheap capture.
//! The rows share their name lists through `Arc<[String]>`, so a frame that
//! changes nothing returns the same lists instead of copying them.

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
    /// The snapshots the rows were built from.
    snapshots: Vec<pill_engine::SystemSnapshot>,
    /// The rows built from the snapshots above.
    summaries: Vec<SystemSummary>,
}

impl SystemsCache {
    /// Returns this frame's system rows, rebuilding them only when the
    /// registered system list changed.
    pub fn refresh(&mut self, engine: &Engine) -> Vec<SystemSummary> {
        let snapshots = engine.system_snapshots();
        if snapshots != self.snapshots {
            self.summaries = build_system_summaries(&snapshots, &engine.system_details());
            self.snapshots = snapshots;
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

    /// A resource the test's system reads, so its name list is never empty.
    /// Comparing the `Arc` pointers then tells reused rows from rebuilt ones.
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
        let first_rows = cache.refresh(&engine);
        assert_eq!(first_rows.len(), 1);
        let second_rows = cache.refresh(&engine);
        assert_eq!(second_rows.len(), 1);
        assert!(
            Arc::ptr_eq(
                &first_rows[0].resource_reads,
                &second_rows[0].resource_reads
            ),
            "an unchanged system list reuses the names it already resolved"
        );

        engine.register_system("render", || {});
        let rows_after_registration = cache.refresh(&engine);
        assert_eq!(
            rows_after_registration.len(),
            2,
            "a registration rebuilds the rows"
        );
        assert!(
            !Arc::ptr_eq(
                &first_rows[0].resource_reads,
                &rows_after_registration[0].resource_reads
            ),
            "a rebuilt row carries newly resolved names"
        );

        assert!(engine.set_system_enabled("tick", false));
        let rows_after_toggle = cache.refresh(&engine);
        assert!(!rows_after_toggle[0].enabled, "a toggle rebuilds the rows");
    }
}
