//! The engine's own passes against pass files with the same shaders.
//! # Responsibilities: draw one scene both ways and compare all pixels; edit files mid-run

// External crates
use glam::Vec3;
use pill_engine::common_components::TransformComponent;
use pill_engine::{AssetManager, Handle, World};
use pill_renderer_api::editor::{GBufferDebugView, SceneGrid, SelectionOutlines};
use pill_renderer_api::pipeline::{clear_pipeline, set_pipeline, Pipeline};
use pill_renderer_api::{
    AppendPass, DebugDraw, DebugLifetime, DebugStyle, PassSurfaces, PillRenderer, SurfaceCameras,
    SurfaceId, DEPTH_INPUT,
};
use pill_rendering::{
    Material, MaterialParameter, MeshRendererComponent, PassKind, PassTarget, PipelinePass,
    PostProcessProfile, PostProcessingComponent, RenderPass, RenderingPipeline, Shader,
    ShaderParameterSlot, ShaderParameterType, ShaderTextureKind, ShaderTextureSlot, Texture,
    TextureType,
};
use pill_rendering_core::passes::*;
use pill_rendering_core::queries::SceneQuery;
use pill_rendering_shaders::pipelines::{pbr_pipeline, post_processing, sky};

// Current crate
use crate::resources::RenderingManager;
use crate::windowless_tests::{
    build_scene, show_on_second_surface, spawn_mesh, Picture, Stage, SECOND, SECOND_SIZE,
};

/// Opaque and sky, both straight to the surface.
fn lit_pipeline() -> Pipeline {
    lit_pipeline_around(Vec::new())
}

/// Opaque, then `middle`, then sky, all straight to the surface.
fn lit_pipeline_around(middle: Vec<AppendPass>) -> Pipeline {
    let mut pipeline = Pipeline::new("lit");
    let scene = pipeline.shared_query::<SceneQuery>();
    let (color, depth) = (pipeline.surface(), pipeline.depth());
    pipeline.pass(OpaquePass {
        inputs: OpaqueInputs { scene },
        outputs: OpaqueOutputs { color, depth },
    });
    if !middle.is_empty() {
        FilePasses::add(&mut pipeline, middle);
    }
    pipeline.pass(SkyPass {
        inputs: SkyInputs { depth },
        outputs: SkyOutputs { color },
    });
    pipeline
}

/// Opaque and sky as pass files.
fn lit_files(assets: &mut AssetManager) -> [Handle<RenderPass>; 2] {
    let shader = |guid| assets.handle_by_guid::<Shader>(guid).expect("installed");
    let opaque = RenderPass::new("test.opaque")
        .with_shader(shader(pbr_pipeline::SHADER_GUID))
        .with_kind(PassKind::Geometry)
        .with_target(PassTarget::Surface);
    let sky = sky::sky_pass("test.sky", PassTarget::Surface, 1)
        .with_shader(shader(sky::EQUIRECT_SHADER_GUID));
    [assets.add(opaque), assets.add(sky)]
}

fn pipeline_of(
    assets: &mut AssetManager,
    passes: &[Handle<RenderPass>],
) -> Handle<RenderingPipeline> {
    let mut files = RenderingPipeline::new();
    for pass in passes {
        files.add_pass(*pass);
    }
    assets.add(files)
}

fn install_lit_files(stage: &mut Stage) {
    let world = stage.world();
    let assets = world.get_resource_mut::<AssetManager>().expect("a store");
    let files = lit_files(assets);
    let files = pipeline_of(assets, &files);
    draw_with_files(stage, files);
}

