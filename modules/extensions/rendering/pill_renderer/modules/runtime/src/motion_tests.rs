//! Motion vectors and the blurs that read the depth buffer, over a small scene.
//! # Responsibilities: move one thing at a time and compare with where the camera sees it go

// External crates
use glam::{Vec2, Vec3};
use pill_engine::Entity;
use pill_renderer_api::error::Result;
use pill_renderer_api::gpu::{
    engine_shader, BindGroupId, PipelineId, SamplerDescriptor, ShaderFile, TextureFormat,
};
use pill_renderer_api::pass::{FrameContext, InitContext, Pass, PassIo, Target};
use pill_renderer_api::pipeline::Pipeline;
use pill_renderer_api::SurfaceId;
use pill_rendering::color_space::srgb_to_linear;
use pill_rendering::{CameraComponent, DirectionalLightComponent, TransformComponent};
use pill_rendering_core::camera::look_at_transform;
use pill_rendering_core::passes::*;
use pill_rendering_core::queries::SceneQuery;

// Current crate
use crate::windowless_tests::{
    add, floor_mesh, looking_from, pbr_material, pixel_of, spawn, Picture, Stage, SIZE,
};

const SHOW_MOTION: ShaderFile = engine_shader(
    "shaders/post_processing/fullscreen_vertex.hlsl",
    "shaders/tests/motion_fragment.wgsl",
);

const EYE: Vec3 = Vec3::new(0.0, 4.0, 5.0);

/// Shows motion vectors as colours.
struct ShowMotionPass {
    motion: Target,
    output: Target,
}

impl Pass for ShowMotionPass {
    type Gpu = (PipelineId, BindGroupId);

    fn io(&self, io: &mut PassIo) {
        io.read(self.motion);
        io.write(self.output);
    }

    fn init(&self, ctx: &mut InitContext<'_>) -> Result<Self::Gpu> {
        let pipeline = ctx.fullscreen_pipeline(SHOW_MOTION, self.output)?;
        let sampler = ctx.gpu.create_sampler(SamplerDescriptor {
            nearest: true,
            ..Default::default()
        })?;
        let motion = ctx.texture(self.motion)?;
        Ok((pipeline, ctx.textures(pipeline, &[(motion, sampler)])?))
    }

    fn draw(&mut self, gpu: &mut Self::Gpu, frame: &mut FrameContext<'_>) -> Result<()> {
        frame.draw_fullscreen("show motion", self.output, gpu.0, None, gpu.1)
    }
}

/// What is drawn after the meshes.
#[derive(Clone, Copy)]
enum After {
    Nothing,
    ShowMotion,
    MotionBlur,
    DepthOfField(DepthOfFieldSettings),
}

fn pipeline_with(after: After) -> Pipeline {
    let mut pipeline = Pipeline::new("motion");
    let scene = pipeline.query(SceneQuery::with_last_matrices());
    let (surface, depth) = (pipeline.surface(), pipeline.depth());
    let color = pipeline.target("color", TextureFormat::Rgba16Float);
    let motion = pipeline.target("motion", TextureFormat::Rg16Float);
    let meshes_into = match after {
        After::Nothing => surface,
        _ => color,
    };
    pipeline.pass(OpaquePass {
        inputs: OpaqueInputs {
            scene,
            sun_shadow: None,
            lamps: None,
        },
        outputs: OpaqueOutputs {
            color: meshes_into,
            depth,
        },
    });
    if matches!(after, After::ShowMotion | After::MotionBlur) {
        pipeline.pass(MotionPass {
            inputs: MotionInputs { scene, depth },
            outputs: MotionOutputs { motion },
        });
    }
    match after {
        After::Nothing => {}
        After::ShowMotion => {
            pipeline.pass(ShowMotionPass {
                motion,
                output: surface,
            });
        }
        After::MotionBlur => {
            pipeline.pass(MotionBlurPass {
                inputs: MotionBlurInputs {
                    color,
                    motion,
                    depth,
                },
                outputs: MotionBlurOutputs { blurred: surface },
                settings: MotionBlurSettings {
                    strength: 1.0,
                    ..Default::default()
                },
            });
        }
        After::DepthOfField(settings) => {
            pipeline.pass(DepthOfFieldPass {
                inputs: DepthOfFieldInputs { color, depth },
                outputs: DepthOfFieldOutputs { focused: surface },
                settings,
            });
        }
    }
    pipeline
}

/// A grey floor with a small white card above it, both lit, and a camera.
struct Scene {
    stage: Stage,
    camera: Entity,
    card: Entity,
}

