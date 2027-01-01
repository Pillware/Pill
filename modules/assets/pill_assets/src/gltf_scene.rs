//! glTF 2.0 (`.gltf` with its files, or `.glb`) → plain CPU data.
//!
//! # Responsibilities
//!
//! - One [`SceneMesh`] per drawn triangle primitive, with its node's world
//!   transform baked into positions, normals and tangents.
//! - One RGBA8 [`SceneTexture`] per image and use (sRGB colour, linear data
//!   or normal map), decoded from PNG, JPEG or - with the `ktx2` feature -
//!   KTX2 (`KHR_texture_basisu`). Only images a material uses are decoded, in
//!   parallel.
//! - One [`SceneMaterial`] per material: texture indices and factors.
//!
//! # Design
//!
//! No renderer types: the caller hands the data to its renderer's own
//! constructors.

// Standard library
use std::collections::{HashMap, VecDeque};
use std::io::Cursor;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

// External crates
use goth_gltf::{ComponentType, NodeTransform, PrimitiveMode};

type Document = goth_gltf::Gltf<goth_gltf::default_extensions::Extensions>;

/// Column-major 4×4 matrix, as glTF stores them.
type Matrix = [f32; 16];

const IDENTITY: Matrix = [
    1.0, 0.0, 0.0, 0.0, //
    0.0, 1.0, 0.0, 0.0, //
    0.0, 0.0, 1.0, 0.0, //
    0.0, 0.0, 0.0, 1.0,
];

/// One vertex in world space.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SceneVertex {
    pub position: [f32; 3],
    pub uv: [f32; 2],
    pub normal: [f32; 3],
    /// `xyz` along +U, `w` the bitangent's handedness (glTF `TANGENT`).
    pub tangent: [f32; 4],
}

/// One drawn primitive.
#[derive(Clone, Debug)]
pub struct SceneMesh {
    pub name: String,
    pub vertices: Vec<SceneVertex>,
    pub indices: Vec<u32>,
    /// Index into [`Scene::materials`].
    pub material: usize,
    /// False when the file has no `TANGENT`: the tangents are zero and the
    /// caller builds its own.
    pub has_tangents: bool,
}

/// How a texture's texels are meant to be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TextureKind {
    /// sRGB colour: base colour, emissive.
    Color,
    /// Linear data: metallic-roughness.
    Linear,
    /// Tangent-space normal map.
    Normal,
}

/// One texture: the size its image header declares, and the image, not yet
/// decoded.
#[derive(Clone, Debug)]
pub struct SceneTexture {
    pub name: String,
    pub kind: TextureKind,
    pub width: u32,
    pub height: u32,
    image: SceneBytes,
}

/// A part of a file's bytes, such as an encoded image; its clones share them.
#[derive(Clone)]
pub struct SceneBytes {
    file: Arc<Vec<u8>>,
    range: Range<usize>,
}

impl SceneBytes {
    fn whole(bytes: Vec<u8>) -> Self {
        Self {
            range: 0..bytes.len(),
            file: Arc::new(bytes),
        }
    }
}

impl std::ops::Deref for SceneBytes {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.file[self.range.clone()]
    }
}

impl SceneTexture {
    /// The encoded image file.
    pub fn encoded(&self) -> &SceneBytes {
        &self.image
    }
}

/// An encoded image's base level as RGBA8: `(texels, width, height)`. A normal map that stores
/// only red and green gets its blue computed.
pub fn decode_texture(encoded: &[u8], kind: TextureKind) -> Result<(Vec<u8>, u32, u32), String> {
    let (mut rgba, width, height) = decode_image(encoded)?;
    if kind == TextureKind::Normal {
        fill_missing_blue(&mut rgba);
    }
    Ok((rgba, width, height))
}

impl std::fmt::Debug for SceneBytes {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "SceneBytes({} bytes)", self.len())
    }
}

/// glTF `alphaMode`; `Mask` carries `alphaCutoff`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AlphaMode {
    Opaque,
    Mask(f32),
    Blend,
}

/// One material: indices into [`Scene::textures`] and factors.
#[derive(Clone, Debug)]
pub struct SceneMaterial {
    pub name: String,
    pub base_color: Option<usize>,
    pub normal: Option<usize>,
    pub metallic_roughness: Option<usize>,
    pub emissive: Option<usize>,
    /// `KHR_materials_specular.specularTexture`, read as linear data.
    pub specular: Option<usize>,
    pub base_color_factor: [f32; 4],
    pub metallic: f32,
    pub roughness: f32,
    pub emissive_factor: [f32; 3],
    pub alpha_mode: AlphaMode,
    pub double_sided: bool,
}

/// A whole glTF scene, flattened.
#[derive(Clone, Debug, Default)]
pub struct Scene {
    pub meshes: Vec<SceneMesh>,
    pub textures: Vec<SceneTexture>,
    pub materials: Vec<SceneMaterial>,
}

/// Loads a `.gltf` or `.glb` from disk; relative uris resolve against its folder.
pub fn load(path: &Path) -> Result<Scene, String> {
    let bytes = std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let folder = path.parent().unwrap_or(Path::new("."));
    SceneReader::open(bytes, |uri| {
        let file = folder.join(percent_decode(uri));
        std::fs::read(&file).map_err(|error| format!("{}: {error}", file.display()))
    })?
    .into_scene()
}