/// The whole default picture as pass files.
fn pbr_files(assets: &mut AssetManager) -> Handle<RenderingPipeline> {
    use post_processing as post;

    let file = |name: &str, shader, kind, target: &str, order| {
        let target = match target {
            "surface" => PassTarget::Surface,
            target => PassTarget::Offscreen(target.to_owned()),
        };
        RenderPass::new(format!("test.{name}"))
            .with_shader(shader)
            .with_kind(kind)
            .with_target(target)
            .with_order(order)
    };
    let shader = |guid| assets.handle_by_guid::<Shader>(guid).expect("installed");
    let lit = shader(pbr_pipeline::SHADER_GUID);
    let panorama = shader(sky::EQUIRECT_SHADER_GUID);
    let mut passes = vec![
        file("opaque", lit, PassKind::Geometry, "hdr", 0),
        file("sky", panorama, PassKind::Sky, "hdr", 0).with_depth_write(false),
    ];
    type Step<'a> = (&'a str, &'a [(&'a str, &'a str)], &'a str);
    let hdr_and_bloom = [("hdr", "hdr"), ("bloom", "bloom")];
    let fullscreen: [Step<'_>; 4] = [
        (post::BLOOM_PREFILTER_MATERIAL, &hdr_and_bloom[..1], "bloom"),
        (post::BLOOM_COMPOSITE_MATERIAL, &hdr_and_bloom, "lit"),
        (post::TONEMAP_MATERIAL, &[("hdr", "lit")], "ldr"),
        (post::LENS_MATERIAL, &[("source", "ldr")], "surface"),
    ];
    for (order, (material, inputs, target)) in (1..).zip(fullscreen) {
        let look = assets.get_by_name::<Material>(material);
        let look = look.expect("installed");
        let mut pass = file(material, look.shader, PassKind::Fullscreen, target, order);
        pass.parameters = look.parameters.clone();
        for (slot, source) in inputs {
            pass = pass.with_input(*slot, *source);
        }
        passes.push(pass);
    }
    passes[2].settings.target_scale = 2;
    let size = GRAIN_TILE_SIZE;
    let grain = Texture::from_rgba(
        "test.grain",
        TextureType::Color,
        grain_tile().to_vec(),
        size,
        size,
    );
    let grain = assets.add(grain.expect("a square tile"));
    passes[5].textures.insert("grain".to_owned(), grain);

    let passes: Vec<_> = passes.into_iter().map(|pass| assets.add(pass)).collect();
    pipeline_of(assets, &passes)
}

fn draw_with_files(stage: &mut Stage, files: Handle<RenderingPipeline>) {
    let world = stage.world();
    clear_pipeline(world);
    world
        .get_resource_mut::<RenderingManager>()
        .expect("registered")
        .set_pipeline(files);
}

const DEPTH_TINT: &str = "test.depth_tint";

/// Compiling runs beside the other tests' compiles, so this is far more than one takes.
const LONGEST_COMPILE: std::time::Duration = std::time::Duration::from_secs(30);

/// A tint by depth, blended over what is already there.
fn depth_tint_shader(assets: &AssetManager) -> Shader {
    let fragment = "
        struct Material { tint : vec4<f32> };
        @group(2) @binding(0) var<uniform> material : Material;
        @group(3) @binding(0) var depth_texture : texture_depth_2d;
        @group(3) @binding(1) var depth_sampler : sampler;
        @fragment
        fn fs_main(@location(0) at : vec2<f32>) -> @location(0) vec4<f32> {
            let depth = textureSample(depth_texture, depth_sampler, at);
            return vec4<f32>(material.tint.rgb * fract(depth * 40.0), 0.5);
        }";
    let fullscreen = assets
        .iter::<Shader>()
        .find(|shader| shader.name.ends_with("tonemap_fragment.hlsl"));
    let vertex = fullscreen.expect("installed").vertex_wgsl.clone();
    Shader::new(DEPTH_TINT)
        .with_wgsl(vertex, fragment)
        .with_parameter_slots([ShaderParameterSlot::new("tint", ShaderParameterType::Color)])
        .with_texture_slots([ShaderTextureSlot::new(
            "depth",
            ShaderTextureKind::Depth,
            (0, 1),
        )])
        .build()
        .expect("both stages set")
}

fn depth_tint_file(assets: &mut AssetManager) -> Handle<RenderPass> {
    let shader = depth_tint_shader(assets);
    let shader = assets.add_named(DEPTH_TINT, shader).expect("a free name");
    let tint = RenderPass::new(DEPTH_TINT)
        .with_shader(shader)
        .with_kind(PassKind::Fullscreen)
        .with_target(PassTarget::Surface)
        .with_input("depth", DEPTH_INPUT)
        .with_parameter("tint", MaterialParameter::Color([0.9, 0.2, 0.6]))
        .with_blend(true);
    assets.add_named(DEPTH_TINT, tint).expect("a free name")
}

/// Appends the tint after every picture on the editor's surfaces.
fn append_depth_tint(stage: &mut Stage) {
    let world = stage.world();
    let assets = world.get_resource_mut::<AssetManager>().expect("a store");
    let tint = depth_tint_file(assets);
    let files = pipeline_of(assets, &[tint]);
    world
        .get_resource_mut::<RenderingManager>()
        .expect("registered")
        .set_append_pipeline("test", files, PassSurfaces::EditorViews, 0);
}

