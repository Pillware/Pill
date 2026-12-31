//! KTX2 (Basis Universal UASTC or ETC1S) → RGBA8, through the pure-Rust
//! `basisu` transcoder.
//!
//! Transcode only: the base level is unpacked to RGBA8 and nothing is
//! encoded, so the result uploads on every backend, WebGPU included, with no
//! compressed-texture feature. Mips are left to the caller.
//!
//! # Responsibilities
//!
//! - Recognise a KTX2 file by its identifier and read its size.
//! - Transcode its base level to RGBA8.

//! # Responsibilities: detect KTX2 bytes, read their size, transcode them to RGBA8.

/// The first bytes of every KTX2 file.
pub const KTX2_MAGIC: [u8; 12] = [
    0xAB, b'K', b'T', b'X', b' ', b'2', b'0', 0xBB, b'\r', b'\n', 0x1A, b'\n',
];

/// True when `bytes` start with the KTX2 identifier.
pub fn is_ktx2(bytes: &[u8]) -> bool {
    bytes.starts_with(&KTX2_MAGIC)
}

/// The `pixelWidth` and `pixelHeight` a KTX2 header declares.
pub fn ktx2_size(bytes: &[u8]) -> Result<(u32, u32), String> {
    let field = |offset: usize| {
        bytes
            .get(offset..offset + 4)
            .map(|field| u32::from_le_bytes([field[0], field[1], field[2], field[3]]))
            .ok_or_else(|| format!("KTX2: the header ends before byte {}", offset + 4))
    };
    Ok((field(20)?, field(24)?))
}

/// The base level of a KTX2 file as RGBA8: `(texels, width, height)`.
pub fn ktx2_to_rgba8(bytes: &[u8]) -> Result<(Vec<u8>, u32, u32), String> {
    let transcoder = basisu::Transcoder::new(bytes).map_err(|error| format!("KTX2: {error:?}"))?;
    let (width, height) = transcoder.base_dimensions();
    let rgba = transcoder
        .transcode(0, basisu::TargetFormat::Rgba32, basisu::DecodeFlags::NONE)
        .map_err(|error| format!("KTX2 level 0 → RGBA8: {error:?}"))?;
    let expected = width as usize * height as usize * 4;
    if rgba.len() != expected {
        return Err(format!(
            "KTX2 {width}x{height}: transcoded {} bytes, expected {expected}",
            rgba.len()
        ));
    }
    Ok((rgba, width, height))
}
