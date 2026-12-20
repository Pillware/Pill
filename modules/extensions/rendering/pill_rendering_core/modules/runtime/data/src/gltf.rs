//! glTF scene data from `pill_assets::gltf_scene` → engine meshes, textures and materials.
//! # Responsibilities: convert one at a time, with no world, so a load thread can run it

// Standard library
use std::sync::Arc;

// External crates
use pill_assets::gltf_scene::{
    AlphaMode, Scene, SceneMaterial, SceneMesh, SceneTexture, TextureKind,
};
use pill_engine::Handle;

// Current crate
use crate::{Material, Mesh, MeshVertex, Shader, TexelSource, Texture, TextureType};

/// How a glTF scene becomes assets. A `max_texture_edge` of 0 keeps textures as stored, and without
/// `cutout_shader` ([`crate::CUTOUT_SHADER_GUID`]) materials with holes or two sides are solid.
#[derive(Clone, Debug, Default)]
pub struct GltfImport {
    pub name_prefix: String,
    pub max_texture_edge: u32,
    pub normal_green_points_down: bool,
    pub cutout_shader: Option<Handle<Shader>>,
}

impl GltfImport {
    /// The engine mesh of `mesh`, with tangents of its own when the file has none.
    pub fn mesh(&self, mesh: SceneMesh) -> Mesh {
        let vertices = mesh
            .vertices
            .iter()
            .map(|vertex| {
                let [tx, ty, tz, handedness] = vertex.tangent;
                let tangent = glam::Vec3::new(tx, ty, tz);
                let bitangent = glam::Vec3::from(vertex.normal).cross(tangent) * handedness;
                MeshVertex {
                    position: vertex.position,
                    texture_coordinates: vertex.uv,
                    normal: vertex.normal,
                    tangent: tangent.into(),
                    bitangent: bitangent.into(),
                }
            })
            .collect();
        let name = format!("{}{}", self.name_prefix, mesh.name);
        let mut engine_mesh = Mesh::from_data(name, vertices, mesh.indices);
        if !mesh.has_tangents {
            engine_mesh.calculate_tangents();
            // The engine's bitangent runs down the image; a glTF normal map's green points up it.
            for vertex in Arc::make_mut(&mut engine_mesh.vertices) {
                vertex.bitangent = vertex.bitangent.map(|value| -value);
            }
        }
        engine_mesh
    }

    /// The engine texture of `texture`: colour stays sRGB, everything else linear.
    pub fn texture(&self, texture: SceneTexture) -> Result<Texture, String> {
        let texture_type = match texture.kind {
            TextureKind::Color => TextureType::Color,
            TextureKind::Linear | TextureKind::Normal => TextureType::Normal,
        };
        let halvings = halvings(texture.width, texture.height, self.max_texture_edge);
        Texture::from_source(
            format!("{}{}", self.name_prefix, texture.name),
            texture_type,
            texture.width >> halvings,
            texture.height >> halvings,
            Arc::new(GltfTexels {
                negates_green: self.normal_green_points_down && texture.kind == TextureKind::Normal,
                texture,
                halvings,
            }),
        )
        .map_err(|error| error.to_string())
    }

    /// The engine material of `material`, each texture index named by the handle
    /// `texture_handle` gives it; a slot whose texture has none is left out.
    pub fn material(
        &self,
        material: &SceneMaterial,
        texture_handle: impl Fn(usize) -> Option<Handle<Texture>>,
    ) -> Material {
        let [red, green, blue, alpha] = material.base_color_factor;
        let mut builder = Material::builder(format!("{}{}", self.name_prefix, material.name))
            .color_parameter("pbr_base", [red, green, blue])
            .scalar_parameter("pbr_roughness", material.roughness)
            .scalar_parameter("pbr_metallic", material.metallic)
            .color_parameter("pbr_emissive", material.emissive_factor);
        let cutoff = match material.alpha_mode {
            AlphaMode::Mask(cutoff) => cutoff / alpha.max(f32::EPSILON),
            AlphaMode::Opaque | AlphaMode::Blend => 0.0,
        };
        let needs_cutout = cutoff > 0.0 || material.double_sided;
        if let Some(shader) = self.cutout_shader.filter(|_| needs_cutout) {
            builder = builder
                .shader(&shader)
                .scalar_parameter("pbr_alpha_cutoff", cutoff)
                .scalar_parameter("pbr_double_sided", f32::from(material.double_sided));
        }
        for (slot, texture) in texture_slots(material) {
            if let Some(handle) = texture.and_then(&texture_handle) {
                builder = builder.texture(slot, &handle);
            }
        }
        builder.build()
    }
}