/// Outlines two meshes and draws the grid, lines in front of and behind things, and a label.
fn draw_editor_marks(world: &mut World) {
    let mut meshes = world.live_entities();
    meshes.retain(|entity| {
        world
            .get_component::<MeshRendererComponent>(*entity)
            .is_some()
    });
    world.insert_resource(SelectionOutlines {
        entities: vec![meshes[3], meshes[8]],
        ..SelectionOutlines::default()
    });
    let cameras = world.get_resource_mut::<SurfaceCameras>();
    cameras.expect("a second surface").grid = SceneGrid {
        enabled: true,
        cell_size: 0.5,
    };
    let mut debug = DebugDraw::new(true);
    let style = DebugStyle {
        lifetime: DebugLifetime::Seconds(1.0e9),
        ..DebugStyle::colored([0.1, 1.0, 0.3, 1.0])
    };
    debug.aabb([0.0, 0.2, 0.0], [1.5, 0.7, 0.4], style);
    debug.label_screen(12.0, 12.0, "passes", style);
    world.insert_resource(debug);
}

/// Both surfaces, once nothing is left to load or compile.
fn pictures(stage: &mut Stage) -> [Picture; 2] {
    let second = stage.settled_picture(SECOND);
    [stage.picture(SurfaceId::PRIMARY), second]
}

/// A copy of each shipped post-processing material with the values named here replaced.
fn loud_profile(assets: &mut AssetManager) -> PostProcessProfile {
    let changes: [(&str, &[(&str, f32)]); 4] = [
        (
            post_processing::BLOOM_PREFILTER_MATERIAL,
            &[("threshold", 0.7), ("knee", 0.2)],
        ),
        (
            post_processing::BLOOM_COMPOSITE_MATERIAL,
            &[("strength", 0.5)],
        ),
        (
            post_processing::TONEMAP_MATERIAL,
            &[("highlight_start", 0.4)],
        ),
        (
            post_processing::LENS_MATERIAL,
            &[
                ("barrel_k1", -0.2),
                ("vignette_strength", 0.6),
                ("chromatic_aberration", 0.02),
                ("gamma_blue", 1.3),
                ("grade_mix", 0.3),
                ("grain_amplitude", 0.2),
            ],
        ),
    ];
    let mut profile = PostProcessProfile::new();
    for (shipped, values) in changes {
        let shipped = assets.handle_by_name::<Material>(shipped);
        let mut material = shipped
            .and_then(|handle| assets.get(handle))
            .expect("installed")
            .clone();
        for (slot, value) in values {
            let replaced = material
                .parameters
                .insert((*slot).to_owned(), MaterialParameter::Scalar(*value));
            assert!(replaced.is_some(), "no value is named {slot}");
        }
        profile = profile.with_material(assets.add(material));
    }
    profile
}

fn save(name: &str, pictures: &[Picture; 2]) -> [std::path::PathBuf; 2] {
    let [primary, second] = pictures;
    [
        primary.save(&format!("{name}_0")),
        second.save(&format!("{name}_1")),
    ]
}

fn assert_same(name: &str, files: &[Picture; 2], passes: &[Picture; 2]) {
    let saved = [
        save(&format!("{name}_files"), files),
        save(&format!("{name}_passes"), passes),
    ];
    for (files, passes) in files.iter().zip(passes) {
        let wrong = files.different_pixels(passes);
        assert_eq!(wrong, 0, "pixels differ, see {saved:?}");
    }
}

fn stage() -> Option<Stage> {
    let mut stage = Stage::new()?;
    build_scene(stage.world());
    show_on_second_surface(&mut stage);
    Some(stage)
}

#[test]
fn opaque_and_sky_draw_what_their_files_draw() {
    let Some(mut stage) = stage() else {
        return;
    };
    install_lit_files(&mut stage);
    let files = pictures(&mut stage);

    set_pipeline(stage.world(), |_| lit_pipeline()).expect("a valid pipeline");
    let passes = pictures(&mut stage);

    assert_same("lit", &files, &passes);
    assert!(passes[0] != passes[1]);
    let metrics = stage.renderer.metrics();
    assert_eq!((metrics.passes, metrics.passes_with_draws), (2, 2));
    assert_eq!(metrics.instances, 16);
}

