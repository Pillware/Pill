//! Light that bounces, looked up in the pixels of a closed room.
//! # Responsibilities: what its probes add and take away, and that they outlive a move

// External crates
use glam::{Quat, Vec3};
use pill_renderer_api::SurfaceId;
use pill_rendering::{CameraComponent, PointLightComponent, TransformComponent};
use pill_rendering_core::default_pipeline::{engine_pipeline, PipelineOptions};
use pill_rendering_core::passes::GlobalIlluminationSettings;

// Current crate
use crate::windowless_tests::{
    add, add_ambient_light, floor_mesh, looking_at, pbr_material, pixel_of, spawn,
    spawn_placed_mesh, Picture, Stage,
};

const WHITE: [f32; 3] = [0.8; 3];
const RED: [f32; 3] = [0.8, 0.02, 0.02];

/// Frames after which the probes' light no longer drifts.
const SETTLED: usize = 320;

const EYE: Vec3 = Vec3::new(0.0, 4.0, 3.5);

fn view() -> TransformComponent {
    looking_at(EYE, Vec3::new(0.0, 3.0, -4.0))
}

/// A cube of eight metres with a red wall to the left, or its floor alone.
fn room(is_closed: bool) -> Option<Stage> {
    let mut stage = Stage::new()?;
    let world = stage.world();
    let plane = add(world, floor_mesh());
    let [white, red] = [WHITE, RED].map(|color| {
        let material = pbr_material(world, color, 1.0, 0.0, [0.0; 3]);
        add(world, material)
    });
    let half = std::f32::consts::FRAC_PI_2;
    let walls = [
        ([0.0, 0.0, 0.0], Quat::IDENTITY, white),
        ([0.0, 8.0, 0.0], Quat::from_rotation_x(2.0 * half), white),
        ([0.0, 4.0, -4.0], Quat::from_rotation_x(half), white),
        ([0.0, 4.0, 4.0], Quat::from_rotation_x(-half), white),
        ([-4.0, 4.0, 0.0], Quat::from_rotation_z(-half), red),
        ([4.0, 4.0, 0.0], Quat::from_rotation_z(half), white),
    ];
    for (translation, rotation, material) in walls.into_iter().take(if is_closed { 6 } else { 1 }) {
        let placed = TransformComponent {
            translation,
            rotation: rotation.to_array(),
            ..Default::default()
        };
        spawn_placed_mesh(world, placed, plane, material);
    }
    Some(stage)
}

