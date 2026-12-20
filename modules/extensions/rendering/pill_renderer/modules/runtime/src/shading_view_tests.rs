//! One part of the light at a time, looked up in the pixels of a small scene.
//! # Responsibilities: what each shading view shows, and what it leaves out

// External crates
use glam::Vec3;
use pill_engine::Handle;
use pill_renderer_api::pipeline::Pipeline;
use pill_rendering::{CameraComponent, Material, PointLightComponent, TransformComponent};
use pill_rendering_core::passes::*;
use pill_rendering_core::queries::{LampQuery, SceneQuery};

// Current crate
use crate::light_tests::cutout_material;
use crate::windowless_tests::{
    add, add_ambient_light, add_sun_overhead, build_scene, floor_mesh, level_of, looking_from,
    pbr_material, pixel_of, spawn, spawn_mesh, Picture, Stage,
};

const EYE: Vec3 = Vec3::new(0.0, 4.0, 5.0);

/// The meshes in one view, as linear light in the surface.
fn view_pipeline(view: ShadingView) -> Pipeline {
    let mut pipeline = Pipeline::new("view");
    let scene = pipeline.query(SceneQuery::default());
    let lamps = pipeline.query(LampQuery::default());
    let clusters = ClusterLightsOutputs::add(&mut pipeline);
    pipeline.pass(ClusterLightsPass {
        inputs: ClusterLightsInputs { lamps },
        outputs: clusters,
        settings: ClusterLightsSettings::default(),
    });
    let mut inputs = OpaqueInputs::new(scene);
    inputs.light.lamps = Some(clusters);
    let (color, depth) = (pipeline.surface(), pipeline.depth());
    pipeline.pass(ShadingViewPass {
        inputs,
        outputs: OpaqueOutputs { color, depth },
        settings: view,
    });
    pipeline
}

/// A floor with a material of this colour, without any light.
fn floor_stage(color: [f32; 3]) -> Option<Stage> {
    let mut stage = Stage::new()?;
    let world = stage.world();
    let floor = add(world, floor_mesh());
    let material = pbr_material(world, color, 1.0, 0.0, [0.5; 3]);
    let material = add(world, material);
    spawn_mesh(world, Vec3::ZERO, floor, material);
    spawn(world, looking_from(EYE), CameraComponent::default());
    Some(stage)
}

fn color_at(picture: &Picture, point: Vec3) -> [u8; 3] {
    let at = pixel_of(looking_from(EYE), point);
    let [red, green, blue, _] = picture.pixel(at.x as u32, at.y as u32);
    [red, green, blue]
}

/// Linear light as the levels of an sRGB picture.
fn levels(light: [f32; 3]) -> [u8; 3] {
    light.map(level_of)
}

fn is_near(found: [u8; 3], expected: [u8; 3]) -> bool {
    (0..3).all(|part| found[part].abs_diff(expected[part]) <= 2)
}

#[test]
fn lighting_shows_light_and_no_material() {
    let part = 1.0 / std::f32::consts::PI;
    for color in [[0.8, 0.1, 0.1], [0.1, 0.1, 0.8]] {
        let Some(mut stage) = floor_stage(color) else {
            return;
        };
        let dark = stage.picture_of("view_dark", view_pipeline(ShadingView::Lighting));
        assert_eq!(color_at(&dark, Vec3::ZERO), [0; 3]);
        add_sun_overhead(&mut stage, false);
        for view in [ShadingView::Lighting, ShadingView::DetailLighting] {
            let lit = stage.picture_of("view_lighting", view_pipeline(view));
            let found = color_at(&lit, Vec3::ZERO);
            assert!(is_near(found, levels([part; 3])), "{found:?} in {view:?}");
        }
    }
}

#[test]
fn normal_maps_show_in_detail_lighting_alone() {
    let Some(mut stage) = Stage::new() else {
        return;
    };
    build_scene(stage.world());
    let smooth = stage.picture_of("view_smooth", view_pipeline(ShadingView::Lighting));
    let detail = stage.picture_of("view_detail", view_pipeline(ShadingView::DetailLighting));
    // The floor is what has bumps, and the top of the picture shows none of it.
    let changed = smooth.different_pixels(&detail);
    assert!(changed > 1000, "{changed} pixels");
    for x in (0..320).step_by(20) {
        assert_eq!(smooth.pixel(x, 10), detail.pixel(x, 10));
    }
}

