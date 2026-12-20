//! Pictures of Bistro and DamagedHelmet with each effect, saved to look at. Ignored: needs `local/assets`.
//! # Responsibilities: load a glTF as the test projects do, draw it once per look

// Standard library
use std::path::{Path, PathBuf};

// External crates
use glam::{Quat, Vec3};
use pill_assets::gltf_scene::{self, Scene};
use pill_engine::{AssetManager, Entity, Handle};
use pill_renderer_api::{pipeline::set_pipeline, PillRenderer, SurfaceId};
use pill_rendering::gltf::{glowing_meshes, GltfImport};
use pill_rendering::{
    sky_material, AssetLoader, CameraComponent, DirectionalLightComponent, MeshRendererComponent,
    PointLightComponent, SkyComponent, Texture, TextureType, TransformComponent,
    CUTOUT_SHADER_GUID, EQUIRECT_SHADER_PATH,
};
use pill_rendering_core::{
    default_pipeline::{engine_pipeline, PipelineOptions},
    passes::{DepthOfFieldSettings, FxaaSettings, MotionBlurSettings, SunShadowSettings},
};

// Current crate
use crate::windowless_tests::{add, assets, spawn, Stage};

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
    scene: Scene,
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
        for mesh in &scene.meshes {
            let renderer = MeshRendererComponent::builder()
                .mesh(&add(world, import.mesh(mesh.clone())))
                .material(&materials[mesh.material])
                .build();
            spawn(world, TransformComponent::default(), renderer);
        }

        let (panorama, turn) = sky;
        let panorama = AssetLoader::Path(local_asset(panorama));
        let panorama = Texture::new("sky", TextureType::Equirect, panorama).expect("a sky");
        let panorama = add(world, panorama);
        let shader = assets(world)
            .handle_by_name(EQUIRECT_SHADER_PATH)
            .expect("the renderer installed the sky shader");
        let material = sky_material("sky", shader, panorama, 1.0, [1.0; 3], turn);
        let sky = SkyComponent::new(add(world, material));
        spawn(world, TransformComponent::default(), sky);

        let (travel, intensity) = sun;
        let sun = world
            .create_entity()
            .with(TransformComponent {
                rotation: Quat::from_rotation_arc(Vec3::NEG_Z, travel.normalize()).to_array(),
                ..Default::default()
            })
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
            scene,
        })
    }

    fn has_uploaded_everything(&mut self) -> bool {
        let Stage { engine, renderer } = &mut self.stage;
        let assets = engine.world().get_resource::<AssetManager>();
        renderer.has_uploaded_everything(assets.expect("registered"))
    }

    fn look_from(&mut self, eye: Vec3, target: Vec3) {
        let view = glam::camera::rh::view::look_at_mat4(eye, target, Vec3::Y);
        let world = self.stage.world();
        let place = world.get_component_mut::<TransformComponent>(self.camera);
        let place = place.expect("a placed camera");
        place.translation = eye.to_array();
        place.rotation = Quat::from_mat4(&view.inverse()).to_array();
    }

    fn save(&mut self, name: &str, options: PipelineOptions) {
        set_pipeline(self.stage.world(), engine_pipeline(options)).expect("a valid pipeline");
        // Hundreds of textures take longer than the frames `settled_picture` waits for.
        while !self.has_uploaded_everything() {
            self.stage.draw();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        self.stage.settled_picture(SurfaceId::PRIMARY).save(name);
    }
}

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
        sun_shadow: Some(SunShadowSettings {
            map_size: 4096,
            distance: 60.0,
            ..Default::default()
        }),
        ..Default::default()
    };
    set.save("bistro_shadow", shadow);

    let lamps = glowing_meshes(&set.scene).expect("readable textures");
    for lamp in lamps {
        let name = &set.scene.materials[lamp.material].name;
        let is_small = name.contains("StringLights") || name.contains("Shopsign");
        let (intensity, range) = if is_small { (6.0, 6.0) } else { (24.0, 12.0) };
        let place = TransformComponent {
            translation: lamp.position,
            ..Default::default()
        };
        let light = PointLightComponent {
            color: lamp.color,
            intensity,
            range,
        };
        spawn(set.stage.world(), place, light);
    }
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
}
