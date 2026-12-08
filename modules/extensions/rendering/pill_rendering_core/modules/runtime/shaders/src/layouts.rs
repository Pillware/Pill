//! The uniform-block layouts the shaders read, mirrored from the HLSL headers
//! that declare them.
//!
//! # Responsibilities
//!
//! - Hold the engine block ([`EngineBlock`]): the fog pair the shaders'
//!   `EngineParams` reads, and the frame size and time the engine adds after
//!   it.
//! - Hold the group 1 blocks the PBR shader reads for its traced shadows and
//!   reflections ([`ShadowBlock`], [`ReflectionBlock`]) and their off values.
//! - Pin each block's size and field offsets to the values its HLSL declaration
//!   implies, so the two cannot drift apart.
//!
//! # Design
//!
//! The layouts live here, next to the HLSL headers that declare them, so a
//! declaration and the struct that mirrors it are edited in one place. The GPU
//! renderer copies these bytes into a uniform buffer, and a struct that changed
//! here while its header stayed the same would make every shader read the wrong
//! bytes. That is why the tests pin sizes and offsets, not only the values.
//!
//! The blocks are plain `#[repr(C)]` values with a byte-for-byte layout, so a
//! renderer can copy one into a buffer without knowing anything else. They hold
//! no GPU handle and no shader text: only wgpu's buffer and bind group belong to
//! a renderer.
//!
//! The camera's values are not here: the `pill_rendering_core` crate defines
//! `CameraParameters` for the renderers, so this crate reuses that one instead
//! of defining a second copy.

// =============================================================================
// EngineBlock
// =============================================================================

/// The engine-wide uniform block a pass may read, in its GPU layout.
///
/// The first 16 bytes must match the HLSL `EngineParams` in
/// `res/shaders/common_shaders/include/common.hlsl`, which declares the fog pair
/// and nothing after it. The rest is the engine's own addition, and no shipped
/// shader declares it: `frame_size` at offset 16 holds the pixel size in xy and
/// one over each dimension in zw, and `time` at offset 32 holds seconds in x,
/// this frame's duration in y and the frame's sequence number in z. The struct
/// is 48 bytes in total.
#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct EngineBlock {
    /// Colour the lit shaders blend toward with distance.
    pub fog_color: [f32; 3],
    /// Fog thickness: how quickly the colour builds up with distance.
    pub fog_density: f32,
    /// The surface size in pixels, followed by the reciprocal of each
    /// dimension.
    pub frame_size: [f32; 4],
    /// x = seconds since the frame loop started, y = this frame's duration,
    /// z = the frame's sequence number. w is unused.
    pub time: [f32; 4],
}

impl Default for EngineBlock {
    fn default() -> Self {
        Self::new()
    }
}

impl EngineBlock {
    /// The block at its zero values.
    ///
    /// A uniform buffer is created from these, so every shader reads zeros
    /// until the first frame's [`with_frame`](Self::with_frame) call replaces
    /// them.
    pub fn new() -> Self {
        Self {
            fog_color: [0.0; 3],
            fog_density: 0.0,
            frame_size: [0.0; 4],
            time: [0.0; 4],
        }
    }

    /// One frame's values, with the surface size in pixels converted to the
    /// form the layout declares.
    ///
    /// Each dimension is clamped to at least one pixel before the division, so
    /// a minimized or not-yet-sized surface cannot put an infinity into the
    /// buffer.
    pub fn with_frame(
        fog_density: f32,
        fog_color: [f32; 3],
        frame_size: [u32; 2],
        time: [f32; 4],
    ) -> Self {
        Self {
            fog_color,
            fog_density,
            frame_size: [
                frame_size[0] as f32,
                frame_size[1] as f32,
                1.0 / frame_size[0].max(1) as f32,
                1.0 / frame_size[1].max(1) as f32,
            ],
            time,
        }
    }

    /// Writes one frame's values into this block.
    pub fn update(
        &mut self,
        fog_density: f32,
        fog_color: [f32; 3],
        frame_size: [u32; 2],
        time: [f32; 4],
    ) {
        *self = Self::with_frame(fog_density, fog_color, frame_size, time);
    }
}

// =============================================================================
// ShadowBlock
// =============================================================================

