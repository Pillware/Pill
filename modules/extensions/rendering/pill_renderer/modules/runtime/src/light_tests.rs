//! Shadows and lamps, looked up in the pixels of a small scene.
//! # Responsibilities: light a floor with one thing over it, compare places that differ in light

// External crates
use glam::{Quat, Vec3};
use pill_engine::Handle;
use pill_renderer_api::error::Result;
use pill_renderer_api::pass::{FrameContext, InitContext, Pass, PassIo};
use pill_renderer_api::pipeline::Pipeline;
use pill_rendering::{
    CameraComponent, DirectionalLightComponent, Material, MaterialParameter, MaterialTexture, Mesh,
    MeshRendererComponent, PointLightComponent, Shader, SpotLightComponent, TextureType,
    TransformComponent,
};
use pill_rendering_core::camera::look_at_transform;
use pill_rendering_core::passes::*;
use pill_rendering_core::queries::{LampQuery, SceneQuery};
use pill_rendering_shaders::pipelines::pbr_pipeline;

// Current crate
use crate::windowless_tests::{
    add, assets, floor_mesh, looking_from, pbr_material, pixel_of, spawn, spawn_mesh, texture_from,
    vertex, Picture, Stage,
};

const EYE: Vec3 = Vec3::new(0.0, 4.0, 5.0);

/// Where the sun's light goes: one to the side for every two down.
const SUN: Vec3 = Vec3::new(0.5, -1.0, 0.0);

/// Meshes alone, straight to the surface.
fn meshes_pipeline(sun_shadow: Option<SunShadowSettings>) -> Pipeline {
    meshes_pipeline_with(sun_shadow, Lamps::Off)
}

/// Whether the meshes are lit by lamps, and how a pixel finds those that reach it.
#[derive(Clone, Copy, PartialEq)]
enum Lamps {
    Off,
    Clustered,
    /// Every pixel tests this many lamps.
    Tested(u32),
}

fn meshes_pipeline_with(sun_shadow: Option<SunShadowSettings>, lit_by: Lamps) -> Pipeline {
    let mut pipeline = Pipeline::new("meshes");
    let scene = pipeline.query(SceneQuery::default());
    let sun_shadow = sun_shadow.map(|settings| {
        let settings = SunShadowSettings {
            map_size: 1024,
            ..settings
        };
        let outputs = SunShadowOutputs::add(&mut pipeline, &settings);
        pipeline.pass(SunShadowPass {
            inputs: SunShadowInputs { scene },
            outputs,
            settings,
        });
        outputs
    });
    let lamps = pipeline.query(LampQuery::default());
    let clusters = ClusterLightsOutputs::add(&mut pipeline);
    if lit_by != Lamps::Off {
        pipeline.pass(ClusterLightsPass {
            inputs: ClusterLightsInputs { lamps },
            outputs: clusters,
            settings: ClusterLightsSettings::default(),
        });
    }
    if let Lamps::Tested(lamps) = lit_by {
        pipeline.pass(OneCellPass { lamps, clusters });
    }
    let (color, depth) = (pipeline.surface(), pipeline.depth());
    pipeline.pass(OpaquePass {
        inputs: OpaqueInputs {
            scene,
            sun_shadow,
            lamps: (lit_by != Lamps::Off).then_some(clusters),
        },
        outputs: OpaqueOutputs { color, depth },
    });
    pipeline
}

/// Replaces the grid by one cell that names every lamp.
struct OneCellPass {
    lamps: u32,
    clusters: ClusterLightsOutputs,
}

impl Pass for OneCellPass {
    type Gpu = ();

    fn io(&self, io: &mut PassIo) {
        for buffer in [
            self.clusters.grid,
            self.clusters.cells,
            self.clusters.indices,
        ] {
            io.write(buffer);
        }
    }

    fn init(&self, _ctx: &mut InitContext<'_>) -> Result<()> {
        Ok(())
    }

    fn draw(&mut self, _gpu: &mut (), frame: &mut FrameContext<'_>) -> Result<()> {
        let one = 1.0_f32.to_bits();
        let huge = 1.0e6_f32.to_bits();
        // The axis and distance, the origin, tile size and slice scale, then the counts.
        let grid = [0, 0, one, one, 0, 0, huge, 0, 1, 1, 1, self.lamps];
        let cell = [0, self.lamps];
        let every: Vec<u16> = (0..self.lamps.next_multiple_of(2) as u16).collect();
        let writes = [
            (self.clusters.grid, bytemuck::cast_slice(&grid)),
            (self.clusters.cells, bytemuck::cast_slice(&cell)),
            (self.clusters.indices, bytemuck::cast_slice(&every)),
        ];
        for (buffer, bytes) in writes {
            let buffer = frame.buffer(buffer)?;
            frame.gpu.write_buffer(buffer, 0, bytes);
        }
        Ok(())
    }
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
    let turned = look_at_transform(Vec3::ZERO, SUN);
    let sun = DirectionalLightComponent {
        color: [1.0; 3],
        intensity: 2.0,
        casts_shadows,
    };
    spawn(stage.world(), turned, sun);
}

