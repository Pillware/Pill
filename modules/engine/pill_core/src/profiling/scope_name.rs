//! Interned scope names.
//!
//! # Responsibilities
//!
//! - Give every distinct scope name one small, `Copy` handle: [`ScopeName`].
//! - Store each name's text once, owned by this crate, for the process.
//! - Answer a lookup of a `&'static str` label by address first and by
//!   content second, so a reloaded image's copy of a label finds the existing
//!   handle.
//!
//! # Design
//!
//! A system name or a query label is built once when the system or query is
//! registered, so a scope can carry a handle instead of formatting its name on
//! every entry. A dynamic name is looked up through a small per-thread cache
//! first, so a hot name takes no shared lock after its first entry. Both the
//! cache and the table live in `pill_core.dll`, the one copy every DLL shares,
//! and the lookups are `#[inline(never)]` so they always reach it.

// Standard library
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, OnceLock};

/// A handle to a scope name stored once in this crate.
///
/// The text is `&'static str` because the table leaks its copies and never
/// frees them: a name outlives every image that asked for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ScopeName {
    id: u32,
    text: &'static str,
}

impl ScopeName {
    /// The handle nothing points at, for a scope with no interned name.
    pub const NONE: Self = Self { id: 0, text: "" };

    /// Interns `text`, returning the handle the same text always gets.
    #[inline(never)]
    pub fn intern(text: &str) -> Self {
        let hash = hash_text(text);
        if let Some(found) = cached(hash, text, None) {
            return found;
        }
        let (stored, id) = intern_global(text, None);
        remember(hash, stored, id);
        Self { id, text: stored }
    }

    /// Interns a `&'static str` label, looked up by address first.
    ///
    /// A reloaded image carries a fresh copy of the label's characters, so an
    /// address the table has never seen falls back to a content lookup and
    /// finds the handle the previous image made.
    #[inline(never)]
    pub fn from_static_label(label: &'static str) -> Self {
        let hash = hash_text(label);
        if let Some(found) = cached(hash, label, Some(label.as_ptr() as usize)) {
            return found;
        }
        let (stored, id) = intern_global(label, Some(label.as_ptr() as usize));
        remember(hash, stored, id);
        Self { id, text: stored }
    }

    /// The interned id, or `0` for [`ScopeName::NONE`].
    pub fn id(self) -> u32 {
        self.id
    }

    /// The handle an interned id names, or `None` for `0` and for an id this
    /// table never handed out.
    ///
    /// A scope that arrives **by id** - one a managed runtime interned once and
    /// kept - is opened with this handle, so the text it was interned under
    /// reaches the backends without being sent again.
    pub fn from_id(id: u32) -> Option<Self> {
        if id == 0 {
            return None;
        }
        let text = name_table().texts.get(id as usize - 1).copied()?;
        Some(Self { id, text })
    }

    /// Whether this is [`ScopeName::NONE`].
    pub fn is_none(self) -> bool {
        self.id == 0
    }

    /// The stored text.
    pub fn text(self) -> &'static str {
        self.text
    }
}

// =============================================================================
// Per-thread Cache
// =============================================================================

/// One remembered lookup: a text hash, the interned text and its id.
type CacheEntry = (u64, &'static str, u32);

/// The largest number of names one thread remembers before it starts over.
const CACHE_LIMIT: usize = 256;

thread_local! {
    static NAME_CACHE: RefCell<Vec<CacheEntry>> = const { RefCell::new(Vec::new()) };
}

fn cached(hash: u64, text: &str, address: Option<usize>) -> Option<ScopeName> {
    NAME_CACHE.with(|cache| {
        let cache = cache.borrow();
        if let Some(address) = address {
            if let Some((_, stored, id)) = cache
                .iter()
                .find(|(_, cached_text, _)| cached_text.as_ptr() as usize == address)
            {
                return Some(ScopeName {
                    id: *id,
                    text: stored,
                });
            }
        }
        cache
            .iter()
            .find(|(cached_hash, cached_text, _)| *cached_hash == hash && *cached_text == text)
            .map(|(_, stored, id)| ScopeName {
                id: *id,
                text: stored,
            })
    })
}

fn remember(hash: u64, text: &'static str, id: u32) {
    NAME_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.len() >= CACHE_LIMIT {
            cache.clear();
        }
        cache.push((hash, text, id));
    });
}

// =============================================================================
// Intern Table
// =============================================================================

#[derive(Default)]
struct NameTable {
    texts: Vec<&'static str>,
    by_text: HashMap<&'static str, u32>,
    by_address: HashMap<usize, u32>,
}

static NAMES: OnceLock<Mutex<NameTable>> = OnceLock::new();

fn name_table() -> MutexGuard<'static, NameTable> {
    NAMES
        .get_or_init(|| Mutex::new(NameTable::default()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn intern_global(text: &str, address: Option<usize>) -> (&'static str, u32) {
    let mut table = name_table();
    let known_by_address = address.and_then(|address| table.by_address.get(&address).copied());
    if let Some(id) = known_by_address {
        return (table.texts[id as usize - 1], id);
    }
    if let Some(&id) = table.by_text.get(text) {
        let stored = table.texts[id as usize - 1];
        if let Some(address) = address {
            table.by_address.insert(address, id);
        }
        return (stored, id);
    }
    let stored: &'static str = Box::leak(text.to_owned().into_boxed_str());
    let id = table.texts.len() as u32 + 1;
    table.texts.push(stored);
    table.by_text.insert(stored, id);
    if let Some(address) = address {
        table.by_address.insert(address, id);
    }
    (stored, id)
}

/// Returns the text of an interned name, or `""` for an id never handed out.
///
/// Only the recorder's node lines ask for it.
#[cfg(feature = "profiling")]
pub(crate) fn text_by_id(id: u32) -> &'static str {
    ScopeName::from_id(id).map_or("", ScopeName::text)
}

fn hash_text(text: &str) -> u64 {
    // FNV-1a: tiny, stable and good enough to skip most comparisons.
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}
