//! The cube a sky is sampled from, on the processor.
//!
//! # Responsibilities
//!
//! - Turn an environment texture into six packed faces once per content
//!   version ([`CubemapCache::ensure`]): a cubemap is unpacked as it is stored,
//!   and an equirectangular panorama is projected with the same projection the
//!   data crate uses at import ([`project_equirect_to_cubemap`]).
//! - Sample those faces by direction, bilinearly and across a face seam
//!   ([`CachedCubemap::sample_direction`]).
//!
//! # Design
//!
//! A direction is turned into a face and a position on it once, and the four
//! texels a bilinear sample needs are found by turning each one's position back
//! into a direction: a position outside the face lands in the neighbouring one
//! by construction, which is what makes a sample across a seam blend both faces
//! rather than clamp at the edge.
//!
//! The faces are packed RGB565 like every other texture this renderer keeps, so
//! a sample decodes through the same table a material's does. An environment
//! texture is high dynamic range, so the pack encodes linear light to sRGB and
//! clamps above 1.0: a sky's sun loses its excess brightness here, which a board
//! with no HDR target shows anyway.
//!
//! Nothing samples a cube yet: the generated shaders the processor runs have no
//! cube slot, so this cache waits for the shader that reads it (the skybox
//! fragment, once the processor can run one).

// External crates
use half::f16;
use pill_engine::{AssetManager, Handle};
use pill_rendering::assets::{
    cube_face_direction, project_equirect_to_cubemap, Texture, TextureType,
};
use pill_rendering::color_space::linear_to_srgb;

// Current crate
use crate::framebuffer::{pack_rgb565, unpack_rgb565_linear};

// =============================================================================
// Constants
// =============================================================================

/// How many faces make a cubemap.
pub const FACE_COUNT: usize = 6;

// =============================================================================
// CachedCubemap
// =============================================================================

/// One environment texture's six faces, packed, and how to read them.
pub struct CachedCubemap {
    /// The asset key the faces were built from.
    key: u64,
    /// The asset's content version when they were built.
    version: u64,
    /// Texels across one face.
    face_size: u32,
    /// The faces in layer order - `+X`, `-X`, `+Y`, `-Y`, `+Z`, `-Z` - each
    /// `face_size * face_size` packed texels long.
    faces: Vec<Vec<u16>>,
}

impl CachedCubemap {
    /// Texels across one face.
    pub fn face_size(&self) -> u32 {
        self.face_size
    }

    /// The memory this cubemap holds, in bytes.
    pub fn bytes(&self) -> u64 {
        self.faces.iter().map(|face| face.len() as u64 * 2).sum()
    }

    /// Reads the colour a direction looks at, as linear light.
    ///
    /// The sample is bilinear: the four texels around the direction's centre are
    /// mixed in proportion to how close it is to each. A sample near a face's
    /// edge takes its neighbours from the face the direction leads into, so the
    /// two sides of a seam blend instead of stepping.
    pub fn sample_direction(&self, direction: [f32; 3]) -> [f32; 3] {
        if self.faces.len() != FACE_COUNT || self.face_size == 0 {
            return [0.0; 3];
        }
        let (face, u, v) = direction_to_face_uv(direction);
        let size = self.face_size as f32;
        let x = u * size - 0.5;
        let y = v * size - 0.5;
        let first_x = x.floor();
        let first_y = y.floor();
        let blend_x = x - first_x;
        let blend_y = y - first_y;

        // A tap is the texel at `first + offset`; its direction is the one that
        // position on the face looks along, which the face table gives even when
        // the position lies outside the face.
        let tap = |offset_x: f32, offset_y: f32| {
            let s = 2.0 * (first_x + offset_x + 0.5) / size - 1.0;
            let t = 2.0 * (first_y + offset_y + 0.5) / size - 1.0;
            let direction = cube_face_direction(face, s, t);
            self.read_nearest([direction.x, direction.y, direction.z])
        };

        let top_left = tap(0.0, 0.0);
        let top_right = tap(1.0, 0.0);
        let bottom_left = tap(0.0, 1.0);
        let bottom_right = tap(1.0, 1.0);
        std::array::from_fn(|channel| {
            let top = top_left[channel] + (top_right[channel] - top_left[channel]) * blend_x;
            let bottom =
                bottom_left[channel] + (bottom_right[channel] - bottom_left[channel]) * blend_x;
            top + (bottom - top) * blend_y
        })
    }

