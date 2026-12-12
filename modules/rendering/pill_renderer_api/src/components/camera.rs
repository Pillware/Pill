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
//! project and the managed (C#) side all see the same component. It is
//! persistable, so its values are saved with a scene and survive a reload.
//! `shared` pins the name every renderer and every stored scene looks up, and
//! `former` also accepts the name `pill_master_renderer::CameraComponent`, so a
//! scene written by that build still loads. [`crate::components`] says why the
//! pin matters.
//!
//! **Renderer contract.** [`crate::frame::RenderFrame`] carries this camera for
//! every surface it draws through. That is why the component lives in
//! `pill_renderer_api`, which every renderer uses, and not in a renderer's own
//! data crate, where that renderer's other components live.

// External crates
use pill_engine::{component, World};

// =============================================================================
// CameraComponent
// =============================================================================

/// The projection settings of one camera.
///
/// The renderer builds a projection matrix from this component and takes the
/// view matrix from the transform on the same entity.
///
/// To draw the primary surface, the renderer picks one of the enabled cameras
/// in the world. The highest `priority` wins. When two cameras share the
/// highest priority, the lowest entity id wins, so the result does not depend
/// on the order the entities are visited. A surface with a camera of its own
/// bound to it uses that camera instead of picking one.
///
/// A value the projection cannot use is replaced with a default while the
/// matrix is built. Without that, a field of view out of range, or a far plane
/// at or inside the near one, would put NaN values into the matrix, and the
/// frame would draw nothing.
#[component(
    shared = "pill_rendering::CameraComponent",
    former = "pill_master_renderer::CameraComponent",
    persistable
)]
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct CameraComponent {
    /// Whether the renderer may pick this camera out of the world. A disabled
    /// camera stays in the world, but the renderer never picks it, and a
    /// surface that binds a camera by entity does not draw through it.
    pub enabled: bool,
    /// Orders the cameras the renderer may pick when the world holds several.
    /// The highest value wins.
    pub priority: i32,
    /// Vertical field of view, in degrees. The renderer replaces it with the
    /// default unless it is a finite angle inside `(0, 180)`. An orthographic
    /// view does not use it for the matrix, so the value stays set for when the
    /// view returns to perspective.
    pub vertical_fov: f32,
    /// Distance to the near clip plane, in world units. The renderer replaces
    /// it with the default unless it is finite and greater than zero.
    pub near: f32,
    /// Distance to the far clip plane, in world units. The renderer replaces it
    /// unless it is finite and beyond the near plane; the replacement is the
    /// near plane plus the default far distance.
    pub far: f32,
    /// Whether the view is orthographic, so parallel edges keep their size
    /// instead of shrinking with distance. The editor's axis views use it.
    pub orthographic: bool,
    /// The world height the view covers from top to bottom, in world units,
    /// while the view is orthographic. The width follows from the viewport's
    /// aspect ratio. The renderer replaces the value with the default unless it
    /// is finite and greater than zero. A perspective view ignores it, so the
    /// value stays set for when the view returns to perspective.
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
/// [`crate::components::register_contract_components`] calls this function.
pub(crate) fn register(world: &mut World) {
    __pill_register_CameraComponent(world);
}
