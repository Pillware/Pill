#!/usr/bin/env python3

# REQUIREMENTS: Python 3.11+, PyYAML (for the bundle generator), the Rust
#               toolchain with the `wasm32-unknown-unknown` target
#               (`rustup target add wasm32-unknown-unknown`), and `wasm-pack`
#               on PATH (`cargo install wasm-pack`). On its first run wasm-pack
#               downloads the `wasm-bindgen` CLI matching the crate version,
#               and in a shipping build also `wasm-opt` unless `--no-wasm-opt`.
#               cargo-about for the license notices (`cargo install cargo-about
#               --locked --features cli`; without it the build warns and
#               writes no notices).

# DESCRIPTION: The browser half of `devops/tools/pill.py`: builds a Rust project
#   for the page. It regenerates the shipping bundle and the web app crate
#   (`generate_shipping_bundle.py --web`), builds the app for
#   `wasm32-unknown-unknown` with wasm-pack, and puts the page
#   (`devops/tools/web/index.html`) beside the generated `pkg/` and the asset
#   pack. Serve that directory over HTTP to play.
#
#   `pill.py build --build-target web` writes into the build's dated folder
#   (`build/<date>/`, `PILL_ARTIFACTS_DIR` honoured) like every other ship;
#   `pill.py run --web` writes the project's `build/web`, the folder a person
#   serves while working.
#
#   The project's settings travel in the module, as they do in every shipped
#   build: the build resolves them (`pill_settings baked`) and the bundle
#   embeds the result, so the page's project starts with the project's values.
#
#   The project's assets travel beside the page, not inside the module: the
#   bundle's build script packs them, this module copies `assets.pillpack` next
#   to `index.html`, and `pill_web` fetches and mounts it before the project
#   initializes.
#
#   The web app crate has a workspace of its own and is built from its own
#   directory, so the engine workspace's `.cargo/config.toml` (whose
#   `-C prefer-dynamic` a wasm build cannot use) does not apply. The engine
#   workspace's `Cargo.lock` is copied in first, so the browser build resolves
#   the same dependency versions as the native one. `RUSTC_WRAPPER` is cleared
#   because sccache cannot spawn `web-sys`'s very long command line on Windows.
#
#   The third-party license notices of the crates compiled into the module are
#   written beside the page (`devops/tools/generate_third_party_licenses.py`).
#   A crate under a license `modules/about.toml` does not accept fails the
#   build.

# --- SCRIPT ---

# Standard library
import os
import shutil
import subprocess
import sys
from pathlib import Path

# Current package
from . import settings_tool
from .command_steps import CommandStep, print_steps
from .paths import MODULES_ROOT, REPOSITORY_ROOT

# Locations, relative to the repository root.
GENERATOR = Path("devops") / "tools" / "generate_shipping_bundle.py"
PAGE_TEMPLATE = Path("devops") / "tools" / "web" / "index.html"
# The editor posture's page: two stacked canvases
# and the scripted channel's page hook.
EDITOR_PAGE_TEMPLATE = Path("devops") / "tools" / "web" / "editor.html"
# The editor shells an `--editor` build can link (the generator's list).
EDITOR_FRONTENDS = ("egui",)
DEFAULT_EDITOR_FRONTEND = "egui"
# The web app crate `--web` writes, and its folder under `build/`.
WEB_APP_CRATE_NAME = "pill_web_app"
WEB_APP_DIRECTORY = Path("build") / WEB_APP_CRATE_NAME
WORKSPACE_LOCK = MODULES_ROOT / "Cargo.lock"
WEB_TARGET_DIRECTORY = Path("build") / "build_meta" / "web_target"
# The module wasm-pack writes, named after the web app crate.
WEB_MODULE_NAME = "pill_web_app_bg.wasm"
# Where a web build's page lands - the project's `build/web` - and the module
# wasm-pack writes into its `pkg` folder.
WEB_PAGE_DIRECTORY = Path("build") / "web"
SHIPPED_MODULE = WEB_PAGE_DIRECTORY / "pkg" / WEB_MODULE_NAME
# The project's assets, packed by the bundle's build script and fetched by the
# module at startup. It sits beside the page, not inside the module.
ASSET_PACK_FILE_NAME = "assets.pillpack"
BUNDLE_DIRECTORY = Path("build") / "pill_shipping_bundle"
WEB_PACK_DIRECTORY = "pack"
# Writes the third-party license notices, and the exit code it returns when
# cargo-about is not installed.
LICENSE_GENERATOR = Path("devops") / "tools" / "generate_third_party_licenses.py"
LICENSE_GENERATOR_TOOL_MISSING = 3
WEB_TARGET = "wasm32-unknown-unknown"
# Where the build writes the resolution it hands the generator.
RESOLVED_SETTINGS_FILE = Path("build") / "build_meta" / "resolved_settings.json"


