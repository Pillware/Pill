//! What materials look like, read off the pixels of a small scene.
//! # Responsibilities: put one material in a scene, compare it with the scene without it

// Standard library
use std::f32::consts::{PI, TAU};

// External crates
use glam::Vec3;
use pill_engine::{AssetGuid, Handle};
use pill_renderer_api::pipeline::Pipeline;
use pill_rendering::components::{sky_material, WetnessComponent, EQUIRECT_SHADER_PATH};
use pill_rendering::{
    CameraComponent, Material, MaterialParameter, Shader, SkyComponent, TransformComponent,
    CUTOUT_SHADER_GUID, TRANSLUCENT_SHADER_GUID,
};
use pill_rendering_core::passes::*;
use pill_rendering_core::queries::SceneQuery;

// Current crate
use crate::windowless_tests::{
    add, add_sun_overhead, assets, card_mesh, floor_mesh, light_of, looking_at, looking_from,
    pbr_material, pixel_of, sky_panorama, spawn, spawn_mesh, Picture, Stage, SIZE,
};

const EYE: Vec3 = Vec3::new(0.0, 4.0, 5.0);

/// The scene with a sun that throws shadows, straight to the surface.
fn pipeline() -> Pipeline {
    let mut pipeline = Pipeline::new("materials");
    let scene = pipeline.query(SceneQuery::default());
    let settings = SunShadowSettings {
        distance: 10.0,
        ..Default::default()
    };
    let sun_shadow = SunShadowOutputs::add(&mut pipeline, &settings);
    pipeline.pass(SunShadowPass {
        inputs: SunShadowInputs { scene },
        outputs: sun_shadow,
        settings,
    });
    let light = SceneLight {
        sun_shadow: Some(sun_shadow),
        ..Default::default()
    };
    let (color, depth) = (pipeline.surface(), pipeline.depth());
    pipeline.pass(OpaquePass {
        inputs: OpaqueInputs {
            light,
            ..OpaqueInputs::new(scene)
        },
        outputs: OpaqueOutputs { color, depth },
    });
    pipeline.pass(SkyPass {
        inputs: SkyInputs { depth },
        outputs: SkyOutputs { color },
    });
    pipeline.pass(TranslucentPass {
        inputs: TranslucentInputs { scene, light },
        outputs: TranslucentOutputs { color, depth },
    });
    pipeline
}

/// A floor of one material in the light of a sun straight above it.
fn floor_stage(base: f32, roughness: f32) -> Option<Stage> {
    let mut stage = Stage::new()?;
    let world = stage.world();
    let floor = add(world, floor_mesh());
    let material = pbr_material(world, [base; 3], roughness, 0.0, [0.0; 3]);
    let material = add(world, material);
    spawn_mesh(world, Vec3::ZERO, floor, material);
    spawn(world, looking_from(EYE), CameraComponent::default());
    add_sun_overhead(&mut stage, true);
    Some(stage)
}

/// A black material of one of the engine's shaders that glows.
fn glowing(
    stage: &mut Stage,
    shader: AssetGuid,
    glow: [f32; 3],
    values: &[(&str, f32)],
) -> Handle<Material> {
    let world = stage.world();
    let mut material = pbr_material(world, [0.0; 3], 1.0, 0.0, glow);
    let shader = assets(world).handle_by_guid::<Shader>(shader);
    material.shader = shader.expect("the renderer installed the shader");
    for (name, value) in values {
        let value = MaterialParameter::Scalar(*value);
        material.parameters.insert((*name).to_owned(), value);
    }
    add(world, material)
}

/// The pixel that shows this point of the world, in linear light from 0 to 1.
fn light_at(picture: &Picture, point: Vec3) -> [f32; 3] {
    let at = pixel_of(looking_from(EYE), point);
    let [red, green, blue, _] = picture.pixel(at.x as u32, at.y as u32);
    [red, green, blue].map(light_of)
}

fn assert_light(picture: &Picture, point: Vec3, expected: [f32; 3]) {
    let light = light_at(picture, point);
    let is_close = light
        .iter()
        .zip(expected)
        .all(|(one, other)| (one - other).abs() < 0.01);
    assert!(is_close, "{light:?} for {expected:?}");
}

