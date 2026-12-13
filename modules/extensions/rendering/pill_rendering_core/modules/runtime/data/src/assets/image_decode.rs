//! Turns an encoded image file into texels.
//!
//! # Responsibilities
//!
//! - Decode the three formats a texture asset may hold: PNG, JPEG and Radiance
//!   HDR. The file's first bytes decide which decoder runs.
//! - Return eight-bit RGBA for PNG and JPEG, and linear floats for Radiance.
//!   Linear floats keep values above 1.0, which an environment map needs.
//! - Provide [`decode_rgba8`], the 8-bit form a preview or an icon wants. It
//!   converts a linear source back to sRGB on the way.
//!
//! # Design
//!
//! Each format gets its own small decoder crate instead of one crate that
//! carries every codec. The data crate links into projects, hosts and headless
//! builds, so a texture load should pull in as little code as possible.
//! Radiance has no maintained decoder that fits, so its reader lives here. The
//! format is a short text header, a resolution line and rows of RGBE pixels,
//! some of them run-length encoded (one count followed by repeated values).

// Standard library
use std::io::Cursor;

// =============================================================================
// Constants
// =============================================================================

/// The eight bytes every PNG file starts with.
const PNG_MAGIC: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

/// The three bytes every JPEG file starts with.
const JPEG_MAGIC: [u8; 3] = [0xff, 0xd8, 0xff];

/// The marker a Radiance file's first header line carries.
const RADIANCE_MAGIC: &str = "#?";

/// The width from which Radiance scanlines may be run-length encoded.
const RADIANCE_RLE_MINIMUM_WIDTH: usize = 8;

/// The width past which Radiance writes scanlines as plain pixels again.
const RADIANCE_RLE_MAXIMUM_WIDTH: usize = 32_767;

// =============================================================================
// Types
// =============================================================================

/// One decoded image, in the layout its format carries.
#[derive(Debug, Clone, PartialEq)]
pub enum DecodedImage {
    /// Eight-bit RGBA texels, row by row, as a PNG or JPEG holds them.
    Rgba8 {
        /// The texels, four bytes each.
        pixels: Vec<u8>,
        /// Width in texels.
        width: u32,
        /// Height in texels.
        height: u32,
    },
    /// Linear RGBA floats, as a Radiance HDR file holds them.
    LinearRgbaF32 {
        /// The texels, four floats each.
        pixels: Vec<f32>,
        /// Width in texels.
        width: u32,
        /// Height in texels.
        height: u32,
    },
}

impl DecodedImage {
    /// Width in texels.
    pub fn width(&self) -> u32 {
        match self {
            Self::Rgba8 { width, .. } | Self::LinearRgbaF32 { width, .. } => *width,
        }
    }