def wasm_pack_command(
    package_directory: Path, development: bool, wasm_opt: bool
) -> list:
    """The `wasm-pack` command that builds the page's module."""
    command = [
        "wasm-pack",
        "build",
        "--target",
        "web",
        "--no-typescript",
        "--no-pack",
        "--out-dir",
        str(package_directory),
        "--dev" if development else "--release",
    ]
    if not development and not wasm_opt:
        command.append("--no-opt")
    return command


def web_build_environment(root: Path) -> dict:
    """The variables the browser build adds to the caller's environment.

    `RUSTC_WRAPPER` is cleared because sccache cannot spawn `web-sys`'s very
    long command line on Windows, and `RUSTFLAGS` because the engine
    workspace's `-C prefer-dynamic` cannot be linked into wasm.
    """
    return {
        "RUSTC_WRAPPER": "",
        "RUSTFLAGS": "",
        "CARGO_TARGET_DIR": str(root / WEB_TARGET_DIRECTORY),
    }


def settings_bake_command(
    root: Path, project_root: Path, build_target, read_local: bool
) -> list:
    """The `pill_settings baked` command this page's build starts with."""
    return settings_tool.settings_tool_command(
        [
            "baked",
            "--project",
            str(project_root),
            *settings_tool.build_target_arguments(build_target, read_local),
        ]
    )


def run(command: list, working_directory: Path, environment=None) -> int:
    """Runs `command`, echoing it first; returns its exit code."""
    print("$ " + " ".join(str(part) for part in command), flush=True)
    return subprocess.call(command, cwd=working_directory, env=environment)


