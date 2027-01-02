//! Texture assets: the texels the renderer uploads, and how they are read.
//!
//! # Responsibilities
//!
//! - Hold one texture's texels, their dimensions, and the name the asset is
//!   known by.
//! - Say how those texels are read ([`TextureType`]): as colour, as a normal
//!   map, or as an environment (an equirectangular panorama or a cubemap) for
//!   a sky.
//! - Build a texture by decoding an image file ([`Texture::new`]), from an
//!   RGBA8 buffer ([`Texture::from_rgba`]), or from linear float texels
//!   ([`Texture::from_rgba_f32`]). A cubemap built this way is projected onto
//!   its six faces with the direction convention the sky shaders sample
//!   by.
//! - Read the import settings from a metadata file ([`ImportedAsset`]):
//!   [`TextureImportSettings`] in `<image>.meta` says how to read the texels.
//!
//! # Design
//!
//! A texture here is plain data with no GPU state: the renderer keeps the
//! texture, view and sampler beside it and rebuilds them when the asset's
//! version changes. [`TextureType`] travels with the texels because the bytes
//! alone do not say how to read them. The type decides the texel layout, the
//! GPU format the texture is uploaded as, and how a shader may sample it.
//!
//! An environment texture holds high dynamic range values, so it is stored as
//! half floats: the widest format every backend can filter. A cubemap is
//! projected from its panorama once, at import, instead of on every frame. One
//! read from a file gives its texels to its first upload and keeps the file,
//! which later uploads decode again.

// Standard library
use std::f32::consts::PI;
use std::sync::{Arc, Mutex, PoisonError};

// External crates
use bytemuck::{Pod, Zeroable};
use glam::Vec3;
use pill_core::platform::worker;
use pill_engine::{
    asset, pill_mirror_impl, pill_mirror_method, pill_mirror_object, AssetLoadError,
    AssetLoadResult, AssetLoader, ImportedAsset, PillMirror,
};
use serde::{Deserialize, Serialize};

// Current crate
use crate::color_space::srgb_to_linear;

// =============================================================================
// Constants
// =============================================================================

/// The file the renderer's colour stand-in is read from. It holds one white
/// texel, for a slot that binds nothing.
pub const DEFAULT_COLOR_TEXTURE_PATH: &str = "textures/default_color.png";

/// The file the renderer's normal stand-in is read from. It holds one texel of
/// `(128, 128, 255)`, the flat normal.
pub const DEFAULT_NORMAL_TEXTURE_PATH: &str = "textures/default_normal.png";

/// How many texels [`Texture::average_radiance`] reads at most.
///
/// A panorama holds millions of texels, and an average taken every nth of them
/// is the same average to a fraction of a percent. Sampling a bounded number
/// keeps the call cheap enough to make once per sky change instead of once per
/// frame - reading all two million texels of a 2K `.hdr` in a debug build cost
/// about a third of a second per call.
const AVERAGE_SAMPLE_LIMIT_TEXELS: usize = 65_536;

// =============================================================================
// TextureType
// =============================================================================

/// How a texture's texels are meant to be read.
///
/// The type travels with the texels because the bytes alone do not say how to
/// interpret them. It decides the texel layout and the GPU format the texture
/// is uploaded as. It also decides the binding a shader receives for a texture
/// slot, which keeps colour, normal and environment data from being read the
/// wrong way.
///
/// Serialized by variant name (`"Color"`, `"Normal"`, `"Equirect"`,
/// `"Cubemap"`) in a texture's metadata file, so renaming a variant changes the
/// on-disk format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, PillMirror)]
#[repr(u8)]
pub enum TextureType {
    /// A colour image: albedo, UI, or any texture sampled for its values. It is
    /// uploaded as sRGB, so the hardware converts it to linear light before a
    /// shader reads it.
    Color,
    /// A normal map: its bytes are directions, not colours. It is uploaded as
    /// linear data, so a shader reads them exactly as stored.
    Normal,
    /// An equirectangular panorama: the whole sphere of directions around a
    /// point, laid out in one 2:1 image, longitude across and latitude down.
    ///
    /// It is high dynamic range, so it is stored and uploaded as linear half
    /// floats. A Radiance `.hdr` sky then keeps the values above 1.0 where its
    /// sun is. A shader samples the panorama by turning a direction into a uv
    /// ([`equirect_uv`]).
    Equirect,
    /// A cubemap: six square faces around a point, in the order `+X`, `-X`,
    /// `+Y`, `-Y`, `+Z`, `-Z`, sampled by direction.
    ///
    /// It is made from an equirectangular panorama, which is projected onto the
    /// faces at import ([`project_equirect_to_cubemap`]). Like
    /// [`Self::Equirect`], it holds high dynamic range values. Near the poles a
    /// panorama packs many directions into few texels; a cubemap uses the same
    /// number of texels for every direction.
    Cubemap,
}

impl TextureType {
    /// How many bytes one texel takes: four 8-bit channels, or four half-float
    /// channels for an environment texture.
    pub fn bytes_per_texel(self) -> usize {
        match self {
            TextureType::Color | TextureType::Normal => 4,
            TextureType::Equirect | TextureType::Cubemap => 8,
        }
    }

    /// How many images the texture holds: six faces for a cubemap, one
    /// otherwise.
    pub fn layer_count(self) -> u32 {
        match self {
            TextureType::Cubemap => 6,
            _ => 1,
        }
    }

    /// Whether the texels are linear half floats rather than 8-bit channels.
    pub fn is_high_dynamic_range(self) -> bool {
        matches!(self, TextureType::Equirect | TextureType::Cubemap)
    }
}

// =============================================================================
// TexturePlacement
// =============================================================================

/// Where a texture's packed copy lives on a target with a small RAM budget.
///
/// Serialized by variant name (`"Auto"`, `"Ram"`, `"Flash"`) in a texture's
/// metadata file, so a project can pin a texture to one side of the budget.
/// Renaming a variant changes that on-disk format.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, PillMirror)]
#[repr(u8)]
pub enum TexturePlacement {
    /// The profile's texture budget decides, by size.
    #[default]
    Auto,
    /// Always kept in RAM, whatever the budget says.
    Ram,
    /// Always read from its stored texels, whatever the budget says.
    Flash,
}

impl TexturePlacement {
    /// The lowercase name of this placement, which [`Self::from_name`] reads
    /// back.
    pub fn name(self) -> &'static str {
        match self {
            TexturePlacement::Auto => "auto",
            TexturePlacement::Ram => "ram",
            TexturePlacement::Flash => "flash",
        }
    }

    /// The placement this name means, or `None` when it is not one.
    pub fn from_name(name: &str) -> Option<TexturePlacement> {
        [
            TexturePlacement::Auto,
            TexturePlacement::Ram,
            TexturePlacement::Flash,
        ]
        .into_iter()
        .find(|placement| placement.name() == name)
    }
}

