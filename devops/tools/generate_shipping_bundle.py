#!/usr/bin/env python3

# REQUIREMENTS: Python 3.11+ (`tomllib`), PyYAML, Rust toolchain (cargo) on PATH.
#               Run from anywhere; the repository root is located from this
#               script.

# DESCRIPTION: Generates the shipping bundle crate for the static (shipping)
#   posture of the engine host. The bundle is the single crate `pill_standalone`
#   links under `shipping`: it declares the project and every extension
#    selected by the project's `project_settings.yaml` as ordinary Rust
#   dependencies, and exposes the `StaticModule` / `StaticProject` registration
#   the static-link path initializes.
#
#   The project's scripting language is read from its manifest: a `Cargo.toml`
#   is a native Rust project, a `*.csproj` is a managed C# project. A managed
#   project has no cargo dependency to declare; its `project_backend()` instead
#   returns an external backend, the C# bridge's `CSharpBackend::coreclr`,
#   resolving the assemblies `dotnet build` produced against the engine
#   workspace root. With `--csharp-aot` it is `CSharpBackend::native_aot` and the
#   project subdirectory points at the `dotnet publish` NativeAOT output, which
#   the runtime loads directly (no hostfxr, no installed .NET).
#
#   Cargo resolves dependencies before build scripts run, so a `build.rs`
#   cannot pull modules in from a YAML file; this generator runs before cargo
#   instead (as a pre-step of the shipping build) and writes the bundle crate
#   under `<repository_root>/build/pill_shipping_bundle/`. The location is
#   project-agnostic (cargo needs a static path, and only one shipping binary
#   is built at a time), so `pill_standalone`'s manifest never names a specific
#   project.
#
#   A project with a `res` directory, and any linked module with asset roots,
#   gets a `build.rs` in the bundle: it packs the project's `res` and every
#   module's `res` (its shader tree included, under `shaders/`) with
#   `pill_assets::write_asset_pack_with_roots` at build time, and the bundle
#   embeds the pack as `StaticProject::asset_pack`, which the runtime mounts in
#   the engine's asset store. A shipped game then reads its assets - its own
#   and its modules' - from its own binary, wherever it runs. A browser build
#   cannot: a wasm module is downloaded whole, so `--web` packs the directories
#   beside the crate instead and the bundle names the file in
#   `StaticProject::asset_pack_url` for `pill_web` to fetch.
#   `devops/core/web.py`, run by `pill.py run --web`, copies the file next to
#   the page.
#
#   With `--web` it also writes the web app crate, `build/pill_web_app`: a
#   `cdylib` whose `#[wasm_bindgen(start)]` shim runs the bundle's project
#   through `pill_web` on the page's canvas (or, for `--editor`, through the
#   browser editor frontend `pill_web_editor`). It has a `[workspace]` of its
#   own, so the engine workspace's native feature choices and `.cargo`
#   settings stay out of the wasm build. `devops/core/web.py` builds it. The host links it by path (like the project itself), so no workspace
#   edit is needed; the folder is gitignored, and regeneration is
#   content-based: unchanged output is not rewritten, so a stable tree shows
#   no diff.
#
#   The generated bundle is one project's build artifact, never the tree's
#   state: the committed files are a project-agnostic stub that refuses to
#   compile. `--restore-stub` writes that stub back, which is what the gate
#   runs after its shipping clippy step, and
#   `devops/tests/test_shipping_smoke.py` refuses a committed generation.
#
# USAGE: python devops/tools/generate_shipping_bundle.py [--feature <name>...]
#                                                     [project_path]
#        python devops/tools/generate_shipping_bundle.py --restore-stub
#          --feature <name>  project feature to enable on the `project`
#                            dependency in the bundle (repeatable; names the
#                            project does not declare are ignored). The
#                            shipping build forwards its requested features,
#                            so e.g. `--feature rendering` makes the static
#                            build link the project's renderer components.
#          --restore-stub    put the committed stub back instead of generating:
#                            the manifest, `src/lib.rs`, and removing the
#                            generated `build.rs`. Takes no project path.
#          --csharp-aot      emit the NativeAOT backend (`native_aot`) instead
#                            of the hostfxr one, for a managed project whose
#                            assembly was published with `dotnet publish
#                            -p:PublishAot=true`.
#          --rid <rid>       runtime identifier for the NativeAOT publish
#                            output path (default win-x64; only meaningful
#                            with --csharp-aot).
#          --csharp-configuration <Release|Debug>
#                            the MSBuild configuration a managed project was
#                            built in, which names the directories the bundle
#                            loads its assemblies from (default Release).
#          --web             also write the web app crate for a browser build
#                            (implies `--feature rendering`; Rust projects only).
#          [project_path]    workspace-relative path to the project directory
#                            (e.g. devops/tests/projects/native). When omitted, the
#                            PROJECT_PATH environment variable is used - the
#                            same resolution the host uses at startup.
#
# EXAMPLE USAGE:
#   python devops/tools/generate_shipping_bundle.py devops/tests/projects/native
#   python devops/tools/generate_shipping_bundle.py --feature rendering devops/tests/projects/native
#   python devops/tools/generate_shipping_bundle.py devops/tests/projects/managed
#   python devops/tools/generate_shipping_bundle.py --web devops/tests/projects/scene
#   python devops/tools/generate_shipping_bundle.py --restore-stub
#   set PROJECT_PATH=devops/tests/projects/native
#   python devops/tools/generate_shipping_bundle.py

# --- SCRIPT ---

# Standard library
import json
import os
import sys
import tomllib
from pathlib import Path

# Third-party
import yaml

# The devops package, for the settings resolver every shipping tool calls.
sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from core import settings_tool  # noqa: E402

# The generated crate's name and its location relative to the REPOSITORY root.
# The location is shared by every project, so `pill_standalone`'s manifest
# path stays stable; only the contents change per project.
BUNDLE_CRATE_NAME = "pill_shipping_bundle"
BUNDLE_DIRECTORY = Path("build") / BUNDLE_CRATE_NAME

# File names the generator reads and writes.
PROJECT_SETTINGS_FILE_NAME = "project_settings.yaml"
# The local override beside it: read only when `--local_project_settings` asks,
# because a shipped artifact must be the one the committed settings describe.
LOCAL_PROJECT_SETTINGS_FILE_NAME = "project_settings.local.yaml"
# Set from `--local_project_settings`; every settings reader obeys it.
INCLUDE_LOCAL_SETTINGS = False
# The entries the host reads itself: `engine`, `host` and `editor`. They reach
# the engine and the frontend before any module registers, so a baked payload
# always carries them.
HOST_SETTINGS_ENTRIES = ("engine", "host", "editor")
PROJECT_MANIFEST_FILE_NAME = "Cargo.toml"
# Where a native project's sources live; the generator scans them for the
# `register` half of the project's entry point.
PROJECT_SOURCE_DIRECTORY_NAME = "src"
EXTENSION_DIRECTORY = Path("modules") / "extensions"
# Extension crates live under each extension folder's `modules/` folder: the
# runtime crate in `modules/runtime` (one crate per child of `modules/runtime`
# for a renderer that splits itself across crates, the master and the software
# renderer both) and the editor crate in `modules/editor`.
# Suffix of an extension's editor crate, which no shipped build ever links.
EDITOR_CRATE_SUFFIX = "_editor"
# An editor build also links the editor's own modules - the crates directly
# under `modules/editor/` tagged for its frontend (`editor_frontend` under
# `[package.metadata.pill]`), the shell among them, found the way the host's
# `resolve_editor_modules` finds them - and compiles the UI canvas's element id
# into the web app. `generated/` beside them holds the host's wrappers.
EDITOR_DIRECTORY = Path("modules") / "editor"
EDITOR_GENERATED_DIRECTORY_NAME = "generated"
EDITOR_FRONTENDS = ("egui",)
DEFAULT_EDITOR_FRONTEND = "egui"
EDITOR_UI_CANVAS_ID = "pill-editor-ui"
# The crates a bundle names: the runtime always (the static-link types), and the
# C# bridge for a managed project (its external project backend). Never the
# development host - a shipping build does not compile it at all.
RUNTIME_CRATE_DIRECTORY = Path("modules") / "hosting" / "pill_player"
CSHARP_BRIDGE_CRATE_DIRECTORY = Path("modules") / "csharp" / "pill_csharp_bridge"
# The renderer, chosen by the project's `renderer:` setting exactly as the host
# chooses it (`pill_development_host::config`): absent means the master renderer, `none`
# means no renderer. A renderer names its data crate in its own manifest
# (`renderer_data` under `[package.metadata.pill]`), and that crate is linked as
# the first static module in every shipping build, headless included; a windowed
# build also links the GPU module and hands the host its entry points as
# `StaticRenderer`.
# The `host.renderer` value that selects no renderer at all.
NO_RENDERER = "none"
# The manifest key, under `[package.metadata.pill]`, through which a renderer
# names its data crate. Two renderers can share one.
RENDERER_DATA_TAG = "renderer_data"
# The manifest key, under `[package.metadata.pill]`, through which a renderer
# names the build target it serves as a `cfg(...)` predicate. Cargo then picks
# the arm, so one bundle can carry a display renderer for the device and the
# GPU renderer everywhere else. A renderer without the tag serves whatever
# target the tagging ones leave over.
RENDERER_TARGET_TAG = "renderer_target"
# The manifest key, under `[package.metadata.pill]`, through which a renderer
# names the crate that holds the shader sources it draws with. That crate's
# `res` is packed beside the linked modules', so a shipped build can import the
# built-in shaders the renderer's rendering chain names; the crate itself is linked as a
# dependency, not as a module.
SHADER_CRATE_TAG = "shader_crate"
# The requested feature that makes a shipping build windowed.
RENDERING_FEATURE = "rendering"
# The project's asset directory, packed into the binary when it exists, and the
# crate whose build-time writer packs it.
ASSETS_DIRECTORY_NAME = "res"
# The directories a module ships beside its code and declares as its asset
# roots at runtime (`declare_module_root`): its `res`, which also holds the
# shader tree its build script cooks. A packed build has no module directory
# to declare, so the pack carries the files under the same root-relative
# names.
MODULE_ROOT_DIRECTORY_NAMES = (ASSETS_DIRECTORY_NAME,)
ASSETS_CRATE_DIRECTORY = Path("modules") / "assets" / "pill_assets"
# The crate whose types the project-shader table is built from, and the crate
# whose window and future types an attach entry point names. A bundle carries
# both only when it generated code for the project's own shaders.
SHADER_RUNTIME_CRATE_DIRECTORY = (
    Path("modules")
    / "extensions"
    / "rendering"
    / "pill_software_renderer"
    / "modules"
    / "runtime"
    / "shader_runtime"
)
RENDERER_API_CRATE_DIRECTORY = Path("modules") / "rendering" / "pill_renderer_api"
# What a target can draw, in the crate the renderer that draws under it owns.
PROFILE_CRATE_DIRECTORY = (
    Path("modules")
    / "extensions"
    / "rendering"
    / "pill_software_renderer"
    / "modules"
    / "runtime"
    / "profile"
)
# The renderer that draws a project's own shader from code the build generated
# for it. A GPU renderer builds its own pipelines from the shader sources the
# pack carries, so only the processor renderer takes a table.
PROJECT_SHADER_RENDERER = "pill_software_renderer"
ASSET_PACK_FILE_NAME = "assets.pillpack"
# Where a web bundle's build script packs it: beside the crate, because a
# browser fetches it and must not carry it inside the module.
WEB_PACK_DIRECTORY = "pack"
BUILD_SCRIPT_FILE_NAME = "build.rs"
# The web app crate `--web` writes, the frontend it runs on, and the id of the
# canvas its page provides (`devops/tools/web/index.html`).
WEB_APP_CRATE_NAME = "pill_web_app"
WEB_APP_DIRECTORY = Path("build") / WEB_APP_CRATE_NAME
WEB_CRATE_DIRECTORY = Path("modules") / "frontends" / "pill_web"
# The browser editor frontend an `--editor` build links: the scene and the
# shell's UI on two stacked canvases, the counterpart of `pill_editor`.
WEB_EDITOR_CRATE_DIRECTORY = Path("modules") / "editor" / "pill_web_editor"
WEB_CANVAS_ID = "pill-canvas"

# Managed (C#) project constants, mirroring `pill_development_host::config` so a generated
# bundle resolves assemblies exactly where `dotnet build` produced them. The
# host derives the same four values in `csharp_from_manifest`; a shipping build
# has no project path to read, so the generator states them instead.
CSHARP_RUNTIME_ASSEMBLY_NAME = "csharp_runtime"
CSHARP_RUNTIME_PROJECT_SUBDIRECTORY = "csharp/pill_csharp_runtime"
CSHARP_TARGET_FRAMEWORK = "net10.0"
# The MSBuild configurations `--csharp-configuration` accepts, and the one a
# shipping build uses unless it asks for the other. The configuration names the
# directory `dotnet build` writes to, so it is part of every managed path.
CSHARP_CONFIGURATIONS = ("Release", "Debug")
DEFAULT_CSHARP_CONFIGURATION = "Release"
# The engine workspace root, against which the managed config's output
# subdirectories are resolved (the workspace manifest globs `modules/*`).
WORKSPACE_DIRECTORY = Path("modules")


# Folders inside an extension folder, and inside its `modules/` folder.
EXTENSION_MODULES_DIRECTORY = "modules"
EXTENSION_RUNTIME_DIRECTORY = "runtime"
EXTENSION_EDITOR_DIRECTORY = "editor"


