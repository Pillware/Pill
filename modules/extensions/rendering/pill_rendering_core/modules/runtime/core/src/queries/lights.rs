//! # Responsibilities
//! - Lists the World's point and spot lights. They are few, so each frame reads them again.

// External crates
use glam::{Quat, Vec3};
use pill_engine::common_components::rotation_or_identity;
use pill_engine::{AssetManager, Component, ComponentId, Entity, World};
use pill_renderer_api::pass::WorldQuery;
use pill_rendering::components::{PointLightComponent, SpotLightComponent, TransformComponent};

/// The part of a spot light's cone that is lit: fully up to `inner`, not at all past `outer`.
/// Both are measured from the axis, in radians.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LampCone {
    pub axis: Vec3,
    pub inner: f32,
    pub outer: f32,
}

/// The light of `entity`, with a place and a reach. `light` is its colour times its intensity.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lamp {
    pub entity: Entity,
    pub position: Vec3,
    pub range: f32,
    pub light: Vec3,
    pub cone: Option<LampCone>,
    pub casts_shadows: bool,
}

/// Every lamp of the World that gives any light.
#[derive(Default)]
pub struct LampQuery {
    lamps: Vec<Lamp>,
}

impl WorldQuery for LampQuery {
    type Gpu = ();

    fn sync(&mut self, world: &World, _assets: &AssetManager) {
        self.lamps.clear();
        self.read::<PointLightComponent>(world, |entity, transform, light| {
            lit(Lamp {
                entity,
                position: Vec3::from(transform.translation),
                range: light.range,
                light: Vec3::from(light.color) * light.intensity,
                cone: None,
                casts_shadows: light.casts_shadows,
            })
        });
        self.read::<SpotLightComponent>(world, |entity, transform, light| {
            let rotation = Quat::from_array(rotation_or_identity(transform.rotation));
            let outer = light.outer_angle.clamp(0.5, 89.9);
            let cone = LampCone {
                axis: rotation * Vec3::NEG_Z,
                inner: light.inner_angle.clamp(0.0, outer).to_radians(),
                outer: outer.to_radians(),
            };
            lit(Lamp {
                entity,
                position: Vec3::from(transform.translation),
                range: light.range,
                light: Vec3::from(light.color) * light.intensity,
                cone: Some(cone),
                casts_shadows: light.casts_shadows,
            })
        });
    }
}

impl LampQuery {
    /// The lamps, in no set order.
    pub fn lamps(&self) -> &[Lamp] {
        &self.lamps
    }

    fn read<L: Component>(
        &mut self,
        world: &World,
        lamp_of: impl Fn(Entity, &TransformComponent, &L) -> Option<Lamp>,
    ) {
        let registry = world.component_registry();
        let ids = [
            ComponentId::of::<TransformComponent>(),
            ComponentId::of::<L>(),
        ];
        let [Some(transform_bit), Some(light_bit)] = ids.map(|id| registry.get_bit(&id)) else {
            return;
        };
        for archetype in world.archetypes_iter() {
            if !archetype.has_component_bit(transform_bit)
                || !archetype.has_component_bit(light_bit)
            {
                continue;
            }
            let storages = &archetype.component_storages;
            let transforms = storages.column_of::<TransformComponent>();
            let lights = storages.column_of::<L>();
            let rows = transforms.as_slice().iter().zip(lights.as_slice());
            let rows = archetype.entities.iter().zip(rows);
            let lamps =
                rows.filter_map(|(entity, (transform, light))| lamp_of(*entity, transform, light));
            self.lamps.extend(lamps);
        }
    }
}

/// `None` for a lamp that gives no light.
fn lit(lamp: Lamp) -> Option<Lamp> {
    let is_lit = lamp.range > 0.0 && lamp.light.max_element() > 0.0;
    let is_finite = lamp.position.is_finite() && lamp.range.is_finite() && lamp.light.is_finite();
    (is_lit && is_finite).then_some(lamp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lit_lamps_are_listed_and_dark_ones_are_not() {
        let mut world = World::new();
        pill_rendering::components::register_components(&mut world);
        for intensity in [2.0, 0.0] {
            let light = PointLightComponent {
                color: [1.0, 0.5, 0.0],
                intensity,
                range: 3.0,
                casts_shadows: false,
            };
            let place = TransformComponent {
                translation: [1.0, 2.0, 3.0],
                ..Default::default()
            };
            world
                .create_entity()
                .with(place)
                .with(light)
                .build()
                .unwrap();
        }
        let spot = SpotLightComponent {
            inner_angle: 60.0,
            outer_angle: 45.0,
            casts_shadows: true,
            ..Default::default()
        };
        world
            .create_entity()
            .with(TransformComponent::default())
            .with(spot)
            .build()
            .unwrap();

        let mut query = LampQuery::default();
        for _ in 0..2 {
            query.sync(&world, &AssetManager::new());
        }

        let [point, spot] = query.lamps() else {
            panic!("{:?}", query.lamps());
        };
        assert_eq!(point.position, Vec3::new(1.0, 2.0, 3.0));
        assert_eq!(point.light, Vec3::new(2.0, 1.0, 0.0));
        assert_eq!(point.cone, None);
        assert!(!point.casts_shadows && spot.casts_shadows);
        assert_ne!(point.entity, spot.entity);
        let cone = spot.cone.expect("a cone");
        assert_eq!(cone.axis, Vec3::NEG_Z);
        assert_eq!(
            (cone.inner, cone.outer),
            (45_f32.to_radians(), 45_f32.to_radians())
        );
    }
}
