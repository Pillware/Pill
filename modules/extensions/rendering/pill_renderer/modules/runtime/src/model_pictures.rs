//! Pictures of Bistro, DamagedHelmet and Fox with each effect, saved to look at. Ignored: needs `local/assets`.
//! # Responsibilities: load a glTF as the test projects do, draw it once per look

// Standard library
use std::path::{Path, PathBuf};
use std::sync::Arc;

// External crates
use glam::Vec3;
use pill_assets::gltf_scene::{self, Scene};
use pill_engine::{AssetManager, Entity, Handle};
use pill_renderer_api::{pipeline::set_pipeline, PillRenderer, SurfaceId};
use pill_rendering::gltf::{self, GltfImport};
use pill_rendering::{
    sky_material, AnimationComponent, AssetLoader, CameraComponent, DirectionalLightComponent,
    Material, MaterialParameter, MeshRendererComponent, PointLightComponent, SkyComponent, Texture,
    TextureType, TransformComponent, CUTOUT_SHADER_GUID, EQUIRECT_SHADER_PATH,
};
use pill_rendering_core::{
    camera::look_at_transform,
    default_pipeline::{engine_pipeline, PipelineOptions},
    passes::{
        AmbientOcclusionSettings, DepthOfFieldSettings, FxaaSettings, GlobalIlluminationSettings,
        LampShadowSettings, MotionBlurSettings, ReflectionsSettings, ShadingView,
        SunShadowSettings,
    },
};

// Current crate
use crate::windowless_tests::{
    add, assets, floor_mesh, looking_at, pbr_material, spawn, spawn_mesh, Stage,
};

const SIZE: (u32, u32) = (1280, 720);

fn local_asset(path: &str) -> PathBuf {
    let crate_folder = Path::new(env!("CARGO_MANIFEST_DIR"));
    let repository = crate_folder
        .ancestors()
        .nth(6)
        .expect("a crate of the repository");
    repository.join("local/assets").join(path)
}

/// A model under a sky and a sun, seen by one camera.
struct Set {
    stage: Stage,
    camera: Entity,
    sun: Entity,
    sky: Handle<Material>,
    scene: Scene,
    animated: Vec<Entity>,
}

impl Set {
    fn new(model: &str, sky: (&str, f32), sun: (Vec3, f32), import: GltfImport) -> Option<Self> {
        let mut stage = Stage::new()?;
        stage
            .renderer
            .resize_surface(SurfaceId::PRIMARY, SIZE.0, SIZE.1);
        let scene = gltf_scene::load(&local_asset(model)).expect("a fetched model");
        let world = stage.world();
        let import = GltfImport {
            cutout_shader: assets(world).handle_by_guid(CUTOUT_SHADER_GUID),
            skeleton: gltf::skeleton(&scene),
            ..import
        };
        let textures: Vec<Handle<Texture>> = scene
            .textures
            .iter()
            .map(|texture| import.texture(texture.clone()).expect("a texture"))
            .map(|texture| add(world, texture))
            .collect();
        let materials: Vec<_> = scene
            .materials
            .iter()
            .map(|material| import.material(material, |index| Some(textures[index])))
            .map(|material| add(world, material))
            .collect();
        let mut animated = Vec::new();
        for mesh in &scene.meshes {
            let asset = import.mesh(mesh.clone());
            let is_animated = asset.skin.is_some();
            let renderer = MeshRendererComponent::builder()
                .mesh(&add(world, asset))
                .material(&materials[mesh.material])
                .build();
            let entity = spawn(world, TransformComponent::default(), renderer);
            if is_animated {
                let animation = AnimationComponent {
                    speed: 0.0,
                    ..Default::default()
                };
                world.add_component(entity, animation).expect("registered");
                animated.push(entity);
            }
        }

        let (panorama, turn) = sky;
        let panorama = AssetLoader::Path(local_asset(panorama));
        let panorama = Texture::new("sky", TextureType::Equirect, panorama).expect("a sky");
        let panorama = add(world, panorama);
        let shader = assets(world)
            .handle_by_name(EQUIRECT_SHADER_PATH)
            .expect("the renderer installed the sky shader");
        let material = sky_material("sky", shader, panorama, 1.0, [1.0; 3], turn);
        let sky = add(world, material);
        spawn(world, TransformComponent::default(), SkyComponent::new(sky));

        let (travel, intensity) = sun;
        let sun = world
            .create_entity()
            .with(look_at_transform(Vec3::ZERO, travel))
            .with(DirectionalLightComponent {
                color: [1.0, 0.95, 0.85],
                intensity,
                casts_shadows: true,
            })
            .build()
            .expect("an entity");
        let camera = world
            .create_entity()
            .with(TransformComponent::default())
            .with(CameraComponent::default())
            .build()
            .expect("an entity");
        Some(Self {
            stage,
            camera,
            sun,
            sky,
            scene,
            animated,
        })
    }

