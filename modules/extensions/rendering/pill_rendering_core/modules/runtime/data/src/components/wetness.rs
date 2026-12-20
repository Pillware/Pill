//! # Responsibilities
//! - Says how wet the rain has made a scene.

// External crates
use pill_engine::{component, World};

/// How wet a scene is: at 0 it is dry, and at 1 water darkens every rough surface and lies on it as
/// a film that mirrors. The lit shaders read it, and the software renderer ignores it.
#[component(shared = "pill_rendering::WetnessComponent", persistable)]
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct WetnessComponent {
    pub amount: f32,
}

/// The derive's registration is private to this module.
pub(crate) fn register(world: &mut World) {
    __pill_register_WetnessComponent(world);
}