    /// Reads the texel a direction falls in, with no filtering, as linear light.
    fn read_nearest(&self, direction: [f32; 3]) -> [f32; 3] {
        let (face, u, v) = direction_to_face_uv(direction);
        let size = self.face_size as usize;
        let column = ((u * self.face_size as f32) as usize).min(size - 1);
        let row = ((v * self.face_size as f32) as usize).min(size - 1);
        match self
            .faces
            .get(face)
            .and_then(|texels| texels.get(row * size + column))
        {
            Some(texel) => unpack_rgb565_linear(*texel),
            None => [0.0; 3],
        }
    }
}

// =============================================================================
// CubemapCache
// =============================================================================

/// The cube pictures the frame samples, built once each.
///
/// A cubemap is expensive to build - a panorama becomes six faces, each a
/// bilinear sample of it - so it is built once per content version, the same way
/// a packed texture is. The list is short, so a linear search costs less than the
/// bookkeeping of a map.
#[derive(Default)]
pub struct CubemapCache {
    entries: Vec<CachedCubemap>,
}

impl CubemapCache {
    /// An empty cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Forgets every cached cubemap.
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Returns the index of `handle`'s faces, building them first when the cache
    /// holds none at the asset's current version.
    ///
    /// `None` when the handle names no live texture, when the texture is neither
    /// an environment panorama nor a cubemap, or when its texels disagree with
    /// its dimensions.
    pub fn ensure(&mut self, assets: &AssetManager, handle: Handle<Texture>) -> Option<usize> {
        let version = assets.content_version(handle)?;
        let key = pill_rendering::assets::asset_key(handle);
        if let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.key == key && entry.version == version)
        {
            return Some(index);
        }

        let texture = assets.get(handle)?;
        let (faces, face_size) = match texture.texture_type {
            TextureType::Cubemap => {
                let expected = FACE_COUNT * (texture.width * texture.height) as usize * 8;
                if texture.rgba.len() != expected || texture.width == 0 || texture.height == 0 {
                    return None;
                }
                let stored = decode_faces(&texture.rgba);
                let floats_per_face = texture.width as usize * texture.height as usize * 4;
                (
                    stored
                        .chunks(floats_per_face)
                        .map(pack_face)
                        .collect::<Vec<_>>(),
                    texture.width,
                )
            }
            TextureType::Equirect => {
                let (width, height) = (texture.width, texture.height);
                let expected = width as usize * height as usize * 8;
                if texture.rgba.len() != expected || width == 0 || height == 0 {
                    return None;
                }
                // The size the data crate projects a panorama to at import, so
                // the two sample the same texels.
                let face_size = (width / 4).max(1);
                let panorama = decode_texels(&texture.rgba);
                let projected = project_equirect_to_cubemap(&panorama, width, height, face_size);
                let per_face = (face_size as usize).pow(2) * 4;
                (
                    projected
                        .chunks(per_face)
                        .map(pack_face)
                        .collect::<Vec<_>>(),
                    face_size,
                )
            }
            TextureType::Color | TextureType::Normal => return None,
        };
        if faces.len() != FACE_COUNT {
            return None;
        }