/// Parses glTF or GLB bytes; `read_uri` returns the bytes of an external
/// buffer or image named by a relative uri.
pub fn parse(
    bytes: &[u8],
    read_uri: impl FnMut(&str) -> Result<Vec<u8>, String>,
) -> Result<Scene, String> {
    SceneReader::open(bytes.to_vec(), read_uri)?.into_scene()
}

/// A glTF read up to its geometry; iterating reads one [`SceneMesh`] at a time, so a caller can
/// spread a large model over frames.
pub struct SceneReader {
    pub textures: Vec<SceneTexture>,
    pub materials: Vec<SceneMaterial>,
    document: Document,
    buffers: Vec<SceneBytes>,
    primitives: VecDeque<DrawnPrimitive>,
}

/// One primitive of a node's mesh, not read yet.
struct DrawnPrimitive {
    label: String,
    mesh: usize,
    primitive: usize,
    material: usize,
    world: Matrix,
}

impl SceneReader {
    /// [`parse`] without the meshes. Embedded images stay in `bytes`.
    pub fn open(
        bytes: Vec<u8>,
        read_uri: impl FnMut(&str) -> Result<Vec<u8>, String>,
    ) -> Result<Self, String> {
        open(bytes, read_uri)
    }

    fn into_scene(mut self) -> Result<Scene, String> {
        Ok(Scene {
            textures: std::mem::take(&mut self.textures),
            materials: std::mem::take(&mut self.materials),
            meshes: self.collect::<Result<_, _>>()?,
        })
    }
}

impl Iterator for SceneReader {
    type Item = Result<SceneMesh, String>;

    /// The next primitive that draws something.
    fn next(&mut self) -> Option<Self::Item> {
        while let Some(drawn) = self.primitives.pop_front() {
            let primitive = &self.document.meshes[drawn.mesh].primitives[drawn.primitive];
            match read_primitive(&self.document, &self.buffers, primitive, &drawn.world) {
                Ok((_, indices, _)) if indices.is_empty() => {}
                Ok((vertices, indices, has_tangents)) => {
                    return Some(Ok(SceneMesh {
                        name: format!("{}_{}", drawn.label, drawn.primitive),
                        vertices,
                        indices,
                        material: drawn.material,
                        has_tangents,
                    }))
                }
                Err(error) => {
                    return Some(Err(format!(
                        "mesh {} primitive {}: {error}",
                        drawn.mesh, drawn.primitive
                    )))
                }
            }
        }
        None
    }
}