    /// Height in texels.
    pub fn height(&self) -> u32 {
        match self {
            Self::Rgba8 { height, .. } | Self::LinearRgbaF32 { height, .. } => *height,
        }
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Decodes an encoded image, choosing the decoder by its first bytes.
///
/// # Errors
///
/// Returns a message that names the problem when the bytes are not a PNG, a JPEG
/// or a Radiance file, and a decoder's own message when the decoder refuses the
/// file.
pub fn decode_image(bytes: &[u8]) -> Result<DecodedImage, String> {
    if bytes.starts_with(&PNG_MAGIC) {
        return decode_png(bytes);
    }
    if bytes.starts_with(&JPEG_MAGIC) {
        return decode_jpeg(bytes);
    }
    if bytes.starts_with(RADIANCE_MAGIC.as_bytes()) {
        return decode_radiance(bytes);
    }
    Err("the file is not a PNG, JPEG or Radiance image".to_string())
}

/// Decodes an encoded image as eight-bit RGBA texels.
///
/// A linear source (Radiance) is converted to sRGB, so a preview or an icon
/// shows it the way a display would.
///
/// # Errors
///
/// As [`decode_image`].
pub fn decode_rgba8(bytes: &[u8]) -> Result<(Vec<u8>, u32, u32), String> {
    match decode_image(bytes)? {
        DecodedImage::Rgba8 {
            pixels,
            width,
            height,
        } => Ok((pixels, width, height)),
        DecodedImage::LinearRgbaF32 {
            pixels,
            width,
            height,
        } => Ok((linear_to_rgba8(&pixels), width, height)),
    }
}

/// Decodes a PNG into eight-bit RGBA texels.
fn decode_png(bytes: &[u8]) -> Result<DecodedImage, String> {
    // Step 1: Read the header with every input normalised to eight-bit colour,
    // so a palette or a 16-bit image arrives in one of four layouts.
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder
        .read_info()
        .map_err(|error| format!("the PNG header could not be read: {error}"))?;
    let pixel_buffer_size = reader
        .output_buffer_size()
        .ok_or_else(|| "the PNG declares no frame".to_string())?;
    // Step 2: Decode the pixels.
    let mut pixel_buffer = vec![0; pixel_buffer_size];
    let frame = reader
        .next_frame(&mut pixel_buffer)
        .map_err(|error| format!("the PNG pixels could not be decoded: {error}"))?;
    pixel_buffer.truncate(frame.buffer_size());
    // Step 3: Widen whatever came out to RGBA.
    let pixels = to_rgba8(&pixel_buffer, frame.color_type)?;
    Ok(DecodedImage::Rgba8 {
        pixels,
        width: frame.width,
        height: frame.height,
    })
}

/// Writes a PNG's decoder output as RGBA texels.
fn to_rgba8(bytes: &[u8], color_type: png::ColorType) -> Result<Vec<u8>, String> {
    let pixels: Vec<u8> = match color_type {
        png::ColorType::Rgba => bytes.to_vec(),
        png::ColorType::Rgb => bytes
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|pixel| [pixel[0], pixel[1], pixel[2], 255])
            .collect(),
        png::ColorType::Grayscale => bytes
            .iter()
            .flat_map(|value| [*value, *value, *value, 255])
            .collect(),
        png::ColorType::GrayscaleAlpha => bytes
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|pixel| [pixel[0], pixel[0], pixel[0], pixel[1]])
            .collect(),
        png::ColorType::Indexed => {
            return Err("the PNG palette was not expanded".to_string());
        }
    };
    Ok(pixels)
}

/// Decodes a JPEG into eight-bit RGBA texels.
fn decode_jpeg(bytes: &[u8]) -> Result<DecodedImage, String> {
    // Step 1: Ask for RGBA whatever the file's component count is, so a
    // greyscale or CMYK file needs no separate conversion.
    let decoder_options = zune_jpeg::zune_core::options::DecoderOptions::default()
        .jpeg_set_out_colorspace(zune_jpeg::zune_core::colorspace::ColorSpace::RGBA);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(Cursor::new(bytes), decoder_options);
    // Step 2: Decode the pixels and read the size the decoder found.
    let pixels = decoder
        .decode()
        .map_err(|error| format!("the JPEG pixels could not be decoded: {error}"))?;
    let image_dimensions = decoder
        .info()
        .ok_or_else(|| "the JPEG declares no frame".to_string())?;
    Ok(DecodedImage::Rgba8 {
        pixels,
        width: u32::from(image_dimensions.width),
        height: u32::from(image_dimensions.height),
    })
}