        let entry = match self.entries.iter().position(|entry| entry.key == key) {
            Some(index) => index,
            None => {
                self.entries.push(CachedCubemap {
                    key,
                    version,
                    face_size: 0,
                    faces: Vec::new(),
                });
                self.entries.len() - 1
            }
        };
        let cached = &mut self.entries[entry];
        cached.version = version;
        cached.face_size = face_size;
        cached.faces = faces;
        Some(entry)
    }

    /// Returns the cubemap at `index`, which a previous [`Self::ensure`]
    /// returned.
    pub fn entry(&self, index: usize) -> Option<&CachedCubemap> {
        self.entries.get(index)
    }

    /// How many cubemaps are cached.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether nothing is cached.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// The face a direction looks into, and where on it, in `[0, 1]` from that
/// face's top-left corner.
///
/// This is the inverse of the data crate's [`cube_face_direction`]: the axis the
/// direction leans on most names the face, and the other two components place the
/// point across it. A direction of zero reads the middle of `+X`.
pub fn direction_to_face_uv(direction: [f32; 3]) -> (usize, f32, f32) {
    let [x, y, z] = direction;
    let (axis, absolute) = [(0, x.abs()), (1, y.abs()), (2, z.abs())]
        .into_iter()
        .max_by(|left, right| left.1.total_cmp(&right.1))
        .unwrap_or((0, 0.0));
    if !absolute.is_finite() || absolute == 0.0 {
        return (0, 0.5, 0.5);
    }
    let (face, s, t) = match axis {
        0 if x > 0.0 => (0, -z / x, -y / x),
        0 => (1, z / -x, -y / -x),
        1 if y > 0.0 => (2, x / y, z / y),
        1 => (3, x / -y, -z / -y),
        2 if z > 0.0 => (4, x / z, -y / z),
        _ => (5, -x / -z, -y / -z),
    };
    (face, (s + 1.0) * 0.5, (t + 1.0) * 0.5)
}

/// One face's linear RGBA texels as packed RGB565.
///
/// An environment texture is linear light, so each channel is encoded to sRGB
/// before it is packed, which is the encoding every other packed texel this
/// renderer keeps uses. A value above 1.0 packs as white.
fn pack_face(texels: &[f32]) -> Vec<u16> {
    texels
        .as_chunks::<4>()
        .0
        .iter()
        .map(|texel| {
            pack_rgb565(
                linear_to_srgb(texel[0]),
                linear_to_srgb(texel[1]),
                linear_to_srgb(texel[2]),
            )
        })
        .collect()
}

/// The linear RGBA texels an environment texture stores, as floats.
fn decode_texels(stored: &[u8]) -> Vec<f32> {
    stored
        .as_chunks::<2>()
        .0
        .iter()
        .map(|channel| f16::from_le_bytes([channel[0], channel[1]]).to_f32())
        .collect()
}