fn open(
    bytes: Vec<u8>,
    mut read_uri: impl FnMut(&str) -> Result<Vec<u8>, String>,
) -> Result<SceneReader, String> {
    let (document, blob_bytes) = Document::from_bytes(&bytes)
        .map(|(document, blob)| (document, blob.map(<[u8]>::len)))
        .map_err(|error| format!("glTF: {error:?}"))?;
    let file = SceneBytes::whole(bytes);
    // The BIN chunk runs to the end of the file.
    let blob = blob_bytes.map(|length| SceneBytes {
        range: file.len() - length..file.len(),
        ..file.clone()
    });

    // Step 1: Every buffer's bytes.
    let mut buffers: Vec<SceneBytes> = Vec::with_capacity(document.buffers.len());
    for (index, buffer) in document.buffers.iter().enumerate() {
        let data = match &buffer.uri {
            Some(uri) if uri.starts_with("data:") => SceneBytes::whole(decode_data_uri(uri)?),
            Some(uri) => SceneBytes::whole(
                read_uri(uri).map_err(|error| format!("buffer {index} ({uri}): {error}"))?,
            ),
            None => blob.clone().ok_or_else(|| {
                format!("buffer {index} has no uri and the file has no BIN chunk")
            })?,
        };
        if data.len() < buffer.byte_length {
            return Err(format!(
                "buffer {index}: {} bytes, the glTF declares {}",
                data.len(),
                buffer.byte_length
            ));
        }
        buffers.push(data);
    }

    // Step 2: Materials, and the (image, kind) pairs their slots need.
    let mut textures_by_use: HashMap<(usize, TextureKind), usize> = HashMap::new();
    let mut jobs: Vec<(usize, TextureKind)> = Vec::new();
    let mut materials = Vec::with_capacity(document.materials.len() + 1);
    for (index, material) in document.materials.iter().enumerate() {
        let pbr = &material.pbr_metallic_roughness;
        let specular = material
            .extensions
            .khr_materials_specular
            .as_ref()
            .and_then(|specular| specular.specular_texture.as_ref())
            .map(|info| info.index);
        let metallic_roughness = pbr
            .metallic_roughness_texture
            .as_ref()
            .map(|info| info.index);
        let mut slot = |texture: Option<usize>, kind| {
            texture_slot(&document, texture, kind, &mut textures_by_use, &mut jobs)
        };
        materials.push(SceneMaterial {
            name: format!("material_{index}"),
            base_color: slot(
                pbr.base_color_texture.as_ref().map(|info| info.index),
                TextureKind::Color,
            )?,
            normal: slot(
                material.normal_texture.as_ref().map(|info| info.index),
                TextureKind::Normal,
            )?,
            metallic_roughness: slot(metallic_roughness, TextureKind::Linear)?,
            emissive: slot(
                material.emissive_texture.as_ref().map(|info| info.index),
                TextureKind::Color,
            )?,
            specular: slot(specular, TextureKind::Linear)?,
            base_color_factor: pbr.base_color_factor,
            metallic: pbr.metallic_factor,
            roughness: pbr.roughness_factor,
            emissive_factor: material.emissive_factor,
            alpha_mode: match material.alpha_mode {
                goth_gltf::AlphaMode::Opaque => AlphaMode::Opaque,
                goth_gltf::AlphaMode::Mask => AlphaMode::Mask(material.alpha_cutoff),
                goth_gltf::AlphaMode::Blend => AlphaMode::Blend,
            },
            double_sided: material.double_sided,
        });
    }

    // Step 3: Read each used image once, and its size from its header.
    let mut images: HashMap<usize, (SceneBytes, u32, u32)> = HashMap::new();
    for &(image, _) in &jobs {
        if images.contains_key(&image) {
            continue;
        }
        let entry = &document.images[image];
        let bytes = match (&entry.uri, entry.buffer_view) {
            (Some(uri), _) if uri.starts_with("data:") => SceneBytes::whole(decode_data_uri(uri)?),
            (Some(uri), _) => SceneBytes::whole(
                read_uri(uri).map_err(|error| format!("image {image} ({uri}): {error}"))?,
            ),
            (None, Some(view)) => buffer_view_bytes(&document, &buffers, view)?,
            (None, None) => return Err(format!("image {image} has neither uri nor buffer view")),
        };
        let (width, height) =
            image_size(&bytes).map_err(|error| format!("image {image}: {error}"))?;
        images.insert(image, (bytes, width, height));
    }
    let textures = jobs
        .iter()
        .map(|&(image, kind)| {
            let (scene_image, width, height) = &images[&image];
            SceneTexture {
                name: image_name(&document, image, kind),
                kind,
                width: *width,
                height: *height,
                image: scene_image.clone(),
            }
        })
        .collect();

    // Step 4: Walk the scene graph and bake each node's world transform.
    let mut primitives = VecDeque::new();
    let mut default_material = None;
    let instances: Vec<(String, usize, Matrix)> = match document
        .scenes
        .get(document.scene)
        .or_else(|| document.scenes.first())
    {
        Some(scene) => {
            let mut instances = Vec::new();
            let mut visited = vec![false; document.nodes.len()];
            let mut stack: Vec<(usize, Matrix)> =
                scene.nodes.iter().map(|&node| (node, IDENTITY)).collect();
            while let Some((node_index, parent)) = stack.pop() {
                let node = document.nodes.get(node_index).ok_or_else(|| {
                    format!(
                        "node {node_index} out of range ({} defined)",
                        document.nodes.len()
                    )
                })?;
                if std::mem::replace(&mut visited[node_index], true) {
                    return Err(format!(
                        "node {node_index} is reachable twice (a cycle or a shared child)"
                    ));
                }
                let world = multiply(&parent, &local_matrix(node.transform()));
                if let Some(mesh) = node.mesh {
                    instances.push((format!("node_{node_index}"), mesh, world));
                }
                stack.extend(node.children.iter().map(|&child| (child, world)));
            }
            instances
        }
        None => (0..document.meshes.len())
            .map(|mesh| (format!("mesh_{mesh}"), mesh, IDENTITY))
            .collect(),
    };
    for (label, mesh_index, world) in instances {
        let mesh = document.meshes.get(mesh_index).ok_or_else(|| {
            format!(
                "mesh {mesh_index} out of range ({} defined)",
                document.meshes.len()
            )
        })?;
        for (primitive_index, primitive) in mesh.primitives.iter().enumerate() {
            if primitive.mode != PrimitiveMode::Triangles {
                continue;
            }
            let material = match primitive.material {
                Some(material) if material < document.materials.len() => material,
                Some(material) => {
                    return Err(format!(
                        "mesh {mesh_index}: material {material} out of range"
                    ))
                }
                None => *default_material.get_or_insert_with(|| {
                    materials.push(glTF_default_material());
                    materials.len() - 1
                }),
            };
            primitives.push_back(DrawnPrimitive {
                label: label.clone(),
                mesh: mesh_index,
                primitive: primitive_index,
                material,
                world,
            });
        }
    }

    Ok(SceneReader {
        textures,
        materials,
        document,
        buffers,
        primitives,
    })
}

/// The material glTF prescribes for a primitive that names none.
#[allow(non_snake_case)]
fn glTF_default_material() -> SceneMaterial {
    SceneMaterial {
        name: "material_default".to_string(),
        base_color: None,
        normal: None,
        metallic_roughness: None,
        emissive: None,
        specular: None,
        base_color_factor: [1.0; 4],
        metallic: 1.0,
        roughness: 1.0,
        emissive_factor: [0.0; 3],
        alpha_mode: AlphaMode::Opaque,
        double_sided: false,
    }
}

