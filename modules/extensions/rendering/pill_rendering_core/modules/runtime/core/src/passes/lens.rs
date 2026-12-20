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

/// All off by default. A negative `barrel` bows the sides outward, `gamma` is one exponent per
/// channel of the grade, and `grain_size` is in pixels on a picture of 1080 lines.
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
    pub grain_size: f32,
    pub grain_frames_per_second: f32,
}

impl Default for LensSettings {
    fn default() -> Self {
        Self {
            barrel: 0.0,
            vignette_strength: 0.0,
            chromatic_aberration: 0.0,
            gamma: [1.0; 3],
            grade_from: 0.0,
            grade_to: 1.0,
            grade_mix: 0.0,
            grain_amplitude: 0.0,
            grain_size: 1.0,
            grain_frames_per_second: 24.0,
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
            format: TextureFormat::Rgba8Unorm,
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
                    value(settings.grain_size),
                    value(settings.grain_frames_per_second),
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

/// Noise per channel around the middle level, as RGBA8 rows.
pub fn grain_tile() -> &'static [u8] {
    static TILE: OnceLock<Vec<u8>> = OnceLock::new();
    TILE.get_or_init(make_grain_tile)
}

/// Each texel is a random number less the average of its neighbours, which leaves out the larger
/// blotches.
fn make_grain_tile() -> Vec<u8> {
    let noise = |x: u32, y: u32, channel: u32| {
        let (x, y) = (x % GRAIN_TILE_SIZE, y % GRAIN_TILE_SIZE);
        let mut hash = x.wrapping_mul(0x9E37_79B9) ^ y.wrapping_mul(0x85EB_CA6B);
        hash ^= channel.wrapping_mul(0xC2B2_AE35) ^ (hash >> 15);
        hash = hash.wrapping_mul(0x2545_F491);
        hash ^= hash >> 13;
        hash = hash.wrapping_mul(0x9E37_79B9);
        (hash >> 24) as f32 / 255.0
    };
    let mut texels = Vec::with_capacity((GRAIN_TILE_SIZE * GRAIN_TILE_SIZE * 4) as usize);
    for y in 0..GRAIN_TILE_SIZE {
        for x in 0..GRAIN_TILE_SIZE {
            for channel in 0..3 {
                let around = noise(x + 1, y, channel)
                    + noise(x + GRAIN_TILE_SIZE - 1, y, channel)
                    + noise(x, y + 1, channel)
                    + noise(x, y + GRAIN_TILE_SIZE - 1, channel);
                let apart = noise(x, y, channel) - 0.25 * around;
                texels.push((127.5 + 127.5 * apart).round() as u8);
            }
            texels.push(255);
        }
    }
    texels
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grain_is_grey_on_average_and_differs_by_channel() {
        let tile = grain_tile().as_chunks::<4>().0;
        let count = tile.len() as f32;
        for channel in 0..3 {
            let levels = tile.iter().map(|texel| f32::from(texel[channel]));
            let average = levels.clone().sum::<f32>() / count;
            let spread = levels.map(|level| (level - average).powi(2)).sum::<f32>() / count;
            assert!((average - 127.5).abs() < 0.5, "{average}");
            assert!((20.0..60.0).contains(&spread.sqrt()), "{}", spread.sqrt());
        }
        let colourful = tile.iter().filter(|texel| texel[0] != texel[1]);
        assert!(colourful.count() > tile.len() / 2);
    }
}