/// Decodes a Radiance HDR file into linear RGBA floats.
fn decode_radiance(bytes: &[u8]) -> Result<DecodedImage, String> {
    // Step 1: Find the empty line that ends the header. The pixels after it are
    // binary, so this reads the bytes one at a time and never treats the file as
    // text.
    let mut byte_offset = 0;
    loop {
        let line_end_offset = bytes[byte_offset..]
            .iter()
            .position(|byte| *byte == b'\n')
            .map(|offset| byte_offset + offset)
            .ok_or_else(|| "the Radiance header has no end".to_string())?;
        let raw_line = &bytes[byte_offset..line_end_offset];
        let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
        byte_offset = line_end_offset + 1;
        if line.is_empty() {
            break;
        }
    }
    // Step 2: Read the resolution line.
    let resolution_end_offset = bytes[byte_offset..]
        .iter()
        .position(|byte| *byte == b'\n')
        .map(|offset| byte_offset + offset)
        .ok_or_else(|| "the Radiance resolution line is missing".to_string())?;
    let resolution_line = std::str::from_utf8(&bytes[byte_offset..resolution_end_offset])
        .map_err(|_| "the Radiance resolution line is not text".to_string())?;
    let (width, height) = parse_radiance_resolution(resolution_line)?;
    byte_offset = resolution_end_offset + 1;
    // Step 3: Read the pixels, one scanline at a time.
    let mut rgbe_pixels = vec![[0u8; 4]; width * height];
    for row in 0..height {
        byte_offset = read_radiance_scanline(
            bytes,
            byte_offset,
            width,
            &mut rgbe_pixels[row * width..(row + 1) * width],
        )?;
    }
    // Step 4: Convert the RGBE mantissas to linear floats.
    let mut pixels = Vec::with_capacity(width * height * 4);
    for pixel in rgbe_pixels {
        let exponent_scale = radiance_exponent_scale(pixel[3]);
        pixels.push(f32::from(pixel[0]) * exponent_scale);
        pixels.push(f32::from(pixel[1]) * exponent_scale);
        pixels.push(f32::from(pixel[2]) * exponent_scale);
        pixels.push(1.0);
    }
    Ok(DecodedImage::LinearRgbaF32 {
        pixels,
        width: width as u32,
        height: height as u32,
    })
}

/// Reads the `-Y height +X width` line.
fn parse_radiance_resolution(line: &str) -> Result<(usize, usize), String> {
    let tokens: Vec<&str> = line.split_whitespace().collect();
    let [first_axis, height_text, second_axis, width_text] = tokens[..] else {
        return Err(format!("the Radiance resolution line is malformed: {line}"));
    };
    if first_axis != "-Y" || second_axis != "+X" {
        return Err(format!(
            "the Radiance image is not stored top-down and left-to-right: {line}"
        ));
    }
    let height: usize = height_text
        .parse()
        .map_err(|_| format!("the Radiance height is not a number: {height_text}"))?;
    let width: usize = width_text
        .parse()
        .map_err(|_| format!("the Radiance width is not a number: {width_text}"))?;
    Ok((width, height))
}

/// Reads one scanline of Radiance pixels into `scanline_pixels`, returning the
/// byte offset after it.
fn read_radiance_scanline(
    bytes: &[u8],
    start_byte_offset: usize,
    width: usize,
    scanline_pixels: &mut [[u8; 4]],
) -> Result<usize, String> {
    let mut byte_offset = start_byte_offset;
    // Step 1: A scanline of a wide image may be run-length encoded. Its first
    // four bytes say so: a `2`, a `2`, and the width.
    let in_rle_width_range =
        (RADIANCE_RLE_MINIMUM_WIDTH..=RADIANCE_RLE_MAXIMUM_WIDTH).contains(&width);
    if in_rle_width_range && bytes.len() >= byte_offset + 4 {
        let scanline_header = &bytes[byte_offset..byte_offset + 4];
        if scanline_header[0] == 2 && scanline_header[1] == 2 && scanline_header[2] & 0x80 == 0 {
            let declared_width =
                (usize::from(scanline_header[2]) << 8) | usize::from(scanline_header[3]);
            if declared_width == width {
                byte_offset += 4;
                return read_radiance_rle_scanline(bytes, byte_offset, width, scanline_pixels);
            }
        }
    }
    // Step 2: Otherwise the scanline is plain RGBE pixels.
    for texel in scanline_pixels.iter_mut() {
        let pixel_bytes = bytes
            .get(byte_offset..byte_offset + 4)
            .ok_or_else(|| "the Radiance pixels ended early".to_string())?;
        *texel = [
            pixel_bytes[0],
            pixel_bytes[1],
            pixel_bytes[2],
            pixel_bytes[3],
        ];
        byte_offset += 4;
    }
    Ok(byte_offset)
}