/// Every face of a stored cubemap, one after another, as linear RGBA floats.
fn decode_faces(stored: &[u8]) -> Vec<f32> {
    decode_texels(stored)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// A cubemap whose six faces are flat colours, one per axis: `+X` red, `-X`
    /// green, `+Y` blue, `-Y` yellow, `+Z` magenta and `-Z` cyan.
    fn axis_colours(assets: &mut AssetManager) -> Handle<Texture> {
        let colours = [
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
            [1.0, 1.0, 0.0],
            [1.0, 0.0, 1.0],
            [0.0, 1.0, 1.0],
        ];
        let face_size = 4;
        let mut bytes = Vec::new();
        for colour in colours {
            for _ in 0..face_size * face_size {
                for channel in [colour[0], colour[1], colour[2], 1.0] {
                    bytes.extend_from_slice(&f16::from_f32(channel).to_le_bytes());
                }
            }
        }
        // Built face by face rather than projected from a panorama: a
        // constructor that takes a panorama would project this one.
        let texture = Texture::from_rgba("axis", TextureType::Cubemap, bytes, face_size, face_size)
            .expect("six faces of one colour");
        assets.add_named("axis", texture).expect("a free name")
    }

    /// A direction down each axis reads the face that axis names.
    #[test]
    fn each_axis_reads_its_faces_centre_texel() {
        let mut assets = AssetManager::new();
        let handle = axis_colours(&mut assets);
        let mut cache = CubemapCache::new();
        let index = cache.ensure(&assets, handle).expect("a cubemap");
        let cubemap = cache.entry(index).expect("the entry just added");
        assert_eq!(cubemap.face_size(), 4);

        for (direction, expected) in [
            ([1.0, 0.0, 0.0], [1.0, 0.0, 0.0]),
            ([-1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
            ([0.0, 1.0, 0.0], [0.0, 0.0, 1.0]),
            ([0.0, -1.0, 0.0], [1.0, 1.0, 0.0]),
            ([0.0, 0.0, 1.0], [1.0, 0.0, 1.0]),
            ([0.0, 0.0, -1.0], [0.0, 1.0, 1.0]),
        ] {
            let sampled = cubemap.sample_direction(direction);
            for (channel, wanted) in sampled.iter().zip(expected) {
                assert!(
                    (channel - wanted).abs() < 0.02,
                    "looking along {direction:?} read {sampled:?}, expected {expected:?}"
                );
            }
        }
    }

    /// A sample between two faces reads both, which is what stops a sky showing
    /// a seam line.
    #[test]
    fn a_sample_across_a_seam_blends_both_faces() {
        let mut assets = AssetManager::new();
        let handle = axis_colours(&mut assets);
        let mut cache = CubemapCache::new();
        let index = cache.ensure(&assets, handle).expect("a cubemap");
        let cubemap = cache.entry(index).expect("the entry just added");

        // Between `+X` red and `+Y` blue, a hair off the edge so the four taps
        // straddle it.
        let length = (2.0_f32).sqrt();
        let seam = cubemap.sample_direction([1.0 / length, 1.0 / length, 0.0]);
        assert!(
            seam[0] > 0.1 && seam[2] > 0.1,
            "a seam sample read {seam:?}, which is one face rather than a blend"
        );
    }

    /// A panorama's centre texel becomes the `+Z` face's centre, which is the one
    /// place the arrangement of a panorama is worth pinning down.
    #[test]
    fn a_panorama_projects_its_centre_onto_the_face_ahead() {
        let mut assets = AssetManager::new();
        // A 4x2 panorama whose middle texel is red and whose rest is black.
        let (width, height) = (4, 2);
        let mut texels = vec![0.0_f32; (width * height * 4) as usize];
        let centre = ((height / 2) * width + width / 2) as usize * 4;
        texels[centre] = 1.0;
        texels[centre + 3] = 1.0;
        let texture =
            Texture::from_rgba_f32("panorama", TextureType::Equirect, &texels, width, height)
                .expect("a panorama");
        let handle = assets.add_named("panorama", texture).expect("a free name");
        let mut cache = CubemapCache::new();
        let index = cache.ensure(&assets, handle).expect("a cubemap");
        let cubemap = cache.entry(index).expect("the entry just added");

        // A panorama is projected at a quarter of its width, so this one has one
        // texel a face: every direction reads the texel its face was built from.
        assert_eq!(cubemap.face_size(), 1);
        // A panorama's middle is the direction `-Z`, and one texel a face means
        // the sample mixes the four texels its centre falls between, so a quarter
        // of it is red.
        let ahead = cubemap.sample_direction([0.0, 0.0, -1.0]);
        assert!(
            ahead[0] > 0.1,
            "looking down -Z read {ahead:?} instead of the panorama's centre"
        );

        // A colour texture is not an environment, so a cold cache refuses it.
        // (A cache that already holds a cubemap answers by key, and two stores
        // number their first asset the same way, so this one starts empty.)
        let mut fresh = CubemapCache::new();
        let mut plain = AssetManager::new();
        let colour = plain
            .add_named(
                "colour",
                Texture::from_rgba("colour", TextureType::Color, vec![255; 16], 2, 2)
                    .expect("a 2x2 RGBA texture"),
            )
            .expect("a free name");
        assert!(fresh.ensure(&plain, colour).is_none());
    }
}
