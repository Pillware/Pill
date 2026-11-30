//! The lights a frame is drawn with, in the layout every lit shader reads.
//!
//! # Responsibilities
//!
//! - Define [`LightBlock`]: the first four directional lights of the scene and
//!   the summed ambient light, in the byte layout the HLSL `LightParams` in
//!   `res/shaders/common_shaders/include/common.hlsl` declares.
//!
//! # Design
//!
//! The frame carries the block, so a renderer never reads a light component
//! itself: `pill_rendering_core::frame` fills it once per frame from the
//! world's components, and the GPU writes these bytes into the uniform buffer
//! its shaders read while the processor renderer reads the fields directly.
//!
//! The type lives in the contract rather than in the shader crate because
//! [`RenderFrame`](crate::RenderFrame) carries it, and the contract must not
//! depend on a renderer's crates. The shader crate re-exports it beside the
//! other uniform blocks.
//!
//! A scene is lit only by what it declares: the block has room for four
//! directional lights and the shaders shade from the count it names. With no
//! light declared every count is zero, and a lit surface comes out black.

// Standard library
use core::mem::size_of;

// =============================================================================
// Constants
// =============================================================================

/// How many directional lights the block holds.
///
/// A scene with more keeps its first four, in entity order, and the rest are
/// ignored. Four 16-byte vector slots stay inside the 128-byte range a uniform
/// block commonly allows on a device.
pub const DIRECTIONAL_LIGHT_CAPACITY: usize = 4;

// =============================================================================
// DirectionalLightBlock
// =============================================================================

/// One directional light, in its GPU layout.
///
/// The HLSL `DirectionalLightData` in `common.hlsl` declares the same four
/// fields in the same order: a 16-byte vector of direction and intensity, then
/// one of colour and the shadow flag.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DirectionalLightBlock {
    /// The unit vector from a surface toward the light.
    pub direction: [f32; 3],
    /// Brightness, multiplied into the colour.
    pub intensity: f32,
    /// Linear RGB colour the light emits.
    pub colour: [f32; 3],
    /// 1 when the traced shadow pass honours this light, 0 when it does not.
    pub casts_shadows: f32,
}

impl Default for DirectionalLightBlock {
    fn default() -> Self {
        Self {
            direction: [0.0; 3],
            intensity: 0.0,
            colour: [0.0; 3],
            casts_shadows: 0.0,
        }
    }
}

// =============================================================================
// LightBlock
// =============================================================================

/// The lights a frame is drawn with, in the byte layout the shaders read.
///
/// The HLSL `LightParams` declares one array of
/// [`DIRECTIONAL_LIGHT_CAPACITY`] lights, then the ambient pair and the count,
/// which is exactly this struct's field order. The block is 160 bytes: four
/// 32-byte lights, one 16-byte ambient vector, one 16-byte count vector.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LightBlock {
    /// The scene's directional lights; only the first `counts[0]` are live.
    pub directional: [DirectionalLightBlock; DIRECTIONAL_LIGHT_CAPACITY],
    /// The summed ambient light: xyz is the colour, w the intensity.
    pub ambient: [f32; 4],
    /// x is how many of `directional` are live; y, z and w are unused.
    pub counts: [u32; 4],
}

impl Default for LightBlock {
    fn default() -> Self {
        Self::new()
    }
}

impl LightBlock {
    /// The block with no light declared: every surface it shades is black.
    pub fn new() -> Self {
        Self {
            directional: [DirectionalLightBlock::default(); DIRECTIONAL_LIGHT_CAPACITY],
            ambient: [0.0; 4],
            counts: [0; 4],
        }
    }

    /// How many directional lights the block carries.
    pub fn directional_count(&self) -> usize {
        (self.counts[0] as usize).min(DIRECTIONAL_LIGHT_CAPACITY)
    }

    /// Pushes one directional light into the next free slot.
    ///
    /// Returns `false` when the block is full, which is how the frame builder
    /// knows a light was left out and can say so.
    pub fn push_directional(&mut self, light: DirectionalLightBlock) -> bool {
        let count = self.directional_count();
        if count >= DIRECTIONAL_LIGHT_CAPACITY {
            return false;
        }
        self.directional[count] = light;
        self.counts[0] = (count + 1) as u32;
        true
    }

