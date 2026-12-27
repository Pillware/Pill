//! Amazon Lumberyard Bistro (Exterior) for PillMark's `flythrough`, read by `pill_assets`.
//! # Responsibilities: one entity per primitive, sun, sky and lamps, which the other files move

//! # Responsibilities: decode the scene, spawn its entities, lights and camera rail.

// Standard library
use std::path::{Path, PathBuf};

// External crates
use pill_assets::gltf_scene::{Scene, SceneMaterial};
use pill_engine::{pill_project, AssetLoader, AssetManager, Engine, Handle, World};
use pill_rendering::gltf::{self, GltfImport};
use pill_rendering::{
    sky_material, AmbientLightComponent, CameraComponent, DirectionalLightComponent, Material,
    Mesh, MeshRendererComponent, PointLightComponent, Shader, SkyComponent, Texture, TextureType,
    TransformComponent, WetnessComponent, CUTOUT_SHADER_GUID, EQUIRECT_SHADER_PATH,
    TRANSLUCENT_SHADER_GUID,
};

extern crate self as bistro_rust;

mod fly;
mod hour;
mod look;
mod panel;
mod rail;
mod swap;

use hour::NightLamp;
pub use rail::RailState;

/// The glTF inside the asset folder.
const GLTF_FILE: &str = "BistroExterior.gltf";
/// Intensity and range of a lamp, and of string lights and shop signs.
const LAMP: (f32, f32) = (24.0, 12.0);
const SMALL_LAMP: (f32, f32) = (6.0, 6.0);
/// The flat fill of a run without a sky.
const AMBIENT_INTENSITY: f32 = 0.15;
/// The sky when `PILL_BISTRO_SKY` is unset: an outdoor street, by its Poly Haven name.
const DEFAULT_SKY: &str = "san_giuseppe_bridge";
/// Turns [`DEFAULT_SKY`] until its sun stands in the north of the scene.
const DEFAULT_SKY_ROTATION_DEGREES: f32 = 258.7;

/// Adds the camera, so frames draw from the start, and starts loading Bistro: glTF decode on a
/// load thread, then scene and lights enter the world a few per frame. Reloads run [`register`].
#[pill_project(register = register)]
pub fn init(engine: &mut Engine) -> u32 {
    let started = std::time::Instant::now();
    let gltf_path = bistro_folder().join(GLTF_FILE);
    if !gltf_path.is_file() {
        pill_core::error!(
            target: "project",
            "{} is missing (run devops/benchmarks/projects/bistro/fetch_bistro.py)",
            gltf_path.display()
        );
        return 1;
    }
    let world = engine.world_mut();
    let camera = world
        .create_entity()
        .with(TransformComponent::default())
        .with(CameraComponent::default())
        .build();
    if let Err(error) = camera {
        pill_core::error!(target: "project", "camera creation failed: {error}");
        return 1;
    }
    world.spawn_load(
        "bistro",
        move |_progress| decode_bistro(started),
        |world, bistro: &mut DecodedBistro| bistro.apply_one(world),
    );
    0
}

/// The half every reload repeats: the rendering types, the pipeline and the panel, which a run of
/// PillMark goes without. The loaded scene stays.
pub fn register(engine: &mut Engine) -> u32 {
    if let Err(error) = look::insert_state(engine.world_mut()) {
        pill_core::error!(target: "project", "the pipeline is refused: {error}");
        return 1;
    }
    if env_seconds(rail::RIDE_SECONDS_VARIABLE).is_none() {
        pill_project_ui::install(engine);
    }
    pill_rendering::register(engine)
}

/// Bistro as engine data, before any of it is in the world, and how far it
/// has got into the world.
struct DecodedBistro {
    started: std::time::Instant,
    import: GltfImport,
    parse_seconds: f32,
    texture_bytes: usize,
    triangles: usize,
    textures: std::vec::IntoIter<Texture>,
    materials: Vec<SceneMaterial>,
    meshes: std::vec::IntoIter<(Mesh, usize)>,
    mesh_count: usize,
    lamps: Vec<(TransformComponent, PointLightComponent)>,
    texture_handles: Vec<Handle<Texture>>,
    material_handles: Vec<Handle<Material>>,
    mesh_handles: Vec<(Handle<Mesh>, usize)>,
    entities_spawned: usize,
    panorama: Option<Panorama>,
    sky: Option<hour::Sky>,
    swap_at_seconds: Option<f32>,
}

/// A sky's picture, and how far it is turned for a sun in the north.
struct Panorama {
    texture: Texture,
    rotation_degrees: f32,
}

