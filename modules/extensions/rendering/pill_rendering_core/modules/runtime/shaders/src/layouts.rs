//! The uniform-block layouts the shaders read, mirrored from the HLSL headers
//! that declare them.
//!
//! # Responsibilities
//!
//! - Hold the engine block ([`EngineBlock`]): the frame size and the time the
//!   shaders' `EngineParams` reads.
//! - Hold the fog block ([`FogBlock`]): the colour and density `FogParams`
//!   reads, apart from the engine values so fog can grow a model of its own.
//! - Hold the group 1 blocks the PBR shader reads for its traced shadows,
//!   reflections and indirect light ([`ShadowBlock`], [`ReflectionBlock`],
//!   [`OcclusionBlock`], [`IndirectDiffuseBlock`]) and their off values.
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
/// This mirrors the HLSL `EngineParams` in
/// `res/shaders/common_shaders/include/common.hlsl`: the surface size at offset
/// 0, then the frame's clock at offset 16. The struct is 32 bytes in total.
#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct EngineBlock {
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
    pub fn with_frame(frame_size: [u32; 2], time: [f32; 4]) -> Self {
        Self {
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
    pub fn update(&mut self, frame_size: [u32; 2], time: [f32; 4]) {
        *self = Self::with_frame(frame_size, time);
    }
}

// =============================================================================
// FogBlock
// =============================================================================

/// The fog a frame draws, in its GPU layout.
///
/// This mirrors the HLSL `FogParams` in the same header, bound at binding 2 of
/// the engine group: the colour at offset 0 and the density at offset 12, 16
/// bytes in total. Fog has a block of its own so it can grow a model - a
/// falloff mode, a height, a direction - without touching the values every
/// shader already reads.
#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct FogBlock {
    /// Colour the lit shaders blend toward with distance.
    pub color: [f32; 3],
    /// Fog thickness: how quickly the colour builds up with distance. 0 draws
    /// no fog and leaves the colour bit-identical.
    pub density: f32,
}

impl Default for FogBlock {
    fn default() -> Self {
        Self::new()
    }
}

impl FogBlock {
    /// The block that draws no fog.
    pub fn new() -> Self {
        Self {
            color: [0.0; 3],
            density: 0.0,
        }
    }

    /// The block a frame's resolved fog asks for.
    pub fn with_color_and_density(color: [f32; 3], density: f32) -> Self {
        Self { color, density }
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
    pub fn with_traced_mask(mask_width: u32, mask_height: u32) -> Self {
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
    pub fn with_traced_buffer(width: u32, height: u32) -> Self {
        Self {
            enabled: 1,
            width,
            height,
            reserved: 0,
        }
    }
}

// =============================================================================
// OcclusionBlock
// =============================================================================

/// The ambient-occlusion values the lit shaders read, laid out as
/// `pbr_surface.hlsl`'s `OcclusionParams` declares them: four 32-bit words.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct OcclusionBlock {
    /// Whether the occlusion rays ran for this surface.
    pub enabled: u32,
    /// How many pixels wide the occlusion buffer is.
    pub width: u32,
    /// How many pixels tall the occlusion buffer is.
    pub height: u32,
    /// Unused, so the structure fills a whole uniform slot.
    pub reserved: u32,
}

impl OcclusionBlock {
    /// The values of a surface whose occlusion is not traced: a disabled block
    /// over a single open pixel, which leaves the surface's indirect light
    /// undarkened.
    pub fn off() -> Self {
        Self {
            enabled: 0,
            width: 1,
            height: 1,
            reserved: 0,
        }
    }

    /// The values of a surface whose occlusion was traced into a buffer.
    pub fn with_traced_buffer(width: u32, height: u32) -> Self {
        Self {
            enabled: 1,
            width,
            height,
            reserved: 0,
        }
    }
}

// =============================================================================
// IndirectDiffuseBlock
// =============================================================================

/// The indirect-diffuse values the lit shaders read, laid out as
/// `pbr_surface.hlsl`'s `IndirectDiffuseParams` declares them: four 32-bit
/// words.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct IndirectDiffuseBlock {
    /// Whether the indirect rays ran for this surface.
    pub enabled: u32,
    /// How many pixels wide the indirect-diffuse buffer is.
    pub width: u32,
    /// How many pixels tall the indirect-diffuse buffer is.
    pub height: u32,
    /// Unused, so the structure fills a whole uniform slot.
    pub reserved: u32,
}