    /// Adds one ambient light's colour and intensity to the block.
    pub fn add_ambient(&mut self, colour: [f32; 3], intensity: f32) {
        for channel in 0..3 {
            self.ambient[channel] += colour[channel] * intensity;
        }
        self.ambient[3] += intensity;
    }

    /// Appends the block's bytes in the order the shaders read them.
    ///
    /// A renderer uploads these into a uniform buffer. The write follows the
    /// field order of the HLSL `LightParams`: four lights of a direction and
    /// intensity then a colour and shadow flag, then the ambient vector, then
    /// the counts. A renderer therefore never restates the layout. The buffer
    /// is cleared first, so a caller can reuse one.
    pub fn write_bytes(&self, bytes: &mut Vec<u8>) {
        bytes.clear();
        bytes.reserve(size_of::<Self>());
        for light in &self.directional {
            for value in light.direction {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
            bytes.extend_from_slice(&light.intensity.to_le_bytes());
            for value in light.colour {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
            bytes.extend_from_slice(&light.casts_shadows.to_le_bytes());
        }
        for value in self.ambient {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        for value in self.counts {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    /// The block's size and offsets are the ones the HLSL and the wgpu buffer
    /// assume: four 32-byte lights, then the ambient vector, then the counts.
    #[test]
    fn the_light_block_keeps_its_layout() {
        assert_eq!(size_of::<LightBlock>(), 160);
        assert_eq!(offset_of!(LightBlock, directional), 0);
        assert_eq!(offset_of!(LightBlock, ambient), 128);
        assert_eq!(offset_of!(LightBlock, counts), 144);
        assert_eq!(size_of::<DirectionalLightBlock>(), 32);
        assert_eq!(offset_of!(DirectionalLightBlock, intensity), 12);
        assert_eq!(offset_of!(DirectionalLightBlock, colour), 16);
        assert_eq!(offset_of!(DirectionalLightBlock, casts_shadows), 28);
    }

    /// Five lights do not fit, and the fifth is refused rather than written
    /// over the first.
    #[test]
    fn the_block_holds_four_lights_and_refuses_a_fifth() {
        let mut block = LightBlock::new();
        let light = DirectionalLightBlock {
            direction: [0.0, 0.0, 1.0],
            intensity: 1.0,
            colour: [1.0; 3],
            casts_shadows: 1.0,
        };
        for expected in 1..=DIRECTIONAL_LIGHT_CAPACITY {
            assert!(block.push_directional(light));
            assert_eq!(block.directional_count(), expected);
        }
        assert!(!block.push_directional(light));
        assert_eq!(block.directional_count(), DIRECTIONAL_LIGHT_CAPACITY);
    }

    /// The written bytes are the block's layout: 160 bytes, the second light
    /// at byte 32, the ambient vector at 128 and the count at 144, little
    /// endian as every target the engine ships to is.
    #[test]
    fn the_written_bytes_follow_the_block_layout() {
        let mut block = LightBlock::new();
        block.push_directional(DirectionalLightBlock {
            direction: [0.0, 0.0, 1.0],
            intensity: 2.0,
            colour: [1.0, 0.5, 0.25],
            casts_shadows: 1.0,
        });
        block.add_ambient([0.2, 0.4, 0.6], 1.0);
        let mut bytes = Vec::new();

        block.write_bytes(&mut bytes);

        assert_eq!(bytes.len(), 160);
        let float_at = |offset: usize| {
            f32::from_le_bytes(bytes[offset..offset + 4].try_into().expect("four bytes"))
        };
        assert_eq!(float_at(8), 1.0, "the first light's direction z");
        assert_eq!(float_at(12), 2.0, "the first light's intensity");
        assert_eq!(float_at(28), 1.0, "the first light's shadow flag");
        assert_eq!(float_at(128), 0.2, "the ambient red");
        assert_eq!(float_at(140), 1.0, "the ambient intensity");
        let count = u32::from_le_bytes(bytes[144..148].try_into().expect("four bytes"));
        assert_eq!(count, 1, "the live light count");
    }

    /// Ambient lights add their values, colour times intensity each.
    #[test]
    fn ambient_lights_add_up() {
        let mut block = LightBlock::new();
        block.add_ambient([0.5, 0.25, 0.0], 2.0);
        block.add_ambient([0.1, 0.0, 0.2], 1.0);
        assert_eq!(block.ambient, [1.1, 0.5, 0.2, 3.0]);
    }
}
