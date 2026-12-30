//! The rendering data extension's editor part: the icons its types show and the
//! light-direction figure an editor draws for a directional light.
//!
//! # Responsibilities
//!
//! - Declare the icon of every component and asset type this extension owns, so
//!   an Entities row, an Inspector section, a scene badge and an Assets tile
//!   draw the same icon, and say which of them a viewport badge prefers.
//! - Declare the gizmo override that replaces the drawing of
//!   [`DirectionalLightComponent`] on the entities the editor has selected.
//! - Draw the figure: a ring around the entity and eight short spokes leaving
//!   it along the direction the light travels, in the scene's selection orange.
//! - Declare and draw the gizmo override that shows a selected camera's
//!   frustum: a perspective frustum from the vertical field of view, or the
//!   orthographic box, both with a fixed 16:9 aperture, in the scene's
//!   selection orange.
//! - Register both on every generation, so a reload points them at the
//!   arriving image.
//! - Answer the editor's asset previews: what each kind of asset draws, the
//!   sphere and material a preview uses, and the framing it draws through
//!   ([`previews`]).
//!
//! # Design
//!
//! The component has no direction of its own, so the direction comes from the
//! entity's transform: the light travels along the entity's forward axis, `-Z`,
//! the axis a camera looks down. The ring is drawn in the plane perpendicular to
//! that direction, and the spokes leave it along the direction. That is what
//! makes a light's orientation readable without a pickable handle.
//!
//! The override is declared `when = Selected`, so the pass asks for it only
//! while the editor has the entity selected. A game surface never carries it
//! either, because an editor host draws that figure as editor-only debug
//! drawing. Nothing here is pickable: interaction belongs to a tool, not to a
//! drawing.
//!
//! The icons are declared here rather than on the types, because an editor is
//! the only thing that draws them: a game build never loads this crate, and a
//! reload re-declares into the same registry.
//!
//! The geometry is a plain function over plain numbers ([`direction_spokes`],
//! [`light_direction`]), so it can be tested without a world. The annotated
//! draw function is the thin half the pass calls.

// Standard library
use std::f32::consts::TAU;

// External crates
use pill_core::math::Vector3f;
use pill_editor_core::editor_icons::{self, Icon};
use pill_engine::{gizmo_override, pill_module, Engine};
use pill_renderer_api::gizmos::transform_point;
use pill_renderer_api::{CameraComponent, GizmoContext, GizmoDraw};
use pill_rendering::DirectionalLightComponent;

// The build script scans this crate and writes one entry per function into
// `function_inventory.rs`. The `include!` below is what makes every function
// resolvable by qualified path with nothing in this file annotated.
include!(concat!(env!("OUT_DIR"), "/function_inventory.rs"));

/// The asset previews an editor asks for: what each kind of asset draws, the
/// sphere and material the previews use, and the framing they draw through.
pub mod previews;

/// Scene picking: the instances a pick may hit, the camera it looks through,
/// and the entity an answer names.
pub mod picking;

/// The one snapshot exchange: the requests previews and picks send, and the
/// answers the renderer sends back.
pub mod snapshots;

// =============================================================================
// Constants
// =============================================================================

/// The axis a directional light travels along, on the entity's own axes.
pub const FORWARD_AXIS: [f32; 3] = [0.0, 0.0, -1.0];

/// How far from the entity the ring is drawn, in world units.
pub const RING_RADIUS: f32 = 0.5;

/// How far past the ring each spoke reaches, in world units.
pub const SPOKE_LENGTH: f32 = 0.9;

/// How many spokes the figure carries.
pub const SPOKE_COUNT: usize = 8;

/// The share of the figure's colour the ring keeps, so the spokes read as the
/// direction over it.
const RING_ALPHA: f32 = 0.45;

/// The width-to-height ratio every camera frustum figure is drawn at.
///
/// `CameraComponent` has no aspect field and the gizmo context no viewport
/// size, so the figure uses the common 16:9 aperture.
pub const FRUSTUM_APERTURE: f32 = 16.0 / 9.0;

/// How far the camera frustum figure reaches, in world units.
///
/// A camera's own far plane is often hundreds of units away, and a figure drawn
/// to it would cover the whole scene.
pub const FRUSTUM_DEPTH_LIMIT: f32 = 1.5;

