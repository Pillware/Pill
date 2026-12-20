//! One glTF model under an HDR sky, to check materials and lighting by eye (see the README).
//! # Responsibilities: load `PILL_GLTF` and `PILL_SKY`, light them, orbit with the mouse

// Standard library
use std::path::{Path, PathBuf};

// External crates
use glam::{EulerRot, Quat, Vec3};
use pill_assets::gltf_scene::Scene;
use pill_engine::{
    pill_project, system, AssetLoader, AssetManager, Component, Engine, Handle, Input, KeyCode,
    MouseButton, Query, Res, ResMut, Resource, SystemError, World,
};
use pill_renderer_api::pipeline::ActivePipeline;
use pill_rendering::gltf::{self, GltfImport};
use pill_rendering::{
    sky_material, AnimationComponent, CameraComponent, DirectionalLightComponent, Material, Mesh,
    MeshRendererComponent, Shader, SkyComponent, Texture, TextureType, TransformComponent,
    CUTOUT_SHADER_GUID, EQUIRECT_SHADER_PATH, TRANSLUCENT_SHADER_GUID,
};
use pill_rendering_core::default_pipeline::{engine_pipeline, PipelineOptions};
use pill_rendering_core::passes::FxaaSettings;

extern crate self as gltf_viewer_rust;

const DEFAULT_MODEL: &str = "gltf/DamagedHelmet.glb";
const DEFAULT_SKY: &str = "hdri/studio_small_08_1k.hdr";

/// Travel direction, colour and intensity of each light: a key from the upper left, a cool
/// rim from behind, and a weak one from straight above.
const LIGHTS: [([f32; 3], [f32; 3], f32); 3] = [
    ([0.38, -0.38, -0.84], [1.0, 0.98, 0.95], 2.2),
    ([-0.50, 0.50, 0.71], [0.6, 0.65, 1.0], 0.8),
    ([0.0, -1.0, 0.0], [0.8, 0.8, 0.8], 0.3),
];

/// Camera distance in multiples of the model's bounding radius.
const START_DISTANCE: f32 = 1.6;
const ORBIT_DEGREES_PER_PIXEL: f32 = 0.3;
const MAX_PITCH_DEGREES: f32 = 85.0;
const ZOOM_PER_LINE: f32 = 0.9;
/// Touchpad pixels that zoom as much as one wheel line.
const PIXELS_PER_LINE: f32 = 50.0;
/// The near and far planes in multiples of the camera distance, since models range from
/// millimetres to metres.
const NEAR_PER_DISTANCE: f32 = 0.01;
const FAR_PER_DISTANCE: f32 = 100.0;

/// Where the camera stands around the model.
struct Orbit {
    centre: Vec3,
    distance: f32,
    yaw_degrees: f32,
    pitch_degrees: f32,
}

impl Resource for Orbit {}

/// The names of the model's clips.
struct Clips(Vec<String>);

impl Resource for Clips {}

/// Whether the picture's edges are smoothed.
#[derive(Default)]
struct SmoothEdges(bool);

impl Resource for SmoothEdges {}

/// Starts loading the model and the sky on a load thread. Reloads run [`register`].
#[pill_project(register = register)]
pub fn init(engine: &mut Engine) -> u32 {
    engine.world_mut().spawn_load(
        "gltf_viewer",
        |_progress| {
            read_files().map_err(|error| {
                format!("{error} (run devops/benchmarks/projects/gltf_viewer/fetch_assets.py)")
            })
        },
        |world, files: &mut Option<Files>| match files.take() {
            Some(files) => build_scene(world, files).map(|()| true),
            None => Ok(true),
        },
    );
    0
}

/// The half every reload repeats: the rendering types and the choice of pipeline. The loaded
/// scene stays.
pub fn register(engine: &mut Engine) -> u32 {
    let world = engine.world_mut();
    world.insert_resource(SmoothEdges::default());
    world.insert_resource(ActivePipeline::default());
    pill_rendering::register(engine)
}

/// The model and the panorama, read but not in the world yet.
struct Files {
    scene: Scene,
    panorama: Texture,
}

