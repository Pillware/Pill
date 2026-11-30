//! The packed copies of the textures a frame samples.
//!
//! # Responsibilities
//!
//! - Convert a colour or normal texture's 8-bit texels into packed RGB565 once,
//!   when the asset's content version moves ([`TextureCache::ensure`]).
//! - Place each texture in RAM or on the flash side of a RAM budget, by size,
//!   honouring the placement its own `.meta` names ([`TextureCache::place`],
//!   [`Placement`]).
//! - Sample the texels, returning linear light, whether they are packed in RAM
//!   or read from their stored bytes: nearest-neighbour at the base level
//!   ([`CachedTexture::sample_nearest`]) or bilinear at a level of the mip chain
//!   ([`CachedTexture::sample_bilinear`]).
//! - Build that chain once per content version for a profile that keeps one
//!   ([`TextureCache::with_settings`]).
//! - Reuse each entry's buffer, so a texture re-imported mid-run allocates no
//!   new memory.
//!
//! # Design
//!
//! A texture is converted once per content version, not once per frame: a
//! 256x256 base-colour map is 128 KiB of RGB565, and rebuilding it every frame
//! would cost more than drawing with it. The cache is keyed by the asset key
//! the frame carries, which packs the handle's index and generation, so a slot
//! reused for a new texture never reads the old texels.
//!
//! Only colour and normal textures are converted. An environment texture holds
//! half-float texels and is never a material's base-colour map, so it is left
//! out instead of being misread as 8-bit channels.
//!
//! The cache stores the texels sRGB-encoded, as the file and the display both
//! are. Sampling decodes them to linear light, because the lighting that reads
//! them multiplies in linear light; the pack that writes the panel encodes the
//! result again.
//!
//! A mip chain is a third of the base picture again, so only a profile that asks
//! for one pays for it, and only for a texture that is resident: a texture read
//! from flash is sampled at its base level, because a chain would be the RAM the
//! budget refused it. Each level is a 2x2 average in linear light, taken before
//! the sRGB encoding, which is what a GPU's own downsample does.

// Standard library
use std::cell::{Cell, OnceCell};

// External crates
use pill_engine::{AssetManager, Handle};
use pill_rendering::assets::Texture;
use pill_rendering::color_space::linear_to_srgb;

// Current crate
use crate::framebuffer::{pack_rgb565, unpack_rgb565_linear};

// =============================================================================
// Placement
// =============================================================================

/// Where a texture's packed texels live.
///
/// A board has a flash it reads and a RAM it holds: a texture whose packed copy
/// fits the profile's texture budget is converted once and kept, and the rest
/// are read as they are sampled. This is the vocabulary for that choice; a
/// texture whose `.meta` names one is placed there whatever its size.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Placement {
    /// The RAM budget decides: resident while there is room, from the stored
    /// texels after that.
    #[default]
    Auto,
    /// Kept in RAM whatever the budget says.
    Ram,
    /// Read from the stored texels whatever the budget says.
    Flash,
}

impl Placement {
    /// The name a `.meta` file and the resolved plan use for it.
    pub fn name(self) -> &'static str {
        match self {
            Placement::Auto => "auto",
            Placement::Ram => "ram",
            Placement::Flash => "flash",
        }
    }

    /// The placement this name means, or `None` when it is not one.
    pub fn from_name(name: &str) -> Option<Placement> {
        [Placement::Auto, Placement::Ram, Placement::Flash]
            .into_iter()
            .find(|placement| placement.name() == name)
    }
}

// =============================================================================
// CachedTexture
// =============================================================================