    fn has_uploaded_everything(&mut self) -> bool {
        let Stage { engine, renderer } = &mut self.stage;
        let assets = engine.world().get_resource::<AssetManager>();
        renderer.has_uploaded_everything(assets.expect("registered"))
    }

    fn look_from(&mut self, eye: Vec3, target: Vec3) {
        let world = self.stage.world();
        let place = world.get_component_mut::<TransformComponent>(self.camera);
        *place.expect("a placed camera") = looking_at(eye, target);
    }

    fn save(&mut self, name: &str, options: PipelineOptions) {
        let pipeline = engine_pipeline(options);
        set_pipeline(self.stage.world(), pipeline).expect("a valid pipeline");
        // Hundreds of textures take longer than the frames `settled_picture` waits for.
        while !self.has_uploaded_everything() {
            self.stage.draw();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        self.stage.settled_picture(SurfaceId::PRIMARY).save(name);
    }

    /// Saves the picture that `frames` further frames lead to, for passes that gather over time.
    fn save_after(&mut self, frames: usize, name: &str, options: PipelineOptions) {
        self.save(name, options);
        for _ in 0..frames {
            self.stage.draw();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        self.stage.picture(SurfaceId::PRIMARY).save(name);
    }
}

/// Frames in which the triangles of a whole street are sorted and its probes settle.
const GATHERING_FRAMES: usize = 1000;

const PLAIN: fn() -> PipelineOptions = || PipelineOptions {
    sun_shadow: None,
    ..Default::default()
};

#[test]
#[ignore = "needs local/assets"]
fn helmet() {
    let sky = ("hdri/studio_small_08_1k.hdr", 0.0);
    let sun = (Vec3::new(0.6, -0.5, -0.8), 3.0);
    let model = "gltf/DamagedHelmet.glb";
    let Some(mut set) = Set::new(model, sky, sun, GltfImport::default()) else {
        return;
    };
    set.look_from(Vec3::new(0.6, 0.3, 2.4), Vec3::ZERO);
    set.save("helmet_plain", PLAIN());
    let shadow = PipelineOptions {
        sun_shadow: Some(SunShadowSettings {
            distance: 5.0,
            ..Default::default()
        }),
        ..PLAIN()
    };
    set.save("helmet_shadow", shadow);
    let smooth = PipelineOptions {
        fxaa: Some(FxaaSettings::default()),
        ..shadow
    };
    set.save("helmet_fxaa", smooth);
}

#[test]
#[ignore = "needs local/assets"]
fn fox() {
    let sky = ("hdri/studio_small_08_1k.hdr", 0.0);
    let sun = (Vec3::new(0.6, -1.0, -0.4), 3.0);
    let Some(mut set) = Set::new("gltf/Fox.glb", sky, sun, GltfImport::default()) else {
        return;
    };
    let world = set.stage.world();
    let mut floor = floor_mesh();
    for vertex in Arc::make_mut(&mut floor.vertices) {
        vertex.position = vertex.position.map(|value| value * 40.0);
    }
    let floor = add(world, floor);
    let stone = pbr_material(world, [0.5; 3], 0.8, 0.0, [0.0; 3]);
    let stone = add(world, stone);
    spawn_mesh(world, Vec3::ZERO, floor, stone);
    set.look_from(Vec3::new(190.0, 90.0, 110.0), Vec3::new(0.0, 35.0, 0.0));
    let options = PipelineOptions {
        fxaa: Some(FxaaSettings::default()),
        ..Default::default()
    };
    for (clip, name) in ["fox_survey", "fox_walk", "fox_run"]
        .into_iter()
        .enumerate()
    {
        for &entity in &set.animated {
            let world = set.stage.world();
            let animation = world.get_component_mut::<AnimationComponent>(entity);
            let animation = animation.expect("an animated fox");
            (animation.clip, animation.time) = (clip as u32, 0.3);
        }
        set.save(name, options);
    }
}

#[test]
#[ignore = "needs local/assets"]
fn bistro() {
    let sky = ("hdri/san_giuseppe_bridge_1k.hdr", 111.4);
    let sun = (Vec3::new(-0.45, -0.55, -0.7), 3.0);
    let import = GltfImport {
        max_texture_edge: 512,
        normal_green_points_down: true,
        ..Default::default()
    };
    let Some(mut set) = Set::new("bistro/BistroExterior.gltf", sky, sun, import) else {
        return;
    };
    let eye = Vec3::new(-8.0, 2.0, -11.2);
    let ahead = Vec3::new(-11.2, 2.0, -5.6);
    set.look_from(eye, ahead);
    set.save("bistro_plain", PLAIN());
    let shadow = PipelineOptions {
        ..Default::default()
    };
    set.save("bistro_shadow", shadow);

    // The sizes of the Bistro project's lamps.
    let lamps = gltf::lamps(&set.scene, |material| {
        if material.contains("StringLights") || material.contains("Shopsign") {
            (6.0, 6.0)
        } else {
            (24.0, 12.0)
        }
    });
    let lamps: Vec<Entity> = lamps
        .expect("readable textures")
        .into_iter()
        .map(|(place, light)| spawn(set.stage.world(), place, light))
        .collect();
    set.save("bistro_lamps", shadow);
    let smooth = PipelineOptions {
        fxaa: Some(FxaaSettings::default()),
        ..shadow
    };
    set.save("bistro_fxaa", smooth);
    let focus = PipelineOptions {
        depth_of_field: Some(DepthOfFieldSettings::default()),
        ..smooth
    };
    set.save("bistro_focus", focus);

    let occluded = PipelineOptions {
        ambient_occlusion: Some(AmbientOcclusionSettings::default()),
        ..smooth
    };
    set.save("bistro_occlusion", occluded);
    let mirrored = PipelineOptions {
        reflections: Some(ReflectionsSettings::default()),
        ..occluded
    };
    set.save("bistro_reflections", mirrored);
    let bounced = PipelineOptions {
        global_illumination: Some(GlobalIlluminationSettings::default()),
        ..mirrored
    };
    set.save_after(GATHERING_FRAMES, "bistro_bounced", bounced);
    let probes = PipelineOptions {
        probe_view: true,
        ..bounced
    };
    set.save_after(GATHERING_FRAMES, "bistro_probes", probes);
    for (view, name) in ShadingView::ALL.into_iter().zip([
        "bistro_view_lighting",
        "bistro_view_detail",
        "bistro_view_unlit",
        "bistro_view_lamps",
        "bistro_view_bounced",
    ]) {
        let is_bounced = view == ShadingView::Bounced;
        let shown = if is_bounced { bounced } else { occluded };
        let frames = if is_bounced { GATHERING_FRAMES } else { 0 };
        let options = PipelineOptions {
            shading_view: Some(view),
            ..shown
        };
        set.save_after(frames, name, options);
    }
    let reflections = ReflectionsSettings {
        is_alone: true,
        ..Default::default()
    };
    let reflections_alone = PipelineOptions {
        reflections: Some(reflections),
        ..occluded
    };
    set.save("bistro_view_reflections", reflections_alone);

    let moving = PipelineOptions {
        motion_blur: Some(MotionBlurSettings::default()),
        ..smooth
    };
    set.save("bistro_motion_still", moving);
    let side = (ahead - eye).cross(Vec3::Y).normalize();
    set.look_from(eye, ahead + side * 0.4);
    set.stage.draw();
    let turned = set.stage.picture(SurfaceId::PRIMARY);
    turned.save("bistro_motion_turned");

    set.look_from(eye, ahead);
    let world = set.stage.world();
    let sun = world.get_component_mut::<DirectionalLightComponent>(set.sun);
    sun.expect("a sun").intensity = 0.0;
    set.save("bistro_without_sun", smooth);

    let sky = assets(set.stage.world()).get_mut(set.sky).expect("a sky");
    let exposure = MaterialParameter::Scalar(0.02);
    sky.parameters.insert("sky_exposure".to_owned(), exposure);
    set.save("bistro_night", smooth);
    for lamp in lamps {
        let world = set.stage.world();
        let light = world.get_component_mut::<PointLightComponent>(lamp);
        light.expect("a lamp").casts_shadows = true;
    }
    let shaded = PipelineOptions {
        lamp_shadows: Some(LampShadowSettings {
            atlas_size: 4096,
            fade_seconds: 0.0,
            ..Default::default()
        }),
        ..smooth
    };
    // The tiles of all lamps take a few frames.
    set.save_after(30, "bistro_night_shadows", shaded);
    let bounced = PipelineOptions {
        global_illumination: Some(GlobalIlluminationSettings::default()),
        ..shaded
    };
    set.save_after(GATHERING_FRAMES, "bistro_night_bounced", bounced);
}
