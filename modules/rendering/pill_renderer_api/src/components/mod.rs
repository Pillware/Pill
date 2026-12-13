//! The camera component and the viewport rectangle that belong to the renderer
//! contract.
//!
//! # Responsibilities
//!
//! - Declare [`CameraComponent`], the camera that
//!   [`crate::frame::RenderFrame`] carries for each surface it draws.
//! - Declare [`RenderViewport`], the rectangle of a target that a renderer draws
//!   into.
//! - Register the contract's components through
//!   [`register_contract_components`], field layouts included.
//!
//! # Design
//!
//! Only what every renderer must understand lives here. A renderer's own
//! components, such as the master renderer's mesh renderer and directional
//! light, live in that renderer's data crate. That crate calls
//! [`register_contract_components`] first and registers its own components
//! after.
//!
//! **The camera pins its shared name.** Without the pin, the `PillComponent`
//! derive builds the name from the crate that compiles the type plus the type's
//! own name, and here that gives `pill_renderer_api::CameraComponent`. The
//! renderers and the stored scenes know the camera as
//! `pill_rendering::CameraComponent`, so that derived name is a *different*
//! component. The world would stop finding the values it already holds for this
//! camera.

mod camera;
mod viewport;

// External crates
use pill_engine::World;

// Current crate
pub use camera::CameraComponent;
pub use viewport::RenderViewport;

// =============================================================================
// Free Functions
// =============================================================================

/// Registers the contract's components with the world and records their field
/// layouts. The components are the engine's transform and the camera.
///
/// A renderer's data crate calls this before it registers its own components,
/// so the transform and the camera are in the world first.
pub fn register_contract_components(world: &mut World) {
    pill_engine::common_components::register_transform_component(world);
    camera::register(world);
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use pill_engine::common_components::TransformComponent;
    use pill_engine::{Component, ComponentId};

    /// Registering the contract's components records their field layouts, and
    /// the camera reports the shared names it is pinned to, current and former.
    #[test]
    fn the_contract_components_register_with_their_layouts() {
        let mut world = World::new();
        register_contract_components(&mut world);

        let field_count_of_component = |component_id| {
            world
                .component_field_layout(component_id)
                .map(<[_]>::len)
                .unwrap_or(0)
        };
        assert_eq!(
            field_count_of_component(ComponentId::of::<TransformComponent>()),
            3
        );
        // Seven fields: enabled, priority, the vertical field of view, the near
        // and far planes, whether the view is orthographic, and the orthographic
        // height.
        assert_eq!(
            field_count_of_component(ComponentId::of::<CameraComponent>()),
            7
        );
        assert_eq!(
            CameraComponent::shared_name(),
            Some("pill_rendering::CameraComponent")
        );
        assert_eq!(
            CameraComponent::former_shared_names(),
            ["pill_master_renderer::CameraComponent"]
        );
    }
}