#[test]
fn near_pane_covers_the_far_one_in_either_spawn_order() {
    let mut pictures = Vec::new();
    for near_first in [true, false] {
        let Some(mut stage) = floor_stage(0.0, 1.0) else {
            return;
        };
        let card = add(stage.world(), card_mesh());
        let mut panes = [(0.5, [0.8, 0.0, 0.0]), (1.0, [0.0, 0.8, 0.0])];
        if near_first {
            panes.reverse();
        }
        for (height, glow) in panes {
            let values = [("pbr_transparency", 0.5)];
            let pane = glowing(&mut stage, TRANSLUCENT_SHADER_GUID, glow, &values);
            spawn_mesh(stage.world(), Vec3::Y * height, card, pane);
        }
        pictures.push(stage.picture_of(&format!("panes_{near_first}"), pipeline()));
    }
    assert_eq!(pictures[0].different_pixels(&pictures[1]), 0);

    // Through the middle of both: half of the near one over half of the far one.
    let [red, green, _] = light_at(&pictures[0], Vec3::Y * 0.75);
    assert!((0.19..0.23).contains(&red), "{red}");
    assert!((0.39..0.43).contains(&green), "{green}");
}

#[test]
fn additive_pane_adds_its_light_to_what_is_behind() {
    let Some(mut stage) = floor_stage(0.5, 1.0) else {
        return;
    };
    let without = stage.picture_of("pane_none", pipeline());
    let card = add(stage.world(), card_mesh());
    let values = [("pbr_additive", 1.0)];
    let pane = glowing(
        &mut stage,
        TRANSLUCENT_SHADER_GUID,
        [0.2, 0.0, 0.0],
        &values,
    );
    spawn_mesh(stage.world(), Vec3::Y, card, pane);
    let with = stage.picture_of("pane_additive", pipeline());

    let [red, green, blue] = light_at(&without, Vec3::Y);
    let [_, black, _] = light_at(&with, Vec3::Y).map(|light| light - green);
    assert!(black < 0.05, "{black}");
    assert_light(
        &with,
        Vec3::Y,
        [red + 0.2 + black, green + black, blue + black],
    );
}

#[test]
fn pane_throws_no_shadow() {
    let Some(mut stage) = floor_stage(0.5, 1.0) else {
        return;
    };
    let without = stage.picture_of("pane_none", pipeline());
    let card = add(stage.world(), card_mesh());
    let pane = glowing(&mut stage, TRANSLUCENT_SHADER_GUID, [0.0; 3], &[]);
    spawn_mesh(stage.world(), Vec3::Y * 2.0, card, pane);
    let with = stage.picture_of("pane_solid", pipeline());
    let below = Vec3::ZERO;
    assert_eq!(light_at(&with, below), light_at(&without, below));
    assert!(light_at(&with, Vec3::Y * 2.0)[0] < light_at(&without, Vec3::Y * 2.0)[0]);
}

#[test]
fn dithered_card_leaves_out_its_share_of_pixels() {
    let mut covered = Vec::new();
    for transparency in [0.0, 0.25, 0.75] {
        let Some(mut stage) = floor_stage(0.0, 1.0) else {
            return;
        };
        let card = add(stage.world(), card_mesh());
        let values = [("pbr_transparency", transparency)];
        let dithered = glowing(&mut stage, CUTOUT_SHADER_GUID, [1.0, 0.0, 0.0], &values);
        spawn_mesh(stage.world(), Vec3::Y, card, dithered);
        let picture = stage.picture_of(&format!("dither_{transparency}"), pipeline());
        let places = (0..SIZE.1).flat_map(|y| (0..SIZE.0).map(move |x| (x, y)));
        let reds = places.filter(|&(x, y)| picture.pixel(x, y)[0] > 200);
        covered.push(reds.count() as f32);
    }
    let (most, few) = (covered[1] / covered[0], covered[2] / covered[0]);
    assert!((0.70..0.80).contains(&most), "{most}");
    assert!((0.20..0.30).contains(&few), "{few}");
}

