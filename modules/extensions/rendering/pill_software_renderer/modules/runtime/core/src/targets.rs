//! The offscreen colour targets a rendering chain renders into on the processor.
//!
//! # Responsibilities
//!
//! - Hold one pixel buffer per offscreen target a frame's rendering chain names
//!   ([`TargetStore`], [`RenderTarget`]).
//! - Size a target from the surface and the scale of the pass that names it.
//! - Store a target in the format the config allows ([`TargetAllowance`]), and
//!   refuse the ones a config has no room for ([`Refusal`]).
//! - Encode and decode a target's pixels: encoding goes through the
//!   framebuffer's colour table, so a pixel costs the same conversion as the
//!   display, and decoding converts directly.
//!
//! # Design
//!
//! A target belongs to the rendering chain, not to one pass. Two passes can name the same
//! target, which is how a blur reads back the level it just wrote. The store is
//! therefore keyed by the name a pass carries, and the first pass that names a
//! target decides its size.
//!
//! Every target is a buffer of whole pixels, so it costs `width * height * 4`
//! bytes in `RGBA8` and `width * height * 8` in `RGBA16F`. That memory is the
//! config's decision, not this store's. A config with no offscreen memory (the
//! C6) allows no format, so a rendering chain that names a target costs nothing there
//! beyond one log line, and the pass that wanted it is skipped.
//!
//! `RGBA8` holds sRGB-encoded channels, like the framebuffer and the display, so
//! eight bits go as far as they do in a texture. `RGBA16F` holds linear light as
//! halves, because a rendering chain that adds passes up - a bloom summing bright pixels -
//! needs values above 1.0, which eight encoded bits cannot hold. A pass samples
//! the target's packed surface, so the drawing code always works in one kind of
//! value, and [`RenderTarget::pixel`] returns linear light whatever the storage
//! is.

// Standard library
use std::collections::{BTreeMap, BTreeSet};

// External crates
use half::f16;
use pill_renderer_api::{PassTarget, ResolvedPass};
use pill_rendering::color_space::srgb_to_linear;
use pill_software_renderer_config::{OffscreenFormat, OffscreenMemory, SoftwareRendererConfig};

// Current crate
use crate::framebuffer::{encode_channel, pack_rgb565, unpack_rgb565, Framebuffer};

// =============================================================================
// Constants
// =============================================================================

/// Bytes one `RGBA8` pixel takes.
const RGBA8_BYTES: usize = 4;

/// Bytes one `RGBA16F` pixel takes.
const RGBA16F_BYTES: usize = 8;

/// Bytes per stored pixel for `format`.
const fn bytes_per_pixel(format: OffscreenFormat) -> usize {
    match format {
        OffscreenFormat::Rgba8 => RGBA8_BYTES,
        OffscreenFormat::Rgba16f => RGBA16F_BYTES,
    }
}

// =============================================================================
// TargetAllowance
// =============================================================================

/// What a config allows a rendering chain's offscreen targets to be.
///
/// It answers the one question the store asks about a config: whether it can
/// hold a target at all, and in which format. The answer is worked out before
/// the store is called, because the config is borrowed from the renderer that
/// also owns the store.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetAllowance {
    /// Stores a target in this format, the widest one the config allows.
    Format(OffscreenFormat),
    /// The config has no offscreen memory at all, so there is nowhere to put a
    /// target.
    NoMemory,
    /// The config has offscreen memory but allows no format in it.
    NoFormat,
}

impl TargetAllowance {
    /// The format a target is stored in, or `None` when the config allows no
    /// target.
    pub fn format(self) -> Option<OffscreenFormat> {
        match self {
            Self::Format(format) => Some(format),
            Self::NoMemory | Self::NoFormat => None,
        }
    }

    /// Why a target cannot be stored, for the one log line it costs.
    pub fn detail(self) -> &'static str {
        match self {
            Self::Format(_) => "the config allows it",
            Self::NoMemory => "the config has no offscreen memory",
            Self::NoFormat => "the config allows no offscreen format",
        }
    }
}

/// What `config` allows a rendering chain's targets to be.
///
/// A rendering chain names no format of its own yet, so this is the most precise format
/// the config lists, and a config's list is ascending by precision. A renderer
/// with no config draws on the machine it was built for, so it gets what the
/// desktop reference config allows: both formats, in internal RAM.
pub fn offscreen_allowance(config: Option<&SoftwareRendererConfig>) -> TargetAllowance {
    let Some(config) = config else {
        return TargetAllowance::Format(OffscreenFormat::Rgba16f);
    };
    if config.offscreen_memory == OffscreenMemory::Unavailable {
        return TargetAllowance::NoMemory;
    }
    match config.offscreen_formats.last() {
        Some(format) => TargetAllowance::Format(*format),
        None => TargetAllowance::NoFormat,
    }
}

