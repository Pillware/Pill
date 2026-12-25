//! Tests of the scope-profiling configuration and its resolution.
//!
//! # Responsibilities
//!
//! - Prove the level names and which lanes each records.
//! - Prove the target rule: exact, below the prefix, longest wins, and no match
//!   across a `::` boundary.
//! - Prove "nothing configured" and that a replaced configuration is picked up.

// Current crate
use super::*;

/// Builds a configuration from `(prefix, level)` pairs.
fn configured(level: ScopeLevel, targets: &[(&str, ScopeLevel)]) -> ScopeProfilingConfiguration {
    ScopeProfilingConfiguration::new(
        level,
        targets
            .iter()
            .map(|(prefix, level)| ((*prefix).to_string(), *level))
            .collect(),
    )
}

#[test]
fn the_levels_name_their_lanes() {
    assert_eq!(ScopeLevel::parse("standard"), Some(ScopeLevel::Standard));
    assert_eq!(ScopeLevel::parse(" Detailed "), Some(ScopeLevel::Detailed));
    for level in ScopeLevel::ALL {
        assert_eq!(ScopeLevel::parse(level.as_str()), Some(level));
    }
    assert_eq!(ScopeLevel::parse("coarse"), None);
    assert!(!ScopeLevel::Off.allows(Lane::Coarse));
    assert!(ScopeLevel::Standard.allows(Lane::Coarse));
    assert!(!ScopeLevel::Standard.allows(Lane::Fine));
    assert!(ScopeLevel::Detailed.allows(Lane::Fine));
}

#[test]
fn a_path_with_no_target_takes_the_default_level() {
    let configuration = configured(ScopeLevel::Standard, &[]);
    assert_eq!(
        configuration.decision_for("pill_physics::sync"),
        ScopeDecision::Standard
    );
    let off = configured(ScopeLevel::Off, &[]);
    assert_eq!(off.decision_for("pill_physics::sync"), ScopeDecision::Off);
}

#[test]
fn a_target_covers_its_module_and_the_modules_below_it() {
    let configuration = configured(
        ScopeLevel::Off,
        &[("pill_engine_core::ecs::query", ScopeLevel::Detailed)],
    );
    assert_eq!(
        configuration.decision_for("pill_engine_core::ecs::query"),
        ScopeDecision::Detailed
    );
    assert_eq!(
        configuration.decision_for("pill_engine_core::ecs::query::iter"),
        ScopeDecision::Detailed
    );
    assert_eq!(
        configuration.decision_for("pill_engine_core::ecs"),
        ScopeDecision::Off,
        "the module above the target keeps the default"
    );
}

#[test]
fn a_target_does_not_match_across_a_path_boundary() {
    let configuration = configured(ScopeLevel::Standard, &[("pill_renderer", ScopeLevel::Off)]);
    assert_eq!(
        configuration.decision_for("pill_renderer_api::frame"),
        ScopeDecision::Standard,
        "`pill_renderer_api` is a different module"
    );
    assert_eq!(
        configuration.decision_for("pill_renderer"),
        ScopeDecision::Off
    );
    assert_eq!(
        configuration.decision_for("pill_renderer::renderer"),
        ScopeDecision::Off
    );
    let shorter = configured(
        ScopeLevel::Standard,
        &[("pill_engine_core", ScopeLevel::Off)],
    );
    assert_eq!(
        shorter.decision_for("pill_engine_core_extra::thing"),
        ScopeDecision::Standard
    );
}

#[test]
fn the_longest_matching_target_wins() {
    let configuration = configured(
        ScopeLevel::Off,
        &[
            ("pill_engine_core", ScopeLevel::Standard),
            ("pill_engine_core::ecs::query", ScopeLevel::Detailed),
            ("pill_engine_core::ecs", ScopeLevel::Off),
        ],
    );
    assert_eq!(
        configuration.decision_for("pill_engine_core::ecs::query::iter"),
        ScopeDecision::Detailed
    );
    assert_eq!(
        configuration.decision_for("pill_engine_core::ecs::world"),
        ScopeDecision::Off
    );
    assert_eq!(
        configuration.decision_for("pill_engine_core::engine"),
        ScopeDecision::Standard
    );
}

#[test]
fn nothing_configured_accepts_every_scope() {
    let _lock = test_lock();
    clear();
    assert_eq!(resolve("pill_physics::sync"), ScopeDecision::Unset);
    assert_eq!(ScopeDecision::Unset.level(), None);
    assert!(ScopeDecision::Unset.allows(Lane::Coarse));
    assert!(ScopeDecision::Unset.allows(Lane::Fine));
}

#[test]
fn an_applied_configuration_is_resolved_and_a_replaced_one_is_picked_up() {
    let _lock = test_lock();
    clear();
    apply(configured(
        ScopeLevel::Standard,
        &[("pill_renderer", ScopeLevel::Off)],
    ));
    assert_eq!(resolve("pill_renderer::renderer"), ScopeDecision::Off);
    assert_eq!(resolve("pill_physics::sync"), ScopeDecision::Standard);
    apply(configured(ScopeLevel::Detailed, &[]));
    assert_eq!(resolve("pill_renderer::renderer"), ScopeDecision::Detailed);
    clear();
    assert_eq!(resolve("pill_renderer::renderer"), ScopeDecision::Unset);
}

#[test]
fn applying_a_configuration_moves_the_generation() {
    let _lock = test_lock();
    clear();
    let before = generation();
    apply(configured(ScopeLevel::Standard, &[]));
    assert!(generation() > before, "the generation moved");
    let applied = generation();
    clear();
    assert!(generation() > applied, "clearing moves it too");
}