# Returns the package name `directory/Cargo.toml` declares, or None when the
# directory holds no readable manifest or the manifest declares no package.
def declared_package_name(directory: Path):
    manifest_path = directory / PROJECT_MANIFEST_FILE_NAME
    if not manifest_path.is_file():
        return None
    try:
        with manifest_path.open("rb") as handle:
            manifest = tomllib.load(handle)
    except (OSError, tomllib.TOMLDecodeError):
        return None
    package_name = manifest.get("package", {}).get("name")
    return package_name if isinstance(package_name, str) else None


# Yields every extension folder under `extensions_root`, in path order: a
# directory holding a `modules/` folder is an extension folder itself, and any
# other directory is a group whose children are extension folders. Folders
# starting with `_` are workspace bookkeeping and skipped at both levels.
def extension_folders(extensions_root: Path):
    for folder in sorted(extensions_root.iterdir()):
        if not folder.is_dir() or folder.name.startswith("_"):
            continue
        if (folder / EXTENSION_MODULES_DIRECTORY).is_dir():
            yield folder
            continue
        for child in sorted(folder.iterdir()):
            if child.is_dir() and not child.name.startswith("_"):
                yield child


# Yields every extension crate directory, the way the host's index finds them:
# `modules/runtime` (or one crate per child of it, for a renderer split across
# crates) and `modules/editor` inside every extension folder, a group folder's
# children included.
def extension_crate_directories(root: Path):
    extensions_root = root / EXTENSION_DIRECTORY
    if not extensions_root.is_dir():
        return
    for folder in extension_folders(extensions_root):
        modules_directory = folder / EXTENSION_MODULES_DIRECTORY
        runtime_directory = modules_directory / EXTENSION_RUNTIME_DIRECTORY
        if declared_package_name(runtime_directory) is not None:
            yield runtime_directory
        elif runtime_directory.is_dir():
            for crate_directory in sorted(runtime_directory.iterdir()):
                if crate_directory.is_dir() and declared_package_name(crate_directory) is not None:
                    yield crate_directory
        editor_directory = modules_directory / EXTENSION_EDITOR_DIRECTORY
        if declared_package_name(editor_directory) is not None:
            yield editor_directory


# Returns the editor frontend `directory/Cargo.toml` tags itself for
# (`editor_frontend` under `[package.metadata.pill]`), or None when the
# directory holds no readable manifest or the manifest carries no tag.
def declared_editor_frontend(directory: Path):
    manifest_path = directory / PROJECT_MANIFEST_FILE_NAME
    if not manifest_path.is_file():
        return None
    try:
        with manifest_path.open("rb") as handle:
            manifest = tomllib.load(handle)
    except (OSError, tomllib.TOMLDecodeError):
        return None
    pill_metadata = manifest.get("package", {}).get("metadata", {}).get("pill", {})
    editor_frontend = pill_metadata.get("editor_frontend")
    return editor_frontend if isinstance(editor_frontend, str) else None


# Returns the data crate `directory/Cargo.toml` names through `renderer_data`
# under `[package.metadata.pill]`, or None when the directory holds no readable
# manifest or the manifest carries no tag.
def declared_renderer_data(directory: Path):
    manifest_path = directory / PROJECT_MANIFEST_FILE_NAME
    if not manifest_path.is_file():
        return None
    try:
        with manifest_path.open("rb") as handle:
            manifest = tomllib.load(handle)
    except (OSError, tomllib.TOMLDecodeError):
        return None
    pill_metadata = manifest.get("package", {}).get("metadata", {}).get("pill", {})
    renderer_data = pill_metadata.get(RENDERER_DATA_TAG)
    return renderer_data if isinstance(renderer_data, str) else None


# Returns the predicate inside a `cfg(...)` expression, or "" when the text is
# not one. The remaining targets are `not(any(...))` over these predicates, so
# the wrapper has to come off.
def cfg_predicate(cfg_expression: str) -> str:
    text = cfg_expression.strip()
    if text.startswith("cfg(") and text.endswith(")"):
        return text[len("cfg(") : -1].strip()
    return ""


def declared_pill_tag(directory: Path, key: str):
    """Returns `key` from `directory/Cargo.toml`'s `[package.metadata.pill]`,
    or None when the directory holds no readable manifest or carries no tag."""
    manifest_path = directory / PROJECT_MANIFEST_FILE_NAME
    if not manifest_path.is_file():
        return None
    try:
        with manifest_path.open("rb") as handle:
            manifest = tomllib.load(handle)
    except (OSError, tomllib.TOMLDecodeError):
        return None
    pill_metadata = manifest.get("package", {}).get("metadata", {}).get("pill", {})
    tag = pill_metadata.get(key)
    return tag if isinstance(tag, str) else None


# Returns the crate `directory/Cargo.toml` names through `shader_crate` under
# `[package.metadata.pill]`, or None when it names none.
def declared_shader_crate(directory: Path):
    return declared_pill_tag(directory, SHADER_CRATE_TAG)


# Returns the asset roots of the shader crates the linked renderers name.
#
# The shader crate is a dependency of its renderer, so cargo links it into the
# renderer's image; its `res` still has to ride the pack, because a shipped
# build has no module directory to read a shader source from. A renderer that
# names no shader crate contributes none.
def renderer_shader_asset_roots(root: Path, renderers: list) -> list:
    roots = []
    for name in renderers:
        shader_crate = declared_shader_crate(module_crate_directory(root, name))
        if shader_crate is None:
            continue
        for directory_name in MODULE_ROOT_DIRECTORY_NAMES:
            candidate = module_crate_directory(root, shader_crate) / directory_name
            if candidate.is_dir() and candidate not in roots:
                roots.append(candidate)
    return roots


# Returns the target `directory/Cargo.toml` tags a renderer as serving through
# `renderer_target` under `[package.metadata.pill]`, or None when the directory
# holds no readable manifest, carries no tag, or the tag is no cfg predicate.
def declared_renderer_target(directory: Path):
    manifest_path = directory / PROJECT_MANIFEST_FILE_NAME
    if not manifest_path.is_file():
        return None
    try:
        with manifest_path.open("rb") as handle:
            manifest = tomllib.load(handle)
    except (OSError, tomllib.TOMLDecodeError):
        return None
    pill_metadata = manifest.get("package", {}).get("metadata", {}).get("pill", {})
    renderer_target = pill_metadata.get(RENDERER_TARGET_TAG)
    if not isinstance(renderer_target, str) or not cfg_predicate(renderer_target):
        return None
    return renderer_target


# Returns whether the renderer `directory` tags itself for the embedded device target
# through `renderer_target` under `[package.metadata.pill]`.
def renderer_serves_embedded(root: Path, renderer: str) -> bool:
    """Whether a renderer is written for the device.

    The tag says which platform a renderer serves: the software renderer tags
    `cfg(target_os = "espidf")` and the GPU one tags nothing. A build that names
    an embedded device config links the renderer its modules enable, so an embedded device build is only
    a build this generator can make when that renderer serves the device.
    """
    renderer_target = declared_renderer_target(module_crate_directory(root, renderer))
    return bool(renderer_target) and "espidf" in renderer_target


# Yields the directory of every editor module, in directory name order: each
# crate directly under `modules/editor/` whose manifest tags `editor_frontend`
# (any frontend when it is None). The executables and the shared core carry no
# tag, and the host's `generated/` wrappers are never searched.
def editor_module_directories(root: Path, editor_frontend=None):
    editor_root = root / EDITOR_DIRECTORY
    if not editor_root.is_dir():
        return
    for directory in sorted(editor_root.iterdir()):
        if not directory.is_dir() or directory.name == EDITOR_GENERATED_DIRECTORY_NAME:
            continue
        if declared_package_name(directory) is None:
            continue
        frontend_tag = declared_editor_frontend(directory)
        if frontend_tag is None:
            continue
        if editor_frontend is None or frontend_tag == editor_frontend:
            yield directory


# Finds the directory of the module crate whose manifest declares
# `crate_name`: an extension crate, the way the host's `find_extension_crate`
# does, or one of the editor's own modules. Falls back to the conventional
# `modules/extensions/<crate>/modules/runtime` when no folder holds the crate,
# so a missing crate is reported as missing.
def module_crate_directory(root: Path, crate_name: str) -> Path:
    conventional_directory = (
        root
        / EXTENSION_DIRECTORY
        / crate_name
        / EXTENSION_MODULES_DIRECTORY
        / EXTENSION_RUNTIME_DIRECTORY
    )
    for crate_directory in extension_crate_directories(root):
        if declared_package_name(crate_directory) == crate_name:
            return crate_directory
    for crate_directory in editor_module_directories(root):
        if declared_package_name(crate_directory) == crate_name:
            return crate_directory
    return conventional_directory


def repository_root() -> Path:
    """Returns the repository root, three levels above this script."""
    return Path(__file__).resolve().parent.parent.parent


def load_settings(project_root: Path) -> dict:
    """Loads the project's settings file, or raises FileNotFoundError.

    One loader serves every key, so a generator that reads three keys parses
    the file once per key but always agrees with itself about the shape. When
    [`INCLUDE_LOCAL_SETTINGS`] is set, `project_settings.local.yaml` is merged
    over it, entry by entry and module by module.
    """
    settings_path = project_root / PROJECT_SETTINGS_FILE_NAME
    if not settings_path.is_file():
        raise FileNotFoundError(
            f"no {PROJECT_SETTINGS_FILE_NAME} in project root {project_root}"
        )
    with settings_path.open(encoding="utf-8") as handle:
        data = yaml.safe_load(handle) or {}
    if not isinstance(data, dict):
        raise ValueError(f"{settings_path}: the top level is not a mapping")
    local_path = project_root / LOCAL_PROJECT_SETTINGS_FILE_NAME
    if INCLUDE_LOCAL_SETTINGS and local_path.is_file():
        with local_path.open(encoding="utf-8") as handle:
            local = yaml.safe_load(handle) or {}
        if not isinstance(local, dict):
            raise ValueError(f"{local_path}: the top level is not a mapping")
        data = merge_settings(data, local)
    return data


def merge_settings(base: dict, override: dict) -> dict:
    """Returns `base` with `override` laid over it, table by table."""
    merged = dict(base)
    for key, value in override.items():
        if isinstance(value, dict) and isinstance(merged.get(key), dict):
            merged[key] = merge_settings(merged[key], value)
        else:
            merged[key] = value
    return merged


def settings_section(project_root: Path, entry: str) -> dict:
    """Returns one entry's settings (`host`, `engine` or `editor`)."""
    section = load_settings(project_root).get(entry) or {}
    if not isinstance(section, dict):
        raise ValueError(
            f"{project_root / PROJECT_SETTINGS_FILE_NAME}: `{entry}:` must be a mapping"
        )
    return section


def load_module_list(project_root: Path) -> list:
    """Loads the modules this build links: the enabled ones, plus the data
    crate each enabled module declares in its own manifest.

    A renderer names the crate it draws with (`renderer_data`), so a project
    lists the renderer and gets that crate with it. Listing the crate too stays
    legal: it is already in the list and is not added twice. `host.renderer:
    none` adds nothing, because a build that draws with no renderer needs no
    crate for one.
    """
    enabled = load_listed_module_list(project_root)
    settings_path = project_root / PROJECT_SETTINGS_FILE_NAME
    requested = str(settings_section(project_root, "host").get("renderer") or "").strip()
    if requested == NO_RENDERER:
        return enabled
    disabled = load_disabled_module_list(project_root)
    root = repository_root()
    modules = list(enabled)
    for name in enabled:
        data_crate = declared_renderer_data(module_crate_directory(root, name))
        if data_crate is None or data_crate == name:
            continue
        if data_crate in disabled:
            raise ValueError(
                f"{settings_path}: renderer {name} draws with {data_crate}, which the "
                "project lists with `enabled: false`: drop that entry, because the "
                "renderer brings the crate"
            )
        if data_crate not in modules:
            modules.append(data_crate)
    return modules


def load_listed_module_list(project_root: Path) -> list:
    """Loads the modules the file turns on, in the order it lists them."""
    settings_path = project_root / PROJECT_SETTINGS_FILE_NAME
    modules = load_settings(project_root).get("modules") or {}
    if not isinstance(modules, dict):
        raise ValueError(f"{settings_path}: `modules:` must be a mapping of module entries")
    enabled = []
    for name, entry in modules.items():
        if entry is None:
            continue
        if not isinstance(entry, dict):
            raise ValueError(f"{settings_path}: `modules.{name}` must be a mapping")
        if entry.get("enabled") is True:
            enabled.append(str(name))
    return enabled


def load_disabled_module_list(project_root: Path) -> list:
    """Loads the modules the file turns off, in the order it lists them."""
    modules = load_settings(project_root).get("modules") or {}
    if not isinstance(modules, dict):
        raise ValueError(
            f"{project_root / PROJECT_SETTINGS_FILE_NAME}: `modules:` must be a mapping "
            "of module entries"
        )
    return [
        str(name)
        for name, entry in modules.items()
        if isinstance(entry, dict) and entry.get("enabled") is False
    ]


