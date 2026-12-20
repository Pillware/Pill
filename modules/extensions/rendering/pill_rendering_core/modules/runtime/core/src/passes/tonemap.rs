//! # Responsibilities
//! - Brings the lit picture's range down to what a display shows.

// External crates
use pill_renderer_api::error::Result;
use pill_renderer_api::gpu::{
    engine_shader, AssetFile, BindGroupId, Binding, PipelineId, SamplerDescriptor, ShaderFile,
};
use pill_renderer_api::pass::{FrameContext, InitContext, Pass, PassIo, Target};

// Current crate
use super::{value, ExposureOutputs};

const SHADER: ShaderFile = engine_shader(
    "shaders/post_processing/fullscreen_vertex.hlsl",
    "shaders/post_processing/tonemap_fragment.hlsl",
);

/// The shader with the exposure that [`super::ExposurePass`] measured on top of the setting.
const MEASURED: ShaderFile = ShaderFile {
    vertex: AssetFile::engine("shaders/post_processing/fullscreen_vertex.hlsl"),
    fragment: AssetFile::engine("shaders/post_processing/tonemap_fragment.hlsl"),
    fragment_entry: "fs_measured",
};

/// What the pass reads.
pub struct TonemapInputs {
    pub lit: Target,
    pub exposure: Option<ExposureOutputs>,
}

/// What the pass writes.
pub struct TonemapOutputs {
    pub ldr: Target,
}

/// How light becomes what a display shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TonemapCurve {
    /// Khronos PBR Neutral. Colours up to `highlight_start` show as authored, and brighter ones
    /// are compressed and fade to white as fast as `highlight_desaturation` says.
    PbrNeutral {
        highlight_start: f32,
        highlight_desaturation: f32,
    },
    /// Extended Reinhard, where `white_point` is the light that shows as white.
    Reinhard { white_point: f32 },
    /// Lottes, where `middle_in` shows as `middle_out` and `brightest` as white.
    Lottes {
        contrast: f32,
        shoulder: f32,
        brightest: f32,
        middle_in: f32,
        middle_out: f32,
    },
}

impl TonemapCurve {
    /// The curve of Lottes with the values he suggests.
    pub const LOTTES: Self = Self::Lottes {
        contrast: 1.6,
        shoulder: 0.977,
        brightest: 8.0,
        middle_in: 0.18,
        middle_out: 0.267,
    };
}

impl Default for TonemapCurve {
    fn default() -> Self {
        Self::PbrNeutral {
            highlight_start: 0.8,
            highlight_desaturation: 0.15,
        }
    }
}

/// `exposure` is in stops: each one doubles the light before the curve.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TonemapSettings {
    pub exposure: f32,
    pub curve: TonemapCurve,
}

impl TonemapSettings {
    fn values(&self) -> TonemapValues {
        let exposure = self.exposure;
        match self.curve {
            TonemapCurve::PbrNeutral {
                highlight_start,
                highlight_desaturation,
            } => TonemapValues {
                highlight_start,
                highlight_desaturation,
                exposure,
                ..Default::default()
            },
            TonemapCurve::Reinhard { white_point } => TonemapValues {
                exposure,
                curve: 1.0,
                white_point,
                ..Default::default()
            },
            TonemapCurve::Lottes {
                contrast,
                shoulder,
                brightest,
                middle_in,
                middle_out,
            } => TonemapValues {
                exposure,
                curve: 2.0,
                contrast,
                shoulder,
                brightest,
                middle_in,
                middle_out,
                ..Default::default()
            },
        }
    }
}

/// What `tonemap_fragment.hlsl` reads, in its order.
#[repr(C)]
#[derive(Clone, Copy, Default, bytemuck::Pod, bytemuck::Zeroable)]
struct TonemapValues {
    highlight_start: f32,
    highlight_desaturation: f32,
    exposure: f32,
    curve: f32,
    white_point: f32,
    contrast: f32,
    shoulder: f32,
    brightest: f32,
    middle_in: f32,
    middle_out: f32,
}

impl TonemapValues {
    fn slots(self) -> [[f32; 4]; 10] {
        bytemuck::cast::<Self, [f32; 10]>(self).map(value)
    }
}

/// Maps the lit picture to display range.
pub struct TonemapPass {
    pub inputs: TonemapInputs,
    pub outputs: TonemapOutputs,
    pub settings: TonemapSettings,
}

/// What the pass holds on the GPU.
pub struct TonemapGpu {
    pipeline: PipelineId,
    values: BindGroupId,
    textures: BindGroupId,
}

impl Pass for TonemapPass {
    type Gpu = TonemapGpu;

    fn io(&self, io: &mut PassIo) {
        io.read(self.inputs.lit);
        if let Some(exposure) = self.inputs.exposure {
            io.read(exposure.state);
        }
        io.write(self.outputs.ldr);
    }

    fn init(&self, ctx: &mut InitContext<'_>) -> Result<TonemapGpu> {
        let shader = match self.inputs.exposure {
            Some(_) => MEASURED,
            None => SHADER,
        };
        let pipeline = ctx.fullscreen_pipeline(shader, self.outputs.ldr)?;
        let sampler = ctx.gpu.create_sampler(SamplerDescriptor::default())?;
        let mut textures = vec![
            Binding::Texture(ctx.texture(self.inputs.lit)?),
            Binding::Sampler(sampler),
        ];
        if let Some(exposure) = self.inputs.exposure {
            textures.push(Binding::Buffer(ctx.buffer(exposure.state)?));
        }
        Ok(TonemapGpu {
            pipeline,
            values: ctx.values(pipeline, &self.settings.values().slots())?,
            textures: ctx.gpu.create_bind_group(pipeline, 3, &textures)?,
        })
    }

    fn draw(&mut self, gpu: &mut TonemapGpu, frame: &mut FrameContext<'_>) -> Result<()> {
        let values = frame.profile_values(&SHADER).unwrap_or(gpu.values);
        frame.draw_fullscreen(
            "tonemap",
            self.outputs.ldr,
            gpu.pipeline,
            values,
            gpu.textures,
        )
    }
}