/// One texture's texels: packed in RAM, or kept as they are stored.
pub struct CachedTexture {
    /// The asset key the texels were converted from.
    key: u64,
    /// The asset's content version when they were converted.
    version: u64,
    /// Texels across.
    width: u32,
    /// Texel rows.
    height: u32,
    /// Where this texture was placed.
    placement: Placement,
    /// The packed texels of the base level, when it is resident.
    texels: Vec<u16>,
    /// The coarser levels of the mip chain, each half the level before it. Empty
    /// when the profile keeps no chain or the texture is read from flash.
    mips: Vec<Vec<u16>>,
    /// The stored 8-bit texels, when it is read from flash.
    stored: Vec<u8>,
    /// The packed copy a flash-resident texture gets the first time a shader
    /// samples it directly, which is what the per-pixel tier does.
    packed: OnceCell<Vec<u16>>,
}

impl CachedTexture {
    /// Reads the texel a texture coordinate points at, with no filtering, as
    /// linear light.
    ///
    /// `(0.0, 0.0)` is the top-left texel and `(1.0, 1.0)` the bottom-right
    /// one, which is the orientation the mesh decoder produces. A coordinate
    /// outside `0.0..=1.0` reads the nearest edge texel, as a clamped sampler
    /// does on the GPU. A texture with no texels samples as black.
    ///
    /// A resident texture reads its packed copy and a flash-resident one packs
    /// the stored texel it needs, so both answer with the same value: the
    /// packing is the same quantisation either way.
    #[inline]
    pub fn sample_nearest(&self, u: f32, v: f32) -> [f32; 3] {
        let width = self.width as usize;
        let height = self.height as usize;
        if width == 0 || height == 0 {
            return [0.0; 3];
        }
        let x = ((u.clamp(0.0, 1.0) * width as f32) as usize).min(width - 1);
        let y = ((v.clamp(0.0, 1.0) * height as f32) as usize).min(height - 1);
        let index = y * width + x;
        match self.packed.get() {
            Some(packed) => unpack_rgb565_linear(packed[index]),
            None if !self.texels.is_empty() => unpack_rgb565_linear(self.texels[index]),
            None => unpack_rgb565_linear(pack_stored(&self.stored, index)),
        }
    }

    /// Reads a texture coordinate bilinearly at `level` of the mip chain, as
    /// linear light.
    ///
    /// A sample lands between four texel centres, so it is the average of those
    /// four weighted by how close it is to each; a sample exactly at a texel's
    /// centre is that texel. `level` is clamped to the coarsest level the
    /// texture holds, and a texture with no chain answers from the base level, so
    /// a caller that sizes a level from the geometry never reads past the end.
    /// The address mode is clamped, as [`Self::sample_nearest`] is.
    #[inline]
    pub fn sample_bilinear(&self, u: f32, v: f32, level: u32) -> [f32; 3] {
        let level = level.min(self.coarsest_level());
        let (width, height) = self.level_dimensions(level);
        let texels = self.level_texels(level);
        if width == 0 || height == 0 || texels.is_empty() {
            return [0.0; 3];
        }
        let width_usize = width as usize;
        let height_usize = height as usize;

        // Texel centres sit at half texels, so a coordinate of `u * width`
        // measures from the corner of the picture rather than from the first
        // centre.
        let x = u.clamp(0.0, 1.0) * width as f32 - 0.5;
        let y = v.clamp(0.0, 1.0) * height as f32 - 0.5;
        let first_x = x.floor();
        let first_y = y.floor();
        let mix_x = x - first_x;
        let mix_y = y - first_y;
        let clamp_to = |value: i64, limit: usize| value.clamp(0, limit as i64 - 1) as usize;
        let (left, right) = (
            clamp_to(first_x as i64, width_usize),
            clamp_to(first_x as i64 + 1, width_usize),
        );
        let (top, bottom) = (
            clamp_to(first_y as i64, height_usize),
            clamp_to(first_y as i64 + 1, height_usize),
        );
        let at = |x: usize, y: usize| unpack_rgb565_linear(texels[y * width_usize + x]);
        let [top_left, top_right, bottom_left, bottom_right] = [
            at(left, top),
            at(right, top),
            at(left, bottom),
            at(right, bottom),
        ];

        std::array::from_fn(|channel| {
            let top_mix = top_left[channel] + (top_right[channel] - top_left[channel]) * mix_x;
            let bottom_mix =
                bottom_left[channel] + (bottom_right[channel] - bottom_left[channel]) * mix_x;
            top_mix + (bottom_mix - top_mix) * mix_y
        })
    }

