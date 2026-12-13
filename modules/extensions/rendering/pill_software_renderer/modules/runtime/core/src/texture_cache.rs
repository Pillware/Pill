//! Keeps one packed copy of each texture a frame samples, and samples it.
//!
//! # Responsibilities
//!
//! - Convert a colour or normal texture's 8-bit texels into packed RGB565 once,
//!   when the asset's content version changes ([`TextureCache::ensure`]).
//! - Place each texture in RAM or on the flash side of a RAM budget, by size,
//!   honouring the placement its own `.meta` names ([`TextureCache::place`],
//!   [`Placement`]).
//! - Sample the texels and return linear light, whether they are packed in RAM
//!   or read from their stored bytes. Sampling is nearest-neighbour at the base
//!   level ([`CachedTexture::sample_nearest`]) or bilinear at a level of the
//!   mip chain ([`CachedTexture::sample_bilinear`]).
//! - Build that chain once per content version, for a config that keeps one
//!   ([`TextureCache::with_settings`]).
//! - Reuse each copy's buffer, so a texture re-imported while the game runs
//!   needs no new memory.
//!
//! # Design
//!
//! A texture is converted once per content version, not once per frame. A
//! 256x256 base-colour map is 128 KiB of RGB565, so rebuilding it every frame
//! would cost more than drawing with it.
//!
//! The cache is keyed by the asset key of the handle the frame carries. That
//! key packs the handle's index and its generation, so a slot reused for a new
//! texture never reads the old texels.
//!
//! Only colour and normal textures are converted. An environment texture holds
//! half-float texels and is never a material's base-colour map, so it is left
//! out instead of being misread as 8-bit channels.
//!
//! The cache stores the texels sRGB-encoded, as the file and the display both
//! are. Sampling decodes them to linear light, because the lighting that reads
//! them multiplies in linear light. The pack that writes the display encodes the
//! result again.
//!
//! A mip chain is a third of the base picture again. Only a config that asks
//! for one pays for it, and only for a texture that is resident. A texture read
//! from flash is sampled at its base level, because a chain would be the RAM
//! that the budget refused it. Each level is a 2x2 average taken in linear
//! light before the sRGB encoding, which is what a GPU's own downsample does.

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
/// An embedded device has a flash it reads and a RAM it holds. A texture whose packed copy
/// fits the config's texture budget is converted once and kept; the rest are
/// read as they are sampled. These three values are the words for that choice,
/// and a texture whose `.meta` names one is placed there whatever its size.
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
    asset_key: u64,
    /// The asset's content version when they were converted.
    content_version: u64,
    /// Texels across.
    width: u32,
    /// Texel rows.
    height: u32,
    /// Where this texture was placed.
    placement: Placement,
    /// The packed texels of the base level, when it is resident.
    base_texels: Vec<u16>,
    /// The coarser levels of the mip chain, each half the level before it. Empty
    /// when the config keeps no chain or the texture is read from flash.
    mip_levels: Vec<Vec<u16>>,
    /// The stored 8-bit texels, when it is read from flash.
    stored_texels: Vec<u8>,
    /// The packed copy a flash-resident texture gets the first time a shader
    /// samples it directly, which is what the per-pixel shading method does.
    packed_copy: OnceCell<Vec<u16>>,
}

