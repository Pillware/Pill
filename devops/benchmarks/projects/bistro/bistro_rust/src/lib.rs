//! Amazon Lumberyard Bistro (Exterior) for PillMark's `flythrough`: the glTF
//! scene read by `pill_assets`, one entity per primitive, a sun, and a camera
//! riding a rail through the streets (see `rail.rs`).

// Standard library
use std::path::{Path, PathBuf};
use std::sync::Arc;

// External crates
use pill_assets::gltf_scene::{
    Scene, SceneImage, SceneMaterial, SceneMesh, SceneTexture, TextureKind,
};
use pill_engine::{pill_project, AssetManager, Engine, Handle, World};
use pill_rendering::{
    AmbientLightComponent, CameraComponent, DirectionalLightComponent, Material, Mesh,
    MeshRendererComponent, MeshVertex, TexelSource, Texture, TextureType, TransformComponent,
};

extern crate self as bistro_rust;

mod rail;

pub use rail::RailState;

/// The glTF inside the asset folder.
const GLTF_FILE: &str = "BistroExterior.gltf";
/// Where the sun shines towards (a low afternoon sun).
const SUN_TRAVEL_DIRECTION: [f32; 3] = [-0.45, -0.55, -0.7];
const SUN_INTENSITY: f32 = 3.0;
const AMBIENT_INTENSITY: f32 = 0.15;

/// Starts loading Bistro: glTF decode on a load thread, then scene, lights and rail camera enter
/// the world a few per frame. First load only; a reload runs [`register`].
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
    engine.world_mut().spawn_load(
        "bistro",
        move |_progress| decode_bistro(started),
        |world, bistro: &mut DecodedBistro| bistro.apply_one(world),
    );
    0
}

/// The half every reload repeats: the rendering types. The loaded scene stays.
pub fn register(engine: &mut Engine) -> u32 {
    pill_rendering::register(engine)
}

/// Bistro as engine data, before any of it is in the world, and how far it
/// has got into the world.
struct DecodedBistro {
    started: std::time::Instant,
    parse_seconds: f32,
    texture_bytes: usize,
    triangles: usize,
    textures: std::vec::IntoIter<Texture>,
    materials: Vec<SceneMaterial>,
    meshes: std::vec::IntoIter<(Mesh, usize)>,
    mesh_count: usize,
    texture_handles: Vec<Handle<Texture>>,
    material_handles: Vec<Handle<Material>>,
    mesh_handles: Vec<(Handle<Mesh>, usize)>,
    entities_spawned: usize,
}

/// Reads the glTF into engine meshes and textures (texels decoded by the renderer at upload).
/// Touches no world, so it runs on the load thread.
fn decode_bistro(started: std::time::Instant) -> Result<DecodedBistro, String> {
    let scene =
        pill_assets::gltf_scene::load(&bistro_folder().join(GLTF_FILE)).map_err(|error| {
            format!("{error} (run devops/benchmarks/projects/bistro/fetch_bistro.py)")
        })?;
    let parse_seconds = started.elapsed().as_secs_f32();

    let max_texture: u32 = std::env::var("PILL_BISTRO_MAX_TEXTURE")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    let triangles: usize = scene.meshes.iter().map(|mesh| mesh.indices.len() / 3).sum();

    let Scene {
        meshes,
        textures,
        materials,
    } = scene;
    let textures = textures
        .into_iter()
        .map(|texture| to_texture(texture, max_texture))
        .collect::<Result<Vec<Texture>, String>>()?;
    let texture_bytes: usize = textures
        .iter()
        .map(|texture| texture.width as usize * texture.height as usize * 4)
        .sum();
    let meshes: Vec<(Mesh, usize)> = meshes
        .into_iter()
        .map(|mesh| {
            let material = mesh.material;
            (to_mesh(mesh), material)
        })
        .collect();
    Ok(DecodedBistro {
        started,
        parse_seconds,
        texture_bytes,
        triangles,
        texture_handles: Vec::with_capacity(textures.len()),
        material_handles: Vec::with_capacity(materials.len()),
        mesh_handles: Vec::with_capacity(meshes.len()),
        mesh_count: meshes.len(),
        textures: textures.into_iter(),
        materials,
        meshes: meshes.into_iter(),
        entities_spawned: 0,
    })
}