/// The texture index for `texture` used as `kind`, registering a decode job
/// the first time an (image, kind) pair is seen.
fn texture_slot(
    document: &Document,
    texture: Option<usize>,
    kind: TextureKind,
    textures_by_use: &mut HashMap<(usize, TextureKind), usize>,
    jobs: &mut Vec<(usize, TextureKind)>,
) -> Result<Option<usize>, String> {
    let Some(texture) = texture else {
        return Ok(None);
    };
    let entry = document.textures.get(texture).ok_or_else(|| {
        format!(
            "texture {texture} out of range ({} defined)",
            document.textures.len()
        )
    })?;
    let basisu = entry
        .extensions
        .khr_texture_basisu
        .as_ref()
        .map(|basisu| basisu.source);
    // The KTX2 source when it can be decoded, else the plain one.
    let image = if cfg!(feature = "ktx2") {
        basisu.or(entry.source)
    } else {
        entry.source.or(basisu)
    };
    let image = image.ok_or_else(|| format!("texture {texture} names no image"))?;
    if image >= document.images.len() {
        return Err(format!(
            "texture {texture}: image {image} out of range ({} defined)",
            document.images.len()
        ));
    }
    let next = jobs.len();
    let index = *textures_by_use.entry((image, kind)).or_insert_with(|| {
        jobs.push((image, kind));
        next
    });
    Ok(Some(index))
}

/// The image's file stem, else its index, plus the use.
fn image_name(document: &Document, image: usize, kind: TextureKind) -> String {
    let stem = document.images[image]
        .uri
        .as_deref()
        .filter(|uri| !uri.starts_with("data:"))
        .and_then(|uri| Path::new(uri).file_stem())
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| format!("image_{image}"));
    match kind {
        TextureKind::Color => stem,
        TextureKind::Linear => format!("{stem}_linear"),
        TextureKind::Normal => format!("{stem}_normal"),
    }
}

/// The width and height a PNG, JPEG or (with the `ktx2` feature) KTX2 header
/// declares, read without decoding the texels.
fn image_size(bytes: &[u8]) -> Result<(u32, u32), String> {
    #[cfg(feature = "ktx2")]
    if crate::ktx2::is_ktx2(bytes) {
        return crate::ktx2::ktx2_size(bytes);
    }
    if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        let reader = png::Decoder::new(Cursor::new(bytes))
            .read_info()
            .map_err(|error| format!("PNG header: {error}"))?;
        Ok((reader.info().width, reader.info().height))
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        let mut decoder = zune_jpeg::JpegDecoder::new(Cursor::new(bytes));
        decoder
            .decode_headers()
            .map_err(|error| format!("JPEG header: {error}"))?;
        let info = decoder
            .info()
            .ok_or_else(|| "the JPEG declares no frame".to_string())?;
        Ok((u32::from(info.width), u32::from(info.height)))
    } else if bytes.get(1..4) == Some(b"KTX".as_slice()) {
        Err("a KTX2 image needs pill_assets' `ktx2` feature".to_string())
    } else {
        Err("unsupported image (expected PNG, JPEG or KTX2)".to_string())
    }
}

/// Decodes PNG, JPEG or (with the `ktx2` feature) KTX2 into RGBA8.
fn decode_image(bytes: &[u8]) -> Result<(Vec<u8>, u32, u32), String> {
    #[cfg(feature = "ktx2")]
    if crate::ktx2::is_ktx2(bytes) {
        return crate::ktx2::ktx2_to_rgba8(bytes);
    }
    if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        decode_png(bytes)
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        decode_jpeg(bytes)
    } else if bytes.get(1..4) == Some(b"KTX".as_slice()) {
        Err("a KTX2 image needs pill_assets' `ktx2` feature".to_string())
    } else {
        Err("unsupported image (expected PNG, JPEG or KTX2)".to_string())
    }
}

/// Computes the blue of a normal map that holds 0 there, from a unit normal's red and green.
/// A map with any blue is left as it is: no outward normal has blue 0.
fn fill_missing_blue(rgba: &mut [u8]) {
    let texels = rgba.as_chunks_mut::<4>().0;
    if texels.iter().any(|texel| texel[2] != 0) {
        return;
    }
    for texel in texels {
        let x = f32::from(texel[0]) / 127.5 - 1.0;
        let y = f32::from(texel[1]) / 127.5 - 1.0;
        let z = (1.0 - x * x - y * y).max(0.0).sqrt();
        texel[2] = ((z + 1.0) * 127.5).round() as u8;
    }
}

fn decode_png(bytes: &[u8]) -> Result<(Vec<u8>, u32, u32), String> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder
        .read_info()
        .map_err(|error| format!("PNG header: {error}"))?;
    let size = reader
        .output_buffer_size()
        .ok_or_else(|| "the PNG declares no frame".to_string())?;
    let mut pixels = vec![0; size];
    let frame = reader
        .next_frame(&mut pixels)
        .map_err(|error| format!("PNG pixels: {error}"))?;
    pixels.truncate(frame.buffer_size());
    let rgba = match frame.color_type {
        png::ColorType::Rgba => pixels,
        png::ColorType::Rgb => pixels
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        png::ColorType::Grayscale => pixels.iter().flat_map(|&v| [v, v, v, 255]).collect(),
        png::ColorType::GrayscaleAlpha => pixels
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        png::ColorType::Indexed => return Err("the PNG palette was not expanded".to_string()),
    };
    Ok((rgba, frame.width, frame.height))
}

