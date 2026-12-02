//! The rendering data extension's editor part: the icons its types show and the
//! light-direction figure an editor draws for a directional light.
//!
//! # Responsibilities
//!
//! - Declare the icon of every component and asset type this extension owns, so
//!   an Entities row, an Inspector section, a scene badge and an Assets tile
//!   draw the same one, and declare which of them a viewport badge prefers.
//! - Declare the gizmo override that replaces the drawing of
//!   [`DirectionalLightComponent`], for the entities the editor has selected.
//! - Draw the figure: a ring around the entity and eight short spokes leaving
//!   it along the direction the light travels, in the light's own colour.
//! - Register both on every generation, so a reload re-points them at the
//!   arriving image.
//! - Answer the editor's asset previews: what each kind of asset draws, the
//!   sphere and material a preview uses, and the framing it draws through
//!   ([`previews`]).
//!
//! # Design
//!
//! The component carries a colour and a strength and nothing else, and the
//! renderer reads neither, so the direction comes from the entity's transform:
//! the light travels along the entity's forward axis, `-Z`, the axis a camera
//! looks down. The ring is drawn in the plane perpendicular to that direction
//! and the spokes leave it along the direction, which is what makes a light's
//! orientation readable without a pickable handle.
//!
//! The override is declared `when = Selected`, so the pass asks for it only
//! while the editor has the entity selected; a game surface never carries it
//! either, because an editor host draws that figure as editor-only debug
//! drawing. Nothing here is pickable: interaction belongs to a tool, not to a
//! drawing.
//!
//! The icons are declared here rather than on the types, because an editor is
//! the only thing that draws them: a game build never loads this crate, and a
//! reload re-declares into the same registry. Each declaration carries the icon
//! the type drew before icons were declarable, so nothing on screen moved when
//! the declarations arrived.
//!
//! The geometry is a plain function over plain numbers ([`direction_spokes`],
//! [`light_direction`]) so it can be tested without a world; the annotated draw
//! function is the thin half the pass calls.

// Standard library
use std::f32::consts::TAU;

// External crates
use pill_core::math::Vector3f;
use pill_editor_core::editor_icons::{self, Icon};
use pill_engine::{gizmo_override, pill_module, Engine};
use pill_renderer_api::gizmos::transform_point;
use pill_renderer_api::{GizmoContext, GizmoDraw};
use pill_rendering::DirectionalLightComponent;

// The build script scans this crate and emits one address entry per function
// into `function_inventory.rs`; the `include!` is what makes every function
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

/// The share of the light's colour the ring keeps, so the spokes read as the
/// direction over it.
const RING_ALPHA: f32 = 0.45;

/// The stored type name of the camera the renderer draws through.
pub const CAMERA_TYPE: &str = "pill_rendering::CameraComponent";

/// The stored type name of a mesh renderer.
pub const MESH_RENDERER_TYPE: &str = "pill_rendering::MeshRendererComponent";

/// The stored type name of a directional light.
pub const DIRECTIONAL_LIGHT_TYPE: &str = "pill_rendering::DirectionalLightComponent";

/// Every type this extension declares an icon for, in declaration order.
///
/// [`editor_icons::IconRegistry`] gives the first declared badge an entity
/// carries the viewport mark, so the order is the badge priority: the camera
/// first, then the light, which is the ranking the editor's own guess gave them
/// before icons were declarable.
pub const DECLARED_ICONS: [(&str, Icon, bool); 8] = [
    (CAMERA_TYPE, Icon::MonitorPlay, true),
    (DIRECTIONAL_LIGHT_TYPE, Icon::Sun, true),
    (MESH_RENDERER_TYPE, Icon::Cube, false),
    ("pill_rendering::Mesh", Icon::Cube, false),
    ("pill_rendering::Material", Icon::Sphere, false),
    ("pill_rendering::Texture", Icon::Image, false),
    ("pill_rendering::Shader", Icon::Code, false),
    ("pill_rendering::RenderPass", Icon::Faders, false),
];

// =============================================================================
// The figure
// =============================================================================

/// The direction one entity's light travels, from its world matrix.
///
/// The entity's forward axis is turned into world space through the matrix and
/// normalised, so a scaled entity still points the figure one way. A degenerate
/// transform has no direction to give, and the figure then points the same way
/// an unturned light does.
pub fn light_direction(to_world: &[[f32; 4]; 4]) -> [f32; 3] {
    let origin = Vector3f::from_array(transform_point(to_world, [0.0, 0.0, 0.0]));
    let forward = Vector3f::from_array(transform_point(to_world, FORWARD_AXIS));
    let travelled = forward - origin;
    if travelled.length() > f32::EPSILON {
        travelled.normalize().to_array()
    } else {
        FORWARD_AXIS
    }
}

/// The eight spokes: each starts on the ring and ends [`SPOKE_LENGTH`] along
/// `direction` from where it started.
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

/// Draws the figure the light's colour paints: the ring at `center`, then the
/// spokes leaving it along `direction`.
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

/// Two unit axes that span the plane whose normal is `direction`.
///
/// The world up gives a stable basis in every case but a light pointing along
/// it, where the world right is used instead.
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
// The gizmo override
// =============================================================================

/// Draws a selected directional light's figure in place of the gizmo the
/// component would declare.
///
/// The component declares none, so `Replace` here means this drawing is the
/// only one for its type; `when = Selected` keeps it to the entity the editor
/// has selected, which is the posture the intent asks for.
#[gizmo_override(
    type = DirectionalLightComponent,
    mode = Replace,
    when = Selected,
    order = 500
)]
fn light_figure(
    light: &DirectionalLightComponent,
    context: &GizmoContext<'_>,
    draw: &mut GizmoDraw,
) {
    draw_light_figure(
        context.translation(),
        light_direction(&context.to_world()),
        light.color,
        draw,
    );
}

/// Declares this extension's icons, replacing whatever the previous generation
/// declared for the same names.
pub fn declare_icons(engine: &mut Engine) {
    let registry = editor_icons::icon_registry_mut(engine.world_mut());
    for (type_name, icon, badge) in DECLARED_ICONS {
        if badge {
            registry.declare_badge(type_name, icon);
        } else {
            registry.declare(type_name, icon);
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
        &[light_figure_override()],
    );
    0
}

/// The artifact's one-time entry point.
///
/// The module keeps nothing that has to run once, so this defers to
/// [`register`]: a statically linked build loads the module once and reaches
/// this alone.
#[pill_module(register = register)]
pub fn init(engine: &mut Engine) -> u32 {
    register(engine)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod pill_rendering_core_editor_tests;