#[test]
fn the_default_pipeline_draws_what_the_same_passes_as_files_draw() {
    let Some(mut stage) = stage() else {
        return;
    };
    let assets = stage.world().get_resource_mut::<AssetManager>();
    let files = pbr_files(assets.expect("a store"));

    let mut looks = Vec::new();
    for look in ["shipped", "profile"] {
        if look == "profile" {
            let world = stage.world();
            let assets = world.get_resource_mut::<AssetManager>().expect("a store");
            let profile = loud_profile(assets);
            let profile = assets.add(profile);
            let declared = PostProcessingComponent { profile };
            world
                .create_entity()
                .with(declared)
                .build()
                .expect("a spawned entity");
        }
        let passes = pictures(&mut stage);
        draw_with_files(&mut stage, files);
        let from_files = pictures(&mut stage);
        let manager = stage.world().get_resource_mut::<RenderingManager>();
        manager.expect("registered").clear();
        assert_same(look, &from_files, &passes);
        looks.push(passes);
    }
    assert!(looks[0] != looks[1], "the profile changed nothing");
}

#[test]
fn a_file_between_the_games_own_passes_draws_what_the_same_passes_as_files_draw() {
    let Some(mut stage) = stage() else {
        return;
    };
    let plain = pictures(&mut stage);
    let assets = stage.world().get_resource_mut::<AssetManager>();
    let assets = assets.expect("a store");
    let [opaque, sky] = lit_files(assets);
    let tint = depth_tint_file(assets);
    let files = pipeline_of(assets, &[opaque, tint, sky]);
    let middle = pipeline_of(assets, &[tint]);
    draw_with_files(&mut stage, files);
    let from_files = pictures(&mut stage);

    let around = move |assets: &AssetManager| lit_pipeline_around(file_passes_of(assets, middle));
    set_pipeline(stage.world(), around).expect("a valid pipeline");
    let passes = pictures(&mut stage);

    assert_same("between", &from_files, &passes);
    assert!(
        passes[0] != plain[0] && passes[1] != plain[1],
        "the tint shows nothing"
    );
}

#[test]
fn a_file_in_the_games_pipeline_draws_the_unclaimed_meshes_on_every_surface() {
    let Some(mut stage) = stage() else {
        return;
    };
    add_own_stage_spheres(stage.world());
    install_lit_files(&mut stage);
    let from_files = pictures(&mut stage);

    let assets = stage.world().get_resource_mut::<AssetManager>();
    let assets = assets.expect("a store");
    let [opaque, _] = lit_files(assets);
    let opaque = pipeline_of(assets, &[opaque]);
    let game = move |assets: &AssetManager| {
        let mut pipeline = Pipeline::new("game");
        FilePasses::add(&mut pipeline, file_passes_of(assets, opaque));
        let depth = pipeline.depth();
        let color = pipeline.surface();
        pipeline.pass(SkyPass {
            inputs: SkyInputs { depth },
            outputs: SkyOutputs { color },
        });
        pipeline
    };
    set_pipeline(stage.world(), game).expect("a valid pipeline");
    let first = pictures(&mut stage);
    let next = pictures(&mut stage);

    assert_same("rest", &from_files, &first);
    assert_same("rest_next", &from_files, &next);
}

#[test]
fn files_read_the_targets_of_a_resized_surface() {
    let Some(mut stage) = stage() else {
        return;
    };
    let assets = stage.world().get_resource_mut::<AssetManager>();
    let files = pbr_files(assets.expect("a store"));
    draw_with_files(&mut stage, files);
    pictures(&mut stage);

    stage.renderer.resize_surface(SurfaceId::PRIMARY, 200, 120);
    let from_files = pictures(&mut stage);
    let manager = stage.world().get_resource_mut::<RenderingManager>();
    manager.expect("registered").clear();
    let passes = pictures(&mut stage);

    assert_same("resized", &from_files, &passes);
}

fn raise_every_mesh(world: &mut World) {
    for entity in world.live_entities() {
        if world
            .get_component::<MeshRendererComponent>(entity)
            .is_some()
        {
            let place = world.get_component_mut::<TransformComponent>(entity);
            place.expect("a placed mesh").translation[1] += 0.3;
        }
    }
}

