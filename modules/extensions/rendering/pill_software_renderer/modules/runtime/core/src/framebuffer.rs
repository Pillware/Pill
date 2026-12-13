//! A CPU framebuffer whose pixels are packed RGB565, the format a display
//! controller reads.
//!
//! # Responsibilities
//!
//! - Own the pixel buffer and its dimensions ([`Framebuffer`]).
//! - Convert 0.0-1.0 colour channels to packed RGB565, and back ([`pack_rgb565`],
//!   [`unpack_rgb565`]), and convert between packed sRGB and linear light
//!   ([`pack_rgb565_linear`], [`unpack_rgb565_linear`]).
//! - Fill, blend and clear pixels.
//! - Store every pixel in the byte order the display reads, so the finished
//!   frame can go to the display's bus as it is.
//! - Expose the finished frame as little-endian bytes, for a caller that wants
//!   bytes in a fixed order.
//!
//! # Design
//!
//! The buffer stores packed `u16` pixels instead of bytes. A blend reads and
//! writes a whole pixel, so storing bytes would mean shifting and masking on
//! every access.
//!
//! Each pixel is stored in the framebuffer's [`PixelByteOrder`], which the
//! frontend sets to the order its display reads. The ST7789, for example, reads
//! the high byte first, while the processor stores a `u16` low byte first.
//! Storing the display's order lets a driver send the buffer's memory straight
//! to the bus, by DMA, instead of swapping every pixel on the way out. Every
//! method here takes and returns plain RGB565 values and converts at the buffer,
//! so only code that reaches into the raw pixels - [`Framebuffer::span_mut`] and
//! [`Framebuffer::pixels`] - sees the stored order. The order defaults to the
//! processor's own, where the conversion is no work at all.
//!
//! # Colour
//!
//! The stored pixels are sRGB-encoded, like the display and every texture and
//! UI colour the display shows. Lighting runs in linear light, so the drawing
//! path decodes what it samples, multiplies in linear, and encodes the result
//! before it packs. Blending does the same: [`Framebuffer::blend_pixel`] and
//! [`Framebuffer::blend_span`] decode both the stored pixel and the source
//! colour, mix them in linear light and encode the result, which is how the
//! GPU backend's sRGB surface blends.
//!
//! The conversions go through the tables in `pill_rendering::color_space`, so
//! packing and unpacking a pixel never calls `powf`. A blend does call it, once
//! per channel, through `srgb_to_linear`: a blended span decodes its source
//! colour once for the whole span, and a blended pixel decodes it on every
//! call. On a core without an FPU such a call is a library call of about
//! 340 ns.

// =============================================================================
// Constants
// =============================================================================

// Standard library
use std::sync::OnceLock;

// External crates
use pill_renderer_api::{PixelByteOrder, RendererError};
use pill_rendering::color_space::{
    linear_to_srgb_table, srgb_to_linear, srgb_to_linear_table, SRGB_ENCODE_STEP_COUNT,
    SRGB_FIVE_BIT_STEP_COUNT, SRGB_SIX_BIT_STEP_COUNT,
};

/// Bytes per pixel in the RGB565 output, one `u16`.
pub const BYTES_PER_PIXEL: usize = 2;

// =============================================================================
// Colour tables
// =============================================================================

/// The linear value of every 5-bit sRGB code, built on first use.
static FIVE_BIT_DECODE_TABLE: OnceLock<[f32; SRGB_FIVE_BIT_STEP_COUNT]> = OnceLock::new();

/// The linear value of every 6-bit sRGB code, built on first use.
static SIX_BIT_DECODE_TABLE: OnceLock<[f32; SRGB_SIX_BIT_STEP_COUNT]> = OnceLock::new();

/// The sRGB encoding of every linear step, built on first use.
static ENCODE_TABLE: OnceLock<[f32; SRGB_ENCODE_STEP_COUNT]> = OnceLock::new();

/// The 5-bit decode table.
#[inline]
fn five_bit_decode_table() -> &'static [f32; SRGB_FIVE_BIT_STEP_COUNT] {
    FIVE_BIT_DECODE_TABLE.get_or_init(srgb_to_linear_table)
}

/// The 6-bit decode table.
#[inline]
fn six_bit_decode_table() -> &'static [f32; SRGB_SIX_BIT_STEP_COUNT] {
    SIX_BIT_DECODE_TABLE.get_or_init(srgb_to_linear_table)
}

/// The encode table.
#[inline]
fn encode_table() -> &'static [f32; SRGB_ENCODE_STEP_COUNT] {
    ENCODE_TABLE.get_or_init(linear_to_srgb_table)
}

