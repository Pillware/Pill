//! Animated meshes, compared with ones the CPU posed.
//! # Responsibilities: draw a mesh bent by its joints, and play its clip

// Standard library
use std::sync::Arc;

// External crates
use glam::{Mat4, Quat, Vec3};
use pill_engine::{AssetManager, Engine, Entity, Handle};
use pill_renderer_api::{RenderFrame, SurfaceId};
use pill_rendering::components::{AnimationComponent, MeshRendererComponent};
use pill_rendering::{
    AnimationClip, ClipChannel, ClipInterpolation, ClipProperty, Joints, Mesh, MeshSkin, NodePlace,
    Skeleton, SkeletonNode, TransformComponent,
};
use pill_rendering_core::default_pipeline::default_pipeline;

// Current crate
use crate::windowless_tests::{
    add, assets, build_scene, looking_from, pbr_material, spawn, spawn_placed_mesh, sphere_mesh,
    Picture, Stage,
};

const REST: NodePlace = NodePlace {
    translation: Vec3::ZERO,
    rotation: Quat::IDENTITY,
    scale: Vec3::ONE,
};

/// A sphere whose upper half leans over and grows wide in a clip of `duration` seconds.
fn bending_sphere(flat_normals: bool, duration: f32) -> Mesh {
    let mut mesh = sphere_mesh();
    if flat_normals {
        let corners = mesh.indices.iter();
        let vertices: Vec<_> = corners
            .map(|&index| mesh.vertices[index as usize])
            .collect();
        let indices = (0..vertices.len() as u32).collect();
        mesh = Mesh::from_data("test.facets", vertices, indices);
    }
    let channel = |property, start: &[f32], end: &[f32]| ClipChannel {
        node: 1,
        property,
        interpolation: ClipInterpolation::Linear,
        times: vec![0.0, duration],
        values: [start, end].concat(),
    };
    let leaned = Quat::from_rotation_z(-1.2).to_array();
    let clip = AnimationClip {
        name: "lean".to_owned(),
        channels: vec![
            channel(ClipProperty::Rotation, &Quat::IDENTITY.to_array(), &leaned),
            channel(ClipProperty::Scale, &[1.0; 3], &[1.0, 2.0, 1.5]),
        ],
        duration,
    };
    let nodes = [None, Some(0)].map(|parent| SkeletonNode { parent, rest: REST });
    let joints = Joints {
        nodes: vec![0, 1],
        inverse_bind: vec![Mat4::IDENTITY; 2],
    };
    let skeleton = Skeleton::new(nodes.to_vec(), vec![joints], vec![clip]);
    let weights = mesh.vertices.iter().map(|vertex| {
        let upper = (vertex.position[1] + 0.5).clamp(0.0, 1.0);
        ([0, 1, 0, 0], [1.0 - upper, upper, 0.0, 0.0])
    });
    let weights = weights.unzip();
    let skin = MeshSkin::new(Arc::new(skeleton), 0, weights, flat_normals, &mesh.vertices);
    mesh.skin = Some(Arc::new(skin));
    mesh
}

/// The test scene with `mesh` in front of it.
fn stage_with(mesh: Mesh) -> Option<(Stage, Entity, Handle<Mesh>)> {
    let mut stage = Stage::new()?;
    let world = stage.world();
    build_scene(world);
    let material = pbr_material(world, [0.8, 0.3, 0.1], 0.4, 0.0, [0.0; 3]);
    let material = add(world, material);
    let mesh = add(world, mesh);
    let place = TransformComponent {
        translation: [0.0, 0.8, 2.0],
        ..Default::default()
    };
    let entity = spawn_placed_mesh(world, place, mesh, material);
    Some((stage, entity, mesh))
}

fn animate(stage: &mut Stage, entity: Entity, animation: AnimationComponent) {
    let world = stage.world();
    world.add_component(entity, animation).expect("registered");
}