/// The depth buffer is made twice before the next frame, and the first time has another size.
#[test]
fn an_appended_file_reads_the_depth_buffer_of_a_resized_surface() {
    let mut seen = Vec::new();
    for resizes in [false, true] {
        let Some(mut stage) = stage() else {
            return;
        };
        append_depth_tint(&mut stage);
        stage.settled_picture(SECOND);
        if resizes {
            let (width, height) = SECOND_SIZE;
            stage.renderer.resize_surface(SECOND, 200, 120);
            stage.renderer.resize_surface(SECOND, width, height);
        }
        raise_every_mesh(stage.world());
        seen.push(stage.settled_picture(SECOND));
    }
    assert_eq!(seen[0].different_pixels(&seen[1]), 0);
}

#[test]
fn files_decide_nothing_while_the_game_draws_with_its_own_pipeline() {
    let Some(mut stage) = stage() else {
        return;
    };
    set_pipeline(stage.world(), |_| lit_pipeline()).expect("a valid pipeline");
    let alone = pictures(&mut stage);

    let assets = stage.world().get_resource_mut::<AssetManager>();
    let without_sky = assets.expect("a store").add(RenderingPipeline::new());
    draw_with_files(&mut stage, without_sky);
    set_pipeline(stage.world(), |_| lit_pipeline()).expect("a valid pipeline");

    assert_same("chosen", &pictures(&mut stage), &alone);
}

#[test]
fn files_that_name_only_missing_passes_draw_the_default_picture() {
    let Some(mut stage) = stage() else {
        return;
    };
    let default = pictures(&mut stage);

    let files = RenderingPipeline::new().with_pass(Handle::INVALID);
    let assets = stage.world().get_resource_mut::<AssetManager>();
    let files = assets.expect("a store").add(files);
    draw_with_files(&mut stage, files);

    assert_same("missing", &pictures(&mut stage), &default);
}

