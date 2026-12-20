//! Shadows and lamps, looked up in the pixels of a small scene.
//! # Responsibilities: light a floor with one thing over it, compare places that differ in light

// External crates
use glam::{Quat, Vec3};
use pill_engine::Handle;
use pill_renderer_api::gpu::{BufferUsage, TextureFormat};
use pill_renderer_api::pipeline::{set_pipeline, Pipeline};
use pill_renderer_api::SurfaceId;
use pill_rendering::{
    CameraComponent, DirectionalLightComponent, Material, MaterialParameter, MaterialTexture, Mesh,
    MeshRendererComponent, Shader, TextureType, TransformComponent,
};
use pill_rendering_core::camera::CameraParameters;
use pill_rendering_core::passes::*;
use pill_rendering_core::queries::SceneQuery;
use pill_rendering_shaders::pipelines::pbr_pipeline;

// Current crate
use crate::windowless_tests::{
    add, assets, floor_mesh, looking_from, pbr_material, spawn, spawn_mesh, texture_from, vertex,
    Picture, Stage, SIZE,
};

const EYE: Vec3 = Vec3::new(0.0, 4.0, 5.0);

/// Where the sun's light goes: one to the side for every two down.
const SUN: Vec3 = Vec3::new(0.5, -1.0, 0.0);

/// Meshes alone, straight to the surface.
fn meshes_pipeline(sun_shadow: Option<SunShadowSettings>) -> Pipeline {
    let mut pipeline = Pipeline::new("meshes");
    let scene = pipeline.query(SceneQuery::default());
    let outputs = SunShadowOutputs {
        map: pipeline.fixed_target("map", TextureFormat::Depth16Unorm, (1024, 1024)),
        values: pipeline.fixed_buffer("values", SUN_SHADOW_VALUES_SIZE, BufferUsage::Uniform),
    };
    if let Some(settings) = sun_shadow {
        pipeline.pass(SunShadowPass {
            inputs: SunShadowInputs { scene },
            outputs,
            settings,
        });
    }
    let (color, depth) = (pipeline.surface(), pipeline.depth());
    pipeline.pass(OpaquePass {
        inputs: OpaqueInputs {
            scene,
            sun_shadow: sun_shadow.map(|_| outputs),
        },
        outputs: OpaqueOutputs { color, depth },
    });
    pipeline
}

/// A white floor seen from [`EYE`].
fn floor_stage() -> Option<Stage> {
    let mut stage = Stage::new()?;
    let world = stage.world();
    let floor = add(world, floor_mesh());
    let white = pbr_material(world, [0.8; 3], 1.0, 0.0, [0.0; 3]);
    let white = add(world, white);
    spawn_mesh(world, Vec3::ZERO, floor, white);
    spawn(world, looking_from(EYE), CameraComponent::default());
    Some(stage)
}

fn add_sun(stage: &mut Stage, casts_shadows: bool) {
    let turned = TransformComponent {
        rotation: Quat::from_rotation_arc(Vec3::NEG_Z, SUN.normalize()).to_array(),
        ..Default::default()
    };
    let sun = DirectionalLightComponent {
        color: [1.0; 3],
        intensity: 2.0,
        casts_shadows,
    };
    spawn(stage.world(), turned, sun);
}

/// A card of one by one, 1 above the floor. Its picture runs from 0 to 1 along x and z.
fn add_card(stage: &mut Stage, material: Handle<Material>, rotation: Quat) {
    let corners = [(-0.5, -0.5), (-0.5, 0.5), (0.5, 0.5), (0.5, -0.5)];
    let vertices = corners.map(|(x, z)| {
        let picture = [x + 0.5, z + 0.5];
        vertex(Vec3::new(x, 0.0, z), picture, Vec3::Y, Vec3::X)
    });
    let card = Mesh::from_data("test.card", vertices.to_vec(), vec![0, 1, 2, 0, 2, 3]);
    let world = stage.world();
    let card = add(world, card);
    let placed = TransformComponent {
        translation: [0.0, 1.0, 0.0],
        rotation: rotation.to_array(),
        ..Default::default()
    };
    let renderer = MeshRendererComponent::builder()
        .mesh(&card)
        .material(&material)
        .build();
    spawn(world, placed, renderer);
}

fn solid_material(stage: &mut Stage) -> Handle<Material> {
    let material = pbr_material(stage.world(), [0.8; 3], 1.0, 0.0, [0.0; 3]);
    add(stage.world(), material)
}

/// A material of the cutout shader. The left half of its picture has no alpha.
fn cutout_material(stage: &mut Stage, cutoff: f32, double_sided: f32) -> Handle<Material> {
    let world = stage.world();
    let half = texture_from("test.half", TextureType::Color, |x, _| {
        [255, 255, 255, if x < 32 { 0 } else { 255 }]
    });
    let texture = add(world, half);
    let mut material = pbr_material(world, [0.3, 0.8, 0.8], 1.0, 0.0, [0.0; 3]);
    let shader = assets(world).handle_by_guid::<Shader>(pbr_pipeline::CUTOUT_SHADER_GUID);
    material.shader = shader.expect("the renderer installed the cutout shader");
    for (name, value) in [
        ("pbr_alpha_cutoff", cutoff),
        ("pbr_double_sided", double_sided),
    ] {
        let value = MaterialParameter::Scalar(value);
        material.parameters.insert(name.to_owned(), value);
    }
    let texture = MaterialTexture { texture };
    material.textures.insert("base_color".to_owned(), texture);
    add(world, material)
}

