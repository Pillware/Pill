//! One glTF model under an HDR sky, to check materials and lighting by eye (see the README).
//! # Responsibilities: load the model and the sky (files natively, URLs on the web), light them, orbit with the mouse

// External crates
use glam::{EulerRot, Quat, Vec3};
use pill_assets::gltf_scene::{SceneMaterial, SceneMesh, SceneTexture};
use pill_engine::{
    pill_project, system, AssetManager, Component, Engine, Handle, Input, MouseButton, Query, Res,
    ResMut, Resource, SystemError, World,
};
use pill_rendering::gltf::GltfImport;
use pill_rendering::{
    sky_material, CameraComponent, DirectionalLightComponent, Material, Mesh,
    MeshRendererComponent, Shader, SkyComponent, Texture, TransformComponent, EQUIRECT_SHADER_PATH,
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

/// The model and the panorama, and how much of them is in the world.
struct Files {
    textures: Vec<SceneTexture>,
    materials: Vec<SceneMaterial>,
    meshes: Meshes,
    panorama: Option<Texture>,
    added_materials: Vec<Handle<Material>>,
    low: Vec3,
    high: Vec3,
}

/// The model's meshes in order; the web reads each one as it is taken.
type Meshes = Box<dyn Iterator<Item = Result<SceneMesh, String>> + Send + Sync>;

impl Files {
    fn new(
        textures: Vec<SceneTexture>,
        materials: Vec<SceneMaterial>,
        meshes: Meshes,
        panorama: Texture,
    ) -> Self {
        Self {
            textures,
            materials,
            meshes,
            panorama: Some(panorama),
            added_materials: Vec::new(),
            low: Vec3::MAX,
            high: Vec3::MIN,
        }
    }
}

/// Native: the files `PILL_GLTF` and `PILL_SKY` name, or the defaults under `<repo>/local/assets`.
#[cfg(not(target_arch = "wasm32"))]
mod source {
    // Standard library
    use std::path::{Path, PathBuf};

    // External crates
    use pill_engine::{AssetLoader, World};
    use pill_rendering::TextureType;

    // Internal modules
    use super::{apply_files, Files, Texture};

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

    fn read_files() -> Result<Files, String> {
        let scene = pill_assets::gltf_scene::load(&asset_path("PILL_GLTF", DEFAULT_MODEL))?;
        let sky = AssetLoader::Path(asset_path("PILL_SKY", DEFAULT_SKY));
        let panorama =
            Texture::new("sky", TextureType::Equirect, sky).map_err(|error| error.to_string())?;
        let meshes = Box::new(scene.meshes.into_iter().map(Ok));
        Ok(Files::new(
            scene.textures,
            scene.materials,
            meshes,
            panorama,
        ))
    }

    /// The file the environment variable names, or `default` under `<repo>/local/assets`.
    fn asset_path(variable: &str, default: &str) -> PathBuf {
        if let Some(path) = std::env::var_os(variable) {
            return path.into();
        }
        // `file!()` is absolute when the launcher builds this crate, and then `join` keeps it whole.
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(Path::new(file!()))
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
    use pill_assets::gltf_scene::SceneReader;
    use pill_core::platform::http;
    use pill_engine::World;
    use pill_rendering::TextureType;

    // Internal modules
    use super::{apply_files, Files, Texture};

    const MODEL_URL: &str = "https://raw.githubusercontent.com/KhronosGroup/glTF-Sample-Assets/6927e3f720516e33929f0361d564a2c075f4b3d2/Models/DamagedHelmet/glTF-Binary/DamagedHelmet.glb";
    const SKY_URL: &str =
        "https://dl.polyhaven.org/file/ph-assets/HDRIs/hdr/1k/studio_small_08_1k.hdr";

    /// Downloads the files and decodes the sky on a Web Worker, then parses the model on a load
    /// job.
    pub(super) fn start_load(world: &mut World) {
        world.spawn_load_after(
            "gltf_viewer",
            async {
                let model = http::get(MODEL_URL).await?;
                let sky = http::download(SKY_URL).await?;
                let panorama = Texture::decode_off_thread("sky", TextureType::Equirect, sky)
                    .await
                    .map_err(|error| error.to_string())?;
                Ok((model, panorama))
            },
            |(model, panorama), _progress| open_files(model, panorama),
            apply_files,
        );
    }

    fn open_files(model: Vec<u8>, panorama: Texture) -> Result<Files, String> {
        let mut scene = SceneReader::open(model, |uri| {
            Err(format!(
                "{uri} is a separate file; the web build reads a .glb or embedded data"
            ))
        })?;
        let textures = std::mem::take(&mut scene.textures);
        let materials = std::mem::take(&mut scene.materials);
        Ok(Files::new(textures, materials, Box::new(scene), panorama))
    }
}

/// Adds the textures, materials and sky, then a mesh per call, then the lights and the camera.
fn apply_files(world: &mut World, files: &mut Files) -> Result<bool, String> {
    if let Some(panorama) = files.panorama.take() {
        add_materials(world, files)?;
        spawn_sky(world, panorama)?;
        return Ok(false);
    }
    if let Some(mesh) = files.meshes.next() {
        add_mesh(world, files, mesh?)?;
        return Ok(false);
    }
    world.insert_resource(Orbit::around(files.low, files.high));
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
    Ok(true)
}

fn add_materials(world: &mut World, files: &mut Files) -> Result<(), String> {
    let import = GltfImport::default();
    let textures: Vec<Handle<Texture>> = std::mem::take(&mut files.textures)
        .into_iter()
        .map(|texture| Ok(assets(world)?.add(import.texture(texture)?)))
        .collect::<Result<_, String>>()?;
    files.added_materials = files
        .materials
        .iter()
        .map(|material| {
            let material = import.material(material, |index| Some(textures[index]));
            Ok(assets(world)?.add(material))
        })
        .collect::<Result<_, String>>()?;
    Ok(())
}

fn add_mesh(world: &mut World, files: &mut Files, mesh: SceneMesh) -> Result<(), String> {
    for vertex in &mesh.vertices {
        files.low = files.low.min(vertex.position.into());
        files.high = files.high.max(vertex.position.into());
    }
    let material = files.added_materials[mesh.material];
    let mesh: Handle<Mesh> = assets(world)?.add(GltfImport::default().mesh(mesh));
    let renderer = MeshRendererComponent::builder()
        .mesh(&mesh)
        .material(&material)
        .build();
    spawn(world, TransformComponent::default(), renderer)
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
    /// In front of the box from `low` to `high`, far enough away to see all of it.
    fn around(low: Vec3, high: Vec3) -> Self {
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
