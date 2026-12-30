//! Unit tests for the icon registry: what a declaration wins over, what a
//! reload replaces, and what an undeclared type falls back to.
//!
//! # Responsibilities
//!
//! - Prove a declared icon answers every surface that asks.
//! - Prove a re-declaration replaces the record in place, keeping its slot.
//! - Prove the viewport badge prefers the first declared badge the entity
//!   carries, and nothing it does not carry.
//! - Prove an undeclared component type gets the icon guessed from its type
//!   name, and an undeclared resource the sliders.
//! - Prove the registry survives a play session.

// External crates
use pill_engine::World;

// Current crate
use super::*;

/// A registry with one component and one badge declared.
fn build_registry() -> IconRegistry {
    let mut registry = IconRegistry::default();
    registry.declare("Mystery", Icon::Circle);
    registry.declare_badge("CameraComponent", Icon::MonitorPlay);
    registry
}

#[test]
fn a_declaration_wins_over_the_guess() {
    let registry = build_registry();
    // The guess would give a material a sphere.
    let mut registry = registry;
    registry.declare("MyMaterial", Icon::Cube);
    assert_eq!(
        resolve_component_icon(&registry, "demo::MyMaterial"),
        Icon::Cube
    );
}

#[test]
fn an_undeclared_type_keeps_its_guessed_icon() {
    let registry = IconRegistry::default();
    assert_eq!(
        resolve_component_icon(&registry, "pill_rendering::MeshRendererComponent"),
        inspector::pick_component_icon("pill_rendering::MeshRendererComponent")
    );
    assert_eq!(
        resolve_component_icon(&registry, "pill_rendering::MeshRendererComponent"),
        Icon::Cube
    );
}

#[test]
fn a_short_declaration_answers_for_the_crate_qualified_name() {
    let registry = build_registry();
    assert_eq!(
        registry.find_icon("pill_rendering::CameraComponent"),
        Some(Icon::MonitorPlay)
    );
    assert_eq!(registry.find_icon("pill_rendering::Camera"), None);
}

#[test]
fn a_redeclaration_replaces_the_record_in_place() {
    let mut registry = build_registry();
    registry.declare("Mystery", Icon::Sun);
    let declarations = registry.declarations();
    assert_eq!(declarations.len(), 2);
    assert_eq!(declarations[0].type_name, "Mystery");
    assert_eq!(declarations[0].icon, Icon::Sun);
}

#[test]
fn the_first_declared_badge_the_entity_carries_wins() {
    let mut registry = build_registry();
    registry.declare_badge("LightComponent", Icon::Sun);
    let carried_component_types = vec![
        "pill_rendering::LightComponent".to_string(),
        "pill_rendering::CameraComponent".to_string(),
    ];
    // The camera is declared first, so it wins even though the light comes
    // first in the entity's own component order.
    assert_eq!(
        registry.find_badge_icon(&carried_component_types),
        Some(Icon::MonitorPlay)
    );
    let light_only = vec!["pill_rendering::LightComponent".to_string()];
    assert_eq!(registry.find_badge_icon(&light_only), Some(Icon::Sun));
}

#[test]
fn a_badge_no_carried_type_declares_is_absent() {
    let registry = build_registry();
    let carried_component_types = vec!["pill_test::ModuleTest".to_string()];
    assert_eq!(registry.find_badge_icon(&carried_component_types), None);
    // The fallback then guesses from the archetype label.
    assert_eq!(
        resolve_badge_icon(&registry, &carried_component_types, ""),
        inspector::pick_badge_icon("")
    );
}

#[test]
fn a_declared_badge_beats_the_archetype_label_guess() {
    let registry = build_registry();
    let carried_component_types = vec!["pill_rendering::CameraComponent".to_string()];
    assert_eq!(
        resolve_badge_icon(&registry, &carried_component_types, "pill_test::ModuleTest"),
        Some(Icon::MonitorPlay)
    );
}

#[test]
fn a_resource_without_a_declaration_shows_the_sliders() {
    let registry = IconRegistry::default();
    assert_eq!(
        resolve_resource_icon(&registry, "pill_editor_core::GizmoState"),
        Icon::SlidersHorizontal
    );
    let mut registry = registry;
    registry.declare("pill_editor_core::GizmoState", Icon::Faders);
    assert_eq!(
        resolve_resource_icon(&registry, "pill_editor_core::GizmoState"),
        Icon::Faders
    );
}

#[test]
fn the_registry_is_infrastructure_a_play_session_keeps() {
    assert_eq!(
        <IconRegistry as pill_engine::Resource>::play_state(),
        pill_engine::resource::PlayState::Keep
    );
    assert_eq!(
        <IconRegistry as pill_engine::Resource>::shared_name(),
        Some(RESOURCE_NAME)
    );
}

#[test]
fn the_world_hands_out_one_registry() {
    let mut world = World::default();
    assert!(icon_registry(&world).is_none());
    icon_registry_mut(&mut world).declare("Mystery", Icon::Circle);
    assert_eq!(
        icon_registry(&world).map(IconRegistry::is_empty),
        Some(false)
    );
    // A second call reaches the same value rather than replacing it.
    icon_registry_mut(&mut world).declare("Second", Icon::Sun);
    assert_eq!(
        icon_registry(&world).map(|registry| registry.declarations().len()),
        Some(2)
    );
}

#[test]
fn the_display_form_names_every_declaration() {
    let registry = build_registry();
    let text = registry.to_string();
    assert!(
        text.contains("type=Mystery icon=circle badge=false"),
        "{text}"
    );
    assert!(
        text.contains("type=CameraComponent icon=monitor-play badge=true"),
        "{text}"
    );
}
