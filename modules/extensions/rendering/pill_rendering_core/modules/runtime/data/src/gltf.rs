//! glTF scene data from `pill_assets::gltf_scene` → engine meshes, textures and materials.
//! # Responsibilities: convert one at a time, with no world, so a load thread can run it

// Standard library
use std::sync::{Arc, OnceLock};

// External crates
use glam::{Mat4, Quat, Vec3};
use pill_assets::gltf_scene::{
    AlphaMode, Scene, SceneChannel, SceneInterpolation, SceneMaterial, SceneMesh, ScenePlace,
    SceneProperty, SceneTexture, TextureKind,
};
use pill_engine::Handle;

// Current crate
use crate::assets::average_color_of;
use crate::color_space::srgb_to_linear_table;
use crate::{
    AnimationClip, ClipChannel, ClipInterpolation, ClipProperty, Joints, Material, Mesh, MeshSkin,
    MeshVertex, NodePlace, PointLightComponent, Shader, Skeleton, SkeletonNode, TexelSource,
    Texture, TextureType, TransformComponent,
};

/// How a glTF scene becomes assets. A `max_texture_edge` of 0 keeps textures as stored. What is
/// `None` is left out: holes, glass, and what moves and places skinned meshes.
#[derive(Clone, Debug, Default)]
pub struct GltfImport {
    pub name_prefix: String,
    pub max_texture_edge: u32,
    pub normal_green_points_down: bool,
    pub cutout_shader: Option<Handle<Shader>>,
    pub translucent_shader: Option<Handle<Shader>>,
    pub skeleton: Option<Arc<Skeleton>>,
}

/// How much of what is behind glass that lets all light through shows. The rest stands in for what
/// glass mirrors and bends, which blending leaves out.
const CLEAREST_GLASS: f32 = 0.7;

