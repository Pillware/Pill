//! The lights a frame is drawn with, in the layout the lit shaders read.
//!
//! # Responsibilities
//!
//! - Define [`LightBlock`]: up to four directional lights, the summed ambient
//!   light and a count of how many lights are live, in the byte layout the HLSL
//!   `LightParams` in `res/shaders/common_shaders/include/common.hlsl`
//!   declares.
//!
//! # Design
//!
//! The frame carries the block, so a renderer's drawing code reads the lights
//! from it and never from a light component: `pill_rendering_core::frame` fills
//! the block once per frame from the world's components. The GPU renderer
//! writes these bytes into the uniform buffer its shaders read, and the
//! processor renderer reads the fields directly.
//!
//! The type lives in the contract rather than in the shader crate because
//! [`RenderFrame`](crate::RenderFrame) carries it, and the contract must not
//! depend on a renderer's crates.
//!
//! A scene is lit only by what it declares. The block has room for four
//! directional lights, and the shaders shade with that many. With no light
//! declared every count is zero, so a lit surface is black unless the scene's
//! sky adds its own light to the ambient term.

// Standard library
use core::mem::size_of;

// =============================================================================
// Constants
// =============================================================================

/// How many directional lights the block holds.
///
/// A scene with more lights keeps the first four, in entity order, and the rest
/// are ignored. The four lights fill the first 128 bytes of the block.
pub const DIRECTIONAL_LIGHT_CAPACITY: usize = 4;

// =============================================================================
// DirectionalLightBlock
// =============================================================================

/// One directional light, in the layout the shaders read it in.
///
/// The HLSL `DirectionalLightData` in `common.hlsl` declares the same four
/// fields in the same order: a 16-byte vector of direction and intensity, then
/// a second 16-byte vector of colour and the shadow flag.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DirectionalLightBlock {
    /// The unit vector from a surface toward the light.
    pub direction: [f32; 3],
    /// Brightness, multiplied into the colour.
    pub intensity: f32,
    /// Linear RGB colour the light emits.
    pub colour: [f32; 3],
    /// 1 when the light is meant to cast traced shadows, 0 when it is not.
    ///
    /// The traced shadow pass builds one visibility channel per directional
    /// light and traces a shadow ray only for a light whose value is set.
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

/// Every light one frame is drawn with, in the byte layout the shaders read.
///
/// The HLSL `LightParams` declares an array of [`DIRECTIONAL_LIGHT_CAPACITY`]
/// lights, then the ambient vector, then the counts: the same order as this
/// struct's fields. The block is 160 bytes: four 32-byte lights, a 16-byte
/// ambient vector and a 16-byte count vector.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LightBlock {
    /// The scene's directional lights. Only the first `counts[0]` hold a light;
    /// the rest are zero.
    pub directional: [DirectionalLightBlock; DIRECTIONAL_LIGHT_CAPACITY],
    /// The summed ambient light: xyz is the summed colour, w the summed
    /// intensity.
    pub ambient: [f32; 4],
    /// x is how many of `directional` hold a light; y, z and w are unused.
    pub counts: [u32; 4],
}

impl LightBlock {
    /// Returns a block with no light in it.
    ///
    /// A surface shaded only from it is black.
    pub fn new() -> Self {
        Self {
            directional: [DirectionalLightBlock::default(); DIRECTIONAL_LIGHT_CAPACITY],
            ambient: [0.0; 4],
            counts: [0; 4],
        }
    }

    /// Returns how many directional lights the block carries, never more than
    /// [`DIRECTIONAL_LIGHT_CAPACITY`].
    pub fn directional_count(&self) -> usize {
        (self.counts[0] as usize).min(DIRECTIONAL_LIGHT_CAPACITY)
    }

    /// Pushes one directional light into the next free slot.
    ///
    /// Returns `false` when the block already holds
    /// [`DIRECTIONAL_LIGHT_CAPACITY`] lights, so the frame builder can warn
    /// about the lights it had to drop.
    pub fn push_directional(&mut self, directional_light: DirectionalLightBlock) -> bool {
        let live_light_count = self.directional_count();
        if live_light_count >= DIRECTIONAL_LIGHT_CAPACITY {
            return false;
        }
        self.directional[live_light_count] = directional_light;
        self.counts[0] = (live_light_count + 1) as u32;
        true
    }