def load_renderer(project_root: Path):
    """Returns the renderer the enabled modules select, or None for headless.

    A renderer is an enabled module whose manifest names the data crate it
    draws with (`renderer_data`). `host.renderer: none` selects none; a
    `host.renderer` name must be an enabled module. Its data crate need not be
    listed: `load_module_list` adds it.
    """
    settings_path = project_root / PROJECT_SETTINGS_FILE_NAME
    root = repository_root()
    enabled = load_module_list(project_root)
    requested = str(settings_section(project_root, "host").get("renderer") or "").strip()
    if requested == NO_RENDERER:
        return None
    if requested:
        if requested not in enabled:
            raise ValueError(
                f"{settings_path}: `host.renderer` names {requested}, which the project "
                "does not list with `enabled: true`"
            )
        renderer = requested
    else:
        renderers = [
            name
            for name in enabled
            if declared_renderer_data(module_crate_directory(root, name)) is not None
        ]
        if not renderers:
            return None
        if len(renderers) > 1:
            raise ValueError(
                f"{settings_path}: the project enables two renderers, "
                f"{renderers[0]} and {renderers[1]}: enable one"
            )
        renderer = renderers[0]
    data_crate = declared_renderer_data(module_crate_directory(root, renderer))
    if data_crate is None:
        raise ValueError(
            f"renderer {renderer} does not name its data crate: add "
            f'`{RENDERER_DATA_TAG} = "<crate>"` under [package.metadata.pill] '
            "in its manifest"
        )
    return renderer


def load_renderer_features(project_root: Path) -> list:
    """Returns the renderer build options the project turns on, by name.

    A build option is a module setting under `modules.<renderer>.build`; the
    option's name is the cargo feature it turns on. The renderer's manifest
    declares which features it has, and the host and this generator check the
    name against it.
    """
    renderer = load_renderer(project_root)
    if renderer is None:
        return []
    modules = load_settings(project_root).get("modules") or {}
    entry = modules.get(renderer) or {}
    build = entry.get("build") or {}
    if not isinstance(build, dict):
        raise ValueError(
            f"{project_root / PROJECT_SETTINGS_FILE_NAME}: `modules.{renderer}.build` "
            "must be a mapping of option names to true or false"
        )
    return [str(name) for name, enabled in build.items() if enabled is True]


# The log levels the `logging:` section accepts, as `pill_player::LoggingSettings`
# reads them.
LOG_LEVELS = {"off", "error", "warn", "info", "debug", "trace"}

# The timestamp formats `logging: timestamp:` accepts, as
# `pill_core::telemetry::TimestampFormat` reads them.
TIMESTAMP_FORMATS = {"date_time", "time"}

# The renderer's setting entry: every value the bundle's profile carries is a
# setting there, so the resolver has already applied the embedded device config and the target
# by the time this generator reads them.
SOFTWARE_RENDERER_MODULE = "pill_software_renderer"

# What a build does with something the embedded device cannot draw, when the project
# names no policy.
DEFAULT_ON_UNSUPPORTED = "degrade"

# Where an embedded device config's settings live, relative to the repository root: a build names
# a folder here, and its `sdk_config` and `memory_partitions_config.csv` are
# what an embedded device build of that embedded device config reads. The renderer's numbers come from
# the same folder's `pill_software_renderer.yaml`, through the resolver.
EMBEDDED_DEVICE_CONFIGS_DIRECTORY = (
    Path("modules") / "frontends" / "pill_embedded" / "res" / "embedded_device_configs"
)

# The variable `devops/core/build.py` writes the target's embedded device config into, and the
# embedded device config an embedded device build uses when its target names none, as that file
# spells them.
EMBEDDED_DEVICE_CONFIG_ENV = "PILL_EMBEDDED_DEVICE_CONFIG"
DEFAULT_EMBEDDED_DEVICE_CONFIG = "esp32_c6_devkitc_1_n8"

# The Rust spelling of each value a profile writes in snake_case, with the type
# that names the variant, so the bundle builds the profile as a literal instead
# of parsing it on the device.
PROFILE_VARIANTS = {
    "shading_methods": ("ShadingMethod", {"flat": "Flat", "gouraud": "Gouraud", "per_pixel": "PerPixel"}),
    "default_shading_method": (
        "ShadingMethod",
        {"flat": "Flat", "gouraud": "Gouraud", "per_pixel": "PerPixel"},
    ),
    "offscreen_formats": ("OffscreenFormat", {"rgba8": "Rgba8", "rgba16f": "Rgba16f"}),
    "offscreen_memory": (
        "OffscreenMemory",
        {"unavailable": "Unavailable", "internal": "Internal", "psram": "Psram"},
    ),
    "double_buffering": (
        "DoubleBuffering",
        {
            "unavailable": "Unavailable",
            "psram_framebuffer": "PsramFramebuffer",
            "internal_strips": "InternalStrips",
        },
    ),
    "sky": ("SkySupport", {"clear_or_gradient": "ClearOrGradient", "per_pixel": "PerPixel"}),
    "filtering": ("Filtering", {"nearest": "Nearest", "bilinear": "Bilinear"}),
}


def check_log_level(settings_path: Path, where: str, level) -> str:
    """Returns `level` lowercased, or raises ValueError naming `where`."""
    text = str(level).strip().lower()
    if text not in LOG_LEVELS:
        raise ValueError(
            f"{settings_path}: `logging:` {where} has level `{level}`; use "
            "off, error, warn, info, debug or trace"
        )
    return text


def load_logging(project_root: Path):
    """Loads `host.logging` as
    (level, timestamp, source_location, [(target, level), ...]).

    `level`, `timestamp` and `source_location` are None when the section does
    not set them.

    Validated here exactly as the development host validates it, so the
    generated bundle only ever carries settings the runtime can read. Raises
    ValueError on an unknown key, level, timestamp format, or target.
    """
    settings_path = project_root / PROJECT_SETTINGS_FILE_NAME
    section = settings_section(project_root, "host").get("logging") or {}
    if not isinstance(section, dict):
        raise ValueError(f"{settings_path}: `host.logging:` must be a mapping")
    unknown = set(section) - {"level", "timestamp", "source_location", "targets"}
    if unknown:
        raise ValueError(f"{settings_path}: `logging:` has unknown keys {sorted(unknown)}")
    level = section.get("level")
    level = None if level is None else check_log_level(settings_path, "`level`", level)
    timestamp = section.get("timestamp")
    if timestamp is not None:
        timestamp = str(timestamp).strip().lower()
        if timestamp not in TIMESTAMP_FORMATS:
            raise ValueError(
                f"{settings_path}: `logging:` has timestamp `{section['timestamp']}`; "
                "use date_time or time"
            )
    source_location = section.get("source_location")
    if source_location is not None and not isinstance(source_location, bool):
        raise ValueError(
            f"{settings_path}: `logging:` has source_location `{source_location}`; "
            "use true or false"
        )
    targets = []
    for target, target_level in (section.get("targets") or {}).items():
        target = str(target)
        if not target or not all(c.isascii() and (c.isalnum() or c in "_-.:") for c in target):
            raise ValueError(f"{settings_path}: `logging:` target `{target}` is not a log target")
        targets.append((target, check_log_level(settings_path, f"target `{target}`", target_level)))
    # The host reads the targets into a sorted map; the bundle keeps that order.
    targets.sort()
    return level, timestamp, source_location, targets


def load_debug_draw(project_root: Path) -> bool:
    """Loads `engine.debug_draw`: whether the build starts with debug drawing
    on. Absent means off. Raises ValueError on anything but a bool.
    """
    settings_path = project_root / PROJECT_SETTINGS_FILE_NAME
    value = settings_section(project_root, "engine").get("debug_draw", False)
    if value is None:
        return False
    if not isinstance(value, bool):
        raise ValueError(f"{settings_path}: `engine.debug_draw` is `{value}`; use true or false")
    return value


def load_frame_breakdown(project_root: Path) -> bool:
    """Loads `engine.frame_breakdown`: whether the build logs a frame breakdown
    every few seconds. Absent means off. Raises ValueError on anything but a
    bool.
    """
    settings_path = project_root / PROJECT_SETTINGS_FILE_NAME
    value = settings_section(project_root, "engine").get("frame_breakdown", False)
    if value is None:
        return False
    if not isinstance(value, bool):
        raise ValueError(
            f"{settings_path}: `engine.frame_breakdown` is `{value}`; use true or false"
        )
    return value


def load_startup_scene(project_root: Path) -> str:
    """Loads `engine.startup_scene`: the `.scene` the build loads before the
    project's `init` seeds anything. Absent means none. Raises ValueError when
    the value is not a relative `.scene` path below the asset directory.
    """
    settings_path = project_root / PROJECT_SETTINGS_FILE_NAME
    value = settings_section(project_root, "engine").get("startup_scene")
    if value is None:
        return ""
    text = str(value)
    if not text.endswith(".scene") or text.startswith(("/", "\\")) or ".." in text:
        raise ValueError(
            f"{settings_path}: `engine.startup_scene` is `{value}`; use a relative path "
            "to a .scene file"
        )
    return text


def resolve_build_target(project_root: Path, name: str) -> dict:
    """The build a `--build-target` names, as the settings resolver reports it.

    The resolver is the one reader of a project's settings, so this generator
    keeps no reader of its own: it asks for the build and writes what it is
    given. The report holds the embedded device config, the triple, the chip, the renderer the
    build links and every resolved value with its source.
    """
    settings_path = project_root / PROJECT_SETTINGS_FILE_NAME
    try:
        report = settings_tool.resolve_build(
            repository_root(), project_root, name, INCLUDE_LOCAL_SETTINGS
        )
    except ValueError as error:
        raise ValueError(f"{settings_path}: {error}")
    renderer = str(report.get("renderer") or "").strip()
    if not renderer:
        raise ValueError(
            f"{settings_path}: target `{name}` links no renderer; list one in `modules:` "
            "or name it in `host.renderer`"
        )
    embedded_device = report.get("embedded_device")
    named = os.environ.get(EMBEDDED_DEVICE_CONFIG_ENV, "").strip()
    if embedded_device and named and named != embedded_device:
        raise ValueError(
            f"{settings_path}: target `{name}` builds embedded device `{embedded_device}`, and "
            f"{EMBEDDED_DEVICE_CONFIG_ENV} names `{named}`: the embedded device config's settings and its "
            "renderer's numbers would describe two embedded device configs"
        )
    return {
        "name": name,
        "triple": report.get("triple"),
        "embedded_device": embedded_device,
        "renderer": renderer,
        "accept_fallbacks": [
            str(item) for item in (renderer_setting(report, "accept_fallbacks") or [])
        ],
        "on_unsupported": renderer_setting(report, "on_unsupported")
        or DEFAULT_ON_UNSUPPORTED,
    }


def renderer_setting(report: dict, key: str):
    """One resolved value of the renderer's own entry, or None."""
    entry = report.get("settings", {}).get(f"{SOFTWARE_RENDERER_MODULE}.{key}")
    return entry.get("value") if isinstance(entry, dict) else None


def selected_build_target(project_root: Path, name: str):
    """The target a build selected, or None when the line named none.

    A name the project does not declare is refused by the resolver rather than
    quietly generating a bundle that carries no target.
    """
    if not name:
        return None
    return resolve_build_target(project_root, name)


def resolved_software_renderer_config(project_root: Path, build_target):
    """The profile the bundle carries for the selected target, or None.

    The resolver has already applied the embedded device config and the target's own limits, and
    writes the profile in its own shape, so the bundle builds a literal from it
    and parses nothing. A build that names no embedded device config has no profile: the
    renderer keeps its own defaults, which is what a desktop build wants.
    """
    if build_target is None or build_target["triple"] is None:
        return None
    text = settings_tool.software_renderer_config(
        repository_root(), project_root, build_target["name"], INCLUDE_LOCAL_SETTINGS
    )
    try:
        return json.loads(text)
    except json.JSONDecodeError as error:
        raise ValueError(f"the resolved software renderer config does not read: {error}")


def config_literal(profile: dict) -> str:
    """One software renderer config as the `RenderProfile` literal a bundle builds.

    Every field is written out in the order `RenderProfile` declares them, and
    each variant is spelled with its own type, fully qualified: the bundle names
    no profile type in its imports, so the literal works whether or not the
    build links a renderer whose code would otherwise bring the names in.
    """

    profile_api = "pill_software_renderer_profile"

    def variant(field, value):
        type_name, spellings = PROFILE_VARIANTS[field]
        return f"{profile_api}::{type_name}::{spellings[value]}"

    def variants(field):
        return ", ".join(variant(field, value) for value in profile[field])

    def budget(field):
        value = profile[field]
        return "None" if value is None else f"Some({value})"

    features = profile["shader_features"]
    width, height = profile["max_resolution"]
    fields = [
        f'name: "{profile["name"]}".to_string()',
        f"shading_methods: vec![{variants('shading_methods')}]",
        f"default_shading_method: {variant('default_shading_method', profile['default_shading_method'])}",
        "pass_kinds: vec!["
        + ", ".join(
            f"pill_renderer_api::frame::PassKind::{kind}"
            for kind in profile["pass_kinds"]
        )
        + "]",
        f"fullscreen_downscale_at_least: {profile['fullscreen_downscale_at_least']}",
        f"offscreen_formats: vec![{variants('offscreen_formats')}]",
        f"offscreen_memory: {variant('offscreen_memory', profile['offscreen_memory'])}",
        f"ram_budget_bytes: {budget('ram_budget_bytes')}",
        f"texture_ram_budget_bytes: {budget('texture_ram_budget_bytes')}",
        f"surface_budget_bytes: {budget('surface_budget_bytes')}",
        f"flash_use_limit_permille: {profile['flash_use_limit_permille']}",
        f"double_buffering: {variant('double_buffering', profile['double_buffering'])}",
        f"max_extra_outputs: {profile['max_extra_outputs']}",
        f"sky: {variant('sky', profile['sky'])}",
        f"filtering: {variant('filtering', profile['filtering'])}",
        f"mipmaps: {'true' if profile['mipmaps'] else 'false'}",
        f"cubemaps: {'true' if profile['cubemaps'] else 'false'}",
        f"depth_bits: {profile['depth_bits']}",
        f"shader_features: {profile_api}::ShaderFeatures {{"
        f" derivatives: {'true' if features['derivatives'] else 'false'},"
        f" discard: {'true' if features['discard'] else 'false'},"
        f" storage_buffers: {'true' if features['storage_buffers'] else 'false'} }}",
        f"max_resolution: ({width}, {height})",
        f"ray_tracing: {'true' if profile['ray_tracing'] else 'false'}",
    ]
    body = "".join(f"\n        {field}," for field in fields)
    return f"{profile_api}::RenderProfile {{" + body + "\n    }}"


