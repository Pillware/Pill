//! The one guard every profiling scope enters through.
//!
//! # Responsibilities
//!
//! - Open a scope from a [`CallSite`](super::CallSite) and a name in every
//!   backend, and close it when the guard drops.
//! - Ask the lanes whether any backend wants the scope before doing any work,
//!   so a run with nothing recording allocates and formats nothing.
//! - Carry a scope's detail text to the backend that has a place for it.
//! - Be an empty, always-inline stub when no backend is compiled in.
//!
//! # Design
//!
//! Entering a scope is `#[inline(never)]` and runs in this crate: it decides
//! whether the scope is wanted, interns its call site on first use and opens
//! each backend's scope. `Drop` is inlined, and it calls a non-inlined close
//! only when the guard actually recorded something. Both halves have to run
//! here rather than in a caller's DLL, because the intern tables, the Tracy
//! client and the recorder live in the one `pill_core.dll` the process loads.

// Standard library
#[cfg(any(
    feature = "profiling",
    feature = "profiling-minimal",
    feature = "metrics"
))]
use std::fmt::Arguments;

// Current crate
use crate::profiling::call_site::{CallSite, Lane};
#[cfg(any(
    feature = "profiling",
    feature = "profiling-minimal",
    feature = "metrics"
))]
use crate::profiling::level::ScopeDecision;
use crate::profiling::scope_name::ScopeName;

// =============================================================================
// Enabled Guard - a Profiling Feature or the Metrics Recorder
// =============================================================================

/// Keeps a CPU scope open until it is dropped.
///
/// `profile_scope!` and `profile_scope_fine!` create one, and the scope closes
/// when the guard drops. It is the one type every backend shares; a build with
/// no backend compiles it to an empty stub instead.
#[cfg(any(
    feature = "profiling",
    feature = "profiling-minimal",
    feature = "metrics"
))]
#[must_use = "scope closes on drop - bind to a variable"]
pub struct ScopeGuard {
    #[cfg(any(feature = "profiling", feature = "profiling-minimal"))]
    tracy: Option<crate::profiling::tracy_backend::Scope>,
    #[cfg(feature = "metrics")]
    recorder: Option<u64>,
}

/// The call site every managed scope shares until the ABI interns names.
#[cfg(any(
    feature = "profiling",
    feature = "profiling-minimal",
    feature = "metrics"
))]
static MANAGED_CALL_SITE: CallSite = CallSite::new(
    "csharp",
    "csharp",
    "managed",
    0,
    0,
    crate::profiling::DEFAULT_SCOPE_COLOR,
    Lane::Coarse,
);

#[cfg(any(
    feature = "profiling",
    feature = "profiling-minimal",
    feature = "metrics"
))]
impl ScopeGuard {
    /// Opens a scope for `call_site` under the name the call site carries.
    #[inline(never)]
    pub fn enter(call_site: &'static CallSite) -> Self {
        Self::enter_colored(call_site, call_site.color())
    }

    /// Opens a scope for `call_site` under the name it carries, drawn in
    /// `color` (`0xRRGGBB`, or `0` for the viewer's own choice).
    ///
    /// A colour that is only known at run time arrives here, because a call
    /// site is a `static`.
    #[inline(never)]
    pub fn enter_colored(call_site: &'static CallSite, color: u32) -> Self {
        if !backend_wanted_for(call_site.scope_decision(), call_site.lane()) {
            return Self::empty();
        }
        let name = ScopeName::from_static_label(call_site.name());
        Self::open(call_site, name, color)
    }

    /// Opens a scope for `call_site` under an interned name.
    #[inline(never)]
    pub fn enter_named(call_site: &'static CallSite, name: ScopeName) -> Self {
        Self::enter_named_colored(call_site, name, call_site.color())
    }

    /// Opens a scope under an interned name, drawn in `color`.
    #[inline(never)]
    pub fn enter_named_colored(call_site: &'static CallSite, name: ScopeName, color: u32) -> Self {
        if !backend_wanted_for(call_site.scope_decision(), call_site.lane()) {
            return Self::empty();
        }
        Self::open(call_site, name, color)
    }