/// The most the figure extends above and below the view axis, in world units.
pub const FRUSTUM_HALF_HEIGHT_LIMIT: f32 = 0.525;

/// The most of the figure's depth its near rectangle may stand away from the
/// entity, so a distant near plane still leaves a figure with some depth.
pub const FRUSTUM_NEAR_SHARE_LIMIT: f32 = 0.5;

/// How many edges the camera frustum figure draws: four on the near rectangle,
/// four on the far one and four joining their corners.
pub const FRUSTUM_EDGE_COUNT: usize = 12;

/// The stored type name of the camera the renderer draws through.
pub const CAMERA_TYPE: &str = "pill_rendering::CameraComponent";

/// The stored type name of a mesh renderer.
pub const MESH_RENDERER_TYPE: &str = "pill_rendering::MeshRendererComponent";

/// The stored type name of a directional light.
pub const DIRECTIONAL_LIGHT_TYPE: &str = "pill_rendering::DirectionalLightComponent";

/// Every type this extension declares an icon for, in declaration order.
///
/// [`editor_icons::IconRegistry`] gives the viewport mark to the first badge an
/// entity carries, so the order here is the badge priority: the camera first,
/// then the light.
pub const DECLARED_ICONS: [(&str, Icon, bool); 9] = [
    (CAMERA_TYPE, Icon::MonitorPlay, true),
    (DIRECTIONAL_LIGHT_TYPE, Icon::Sun, true),
    (MESH_RENDERER_TYPE, Icon::Cube, false),
    ("pill_rendering::Mesh", Icon::Cube, false),
    ("pill_rendering::Material", Icon::Sphere, false),
    ("pill_rendering::Texture", Icon::Image, false),
    ("pill_rendering::Shader", Icon::Code, false),
    ("pill_rendering::RenderPass", Icon::Faders, false),
    ("pill_rendering::PostProcessProfile", Icon::Faders, false),
];

// =============================================================================
// The figure
// =============================================================================

/// Returns the direction one entity's light travels, from its world matrix.
///
/// The entity's forward axis is turned into world space through the matrix and
/// normalised, so a scaled entity still points the figure one way. A degenerate
/// transform has no direction to give, and the figure then points the same way
/// an unturned light does.
pub fn light_direction(to_world: &[[f32; 4]; 4]) -> [f32; 3] {
    let origin = Vector3f::from_array(transform_point(to_world, [0.0, 0.0, 0.0]));
    let forward_point = Vector3f::from_array(transform_point(to_world, FORWARD_AXIS));
    let travel_direction = forward_point - origin;
    if travel_direction.length() > f32::EPSILON {
        travel_direction.normalize().to_array()
    } else {
        FORWARD_AXIS
    }
}

/// Returns the eight spokes. Each starts on the ring and ends [`SPOKE_LENGTH`]
/// along `direction` from where it started.
pub fn direction_spokes(
    center: [f32; 3],
    direction: [f32; 3],
) -> [([f32; 3], [f32; 3]); SPOKE_COUNT] {
    let (axis_u, axis_v) = plane_basis(direction);
    let mut spokes = [([0.0_f32; 3], [0.0_f32; 3]); SPOKE_COUNT];
    for (index, spoke) in spokes.iter_mut().enumerate() {
        let angle = index as f32 / SPOKE_COUNT as f32 * TAU;
        let (sin, cos) = angle.sin_cos();
        let start = [
            center[0] + RING_RADIUS * (cos * axis_u[0] + sin * axis_v[0]),
            center[1] + RING_RADIUS * (cos * axis_u[1] + sin * axis_v[1]),
            center[2] + RING_RADIUS * (cos * axis_u[2] + sin * axis_v[2]),
        ];
        let end = [
            start[0] + direction[0] * SPOKE_LENGTH,
            start[1] + direction[1] * SPOKE_LENGTH,
            start[2] + direction[2] * SPOKE_LENGTH,
        ];
        *spoke = (start, end);
    }
    spokes
}

/// Draws the figure in `color`: the ring at `center`, then the spokes leaving it
/// along `direction`.
pub fn draw_light_figure(
    center: [f32; 3],
    direction: [f32; 3],
    color: [f32; 3],
    draw: &mut GizmoDraw,
) {
    draw.circle(
        center,
        direction,
        RING_RADIUS,
        [color[0], color[1], color[2], RING_ALPHA],
    );
    for (start, end) in direction_spokes(center, direction) {
        draw.line(start, end, [color[0], color[1], color[2], 1.0]);
    }
}