fn decode_jpeg(bytes: &[u8]) -> Result<(Vec<u8>, u32, u32), String> {
    let options = zune_jpeg::zune_core::options::DecoderOptions::default()
        .jpeg_set_out_colorspace(zune_jpeg::zune_core::colorspace::ColorSpace::RGBA);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(Cursor::new(bytes), options);
    let pixels = decoder
        .decode()
        .map_err(|error| format!("JPEG pixels: {error}"))?;
    let info = decoder
        .info()
        .ok_or_else(|| "the JPEG declares no frame".to_string())?;
    Ok((pixels, u32::from(info.width), u32::from(info.height)))
}

/// Reads one triangle primitive in world space: (vertices, indices, has tangents).
fn read_primitive(
    document: &Document,
    buffers: &[SceneBytes],
    primitive: &goth_gltf::Primitive<goth_gltf::default_extensions::Extensions>,
    world: &Matrix,
) -> Result<(Vec<SceneVertex>, Vec<u32>, bool), String> {
    let attributes = &primitive.attributes;
    let position = attributes
        .position
        .ok_or_else(|| "no POSITION".to_string())?;
    let positions = read_floats(document, buffers, position)?;
    let count = positions.len() / 3;
    let optional = |accessor: Option<usize>, width: usize| -> Result<Option<Vec<f32>>, String> {
        let Some(accessor) = accessor else {
            return Ok(None);
        };
        let values = read_floats(document, buffers, accessor)?;
        if values.len() != count * width {
            return Err(format!(
                "accessor {accessor}: {} values for {count} vertices",
                values.len()
            ));
        }
        Ok(Some(values))
    };
    let normals = optional(attributes.normal, 3)?;
    let uvs = optional(attributes.texcoord_0, 2)?;
    let tangents = optional(attributes.tangent, 4)?;

    let mut indices = match primitive.indices {
        Some(accessor) => read_indices(document, buffers, accessor)?,
        None => (0..count as u32).collect(),
    };
    if let Some(&index) = indices.iter().find(|&&index| index as usize >= count) {
        return Err(format!("index {index} past {count} vertices"));
    }
    indices.truncate(indices.len() / 3 * 3);

    // A mirroring transform turns the winding and the bitangent around.
    let (normal_matrix, determinant) = normal_matrix(world);
    let handedness = if determinant < 0.0 { -1.0 } else { 1.0 };
    if determinant < 0.0 {
        for triangle in indices.as_chunks_mut::<3>().0 {
            triangle.swap(1, 2);
        }
    }
    let vertices = (0..count)
        .map(|i| {
            let position = transform_point(
                world,
                [positions[i * 3], positions[i * 3 + 1], positions[i * 3 + 2]],
            );
            let normal = normals
                .as_ref()
                .map(|n| {
                    normalize(multiply3(
                        &normal_matrix,
                        [n[i * 3], n[i * 3 + 1], n[i * 3 + 2]],
                    ))
                })
                .unwrap_or([0.0, 1.0, 0.0]);
            let uv = uvs
                .as_ref()
                .map(|uv| [uv[i * 2], uv[i * 2 + 1]])
                .unwrap_or([0.0, 0.0]);
            let tangent = tangents
                .as_ref()
                .map(|t| {
                    let [x, y, z] = normalize(transform_vector(
                        world,
                        [t[i * 4], t[i * 4 + 1], t[i * 4 + 2]],
                    ));
                    [x, y, z, t[i * 4 + 3] * handedness]
                })
                .unwrap_or([0.0; 4]);
            SceneVertex {
                position,
                uv,
                normal,
                tangent,
            }
        })
        .collect();
    Ok((vertices, indices, tangents.is_some()))
}

// --- Accessors -----------------------------------------------------------------------------

/// Resolves (buffer, byte offset, stride, component size) of an accessor and
/// checks that every element lies inside the buffer.
fn accessor_layout<'a>(
    document: &Document,
    buffers: &'a [SceneBytes],
    accessor: usize,
) -> Result<(&'a [u8], usize, usize, usize), String> {
    let entry = document
        .accessors
        .get(accessor)
        .ok_or_else(|| format!("accessor {accessor} out of range"))?;
    if entry.sparse.is_some() {
        return Err(format!(
            "accessor {accessor} is sparse, which is not supported"
        ));
    }
    let view_index = entry
        .buffer_view
        .ok_or_else(|| format!("accessor {accessor} has no buffer view"))?;
    let view = document
        .buffer_views
        .get(view_index)
        .ok_or_else(|| format!("buffer view {view_index} out of range"))?;
    let buffer = buffers
        .get(view.buffer)
        .ok_or_else(|| format!("buffer {} out of range", view.buffer))?;
    let component_size = entry.component_type.byte_size();
    let element = entry.accessor_type.num_components() * component_size;
    let stride = view.byte_stride.unwrap_or(element);
    let base = view.byte_offset + entry.byte_offset;
    let end = match entry.count {
        0 => base,
        count => (count - 1)
            .checked_mul(stride)
            .and_then(|last| last.checked_add(base + element))
            .unwrap_or(usize::MAX),
    };
    if end > buffer.len() {
        return Err(format!(
            "accessor {accessor} reads up to byte {end}, its buffer has {}",
            buffer.len()
        ));
    }
    Ok((&buffer[..], base, stride, component_size))
}