impl CachedTexture {
    /// Reads the texel that a texture coordinate points at, with no filtering,
    /// and returns linear light.
    ///
    /// `(0.0, 0.0)` is the top-left texel and `(1.0, 1.0)` is the bottom-right
    /// one, which is the orientation the mesh decoder produces. A coordinate
    /// outside `0.0..=1.0` reads the nearest edge texel, as a clamped sampler
    /// does on the GPU. A texture with no texels samples as black.
    ///
    /// A resident texture reads its packed copy. A flash-resident one packs the
    /// single stored texel it needs, so both answer with the same value: the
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
        match self.packed_copy.get() {
            Some(packed_copy) => unpack_rgb565_linear(packed_copy[index]),
            None if !self.base_texels.is_empty() => unpack_rgb565_linear(self.base_texels[index]),
            None => unpack_rgb565_linear(pack_stored(&self.stored_texels, index)),
        }
    }

    /// Reads a texture coordinate bilinearly at `level` of the mip chain, and
    /// returns linear light.
    ///
    /// A sample usually falls between four texel centres. The result is then the
    /// average of those four texels, weighted by how close the sample is to
    /// each. A sample exactly at a texel's centre is that texel.
    ///
    /// `level` is clamped to the coarsest level the texture holds, and a
    /// texture with no chain answers from the base level. A caller that sizes a
    /// level from the geometry therefore never reads past the end. The address
    /// mode is clamped, as it is in [`Self::sample_nearest`].
    #[inline]
    pub fn sample_bilinear(&self, u: f32, v: f32, level: u32) -> [f32; 3] {
        let clamped_level = level.min(self.coarsest_level_index());
        let (width, height) = self.level_dimensions(clamped_level);
        let texels = self.level_texels(clamped_level);
        if width == 0 || height == 0 || texels.is_empty() {
            return [0.0; 3];
        }
        let width_usize = width as usize;
        let height_usize = height as usize;

        // A texel's centre sits half a texel inside it, so `u * width` measures
        // from the corner of the picture rather than from the first centre.
        let x = u.clamp(0.0, 1.0) * width as f32 - 0.5;
        let y = v.clamp(0.0, 1.0) * height as f32 - 0.5;
        let first_x = x.floor();
        let first_y = y.floor();
        let mix_x = x - first_x;
        let mix_y = y - first_y;
        let clamp_index = |index: i64, limit: usize| index.clamp(0, limit as i64 - 1) as usize;
        let (left, right) = (
            clamp_index(first_x as i64, width_usize),
            clamp_index(first_x as i64 + 1, width_usize),
        );
        let (top, bottom) = (
            clamp_index(first_y as i64, height_usize),
            clamp_index(first_y as i64 + 1, height_usize),
        );
        let texel_at = |x: usize, y: usize| unpack_rgb565_linear(texels[y * width_usize + x]);
        let [top_left, top_right, bottom_left, bottom_right] = [
            texel_at(left, top),
            texel_at(right, top),
            texel_at(left, bottom),
            texel_at(right, bottom),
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
        self.mip_levels.len() + 1
    }

    /// The index of the coarsest level this texture holds.
    fn coarsest_level_index(&self) -> u32 {
        self.mip_levels.len() as u32
    }

    /// The size of one level: the base level is the texture's own size and each
    /// coarser one is half the level before it, rounded down and never empty.
    fn level_dimensions(&self, level: u32) -> (u32, u32) {
        let level_shift = level.min(self.mip_levels.len() as u32);
        (
            (self.width >> level_shift).max(1),
            (self.height >> level_shift).max(1),
        )
    }

    /// The packed texels of one level.
    fn level_texels(&self, level: u32) -> &[u16] {
        match level as usize {
            0 => &self.base_texels,
            level => self.mip_levels.get(level - 1).map_or(&[], Vec::as_slice),
        }
    }

    /// Where this texture lives.
    pub fn placement(&self) -> Placement {
        self.placement
    }

    /// How many bytes of RAM the texture holds.
    ///
    /// A resident texture holds its packed copy. A flash-resident one holds the
    /// stored texels it reads, or its packed copy once a shader has sampled it
    /// directly.
    pub fn ram_bytes(&self) -> u64 {
        let packed_copy_bytes = self
            .packed_copy
            .get()
            .map_or(0, |packed_copy| packed_copy.len() as u64 * 2);
        let chain_bytes = self
            .mip_levels
            .iter()
            .map(|level_texels| level_texels.len() as u64 * 2)
            .sum::<u64>();
        let resident_texel_bytes = self.base_texels.len() as u64 * 2 + chain_bytes;
        let stored_texel_bytes = self.stored_texels.len() as u64;
        packed_copy_bytes.max(resident_texel_bytes) + stored_texel_bytes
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
    /// library reads packed texels. The config's budget accepted that cost when
    /// it placed the texture here, and it is paid once.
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
        if !self.base_texels.is_empty() {
            return &self.base_texels;
        }
        self.packed_copy.get_or_init(|| {
            self.stored_texels
                .as_chunks::<4>()
                .0
                .iter()
                .map(|stored_texel| pack_stored(stored_texel, 0))
                .collect()
        })
    }
}