def build_build_target_source(build_target) -> str:
    """Renders the `build_target` module a bundle carries, or "" for none.

    `build_target` is the resolved target the build selected, or None. The
    profile itself travels as the value the renderer is handed, so this module
    names the target, the renderer, the triple and the policy, and nothing has
    to be looked up at run time.
    """
    if build_target is None:
        return ""
    target = build_target
    triple = "None" if target["triple"] is None else f'Some("{target["triple"]}")'
    fallbacks = ", ".join(f'"{item}"' for item in target["accept_fallbacks"])
    return "\n".join(
        [
            "/// The build target this bundle was generated for.",
            "///",
            "/// The software renderer config itself is the value the renderer is handed,",
            "/// so a profile's limits are written in one place only: its embedded device config.",
            "pub mod build_target {",
            "    /// The name the project gave this target.",
            f'    pub const NAME: &str = "{target["name"]}";',
            "    /// The renderer that draws on it.",
            f'    pub const RENDERER: &str = "{target["renderer"]}";',
            "    /// The triple it builds for, or `None` for the host.",
            f"    pub const TRIPLE: Option<&str> = {triple};",
            "    /// The fallbacks it accepts beyond the ones allowed by default.",
            f"    pub const ACCEPT_FALLBACKS: &[&str] = &[{fallbacks}];",
            "    /// What it does with a requirement its profile cannot meet.",
            f'    pub const ON_UNSUPPORTED: &str = "{target["on_unsupported"]}";',
            "}",
        ]
    )


def load_resolved_plan(root: Path, path: str) -> str:
    """Returns the resolved plan's JSON, or "" when the build ran no check.

    A path that names no file is an error rather than an empty plan: a build
    that meant to carry one and did not would ship a bundle drawing something
    other than what its check agreed to.
    """
    if not path:
        return ""
    plan = Path(path)
    if not plan.is_absolute():
        plan = root / plan
    if not plan.is_file():
        raise ValueError(f"the resolved plan {plan} does not exist")
    return plan.read_text(encoding="utf-8").strip()


def load_resolved_settings(root: Path, path: str) -> str:
    """Returns the resolved settings' JSON, or "" when the build carries none.

    A path that names no file is an error rather than an empty payload: a build
    that meant to bake a project's settings and did not would ship a game whose
    modules run at their declared defaults.
    """
    if not path:
        return ""
    settings = Path(path)
    if not settings.is_absolute():
        settings = root / settings
    if not settings.is_file():
        raise ValueError(f"the resolved settings {settings} do not exist")
    return settings.read_text(encoding="utf-8").strip()


def settings_for_linked_entries(settings_json, modules, renderer) -> str:
    """Keeps the resolved entries this build links, and drops the rest.

    A project lists what a development run loads; a shipped build links a subset
    of it - a renderer a headless build does not draw with, a module the target
    turns off. The resolution covers every entry the project's file mentions, so
    the payload is narrowed to the entries the binary carries, plus the three the
    host reads itself. What is left is exactly what startup can apply, and the
    game then has nothing to warn about.
    """
    if not settings_json:
        return ""
    document = json.loads(settings_json)
    linked = set(modules)
    if renderer:
        linked.add(renderer)
    linked.update(HOST_SETTINGS_ENTRIES)
    entries = document.get("entries") or {}
    document["entries"] = {
        entry: values for entry, values in entries.items() if entry in linked
    }
    return json.dumps(document, indent=None, separators=(",", ":"))


def build_resolved_settings_source(settings_json) -> str:
    """Renders the `resolved_settings` module a bundle carries, or "" for none.

    `settings_json` is what `pill_settings baked` printed, or None when the build
    baked no settings. It travels as JSON for the same reason the plan does: the
    values keep their exact kinds, and the bundle names no engine type for them.
    The engine's own reader parses it at startup, after the modules have
    registered.
    """
    if not settings_json:
        return ""
    if '"#' in settings_json:
        raise ValueError(
            "the resolved settings hold `\"#`, which the bundle cannot carry"
        )
    return "\n".join(
        [
            "/// The settings this build resolved, which the game applies at start.",
            "///",
            "/// Every value with the layer that set it, as JSON: a shipped build",
            "/// has no settings file, so this is where a project's values reach it.",
            "pub mod resolved_settings {",
            "    /// The resolution, as the settings tool wrote it.",
            '    pub const JSON: &str = r#"' + settings_json + '"#;',
            "}",
        ]
    )


def build_resolved_plan_source(plan_json) -> str:
    """Renders the `resolved_plan` module a bundle carries, or "" for none.

    `plan_json` is the text the capability check wrote, or None when the build
    ran no check. The plan travels as JSON, exactly as the check wrote it. The
    software renderer reads it when it attaches, through `set_build_plan`, so
    each material draws at the shading method the check agreed to. The plan also names
    the project shaders this build generates code for (`plan_shader_names`). A
    raw string carries it, and a plan with `"#` in it is refused rather than
    emitted broken.
    """
    if not plan_json:
        return ""
    if '"#' in plan_json:
        raise ValueError("the resolved plan holds `\"#`, which the bundle cannot carry")
    return "\n".join(
        [
            "/// The plan the capability check resolved for this target.",
            "///",
            "/// What the check planned for each material, pass and texture, as",
            "/// JSON. The software renderer reads it when it attaches, so every",
            "/// material draws at the shading method the check agreed to.",
            "pub mod resolved_plan {",
            "    /// The plan, as the check wrote it.",
            '    pub const JSON: &str = r#"' + plan_json + '"#;',
            "}",
        ]
    )


# The prefix the resolved plan puts in front of a shader's path: it names the
# file from the project root, while the asset store names the same file from
# `res`, which is the name a renderer looks it up by.
PLAN_RES_PREFIX = ASSETS_DIRECTORY_NAME + "/"


def plan_shader_names(plan_json):
    """Returns the shader names the resolved plan keeps, in its order.

    An empty plan, or one that lists no shaders, keeps none: a build then
    generates no project shader code at all.
    """
    if not plan_json:
        return []
    plan = json.loads(plan_json)
    names = plan.get("shaders") or []
    if not isinstance(names, list):
        raise ValueError("the resolved plan's `shaders` is not a list")
    return [str(name) for name in names]


def shader_asset_name(shader_name):
    """The name a shader ships under, which is what a renderer looks it up by.

    The plan names a shader by its source path from the project root
    (`res/shaders/x_fragment.hlsl`); the asset store names the same file from
    its `res` root.
    """
    if shader_name.startswith(PLAN_RES_PREFIX):
        return shader_name[len(PLAN_RES_PREFIX) :]
    return shader_name


def shader_module_name(shader_name):
    """The Rust module identifier one shader's generated code is written under."""
    stem = Path(shader_name).name
    for suffix in (".hlsl", ".wgsl"):
        if stem.endswith(suffix):
            stem = stem[: -len(suffix)]
            break
    cleaned = "".join(character if character.isalnum() else "_" for character in stem)
    if not cleaned or cleaned[0].isdigit():
        cleaned = "shader_" + cleaned
    return cleaned


def build_project_shaders_source(shader_modules):
    """Renders the `project_shaders` module a bundle carries, or "" for none.

    `shader_modules` is one `(module, shader_name)` pair per shader this build
    generated code for: the identifier its file was written under, and the name
    the plan kept. Each module is a file beside the table, which is where the
    build writes what the translator emitted; the table is what the renderer
    looks a shader up in, by the name its asset carries.
    """
    if not shader_modules:
        return ""
    lines = [
        "/// The code this build generated for the project's own shaders.",
        "///",
        "/// The renderer draws an instance through the entry whose name matches",
        "/// its shader asset, and leaves a shader with no entry to the flat shading method.",
        "pub mod project_shaders {",
    ]
    for module, shader_name in shader_modules:
        lines.append(f"    // The {shader_asset_name(shader_name)} shader.")
        lines.append(f"    mod {module};")
    lines += [
        "",
        "    /// One entry per shader, keyed by the name its asset carries.",
        "    pub static SHADERS: &[pill_shader_runtime::GeneratedProjectShader] = &[",
    ]
    for module, shader_name in shader_modules:
        lines += [
            "        pill_shader_runtime::GeneratedProjectShader {",
            f"            info: &{module}::SHADER_INFO,",
            f"            fragment: {module}::fragment,",
            "        },",
        ]
    lines += ["    ];", "}"]
    return "\n".join(lines)


def shader_emit_requests(root, plan_json, shader_roots=()):
    """Returns one emit request per shader the resolved plan keeps.

    A request names the shader's asset name, the two stage files the translator
    reads and the module its output goes under. The fragment is the WGSL the
    cook wrote beside the source; the vertex stage is the one the shader's
    `.meta` names, which may live in the project's `res` or in a linked shader
    crate's. A stage no root holds is an error rather than a shader drawn flat:
    the build agreed to draw this shader when it kept it.
    """
    requests = []
    for name in plan_shader_names(plan_json):
        source = Path(root) / name
        meta = source.with_suffix(source.suffix + ".meta")
        if not meta.is_file():
            raise ValueError(f"the plan keeps {name}, which has no .meta beside it")
        settings = yaml.safe_load(meta.read_text(encoding="utf-8")) or {}
        vertex_relative = (settings.get("settings") or {}).get("vertex")
        if not vertex_relative:
            raise ValueError(f"{meta} names no vertex stage")
        fragment = source.with_suffix(".wgsl")
        if not fragment.is_file():
            raise ValueError(f"{name} has no cooked {fragment.name} beside it")
        requests.append(
            {
                "asset_name": shader_asset_name(name),
                "module": shader_module_name(name),
                "vertex": find_stage_file(root, vertex_relative, shader_roots),
                "fragment": fragment,
            }
        )
    return requests


def find_stage_file(root, relative, shader_roots=()):
    """Returns the file `relative` names, searching the project before `shader_roots`.

    A stage's path is written from an asset root, so the same name may be the
    project's own file or one a linked shader crate ships. The project wins,
    which is how the asset store resolves it too.
    """
    candidates = [Path(root) / ASSETS_DIRECTORY_NAME / relative]
    candidates += [Path(shader_root) / relative for shader_root in shader_roots]
    for candidate in candidates:
        if candidate.is_file():
            return candidate
    raise ValueError(f"no asset root holds {relative}")


# The file the build reads to know which shaders to emit, and the directory the
# emitted modules land in: the table's `mod` lines resolve there.
SHADER_REQUEST_FILE_NAME = "shader_emit_requests.json"
SHADER_MODULE_DIRECTORY = Path("src") / "project_shaders"


def write_shader_requests(
    bundle_directory, project_root, plan_json, shader_modules, shader_roots
):
    """Writes the emit requests a build runs, and clears modules it left behind.

    This generator does not run the translator: a build does, and it reads this
    list to know what to emit and where each module goes. A bundle that keeps no
    shaders gets an empty list and no module directory, so a stale module from an
    earlier build cannot be linked by accident.
    """
    module_directory = bundle_directory / SHADER_MODULE_DIRECTORY
    requests = []
    if shader_modules:
        requests = [
            {
                "asset_name": request["asset_name"],
                "module": request["module"],
                "vertex": str(request["vertex"]),
                "fragment": str(request["fragment"]),
            }
            for request in shader_emit_requests(project_root, plan_json, shader_roots)
        ]
    kept = {f"{request['module']}.rs" for request in requests}
    if module_directory.is_dir():
        for stale in module_directory.glob("*.rs"):
            if stale.name not in kept:
                stale.unlink()
    if requests:
        module_directory.mkdir(parents=True, exist_ok=True)
    write_if_changed(
        bundle_directory / SHADER_REQUEST_FILE_NAME,
        json.dumps(requests, indent=2) + "\n",
    )


def build_logging_literal(logging) -> str:
    """Renders the `StaticLogging` expression for the loaded `logging:` section."""
    level, timestamp, source_location, targets = logging
    if level is None and timestamp is None and source_location is None and not targets:
        return "StaticLogging::NONE"
    level_text = "None" if level is None else f'Some("{level}")'
    timestamp_text = "None" if timestamp is None else f'Some("{timestamp}")'
    location_text = "None" if source_location is None else f"Some({str(source_location).lower()})"
    pairs = ", ".join(f'("{target}", "{target_level}")' for target, target_level in targets)
    return (
        f"StaticLogging {{ level: {level_text}, timestamp: {timestamp_text}, "
        f"source_location: {location_text}, targets: &[{pairs}] }}"
    )


