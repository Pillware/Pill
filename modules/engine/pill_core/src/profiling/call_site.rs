//! The static call sites profiling scopes come from.
//!
//! # Responsibilities
//!
//! - Declare [`CallSite`], the record a `profile_scope!` expansion keeps in a
//!   `static`.
//! - Intern each call site once, by content, into memory this crate owns, and
//!   hand every later entry the same id with one atomic load.
//! - Keep the latest line a call site was seen at, so a hot patch that moves a
//!   scope is still the same call site.
//!
//! # Design
//!
//! The `static` a macro expansion declares lives in the DLL that expanded it,
//! and the `static` inside a generic engine function lives in
//! `pill_engine_core.dll`. Neither image is ever unmapped, so a call site
//! stays readable for the whole process. The intern table, though, stores
//! owned copies: nothing in `pill_core` keeps a pointer into an image it
//! expects to go away.
//!
//! The id is cached in the call site itself, so the hot path is one relaxed
//! load. Interning functions are `#[inline(never)]` so the table they touch is
//! always the single copy inside `pill_core.dll`.

// Standard library
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

// Current crate
use crate::profiling::level::{self, ScopeDecision};

// =============================================================================
// Lane
// =============================================================================

/// Which profiling lane a scope belongs to.
///
/// The coarse lane holds scopes that run a bounded number of times per frame.
/// The fine lane holds investigative scopes, such as one per component access,
/// which change the timing they measure and stay off unless asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Lane {
    /// Scopes that run a bounded number of times per frame.
    Coarse,
    /// Investigative, per-call or per-entity scopes.
    Fine,
}

impl Lane {
    /// The lane's name as the exports spell it.
    #[allow(dead_code)]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Coarse => "coarse",
            Self::Fine => "fine",
        }
    }
}

// =============================================================================
// Call Site
// =============================================================================

/// One `profile_scope!` expansion, and the id it interns to.
///
/// [`CallSite::new`] is `const`, so a macro can put one in a `static` without
/// running anything at start-up.
pub struct CallSite {
    name: &'static str,
    function: &'static str,
    file: &'static str,
    line: AtomicU32,
    column: u32,
    color: u32,
    lane: Lane,
    id: AtomicU32,
    scope: AtomicU32,
}

impl CallSite {
    /// Builds a call site. Only a macro expansion or a test calls this.
    pub const fn new(
        name: &'static str,
        function: &'static str,
        file: &'static str,
        line: u32,
        column: u32,
        color: u32,
        lane: Lane,
    ) -> Self {
        Self {
            name,
            function,
            file,
            line: AtomicU32::new(line),
            column,
            color,
            lane,
            id: AtomicU32::new(0),
            scope: AtomicU32::new(0),
        }
    }

