//! # Responsibilities
//! - Tests history and filter on made-up traced light, so no ray tracing GPU is needed.

// Standard library
use std::sync::{Arc, Mutex};

// External crates
use glam::Quat;
use pill_engine::AssetManager;
use pill_renderer_api::editor::GBufferDebugView;
use pill_renderer_api::pass::{FrameContext, InitContext, Pass, PassIo, PixelBuffer};
use pill_renderer_api::pipeline::{set_pipeline, Pipeline};
use pill_renderer_api::{PillRenderer, SurfaceId};
use pill_rendering::{CameraComponent, TransformComponent};

// Current crate
use super::filter_pass::FilterPass;
use super::gbuffer::{
    encode_normal, pack_half_pair, pack_role_pixel, unpack_role_pixel, GBufferPackGpu,
    PackedGBuffer,
};
use super::signal::read_back;
use super::temporal_pass::{
    DenoisedSignal, SignalKind, TemporalPass, HISTORY_BYTES_PER_PIXEL, LENGTHS_BYTES_PER_PIXEL,
};
use crate::error::Result;
use crate::light_pipeline::{light_pipeline, LightOptions, TracedRoles};
use crate::renderer::Renderer;
use crate::windowless_tests::{build_scene, Stage, SIZE};

const LIGHT: [f32; 4] = [0.25, 0.5, 1.5, 0.75];

/// A rough wall ten units away that does not move, lit the same everywhere.
struct KnownLight {
    gbuffer: PackedGBuffer,
    signals: Vec<DenoisedSignal>,
}

impl Pass for KnownLight {
    type Gpu = ();

    fn name(&self) -> &str {
        "test.known_light"
    }

    fn io(&self, io: &mut PassIo) {
        for signal in &self.signals {
            io.write(signal.raw);
        }
        io.write(self.gbuffer.geometry);
        io.write(self.gbuffer.surface);
        io.write(self.gbuffer.previous);
    }

    fn init(&self, _ctx: &mut InitContext<'_>) -> Result<()> {
        Ok(())
    }

    fn draw(&mut self, _gpu: &mut (), frame: &mut FrameContext<'_>) -> Result<()> {
        let (width, height) = frame.view().size;
        let pixels = (width * height) as usize;
        let (distance, normal) = (10.0_f32.to_bits(), encode_normal([0.0, 0.0, 1.0]));
        let mut fill = |buffer: PixelBuffer, pixel: &[u32]| {
            let words = pixel.repeat(pixels);
            let buffer = frame.buffer(buffer)?;
            frame
                .gpu
                .write_buffer(buffer, 0, bytemuck::cast_slice(&words));
            Result::Ok(())
        };
        let (rough, still) = (pack_half_pair(1.0, 0.0), pack_half_pair(0.0, 0.0));
        fill(self.gbuffer.geometry, &[normal, normal])?;
        fill(self.gbuffer.surface, &[distance, 0, rough, still])?;
        fill(self.gbuffer.previous, &[distance, normal])?;
        for signal in &self.signals {
            fill(signal.raw, &pack_role_pixel(LIGHT))?;
        }
        Ok(())
    }
}

/// What the lit shaders would read of each signal, then the history lengths.
type Seen = Arc<Mutex<(Vec<Vec<[u32; 2]>>, Vec<u32>)>>;

struct Probe {
    signals: Vec<DenoisedSignal>,
    lengths: PixelBuffer,
    seen: Seen,
}

impl Pass for Probe {
    type Gpu = ();

    fn name(&self) -> &str {
        "test.probe"
    }

    fn io(&self, io: &mut PassIo) {
        for signal in &self.signals {
            io.read(signal.raw);
        }
        io.read(self.lengths);
    }

    fn init(&self, _ctx: &mut InitContext<'_>) -> Result<()> {
        Ok(())
    }

    /// The frame is not submitted yet, so this sees the frame before.
    fn draw(&mut self, _gpu: &mut (), frame: &mut FrameContext<'_>) -> Result<()> {
        let mut lights = Vec::new();
        for signal in &self.signals {
            lights.push(read_back(frame, &[signal.raw], |buffers| {
                bytemuck::cast_slice(buffers[0]).to_vec()
            })?);
        }
        let last = frame.last_buffer(self.lengths)?;
        let renderer = crate::passes::renderer(frame.gpu)?;
        let state = &renderer.state;
        let lengths = renderer
            .objects
            .buffer(&state.renderer_resource_storage, last);
        let lengths = lengths.expect("a history buffer");
        let lengths = crate::gpu::readback::read_buffers_blocking(
            &state.device,
            &state.queue,
            "lengths",
            &[(lengths, lengths.size())],
            |buffers| bytemuck::cast_slice(buffers[0]).to_vec(),
        );
        *self.seen.lock().expect("no panic") = (lights, lengths.expect("readable"));
        Ok(())
    }
}