impl IndirectDiffuseBlock {
    /// The values of a surface whose indirect light is not traced: a disabled
    /// block over a single black pixel, which adds no light to the surface.
    pub fn off() -> Self {
        Self {
            enabled: 0,
            width: 1,
            height: 1,
            reserved: 0,
        }
    }

    /// The values of a surface whose indirect light was traced into a buffer.
    pub fn with_traced_buffer(width: u32, height: u32) -> Self {
        Self {
            enabled: 1,
            width,
            height,
            reserved: 0,
        }
    }
}

// =============================================================================
// SkyBlock
// =============================================================================

/// The scene's sky as the shaders read it, laid out as `pbr_surface.hlsl` and
/// `reflection_raygen.hlsl` both declare it: three 16-byte vectors.
///
/// One block serves both. The lit shader reads the panorama along the surface
/// normal and takes the average back out of the ambient term; the ray
/// generation stage reads it along a reflected ray and ignores the average,
/// because a reflection is added on top of the surface's shading rather than
/// lighting it.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct SkyBlock {
    /// x = exposure, yzw = the tint the sky pass draws the panorama with.
    pub exposure_and_tint: [f32; 4],
    /// x and y = the panorama's size in texels, z = its rotation in degrees,
    /// w = 1 when a panorama is bound.
    pub size_and_rotation: [f32; 4],
    /// The sky's average radiance, scaled by the exposure and the tint and
    /// divided by pi: exactly what the frame folds into the ambient term.
    pub irradiance: [f32; 4],
}

impl SkyBlock {
    /// The values of a frame that stands in no sky: a zero size, which the
    /// shaders read as "no panorama", and no average light.
    pub fn off() -> Self {
        Self::default()
    }