impl DecodedBistro {
    /// Adds one texture, material, mesh or entity per call, in that order, then the lights and
    /// rail camera. `Ok(true)` once the whole scene is in.
    fn apply_one(&mut self, world: &mut World) -> Result<bool, String> {
        if self.entities_spawned == 0 {
            let assets = world
                .get_resource_mut::<AssetManager>()
                .ok_or_else(|| "the engine AssetManager resource is missing".to_string())?;
            if let Some(texture) = self.textures.next() {
                self.texture_handles.push(assets.add(texture));
                return Ok(false);
            }
            if let Some(material) = self.materials.get(self.material_handles.len()) {
                let handle = assets.add(to_material(material, &self.texture_handles));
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
        spawn_lights(world)?;
        world
            .create_entity()
            .with(TransformComponent::default())
            .with(CameraComponent::default())
            .build()
            .map_err(|error| error.to_string())?;
        rail::insert_state(world);

        pill_core::info!(
            target: "project",
            meshes = self.mesh_count,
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

/// Scene material → engine material, its textures named by the handles they
/// were added under.
fn to_material(material: &SceneMaterial, texture_handles: &[Handle<Texture>]) -> Material {
    let mut builder = Material::builder(format!("bistro_{}", material.name))
        .color_parameter(
            "pbr_base",
            [
                material.base_color_factor[0],
                material.base_color_factor[1],
                material.base_color_factor[2],
            ],
        )
        .scalar_parameter("pbr_roughness", material.roughness)
        .scalar_parameter("pbr_metallic", material.metallic)
        .color_parameter("pbr_emissive", material.emissive_factor);
    for (slot, texture) in [
        ("base_color", material.base_color),
        ("normal", material.normal),
        ("metallic_roughness", material.metallic_roughness),
        ("emissive", material.emissive),
    ] {
        if let Some(texture) = texture {
            builder = builder.texture(slot, &texture_handles[texture]);
        }
    }
    builder.build()
}

/// CPU mesh → engine mesh; the bitangent follows the glTF tangent's handedness.
fn to_mesh(mesh: SceneMesh) -> Mesh {
    let vertices = mesh
        .vertices
        .iter()
        .map(|vertex| {
            let [tx, ty, tz, handedness] = vertex.tangent;
            let [nx, ny, nz] = vertex.normal;
            MeshVertex {
                position: vertex.position,
                texture_coordinates: vertex.uv,
                normal: vertex.normal,
                tangent: [tx, ty, tz],
                bitangent: [
                    (ny * tz - nz * ty) * handedness,
                    (nz * tx - nx * tz) * handedness,
                    (nx * ty - ny * tx) * handedness,
                ],
            }
        })
        .collect();
    let mut engine_mesh = Mesh::from_data(format!("bistro_{}", mesh.name), vertices, mesh.indices);
    if !mesh.has_tangents {
        engine_mesh.calculate_tangents();
    }
    engine_mesh
}

/// CPU texture → engine texture, decoded at upload: colour stays sRGB,
/// everything else linear.
fn to_texture(texture: SceneTexture, max_texture: u32) -> Result<Texture, String> {
    let texture_type = match texture.kind {
        TextureKind::Color => TextureType::Color,
        TextureKind::Linear | TextureKind::Normal => TextureType::Normal,
    };
    let halvings = halvings(texture.width, texture.height, max_texture);
    let source = BistroTexels {
        image: texture.image,
        halvings,
    };
    Texture::from_source(
        format!("bistro_{}", texture.name),
        texture_type,
        texture.width >> halvings,
        texture.height >> halvings,
        Arc::new(source),
    )
    .map_err(|error| error.to_string())
}

/// A Bistro image, decoded and halved to the size cap when it is uploaded.
#[derive(Debug)]
struct BistroTexels {
    image: SceneImage,
    halvings: u32,
}

impl TexelSource for BistroTexels {
    fn decode(&self) -> Result<Vec<u8>, String> {
        let (mut rgba, mut width, mut height) = self.image.decode()?;
        for _ in 0..self.halvings {
            (rgba, width, height) = halve(&rgba, width, height);
        }
        Ok(rgba)
    }
}

/// How many times a texture is halved for its longer edge to be at most `max`
/// (0 = no cap).
fn halvings(mut width: u32, mut height: u32, max: u32) -> u32 {
    let mut count = 0;
    while max > 0 && width.max(height) > max && width > 1 && height > 1 {
        (width, height) = (width / 2, height / 2);
        count += 1;
    }
    count
}

/// RGBA8 texels at half the size (2×2 box).
fn halve(source: &[u8], source_width: u32, source_height: u32) -> (Vec<u8>, u32, u32) {
    let (width, height) = (source_width / 2, source_height / 2);
    let at = |x: u32, y: u32, channel: u32| {
        u32::from(source[((y * source_width + x) * 4 + channel) as usize])
    };
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            for channel in 0..4 {
                let sum = at(2 * x, 2 * y, channel)
                    + at(2 * x + 1, 2 * y, channel)
                    + at(2 * x, 2 * y + 1, channel)
                    + at(2 * x + 1, 2 * y + 1, channel);
                rgba.push(((sum + 2) / 4) as u8);
            }
        }
    }
    (rgba, width, height)
}

fn spawn_lights(world: &mut World) -> Result<(), String> {
    let travel = glam::Vec3::from_array(SUN_TRAVEL_DIRECTION).normalize();
    world
        .create_entity()
        .with(TransformComponent {
            rotation: glam::Quat::from_rotation_arc(glam::Vec3::NEG_Z, travel).to_array(),
            ..Default::default()
        })
        .with(DirectionalLightComponent {
            color: [1.0, 0.95, 0.85],
            intensity: SUN_INTENSITY,
            casts_shadows: true,
        })
        .build()
        .map_err(|error| error.to_string())?;
    world
        .create_entity()
        .with(AmbientLightComponent {
            color: [0.75, 0.85, 1.0],
            intensity: AMBIENT_INTENSITY,
        })
        .build()
        .map_err(|error| error.to_string())?;
    Ok(())
}

/// The asset folder: `PILL_BISTRO_DIR`, or `<repo>/local/assets/bistro`.
fn bistro_folder() -> PathBuf {
    std::env::var_os("PILL_BISTRO_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(default_asset_folder)
}

/// `<repo>/local/assets/bistro`, found from this project's place in the repo.
fn default_asset_folder() -> PathBuf {
    let source_path = Path::new(env!("CARGO_MANIFEST_DIR")).join(file!());
    source_path
        .ancestors()
        .nth(7)
        .expect("this file lives in devops/benchmarks/projects/bistro/bistro_rust/src")
        .join("local")
        .join("assets")
        .join("bistro")
}