def modules_with_renderer_data(root: Path, renderer, modules: list) -> list:
    """Puts the renderer's data crate first in the module list, once.

    The data crate is the one the renderer's manifest names through
    `renderer_data`; a renderer that names none is an error rather than a
    silently different module set. The renderer itself is dropped from the
    list: a shipped build links it as its own dependency, and the development
    host loads it only through the renderer module.
    """
    if renderer is None:
        return list(modules)
    data = declared_renderer_data(module_crate_directory(root, renderer))
    if data is None:
        raise ValueError(
            f"renderer {renderer} does not name its data crate: add "
            f'`{RENDERER_DATA_TAG} = "<crate>"` under [package.metadata.pill] '
            "in its manifest"
        )
    return [data] + [
        name for name in modules if name.strip() not in (data, renderer)
    ]


def module_asset_roots(root: Path, modules: list) -> list:
    """Returns the asset roots every linked module ships, in load order.

    `modules` is the final static module list (the renderer's data crate first)
    plus any other linked module. Only directories that exist are roots: a
    module that ships nothing beside its code contributes none.
    """
    roots = []
    for name in modules:
        crate_directory = module_crate_directory(root, name)
        for directory_name in MODULE_ROOT_DIRECTORY_NAMES:
            candidate = crate_directory / directory_name
            if candidate.is_dir():
                roots.append(candidate)
    return roots


def load_project_name(project_root: Path) -> str:
    """Loads the required project `name` from the settings file.

    The name drives the artifact filename and the window title, so a settings
    file without one is an error, not a silent default.

    Raises FileNotFoundError when the settings file is missing, ValueError when
    it does not declare a `name`.
    """
    settings_path = project_root / PROJECT_SETTINGS_FILE_NAME
    if not settings_path.is_file():
        raise FileNotFoundError(
            f"no {PROJECT_SETTINGS_FILE_NAME} in project root {project_root}"
        )
    with settings_path.open(encoding="utf-8") as handle:
        data = yaml.safe_load(handle) or {}
    name = str(data.get("name") or "").strip()
    if not name:
        raise ValueError(
            f"{settings_path} must declare a `name` (used for the window title)"
        )
    return name


def load_build_binary_name(project_root: Path) -> str:
    """Loads the required `build_binary_name` from the settings file.

    It is the artifact file base, so it must contain only letters, digits and
    underscores (no spaces or special characters). Raises FileNotFoundError
    when the settings file is missing, ValueError when it is missing/invalid.
    """
    settings_path = project_root / PROJECT_SETTINGS_FILE_NAME
    if not settings_path.is_file():
        raise FileNotFoundError(
            f"no {PROJECT_SETTINGS_FILE_NAME} in project root {project_root}"
        )
    with settings_path.open(encoding="utf-8") as handle:
        data = yaml.safe_load(handle) or {}
    value = str(data.get("build_binary_name") or "").strip()
    if not value or not all(
        c.isascii() and (c.isalnum() or c == "_") for c in value
    ):
        raise ValueError(
            f"{settings_path} must declare a `build_binary_name` with only "
            "letters, digits and underscores (no spaces or special characters)"
        )
    return value


def load_project_package_name(project_root: Path) -> str:
    """Reads the project package name from its Cargo.toml.

    The manifest is scanned line-by-line for the `[package]` table's `name`,
    which is all the generator needs; no TOML parser is required.
    """
    manifest_path = project_root / PROJECT_MANIFEST_FILE_NAME
    if not manifest_path.is_file():
        raise FileNotFoundError(
            f"no {PROJECT_MANIFEST_FILE_NAME} in project root {project_root}"
        )
    in_package_table = False
    for line in manifest_path.read_text(encoding="utf-8").splitlines():
        stripped = line.strip()
        if stripped.startswith("["):
            in_package_table = stripped == "[package]"
            continue
        if in_package_table and stripped.startswith("name"):
            value = stripped.split("=", 1)[1].strip().strip('"').strip("'")
            return value
    raise ValueError(f"no package name in {manifest_path}")


def project_declares_register(project_root: Path) -> bool:
    """Whether the project exports a `register` half of its entry point.

    `#[pill_project(register = register)]` names a `pub fn register` in the
    project's own sources; a project without one seeds everything from its
    `init`. The generated bundle points the static backend at that function
    only when it exists, and at the player's no-op otherwise. Scanned rather
    than compiled because the generator must not build the project to
    describe it.
    """
    sources = project_root / PROJECT_SOURCE_DIRECTORY_NAME
    if not sources.is_dir():
        return False
    for source in sources.rglob("*.rs"):
        if "pub fn register(" in source.read_text(encoding="utf-8", errors="replace"):
            return True
    return False


def load_project_features(project_root: Path) -> set:
    """Reads the feature names the project declares in its Cargo.toml [features].

    The bundle can enable a project feature only when the project declares it,
    so the generator filters the requested names against this table. A managed
    project declares no cargo features, so this is only called for native ones.
    """
    manifest_path = project_root / PROJECT_MANIFEST_FILE_NAME
    if not manifest_path.is_file():
        raise FileNotFoundError(
            f"no {PROJECT_MANIFEST_FILE_NAME} in project root {project_root}"
        )
    return declared_feature_names(manifest_path)


def declared_feature_names(manifest_path: Path) -> set:
    """Reads the feature names a Cargo manifest declares in its `[features]`.

    Parsed line-by-line like the package name; no TOML parser is required.
    Only lines that assign a name count, so the entries of a feature whose list
    spans several lines are not mistaken for features of their own.
    """
    if not manifest_path.is_file():
        return set()
    in_features_table = False
    features = set()
    for line in manifest_path.read_text(encoding="utf-8").splitlines():
        stripped = line.strip()
        if stripped.startswith("["):
            in_features_table = stripped == "[features]"
            continue
        if in_features_table and stripped and not stripped.startswith("#"):
            if "=" not in stripped:
                continue
            name = stripped.split("=", 1)[0].strip().strip('"').strip("'")
            if name:
                features.add(name)
    return features


def renderer_features_for_link(root: Path, renderer, requested: list) -> list:
    """Returns the `renderer_features:` names the linked renderer can carry.

    A name has to be one the renderer's manifest declares, or the project is
    asking for something this renderer does not have - which is reported rather
    than dropped.
    """
    if not renderer:
        return []
    declared = declared_feature_names(
        module_crate_directory(root, renderer) / PROJECT_MANIFEST_FILE_NAME
    )
    unknown = [name for name in requested if name not in declared]
    if unknown:
        raise ValueError(
            f"`renderer_features:` names {', '.join(unknown)}, which {renderer} "
            "does not declare"
        )
    return list(requested)


def find_csproj_manifest(project_root: Path) -> Path:
    """Locates the single `.csproj` manifest inside a project directory.

    Raises ValueError when the directory contains no `.csproj` file.
    """
    matches = sorted(project_root.glob("*.csproj"))
    if not matches:
        raise ValueError(f"no .csproj file found in project root {project_root}")
    return matches[0]


def project_kind(project_root: Path) -> str:
    """Returns 'native' for a Cargo crate, 'managed' for a dotnet-built project.

    A project declares its scripting language by its manifest: a `Cargo.toml`
    is native, a `*.csproj` is managed. Anything else is an error, because the
    generator cannot name a project it cannot build.
    """
    if (project_root / PROJECT_MANIFEST_FILE_NAME).is_file():
        return "native"
    if find_csproj_manifest(project_root):
        return "managed"
    raise ValueError(
        f"project root {project_root} has neither {PROJECT_MANIFEST_FILE_NAME} "
        "nor a .csproj file; a shipping project must be one or the other"
    )


def manifest_relative_path(from_directory: Path, target: Path) -> str:
    """Computes a Cargo `path` dependency relative to `from_directory`, using /."""
    return os.path.relpath(target, from_directory).replace(os.sep, "/")


def build_cargo_manifest(
    bundle_directory: Path,
    project_root: Path,
    package_name: str,
    modules: list,
    project_features: set,
    root: Path,
    managed: bool = False,
    renderer=None,
    renderer_features=None,
    packs_assets: bool = False,
    shader_modules=None,
    has_config_literal: bool = False,
    names_renderer_api=None,
) -> str:
    """Builds the generated bundle's Cargo.toml text.

    `renderer` is the renderer this build links, or None for a headless one: it
    is the crate the modules enable, so the bundle depends on it directly and
    lets no cfg decide.
    `renderer_features` is the feature names this build turns on in it, from
    `renderer_features_for_link`.
    `packs_assets` adds the asset packer the bundle's build script runs.
    `has_config_literal` says the build writes the target's profile into its
    source, from `resolved_software_renderer_config`.
    `names_renderer_api` adds the contract crate the generated profile literal
    and the project-shader table are written against. It defaults to whether
    this build has either, so a caller cannot forget it.
    `shader_modules` is one `(module, shader_name)` pair per project shader this
    build generated code for; the bundle then depends on the crate its table is
    typed with.
    """
    config_literal = has_config_literal
    if names_renderer_api is None:
        names_renderer_api = bool(shader_modules)
    lines = [
        "[package]",
        f'name = "{BUNDLE_CRATE_NAME}"',
        'version = "0.0.0"',
        'edition = "2021"',
        # Without assets there is no build script. Saying so explicitly makes
        # cargo ignore a `build.rs` left behind by an earlier project's bundle
        # (it is gitignored, so restoring the stub does not remove it).
        *([] if packs_assets else ["build = false"]),
        "",
        "# Explicit opt-out for workspace lints.",
        "[lints]",
        "",
        "[dependencies]",
        # The runtime, so the table can name StaticModule / StaticProjectBackend.
        "pill_player = { path = "
        f'"{manifest_relative_path(bundle_directory, root / RUNTIME_CRATE_DIRECTORY)}" }}',
    ]
    if shader_modules:
        # The crate the generated shader table's values are typed with.
        lines.append(
            "pill_shader_runtime = { path = "
            f'"{manifest_relative_path(bundle_directory, root / SHADER_RUNTIME_CRATE_DIRECTORY)}" }}'
        )
    if config_literal:
        # The crate the profile literal's values are typed with: the renderer that
        # draws under a profile owns its vocabulary, so the bundle names that crate.
        lines.append(
            "pill_software_renderer_profile = { path = "
            f'"{manifest_relative_path(bundle_directory, root / PROFILE_CRATE_DIRECTORY)}" }}'
        )
    if names_renderer_api:
        # The renderer contract: the window and future an attach entry point
        # names. Written fully qualified in the generated source, so the crate
        # has to be here by name.
        lines.append(
            "pill_renderer_api = { path = "
            f'"{manifest_relative_path(bundle_directory, root / RENDERER_API_CRATE_DIRECTORY)}" }}'
        )
    if managed:
        # The C# bridge, whose backend starts the managed project.
        lines.append(
            "pill_csharp_bridge = { path = "
            f'"{manifest_relative_path(bundle_directory, root / CSHARP_BRIDGE_CRATE_DIRECTORY)}" }}'
        )
    if not managed:
        # The native project itself, so `project::init` is nameable. Any
        # requested feature the project actually declares is enabled so the
        # static binary matches a dev build; cargo does not propagate the
        # host's features here. `rendering` is not a project feature: the
        # renderer lives outside `pill_engine`, so a windowed ship is requested
        # on the HOST (`pill_standalone/rendering`) and the filter below drops
        # the name here. A managed project is a dotnet
        # assembly, so it has no cargo dependency to declare.
        # The feature list is built outside the f-string: nesting the same
        # quote character inside an f-string expression is only valid on
        # Python 3.12+, and this script supports 3.11+.
        feature_names = ", ".join(f'"{name}"' for name in sorted(project_features))
        feature_clause = f", features = [{feature_names}]" if project_features else ""
        # Keyed by the project's own package name: the generated source names
        # the crate as `<package_name>::init`, so a fixed `project` key only
        # ever worked for a project whose package happens to be called that.
        lines.append(
            f'{package_name} = {{ path = "{manifest_relative_path(bundle_directory, project_root)}"'
            + feature_clause
            + " }",
        )
    for module in modules:
        module_directory = module_crate_directory(root, module)
        relative_path = manifest_relative_path(bundle_directory, module_directory)
        lines.append(
            f'{module} = {{ path = "{relative_path}", default-features = false }}'
        )
    if renderer:
        # The renderer, linked statically: the bundle is the only crate that
        # depends on it for real, and hands the host its two entry points.
        # Nothing loads this binary as a module, so it carries no wrapper, and
        # the cfg the build is for decided which renderer that is - long before
        # cargo runs - so the dependency itself carries no cfg.
        renderer_path = manifest_relative_path(
            bundle_directory, module_crate_directory(root, renderer)
        )
        # Default features stay off and the project's own choices are named one
        # by one: a feature reaches a shipped renderer only because a project
        # asked for it on this edge.
        feature_names = ", ".join(f'"{name}"' for name in sorted(renderer_features or []))
        feature_clause = f", features = [{feature_names}]" if feature_names else ""
        lines.append(
            f'{renderer} = {{ path = "{renderer_path}", default-features = false'
            + feature_clause
            + " }"
        )
    if packs_assets:
        # The build script packs the project's `res` directory with it.
        assets_path = manifest_relative_path(bundle_directory, root / ASSETS_CRATE_DIRECTORY)
        lines += ["", "[build-dependencies]", f'pill_assets = {{ path = "{assets_path}" }}']
    return "\n".join(lines) + "\n"