/// A card of one by one, 1 above the floor. Its picture runs from 0 to 1 along x and z.
fn add_card(stage: &mut Stage, material: Handle<Material>, rotation: Quat) {
    add_card_at(stage, Vec3::Y, material, rotation);
}

fn add_card_at(stage: &mut Stage, place: Vec3, material: Handle<Material>, rotation: Quat) {
    let corners = [(-0.5, -0.5), (-0.5, 0.5), (0.5, 0.5), (0.5, -0.5)];
    let vertices = corners.map(|(x, z)| {
        let picture = [x + 0.5, z + 0.5];
        vertex(Vec3::new(x, 0.0, z), picture, Vec3::Y, Vec3::X)
    });
    let card = Mesh::from_data("test.card", vertices.to_vec(), vec![0, 1, 2, 0, 2, 3]);
    let world = stage.world();
    let card = add(world, card);
    let placed = TransformComponent {
        translation: place.to_array(),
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

/// The red of the pixel that shows this point of the world.
fn red_at(picture: &Picture, point: Vec3) -> u8 {
    let at = pixel_of(looking_from(EYE), point);
    picture.pixel(at.x as u32, at.y as u32)[0]
}

/// Where the sun's light that passes the card at this point meets the floor.
fn behind_card(x: f32, z: f32) -> Vec3 {
    Vec3::new(x, 1.0, z) + SUN
}

#[test]
fn sun_shadow_lies_where_the_light_puts_it() {
    for (clamps_depth, name) in [(true, "sun_on"), (false, "sun_on_unclamped")] {
        let Some(mut stage) = floor_stage() else {
            return;
        };
        stage.renderer.state.can_clamp_depth &= clamps_depth;
        add_sun(&mut stage, true);
        let material = solid_material(&mut stage);
        add_card(&mut stage, material, Quat::IDENTITY);

        let lit = stage.picture_of("sun_off", meshes_pipeline(None));
        let settings = SunShadowSettings {
            distance: 10.0,
            ..Default::default()
        };
        let shaded = stage.picture_of(name, meshes_pipeline(Some(settings)));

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
}

/// A floor 10 km wide, with the sun and a card at this place above it.
fn wide_stage(place: Vec3, camera: CameraComponent) -> Option<Stage> {
    let mut stage = Stage::new()?;
    let world = stage.world();
    let floor = add(world, floor_mesh());
    let white = pbr_material(world, [0.8; 3], 1.0, 0.0, [0.0; 3]);
    let white = add(world, white);
    let renderer = MeshRendererComponent::builder()
        .mesh(&floor)
        .material(&white)
        .build();
    let wide = TransformComponent {
        scale: [1250.0; 3],
        ..Default::default()
    };
    spawn(world, wide, renderer);
    spawn(world, looking_from(EYE), camera);
    add_sun(&mut stage, true);
    let material = solid_material(&mut stage);
    add_card_at(&mut stage, place, material, Quat::IDENTITY);
    Some(stage)
}

#[test]
fn low_card_on_a_wide_floor_still_throws_its_shadow() {
    let low = Vec3::new(0.0, 0.15, 0.0);
    let Some(mut stage) = wide_stage(low, CameraComponent::default()) else {
        return;
    };
    if !stage.renderer.state.can_clamp_depth {
        return;
    }
    let settings = SunShadowSettings::default();
    let picture = stage.picture_of("sun_low", meshes_pipeline(Some(settings)));
    // The shadow comes 7 cm out from under the card.
    let red = |x: f32| red_at(&picture, Vec3::new(x, 0.0, 0.0));
    assert!(red(0.53) + 40 < red(0.68), "{} {}", red(0.53), red(0.68));
}

#[test]
fn orthographic_view_shows_shadows_as_wide_as_it_is() {
    let camera = CameraComponent {
        orthographic: true,
        orthographic_height: 30.0,
        ..Default::default()
    };
    for (aside, distance, is_shown) in [(12.0, 10.0, true), (0.0, 10.0, true), (0.0, 4.0, false)] {
        let Some(mut stage) = wide_stage(Vec3::new(aside, 1.0, 0.0), camera) else {
            return;
        };
        let lit = stage.picture_of("sun_flat_off", meshes_pipeline(None));
        let settings = SunShadowSettings {
            distance,
            ..Default::default()
        };
        let shaded = stage.picture_of("sun_flat_on", meshes_pipeline(Some(settings)));
        let changed = lit.different_pixels(&shaded);
        assert_eq!(changed > 0, is_shown, "{changed} at {aside} to {distance}");
    }
}

#[test]
fn sun_shadow_ends_at_its_distance() {
    let Some(mut stage) = floor_stage() else {
        return;
    };
    add_sun(&mut stage, true);
    let material = solid_material(&mut stage);
    add_card(&mut stage, material, Quat::IDENTITY);

    let lit = stage.picture_of("sun_far_off", meshes_pipeline(None));
    let near = SunShadowSettings {
        distance: 3.0,
        ..Default::default()
    };
    let shaded = stage.picture_of("sun_far_on", meshes_pipeline(Some(near)));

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

    let without = stage.picture_of("sun_none_off", meshes_pipeline(None));
    let settings = SunShadowSettings::default();
    let with = stage.picture_of("sun_none_on", meshes_pipeline(Some(settings)));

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
    let picture = stage.picture_of("cutout", meshes_pipeline(Some(settings)));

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
        Some(stage.picture_of(name, meshes_pipeline(None)))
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

/// A red lamp 1 above the floor, whose light ends 1.5 away from it.
fn lamp_over_floor() -> (TransformComponent, PointLightComponent) {
    let place = TransformComponent {
        translation: [0.0, 1.0, 0.0],
        ..Default::default()
    };
    let lamp = PointLightComponent {
        color: [1.0, 0.0, 0.0],
        intensity: 4.0,
        range: 1.5,
    };
    (place, lamp)
}

#[test]
fn point_light_ends_at_its_range() {
    let Some(mut stage) = floor_stage() else {
        return;
    };
    let (place, lamp) = lamp_over_floor();
    spawn(stage.world(), place, lamp);

    let picture = stage.picture_of("point", meshes_pipeline_with(None, Lamps::Clustered));

    let at = |x: f32| red_at(&picture, Vec3::new(x, 0.0, 0.0));
    let [under, aside, edge] = [0.0, 0.6, 0.9].map(at);
    assert!(
        under > aside && aside > edge && edge > 0,
        "{under} {aside} {edge}"
    );
    assert_eq!((at(1.2), at(-1.2), at(3.0)), (0, 0, 0));
    assert_eq!(at(0.6).abs_diff(at(-0.6)), 0);
}

#[test]
fn spot_light_ends_at_its_cone() {
    let Some(mut stage) = floor_stage() else {
        return;
    };
    let (place, lamp) = lamp_over_floor();
    let turned = TransformComponent {
        translation: place.translation,
        ..look_at_transform(Vec3::ZERO, Vec3::NEG_Y)
    };
    let spot = SpotLightComponent {
        color: lamp.color,
        intensity: lamp.intensity,
        range: 10.0,
        inner_angle: 20.0,
        outer_angle: 35.0,
    };
    spawn(stage.world(), turned, spot);

    let picture = stage.picture_of("spot", meshes_pipeline_with(None, Lamps::Clustered));

    // The cone meets the floor in circles of radius 0.36 and 0.70.
    let at = |x: f32| red_at(&picture, Vec3::new(x, 0.0, 0.0));
    let [middle, inner, between] = [0.0, 0.3, 0.6].map(at);
    assert!(
        middle >= inner && inner > between && between > 0,
        "{middle} {inner} {between}"
    );
    assert_eq!((at(0.8), at(-0.8)), (0, 0));
}

#[test]
fn clustered_lamps_light_what_testing_every_lamp_does() {
    let Some(mut stage) = floor_stage() else {
        return;
    };
    let count = 200;
    for index in 0..count {
        let (column, row) = ((index % 20) as f32, (index / 20) as f32);
        let place = TransformComponent {
            translation: [column * 0.4 - 3.8, 0.2, row * 0.8 - 3.6],
            rotation: Quat::from_rotation_x(-1.0).to_array(),
            ..Default::default()
        };
        let color = [column / 20.0, 0.3, row / 10.0];
        if index % 2 == 0 {
            let lamp = PointLightComponent {
                color,
                intensity: 0.1,
                range: 0.7,
            };
            spawn(stage.world(), place, lamp);
        } else {
            let lamp = SpotLightComponent {
                color,
                intensity: 0.2,
                range: 0.9,
                ..Default::default()
            };
            spawn(stage.world(), place, lamp);
        }
    }

    let clustered = stage.picture_of("lamps", meshes_pipeline_with(None, Lamps::Clustered));
    let tested = meshes_pipeline_with(None, Lamps::Tested(count));
    let tested = stage.picture_of("lamps_tested", tested);
    let off = stage.picture_of("lamps_off", meshes_pipeline(None));

    assert!(clustered.different_pixels(&off) > 10_000);
    assert_eq!(clustered.different_pixels(&tested), 0);
}

#[test]
fn scene_without_lamps_draws_as_if_there_was_no_lamp_pass() {
    let Some(mut stage) = floor_stage() else {
        return;
    };
    add_sun(&mut stage, false);
    let dark = PointLightComponent {
        intensity: 0.0,
        ..Default::default()
    };
    spawn(stage.world(), TransformComponent::default(), dark);

    let without = stage.picture_of("no_lamps_off", meshes_pipeline(None));
    let with = meshes_pipeline_with(None, Lamps::Clustered);
    let with = stage.picture_of("no_lamps_on", with);

    assert_eq!(without.different_pixels(&with), 0);
}