// =============================================================================
// TextureCache
// =============================================================================

/// The packed copies of the textures a frame samples.
///
/// An entry is removed only by [`TextureCache::clear`], which the renderer's
/// `invalidate_assets` calls; nothing is dropped while the renderer draws. The
/// list is short, because a scene samples the maps its materials name, so a
/// linear search costs less than a hash map and its bookkeeping.
///
/// A cache built with a RAM budget places each texture as it arrives: in RAM
/// while the packed copies fit, and read from the stored texels after that. The
/// order is the order the frame asks for the textures, so the same scene and the
/// same budget always split them the same way.
#[derive(Default)]
pub struct TextureCache {
    cached_textures: Vec<CachedTexture>,
    /// How many bytes of resident texels the budget allows, or `None` for no
    /// limit.
    ram_budget: Option<u64>,
    /// How many packed texel bytes the cache has converted so far.
    /// [`TextureCache::resident_bytes`] never reports less than this.
    packed_bytes_added: Cell<u64>,
    /// Whether a resident texture gets a mip chain, which the config decides.
    mipmaps: bool,
}

impl TextureCache {
    /// An empty cache that keeps every texture in RAM, which is what the
    /// desktop wants.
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

    /// An empty cache built with the config's texture settings. It keeps at
    /// most `ram_budget` bytes of packed texels in RAM, and builds a mip chain
    /// for each resident texture when `mipmaps` is set.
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

    /// How many bytes of RAM the cached textures hold now.
    pub fn resident_bytes(&self) -> u64 {
        self.cached_textures
            .iter()
            .map(CachedTexture::ram_bytes)
            .sum::<u64>()
            .max(self.packed_bytes_added.get())
    }

    /// Forgets every cached texture.
    pub fn clear(&mut self) {
        self.cached_textures.clear();
        self.packed_bytes_added.set(0);
    }

    /// Returns the index of `handle`'s copy, converting it first when the cache
    /// holds none at the asset's current version.
    ///
    /// The copy is placed where the texture's own `.meta` asks, and otherwise
    /// where the budget allows.
    ///
    /// `None` when the handle names no live texture, when the texture is not an
    /// 8-bit colour or normal map, or when its texel count does not match its
    /// dimensions.
    pub fn ensure(&mut self, assets: &AssetManager, handle: Handle<Texture>) -> Option<usize> {
        let requested_placement =
            assets
                .get(handle)
                .map_or(Placement::Auto, |texture| match texture.placement {
                    pill_rendering::assets::TexturePlacement::Ram => Placement::Ram,
                    pill_rendering::assets::TexturePlacement::Flash => Placement::Flash,
                    pill_rendering::assets::TexturePlacement::Auto => Placement::Auto,
                });
        self.place(assets, handle, requested_placement)
    }

