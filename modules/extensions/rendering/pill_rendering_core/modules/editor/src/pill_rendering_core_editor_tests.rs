//! Unit tests for the light-direction figure, the gizmo override that draws it
//! and the icons this editor part declares.
//!
//! # Responsibilities
//!
//! - Prove the direction follows the entity's forward axis, including when the
//!   entity is turned, and stays put for a degenerate transform.
//! - Prove every spoke starts on the ring and ends one spoke-length along the
//!   direction, so the figure reads as the way the light travels.
//! - Prove the drawing puts the ring and all eight spokes into the buffer, in
//!   the shared selection orange.
//! - Prove the declaration names the component, replaces its drawing and draws
//!   for the selection only.
//! - Prove the camera frustum draws its 16:9 perspective or orthographic shape
//!   through the entity's transform and falls back when a value is unusable.
//! - Prove every icon is declared once per name, that the first badge decides
//!   the viewport mark, and that the declared names are the types' own stored
//!   names.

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
            direction_text(direction)
        );
    }
}

#[test]
fn a_turned_light_travels_the_way_its_transform_points() {
    let direction = light_direction(&turned_left());
    assert!(
        (direction[0] + 1.0).abs() < 1e-6 && direction[1].abs() < 1e-6 && direction[2].abs() < 1e-6,
        "{}",
        direction_text(direction)
    );
}