    /// How many mip levels this texture holds, the base level included.
    pub fn levels(&self) -> usize {
        self.mips.len() + 1
    }

    /// The index of the coarsest level this texture holds.
    fn coarsest_level(&self) -> u32 {
        self.mips.len() as u32
    }

    /// The size of one level: the base level is the texture's own size and each
    /// coarser one is half the level before it, rounded down and never empty.
    fn level_dimensions(&self, level: u32) -> (u32, u32) {
        let shift = level.min(self.mips.len() as u32);
        ((self.width >> shift).max(1), (self.height >> shift).max(1))
    }

    /// The packed texels of one level.
    fn level_texels(&self, level: u32) -> &[u16] {
        match level as usize {
            0 => &self.texels,
            level => self.mips.get(level - 1).map_or(&[], Vec::as_slice),
        }
    }

    /// Where this texture lives.
    pub fn placement(&self) -> Placement {
        self.placement
    }

    /// How many bytes of RAM the texture holds.
    ///
    /// A resident texture holds its packed copy; a flash-resident one holds the
    /// stored texels it reads, or its packed copy once a shader has sampled it
    /// directly.
    pub fn ram_bytes(&self) -> u64 {
        let packed = self
            .packed
            .get()
            .map_or(0, |packed| packed.len() as u64 * 2);
        let chain = self
            .mips
            .iter()
            .map(|level| level.len() as u64 * 2)
            .sum::<u64>();
        let resident = self.texels.len() as u64 * 2 + chain;
        let stored = self.stored.len() as u64;
        packed.max(resident) + stored
    }

    /// Texels across.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Texel rows.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// The texture as the shading library reads it, for a generated shader that
    /// samples it once per pixel.
    ///
    /// A flash-resident texture is packed on first use, because the shading
    /// library reads packed texels: that is the cost the profile's budget
    /// accepted when it placed it there, and it is paid once.
    pub fn as_texture(&self) -> pill_shader_runtime::Texture2d<'_> {
        pill_shader_runtime::Texture2d::new(self.width, self.height, self.packed_texels())
    }

    /// The texture as the shading library reads a map of numbers, such as a
    /// normal map, whose texels are not colour and are not decoded.
    pub fn as_data_texture(&self) -> pill_shader_runtime::Texture2d<'_> {
        pill_shader_runtime::Texture2d::data(self.width, self.height, self.packed_texels())
    }

    /// The packed texels, packing the stored ones first when this texture is
    /// read from flash.
    fn packed_texels(&self) -> &[u16] {
        if !self.texels.is_empty() {
            return &self.texels;
        }
        self.packed.get_or_init(|| {
            self.stored
                .as_chunks::<4>()
                .0
                .iter()
                .map(|texel| pack_stored(texel, 0))
                .collect()
        })
    }
}

/// One stored RGBA texel, packed as RGB565.
fn pack_stored(stored: &[u8], index: usize) -> u16 {
    let start = index * 4;
    let Some(texel) = stored.get(start..start + 4) else {
        return 0;
    };
    let channel = |offset: usize| texel[offset] as f32 / 255.0;
    pack_rgb565(channel(0), channel(1), channel(2))
}