    /// Returns the index of `handle`'s copy, placed where `requested_placement`
    /// says.
    ///
    /// [`Placement::Auto`] leaves the choice to the budget. [`Placement::Ram`]
    /// and [`Placement::Flash`] are a texture's own `.meta` choice and win over
    /// the size decision.
    ///
    /// `None` when the handle names no live texture, when the texture is not an
    /// 8-bit colour or normal map, or when its texel count does not match its
    /// dimensions.
    pub fn place(
        &mut self,
        assets: &AssetManager,
        handle: Handle<Texture>,
        requested_placement: Placement,
    ) -> Option<usize> {
        let content_version = assets.content_version(handle)?;
        let texture = assets.get(handle)?;
        let asset_key = pill_rendering::assets::asset_key(handle);

        // Step 1: A copy converted from this version of the asset is correct
        // already. An explicit placement only moves it when it disagrees.
        if let Some(index) = self.cached_textures.iter().position(|entry| {
            entry.asset_key == asset_key && entry.content_version == content_version
        }) {
            if requested_placement == Placement::Auto
                || self.cached_textures[index].placement == requested_placement
            {
                return Some(index);
            }
        }

        // Step 2: Convert the texels. A half-float environment texture is
        // refused, and so is a texel count that disagrees with the dimensions,
        // rather than being misread.
        let (width, height) = (texture.width, texture.height);
        if texture.texture_type.is_high_dynamic_range() {
            return None;
        }
        let texel_count = width as usize * height as usize;
        if texel_count == 0 || texture.rgba.len() != texel_count * 4 {
            return None;
        }
        let packed_bytes = texel_count as u64 * 2;
        let resident_texel_bytes = self
            .cached_textures
            .iter()
            .filter(|entry| entry.placement != Placement::Flash)
            .map(CachedTexture::ram_bytes)
            .sum::<u64>();
        let resolved_placement = match requested_placement {
            Placement::Ram | Placement::Flash => requested_placement,
            Placement::Auto => match self.ram_budget {
                Some(budget) if resident_texel_bytes + packed_bytes > budget => Placement::Flash,
                _ => Placement::Ram,
            },
        };

        // Step 3: Reuse the cached copy this asset key already had, so a
        // re-imported texture keeps its place and its buffer, or add one.
        let index = match self
            .cached_textures
            .iter()
            .position(|entry| entry.asset_key == asset_key)
        {
            Some(index) => index,
            None => {
                self.cached_textures.push(CachedTexture {
                    asset_key,
                    content_version,
                    width: 0,
                    height: 0,
                    placement: Placement::Auto,
                    base_texels: Vec::new(),
                    mip_levels: Vec::new(),
                    stored_texels: Vec::new(),
                    packed_copy: OnceCell::new(),
                });
                self.cached_textures.len() - 1
            }
        };
        let cached_texture = &mut self.cached_textures[index];
        cached_texture.content_version = content_version;
        cached_texture.width = width;
        cached_texture.height = height;
        cached_texture.placement = resolved_placement;
        cached_texture.base_texels.clear();
        cached_texture.mip_levels.clear();
        cached_texture.stored_texels.clear();
        cached_texture.packed_copy = OnceCell::new();
        match resolved_placement {
            Placement::Flash => cached_texture
                .stored_texels
                .extend_from_slice(&texture.rgba),
            _ => {
                cached_texture.base_texels.extend(
                    (0..texel_count).map(|texel_index| pack_stored(&texture.rgba, texel_index)),
                );
                if self.mipmaps {
                    cached_texture.mip_levels =
                        mip_chain(&cached_texture.base_texels, width, height);
                }
            }
        }
        self.packed_bytes_added
            .set(self.packed_bytes_added.get() + packed_bytes);
        Some(index)
    }

    /// Returns the copy at `index`, which a previous [`Self::ensure`] or
    /// [`Self::place`] returned.
    pub fn entry(&self, index: usize) -> Option<&CachedTexture> {
        self.cached_textures.get(index)
    }

    /// How many textures are cached.
    pub fn len(&self) -> usize {
        self.cached_textures.len()
    }

