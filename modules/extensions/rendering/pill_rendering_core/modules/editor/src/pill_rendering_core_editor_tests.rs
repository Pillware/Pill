//! Unit tests for the light-direction figure and its declaration.
//!
//! # Responsibilities
//!
//! - Prove the direction follows the entity's forward axis, including when the
//!   entity is turned.
//! - Prove every spoke starts on the ring and ends one spoke-length along the
//!   direction, so the figure reads as the way the light travels.
//! - Prove the drawing puts the ring and all eight spokes into the buffer.
//! - Prove the declaration names the component, replaces its drawing and draws
//!   for the selection only.

// External crates
use pill_engine::Component;
use pill_rendering::{CameraComponent, MeshRendererComponent};

// Current crate
use super::*;

/// The world matrix of an entity at the origin with no rotation.
#[cfg(test)]
fn identity() -> [[f32; 4]; 4] {
    [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

/// A quarter turn about the world up axis, as a row-major world matrix.
#[cfg(test)]
fn turned_left() -> [[f32; 4]; 4] {
    [
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [-1.0, 0.0, 0.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

#[test]
fn an_unturned_light_travels_along_its_forward_axis() {
    let direction = light_direction(&identity());
    for (axis, expected) in direction.iter().zip(FORWARD_AXIS) {
        assert!(
            (axis - expected).abs() < 1e-6,
            "{}",
            direction_str(direction)
        );
    }
}

#[test]
fn a_turned_light_travels_the_way_its_transform_points() {
    let direction = light_direction(&turned_left());
    assert!(
        (direction[0] + 1.0).abs() < 1e-6 && direction[1].abs() < 1e-6 && direction[2].abs() < 1e-6,
        "{}",
        direction_str(direction)
    );
}

#[test]
fn a_degenerate_transform_keeps_the_forward_axis() {
    let flat = [
        [0.0, 0.0, 0.0, 0.0],
        [0.0, 0.0, 0.0, 0.0],
        [0.0, 0.0, 0.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    assert_eq!(light_direction(&flat), FORWARD_AXIS);
}

#[test]
fn every_spoke_starts_on_the_ring_and_follows_the_direction() {
    let center = [1.0, 2.0, 3.0];
    let direction = [0.0, 0.0, -1.0];
    let spokes = direction_spokes(center, direction);
    assert_eq!(spokes.len(), SPOKE_COUNT);
    for (start, end) in spokes {
        let offset = [
            start[0] - center[0],
            start[1] - center[1],
            start[2] - center[2],
        ];
        let distance =
            (offset[0] * offset[0] + offset[1] * offset[1] + offset[2] * offset[2]).sqrt();
        assert!(
            (distance - RING_RADIUS).abs() < 1e-5,
            "a spoke starts {} from the centre, not on the ring",
            distance
        );
        assert!(
            offset[2].abs() < 1e-5,
            "a spoke does not start in the plane square to the direction"
        );
        for axis in 0..3 {
            let travelled = end[axis] - start[axis];
            let expected = direction[axis] * SPOKE_LENGTH;
            assert!(
                (travelled - expected).abs() < 1e-5,
                "axis {}: the spoke travelled {} instead of {}",
                axis,
                travelled,
                expected
            );
        }
    }
}

#[test]
fn the_spokes_are_evenly_spread_around_the_ring() {
    let spokes = direction_spokes([0.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
    let step = TAU / SPOKE_COUNT as f32;
    // The plane square to the world up is the XZ one, so each spoke's angle in
    // that plane is what the spread is measured on. The basis picks its own
    // first axis, so the angles are sorted before the gaps between them are
    // compared.
    let mut angles: Vec<f32> = spokes
        .iter()
        .map(|(start, _)| start[2].atan2(start[0]).rem_euclid(TAU))
        .collect();
    angles.sort_by(|left, right| left.partial_cmp(right).expect("an angle is a number"));
    for pair in angles.windows(2) {
        assert!(
            (pair[1] - pair[0] - step).abs() < 1e-4,
            "two neighbouring spokes are {} apart rather than {}",
            pair[1] - pair[0],
            step
        );
    }
    let wrapped = TAU - angles[angles.len() - 1] + angles[0];
    assert!(
        (wrapped - step).abs() < 1e-4,
        "the last spoke to the first is {} apart rather than {}",
        wrapped,
        step
    );
}

#[test]
fn the_figure_draws_the_ring_and_every_spoke() {
    let mut draw = GizmoDraw::new();
    assert!(draw.is_empty(), "a fresh buffer already held geometry");
    draw_light_figure([0.0; 3], FORWARD_AXIS, [1.0, 0.5, 0.25], &mut draw);
    let ring_segments = draw.segment_count() - SPOKE_COUNT;
    assert!(
        ring_segments >= SPOKE_COUNT,
        "the ring drew {} segments, fewer than the spokes it carries",
        ring_segments
    );
}

#[test]
fn the_declaration_replaces_the_types_drawing_for_the_selection_only() {
    let declaration = light_figure_override();
    assert_eq!(
        declaration.type_name,
        "pill_rendering::DirectionalLightComponent"
    );
    assert_eq!(declaration.owner, "pill_rendering_core_editor");
    assert_eq!(
        declaration.mode,
        pill_renderer_api::gizmos::GizmoOverrideMode::Replace
    );
    assert_eq!(
        declaration.when,
        pill_renderer_api::gizmos::GizmoWhen::ForSelected
    );
    assert_eq!(declaration.order, 500);
}

/// The names are stored type names, so a rename of the type would silently
/// leave the icon on a name nothing answers to. The test asks the types.
#[test]
fn the_declared_names_are_the_types_own_stored_names() {
    assert_eq!(CAMERA_TYPE, CameraComponent::shared_name().unwrap());
    assert_eq!(
        MESH_RENDERER_TYPE,
        MeshRendererComponent::shared_name().unwrap()
    );
    assert_eq!(
        DIRECTIONAL_LIGHT_TYPE,
        DirectionalLightComponent::shared_name().unwrap()
    );
}

#[test]
fn registering_declares_every_icon_with_its_badge() {
    let mut engine = Engine::new();
    register(&mut engine);
    let declared = editor_icons::icon_registry(engine.world()).expect("the icons were declared");
    assert_eq!(declared.declarations().len(), DECLARED_ICONS.len());
    // The camera keeps the mark it had, because it is the first badge.
    let carried = vec![DIRECTIONAL_LIGHT_TYPE.to_string(), CAMERA_TYPE.to_string()];
    assert_eq!(declared.badge_of(&carried), Some(Icon::MonitorPlay));
    assert_eq!(declared.icon_of(MESH_RENDERER_TYPE), Some(Icon::Cube));
    assert_eq!(
        editor_icons::resolved_component_icon(declared, DIRECTIONAL_LIGHT_TYPE),
        Icon::Sun
    );
}

/// A second generation declares the same names again, so the registry keeps one
/// record per name rather than growing with every reload.
#[test]
fn declaring_twice_keeps_one_record_per_name() {
    let mut engine = Engine::new();
    register(&mut engine);
    register(&mut engine);
    let declared = editor_icons::icon_registry(engine.world()).expect("the icons were declared");
    assert_eq!(declared.declarations().len(), DECLARED_ICONS.len());
}

/// One direction as readable text, for an assertion's message.
#[cfg(test)]
fn direction_str(direction: [f32; 3]) -> String {
    format!("[{}, {}, {}]", direction[0], direction[1], direction[2])
}
