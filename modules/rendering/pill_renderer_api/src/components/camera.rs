//! The camera a frame renders through.
//!
//! # Responsibilities
//!
//! - Define [`CameraComponent`], the component that holds the projection
//!   settings the renderer builds its projection matrix from: a perspective
//!   field of view or an orthographic world height, plus the near and far
//!   planes both projections share.
//!
//! # Design
//!
//! The camera is an ordinary scene component. It is shared, so the host, a
//! project and the managed side all see the same one. It is persistable, so its
//! values are saved with a scene and survive a reload. Its shared name is
//! pinned instead of built by the derive, so every renderer and every stored
//! scene finds the same component; [`crate::components`] says why.
//!
//! **Renderer contract.** [`crate::frame::RenderFrame`] carries this camera on
//! every surface it draws through. That is why the component stays in
//! `pill_renderer_api` for every renderer, unlike a renderer's own components,
//! which live in that renderer's data crate.

// External crates
use pill_engine::{component, World};

// =============================================================================
// CameraComponent
// =============================================================================

/// The projection settings of one camera.
///
/// The renderer builds a projection matrix from this component, and takes the
/// view matrix from the transform on the same entity.
///
/// When the renderer picks a camera out of the world, it uses one enabled
/// camera. The highest `priority` wins. When two cameras share the highest
/// priority, the lowest entity id wins, so the choice does not depend on the
/// order the entities are visited. A surface with its own camera binding uses
/// that camera instead.
///
/// While it builds the matrix, the renderer replaces a value the projection
/// cannot use with a default. That keeps a mistyped field of view or a near/far
/// pair that does not make sense from putting NaN values into the matrix.
#[component(
    shared = "pill_rendering::CameraComponent",
    former = "pill_master_renderer::CameraComponent",
    persistable
)]
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct CameraComponent {
    /// Whether the renderer may pick this camera. A disabled camera stays in
    /// the world but is never picked for a surface.
    pub enabled: bool,
    /// Which camera the frame prefers when the world holds several. The highest
    /// value wins.
    pub priority: i32,
    /// Vertical field of view, in degrees. The renderer replaces a value that is
    /// not a finite angle inside `(0, 180)` with the default. An orthographic
    /// view does not use it for the matrix, so the value stays set for a switch
    /// back.
    pub vertical_fov: f32,
    /// Distance to the near clip plane, in world units. A value that is not a
    /// finite positive number is replaced with the default.
    pub near: f32,
    /// Distance to the far clip plane, in world units. A value that is not
    /// finite, or not beyond the near plane, is replaced with the near plane
    /// plus the default far distance.
    pub far: f32,
    /// Whether the view is orthographic, which draws parallel edges at the same
    /// size instead of shrinking them with distance. An editor's axis views use
    /// it.
    pub orthographic: bool,
    /// How much of the world the view covers from top to bottom, in world units,
    /// while the view is orthographic. The width follows from the viewport's
    /// aspect ratio. A value that is not a finite positive number is replaced
    /// with the default. A perspective view ignores it, so the value stays set
    /// for a switch back.
    pub orthographic_height: f32,
}

impl Default for CameraComponent {
    fn default() -> Self {
        Self {
            enabled: true,
            priority: 0,
            vertical_fov: 60.0,
            near: 0.1,
            far: 1000.0,
            orthographic: false,
            orthographic_height: 10.0,
        }
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Registers [`CameraComponent`] and its field layout with the world.
///
/// The derive generates `__pill_register_CameraComponent` as a private function
/// of this module. The rest of the crate cannot call it by name, so
/// [`crate::components::register_contract_components`] goes through this
/// function instead.
pub(crate) fn register(world: &mut World) {
    __pill_register_CameraComponent(world);
}
