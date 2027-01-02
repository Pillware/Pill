//! The surfaces one renderer draws into, how each one presents, and the
//! camera each one draws through.
//!
//! # Responsibilities
//!
//! - Name a renderer's surfaces ([`SurfaceId`]). The surface of the window the
//!   renderer was attached with is [`SurfaceId::PRIMARY`], and every other
//!   surface is attached later with [`crate::PillRenderer::attach_surface`].
//! - Describe how a surface presents ([`SurfaceOptions`], [`PresentPreference`]).
//! - Bind a camera to a surface ([`CameraBinding`], the [`SurfaceCameras`]
//!   resource), and carry the camera each surface draws through in the frame
//!   ([`SurfaceView`]).
//!
//! # Design
//!
//! Everything here is plain data, so a frontend, the host and any renderer
//! agree on it without sharing a graphics type. A camera binding either names
//! a camera entity or carries the camera itself. The editor's own camera is
//! the second kind, which keeps it out of the world.
//!
//! The frontend decides when each surface presents, because only it knows the
//! window system. Presenting into a Wayland subsurface before the compositor
//! asks for a frame blocks (waits) under Mesa's FIFO present mode. The
//! contract therefore lets a frontend say which surfaces may present
//! ([`crate::PillRenderer::set_surface_ready`]), and a renderer skips a
//! surface that may not. One blocked surface never stalls another surface or
//! the event loop.

// Standard library
use std::collections::BTreeMap;

// External crates
use pill_engine::common_components::TransformComponent;
use pill_engine::{Entity, Resource};

// Current crate
use crate::CameraComponent;

// =============================================================================
// SurfaceId
// =============================================================================

/// One surface a renderer draws into, unique within that renderer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SurfaceId(pub u32);

impl SurfaceId {
    /// The surface built from the window the renderer was attached with.
    pub const PRIMARY: Self = Self(0);
}

// =============================================================================
// PresentPreference
// =============================================================================

/// How a surface would like to present.
///
/// The renderer uses the requested mode when the surface supports it, and
/// vsync otherwise. Vsync is the default because every surface supports it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PresentPreference {
    /// Wait for the display (`Fifo`).
    #[default]
    Vsync,
    /// Replace a queued frame instead of waiting (`Mailbox`), for a surface
    /// whose timing the frontend controls.
    LowLatency,
    /// Present at once, tearing allowed (`Immediate`).
    Immediate,
}

// =============================================================================
// SurfaceOptions
// =============================================================================

/// Creation options of one surface.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SurfaceOptions {
    /// How the surface would like to present.
    pub present: PresentPreference,
}

// =============================================================================
// CameraBinding
// =============================================================================

/// Which camera draws into a surface.
#[derive(Debug, Clone, Copy)]
pub enum CameraBinding {
    /// A camera entity in the world. The surface shows nothing while that
    /// entity has no enabled camera.
    Entity(Entity),
    /// A camera given as plain data instead of an entity. The editor's own
    /// camera is one of these.
    View {
        /// The camera, with its projection settings.
        camera: CameraComponent,
        /// Where the camera is and where it looks.
        transform: TransformComponent,
    },
}

// =============================================================================
// SurfaceCameras
// =============================================================================

/// The camera bindings of every surface, by surface id.
///
/// The frontend writes this into the world as a resource. Without an entry for
/// [`SurfaceId::PRIMARY`], the primary surface draws through the camera the
/// frame chooses among the world's cameras. An entry for it replaces that
/// choice. Every other surface draws through its own entry, and draws nothing
/// when it has none.
#[derive(Debug, Clone, Default)]
pub struct SurfaceCameras {
    /// The binding of each surface, by surface id.
    pub bindings: BTreeMap<SurfaceId, CameraBinding>,
    /// The scene grid drawn on surfaces bound to a view camera
    /// ([`CameraBinding::View`]). It is off until a frontend turns it on.
    pub grid: crate::editor::SceneGrid,
    /// The colour the editor's own views clear their background to, in linear
    /// red, green, blue and alpha. `None` keeps the frame's own background.
    pub background: Option<[f32; 4]>,
    /// Which G-buffer channel the editor's scene views show, or `None` for the
    /// normal picture. The debug view is editor vocabulary and draws only on
    /// surfaces in [`RenderFrame::editor_views`](crate::RenderFrame).
    pub gbuffer_debug_view: Option<crate::editor::GBufferDebugView>,
}