/// Each PBR texture slot with the scene texture index it samples.
pub fn texture_slots(material: &SceneMaterial) -> [(&'static str, Option<usize>); 4] {
    [
        ("base_color", material.base_color),
        ("normal", material.normal),
        ("metallic_roughness", material.metallic_roughness),
        ("emissive", material.emissive),
    ]
}

/// A mesh whose material gives off light of its own, so a lamp can stand in its place.
pub struct GlowingMesh {
    /// The mean of its vertices.
    pub position: [f32; 3],
    /// Linear RGB, its brightest channel at 1.
    pub color: [f32; 3],
    /// The index of its material.
    pub material: usize,
}

/// Every mesh of `scene` that glows. Decodes the textures they glow through.
pub fn glowing_meshes(scene: &Scene) -> Result<Vec<GlowingMesh>, String> {
    let colors = scene
        .materials
        .iter()
        .map(|material| glow_color(material, &scene.textures))
        .collect::<Result<Vec<_>, String>>()?;
    let glowing = scene.meshes.iter().filter_map(|mesh| {
        let positions = mesh.vertices.iter();
        let sum: glam::Vec3 = positions
            .map(|vertex| glam::Vec3::from(vertex.position))
            .sum();
        Some(GlowingMesh {
            position: (sum / mesh.vertices.len().max(1) as f32).to_array(),
            color: colors[mesh.material]?,
            material: mesh.material,
        })
    });
    Ok(glowing.collect())
}

fn glow_color(
    material: &SceneMaterial,
    textures: &[SceneTexture],
) -> Result<Option<[f32; 3]>, String> {
    let factor = glam::Vec3::from(material.emissive_factor);
    if factor.max_element() <= 0.0 {
        return Ok(None);
    }
    let texture = match material.emissive {
        Some(index) => mean_color(&textures[index].decode()?.0),
        None => glam::Vec3::ONE,
    };
    let color = factor * texture;
    let brightest = color.max_element();
    Ok((brightest > 0.0).then(|| (color / brightest).to_array()))
}

/// The linear mean of sRGB texels.
fn mean_color(rgba: &[u8]) -> glam::Vec3 {
    let linear: [f64; 256] = std::array::from_fn(|level| (level as f64 / 255.0).powf(2.2));
    let texels = rgba.as_chunks::<4>().0;
    let sum = texels.iter().fold([0.0; 3], |sum, texel| {
        std::array::from_fn(|channel| sum[channel] + linear[usize::from(texel[channel])])
    });
    glam::Vec3::from(sum.map(|sum| (sum / texels.len().max(1) as f64) as f32))
}

/// A glTF image, decoded and halved to the size cap when it is uploaded.
#[derive(Debug)]
struct GltfTexels {
    texture: SceneTexture,
    halvings: u32,
    negates_green: bool,
}

impl TexelSource for GltfTexels {
    fn decode(&self) -> Result<Vec<u8>, String> {
        let (mut rgba, mut width, mut height) = self.texture.decode()?;
        if self.negates_green {
            for texel in rgba.as_chunks_mut::<4>().0 {
                texel[1] = 255 - texel[1];
            }
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use pill_assets::gltf_scene::SceneVertex;

    /// One triangle facing +Z, U along +X and V down the image, with no tangents.
    fn triangle(uvs: [[f32; 2]; 3]) -> SceneMesh {
        let positions = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
        SceneMesh {
            name: "triangle".to_string(),
            vertices: positions
                .into_iter()
                .zip(uvs)
                .map(|(position, uv)| SceneVertex {
                    position,
                    uv,
                    normal: [0.0, 0.0, 1.0],
                    tangent: [0.0; 4],
                })
                .collect(),
            indices: vec![0, 1, 2],
            material: 0,
            has_tangents: false,
        }
    }

    #[test]
    fn mesh_without_uvs_has_finite_unit_tangents() {
        let mesh = GltfImport::default().mesh(triangle([[0.0; 2]; 3]));
        for vertex in mesh.vertices.iter() {
            for axis in [vertex.tangent, vertex.bitangent] {
                let length = glam::Vec3::from(axis).length();
                assert!((length - 1.0).abs() < 1e-6, "{axis:?}");
            }
        }
    }

    #[test]
    fn mesh_without_tangents_has_its_bitangent_up_the_image() {
        let mesh = GltfImport::default().mesh(triangle([[0.0, 1.0], [1.0, 1.0], [0.0, 0.0]]));
        assert_eq!(mesh.vertices[0].tangent, [1.0, 0.0, 0.0]);
        assert_eq!(mesh.vertices[0].bitangent, [0.0, 1.0, 0.0]);
    }

    #[test]
    fn material_with_holes_or_two_sides_gets_the_cutout_shader() {
        let mut assets = pill_engine::AssetManager::new();
        let shader = Shader::new("cutout")
            .with_wgsl("vertex", "fragment")
            .build()
            .expect("both stages set");
        let import = GltfImport {
            cutout_shader: Some(assets.add(shader)),
            ..Default::default()
        };
        let mut material = SceneMaterial {
            name: "material".to_string(),
            base_color: None,
            normal: None,
            metallic_roughness: None,
            emissive: None,
            base_color_factor: [1.0, 1.0, 1.0, 0.5],
            metallic: 0.0,
            roughness: 1.0,
            emissive_factor: [0.0; 3],
            alpha_mode: AlphaMode::Opaque,
            double_sided: false,
        };
        let solid = import.material(&material, |_| None);
        assert_eq!(solid.shader, Handle::INVALID);

        for (alpha_mode, double_sided, cutoff) in [
            (AlphaMode::Opaque, true, 0.0),
            (AlphaMode::Mask(0.2), false, 0.4),
        ] {
            material.alpha_mode = alpha_mode;
            material.double_sided = double_sided;
            let built = import.material(&material, |_| None);
            assert_eq!(Some(built.shader), import.cutout_shader);
            for (name, value) in [
                ("pbr_alpha_cutoff", cutoff),
                ("pbr_double_sided", f32::from(double_sided)),
            ] {
                let expected = crate::MaterialParameter::Scalar(value);
                assert_eq!(built.parameters.get(name), Some(&expected), "{name}");
            }
        }
    }

    #[test]
    fn glowing_mesh_is_a_lamp_in_its_middle_in_its_own_colour() {
        let material = |emissive_factor| SceneMaterial {
            name: "material".to_string(),
            base_color: None,
            normal: None,
            metallic_roughness: None,
            emissive: None,
            base_color_factor: [1.0; 4],
            metallic: 0.0,
            roughness: 1.0,
            emissive_factor,
            alpha_mode: AlphaMode::Opaque,
            double_sided: false,
        };
        let glowing = SceneMesh {
            material: 1,
            ..triangle([[0.0; 2]; 3])
        };
        let scene = Scene {
            meshes: vec![triangle([[0.0; 2]; 3]), glowing],
            materials: vec![material([0.0; 3]), material([2.0, 1.0, 0.0])],
            textures: Vec::new(),
        };
        let lamps = glowing_meshes(&scene).expect("no texture to decode");
        let [lamp] = lamps.as_slice() else {
            panic!("{} lamps", lamps.len());
        };
        assert_eq!(lamp.color, [1.0, 0.5, 0.0]);
        assert_eq!(lamp.position, [1.0 / 3.0, 1.0 / 3.0, 0.0]);
        assert_eq!(lamp.material, 1);

        let half_red = [[255, 0, 0, 255], [0, 0, 0, 255]].concat();
        assert_eq!(mean_color(&half_red), glam::Vec3::new(0.5, 0.0, 0.0));
    }

    #[test]
    fn texture_of_4096_under_a_cap_of_1000_is_halved_3_times() {
        assert_eq!(halvings(4096, 2048, 1000), 3);
        assert_eq!(halvings(4096, 2048, 0), 0);
    }
}
