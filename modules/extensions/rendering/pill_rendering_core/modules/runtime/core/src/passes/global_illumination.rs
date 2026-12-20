//! # Responsibilities
//! - Works out the light that bounces between surfaces, and how much of the sky gets indoors.

// External crates
use glam::{IVec3, Vec3};
use pill_renderer_api::error::Result;
use pill_renderer_api::gpu::{
    engine_compute, Binding, BufferId, BufferUsage, ComputeFile, PipelineId, SkyLight, TextureId,
    PIXEL_LIGHT_BYTES,
};
use pill_renderer_api::lights::LightBlock;
use pill_renderer_api::pass::{
    FrameContext, InitContext, Pass, PassIo, PixelBuffer, QueryHandle, Target,
};
use pill_renderer_api::pipeline::Pipeline;
use pill_renderer_api::Role;

// Current crate
use super::{release_steps, run_steps, ClusterLightsOutputs, ComputeStep, FrameValues};
use crate::camera::CameraParameters;
use crate::queries::{LampQuery, TriangleQuery};

/// One step of the pass: an entry point of its shader file.
const fn step_shader(entry: &'static str) -> ComputeFile {
    engine_compute(
        "shaders/global_illumination/global_illumination_compute.hlsl",
        entry,
    )
}

/// The steps in the order they run.
const STEPS: [&str; 6] = [
    "cs_reset",
    "cs_relocate",
    "cs_trace",
    "cs_light",
    "cs_distances",
    "cs_gather",
];

/// `GRID_SIZE` of `probes.hlsl`.
const GRID_SIZE: IVec3 = IVec3::new(28, 16, 32);
const PROBES_PER_GRID: u32 = (GRID_SIZE.x * GRID_SIZE.y * GRID_SIZE.z) as u32;

/// The most grids, as `ProbeParams` of `probes.hlsl` has room for.
const MAX_GRIDS: usize = 4;

/// Sizes of `Probe` in `probes.hlsl`, and of `ProbeRay` and a probe's distances in the pass's
/// shader.
const PROBE_BYTES: u64 = 80;
const RAY_BYTES: u64 = 32;
const DISTANCES_BYTES: u64 = 16 * 16 * 8;

/// After the light or the scene changes, probes follow more rays and forget faster for a while.
const CATCH_UP_FRAMES: u32 = 96;
const CATCH_UP_RAYS: u32 = 16;
const CATCH_UP_BLEND: f32 = 1.0 / 32.0;

/// Over how many frames all probes look for a new place.
const RELOCATION_FRAMES: u32 = 16;

/// The most rays per probe, so that one dispatch holds those of every grid.
const MAX_RAYS: u32 = 64;

/// What the pass reads.
pub struct GlobalIlluminationInputs {
    pub triangles: QueryHandle<TriangleQuery>,
    pub lamps: QueryHandle<LampQuery>,
    pub lamp_buffers: ClusterLightsOutputs,
    pub depth: Target,
    pub normal: Target,
}

/// The probes as [`super::ProbeViewPass`] shows them.
#[derive(Clone, Copy)]
pub struct ProbeBuffers {
    pub values: PixelBuffer,
    pub probes: PixelBuffer,
    pub count: u32,
}

/// What the pass writes. `light` is what
/// [`pill_renderer_api::gpu::PreparedLight::indirect`] takes.
#[derive(Clone, Copy)]
pub struct GlobalIlluminationOutputs {
    pub light: PixelBuffer,
    pub probes: ProbeBuffers,
}

impl GlobalIlluminationOutputs {
    /// Adds the buffers, as large as these settings need them.
    pub fn add(pipeline: &mut Pipeline, settings: &GlobalIlluminationSettings) -> Self {
        let count = settings.grid_count() * PROBES_PER_GRID;
        let values_size = size_of::<ProbeValues>() as u64;
        let probes_size = u64::from(count) * PROBE_BYTES;
        Self {
            light: pipeline.pixel_buffer("gathered_light", PIXEL_LIGHT_BYTES),
            probes: ProbeBuffers {
                values: pipeline.fixed_buffer("probe_values", values_size, BufferUsage::Uniform),
                probes: pipeline.fixed_buffer("probes", probes_size, BufferUsage::Storage),
                count,
            },
        }
    }
}