def build_build_script(
    bundle_directory: Path,
    assets_directory: Path,
    module_roots: list,
    web: bool = False,
) -> str:
    """Builds the bundle's build.rs, which packs the project's `res` and the
    asset roots every linked module ships.

    A native bundle packs into `OUT_DIR`, where `src/lib.rs` embeds it. A web
    bundle cannot embed it - the whole point of the split is that the
    module stays small - so it packs beside the crate instead, where
    the web build picks the file up and puts it next to the page.

    Every directory is named relative to the bundle, like every dependency
    path, so the generated file does not change with the checkout's location.
    A shader tree among the roots is cooked here before packing: the module's
    own build script cooks the same tree, and cargo does not order two crates'
    build scripts, so a clean build cannot assume the stage files are on disk.
    """
    relative_assets = manifest_relative_path(bundle_directory, assets_directory)
    root_lines = [
        f'        manifest_directory.join("{manifest_relative_path(bundle_directory, root)}"),'
        for root in module_roots
    ]
    if web:
        output_lines = [
            "    // Beside the crate, not in OUT_DIR: the browser fetches it, so it",
            "    // must not be inside the module.",
            f'    let output = manifest_directory.join("{WEB_PACK_DIRECTORY}")',
            f'        .join("{ASSET_PACK_FILE_NAME}");',
            f'    std::fs::create_dir_all(output.parent().expect("{WEB_PACK_DIRECTORY} has a parent"))',
            '        .unwrap_or_else(|error| panic!("cannot create {}: {error}", output.display()));',
        ]
        responsibilities = [
            "//! - Pack the project's `res` and the modules' roots beside this crate,",
            "//!   where the web build copies them next to the page: a browser build",
            "//!   fetches them instead of embedding them.",
        ]
    else:
        output_lines = [
            '    let output = std::path::PathBuf::from(std::env::var("OUT_DIR").expect("cargo sets OUT_DIR"))',
            f'        .join("{ASSET_PACK_FILE_NAME}");',
        ]
        responsibilities = [
            "//! - Pack the project's `res` and the modules' roots into `OUT_DIR`,",
            "//!   where `src/lib.rs` embeds them as the project's asset pack.",
        ]
    lines = [
        "//! Generated shipping bundle build script - do not edit. Regenerated by",
        "//! `devops/tools/generate_shipping_bundle.py`.",
        "//!",
        "//! # Responsibilities",
        "//!",
    ]
    lines += responsibilities
    lines += [
        "",
        "fn main() {",
        "    let manifest_directory = std::path::PathBuf::from(env!(\"CARGO_MANIFEST_DIR\"));",
        f'    let source = manifest_directory.join("{relative_assets}");',
        "    // The directories a linked module ships beside its code: its `res`,",
        "    // shader tree included. A packed build has no module directory left to",
        "    // declare, so the pack carries them under the same relative names.",
        "    let module_roots: Vec<std::path::PathBuf> = vec![",
    ]
    lines += root_lines
    lines += [
        "    ];",
    ]
    lines += output_lines
    lines += [
        "    // The module's build script cooks the same tree; cargo does not order",
        "    // two crates' build scripts, so a clean build cooks here before packing",
        "    // rather than pack a stage file that is not on disk yet.",
        "    // A root without shaders has nothing to cook.",
        "    for root in &module_roots {",
        "        pill_assets::cook_shader_tree(root).unwrap_or_else(|error| {",
        '            panic!("cannot cook shaders at {}: {error}", root.display())',
        "        });",
        "    }",
        "    // A project shader may include a header a module ships, so the",
        "    // modules' include directories join the project's include path after",
        "    // its own.",
        "    let module_include_directories: Vec<std::path::PathBuf> = module_roots",
        "        .iter()",
        "        .flat_map(|root| {",
        "            pill_assets::shader_tree_layout(root)",
        "                .map(|layout| layout.include_directories)",
        "                .unwrap_or_default()",
        "        })",
        "        .collect();",
        "    // The project's own shader sources have no build script either, and the",
        "    // shader importer reads the cooked file rather than the source: cook",
        "    // them beside themselves so the pack carries the same WGSL a",
        "    // development host cooks.",
        "    pill_assets::cook_shader_tree_with_include_directories(&source, &module_include_directories)",
        "        .unwrap_or_else(|error| {",
        '            panic!("cannot cook the project\'s shaders at {}: {error}", source.display())',
        "        });",
        "    let packed = pill_assets::write_asset_pack_with_roots(&source, &module_roots, &output)",
        "        .unwrap_or_else(|error| panic!(\"cannot pack {}: {error}\", source.display()));",
        "    // The directories themselves too, so an added or removed file repacks.",
        "    println!(\"cargo:rerun-if-changed={}\", source.display());",
        "    for root in &module_roots {",
        "        println!(\"cargo:rerun-if-changed={}\", root.display());",
        "    }",
        "    for file in packed {",
        "        println!(\"cargo:rerun-if-changed={}\", file.display());",
        "    }",
        "}",
    ]
    return "\n".join(lines) + "\n"


def build_library_source(
    package_name: str,
    project_name: str,
    modules: list,
    kind: str,
    project_path: str,
    bundle_directory: Path,
    workspace_root: Path,
    aot: bool = False,
    rid: str = "win-x64",
    csharp_configuration: str = DEFAULT_CSHARP_CONFIGURATION,
    renderer=None,
    packs_assets: bool = False,
    logging=(None, None, None, []),
    debug_draw: bool = False,
    frame_breakdown: bool = False,
    startup_scene: str = "",
    web: bool = False,
    build_target=None,
    software_renderer_config=None,
    resolved_plan_json: str = "",
    resolved_settings_json: str = "",
    shader_modules=None,
) -> str:
    """Builds the generated bundle's src/lib.rs text.

    `csharp_configuration` is the MSBuild configuration a managed project was
    built in (`Release` or `Debug`), which names the directories the bundle
    loads its assemblies from; a Rust project ignores it.
    `renderer` is the renderer this build links, or None for a headless one -
    the crate the project's modules enable, so `static_renderer` carries no cfg.
    `packs_assets` packs the project's `res` directory with the build script.
    `logging` is the validated `logging:` section, from `load_logging`.
    `debug_draw` is the `debug_draw:` key, from `load_debug_draw`.
    `frame_breakdown` is the `frame_breakdown:` key, from `load_frame_breakdown`.
    `web` emits the browser posture's asset fields: a fetched pack instead of
    an embedded one.
    `software_renderer_config` is the selected build's software renderer config with the embedded device config and
    the target's own limits already applied, from `resolved_software_renderer_config`, or
    None when the build names no embedded device config; the bundle then hands it to
    the renderer it links, which configures itself from it.
    `resolved_plan_json` is the plan the capability check wrote, or "" when the
    build ran no check; the bundle carries it and hands it to the renderer,
    which draws each material at the shading method the check planned.
    `resolved_settings_json` is the resolution the build starts with, from
    `pill_settings baked`, or "" for a build that carries none; the bundle then
    embeds it and the game applies the project's values at startup.
    `shader_modules` is one `(module, shader_name)` pair per project shader this
    build generated code for, from the plan; the bundle then carries the table
    the renderer looks a project shader up in, and attaches through the
    renderer's own project-shader entry point.
    """
    assets_responsibility = (
        [
            "//! - Fetch the project's asset pack beside the page instead of",
            "//!   embedding it, and describe them as the `StaticProject`",
            "//!   the browser frontends run.",
        ]
        if web
        else []
    )
    lines = [
        "//! Generated shipping bundle - do not edit. Regenerated from",
        "//! the project's `project_settings.yaml` by",
        "//! `devops/tools/generate_shipping_bundle.py`.",
        "//!",
        "//! # Responsibilities",
        "//!",
        "//! - Link the project, its modules and its renderer into one binary, and",
        "//!   describe them as the `StaticProject` the shipping frontends run.",
    ]
    lines += assets_responsibility
    lines += [
        "",
        "use pill_player::{",
        "    StaticLogging, StaticModule, StaticProject, StaticProjectBackend,",
        "    StaticRenderer,",
        "};",
        "",
        "/// Every selected extension: the renderer's data crate first, then",
        "/// `project_settings.yaml` order.",
        # One entry per line regardless of count. rustfmt collapses a
        # single-element array onto one line, so without this the generated
        # file fails `cargo fmt --check` for any project selecting exactly one
        # module - a repository-wide gate failing on output nobody edits.
        "#[rustfmt::skip]",
        "pub const STATIC_MODULES: &[StaticModule] = &[",
    ]
    for module in modules:
        lines += [
            "    StaticModule {",
            f'        name: "{module}",',
            f"        init: {module}::register,",
            "    },",
        ]
    lines += [
        "];",
        "",
        "/// The project backend for this shipping project.",
    ]
    if kind == "managed":
        # The managed backend resolves its assemblies against the engine
        # workspace root, which is where `dotnet build` produced them. The
        # emitted root is that workspace expressed relative to this bundle
        # crate, so no absolute path is ever compiled in.
        workspace_relative_path = manifest_relative_path(bundle_directory, workspace_root)
        output_directory = f"bin/{csharp_configuration}/{CSHARP_TARGET_FRAMEWORK}"
        runtime_output_subdirectory = f"{CSHARP_RUNTIME_PROJECT_SUBDIRECTORY}/{output_directory}"
        if aot:
            # The NativeAOT posture loads one published native library; the
            # project subdirectory points at the `dotnet publish` output.
            project_subdirectory = f"../{project_path}/{output_directory}/{rid}/publish"
            constructor = "native_aot"
        else:
            project_subdirectory = f"../{project_path}/{output_directory}"
            constructor = "coreclr"
        # The runtime names no C# type: the bridge's backend is handed over as
        # an external project backend, which the runtime starts after the
        # extensions and keeps alive beside the engine.
        lines += [
            "pub fn project_backend() -> StaticProjectBackend {",
            "    StaticProjectBackend::External(std::sync::Arc::new(",
            f"        pill_csharp_bridge::CSharpBackend::{constructor}(",
            "            pill_csharp_bridge::CSharpModuleConfig::new(",
            f'                "{CSHARP_RUNTIME_ASSEMBLY_NAME}",',
            f'                "{runtime_output_subdirectory}",',
            f'                "{package_name}",',
            f'                "{project_subdirectory}",',
            "            ),",
            f'            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("{workspace_relative_path}"),',
            "        ),",
            "    ))",
            "}",
        ]
    else:
        # Skipped for the same reason as the module list: rustfmt joins this
        # literal onto one line when the package name is short, so the shape
        # would depend on the project's name. A project without a `register`
        # half points the static backend at the player's no-op, which is the
        # only thing a project that seeds everything from `init` can mean.
        project_root = (bundle_directory.parent.parent / project_path).resolve()
        register_expression = (
            f"{package_name}::register"
            if project_declares_register(project_root)
            else "pill_player::no_project_registration"
        )
        lines += [
            "#[rustfmt::skip]",
            "pub fn project_backend() -> StaticProjectBackend {",
            "    StaticProjectBackend::Native {",
            f"        register: {register_expression},",
            f"        init: {package_name}::init,",
            "    }",
            "}",
        ]
    lines += [
        "",
        "/// The renderer this binary links, or `None` for a headless build.",
        "pub fn static_renderer() -> Option<StaticRenderer> {",
    ]
    # One renderer, named by the build rather than by a cfg: the generator ran
    # for this build alone, so there is nothing for cargo to choose between.
    if renderer:
        # The processor renderer draws a project's own shader from the code this
        # build generated for it, so it attaches through a wrapper that hands
        # that code over. A GPU renderer builds its pipelines from the shader
        # sources the pack carries and needs no table.
        takes_table = bool(shader_modules) and renderer == PROJECT_SHADER_RENDERER
        if takes_table:
            lines += [
                "    /// Attaches the renderer that draws the project's own shaders",
                "    /// from the code this build generated for them.",
                "    ///",
                "    /// # Safety",
                "    ///",
                "    /// The window must outlive the renderer built on it, which is",
                "    /// what the renderer's own `attach` requires.",
                "    unsafe fn project_shader_attach(",
                "        window: pill_renderer_api::RawWindowData,",
                "        width: u32,",
                "        height: u32,",
                "    ) -> pill_renderer_api::AttachFuture {",
                "        // SAFETY: the caller of this function keeps the window alive",
                "        // for as long as the renderer draws into it.",
                "        unsafe {",
                f"            {renderer}::attach_with_project_shaders(",
                "                window, width, height, &project_shaders::SHADERS,",
                "            )",
                "        }",
                "    }",
                "",
            ]
        attach_entry = "project_shader_attach" if takes_table else f"{renderer}::attach"
        # The profile stays inside the renderer that draws under it: this build
        # hands it over once, before anything attaches, and the frontend never
        # names it. A GPU renderer reads its own limits from its device and takes
        # none.
        if software_renderer_config is not None and renderer == PROJECT_SHADER_RENDERER:
            lines.append(f"    {renderer}::set_build_config({config_literal(software_renderer_config)});")
        # The plan is the check's answer for each material, pass and texture.
        # The renderer reads it when it attaches, so an embedded device draws what the
        # check agreed to instead of working the answer out again from the
        # profile alone.
        if resolved_plan_json and renderer == PROJECT_SHADER_RENDERER:
            lines.append(f"    {renderer}::set_build_plan(resolved_plan::JSON);")
        lines += [
            "    Some(StaticRenderer {",
            f"        init: {renderer}::register,",
            f"        attach: {attach_entry},",
            "    })",
        ]
    else:
        lines.append("    None")
    lines.append("}")
    project_shaders_source = build_project_shaders_source(shader_modules)
    if project_shaders_source:
        lines += ["", project_shaders_source]
    lines += [
        "",
        "/// The `logging:` section of `project_settings.yaml`.",
        # Skipped for the same reason as the module list: one generated line,
        # whatever its length, rather than whatever shape rustfmt would pick.
        "#[rustfmt::skip]",
        f"const LOGGING: StaticLogging = {build_logging_literal(logging)};",
        "",
    ]
    target_source = build_build_target_source(build_target)
    if target_source:
        lines += ["", target_source]
    plan_source = build_resolved_plan_source(resolved_plan_json)
    if plan_source:
        lines += ["", plan_source]
    settings_source = build_resolved_settings_source(resolved_settings_json)
    if settings_source:
        lines += ["", settings_source]
    lines += [
        "",
        "/// The complete shipping project: modules first, then the project.",
        "pub fn static_project() -> StaticProject {",
        "    StaticProject {",
        # The settings display name, not the crate name: this is what the host
        # logs and what the window title carries.
        f'        name: "{project_name}",',
        "        backend: project_backend(),",
        "        modules: STATIC_MODULES,",
        "        renderer: static_renderer(),",
        (
            "        asset_pack: None,"
            if web
            else (
                f'        asset_pack: Some(include_bytes!(concat!(env!("OUT_DIR"), "/{ASSET_PACK_FILE_NAME}"))),'
                if packs_assets
                else "        asset_pack: None,"
            )
        ),
        (
            f'        asset_pack_url: Some("{ASSET_PACK_FILE_NAME}"),'
            if web and packs_assets
            else "        asset_pack_url: None,"
        ),
        "        logging: LOGGING,",
        (
            "        settings: Some(resolved_settings::JSON),"
            if resolved_settings_json
            else "        settings: None,"
        ),
        f"        debug_draw: {'true' if debug_draw else 'false'},",
        f"        frame_breakdown: {'true' if frame_breakdown else 'false'},",
        (
            f'        startup_scene: Some("{startup_scene}"),'
            if startup_scene
            else "        startup_scene: None,"
        ),
        "    }",
        "}",
    ]
    return "\n".join(lines) + "\n"