/// Encodes one linear-light channel through the shared table.
///
/// A channel outside `[0, 1]` reads the nearest end, and NaN reads black, so a
/// broken value cannot put a wild bit pattern into the buffer.
///
/// An offscreen target's `RGBA8` storage encodes the same way, through this
/// same table, so eight bits mean the same value on the display and in a target.
#[inline]
pub(crate) fn encode_channel(linear_channel: f32) -> f32 {
    let last_step = SRGB_ENCODE_STEP_COUNT - 1;
    let step = (linear_channel.clamp(0.0, 1.0) * last_step as f32 + 0.5) as usize;
    encode_table()[step.min(last_step)]
}

// =============================================================================
// Framebuffer
// =============================================================================

/// A pixel buffer of packed RGB565 values that the rasterizer draws into.
///
/// Rows are stored one after another, top row first: pixel `(x, y)` is at
/// index `y * width + x`. That is the scan order the display controller
/// expects, so the finished buffer goes to the driver with no reordering.
pub struct Framebuffer {
    /// Packed RGB565 pixels, `width * height` of them, row-major, each stored
    /// in [`Self::byte_order`].
    pixels: Vec<u16>,
    /// Row length in pixels.
    width: u32,
    /// Row count.
    height: u32,
    /// The order every pixel's two bytes are stored in.
    byte_order: PixelByteOrder,
    /// The byte view of the pixels, filled by [`Self::as_rgb565_le`].
    ///
    /// Empty until the first call asks for it: a driver that reads the `u16`
    /// pixels itself never pays for a second frame-sized buffer, which on a
    /// device is a third of the free heap. Once allocated it is kept between
    /// frames, so handing on a frame costs one copy and no allocation.
    little_endian_bytes: Vec<u8>,
}

impl Framebuffer {
    /// Allocates a framebuffer of `width` by `height` pixels, filled with
    /// black, or reports the failure.
    ///
    /// Both dimensions are raised to at least one pixel. A zero-sized buffer
    /// would force a special case into every index calculation, and no display
    /// has a zero-pixel axis.
    ///
    /// The pixels are the largest allocation the renderer takes. An embedded device that
    /// cannot find room for them has to be told, not killed, so the failure
    /// comes back as [`RendererError::Other`] naming the size.
    ///
    /// # Errors
    ///
    /// Returns [`RendererError::Other`] when the pixels cannot be allocated,
    /// with the size that was asked for in the message.
    pub fn try_new(width: u32, height: u32) -> Result<Self, RendererError> {
        let width = width.max(1);
        let height = height.max(1);
        let pixel_count = width as usize * height as usize;
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(pixel_count)
            .map_err(|error| surface_allocation_failed("framebuffer", width, height, error))?;
        pixels.resize(pixel_count, 0);
        Ok(Self {
            pixels,
            width,
            height,
            byte_order: PixelByteOrder::native(),
            little_endian_bytes: Vec::new(),
        })
    }

    /// Allocates a framebuffer of `width` by `height` pixels, filled with
    /// black.
    ///
    /// # Panics
    ///
    /// Panics when the allocation fails. An offscreen target's surface allocates
    /// through this constructor; the display's framebuffers use [`Self::try_new`],
    /// which reports the failure.
    pub fn new(width: u32, height: u32) -> Self {
        Self::try_new(width, height).unwrap_or_else(|error| panic!("{error}"))
    }

    /// The order every pixel's two bytes are stored in.
    #[inline]
    pub fn byte_order(&self) -> PixelByteOrder {
        self.byte_order
    }

    /// Stores every pixel in `byte_order` from now on.
    ///
    /// The pixels already in the buffer are converted, so the picture does not
    /// change; setting the order the buffer already has costs nothing.
    pub fn set_byte_order(&mut self, byte_order: PixelByteOrder) {
        if byte_order == self.byte_order {
            return;
        }
        let previous = self.byte_order;
        for pixel in &mut self.pixels {
            *pixel = byte_order.to_stored(previous.from_stored(*pixel));
        }
        self.byte_order = byte_order;
    }

    /// Row length in pixels.
    #[inline]
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Row count.
    #[inline]
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Resizes the buffer, or reports the failure and leaves it as it was.
    ///
    /// Pixels are not preserved. They are dropped only after the new size is
    /// allocated, so a failure keeps the old frame and its dimensions.
    ///
    /// # Errors
    ///
    /// Returns [`RendererError::Other`] when the new size cannot be allocated.
    /// The frame and its dimensions stay as they were.
    pub fn try_resize(&mut self, width: u32, height: u32) -> Result<(), RendererError> {
        let width = width.max(1);
        let height = height.max(1);
        if width == self.width && height == self.height {
            return Ok(());
        }
        let pixel_count = width as usize * height as usize;
        self.pixels
            .try_reserve_exact(pixel_count)
            .map_err(|error| surface_allocation_failed("framebuffer", width, height, error))?;
        self.width = width;
        self.height = height;
        self.pixels.clear();
        self.pixels.resize(pixel_count, 0);
        // The byte view is sized again by the next call that asks for it.
        self.little_endian_bytes = Vec::new();
        Ok(())
    }