/// Reads one run-length encoded Radiance scanline. Each of its four channel
/// planes is a list of runs.
fn read_radiance_rle_scanline(
    bytes: &[u8],
    start_byte_offset: usize,
    width: usize,
    scanline_pixels: &mut [[u8; 4]],
) -> Result<usize, String> {
    let mut byte_offset = start_byte_offset;
    for channel in 0..4 {
        let mut column = 0;
        while column < width {
            let count_byte = *bytes
                .get(byte_offset)
                .ok_or_else(|| "a Radiance run ended early".to_string())?;
            byte_offset += 1;
            if count_byte > 128 {
                // A run: the next byte repeats as many times as the run length.
                let run_length = usize::from(count_byte - 128);
                let run_channel_byte = *bytes
                    .get(byte_offset)
                    .ok_or_else(|| "a Radiance run ended early".to_string())?;
                byte_offset += 1;
                for texel in scanline_pixels.iter_mut().skip(column).take(run_length) {
                    texel[channel] = run_channel_byte;
                }
                column += run_length;
            } else {
                // Literal bytes: the count byte says how many follow.
                let literal_count = usize::from(count_byte);
                for texel in scanline_pixels.iter_mut().skip(column).take(literal_count) {
                    texel[channel] = *bytes
                        .get(byte_offset)
                        .ok_or_else(|| "a Radiance run ended early".to_string())?;
                    byte_offset += 1;
                }
                column += literal_count;
            }
        }
    }
    Ok(byte_offset)
}

/// The multiplier a Radiance exponent byte means.
fn radiance_exponent_scale(exponent_byte: u8) -> f32 {
    if exponent_byte == 0 {
        return 0.0;
    }
    let scaled_exponent = i32::from(exponent_byte) - 128 - 8;
    (2.0f32).powi(scaled_exponent)
}

/// Writes linear RGBA floats as eight-bit RGBA, converting colour to sRGB.
fn linear_to_rgba8(pixels: &[f32]) -> Vec<u8> {
    pixels
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|texel| {
            let alpha = texel[3].clamp(0.0, 1.0);
            [
                (crate::color_space::linear_to_srgb(texel[0]) * 255.0).round() as u8,
                (crate::color_space::linear_to_srgb(texel[1]) * 255.0).round() as u8,
                (crate::color_space::linear_to_srgb(texel[2]) * 255.0).round() as u8,
                (alpha * 255.0).round() as u8,
            ]
        })
        .collect()
}

/// Encodes RGB floats as a Radiance HDR file with plain scanlines.
///
/// The tests use this encoder. A Radiance file has to be written before it can
/// be read, and this crate is the one that reads them.
#[cfg(test)]
pub(crate) fn encode_radiance(pixels: &[[f32; 3]], width: usize, height: usize) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n");
    bytes.extend_from_slice(format!("-Y {height} +X {width}\n").as_bytes());
    for pixel in pixels {
        bytes.extend_from_slice(&float_to_rgbe(*pixel));
    }
    bytes
}

