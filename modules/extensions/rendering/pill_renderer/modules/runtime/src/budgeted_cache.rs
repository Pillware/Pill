//! A cache of GPU data by file path, limited by bytes rather than by a count.
//!
//! # Responsibilities
//!
//! - Keep a value built from a file, keyed by its path, and say whether a
//!   caller's copy is still the one built from the file's current contents
//!   ([`BudgetedCache::fresh_value`]).
//! - Drop the entries used longest ago once the cache is over its byte budget
//!   ([`BudgetedCache::insert`]).
//!
//! # Design
//!
//! It holds a file's contents on the GPU, which go stale once the file changes.
//! Using an entry makes it the newest, so the limit drops what a person scrolled
//! past instead of what they are looking at. The newest entry is never dropped,
//! even when it is alone over the limit, so a source bigger than the whole cache
//! still draws.

// Standard library
use std::collections::{HashMap, VecDeque};
use std::time::SystemTime;

// =============================================================================
// Budgeted Cache
// =============================================================================

/// A cache of GPU data by file path, limited by bytes rather than by a count.
pub(crate) struct BudgetedCache<V> {
    /// The cached values by path, each with the modified time it was built
    /// from.
    cached_entries: HashMap<String, (Option<SystemTime>, V)>,
    /// The paths, oldest first, each with the bytes it holds. This is the
    /// order entries are dropped in.
    pub(crate) eviction_order: VecDeque<(String, u64)>,
    /// The bytes every entry holds together.
    pub(crate) bytes: u64,
    /// How many bytes the cache may hold.
    budget: u64,
}

impl<V: Clone> BudgetedCache<V> {
    /// An empty cache that may hold `budget` bytes.
    pub(crate) fn new(budget: u64) -> Self {
        Self {
            cached_entries: HashMap::new(),
            eviction_order: VecDeque::new(),
            bytes: 0,
            budget,
        }
    }

    /// Returns the cached value for `path` if it was built from `modified`.
    ///
    /// Using the value makes its entry the newest one.
    pub(crate) fn fresh_value(&mut self, path: &str, modified: Option<SystemTime>) -> Option<V> {
        let (cached, value) = self.cached_entries.get(path)?;
        if *cached != modified {
            return None;
        }
        let value = value.clone();
        if let Some(index) = self.eviction_order.iter().position(|(key, _)| key == path) {
            if let Some(entry) = self.eviction_order.remove(index) {
                self.eviction_order.push_back(entry);
            }
        }
        Some(value)
    }

    /// Stores `value` as the newest entry, drops entries until the cache fits
    /// its limit again, and returns the paths it dropped.
    pub(crate) fn insert(
        &mut self,
        path: &str,
        modified: Option<SystemTime>,
        value: V,
        bytes: u64,
    ) -> Vec<String> {
        self.forget(path);
        self.cached_entries
            .insert(path.to_owned(), (modified, value));
        self.eviction_order.push_back((path.to_owned(), bytes));
        self.bytes += bytes;
        let mut dropped = Vec::new();
        while self.bytes > self.budget && self.eviction_order.len() > 1 {
            let Some((path, bytes)) = self.eviction_order.pop_front() else {
                break;
            };
            self.bytes = self.bytes.saturating_sub(bytes);
            self.cached_entries.remove(&path);
            dropped.push(path);
        }
        dropped
    }

    /// Removes `path`'s bytes from the total, for the entry an insert
    /// replaces.
    fn forget(&mut self, path: &str) {
        if let Some(index) = self.eviction_order.iter().position(|(key, _)| key == path) {
            if let Some((_, bytes)) = self.eviction_order.remove(index) {
                self.bytes = self.bytes.saturating_sub(bytes);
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
    const BUDGET: u64 = 4096 * 4096 * 4;

    /// A 4K texture is 64 MB, so browsing a folder of them must not keep every
    /// one resident.
    #[test]
    fn browsing_many_textures_keeps_the_cache_under_its_budget() {
        let mut cache = BudgetedCache::new(BUDGET);
        for index in 0..100u32 {
            let path = format!("textures/t{index}.png");
            let dropped = cache.insert(&path, None, index, BUDGET);
            // The cache drops as it grows, so what it holds never climbs past
            // the budget.
            assert!(
                cache.bytes <= BUDGET || cache.eviction_order.len() == 1,
                "{} bytes held after {index} textures",
                cache.bytes
            );
            assert_eq!(dropped.len(), usize::from(index > 0));
        }
        // The tile a person is on is the one that stays.
        assert_eq!(
            cache.eviction_order.back().map(|(path, _)| path.as_str()),
            Some("textures/t99.png")
        );
        assert_eq!(cache.eviction_order.len(), 1);
        assert_eq!(cache.fresh_value("textures/t99.png", None), Some(99));
    }

    /// A source larger than the whole cache still draws, because it is the
    /// newest entry and the limit never drops that one.
    #[test]
    fn a_source_larger_than_the_budget_is_still_kept() {
        let mut cache = BudgetedCache::new(BUDGET);

        let dropped = cache.insert("huge.png", None, 1, BUDGET * 4);

        assert!(dropped.is_empty());
        assert_eq!(cache.eviction_order.len(), 1);
        assert_eq!(cache.bytes, BUDGET * 4);
        assert_eq!(cache.fresh_value("huge.png", None), Some(1));
    }

    /// An entry a person is looking at survives a browse that would otherwise
    /// push it out.
    #[test]
    fn a_touched_entry_outlives_the_ones_around_it() {
        let mut cache = BudgetedCache::new(2 * BUDGET);
        cache.insert("textures/a.png", None, 1, BUDGET);
        cache.insert("textures/b.png", None, 2, BUDGET);
        // Using `a` makes it the newest, so `b` is the one the budget drops.
        assert_eq!(cache.fresh_value("textures/a.png", None), Some(1));

        let dropped = cache.insert("textures/c.png", None, 3, BUDGET);

        assert_eq!(dropped, vec!["textures/b.png".to_owned()]);
        assert_eq!(cache.fresh_value("textures/a.png", None), Some(1));
        assert_eq!(cache.fresh_value("textures/b.png", None), None);
    }

    /// A file whose modified time moved is not the cached entry: the preview
    /// decodes and uploads it again.
    #[test]
    fn a_file_that_moved_in_time_is_not_fresh() {
        let mut cache = BudgetedCache::new(BUDGET);
        let before = Some(SystemTime::UNIX_EPOCH);
        cache.insert("textures/a.png", before, 1, 16);

        assert_eq!(cache.fresh_value("textures/a.png", before), Some(1));
        assert_eq!(cache.fresh_value("textures/a.png", None), None);
    }
}