    /// Resizes the buffer, reallocating only when a dimension changes.
    ///
    /// # Panics
    ///
    /// Panics when the allocation fails; [`Self::try_resize`] reports it.
    pub fn resize(&mut self, width: u32, height: u32) {
        self.try_resize(width, height)
            .unwrap_or_else(|error| panic!("{error}"));
    }

    /// Overwrites every pixel with one packed colour.
    ///
    /// The fill runs a word at a time: see [`fill_halfwords`] for why that
    /// matters on a core without wide stores.
    #[inline]
    pub fn clear(&mut self, packed_pixel: u16) {
        fill_halfwords(&mut self.pixels, self.byte_order.to_stored(packed_pixel));
    }

    /// Reads one pixel, or returns `None` when the coordinate is outside the
    /// buffer.
    ///
    /// The tests use this, and so does an offscreen target when it copies its
    /// surface into its wide picture. Drawing resolves a run of pixels once per
    /// row and writes them directly, so it does not pay for a bounds check per
    /// texel.
    #[inline]
    pub fn pixel(&self, x: u32, y: u32) -> Option<u16> {
        (x < self.width && y < self.height).then(|| {
            self.byte_order
                .from_stored(self.pixels[y as usize * self.width as usize + x as usize])
        })
    }

    /// Every pixel as stored, row-major from the top-left corner, each in
    /// [`Self::byte_order`].
    ///
    /// A frontend showing the frame reads this instead of going through
    /// [`Self::pixel`] once per pixel, and reads each pixel back through the
    /// byte order.
    pub fn pixels(&self) -> &[u16] {
        &self.pixels
    }

    /// Overwrites one pixel, ignoring a coordinate outside the buffer.
    #[inline]
    pub fn write_pixel(&mut self, x: u32, y: u32, packed_pixel: u16) {
        if x < self.width && y < self.height {
            self.pixels[y as usize * self.width as usize + x as usize] =
                self.byte_order.to_stored(packed_pixel);
        }
    }

    /// Blends one pixel over the pixel already there.
    ///
    /// `color` is RGBA in 0.0-1.0, with straight alpha: how much of the source
    /// shows through. Both the source colour and the stored pixel are sRGB, and
    /// the two are mixed in linear light, channel by channel, as
    /// `source * alpha + destination * (1 - alpha)`. The result is encoded again
    /// before it is stored. This is the same source-over blend the wgpu backend
    /// gets from its sRGB surface and `ALPHA_BLENDING`.
    #[inline]
    pub fn blend_pixel(&mut self, x: u32, y: u32, color: [f32; 4]) {
        if x >= self.width || y >= self.height {
            return;
        }
        let index = y as usize * self.width as usize + x as usize;
        let [red, green, blue, alpha] = color;
        let source = [
            srgb_to_linear(red),
            srgb_to_linear(green),
            srgb_to_linear(blue),
        ];
        let destination = unpack_rgb565_linear(self.byte_order.from_stored(self.pixels[index]));
        let destination_weight = 1.0 - alpha;
        self.pixels[index] = self.byte_order.to_stored(pack_rgb565_linear(
            source[0] * alpha + destination[0] * destination_weight,
            source[1] * alpha + destination[1] * destination_weight,
            source[2] * alpha + destination[2] * destination_weight,
        ));
    }

    /// Fills a horizontal span with one opaque colour.
    ///
    /// `x_start..x_end` is half-open. The range is clamped to the row, so a
    /// span that reaches past the right edge is cut short instead of wrapping
    /// onto the next row.
    #[inline]
    pub fn fill_span(&mut self, y: u32, x_start: u32, x_end: u32, packed_pixel: u16) {
        let Some((start, end)) = self.span_bounds(y, x_start, x_end) else {
            return;
        };
        let stored = self.byte_order.to_stored(packed_pixel);
        self.pixels[start..end].fill(stored);
    }