/// One RGB triple as the four RGBE bytes a Radiance file stores.
#[cfg(test)]
fn float_to_rgbe(pixel: [f32; 3]) -> [u8; 4] {
    let largest_channel = pixel[0].max(pixel[1]).max(pixel[2]);
    if largest_channel < 1.0e-32 {
        return [0, 0, 0, 0];
    }
    let exponent = largest_channel.log2().floor() as i32 + 1;
    let mantissa_scale = f32::exp2(-(exponent as f32)) * 256.0;
    [
        (pixel[0] * mantissa_scale).clamp(0.0, 255.0) as u8,
        (pixel[1] * mantissa_scale).clamp(0.0, 255.0) as u8,
        (pixel[2] * mantissa_scale).clamp(0.0, 255.0) as u8,
        (exponent + 128).clamp(0, 255) as u8,
    ]
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// Encodes a one-pixel PNG in the test, so no fixture file is needed.
    fn one_pixel_png(pixel: [u8; 4]) -> Vec<u8> {
        let mut bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut bytes, 1, 1);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().expect("the PNG header writes");
            writer
                .write_image_data(&pixel)
                .expect("the PNG pixel writes");
        }
        bytes
    }

    /// A PNG decodes to the RGBA texels it stored.
    #[test]
    fn a_png_decodes_to_rgba() {
        let decoded = decode_image(&one_pixel_png([10, 20, 30, 255])).expect("the PNG decodes");
        assert_eq!(
            decoded,
            DecodedImage::Rgba8 {
                pixels: vec![10, 20, 30, 255],
                width: 1,
                height: 1,
            }
        );
    }

    /// A Radiance file keeps a value above 1.0 in the linear floats.
    #[test]
    fn a_radiance_file_keeps_its_range() {
        let bytes = encode_radiance(&[[8.0, 0.5, 0.25], [1.0, 2.0, 4.0]], 2, 1);
        let decoded = decode_image(&bytes).expect("the Radiance file decodes");
        let DecodedImage::LinearRgbaF32 {
            pixels,
            width,
            height,
        } = decoded
        else {
            panic!("a Radiance file must decode to floats");
        };
        assert_eq!((width, height), (2, 1));
        assert!((pixels[0] - 8.0).abs() < 0.1, "red {}", pixels[0]);
        assert!((pixels[6] - 4.0).abs() < 0.1, "blue {}", pixels[6]);
    }

    /// The eight-bit form of a Radiance file encodes its values back to sRGB.
    #[test]
    fn a_radiance_preview_is_encoded_to_srgb() {
        let bytes = encode_radiance(&[[1.0, 0.0, 0.0]], 1, 1);
        let (pixels, width, height) = decode_rgba8(&bytes).expect("the Radiance file decodes");
        assert_eq!((width, height), (1, 1));
        assert_eq!(pixels[0], 255, "linear 1.0 is sRGB 255");
        assert_eq!(pixels[1], 0);
    }

    /// A file that is none of the three formats is refused by name.
    #[test]
    fn an_unknown_format_is_refused() {
        let error = decode_image(b"not an image at all").expect_err("the bytes must be refused");
        assert!(error.contains("not a PNG, JPEG or Radiance"), "{error}");
    }

    /// A run-length encoded scanline reads back the same pixels as the plain
    /// form of the same image.
    #[test]
    fn a_run_length_encoded_scanline_matches_the_plain_one() {
        const WIDTH: usize = 8;
        let pixels = [[0.5f32, 0.25, 0.125]; WIDTH];
        let plain = encode_radiance(&pixels, WIDTH, 1);
        // The encoder in this file always writes plain scanlines, so the
        // run-length form is built here from the same RGBE bytes.
        let mut rle = Vec::new();
        rle.extend_from_slice(b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n");
        rle.extend_from_slice(format!("-Y 1 +X {WIDTH}\n").as_bytes());
        rle.extend_from_slice(&[2, 2, 0, WIDTH as u8]);
        let rgbe_texel = float_to_rgbe(pixels[0]);
        for channel_byte in rgbe_texel {
            // One literal byte, then a run of the remaining seven.
            rle.push(1);
            rle.push(channel_byte);
            rle.push(128 + (WIDTH as u8 - 1));
            rle.push(channel_byte);
        }
        let plain_decoded = decode_image(&plain).expect("the plain file decodes");
        let rle_decoded = decode_image(&rle).expect("the run-length file decodes");
        assert_eq!(plain_decoded, rle_decoded);
    }
}