impl Scene {
    fn new() -> Option<Self> {
        let mut stage = Stage::new()?;
        let world = stage.world();
        let mesh = add(world, floor_mesh());
        let [grey, white] = [0.1, 0.8].map(|level| {
            let material = pbr_material(world, [level; 3], 1.0, 0.0, [0.0; 3]);
            add(world, material)
        });
        let renderer = |material| {
            pill_rendering::MeshRendererComponent::builder()
                .mesh(&mesh)
                .material(&material)
                .build()
        };
        spawn(world, TransformComponent::default(), renderer(grey));
        let place = TransformComponent {
            translation: [0.0, 1.0, 0.0],
            scale: [0.125; 3],
            ..Default::default()
        };
        let white = renderer(white);
        let card = world.create_entity().with(place).with(white).build();
        let camera = world.create_entity().with(looking_from(EYE));
        let camera = camera.with(CameraComponent::default()).build();
        let (card, camera) = (card.expect("an entity"), camera.expect("an entity"));
        let sun = look_at_transform(Vec3::ZERO, Vec3::NEG_Y);
        let light = DirectionalLightComponent {
            intensity: 2.0,
            ..Default::default()
        };
        spawn(world, sun, light);
        Some(Self {
            stage,
            camera,
            card,
        })
    }

    /// A picture of the scene at rest.
    fn settled(&mut self, name: &str, after: After) -> Picture {
        self.stage.picture_of(name, pipeline_with(after))
    }

    fn step(&mut self, entity: Entity, step: Vec3) {
        let world = self.stage.world();
        let place = world.get_component_mut::<TransformComponent>(entity);
        let place = place.expect("a placed entity");
        place.translation = (Vec3::from(place.translation) + step).to_array();
    }

    /// The frame in which an entity makes this step, from where it was for a while.
    fn after_step(&mut self, name: &str, entity: Entity, step: Vec3) -> Picture {
        self.step(entity, step);
        self.stage.draw();
        let picture = self.stage.picture(SurfaceId::PRIMARY);
        picture.save(name);
        picture
    }
}

/// The motion a pixel shows, in pixels.
fn motion_at(picture: &Picture, pixel: Vec2) -> Vec2 {
    let [red, green, _, _] = picture.pixel(pixel.x as u32, pixel.y as u32);
    let of_level = |level: u8| (srgb_to_linear(f32::from(level) / 255.0) - 0.5) * 32.0;
    Vec2::new(of_level(red), of_level(green))
}

fn assert_motion(picture: &Picture, pixel: Vec2, expected: Vec2) {
    let found = motion_at(picture, pixel);
    // One level of the picture is 0.14 pixels.
    assert!(
        found.distance(expected) < 0.25,
        "{found} for {expected} at {pixel}"
    );
}

/// The pixels that differ by more than the rounding of a half-float target, which is one level.
fn changed_pixels(one: &Picture, other: &Picture) -> Vec<(u32, u32)> {
    let pixels = (0..SIZE.1).flat_map(|y| (0..SIZE.0).map(move |x| (x, y)));
    let changed = pixels.filter(|(x, y)| {
        let levels = one.pixel(*x, *y).into_iter().zip(other.pixel(*x, *y));
        levels
            .into_iter()
            .any(|(one, other)| one.abs_diff(other) > 1)
    });
    changed.collect()
}

#[test]
fn still_scene_has_no_motion_and_no_motion_blur() {
    let Some(mut scene) = Scene::new() else {
        return;
    };
    let motion = scene.settled("motion_still", After::ShowMotion);
    for y in 0..SIZE.1 {
        for x in 0..SIZE.0 {
            assert_motion(&motion, Vec2::new(x as f32, y as f32), Vec2::ZERO);
        }
    }
    let sharp = scene.settled("blur_none", After::Nothing);
    let blurred = scene.settled("blur_still", After::MotionBlur);
    assert!(sharp.farthest_level(&blurred) <= 1);
}

#[test]
fn moved_camera_moves_every_pixel_by_what_it_shows() {
    let Some(mut scene) = Scene::new() else {
        return;
    };
    scene.settled("motion_camera_before", After::ShowMotion);
    let step = Vec3::new(0.2, 0.05, -0.1);
    let camera = scene.camera;
    let picture = scene.after_step("motion_camera", camera, step);

    let before = looking_from(EYE);
    let after = TransformComponent {
        translation: (EYE + step).to_array(),
        ..before
    };
    let card = [Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.3, 1.0, 0.3)];
    let floor = [(-2.0, -2.0), (2.5, 1.0), (-1.5, 2.0), (0.0, -3.5)];
    let floor = floor.map(|(x, z)| Vec3::new(x, 0.0, z));
    for point in card.into_iter().chain(floor) {
        let now = pixel_of(after, point);
        assert_motion(&picture, now, now - pixel_of(before, point));
    }
}