/// The shadow values the lit shaders read, laid out as
/// `pbr_surface.hlsl`'s `ShadowParams` declares them: four 32-bit words, which
/// is also the smallest size a uniform buffer takes.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct ShadowBlock {
    /// Whether the ray tracing pass ran for this surface.
    pub enabled: u32,
    /// How many pixels wide the mask is.
    pub mask_width: u32,
    /// How many pixels tall the mask is.
    pub mask_height: u32,
    /// Unused, so the structure fills a whole uniform slot.
    pub reserved: u32,
}

impl ShadowBlock {
    /// The values of a surface whose shadows are not traced: a disabled block
    /// over a one-value mask, which the shader reads as fully lit.
    pub fn off() -> Self {
        Self {
            enabled: 0,
            mask_width: 1,
            mask_height: 1,
            reserved: 0,
        }
    }

    /// The values of a surface whose shadows were traced into a mask.
    pub fn traced(mask_width: u32, mask_height: u32) -> Self {
        Self {
            enabled: 1,
            mask_width,
            mask_height,
            reserved: 0,
        }
    }
}

// =============================================================================
// ReflectionBlock
// =============================================================================

/// The reflection values the lit shaders read, laid out as
/// `pbr_surface.hlsl`'s `ReflectionParams` declares them: four 32-bit words.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct ReflectionBlock {
    /// Whether the reflection pass ran for this surface.
    pub enabled: u32,
    /// How many pixels wide the reflection buffer is.
    pub width: u32,
    /// How many pixels tall the reflection buffer is.
    pub height: u32,
    /// Unused, so the structure fills a whole uniform slot.
    pub reserved: u32,
}

impl ReflectionBlock {
    /// The values of a surface whose reflections are not traced: a disabled
    /// block over a single black pixel, which leaves the surface unchanged.
    pub fn off() -> Self {
        Self {
            enabled: 0,
            width: 1,
            height: 1,
            reserved: 0,
        }
    }

    /// The values of a surface whose reflections were traced into a buffer.
    pub fn traced(width: u32, height: u32) -> Self {
        Self {
            enabled: 1,
            width,
            height,
            reserved: 0,
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    // Standard library
    use std::mem::offset_of;

    // Current crate
    use super::*;

    /// The engine block's size and offsets are the ones the HLSL and the wgpu
    /// buffer assume: 48 bytes, the fog pair first, then the frame size and
    /// the time.
    #[test]
    fn the_engine_block_keeps_its_layout() {
        assert_eq!(size_of::<EngineBlock>(), 48);
        assert_eq!(offset_of!(EngineBlock, fog_color), 0);
        assert_eq!(offset_of!(EngineBlock, fog_density), 12);
        assert_eq!(offset_of!(EngineBlock, frame_size), 16);
        assert_eq!(offset_of!(EngineBlock, time), 32);
    }

    /// Both group 1 blocks are four 32-bit words: the size the HLSL declares,
    /// and the smallest size a uniform buffer takes.
    #[test]
    fn the_traced_blocks_are_four_words() {
        assert_eq!(size_of::<ShadowBlock>(), 16);
        assert_eq!(size_of::<ReflectionBlock>(), 16);
        assert_eq!(offset_of!(ShadowBlock, mask_width), 4);
        assert_eq!(offset_of!(ReflectionBlock, width), 4);
    }

    /// The off values disable the block and keep the one-value buffer the
    /// shader reads indexable.
    #[test]
    fn the_off_values_disable_and_stay_readable() {
        assert_eq!(ShadowBlock::off().enabled, 0);
        assert_eq!(ShadowBlock::off().mask_width, 1);
        assert_eq!(ReflectionBlock::off().enabled, 0);
        assert_eq!(ReflectionBlock::off().width, 1);
        assert_eq!(ShadowBlock::traced(4, 2).enabled, 1);
        assert_eq!(ReflectionBlock::traced(4, 2).width, 4);
    }

    /// A frame's values reach the block in the form the shader reads: the
    /// surface size as pixels and their reciprocals, and the fog unchanged.
    #[test]
    fn a_frame_fills_the_engine_block() {
        let block = EngineBlock::with_frame(0.5, [0.1, 0.2, 0.3], [640, 480], [1.0, 2.0, 3.0, 0.0]);
        assert_eq!(block.fog_density, 0.5);
        assert_eq!(block.fog_color, [0.1, 0.2, 0.3]);
        assert_eq!(block.frame_size, [640.0, 480.0, 1.0 / 640.0, 1.0 / 480.0]);
        assert_eq!(block.time, [1.0, 2.0, 3.0, 0.0]);
    }
}