/// Every coarser level of `texels`, halving the size each time until both
/// dimensions are one texel.
///
/// Each texel is the average of the 2x2 block above it, taken in linear light
/// and encoded again, so a level holds the same colour as the picture it stands
/// for rather than a darker one. An odd size drops its last column or row: the
/// coarse level stands for the whole picture, and a renderer that samples it is
/// asking for its average, not its edge.
fn mip_chain(texels: &[u16], width: u32, height: u32) -> Vec<Vec<u16>> {
    let mut levels: Vec<Vec<u16>> = Vec::new();
    let (mut source_width, mut source_height) = (width, height);
    while source_width > 1 || source_height > 1 {
        let next_width = (source_width / 2).max(1);
        let next_height = (source_height / 2).max(1);
        let source: &[u16] = levels.last().map_or(texels, Vec::as_slice);
        let mut level = Vec::with_capacity(next_width as usize * next_height as usize);
        for y in 0..next_height {
            for x in 0..next_width {
                let mut total = [0.0_f32; 3];
                let mut samples = 0.0_f32;
                for offset_y in 0..2 {
                    for offset_x in 0..2 {
                        let source_x = (x * 2 + offset_x).min(source_width - 1);
                        let source_y = (y * 2 + offset_y).min(source_height - 1);
                        let texel = source[(source_y * source_width + source_x) as usize];
                        let decoded = unpack_rgb565_linear(texel);
                        for (channel, value) in decoded.iter().enumerate() {
                            total[channel] += value;
                        }
                        samples += 1.0;
                    }
                }
                let average = total.map(|channel| channel / samples);
                level.push(pack_rgb565(
                    linear_to_srgb(average[0]),
                    linear_to_srgb(average[1]),
                    linear_to_srgb(average[2]),
                ));
            }
        }
        source_width = next_width;
        source_height = next_height;
        levels.push(level);
    }
    levels
}

// =============================================================================
// TextureCache
// =============================================================================

/// The packed copies of the textures a frame samples.
///
/// Entries are never removed while the renderer draws: a texture that leaves
/// the frame is forgotten only by [`TextureCache::clear`], which
/// [`crate::EmbeddedRenderer::invalidate_assets`] calls. The list is short - a
/// scene samples the maps its materials name - so a linear search costs less
/// than the bookkeeping of a hash map.
///
/// A cache built with a RAM budget places each texture as it arrives: resident
/// while the packed copies fit, and read from the stored texels after that. The
/// order is the order the frame asks for them, so the same scene and budget
/// always give the same split.
#[derive(Default)]
pub struct TextureCache {
    entries: Vec<CachedTexture>,
    /// How many bytes of resident texels the budget allows, or `None` for no
    /// limit.
    ram_budget: Option<u64>,
    /// How many bytes the resident texels take now.
    resident_bytes: Cell<u64>,
    /// Whether a resident texture gets a mip chain, which the profile decides.
    mipmaps: bool,
}

impl TextureCache {
    /// An empty cache with no RAM budget: every texture is converted once and
    /// kept, which is what the desktop wants.
    pub fn new() -> Self {
        Self::default()
    }

    /// An empty cache that keeps at most `bytes` of packed texels in RAM.
    pub fn with_ram_budget(bytes: u64) -> Self {
        Self {
            ram_budget: Some(bytes),
            ..Self::default()
        }
    }

    /// An empty cache with the profile's texture settings: at most `ram_budget`
    /// bytes of packed texels in RAM, and a mip chain for each resident texture
    /// when `mipmaps` is set.
    pub fn with_settings(ram_budget: Option<u64>, mipmaps: bool) -> Self {
        Self {
            ram_budget,
            mipmaps,
            ..Self::default()
        }
    }

    /// Whether resident textures get a mip chain.
    pub fn mipmaps(&self) -> bool {
        self.mipmaps
    }

    /// The budget resident texels must fit, or `None` for no limit.
    pub fn ram_budget(&self) -> Option<u64> {
        self.ram_budget
    }

    /// How many bytes of packed texels are in RAM now.
    pub fn resident_bytes(&self) -> u64 {
        self.entries
            .iter()
            .map(CachedTexture::ram_bytes)
            .sum::<u64>()
            .max(self.resident_bytes.get())
    }

