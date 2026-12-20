//! # Responsibilities
//! - Lists the balls for the passes that draw them, the one nearest to the camera first.

// External crates
use pill_core::math::Vector3f;
use pill_engine::{AssetManager, ComponentId, World};
use pill_renderer_api::pass::WorldQuery;
use pill_rendering::{CameraComponent, TransformComponent};

// Current crate
use crate::PhysicsState;

/// One ball as a sphere in world space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ball {
    pub center: Vector3f,
    pub radius: f32,
}

/// The balls of the World. They move every frame, so each frame reads them again.
#[derive(Default)]
pub struct NearestBalls(Vec<Ball>);

impl NearestBalls {
    /// The balls, the nearest one first.
    pub fn balls(&self) -> &[Ball] {
        &self.0
    }
}

impl WorldQuery for NearestBalls {
    type Gpu = ();

    fn sync(&mut self, world: &World, _assets: &AssetManager) {
        self.0.clear();
        let mut camera = Vector3f::ZERO;
        let [place, physics, viewer] = [
            ComponentId::of::<TransformComponent>(),
            ComponentId::of::<PhysicsState>(),
            ComponentId::of::<CameraComponent>(),
        ];
        for table in world.archetypes_iter() {
            let columns = &table.component_storages;
            let Some(places) = columns.get(place) else {
                continue;
            };
            let places = places.as_slice::<TransformComponent>();
            if columns.contains(physics) {
                self.0.extend(places.iter().map(|place| Ball {
                    center: Vector3f::from_array(place.translation),
                    radius: place.scale[0],
                }));
            } else if let Some(place) = places.first().filter(|_| columns.contains(viewer)) {
                camera = Vector3f::from_array(place.translation);
            }
        }
        let distance = |ball: &Ball| ball.center.distance_squared(camera);
        self.0.sort_by(|a, b| distance(a).total_cmp(&distance(b)));
    }

    fn drawables(&self) -> usize {
        self.0.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn balls_are_listed_nearest_to_the_camera_first() {
        let mut world = World::new();
        world.register_component::<TransformComponent>();
        world.register_component::<CameraComponent>();
        crate::__pill_register_PhysicsState(&mut world);
        let place = |z: f32| TransformComponent {
            translation: [0.0, 0.0, z],
            ..Default::default()
        };
        let physics = crate::physics::ball_spawn_state(0);
        for z in [-4.0, 2.0, -1.0] {
            let ball = world.create_entity().with(physics).with(place(z));
            ball.build().expect("a ball");
        }
        let camera = world.create_entity().with(CameraComponent::default());
        camera.with(place(9.0)).build().expect("a camera");
        let mut query = NearestBalls::default();

        query.sync(&world, &AssetManager::new());

        let depths: Vec<f32> = query.balls().iter().map(|ball| ball.center.z).collect();
        assert_eq!(depths, [2.0, -1.0, -4.0]);
    }
}