/// Grids of 28 by 16 by 32 probes around the camera, each `spacings` metres apart. Every probe
/// follows `rays` rays per frame, and the new light counts for `blend` of the mean it keeps.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlobalIlluminationSettings {
    pub grids: u32,
    pub spacings: [f32; MAX_GRIDS],
    pub rays: u32,
    pub blend: f32,
    pub intensity: f32,
}

impl Default for GlobalIlluminationSettings {
    fn default() -> Self {
        Self {
            grids: 2,
            spacings: [1.5, 4.5, 9.0, 15.0],
            rays: 4,
            blend: 1.0 / 512.0,
            intensity: 1.0,
        }
    }
}

impl GlobalIlluminationSettings {
    fn grid_count(&self) -> u32 {
        self.grids.clamp(1, MAX_GRIDS as u32)
    }

    /// Rays a probe follows in a frame, at most.
    fn ray_capacity(&self) -> u32 {
        self.rays.clamp(CATCH_UP_RAYS, MAX_RAYS)
    }
}

/// Replaces the light of the sky and the ambient light by what each place gets of them, and adds
/// what surfaces nearby throw back. Emissive surfaces light nothing.
pub struct GlobalIlluminationPass {
    pub inputs: GlobalIlluminationInputs,
    pub outputs: GlobalIlluminationOutputs,
    pub settings: GlobalIlluminationSettings,
}

/// What the pass holds on the GPU, and what it remembers of the last frame.
pub struct GlobalIlluminationGpu {
    pipelines: [PipelineId; STEPS.len()],
    camera: FrameValues,
    lights: BufferId,
    distances: BufferId,
    rays: BufferId,
    sources: Option<Sources>,
    steps: Vec<ComputeStep>,
    grids: Vec<ProbeGrid>,
    frame: u32,
    still_version: u64,
    lighting: Option<Lighting>,
    lamp_light: f32,
    catch_up_frames: u32,
    relocation_frames: u32,
}

/// What the bind groups point at that others may replace.
#[derive(Clone, Copy, PartialEq)]
struct Sources {
    nodes: BufferId,
    triangles: BufferId,
    sky: SkyLight,
    depth: TextureId,
    normal: TextureId,
    light: BufferId,
}

/// What lights the scene, without the lamps: see [`have_switched`].
#[derive(Clone, Copy, PartialEq)]
struct Lighting {
    lights: LightBlock,
    sky: TextureId,
    sky_values: [f32; 5],
}

/// Whether lamps went on or off, by the sum of their light: less than that is a flicker.
fn have_switched(last_light: f32, light: f32) -> bool {
    light > last_light * 2.0 || light < last_light * 0.5
}

/// `ProbeGrid` of `probes.hlsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct ProbeGrid {
    cell: IVec3,
    spacing: f32,
    last_cell: IVec3,
    is_new: u32,
}

/// `ProbeParams` of `probes.hlsl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct ProbeValues {
    grids: [ProbeGrid; MAX_GRIDS],
    viewport: [f32; 4],
    center: Vec3,
    grid_count: u32,
    roots: [u32; 2],
    frame: u32,
    rays: u32,
    blend: f32,
    intensity: f32,
    relocates: u32,
    relocation_frames: u32,
}

impl ProbeGrid {
    /// A grid with `center` in its middle cell, after the one at the same spacing a frame ago.
    fn around(center: Vec3, spacing: f32, last: Option<&Self>) -> Self {
        let spacing = spacing.max(0.05);
        let cell = (center / spacing).floor().as_ivec3() - GRID_SIZE / 2;
        let last = last.filter(|last| last.spacing == spacing);
        let last_cell = last.map_or(cell, |last| last.cell);
        let has_jumped = (cell - last_cell).abs().cmpge(GRID_SIZE).any();
        Self {
            cell,
            spacing,
            last_cell,
            is_new: u32::from(last.is_none() || has_jumped),
        }
    }
}

impl Pass for GlobalIlluminationPass {
    type Gpu = GlobalIlluminationGpu;

