//! # Responsibilities
//! - Adds what a lens and its film do last: bowing, colour fringes, vignette, grade and grain.

// Standard library
use std::sync::OnceLock;

// External crates
use pill_renderer_api::error::Result;
use pill_renderer_api::gpu::{
    engine_shader, BindGroupId, PipelineId, SamplerDescriptor, ShaderFile, TextureDescriptor,
    TextureFormat, TextureUsage,
};
use pill_renderer_api::pass::{FrameContext, InitContext, Pass, PassIo, Target};

// Current crate
use super::value;

const SHADER: ShaderFile = engine_shader(
    "shaders/post_processing/fullscreen_vertex.hlsl",
    "shaders/post_processing/lens_fragment.hlsl",
);

/// The edge of the square grain tile, in texels.
pub const GRAIN_TILE_SIZE: u32 = 256;

pub struct LensInputs {
    pub ldr: Target,
}

pub struct LensOutputs {
    pub color: Target,
}

/// A negative `barrel` bows the sides outward. `gamma` is one exponent per channel; the grade
/// ramps from `grade_from` to `grade_to`, mixed in by `grade_mix`.
///
/// The default changes nothing in the picture: every effect is off until a project asks for it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LensSettings {
    pub barrel: f32,
    pub vignette_strength: f32,
    pub chromatic_aberration: f32,
    pub gamma: [f32; 3],
    pub grade_from: f32,
    pub grade_to: f32,
    pub grade_mix: f32,
    pub grain_amplitude: f32,
    pub grain_pixels_per_texel: f32,
}

impl Default for LensSettings {
    fn default() -> Self {
        Self {
            barrel: 0.0,
            vignette_strength: 0.0,
            chromatic_aberration: 0.0,
            gamma: [1.0; 3],
            grade_from: 1.0,
            grade_to: 0.0,
            grade_mix: 0.0,
            grain_amplitude: 0.0,
            grain_pixels_per_texel: 1.0,
        }
    }
}

/// Draws what a lens and its film add.
pub struct LensPass {
    pub inputs: LensInputs,
    pub outputs: LensOutputs,
    pub settings: LensSettings,
}

/// What the pass holds on the GPU.
pub struct LensGpu {
    pipeline: PipelineId,
    values: BindGroupId,
    textures: BindGroupId,
}

impl Pass for LensPass {
    type Gpu = LensGpu;

    fn io(&self, io: &mut PassIo) {
        io.read(self.inputs.ldr);
        io.write(self.outputs.color);
    }

    fn init(&self, ctx: &mut InitContext<'_>) -> Result<LensGpu> {
        let settings = &self.settings;
        let pipeline = ctx.fullscreen_pipeline(SHADER, self.outputs.color)?;
        let ldr = ctx.texture(self.inputs.ldr)?;
        let clamped = ctx.gpu.create_sampler(SamplerDescriptor::default())?;
        let repeated = ctx.gpu.create_sampler(SamplerDescriptor {
            repeat: true,
            ..SamplerDescriptor::default()
        })?;
        let grain = ctx.gpu.create_texture(&TextureDescriptor {
            label: "grain",
            size: (GRAIN_TILE_SIZE, GRAIN_TILE_SIZE),
            format: TextureFormat::Rgba8UnormSrgb,
            usage: TextureUsage::Image,
        })?;
        ctx.gpu.write_texture(grain, grain_tile());
        Ok(LensGpu {
            pipeline,
            values: ctx.values(
                pipeline,
                &[
                    value(settings.barrel),
                    value(settings.vignette_strength),
                    value(settings.chromatic_aberration),
                    value(settings.gamma[0]),
                    value(settings.gamma[1]),
                    value(settings.gamma[2]),
                    value(settings.grade_from),
                    value(settings.grade_to),
                    value(settings.grade_mix),
                    value(settings.grain_amplitude),
                    value(settings.grain_pixels_per_texel),
                    value(GRAIN_TILE_SIZE as f32),
                ],
            )?,
            textures: ctx.textures(pipeline, &[(ldr, clamped), (grain, repeated)])?,
        })
    }

    fn draw(&mut self, gpu: &mut LensGpu, frame: &mut FrameContext<'_>) -> Result<()> {
        let values = frame.profile_values(&SHADER).unwrap_or(gpu.values);
        frame.draw_fullscreen(
            "lens",
            self.outputs.color,
            gpu.pipeline,
            values,
            gpu.textures,
        )
    }
}

/// A grey level per texel from an integer hash, so neighbours differ. RGBA8 rows.
pub fn grain_tile() -> &'static [u8] {
    static TILE: OnceLock<Vec<u8>> = OnceLock::new();
    TILE.get_or_init(make_grain_tile)
}

fn make_grain_tile() -> Vec<u8> {
    let mut texels = Vec::with_capacity((GRAIN_TILE_SIZE * GRAIN_TILE_SIZE * 4) as usize);
    for y in 0..GRAIN_TILE_SIZE {
        for x in 0..GRAIN_TILE_SIZE {
            let mut hash = x.wrapping_mul(0x9E37_79B9) ^ y.wrapping_mul(0x85EB_CA6B);
            hash ^= hash >> 15;
            hash = hash.wrapping_mul(0x2545_F491);
            hash ^= hash >> 13;
            let level = (hash & 0xFF) as u8;
            texels.extend([level, level, level, 255]);
        }
    }
    texels
}
