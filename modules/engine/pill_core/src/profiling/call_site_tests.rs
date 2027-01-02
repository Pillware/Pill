//! Tests of the call-site intern table.
//!
//! # Responsibilities
//!
//! - Prove that one call site interns once, keeps its id when its line moves,
//!   keeps its id across lanes, and keeps its own id beside a scope with the
//!   same text in the same function.

use super::call_site::record;
use super::*;

static FIRST: CallSite = CallSite::new(
    "call site test scope",
    "tests",
    "tests.rs",
    40,
    8,
    0,
    Lane::Coarse,
);
static SECOND: CallSite = CallSite::new(
    "call site test scope",
    "tests",
    "tests.rs",
    90,
    8,
    0,
    Lane::Coarse,
);
static OTHER_LANE: CallSite = CallSite::new(
    "call site test scope",
    "tests",
    "tests.rs",
    40,
    8,
    0,
    Lane::Fine,
);
static SAME_LINE_ELSEWHERE: CallSite = CallSite::new(
    "call site test scope",
    "tests",
    "tests.rs",
    40,
    32,
    0,
    Lane::Coarse,
);

#[test]
fn same_content_interns_to_one_id() {
    let first = FIRST.resolve();
    let second = SECOND.resolve();
    assert_ne!(first, 0);
    assert_eq!(first, second);
    assert_eq!(FIRST.id(), first);
    assert_eq!(SECOND.id(), first);
}

#[test]
fn a_changed_line_keeps_the_id() {
    // The two statics share name, function, file and column and differ only
    // in the line, which is an attribute rather than part of the identity.
    let first = FIRST.resolve();
    let second = SECOND.resolve();
    assert_eq!(first, second);
    assert_eq!(FIRST.line(), 40);
    assert_eq!(SECOND.line(), 90);
}

#[test]
fn the_lane_does_not_split_a_call_site() {
    // The first entry fixes the record's lane, so resolve the coarse site
    // first: the fine one must land on the same record.
    let first = FIRST.resolve();
    assert_eq!(OTHER_LANE.resolve(), first);
    assert_eq!(record(first).lane, Lane::Coarse);
}

#[test]
fn a_second_scope_in_one_function_keeps_its_own_id() {
    // Two scopes with one text in the same function and file are different
    // places; the column tells them apart even when a patch moves their line.
    let first = FIRST.resolve();
    let elsewhere = SAME_LINE_ELSEWHERE.resolve();
    assert_ne!(first, elsewhere);
}

/// A call site resolves its decision once, keeps it while the generation holds,
/// and resolves again after the configuration moves.
#[test]
fn a_call_site_resolves_its_decision_once_per_generation() {
    let _lock = crate::profiling::level::test_lock();
    crate::profiling::level::clear();

    let before = SECOND.scope_decision();
    assert_eq!(before, crate::profiling::level::ScopeDecision::Unset);
    let resolved_generation = SECOND.cached_decision_generation();
    assert_eq!(
        resolved_generation,
        crate::profiling::level::generation(),
        "the decision is tagged with the generation it was resolved under"
    );
    assert_eq!(
        SECOND.scope_decision(),
        before,
        "the second entry answers from the cache"
    );
    assert_eq!(
        SECOND.cached_decision_generation(),
        resolved_generation,
        "nothing re-resolved"
    );

    crate::profiling::level::apply(crate::profiling::level::ScopeProfilingConfiguration::new(
        crate::profiling::level::ScopeLevel::Standard,
        Vec::new(),
    ));
    assert_ne!(
        SECOND.cached_decision_generation(),
        crate::profiling::level::generation(),
        "a new configuration leaves the cached decision stale"
    );
    assert_eq!(
        SECOND.scope_decision(),
        crate::profiling::level::ScopeDecision::Standard,
        "the next entry resolves against the new configuration"
    );
    assert_eq!(
        SECOND.cached_decision_generation(),
        crate::profiling::level::generation()
    );
    crate::profiling::level::clear();
}