fn draw(stage: &mut Stage, name: &str, pipeline: Pipeline) -> Picture {
    set_pipeline(stage.world(), pipeline).expect("a valid pipeline");
    let picture = stage.settled_picture(SurfaceId::PRIMARY);
    picture.save(name);
    picture
}

/// The red of the pixel that shows this point of the world.
fn red_at(picture: &Picture, point: Vec3) -> u8 {
    let mut camera = CameraParameters::new();
    let aspect_ratio = SIZE.0 as f32 / SIZE.1 as f32;
    camera.update_from_components(
        &CameraComponent::default(),
        &looking_from(EYE),
        aspect_ratio,
    );
    let place = camera.view_projection_matrix.project_point3(point);
    let x = (place.x * 0.5 + 0.5) * SIZE.0 as f32;
    let y = (0.5 - place.y * 0.5) * SIZE.1 as f32;
    picture.pixel(x as u32, y as u32)[0]
}

/// Where the sun's light that passes the card at this point meets the floor.
fn behind_card(x: f32, z: f32) -> Vec3 {
    Vec3::new(x, 1.0, z) + SUN
}

#[test]
fn sun_shadow_lies_where_the_light_puts_it() {
    let Some(mut stage) = floor_stage() else {
        return;
    };
    add_sun(&mut stage, true);
    let material = solid_material(&mut stage);
    add_card(&mut stage, material, Quat::IDENTITY);

    let lit = draw(&mut stage, "sun_off", meshes_pipeline(None));
    let settings = SunShadowSettings {
        distance: 10.0,
        ..Default::default()
    };
    let shaded = draw(&mut stage, "sun_on", meshes_pipeline(Some(settings)));

    for (x, z) in [(0.0, 0.0), (0.4, 0.4), (-0.4, 0.4)] {
        let place = behind_card(x, z);
        assert!(red_at(&lit, place) > 100);
        assert_eq!(red_at(&shaded, place), 0, "{place}");
    }
    for (x, z) in [(0.6, 0.0), (-0.6, 0.0), (0.0, 0.6)] {
        let place = behind_card(x, z);
        assert_eq!(red_at(&shaded, place), red_at(&lit, place), "{place}");
    }
    // The card and the floor do not shade themselves.
    let shaded_pixels = lit.different_pixels(&shaded);
    assert!((200..4000).contains(&shaded_pixels), "{shaded_pixels}");
}

#[test]
fn sun_shadow_ends_at_its_distance() {
    let Some(mut stage) = floor_stage() else {
        return;
    };
    add_sun(&mut stage, true);
    let material = solid_material(&mut stage);
    add_card(&mut stage, material, Quat::IDENTITY);

    let lit = draw(&mut stage, "sun_far_off", meshes_pipeline(None));
    let near = SunShadowSettings {
        distance: 3.0,
        ..Default::default()
    };
    let shaded = draw(&mut stage, "sun_far_on", meshes_pipeline(Some(near)));

    assert_eq!(lit.different_pixels(&shaded), 0);
}

#[test]
fn light_without_shadows_draws_as_if_there_were_no_map() {
    let Some(mut stage) = floor_stage() else {
        return;
    };
    add_sun(&mut stage, false);
    let material = solid_material(&mut stage);
    add_card(&mut stage, material, Quat::IDENTITY);

    let without = draw(&mut stage, "sun_none_off", meshes_pipeline(None));
    let settings = SunShadowSettings::default();
    let with = draw(&mut stage, "sun_none_on", meshes_pipeline(Some(settings)));

    assert_eq!(without.different_pixels(&with), 0);
}

#[test]
fn cutout_material_has_holes_and_so_has_its_shadow() {
    let Some(mut stage) = floor_stage() else {
        return;
    };
    add_sun(&mut stage, true);
    let material = cutout_material(&mut stage, 0.5, 0.0);
    add_card(&mut stage, material, Quat::IDENTITY);

    let settings = SunShadowSettings::default();
    let picture = draw(&mut stage, "cutout", meshes_pipeline(Some(settings)));

    assert_eq!(red_at(&picture, behind_card(0.25, 0.0)), 0);
    assert!(red_at(&picture, behind_card(-0.25, 0.0)) > 100);
}

#[test]
fn back_of_a_card_shows_when_it_has_two_sides() {
    let upside_down = Quat::from_rotation_x(std::f32::consts::PI);
    let picture = |name: &str, card: Option<(f32, Quat)>| {
        let mut stage = floor_stage()?;
        add_sun(&mut stage, true);
        if let Some((double_sided, rotation)) = card {
            let material = cutout_material(&mut stage, 0.0, double_sided);
            add_card(&mut stage, material, rotation);
        }
        Some(draw(&mut stage, name, meshes_pipeline(None)))
    };
    let Some(empty) = picture("sides_none", None) else {
        return;
    };
    let back = |name, double_sided| picture(name, Some((double_sided, upside_down)));
    let one = back("sides_one", 0.0).expect("a GPU");
    let two = back("sides_two", 1.0).expect("a GPU");
    let front = picture("sides_front", Some((1.0, Quat::IDENTITY))).expect("a GPU");

    assert_eq!(empty.different_pixels(&one), 0);
    assert!(empty.different_pixels(&two) > 200);
    // Its back takes the light as its front does.
    let card = Vec3::new(0.25, 1.0, 0.0);
    assert!(red_at(&two, card).abs_diff(red_at(&front, card)) <= 1);
}