    fn io(&self, io: &mut PassIo) {
        io.query(self.inputs.triangles);
        io.query(self.inputs.lamps);
        io.read(self.inputs.lamp_buffers.grid);
        io.read(self.inputs.lamp_buffers.lamps);
        io.read(self.inputs.depth);
        io.read(self.inputs.normal);
        io.write(self.outputs.light);
        io.write(self.outputs.probes.values);
        io.write(self.outputs.probes.probes);
    }

    fn init(&self, ctx: &mut InitContext<'_>) -> Result<GlobalIlluminationGpu> {
        let mut pipelines = Vec::with_capacity(STEPS.len());
        for entry in STEPS {
            pipelines.push(ctx.gpu.create_compute_pipeline(&step_shader(entry))?);
        }
        let camera = FrameValues::new::<CameraParameters>(ctx, "probe camera")?;
        let probes = u64::from(self.outputs.probes.count);
        let rays = probes * u64::from(self.settings.ray_capacity());
        let mut buffer = |label, size, usage| ctx.gpu.create_buffer(label, size, usage);
        let lights_size = size_of::<LightBlock>() as u64;
        Ok(GlobalIlluminationGpu {
            pipelines: std::array::from_fn(|step| pipelines[step]),
            camera,
            lights: buffer("probe lights", lights_size, BufferUsage::Uniform)?,
            distances: buffer(
                "probe distances",
                probes * DISTANCES_BYTES,
                BufferUsage::Storage,
            )?,
            rays: buffer("probe rays", rays * RAY_BYTES, BufferUsage::Storage)?,
            sources: None,
            steps: Vec::new(),
            grids: Vec::new(),
            frame: 0,
            still_version: 0,
            lighting: None,
            lamp_light: 0.0,
            catch_up_frames: 0,
            relocation_frames: 0,
        })
    }

