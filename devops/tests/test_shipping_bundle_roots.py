#!/usr/bin/env python3
"""
The shipping bundle packs every linked module's asset roots.

PROTECTS: A shipped build reads a module's resources from its asset pack: the generated build script names every linked module's `res` (its shader tree included) and packs it with the multi-root writer.
TIER: static

REQUIREMENTS: Python 3.11+ and PyYAML (the generator imports both `tomllib` and `yaml`). No build runs.

DESCRIPTION
    A module ships its resources beside its code (`res`, which holds the
    shader tree its build script cooks under `shaders/`) and declares them as
    an asset root at runtime. A shipped build has no module directory left to
    declare, so the pack is the only source: when the pack misses them the renderer's default pipeline
    fails to install and the game quietly falls back to its built-in chain.

    The pack writer's half is covered by `pill_assets`' own unit tests. This
    suite covers the generator's half - which directories it selects and what
    the build script it emits does with them - by importing
    `devops/tools/generate_shipping_bundle.py` and asserting:

      - `devops/tests/projects/native` selects the renderer data crate's `res`
        as its one root, the statically linked renderer's `res` travels beside
        it, and a module that ships nothing beside its code contributes no
        root;
      - a group folder's extension crates are found, and the group itself is
        never read as an extension;
      - the emitted build script calls `write_asset_pack_with_roots`, names
        the root relative to the bundle, cooks each module root's shaders
        before packing it, and cooks the project's own shader sources too - a
        project has no build script to cook them, and the shader import reads
        the cooked file, not the source;
      - a renderer that tags a build target is linked for that target alone:
        the bundle declares it under that target's `cfg` and hands the host a
        `StaticRenderer` arm per target, so a device build links no GPU crate
        and a desktop build no display one, and `renderer: none` links neither;
      - the project's `renderer_features:` reach cargo as a named feature on
        the renderer's dependency edge, which keeps its default features off,
        and an arm that does not declare a name is not given it;
      - the settings' `engine.frame_breakdown` switch is read from the project
        file, refused when it is not a boolean, and baked into the generated
        `StaticProject`;
      - a C# project's bundle loads the project and the C# runtime from the
        output directories of the configuration they were built in, `Release`
        unless the build asked for `Debug`;
      - each shader the resolved plan keeps becomes one emit request - its
        asset name, the two stages the translator reads and the module its
        output goes under, refused when a stage or a `.meta` is missing - and
        the bundle carries a `project_shaders` table over them, looked up by
        the name the asset store gives each shader.

USAGE
  python devops/tests/test_shipping_bundle_roots.py

EXAMPLE USAGE
  python devops/tests/test_shipping_bundle_roots.py

--- SCRIPT ---
"""

import importlib.util
import sys
import tempfile
from pathlib import Path

DEVOPS_ROOT = Path(__file__).resolve().parent.parent
REPOSITORY_ROOT = DEVOPS_ROOT.parent
sys.path.insert(0, str(DEVOPS_ROOT))

from core.projects import NATIVE_PROJECT_ROOT  # noqa: E402

GENERATOR_PATH = DEVOPS_ROOT / "tools" / "generate_shipping_bundle.py"
PROJECT_ROOT = NATIVE_PROJECT_ROOT
RENDERER = "pill_renderer"
DATA_CRATE_NAME = "pill_rendering"
DATA_CRATE = REPOSITORY_ROOT / "modules" / "extensions" / "rendering" / "pill_rendering_core" / "modules" / "runtime" / "data"
BUNDLE_DIRECTORY = REPOSITORY_ROOT / "build" / "pill_shipping_bundle"