/// Every component of a float (or normalised integer) accessor, flattened.
fn read_floats(
    document: &Document,
    buffers: &[SceneBytes],
    accessor: usize,
) -> Result<Vec<f32>, String> {
    let (buffer, base, stride, size) = accessor_layout(document, buffers, accessor)?;
    let entry = &document.accessors[accessor];
    let components = entry.accessor_type.num_components();
    let normalized = entry.normalized;
    let mut out = Vec::with_capacity(entry.count * components);
    for element in 0..entry.count {
        for component in 0..components {
            let at = base + element * stride + component * size;
            let bytes = &buffer[at..at + size];
            let raw = match entry.component_type {
                ComponentType::Float => {
                    f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
                }
                ComponentType::UnsignedByte => bytes[0] as f32,
                ComponentType::UnsignedShort => u16::from_le_bytes([bytes[0], bytes[1]]) as f32,
                ComponentType::Byte => bytes[0] as i8 as f32,
                ComponentType::Short => i16::from_le_bytes([bytes[0], bytes[1]]) as f32,
                ComponentType::UnsignedInt => {
                    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as f32
                }
            };
            out.push(if normalized {
                decode_normalized(entry.component_type, raw)
            } else {
                raw
            });
        }
    }
    Ok(out)
}

/// An index accessor as `u32`.
fn read_indices(
    document: &Document,
    buffers: &[SceneBytes],
    accessor: usize,
) -> Result<Vec<u32>, String> {
    let (buffer, base, stride, _) = accessor_layout(document, buffers, accessor)?;
    let entry = &document.accessors[accessor];
    (0..entry.count)
        .map(|element| {
            let at = base + element * stride;
            match entry.component_type {
                ComponentType::UnsignedInt => Ok(u32::from_le_bytes([
                    buffer[at],
                    buffer[at + 1],
                    buffer[at + 2],
                    buffer[at + 3],
                ])),
                ComponentType::UnsignedShort => {
                    Ok(u16::from_le_bytes([buffer[at], buffer[at + 1]]) as u32)
                }
                ComponentType::UnsignedByte => Ok(buffer[at] as u32),
                other => Err(format!("accessor {accessor}: {other:?} indices")),
            }
        })
        .collect()
}

/// glTF's normalised integer decode; the most negative signed value maps below -1, so it clamps.
fn decode_normalized(component_type: ComponentType, raw: f32) -> f32 {
    match component_type {
        ComponentType::UnsignedByte => raw / 255.0,
        ComponentType::UnsignedShort => raw / 65535.0,
        ComponentType::Byte => (raw / 127.0).max(-1.0),
        ComponentType::Short => (raw / 32767.0).max(-1.0),
        ComponentType::Float | ComponentType::UnsignedInt => raw,
    }
}

/// The bytes of a buffer view (an image stored inside a buffer).
fn buffer_view_bytes(
    document: &Document,
    buffers: &[SceneBytes],
    view: usize,
) -> Result<SceneBytes, String> {
    let entry = document
        .buffer_views
        .get(view)
        .ok_or_else(|| format!("buffer view {view} out of range"))?;
    buffers
        .get(entry.buffer)
        .filter(|buffer| entry.byte_offset + entry.byte_length <= buffer.len())
        .map(|buffer| {
            let start = buffer.range.start + entry.byte_offset;
            SceneBytes {
                file: Arc::clone(&buffer.file),
                range: start..start + entry.byte_length,
            }
        })
        .ok_or_else(|| format!("buffer view {view} exceeds its buffer"))
}

// --- Uris ----------------------------------------------------------------------------------

/// The payload of a base64 `data:` uri.
fn decode_data_uri(uri: &str) -> Result<Vec<u8>, String> {
    let (_, payload) = uri
        .split_once(";base64,")
        .ok_or_else(|| "only base64 data: uris are supported".to_string())?;
    let mut out = Vec::with_capacity(payload.len() / 4 * 3);
    let (mut bits, mut bit_count) = (0u32, 0);
    for byte in payload.bytes().filter(|&byte| byte != b'=') {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err("invalid base64 in a data: uri".to_string()),
        };
        bits = (bits << 6) | u32::from(value);
        bit_count += 6;
        if bit_count >= 8 {
            bit_count -= 8;
            out.push((bits >> bit_count) as u8);
        }
    }
    Ok(out)
}