#[test]
fn the_next_file_draws_the_unclaimed_meshes_when_the_first_cannot_draw() {
    let Some(mut stage) = stage() else {
        return;
    };
    add_own_stage_spheres(stage.world());
    install_lit_files(&mut stage);
    let expected = pictures(&mut stage);

    let manager = stage.world().get_resource::<RenderingManager>();
    let files = manager.and_then(RenderingManager::pipeline);
    let assets = stage.world().get_resource_mut::<AssetManager>();
    let assets = assets.expect("a store");
    let shipped = assets.handle_by_guid::<Shader>(pbr_pipeline::SHADER_GUID);
    let shipped = shipped.and_then(|handle| assets.get(handle)).cloned();
    let mut broken = shipped.expect("installed");
    broken.name = "test.needs_meshes".to_owned();
    broken.fragment_wgsl = broken.fragment_wgsl.replace("fs_main", "no_main");
    let broken = assets.add(broken);
    let broken = RenderPass::new("test.broken")
        .with_shader(broken)
        .with_kind(PassKind::Geometry)
        .with_target(PassTarget::Surface);
    let broken = assets.add(broken);
    let files = files.and_then(|files| assets.get_mut(files));
    let files = &mut files.expect("installed").passes;
    files.insert(0, PipelinePass::new(broken));
    for _ in 0..60 {
        stage.draw();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    let drawn = [stage.picture(SurfaceId::PRIMARY), stage.picture(SECOND)];
    assert_same("next_file", &drawn, &expected);
}

#[test]
fn the_overlay_and_labels_are_drawn_over_any_pipeline() {
    let Some(mut stage) = stage() else {
        return;
    };
    let plain = pictures(&mut stage);
    draw_editor_marks(stage.world());

    let marked = pictures(&mut stage);
    set_pipeline(stage.world(), |_| Pipeline::new("empty")).expect("a valid pipeline");
    let over_nothing = pictures(&mut stage);

    save("marks", &marked);
    assert!(plain[0] != marked[0] && plain[1] != marked[1]);
    let background = over_nothing[1].pixel(0, 0);
    assert!((0..100).any(|x| over_nothing[1].pixel(x, 80) != background));
}

#[test]
fn an_appended_file_for_editor_views_draws_over_those_alone() {
    let Some(mut stage) = stage() else {
        return;
    };
    let plain = pictures(&mut stage);

    append_depth_tint(&mut stage);
    let [primary, second] = pictures(&mut stage);

    assert!(primary == plain[0]);
    let pixels = SECOND_SIZE.0 * SECOND_SIZE.1;
    assert_eq!(second.different_pixels(&plain[1]), pixels as usize);
    second.save("appended");
}

/// Every frame after an edit shows the picture from before it or the one after it.
#[test]
fn an_edited_pass_file_or_shader_never_leaves_a_frame_out() {
    let Some(mut stage) = stage() else {
        return;
    };
    append_depth_tint(&mut stage);
    let before = stage.settled_picture(SECOND);

    let edits: [fn(&mut AssetManager); 2] = [
        |assets| {
            let pass = assets.get_by_name_mut::<RenderPass>(DEPTH_TINT);
            let tint = MaterialParameter::Color([0.1, 0.9, 0.1]);
            let parameters = &mut pass.expect("appended").parameters;
            parameters.insert("tint".to_owned(), tint);
        },
        |assets| {
            let shader = assets.get_by_name_mut::<Shader>(DEPTH_TINT);
            let fragment = &mut shader.expect("appended").fragment_wgsl;
            *fragment = fragment.replace("40.0", "20.0");
        },
    ];
    let mut last = before;
    for edit in edits {
        edit(
            stage
                .world()
                .get_resource_mut::<AssetManager>()
                .expect("a store"),
        );
        let started = pill_core::platform::Instant::now();
        let mut seen = Vec::new();
        while seen.last().is_none_or(|picture| *picture == last) {
            assert!(started.elapsed() < LONGEST_COMPILE, "no change");
            stage.draw();
            seen.push(stage.picture(SECOND));
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let after = stage.settled_picture(SECOND);
        assert!(seen
            .iter()
            .all(|picture| *picture == last || *picture == after));
        last = after;
    }
}

/// The material takes a vertex stage that reads a mesh. The fullscreen pass has none to give it.
#[test]
fn a_shader_edit_that_does_not_fit_its_pass_keeps_the_old_picture() {
    let Some(mut stage) = stage() else {
        return;
    };
    append_depth_tint(&mut stage);
    let before = stage.settled_picture(SECOND);

    let assets = stage.world().get_resource_mut::<AssetManager>();
    let shader = assets.and_then(|assets| assets.get_by_name_mut::<Shader>(DEPTH_TINT));
    let vertex = &mut shader.expect("appended").vertex_wgsl;
    let edited = vertex.replace("fn vs_main(", "fn vs_main(@location(0) place : vec3<f32>, ");
    assert!(edited != *vertex);
    *vertex = edited;

    assert!(stage.settled_picture(SECOND) == before);
}

/// Two more spheres in front: one through a vertex stage of its own, one that leaves out half
/// of its pixels.
fn add_own_stage_spheres(world: &mut World) {
    let entities = world.live_entities();
    let drawn = entities
        .iter()
        .find_map(|entity| world.get_component::<MeshRendererComponent>(*entity));
    let mesh = drawn.expect("the scene draws meshes").mesh;
    let assets = world.get_resource_mut::<AssetManager>().expect("a store");
    let shipped = assets.handle_by_guid::<Shader>(pbr_pipeline::SHADER_GUID);
    let shipped = shipped.and_then(|handle| assets.get(handle)).cloned();
    let shipped = shipped.expect("installed");

    let mut own_vertex = shipped.clone();
    own_vertex.name = "test.own_vertex".to_owned();
    own_vertex.vertex_wgsl.push_str("\n// own");
    let mut discarding = shipped;
    discarding.name = "test.discarding".to_owned();
    let end = discarding.fragment_wgsl.rfind("    return ");
    let cut = "    if (_S57.vertex_texture_coords_1.y < 0.5) { discard; }\n";
    let end = end.expect("a fragment stage returns");
    discarding.fragment_wgsl.insert_str(end, cut);

    for (shader, x) in [(own_vertex, -1.2), (discarding, 1.2)] {
        let assets = world.get_resource_mut::<AssetManager>().expect("a store");
        let shader = assets.add(shader);
        let material = Material::builder("test.own_stage").shader(&shader).build();
        let material = assets.add(material);
        spawn_mesh(world, Vec3::new(x, 0.1, 1.6), mesh, material);
    }
}

fn show_view(world: &mut World, view: Option<GBufferDebugView>) {
    let cameras = world.get_resource_mut::<SurfaceCameras>();
    cameras.expect("a second surface").gbuffer_debug_view = view;
}

#[test]
fn a_channel_view_replaces_the_editor_surface_alone() {
    let Some(mut stage) = stage() else {
        return;
    };
    add_own_stage_spheres(stage.world());
    install_lit_files(&mut stage);
    let plain = pictures(&mut stage);

    let mut seen = vec![plain[1].clone()];
    for view in GBufferDebugView::ALL {
        if view.channel().is_none() {
            continue;
        }
        show_view(stage.world(), Some(view));
        let shown = pictures(&mut stage);

        save(&format!("view_{}", view.name()), &shown);
        assert!(shown[0] == plain[0], "only the editor's surface shows it");
        assert!(!seen.contains(&shown[1]), "{} shows nothing", view.name());
        if view == GBufferDebugView::Instance {
            let [own_vertex, kept, left_out, ground] =
                [(26, 76), (55, 112), (55, 100), (55, 120)].map(|(x, y)| shown[1].pixel(x, y));
            assert!(own_vertex != ground && kept != ground);
            assert_eq!(
                left_out, ground,
                "a discarded pixel hides what is behind it"
            );
        }
        seen.push(shown[1].clone());
    }
    show_view(stage.world(), None);
    assert!(pictures(&mut stage) == plain);
}

#[test]
fn the_motion_view_follows_a_moved_mesh() {
    let Some(mut stage) = stage() else {
        return;
    };
    add_own_stage_spheres(stage.world());
    install_lit_files(&mut stage);
    show_view(stage.world(), Some(GBufferDebugView::Motion));
    let entities = stage.world().live_entities();
    let moved = entities.into_iter().find(|entity| {
        let place = stage.world().get_component::<TransformComponent>(*entity);
        place.is_some_and(|place| place.translation == [-1.2, 0.1, 1.6])
    });
    let moved = moved.expect("the sphere with its own vertex stage");
    let still = pictures(&mut stage);

    let place = stage.world().get_component_mut::<TransformComponent>(moved);
    place.expect("a placed sphere").translation[0] = -1.1;
    stage.draw();
    let moving = [stage.picture(SurfaceId::PRIMARY), stage.picture(SECOND)];

    save("motion", &moving);
    assert!(still[1] != moving[1], "the motion does not show");
}

#[test]
fn a_forced_depth_prepass_changes_no_pixel() {
    let Some(mut stage) = stage() else {
        return;
    };
    // The default pipeline leaves out these spheres, the files draw them.
    add_own_stage_spheres(stage.world());
    for files in [false, true] {
        if files {
            install_lit_files(&mut stage);
        }
        stage.renderer.state.force_depth_prepass = false;
        let plain = pictures(&mut stage);

        stage.renderer.state.force_depth_prepass = true;
        let forced = pictures(&mut stage);

        assert_same(&format!("forced_prepass_{files}"), &plain, &forced);
    }
}

/// A second copy of the scene would upload all its instances again.
#[test]
fn light_pipeline_switched_on_uploads_no_second_scene() {
    let Some(mut stage) = stage() else {
        return;
    };
    add_own_stage_spheres(stage.world());
    pictures(&mut stage);
    stage.draw();
    let picture_only = stage.renderer.metrics().instance_bytes;

    stage.renderer.state.force_depth_prepass = true;
    stage.draw();

    assert_eq!(stage.renderer.metrics().instance_bytes, picture_only);
}

/// The document of the whole contract is checked by `test_render_graph_capture.py`.
#[test]
fn a_captured_frame_names_each_pass_and_why_one_was_left_out() {
    let Some(mut stage) = stage() else {
        return;
    };
    append_depth_tint(&mut stage);
    show_view(stage.world(), Some(GBufferDebugView::Depth));
    pictures(&mut stage);
    assert!(stage.renderer.render_graph_capture_json().is_none());

    stage.renderer.request_render_graph_capture(1);
    stage.draw();
    let json = stage.renderer.render_graph_capture_json();
    let json = json.expect("a captured frame");
    if let Some(folder) = std::env::var_os("PILL_TEST_PICTURES") {
        let path = std::path::Path::new(&folder).join("capture.json");
        std::fs::write(path, &json).expect("a writable picture folder");
    }

    let places = [
        "chain.OpaquePass",
        "chain.LensPass",
        "gbuffer.prepass",
        "gbuffer.debug_view",
        "overlay",
        "ui",
    ]
    .map(|name| json.rfind(&format!("\"name\":\"{name}\"")));
    assert!(places.iter().all(Option::is_some) && places.is_sorted());
    assert!(json.contains("\"reason\":\"it draws on editor views only\""));
    stage.draw();
    assert!(stage.renderer.render_graph_capture_json().is_none());
}
