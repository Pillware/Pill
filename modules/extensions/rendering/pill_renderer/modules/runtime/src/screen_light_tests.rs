//! Light worked out from what the camera sees, looked up in the pixels of a small scene.
//! # Responsibilities: ambient occlusion and reflections of simple rooms, with and without

// External crates
use glam::{Quat, Vec3};
use pill_renderer_api::gpu::TextureFormat;
use pill_renderer_api::pipeline::Pipeline;
use pill_rendering::{CameraComponent, DirectionalLightComponent, TransformComponent};
use pill_rendering_core::passes::*;
use pill_rendering_core::queries::SceneQuery;

// Current crate
use crate::windowless_tests::{
    add, add_ambient_light, build_scene, floor_mesh, looking_from, pbr_material, pixel_of, spawn,
    spawn_placed_mesh, Picture, Stage,
};

const EYE: Vec3 = Vec3::new(0.0, 3.0, 5.0);

/// The meshes alone, with ambient occlusion where there are settings for it.
fn room_pipeline(occlusion: Option<AmbientOcclusionSettings>) -> Pipeline {
    let mut pipeline = Pipeline::new("room");
    let scene = pipeline.query(SceneQuery::default());
    let (color, depth) = (pipeline.surface(), pipeline.depth());
    let occlusion = occlusion.map(|settings| {
        pipeline.pass(SurfacePass {
            inputs: SurfaceInputs { scene },
            outputs: SurfaceOutputs {
                depth,
                material: None,
            },
        });
        let outputs = AmbientOcclusionOutputs::add(&mut pipeline);
        pipeline.pass(AmbientOcclusionPass {
            inputs: AmbientOcclusionInputs { depth },
            outputs,
            settings,
        });
        outputs
    });
    pipeline.pass(OpaquePass {
        inputs: OpaqueInputs {
            occlusion,
            ..OpaqueInputs::new(scene)
        },
        outputs: OpaqueOutputs { color, depth },
    });
    pipeline
}

/// A floor, and a wall across it that the camera looks at when `has_wall`.
fn room(camera: CameraComponent, has_wall: bool) -> Option<Stage> {
    let mut stage = Stage::new()?;
    let world = stage.world();
    let floor = add(world, floor_mesh());
    let grey = pbr_material(world, [0.8; 3], 1.0, 0.0, [0.0; 3]);
    let grey = add(world, grey);
    let upright = Quat::from_rotation_x(std::f32::consts::FRAC_PI_2).to_array();
    for rotation in [None, has_wall.then_some(upright)] {
        let placed = TransformComponent {
            rotation: rotation.unwrap_or(Quat::IDENTITY.to_array()),
            ..Default::default()
        };
        spawn_placed_mesh(world, placed, floor, grey);
    }
    spawn(world, looking_from(EYE), camera);
    Some(stage)
}

fn red_at(picture: &Picture, point: Vec3) -> u8 {
    let at = pixel_of(looking_from(EYE), point);
    picture.pixel(at.x as u32, at.y as u32)[0]
}

#[test]
fn corner_of_a_room_gets_less_ambient_light_than_its_open_floor() {
    let Some(mut stage) = room(CameraComponent::default(), true) else {
        return;
    };
    add_ambient_light(&mut stage, 0.5);
    let open = stage.picture_of("corner_open", room_pipeline(None));
    let settings = AmbientOcclusionSettings::default();
    let closed = stage.picture_of("corner_occluded", room_pipeline(Some(settings)));

    for x in [-1.0, 0.0, 1.0] {
        let floor = [0.05, 2.0].map(|z| Vec3::new(x, 0.0, z));
        let wall = [0.05, 1.5].map(|y| Vec3::new(x, y, 0.0));
        for [corner, far] in [floor, wall] {
            let [before, after] = [&open, &closed].map(|picture| red_at(picture, corner));
            assert!(after + 8 < before, "{after} of {before} at {corner}");
            let [before, after] = [&open, &closed].map(|picture| red_at(picture, far));
            assert!(after + 4 >= before, "{after} of {before} at {far}");
        }
    }
}