// =============================================================================
// Texture
// =============================================================================

/// Decoded texels under a name, ready for the renderer to upload.
///
/// This is plain data, not a GPU resource. The renderer keeps the matching
/// texture, view and sampler, and rebuilds them when the asset's version
/// changes. A game therefore edits the texture it holds and never touches GPU
/// state.
#[asset(imported)]
#[pill_mirror_object(
    asset,
    import,
    shared = "pill_rendering::Texture",
    former = "pill_master_renderer::Texture"
)]
#[derive(Clone, Debug)]
pub struct Texture {
    /// Label for the GPU resource. The logs and error messages use it too.
    pub name: String,
    /// RGBA texels laid out per [`Self::texture_type`], length checked by the constructors.
    /// Shared so the renderer's upload thread reads them without a copy.
    pub rgba: Arc<Vec<u8>>,
    /// Width in texels; for a cubemap, of each face.
    pub width: u32,
    /// Height in texels; for a cubemap, of each face.
    pub height: u32,
    /// How a shader should read the texels.
    pub texture_type: TextureType,
    /// Where a target with a small RAM budget keeps the packed copy: its own
    /// `.meta` choice, or the budget's by size.
    pub placement: TexturePlacement,
    /// Decodes the texels when [`Self::rgba`] is empty ([`Self::texels`]). The
    /// renderer decodes them for each upload and drops them after it.
    pub source: Option<Arc<dyn TexelSource>>,
    known_radiance: Option<KnownRadiance>,
}

/// An environment's averages, measured where it was decoded. They stand for the texels its source
/// gives; texels stored in the texture since then are measured themselves.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct KnownRadiance {
    average: [f32; 3],
    horizon: [f32; 3],
}

/// Decodes a texture's texels when the renderer uploads it, so a large scene
/// does not keep them in memory once they are on the GPU.
pub trait TexelSource: std::fmt::Debug + Send + Sync {
    /// The texels as the texture's [`TextureType`] lays them out, at its width
    /// and height.
    fn decode(&self) -> Result<Vec<u8>, String>;

    /// [`Self::decode`] for the web, where a source may hand the decode to a Web Worker so the
    /// page's frame thread does not wait for it; by default it decodes here.
    fn decode_off_thread(&self) -> TexelsOffThread<'_> {
        Box::pin(std::future::ready(self.decode().map(Into::into)))
    }
}

/// The file of an environment texture. The texels of its first decode wait for the first upload.
struct EnvironmentFile {
    file: worker::Input<'static>,
    texture_type: TextureType,
    first: Mutex<Option<worker::Output>>,
}

impl EnvironmentFile {
    fn take_first(&self) -> Option<worker::Output> {
        let mut first = self.first.lock().unwrap_or_else(PoisonError::into_inner);
        first.take()
    }
}

impl std::fmt::Debug for EnvironmentFile {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "EnvironmentFile({:?})", self.texture_type)
    }
}

impl TexelSource for EnvironmentFile {
    fn decode(&self) -> Result<Vec<u8>, String> {
        if let Some(texels) = self.take_first() {
            return Ok(texels.into_vec());
        }
        let file = self
            .file
            .bytes()
            .ok_or("a downloaded image decodes again only off the frame's thread")?;
        let texture =
            Texture::decode(String::new(), self.texture_type, file).map_err(decode_detail)?;
        Ok(Arc::unwrap_or_clone(texture.rgba))
    }

    fn decode_off_thread(&self) -> TexelsOffThread<'_> {
        Box::pin(async {
            if let Some(texels) = self.take_first() {
                return Ok(texels);
            }
            let (texels, _) = decode_on_worker(self.texture_type, &self.file).await?;
            Ok(texels)
        })
    }
}

/// The texels [`TexelSource::decode_off_thread`] hands back once they are decoded.
pub type TexelsOffThread<'a> =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<worker::Output, String>> + 'a>>;

#[pill_mirror_impl]
impl Texture {
    /// Builds a texture by decoding an image file.
    ///
    /// The loader supplies the bytes, and the texture keeps the name it is
    /// given, so a decode failure names the asset being loaded instead of an
    /// anonymous buffer. A colour or normal map becomes RGBA8. An environment
    /// becomes linear half floats, and a cubemap is first projected from the
    /// image as a panorama.
    ///
    /// # Errors
    ///
    /// Returns whatever the loader reports when the file is missing or
    /// unreadable, and [`AssetLoadError::Decode`] when the bytes are not an
    /// image this crate can decode.
    #[pill_mirror_method]
    pub fn new(
        name: impl Into<String>,
        texture_type: TextureType,
        loader: AssetLoader,
    ) -> AssetLoadResult<Self> {
        let source_bytes = loader.load()?;
        let texture = Self::decode(name.into(), texture_type, &source_bytes)?;
        Ok(texture.keeping_file(|| source_bytes))
    }

    /// Decodes an encoded image (PNG, JPEG or Radiance HDR) into a texture of
    /// `texture_type`.
    ///
    /// This is the one decode path, shared by [`Self::new`] and the metadata
    /// import.
    ///
    /// # Errors
    ///
    /// Returns [`AssetLoadError::Decode`] when the bytes are not an image this
    /// crate can decode.
    fn decode(
        name: String,
        texture_type: TextureType,
        source_bytes: &[u8],
    ) -> AssetLoadResult<Self> {
        // Step 1: Decode the file, keeping the texture's name for the error.
        let decoded_image = super::image_decode::decode_image(source_bytes).map_err(|detail| {
            AssetLoadError::Decode {
                label: name.clone(),
                detail,
            }
        })?;
        // Step 2: An 8-bit colour or normal map is stored as RGBA8 texels.
        // An environment is stored as linear half floats. An 8-bit image holds
        // sRGB-encoded values, and reading those as linear light would
        // brighten every midtone, so its colour channels are converted. A
        // Radiance file already holds linear values, so it is kept as it is.
        match decoded_image {
            super::image_decode::DecodedImage::Rgba8 {
                pixels,
                width,
                height,
            } => {
                if !texture_type.is_high_dynamic_range() {
                    return Self::from_rgba(name, texture_type, pixels, width, height);
                }
                let texels: Vec<f32> = pixels
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .flat_map(|texel| {
                        [
                            srgb_to_linear(f32::from(texel[0]) / 255.0),
                            srgb_to_linear(f32::from(texel[1]) / 255.0),
                            srgb_to_linear(f32::from(texel[2]) / 255.0),
                            f32::from(texel[3]) / 255.0,
                        ]
                    })
                    .collect();
                Self::from_rgba_f32(name, texture_type, &texels, width, height)
            }
            super::image_decode::DecodedImage::LinearRgbaF32 {
                pixels,
                width,
                height,
            } => Self::from_rgba_f32(name, texture_type, &pixels, width, height),
        }
    }