fn denoised_stage() -> Option<(Stage, Seen)> {
    let mut stage = Stage::new()?;
    build_scene(stage.world());
    let device = stage.renderer.state.device.clone();
    let seen = Seen::default();
    let probed = seen.clone();
    let denoise = move |_: &AssetManager| {
        let mut pipeline = Pipeline::new("denoise");
        let gbuffer = PackedGBuffer::add(&mut pipeline);
        let kinds = [
            SignalKind::Shadow,
            SignalKind::Indirect,
            SignalKind::Reflection,
        ];
        let signals = kinds.map(|kind| DenoisedSignal {
            kind,
            raw: pipeline.pixel_buffer("raw", 8),
            history: pipeline.history_buffer("history", HISTORY_BYTES_PER_PIXEL),
        });
        let signals = signals.to_vec();
        let lengths = pipeline.history_buffer("lengths", LENGTHS_BYTES_PER_PIXEL);
        let temporal = TemporalPass::new(&device, gbuffer, signals.clone(), lengths, false);
        let filter = FilterPass::new(&device, gbuffer, signals.clone(), lengths);
        pipeline.pass(KnownLight {
            gbuffer,
            signals: signals.clone(),
        });
        pipeline.pass(temporal);
        pipeline.pass(filter);
        pipeline.pass(Probe {
            signals,
            lengths,
            seen: probed.clone(),
        });
        pipeline
    };
    set_pipeline(stage.world(), denoise).expect("every pass reads what is written");
    Some((stage, seen))
}

/// How many frames the indirect history of every pixel covers, when all agree.
fn indirect_length(seen: &Seen) -> u32 {
    let (_, lengths) = &*seen.lock().expect("no panic");
    let first = lengths[0];
    assert!(lengths.iter().all(|word| *word == first));
    (first >> 8) & 0xFF
}

#[test]
fn still_light_stays_the_same_and_its_history_grows() {
    let Some((mut stage, seen)) = denoised_stage() else {
        return;
    };
    for _ in 0..6 {
        stage.draw();
    }
    assert_eq!(indirect_length(&seen), 5);
    let (lights, _) = &*seen.lock().expect("no panic");
    for light in lights {
        assert_eq!(light.len(), (SIZE.0 * SIZE.1) as usize);
        for pixel in light {
            for (value, expected) in unpack_role_pixel(*pixel).iter().zip(LIGHT) {
                assert!((value - expected).abs() < 0.01, "{value} is not {expected}");
            }
        }
    }
}

#[test]
fn a_camera_cut_or_a_new_size_starts_the_history_again() {
    let Some((mut stage, seen)) = denoised_stage() else {
        return;
    };
    for _ in 0..4 {
        stage.draw();
    }
    assert_eq!(indirect_length(&seen), 3);

    let world = stage.world();
    let mut cameras = world.live_entities();
    cameras.retain(|entity| world.get_component::<CameraComponent>(*entity).is_some());
    let transform = world.get_component_mut::<TransformComponent>(cameras[0]);
    let transform = transform.expect("a camera stands somewhere");
    let turned = Quat::from_rotation_y(2.0) * Quat::from_array(transform.rotation);
    transform.rotation = turned.to_array();
    stage.draw();
    stage.draw();
    assert_eq!(indirect_length(&seen), 1);

    stage.draw();
    stage.draw();
    assert_eq!(indirect_length(&seen), 3);
    stage.renderer.resize_surface(SurfaceId::PRIMARY, 200, 120);
    stage.draw();
    stage.draw();
    assert_eq!(indirect_length(&seen), 1);
}

#[test]
fn any_set_of_signals_makes_a_pipeline_that_reads_only_what_it_wrote() {
    let Ok(renderer) = Renderer::without_window(SIZE) else {
        return;
    };
    for on in 0..8 {
        let roles = TracedRoles {
            shadow: on & 1 != 0,
            reflection: on & 2 != 0,
            indirect: on & 4 != 0,
        };
        for view in [None, Some(GBufferDebugView::History)] {
            let options = LightOptions {
                roles,
                view,
                forces_prepass: true,
            };
            let pipeline = light_pipeline(&renderer.state, options, TracedRoles::default());
            pipeline
                .expect("its shaders compile")
                .pipeline
                .check()
                .expect("sound");
        }
    }
}

#[test]
fn the_pack_shader_compiles() {
    let Some((device, _queue)) = crate::gpu::windowless_device() else {
        return;
    };
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    GBufferPackGpu::new(&device).expect("its bindings are declared");
    let refused = pill_core::platform::futures::block_on(scope.pop());
    assert!(refused.is_none(), "{refused:?}");
}