    fn draw(
        &mut self,
        gpu: &mut GlobalIlluminationGpu,
        frame: &mut FrameContext<'_>,
    ) -> Result<()> {
        // The lit shaders read the traced one instead.
        if frame.gpu.is_traced(Role::IndirectDiffuse) {
            return Ok(());
        }
        let view = frame.view();
        let triangles = frame.query_gpu(self.inputs.triangles)?;
        let sources = Sources {
            nodes: triangles.nodes,
            triangles: triangles.triangles,
            sky: frame.gpu.sky_light()?,
            depth: frame.texture(self.inputs.depth)?,
            normal: frame.texture(self.inputs.normal)?,
            light: frame.buffer(self.outputs.light)?,
        };
        if gpu.sources != Some(sources) {
            self.bind(gpu, frame, &sources)?;
            gpu.sources = Some(sources);
        }

        let center = Vec3::from(view.transform.translation);
        let spacings = self.settings.spacings.iter();
        let grids: Vec<ProbeGrid> = spacings
            .take(self.settings.grid_count() as usize)
            .enumerate()
            .map(|(place, spacing)| ProbeGrid::around(center, *spacing, gpu.grids.get(place)))
            .collect();
        // Until the first tree is built nothing is known, and each pixel gets the light of the sky.
        let knows_scene = triangles.still_version > 0;
        let is_new = grids.iter().any(|grid| grid.is_new != 0);
        if gpu.still_version != triangles.still_version || (is_new && knows_scene) {
            gpu.still_version = triangles.still_version;
            gpu.relocation_frames = RELOCATION_FRAMES;
            gpu.catch_up_frames = CATCH_UP_FRAMES;
        }
        let lighting = lighting(frame, sources.sky.diffuse);
        let lamps = frame.query(self.inputs.lamps)?.lamps().iter();
        let lamp_light = lamps.map(|lamp| lamp.light.element_sum()).sum();
        let has_switched = have_switched(gpu.lamp_light, lamp_light);
        if has_switched {
            gpu.lamp_light = lamp_light;
        }
        if gpu.lighting.replace(lighting) != Some(lighting) || has_switched {
            gpu.catch_up_frames = CATCH_UP_FRAMES;
        }
        let catches_up = gpu.catch_up_frames > 0;
        let rays = self.settings.rays.clamp(1, MAX_RAYS);
        let mut values = ProbeValues {
            grids: [ProbeGrid::default(); MAX_GRIDS],
            viewport: view.viewport.as_floats(),
            center,
            grid_count: grids.len() as u32,
            roots: triangles.roots,
            frame: gpu.frame,
            rays: if catches_up {
                rays.max(CATCH_UP_RAYS)
            } else {
                rays
            },
            blend: match catches_up {
                true => self.settings.blend.max(CATCH_UP_BLEND),
                false => self.settings.blend,
            },
            intensity: self.settings.intensity,
            relocates: match gpu.relocation_frames {
                0 => RELOCATION_FRAMES,
                left => left - 1,
            },
            relocation_frames: RELOCATION_FRAMES,
        };
        values.grids[..grids.len()].copy_from_slice(&grids);
        let values_buffer = frame.buffer(self.outputs.probes.values)?;
        let bytes = bytemuck::bytes_of(&values);
        frame.gpu.write_buffer(values_buffer, 0, bytes);
        let mut bytes = Vec::new();
        frame.data.lights.write_bytes(&mut bytes);
        frame.gpu.write_buffer(gpu.lights, 0, &bytes);
        gpu.camera
            .write(frame.gpu, &CameraParameters::of_view(&view));

        let probes = self.outputs.probes.count;
        let is_moved = |grid: &ProbeGrid| grid.is_new != 0 || grid.cell != grid.last_cell;
        let groups = [
            [
                if grids.iter().any(is_moved) {
                    probes
                } else {
                    0
                },
                1,
                1,
            ],
            [probes.div_ceil(64), 1, 1],
            [(probes * values.rays).div_ceil(64), 1, 1],
            [probes.div_ceil(64), 1, 1],
            [probes, 1, 1],
            [view.size.0.div_ceil(8), view.size.1.div_ceil(8), 1],
        ];
        for (step, groups) in gpu.steps.iter_mut().zip(groups) {
            step.groups = groups;
        }
        let steps = gpu.steps.iter().enumerate();
        let steps = steps.filter(|(step, _)| knows_scene || matches!(step, 0 | 5));
        run_steps(frame, "global illumination", steps.map(|(_, step)| step))?;
        gpu.grids = grids;
        gpu.frame = gpu.frame.wrapping_add(1);
        gpu.catch_up_frames = gpu.catch_up_frames.saturating_sub(1);
        gpu.relocation_frames = gpu.relocation_frames.saturating_sub(1);
        Ok(())
    }
}

fn lighting(frame: &FrameContext<'_>, sky: TextureId) -> Lighting {
    let sky_values = frame.data.sky.map_or([0.0; 5], |sky| {
        let [red, green, blue] = sky.tint;
        [sky.exposure, red, green, blue, sky.rotation_degrees]
    });
    Lighting {
        lights: frame.data.lights,
        sky,
        sky_values,
    }
}