    /// Wraps a texel buffer as a texture and checks it against the declared
    /// dimensions.
    ///
    /// Use this for texels that were made rather than loaded, such as a
    /// procedural image or a single-colour stand-in, where no file exists to
    /// decode. The buffer is laid out as [`Self::rgba`] describes for
    /// `texture_type`.
    ///
    /// # Errors
    ///
    /// Returns [`AssetLoadError::Decode`] when the buffer's length is not what
    /// the dimensions and the type call for, or when a cubemap's faces are not
    /// square. The GPU upload checks the length again, but it can only report a
    /// mismatch as an upload failure. Checking here names the texture while its
    /// own numbers are still at hand.
    #[pill_mirror_method]
    pub fn from_rgba(
        name: impl Into<String>,
        texture_type: TextureType,
        rgba: Vec<u8>,
        width: u32,
        height: u32,
    ) -> AssetLoadResult<Self> {
        let name = name.into();
        let expected_byte_count = expected_byte_count(texture_type, width, height);
        if rgba.len() != expected_byte_count {
            return Err(AssetLoadError::Decode {
                label: name,
                detail: format!(
                    "declares {width}x{height} {texture_type:?} but carries {} bytes (expected {expected_byte_count})",
                    rgba.len()
                ),
            });
        }
        if texture_type == TextureType::Cubemap && width != height {
            return Err(AssetLoadError::Decode {
                label: name,
                detail: format!("a cubemap's faces are square, but this one is {width}x{height}"),
            });
        }
        Ok(Self {
            name,
            rgba: Arc::new(rgba),
            width,
            height,
            texture_type,
            placement: TexturePlacement::Auto,
            source: None,
            known_radiance: None,
        })
    }

    /// Builds a texture whose texels `source` decodes at upload. Errors for an environment
    /// texture, whose light is measured from its texels: [`Self::new`] builds that one.
    pub fn from_source(
        name: impl Into<String>,
        texture_type: TextureType,
        width: u32,
        height: u32,
        source: Arc<dyn TexelSource>,
    ) -> AssetLoadResult<Self> {
        let name = name.into();
        if texture_type.is_high_dynamic_range() {
            return Err(AssetLoadError::Decode {
                label: name,
                detail: format!(
                    "a {texture_type:?} needs its light measured, so it is built from its file"
                ),
            });
        }
        Ok(Self {
            name,
            rgba: Arc::new(Vec::new()),
            width,
            height,
            texture_type,
            placement: TexturePlacement::Auto,
            source: Some(source),
            known_radiance: None,
        })
    }

    /// Where the packed copy lives, as the texture's `.meta` asks.
    ///
    /// A texture built in code is [`TexturePlacement::Auto`], so the profile's
    /// budget decides; a project that writes `placement: Flash` beside the
    /// image pins it to the flash side.
    pub fn with_placement(mut self, placement: TexturePlacement) -> Self {
        self.placement = placement;
        self
    }

    /// Builds an environment texture from linear RGBA float texels of an
    /// equirectangular panorama.
    ///
    /// A [`TextureType::Equirect`] texture keeps the panorama as it is. A
    /// [`TextureType::Cubemap`] is projected from it, with faces a quarter of
    /// the panorama's width.
    ///
    /// # Errors
    ///
    /// Returns [`AssetLoadError::Decode`] when `texture_type` is not an
    /// environment, or when `rgba` does not hold `width * height` texels of
    /// four channels each.
    #[pill_mirror_method]
    pub fn from_rgba_f32(
        name: impl Into<String>,
        texture_type: TextureType,
        rgba: &[f32],
        width: u32,
        height: u32,
    ) -> AssetLoadResult<Self> {
        let name = name.into();
        if !texture_type.is_high_dynamic_range() {
            return Err(AssetLoadError::Decode {
                label: name,
                detail: format!("float texels make an Equirect or a Cubemap, not {texture_type:?}"),
            });
        }
        let expected_float_count = width as usize * height as usize * 4;
        if rgba.len() != expected_float_count {
            return Err(AssetLoadError::Decode {
                label: name,
                detail: format!(
                    "declares a {width}x{height} panorama but carries {} floats (expected {expected_float_count})",
                    rgba.len()
                ),
            });
        }

        let (texels, width, height) = match texture_type {
            TextureType::Cubemap => {
                let face_size = (width / 4).max(1);
                let faces = project_equirect_to_cubemap(rgba, width, height, face_size);
                (half_float_bytes(&faces), face_size, face_size)
            }
            _ => (half_float_bytes(rgba), width, height),
        };
        Self::from_rgba(name, texture_type, texels, width, height)
    }

    /// The average colour of the texture: the one value that stands for the
    /// whole image.
    ///
    /// An environment texture averages its linear radiance, which is what a
    /// surface facing the whole sky receives, so a panorama's average is the
    /// light it gives a scene. A colour map has already been decoded from sRGB
    /// to linear by the import, so its bytes are averaged as the values they
    /// hold.
    ///
    /// An empty texture averages to black rather than to a division by zero.
    #[pill_mirror_method]
    pub fn average_radiance(&self) -> [f32; 3] {
        if let Some(known) = self.known_radiance() {
            return known.average;
        }
        let texel_bytes = self.texture_type.bytes_per_texel();
        if texel_bytes == 0 || self.rgba.len() < texel_bytes {
            return [0.0; 3];
        }
        let texel_count = self.rgba.len() / texel_bytes;
        // A panorama has millions of texels and an average does not need every
        // one of them: walking a stride keeps the answer within a fraction of a
        // percent and the call cheap enough to make while a scene loads.
        let stride = texel_count.div_ceil(AVERAGE_SAMPLE_LIMIT_TEXELS).max(1);
        let mut radiance_sum = [0.0_f32; 3];
        let mut sample_count = 0.0_f32;
        for texel_index in (0..texel_count).step_by(stride) {
            let radiance = self.texel_radiance(texel_index, texel_bytes);
            for (total, channel_value) in radiance_sum.iter_mut().zip(radiance) {
                *total += channel_value;
            }
            sample_count += 1.0;
        }
        [
            radiance_sum[0] / sample_count,
            radiance_sum[1] / sample_count,
            radiance_sum[2] / sample_count,
        ]
    }