def build_web_app_manifest(
    web_app_directory: Path, root: Path, editor: bool = False
) -> str:
    """Builds the web app crate's Cargo.toml text.

    An editor build links the browser editor frontend (`pill_web_editor`); a
    game build links the browser frontend (`pill_web`), so a game page never
    carries editor code. The empty `[workspace]` makes the crate its own
    workspace root: the wasm build resolves features for this crate alone, and
    cargo does not look for an enclosing workspace.
    """
    frontend_directory = WEB_EDITOR_CRATE_DIRECTORY if editor else WEB_CRATE_DIRECTORY
    frontend_path = manifest_relative_path(web_app_directory, root / frontend_directory)
    bundle_path = manifest_relative_path(web_app_directory, root / BUNDLE_DIRECTORY)
    frontend_dependency = (
        f'pill_web_editor = {{ path = "{frontend_path}" }}'
        if editor
        else f'pill_web = {{ path = "{frontend_path}" }}'
    )
    lines = [
        "[package]",
        f'name = "{WEB_APP_CRATE_NAME}"',
        'version = "0.0.0"',
        'edition = "2021"',
        "",
        "[lib]",
        'crate-type = ["cdylib"]',
        "",
        "[dependencies]",
        frontend_dependency,
        f'{BUNDLE_CRATE_NAME} = {{ path = "{bundle_path}" }}',
        'wasm-bindgen = "0.2"',
        "",
        "# Its own workspace: nothing of the engine workspace's native builds takes",
        "# part in this one.",
        "[workspace]",
        "",
        "# Sized for download: the engine workspace's profiles do not reach this workspace.",
        "[profile.release]",
        'opt-level = "z"',
        'lto = "fat"',
        "codegen-units = 1",
        "",
        "[package.metadata.wasm-pack.profile.release]",
        'wasm-opt = ["-Oz", "--strip-debug", "--strip-producers", "--enable-bulk-memory", '
        '"--enable-nontrapping-float-to-int", "--enable-sign-ext", "--enable-mutable-globals"]',
    ]
    return "\n".join(lines) + "\n"


def build_web_app_source(
    editor: bool = False, editor_frontend: str = DEFAULT_EDITOR_FRONTEND
) -> str:
    """Builds the web app crate's src/lib.rs: the browser entry point.

    `editor` emits the editor posture's entry point: the shell draws on a
    second canvas above the scene's. `editor_frontend` names the runner, and
    the only runner the page accepts is the egui one.
    """
    if editor:
        entry = (
            f"    pill_web_editor::run(\n"
            f"        {BUNDLE_CRATE_NAME}::static_project(),\n"
            f'        "{WEB_CANVAS_ID}",\n'
            f'        "{EDITOR_UI_CANVAS_ID}",\n'
            "    );"
        )
        responsibilities = (
            "//! - Run the shipping bundle's project as the egui editor in the\n"
            "//!   page's canvases when the browser has instantiated\n"
            "//!   this module: the scene below, the egui shell's UI above."
        )
    else:
        entry = (
            f'    pill_web::run({BUNDLE_CRATE_NAME}::static_project(), "{WEB_CANVAS_ID}");'
        )
        responsibilities = (
            "//! - Run the shipping bundle's project in the page's canvas when the\n"
            "//!   browser has instantiated this module."
        )
    lines = [
        "//! Generated web app - do not edit. Regenerated by",
        "//! `devops/tools/generate_shipping_bundle.py --web`.",
        "//!",
        "//! # Responsibilities",
        "//!",
        responsibilities,
        "",
        "use wasm_bindgen::prelude::wasm_bindgen;",
        "",
        "/// The entry point the browser calls once the module is instantiated.",
        "#[wasm_bindgen(start)]",
        "pub fn start() {",
        entry,
        "}",
    ]
    return "\n".join(lines) + "\n"


def write_if_changed(path: Path, content: str) -> bool:
    """Writes content only when it differs; returns True when written."""
    if path.is_file() and path.read_text(encoding="utf-8") == content:
        return False
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding="utf-8", newline="")
    return True


# The tracked bundle files between generations: a crate with no project, no
# module table and no dependencies, whose only job is to keep
# `pill_standalone`'s optional path dependency resolvable on a fresh clone, and
# to refuse to compile so nothing type-checks against it by accident.
#
# A generation is one project's build artifact, so it is never committed:
# `--restore-stub` puts these bytes back, the gate runs it after its shipping
# clippy step, and `devops/tests/test_shipping_smoke.py` refuses a committed
# generation before it builds anything.
STUB_MANIFEST = """\
# The committed face of the shipping bundle: a crate with no dependencies that
# exists so `pill_standalone`'s optional path dependency resolves on a fresh
# clone. `devops/tools/generate_shipping_bundle.py` rewrites this manifest and
# `src/lib.rs` for the project being shipped; a real generation is never
# committed, because it would let a shipping build compile against another
# project. `build = false` ignores a `build.rs` that an earlier generation left
# behind (that file is gitignored, so restoring the stub does not remove it).
[package]
name = "pill_shipping_bundle"
version = "0.0.0"
edition = "2021"
build = false

# Not a member of the engine workspace - it is `pill_standalone`'s optional
# path dependency - so there are no workspace lints to inherit. The empty table
# is the explicit opt-out Cargo asks for.
[lints]
"""

STUB_LIBRARY_SOURCE = """\
//! The shipping bundle's committed stub: no project, no modules, no renderer.
//!
//! # Responsibilities
//!
//! - Keep `pill_standalone`'s optional path dependency resolvable on a fresh
//!   clone, which is the only reason this crate is committed at all.
//! - Refuse to compile, so nothing can be type-checked or shipped against the
//!   stub in place of a real bundle.
//!
//! # Design
//!
//! `devops/tools/generate_shipping_bundle.py` rewrites this file and the
//! manifest beside it for the project named on its command line: the generated
//! source exports the module table, the renderer choice and the project
//! accessor the `shipping` posture of `pill_standalone` calls, and the
//! manifest gains the dependencies those names need. The stub exports none of
//! them. `--restore-stub` writes these bytes back once a generation is done.
//!
//! A committed generation would be worse than this refusal: it compiles, so
//! `cargo clippy -p pill_standalone --features shipping` and a shipped binary
//! would both type-check against whichever project happened to be generated
//! last. The generator's output is a build artifact of one project, never the
//! tree's state; `devops/tests/test_shipping_smoke.py` asserts the committed
//! files are this stub, and the gate runs that assertion before anything
//! generates a bundle.

compile_error!(
    "this is the project-agnostic shipping bundle stub; run \\
     `python devops/tools/generate_shipping_bundle.py <project>` before building the \\
     shipping posture"
);
"""


def restore_stub(bundle_directory: Path) -> int:
    """Restores the tracked bundle files to the project-agnostic stub.

    The build script belongs to a generation (it packs that project's assets),
    so it goes too; the stub's `build = false` would ignore it, but leaving
    another project's packer in the tree is exactly the state this undoes.
    """
    wrote_manifest = write_if_changed(
        bundle_directory / PROJECT_MANIFEST_FILE_NAME, STUB_MANIFEST
    )
    wrote_source = write_if_changed(
        bundle_directory / "src" / "lib.rs", STUB_LIBRARY_SOURCE
    )
    build_script_path = bundle_directory / BUILD_SCRIPT_FILE_NAME
    removed_build_script = build_script_path.is_file()
    if removed_build_script:
        build_script_path.unlink()
    changed = wrote_manifest or wrote_source or removed_build_script
    print(f"shipping bundle stub: {bundle_directory}")
    print("  restored (changed)" if changed else "  already the stub (unchanged)")
    return 0