#[test]
fn a_degenerate_transform_keeps_the_forward_axis() {
    let degenerate_transform = [
        [0.0, 0.0, 0.0, 0.0],
        [0.0, 0.0, 0.0, 0.0],
        [0.0, 0.0, 0.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    assert_eq!(light_direction(&degenerate_transform), FORWARD_AXIS);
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
        for axis_index in 0..3 {
            let travelled = end[axis_index] - start[axis_index];
            let expected = direction[axis_index] * SPOKE_LENGTH;
            assert!(
                (travelled - expected).abs() < 1e-5,
                "axis {}: the spoke travelled {} instead of {}",
                axis_index,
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
    // The plane perpendicular to the world up is the XZ one, so each spoke's
    // angle in that plane is what the spread is measured on. The basis picks
    // its own first axis, so the angles are sorted before the gaps between them
    // are compared.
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
    let wrapped_gap = TAU - angles[angles.len() - 1] + angles[0];
    assert!(
        (wrapped_gap - step).abs() < 1e-4,
        "the last spoke to the first is {} apart rather than {}",
        wrapped_gap,
        step
    );
}

#[test]
fn the_figure_draws_the_ring_and_every_spoke() {
    let mut draw = GizmoDraw::new();
    assert!(draw.is_empty(), "a fresh buffer already held geometry");
    draw_light_figure([0.0; 3], FORWARD_AXIS, [1.0, 0.5, 0.25], &mut draw);
    let ring_segment_count = draw.segment_count() - SPOKE_COUNT;
    assert!(
        ring_segment_count >= SPOKE_COUNT,
        "the ring drew {} segments, fewer than the spokes it carries",
        ring_segment_count
    );
}

/// The selected light's figure uses the scene's selection orange, so the light
/// reads as part of the same selection as the outline and the badge.
#[test]
fn the_selected_light_figure_draws_in_the_selection_orange() {
    assert_eq!(
        selection_orange(),
        [
            pill_renderer_api::editor::SELECTION_COLOR[0],
            pill_renderer_api::editor::SELECTION_COLOR[1],
            pill_renderer_api::editor::SELECTION_COLOR[2],
        ]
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

#[test]
fn a_perspective_frustum_follows_the_field_of_view_and_the_16_9_aperture() {
    // Both planes are inside the figure's limits, so neither is moved.
    let camera = CameraComponent {
        vertical_fov: 60.0,
        near: 0.1,
        far: 0.5,
        ..CameraComponent::default()
    };
    let half_fov_tangent = 30.0_f32.to_radians().tan();
    for (index, corner) in compute_frustum_corners(&camera).iter().enumerate() {
        let distance = if index < 4 { camera.near } else { camera.far };
        let half_height = half_fov_tangent * distance;
        let expected_corner = [
            if index % 2 == 0 { -1.0 } else { 1.0 } * half_height * FRUSTUM_APERTURE,
            if index % 4 < 2 { -1.0 } else { 1.0 } * half_height,
            -distance,
        ];
        for axis in 0..3 {
            assert!(
                (corner[axis] - expected_corner[axis]).abs() < 1e-5,
                "corner {index}: {corner:?} instead of {expected_corner:?}"
            );
        }
    }
}

/// A far plane hundreds of units away, a wide view, a distant near plane and a
/// tall orthographic box all leave a figure of about the entity's own size.
#[test]
fn a_frustum_figure_stays_small_whatever_the_cameras_range() {
    let cameras = [
        CameraComponent::default(),
        CameraComponent {
            vertical_fov: 170.0,
            far: 5000.0,
            ..CameraComponent::default()
        },
        CameraComponent {
            near: 50.0,
            far: 5000.0,
            ..CameraComponent::default()
        },
        CameraComponent {
            orthographic: true,
            orthographic_height: 200.0,
            far: 5000.0,
            ..CameraComponent::default()
        },
    ];
    for (camera_index, camera) in cameras.iter().enumerate() {
        let corners = compute_frustum_corners(camera);
        for corner in corners {
            assert!(
                corner[2].abs() <= FRUSTUM_DEPTH_LIMIT + 1e-5
                    && corner[1].abs() <= FRUSTUM_HALF_HEIGHT_LIMIT + 1e-5
                    && corner[0].abs() <= FRUSTUM_HALF_HEIGHT_LIMIT * FRUSTUM_APERTURE + 1e-5,
                "camera {camera_index} draws a corner at {corner:?}"
            );
        }
        assert!(
            corners[4][2] < corners[0][2],
            "camera {camera_index} keeps some depth"
        );
        // The near and far rectangles subtend the same angle in perspective.
        if !camera.orthographic {
            let near_slope = corners[3][1] / corners[3][2];
            let far_slope = corners[7][1] / corners[7][2];
            assert!((near_slope - far_slope).abs() < 1e-3 * far_slope.abs());
        }
    }
}

#[test]
fn an_orthographic_frustum_draws_the_box_tall_and_16_9_wide() {
    let camera = CameraComponent {
        orthographic: true,
        orthographic_height: 0.5,
        near: 0.2,
        far: 0.8,
        ..CameraComponent::default()
    };
    let corners = compute_frustum_corners(&camera);
    for (index, corner) in corners.iter().enumerate() {
        let expected_z = if index < 4 { -camera.near } else { -camera.far };
        assert!((corner[2] - expected_z).abs() < 1e-5, "corner {index}");
        assert!(
            (corner[1].abs() - camera.orthographic_height * 0.5).abs() < 1e-5,
            "corner {index} height: {corner:?}"
        );
        assert!(
            (corner[0].abs() - camera.orthographic_height * 0.5 * FRUSTUM_APERTURE).abs() < 1e-5,
            "corner {index} width: {corner:?}"
        );
    }
}

#[test]
fn the_frustum_edges_follow_the_entity_transform() {
    let camera = CameraComponent {
        near: 0.5,
        far: 4.0,
        ..CameraComponent::default()
    };
    let translated = [
        [1.0, 0.0, 0.0, 5.0],
        [0.0, 1.0, 0.0, -2.0],
        [0.0, 0.0, 1.0, 3.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    let edges = compute_frustum_edges(&camera, &translated);
    assert_eq!(edges.len(), FRUSTUM_EDGE_COUNT);
    let corners = compute_frustum_corners(&camera);
    let expected_first = transform_point(&translated, corners[0]);
    let expected_near_edge_end = transform_point(&translated, corners[1]);
    assert_eq!(edges[0], (expected_first, expected_near_edge_end));
    let expected_far_end = transform_point(&translated, corners[4]);
    assert_eq!(edges[8], (expected_first, expected_far_end));
}

#[test]
fn unusable_camera_values_fall_back_to_the_component_defaults() {
    let defaults = CameraComponent::default();
    let perspective = CameraComponent {
        vertical_fov: 200.0,
        near: -1.0,
        far: 0.0,
        ..defaults
    };
    assert_eq!(
        compute_frustum_corners(&perspective),
        compute_frustum_corners(&defaults)
    );
    let orthographic = CameraComponent {
        orthographic: true,
        orthographic_height: 0.0,
        ..defaults
    };
    assert_eq!(
        compute_frustum_corners(&orthographic),
        compute_frustum_corners(&CameraComponent {
            orthographic: true,
            ..defaults
        })
    );
}

#[test]
fn the_camera_frustum_declaration_replaces_the_types_drawing_for_the_selection_only() {
    let declaration = draw_selected_camera_frustum_override();
    assert_eq!(declaration.type_name, "pill_rendering::CameraComponent");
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

#[test]
fn the_camera_frustum_draws_twelve_edges() {
    let camera = CameraComponent::default();
    let mut draw = GizmoDraw::new();
    draw_camera_frustum(
        &camera,
        &identity(),
        pill_renderer_api::editor::SELECTION_COLOR,
        &mut draw,
    );
    assert_eq!(draw.segment_count(), FRUSTUM_EDGE_COUNT);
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
    let icon_registry =
        editor_icons::icon_registry(engine.world()).expect("the icons were declared");
    assert_eq!(icon_registry.declarations().len(), DECLARED_ICONS.len());
    // The camera carries the mark, because its declaration is the first badge.
    let carried_component_types = vec![DIRECTIONAL_LIGHT_TYPE.to_string(), CAMERA_TYPE.to_string()];
    assert_eq!(
        icon_registry.find_badge_icon(&carried_component_types),
        Some(Icon::MonitorPlay)
    );
    assert_eq!(
        icon_registry.find_icon(MESH_RENDERER_TYPE),
        Some(Icon::Cube)
    );
    assert_eq!(
        editor_icons::resolve_component_icon(icon_registry, DIRECTIONAL_LIGHT_TYPE),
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
    let icon_registry =
        editor_icons::icon_registry(engine.world()).expect("the icons were declared");
    assert_eq!(icon_registry.declarations().len(), DECLARED_ICONS.len());
}

/// Returns one direction as readable text, for an assertion's message.
#[cfg(test)]
fn direction_text(direction: [f32; 3]) -> String {
    format!("[{}, {}, {}]", direction[0], direction[1], direction[2])
}