/// Draws `frames` frames, giving the thread that builds the tree its time.
fn run(stage: &mut Stage, frames: usize) {
    for _ in 0..frames {
        stage.draw();
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

fn picture(stage: &mut Stage, name: &str, settings: Option<GlobalIlluminationSettings>) -> Picture {
    let options = PipelineOptions {
        global_illumination: settings,
        ..Default::default()
    };
    stage.picture_of(name, engine_pipeline(options));
    run(stage, if settings.is_some() { SETTLED } else { 1 });
    let picture = stage.picture(SurfaceId::PRIMARY);
    picture.save(name);
    picture
}

fn pixel_at(picture: &Picture, eye: TransformComponent, point: Vec3) -> [u8; 4] {
    let at = pixel_of(eye, point);
    picture.pixel(at.x as u32, at.y as u32)
}

#[test]
fn red_wall_colours_the_floor_beside_it() {
    let Some(mut stage) = room(true) else {
        return;
    };
    let world = stage.world();
    spawn(world, view(), CameraComponent::default());
    let lamp = PointLightComponent {
        color: [1.0; 3],
        intensity: 12.0,
        range: 20.0,
        ..Default::default()
    };
    let above = TransformComponent {
        translation: [0.0, 6.0, 0.0],
        ..Default::default()
    };
    spawn(world, above, lamp);
    let direct = picture(&mut stage, "gi_red_direct", None);
    let settings = GlobalIlluminationSettings::default();
    let bounced = picture(&mut stage, "gi_red_bounced", Some(settings));

    let redness = |picture: &Picture, x: f32| {
        let [red, green, ..] = pixel_at(picture, view(), Vec3::new(x, 0.05, -3.0));
        i32::from(red) - i32::from(green)
    };
    assert_eq!((redness(&direct, -3.6), redness(&direct, 3.6)), (0, 0));
    let [beside, across] = [-3.6, 3.6].map(|x| redness(&bounced, x));
    assert!(beside > 15 && 3 * beside > 5 * across, "{beside} {across}");
    let floor = Vec3::new(0.0, 0.0, -2.0);
    let [before, after] = [&direct, &bounced].map(|picture| pixel_at(picture, view(), floor)[1]);
    assert!(after > before + 5, "{after} after {before}");
}

#[test]
fn closed_room_gets_no_light_from_outside() {
    let Some(mut stage) = room(true) else {
        return;
    };
    spawn(stage.world(), view(), CameraComponent::default());
    add_ambient_light(&mut stage, 0.5);
    let everywhere = picture(&mut stage, "gi_closed_without", None);
    let settings = GlobalIlluminationSettings::default();
    let inside = picture(&mut stage, "gi_closed_with", Some(settings));
    let corner = Vec3::new(3.5, 0.0, -3.5);
    for point in [Vec3::new(0.0, 0.0, -2.0), Vec3::new(0.0, 4.0, -4.0), corner] {
        let [before, after] =
            [&everywhere, &inside].map(|picture| pixel_at(picture, view(), point)[1]);
        assert!(before > 100 && after < 8, "{after} of {before} at {point}");
    }
}

#[test]
fn floor_past_the_last_grid_gets_no_light_from_outside() {
    let Some(mut stage) = room(true) else {
        return;
    };
    spawn(stage.world(), view(), CameraComponent::default());
    add_ambient_light(&mut stage, 0.5);
    // The grid ends two metres below the camera, and the floor is four below.
    let settings = GlobalIlluminationSettings {
        grids: 1,
        spacings: [0.25; 4],
        ..Default::default()
    };
    let inside = picture(&mut stage, "gi_past_the_grid", Some(settings));
    let level = pixel_at(&inside, view(), Vec3::new(0.0, 0.0, -2.0))[1];
    assert!(level < 8, "{level}");
}

#[test]
fn open_floor_is_as_bright_as_without_probes() {
    let Some(mut stage) = room(false) else {
        return;
    };
    let eye = looking_at(Vec3::new(0.0, 3.0, 5.0), Vec3::ZERO);
    spawn(stage.world(), eye, CameraComponent::default());
    add_ambient_light(&mut stage, 0.5);
    let without = picture(&mut stage, "gi_open_without", None);
    let settings = GlobalIlluminationSettings::default();
    let with = picture(&mut stage, "gi_open_with", Some(settings));
    let apart = without.farthest_level(&with);
    assert!(apart < 12, "{apart} levels");
}

#[test]
fn probe_view_shows_a_ball_at_each_probe_in_sight() {
    let Some(mut stage) = room(false) else {
        return;
    };
    let eye = looking_at(Vec3::new(0.0, 3.0, 5.0), Vec3::ZERO);
    spawn(stage.world(), eye, CameraComponent::default());
    add_ambient_light(&mut stage, 0.5);
    let settings = GlobalIlluminationSettings::default();
    let without = picture(&mut stage, "gi_probes_hidden", Some(settings));
    let options = PipelineOptions {
        global_illumination: Some(settings),
        probe_view: true,
        ..Default::default()
    };
    stage.picture_of("gi_probes_new", engine_pipeline(options));
    run(&mut stage, SETTLED);
    let late = stage.picture(SurfaceId::PRIMARY);
    late.save("gi_probes_shown");
    // The ball in the cell before the middle, which stands free above the floor.
    let ball = Vec3::new(0.75, 0.75, 0.75);
    let [red, green, ..] = pixel_at(&late, eye, ball);
    assert!(red > 20 && red.abs_diff(green) < 8, "{red} {green}");
    let changed = without.different_pixels(&late);
    assert!(changed > 500, "{changed} pixels");
}

#[test]
fn probes_keep_their_light_while_the_camera_moves() {
    let Some(mut stage) = room(true) else {
        return;
    };
    let world = stage.world();
    let camera = spawn(world, view(), CameraComponent::default());
    let lamp = PointLightComponent {
        color: [1.0; 3],
        intensity: 12.0,
        range: 20.0,
        ..Default::default()
    };
    let above = TransformComponent {
        translation: [0.0, 6.0, 0.0],
        ..Default::default()
    };
    spawn(world, above, lamp);
    let settings = GlobalIlluminationSettings {
        grids: 1,
        ..Default::default()
    };
    let before = picture(&mut stage, "gi_before_move", Some(settings));
    // Two cells up and one aside, seen from the same direction.
    let there = looking_at(EYE + Vec3::new(1.6, 3.0, 0.0), Vec3::new(0.0, 3.0, -4.0));
    let world = stage.world();
    *world.get_component_mut(camera).expect("the camera") = there;
    run(&mut stage, 2);
    let after = stage.picture(SurfaceId::PRIMARY);
    after.save("gi_after_move");
    for point in [
        Vec3::new(-3.0, 0.0, -2.0),
        Vec3::new(0.0, 2.0, -4.0),
        Vec3::new(3.0, 1.0, -4.0),
    ] {
        let [one, other] = [(&before, view()), (&after, there)]
            .map(|(picture, eye)| pixel_at(picture, eye, point));
        let apart = (0..3)
            .map(|channel| one[channel].abs_diff(other[channel]))
            .max();
        assert!(apart < Some(10), "{one:?} {other:?} at {point}");
    }
}