    /// Opens a scope whose name is built only when the scope is wanted.
    #[inline(never)]
    pub fn enter_lazy(call_site: &'static CallSite, build_name: impl FnOnce() -> String) -> Self {
        Self::enter_lazy_colored(call_site, call_site.color(), build_name)
    }

    /// Opens a scope whose name and colour arrive at run time, building the
    /// name only when the scope is wanted.
    #[inline(never)]
    pub fn enter_lazy_colored(
        call_site: &'static CallSite,
        color: u32,
        build_name: impl FnOnce() -> String,
    ) -> Self {
        if !backend_wanted_for(call_site.scope_decision(), call_site.lane()) {
            return Self::empty();
        }
        let name = ScopeName::intern(&build_name());
        Self::open(call_site, name, color)
    }

    /// Opens a scope a caller names at run time.
    ///
    /// The C# bridge uses it for a managed scope, whose name arrives over the
    /// ABI. Prefer a `profile_scope!` expansion anywhere the name is known at
    /// compile time.
    #[doc(hidden)]
    #[inline(never)]
    pub fn new_dynamic(name: &str, _function: &str, _file: &str, _line: u32) -> Self {
        if !backend_wanted_for(MANAGED_CALL_SITE.scope_decision(), Lane::Coarse) {
            return Self::empty();
        }
        let name = ScopeName::intern(name);
        Self::open(
            &MANAGED_CALL_SITE,
            name,
            crate::profiling::DEFAULT_SCOPE_COLOR,
        )
    }

    /// Opens a scope a managed caller names by an interned handle.
    ///
    /// A bridge interns a managed name once and opens every later scope from the
    /// handle, so the name stops crossing the ABI and the intern table is read
    /// only when the name is new.
    #[doc(hidden)]
    #[inline(never)]
    pub fn new_dynamic_named(name: ScopeName) -> Self {
        if !backend_wanted_for(MANAGED_CALL_SITE.scope_decision(), Lane::Coarse) {
            return Self::empty();
        }
        Self::open(
            &MANAGED_CALL_SITE,
            name,
            crate::profiling::DEFAULT_SCOPE_COLOR,
        )
    }

    /// Adds a diagnostic message to this scope. Tracy shows it in the scope's
    /// tooltip and detail view.
    #[inline]
    pub fn text(&self, message_text: Arguments<'_>) {
        #[cfg(feature = "profiling")]
        {
            if let Some(scope) = &self.tracy {
                scope.text(&message_text.to_string());
            }
        }
        #[cfg(not(feature = "profiling"))]
        {
            let _ = message_text;
        }
    }

    /// Adds a diagnostic message that is built only when the scope records it.
    #[inline]
    pub fn text_lazy(&self, build_message_text: impl FnOnce() -> String) {
        #[cfg(feature = "profiling")]
        {
            if let Some(scope) = &self.tracy {
                scope.text(&build_message_text());
            }
        }
        #[cfg(not(feature = "profiling"))]
        {
            let _ = build_message_text;
        }
    }

    #[inline(never)]
    fn open(call_site: &'static CallSite, name: ScopeName, color: u32) -> Self {
        if let Some(guard) = Self::open_tracy(call_site, name, color) {
            return guard;
        }
        Self::open_recorder(call_site, name)
    }

    #[cfg(any(feature = "profiling", feature = "profiling-minimal"))]
    #[inline(never)]
    fn open_tracy(call_site: &'static CallSite, name: ScopeName, color: u32) -> Option<Self> {
        let tracy = crate::profiling::tracy_backend::Scope::open(call_site, name, color);
        #[cfg(feature = "metrics")]
        let recorder = crate::profiling::recorder::enter(call_site, name, call_site.lane());
        #[cfg(not(feature = "metrics"))]
        let recorder = 0;
        let _ = recorder;
        Some(Self {
            tracy,
            #[cfg(feature = "metrics")]
            recorder,
        })
    }