    /// The colour the panorama shows at eye level: the average of its horizon
    /// band, which is what fog reads against.
    ///
    /// The band is the rows either side of the image's middle, where a
    /// direction level with the camera lands. It is one row's worth of samples,
    /// so the call is as cheap as [`average_radiance`](Self::average_radiance).
    ///
    /// Only an equirectangular panorama has a horizon, and only it is read by
    /// direction. Any other texture answers with its average, and an image
    /// whose texels are not all there does too.
    pub fn horizon_radiance(&self) -> [f32; 3] {
        if let Some(known) = self.known_radiance() {
            return known.horizon;
        }
        let texel_bytes = self.texture_type.bytes_per_texel();
        let width = self.width as usize;
        let height = self.height as usize;
        if self.texture_type != TextureType::Equirect
            || texel_bytes == 0
            || width == 0
            || height == 0
            || self.rgba.len() < width * height * texel_bytes
        {
            return self.average_radiance();
        }
        let middle_row = height / 2;
        let rows = [middle_row.saturating_sub(1), middle_row];
        // Two rows of samples share the one limit `average_radiance` applies to
        // the whole image.
        let stride = (width * rows.len())
            .div_ceil(AVERAGE_SAMPLE_LIMIT_TEXELS)
            .max(1);
        let mut radiance_sum = [0.0_f32; 3];
        let mut sample_count = 0.0_f32;
        for row in rows {
            for column in (0..width).step_by(stride) {
                let radiance = self.texel_radiance(row * width + column, texel_bytes);
                for (total, channel_value) in radiance_sum.iter_mut().zip(radiance) {
                    *total += channel_value;
                }
                sample_count += 1.0;
            }
        }
        [
            radiance_sum[0] / sample_count,
            radiance_sum[1] / sample_count,
            radiance_sum[2] / sample_count,
        ]
    }

    /// The linear radiance of one texel of the first layer. Panics when it is not loaded.
    pub fn radiance_at(&self, column: u32, row: u32) -> [f32; 3] {
        let texel_index = row as usize * self.width as usize + column as usize;
        self.texel_radiance(texel_index, self.texture_type.bytes_per_texel())
    }

    /// The linear radiance of the texel at `texel_index`: its channels decoded
    /// the way the import stored them, half floats for an environment image and
    /// bytes for a colour map.
    fn texel_radiance(&self, texel_index: usize, texel_bytes: usize) -> [f32; 3] {
        let texel = &self.rgba[texel_index * texel_bytes..(texel_index + 1) * texel_bytes];
        let mut radiance = [0.0_f32; 3];
        for (channel_index, channel_value) in radiance.iter_mut().enumerate() {
            *channel_value = if self.texture_type.is_high_dynamic_range() {
                half::f16::from_le_bytes([texel[channel_index * 2], texel[channel_index * 2 + 1]])
                    .to_f32()
            } else {
                texel[channel_index] as f32 / 255.0
            };
        }
        radiance
    }
}

impl Texture {
    /// The texels: the stored ones, or those its source decodes when none are stored.
    pub fn texels(&self) -> Result<Arc<Vec<u8>>, String> {
        match &self.source {
            Some(source) if self.rgba.is_empty() => source.decode().map(Arc::new),
            _ => Ok(Arc::clone(&self.rgba)),
        }
    }

    /// The averages of the texels its source gives, when it stores none itself.
    fn known_radiance(&self) -> Option<&KnownRadiance> {
        self.known_radiance
            .as_ref()
            .filter(|_| self.rgba.is_empty())
    }

    fn facts(&self) -> DecodedFacts {
        DecodedFacts {
            size: [self.width, self.height],
            radiance: KnownRadiance {
                average: self.average_radiance(),
                horizon: self.horizon_radiance(),
            },
        }
    }

    /// An environment swaps its texels for the `file` they came from; other textures keep them.
    fn keeping_file(self, file: impl FnOnce() -> Vec<u8>) -> Self {
        if !self.texture_type.is_high_dynamic_range() {
            return self;
        }
        let facts = self.facts();
        let (file, texels) = (file().into(), self.rgba.into());
        Self::environment(self.name, self.texture_type, file, texels, facts)
    }

    /// An environment texture of `file`, whose first upload takes `texels`.
    fn environment(
        name: String,
        texture_type: TextureType,
        file: worker::Input<'static>,
        texels: worker::Output,
        facts: DecodedFacts,
    ) -> Self {
        let [width, height] = facts.size;
        Self {
            name,
            rgba: Arc::default(),
            width,
            height,
            texture_type,
            placement: TexturePlacement::Auto,
            source: Some(Arc::new(EnvironmentFile {
                file,
                texture_type,
                first: Mutex::new(Some(texels)),
            })),
            known_radiance: Some(facts.radiance),
        }
    }

    /// [`Self::new`] of bytes already read, decoded on a Web Worker off the page's frame thread.
    pub async fn decode_off_thread(
        name: impl Into<String>,
        texture_type: TextureType,
        source: impl Into<worker::Input<'static>>,
    ) -> AssetLoadResult<Self> {
        let name = name.into();
        let file = source.into();
        let (texels, facts) = match decode_on_worker(texture_type, &file).await {
            Ok(decoded) => decoded,
            Err(detail) => {
                return Err(AssetLoadError::Decode {
                    label: name,
                    detail,
                })
            }
        };
        if texture_type.is_high_dynamic_range() {
            return Ok(Self::environment(name, texture_type, file, texels, facts));
        }
        let [width, height] = facts.size;
        Self::from_rgba(name, texture_type, texels.into_vec(), width, height)
    }
}

/// What [`worker_decode`] adds after the texels.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct DecodedFacts {
    size: [u32; 2],
    radiance: KnownRadiance,
}

/// What a failed decode found, without the texture's name.
fn decode_detail(error: AssetLoadError) -> String {
    match error {
        AssetLoadError::Decode { detail, .. } => detail,
        other => other.to_string(),
    }
}

/// Decodes `file` with [`worker_decode`] and splits its answer.
async fn decode_on_worker(
    texture_type: TextureType,
    file: &worker::Input<'_>,
) -> Result<(worker::Output, DecodedFacts), String> {
    let mut texels = worker::run(worker_decode, &[texture_type as u8], file).await?;
    let facts_at = texels.len().saturating_sub(size_of::<DecodedFacts>());
    let facts = bytemuck::try_pod_read_unaligned(&texels.read(facts_at..texels.len()))
        .map_err(|_| "the worker answered without the size".to_owned())?;
    texels.truncate(facts_at);
    Ok((texels, facts))
}