/// Returns two unit axes that span the plane whose normal is `direction`.
///
/// The world up gives a stable basis unless the light points along it, where the
/// world right is used instead.
fn plane_basis(direction: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    let normal = Vector3f::from_array(direction);
    let seed = if normal.y.abs() < 0.9 {
        Vector3f::Y
    } else {
        Vector3f::X
    };
    let axis_u = seed.cross(normal).normalize_or_zero();
    let axis_v = normal.cross(axis_u);
    (axis_u.to_array(), axis_v.to_array())
}

// =============================================================================
// The camera frustum figure
// =============================================================================

/// Returns the eight corners of the camera's frustum figure in the entity's own
/// space: the four near corners first, then the four far ones.
///
/// The camera looks down its own `-Z` axis, the axis a directional light
/// travels along. A perspective view's rectangle half heights follow the
/// vertical field of view; an orthographic view's come from
/// `orthographic_height`. Both widths use [`FRUSTUM_APERTURE`]. A value the
/// projection cannot use falls back to the component's own default, matching
/// what the renderer substitutes while building the matrix.
///
/// The figure stays within [`FRUSTUM_DEPTH_LIMIT`] and
/// [`FRUSTUM_HALF_HEIGHT_LIMIT`]. A perspective view that is too tall is cut
/// nearer to the entity rather than narrowed, which keeps its opening angle.
pub fn compute_frustum_corners(camera: &CameraComponent) -> [[f32; 3]; 8] {
    let defaults = CameraComponent::default();
    let near_plane = if camera.near.is_finite() && camera.near > 0.0 {
        camera.near
    } else {
        defaults.near
    };
    let far_plane = if camera.far.is_finite() && camera.far > near_plane {
        camera.far
    } else {
        near_plane + defaults.far
    };
    let depth_limit = far_plane.min(FRUSTUM_DEPTH_LIMIT);
    // The far rectangle: how far away it stands, and its half height there.
    let (figure_far, far_half_height) = if camera.orthographic {
        let height = if camera.orthographic_height.is_finite() && camera.orthographic_height > 0.0 {
            camera.orthographic_height
        } else {
            defaults.orthographic_height
        };
        (depth_limit, (height * 0.5).min(FRUSTUM_HALF_HEIGHT_LIMIT))
    } else {
        let vertical_fov = if camera.vertical_fov.is_finite()
            && camera.vertical_fov > 0.0
            && camera.vertical_fov < 180.0
        {
            camera.vertical_fov
        } else {
            defaults.vertical_fov
        };
        let half_fov_tangent = (vertical_fov.to_radians() * 0.5).tan();
        let cut_distance = depth_limit.min(FRUSTUM_HALF_HEIGHT_LIMIT / half_fov_tangent);
        (cut_distance, half_fov_tangent * cut_distance)
    };
    let figure_near = near_plane.min(figure_far * FRUSTUM_NEAR_SHARE_LIMIT);
    // A perspective view's edges meet at the entity, so its near rectangle
    // shrinks with its distance; an orthographic view's edges are parallel.
    let near_half_height = if camera.orthographic {
        far_half_height
    } else {
        far_half_height * figure_near / figure_far
    };
    let near_half_width = near_half_height * FRUSTUM_APERTURE;
    let far_half_width = far_half_height * FRUSTUM_APERTURE;
    [
        [-near_half_width, -near_half_height, -figure_near],
        [near_half_width, -near_half_height, -figure_near],
        [-near_half_width, near_half_height, -figure_near],
        [near_half_width, near_half_height, -figure_near],
        [-far_half_width, -far_half_height, -figure_far],
        [far_half_width, -far_half_height, -figure_far],
        [-far_half_width, far_half_height, -figure_far],
        [far_half_width, far_half_height, -figure_far],
    ]
}

/// Returns the twelve edges of the frustum in world space: each near rectangle
/// edge, each far rectangle edge and the four lines joining their corners.
pub fn compute_frustum_edges(
    camera: &CameraComponent,
    to_world: &[[f32; 4]; 4],
) -> [([f32; 3], [f32; 3]); FRUSTUM_EDGE_COUNT] {
    const EDGE_CORNERS: [(usize, usize); FRUSTUM_EDGE_COUNT] = [
        (0, 1),
        (1, 3),
        (3, 2),
        (2, 0),
        (4, 5),
        (5, 7),
        (7, 6),
        (6, 4),
        (0, 4),
        (1, 5),
        (2, 6),
        (3, 7),
    ];
    let world_corners =
        compute_frustum_corners(camera).map(|corner| transform_point(to_world, corner));
    EDGE_CORNERS.map(|(start, end)| (world_corners[start], world_corners[end]))
}