// =============================================================================
// Refusal
// =============================================================================

/// A target the rendering chain named and the config could not hold.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    /// The name the pass gave the target.
    pub name: String,
    /// What was missing, for the log line.
    pub detail: String,
}

// =============================================================================
// RenderTarget
// =============================================================================

/// One offscreen colour target: its pixels, its size and how they are stored.
pub struct RenderTarget {
    /// The name the rendering chain gives it, which is also the texture slot a later pass
    /// reads it by.
    name: String,
    /// Row length in pixels.
    width: u32,
    /// Row count.
    height: u32,
    /// How each pixel is stored, and only ever the format it was allocated in.
    format: OffscreenFormat,
    /// `width * height` pixels, row-major from the top-left corner, each
    /// `bytes_per_pixel(format)` bytes long.
    pixels: Vec<u8>,
    /// The packed surface the rasterizer draws into, allocated the first time a
    /// pass draws here.
    ///
    /// The rasterizer shades into packed RGB565 pixels, and the target itself
    /// holds `RGBA8` or `RGBA16F`, so a pass draws into this buffer and
    /// [`Self::publish`] copies the result into the target's own picture. A
    /// target nothing draws into never allocates one.
    surface: Option<Framebuffer>,
    /// The number of the frame the target was last cleared for, so a rendering chain that
    /// writes it twice in one frame clears it once.
    last_cleared_frame: Option<u64>,
}

impl RenderTarget {
    /// Allocates a target of `width` by `height` pixels in `format`, cleared to
    /// black.
    ///
    /// Both dimensions are at least one pixel, so a target of a tiny surface is
    /// still a picture rather than an empty slice.
    pub fn allocate(name: &str, width: u32, height: u32, format: OffscreenFormat) -> Self {
        let width = width.max(1);
        let height = height.max(1);
        let mut target = Self {
            name: name.to_owned(),
            width,
            height,
            format,
            pixels: Vec::new(),
            surface: None,
            last_cleared_frame: None,
        };
        target.pixels = vec![0; target.byte_len()];
        target.clear([0.0, 0.0, 0.0, 1.0]);
        target
    }

    /// The name the rendering chain gives this target.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Row length in pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Row count.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// How each pixel is stored.
    pub fn format(&self) -> OffscreenFormat {
        self.format
    }

    /// The memory this target's picture holds, in bytes.
    pub fn bytes(&self) -> u64 {
        self.pixels.len() as u64
    }

    /// The memory the drawing surface holds, in bytes, or zero while no pass has
    /// drawn here.
    ///
    /// A target costs this much on top of [`Self::bytes`] while a pass draws
    /// into it, because the rasterizer shades into packed RGB565 and
    /// [`Self::publish`] copies the result into the target's picture.
    pub fn surface_bytes(&self) -> u64 {
        self.surface.as_ref().map_or(0, |surface| {
            u64::from(surface.width()) * u64::from(surface.height()) * 2
        })
    }

    /// Fills every pixel with `rgba`, whose channels are linear light like every
    /// colour the drawing path works in.
    pub fn clear(&mut self, rgba: [f32; 4]) {
        match self.format {
            OffscreenFormat::Rgba8 => {
                fill_pixels::<RGBA8_BYTES>(&mut self.pixels, encode_rgba8(rgba));
            }
            OffscreenFormat::Rgba16f => {
                fill_pixels::<RGBA16F_BYTES>(&mut self.pixels, encode_rgba16f(rgba));
            }
        }
        if let Some(surface) = self.surface.as_mut() {
            let [red, green, blue, _alpha] = rgba;
            surface.clear(pack_rgb565(
                encode_channel(red),
                encode_channel(green),
                encode_channel(blue),
            ));
        }
    }

    /// The packed surface a pass draws into.
    ///
    /// It is allocated on the first call and kept, so a rendering chain that draws here
    /// every frame allocates nothing after its first. Its pixels are the
    /// picture the last `publish` carried into the target, until a pass draws
    /// over them.
    pub fn surface_mut(&mut self) -> &mut Framebuffer {
        let (width, height) = (self.width, self.height);
        self.surface
            .get_or_insert_with(|| Framebuffer::new(width, height))
    }

