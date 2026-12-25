//! The scope-profiling level a scope resolves to, and the configuration that
//! answers it.
//!
//! # Responsibilities
//!
//! - Declare [`ScopeLevel`]: how much scope profiling records for one scope.
//! - Hold the applied configuration - a default level plus module-path
//!   targets - and a generation that moves whenever it is replaced.
//! - Resolve a module path to a level: the longest matching target wins, and
//!   unmatched paths take the default.
//! - Answer "nothing is configured", which keeps every backend's own gates.
//!
//! # Design
//!
//! A scope entry must cost one atomic load. Each call site caches the
//! resolution it got, tagged with the generation it was resolved under
//! ([`crate::profiling::CallSite`]), so an unchanged configuration never
//! resolves twice and a replaced one is picked up on the next entry. The
//! configuration itself is read behind a lock only on a cache miss.
//!
//! The table is the same shape `host.logging:` uses: a level, then targets
//! applied after it, each a module path that also matches everything below it.

// Standard library
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

// Current crate
use crate::profiling::call_site::Lane;

// =============================================================================
// Level
// =============================================================================

/// How much scope profiling records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ScopeLevel {
    /// Nothing records.
    Off,
    /// The coarse lane records: scopes that run a bounded number of times per
    /// frame.
    Standard,
    /// Both lanes record, including the per-entity fine scopes.
    Detailed,
}

impl ScopeLevel {
    /// Parses one level name: `off`, `standard` or `detailed`.
    ///
    /// The older names `coarse` and `fine` are not levels; a caller that reads
    /// user input reports them as unknown.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "off" => Some(Self::Off),
            "standard" => Some(Self::Standard),
            "detailed" => Some(Self::Detailed),
            _ => None,
        }
    }

    /// The level as the settings spell it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Standard => "standard",
            Self::Detailed => "detailed",
        }
    }

    /// Every level, lowest first.
    pub const ALL: [Self; 3] = [Self::Off, Self::Standard, Self::Detailed];

    /// Whether scopes on `lane` are recorded at this level.
    pub const fn allows(self, lane: Lane) -> bool {
        match lane {
            Lane::Coarse => !matches!(self, Self::Off),
            Lane::Fine => matches!(self, Self::Detailed),
        }
    }
}

// =============================================================================
// Decision
// =============================================================================

/// What a call site's scope asks of the backends.
///
/// [`Self::Unset`] is the answer for a process where no configuration was
/// applied: it leaves each backend's own gate exactly as it was before scope
/// profiling had a table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeDecision {
    /// Nothing is configured; each backend decides by its own gate.
    Unset,
    /// The scope is not recorded by any backend.
    Off,
    /// The scope is recorded when it runs a bounded number of times per frame.
    Standard,
    /// The scope is recorded whatever lane it is on.
    Detailed,
}

impl ScopeDecision {
    /// The decision as the two bits a call site caches.
    pub const fn bits(self) -> u32 {
        match self {
            Self::Unset => 0,
            Self::Off => 1,
            Self::Standard => 2,
            Self::Detailed => 3,
        }
    }

    /// Reads back the two bits [`Self::bits`] wrote.
    pub const fn from_bits(bits: u32) -> Self {
        match bits & 0b11 {
            1 => Self::Off,
            2 => Self::Standard,
            3 => Self::Detailed,
            _ => Self::Unset,
        }
    }

    /// The level this decision carries, or `None` when nothing is configured.
    pub const fn level(self) -> Option<ScopeLevel> {
        match self {
            Self::Unset => None,
            Self::Off => Some(ScopeLevel::Off),
            Self::Standard => Some(ScopeLevel::Standard),
            Self::Detailed => Some(ScopeLevel::Detailed),
        }
    }

    /// Whether the decision lets a scope on `lane` through.
    ///
    /// `Unset` lets every scope through, because the backends' own gates decide
    /// in that case.
    pub const fn allows(self, lane: Lane) -> bool {
        match self.level() {
            None => true,
            Some(level) => level.allows(lane),
        }
    }
}

// =============================================================================
// Configuration
// =============================================================================

/// One applied default level and its module-path targets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeProfilingConfiguration {
    /// The level every call site without a matching target takes.
    level: ScopeLevel,
    /// The targets, each a module path prefix and the level it applies.
    targets: Vec<(String, ScopeLevel)>,
}