#[test]
fn flat_floor_stays_as_bright_as_without_occlusion() {
    for orthographic in [false, true] {
        let camera = CameraComponent {
            orthographic,
            ..Default::default()
        };
        let Some(mut stage) = room(camera, false) else {
            return;
        };
        add_ambient_light(&mut stage, 0.5);
        let open = stage.picture_of("flat_open", room_pipeline(None));
        let settings = AmbientOcclusionSettings::default();
        let closed = stage.picture_of("flat_occluded", room_pipeline(Some(settings)));
        // Against the sky a half-size pixel holds too little of the floor to be exact.
        let changed = open.pixels_apart(&closed, 4);
        assert!(
            changed < 500,
            "{changed} pixels, orthographic: {orthographic}"
        );
    }
}

#[test]
fn occlusion_leaves_light_straight_from_the_sun() {
    let Some(mut stage) = room(CameraComponent::default(), true) else {
        return;
    };
    let sun = DirectionalLightComponent {
        color: [1.0; 3],
        intensity: 2.0,
        casts_shadows: false,
    };
    spawn(stage.world(), looking_from(Vec3::new(1.0, 2.0, 2.0)), sun);
    let without = stage.picture_of("sun_without", room_pipeline(None));
    let settings = AmbientOcclusionSettings::default();
    let with = stage.picture_of("sun_with", room_pipeline(Some(settings)));
    assert!(red_at(&without, Vec3::Z) > 50);
    assert_eq!(without.different_pixels(&with), 0);
}

#[test]
fn occlusion_of_intensity_0_changes_no_pixel() {
    let Some(mut stage) = Stage::new() else {
        return;
    };
    build_scene(stage.world());
    let without = stage.picture_of("intensity_without", room_pipeline(None));
    let settings = AmbientOcclusionSettings {
        intensity: 0.0,
        ..Default::default()
    };
    let with = stage.picture_of("intensity_0", room_pipeline(Some(settings)));
    assert_eq!(without.different_pixels(&with), 0);
}

/// The whole test scene's meshes and sky, with what they mirror added by a pass of its own when
/// there are settings for it.
fn mirrored_pipeline(reflections: Option<ReflectionsSettings>) -> Pipeline {
    let mut pipeline = Pipeline::new("mirrored");
    let scene = pipeline.query(SceneQuery::default());
    let (surface, depth) = (pipeline.surface(), pipeline.depth());
    let lit = pipeline.target("lit", TextureFormat::Rgba16Float);
    let material = reflections.map(|_| SurfaceMaterial::add(&mut pipeline));
    if material.is_some() {
        pipeline.pass(SurfacePass {
            inputs: SurfaceInputs { scene },
            outputs: SurfaceOutputs { depth, material },
        });
    }
    let color = if material.is_some() { lit } else { surface };
    pipeline.pass(OpaquePass {
        inputs: OpaqueInputs {
            reflections_follow: material.is_some(),
            ..OpaqueInputs::new(scene)
        },
        outputs: OpaqueOutputs { color, depth },
    });
    pipeline.pass(SkyPass {
        inputs: SkyInputs { depth },
        outputs: SkyOutputs { color },
    });
    if let (Some(settings), Some(material)) = (reflections, material) {
        pipeline.pass(ReflectionsPass {
            inputs: ReflectionsInputs {
                color,
                depth,
                material,
            },
            outputs: ReflectionsOutputs { color: surface },
            settings,
        });
    }
    pipeline
}

/// No surface is smooth enough to mirror the picture, so only the sky is left.
fn sky_alone() -> ReflectionsSettings {
    ReflectionsSettings {
        roughness_fade: [-2.0, -1.0],
        ..Default::default()
    }
}

#[test]
fn sky_mirrored_in_a_pass_of_its_own_looks_as_the_shader_draws_it() {
    let Some(mut stage) = Stage::new() else {
        return;
    };
    build_scene(stage.world());
    let shaded = stage.picture_of("mirror_shaded", mirrored_pipeline(None));
    let added = stage.picture_of("mirror_added", mirrored_pipeline(Some(sky_alone())));
    let changed = shaded.pixels_apart(&added, 2);
    assert!(changed < 30, "{changed} pixels");
}

