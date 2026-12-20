//! What the post effects do to a picture made on the CPU.
//! # Responsibilities: compare every pixel with the effect's formula, or with a finer picture

// External crates
use pill_renderer_api::error::Result;
use pill_renderer_api::gpu::TextureFormat;
use pill_renderer_api::pass::{FrameContext, InitContext, Pass, PassIo, Target};
use pill_renderer_api::pipeline::{set_pipeline, Pipeline};
use pill_renderer_api::SurfaceId;
use pill_rendering::CameraComponent;
use pill_rendering_core::passes::*;

// Current crate
use crate::windowless_tests::{looking_from, spawn, Picture, Stage, SIZE};

type Pixel = fn(u32, u32) -> [u8; 3];

/// Fills a target with a picture, whose colours are as a display takes them.
struct PicturePass {
    output: Target,
    pixel: Pixel,
}

impl Pass for PicturePass {
    type Gpu = ();

    fn io(&self, io: &mut PassIo) {
        io.write(self.output);
    }

    fn init(&self, _ctx: &mut InitContext<'_>) -> Result<()> {
        Ok(())
    }

    fn draw(&mut self, _gpu: &mut (), frame: &mut FrameContext<'_>) -> Result<()> {
        let pixels: Vec<u8> = (0..SIZE.1)
            .flat_map(|y| (0..SIZE.0).map(move |x| (x, y)))
            .flat_map(|(x, y)| {
                let [red, green, blue] = (self.pixel)(x, y);
                [red, green, blue, 255]
            })
            .collect();
        frame.write_pixels(self.output, SIZE, &pixels)
    }
}

/// A picture after the pass that `add` puts between it and the surface.
fn picture_after(
    stage: &mut Stage,
    name: &str,
    pixel: Pixel,
    add: impl FnOnce(&mut Pipeline, Target, Target),
) -> Picture {
    let mut pipeline = Pipeline::new("post");
    let input = pipeline.target("input", TextureFormat::Rgba16Float);
    let surface = pipeline.surface();
    pipeline.pass(PicturePass {
        output: input,
        pixel,
    });
    add(&mut pipeline, input, surface);
    set_pipeline(stage.world(), pipeline).expect("a valid pipeline");
    let picture = stage.settled_picture(SurfaceId::PRIMARY);
    picture.save(name);
    picture
}

fn stage() -> Option<Stage> {
    let mut stage = Stage::new()?;
    let place = looking_from(glam::Vec3::new(0.0, 4.0, 5.0));
    spawn(stage.world(), place, CameraComponent::default());
    Some(stage)
}

fn light_of(level: u8) -> f32 {
    let shown = f32::from(level) / 255.0;
    if shown <= 0.040_45 {
        shown / 12.92
    } else {
        ((shown + 0.055) / 1.055).powf(2.4)
    }
}

fn level_of(light: f32) -> u8 {
    let light = light.clamp(0.0, 1.0);
    let shown = if light <= 0.003_130_8 {
        light * 12.92
    } else {
        1.055 * light.powf(1.0 / 2.4) - 0.055
    };
    (shown * 255.0).round() as u8
}

/// Reds from left to right, with a green and blue that change from top to bottom. None is so dark
/// that the rounding of a GPU's sRGB table shows once the exposure multiplies it.
fn colours(x: u32, y: u32) -> [u8; 3] {
    let (right, down) = (SIZE.0 - 1, SIZE.1 - 1);
    let parts = [(x, right), (y, down), (x * y, right * down)];
    parts.map(|(part, whole)| 40 + (part * 215 / whole) as u8)
}

