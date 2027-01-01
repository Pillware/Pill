//! glTF scene data from `pill_assets::gltf_scene` → engine meshes, textures and materials.
//! # Responsibilities: convert one at a time, with no world, so a load thread can run it

// Standard library
use std::sync::Arc;

// External crates
use pill_assets::gltf_scene::{
    decode_texture, SceneBytes, SceneMaterial, SceneMesh, SceneTexture, TextureKind,
};
use pill_core::platform::worker;
use pill_engine::Handle;

// Current crate
use crate::{Material, Mesh, MeshVertex, TexelSource, Texture, TextureType};

/// How a glTF scene becomes assets: the prefix of their names, the longest texture edge (0 = as
/// stored), and whether normal maps hold green down the image, where glTF has it up.
#[derive(Clone, Debug, Default)]
pub struct GltfImport {
    pub name_prefix: String,
    pub max_texture_edge: u32,
    pub normal_green_points_down: bool,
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
                finish: Finish {
                    kind: texture.kind,
                    negates_green: self.normal_green_points_down
                        && texture.kind == TextureKind::Normal,
                    halvings,
                },
                encoded: texture.encoded().clone(),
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
        let [red, green, blue, _] = material.base_color_factor;
        let mut builder = Material::builder(format!("{}{}", self.name_prefix, material.name))
            .color_parameter("pbr_base", [red, green, blue])
            .scalar_parameter("pbr_roughness", material.roughness)
            .scalar_parameter("pbr_metallic", material.metallic)
            .color_parameter("pbr_emissive", material.emissive_factor);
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

/// A glTF image, decoded and halved to the size cap when it is uploaded.
#[derive(Debug)]
struct GltfTexels {
    encoded: SceneBytes,
    finish: Finish,
}

/// What a decoded glTF image goes through to become the texture's texels.
#[derive(Clone, Copy, Debug)]
struct Finish {
    kind: TextureKind,
    negates_green: bool,
    halvings: u32,
}

impl Finish {
    /// The texture kinds in the order they are declared, which [`Self::header`] numbers them by.
    const KINDS: [TextureKind; 3] = [TextureKind::Color, TextureKind::Linear, TextureKind::Normal];

    /// The texels of `encoded`: decoded, green negated when asked, halved to the cap.
    fn texels(self, encoded: &[u8]) -> Result<Vec<u8>, String> {
        let (mut rgba, mut width, mut height) = decode_texture(encoded, self.kind)?;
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

    /// The three bytes a worker job reads the finish from.
    fn header(self) -> [u8; 3] {
        [
            self.kind as u8,
            u8::from(self.negates_green),
            self.halvings as u8,
        ]
    }

    /// [`Self::texels`] of a [`Self::header`] and the encoded image after it.
    fn texels_on_worker(input: &[u8]) -> Result<Vec<u8>, String> {
        let [kind, negates_green, halvings, encoded @ ..] = input else {
            return Err("a texel job without its header".to_owned());
        };
        let kind = *Self::KINDS
            .get(usize::from(*kind))
            .ok_or_else(|| format!("a texel job of unknown kind {kind}"))?;
        let finish = Self {
            kind,
            negates_green: *negates_green != 0,
            halvings: u32::from(*halvings),
        };
        finish.texels(encoded)
    }
}

impl TexelSource for GltfTexels {
    fn decode(&self) -> Result<Vec<u8>, String> {
        self.finish.texels(&self.encoded)
    }

    fn decode_off_thread(&self) -> crate::TexelsOffThread<'_> {
        Box::pin(async {
            let image = worker::Input::from(&self.encoded[..]);
            worker::run(Finish::texels_on_worker, &self.finish.header(), &image).await
        })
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

    /// A 2x2 image of one colour, as the crate's decoder reads it.
    fn encoded_2x2(texel: [u8; 4]) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, 2, 2);
        encoder.set_color(png::ColorType::Rgba);
        let mut writer = encoder.write_header().expect("a header");
        writer.write_image_data(&texel.repeat(4)).expect("texels");
        drop(writer);
        bytes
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
    fn texels_on_worker_finish_survives_the_header() {
        let finish = Finish {
            kind: TextureKind::Normal,
            negates_green: true,
            halvings: 1,
        };
        let image = encoded_2x2([10, 20, 30, 255]);
        let sent = [&finish.header()[..], &image].concat();
        let answer = Finish::texels_on_worker(&sent);
        assert_eq!(answer, Ok(vec![10, 235, 30, 255]));
        assert_eq!(answer, finish.texels(&image));
    }

    #[test]
    fn texture_of_4096_under_a_cap_of_1000_is_halved_3_times() {
        assert_eq!(halvings(4096, 2048, 1000), 3);
        assert_eq!(halvings(4096, 2048, 0), 0);
    }
}