/// A floor of this roughness with a wall that glows red across it.
fn mirror_room(roughness: f32) -> Option<Stage> {
    let mut stage = Stage::new()?;
    let world = stage.world();
    let plane = add(world, floor_mesh());
    let mirror = pbr_material(world, [0.9; 3], roughness, 1.0, [0.0; 3]);
    let glowing = pbr_material(world, [0.0; 3], 1.0, 0.0, [0.6, 0.0, 0.0]);
    let mut spawn_plane = |place: [f32; 3], rotation: Quat, scale, material| {
        let material = add(world, material);
        let placed = TransformComponent {
            translation: place,
            rotation: rotation.to_array(),
            scale: [scale; 3],
        };
        spawn_placed_mesh(world, placed, plane, material);
    };
    spawn_plane([0.0; 3], Quat::IDENTITY, 1.0, mirror);
    // One by one, half a metre above the floor.
    let upright = Quat::from_rotation_x(std::f32::consts::FRAC_PI_2);
    spawn_plane([0.0, 1.0, 0.0], upright, 0.125, glowing);
    spawn(world, looking_from(EYE), CameraComponent::default());
    Some(stage)
}

/// Where the floor mirrors a point of the world toward [`EYE`].
fn mirrored_at(point: Vec3) -> Vec3 {
    let below = point * Vec3::new(1.0, -1.0, 1.0);
    EYE + (below - EYE) * (EYE.y / (EYE.y - below.y))
}

#[test]
fn smooth_floor_mirrors_a_wall_at_the_mirrored_place() {
    let Some(mut stage) = mirror_room(0.0) else {
        return;
    };
    let settings = ReflectionsSettings::default();
    let picture = stage.picture_of("mirror_smooth", mirrored_pipeline(Some(settings)));
    for (x, y) in [(0.0, 1.0), (-0.4, 0.6), (0.4, 0.6), (-0.4, 1.4), (0.4, 1.4)] {
        let place = mirrored_at(Vec3::new(x, y, 0.0));
        assert!(red_at(&picture, place) > 150, "{x} {y}");
    }
    // Below the wall its assumed thickness adds a little.
    for (x, y) in [(0.6, 1.0), (-0.6, 1.0), (0.0, 1.6), (0.0, 0.1)] {
        let place = mirrored_at(Vec3::new(x, y, 0.0));
        assert!(red_at(&picture, place) < 20, "{x} {y}");
    }
}

#[test]
fn rough_floor_mirrors_no_wall() {
    let Some(mut stage) = mirror_room(0.6) else {
        return;
    };
    let alone = stage.picture_of("mirror_alone", mirrored_pipeline(Some(sky_alone())));
    let settings = ReflectionsSettings::default();
    let picture = stage.picture_of("mirror_rough", mirrored_pipeline(Some(settings)));
    assert_eq!(alone.different_pixels(&picture), 0);
}

#[test]
fn reflections_alone_hold_nothing_of_the_picture() {
    let Some(mut stage) = Stage::new() else {
        return;
    };
    build_scene(stage.world());
    let [with, alone] = [false, true].map(|is_alone| {
        let settings = ReflectionsSettings {
            is_alone,
            ..Default::default()
        };
        stage.picture_of("view_reflections", mirrored_pipeline(Some(settings)))
    });
    let mut darker = 0;
    for (x, y) in (0..200).flat_map(|y| (0..320).map(move |x| (x, y))) {
        let [all, part] = [with.pixel(x, y), alone.pixel(x, y)];
        assert!(
            (0..3).all(|channel| part[channel] <= all[channel]),
            "{x} {y}"
        );
        darker += usize::from(part != all);
    }
    assert!(darker > 10_000, "{darker} pixels");
    assert!((0..320).any(|x| alone.pixel(x, 100)[..3] != [0; 3]));
}