    /// The values of a frame that stands in `panorama_size`'s panorama, drawn
    /// with `exposure`, `tint` and `rotation_degrees`, whose average radiance is
    /// `irradiance`.
    ///
    /// A panorama of no texels is read as no sky, because a shader indexing an
    /// empty buffer would read past it.
    pub fn with_sky_panorama(
        panorama_size: (u32, u32),
        exposure: f32,
        tint: [f32; 3],
        rotation_degrees: f32,
        irradiance: [f32; 3],
    ) -> Self {
        let has_panorama = panorama_size.0 > 0 && panorama_size.1 > 0;
        Self {
            exposure_and_tint: [exposure, tint[0], tint[1], tint[2]],
            size_and_rotation: [
                if has_panorama {
                    panorama_size.0 as f32
                } else {
                    0.0
                },
                if has_panorama {
                    panorama_size.1 as f32
                } else {
                    0.0
                },
                rotation_degrees,
                if has_panorama { 1.0 } else { 0.0 },
            ],
            irradiance: [irradiance[0], irradiance[1], irradiance[2], 0.0],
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
    /// buffer assume: 32 bytes, the frame size first, then the time.
    #[test]
    fn the_engine_block_keeps_its_layout() {
        assert_eq!(size_of::<EngineBlock>(), 32);
        assert_eq!(offset_of!(EngineBlock, frame_size), 0);
        assert_eq!(offset_of!(EngineBlock, time), 16);
    }

    /// The fog block is the one 16-byte uniform every shader reads for fog: the
    /// colour first, then the density.
    #[test]
    fn the_fog_block_is_one_vector() {
        assert_eq!(size_of::<FogBlock>(), 16);
        assert_eq!(offset_of!(FogBlock, color), 0);
        assert_eq!(offset_of!(FogBlock, density), 12);
    }

    /// Both group 1 blocks are four 32-bit words: the size the HLSL declares,
    /// and the smallest size a uniform buffer takes.
    #[test]
    fn the_traced_blocks_are_four_words() {
        assert_eq!(size_of::<ShadowBlock>(), 16);
        assert_eq!(size_of::<ReflectionBlock>(), 16);
        assert_eq!(size_of::<OcclusionBlock>(), 16);
        assert_eq!(size_of::<IndirectDiffuseBlock>(), 16);
        assert_eq!(offset_of!(ShadowBlock, mask_width), 4);
        assert_eq!(offset_of!(ReflectionBlock, width), 4);
        assert_eq!(offset_of!(OcclusionBlock, width), 4);
        assert_eq!(offset_of!(IndirectDiffuseBlock, width), 4);
    }

    /// The sky block is three 16-byte vectors, in the order both shaders
    /// declare them, so a frame's values land where the shaders read them.
    #[test]
    fn the_sky_block_is_three_vectors() {
        assert_eq!(size_of::<SkyBlock>(), 48);
        assert_eq!(offset_of!(SkyBlock, exposure_and_tint), 0);
        assert_eq!(offset_of!(SkyBlock, size_and_rotation), 16);
        assert_eq!(offset_of!(SkyBlock, irradiance), 32);
    }

    /// A frame with a panorama carries its size and how the sky pass draws it;
    /// a frame without one says so, whatever the exposure is, so a shader never
    /// indexes an empty buffer.
    #[test]
    fn a_sky_block_says_whether_it_has_a_panorama() {
        let sky_with_panorama =
            SkyBlock::with_sky_panorama((2048, 1024), 2.0, [1.0, 0.5, 0.25], 10.0, [0.3, 0.2, 0.1]);
        assert_eq!(sky_with_panorama.exposure_and_tint, [2.0, 1.0, 0.5, 0.25]);
        assert_eq!(
            sky_with_panorama.size_and_rotation,
            [2048.0, 1024.0, 10.0, 1.0]
        );
        assert_eq!(sky_with_panorama.irradiance, [0.3, 0.2, 0.1, 0.0]);

        let sky_without_panorama =
            SkyBlock::with_sky_panorama((0, 0), 4.0, [1.0, 1.0, 1.0], 90.0, [0.0; 3]);
        assert_eq!(sky_without_panorama.size_and_rotation[3], 0.0);
        assert_eq!(SkyBlock::off().size_and_rotation[3], 0.0);
    }

    /// The off values disable the block and keep the one-value buffer the
    /// shader reads indexable.
    #[test]
    fn the_off_values_disable_and_stay_readable() {
        assert_eq!(ShadowBlock::off().enabled, 0);
        assert_eq!(ShadowBlock::off().mask_width, 1);
        assert_eq!(ReflectionBlock::off().enabled, 0);
        assert_eq!(ReflectionBlock::off().width, 1);
        assert_eq!(OcclusionBlock::off().enabled, 0);
        assert_eq!(OcclusionBlock::off().width, 1);
        assert_eq!(IndirectDiffuseBlock::off().enabled, 0);
        assert_eq!(IndirectDiffuseBlock::off().width, 1);
        assert_eq!(ShadowBlock::with_traced_mask(4, 2).enabled, 1);
        assert_eq!(ReflectionBlock::with_traced_buffer(4, 2).width, 4);
        assert_eq!(OcclusionBlock::with_traced_buffer(4, 2).width, 4);
        assert_eq!(IndirectDiffuseBlock::with_traced_buffer(4, 2).height, 2);
    }

    /// A frame's values reach the blocks in the form the shaders read: the
    /// surface size as pixels and their reciprocals in the engine block, and
    /// the fog unchanged in its own block.
    #[test]
    fn a_frame_fills_the_engine_and_fog_blocks() {
        let engine_block = EngineBlock::with_frame([640, 480], [1.0, 2.0, 3.0, 0.0]);
        assert_eq!(
            engine_block.frame_size,
            [640.0, 480.0, 1.0 / 640.0, 1.0 / 480.0]
        );
        assert_eq!(engine_block.time, [1.0, 2.0, 3.0, 0.0]);

        let fog = FogBlock::with_color_and_density([0.1, 0.2, 0.3], 0.5);
        assert_eq!(fog.color, [0.1, 0.2, 0.3]);
        assert_eq!(fog.density, 0.5);
        assert_eq!(FogBlock::new().density, 0.0);
    }
}
