//! What the post effects do to a picture made on the CPU.
//! # Responsibilities: compare every pixel with the effect's formula, or with a finer picture

// Standard library
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

// External crates
use pill_renderer_api::error::Result;
use pill_renderer_api::gpu::TextureFormat;
use pill_renderer_api::pass::{FrameContext, InitContext, Pass, PassIo, Target};
use pill_renderer_api::pipeline::{set_pipeline, Pipeline};
use pill_renderer_api::{PillRenderer, SurfaceId};
use pill_rendering::CameraComponent;
use pill_rendering_core::passes::*;

// Current crate
use crate::windowless_tests::{level_of, light_of, looking_from, spawn, Picture, Stage, SIZE};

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
    stage.picture_of(name, pipeline)
}

fn stage() -> Option<Stage> {
    let mut stage = Stage::new()?;
    let place = looking_from(glam::Vec3::new(0.0, 4.0, 5.0));
    spawn(stage.world(), place, CameraComponent::default());
    Some(stage)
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
                    inputs: TonemapInputs {
                        lit,
                        exposure: None,
                    },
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

/// The red light of all pixels together.
fn light_in(picture: &Picture) -> f32 {
    let places = (0..SIZE.1).flat_map(|y| (0..SIZE.0).map(move |x| (x, y)));
    places.map(|(x, y)| light_of(picture.pixel(x, y)[0])).sum()
}

/// A picture as an eye with these settings gets used to it, with bloom in between or not.
fn exposed_pipeline(pixel: Pixel, blooms: bool, settings: ExposureSettings) -> Pipeline {
    let mut pipeline = Pipeline::new("exposed");
    let hdr = pipeline.target("input", TextureFormat::Rgba16Float);
    let mut lit = hdr;
    let ldr = pipeline.surface();
    pipeline.pass(PicturePass { output: hdr, pixel });
    if blooms {
        lit = pipeline.target("lit", TextureFormat::Rgba16Float);
        pipeline.pass(BloomPass {
            inputs: BloomInputs { hdr },
            outputs: BloomOutputs { lit },
            settings: BloomSettings::default(),
        });
    }
    let exposure = ExposureOutputs::add(&mut pipeline);
    pipeline.pass(ExposurePass {
        inputs: ExposureInputs { lit },
        outputs: exposure,
        settings,
    });
    pipeline.pass(TonemapPass {
        inputs: TonemapInputs {
            lit,
            exposure: Some(exposure),
        },
        outputs: TonemapOutputs { ldr },
        settings: TonemapSettings {
            exposure: 0.0,
            curve: TonemapCurve::Reinhard { white_point: 0.0 },
        },
    });
    pipeline
}

#[test]
fn exposure_brings_dark_and_bright_pictures_to_one_level() {
    static LEVEL: AtomicU8 = AtomicU8::new(0);
    let Some(mut stage) = stage() else {
        return;
    };
    let settings = ExposureSettings {
        speed_to_bright: 4.0,
        speed_to_dark: 4.0,
        ..Default::default()
    };
    let pipeline = || exposed_pipeline(|_, _| [LEVEL.load(Ordering::Relaxed); 3], false, settings);
    let wanted = level_of(0.18 / 1.18);
    let shown = |picture: &Picture| picture.pixel(160, 100)[0];
    // The first frame starts at the light it finds.
    for level in [40, 200] {
        LEVEL.store(level, Ordering::Relaxed);
        set_pipeline(stage.world(), pipeline()).expect("a valid pipeline");
        let first = stage.settled_picture(SurfaceId::PRIMARY);
        assert!(shown(&first).abs_diff(wanted) <= 1, "{}", shown(&first));
    }

    LEVEL.store(40, Ordering::Relaxed);
    let mut levels = Vec::new();
    while levels
        .last()
        .is_none_or(|last: &u8| last.abs_diff(wanted) > 1)
        && levels.len() < 2000
    {
        stage.draw();
        levels.push(shown(&stage.picture(SurfaceId::PRIMARY)));
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(levels[0] < wanted - 10, "{levels:?}");
    assert!(levels.is_sorted(), "{levels:?}");
    assert!(levels.len() < 2000, "{levels:?}");
}

#[test]
fn eye_stays_used_to_the_dark_through_a_resize() {
    static LEVEL: AtomicU8 = AtomicU8::new(40);
    let Some(mut stage) = stage() else {
        return;
    };
    let settings = ExposureSettings {
        speed_to_bright: 0.0,
        speed_to_dark: 0.0,
        ..Default::default()
    };
    let pixel = |_, _| [LEVEL.load(Ordering::Relaxed); 3];
    let dark = stage.picture_of("eye_dark", exposed_pipeline(pixel, false, settings));
    LEVEL.store(200, Ordering::Relaxed);
    let (width, height) = (SIZE.0 + 40, SIZE.1 + 20);
    stage
        .renderer
        .resize_surface(SurfaceId::PRIMARY, width, height);
    let bright = stage.settled_picture(SurfaceId::PRIMARY);
    assert!(bright.pixel(160, 100)[0] > dark.pixel(160, 100)[0] + 50);
}

#[test]
fn exposure_starts_at_the_first_picture_that_no_pass_is_missing_from() {
    let Some(mut stage) = stage() else {
        return;
    };
    let pipeline = |blooms| exposed_pipeline(|_, _| [40; 3], blooms, ExposureSettings::default());
    set_pipeline(stage.world(), pipeline(false)).expect("a valid pipeline");
    let wanted = stage.settled_picture(SurfaceId::PRIMARY);

    set_pipeline(stage.world(), pipeline(true)).expect("a valid pipeline");
    let mut incomplete_frames = 0;
    loop {
        stage.draw();
        if stage.renderer.skipped_passes(SurfaceId::PRIMARY).is_empty() {
            break;
        }
        incomplete_frames += 1;
    }
    let first = stage.picture(SurfaceId::PRIMARY);
    assert!(incomplete_frames > 0);
    assert!(first.farthest_level(&wanted) <= 1);
}

fn sharpened(stage: &mut Stage, name: &str, pixel: Pixel, strength: f32) -> Picture {
    picture_after(stage, name, pixel, |pipeline, ldr, sharp| {
        pipeline.pass(SharpenPass {
            inputs: SharpenInputs { ldr },
            outputs: SharpenOutputs { sharp },
            settings: SharpenSettings { strength },
        });
    })
}

/// A step from dark to bright in the middle.
fn step(x: u32, _: u32) -> [u8; 3] {
    [if x < SIZE.0 / 2 { 90 } else { 160 }; 3]
}

#[test]
fn sharpening_widens_the_step_at_an_edge_alone() {
    let Some(mut stage) = stage() else {
        return;
    };
    let still = sharpened(&mut stage, "sharpen_0", step, 0.0);
    let sharp = sharpened(&mut stage, "sharpen_1", step, 1.0);
    let middle = SIZE.0 / 2;
    for x in 0..SIZE.0 {
        let (before, after) = (step(x, 0)[0], sharp.pixel(x, 50)[0]);
        assert_eq!(still.pixel(x, 50)[0], before);
        if x == middle - 1 {
            assert!(after < before - 5, "{after}");
        } else if x == middle {
            assert!(after > before + 5, "{after}");
        } else {
            assert!(after.abs_diff(before) <= 1, "{after} at {x}");
        }
    }
}

fn bloomed(stage: &mut Stage, name: &str, pixel: Pixel, levels: u32) -> Picture {
    picture_after(stage, name, pixel, |pipeline, hdr, lit| {
        pipeline.pass(BloomPass {
            inputs: BloomInputs { hdr },
            outputs: BloomOutputs { lit },
            settings: BloomSettings {
                strength: 1.0,
                levels,
                ..Default::default()
            },
        });
    })
}

/// A bright square of 16 by 16 in the middle.
fn lit_square(x: u32, y: u32) -> [u8; 3] {
    let is_in = x.abs_diff(SIZE.0 / 2) < 8 && y.abs_diff(SIZE.1 / 2) < 8;
    [if is_in { 255 } else { 0 }; 3]
}

#[test]
fn bloom_spreads_farther_with_each_level_and_adds_no_light() {
    let Some(mut stage) = stage() else {
        return;
    };
    let flat = bloomed(&mut stage, "bloom_flat", |_, _| [120; 3], 5);
    for (x, y) in [(0, 0), (160, 100), (319, 199), (3, 150)] {
        assert!(flat.pixel(x, y)[0].abs_diff(120) <= 1);
    }
    let reach = |picture: &Picture| {
        let lit = (0..SIZE.0).filter(|x| picture.pixel(*x, SIZE.1 / 2)[0] > 3);
        lit.count()
    };
    let mut reaches = Vec::new();
    for levels in 1..=5 {
        let name = format!("bloom_{levels}");
        let picture = bloomed(&mut stage, &name, lit_square, levels);
        // The square of 15 by 15 pixels gave 225.
        let light = light_in(&picture);
        assert!((180.0..240.0).contains(&light), "{light} at {levels}");
        reaches.push(reach(&picture));
    }
    assert!(reaches.is_sorted_by(|one, next| one < next), "{reaches:?}");
}

fn through_lens(stage: &mut Stage, name: &str, pixel: Pixel, settings: LensSettings) -> Picture {
    picture_after(stage, name, pixel, |pipeline, ldr, color| {
        pipeline.pass(LensPass {
            inputs: LensInputs { ldr },
            outputs: LensOutputs { color },
            settings,
        });
    })
}

#[test]
fn grain_keeps_the_average_and_moves() {
    let Some(mut stage) = stage() else {
        return;
    };
    for (frames_per_second, moves) in [(0.0, false), (1000.0, true)] {
        let settings = LensSettings {
            grain_amplitude: 0.3,
            grain_frames_per_second: frames_per_second,
            ..Default::default()
        };
        let name = format!("grain_{frames_per_second}");
        let grainy = through_lens(&mut stage, &name, |_, _| [128; 3], settings);
        let share = light_in(&grainy) / (light_of(128) * (SIZE.0 * SIZE.1) as f32);
        assert!((share - 1.0).abs() < 0.01, "{share}");
        let spread = (0..SIZE.0)
            .map(|x| grainy.pixel(x, 9)[0].abs_diff(128))
            .max();
        assert!(spread > Some(8), "{spread:?}");
        std::thread::sleep(Duration::from_millis(5));
        stage.draw();
        let next = stage.picture(SurfaceId::PRIMARY);
        assert_eq!(next.different_pixels(&grainy) > 1000, moves);
    }
}

#[test]
fn grade_of_the_default_ramp_keeps_dark_below_bright() {
    let Some(mut stage) = stage() else {
        return;
    };
    let settings = LensSettings {
        grade_mix: 1.0,
        ..Default::default()
    };
    let graded = through_lens(&mut stage, "grade", step, settings);
    let light = light_of(160);
    let expected = level_of(light * light * (3.0 - 2.0 * light));
    assert!(graded.pixel(300, 50)[0].abs_diff(expected) <= 1);
    assert!(graded.pixel(20, 50)[0] < graded.pixel(300, 50)[0]);

    let inverted = LensSettings {
        grade_from: 1.0,
        grade_to: 0.0,
        ..settings
    };
    let inverted = through_lens(&mut stage, "grade_inverted", step, inverted);
    assert!(inverted.pixel(20, 50)[0] > inverted.pixel(300, 50)[0]);
}

#[test]
fn colours_split_alike_at_one_distance_from_the_middle() {
    let Some(mut stage) = stage() else {
        return;
    };
    // Where red shows is told by a picture whose level rises along one axis.
    let settings = LensSettings {
        chromatic_aberration: 0.05,
        ..Default::default()
    };
    let across: Pixel = |x, _| [(x / 2) as u8; 3];
    let down: Pixel = |_, y| [y as u8; 3];
    let split = |picture: &Picture, x: u32, y: u32| {
        let [red, _, blue, _] = picture.pixel(x, y);
        f32::from(blue) - f32::from(red)
    };
    let across = through_lens(&mut stage, "split_across", across, settings);
    let down = through_lens(&mut stage, "split_down", down, settings);
    assert!(split(&across, 160, 100).abs() <= 1.0);
    let (right, below) = (split(&across, 250, 100) * 2.0, split(&down, 160, 190));
    assert!(
        right > 3.0 && (right - below).abs() <= 2.0,
        "{right} {below}"
    );
}