impl SurfaceCameras {
    /// Binds `binding` to `surface`, or removes the surface's binding with
    /// `None`.
    pub fn set(&mut self, surface: SurfaceId, binding: Option<CameraBinding>) {
        match binding {
            Some(camera_binding) => {
                self.bindings.insert(surface, camera_binding);
            }
            None => {
                self.bindings.remove(&surface);
            }
        }
    }
}

impl Resource for SurfaceCameras {
    /// Infrastructure rather than game state. Play leaves this value alone,
    /// and Stop does not restore it.
    fn play_state() -> pill_engine::resource::PlayState {
        pill_engine::resource::PlayState::Keep
    }

    /// The name the host and a renderer module resolve this resource by
    /// across the artifact boundary. Every artifact must agree on it, so it is
    /// written out here.
    fn shared_name() -> Option<&'static str> {
        Some("pill_renderer_api::SurfaceCameras")
    }
}

// =============================================================================
// SurfaceView
// =============================================================================

/// The camera one surface draws through this frame.
///
/// The frame takes it from the surface's binding. For the primary surface, it
/// comes from the world's cameras when the surface has no binding.
#[derive(Debug, Clone, Copy)]
pub struct SurfaceView {
    /// The camera, with its projection settings.
    pub camera: CameraComponent,
    /// Where the camera is and where it looks.
    pub transform: TransformComponent,
}

// =============================================================================
// Free Functions
// =============================================================================

/// Finds the camera a binding names among the world's cameras.
///
/// `cameras` yields one camera entity with its camera and transform, once for
/// each camera in the world. A [`CameraBinding::View`] returns the camera it
/// carries. An entity binding returns that entity's camera and transform when
/// the entity appears in `cameras` and its camera is enabled, and returns
/// `None` otherwise.
pub fn resolve_camera_binding(
    binding: &CameraBinding,
    cameras: impl IntoIterator<Item = (Entity, CameraComponent, TransformComponent)>,
) -> Option<SurfaceView> {
    match binding {
        CameraBinding::View { camera, transform } => Some(SurfaceView {
            camera: *camera,
            transform: *transform,
        }),
        CameraBinding::Entity(wanted_entity) => cameras
            .into_iter()
            .find(|(entity, camera, _)| entity == wanted_entity && camera.enabled)
            .map(|(_, camera, transform)| SurfaceView { camera, transform }),
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// A view binding returns the camera it carries and needs no world.
    #[test]
    fn a_view_binding_resolves_to_itself() {
        let transform = TransformComponent {
            translation: [1.0, 2.0, 3.0],
            ..Default::default()
        };
        let binding = CameraBinding::View {
            camera: CameraComponent::default(),
            transform,
        };
        let surface_view = resolve_camera_binding(&binding, std::iter::empty()).unwrap();
        assert_eq!(surface_view.transform.translation, [1.0, 2.0, 3.0]);
    }

    /// An entity binding finds that entity's enabled camera, and nothing for a
    /// missing or disabled one.
    #[test]
    fn an_entity_binding_resolves_through_the_world() {
        let mut world = pill_engine::World::new();
        let wanted_entity = world.reserve_entity();
        let other_entity = world.reserve_entity();
        let missing_entity = world.reserve_entity();
        let enabled_camera = CameraComponent::default();
        let disabled_camera = CameraComponent {
            enabled: false,
            ..Default::default()
        };
        let cameras = || {
            [
                (other_entity, enabled_camera, TransformComponent::default()),
                (wanted_entity, enabled_camera, TransformComponent::default()),
            ]
        };
        assert!(resolve_camera_binding(&CameraBinding::Entity(wanted_entity), cameras()).is_some());
        assert!(
            resolve_camera_binding(&CameraBinding::Entity(missing_entity), cameras()).is_none()
        );
        assert!(resolve_camera_binding(
            &CameraBinding::Entity(wanted_entity),
            [(
                wanted_entity,
                disabled_camera,
                TransformComponent::default()
            )]
        )
        .is_none());
    }

    /// Setting `None` removes a surface's binding.
    #[test]
    fn a_binding_can_be_removed() {
        let mut world = pill_engine::World::new();
        let entity = world.reserve_entity();
        let mut surface_cameras = SurfaceCameras::default();
        surface_cameras.set(SurfaceId(1), Some(CameraBinding::Entity(entity)));
        assert!(surface_cameras.bindings.contains_key(&SurfaceId(1)));
        surface_cameras.set(SurfaceId(1), None);
        assert!(surface_cameras.bindings.is_empty());
    }
}
