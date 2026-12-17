//! Amazon Lumberyard Bistro (Exterior) for PillMark's `flythrough`: the glTF
//! scene read by `pill_assets`, one entity per primitive, a sun, and a camera
//! riding a rail through the streets (see `rail.rs`).

// Standard library
use std::path::{Path, PathBuf};

// External crates
use pill_assets::gltf_scene::{Scene, SceneMesh, SceneTexture, TextureKind};
use pill_engine::{pill_project, AssetManager, Engine, Handle, World};
use pill_rendering::{
    AmbientLightComponent, CameraComponent, DirectionalLightComponent, Material, Mesh, MeshRendererComponent,
    MeshVertex, Texture, TextureType, TransformComponent,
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

/// Loads Bistro and spawns it, the sun, the fill light and the rail camera.
#[pill_project]
pub fn init(engine: &mut Engine) -> u32 {
    pill_rendering::register(engine);
    let world = engine.world_mut();
    match load_bistro(world) {
        Ok(()) => 0,
        Err(error) => {
            pill_engine::tracing::error!("[bistro] {error}");
            1
        }
    }
}

fn load_bistro(world: &mut World) -> Result<(), String> {
    let started = std::time::Instant::now();
    let folder = std::env::var_os("PILL_BISTRO_DIR").map(PathBuf::from).unwrap_or_else(default_asset_folder);
    let mut scene = pill_assets::gltf_scene::load(&folder.join(GLTF_FILE))
        .map_err(|error| format!("{error} (run devops/benchmarks/projects/bistro/fetch_bistro.py)"))?;
    let parsed = started.elapsed();

    let max_texture: u32 = std::env::var("PILL_BISTRO_MAX_TEXTURE").ok().and_then(|value| value.parse().ok()).unwrap_or(0);
    for texture in &mut scene.textures {
        shrink_to(texture, max_texture);
    }
    let texture_bytes: usize = scene.textures.iter().map(|texture| texture.rgba.len()).sum();
    let triangles: usize = scene.meshes.iter().map(|mesh| mesh.indices.len() / 3).sum();
    let counts = (scene.meshes.len(), scene.materials.len(), scene.textures.len());

    let Scene {
        meshes,
        textures,
        materials,
    } = scene;
    let (mesh_handles, material_handles) = {
        let assets = world
            .get_resource_mut::<AssetManager>()
            .ok_or_else(|| "the engine AssetManager resource is missing".to_string())?;
        let texture_handles = textures
            .into_iter()
            .map(|texture| to_texture(texture).map(|texture| assets.add(texture)))
            .collect::<Result<Vec<Handle<Texture>>, String>>()?;
        let material_handles: Vec<Handle<Material>> = materials
            .iter()
            .map(|material| {
                let mut builder = Material::builder(format!("bistro_{}", material.name))
                    .color_parameter("pbr_base", [
                        material.base_color_factor[0],
                        material.base_color_factor[1],
                        material.base_color_factor[2],
                    ])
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
                assets.add(builder.build())
            })
            .collect();
        let mesh_handles: Vec<(Handle<Mesh>, usize)> = meshes
            .into_iter()
            .map(|mesh| {
                let material = mesh.material;
                (assets.add(to_mesh(mesh)), material)
            })
            .collect();
        (mesh_handles, material_handles)
    };

    for (mesh, material) in &mesh_handles {
        world
            .create_entity()
            .with(TransformComponent::default())
            .with(MeshRendererComponent::builder().mesh(mesh).material(&material_handles[*material]).build())
            .build()
            .map_err(|error| error.to_string())?;
    }
    spawn_lights(world)?;
    world
        .create_entity()
        .with(TransformComponent::default())
        .with(CameraComponent::default())
        .build()
        .map_err(|error| error.to_string())?;
    rail::insert_state(world);

    pill_engine::tracing::info!(
        meshes = counts.0,
        materials = counts.1,
        textures = counts.2,
        triangles,
        texture_megabytes = texture_bytes / 1_000_000,
        parse_seconds = parsed.as_secs_f32(),
        total_seconds = started.elapsed().as_secs_f32(),
        "[bistro] loaded"
    );
    Ok(())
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

/// CPU texture → engine texture: colour stays sRGB, everything else linear.
fn to_texture(texture: SceneTexture) -> Result<Texture, String> {
    let texture_type = match texture.kind {
        TextureKind::Color => TextureType::Color,
        TextureKind::Linear | TextureKind::Normal => TextureType::Normal,
    };
    Texture::from_rgba(format!("bistro_{}", texture.name), texture_type, texture.rgba, texture.width, texture.height)
        .map_err(|error| error.to_string())
}

/// Halves a texture (2×2 box) until its longer edge is at most `max` (0 = no cap).
fn shrink_to(texture: &mut SceneTexture, max: u32) {
    while max > 0 && texture.width.max(texture.height) > max && texture.width > 1 && texture.height > 1 {
        let (width, height) = (texture.width / 2, texture.height / 2);
        let source = &texture.rgba;
        let at = |x: u32, y: u32, channel: u32| u32::from(source[((y * texture.width + x) * 4 + channel) as usize]);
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
        *texture = SceneTexture {
            name: std::mem::take(&mut texture.name),
            kind: texture.kind,
            width,
            height,
            rgba,
        };
    }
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