/// Draws the camera's frustum in `color`.
pub fn draw_camera_frustum(
    camera: &CameraComponent,
    to_world: &[[f32; 4]; 4],
    color: [f32; 4],
    draw: &mut GizmoDraw,
) {
    for (start, end) in compute_frustum_edges(camera, to_world) {
        draw.line(start, end, color);
    }
}

// =============================================================================
// The gizmo override
// =============================================================================

/// Draws a selected directional light's figure in place of the gizmo the
/// component would declare.
///
/// The component declares none, so `Replace` here means this drawing is the
/// only one for its type. `when = Selected` keeps it to the entity the editor
/// has selected. The figure draws in the scene's selection orange, so it reads
/// as part of the same selection as the outline and badge.
#[gizmo_override(
    type = DirectionalLightComponent,
    mode = Replace,
    when = Selected,
    order = 500
)]
fn light_figure(
    _light: &DirectionalLightComponent,
    gizmo_context: &GizmoContext<'_>,
    draw: &mut GizmoDraw,
) {
    draw_light_figure(
        gizmo_context.translation(),
        light_direction(&gizmo_context.to_world()),
        selection_orange(),
        draw,
    );
}

/// Returns the shared selection orange as the three colour channels the
/// figures draw with.
pub fn selection_orange() -> [f32; 3] {
    let [red, green, blue, _alpha] = pill_renderer_api::editor::SELECTION_COLOR;
    [red, green, blue]
}

/// Draws a selected camera's frustum in place of the gizmo the component would
/// declare.
///
/// The component declares none, so `Replace` here means this drawing is the
/// only one for its type. `when = Selected` keeps it to the entity the editor
/// has selected, and it draws in the scene's selection orange. Nothing here is
/// pickable: interaction belongs to a tool, not to a drawing.
#[gizmo_override(
    type = CameraComponent,
    mode = Replace,
    when = Selected,
    order = 500
)]
fn draw_selected_camera_frustum(
    camera: &CameraComponent,
    gizmo_context: &GizmoContext<'_>,
    draw: &mut GizmoDraw,
) {
    draw_camera_frustum(
        camera,
        &gizmo_context.to_world(),
        pill_renderer_api::editor::SELECTION_COLOR,
        draw,
    );
}

/// Declares this extension's icons, replacing whatever the previous generation
/// declared for the same names.
pub fn declare_icons(engine: &mut Engine) {
    let icon_registry = editor_icons::icon_registry_mut(engine.world_mut());
    for (type_name, icon, badge) in DECLARED_ICONS {
        if badge {
            icon_registry.declare_badge(type_name, icon);
        } else {
            icon_registry.declare(type_name, icon);
        }
    }
}

/// Registers this editor part against a host engine, which runs on every
/// generation: the arriving image's declarations and draw pointer replace the
/// retired one's.
///
/// # Errors
///
/// Returns 0 always: registering an override touches no state that can fail.
pub fn register(engine: &mut Engine) -> u32 {
    declare_icons(engine);
    previews::install_preview_assets(engine.world_mut());
    pill_renderer_api::editor::ensure_preview_resources(engine.world_mut());
    pill_renderer_api::editor::ensure_snapshot_resources(engine.world_mut());
    if !engine.world().has_resource::<picking::PickInstances>() {
        engine
            .world_mut()
            .insert_resource(picking::PickInstances::default());
    }
    pill_renderer_api::gizmos::override_gizmos(
        engine.world_mut(),
        env!("CARGO_PKG_NAME"),
        &[
            light_figure_override(),
            draw_selected_camera_frustum_override(),
        ],
    );
    0
}

/// The artifact's one-time entry point.
///
/// Nothing here has to run only once, so this defers to [`register`]. A
/// statically linked build loads the module once and reaches only this
/// function.
#[pill_module(register = register)]
pub fn init(engine: &mut Engine) -> u32 {
    register(engine)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod pill_rendering_core_editor_tests;
