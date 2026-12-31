//! One glTF model under an HDR sky, to check materials and lighting by eye (see the README).
//! # Responsibilities: load the model and the sky (files natively, URLs on the web), light them, orbit with the mouse

// External crates
use glam::{EulerRot, Quat, Vec3};
use pill_assets::gltf_scene::Scene;
use pill_engine::{
    pill_project, system, AssetLoader, AssetManager, Component, Engine, Handle, Input, MouseButton,
    Query, Res, ResMut, Resource, SystemError, World,
};
use pill_rendering::gltf::GltfImport;
use pill_rendering::{
    sky_material, CameraComponent, DirectionalLightComponent, Material, Mesh,
    MeshRendererComponent, Shader, SkyComponent, Texture, TextureType, TransformComponent,
    EQUIRECT_SHADER_PATH,
};

extern crate self as gltf_viewer_rust;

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

/// Starts loading the model and the sky. Reloads run [`register`].
#[pill_project(register = register)]
pub fn init(engine: &mut Engine) -> u32 {
    source::start_load(engine.world_mut());
    0
}

/// The half every reload repeats: the rendering types. The loaded scene stays.
pub fn register(engine: &mut Engine) -> u32 {
    pill_rendering::register(engine)
}

/// The model and the panorama, read but not in the world yet.
struct Files {
    scene: Scene,
    panorama: Texture,
}

/// Native: the files `PILL_GLTF` and `PILL_SKY` name, or the defaults under `<repo>/local/assets`.
#[cfg(not(target_arch = "wasm32"))]
mod source {
    // Standard library
    use std::path::{Path, PathBuf};

    // External crates
    use pill_engine::{AssetLoader, World};

    // Internal modules
    use super::{apply_files, files, Files};

    const DEFAULT_MODEL: &str = "gltf/DamagedHelmet.glb";
    const DEFAULT_SKY: &str = "hdri/studio_small_08_1k.hdr";

    /// Reads and decodes the files on a load thread.
    pub(super) fn start_load(world: &mut World) {
        world.spawn_load(
            "gltf_viewer",
            |_progress| {
                read_files().map_err(|error| {
                    format!("{error} (run devops/benchmarks/projects/gltf_viewer/fetch_assets.py)")
                })
            },
            apply_files,
        );
    }

    fn read_files() -> Result<Option<Files>, String> {
        let scene = pill_assets::gltf_scene::load(&asset_path("PILL_GLTF", DEFAULT_MODEL))?;
        files(
            scene,
            AssetLoader::Path(asset_path("PILL_SKY", DEFAULT_SKY)),
        )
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
            .expect(
                "this file lives in devops/benchmarks/projects/gltf_viewer/gltf_viewer_rust/src",
            )
            .join("local/assets")
            .join(default)
    }
}

/// The web: the files at two URLs, whose hosts send `access-control-allow-origin: *`.
#[cfg(target_arch = "wasm32")]
mod source {
    // External crates
    use pill_core::platform::http;
    use pill_engine::{AssetLoader, World};

    // Internal modules
    use super::{apply_files, files, Files};

    const MODEL_URL: &str = "https://raw.githubusercontent.com/KhronosGroup/glTF-Sample-Assets/6927e3f720516e33929f0361d564a2c075f4b3d2/Models/DamagedHelmet/glTF-Binary/DamagedHelmet.glb";
    const SKY_URL: &str =
        "https://dl.polyhaven.org/file/ph-assets/HDRIs/hdr/1k/studio_small_08_1k.hdr";

    /// Downloads the files on the browser's event loop, then decodes them on a load job.
    pub(super) fn start_load(world: &mut World) {
        world.spawn_load_after(
            "gltf_viewer",
            async { Ok((http::get(MODEL_URL).await?, http::get(SKY_URL).await?)) },
            |(model, sky), _progress| parse_files(&model, sky),
            apply_files,
        );
    }

    fn parse_files(model: &[u8], sky: Vec<u8>) -> Result<Option<Files>, String> {
        let scene = pill_assets::gltf_scene::parse(model, |uri| {
            Err(format!(
                "{uri} is a separate file; the web build reads a .glb or embedded data"
            ))
        })?;
        files(scene, AssetLoader::Bytes(sky.into_boxed_slice()))
    }
}

fn files(scene: Scene, sky: AssetLoader) -> Result<Option<Files>, String> {
    let panorama =
        Texture::new("sky", TextureType::Equirect, sky).map_err(|error| error.to_string())?;
    Ok(Some(Files { scene, panorama }))
}

fn apply_files(world: &mut World, files: &mut Option<Files>) -> Result<bool, String> {
    match files.take() {
        Some(files) => build_scene(world, files).map(|()| true),
        None => Ok(true),
    }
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
    let import = GltfImport::default();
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
        let mesh: Handle<Mesh> = assets(world)?.add(import.mesh(mesh));
        let renderer = MeshRendererComponent::builder()
            .mesh(&mesh)
            .material(&material)
            .build();
        spawn(world, TransformComponent::default(), renderer)?;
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