    /// Clears the target the first time a frame draws into it.
    ///
    /// A rendering chain that builds one picture in several passes draws each of them
    /// over what the one before left, so only the first clears. `frame` is the
    /// number of the frame being drawn.
    pub fn clear_for_frame(&mut self, frame: u64, rgba: [f32; 4]) {
        if self.last_cleared_frame == Some(frame) {
            return;
        }
        self.last_cleared_frame = Some(frame);
        self.clear(rgba);
    }

    /// The packed RGB565 picture a pass left here. It is what a later shader
    /// samples when it reads this target, and `None` while no pass has drawn
    /// into it.
    pub fn packed_texels(&self) -> Option<&[u16]> {
        self.surface.as_ref().map(Framebuffer::pixels)
    }

    /// Carries what a pass drew on the surface into the target's own picture.
    ///
    /// `RGBA8` stores the surface's own sRGB-encoded channels, so the picture a
    /// target hands on is the one a display would have shown. `RGBA16F` stores it
    /// in linear light, the form a lighting rendering chain adds up; until a shading method shades in
    /// floats, the values it holds are the ones eight bits could carry.
    pub fn publish(&mut self) {
        // The surface is lent out and given back, so reading it and writing the
        // target's picture are not two borrows of the same target at once.
        let Some(surface) = self.surface.take() else {
            return;
        };
        let (width, height) = (self.width, self.height);
        for y in 0..height {
            for x in 0..width {
                let Some(packed_texel) = surface.pixel(x, y) else {
                    continue;
                };
                let (red, green, blue) = unpack_rgb565(packed_texel);
                let rgba = match self.format {
                    OffscreenFormat::Rgba8 => [red, green, blue, 1.0],
                    OffscreenFormat::Rgba16f => [
                        srgb_to_linear(red),
                        srgb_to_linear(green),
                        srgb_to_linear(blue),
                        1.0,
                    ],
                };
                self.write_pixel(x, y, rgba);
            }
        }
        self.surface = Some(surface);
    }

    /// Reads one pixel as linear light, or returns `None` when the coordinate is
    /// outside the target.
    pub fn pixel(&self, x: u32, y: u32) -> Option<[f32; 4]> {
        let offset = self.pixel_offset(x, y)?;
        Some(match self.format {
            OffscreenFormat::Rgba8 => {
                let pixel_bytes = &self.pixels[offset..offset + RGBA8_BYTES];
                [
                    decode_byte(pixel_bytes[0]),
                    decode_byte(pixel_bytes[1]),
                    decode_byte(pixel_bytes[2]),
                    f32::from(pixel_bytes[3]) / 255.0,
                ]
            }
            OffscreenFormat::Rgba16f => {
                let pixel_bytes = &self.pixels[offset..offset + RGBA16F_BYTES];
                [
                    decode_half(&pixel_bytes[0..2]),
                    decode_half(&pixel_bytes[2..4]),
                    decode_half(&pixel_bytes[4..6]),
                    decode_half(&pixel_bytes[6..8]),
                ]
            }
        })
    }

    /// Writes one pixel from linear light, ignoring a coordinate outside the
    /// target.
    pub fn write_pixel(&mut self, x: u32, y: u32, rgba: [f32; 4]) {
        let Some(offset) = self.pixel_offset(x, y) else {
            return;
        };
        match self.format {
            OffscreenFormat::Rgba8 => {
                let pixel_bytes = encode_rgba8(rgba);
                self.pixels[offset..offset + RGBA8_BYTES].copy_from_slice(&pixel_bytes);
            }
            OffscreenFormat::Rgba16f => {
                let pixel_bytes = encode_rgba16f(rgba);
                self.pixels[offset..offset + RGBA16F_BYTES].copy_from_slice(&pixel_bytes);
            }
        }
    }

    /// The bytes the whole picture takes.
    fn byte_len(&self) -> usize {
        self.width as usize * self.height as usize * bytes_per_pixel(self.format)
    }

    /// Where the pixel at `x`, `y` starts in the buffer, or `None` when it is
    /// outside the target.
    #[inline]
    fn pixel_offset(&self, x: u32, y: u32) -> Option<usize> {
        (x < self.width && y < self.height)
            .then(|| (y as usize * self.width as usize + x as usize) * bytes_per_pixel(self.format))
    }
}

// =============================================================================
// TargetStore
// =============================================================================