impl GlobalIlluminationPass {
    /// Builds every bind group anew.
    fn bind(
        &self,
        gpu: &mut GlobalIlluminationGpu,
        frame: &mut FrameContext<'_>,
        sources: &Sources,
    ) -> Result<()> {
        release_steps(frame.gpu, &mut gpu.steps);
        let lamps = &self.inputs.lamp_buffers;
        let params = Binding::Buffer(frame.buffer(self.outputs.probes.values)?);
        let nodes = Binding::Buffer(sources.nodes);
        let triangles = Binding::Buffer(sources.triangles);
        let probes = Binding::Buffer(frame.buffer(self.outputs.probes.probes)?);
        let distances = Binding::Buffer(gpu.distances);
        let rays = Binding::Buffer(gpu.rays);
        let depth = Binding::Texture(sources.depth);
        let normal = Binding::Texture(sources.normal);
        let camera = Binding::Buffer(gpu.camera.buffer);
        let lights = Binding::Buffer(gpu.lights);
        let sky = [
            Binding::Buffer(sources.sky.values),
            Binding::Texture(sources.sky.diffuse),
            Binding::Sampler(sources.sky.sampler),
        ];
        let lamp_light = [
            Binding::Buffer(frame.buffer(lamps.grid)?),
            Binding::Buffer(frame.buffer(lamps.lamps)?),
        ];
        // Bindings are in the order the shader file numbers them.
        let own: [&[Binding]; STEPS.len()] = [
            &[params, probes, distances],
            &[params, nodes, triangles, probes],
            &[params, nodes, triangles, probes, distances, rays],
            &[params, probes, rays],
            &[params, probes, distances, rays],
            &[
                params,
                probes,
                distances,
                depth,
                normal,
                Binding::Buffer(sources.light),
            ],
        ];
        for ((entry, pipeline), own) in STEPS.into_iter().zip(gpu.pipelines).zip(own) {
            let around = match entry {
                "cs_trace" => [&sky[..], &lamp_light[..]].concat(),
                "cs_gather" => [&[camera][..], &sky[..]].concat(),
                _ => Vec::new(),
            };
            let mut bindings = Vec::new();
            let mut add = |group, values: &[Binding]| -> Result<()> {
                let made = frame.gpu.create_bind_group(pipeline, group, values)?;
                bindings.push((group, made));
                Ok(())
            };
            if !around.is_empty() {
                add(0, &[lights])?;
                add(1, &around)?;
            }
            add(2, own)?;
            gpu.steps.push(ComputeStep {
                pipeline,
                bindings,
                groups: [0; 3],
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_grid_moves_by_whole_cells_and_starts_anew_after_a_jump() {
        let first = ProbeGrid::around(Vec3::new(0.2, 0.2, 0.2), 1.5, None);
        assert_eq!((first.cell, first.is_new), (-GRID_SIZE / 2, 1));

        let same = ProbeGrid::around(Vec3::new(1.4, 1.4, 1.4), 1.5, Some(&first));
        assert_eq!(
            (same.cell, same.last_cell, same.is_new),
            (first.cell, first.cell, 0)
        );

        let next = ProbeGrid::around(Vec3::new(-0.1, 1.6, 1.4), 1.5, Some(&same));
        assert_eq!(next.cell, first.cell + IVec3::new(-1, 1, 0));
        assert_eq!((next.last_cell, next.is_new), (first.cell, 0));

        let far = Vec3::new(0.0, 16.0 * 1.5, 0.0);
        assert_eq!(ProbeGrid::around(far, 1.5, Some(&first)).is_new, 1);
        assert_eq!(ProbeGrid::around(Vec3::ZERO, 2.0, Some(&first)).is_new, 1);
    }

    #[test]
    fn lamps_that_flicker_or_flash_beside_others_have_not_switched() {
        let pairs = [
            (10.0, 9.0),
            (10.0, 12.0),
            (0.0, 0.0),
            (0.0, 1.0),
            (10.0, 0.0),
        ];
        let switched = pairs.map(|(last, now)| have_switched(last, now));
        assert_eq!(switched, [false, false, false, true, true]);
    }

    /// The words one `struct` of a shader takes, of scalars and vectors alone.
    fn words_of(shader: &str, name: &str) -> u64 {
        let start = shader
            .find(&format!("struct {name}\n"))
            .expect("the struct");
        let fields = shader[start..].lines().skip(2);
        let fields = fields.take_while(|line| !line.starts_with("};"));
        let words = fields.map(|field| {
            let kind = field.split_whitespace().next().expect("a type");
            u64::from(
                kind.chars()
                    .last()
                    .and_then(|end| end.to_digit(10))
                    .unwrap_or(1),
            )
        });
        words.sum()
    }

    #[test]
    fn sizes_are_those_of_the_shaders() {
        const PROBES: &str =
            include_str!("../../../shaders/res/shaders/global_illumination/include/probes.hlsl");
        const STEPS: &str = include_str!(
            "../../../shaders/res/shaders/global_illumination/global_illumination_compute.hlsl"
        );
        let IVec3 { x, y, z } = GRID_SIZE;
        assert!(PROBES.contains(&format!("GRID_SIZE = int3({x}, {y}, {z});")));
        assert_eq!(words_of(PROBES, "Probe") * 4, PROBE_BYTES);
        assert_eq!(words_of(STEPS, "ProbeRay") * 4, RAY_BYTES);
    }
}
