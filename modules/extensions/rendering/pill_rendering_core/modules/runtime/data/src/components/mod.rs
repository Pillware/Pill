//! The components a game places in the world for the master renderer.
//!
//! # Responsibilities
//!
//! - Re-export the scene types every renderer shares - the camera component and
//!   the viewport rectangle from the renderer contract, the transform component
//!   from the engine - so a game imports them all from here.
//! - Register the components with the world through [`register_components`],
//!   field layouts included, for the C# mirror codegen and the editor.
//!
//! # Design
//!
//! The component structs are `#[repr(C)]`, which fixes their byte layout for
//! the C# mirror. They derive `Serialize` and `Deserialize` because the reload
//! migration reads a stored component through them and writes it back under the
//! new type. Projects set them and the C# mirror binds their fields: they are
//! the renderer's public scene contract.
//!
//! **Every component pins its shared name.** Without the pin the
//! `PillComponent` derive builds the name from the crate that compiles the type
//! plus the type's own name. A move to another crate, or a rename of the type,
//! would then register it as a *different* component, and the next reload would
//! stop finding the columns a live world already holds for it. A scene stores
//! its components under these strings and the C# mirror spells the same name, so
//! keep them verbatim instead of deriving a new one.

mod ambient_light;
mod animation;
mod directional_light;
mod fog;
mod mesh_renderer;
mod point_light;
mod post_processing_component;
mod sky_component;
mod spot_light;
mod wetness;

// External crates
pub use pill_engine::common_components::TransformComponent;
use pill_engine::World;
pub use pill_renderer_api::components::{CameraComponent, RenderViewport};

// Current crate
pub use ambient_light::AmbientLightComponent;
pub use animation::AnimationComponent;
pub use directional_light::DirectionalLightComponent;
pub use fog::{FogColor, FogColorSource, FogComponent};
pub use mesh_renderer::{MeshRendererComponent, MeshRendererComponentBuilder};
pub use point_light::PointLightComponent;
pub use post_processing_component::PostProcessingComponent;
pub use sky_component::{sky_material, SkyComponent, EQUIRECT_SHADER_PATH, SKY_SLOT};
pub use spot_light::SpotLightComponent;
pub use wetness::WetnessComponent;

// =============================================================================
// Free Functions
// =============================================================================