/// The offscreen colour targets a rendering chain renders into, by the name each pass
/// carries.
#[derive(Default)]
pub struct TargetStore {
    /// The targets the last prepared frame named, in name order so a frame
    /// reads them in the same order every time.
    targets: BTreeMap<String, RenderTarget>,
    /// The targets already reported as impossible. A config cannot change
    /// while a renderer runs, so a target refused once is refused for good, and
    /// saying so once is enough.
    reported_target_names: BTreeSet<String>,
}

impl TargetStore {
    /// A store holding no target.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sizes and allocates every target `passes` names, and gives back the ones
    /// no pass names any more.
    ///
    /// `surface` is the size the rendering chain draws into, so a target is the surface
    /// divided by the scale of the pass that names it. The first pass to name a
    /// target decides its size; a later one naming it at another scale finds it
    /// already there, because a target is one picture and not one per pass.
    ///
    /// `allowance` is what the config allows ([`offscreen_allowance`]). When it
    /// allows no format, nothing is allocated, and each target name comes back
    /// once as a [`Refusal`] so the caller can log it. The rendering chain keeps its
    /// passes, and the pass that wanted such a target is skipped instead.
    pub fn prepare<'a>(
        &mut self,
        passes: impl IntoIterator<Item = &'a ResolvedPass>,
        surface: (u32, u32),
        allowance: TargetAllowance,
    ) -> Vec<Refusal> {
        let mut refusals = Vec::new();
        let mut named_target_names: BTreeSet<&str> = BTreeSet::new();
        for pass in passes {
            let target_size = scaled(surface, pass.settings.target_scale);
            for target in
                std::iter::once(&pass.settings.target).chain(pass.settings.extra_targets.iter())
            {
                let PassTarget::Offscreen(name) = target else {
                    continue;
                };
                if !named_target_names.insert(name.as_str()) {
                    continue;
                }
                let Some(format) = allowance.format() else {
                    if self.reported_target_names.insert(name.clone()) {
                        refusals.push(Refusal {
                            name: name.clone(),
                            detail: allowance.detail().to_owned(),
                        });
                    }
                    continue;
                };
                let unchanged = self.targets.get(name).is_some_and(|target| {
                    (target.width, target.height) == target_size && target.format == format
                });
                if !unchanged {
                    self.targets.insert(
                        name.clone(),
                        RenderTarget::allocate(name, target_size.0, target_size.1, format),
                    );
                }
            }
        }
        self.targets
            .retain(|name, _target| named_target_names.contains(name.as_str()));
        refusals
    }

    /// The target `name` holds, if the last prepared frame named it.
    pub fn target(&self, name: &str) -> Option<&RenderTarget> {
        self.targets.get(name)
    }

    /// The target `name` holds, for a pass that draws into it.
    pub fn target_mut(&mut self, name: &str) -> Option<&mut RenderTarget> {
        self.targets.get_mut(name)
    }

    /// Every target, in name order.
    pub fn targets(&self) -> impl Iterator<Item = &RenderTarget> {
        self.targets.values()
    }

    /// The memory the targets hold together, in bytes.
    pub fn bytes(&self) -> u64 {
        self.targets.values().map(RenderTarget::bytes).sum()
    }

    /// Whether the store holds no target.
    pub fn is_empty(&self) -> bool {
        self.targets.is_empty()
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// The size a target is drawn at. It is `surface` divided by a pass's target
/// scale, in whole pixels, and never empty.
fn scaled(surface: (u32, u32), target_scale: u32) -> (u32, u32) {
    let target_scale = target_scale.max(1);
    (
        (surface.0 / target_scale).max(1),
        (surface.1 / target_scale).max(1),
    )
}

/// Fills a buffer of whole `PIXEL`-byte pixels with `pixel`.
///
/// The caller sizes the buffer to whole pixels, so the remainder this ignores is
/// always empty.
fn fill_pixels<const PIXEL: usize>(pixel_buffer: &mut [u8], pixel: [u8; PIXEL]) {
    for slot in pixel_buffer.as_chunks_mut::<PIXEL>().0 {
        *slot = pixel;
    }
}

/// One `RGBA8` pixel: three sRGB-encoded channels and a linear alpha.
fn encode_rgba8(rgba: [f32; 4]) -> [u8; RGBA8_BYTES] {
    let [red, green, blue, alpha] = rgba;
    [
        encode_byte(red),
        encode_byte(green),
        encode_byte(blue),
        channel_byte(alpha),
    ]
}

/// One `RGBA16F` pixel: four linear-light halves, low byte first.
fn encode_rgba16f(rgba: [f32; 4]) -> [u8; RGBA16F_BYTES] {
    let mut pixel_bytes = [0; RGBA16F_BYTES];
    for (channel_index, channel_value) in rgba.iter().enumerate() {
        let channel_bytes = f16::from_f32(*channel_value).to_le_bytes();
        pixel_bytes[channel_index * 2..channel_index * 2 + 2].copy_from_slice(&channel_bytes);
    }
    pixel_bytes
}

/// One linear-light channel as an sRGB byte, through the framebuffer's table.
fn encode_byte(linear_channel: f32) -> u8 {
    channel_byte(encode_channel(linear_channel))
}

/// One channel already in `[0, 1]` as a byte, rounding to the nearest code.
fn channel_byte(channel: f32) -> u8 {
    (channel.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

/// One sRGB byte back to linear light.
///
/// This is the direct conversion rather than a table, because a target's pixels
/// are read one at a time and the embedded device configs with an offscreen target are the ones
/// with a floating-point unit.
fn decode_byte(byte: u8) -> f32 {
    srgb_to_linear(f32::from(byte) / 255.0)
}

/// One linear-light half back to `f32`.
fn decode_half(half_bytes: &[u8]) -> f32 {
    f16::from_le_bytes([half_bytes[0], half_bytes[1]]).to_f32()
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    use crate::test_support::{
        desktop_reference, floating_point_config, narrow_config, psram_config,
    };

    /// A pass that writes the offscreen target `name` at `target_scale`.
    fn pass_naming(name: &str, target_scale: u32) -> ResolvedPass {
        let mut pass = ResolvedPass::builtin();
        pass.name = name.to_owned();
        pass.settings.target = PassTarget::Offscreen(name.to_owned());
        pass.settings.target_scale = target_scale;
        pass
    }

    /// A store prepared from `passes` on the widest format a desktop allows.
    fn store_for(passes: &[ResolvedPass], surface: (u32, u32)) -> TargetStore {
        let mut store = TargetStore::new();
        store.prepare(
            passes,
            surface,
            TargetAllowance::Format(OffscreenFormat::Rgba16f),
        );
        store
    }

    /// A target is the surface divided by the scale of the pass that names it,
    /// which is how a half-size bloom level costs a quarter of the pixels.
    #[test]
    fn a_target_is_sized_from_the_surface_and_its_pass_scale() {
        let passes = [pass_naming("full", 1), pass_naming("half", 2)];
        let store = store_for(&passes, (240, 280));

        let full = store.target("full").expect("the full-size target");
        assert_eq!((full.width(), full.height()), (240, 280));
        let half = store.target("half").expect("the half-size target");
        assert_eq!((half.width(), half.height()), (120, 140));
        assert_eq!(full.bytes(), 240 * 280 * 8);
        assert_eq!(half.bytes(), 120 * 140 * 8);
    }

    /// Two names are two pictures, so writing or clearing one leaves the other
    /// where it was.
    #[test]
    fn two_targets_hold_two_independent_pictures() {
        let passes = [pass_naming("albedo", 1), pass_naming("normals", 1)];
        let mut store = store_for(&passes, (8, 8));

        store
            .target_mut("albedo")
            .expect("the first target")
            .clear([1.0, 0.0, 0.0, 1.0]);
        store
            .target_mut("normals")
            .expect("the second target")
            .clear([0.0, 0.0, 1.0, 1.0]);
        store
            .target_mut("albedo")
            .expect("the first target")
            .write_pixel(3, 2, [0.0, 1.0, 0.0, 1.0]);

        let albedo = store.target("albedo").expect("the first target");
        let normals = store.target("normals").expect("the second target");
        let written = albedo.pixel(3, 2).expect("the written pixel");
        assert!(written[1] > 0.99, "the write landed in the first target");
        assert!(albedo.pixel(0, 0).is_some_and(|pixel| pixel[0] > 0.99));
        let untouched = normals.pixel(3, 2).expect("the other target's pixel");
        assert!(untouched[2] > 0.99, "the second target is still blue");
        assert!(untouched[1] < 0.01, "the write did not reach it");

        store
            .target_mut("albedo")
            .expect("the first target")
            .clear([0.0, 0.0, 0.0, 1.0]);
        assert!(
            store
                .target("normals")
                .and_then(|target| target.pixel(0, 0))
                .is_some_and(|pixel| pixel[2] > 0.99),
            "clearing one target leaves the other alone"
        );
    }

    /// An embedded device with no offscreen memory costs nothing. No buffer is allocated,
    /// and the rendering chain's target is reported once rather than every frame.
    #[test]
    fn a_config_with_no_offscreen_memory_allocates_nothing_and_says_so_once() {
        let passes = [pass_naming("bloom", 2)];
        let allowance = offscreen_allowance(Some(&narrow_config()));
        assert_eq!(allowance, TargetAllowance::NoMemory);

        let mut store = TargetStore::new();
        let refusals = store.prepare(&passes, (240, 280), allowance);
        assert_eq!(refusals.len(), 1, "the target is refused once");
        assert_eq!(refusals[0].name, "bloom");
        assert!(
            refusals[0].detail.contains("no offscreen memory"),
            "the refusal says what the config lacks: {}",
            refusals[0].detail
        );
        assert!(store.is_empty(), "nothing was allocated");
        assert_eq!(store.bytes(), 0);

        let again = store.prepare(&passes, (240, 280), allowance);
        assert!(again.is_empty(), "the same refusal is not repeated");
        assert_eq!(store.bytes(), 0);
    }

    /// A target is stored in the widest format its config allows, and never in
    /// one the config does not list.
    #[test]
    fn the_widest_format_a_config_allows_is_the_one_a_target_is_stored_in() {
        assert_eq!(
            offscreen_allowance(Some(&narrow_config())),
            TargetAllowance::NoMemory
        );
        assert_eq!(
            offscreen_allowance(Some(&floating_point_config())),
            TargetAllowance::NoMemory,
            "an S3 without PSRAM has nowhere to put a target either"
        );
        assert_eq!(
            offscreen_allowance(Some(&psram_config())),
            TargetAllowance::Format(OffscreenFormat::Rgba8),
            "the S3 allows eight-bit targets only"
        );
        assert_eq!(
            offscreen_allowance(Some(&desktop_reference())),
            TargetAllowance::Format(OffscreenFormat::Rgba16f)
        );
        assert_eq!(
            offscreen_allowance(None),
            TargetAllowance::Format(OffscreenFormat::Rgba16f),
            "a renderer given no config draws on the machine it was built for"
        );

        let passes = [pass_naming("albedo", 1)];
        let store = store_for(&passes, (4, 4));
        assert_eq!(
            store.target("albedo").map(RenderTarget::format),
            Some(OffscreenFormat::Rgba16f)
        );
    }

    /// A target named twice is one picture at the size its first pass asked for.
    #[test]
    fn a_target_keeps_the_size_the_first_pass_that_names_it_asked_for() {
        let passes = [pass_naming("shared", 1), pass_naming("shared", 2)];
        let store = store_for(&passes, (240, 280));

        let shared = store.target("shared").expect("one target");
        assert_eq!((shared.width(), shared.height()), (240, 280));
        assert_eq!(store.bytes(), 240 * 280 * 8);
    }

    /// A rendering chain that stops naming a target gives its memory back.
    #[test]
    fn a_target_the_rendering_chain_stops_naming_is_given_back() {
        let allowance = TargetAllowance::Format(OffscreenFormat::Rgba8);
        let mut store = TargetStore::new();
        store.prepare(&[pass_naming("bloom", 1)], (16, 16), allowance);
        assert!(
            store.bytes() > 0,
            "the target is allocated while it is named"
        );

        let refusals = store.prepare(std::iter::empty(), (16, 16), allowance);
        assert!(refusals.is_empty());
        assert!(store.is_empty(), "the target is gone with the pass");
        assert_eq!(store.bytes(), 0);
    }

    /// A pixel reads back as the linear colour it was written with, in either
    /// storage format.
    #[test]
    fn a_pixel_reads_back_the_colour_it_was_written_with() {
        for format in [OffscreenFormat::Rgba8, OffscreenFormat::Rgba16f] {
            let mut target = RenderTarget::allocate("level", 4, 2, format);
            target.write_pixel(1, 1, [0.25, 0.5, 0.75, 1.0]);

            let read = target.pixel(1, 1).expect("the written pixel");
            for (channel, expected) in read.iter().zip([0.25, 0.5, 0.75, 1.0]) {
                assert!(
                    (channel - expected).abs() < 0.01,
                    "{format:?} read back {read:?}, expected {expected}"
                );
            }
            assert!(
                target.pixel(2, 0).is_some_and(|pixel| pixel[0] < 0.01),
                "a pixel nobody wrote stays black"
            );
            assert!(target.pixel(4, 0).is_none(), "a pixel outside is not there");
        }
    }
}