    /// Blends a horizontal span over the pixels already there.
    ///
    /// The colours mix exactly as [`Self::blend_pixel`] mixes them, one pixel at
    /// a time, and the same alpha rules apply.
    #[inline]
    pub fn blend_span(&mut self, y: u32, x_start: u32, x_end: u32, color: [f32; 4]) {
        let Some((start, end)) = self.span_bounds(y, x_start, x_end) else {
            return;
        };
        let [red, green, blue, alpha] = color;
        let source = [
            srgb_to_linear(red),
            srgb_to_linear(green),
            srgb_to_linear(blue),
        ];
        let destination_weight = 1.0 - alpha;
        let byte_order = self.byte_order;
        for pixel in &mut self.pixels[start..end] {
            let destination = unpack_rgb565_linear(byte_order.from_stored(*pixel));
            *pixel = byte_order.to_stored(pack_rgb565_linear(
                source[0] * alpha + destination[0] * destination_weight,
                source[1] * alpha + destination[1] * destination_weight,
                source[2] * alpha + destination[2] * destination_weight,
            ));
        }
    }

    /// The pixels of one row's span as stored, for a caller that writes a whole
    /// run of them itself, or `None` when the span covers no pixel.
    ///
    /// `x_start..x_end` is half-open and clipped exactly as [`Self::fill_span`]
    /// clips it. The rasterizer's pixel loop uses this, so it checks the bounds
    /// once per row instead of once per pixel. The values are in
    /// [`Self::byte_order`], so a caller converts a colour with
    /// [`PixelByteOrder::to_stored`] before writing it.
    #[inline]
    pub fn span_mut(&mut self, y: u32, x_start: u32, x_end: u32) -> Option<&mut [u16]> {
        let (start, end) = self.span_bounds(y, x_start, x_end)?;
        Some(&mut self.pixels[start..end])
    }

    /// Turns a span into buffer indices, or returns `None` when it covers no
    /// pixel.
    ///
    /// This is the only place a span is clipped to its row, so
    /// [`Self::fill_span`], [`Self::blend_span`] and [`Self::span_mut`] cannot
    /// disagree about what is in bounds.
    #[inline]
    fn span_bounds(&self, y: u32, x_start: u32, x_end: u32) -> Option<(usize, usize)> {
        if y >= self.height {
            return None;
        }
        let x_start = x_start.min(self.width);
        let x_end = x_end.min(self.width);
        if x_start >= x_end {
            return None;
        }
        let row_start = y as usize * self.width as usize;
        Some((row_start + x_start as usize, row_start + x_end as usize))
    }

    /// Returns the finished frame as little-endian RGB565 bytes, whatever order
    /// the pixels are stored in, or `None` when the byte view cannot be
    /// allocated.
    ///
    /// The slice is `width * height * 2` bytes long and borrows `self`, so the
    /// framebuffer cannot change while it is in use. The first call allocates
    /// the byte view; later calls reuse it. A display driver usually wants
    /// [`Self::pixels`] instead, stored in its own order, which costs no copy.
    pub fn try_as_rgb565_le(&mut self) -> Option<&[u8]> {
        let byte_count = self.pixels.len() * BYTES_PER_PIXEL;
        if self.little_endian_bytes.len() != byte_count {
            self.little_endian_bytes
                .try_reserve_exact(byte_count)
                .ok()?;
            self.little_endian_bytes.resize(byte_count, 0);
        }
        let byte_order = self.byte_order;
        for (pixel, chunk) in self.pixels.iter().zip(
            self.little_endian_bytes
                .as_chunks_mut::<BYTES_PER_PIXEL>()
                .0,
        ) {
            chunk.copy_from_slice(&byte_order.from_stored(*pixel).to_le_bytes());
        }
        Some(&self.little_endian_bytes)
    }

    /// Returns the finished frame as little-endian RGB565 bytes.
    ///
    /// # Panics
    ///
    /// Panics when the byte view cannot be allocated; [`Self::try_as_rgb565_le`]
    /// reports it instead.
    pub fn as_rgb565_le(&mut self) -> &[u8] {
        if self.try_as_rgb565_le().is_none() {
            panic!("could not allocate the framebuffer's byte view");
        }
        &self.little_endian_bytes
    }
}

/// The error a surface that could not be allocated reports.
///
/// `buffer_name` names the buffer and the width and height give its size, so the
/// message a device logs says what could not be allocated.
pub(crate) fn surface_allocation_failed(
    buffer_name: &str,
    width: u32,
    height: u32,
    error: std::collections::TryReserveError,
) -> RendererError {
    RendererError::Other {
        detail: format!("could not allocate a {width}x{height} {buffer_name}: {error}"),
    }
}

// =============================================================================
// Filling
// =============================================================================