def load_generator():
    """Imports the generator by path: it lives in `devops/tools`, not `core`."""
    spec = importlib.util.spec_from_file_location(
        "generate_shipping_bundle", GENERATOR_PATH
    )
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def main() -> int:
    generator = load_generator()
    failures = []

    def expect(description: str, ok: bool) -> None:
        print(f"  [{'PASS' if ok else 'FAIL'}] {description}")
        if not ok:
            failures.append(description)

    def raises(action) -> bool:
        try:
            action()
        except ValueError:
            return True
        return False

    modules = generator.modules_with_renderer_data(
        REPOSITORY_ROOT,
        generator.load_renderer(PROJECT_ROOT),
        generator.load_module_list(PROJECT_ROOT),
    )
    expect(
        "the renderer's data crate leads the module list",
        bool(modules) and modules[0] == DATA_CRATE_NAME,
    )
    expect(
        "the renderer names its data crate in its own manifest",
        generator.declared_renderer_data(
            generator.module_crate_directory(REPOSITORY_ROOT, RENDERER)
        )
        == DATA_CRATE_NAME,
    )

    expected_roots = [DATA_CRATE / "res"]
    roots = generator.module_asset_roots(REPOSITORY_ROOT, modules)
    expect(
        "a module's res, shader tree included, is its one pack root",
        roots == expected_roots,
    )
    # The renderer is linked statically rather than listed as a module, and it
    # is the crate that ships the shaders, so its own `res` has to travel too.
    linked_roots = generator.module_asset_roots(REPOSITORY_ROOT, modules + [RENDERER])
    expect(
        "the linked renderer's res, its shader tree included, is packed too",
        linked_roots
        == expected_roots
        + [generator.module_crate_directory(REPOSITORY_ROOT, RENDERER) / "res"],
    )
    expect(
        "a module that ships nothing beside its code contributes no root",
        generator.module_asset_roots(REPOSITORY_ROOT, ["pill_spline"]) == [],
    )

    # A group folder - a directory under `extensions/` with no `modules/` folder
    # of its own - holds extension folders, and their crates are found exactly
    # as the host's index finds them. Bookkeeping folders are skipped.
    with tempfile.TemporaryDirectory() as temporary:
        extensions = Path(temporary) / "modules" / "extensions"
        for relative in (
            "audio/modules/runtime",
            "rendering/embedded_device/modules/runtime",
            "rendering/embedded_device/modules/editor",
            "rendering/_hidden/modules/runtime",
            "_anchor/group/modules/runtime",
        ):
            directory = extensions / relative
            directory.mkdir(parents=True)
            (directory / "Cargo.toml").write_text(
                '[package]\nname = "x"\n', encoding="utf-8"
            )
        found = [
            directory.relative_to(extensions).as_posix()
            for directory in generator.extension_crate_directories(Path(temporary))
        ]
        expect(
            "a group folder's extension crates are found, and the group is never read as one",
            found
            == [
                "audio/modules/runtime",
                "rendering/embedded_device/modules/runtime",
                "rendering/embedded_device/modules/editor",
            ],
        )

    script = generator.build_build_script(
        BUNDLE_DIRECTORY, PROJECT_ROOT / "res", roots, web=False
    )
    expect(
        "the build script packs with the multi-root writer",
        "pill_assets::write_asset_pack_with_roots(&source, &module_roots, &output)"
        in script,
    )
    for root in expected_roots:
        relative = generator.manifest_relative_path(BUNDLE_DIRECTORY, root)
        expect(
            f"the build script names {relative}",
            f'manifest_directory.join("{relative}")' in script,
        )
    expect(
        "the build script cooks every module root's shaders before packing it",
        "for root in &module_roots {\n        pill_assets::cook_shader_tree(root)" in script,
    )
    expect(
        "the build script collects the modules' shader include directories",
        "let module_include_directories: Vec<std::path::PathBuf>" in script
        and "layout.include_directories" in script,
    )
    expect(
        "the build script cooks the project's shader tree with those includes",
        "pill_assets::cook_shader_tree_with_include_directories(&source, &module_include_directories)"
        in script,
    )
    expect(
        "the build script reports every root as an input",
        "for root in &module_roots {\n        println!(\"cargo:rerun-if-changed={}\", root.display());"
        in script,
    )

    # A shipped build carries no project settings file, so the bundle names no
    # settings document: every module starts at its declared defaults.
    source = generator.build_library_source(
        "bundle_package",
        "Bundle Project",
        modules,
        "native",
        "../../example",
        BUNDLE_DIRECTORY,
        REPOSITORY_ROOT / "modules",
    )
    expect(
        "the bundle bakes no manager settings documents",
        "manager_settings" not in source and "SettingsAsset" not in source,
    )

    # The frame breakdown switch is baked into the project, so a shipped build
    # reports exactly when its settings asked for it.
    reporting_source = generator.build_library_source(
        "bundle_package",
        "Bundle Project",
        modules,
        "native",
        "../../example",
        BUNDLE_DIRECTORY,
        REPOSITORY_ROOT / "modules",
        frame_breakdown=True,
    )
    expect(
        "a bundle built with the frame breakdown on carries the switch",
        "frame_breakdown: true," in reporting_source,
    )
    expect(
        "a bundle built without it carries the switch off",
        "frame_breakdown: false," in source,
    )
    # The settings the build resolved travel in the bundle: a shipped build has
    # no settings file, so its modules would otherwise run at their defaults.
    baked = (
        '{"entries":{"pill_physics":{"physics.gravity_y":'
        '{"value":{"float":-9.81},"source":"project"}}}}'
    )
    baked_source = generator.build_library_source(
        "bundle_package",
        "Bundle Project",
        modules,
        "native",
        "../../example",
        BUNDLE_DIRECTORY,
        REPOSITORY_ROOT / "modules",
        resolved_settings_json=baked,
    )
    expect(
        "a bundle built with resolved settings carries them, and the project reads them",
        "settings: Some(resolved_settings::JSON)," in baked_source
        and 'pub const JSON: &str = r#"' + baked + '"#;' in baked_source,
    )
    expect(
        "a build that resolved no settings says so",
        "settings: None," in source,
    )
    # A C# project's bundle loads its assemblies from the directories `dotnet
    # build` wrote, and the configuration is part of those paths: `Release`
    # unless the build asked for `Debug`.
    managed_project_path = "devops/tests/projects/managed"
    managed_release = generator.build_library_source(
        "ManagedProject",
        "Managed Project",
        modules,
        "managed",
        managed_project_path,
        BUNDLE_DIRECTORY,
        REPOSITORY_ROOT / "modules",
    )
    managed_debug = generator.build_library_source(
        "ManagedProject",
        "Managed Project",
        modules,
        "managed",
        managed_project_path,
        BUNDLE_DIRECTORY,
        REPOSITORY_ROOT / "modules",
        csharp_configuration="Debug",
    )
    expect(
        "a C# bundle loads the Release output unless asked otherwise",
        '"csharp/pill_csharp_runtime/bin/Release/net10.0"' in managed_release
        and f'"../{managed_project_path}/bin/Release/net10.0"' in managed_release,
    )
    expect(
        "a C# bundle built in Debug loads the Debug output, runtime included",
        '"csharp/pill_csharp_runtime/bin/Debug/net10.0"' in managed_debug
        and f'"../{managed_project_path}/bin/Debug/net10.0"' in managed_debug
        and "bin/Release" not in managed_debug,
    )
    expect(
        "a payload the bundle cannot carry is refused",
        raises(lambda: generator.build_resolved_settings_source('{"x": "#"}')),
    )
    with tempfile.TemporaryDirectory() as temporary:
        project = Path(temporary)
        settings = project / generator.PROJECT_SETTINGS_FILE_NAME
        settings.write_text("engine:\n  frame_breakdown: true\n", encoding="utf-8")
        expect(
            "the frame breakdown switch is read from the project file",
            generator.load_frame_breakdown(project) is True,
        )
        settings.write_text("name: Probe\n", encoding="utf-8")
        expect(
            "a project that leaves the frame breakdown out keeps it off",
            generator.load_frame_breakdown(project) is False,
        )
        settings.write_text("engine:\n  frame_breakdown: 1\n", encoding="utf-8")
        try:
            generator.load_frame_breakdown(project)
        except ValueError as error:
            expect(
                "a frame breakdown that is not a boolean is refused",
                "engine.frame_breakdown" in str(error),
            )
        else:
            expect("a frame breakdown that is not a boolean is refused", False)

    # A renderer names the crate that holds the shader sources it draws with,
    # and that crate's `res` rides the pack: a shipped build has no module
    # directory to read a shader from. A renderer that names no such crate
    # contributes no extra root.
    shader_roots = generator.renderer_shader_asset_roots(REPOSITORY_ROOT, [RENDERER])
    expect(
        "the linked renderer's shader crate root is packed",
        len(shader_roots) == 1
        and shader_roots[0].name == "res"
        and shader_roots[0].parent.name == "shaders"
        and (shader_roots[0] / "shaders" / "pbr_pipeline" / "pbr_fragment.hlsl").is_file(),
    )
    expect(
        "a renderer that names no shader crate adds no root",
        generator.renderer_shader_asset_roots(REPOSITORY_ROOT, ["pill_rendering"]) == [],
    )

    # A build links the renderer its modules enable, and nothing else decides:
    # the generated bundle names one dependency and one `StaticRenderer`, with
    # no cfg arm, because the generator ran for this build alone.
    expect(
        "the software renderer serves the device and the GPU one does not",
        generator.renderer_serves_embedded(REPOSITORY_ROOT, "pill_software_renderer")
        and not generator.renderer_serves_embedded(REPOSITORY_ROOT, RENDERER),
    )
    linked_manifest = generator.build_cargo_manifest(
        BUNDLE_DIRECTORY,
        PROJECT_ROOT,
        "native",
        modules,
        set(),
        REPOSITORY_ROOT,
        renderer=RENDERER,
    )
    expect(
        "the linked renderer is a plain dependency, with no cfg deciding it",
        f"{RENDERER} = {{ path = " in linked_manifest
        and "[target." not in linked_manifest
        and "pill_software_renderer" not in linked_manifest,
    )
    headless_manifest = generator.build_cargo_manifest(
        BUNDLE_DIRECTORY,
        PROJECT_ROOT,
        "native",
        modules,
        set(),
        REPOSITORY_ROOT,
    )
    expect(
        "a build without a renderer declares neither renderer",
        "pill_renderer " not in headless_manifest
        and "pill_software_renderer" not in headless_manifest,
    )

    # `renderer_features:` reaches cargo on the renderer's own edge, because a
    # shipped build links that renderer with its default features off.
    link_features = generator.renderer_features_for_link(
        REPOSITORY_ROOT, RENDERER, ["ray_tracing"]
    )
    expect(
        "the project's renderer features go to the renderer that declares them",
        link_features == ["ray_tracing"],
    )
    featured_manifest = generator.build_cargo_manifest(
        BUNDLE_DIRECTORY,
        PROJECT_ROOT,
        "native",
        modules,
        set(),
        REPOSITORY_ROOT,
        renderer=RENDERER,
        renderer_features=link_features,
    )
    renderer_lines = [
        line
        for line in featured_manifest.splitlines()
        if line.startswith(f"{RENDERER} = ")
    ]
    expect(
        "the shipped renderer keeps its default features off and names the one asked for",
        any(
            'default-features = false, features = ["ray_tracing"]' in line
            and line.startswith(f"{RENDERER} = ")
            for line in renderer_lines
        ),
    )
    unfiltered = generator.build_cargo_manifest(
        BUNDLE_DIRECTORY,
        PROJECT_ROOT,
        "native",
        modules,
        set(),
        REPOSITORY_ROOT,
        renderer=RENDERER,
    )
    expect(
        "a project that asks for no renderer feature names none",
        "features = [" not in unfiltered,
    )
    try:
        generator.renderer_features_for_link(REPOSITORY_ROOT, RENDERER, ["ray_tracin"])
    except ValueError as error:
        expect(
            "a feature the linked renderer does not declare is reported, not dropped",
            "ray_tracin" in str(error) and RENDERER in str(error),
        )
    else:
        expect(
            "a feature the linked renderer does not declare is reported, not dropped",
            False,
        )

    # The options are read from the renderer's own module entry.
    with tempfile.TemporaryDirectory() as temporary:
        project = Path(temporary)
        settings = project / generator.PROJECT_SETTINGS_FILE_NAME
        settings.write_text(
            'name: "P"\nbuild_binary_name: "P"\n'
            "modules:\n"
            "  pill_rendering:\n    enabled: true\n"
            "  pill_renderer:\n    enabled: true\n",
            encoding="utf-8",
        )
        expect(
            "a project that sets no build option asks for no feature",
            generator.load_renderer_features(project) == [],
        )
        settings.write_text(
            'name: "P"\nbuild_binary_name: "P"\n'
            "modules:\n"
            "  pill_rendering:\n    enabled: true\n"
            "  pill_renderer:\n    enabled: true\n"
            "    build:\n      ray_tracing: true\n",
            encoding="utf-8",
        )
        expect(
            "one build option is read as a one-name list",
            generator.load_renderer_features(project) == ["ray_tracing"],
        )
        settings.write_text(
            'name: "P"\nbuild_binary_name: "P"\n'
            "modules:\n"
            "  pill_rendering:\n    enabled: true\n"
            "  pill_renderer:\n    enabled: true\n"
            "    build:\n      ray_tracing: true\n      another: true\n",
            encoding="utf-8",
        )
        expect(
            "several build options are read in order",
            generator.load_renderer_features(project) == ["ray_tracing", "another"],
        )

    # A renderer brings the data crate it draws with, so a project lists one.
    with tempfile.TemporaryDirectory() as temporary:
        project = Path(temporary)
        settings = project / generator.PROJECT_SETTINGS_FILE_NAME
        settings.write_text(
            'name: "P"\nbuild_binary_name: "P"\n'
            "modules:\n"
            "  pill_renderer:\n    enabled: true\n",
            encoding="utf-8",
        )
        expect(
            "a renderer-only project still lists the crate it draws with",
            generator.load_module_list(project) == [RENDERER, DATA_CRATE_NAME],
        )
        expect(
            "a renderer-only project's bundle list is the data crate alone",
            generator.modules_with_renderer_data(
                REPOSITORY_ROOT,
                generator.load_renderer(project),
                generator.load_module_list(project),
            )
            == [DATA_CRATE_NAME],
        )
        settings.write_text(
            'name: "P"\nbuild_binary_name: "P"\n'
            "modules:\n"
            "  pill_rendering:\n    enabled: true\n"
            "  pill_renderer:\n    enabled: true\n",
            encoding="utf-8",
        )
        expect(
            "listing the data crate too keeps the list as written",
            generator.load_module_list(project) == [DATA_CRATE_NAME, RENDERER],
        )
        settings.write_text(
            'name: "P"\nbuild_binary_name: "P"\n'
            "host:\n  renderer: none\n"
            "modules:\n"
            "  pill_renderer:\n    enabled: true\n",
            encoding="utf-8",
        )
        expect(
            "host.renderer: none adds no data crate",
            generator.load_module_list(project) == [RENDERER],
        )
        settings.write_text(
            'name: "P"\nbuild_binary_name: "P"\n'
            "modules:\n"
            "  pill_renderer:\n    enabled: true\n"
            "  pill_rendering:\n    enabled: false\n",
            encoding="utf-8",
        )
        try:
            generator.load_module_list(project)
        except ValueError as error:
            expect(
                "a disabled data crate is refused, naming the renderer",
                RENDERER in str(error) and DATA_CRATE_NAME in str(error),
            )
        else:
            expect("a disabled data crate is refused, naming the renderer", False)

    linked_source = generator.build_library_source(
        "bundle_package",
        "Bundle Project",
        modules,
        "native",
        "../../example",
        BUNDLE_DIRECTORY,
        REPOSITORY_ROOT / "modules",
        renderer=RENDERER,
    )
    expect(
        "the bundle hands the host the renderer the build links, with no cfg",
        "    Some(StaticRenderer {\n"
        f"        init: {RENDERER}::register,"
        in linked_source
        and "#[cfg(" not in linked_source.split("pub fn static_renderer")[1].split("\n}")[0],
    )
    headless_source = generator.build_library_source(
        "bundle_package",
        "Bundle Project",
        modules,
        "native",
        "../../example",
        BUNDLE_DIRECTORY,
        REPOSITORY_ROOT / "modules",
    )
    expect(
        "a build without a renderer hands over none",
        "::register," not in headless_source.split("static_renderer")[1].split("}")[0]
        and "None" in headless_source.split("pub fn static_renderer")[1].split("}")[0],
    )

    # The tag that used to pick a cfg arm still decides whether a renderer can be
    # built into an image: the generator refuses an embedded device build whose renderer
    # is not written for the device, and says why.
    expect(
        "a renderer with no tag serves no device",
        not generator.renderer_serves_embedded(REPOSITORY_ROOT, RENDERER),
    )
    with tempfile.TemporaryDirectory() as temporary:
        tagged = Path(temporary) / "modules" / "extensions" / "rendering"
        runtime = tagged / "device" / "modules" / "runtime"
        runtime.mkdir(parents=True)
        (runtime / "Cargo.toml").write_text(
            '[package]\nname = "device_renderer"\n\n'
            "[package.metadata.pill]\n"
            'renderer_target = \'cfg(target_os = "espidf")\'\n',
            encoding="utf-8",
        )
        expect(
            "a renderer that tags the device serves it",
            generator.renderer_serves_embedded(Path(temporary), "device_renderer"),
        )

    # The plan names the shaders a build generated code for, and the module the
    # bundle carries lists them the way the renderer looks them up: by the name
    # the asset store gives them, one entry per shader, in the plan's order.
    plan = (
        '{\n  "target": "desktop_reference",\n  "shaders": [\n'
        '    "res/shaders/flat_fragment.hlsl",\n'
        '    "res/shaders/tinted-fragment.hlsl"\n  ]\n}'
    )
    expect(
        "the plan's shader names are read in its order",
        generator.plan_shader_names(plan)
        == ["res/shaders/flat_fragment.hlsl", "res/shaders/tinted-fragment.hlsl"],
    )
    expect(
        "a plan that keeps no shaders generates none",
        generator.plan_shader_names('{"target": "x"}') == []
        and generator.plan_shader_names("") == [],
    )
    expect(
        "a shader's asset name drops the project root's prefix",
        generator.shader_asset_name("res/shaders/flat_fragment.hlsl")
        == "shaders/flat_fragment.hlsl",
    )
    shader_modules = [
        (generator.shader_module_name(name), name)
        for name in generator.plan_shader_names(plan)
    ]
    expect(
        "one module per shader, named for its file",
        [module for module, _ in shader_modules]
        == ["flat_fragment", "tinted_fragment"],
    )
    shaders_source = generator.build_project_shaders_source(shader_modules)
    expect(
        "the bundle's table carries one entry per shader",
        shaders_source.count("pill_shader_runtime::GeneratedProjectShader {") == 2
        and "info: &flat_fragment::SHADER_INFO," in shaders_source
        and "fragment: tinted_fragment::fragment," in shaders_source
        and "mod flat_fragment;" in shaders_source
        and "// The shaders/flat_fragment.hlsl shader." in shaders_source,
    )
    expect(
        "a build with no project shaders carries no module",
        generator.build_project_shaders_source([]) == "",
    )

    # The code a build generated for the project's own shaders travels in the
    # bundle's library, and the crates its table is typed with travel in the
    # manifest - only for a build that generated some.
    shader_library = generator.build_library_source(
        "bundle_package",
        "Bundle Project",
        modules,
        "native",
        "../../example",
        BUNDLE_DIRECTORY,
        REPOSITORY_ROOT / "modules",
        shader_modules=shader_modules,
    )
    expect(
        "the bundle's library carries the project-shader table",
        "pub mod project_shaders {" in shader_library
        and "pub static SHADERS:" in shader_library
        and "project_shaders" not in source,
    )
    processor_library = generator.build_library_source(
        "bundle_package",
        "Bundle Project",
        modules,
        "native",
        "../../example",
        BUNDLE_DIRECTORY,
        REPOSITORY_ROOT / "modules",
        renderer=generator.PROJECT_SHADER_RENDERER,
        shader_modules=shader_modules,
    )
    expect(
        "the processor renderer attaches through the table it was given",
        "attach: project_shader_attach," in processor_library
        and "attach_with_project_shaders(" in processor_library
        and "&project_shaders::SHADERS" in processor_library,
    )
    plain_processor_library = generator.build_library_source(
        "bundle_package",
        "Bundle Project",
        modules,
        "native",
        "../../example",
        BUNDLE_DIRECTORY,
        REPOSITORY_ROOT / "modules",
        renderer=generator.PROJECT_SHADER_RENDERER,
    )
    expect(
        "a build with no project shaders attaches the plain way",
        "attach: pill_software_renderer::attach," in plain_processor_library
        and "project_shader_attach" not in plain_processor_library,
    )
    shader_manifest = generator.build_cargo_manifest(
        BUNDLE_DIRECTORY,
        PROJECT_ROOT,
        "bundle_package",
        modules,
        set(),
        REPOSITORY_ROOT,
        shader_modules=shader_modules,
    )
    expect(
        "the bundle depends on the crates its shader table is typed with",
        "pill_shader_runtime = { path =" in shader_manifest
        and "pill_renderer_api = { path =" in shader_manifest,
    )
    plain_manifest = generator.build_cargo_manifest(
        BUNDLE_DIRECTORY,
        PROJECT_ROOT,
        "bundle_package",
        modules,
        set(),
        REPOSITORY_ROOT,
    )
    expect(
        "a build with no project shaders depends on neither",
        "pill_shader_runtime" not in plain_manifest
        and "pill_renderer_api" not in plain_manifest,
    )

    with tempfile.TemporaryDirectory() as temporary:
        project = Path(temporary) / "project"
        (project / "res" / "shaders").mkdir(parents=True)
        (project / "res" / "shaders" / "flat_fragment.hlsl").write_text(
            "// A project shader.\n", encoding="utf-8"
        )
        (project / "res" / "shaders" / "flat_fragment.hlsl.meta").write_text(
            "format_version: 1\n"
            "asset_type: pill_rendering::Shader\n"
            "guid: 00000000000000000000000000000001\n"
            "settings:\n"
            "  vertex: shaders/common_shaders/default_vertex.wgsl\n",
            encoding="utf-8",
        )
        (project / "res" / "shaders" / "flat_fragment.wgsl").write_text(
            "// Cooked.\n", encoding="utf-8"
        )
        shader_crate_res = Path(temporary) / "shader_crate" / "res"
        (shader_crate_res / "shaders" / "common_shaders").mkdir(parents=True)
        (shader_crate_res / "shaders" / "common_shaders" / "default_vertex.wgsl").write_text(
            "// The shared vertex stage.\n", encoding="utf-8"
        )

        requests = generator.shader_emit_requests(
            project, '{"shaders": ["res/shaders/flat_fragment.hlsl"]}', [shader_crate_res]
        )
        expect(
            "one emit request per kept shader, naming the stages it reads",
            len(requests) == 1
            and requests[0]["asset_name"] == "shaders/flat_fragment.hlsl"
            and requests[0]["module"] == "flat_fragment"
            and requests[0]["fragment"].name == "flat_fragment.wgsl"
            and requests[0]["vertex"].name == "default_vertex.wgsl",
        )
        expect(
            "a project shader with no .meta is refused",
            raises(lambda: generator.shader_emit_requests(project, '{"shaders": ["res/absent.hlsl"]}')),
        )
        expect(
            "a vertex stage no root holds is refused",
            raises(
                lambda: generator.shader_emit_requests(
                    project,
                    '{"shaders": ["res/shaders/flat_fragment.hlsl"]}',
                    [],
                )
            ),
        )

        # The generator leaves the build a list of what to emit, and clears a
        # module an earlier build left behind: a bundle lists the code it
        # actually carries.
        bundle = Path(temporary) / "bundle"
        (bundle / "src" / "project_shaders").mkdir(parents=True)
        (bundle / "src" / "project_shaders" / "stale.rs").write_text(
            "// Left by an earlier build.\n", encoding="utf-8"
        )
        generator.write_shader_requests(
            bundle,
            project,
            '{"shaders": ["res/shaders/flat_fragment.hlsl"]}',
            [(generator.shader_module_name("res/shaders/flat_fragment.hlsl"), "res/shaders/flat_fragment.hlsl")],
            [shader_crate_res],
        )
        written = (bundle / generator.SHADER_REQUEST_FILE_NAME).read_text(encoding="utf-8")
        expect(
            "the build is told what to emit and where it goes",
            '"asset_name": "shaders/flat_fragment.hlsl"' in written
            and '"module": "flat_fragment"' in written
            and not (bundle / "src" / "project_shaders" / "stale.rs").exists(),
        )
        generator.write_shader_requests(bundle, project, '{"shaders": []}', [], [])
        expect(
            "a bundle that keeps no shaders asks for none",
            (bundle / generator.SHADER_REQUEST_FILE_NAME).read_text(encoding="utf-8").strip()
            == "[]",
        )

    if failures:
        print(f"\n  {len(failures)} check(s) failed")
        return 1
    print("\n  all checks passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