fn read_files() -> Result<Option<Files>, String> {
    let scene = pill_assets::gltf_scene::load(&asset_path("PILL_GLTF", DEFAULT_MODEL))?;
    let loader = AssetLoader::Path(asset_path("PILL_SKY", DEFAULT_SKY));
    let panorama =
        Texture::new("sky", TextureType::Equirect, loader).map_err(|error| error.to_string())?;
    Ok(Some(Files { scene, panorama }))
}

fn build_scene(world: &mut World, files: Files) -> Result<(), String> {
    world.insert_resource(Orbit::around(&files.scene));
    spawn_model(world, files.scene)?;
    spawn_sky(world, files.panorama)?;
    for (travel, color, intensity) in LIGHTS {
        let travel = Vec3::from(travel).normalize();
        spawn(
            world,
            TransformComponent {
                rotation: Quat::from_rotation_arc(Vec3::NEG_Z, travel).to_array(),
                ..Default::default()
            },
            DirectionalLightComponent {
                color,
                intensity,
                casts_shadows: false,
            },
        )?;
    }
    spawn(
        world,
        TransformComponent::default(),
        CameraComponent::default(),
    )?;
    pill_core::info!(target: "project", "[gltf_viewer] loaded");
    Ok(())
}

fn spawn_model(world: &mut World, scene: Scene) -> Result<(), String> {
    let import = GltfImport {
        cutout_shader: assets(world)?.handle_by_guid(CUTOUT_SHADER_GUID),
        translucent_shader: assets(world)?.handle_by_guid(TRANSLUCENT_SHADER_GUID),
        skeleton: gltf::skeleton(&scene),
        ..Default::default()
    };
    let clips = scene.clips.iter().map(|clip| clip.name.clone());
    world.insert_resource(Clips(clips.collect()));
    let textures: Vec<Handle<Texture>> = scene
        .textures
        .into_iter()
        .map(|texture| Ok(assets(world)?.add(import.texture(texture)?)))
        .collect::<Result<_, String>>()?;
    let materials: Vec<Handle<Material>> = scene
        .materials
        .iter()
        .map(|material| {
            let material = import.material(material, |index| Some(textures[index]));
            Ok(assets(world)?.add(material))
        })
        .collect::<Result<_, String>>()?;
    for mesh in scene.meshes {
        let material = materials[mesh.material];
        let mesh = import.mesh(mesh);
        let is_animated = mesh.skin.is_some();
        let mesh: Handle<Mesh> = assets(world)?.add(mesh);
        let renderer = MeshRendererComponent::builder()
            .mesh(&mesh)
            .material(&material)
            .build();
        let model = world.create_entity().with(TransformComponent::default());
        let model = model.with(renderer);
        let model = if is_animated {
            model.with(AnimationComponent::default())
        } else {
            model
        };
        model.build().map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn spawn_sky(world: &mut World, panorama: Texture) -> Result<(), String> {
    let assets = assets(world)?;
    let shader = assets
        .handle_by_name::<Shader>(EQUIRECT_SHADER_PATH)
        .ok_or("no renderer installed the panorama sky shader")?;
    let panorama = assets.add(panorama);
    let material = assets.add(sky_material("sky", shader, panorama, 1.0, [1.0; 3], 0.0));
    spawn(
        world,
        TransformComponent::default(),
        SkyComponent::new(material),
    )
}

/// Turns and moves the camera around the model with the mouse.
#[system(name = "gltf_viewer_orbit", order = 510)]
pub(crate) fn orbit_system(
    input: Res<Input>,
    mut orbit: ResMut<Orbit>,
    mut cameras: Query<(&mut TransformComponent, &mut CameraComponent)>,
) -> Result<(), SystemError> {
    let (Some(input), Some(mut orbit)) = (input.get(), orbit.get_mut()) else {
        return Ok(());
    };
    if input.mouse_button_held(MouseButton::Left) {
        let moved = input.mouse_delta();
        orbit.yaw_degrees -= moved.x * ORBIT_DEGREES_PER_PIXEL;
        orbit.pitch_degrees = (orbit.pitch_degrees - moved.y * ORBIT_DEGREES_PER_PIXEL)
            .clamp(-MAX_PITCH_DEGREES, MAX_PITCH_DEGREES);
    }
    let lines = input.scroll_lines().y + input.scroll_pixels().y / PIXELS_PER_LINE;
    orbit.distance *= ZOOM_PER_LINE.powf(lines);
    let rotation = Quat::from_euler(
        EulerRot::YXZ,
        orbit.yaw_degrees.to_radians(),
        orbit.pitch_degrees.to_radians(),
        0.0,
    );
    for (mut transform, mut camera) in cameras.iter_mut() {
        camera.near = orbit.distance * NEAR_PER_DISTANCE;
        camera.far = orbit.distance * FAR_PER_DISTANCE;
        transform.translation = (orbit.centre + rotation * Vec3::Z * orbit.distance).to_array();
        transform.rotation = rotation.to_array();
    }
    Ok(())
}

/// Plays the model's next clip when C goes down.
#[system(name = "gltf_viewer_clip", order = 512)]
pub(crate) fn clip_system(
    input: Res<Input>,
    clips: Res<Clips>,
    mut animations: Query<&mut AnimationComponent>,
) -> Result<(), SystemError> {
    let (Some(input), Some(clips)) = (input.get(), clips.get()) else {
        return Ok(());
    };
    if clips.0.is_empty() || !input.key_pressed(KeyCode::KeyC) {
        return Ok(());
    }
    for mut animation in animations.iter_mut() {
        animation.clip = (animation.clip + 1) % clips.0.len() as u32;
        animation.time = 0.0;
        let name = &clips.0[animation.clip as usize];
        pill_core::info!(target: "project", "[gltf_viewer] plays {name}");
    }
    Ok(())
}

/// Smooths the picture's edges, or stops, when X goes down.
#[system(name = "gltf_viewer_smooth_edges", order = 511)]
pub(crate) fn smooth_edges_system(
    input: Res<Input>,
    mut smooth: ResMut<SmoothEdges>,
    mut active: ResMut<ActivePipeline>,
) -> Result<(), SystemError> {
    let (Some(input), Some(mut smooth), Some(mut active)) =
        (input.get(), smooth.get_mut(), active.get_mut())
    else {
        return Ok(());
    };
    if !input.key_pressed(KeyCode::KeyX) {
        return Ok(());
    }
    smooth.0 = !smooth.0;
    let pipeline = engine_pipeline(PipelineOptions {
        fxaa: smooth.0.then(FxaaSettings::default),
        ..Default::default()
    });
    if let Err(error) = active.set(pipeline) {
        pill_core::error!(target: "project", "the pipeline is refused: {error}");
    }
    Ok(())
}

impl Orbit {
    /// In front of `scene`, far enough away to see all of it.
    fn around(scene: &Scene) -> Self {
        let positions = scene
            .meshes
            .iter()
            .flat_map(|mesh| &mesh.vertices)
            .map(|vertex| Vec3::from(vertex.position));
        let (low, high) = positions.fold((Vec3::MAX, Vec3::MIN), |(low, high), position| {
            (low.min(position), high.max(position))
        });
        Self {
            centre: (low + high) / 2.0,
            distance: (high - low).length() / 2.0 * START_DISTANCE,
            yaw_degrees: 0.0,
            pitch_degrees: 0.0,
        }
    }
}

fn spawn(
    world: &mut World,
    transform: TransformComponent,
    component: impl Component,
) -> Result<(), String> {
    world
        .create_entity()
        .with(transform)
        .with(component)
        .build()
        .map(|_| ())
        .map_err(|error| error.to_string())
}

fn assets(world: &mut World) -> Result<&mut AssetManager, String> {
    world
        .get_resource_mut::<AssetManager>()
        .ok_or_else(|| "the engine AssetManager resource is missing".to_string())
}

/// The file the environment variable names, or `default` under `<repo>/local/assets`.
fn asset_path(variable: &str, default: &str) -> PathBuf {
    if let Some(path) = std::env::var_os(variable) {
        return path.into();
    }
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(file!())
        .ancestors()
        .nth(7)
        .expect("this file lives in devops/benchmarks/projects/gltf_viewer/gltf_viewer_rust/src")
        .join("local/assets")
        .join(default)
}