/// A relative uri with its `%XX` escapes resolved.
fn percent_decode(uri: &str) -> String {
    let bytes = uri.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |at: usize| bytes.get(at).and_then(|&b| (b as char).to_digit(16));
        match (bytes[i], hex(i + 1), hex(i + 2)) {
            (b'%', Some(high), Some(low)) => {
                out.push((high * 16 + low) as u8);
                i += 3;
            }
            (byte, _, _) => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

// --- Matrices ------------------------------------------------------------------------------

fn local_matrix(transform: NodeTransform) -> Matrix {
    match transform {
        NodeTransform::Matrix(matrix) => matrix,
        NodeTransform::Set {
            translation: [tx, ty, tz],
            rotation: [x, y, z, w],
            scale: [sx, sy, sz],
        } => [
            (1.0 - 2.0 * (y * y + z * z)) * sx,
            2.0 * (x * y + z * w) * sx,
            2.0 * (x * z - y * w) * sx,
            0.0,
            2.0 * (x * y - z * w) * sy,
            (1.0 - 2.0 * (x * x + z * z)) * sy,
            2.0 * (y * z + x * w) * sy,
            0.0,
            2.0 * (x * z + y * w) * sz,
            2.0 * (y * z - x * w) * sz,
            (1.0 - 2.0 * (x * x + y * y)) * sz,
            0.0,
            tx,
            ty,
            tz,
            1.0,
        ],
    }
}

fn multiply(a: &Matrix, b: &Matrix) -> Matrix {
    let mut out = [0.0; 16];
    for column in 0..4 {
        for row in 0..4 {
            out[column * 4 + row] = (0..4).map(|k| a[k * 4 + row] * b[column * 4 + k]).sum();
        }
    }
    out
}

fn transform_point(m: &Matrix, [x, y, z]: [f32; 3]) -> [f32; 3] {
    let [a, b, c] = transform_vector(m, [x, y, z]);
    [a + m[12], b + m[13], c + m[14]]
}

fn transform_vector(m: &Matrix, [x, y, z]: [f32; 3]) -> [f32; 3] {
    [
        m[0] * x + m[4] * y + m[8] * z,
        m[1] * x + m[5] * y + m[9] * z,
        m[2] * x + m[6] * y + m[10] * z,
    ]
}

/// The cofactor matrix of the upper 3×3 (rows), signed so it maps normals
/// like the inverse transpose, and the 3×3 determinant.
fn normal_matrix(m: &Matrix) -> ([[f32; 3]; 3], f32) {
    let a = |row: usize, column: usize| m[column * 4 + row];
    let cofactor = [
        [
            a(1, 1) * a(2, 2) - a(1, 2) * a(2, 1),
            a(1, 2) * a(2, 0) - a(1, 0) * a(2, 2),
            a(1, 0) * a(2, 1) - a(1, 1) * a(2, 0),
        ],
        [
            a(0, 2) * a(2, 1) - a(0, 1) * a(2, 2),
            a(0, 0) * a(2, 2) - a(0, 2) * a(2, 0),
            a(0, 1) * a(2, 0) - a(0, 0) * a(2, 1),
        ],
        [
            a(0, 1) * a(1, 2) - a(0, 2) * a(1, 1),
            a(0, 2) * a(1, 0) - a(0, 0) * a(1, 2),
            a(0, 0) * a(1, 1) - a(0, 1) * a(1, 0),
        ],
    ];
    let determinant =
        a(0, 0) * cofactor[0][0] + a(0, 1) * cofactor[0][1] + a(0, 2) * cofactor[0][2];
    let sign = if determinant < 0.0 { -1.0 } else { 1.0 };
    (
        cofactor.map(|row| row.map(|value| value * sign)),
        determinant,
    )
}

fn multiply3(rows: &[[f32; 3]; 3], [x, y, z]: [f32; 3]) -> [f32; 3] {
    rows.map(|row| row[0] * x + row[1] * y + row[2] * z)
}

fn normalize([x, y, z]: [f32; 3]) -> [f32; 3] {
    let length = (x * x + y * y + z * z).sqrt();
    if length > 0.0 {
        [x / length, y / length, z / length]
    } else {
        [0.0, 1.0, 0.0]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base64(bytes: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let value = chunk.iter().enumerate().fold(0u32, |value, (i, &byte)| {
                value | u32::from(byte) << (16 - 8 * i)
            });
            for i in 0..4 {
                if i <= chunk.len() {
                    out.push(TABLE[(value >> (18 - 6 * i) & 63) as usize] as char);
                } else {
                    out.push('=');
                }
            }
        }
        out
    }

    /// One triangle (0,0,0) (1,0,0) (0,1,0), u16 indices, under a node with `node_json`.
    fn triangle_gltf(node_json: &str, materials_json: &str, buffer_uri: Option<&str>) -> String {
        let mut bytes = Vec::new();
        for value in [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        for index in [0u16, 1, 2, 0] {
            bytes.extend_from_slice(&index.to_le_bytes());
        }
        let uri = buffer_uri.map_or_else(
            || format!("data:application/octet-stream;base64,{}", base64(&bytes)),
            str::to_string,
        );
        format!(
            r#"{{"asset":{{"version":"2.0"}},"scene":0,"scenes":[{{"nodes":[0]}}],
            "nodes":[{{"mesh":0{node_json}}}],
            "meshes":[{{"primitives":[{{"attributes":{{"POSITION":0}},"indices":1,"material":0}}]}}],
            "materials":[{materials_json}],
            "buffers":[{{"uri":"{uri}","byteLength":{}}}],
            "bufferViews":[{{"buffer":0,"byteOffset":0,"byteLength":36}},{{"buffer":0,"byteOffset":36,"byteLength":6}}],
            "accessors":[{{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3"}},
                         {{"bufferView":1,"componentType":5123,"count":3,"type":"SCALAR"}}]}}"#,
            bytes.len()
        )
    }

    #[test]
    fn gltf_node_translation_bakes_world_space_vertex_positions() {
        let gltf = triangle_gltf(r#","translation":[1,2,3]"#, "{}", None);
        let scene = parse(gltf.as_bytes(), |_| Err("no files".to_string())).expect("parses");
        let positions: Vec<[f32; 3]> = scene.meshes[0]
            .vertices
            .iter()
            .map(|vertex| vertex.position)
            .collect();
        assert_eq!(
            positions,
            vec![[1.0, 2.0, 3.0], [2.0, 2.0, 3.0], [1.0, 3.0, 3.0]]
        );
        assert_eq!(scene.meshes[0].indices, vec![0, 1, 2]);
    }

    #[test]
    fn gltf_material_factors_without_textures_give_factors_and_no_texture_indices() {
        let material = r#"{"pbrMetallicRoughness":{"baseColorFactor":[0.5,0.25,1,1],"metallicFactor":0.2,"roughnessFactor":0.7},"emissiveFactor":[1,0,0]}"#;
        let scene = parse(triangle_gltf("", material, None).as_bytes(), |_| {
            Err("no files".to_string())
        })
        .expect("parses");
        let material = &scene.materials[0];
        assert_eq!(material.base_color_factor, [0.5, 0.25, 1.0, 1.0]);
        assert_eq!((material.metallic, material.roughness), (0.2, 0.7));
        assert_eq!(material.emissive_factor, [1.0, 0.0, 0.0]);
        assert_eq!(
            (
                material.base_color,
                material.normal,
                material.metallic_roughness,
                material.emissive
            ),
            (None, None, None, None)
        );
        assert!(scene.textures.is_empty());
    }

    #[test]
    fn normal_map_with_blue_0_gets_the_blue_of_a_unit_normal() {
        let mut rgba = vec![128, 128, 0, 255, 218, 128, 0, 255];
        fill_missing_blue(&mut rgba);
        for texel in rgba.as_chunks::<4>().0 {
            let [x, y, z] =
                [texel[0], texel[1], texel[2]].map(|value| f32::from(value) / 127.5 - 1.0);
            assert!(z > 0.0, "{texel:?} points into the surface");
            assert!(
                ((x * x + y * y + z * z).sqrt() - 1.0).abs() < 0.01,
                "{texel:?} is not unit length"
            );
        }
    }

    #[test]
    fn normal_map_with_blue_present_is_unchanged() {
        let stored = vec![128, 128, 0, 255, 218, 128, 200, 255];
        let mut rgba = stored.clone();
        fill_missing_blue(&mut rgba);
        assert_eq!(rgba, stored);
    }

    #[test]
    fn gltf_missing_buffer_error_names_the_uri() {
        let gltf = triangle_gltf("", "{}", Some("geometry.bin"));
        let error = parse(gltf.as_bytes(), |uri| Err(format!("{uri} not found")))
            .expect_err("the buffer is missing");
        assert!(error.contains("geometry.bin"), "{error}");
    }

    #[test]
    fn normalized_signed_minimum_clamps_to_minus_one() {
        assert_eq!(decode_normalized(ComponentType::Short, -32768.0), -1.0);
        assert_eq!(decode_normalized(ComponentType::Byte, -128.0), -1.0);
        assert_eq!(decode_normalized(ComponentType::Byte, 127.0), 1.0);
    }

    /// The triangle as a GLB whose BIN chunk also holds a 1x1 PNG, used as the base colour.
    #[test]
    fn glb_embedded_image_is_a_range_of_the_file() {
        let mut png_bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut png_bytes, 1, 1);
        encoder.set_color(png::ColorType::Rgba);
        let mut writer = encoder.write_header().expect("a header");
        writer.write_image_data(&[9, 8, 7, 255]).expect("a texel");
        drop(writer);
        let mut json = format!(
            r#"{{"asset":{{"version":"2.0"}},"buffers":[{{"byteLength":{0}}}],
            "bufferViews":[{{"buffer":0,"byteOffset":0,"byteLength":{0}}}],
            "images":[{{"bufferView":0,"mimeType":"image/png"}}],"textures":[{{"source":0}}],
            "materials":[{{"pbrMetallicRoughness":{{"baseColorTexture":{{"index":0}}}}}}]}}"#,
            png_bytes.len()
        );
        while json.len() % 4 != 0 {
            json.push(' ');
        }
        let mut glb = b"glTF".to_vec();
        let total = 28 + json.len() + png_bytes.len();
        for word in [2, total as u32, json.len() as u32, 0x4E4F_534A] {
            glb.extend(word.to_le_bytes());
        }
        glb.extend(json.as_bytes());
        glb.extend((png_bytes.len() as u32).to_le_bytes());
        glb.extend(0x004E_4942_u32.to_le_bytes());
        glb.extend(&png_bytes);

        let scene = parse(&glb, |_| Err("no files".to_string())).expect("parses");

        let texture = &scene.textures[0];
        assert_eq!(**texture.encoded(), png_bytes[..]);
        assert_eq!(
            decode_texture(texture.encoded(), texture.kind),
            Ok((vec![9, 8, 7, 255], 1, 1))
        );
    }

    #[test]
    fn gltf_mirroring_node_flips_the_winding() {
        let gltf = triangle_gltf(r#","scale":[-1,1,1]"#, "{}", None);
        let scene = parse(gltf.as_bytes(), |_| Err("no files".to_string())).expect("parses");
        assert_eq!(scene.meshes[0].indices, vec![0, 2, 1]);
    }
}