/// What the engine draws of `mesh` in front of the test scene.
fn picture(mesh: Mesh, animation: Option<AnimationComponent>) -> Option<Picture> {
    let (mut stage, entity, _) = stage_with(mesh)?;
    if let Some(animation) = animation {
        animate(&mut stage, entity, animation);
    }
    Some(stage.picture_of("animated", default_pipeline()))
}

/// The animation of a mesh that stands still, bent.
fn bent() -> AnimationComponent {
    AnimationComponent {
        time: 1.5,
        speed: 0.0,
        ..Default::default()
    }
}

#[test]
fn mesh_without_its_animation_stands_at_rest_again() {
    let Some((mut stage, entity, _)) = stage_with(bending_sphere(false, 2.0)) else {
        return;
    };
    let at_rest = stage.picture_of("animation_before", default_pipeline());
    animate(&mut stage, entity, bent());
    let moved = stage.settled_picture(SurfaceId::PRIMARY);
    assert!(moved.different_pixels(&at_rest) > 1000);
    let world = stage.world();
    world
        .remove_component::<AnimationComponent>(entity)
        .expect("it was animated");
    let after = stage.settled_picture(SurfaceId::PRIMARY);
    assert_eq!(after.pixels_apart(&at_rest, 2), 0);
}

#[test]
fn mesh_that_is_drawn_already_can_be_given_a_skin() {
    let moving = bending_sphere(false, 2.0);
    let mut plain = moving.clone();
    plain.skin = None;
    let Some((mut stage, entity, mesh)) = stage_with(plain) else {
        return;
    };
    let at_rest = stage.picture_of("skin_before", default_pipeline());
    let held = assets(stage.world()).get_mut(mesh).expect("a mesh");
    held.skin = moving.skin;
    animate(&mut stage, entity, bent());
    let moved = stage.settled_picture(SurfaceId::PRIMARY);
    assert!(moved.different_pixels(&at_rest) > 1000);
}

#[test]
fn gpu_pose_draws_what_the_cpu_pose_does() {
    for flat_normals in [false, true] {
        let moving = bending_sphere(flat_normals, 2.0);
        let animation = bent();
        let skin = moving.skin.clone().expect("a skin");
        let posed = skin.posed(&moving.vertices, &skin.pose(0, animation.time));
        let posed = Mesh::from_data("test.posed", posed, moving.indices.to_vec());
        let at_rest = Mesh::from_data(
            "test.rest",
            moving.vertices.to_vec(),
            moving.indices.to_vec(),
        );
        let Some(drawn) = picture(moving, Some(animation)) else {
            return;
        };
        let expected = picture(posed, None).expect("a device");
        let at_rest = picture(at_rest, None).expect("a device");
        assert!(drawn.different_pixels(&at_rest) > 1000);
        let apart = drawn.pixels_apart(&expected, 2);
        assert!(apart <= 4, "flat {flat_normals}: {apart} pixels");
    }
}

#[test]
fn clip_plays_to_its_end_and_a_stopped_one_is_not_written() {
    let mut engine = Engine::new();
    engine.world_mut().insert_resource(RenderFrame::default());
    engine.world_mut().insert_resource(AssetManager::new());
    pill_rendering::components::register_components(engine.world_mut());
    pill_engine::component_registry::run_artifact_registration(&mut engine, crate::register);
    let world = engine.world_mut();
    let mesh = add(world, bending_sphere(false, 1e-6));
    let mut play = |speed: f32| -> Entity {
        let renderer = MeshRendererComponent {
            mesh,
            ..Default::default()
        };
        let entity = spawn(world, looking_from(Vec3::ZERO), renderer);
        let animation = AnimationComponent {
            speed,
            looping: false,
            ..Default::default()
        };
        world.add_component(entity, animation).expect("registered");
        entity
    };
    let (playing, stopped) = (play(1.0), play(0.0));
    for _ in 0..3 {
        std::thread::sleep(std::time::Duration::from_millis(1));
        engine.process_frame().expect("the frame runs");
    }
    let time_of = |entity| {
        let animation = engine.world().get_component::<AnimationComponent>(entity);
        animation.expect("still there").time
    };
    assert_eq!((time_of(playing), time_of(stopped)), (1e-6, 0.0));
}