/// Reads the glTF into engine meshes and textures (texels decoded by the renderer at upload).
/// Touches no world, so it runs on the load thread.
fn decode_bistro(started: std::time::Instant) -> Result<DecodedBistro, String> {
    let scene =
        pill_assets::gltf_scene::load(&bistro_folder().join(GLTF_FILE)).map_err(|error| {
            format!("{error} (run devops/benchmarks/projects/bistro/fetch_bistro.py)")
        })?;
    let parse_seconds = started.elapsed().as_secs_f32();

    let import = GltfImport {
        name_prefix: "bistro_".to_string(),
        max_texture_edge: std::env::var("PILL_BISTRO_MAX_TEXTURE")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(0),
        normal_green_points_down: true,
        ..Default::default()
    };
    let lamps = gltf::lamps(&scene, lamp_power)?;
    let triangles: usize = scene.meshes.iter().map(|mesh| mesh.indices.len() / 3).sum();

    let Scene {
        meshes,
        textures,
        materials,
        ..
    } = scene;
    let textures = textures
        .into_iter()
        .map(|texture| import.texture(texture))
        .collect::<Result<Vec<Texture>, String>>()?;
    let texture_bytes: usize = textures.iter().map(level0_bytes).sum();
    let meshes: Vec<(Mesh, usize)> = meshes
        .into_iter()
        .map(|mesh| {
            let material = mesh.material;
            (import.mesh(mesh), material)
        })
        .collect();
    let panorama = load_sky();
    Ok(DecodedBistro {
        started,
        import,
        parse_seconds,
        texture_bytes,
        triangles,
        texture_handles: Vec::with_capacity(textures.len()),
        material_handles: Vec::with_capacity(materials.len()),
        mesh_handles: Vec::with_capacity(meshes.len()),
        mesh_count: meshes.len(),
        lamps,
        textures: textures.into_iter(),
        materials,
        meshes: meshes.into_iter(),
        entities_spawned: 0,
        panorama,
        sky: None,
        swap_at_seconds: env_seconds("PILL_BISTRO_SWAP_AT_S"),
    })
}

impl DecodedBistro {
    /// Adds the sky, so its light is built while the rest uploads, then one texture, material,
    /// mesh or entity per call, then the lights, the cameras and the swap. `Ok(true)` when done.
    fn apply_one(&mut self, world: &mut World) -> Result<bool, String> {
        if let Some(panorama) = self.panorama.take() {
            self.sky = Some(spawn_sky(world, panorama)?);
            return Ok(false);
        }
        if self.entities_spawned == 0 {
            let assets = world
                .get_resource_mut::<AssetManager>()
                .ok_or_else(|| "the engine AssetManager resource is missing".to_string())?;
            self.import.cutout_shader = assets.handle_by_guid(CUTOUT_SHADER_GUID);
            self.import.translucent_shader = assets.handle_by_guid(TRANSLUCENT_SHADER_GUID);
            if let Some(texture) = self.textures.next() {
                self.texture_handles.push(assets.add(texture));
                return Ok(false);
            }
            if let Some(material) = self.materials.get(self.material_handles.len()) {
                let texture_handles = &self.texture_handles;
                let handle = assets.add(
                    self.import
                        .material(material, |index| Some(texture_handles[index])),
                );
                self.material_handles.push(handle);
                return Ok(false);
            }
            if let Some((mesh, material)) = self.meshes.next() {
                self.mesh_handles.push((assets.add(mesh), material));
                return Ok(false);
            }
        }
        if let Some((mesh, material)) = self.mesh_handles.get(self.entities_spawned) {
            world
                .create_entity()
                .with(TransformComponent::default())
                .with(
                    MeshRendererComponent::builder()
                        .mesh(mesh)
                        .material(&self.material_handles[*material])
                        .build(),
                )
                .build()
                .map_err(|error| error.to_string())?;
            self.entities_spawned += 1;
            return Ok(false);
        }
        spawn_lights(world, self.sky.is_some())?;
        for (seed, (place, light)) in self.lamps.iter().enumerate() {
            let lamp = NightLamp {
                intensity: light.intensity,
                seed: seed as u32,
            };
            let light = PointLightComponent {
                intensity: 0.0,
                casts_shadows: true,
                ..*light
            };
            let lamp = world.create_entity().with(*place).with(light).with(lamp);
            lamp.build().map_err(|error| error.to_string())?;
        }
        let materials = self.materials.iter().zip(&self.material_handles);
        let glowing = materials
            .filter(|(material, _)| material.emissive_factor != [0.0; 3])
            .map(|(material, handle)| (*handle, material.emissive_factor));
        hour::insert_state(world, self.sky, glowing.collect());
        rail::insert_state(world);
        fly::insert_state(world);
        if let Some(at_seconds) = self.swap_at_seconds {
            let materials = self
                .materials
                .iter()
                .cloned()
                .zip(self.material_handles.iter().copied())
                .collect();
            swap::insert_state(
                world,
                at_seconds,
                self.import.clone(),
                self.texture_handles.clone(),
                materials,
            );
        }

        pill_core::info!(
            target: "project",
            meshes = self.mesh_count,
            lamps = self.lamps.len(),
            materials = self.materials.len(),
            textures = self.texture_handles.len(),
            triangles = self.triangles,
            texture_megabytes = self.texture_bytes / 1_000_000,
            parse_seconds = self.parse_seconds,
            total_seconds = self.started.elapsed().as_secs_f32(),
            "[bistro] loaded"
        );
        Ok(true)
    }
}