/// [`Texture::decode`] of a type byte and the file's bytes: the texels, then [`DecodedFacts`].
fn worker_decode(input: &[u8]) -> Result<Vec<u8>, String> {
    const TYPES: [TextureType; 4] = [
        TextureType::Color,
        TextureType::Normal,
        TextureType::Equirect,
        TextureType::Cubemap,
    ];
    let (texture_type, source_bytes) = input
        .split_first()
        .and_then(|(index, rest)| Some((*TYPES.get(usize::from(*index))?, rest)))
        .ok_or_else(|| "a decode job without its texture type".to_owned())?;
    let texture =
        Texture::decode(String::new(), texture_type, source_bytes).map_err(decode_detail)?;
    let facts = texture.facts();
    let mut answer = Arc::unwrap_or_clone(texture.rgba);
    answer.reserve_exact(size_of::<DecodedFacts>());
    answer.extend_from_slice(bytemuck::bytes_of(&facts));
    Ok(answer)
}

// The metadata type name defaults to the shared name declared above, so every
// binary's copy of `Texture` reads the same files.
impl ImportedAsset for Texture {
    type ImportSettings = TextureImportSettings;
    // The formats this crate's `image` features decode.
    const SOURCE_EXTENSIONS: &'static [&'static str] = &["png", "jpg", "jpeg", "hdr"];

    fn import(
        name: &str,
        source_bytes: &[u8],
        import_settings: &TextureImportSettings,
    ) -> AssetLoadResult<Self> {
        Ok(
            Self::decode(name.to_owned(), import_settings.texture_type, source_bytes)?
                .keeping_file(|| source_bytes.to_vec())
                .with_placement(import_settings.placement),
        )
    }
}

// =============================================================================
// TextureImportSettings
// =============================================================================

/// How to read an image file as a texture, as the `.meta` file beside it
/// says.
///
/// Every field is part of the metadata file format, so renaming one breaks
/// existing files. `#[serde(default)]` lets a file that leaves a field out
/// still load.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TextureImportSettings {
    /// How the texels are read ([`TextureType`]). A file that names `Depth` is
    /// refused: depth is a slot's binding kind, and no image file holds depth.
    /// `Equirect` and `Cubemap` read the image as a panorama, usually a
    /// Radiance `.hdr` sky.
    pub texture_type: TextureType,
    /// Where a target with a small RAM budget keeps the packed copy. A file
    /// that leaves it out lets the budget decide by size.
    pub placement: TexturePlacement,
}