impl ScopeProfilingConfiguration {
    /// Builds a configuration from a default level and its targets.
    pub fn new(level: ScopeLevel, targets: Vec<(String, ScopeLevel)>) -> Self {
        Self { level, targets }
    }

    /// The default level.
    pub fn level(&self) -> ScopeLevel {
        self.level
    }

    /// The targets, as the configuration holds them.
    pub fn targets(&self) -> &[(String, ScopeLevel)] {
        &self.targets
    }

    /// The decision for a module path: the longest matching target wins, and a
    /// path no target matches takes the default level.
    pub fn decision_for(&self, module_path: &str) -> ScopeDecision {
        let mut best: Option<(usize, ScopeLevel)> = None;
        for (prefix, level) in &self.targets {
            if !matches_module_path(prefix, module_path) {
                continue;
            }
            let longer_than_best = match best {
                None => true,
                Some((length, _)) => prefix.len() > length,
            };
            if longer_than_best {
                best = Some((prefix.len(), *level));
            }
        }
        ScopeDecision::from_level(best.map_or(self.level, |(_, level)| level))
    }
}

impl ScopeDecision {
    /// The decision that records exactly as `level` asks.
    pub const fn from_level(level: ScopeLevel) -> Self {
        match level {
            ScopeLevel::Off => Self::Off,
            ScopeLevel::Standard => Self::Standard,
            ScopeLevel::Detailed => Self::Detailed,
        }
    }
}

/// Whether `prefix` names `module_path` or a module above it.
///
/// The match has to end at a `::` boundary, so `pill_renderer` covers
/// `pill_renderer` and `pill_renderer::renderer`, and never `pill_renderer_api`.
fn matches_module_path(prefix: &str, module_path: &str) -> bool {
    match module_path.strip_prefix(prefix) {
        Some(rest) => rest.is_empty() || rest.starts_with("::"),
        None => false,
    }
}

// =============================================================================
// Applied State
// =============================================================================

/// The generation a freshly resolved call site is tagged with.
///
/// Zero means "never resolved", so the counter starts at one.
const FIRST_GENERATION: u32 = 1;

static GENERATION: AtomicU32 = AtomicU32::new(FIRST_GENERATION);
static CONFIGURATION: OnceLock<Mutex<Option<ScopeProfilingConfiguration>>> = OnceLock::new();

fn configuration_slot() -> MutexGuard<'static, Option<ScopeProfilingConfiguration>> {
    CONFIGURATION
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The generation every cached decision is compared against.
#[inline]
pub fn generation() -> u32 {
    GENERATION.load(Ordering::Relaxed)
}

/// Applies a configuration, moving the generation so every call site resolves
/// again on its next entry.
pub fn apply(configuration: ScopeProfilingConfiguration) {
    *configuration_slot() = Some(configuration);
    GENERATION.fetch_add(1, Ordering::Release);
}

/// Removes the configuration, leaving every backend to its own gate.
pub fn clear() {
    *configuration_slot() = None;
    GENERATION.fetch_add(1, Ordering::Release);
}

/// The configuration in effect, or `None` when nothing was applied.
pub fn configuration() -> Option<ScopeProfilingConfiguration> {
    configuration_slot().clone()
}

/// The default level in effect, or `None` when nothing was applied.
///
/// A caller with no call site of its own - the C# bridge asking whether a
/// managed scope is wanted - asks this.
pub fn default_decision() -> Option<ScopeLevel> {
    configuration_slot()
        .as_ref()
        .map(ScopeProfilingConfiguration::level)
}

/// The decision for a module path, resolving it against the applied
/// configuration.
///
/// Called by a call site only when its cached decision was resolved under an
/// older generation.
#[inline(never)]
pub fn resolve(module_path: &str) -> ScopeDecision {
    match configuration_slot().as_ref() {
        Some(configuration) => configuration.decision_for(module_path),
        None => ScopeDecision::Unset,
    }
}

/// Serializes the tests that read or replace the applied configuration.
///
/// The configuration is process-wide by design, so a test that changes it
/// holds this lock and clears it before it returns.
#[cfg(test)]
pub fn test_lock() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod level_tests;