impl GltfImport {
    /// The engine mesh of `mesh`, with tangents of its own when the file has none.
    pub fn mesh(&self, mesh: SceneMesh) -> Mesh {
        let vertices = mesh
            .vertices
            .iter()
            .map(|vertex| {
                let [tx, ty, tz, handedness] = vertex.tangent;
                let tangent = Vec3::new(tx, ty, tz);
                let bitangent = Vec3::from(vertex.normal).cross(tangent) * handedness;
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
        if let (Some(skeleton), Some(weights)) = (&self.skeleton, mesh.weights) {
            engine_mesh.skin = Some(Arc::new(MeshSkin::new(
                Arc::clone(skeleton),
                weights.skin,
                (weights.joints, weights.weights),
                mesh.flat_normals,
                &engine_mesh.vertices,
            )));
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
                average: OnceLock::new(),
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
        let is_cutout = cutoff > 0.0 || material.double_sided;
        let is_translucent = material.alpha_mode == AlphaMode::Blend || material.transmission > 0.0;
        let translucent = self.translucent_shader.filter(|_| is_translucent);
        if let Some(shader) = translucent.or(self.cutout_shader.filter(|_| is_cutout)) {
            builder = builder
                .shader(&shader)
                .scalar_parameter("pbr_alpha_cutoff", cutoff)
                .scalar_parameter("pbr_double_sided", f32::from(material.double_sided));
        }
        if translucent.is_some() {
            let opacity = alpha.min(1.0 - CLEAREST_GLASS * material.transmission);
            builder = builder.scalar_parameter("pbr_transparency", 1.0 - opacity);
        }
        if material.clearcoat > 0.0 {
            builder = builder
                .scalar_parameter("pbr_clearcoat", material.clearcoat)
                .scalar_parameter("pbr_clearcoat_roughness", material.clearcoat_roughness);
        }
        for (slot, texture) in texture_slots(material) {
            if let Some(handle) = texture.and_then(&texture_handle) {
                builder = builder.texture(slot, &handle);
            }
        }
        builder.build()
    }
}

/// What moves the skinned meshes of `scene`, or `None` when it has none.
pub fn skeleton(scene: &Scene) -> Option<Arc<Skeleton>> {
    let nodes = scene.nodes.iter().map(|node| SkeletonNode {
        parent: node.parent,
        rest: node_place(&node.place),
    });
    let skins = scene.skins.iter().map(|skin| Joints {
        nodes: skin.joints.clone(),
        inverse_bind: skin
            .inverse_bind
            .iter()
            .map(Mat4::from_cols_array)
            .collect(),
    });
    let clips = scene.clips.iter().map(|clip| AnimationClip {
        name: clip.name.clone(),
        channels: clip.channels.iter().map(clip_channel).collect(),
        duration: clip.duration,
    });
    (!scene.skins.is_empty()).then(|| {
        Arc::new(Skeleton::new(
            nodes.collect(),
            skins.collect(),
            clips.collect(),
        ))
    })
}

fn node_place(place: &ScenePlace) -> NodePlace {
    let (scale, rotation, translation) = match place {
        ScenePlace::Matrix(matrix) => Mat4::from_cols_array(matrix).to_scale_rotation_translation(),
        ScenePlace::Parts {
            translation,
            rotation,
            scale,
        } => (
            Vec3::from(*scale),
            Quat::from_array(*rotation),
            Vec3::from(*translation),
        ),
    };
    NodePlace {
        translation,
        rotation,
        scale,
    }
}

fn clip_channel(channel: &SceneChannel) -> ClipChannel {
    ClipChannel {
        node: channel.node,
        property: match channel.property {
            SceneProperty::Translation => ClipProperty::Translation,
            SceneProperty::Rotation => ClipProperty::Rotation,
            SceneProperty::Scale => ClipProperty::Scale,
        },
        interpolation: match channel.interpolation {
            SceneInterpolation::Step => ClipInterpolation::Step,
            SceneInterpolation::Linear => ClipInterpolation::Linear,
            SceneInterpolation::CubicSpline => ClipInterpolation::CubicSpline,
        },
        times: channel.times.clone(),
        values: channel.values.clone(),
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

/// A lamp in the middle of every mesh of `scene` that gives off light of its own, in the colour
/// it glows in. `power` gives the intensity and range for a material's name.
pub fn lamps(
    scene: &Scene,
    power: impl Fn(&str) -> (f32, f32),
) -> Result<Vec<(TransformComponent, PointLightComponent)>, String> {
    let colors = scene
        .materials
        .iter()
        .map(|material| glow_color(material, &scene.textures))
        .collect::<Result<Vec<_>, String>>()?;
    let glowing = scene.meshes.iter().filter_map(|mesh| {
        let color = colors[mesh.material]?;
        let positions = mesh.vertices.iter();
        let sum: Vec3 = positions.map(|vertex| Vec3::from(vertex.position)).sum();
        let place = TransformComponent {
            translation: (sum / mesh.vertices.len().max(1) as f32).to_array(),
            ..Default::default()
        };
        let (intensity, range) = power(&scene.materials[mesh.material].name);
        let light = PointLightComponent {
            color,
            intensity,
            range,
            ..Default::default()
        };
        Some((place, light))
    });
    Ok(glowing.collect())
}

/// The linear colour a material glows in, its brightest channel at 1.
fn glow_color(
    material: &SceneMaterial,
    textures: &[SceneTexture],
) -> Result<Option<[f32; 3]>, String> {
    let factor = Vec3::from(material.emissive_factor);
    if factor.max_element() <= 0.0 {
        return Ok(None);
    }
    let texture = match material.emissive {
        Some(index) => mean_color(&textures[index].decode()?.0),
        None => Vec3::ONE,
    };
    let color = factor * texture;
    let brightest = color.max_element();
    Ok((brightest > 0.0).then(|| (color / brightest).to_array()))
}

/// The linear mean of sRGB texels.
fn mean_color(rgba: &[u8]) -> Vec3 {
    let linear = srgb_to_linear_table::<256>().map(f64::from);
    let texels = rgba.as_chunks::<4>().0;
    let sum = texels.iter().fold([0.0; 3], |sum, texel| {
        std::array::from_fn(|channel| sum[channel] + linear[usize::from(texel[channel])])
    });
    Vec3::from(sum.map(|sum| (sum / texels.len().max(1) as f64) as f32))
}

/// A glTF image, decoded and halved to the size cap when it is uploaded.
#[derive(Debug)]
struct GltfTexels {
    texture: SceneTexture,
    halvings: u32,
    negates_green: bool,
    average: OnceLock<[f32; 4]>,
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
        self.average.get_or_init(|| average_color_of(&rgba));
        Ok(rgba)
    }

    /// Kept from the decode for the upload, when that came first.
    fn average_color(&self) -> Result<[f32; 4], String> {
        match self.average.get() {
            Some(average) => Ok(*average),
            None => {
                self.decode()?;
                self.average_color()
            }
        }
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
    use pill_assets::gltf_scene::{SceneNode, SceneSkin, SceneVertex, SceneWeights};

    const IDENTITY: [f32; 16] = Mat4::IDENTITY.to_cols_array();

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
            flat_normals: false,
            weights: None,
        }
    }

    #[test]
    fn mesh_without_uvs_has_finite_unit_tangents() {
        let mesh = GltfImport::default().mesh(triangle([[0.0; 2]; 3]));
        for vertex in mesh.vertices.iter() {
            for axis in [vertex.tangent, vertex.bitangent] {
                let length = Vec3::from(axis).length();
                assert!((length - 1.0).abs() < 1e-6, "{axis:?}");
            }
        }
    }

    #[test]
    fn skinned_mesh_gets_the_skeleton_of_its_scene() {
        let mesh = SceneMesh {
            weights: Some(SceneWeights {
                skin: 0,
                joints: vec![[0; 4]; 3],
                weights: vec![[1.0, 0.0, 0.0, 0.0]; 3],
            }),
            ..triangle([[0.0; 2]; 3])
        };
        let mut place = IDENTITY;
        place[13] = 2.0;
        let scene = Scene {
            nodes: vec![SceneNode {
                parent: None,
                place: ScenePlace::Matrix(place),
            }],
            skins: vec![SceneSkin {
                joints: vec![0],
                inverse_bind: vec![IDENTITY],
            }],
            ..Default::default()
        };
        assert!(skeleton(&Scene::default()).is_none());
        assert!(GltfImport::default().mesh(mesh.clone()).skin.is_none());

        let import = GltfImport {
            skeleton: skeleton(&scene),
            ..Default::default()
        };
        let mesh = import.mesh(mesh);
        let skin = mesh.skin.as_ref().expect("a skin");
        let posed = skin.posed(&mesh.vertices, &skin.pose(0, 0.0));
        assert_eq!(posed[1].position, [1.0, 2.0, 0.0]);
    }

    #[test]
    fn mesh_without_tangents_has_its_bitangent_up_the_image() {
        let mesh = GltfImport::default().mesh(triangle([[0.0, 1.0], [1.0, 1.0], [0.0, 0.0]]));
        assert_eq!(mesh.vertices[0].tangent, [1.0, 0.0, 0.0]);
        assert_eq!(mesh.vertices[0].bitangent, [0.0, 1.0, 0.0]);
    }

    #[test]
    fn glass_gets_the_translucent_shader_and_a_coat_its_values() {
        let mut assets = pill_engine::AssetManager::new();
        let shader = Shader::new("translucent")
            .with_wgsl("vertex", "fragment")
            .build()
            .expect("both stages set");
        let import = GltfImport {
            translucent_shader: Some(assets.add(shader)),
            ..Default::default()
        };
        let scalar = |material: &Material, name| match material.parameters.get(name) {
            Some(crate::MaterialParameter::Scalar(value)) => Some(*value),
            _ => None,
        };
        for (alpha_mode, alpha, transmission, transparency) in [
            (AlphaMode::Blend, 0.25, 0.0, 0.75),
            (AlphaMode::Opaque, 1.0, 0.5, 0.35),
            (AlphaMode::Blend, 0.1, 1.0, 0.9),
        ] {
            let glass = SceneMaterial {
                base_color_factor: [1.0, 1.0, 1.0, alpha],
                alpha_mode,
                transmission,
                ..Default::default()
            };
            let built = import.material(&glass, |_| None);
            assert_eq!(Some(built.shader), import.translucent_shader);
            let read = scalar(&built, "pbr_transparency").expect("a share");
            assert!((read - transparency).abs() < 1e-6, "{read}");
        }
        let lacquer = SceneMaterial {
            clearcoat: 1.0,
            clearcoat_roughness: 0.2,
            ..Default::default()
        };
        let built = import.material(&lacquer, |_| None);
        assert_eq!(built.shader, Handle::INVALID);
        assert_eq!(scalar(&built, "pbr_clearcoat"), Some(1.0));
        assert_eq!(scalar(&built, "pbr_clearcoat_roughness"), Some(0.2));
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
            base_color_factor: [1.0, 1.0, 1.0, 0.5],
            ..Default::default()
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
        let glowing = SceneMaterial {
            emissive_factor: [2.0, 1.0, 0.0],
            ..Default::default()
        };
        let scene = Scene {
            meshes: vec![
                triangle([[0.0; 2]; 3]),
                SceneMesh {
                    material: 1,
                    ..triangle([[0.0; 2]; 3])
                },
            ],
            materials: vec![SceneMaterial::default(), glowing],
            ..Default::default()
        };
        let lamps = lamps(&scene, |_| (24.0, 12.0)).expect("no texture to decode");
        let [(place, light)] = lamps.as_slice() else {
            panic!("{} lamps", lamps.len());
        };
        assert_eq!(place.translation, [1.0 / 3.0, 1.0 / 3.0, 0.0]);
        assert_eq!(light.color, [1.0, 0.5, 0.0]);
        assert_eq!((light.intensity, light.range), (24.0, 12.0));

        let half_red = [[255, 0, 0, 255], [0, 0, 0, 255]].concat();
        assert_eq!(mean_color(&half_red), Vec3::new(0.5, 0.0, 0.0));
    }

    #[test]
    fn texture_of_4096_under_a_cap_of_1000_is_halved_3_times() {
        assert_eq!(halvings(4096, 2048, 1000), 3);
        assert_eq!(halvings(4096, 2048, 0), 0);
    }
}