/// What the curve makes of one colour, by its published formula.
fn shown(curve: TonemapCurve, light: [f32; 3]) -> [f32; 3] {
    match curve {
        TonemapCurve::PbrNeutral {
            highlight_start,
            highlight_desaturation,
        } => {
            let lowest = light[0].min(light[1]).min(light[2]);
            let offset = if lowest < 0.08 {
                lowest - 6.25 * lowest * lowest
            } else {
                0.04
            };
            let color = light.map(|channel| channel - offset);
            let peak = color[0].max(color[1]).max(color[2]);
            let start = highlight_start - 0.04;
            if peak < start {
                return color;
            }
            let room = 1.0 - start;
            let new_peak = 1.0 - room * room / (peak + room - start);
            let fade = 1.0 - 1.0 / (highlight_desaturation * (peak - new_peak) + 1.0);
            color.map(|channel| {
                let compressed = channel * new_peak / peak;
                compressed + (new_peak - compressed) * fade
            })
        }
        TonemapCurve::Reinhard { white_point } => light.map(|channel| {
            channel * (1.0 + channel / (white_point * white_point)) / (1.0 + channel)
        }),
        TonemapCurve::Lottes {
            contrast: a,
            shoulder: d,
            brightest,
            middle_in,
            middle_out,
        } => {
            let (white, middle) = (brightest.powf(a), middle_in.powf(a));
            let (white_d, middle_d) = (white.powf(d), middle.powf(d));
            let divisor = (white_d - middle_d) * middle_out;
            let b = (white * middle_out - middle) / divisor;
            let c = (white_d * middle - white * middle_d * middle_out) / divisor;
            let curve = |channel: f32| channel.powf(a) / (channel.powf(a * d) * b + c);
            assert!((curve(middle_in) - middle_out).abs() < 1e-4);
            assert!((curve(brightest) - 1.0).abs() < 1e-4);
            light.map(curve)
        }
    }
}

#[test]
fn every_tonemap_curve_shows_what_its_formula_says() {
    let Some(mut stage) = stage() else {
        return;
    };
    let curves = [
        ("neutral", TonemapCurve::default()),
        ("reinhard", TonemapCurve::Reinhard { white_point: 6.0 }),
        ("lottes", TonemapCurve::LOTTES),
    ];
    for (name, curve) in curves {
        for exposure in [0.0, 3.0] {
            let name = format!("tonemap_{name}_{exposure}");
            let picture = picture_after(&mut stage, &name, colours, |pipeline, lit, ldr| {
                pipeline.pass(TonemapPass {
                    inputs: TonemapInputs { lit },
                    outputs: TonemapOutputs { ldr },
                    settings: TonemapSettings { exposure, curve },
                });
            });
            let gain = exposure.exp2();
            for (x, y) in (0..SIZE.0).step_by(7).zip((0..SIZE.1).cycle().step_by(3)) {
                let light = colours(x, y).map(|level| light_of(level) * gain);
                let expected = shown(curve, light).map(level_of);
                let [red, green, blue, _] = picture.pixel(x, y);
                for (drawn, expected) in [red, green, blue].into_iter().zip(expected) {
                    assert!(
                        drawn.abs_diff(expected) <= 1,
                        "{name} at {x}, {y}: {drawn} for {expected}"
                    );
                }
            }
        }
    }
}

/// How much of a pixel lies under a line that falls by one for every five to the right.
fn under_line(x: f32, y: f32) -> bool {
    y > 100.0 + (x - 160.0) * 0.2
}

fn stairs(x: u32, y: u32) -> [u8; 3] {
    let is_under = under_line(x as f32 + 0.5, y as f32 + 0.5);
    [if is_under { 255 } else { 0 }; 3]
}

#[test]
fn fxaa_brings_a_slanted_edge_near_its_true_coverage() {
    let Some(mut stage) = stage() else {
        return;
    };
    let smooth = picture_after(&mut stage, "fxaa", stairs, |pipeline, ldr, smooth| {
        pipeline.pass(FxaaPass {
            inputs: FxaaInputs { ldr },
            outputs: FxaaOutputs { smooth },
            settings: FxaaSettings::default(),
        });
    });

    let (mut error_before, mut error_after) = (0.0, 0.0);
    for y in 0..SIZE.1 {
        // The search along the edge stops at the sides of the picture.
        for x in 20..SIZE.0 - 20 {
            let part = |index: u32| (index as f32 + 0.5) / 8.0;
            let parts = (0..64)
                .filter(|index| under_line(x as f32 + part(index % 8), y as f32 + part(index / 8)));
            let covered = parts.count() as f32 / 64.0;
            let (before, after) = (stairs(x, y)[0], smooth.pixel(x, y)[0]);
            error_before += (light_of(before) - covered).abs();
            error_after += (light_of(after) - covered).abs();
            let from_edge = (y as f32 + 0.5 - 100.0 - (x as f32 + 0.5 - 160.0) * 0.2).abs();
            if from_edge > 2.0 {
                assert_eq!(before, after, "at {x}, {y}");
            }
        }
    }
    assert!(
        error_after < error_before * 0.5,
        "{error_after} of {error_before}"
    );
}