/// A sky that is bright in one small place.
fn add_sky(stage: &mut Stage, blur: f32) {
    let world = stage.world();
    let panorama = add(world, sky_panorama());
    let shader = assets(world)
        .handle_by_name::<Shader>(EQUIRECT_SHADER_PATH)
        .expect("the renderer installed the sky shader");
    let mut sky = sky_material("test.sky", shader, panorama, 1.0, [1.0; 3], 0.0);
    let blur = MaterialParameter::Scalar(blur);
    sky.parameters.insert("sky_blur".to_owned(), blur);
    let sky = add(world, sky);
    spawn(world, TransformComponent::default(), SkyComponent::new(sky));
}

/// The largest step in level from one pixel to the next one to the right.
fn sharpest_step(picture: &Picture) -> u8 {
    let places = (0..SIZE.1).flat_map(|y| (1..SIZE.0).map(move |x| (x, y)));
    let steps = places.map(|(x, y)| picture.pixel(x, y)[0].abs_diff(picture.pixel(x - 1, y)[0]));
    steps.max().expect("pixels")
}

#[test]
fn blurred_sky_has_no_edge_around_its_sun() {
    let mut steps = Vec::new();
    for blur in [0.0, 0.3, 1.0] {
        let Some(mut stage) = Stage::new() else {
            return;
        };
        add_sky(&mut stage, blur);
        let (around, up) = ((40.5 / 128.0 - 0.5) * TAU, (0.5 - 18.5 / 64.0) * PI);
        let sun = Vec3::new(around.sin() * up.cos(), up.sin(), -around.cos() * up.cos());
        let to_sun = looking_at(Vec3::ZERO, sun);
        spawn(stage.world(), to_sun, CameraComponent::default());
        let picture = stage.picture_of(&format!("sky_blur_{blur}"), pipeline());
        steps.push(sharpest_step(&picture));
    }
    assert!(steps[0] > 50 && steps[1] < 20 && steps[2] < 10, "{steps:?}");
}

#[test]
fn wet_floor_is_darker_away_from_the_highlight() {
    let Some(mut stage) = floor_stage(0.5, 1.0) else {
        return;
    };
    let dry = stage.picture_of("floor_dry", pipeline());
    let dry_weather = WetnessComponent { amount: 0.0 };
    let weather = spawn(stage.world(), TransformComponent::default(), dry_weather);
    let zero = stage.picture_of("floor_wet_0", pipeline());
    assert_eq!(zero.different_pixels(&dry), 0);

    let wetness = stage.world().get_component_mut::<WetnessComponent>(weather);
    wetness.expect("the weather").amount = 1.0;
    let wet = stage.picture_of("floor_wet", pipeline());
    let away = Vec3::new(2.0, 0.0, -2.0);
    let (wet_light, dry_light) = (light_at(&wet, away)[0], light_at(&dry, away)[0]);
    assert!(wet_light < dry_light * 0.6, "{wet_light} of {dry_light}");
}

#[test]
fn coat_mirrors_the_sun_on_a_rough_floor() {
    // The floor below the eye mirrors the sun straight above it.
    let below = looking_at(Vec3::new(0.0, 3.0, 0.01), Vec3::ZERO);
    let mut centres = Vec::new();
    for (coat, roughness) in [
        (None, 0.0),
        (Some(0.0), 0.3),
        (Some(1.0), 0.3),
        (Some(1.0), 0.6),
    ] {
        let Some(mut stage) = Stage::new() else {
            return;
        };
        let world = stage.world();
        let floor = add(world, floor_mesh());
        let mut material = pbr_material(world, [0.2; 3], 1.0, 0.0, [0.0; 3]);
        if let Some(coat) = coat {
            for (name, value) in [
                ("pbr_clearcoat", coat),
                ("pbr_clearcoat_roughness", roughness),
            ] {
                let value = MaterialParameter::Scalar(value);
                material.parameters.insert(name.to_owned(), value);
            }
        }
        let material = add(world, material);
        spawn_mesh(world, Vec3::ZERO, floor, material);
        spawn(world, below, CameraComponent::default());
        add_sun_overhead(&mut stage, false);
        let picture = stage.picture_of(&format!("coat_{}", centres.len()), pipeline());
        let (width, height) = SIZE;
        centres.push(picture.pixel(width / 2, height / 2)[0]);
    }
    let [none, zero, smooth, rough] = centres[..] else {
        unreachable!()
    };
    assert_eq!(none, zero);
    assert!(smooth > rough && rough > none, "{centres:?}");
}