def main() -> int:
    """Generates the shipping bundle crate for the given project path.

    The project path comes from the command-line argument, or from the
    PROJECT_PATH environment variable when no argument is given - the same
    resolution the host uses at startup.
    """
    # Parse `--feature <name>` (repeatable), `--csharp-aot`, `--rid <rid>`,
    # `--web`, `--editor`, `--editor-frontend <name>`, and the optional
    # project path.
    arguments = sys.argv[1:]
    requested_features = []
    aot = False
    web = False
    editor = False
    restore = False
    include_local = False
    editor_frontend = DEFAULT_EDITOR_FRONTEND
    rid = "win-x64"
    csharp_configuration = DEFAULT_CSHARP_CONFIGURATION
    build_target_name = ""
    resolved_plan_path = ""
    resolved_settings_path = ""
    positional = []
    index = 0
    while index < len(arguments):
        argument = arguments[index]
        if argument == "--feature":
            index += 1
            if index >= len(arguments):
                print("error: --feature requires a value", file=sys.stderr)
                return 2
            requested_features.append(arguments[index])
        elif argument.startswith("--feature="):
            requested_features.append(argument[len("--feature=") :])
        elif argument == "--restore-stub":
            # Undo a generation: the tracked files go back to the stub the gate
            # and a fresh clone expect. It names no project, so everything else
            # on the line is refused rather than silently ignored.
            restore = True
        elif argument == "--csharp-aot":
            aot = True
        elif argument == "--local_project_settings":
            # A build the person runs locally may read the uncommitted override;
            # the released artifact must not, so this is off unless asked for.
            include_local = True
        elif argument == "--web":
            # A browser build always draws: it links the renderer.
            web = True
            requested_features.append(RENDERING_FEATURE)
        elif argument == "--editor":
            # The browser editor posture: the bundle also links a shell.
            editor = True
        elif argument == "--editor-frontend":
            index += 1
            if index >= len(arguments):
                print("error: --editor-frontend requires a value", file=sys.stderr)
                return 2
            editor_frontend = arguments[index]
        elif argument.startswith("--editor-frontend="):
            editor_frontend = argument[len("--editor-frontend=") :]
        elif argument == "--build-target":
            # The build this bundle is generated for, spelled
            # `<frontend>[.<name>]`; the resolver says what it is and the
            # bundle carries it as constants.
            index += 1
            if index >= len(arguments):
                print("error: --build-target requires a name", file=sys.stderr)
                return 2
            build_target_name = arguments[index]
        elif argument.startswith("--build-target="):
            build_target_name = argument[len("--build-target=") :]
        elif argument == "--resolved-plan":
            # The plan the capability check wrote for that target. The bundle
            # carries its JSON and generates code for the project shaders it keeps.
            index += 1
            if index >= len(arguments):
                print("error: --resolved-plan requires a path", file=sys.stderr)
                return 2
            resolved_plan_path = arguments[index]
        elif argument.startswith("--resolved-plan="):
            resolved_plan_path = argument[len("--resolved-plan=") :]
        elif argument == "--resolved-settings":
            # The resolution the build starts with: every module's runtime
            # settings, as the tool resolved them, which the bundle carries so a
            # shipped game reads its project's values instead of the defaults.
            index += 1
            if index >= len(arguments):
                print("error: --resolved-settings requires a path", file=sys.stderr)
                return 2
            resolved_settings_path = arguments[index]
        elif argument.startswith("--resolved-settings="):
            resolved_settings_path = argument[len("--resolved-settings=") :]
        elif argument == "--rid":
            index += 1
            if index >= len(arguments):
                print("error: --rid requires a value", file=sys.stderr)
                return 2
            rid = arguments[index]
        elif argument.startswith("--rid="):
            rid = argument[len("--rid=") :]
        elif argument == "--csharp-configuration":
            # The MSBuild configuration the managed side was built in, which
            # names the directories the bundle loads it from.
            index += 1
            if index >= len(arguments):
                print("error: --csharp-configuration requires a value", file=sys.stderr)
                return 2
            csharp_configuration = arguments[index]
        elif argument.startswith("--csharp-configuration="):
            csharp_configuration = argument[len("--csharp-configuration=") :]
        else:
            positional.append(argument)
        index += 1
    global INCLUDE_LOCAL_SETTINGS
    INCLUDE_LOCAL_SETTINGS = include_local
    if csharp_configuration not in CSHARP_CONFIGURATIONS:
        print(
            "error: --csharp-configuration must be one of "
            f"{', '.join(CSHARP_CONFIGURATIONS)}; got {csharp_configuration}",
            file=sys.stderr,
        )
        return 2
    if editor_frontend not in EDITOR_FRONTENDS:
        print(
            "error: --editor-frontend must be one of "
            f"{', '.join(EDITOR_FRONTENDS)}; got {editor_frontend}",
            file=sys.stderr,
        )
        return 2
    if len(positional) > 1:
        print(
            "usage: generate_shipping_bundle.py [--feature <name>...] [project_path]",
            file=sys.stderr,
        )
        return 2
    # Restoring names no project, so it refuses a project path: a line that
    # looks like a generation must not quietly restore the stub instead.
    if restore:
        if positional:
            print(
                "error: --restore-stub takes no project path; it puts the "
                "committed stub back",
                file=sys.stderr,
            )
            return 2
        return restore_stub(repository_root() / BUNDLE_DIRECTORY)
    project_path = positional[0] if positional else os.environ.get("PROJECT_PATH", "")
    if not project_path:
        print(
            "error: no project path: pass it as an argument or set PROJECT_PATH "
            "(e.g. PROJECT_PATH=devops/tests/projects/native).",
            file=sys.stderr,
        )
        return 1

    root = repository_root()
    # The host resolves PROJECT_PATH against the working directory, so
    # `../devops/tests/projects/native` works from the workspace dir; the generator
    # historically resolved it against the repository root, so
    # `devops/tests/projects/native` works from anywhere. Try the working directory
    # first, then the repository root, so both spellings work.
    cwd_candidate = (Path.cwd() / project_path).resolve()
    project_root = (
        cwd_candidate if cwd_candidate.is_dir() else (root / project_path).resolve()
    )
    if not project_root.is_dir():
        print(f"error: no project directory at {project_root}", file=sys.stderr)
        return 1
    # Canonicalize to a repository-root-relative path: the bundle locates the
    # project with it, and the managed backend's output subdirectory is derived
    # from it against the engine workspace root. Forward slashes keep the path
    # valid when it is emitted inside generated Rust string literals.
    project_path = os.path.relpath(project_root, root).replace(os.sep, "/")

    # A build that does not read the local override says so once, when there is
    # one to ignore: silence would look like it had been applied.
    if not INCLUDE_LOCAL_SETTINGS:
        local_settings = project_root / LOCAL_PROJECT_SETTINGS_FILE_NAME
        if local_settings.is_file():
            print(
                f"  [INFO] ignoring {LOCAL_PROJECT_SETTINGS_FILE_NAME}: pass "
                "--local_project_settings to read it"
            )

    # Step 1: read the project's scripting language, module selection, package
    # name, and required display name + artifact binary name. A native project
    # names its crate in Cargo.toml; a managed project names its assembly in
    # the .csproj file stem. The build the line names is resolved first: it is
    # what says which renderer this bundle links.
    try:
        selected_target = selected_build_target(project_root, build_target_name)
        renderer_name = (
            selected_target["renderer"] if selected_target else load_renderer(project_root)
        )
        kind = project_kind(project_root)
        modules = modules_with_renderer_data(
            root, renderer_name, load_module_list(project_root)
        )
        project_name = load_project_name(project_root)
        build_binary_name = load_build_binary_name(project_root)
        if kind == "managed":
            package_name = find_csproj_manifest(project_root).stem
        else:
            package_name = load_project_package_name(project_root)
    except (FileNotFoundError, ValueError, yaml.YAMLError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 1
    if web and kind == "managed":
        print(
            "error: --web supports Rust projects only; a C# project cannot run in "
            f"a browser yet, and {project_path} is a managed (`.csproj`) project",
            file=sys.stderr,
        )
        return 1
    if editor and not web:
        print(
            "error: --editor is the browser editor posture; pass it with --web",
            file=sys.stderr,
        )
        return 1
    if aot and kind != "managed":
        print(
            "error: --csharp-aot requires a managed (`.csproj`) project; "
            f"{project_path} is a native Rust project",
            file=sys.stderr,
        )
        return 1

    # Step 1b: refuse an editor crate. Editor crates (`<extension>_editor`) load
    # only in an editor host, with their extension, and the editor's own
    # modules under `modules/editor/` only in an editor session; a shipped game
    # never links either, and the dev host refuses them in `modules:` too.
    editor_module_names = {
        declared_package_name(directory) for directory in editor_module_directories(root)
    }
    editor_crates = [
        name
        for name in modules
        if name.endswith(EDITOR_CRATE_SUFFIX) or name.strip() in editor_module_names
    ]
    if editor_crates:
        print(
            "error: editor crates cannot ship; remove them from `modules:`: "
            f"{', '.join(editor_crates)}",
            file=sys.stderr,
        )
        return 1
    # Step 1c: an editor build links the editor's modules for its frontend - the
    # shell - beside the runtime modules, and never an extension's editor crate
    # (the retired `pill_ui` posture did, and those crates carried its panel
    # contract). They register last: the shell's own resources exist either way
    # (its `register` tolerates missing panels).
    if editor:
        editor_modules = [
            declared_package_name(directory)
            for directory in editor_module_directories(root, editor_frontend)
        ]
        if not editor_modules:
            print(
                f"error: no editor module under {EDITOR_DIRECTORY} is tagged for the "
                f"`{editor_frontend}` editor frontend",
                file=sys.stderr,
            )
            return 1
        modules = modules + editor_modules

    # Step 2: validate every selected module exists in an extension folder under
    # modules/extensions/, the renderer's data crate included, and the renderer
    # a windowed build links.
    linked_renderer = (
        renderer_name if renderer_name and RENDERING_FEATURE in requested_features else None
    )
    # A build that names an embedded device links the renderer its modules enable, and that
    # renderer has to be written for the device: the tag says which platform a
    # renderer serves, so a GPU renderer cannot be baked into an image.
    if (
        linked_renderer
        and selected_target
        and selected_target["triple"]
        and not renderer_serves_embedded(root, linked_renderer)
    ):
        print(
            f"error: the build `{selected_target['name']}` is for "
            f"{selected_target['triple']}, and `{linked_renderer}` is not written "
            "for the device; list a renderer its manifest tags for `espidf`",
            file=sys.stderr,
        )
        return 1
    missing_modules = [
        name
        for name in modules + ([linked_renderer] if linked_renderer else [])
        if not (module_crate_directory(root, name) / PROJECT_MANIFEST_FILE_NAME).is_file()
    ]
    if missing_modules:
        print(
            f"error: modules not found under {EXTENSION_DIRECTORY}: "
            f"{', '.join(missing_modules)}",
            file=sys.stderr,
        )
        return 1

    # Step 2b: forward `renderer_features:` onto the renderer's dependency edge.
    # A shipped build links the renderer with its default features off, so a
    # name the project asks for reaches cargo only through that table. The key
    # needs a renderer to carry it, and the names have to be ones it declares.
    renderer_features = load_renderer_features(project_root)
    if renderer_features and not linked_renderer:
        print(
            "error: `renderer_features:` names "
            f"{', '.join(renderer_features)}, but this build links no renderer; "
            "ship it with --feature rendering",
            file=sys.stderr,
        )
        return 1
    try:
        link_features = renderer_features_for_link(
            root, linked_renderer, renderer_features
        )
    except ValueError as error:
        print(f"error: {error}", file=sys.stderr)
        return 1

    # Step 3: keep only the requested project features the project declares, so
    # an unknown or host-only feature is ignored rather than erroring. This is
    # what makes `--feature rendering` still work: it is a host feature now, so
    # it is dropped here and reaches cargo through the host instead. A managed
    # project declares no cargo features, so requested names are never applied.
    declared_features = (
        load_project_features(project_root) if kind == "native" else set()
    )
    project_features = set(requested_features) & declared_features
    if requested_features and not project_features and kind == "native":
        print(
            f"note: none of {sorted(requested_features)} are declared by the "
            "project; linking it without extra features",
            file=sys.stderr,
        )

    # Step 4: render and write the bundle files plus the artifact-name record
    # (content-based, so a stable tree shows no diff). The bundle and the
    # binary-name record land in the shared `<repo>/build/` scratch location,
    # not under the project, so `pill_standalone`'s manifest path stays static.
    bundle_directory = root / BUNDLE_DIRECTORY
    # A project with a `res` ships it packed inside the binary, and every
    # linked module's roots ride the same pack: a shipped build has no module
    # directory to read them from. The pack exists when either side has files.
    assets_directory = project_root / ASSETS_DIRECTORY_NAME
    module_roots = module_asset_roots(
        root, modules + ([linked_renderer] if linked_renderer else [])
    )
    # The shader sources the linked renderer draws with live in a crate of their
    # own, which rides the same pack: the renderer's rendering chain names those shaders
    # by path, and a shipped build has no module directory to read them from.
    shader_roots = renderer_shader_asset_roots(
        root, [linked_renderer] if linked_renderer else []
    )
    module_roots += shader_roots
    packs_assets = assets_directory.is_dir() or bool(module_roots)
    # The shaders the check kept become the code this build generates for them,
    # and the table the renderer looks a project shader up in.
    resolved_plan_json = load_resolved_plan(root, resolved_plan_path)
    shader_modules = [
        (shader_module_name(name), name) for name in plan_shader_names(resolved_plan_json)
    ]
    # The settings this build resolved, which the game applies at startup: a
    # shipped build has no settings file, so the values travel with the binary.
    # Only the entries it links are carried - the rest of the project's list is
    # what a development run loads.
    resolved_settings_json = settings_for_linked_entries(
        load_resolved_settings(root, resolved_settings_path),
        modules,
        linked_renderer,
    )
    # The build the line selected was resolved above; the profile it draws with
    # is the renderer's, with the embedded device config's own numbers already applied.
    software_renderer_config = resolved_software_renderer_config(project_root, selected_target)
    cargo_manifest = build_cargo_manifest(
        bundle_directory,
        project_root,
        package_name,
        modules,
        project_features,
        root,
        managed=(kind == "managed"),
        renderer=linked_renderer,
        renderer_features=link_features,
        packs_assets=packs_assets,
        shader_modules=shader_modules,
        has_config_literal=software_renderer_config is not None,
    )
    library_source = build_library_source(
        package_name,
        project_name,
        modules,
        kind,
        project_path,
        bundle_directory,
        root / WORKSPACE_DIRECTORY,
        aot=aot and kind == "managed",
        rid=rid,
        csharp_configuration=csharp_configuration,
        renderer=linked_renderer,
        packs_assets=packs_assets,
        logging=load_logging(project_root),
        debug_draw=load_debug_draw(project_root),
        frame_breakdown=load_frame_breakdown(project_root),
        startup_scene=load_startup_scene(project_root),
        web=web,
        build_target=selected_target,
        software_renderer_config=software_renderer_config,
        resolved_plan_json=resolved_plan_json,
        resolved_settings_json=resolved_settings_json,
        shader_modules=shader_modules,
    )
    wrote_manifest = write_if_changed(
        bundle_directory / PROJECT_MANIFEST_FILE_NAME, cargo_manifest
    )
    wrote_source = write_if_changed(bundle_directory / "src" / "lib.rs", library_source)
    write_shader_requests(
        bundle_directory,
        project_root,
        resolved_plan_json,
        shader_modules,
        shader_roots,
    )
    # The build script exists only while there is a `res` to pack; a stale one
    # from the previous project would pack the wrong directory.
    build_script_path = bundle_directory / BUILD_SCRIPT_FILE_NAME
    if packs_assets:
        wrote_source |= write_if_changed(
            build_script_path,
            build_build_script(bundle_directory, assets_directory, module_roots, web=web),
        )
    elif build_script_path.is_file():
        build_script_path.unlink()
        wrote_source = True
    project_name_path = root / "build" / "build_meta" / "build_binary_name.txt"
    wrote_name = write_if_changed(project_name_path, build_binary_name + "\n")

    print(f"shipping bundle: {os.path.relpath(bundle_directory, root)}")
    print("  regenerated (changed)" if wrote_manifest or wrote_source else "  unchanged")

    # Step 5: the web app crate, for a browser build.
    if web:
        web_app_directory = root / WEB_APP_DIRECTORY
        wrote_web = write_if_changed(
            web_app_directory / PROJECT_MANIFEST_FILE_NAME,
            build_web_app_manifest(web_app_directory, root, editor),
        )
        wrote_web |= write_if_changed(
            web_app_directory / "src" / "lib.rs",
            build_web_app_source(editor, editor_frontend),
        )
        print(f"web app: {os.path.relpath(web_app_directory, root)}")
        print("  regenerated (changed)" if wrote_web else "  unchanged")
    print(f"build binary name: {build_binary_name}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