/// Registers the renderer's scene components with the world, with their field layouts, which the
/// C# mirror and the editor need to see a field.
pub fn register_components(world: &mut World) {
    pill_renderer_api::components::register_contract_components(world);
    mesh_renderer::register(world);
    animation::register(world);
    directional_light::register(world);
    ambient_light::register(world);
    point_light::register(world);
    spot_light::register(world);
    sky_component::register(world);
    post_processing_component::register(world);
    fog::register(world);
    wetness::register(world);
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use pill_engine::{Component, ComponentId};

    /// Adding the components to a world records their field layouts, which the
    /// C# mirror codegen and the editor read. Without a layout a component is
    /// just bytes to both, so this test checks that registration records one.
    #[test]
    fn registering_the_components_records_their_field_layouts() {
        let mut world = World::new();
        register_components(&mut world);

        let named_component_ids = [
            (
                "TransformComponent",
                ComponentId::of::<TransformComponent>(),
            ),
            ("CameraComponent", ComponentId::of::<CameraComponent>()),
            (
                "MeshRendererComponent",
                ComponentId::of::<MeshRendererComponent>(),
            ),
            (
                "DirectionalLightComponent",
                ComponentId::of::<DirectionalLightComponent>(),
            ),
            (
                "AmbientLightComponent",
                ComponentId::of::<AmbientLightComponent>(),
            ),
            (
                "PointLightComponent",
                ComponentId::of::<PointLightComponent>(),
            ),
            (
                "SpotLightComponent",
                ComponentId::of::<SpotLightComponent>(),
            ),
            ("FogComponent", ComponentId::of::<FogComponent>()),
            (
                "PostProcessingComponent",
                ComponentId::of::<PostProcessingComponent>(),
            ),
        ];
        for (name, component_id) in named_component_ids {
            let fields = world
                .component_field_layout(component_id)
                .unwrap_or_else(|| panic!("{name} has no field layout after registration"));
            assert!(!fields.is_empty(), "{name} has an empty field layout");
        }

        // One row per declared field, in the order the struct declares them.
        // The C# mirror is generated from these rows, so an empty layout would
        // leave it with nothing to bind by name.
        let count_component_fields = |component_id| {
            world
                .component_field_layout(component_id)
                .map(<[_]>::len)
                .unwrap_or(0)
        };
        assert_eq!(
            count_component_fields(ComponentId::of::<TransformComponent>()),
            3
        );
        // Seven fields: the five camera fields plus `orthographic` and
        // `orthographic_height`. The declaration and the registration agree,
        // which the hash test below proves.
        assert_eq!(
            count_component_fields(ComponentId::of::<CameraComponent>()),
            7
        );
        assert_eq!(
            count_component_fields(ComponentId::of::<MeshRendererComponent>()),
            3
        );
        assert_eq!(
            count_component_fields(ComponentId::of::<DirectionalLightComponent>()),
            3
        );
        assert_eq!(
            count_component_fields(ComponentId::of::<AmbientLightComponent>()),
            2
        );
        assert_eq!(
            count_component_fields(ComponentId::of::<PointLightComponent>()),
            4
        );
        assert_eq!(
            count_component_fields(ComponentId::of::<SpotLightComponent>()),
            6
        );
        assert_eq!(count_component_fields(ComponentId::of::<FogComponent>()), 3);
    }

    /// Each type declares the same schema hash its registration records. If the
    /// two disagreed, every query that reads the component would be refused,
    /// because the reader would use the wrong field offsets.
    #[test]
    fn declared_layouts_match_the_registered_ones() {
        let mut world = World::new();
        register_components(&mut world);
        // The registry hashes its registered descriptors with the same
        // function, so the two values are comparable.
        let registered_schema_hash_of_component = |component_id: ComponentId| {
            world
                .component_field_layout(component_id)
                .filter(|fields| !fields.is_empty())
                .map(pill_engine::component::component_schema_hash)
        };

        assert_eq!(
            TransformComponent::declared_schema_hash(),
            registered_schema_hash_of_component(ComponentId::of::<TransformComponent>())
        );
        assert_eq!(
            CameraComponent::declared_schema_hash(),
            registered_schema_hash_of_component(ComponentId::of::<CameraComponent>())
        );
        assert_eq!(
            MeshRendererComponent::declared_schema_hash(),
            registered_schema_hash_of_component(ComponentId::of::<MeshRendererComponent>())
        );
        assert_eq!(
            DirectionalLightComponent::declared_schema_hash(),
            registered_schema_hash_of_component(ComponentId::of::<DirectionalLightComponent>())
        );
        assert_eq!(
            AmbientLightComponent::declared_schema_hash(),
            registered_schema_hash_of_component(ComponentId::of::<AmbientLightComponent>())
        );
        assert_eq!(
            PointLightComponent::declared_schema_hash(),
            registered_schema_hash_of_component(ComponentId::of::<PointLightComponent>())
        );
        assert_eq!(
            SpotLightComponent::declared_schema_hash(),
            registered_schema_hash_of_component(ComponentId::of::<SpotLightComponent>())
        );
        assert_eq!(
            FogComponent::declared_schema_hash(),
            registered_schema_hash_of_component(ComponentId::of::<FogComponent>())
        );
        assert!(TransformComponent::declared_schema_hash().is_some());
    }

    /// The pinned shared names are an identity contract. They let the host, a
    /// loaded module and a world that outlived the generation which registered
    /// the component all find the same one. A name derived from the type's new
    /// home would make the world silently lose track of the values it already
    /// holds, so the test asserts the exact strings.
    #[test]
    fn the_components_keep_the_shared_names_they_were_pinned_to() {
        assert_eq!(
            TransformComponent::shared_name(),
            Some("pill_engine::TransformComponent")
        );
        assert_eq!(
            CameraComponent::shared_name(),
            Some("pill_rendering::CameraComponent")
        );
        assert_eq!(
            MeshRendererComponent::shared_name(),
            Some("pill_rendering::MeshRendererComponent")
        );
        assert_eq!(
            DirectionalLightComponent::shared_name(),
            Some("pill_rendering::DirectionalLightComponent")
        );
        assert_eq!(
            AmbientLightComponent::shared_name(),
            Some("pill_rendering::AmbientLightComponent")
        );
        assert_eq!(
            PointLightComponent::shared_name(),
            Some("pill_rendering::PointLightComponent")
        );
        assert_eq!(
            SpotLightComponent::shared_name(),
            Some("pill_rendering::SpotLightComponent")
        );
        assert_eq!(
            SkyComponent::shared_name(),
            Some("pill_rendering::SkyComponent")
        );
        assert_eq!(
            PostProcessingComponent::shared_name(),
            Some("pill_rendering::PostProcessingComponent")
        );
        assert_eq!(
            FogComponent::shared_name(),
            Some("pill_rendering::FogComponent")
        );
    }

    /// Each component also declares the name it was stored under before the
    /// rename. That is what lets an older scene still load, because a scene names
    /// its components by these strings.
    #[test]
    fn the_components_declare_the_names_they_were_stored_under() {
        assert_eq!(
            TransformComponent::former_shared_names(),
            ["pill_master_renderer::TransformComponent"]
        );
        assert_eq!(
            CameraComponent::former_shared_names(),
            ["pill_master_renderer::CameraComponent"]
        );
        assert_eq!(
            MeshRendererComponent::former_shared_names(),
            ["pill_master_renderer::MeshRendererComponent"]
        );
        assert_eq!(
            DirectionalLightComponent::former_shared_names(),
            ["pill_master_renderer::DirectionalLightComponent"]
        );
        assert_eq!(
            AmbientLightComponent::former_shared_names(),
            ["pill_master_renderer::AmbientLightComponent"]
        );
        assert_eq!(
            SkyComponent::former_shared_names(),
            [
                "pill_master_renderer::SkyComponent",
                "pill_rendering::SkyboxComponent",
                "pill_master_renderer::SkyboxComponent",
            ],
            "a scene saved under either old name still loads"
        );
        // Fog is new under this name: no stored scene names it anything else.
        assert!(FogComponent::former_shared_names().is_empty());
        // So are the point light, the spot light and the post-processing component.
        assert!(PointLightComponent::former_shared_names().is_empty());
        assert!(SpotLightComponent::former_shared_names().is_empty());
        assert!(PostProcessingComponent::former_shared_names().is_empty());
    }
}