    /// Adds one ambient light to the summed ambient term.
    ///
    /// Its colour times its intensity is added to the summed colour, and its
    /// intensity is added to the summed intensity in `ambient[3]`.
    pub fn add_ambient(&mut self, colour: [f32; 3], intensity: f32) {
        for channel in 0..3 {
            self.ambient[channel] += colour[channel] * intensity;
        }
        self.ambient[3] += intensity;
    }

    /// Writes the block's bytes in the order the shaders read them.
    ///
    /// A renderer uploads these bytes straight into a uniform buffer, so it
    /// never restates the layout itself. Each light is written as its direction,
    /// intensity, colour and shadow flag, then the ambient vector, then the
    /// counts, which is the field order of the HLSL `LightParams`.
    ///
    /// The buffer is cleared first, so a caller can reuse one.
    pub fn write_bytes(&self, bytes: &mut Vec<u8>) {
        bytes.clear();
        bytes.reserve(size_of::<Self>());
        for directional_light in &self.directional {
            for direction_component in directional_light.direction {
                bytes.extend_from_slice(&direction_component.to_le_bytes());
            }
            bytes.extend_from_slice(&directional_light.intensity.to_le_bytes());
            for colour_channel in directional_light.colour {
                bytes.extend_from_slice(&colour_channel.to_le_bytes());
            }
            bytes.extend_from_slice(&directional_light.casts_shadows.to_le_bytes());
        }
        for ambient_component in self.ambient {
            bytes.extend_from_slice(&ambient_component.to_le_bytes());
        }
        for count_component in self.counts {
            bytes.extend_from_slice(&count_component.to_le_bytes());
        }
    }
}

impl Default for LightBlock {
    fn default() -> Self {
        Self::new()
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    /// Pins the size and offsets the HLSL and the GPU renderer's uniform buffer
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

    /// Checks that a fifth light is refused rather than written over the first.
    #[test]
    fn the_block_holds_four_lights_and_refuses_a_fifth() {
        let mut light_block = LightBlock::new();
        let directional_light = DirectionalLightBlock {
            direction: [0.0, 0.0, 1.0],
            intensity: 1.0,
            colour: [1.0; 3],
            casts_shadows: 1.0,
        };
        for expected_count in 1..=DIRECTIONAL_LIGHT_CAPACITY {
            assert!(light_block.push_directional(directional_light));
            assert_eq!(light_block.directional_count(), expected_count);
        }
        assert!(!light_block.push_directional(directional_light));
        assert_eq!(light_block.directional_count(), DIRECTIONAL_LIGHT_CAPACITY);
    }

    /// Checks the written bytes against the block layout: 160 bytes, the first
    /// light's direction, intensity and shadow flag at bytes 8, 12 and 28, the
    /// ambient vector at 128 and the count at 144. The bytes are little endian,
    /// which every target the engine ships to is.
    #[test]
    fn the_written_bytes_follow_the_block_layout() {
        let mut light_block = LightBlock::new();
        light_block.push_directional(DirectionalLightBlock {
            direction: [0.0, 0.0, 1.0],
            intensity: 2.0,
            colour: [1.0, 0.5, 0.25],
            casts_shadows: 1.0,
        });
        light_block.add_ambient([0.2, 0.4, 0.6], 1.0);
        let mut bytes = Vec::new();

        light_block.write_bytes(&mut bytes);

        assert_eq!(bytes.len(), 160);
        let float_at = |offset: usize| {
            f32::from_le_bytes(bytes[offset..offset + 4].try_into().expect("four bytes"))
        };
        assert_eq!(float_at(8), 1.0, "the first light's direction z");
        assert_eq!(float_at(12), 2.0, "the first light's intensity");
        assert_eq!(float_at(28), 1.0, "the first light's shadow flag");
        assert_eq!(float_at(128), 0.2, "the ambient red");
        assert_eq!(float_at(140), 1.0, "the ambient intensity");
        let live_light_count = u32::from_le_bytes(bytes[144..148].try_into().expect("four bytes"));
        assert_eq!(live_light_count, 1, "the live light count");
    }

    /// Checks that ambient lights add up: each adds its colour times its
    /// intensity to the summed colour and its intensity to the summed intensity.
    #[test]
    fn ambient_lights_add_up() {
        let mut light_block = LightBlock::new();
        light_block.add_ambient([0.5, 0.25, 0.0], 2.0);
        light_block.add_ambient([0.1, 0.0, 0.2], 1.0);
        assert_eq!(light_block.ambient, [1.1, 0.5, 0.2, 3.0]);
    }
}