#[test]
fn frame_after_one_not_drawn_has_no_motion() {
    let Some(mut scene) = Scene::new() else {
        return;
    };
    scene.settled("motion_skip_before", After::ShowMotion);
    let (camera, card, step) = (scene.camera, scene.card, Vec3::new(0.2, 0.0, 0.0));
    for entity in [camera, card] {
        scene.step(entity, step);
    }
    scene.stage.skip();
    scene.step(card, step);
    let picture = scene.after_step("motion_skip", camera, step);
    for y in 0..SIZE.1 {
        for x in 0..SIZE.0 {
            assert_motion(&picture, Vec2::new(x as f32, y as f32), Vec2::ZERO);
        }
    }

    // The frame after that one moves again.
    scene.step(card, step);
    let picture = scene.after_step("motion_skip_after", camera, step);
    let middle = pixel_of(looking_from(EYE), Vec3::new(0.0, 1.0, 0.0));
    assert_motion(&picture, middle, Vec2::ZERO);
    let floor = Vec3::new(-2.0, 0.0, 1.0);
    let now = pixel_of(looking_from(EYE), floor);
    let before = pixel_of(looking_from(EYE), floor + step);
    assert_motion(&picture, now, now - before);
}

#[test]
fn moved_mesh_moves_its_own_pixels_only() {
    let Some(mut scene) = Scene::new() else {
        return;
    };
    scene.settled("motion_mesh_before", After::ShowMotion);
    let card = scene.card;
    let step = Vec3::new(0.3, 0.1, 0.0);
    // The second step is from a matrix the scene kept, the first from one it had for long.
    for frame in 1..=2 {
        let picture = scene.after_step(&format!("motion_mesh_{frame}"), card, step);

        let eye = looking_from(EYE);
        let middle = Vec3::new(0.0, 1.0, 0.0) + step * frame as f32;
        for aside in [
            Vec3::ZERO,
            Vec3::new(0.3, 0.0, 0.3),
            Vec3::new(-0.3, 0.0, -0.3),
        ] {
            let now = pixel_of(eye, middle + aside);
            let before = pixel_of(eye, middle + aside - step);
            assert_motion(&picture, now, now - before);
        }
        for floor in [Vec3::new(-2.0, 0.0, 1.0), Vec3::new(2.5, 0.0, 1.0)] {
            assert_motion(&picture, pixel_of(eye, floor), Vec2::ZERO);
        }
    }
}

#[test]
fn motion_blur_smears_the_moved_mesh_and_leaves_the_rest() {
    let Some(mut scene) = Scene::new() else {
        return;
    };
    scene.settled("smear_before", After::MotionBlur);
    let card = scene.card;
    let blurred = scene.after_step("smear", card, Vec3::new(0.4, 0.0, 0.0));
    let sharp = scene.settled("smear_after", After::Nothing);

    let eye = looking_from(EYE);
    let edge = pixel_of(eye, Vec3::new(0.4 + 0.5, 1.0, 0.0));
    let inside =
        |picture: &Picture, step: f32| picture.pixel((edge.x - step) as u32, edge.y as u32);
    assert!(inside(&blurred, 2.0)[0] < inside(&sharp, 2.0)[0]);
    let changed = changed_pixels(&blurred, &sharp);
    assert!((50..4000).contains(&changed.len()), "{}", changed.len());
    for (x, y) in changed {
        let card = edge.x - 60.0..edge.x + 20.0;
        assert!(
            card.contains(&(x as f32)) && (60..90).contains(&y),
            "at {x}, {y}"
        );
    }
}

/// How much neighbours differ in a row of pixels through this point of the world.
fn sharpness_at(picture: &Picture, point: Vec3) -> u32 {
    let middle = pixel_of(looking_from(EYE), point);
    let (x, y) = (middle.x as u32, middle.y as u32);
    let level = |x| u32::from(picture.pixel(x, y)[0]);
    (x - 4..x + 4)
        .map(|x| level(x).abs_diff(level(x + 1)))
        .max()
        .unwrap_or(0)
}

#[test]
fn depth_of_field_blurs_what_is_out_of_focus() {
    let Some(mut scene) = Scene::new() else {
        return;
    };
    let sharp = scene.settled("focus_none", After::Nothing);
    // The middle of the card's right edge, along the way the camera looks.
    let edge = Vec3::new(0.5, 1.0, 0.0);
    let distance = (edge - EYE).dot((Vec3::ZERO - EYE).normalize());
    let focused_at = |focus_distance, focus_scale| {
        After::DepthOfField(DepthOfFieldSettings {
            focus_distance,
            focus_scale,
            near_cut: 0.5,
            ..Default::default()
        })
    };

    let off = scene.settled("focus_off", focused_at(distance, 0.0));
    assert!(sharp.farthest_level(&off) <= 1);

    let own = sharpness_at(&sharp, edge);
    let in_focus = scene.settled("focus_card", focused_at(distance, 1.0));
    assert!(sharpness_at(&in_focus, edge).abs_diff(own) <= own / 10);

    for (name, focus_distance) in [("focus_nearer", 1.0), ("focus_farther", 100.0)] {
        let blurred = scene.settled(name, focused_at(focus_distance, 8.0));
        let left = sharpness_at(&blurred, edge);
        assert!(left * 2 < own, "{name}: {left} of {own}");
    }
}