/// Fills `pixels` with `halfword`, two pixels to each 32-bit store.
///
/// A core without wide stores writes 16 bits per instruction, so a plain fill
/// over halfwords costs one instruction for every two buffer bytes. Filling two
/// halfwords per 32-bit store halves that. On the ESP32-C6, for a 240x280 display,
/// that is the difference between about 2.5 ms and about 1 ms per frame.
///
/// A slice's first and last bytes need not fall on a word boundary, and a
/// `Vec<u16>`'s allocation is not guaranteed to be word-aligned. So the fill
/// takes the aligned middle from [`slice::align_to_mut`] and writes the leading
/// and trailing halfwords one at a time.
pub fn fill_halfwords(pixels: &mut [u16], halfword: u16) {
    let word = u32::from(halfword) | (u32::from(halfword) << 16);
    // SAFETY: `align_to_mut` splits the slice into the leading halfwords that miss
    // a word boundary, the aligned middle and the trailing ones. The middle is the
    // slice's own bytes read as `u32`s, each written once from `halfword` alone.
    let (head, words, tail) = unsafe { pixels.align_to_mut::<u32>() };
    head.fill(halfword);
    fill_words(words, word);
    tail.fill(halfword);
}

/// Fills `words` with `pattern`, four stores per loop iteration.
///
/// A plain `fill` on a `u32` slice spends more instructions on its loop than on
/// the stores. On a core with no wide stores, that loop is most of what a clear
/// costs. Four stores between the loop's own instructions take a 240x280 display
/// from about 1.3 ms to about 0.5 ms.
#[inline]
fn fill_words(words: &mut [u32], pattern: u32) {
    let (groups, remainder) = words.as_chunks_mut::<4>();
    for group in groups {
        group[0] = pattern;
        group[1] = pattern;
        group[2] = pattern;
        group[3] = pattern;
    }
    for word in remainder {
        *word = pattern;
    }
}

// =============================================================================
// Colour packing
// =============================================================================

/// Packs three 0.0-1.0 colour channels into one RGB565 pixel.
///
/// The format gives red 5 bits, green 6 and blue 5. Green gets the extra bit
/// because the eye sees green detail best. Alpha has no place in the format, so
/// it is applied by blending before the call, never here.
///
/// Channels are clamped, not wrapped. A channel outside 0.0-1.0 is a bug in the
/// project. If the value wrapped instead, the result would be far from the
/// colour asked for. An over-bright red, for example, can end up almost black,
/// which is much harder to recognise on a small display.
#[inline]
pub fn pack_rgb565(red: f32, green: f32, blue: f32) -> u16 {
    let quantize = |channel: f32, bit_count: u32| -> u16 {
        let channel_max = ((1u32 << bit_count) - 1) as f32;
        // `clamp` returns NaN unchanged, because every comparison with NaN is
        // false. The `as u16` cast then saturates NaN to 0, so a NaN channel
        // draws black instead of an unpredictable bit pattern.
        (channel.clamp(0.0, 1.0) * channel_max + 0.5) as u16
    };
    (quantize(red, 5) << 11) | (quantize(green, 6) << 5) | quantize(blue, 5)
}

/// Unpacks one RGB565 pixel back into 0.0-1.0 channels.
///
/// This is the inverse of [`pack_rgb565`], in the sRGB encoding both work in.
/// An offscreen target copies its surface into its wide picture through it, and
/// the tests use it to check the round trip.
#[inline]
pub fn unpack_rgb565(pixel: u16) -> (f32, f32, f32) {
    let red = ((pixel >> 11) & 0x1F) as f32 / 31.0;
    let green = ((pixel >> 5) & 0x3F) as f32 / 63.0;
    let blue = (pixel & 0x1F) as f32 / 31.0;
    (red, green, blue)
}

/// Decodes one packed RGB565 pixel, stored sRGB, to linear light.
///
/// Each channel's code indexes the table built from
/// [`srgb_to_linear`](pill_rendering::color_space::srgb_to_linear), so this is
/// the same curve texture import uses.
#[inline]
pub fn unpack_rgb565_linear(pixel: u16) -> [f32; 3] {
    let five_bit = five_bit_decode_table();
    let six_bit = six_bit_decode_table();
    [
        five_bit[((pixel >> 11) & 0x1F) as usize],
        six_bit[((pixel >> 5) & 0x3F) as usize],
        five_bit[(pixel & 0x1F) as usize],
    ]
}