    #[cfg(not(any(feature = "profiling", feature = "profiling-minimal")))]
    #[inline(never)]
    fn open_tracy(_call_site: &'static CallSite, _name: ScopeName, _color: u32) -> Option<Self> {
        None
    }

    #[cfg(feature = "metrics")]
    #[inline(never)]
    fn open_recorder(call_site: &'static CallSite, name: ScopeName) -> Self {
        Self {
            #[cfg(any(feature = "profiling", feature = "profiling-minimal"))]
            tracy: None,
            recorder: crate::profiling::recorder::enter(call_site, name, call_site.lane()),
        }
    }

    #[cfg(not(feature = "metrics"))]
    #[inline(never)]
    fn open_recorder(_call_site: &'static CallSite, _name: ScopeName) -> Self {
        // `open_tracy` always answers when there is no recorder to fall back
        // to, so this never runs.
        Self::empty()
    }

    #[inline]
    fn empty() -> Self {
        Self {
            #[cfg(any(feature = "profiling", feature = "profiling-minimal"))]
            tracy: None,
            #[cfg(feature = "metrics")]
            recorder: None,
        }
    }

    #[inline(never)]
    fn close(&mut self) {
        #[cfg(any(feature = "profiling", feature = "profiling-minimal"))]
        {
            // Taking the scope drops it, and its `Drop` ends the span here,
            // inside this crate.
            self.tracy.take();
        }
        #[cfg(feature = "metrics")]
        if let Some(token) = self.recorder.take() {
            crate::profiling::recorder::exit(token);
        }
    }
}

#[cfg(any(
    feature = "profiling",
    feature = "profiling-minimal",
    feature = "metrics"
))]
impl Drop for ScopeGuard {
    #[inline]
    fn drop(&mut self) {
        let mut recorded = false;
        #[cfg(any(feature = "profiling", feature = "profiling-minimal"))]
        {
            recorded |= self.tracy.is_some();
        }
        #[cfg(feature = "metrics")]
        {
            recorded |= self.recorder.is_some();
        }
        if recorded {
            self.close();
        }
    }
}

/// Whether any backend wants a scope on `lane`.
/// Whether any backend wants a scope on `lane`, given the decision its call
/// site resolved.
///
/// A configured decision is the whole answer for the recorder, and it narrows
/// Tracy: a module set to `off` draws no Tracy scope either. With nothing
/// configured the two backends answer for themselves, exactly as they did
/// before scope profiling had a table.
#[cfg(any(
    feature = "profiling",
    feature = "profiling-minimal",
    feature = "metrics"
))]
#[inline(never)]
fn backend_wanted_for(decision: ScopeDecision, lane: Lane) -> bool {
    if !decision.allows(lane) {
        return false;
    }
    let tracy = {
        #[cfg(any(feature = "profiling", feature = "profiling-minimal"))]
        {
            crate::profiling::tracy_backend::lane_wanted(lane == Lane::Fine)
        }
        #[cfg(not(any(feature = "profiling", feature = "profiling-minimal")))]
        {
            false
        }
    };
    let recorder = {
        #[cfg(feature = "metrics")]
        {
            match decision.level() {
                // The call site's level already says yes, so the recorder takes
                // it; with nothing configured the recorder's own switch
                // answers.
                Some(_) => true,
                None => crate::profiling::recorder::wants(lane),
            }
        }
        #[cfg(not(feature = "metrics"))]
        {
            false
        }
    };
    tracy || recorder
}

/// Whether a scope on `lane` would reach any backend right now.
///
/// A caller that pays for a scope before entering it - the C# bridge copies a
/// managed name - asks this first. It has no call site, so a configured
/// default level answers, and with nothing configured the backends answer for
/// themselves.
#[cfg(any(
    feature = "profiling",
    feature = "profiling-minimal",
    feature = "metrics"
))]
pub(crate) fn scope_wanted(lane: Lane) -> bool {
    crate::profiling::level::default_decision().map_or_else(
        || backend_wanted_for(ScopeDecision::Unset, lane),
        |level| backend_wanted_for(ScopeDecision::from_level(level), lane),
    )
}