#[test]
fn unlit_shows_the_base_colour_without_light() {
    let color = [0.8, 0.2, 0.05];
    let Some(mut stage) = floor_stage(color) else {
        return;
    };
    let unlit = stage.picture_of("view_unlit", view_pipeline(ShadingView::Unlit));
    let found = color_at(&unlit, Vec3::ZERO);
    assert!(is_near(found, levels(color)), "{found:?}");
}

#[test]
fn bounced_shows_light_from_all_around_alone() {
    let Some(mut stage) = floor_stage([1.0, 0.5, 0.25]) else {
        return;
    };
    add_sun_overhead(&mut stage, false);
    let sun_alone = stage.picture_of("view_bounced_sun", view_pipeline(ShadingView::Bounced));
    assert_eq!(color_at(&sun_alone, Vec3::ZERO), [0; 3]);
    add_ambient_light(&mut stage, 1.0);
    let both = stage.picture_of("view_bounced", view_pipeline(ShadingView::Bounced));
    let found = color_at(&both, Vec3::ZERO);
    // What the surface mirrors of it, some hundredths, is not in this view.
    let most = levels([1.0, 0.5, 0.25]);
    let parts_fit = (0..3).all(|part| (1..12).contains(&most[part].saturating_sub(found[part])));
    assert!(parts_fit, "{found:?} of {most:?}");
}

#[test]
fn lamp_count_goes_from_black_over_blue_to_red() {
    for (count, expected) in [
        (0, [0.0; 3]),
        (1, [0.05, 0.1125, 0.9875]),
        (40, [1.0, 0.05, 0.05]),
    ] {
        let Some(mut stage) = floor_stage([0.8; 3]) else {
            return;
        };
        for _ in 0..count {
            let lamp = PointLightComponent {
                color: [1.0; 3],
                intensity: 1.0,
                range: 1.0,
                casts_shadows: false,
            };
            let above = TransformComponent {
                translation: [0.0, 0.5, 0.0],
                ..Default::default()
            };
            spawn(stage.world(), above, lamp);
        }
        let picture = stage.picture_of("view_lamps", view_pipeline(ShadingView::LampCount));
        let found = color_at(&picture, Vec3::ZERO);
        let expected = if count == 0 { [0; 3] } else { levels(expected) };
        assert!(is_near(found, expected), "{found:?} for {count} lamps");
        // Nowhere near the lamps.
        let far = color_at(&picture, Vec3::new(-3.5, 0.0, 3.0));
        assert_eq!(far, [0; 3], "{count} lamps");
    }
}

#[test]
fn holes_of_a_material_are_holes_in_every_view() {
    let Some(mut stage) = floor_stage([0.8; 3]) else {
        return;
    };
    add_sun_overhead(&mut stage, false);
    add_ambient_light(&mut stage, 1.0);
    let empty = ShadingView::ALL.map(|view| stage.picture_of("view_empty", view_pipeline(view)));
    let card = add(stage.world(), floor_mesh());
    let with_holes: Handle<Material> = cutout_material(&mut stage, 0.5, 1.0);
    spawn_mesh(stage.world(), Vec3::Y, card, with_holes);
    for (view, empty) in ShadingView::ALL.into_iter().zip(&empty) {
        let picture = stage.picture_of("view_holes", view_pipeline(view));
        let [hole, solid] = [-0.75, 0.75].map(|x| Vec3::new(x, 1.0, 0.5));
        assert_eq!(color_at(&picture, hole), color_at(empty, hole), "{view:?}");
        let covers = color_at(&picture, solid) != color_at(empty, solid);
        assert_eq!(
            covers,
            view == ShadingView::Unlit || view == ShadingView::Bounced,
            "{view:?}"
        );
    }
}
