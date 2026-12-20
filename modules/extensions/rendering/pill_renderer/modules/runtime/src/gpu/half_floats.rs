//! # Responsibilities
//! - Packs and reads 16-bit floats, as the traced buffers hold them.

/// Encodes one 32-bit float as a 16-bit one, rounded to nearest.
#[cfg(test)]
pub(crate) fn f32_to_f16_bits(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exponent = ((bits >> 23) & 0xFF) as i32;
    let mantissa = bits & 0x007F_FFFF;
    if exponent == 0xFF {
        return sign | 0x7C00 | if mantissa != 0 { 0x0200 } else { 0 };
    }
    let half_exponent = exponent - 127 + 15;
    if half_exponent >= 0x1F {
        return sign | 0x7C00;
    }
    if half_exponent <= 0 {
        if half_exponent < -10 {
            return sign;
        }
        let mantissa_with_hidden = mantissa | 0x0080_0000;
        let shift = 14 - half_exponent;
        let rounded = (mantissa_with_hidden + (1 << (shift - 1))) >> shift;
        return sign | rounded as u16;
    }
    let mut exponent_bits = half_exponent as u16;
    let mut mantissa_bits = (mantissa + 0x0000_1000) >> 13;
    if mantissa_bits >= 0x0400 {
        mantissa_bits = 0;
        exponent_bits += 1;
    }
    if exponent_bits >= 0x1F {
        return sign | 0x7C00;
    }
    sign | (exponent_bits << 10) | mantissa_bits as u16
}

/// Decodes one 16-bit half-precision value to a 32-bit float.
pub(crate) fn f16_bits_to_f32(bits: u16) -> f32 {
    let sign = (bits as u32 & 0x8000) << 16;
    let exponent = (bits >> 10) & 0x1F;
    let mantissa = (bits & 0x03FF) as u32;
    if exponent == 0 {
        if mantissa == 0 {
            return f32::from_bits(sign);
        }
        let value = mantissa as f32 * 2.0_f32.powi(-24);
        return if sign != 0 { -value } else { value };
    }
    if exponent == 0x1F {
        return f32::from_bits(sign | 0x7F80_0000 | (mantissa << 13));
    }
    f32::from_bits(sign | (((exponent as u32) + 127 - 15) << 23) | (mantissa << 13))
}