    /// Forgets every cached texture.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.resident_bytes.set(0);
    }

    /// Returns the index of `handle`'s copy, converting it first when the cache
    /// holds none at the asset's current version, placed where the texture's
    /// own `.meta` asks and otherwise where the budget allows.
    ///
    /// `None` when the handle names no live texture, when the texture is not an
    /// 8-bit colour or normal map, or when its texel count does not match its
    /// dimensions.
    pub fn ensure(&mut self, assets: &AssetManager, handle: Handle<Texture>) -> Option<usize> {
        let placement =
            assets
                .get(handle)
                .map_or(Placement::Auto, |texture| match texture.placement {
                    pill_rendering::assets::TexturePlacement::Ram => Placement::Ram,
                    pill_rendering::assets::TexturePlacement::Flash => Placement::Flash,
                    pill_rendering::assets::TexturePlacement::Auto => Placement::Auto,
                });
        self.place(assets, handle, placement)
    }

    /// Returns the index of `handle`'s copy, placed where `placement` says.
    ///
    /// [`Placement::Auto`] leaves it to the budget; [`Placement::Ram`] and
    /// [`Placement::Flash`] are a texture's own `.meta` choice and win over the
    /// size decision.
    pub fn place(
        &mut self,
        assets: &AssetManager,
        handle: Handle<Texture>,
        placement: Placement,
    ) -> Option<usize> {
        let version = assets.content_version(handle)?;
        let texture = assets.get(handle)?;
        let key = pill_rendering::assets::asset_key(handle);

        // Step 1: A copy converted from this version of the asset is correct
        // already, and an explicit placement only moves it if it disagrees.
        if let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.key == key && entry.version == version)
        {
            if placement == Placement::Auto || self.entries[index].placement == placement {
                return Some(index);
            }
        }

        // Step 2: Convert the texels. A half-float environment texture and a
        // texel count that disagrees with the dimensions are refused rather
        // than misread.
        let (width, height) = (texture.width, texture.height);
        if texture.texture_type.is_high_dynamic_range() {
            return None;
        }
        let texel_count = width as usize * height as usize;
        if texel_count == 0 || texture.rgba.len() != texel_count * 4 {
            return None;
        }
        let packed_bytes = texel_count as u64 * 2;
        let resident_now = self
            .entries
            .iter()
            .filter(|entry| entry.placement != Placement::Flash)
            .map(CachedTexture::ram_bytes)
            .sum::<u64>();
        let placement = match placement {
            Placement::Ram | Placement::Flash => placement,
            Placement::Auto => match self.ram_budget {
                Some(budget) if resident_now + packed_bytes > budget => Placement::Flash,
                _ => Placement::Ram,
            },
        };

        // Step 3: Reuse the entry this key already had - a re-imported texture
        // keeps its place and its buffer - or add one.
        let index = match self.entries.iter().position(|entry| entry.key == key) {
            Some(index) => index,
            None => {
                self.entries.push(CachedTexture {
                    key,
                    version,
                    width: 0,
                    height: 0,
                    placement: Placement::Auto,
                    texels: Vec::new(),
                    mips: Vec::new(),
                    stored: Vec::new(),
                    packed: OnceCell::new(),
                });
                self.entries.len() - 1
            }
        };
        let entry = &mut self.entries[index];
        entry.version = version;
        entry.width = width;
        entry.height = height;
        entry.placement = placement;
        entry.texels.clear();
        entry.mips.clear();
        entry.stored.clear();
        entry.packed = OnceCell::new();
        match placement {
            Placement::Flash => entry.stored.extend_from_slice(&texture.rgba),
            _ => {
                entry
                    .texels
                    .extend((0..texel_count).map(|texel| pack_stored(&texture.rgba, texel)));
                if self.mipmaps {
                    entry.mips = mip_chain(&entry.texels, width, height);
                }
            }
        }
        self.resident_bytes
            .set(self.resident_bytes.get() + packed_bytes);
        Some(index)
    }

    /// Returns the copy at `index`, which a previous [`Self::ensure`] returned.
    pub fn entry(&self, index: usize) -> Option<&CachedTexture> {
        self.entries.get(index)
    }

    /// How many textures are cached.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether nothing is cached.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    use pill_rendering::assets::TextureType;
    use pill_rendering::color_space::srgb_to_linear;

    /// A texture whose texels are distinct colours, one per corner.
    fn checkerboard(assets: &mut AssetManager) -> Handle<Texture> {
        let rgba = vec![
            255, 0, 0, 255, // top-left red
            0, 255, 0, 255, // top-right green
            0, 0, 255, 255, // bottom-left blue
            255, 255, 255, 255, // bottom-right white
        ];
        assets
            .add_named(
                "checker",
                Texture::from_rgba("checker", TextureType::Color, rgba, 2, 2)
                    .expect("a 2x2 RGBA texture"),
            )
            .expect("a free name")
    }

    /// A texture whose texels are distinct colours, one per corner, under
    /// `name` so one test can hold several.
    fn checkerboard_named(assets: &mut AssetManager, name: &str) -> Handle<Texture> {
        let rgba = vec![
            255, 0, 0, 255, // top-left red
            0, 255, 0, 255, // top-right green
            0, 0, 255, 255, // bottom-left blue
            255, 255, 255, 255, // bottom-right white
        ];
        assets
            .add_named(
                name,
                Texture::from_rgba(name, TextureType::Color, rgba, 2, 2)
                    .expect("a 2x2 RGBA texture"),
            )
            .expect("a free name")
    }

    /// A 4x4 texture whose texels all differ, so a mip level has something to
    /// average.
    fn four_by_four(assets: &mut AssetManager) -> Handle<Texture> {
        let rgba: Vec<u8> = (0..16_u16)
            .flat_map(|texel| {
                let level = texel as u8 * 16;
                [level, 255 - level, 128, 255]
            })
            .collect();
        assets
            .add_named(
                "four",
                Texture::from_rgba("four", TextureType::Color, rgba, 4, 4)
                    .expect("a 4x4 RGBA texture"),
            )
            .expect("a free name")
    }

    /// Each corner of the texture reads the texel stored there.
    #[test]
    fn nearest_sampling_reads_the_texel_under_the_coordinate() {
        let mut assets = AssetManager::new();
        let handle = checkerboard(&mut assets);
        let mut cache = TextureCache::new();

        let index = cache.ensure(&assets, handle).expect("a colour texture");
        let texture = cache.entry(index).expect("the entry just added");

        // Sampling returns linear light: a stored full channel decodes to
        // exactly 1.0 and an empty one to 0.0.
        assert_eq!(texture.sample_nearest(0.0, 0.0), [1.0, 0.0, 0.0]);
        assert_eq!(texture.sample_nearest(0.9, 0.0), [0.0, 1.0, 0.0]);
        assert_eq!(texture.sample_nearest(0.0, 0.9), [0.0, 0.0, 1.0]);
        assert_eq!(texture.sample_nearest(0.9, 0.9), [1.0, 1.0, 1.0]);
    }

    /// A coordinate outside the texture reads the edge texel instead of
    /// wrapping to the opposite side.
    #[test]
    fn sampling_clamps_to_the_edge() {
        let mut assets = AssetManager::new();
        let handle = checkerboard(&mut assets);
        let mut cache = TextureCache::new();
        let index = cache.ensure(&assets, handle).expect("a colour texture");
        let texture = cache.entry(index).expect("the entry just added");

        assert_eq!(texture.sample_nearest(-3.0, -3.0), [1.0, 0.0, 0.0]);
        assert_eq!(texture.sample_nearest(4.0, 4.0), [1.0, 1.0, 1.0]);
    }

    /// Bilinear sampling averages the four texels a coordinate lands between,
    /// and returns the texel itself at a texel's centre.
    #[test]
    fn bilinear_sampling_blends_the_four_texels_around_a_coordinate() {
        let mut assets = AssetManager::new();
        let handle = checkerboard(&mut assets);
        let mut cache = TextureCache::new();
        let index = cache.ensure(&assets, handle).expect("a colour texture");
        let texture = cache.entry(index).expect("the entry just added");

        // The middle of a 2x2 picture sits between all four texels, so red,
        // green, blue and white average to a half of every channel.
        let middle = texture.sample_bilinear(0.5, 0.5, 0);
        for channel in middle {
            assert!(
                (channel - 0.5).abs() < 0.01,
                "the four corners should average to grey, not {middle:?}"
            );
        }

        // A texel centre is that texel, with nothing to blend.
        assert_eq!(texture.sample_bilinear(0.25, 0.25, 0), [1.0, 0.0, 0.0]);
    }

    /// A profile that keeps mipmaps gets a chain that halves to one texel, and
    /// one that does not keeps the base level alone.
    #[test]
    fn a_mip_chain_is_built_only_when_the_profile_keeps_one() {
        for (mipmaps, levels) in [(false, 1), (true, 3)] {
            let mut assets = AssetManager::new();
            let handle = four_by_four(&mut assets);
            let mut cache = TextureCache::with_settings(None, mipmaps);
            let index = cache.ensure(&assets, handle).expect("a colour texture");
            let texture = cache.entry(index).expect("the entry just added");

            assert_eq!(texture.levels(), levels, "mipmaps={mipmaps}");
            assert_eq!(cache.mipmaps(), mipmaps);
            if mipmaps {
                // The coarsest level of this chain is one texel standing for the
                // whole picture, so every coordinate reads it.
                let coarse = texture.levels() as u32 - 1;
                assert_eq!(
                    texture.sample_bilinear(0.0, 0.0, coarse),
                    texture.sample_bilinear(1.0, 1.0, coarse),
                    "the coarsest level is a single texel"
                );
                assert!(
                    texture.sample_bilinear(0.0, 0.0, coarse)[0] > 0.0,
                    "the level holds the picture's average, which is not black"
                );
            }
        }
    }

    /// The budget decides by size, exactly at the boundary: a texture whose
    /// packed copy still fits is resident, and the next one, which does not, is
    /// read from its stored texels.
    #[test]
    fn the_budget_keeps_what_fits_and_reads_the_rest_from_flash() {
        let mut assets = AssetManager::new();
        let first = checkerboard_named(&mut assets, "first");
        let second = checkerboard_named(&mut assets, "second");
        // A 2x2 texture packs to 8 bytes, so a budget of 8 holds exactly one:
        // the first just fits and the second does not.
        let mut cache = TextureCache::with_ram_budget(8);

        let resident = cache.ensure(&assets, first).expect("a colour texture");
        let flash = cache.ensure(&assets, second).expect("a colour texture");

        assert_eq!(
            cache.entry(resident).expect("the first").placement(),
            Placement::Ram,
            "a texture that just fits the budget stays in RAM"
        );
        assert_eq!(
            cache.entry(flash).expect("the second").placement(),
            Placement::Flash,
            "a texture that no longer fits is read from its stored texels"
        );
        assert_eq!(cache.len(), 2);
    }

    /// A texture that names its own placement is placed there whatever the
    /// budget says, in both directions.
    #[test]
    fn a_textures_own_placement_wins_over_the_budget() {
        let mut assets = AssetManager::new();
        let spacious = checkerboard_named(&mut assets, "spacious");
        let cramped = checkerboard_named(&mut assets, "cramped");

        let mut generous = TextureCache::with_ram_budget(1024);
        let forced = generous
            .place(&assets, spacious, Placement::Flash)
            .expect("a colour texture");
        assert_eq!(
            generous.entry(forced).expect("the entry").placement(),
            Placement::Flash,
            "a texture that asks for flash is not kept in RAM to spare the budget"
        );

        let mut tight = TextureCache::with_ram_budget(0);
        let kept = tight
            .place(&assets, cramped, Placement::Ram)
            .expect("a colour texture");
        assert_eq!(
            tight.entry(kept).expect("the entry").placement(),
            Placement::Ram,
            "a texture that asks for RAM is kept there even when the budget is full"
        );
    }

    /// A texture placed in flash samples exactly what the same texture placed
    /// in RAM samples, at every corner.
    #[test]
    fn a_flash_texture_samples_the_same_texels_as_a_resident_one() {
        let mut assets = AssetManager::new();
        let handle = checkerboard_named(&mut assets, "both");
        let mut resident = TextureCache::with_ram_budget(1024);
        let mut flash = TextureCache::with_ram_budget(1024);

        let ram_index = resident.ensure(&assets, handle).expect("a colour texture");
        let flash_index = flash
            .place(&assets, handle, Placement::Flash)
            .expect("a colour texture");
        let ram = resident.entry(ram_index).expect("the RAM entry");
        let stored = flash.entry(flash_index).expect("the flash entry");

        for (u, v) in [(0.0, 0.0), (0.9, 0.0), (0.0, 0.9), (0.9, 0.9)] {
            assert_eq!(
                stored.sample_nearest(u, v),
                ram.sample_nearest(u, v),
                "the flash path read another texel at ({u}, {v})"
            );
        }
    }

    /// Asking for the same texture twice converts it once.
    #[test]
    fn a_texture_is_converted_once_per_content_version() {
        let mut assets = AssetManager::new();
        let handle = checkerboard(&mut assets);
        let mut cache = TextureCache::new();

        let first = cache.ensure(&assets, handle).expect("a colour texture");
        let second = cache.ensure(&assets, handle).expect("a colour texture");

        assert_eq!(first, second);
        assert_eq!(cache.len(), 1);
    }

    /// A texture that changes content is converted again, in the same entry.
    #[test]
    fn a_changed_texture_is_converted_again_in_place() {
        let mut assets = AssetManager::new();
        let handle = checkerboard(&mut assets);
        let mut cache = TextureCache::new();
        let index = cache.ensure(&assets, handle).expect("a colour texture");

        assets
            .get_mut(handle)
            .expect("still loaded")
            .rgba
            .copy_from_slice(&[9, 9, 9, 255, 9, 9, 9, 255, 9, 9, 9, 255, 9, 9, 9, 255]);
        let changed = cache.ensure(&assets, handle).expect("a colour texture");

        assert_eq!(changed, index);
        assert_eq!(cache.len(), 1);
        // 9/255 is the first 5-bit code for red and blue and the second for
        // green once the texel is packed, so the linear value is each code
        // decoded through the shared curve.
        assert_eq!(
            cache
                .entry(changed)
                .expect("the entry")
                .sample_nearest(0.0, 0.0),
            [
                srgb_to_linear(1.0 / 31.0),
                srgb_to_linear(2.0 / 63.0),
                srgb_to_linear(1.0 / 31.0),
            ]
        );
    }

    /// An environment texture holds half floats, so it is refused instead of
    /// read as 8-bit channels.
    #[test]
    fn an_environment_texture_is_not_cached() {
        let mut assets = AssetManager::new();
        let handle = assets
            .add_named(
                "sky",
                Texture::from_rgba("sky", TextureType::Equirect, vec![0; 8], 1, 1)
                    .expect("a 1x1 half-float panorama"),
            )
            .expect("a free name");
        let mut cache = TextureCache::new();

        assert_eq!(cache.ensure(&assets, handle), None);
        assert!(cache.is_empty());
    }
}