impl Default for TextureImportSettings {
    fn default() -> Self {
        Self {
            texture_type: TextureType::Color,
            placement: TexturePlacement::Auto,
        }
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// The number of bytes a texture of this type and size holds.
pub fn expected_byte_count(texture_type: TextureType, width: u32, height: u32) -> usize {
    width as usize
        * height as usize
        * texture_type.bytes_per_texel()
        * texture_type.layer_count() as usize
}

/// Packs channel values as the half floats an `Rgba16Float` image holds. A value past their
/// range, such as a panorama's sun, becomes the largest one instead of infinity.
fn half_float_bytes(values: &[f32]) -> Vec<u8> {
    let largest = half::f16::MAX.to_f32();
    values
        .iter()
        .flat_map(|value| half::f16::from_f32(value.min(largest)).to_le_bytes())
        .collect()
}

/// Returns the equirectangular uv that a direction samples, in `[0, 1]`.
///
/// Looking down `-Z` maps to the middle of the panorama (`u = 0.5`), `+X` maps
/// three quarters of the way across, and straight up maps to the top row. The
/// sky shaders use the same formula, so a cubemap projected here shows the
/// same sky as the panorama it came from.
pub fn equirect_uv(direction: Vec3) -> (f32, f32) {
    let direction = direction.normalize_or(Vec3::NEG_Z);
    let u = 0.5 + direction.x.atan2(-direction.z) / (2.0 * PI);
    let v = 0.5 - direction.y.clamp(-1.0, 1.0).asin() / PI;
    (u, v)
}

/// Returns the direction the panorama shows at `(u, v)`: the inverse of [`equirect_uv`].
pub fn equirect_direction(u: f32, v: f32) -> Vec3 {
    let longitude = (u - 0.5) * 2.0 * PI;
    let latitude = (0.5 - v) * PI;
    Vec3::new(
        latitude.cos() * longitude.sin(),
        latitude.sin(),
        -latitude.cos() * longitude.cos(),
    )
}

/// Where a direction lands on a panorama, as the four texels a bilinear read
/// blends and how much of the far one it takes.
///
/// This is [`equirect_uv`] carried through to texels, and it is the rule the
/// shaders follow: the sky, the reflected rays and the lit shaders all turn
/// a direction into a sample this way, so a panorama shows the same sky
/// wherever it is read.
///
/// Columns wrap around the panorama's seam. Rows clamp at the poles, where a
/// direction above or below the image would read outside it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EquirectFootprint {
    /// The two columns the sample lies between, left to right.
    pub columns: [u32; 2],
    /// The two rows the sample lies between, top to bottom. Both are the same
    /// row at a pole.
    pub rows: [u32; 2],
    /// How much of the second column and of the second row the sample takes,
    /// each in `[0, 1]`.
    pub fractions: [f32; 2],
}

/// Returns the texels a direction reads from a `width` x `height` panorama, and
/// the weight the second texel of each pair carries.
///
/// A size of zero is read as one texel, so a texture that never loaded still
/// answers a sample.
pub fn equirect_footprint(direction: Vec3, width: u32, height: u32) -> EquirectFootprint {
    let (u, v) = equirect_uv(direction);
    let width = width.max(1);
    let height = height.max(1);
    // A texel's centre sits half a texel in from its edge, so the sample's
    // position in texels is half a texel back from the uv the direction names.
    let x = u * width as f32 - 0.5;
    let y = v * height as f32 - 0.5;
    let left_column = x.floor();
    let top_row = y.floor();
    let column = |offset: i64| (left_column as i64 + offset).rem_euclid(i64::from(width)) as u32;
    let last_row = height - 1;
    let row = |offset: f32| ((top_row + offset).clamp(0.0, last_row as f32)) as u32;
    EquirectFootprint {
        columns: [column(0), column(1)],
        rows: [row(0.0), row(1.0)],
        fractions: [x - left_column, y - top_row],
    }
}

/// Returns the direction a texel of a cubemap face looks along.
///
/// `face_index` is the layer index: `+X`, `-X`, `+Y`, `-Y`, `+Z`, `-Z`. `s` and
/// `t` run from -1 to 1 across the face, left to right and top to bottom. This
/// is the cube face table GPUs sample by, so a texel stored here is the one a
/// shader reads for that direction.
pub fn cube_face_direction(face_index: usize, s: f32, t: f32) -> Vec3 {
    let direction = match face_index {
        0 => Vec3::new(1.0, -t, -s),
        1 => Vec3::new(-1.0, -t, s),
        2 => Vec3::new(s, 1.0, t),
        3 => Vec3::new(s, -1.0, -t),
        4 => Vec3::new(s, -t, 1.0),
        _ => Vec3::new(-s, -t, -1.0),
    };
    direction.normalize()
}

/// Projects an equirectangular panorama onto the six faces of a cubemap.
///
/// Takes linear RGBA float texels of a `width` x `height` panorama and returns
/// the faces, each `face_size` square, one after another in layer order. Every
/// face texel samples the panorama bilinearly along its own direction. The
/// sampling wraps around the panorama's seam and clamps at its poles.
pub fn project_equirect_to_cubemap(
    panorama: &[f32],
    width: u32,
    height: u32,
    face_size: u32,
) -> Vec<f32> {
    let face_size = face_size.max(1);
    let mut faces = Vec::with_capacity(6 * face_size as usize * face_size as usize * 4);
    for face in 0..6 {
        for row in 0..face_size {
            for column in 0..face_size {
                // Texel centres, mapped onto -1..1 across the face.
                let s = 2.0 * (column as f32 + 0.5) / face_size as f32 - 1.0;
                let t = 2.0 * (row as f32 + 0.5) / face_size as f32 - 1.0;
                let (u, v) = equirect_uv(cube_face_direction(face, s, t));
                faces.extend_from_slice(&sample_panorama_bilinear(panorama, width, height, u, v));
            }
        }
    }
    faces
}

/// Reads a panorama at `(u, v)` with bilinear filtering.
///
/// `u` wraps around the seam and `v` clamps at the poles, so a sample never
/// leaves the image.
fn sample_panorama_bilinear(panorama: &[f32], width: u32, height: u32, u: f32, v: f32) -> [f32; 4] {
    let x = u * width as f32 - 0.5;
    let y = (v * height as f32 - 0.5).clamp(0.0, (height - 1) as f32);
    let x_floor = x.floor();
    let y_floor = y.floor();
    let x_blend = x - x_floor;
    let y_blend = y - y_floor;

    let column = |offset: i64| (x_floor as i64 + offset).rem_euclid(width as i64) as usize;
    let row = |offset: i64| (y_floor as i64 + offset).clamp(0, height as i64 - 1) as usize;
    let texel = |column: usize, row: usize| {
        let start = (row * width as usize + column) * 4;
        &panorama[start..start + 4]
    };

    let mut sampled_texel = [0.0; 4];
    for (channel_index, channel_value) in sampled_texel.iter_mut().enumerate() {
        let top = texel(column(0), row(0))[channel_index] * (1.0 - x_blend)
            + texel(column(1), row(0))[channel_index] * x_blend;
        let bottom = texel(column(0), row(1))[channel_index] * (1.0 - x_blend)
            + texel(column(1), row(1))[channel_index] * x_blend;
        *channel_value = top * (1.0 - y_blend) + bottom * y_blend;
    }
    sampled_texel
}

/// Decodes a texture the module ships, read from `path` under its `res` root.
///
/// The renderer's stand-in textures are content like the default material:
/// files the module declares. They are read through the asset store, which
/// knows the roots this crate declares. A caller that cannot use the result,
/// because the build has no such file or the image will not decode, falls back
/// to the texel it builds in code.
///
/// # Errors
///
/// Fails when the file does not resolve through the store, or when it does not
/// decode.
pub fn load_shipped_texture(path: &str, texture_type: TextureType) -> AssetLoadResult<Texture> {
    let source_bytes = pill_engine::asset_store::read(std::path::Path::new(path))?;
    Texture::decode(path.to_owned(), texture_type, &source_bytes)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// A 1x1 PNG, encoded in the test so no fixture file is needed.
    fn encode_one_pixel_png() -> Vec<u8> {
        let mut png_bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut png_bytes, 1, 1);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().expect("the PNG header writes");
            writer
                .write_image_data(&[10, 20, 30, 255])
                .expect("the PNG pixel writes");
        }
        png_bytes
    }

    /// A panorama whose every texel stores the direction it looks along, so a
    /// projected face can be checked against the direction of its own texel.
    fn build_direction_panorama(width: u32, height: u32) -> Vec<f32> {
        let mut texels = Vec::new();
        for row in 0..height {
            for column in 0..width {
                let u = (column as f32 + 0.5) / width as f32;
                let v = (row as f32 + 0.5) / height as f32;
                texels.extend_from_slice(&equirect_direction(u, v).extend(1.0).to_array());
            }
        }
        texels
    }

    #[test]
    fn import_reads_the_texture_type_from_the_settings() {
        let import_settings = TextureImportSettings {
            placement: TexturePlacement::Auto,
            texture_type: TextureType::Normal,
        };
        let texture =
            Texture::import("textures/n.png", &encode_one_pixel_png(), &import_settings).unwrap();
        assert_eq!(texture.texture_type, TextureType::Normal);
        assert_eq!(texture.name, "textures/n.png");
        assert_eq!(*texture.rgba, [10, 20, 30, 255]);
    }

    /// A `.meta` that asks for a depth buffer fails to load. Depth is a slot's
    /// binding kind, not a texture asset, so no image file can be one.
    #[test]
    fn a_depth_texture_asset_does_not_deserialize() {
        assert!(
            serde_json::from_str::<TextureImportSettings>(r#"{"texture_type":"Depth"}"#).is_err(),
            "`Depth` is not a texture asset type; an image file holds color, normal or environment data"
        );
    }

    /// The on-disk form: the variant name as written, and the default for a
    /// missing field.
    #[test]
    fn settings_serialize_by_variant_name() {
        let import_settings = TextureImportSettings {
            placement: TexturePlacement::Flash,
            texture_type: TextureType::Cubemap,
        };
        assert_eq!(
            serde_json::to_string(&import_settings).unwrap(),
            r#"{"texture_type":"Cubemap","placement":"Flash"}"#
        );
        let defaulted_import_settings: TextureImportSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(defaulted_import_settings.texture_type, TextureType::Color);
        assert_eq!(
            defaulted_import_settings.placement,
            TexturePlacement::Auto,
            "a file that names no placement lets the budget decide"
        );
    }

    /// A `.meta` placement reaches the texture the loader builds, so the
    /// renderer reads the choice from the asset it holds.
    #[test]
    fn import_keeps_the_placement_the_meta_names() {
        let import_settings = TextureImportSettings {
            placement: TexturePlacement::Flash,
            texture_type: TextureType::Color,
        };
        let texture = Texture::import(
            "textures/grid.png",
            &encode_one_pixel_png(),
            &import_settings,
        )
        .expect("a colour image imports");
        assert_eq!(texture.placement, TexturePlacement::Flash);
    }

    /// An 8-bit image read as an environment is converted to linear light and
    /// stored as half floats. The conversion applies to the colour channels;
    /// the alpha channel is stored as it is.
    #[test]
    fn an_eight_bit_image_imports_as_a_linear_equirect() {
        let import_settings = TextureImportSettings {
            placement: TexturePlacement::Auto,
            texture_type: TextureType::Equirect,
        };
        let texture =
            Texture::import("sky.png", &encode_one_pixel_png(), &import_settings).unwrap();

        let texels = texture.texels().unwrap();
        assert_eq!(texels.len(), 8);
        let channel = |channel_index: usize| {
            half::f16::from_le_bytes([texels[channel_index * 2], texels[channel_index * 2 + 1]])
                .to_f32()
        };
        assert!((channel(0) - srgb_to_linear(10.0 / 255.0)).abs() < 1.0e-3);
        assert!((channel(3) - 1.0).abs() < 1.0e-3);
    }

    /// A Radiance file keeps values above 1.0, which is why skies are HDR.
    #[test]
    fn a_radiance_file_keeps_its_range() {
        let radiance_bytes =
            super::super::image_decode::encode_radiance(&[[8.0, 0.5, 0.25]; 2], 2, 1);
        let import_settings = TextureImportSettings {
            placement: TexturePlacement::Auto,
            texture_type: TextureType::Equirect,
        };

        let texture = Texture::import("sky.hdr", &radiance_bytes, &import_settings).unwrap();

        let texels = texture.texels().unwrap();
        let red = half::f16::from_le_bytes([texels[0], texels[1]]).to_f32();
        assert!((red - 8.0).abs() < 0.1, "red {red}");
    }

    #[test]
    fn radiance_past_the_half_float_range_stays_finite() {
        let texture =
            Texture::from_rgba_f32("sun", TextureType::Equirect, &[1.0e6, 2.0, 0.0, 1.0], 1, 1)
                .unwrap();
        assert_eq!(texture.radiance_at(0, 0), [65504.0, 2.0, 0.0]);
    }

    /// A cubemap from a 2:1 panorama has six faces a quarter as wide, and
    /// every face texel holds the direction it looks along.
    #[test]
    fn a_projected_cubemap_looks_where_its_texels_point() {
        let (width, height) = (256, 128);
        let texture = Texture::from_rgba_f32(
            "sky",
            TextureType::Cubemap,
            &build_direction_panorama(width, height),
            width,
            height,
        )
        .unwrap();
        assert_eq!((texture.width, texture.height), (64, 64));
        assert_eq!(texture.rgba.len(), 6 * 64 * 64 * 8);

        let faces =
            project_equirect_to_cubemap(&build_direction_panorama(width, height), width, height, 8);
        for face in 0..6 {
            for row in 0..8 {
                for column in 0..8 {
                    let s = 2.0 * (column as f32 + 0.5) / 8.0 - 1.0;
                    let t = 2.0 * (row as f32 + 0.5) / 8.0 - 1.0;
                    let start = ((face * 8 + row) * 8 + column) * 4;
                    let stored = Vec3::new(faces[start], faces[start + 1], faces[start + 2]);
                    let expected = cube_face_direction(face, s, t);
                    assert!(
                        stored.normalize().dot(expected) > 0.99,
                        "face {face} texel ({column}, {row}): {stored} against {expected}"
                    );
                }
            }
        }
    }

    /// Checks where the panorama's landmarks sit: forward (`-Z`) in the middle,
    /// and up on the top row.
    #[test]
    fn the_equirect_convention_matches_the_shaders() {
        assert_eq!(equirect_uv(Vec3::NEG_Z), (0.5, 0.5));
        let (u, _) = equirect_uv(Vec3::X);
        assert!((u - 0.75).abs() < 1.0e-6);
        let (_, v) = equirect_uv(Vec3::Y);
        assert!(v.abs() < 1.0e-6);
    }

    /// The sample sits exactly where the direction's uv points: the two texels
    /// the footprint names blend to that position.
    #[test]
    fn a_footprint_lands_where_the_panorama_uv_points() {
        let (width, height) = (16_u32, 8_u32);
        for direction in [
            Vec3::NEG_Z,
            Vec3::X,
            Vec3::new(-0.3, 0.4, 0.8),
            Vec3::new(1.0, -0.9, -0.2),
        ] {
            let (u, v) = equirect_uv(direction);
            let footprint = equirect_footprint(direction, width, height);
            // A sample between a texel's centre and the next is
            // `column + fraction`; a column half a texel in from its centre
            // puts the blend on the uv. Measured within one turn of the
            // panorama, because a sample past the last column wraps.
            let blended_column = (footprint.columns[0] as f32 + footprint.fractions[0] + 0.5)
                .rem_euclid(width as f32);
            let pointed_column = (u * width as f32).rem_euclid(width as f32);
            let column_gap = (blended_column - pointed_column)
                .abs()
                .min(width as f32 - (blended_column - pointed_column).abs());
            assert!(
                column_gap < 1.0e-3,
                "the sample of {direction:?} sits at {blended_column}, not {pointed_column}"
            );
            let blended_row = footprint.rows[0] as f32 + footprint.fractions[1] + 0.5;
            assert!(
                (blended_row - v * height as f32).abs() < 1.0e-3,
                "the sample of {direction:?} sits at {blended_row}, not {}",
                v * height as f32
            );
        }
    }

    /// A direction through a texel's centre reads that texel alone, the seam
    /// wraps around the panorama, and a pole reads its own edge row.
    #[test]
    fn a_texel_centre_reads_one_texel_and_the_edges_wrap() {
        let (width, height) = (8_u32, 4_u32);
        // The direction whose uv is the centre of column 4.
        let angle_radians = (4.5 / width as f32 - 0.5) * 2.0 * PI;
        let direction = Vec3::new(angle_radians.sin(), 0.0, -angle_radians.cos());
        let centred_footprint = equirect_footprint(direction, width, height);
        assert_eq!(centred_footprint.columns, [4, 5]);
        assert!(
            centred_footprint.fractions[0] < 1.0e-5,
            "a texel's centre takes none of its neighbour: {centred_footprint:?}"
        );

        // Looking along +Z is the seam, so the sample blends the last column
        // with the first instead of reading past the image.
        assert_eq!(equirect_footprint(Vec3::Z, width, height).columns, [7, 0]);

        // Straight up and straight down have no row beyond the edge.
        assert_eq!(equirect_footprint(Vec3::Y, width, height).rows, [0, 0]);
        assert_eq!(
            equirect_footprint(Vec3::NEG_Y, width, height).rows,
            [height - 1, height - 1]
        );
    }

    /// The average of a panorama is what a surface facing all of it receives,
    /// so it is the light the sky gives a scene.
    #[test]
    fn the_average_radiance_is_the_light_the_panorama_gives() {
        // Four texels: two of 2.0 and two of 0.0 in red, 1.0 everywhere in
        // green, and 4.0 everywhere in blue. Their averages are 1.0, 1.0 and
        // 4.0 - the blue one above 1.0, which is what a high dynamic range
        // image is for.
        let texels = [
            2.0, 1.0, 4.0, 1.0, //
            2.0, 1.0, 4.0, 1.0, //
            0.0, 1.0, 4.0, 1.0, //
            0.0, 1.0, 4.0, 1.0,
        ];
        let texture = Texture::from_rgba_f32("sky", TextureType::Equirect, &texels, 2, 2)
            .expect("a panorama");
        assert_eq!(texture.average_radiance(), [1.0, 1.0, 4.0]);
    }

    #[test]
    fn decode_off_thread_hdr_same_texture_as_decode() {
        let texels: Vec<[f32; 3]> = (0..8).map(|texel| [texel as f32, 2.0, 0.5]).collect();
        let file = crate::assets::image_decode::encode_radiance(&texels, 4, 2);
        let here = Texture::decode("sky".to_owned(), TextureType::Equirect, &file).unwrap();
        let decoding = Texture::decode_off_thread("sky", TextureType::Equirect, file);
        let sent = pill_core::platform::futures::block_on(decoding).unwrap();
        assert_eq!((sent.width, sent.height), (4, 2));
        assert_eq!(sent.texels().unwrap(), here.rgba);
        assert_eq!(sent.average_radiance(), here.average_radiance());
        assert_eq!(sent.horizon_radiance(), here.horizon_radiance());
    }

    #[test]
    fn sky_from_a_file_every_upload_gets_its_texels_and_none_stay() {
        let pixels: Vec<[f32; 3]> = (0..8).map(|texel| [texel as f32, 2.0, 0.5]).collect();
        let file = crate::assets::image_decode::encode_radiance(&pixels, 4, 2);
        let stored = Texture::decode("sky".to_owned(), TextureType::Equirect, &file).unwrap();
        let sky = Texture::new(
            "sky",
            TextureType::Equirect,
            AssetLoader::Bytes(file.into()),
        );
        let sky = sky.unwrap();
        let source = sky.source.as_ref().expect("the file");

        let first = sky.texels().unwrap();
        let second = sky.texels().unwrap();
        let third = pill_core::platform::futures::block_on(source.decode_off_thread()).unwrap();

        assert!(sky.rgba.is_empty());
        assert_eq!(first, stored.rgba);
        assert_eq!(second, stored.rgba);
        assert_eq!(third.into_vec(), *stored.rgba);
        assert_eq!(sky.average_radiance(), stored.average_radiance());
        assert_eq!(sky.horizon_radiance(), stored.horizon_radiance());
    }

    #[test]
    fn sky_from_a_file_texels_stored_later_win() {
        let file = crate::assets::image_decode::encode_radiance(&[[8.0; 3]; 8], 4, 2);
        let sky = Texture::new(
            "sky",
            TextureType::Equirect,
            AssetLoader::Bytes(file.into()),
        );
        let mut sky = sky.unwrap();
        sky.rgba = Arc::new(half_float_bytes(&[1.0, 2.0, 3.0, 1.0].repeat(8)));
        assert_eq!(sky.texels().unwrap(), sky.rgba);
        assert_eq!(sky.average_radiance(), [1.0, 2.0, 3.0]);
        assert_eq!(sky.horizon_radiance(), [1.0, 2.0, 3.0]);
    }

    /// The horizon is the middle of the panorama, which is what a viewer sees
    /// level with the camera - not the average of the whole image.
    #[test]
    fn the_horizon_radiance_is_the_middle_of_the_panorama() {
        // One column of four rows: dark, dark, bright, dark. The whole image
        // averages to 2.0, while the two middle rows average to 4.0.
        let texels = [
            0.0, 1.0, 0.0, 1.0, //
            0.0, 1.0, 0.0, 1.0, //
            8.0, 1.0, 0.0, 1.0, //
            0.0, 1.0, 0.0, 1.0,
        ];
        let texture = Texture::from_rgba_f32("sky", TextureType::Equirect, &texels, 1, 4)
            .expect("a panorama");
        assert_eq!(texture.horizon_radiance(), [4.0, 1.0, 0.0]);
        assert_eq!(texture.average_radiance(), [2.0, 1.0, 0.0]);
    }

    /// A texture that is not a panorama has no horizon, so it answers with its
    /// average instead of reading rows that mean nothing.
    #[test]
    fn a_texture_that_is_not_a_panorama_answers_with_its_average() {
        // Two 8-bit texels: red and black, so the average is a half-lit red.
        let texture = Texture::from_rgba(
            "colour",
            TextureType::Color,
            vec![255, 0, 0, 255, 0, 0, 0, 255],
            2,
            1,
        )
        .expect("a colour map");
        assert_eq!(texture.horizon_radiance(), texture.average_radiance());
    }

    /// An empty texture averages to black rather than dividing by zero.
    #[test]
    fn an_empty_texture_averages_to_black() {
        let texture = Texture {
            name: "empty".to_owned(),
            rgba: Arc::default(),
            width: 0,
            height: 0,
            texture_type: TextureType::Equirect,
            placement: TexturePlacement::Auto,
            source: None,
            known_radiance: None,
        };
        assert_eq!(texture.average_radiance(), [0.0; 3]);
        assert_eq!(texture.horizon_radiance(), [0.0; 3]);
    }

    #[test]
    fn a_cubemap_with_unsquare_faces_is_refused() {
        // Two by one texels at eight bytes each, times six faces, is the right
        // length for the declared size. Only the shape is wrong.
        let rgba_bytes = vec![0; 2 * 8 * 6];
        assert!(Texture::from_rgba("sky", TextureType::Cubemap, rgba_bytes, 2, 1).is_err());
    }

    /// The stand-ins the module ships are files that decode. A renderer that
    /// reads them shows white and a flat normal instead of falling back to the
    /// texels it builds in code.
    #[test]
    fn the_shipped_stand_in_textures_decode() {
        crate::declare_crate_roots();
        let colour = load_shipped_texture(DEFAULT_COLOR_TEXTURE_PATH, TextureType::Color)
            .expect("the colour stand-in is shipped");
        assert_eq!((colour.width, colour.height), (1, 1));
        assert_eq!(*colour.rgba, [255, 255, 255, 255]);

        let normal = load_shipped_texture(DEFAULT_NORMAL_TEXTURE_PATH, TextureType::Normal)
            .expect("the normal stand-in is shipped");
        assert_eq!(*normal.rgba, [128, 128, 255, 255]);
    }
}
