//! A cache of GPU data by file path, limited by bytes rather than by a count.
//!
//! # Responsibilities
//!
//! - Keep a value built from a file, keyed by its path, and say whether a
//!   caller's copy is still the one built from the file's current contents
//!   ([`Cache::fresh_value`]).
//! - Drop the entries used longest ago once the cache is over its byte budget
//!   ([`Cache::insert`]).
//!
//! # Design
//!
//! It holds a file's contents on the GPU, which go stale once the file changes.
//! Using an entry moves it to the newest position, so the limit drops the
//! entries used longest ago rather than the one on screen. The newest entry is
//! never dropped, even when it alone is over the limit, so a file bigger than
//! the whole cache still draws.

// Standard library
use std::collections::{HashMap, VecDeque};
use std::time::SystemTime;

// =============================================================================
// Budgeted Cache
// =============================================================================

/// A cache of GPU data by file path, limited by bytes rather than by a count.
pub(crate) struct Cache<V> {
    /// The cached values by path, each with the modified time it was built
    /// from.
    cached_values_by_path: HashMap<String, (Option<SystemTime>, V)>,
    /// The paths, oldest first, each with the bytes it holds. This is the
    /// order entries are dropped in.
    pub(crate) paths_oldest_first: VecDeque<(String, u64)>,
    /// The bytes every entry holds together.
    pub(crate) held_bytes: u64,
    /// How many bytes the cache may hold.
    byte_budget: u64,
}

impl<V: Clone> Cache<V> {
    /// An empty cache that may hold `byte_budget` bytes.
    pub(crate) fn new(byte_budget: u64) -> Self {
        Self {
            cached_values_by_path: HashMap::new(),
            paths_oldest_first: VecDeque::new(),
            held_bytes: 0,
            byte_budget,
        }
    }

    /// Returns the cached value for `path` if it was built from `modified_at`.
    ///
    /// Using the value makes its entry the newest one.
    pub(crate) fn fresh_value(&mut self, path: &str, modified_at: Option<SystemTime>) -> Option<V> {
        let (cached_modified_at, cached_value) = self.cached_values_by_path.get(path)?;
        if *cached_modified_at != modified_at {
            return None;
        }
        let stored_value = cached_value.clone();
        if let Some(index) = self
            .paths_oldest_first
            .iter()
            .position(|(key, _)| key == path)
        {
            if let Some(used_entry) = self.paths_oldest_first.remove(index) {
                self.paths_oldest_first.push_back(used_entry);
            }
        }
        Some(stored_value)
    }

    /// Stores `cached_value` as the newest entry, drops the oldest entries until the
    /// cache fits its limit again, and returns the paths it dropped.
    ///
    /// The entry just stored is never dropped, so the cache may hold one entry
    /// that is larger than the whole budget.
    pub(crate) fn insert(
        &mut self,
        path: &str,
        modified_at: Option<SystemTime>,
        cached_value: V,
        cached_value_bytes: u64,
    ) -> Vec<String> {
        self.forget_held_bytes(path);
        self.cached_values_by_path
            .insert(path.to_owned(), (modified_at, cached_value));
        self.paths_oldest_first
            .push_back((path.to_owned(), cached_value_bytes));
        self.held_bytes += cached_value_bytes;
        let mut dropped_paths = Vec::new();
        while self.held_bytes > self.byte_budget && self.paths_oldest_first.len() > 1 {
            let Some((evicted_path, evicted_bytes)) = self.paths_oldest_first.pop_front() else {
                break;
            };
            self.held_bytes = self.held_bytes.saturating_sub(evicted_bytes);
            self.cached_values_by_path.remove(&evicted_path);
            dropped_paths.push(evicted_path);
        }
        dropped_paths
    }

    /// Removes the bytes recorded for `path` from the total. An insert calls
    /// this before it replaces that entry, so its old bytes are not counted
    /// twice.
    fn forget_held_bytes(&mut self, path: &str) {
        if let Some(index) = self
            .paths_oldest_first
            .iter()
            .position(|(key, _)| key == path)
        {
            if let Some((_, removed_bytes)) = self.paths_oldest_first.remove(index) {
                self.held_bytes = self.held_bytes.saturating_sub(removed_bytes);
            }
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// The budget the tests use: a 4K texture's bytes, so one such entry fills
    /// it and a second pushes the first out.
    const BUDGET_BYTES: u64 = 4096 * 4096 * 4;

    /// A 4K texture is 64 MB, so browsing a folder of them must not keep every
    /// one resident.
    #[test]
    fn browsing_many_textures_keeps_the_cache_under_its_budget() {
        let mut cache = Cache::new(BUDGET_BYTES);
        for index in 0..100u32 {
            let path = format!("textures/t{index}.png");
            let dropped_paths = cache.insert(&path, None, index, BUDGET_BYTES);
            // The cache drops as it grows, so it holds at most the budget,
            // unless one texture alone is larger than the whole budget.
            assert!(
                cache.held_bytes <= BUDGET_BYTES || cache.paths_oldest_first.len() == 1,
                "{} bytes held after {index} textures",
                cache.held_bytes
            );
            assert_eq!(dropped_paths.len(), usize::from(index > 0));
        }
        // The texture inserted last is the one that stays, because it is the
        // newest.
        assert_eq!(
            cache
                .paths_oldest_first
                .back()
                .map(|(path, _)| path.as_str()),
            Some("textures/t99.png")
        );
        assert_eq!(cache.paths_oldest_first.len(), 1);
        assert_eq!(cache.fresh_value("textures/t99.png", None), Some(99));
    }

    /// A source larger than the whole cache still draws, because it is the
    /// newest entry and the limit never drops that one.
    #[test]
    fn a_source_larger_than_the_budget_is_still_kept() {
        let mut cache = Cache::new(BUDGET_BYTES);

        let dropped_paths = cache.insert("huge.png", None, 1, BUDGET_BYTES * 4);

        assert!(dropped_paths.is_empty());
        assert_eq!(cache.paths_oldest_first.len(), 1);
        assert_eq!(cache.held_bytes, BUDGET_BYTES * 4);
        assert_eq!(cache.fresh_value("huge.png", None), Some(1));
    }

    /// An entry used again survives the browse that would otherwise push it
    /// out.
    #[test]
    fn a_touched_entry_outlives_the_ones_around_it() {
        let mut cache = Cache::new(2 * BUDGET_BYTES);
        cache.insert("textures/a.png", None, 1, BUDGET_BYTES);
        cache.insert("textures/b.png", None, 2, BUDGET_BYTES);
        // Using `a` makes it the newest, so `b` is the one the budget drops.
        assert_eq!(cache.fresh_value("textures/a.png", None), Some(1));

        let dropped_paths = cache.insert("textures/c.png", None, 3, BUDGET_BYTES);

        assert_eq!(dropped_paths, vec!["textures/b.png".to_owned()]);
        assert_eq!(cache.fresh_value("textures/a.png", None), Some(1));
        assert_eq!(cache.fresh_value("textures/b.png", None), None);
    }

    /// A file whose modified time moved is not the cached entry: the preview
    /// decodes and uploads it again.
    #[test]
    fn a_file_that_moved_in_time_is_not_fresh() {
        let mut cache = Cache::new(BUDGET_BYTES);
        let modified_when_inserted = Some(SystemTime::UNIX_EPOCH);
        cache.insert("textures/a.png", modified_when_inserted, 1, 16);

        assert_eq!(
            cache.fresh_value("textures/a.png", modified_when_inserted),
            Some(1)
        );
        assert_eq!(cache.fresh_value("textures/a.png", None), None);
    }
}