def main(
    argv=None,
    output_directory=None,
    print_command: bool = False,
    build_target=None,
    read_local: bool = False,
) -> int:
    """Builds the browser version of a project; returns the process exit code.

    `output_directory` is where the page, the module and the asset pack land.
    `build_target` is the build whose overlay this page carries, or None for the
    base settings a development preview reads; `read_local` lets the resolution
    read the uncommitted override, which a released artifact never does.
    The caller decides: a build writes into the build's dated folder, a
    development run into the project's `build/web`. With `print_command`, the
    two commands it would run are printed and nothing is built.
    """
    arguments = list(sys.argv[1:] if argv is None else argv)
    development = False
    wasm_opt = True
    editor = False
    editor_frontend = DEFAULT_EDITOR_FRONTEND
    positional = []
    index = 0
    while index < len(arguments):
        argument = arguments[index]
        if argument == "--dev":
            development = True
        elif argument == "--editor":
            editor = True
        elif argument == "--editor-frontend":
            index += 1
            if index >= len(arguments):
                print("error: --editor-frontend requires a value", file=sys.stderr)
                return 2
            editor_frontend = arguments[index]
        elif argument.startswith("--editor-frontend="):
            editor_frontend = argument[len("--editor-frontend=") :]
        elif argument == "--no-wasm-opt":
            wasm_opt = False
        else:
            positional.append(argument)
        index += 1
    if editor_frontend not in EDITOR_FRONTENDS:
        print(
            "error: --editor-frontend must be one of "
            f"{', '.join(EDITOR_FRONTENDS)}; got {editor_frontend}",
            file=sys.stderr,
        )
        return 2
    if len(positional) > 1:
        print(
            "usage: pill.py build --build-target web [--editor] "
            "[--editor-frontend egui] [--no-wasm-opt] <project>",
            file=sys.stderr,
        )
        return 2
    project_path = positional[0] if positional else os.environ.get("PROJECT_PATH", "")
    if not project_path:
        print("error: no project given and PROJECT_PATH is not set", file=sys.stderr)
        return 2
    root = REPOSITORY_ROOT
    project_root = (root / project_path).resolve()
    if output_directory is None:
        output_directory = project_root / "build" / "web"

    # Step 1: regenerate the shipping bundle and the web app crate. The
    # editor posture links a shell into the same wasm; `--editor-frontend`
    # picks which one (the egui shell by default).
    generator_command = [sys.executable, root / GENERATOR, "--web"]
    if editor:
        generator_command += ["--editor", "--editor-frontend", editor_frontend]
    generator_command += ["--resolved-settings", str(RESOLVED_SETTINGS_FILE)]
    generator_command.append(project_path)
    package_directory = output_directory / "pkg"
    if print_command:
        print_steps(
            [
                CommandStep(
                    "Bake the project's settings.",
                    root / "modules",
                    settings_bake_command(root, project_root, build_target, read_local),
                ),
                CommandStep(
                    "Generate the shipping bundle and the web app crate.",
                    root,
                    generator_command,
                ),
                CommandStep(
                    "Build the page's module.",
                    root / WEB_APP_DIRECTORY,
                    wasm_pack_command(package_directory, development, wasm_opt),
                    web_build_environment(root),
                ),
            ],
            root,
        )
        return 0
    # The resolution this page starts with is written beside the build's
    # metadata: a browser build has no settings file either, so the values
    # travel in the module.
    try:
        baked = settings_tool.baked_settings(
            root, project_root, build_target, read_local
        )
    except ValueError as error:
        print(f"error: {error}", file=sys.stderr)
        return 1
    settings_file = root / RESOLVED_SETTINGS_FILE
    settings_file.parent.mkdir(parents=True, exist_ok=True)
    settings_file.write_text(baked + "\n", encoding="utf-8")
    status = run(generator_command, root)
    if status != 0:
        return status

    # Step 2: pin the dependency versions the native build uses.
    web_app_directory = root / WEB_APP_DIRECTORY
    shutil.copyfile(WORKSPACE_LOCK, web_app_directory / "Cargo.lock")

    # Step 3: build for the browser. The output lands straight in the caller's
    # folder; the page is copied next to it.
    package_directory.mkdir(parents=True, exist_ok=True)
    environment = dict(os.environ, **web_build_environment(root))
    command = wasm_pack_command(package_directory, development, wasm_opt)
    status = run(command, web_app_directory, environment)
    if status != 0:
        return status
    page_template = EDITOR_PAGE_TEMPLATE if editor else PAGE_TEMPLATE
    shutil.copyfile(root / page_template, output_directory / "index.html")

    # The bundle's build script packed the project's `res` directory beside
    # its crate; the page fetches it from its own directory, so it lands here.
    # A bundle generated with `build = false` packs nothing: the project has no
    # assets, and its page fetches no pack.
    bundle_manifest = (root / BUNDLE_DIRECTORY / "Cargo.toml").read_text(encoding="utf-8")
    packs_assets = "build = false" not in bundle_manifest.splitlines()
    pack_source = root / BUNDLE_DIRECTORY / WEB_PACK_DIRECTORY / ASSET_PACK_FILE_NAME
    pack_path = output_directory / ASSET_PACK_FILE_NAME
    if packs_assets:
        if not pack_source.is_file():
            print(
                f"error: the bundle did not pack {pack_source}",
                file=sys.stderr,
            )
            return 2
        shutil.copyfile(pack_source, pack_path)
    elif pack_path.is_file():
        pack_path.unlink()

    # The license notices of every crate compiled into the module, beside the
    # page. A missing cargo-about only warns; a license problem fails.
    status = run(
        [
            sys.executable,
            root / LICENSE_GENERATOR,
            "--manifest-path",
            web_app_directory / "Cargo.toml",
            "--target",
            WEB_TARGET,
            "--output-directory",
            output_directory,
            "--title",
            "Pill Engine web build - third-party licenses",
        ],
        root,
    )
    if status not in (0, LICENSE_GENERATOR_TOOL_MISSING):
        return status

    # Step 4: report where it is and how to open it.
    module_path = package_directory / WEB_MODULE_NAME
    size_megabytes = module_path.stat().st_size / (1024 * 1024)
    print(f"web build: {output_directory}")
    print(f"  {WEB_MODULE_NAME}: {size_megabytes:.1f} MB")
    if packs_assets:
        pack_megabytes = pack_path.stat().st_size / (1024 * 1024)
        print(f"  {ASSET_PACK_FILE_NAME}: {pack_megabytes:.1f} MB")
    print(f"  serve it with: python -m http.server 8000 -d \"{output_directory}\"")
    return 0


if __name__ == "__main__":
    sys.exit(main())