    /// Whether nothing is cached.
    pub fn is_empty(&self) -> bool {
        self.cached_textures.is_empty()
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// One stored RGBA texel, packed as RGB565.
fn pack_stored(stored_texels: &[u8], index: usize) -> u16 {
    let start_byte = index * 4;
    let Some(texel_bytes) = stored_texels.get(start_byte..start_byte + 4) else {
        return 0;
    };
    let channel = |offset: usize| texel_bytes[offset] as f32 / 255.0;
    pack_rgb565(channel(0), channel(1), channel(2))
}

/// Builds every coarser level of `base_texels`, halving the size each time until
/// both dimensions are one texel.
///
/// Each texel is the average of the 2x2 block above it, taken in linear light
/// and encoded again. A level therefore keeps the colour of the picture it
/// stands for instead of turning darker. An odd size drops its last column or
/// row, because the coarse level stands for the whole picture. A renderer that
/// samples it asks for its average, not for its edge.
fn mip_chain(base_texels: &[u16], width: u32, height: u32) -> Vec<Vec<u16>> {
    let mut coarser_levels: Vec<Vec<u16>> = Vec::new();
    let (mut source_width, mut source_height) = (width, height);
    while source_width > 1 || source_height > 1 {
        let next_width = (source_width / 2).max(1);
        let next_height = (source_height / 2).max(1);
        let source_texels: &[u16] = coarser_levels.last().map_or(base_texels, Vec::as_slice);
        let mut level_texels = Vec::with_capacity(next_width as usize * next_height as usize);
        for y in 0..next_height {
            for x in 0..next_width {
                let mut channel_totals = [0.0_f32; 3];
                let mut sample_count = 0.0_f32;
                for offset_y in 0..2 {
                    for offset_x in 0..2 {
                        let source_x = (x * 2 + offset_x).min(source_width - 1);
                        let source_y = (y * 2 + offset_y).min(source_height - 1);
                        let texel = source_texels[(source_y * source_width + source_x) as usize];
                        let linear_color = unpack_rgb565_linear(texel);
                        for (channel, channel_value) in linear_color.iter().enumerate() {
                            channel_totals[channel] += channel_value;
                        }
                        sample_count += 1.0;
                    }
                }
                let average = channel_totals.map(|channel_total| channel_total / sample_count);
                level_texels.push(pack_rgb565(
                    linear_to_srgb(average[0]),
                    linear_to_srgb(average[1]),
                    linear_to_srgb(average[2]),
                ));
            }
        }
        source_width = next_width;
        source_height = next_height;
        coarser_levels.push(level_texels);
    }
    coarser_levels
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
    fn checkerboard_config_named(assets: &mut AssetManager, name: &str) -> Handle<Texture> {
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
                let first_channel = texel as u8 * 16;
                [first_channel, 255 - first_channel, 128, 255]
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

    /// Bilinear sampling averages the four texels around a coordinate, and
    /// returns the texel itself at a texel's centre.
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

    /// A config that keeps mipmaps gets a chain that halves to one texel, and
    /// one that does not keeps the base level alone.
    #[test]
    fn a_mip_chain_is_built_only_when_the_config_keeps_one() {
        for (mipmaps, level_count) in [(false, 1), (true, 3)] {
            let mut assets = AssetManager::new();
            let handle = four_by_four(&mut assets);
            let mut cache = TextureCache::with_settings(None, mipmaps);
            let index = cache.ensure(&assets, handle).expect("a colour texture");
            let texture = cache.entry(index).expect("the entry just added");

            assert_eq!(texture.levels(), level_count, "mipmaps={mipmaps}");
            assert_eq!(cache.mipmaps(), mipmaps);
            if mipmaps {
                // The coarsest level of this chain is one texel standing for the
                // whole picture, so every coordinate reads it.
                let coarsest_level = texture.levels() as u32 - 1;
                assert_eq!(
                    texture.sample_bilinear(0.0, 0.0, coarsest_level),
                    texture.sample_bilinear(1.0, 1.0, coarsest_level),
                    "the coarsest level is a single texel"
                );
                assert!(
                    texture.sample_bilinear(0.0, 0.0, coarsest_level)[0] > 0.0,
                    "the level holds the picture's average, which is not black"
                );
            }
        }
    }

    /// The budget decides by size, exactly at the boundary. A texture whose
    /// packed copy still fits is resident; the next one, which does not fit, is
    /// read from its stored texels.
    #[test]
    fn the_budget_keeps_what_fits_and_reads_the_rest_from_flash() {
        let mut assets = AssetManager::new();
        let first_handle: Handle<Texture> = checkerboard_config_named(&mut assets, "first");
        let second_handle = checkerboard_config_named(&mut assets, "second");
        // A 2x2 texture packs to 8 bytes, so a budget of 8 holds exactly one:
        // the first just fits and the second does not.
        let mut cache = TextureCache::with_ram_budget(8);

        let resident_index = cache
            .ensure(&assets, first_handle)
            .expect("a colour texture");
        let flash_index = cache
            .ensure(&assets, second_handle)
            .expect("a colour texture");

        assert_eq!(
            cache.entry(resident_index).expect("the first").placement(),
            Placement::Ram,
            "a texture that just fits the budget stays in RAM"
        );
        assert_eq!(
            cache.entry(flash_index).expect("the second").placement(),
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
        let spacious_handle = checkerboard_config_named(&mut assets, "spacious");
        let cramped_handle = checkerboard_config_named(&mut assets, "cramped");

        let mut generous_cache = TextureCache::with_ram_budget(1024);
        let forced_index = generous_cache
            .place(&assets, spacious_handle, Placement::Flash)
            .expect("a colour texture");
        assert_eq!(
            generous_cache
                .entry(forced_index)
                .expect("the entry")
                .placement(),
            Placement::Flash,
            "a texture that asks for flash is not kept in RAM to spare the budget"
        );

        let mut tight_cache = TextureCache::with_ram_budget(0);
        let kept_index = tight_cache
            .place(&assets, cramped_handle, Placement::Ram)
            .expect("a colour texture");
        assert_eq!(
            tight_cache
                .entry(kept_index)
                .expect("the entry")
                .placement(),
            Placement::Ram,
            "a texture that asks for RAM is kept there even when the budget is full"
        );
    }

    /// A texture placed in flash samples exactly what the same texture placed
    /// in RAM samples, at every corner.
    #[test]
    fn a_flash_texture_samples_the_same_texels_as_a_resident_one() {
        let mut assets = AssetManager::new();
        let handle = checkerboard_config_named(&mut assets, "both");
        let mut resident_cache = TextureCache::with_ram_budget(1024);
        let mut flash_cache = TextureCache::with_ram_budget(1024);

        let ram_index = resident_cache
            .ensure(&assets, handle)
            .expect("a colour texture");
        let flash_index = flash_cache
            .place(&assets, handle, Placement::Flash)
            .expect("a colour texture");
        let ram_texture = resident_cache.entry(ram_index).expect("the RAM entry");
        let flash_texture = flash_cache.entry(flash_index).expect("the flash entry");

        for (u, v) in [(0.0, 0.0), (0.9, 0.0), (0.0, 0.9), (0.9, 0.9)] {
            assert_eq!(
                flash_texture.sample_nearest(u, v),
                ram_texture.sample_nearest(u, v),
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

        let first_index = cache.ensure(&assets, handle).expect("a colour texture");
        let second_index = cache.ensure(&assets, handle).expect("a colour texture");

        assert_eq!(first_index, second_index);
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
        let changed_index = cache.ensure(&assets, handle).expect("a colour texture");

        assert_eq!(changed_index, index);
        assert_eq!(cache.len(), 1);
        // 9/255 packs to the first 5-bit code for red and blue, and to the
        // second 6-bit code for green. The linear value of each channel is that
        // code decoded through the shared curve.
        assert_eq!(
            cache
                .entry(changed_index)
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