/// No backend is compiled in, so no scope is wanted.
#[cfg(not(any(
    feature = "profiling",
    feature = "profiling-minimal",
    feature = "metrics"
)))]
pub(crate) fn scope_wanted(_lane: Lane) -> bool {
    false
}

// =============================================================================
// Fine Lane Not Compiled In
// =============================================================================

/// The value a fine-lane macro returns when the fine lane is not compiled in.
///
/// It keeps `let _scope = profile_scope_fine!(...)` compiling, and its
/// `text`/`text_lazy` calls do nothing.
#[cfg(not(any(feature = "profiling-fine", feature = "metrics")))]
pub struct NoScope;

#[cfg(not(any(feature = "profiling-fine", feature = "metrics")))]
impl NoScope {
    /// Compile-time no-op: records nothing on this scope.
    #[inline(always)]
    pub fn text(&self, _message_text: std::fmt::Arguments<'_>) {}

    /// Compile-time no-op: never evaluates the lazy message closure.
    #[inline(always)]
    pub fn text_lazy(&self, _build_message_text: impl FnOnce() -> String) {}
}

// =============================================================================
// Disabled Guard - No Backend at All
// =============================================================================

/// Compile-time no-op CPU scope guard.
///
/// Compiled when no backend is enabled; every entry point is an empty stub so
/// instrumentation compiles away to zero cost.
#[cfg(not(any(
    feature = "profiling",
    feature = "profiling-minimal",
    feature = "metrics"
)))]
#[must_use = "scope closes on drop - bind to a variable"]
pub struct ScopeGuard;

#[cfg(not(any(
    feature = "profiling",
    feature = "profiling-minimal",
    feature = "metrics"
)))]
impl ScopeGuard {
    /// Compile-time no-op: opens no scope.
    #[doc(hidden)]
    #[inline(always)]
    pub fn enter(_call_site: &'static CallSite) -> Self {
        Self
    }

    /// Compile-time no-op: opens no scope.
    #[doc(hidden)]
    #[inline(always)]
    pub fn enter_colored(_call_site: &'static CallSite, _color: u32) -> Self {
        Self
    }

    /// Compile-time no-op: opens no scope.
    #[doc(hidden)]
    #[inline(always)]
    pub fn enter_named(_call_site: &'static CallSite, _name: ScopeName) -> Self {
        Self
    }

    /// Compile-time no-op: opens no scope.
    #[doc(hidden)]
    #[inline(always)]
    pub fn enter_named_colored(
        _call_site: &'static CallSite,
        _name: ScopeName,
        _color: u32,
    ) -> Self {
        Self
    }

    /// Compile-time no-op: never builds the lazy name.
    #[doc(hidden)]
    #[inline(always)]
    pub fn enter_lazy(_call_site: &'static CallSite, _build_name: impl FnOnce() -> String) -> Self {
        Self
    }

    /// Compile-time no-op: never builds the lazy name.
    #[doc(hidden)]
    #[inline(always)]
    pub fn enter_lazy_colored(
        _call_site: &'static CallSite,
        _color: u32,
        _build_name: impl FnOnce() -> String,
    ) -> Self {
        Self
    }

    /// Compile-time no-op: opens no dynamic-name scope.
    #[doc(hidden)]
    #[inline(always)]
    pub fn new_dynamic(_name: &str, _function: &str, _file: &str, _line: u32) -> Self {
        Self
    }

    /// Compile-time no-op: opens no scope named by an interned handle.
    #[doc(hidden)]
    #[inline(always)]
    pub fn new_dynamic_named(_name: ScopeName) -> Self {
        Self
    }

    /// Compile-time no-op: records nothing on this scope.
    #[inline(always)]
    pub fn text(&self, _message_text: std::fmt::Arguments<'_>) {}

    /// Compile-time no-op: never evaluates the lazy message closure.
    #[inline(always)]
    pub fn text_lazy(&self, _build_message_text: impl FnOnce() -> String) {}
}