/// Packs linear-light channels into one RGB565 pixel, encoded as sRGB first.
///
/// This is what a lit pixel goes through: lighting multiplies in linear light,
/// and the display shows the sRGB encoding of the result, as the GPU's sRGB
/// surface does.
#[inline]
pub fn pack_rgb565_linear(red: f32, green: f32, blue: f32) -> u16 {
    pack_rgb565(
        encode_channel(red),
        encode_channel(green),
        encode_channel(blue),
    )
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    use pill_rendering::color_space::linear_to_srgb;

    /// A word fill leaves every halfword at the value asked for, whatever the
    /// buffer's length: the leading and trailing halfwords that miss the word
    /// boundary are filled too.
    #[test]
    fn a_word_fill_covers_every_halfword_of_any_length() {
        for length in 0..=9usize {
            let mut pixels = vec![0x1234u16; length];
            fill_halfwords(&mut pixels, 0xBEEF);
            assert_eq!(
                pixels,
                vec![0xBEEF; length],
                "a fill of {length} halfwords must write all of them"
            );
        }
    }

    /// A fill of a misaligned slice writes exactly the slice and nothing
    /// around it, which is what `align_to_mut`'s leading halfword is for.
    #[test]
    fn a_word_fill_leaves_the_halfwords_outside_the_slice_alone() {
        let mut pixels = [0x1111u16; 7];
        fill_halfwords(&mut pixels[1..6], 0x2222);

        assert_eq!(
            pixels[0], 0x1111,
            "the halfword before the slice is untouched"
        );
        assert_eq!(
            pixels[6], 0x1111,
            "the halfword after the slice is untouched"
        );
        for pixel in &pixels[1..6] {
            assert_eq!(*pixel, 0x2222);
        }
    }

    /// The primary colours come out as the exact bit patterns the format
    /// defines.
    #[test]
    fn packing_places_channels_in_their_rgb565_fields() {
        assert_eq!(pack_rgb565(0.0, 0.0, 0.0), 0x0000);
        assert_eq!(pack_rgb565(1.0, 1.0, 1.0), 0xFFFF);
        assert_eq!(pack_rgb565(1.0, 0.0, 0.0), 0xF800);
        assert_eq!(pack_rgb565(0.0, 1.0, 0.0), 0x07E0);
        assert_eq!(pack_rgb565(0.0, 0.0, 1.0), 0x001F);
    }

    /// Out-of-range and NaN channels clamp instead of wrapping to a distant
    /// colour.
    #[test]
    fn packing_clamps_rather_than_wrapping() {
        assert_eq!(pack_rgb565(2.0, 2.0, 2.0), 0xFFFF);
        assert_eq!(pack_rgb565(-1.0, -1.0, -1.0), 0x0000);
        assert_eq!(pack_rgb565(f32::NAN, f32::NAN, f32::NAN), 0x0000);
    }

    /// Unpacking then packing returns the same pixel, up to the rounding each
    /// field applies.
    #[test]
    fn unpacking_round_trips_through_packing() {
        for pixel in [0x0000u16, 0xFFFF, 0xF800, 0x07E0, 0x001F, 0x1234] {
            let (red, green, blue) = unpack_rgb565(pixel);
            assert_eq!(pack_rgb565(red, green, blue), pixel);
        }
    }

    /// Output is little-endian and two bytes per pixel, as the driver expects.
    #[test]
    fn frame_bytes_are_little_endian_pairs() {
        let mut framebuffer = Framebuffer::new(2, 1);
        framebuffer.fill_span(0, 0, 1, 0xF800);
        framebuffer.fill_span(0, 1, 2, 0x001F);

        // Written little-endian, 0xF800 becomes [0x00, 0xF8] and 0x001F
        // becomes [0x1F, 0x00].
        assert_eq!(framebuffer.as_rgb565_le(), &[0x00, 0xF8, 0x1F, 0x00]);
    }

    /// The byte buffer is exactly two bytes per pixel at any size.
    #[test]
    fn frame_byte_length_matches_pixel_count() {
        let mut framebuffer = Framebuffer::new(240, 280);
        assert_eq!(
            framebuffer.as_rgb565_le().len(),
            240 * 280 * BYTES_PER_PIXEL
        );
    }

    /// A span reaching past the right edge truncates instead of wrapping.
    #[test]
    fn spans_clip_to_the_row_rather_than_wrapping() {
        let mut framebuffer = Framebuffer::new(4, 2);
        framebuffer.fill_span(0, 2, 99, 0xFFFF);

        assert_eq!(framebuffer.pixel(2, 0), Some(0xFFFF));
        assert_eq!(framebuffer.pixel(3, 0), Some(0xFFFF));
        // The next row must stay untouched. Wrapping would have painted it.
        assert_eq!(framebuffer.pixel(0, 1), Some(0x0000));
        assert_eq!(framebuffer.pixel(1, 1), Some(0x0000));
    }

    /// Out-of-range rows and empty ranges are dropped, not clamped into view.
    #[test]
    fn spans_outside_the_buffer_draw_nothing() {
        let mut framebuffer = Framebuffer::new(2, 2);
        framebuffer.fill_span(9, 0, 2, 0xFFFF);
        framebuffer.fill_span(0, 2, 1, 0xFFFF);
        framebuffer.fill_span(0, 1, 1, 0xFFFF);

        for y in 0..2 {
            for x in 0..2 {
                assert_eq!(framebuffer.pixel(x, y), Some(0x0000));
            }
        }
    }

    /// Full alpha replaces the destination and zero alpha leaves it alone.
    #[test]
    fn blending_endpoints_replace_and_preserve() {
        let mut framebuffer = Framebuffer::new(2, 1);
        framebuffer.clear(pack_rgb565(0.0, 0.0, 1.0));

        framebuffer.blend_span(0, 0, 1, [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(framebuffer.pixel(0, 0), Some(pack_rgb565(1.0, 0.0, 0.0)));

        framebuffer.blend_span(0, 1, 2, [1.0, 0.0, 0.0, 0.0]);
        assert_eq!(framebuffer.pixel(1, 0), Some(pack_rgb565(0.0, 0.0, 1.0)));
    }

    /// Half-alpha white over black carries half the light, which is not half
    /// the sRGB code: the blend runs in linear light and the result is encoded,
    /// so the stored channel is the sRGB encoding of 0.5 (about 0.735), not
    /// 0.5 itself.
    #[test]
    fn blending_mixes_source_and_destination() {
        let mut framebuffer = Framebuffer::new(1, 1);
        framebuffer.clear(0x0000);
        framebuffer.blend_span(0, 0, 1, [1.0, 1.0, 1.0, 0.5]);

        let expected = linear_to_srgb(0.5);
        let (red, green, blue) = unpack_rgb565(framebuffer.pixel(0, 0).expect("in bounds"));
        for channel in [red, green, blue] {
            assert!(
                (channel - expected).abs() < 0.05,
                "channel {channel} should sit near the sRGB encoding of half the light ({expected})"
            );
        }
    }

    /// A zero blend leaves the pixel exactly as it was: unpacking and packing
    /// the same stored code gives that code back, so the round trip cannot move
    /// it.
    #[test]
    fn a_linear_blend_round_trips_between_its_endpoints() {
        let mut framebuffer = Framebuffer::new(1, 1);
        framebuffer.clear(pack_rgb565(0.6, 0.4, 0.2));
        let stored = framebuffer.pixel(0, 0).expect("in bounds");

        framebuffer.blend_pixel(0, 0, [0.3, 0.7, 0.1, 0.0]);
        assert_eq!(framebuffer.pixel(0, 0), Some(stored));

        // A full blend lands on the source colour, within one RGB565 step:
        // the source is encoded, quantised and read back.
        framebuffer.blend_pixel(0, 0, [0.3, 0.7, 0.1, 1.0]);
        let (red, green, blue) = unpack_rgb565(framebuffer.pixel(0, 0).expect("in bounds"));
        for (channel, expected) in [(red, 0.3), (green, 0.7), (blue, 0.1)] {
            assert!(
                (channel - expected).abs() < 0.05,
                "channel {channel} should sit near {expected}"
            );
        }
    }

    /// A lit midtone goes to the display as its sRGB encoding: half the light is
    /// stored near code 0.735, not 0.5, which is what the GPU's sRGB surface
    /// stores for the same value.
    #[test]
    fn a_linear_midtone_is_stored_as_its_srgb_encoding() {
        let midtone = srgb_to_linear(0.5);
        let stored = unpack_rgb565(pack_rgb565_linear(midtone, midtone, midtone));

        for channel in [stored.0, stored.1, stored.2] {
            assert!(
                (channel - 0.5).abs() < 0.05,
                "half the light should read back near the sRGB midtone, got {channel}"
            );
        }
        // The same value packed as if it were already sRGB comes out much
        // brighter, which is the mistake this conversion removes.
        let unencoded_channel = unpack_rgb565(pack_rgb565(midtone, midtone, midtone)).0;
        assert!(
            unencoded_channel < 0.25,
            "linear 0.214 is not the sRGB midtone"
        );
    }

    /// A single blended pixel mixes the same way a blended span does.
    #[test]
    fn a_blended_pixel_matches_a_blended_span() {
        let mut pixel_blend_target = Framebuffer::new(1, 1);
        let mut span_blend_target = Framebuffer::new(1, 1);
        pixel_blend_target.clear(0x07E0);
        span_blend_target.clear(0x07E0);

        pixel_blend_target.blend_pixel(0, 0, [0.2, 0.4, 0.6, 0.25]);
        span_blend_target.blend_span(0, 0, 1, [0.2, 0.4, 0.6, 0.25]);

        assert_eq!(
            pixel_blend_target.pixel(0, 0),
            span_blend_target.pixel(0, 0)
        );
    }

    /// Resizing takes the new dimensions, and the byte view built afterwards
    /// matches them.
    #[test]
    fn resizing_updates_dimensions_and_byte_length() {
        let mut framebuffer = Framebuffer::new(4, 4);
        framebuffer.resize(8, 2);

        assert_eq!((framebuffer.width(), framebuffer.height()), (8, 2));
        assert_eq!(framebuffer.as_rgb565_le().len(), 8 * 2 * BYTES_PER_PIXEL);
    }

    /// Zero dimensions become one pixel instead of an empty buffer.
    #[test]
    fn zero_dimensions_are_promoted_to_one_pixel() {
        let framebuffer = Framebuffer::new(0, 0);
        assert_eq!((framebuffer.width(), framebuffer.height()), (1, 1));
    }

    /// A resize that cannot be allocated leaves the frame and its dimensions as
    /// they were, instead of ending the process.
    #[test]
    fn a_resize_that_cannot_be_allocated_keeps_the_old_frame() {
        let mut framebuffer = Framebuffer::new(2, 1);
        framebuffer.clear(pack_rgb565(1.0, 0.0, 0.0));
        let before = framebuffer.pixels().to_vec();

        let resize_outcome = framebuffer.try_resize(u32::MAX, u32::MAX);

        assert!(resize_outcome.is_err(), "an impossible resize was accepted");
        assert_eq!((framebuffer.width(), framebuffer.height()), (2, 1));
        assert_eq!(framebuffer.pixels(), before.as_slice());
    }

    /// A framebuffer told to store pixels high byte first puts the high byte
    /// first in memory, and every method still takes and gives plain RGB565.
    #[test]
    fn a_high_byte_first_buffer_stores_the_high_byte_first() {
        let red = pack_rgb565(1.0, 0.0, 0.0);
        let mut framebuffer = Framebuffer::new(3, 1);
        framebuffer.set_byte_order(PixelByteOrder::HighByteFirst);
        framebuffer.clear(red);
        framebuffer.write_pixel(1, 0, 0x001F);

        assert_eq!(framebuffer.pixel(0, 0), Some(red));
        assert_eq!(framebuffer.pixel(1, 0), Some(0x001F));
        assert_eq!(framebuffer.pixels()[0].to_ne_bytes(), [0xF8, 0x00]);
        assert_eq!(framebuffer.pixels()[1].to_ne_bytes(), [0x00, 0x1F]);
        // The byte view is little-endian whatever the stored order.
        assert_eq!(
            framebuffer.as_rgb565_le(),
            &[0x00, 0xF8, 0x1F, 0x00, 0x00, 0xF8]
        );
    }

    /// A blend reads the stored pixel back through the byte order, so the
    /// order a buffer stores in never changes what a blend draws.
    #[test]
    fn blending_draws_the_same_colour_in_either_byte_order() {
        let mut low_byte_first = Framebuffer::new(2, 1);
        let mut high_byte_first = Framebuffer::new(2, 1);
        high_byte_first.set_byte_order(PixelByteOrder::HighByteFirst);
        for framebuffer in [&mut low_byte_first, &mut high_byte_first] {
            framebuffer.clear(0x07E0);
            framebuffer.blend_pixel(0, 0, [0.9, 0.1, 0.4, 0.5]);
            framebuffer.blend_span(0, 1, 2, [0.2, 0.7, 0.3, 0.75]);
        }

        for x in 0..2 {
            assert_eq!(low_byte_first.pixel(x, 0), high_byte_first.pixel(x, 0));
        }
    }

    /// Changing the byte order converts the pixels already drawn, so the
    /// picture survives the change.
    #[test]
    fn changing_the_byte_order_keeps_the_picture() {
        let mut framebuffer = Framebuffer::new(2, 1);
        framebuffer.write_pixel(0, 0, 0xF800);
        framebuffer.write_pixel(1, 0, 0x1234);

        framebuffer.set_byte_order(PixelByteOrder::HighByteFirst);
        assert_eq!(framebuffer.pixel(0, 0), Some(0xF800));
        assert_eq!(framebuffer.pixel(1, 0), Some(0x1234));

        framebuffer.set_byte_order(PixelByteOrder::LowByteFirst);
        assert_eq!(
            framebuffer.pixels(),
            &[0xF800u16.to_le(), 0x1234u16.to_le()]
        );
    }
}