/// Intensity and range of the lamp in a mesh of this material.
fn lamp_power(material: &str) -> (f32, f32) {
    if material.contains("StringLights") || material.contains("Shopsign") {
        SMALL_LAMP
    } else {
        LAMP
    }
}

/// The RGBA8 bytes of `texture`'s level 0.
fn level0_bytes(texture: &Texture) -> usize {
    texture.width as usize * texture.height as usize * 4
}

/// A positive number of seconds from the environment variable `name`.
fn env_seconds(name: &str) -> Option<f32> {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse::<f32>().ok())
        .filter(|seconds| *seconds > 0.0)
}

/// The panorama `PILL_BISTRO_SKY` names, or `None` for `none` and for one that does not load.
fn load_sky() -> Option<Panorama> {
    let name = std::env::var("PILL_BISTRO_SKY").unwrap_or_else(|_| DEFAULT_SKY.to_string());
    if name == "none" {
        return None;
    }
    let path = assets_folder().join(format!("hdri/{name}_1k.hdr"));
    let loader = AssetLoader::Path(path);
    match Texture::new("bistro_sky", TextureType::Equirect, loader) {
        Ok(texture) => Some(Panorama {
            texture,
            rotation_degrees: if name == DEFAULT_SKY {
                DEFAULT_SKY_ROTATION_DEGREES
            } else {
                0.0
            },
        }),
        Err(error) => {
            pill_core::warn!(
                target: "project",
                "no sky: {error} (run devops/benchmarks/projects/gltf_viewer/fetch_assets.py)"
            );
            None
        }
    }
}

fn spawn_sky(world: &mut World, panorama: Panorama) -> Result<hour::Sky, String> {
    let assets = world
        .get_resource_mut::<AssetManager>()
        .ok_or("the engine AssetManager resource is missing")?;
    let shader = assets
        .handle_by_name::<Shader>(EQUIRECT_SHADER_PATH)
        .ok_or("no renderer installed the panorama sky shader")?;
    let texture = assets.add(panorama.texture);
    let [_, azimuth, .., exposure, _night] = hour::light_at(hour::START);
    let material = assets.add(sky_material(
        "bistro_sky",
        shader,
        texture,
        exposure,
        [1.0; 3],
        panorama.rotation_degrees - azimuth,
    ));
    let sky = world.create_entity().with(SkyComponent::new(material));
    sky.build().map_err(|error| error.to_string())?;
    Ok(hour::Sky {
        material,
        rotation: panorama.rotation_degrees,
    })
}

/// The sun, the rain, and the flat fill when no sky lights the scene.
fn spawn_lights(world: &mut World, has_sky: bool) -> Result<(), String> {
    let sun = DirectionalLightComponent {
        casts_shadows: true,
        ..Default::default()
    };
    let place = TransformComponent::default();
    let sun = world.create_entity().with(place).with(sun);
    sun.build().map_err(|error| error.to_string())?;
    let rain = world.create_entity().with(WetnessComponent::default());
    rain.build().map_err(|error| error.to_string())?;
    if has_sky {
        return Ok(());
    }
    let fill = AmbientLightComponent {
        color: [0.75, 0.85, 1.0],
        intensity: AMBIENT_INTENSITY,
    };
    let fill = world.create_entity().with(fill).build();
    fill.map(|_| ()).map_err(|error| error.to_string())
}

/// Bistro's folder: `PILL_BISTRO_DIR`, or `<repo>/local/assets/bistro`.
fn bistro_folder() -> PathBuf {
    std::env::var_os("PILL_BISTRO_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| assets_folder().join("bistro"))
}

/// `<repo>/local/assets`, found from this project's place in the repo.
fn assets_folder() -> PathBuf {
    let source_path = Path::new(env!("CARGO_MANIFEST_DIR")).join(file!());
    source_path
        .ancestors()
        .nth(7)
        .expect("this file lives in devops/benchmarks/projects/bistro/bistro_rust/src")
        .join("local")
        .join("assets")
}