    /// The scope name this expansion wrote, or the source-site text a
    /// `name =` form carries in its place.
    pub fn name(&self) -> &'static str {
        self.name
    }

    /// The module path the expansion was compiled in.
    pub fn function(&self) -> &'static str {
        self.function
    }

    /// The source file the expansion was compiled in.
    pub fn file(&self) -> &'static str {
        self.file
    }

    /// The column the expansion starts at.
    ///
    /// Two scopes with the same text in one function are told apart by it, and
    /// it does not move when an edit shifts their lines.
    pub fn column(&self) -> u32 {
        self.column
    }

    /// The latest line this call site was seen at.
    pub fn line(&self) -> u32 {
        self.line.load(Ordering::Relaxed)
    }

    /// The colour the scope is drawn in, or `0` for the viewer's own choice.
    pub fn color(&self) -> u32 {
        self.color
    }

    /// The lane the scope belongs to.
    pub fn lane(&self) -> Lane {
        self.lane
    }

    /// The interned id, or `0` before the first entry.
    pub fn id(&self) -> u32 {
        self.id.load(Ordering::Acquire)
    }

    /// What this scope asks of the backends, resolved once per configuration.
    ///
    /// The cached answer is tagged with the configuration generation it was
    /// resolved under, so an entry costs one relaxed load and a replaced
    /// configuration is picked up on the next entry. Resolution itself runs in
    /// this crate, behind a lock only on a miss.
    #[allow(dead_code)]
    #[inline]
    pub(crate) fn scope_decision(&'static self) -> ScopeDecision {
        let cached = self.scope.load(Ordering::Relaxed);
        if cached >> 2 == level::generation() {
            return ScopeDecision::from_bits(cached);
        }
        self.resolve_scope_decision()
    }

    /// The generation the cached decision was resolved under, for the tests
    /// that prove a call site resolves once.
    #[cfg(test)]
    pub(crate) fn cached_decision_generation(&self) -> u32 {
        self.scope.load(Ordering::Relaxed) >> 2
    }

    #[allow(dead_code)]
    #[inline(never)]
    fn resolve_scope_decision(&'static self) -> ScopeDecision {
        let decision = level::resolve(self.function);
        self.scope.store(
            level::generation() << 2 | decision.bits(),
            Ordering::Release,
        );
        decision
    }

    /// Returns the interned id, interning the call site on first use.
    ///
    /// A call site is interned by its name, function, file and column, not by
    /// its line, so moving the scope - by an edit or a hot patch - keeps the
    /// id. The column is what tells two scopes with one text in one function
    /// apart. The latest line is stored beside the id.
    ///
    /// Only a backend asks for the id, so a build with no backend compiles
    /// this away.
    #[allow(dead_code)]
    pub(crate) fn resolve(&self) -> u32 {
        let known = self.id.load(Ordering::Acquire);
        if known != 0 {
            return known;
        }
        self.intern()
    }

    #[allow(dead_code)]
    #[inline(never)]
    fn intern(&self) -> u32 {
        let mut table = call_site_table();
        let key = (self.name, self.function, self.file, self.column);
        if let Some(&id) = table.by_key.get(&key) {
            table.records[id as usize - 1]
                .line
                .store(self.line(), Ordering::Relaxed);
            self.id.store(id, Ordering::Release);
            return id;
        }
        let name = own(self.name);
        let function = own(self.function);
        let file = own(self.file);
        let record = Box::leak(Box::new(CallSiteRecord {
            name,
            function,
            file,
            line: AtomicU32::new(self.line()),
            color: self.color,
            lane: self.lane,
        }));
        let id = table.records.len() as u32 + 1;
        table.records.push(record);
        table.by_key.insert((name, function, file, self.column), id);
        self.id.store(id, Ordering::Release);
        id
    }
}

/// The owned copy of one call site, kept for the process.
///
/// The Tracy backend reads every field once it keeps one source location per
/// call site; the recorder reads them for its node lines.
#[allow(dead_code)]
pub(crate) struct CallSiteRecord {
    /// The interned name.
    pub(crate) name: &'static str,
    /// The module path the call site was compiled in.
    pub(crate) function: &'static str,
    /// The file the call site was compiled in.
    pub(crate) file: &'static str,
    /// The latest line the call site was seen at.
    pub(crate) line: AtomicU32,
    /// The colour the scope is drawn in.
    pub(crate) color: u32,
    /// The lane the scope belongs to.
    pub(crate) lane: Lane,
}

impl CallSiteRecord {
    /// The latest line the call site was seen at.
    #[allow(dead_code)]
    pub(crate) fn line(&self) -> u32 {
        self.line.load(Ordering::Relaxed)
    }
}

/// Returns the record one interned id names.
///
/// # Panics
///
/// Panics when `id` was never handed out. Only the recorder and the Tracy
/// backend call this, with an id a live call site gave them.
#[allow(dead_code)]
pub(crate) fn record(id: u32) -> &'static CallSiteRecord {
    call_site_table().records[id as usize - 1]
}

// =============================================================================
// Intern Table
// =============================================================================

#[derive(Default)]
struct CallSiteTable {
    records: Vec<&'static CallSiteRecord>,
    by_key: HashMap<(&'static str, &'static str, &'static str, u32), u32>,
}

static CALL_SITES: OnceLock<Mutex<CallSiteTable>> = OnceLock::new();

fn call_site_table() -> MutexGuard<'static, CallSiteTable> {
    CALL_SITES
        .get_or_init(|| Mutex::new(CallSiteTable::default()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn own(text: &str) -> &'static str {
    Box::leak(text.to_owned().into_boxed_str())
}
