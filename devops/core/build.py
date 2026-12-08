#!/usr/bin/env python3

# REQUIREMENTS: Python 3.11+, Rust toolchain (cargo) on PATH, PyYAML (the build
#               report reads the project's settings file; the bundle generator
#               needs it too), and cargo-about for the license notices
#               (`cargo install cargo-about --locked --features cli`; without
#               it the build warns and ships no notices). Run from anywhere;
#               the script locates the repository root itself.

# DESCRIPTION: The `build` half of `devops/tools/pill.py`: a shipping build in
#   the release profile, which a plain `cargo build --release` cannot do.
#
#   The obstacle is `-C prefer-dynamic` in `modules/.cargo/config.toml`. It is
#   there so the host executable and every extension share one copy of the
#   engine's dylibs (`pill_core`, `pill_engine_core`), which is what keeps
#   their statics, thread-locals and tracing dispatcher single-instance across
#   the DLL boundary. A release binary links
#   everything into one image and needs none of that - and rustc refuses
#   `-C prefer-dynamic` together with the release profile's `lto = "fat"` when
#   targeting Windows, so the flag has to go for a release-profile build to
#   happen at all.
#
#   Cargo offers no way to make `build.rustflags` conditional on the profile.
#   `--config build.rustflags=[]` does not work either: cargo MERGES config
#   arrays under the same key, so an empty list joins with the existing one and
#   changes nothing. Clearing `RUSTFLAGS` in the environment is the only
#   mechanism that does, which is why this runs in a module rather than from a
#   cargo alias - an alias cannot set environment variables.
#
#   Everything else about the build is ordinary cargo. The project comes from
#   `PROJECT_PATH` (or `--project`), the shipping bundle is regenerated from
#   its `project_settings.yaml`, and `pill_standalone` is built with
#   `--no-default-features --features shipping`, which runs the project
#   through `pill_player` and does not compile the development host. Hot
#   reload is a development tool and must not ship, so there is no other way to
#   build the host for shipping.
#
#   A project whose scripting language is C# (a `*.csproj` in its root, like
#   `devops/tests/projects/managed`) ships the same way, and more: the bundle
#   generator emits the managed backend, `dotnet build` produces the project
#   assembly (and the C# runtime it references) before cargo runs, and the
#   managed sidecars are copied alongside the shipping binary. The C# side is
#   built in `Release` unless `--csharp-profile debug` asks for `Debug`, which
#   keeps local variables for a debugger attached to the shipped game. Pass
#   `--csharp-aot` to switch that posture to NativeAOT: `dotnet publish
#   -p:PublishAot=true` merges the loader, gameplay code and a trimmed runtime
#   into one self-contained native library (no .NET install, no JIT), the
#   bundle emits the bridge's NativeAOT backend, and the runtime loads the
#   library directly.
#
#   Build output lands with the project: cargo's target directory is redirected
#   to `<project_root>/build/build_meta/pill_build_data`, and the finished
#   artifacts are copied to `<project_root>/build/<timestamp>/` (e.g.
#   build/01-09-2026_16-57).
#
#   A build whose target is `embedded_device` (or `<frontend>.<name>` on the embedded device
#   frontend) is an embedded device build: it builds the embedded device frontend,
#   `pill_embedded`, whose own workspace holds it and which is excluded from
#   `modules/` because a host build cannot resolve its SDK. The profile defaults
#   to `release-embedded-device` (`panic = "abort"`, defined by that workspace), std is
#   built from source with the espup `esp` toolchain, the linked ELF is the
#   artifact, and the PE size report does not apply.
#   Cargo's target directory moves to a short top-level path
#   (`PILL_EMBEDDED_DEVICE_TARGET_DIR`, `<drive>:\p` by default) because `esp-idf-sys`
#   refuses an output directory longer than 88 characters on Windows; the
#   artifacts still land under the project.
#
#   Embedded devices differ in the flash chip, the console port and PSRAM,
#   so each embedded device config has its own folder under
#   `modules/frontends/pill_embedded/res/embedded_device_configs/`. `esp32_c6_devkitc_1_n8`
#   (the ESP32-C6-DevKitC-1-N8) is the C6 embedded device config the cube is written for and
#   the default, and its settings are the shared ones every build starts from.
#   Every other embedded device config (`xiao_esp32c6`, `xiao_esp32s3`, `xiao_esp32s3_psram`) adds
#   what it changes over them and carries its own partition layout. A build
#   names its embedded device config with `device.embedded_device` in
#   `build_target_overrides.embedded_device`, and nothing else chooses it: the build
#   passes the embedded device config to the project's build script as `PILL_EMBEDDED_DEVICE_CONFIG`
#   and ignores a value set by hand. An embedded device target that names no embedded device config
#   is refused: without an embedded device config there is no triple to build for.
#
#   A shipping host build also writes the third-party license notices into
#   `licenses/` beside the binary (devops/tools/generate_third_party_licenses.py:
#   every crate compiled in, the Rust standard library and, with --csharp-aot,
#   the .NET runtime). A crate under a license `modules/about.toml` does not
#   accept fails the build; when cargo-about is not installed, the build warns
#   and ships without the notices.
#
#   Every build copies its artifacts into `build/<date>` under the project, one
#   folder per build. `PILL_ARTIFACTS_DIR` names the folder instead, so a script
#   that flashes or debugs the image can use one fixed path.
#
#   On success it prints a build analysis report: the project (name, path,
#   author, description, version, modules), the target platform and toolchain,
#   the profile and features, the git state, and the copied artifacts with sizes
#   and SHA-256 checksums.

# USAGE: (through `pill.py build`, which owns the command line)
#          pill.py build <project> [--build-target T] [--rust-profile <name>]
#                        [--csharp-profile debug|release] [--csharp-aot]
#                        [--analyze-size]
#          --project <path>    Project directory (workspace-relative) whose
#                              project_settings.yaml drives the shipping bundle
#                              (defaults to PROJECT_PATH)
#          --profile <name>    Build a different release profile
#                              (release-fast, release-with-debug); `pill.py`
#                              spells it `--rust-profile <name>`
#          --csharp-profile <debug|release>
#                              For a managed C# project, the configuration
#                              the managed side is built in: `release`
#                              (`Release`, the default) or `debug` (`Debug`)
#          --analyze-size      After a successful shipping build, print a
#                              detailed size analysis of the executable: the
#                              PE section layout (always), then per-crate and
#                              top-function attribution via cargo-bloat when
#                              it is installed (cargo install cargo-bloat).
#          --target <T>        The build to make, spelled `<frontend>[.<name>]`:
#                              `standalone`, `standalone.<name>`, or `embedded_device`
#                              and its targets. An embedded device build runs cargo in
#                              `pill_embedded`'s workspace through the `esp`
#                              toolchain with `-Zbuild-std=std,panic_abort`, the
#                              profile defaults to `release-embedded-device`, the
#                              linked ELF is copied instead of the host binary,
#                              and a C# project or
#                              `--csharp-aot` is refused (no CLR on the embedded device).
#          --csharp-aot        For a managed C# project, ship the NativeAOT
#                              posture: `dotnet publish -p:PublishAot=true`
#                              produces one self-contained native library (no
#                              .NET runtime install required) instead of the
#                              framework-dependent `dotnet build` output.
#          -p <package>        Build a specific package in the release profile;
#                              targeting pill_standalone always forces the
#                              shipping posture, and an embedded device target always
#                              builds pill_embedded
#          Any other argument is passed straight to cargo.

# EXAMPLE USAGE:
#   python devops/tools/pill.py build devops/tests/projects/native
#   python devops/tools/pill.py build devops/tests/projects/managed --csharp-aot
#   python devops/tools/pill.py build examples/cube_esp32/cube_esp32_rust --build-target embedded_device.esp32_c6
#   python devops/tools/pill.py build devops/tests/projects/native --rust-profile release-fast
#   python devops/tools/pill.py build devops/tests/projects/managed --csharp-profile debug

# --- SCRIPT ---

# Standard library
import datetime
import hashlib
import json
import os
import platform
import shutil
import struct
import subprocess
import sys
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Dict, List, Optional, Set, Tuple

# Third-party
import yaml

# The settings bridge beside this module: one resolver for every tool.
from . import settings_tool
# A step of the build's command sequence, which `--print-command` shows in full.
from .command_steps import CommandStep, print_steps

# The analysis report uses box-drawing glyphs and a check mark; Windows
# defaults stdout to the ANSI codepage (cp1252), which cannot encode them, so
# force UTF-8 on any stream that supports reconfiguration (Python 3.7+).
if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8")


# REMOVE_MISC_ARTIFACTS: strip the dated output folder down to what the build
# actually needs to RUN. Debug symbol files (`.pdb`) and linker side products
# (`.exp`, `.lib`) are never loaded at startup - a PDB is only consulted when
# a debugger attaches or a crash dump is symbolicated, and import/export
# libraries only matter when other code links against the DLL by name. They
# are safe to drop because every shipping build regenerates them from source;
# deleting them keeps the bundle to just the shipping binary and (for C#
# projects) the managed assemblies. Keep this True for
# a lean artifact folder; set it False to preserve full debugging support in
# the shipped output (e.g. when collecting a symbolicated crash dump from a
# customer machine).
REMOVE_MISC_ARTIFACTS = True

# File extensions a shipped bundle never needs at runtime (see the constant
# above). Matched case-insensitively against the copied artifact names.
MISC_ARTIFACT_SUFFIXES = (".pdb", ".exp", ".lib")

# The flag that asks for the size analysis after a shipping build. `pill.py`
# forwards it unchanged, so both spell it the same way.
ANALYZE_SIZE_FLAG = "--analyze-size"

# The `pill_standalone` feature that selects the shipping posture: the runtime
# and the generated bundle, and no development host.
SHIPPING_FEATURE = "shipping"

# The C# build profiles `--csharp-profile` accepts, each with the MSBuild
# configuration it builds. MSBuild's spelling also names the output directory
# the assemblies land in. A shipped build defaults to the optimized one; a
# development run defaults to `debug` instead, in the host.
CSHARP_PROFILE_CONFIGURATIONS = {"debug": "Debug", "release": "Release"}
DEFAULT_SHIPPING_CSHARP_PROFILE = "release"

# The crate whose `check` command decides whether a target can draw what the
# project uses, and the file its resolved plan is written to. The crate's own
# manifest is named on the command line because a device build's workspace is
# the frontend's, which does not hold the check: the manifest puts cargo in the
# workspace that does, whichever directory the build was started from.
SHADER_CHECK_PACKAGE = "pill_shader_translator"
SHADER_CHECK_BIN = "pill_shader_check"
SHADER_CHECK_MANIFEST = (
    "modules/extensions/rendering/pill_software_renderer/modules/"
    "runtime/shader_translator/Cargo.toml"
)
RESOLVED_PLAN_FILE = "resolved_plan.json"
# The resolution a shipped build starts with, written beside the plan.
BAKED_SETTINGS_FILE = "resolved_settings.json"
# Where the generated bundle lives, and what the generator leaves there for this
# build to emit: one request per shader the check kept, and the module directory
# their generated code lands in.
SHIPPING_BUNDLE_DIRECTORY = Path("build") / "pill_shipping_bundle"
SHADER_REQUEST_FILE_NAME = "shader_emit_requests.json"
SHADER_MODULE_DIRECTORY = Path("src") / "project_shaders"

# The `pill_embedded` feature that selects the ESP-IDF frontend: its entry
# point, its runtime and its build script. One feature per SDK, each gating
# one binary.
EMBEDDED_DEVICE_FEATURE = "espidf"

# The profile a cross target builds with: the release profile plus
# `panic = "abort"`, which the ESP-IDF runtime needs (it ships no unwinder).
EMBEDDED_DEVICE_PROFILE = "release-embedded-device"

# Where an embedded device build puts cargo's target directory, when nothing else is
# asked for. `esp-idf-sys` refuses an output directory longer than 88
# characters on Windows and its own tail is 79 of them, so the project's
# `build/build_meta/...` tree cannot host it: the embedded device build needs a
# top-level directory. Override with this environment variable.
EMBEDDED_DEVICE_TARGET_DIR_ENV = "PILL_EMBEDDED_DEVICE_TARGET_DIR"

# Where a build copies its artifacts. Each build gets its own folder named after
# the minute it finished, under the project's `build/`, unless this variable
# names the folder instead: a flashing script or a debugger then always finds
# the newest image at the same path. Override with this environment variable.
ARTIFACTS_DIR_ENV = "PILL_ARTIFACTS_DIR"

# The frontends a build target is grouped under, as `project_settings.yaml`
# spells them. A `--target` value that starts with one of these names a build
# rather than a triple.
BUILD_FRONTENDS = ("standalone", "web", "embedded_device")

# The frontend whose build targets make an image for an embedded device.
EMBEDDED_DEVICE_FRONTEND = "embedded_device"

# A desktop shipping build on a Windows MSVC host links the C runtime into the
# executable, so the shipped program does not need the Visual C++
# Redistributable (see `shipping_rustflags`).
WINDOWS_MSVC_TRIPLE_SUFFIX = "-windows-msvc"
STATIC_C_RUNTIME_RUSTFLAGS = "-C target-feature=+crt-static"

# The chip each embedded device triple builds for lives in the embedded device config's own
# `embedded_device.yaml`: `riscv32imac-esp-espidf` fits the ESP32-H2, -C5 and -C6, so
# `esp-idf-sys` refuses to guess and needs `MCU` named. An embedded device whose triple is
# not the one being built says nothing about it.
EMBEDDED_DEVICE_IDENTITY_FILE_NAME = "embedded_device.yaml"

# Where the embedded device config settings live. Each embedded device config has a folder of its own here, holding
# its `sdk_config` and its partition layout (`memory_partitions_config.csv`); the
# layout has to travel with the defaults as an absolute path (see
# `write_embedded_device_sdkconfig_defaults`), and it is copied into the bundle so a bare
# embedded device can be flashed from it, under the name it has here.
#
# `esp32_c6_devkitc_1_n8` is the C6 embedded device this project is written for and the
# default, so its `sdk_config` holds the shared settings, including the 8 MB
# flash and UART console they assume. Another embedded device config is named by a build
# target's `device.embedded_device`: its own `sdk_config` is layered over the shared
# settings and its own layout replaces the default embedded device config's settings.
# Chip settings such as the S3's PSRAM live in the embedded device config files of that chip,
# because an embedded device without PSRAM must not be built with it turned
# on.
EMBEDDED_DEVICE_CONFIGS_DIRECTORY = (
    Path("modules") / "frontends" / "pill_embedded" / "res" / "embedded_device_configs"
)
# The variable the build writes the selected embedded device config into, for the project's
# own build script; a value a person set is discarded (`discard_hand_set_embedded_device_config`).
EMBEDDED_DEVICE_CONFIG_ENV = "PILL_EMBEDDED_DEVICE_CONFIG"
DEFAULT_EMBEDDED_DEVICE_CONFIG = "esp32_c6_devkitc_1_n8"

# The embedded device config this process last wrote into `PILL_EMBEDDED_DEVICE_CONFIG`, so a value the
# build itself left behind is not mistaken for one a person set by hand.
_embedded_device_config_written_by_build: Optional[str] = None

# The embedded device build's shared SDK config defaults: the default embedded device config's own file.
EMBEDDED_DEVICE_SDKCONFIG_DEFAULTS = (
    EMBEDDED_DEVICE_CONFIGS_DIRECTORY / DEFAULT_EMBEDDED_DEVICE_CONFIG / "sdk_config"
)

# The variable ESP-IDF's own export scripts set that tells `esp-idf-sys` to build
# against the caller's checkout. The compiler on `PATH`, the Python environment and
# `ESP_IDF_VERSION` come from that same export; without the path `esp-idf-sys`
# downloads an ESP-IDF of its own and configures that.
ESP_IDF_PATH_ENV = "IDF_PATH"
# The name some of this repository's own scripts accept as a synonym.
ESP_IDF_PATH_ALIAS_ENV = "ESP_IDF_PATH"


def embedded_device_config() -> str:
    """The embedded device config folder an embedded device build reads its settings from: the one
    `select_embedded_device_config` wrote for the build target, or the default embedded device config.
    """
    return os.environ.get(EMBEDDED_DEVICE_CONFIG_ENV, "").strip() or DEFAULT_EMBEDDED_DEVICE_CONFIG


def embedded_device_config_directory(repository_root: Path) -> Path:
    """The folder holding this embedded device config's settings, defaults file and layout."""
    return repository_root / EMBEDDED_DEVICE_CONFIGS_DIRECTORY / embedded_device_config()


def embedded_device_identity(repository_root: Path, embedded_device: str) -> Dict[str, str]:
    """One embedded device config folder's `embedded_device.yaml`: the triple it builds for and its chip.

    An unreadable or absent file reports nothing, so a caller falls back to its
    own environment rather than failing a build over a file it does not need.
    """
    path = repository_root / EMBEDDED_DEVICE_CONFIGS_DIRECTORY / embedded_device / EMBEDDED_DEVICE_IDENTITY_FILE_NAME
    try:
        document = yaml.safe_load(path.read_text(encoding="utf-8")) or {}
    except (OSError, yaml.YAMLError):
        return {}
    if not isinstance(document, dict):
        return {}
    return {str(key): str(value) for key, value in document.items()}


def embedded_device_partition_csv(repository_root: Path) -> Path:
    """The partition layout an embedded device build flashes, for this embedded device config."""
    return embedded_device_config_directory(repository_root) / "memory_partitions_config.csv"


def require_esp_idf_environment(target: str) -> None:
    """Refuses an embedded device build whose shell has no ESP-IDF exported.

    `esp-idf-sys` pins no version of its own: pointed at nothing, it downloads the
    newest ESP-IDF it knows and configures the image with that, which is not the
    release this repository's settings are written for and needs a newer compiler
    than the machine usually has. The mismatch surfaces minutes later, inside CMake,
    so the build stops here and names the export instead.
    """
    for variable in (ESP_IDF_PATH_ENV, ESP_IDF_PATH_ALIAS_ENV):
        if os.environ.get(variable, "").strip():
            return
    raise BuildRequestError(
        f"{target} builds against the ESP-IDF in your environment, and no shell "
        f"export names one: without `{ESP_IDF_PATH_ENV}`, `esp-idf-sys` downloads "
        "an ESP-IDF of its own and then fails on its compiler version. Export "
        "ESP-IDF's environment first (`export.ps1` or `export.bat`), and run this "
        "build from that same shell."
    )


def esp_idf_output_directories(
    target_directory: Path, target: str, profile_name: str
) -> List[Path]:
    """The `esp-idf-sys` output directories an embedded device build of this target uses."""
    build_root = target_directory / target / profile_name / "build"
    return sorted(build_root.glob("esp-idf-sys-*/out"))


def drop_foreign_esp_idf_builds(
    target_directory: Path, target: str, profile_name: str
) -> None:
    """Drops an output directory configured against an ESP-IDF the caller does not use.

    `esp-idf-sys` keeps one output directory and reuses the CMake cache inside it.
    A build that ran without `IDF_PATH` left that cache pointing at a downloaded
    ESP-IDF, and every later build with the exported one then refuses to configure
    over it. The cache records the toolchain file it was configured with, which
    sits inside the ESP-IDF it belongs to, so the directory goes when that is not
    the checkout the environment names.
    """
    idf_path = os.environ.get(ESP_IDF_PATH_ENV, "").strip()
    if not idf_path:
        return
    idf_directory = Path(idf_path)
    for output in esp_idf_output_directories(target_directory, target, profile_name):
        cache = output / "build" / "CMakeCache.txt"
        if not cache.is_file():
            continue
        toolchain = next(
            (
                line.split("=", 1)[1].strip()
                for line in cache.read_text(encoding="utf-8", errors="replace").splitlines()
                if line.startswith("CMAKE_TOOLCHAIN_FILE:") and "=" in line
            ),
            "",
        )
        if toolchain and idf_directory not in Path(toolchain).parents:
            shutil.rmtree(output)
            print(f"  esp-idf: dropped {output}, it was configured against another ESP-IDF")

# The embedded device frontend's crate: its own workspace, excluded from `modules/`,
# because its only code links an embedded device SDK that a host build cannot resolve.
# Cargo cannot name an excluded package with `-p` from the workspace root, so an
# embedded device build runs in this directory.
EMBEDDED_DEVICE_CRATE_DIRECTORY = Path("modules") / "frontends" / "pill_embedded"

# The binary inside that crate an embedded device build produces: one per SDK, each
# gated on its own feature, so the name says which runtime the image runs.
EMBEDDED_DEVICE_BINARY_NAME = "espidf"

# The flash layout ESP-IDF generates beside an embedded device image. `esp-idf-sys` leaves
# both at the top of the embedded device target directory; a bundle that leaves them out
# cannot be flashed onto a bare embedded device, because the flashing tool falls back to a
# bootloader and a table of its own.
EMBEDDED_DEVICE_FLASH_BINARIES = ("bootloader.bin", "partition-table.bin")

# The embedded device image's recorded size budget, in bytes: the loaded flash image
# (the `.flash.*` sections) and the internal RAM it occupies (`.iram0.*` plus
# `.dram0.*`). A build over either fails. The flash budget is normally derived
# from the partition table the build declares (see `factory_partition`); the
# value here is what the RAM side always uses and the flash fallback when that
# table cannot be read.
EMBEDDED_DEVICE_SIZE_BUDGET = {"flash_bytes": 1_800_000, "ram_bytes": 100_000}

# How much of the factory app partition the flash budget allows the image to
# use when the build target's `device.flash_use_limit_percent` sets nothing.
# The rest is slack the partition needs at flash time (segment padding, the
# image header) and room to grow on the embedded device.
EMBEDDED_DEVICE_FLASH_BUDGET_PERCENT = 90

# A partition-table entry is magic (2 bytes), type, subtype, offset, size, label
# (16 bytes) and flags; the table ends at the first entry without the magic.
PARTITION_ENTRY_BYTES = 32
PARTITION_MAGIC = b"\xaa\x50"
PARTITION_TYPE_APP = 0x00
PARTITION_SUBTYPE_FACTORY = 0x00

# Writes the third-party license notices of a shipping build, and the exit
# code it returns when cargo-about is not installed.
LICENSE_GENERATOR = Path("devops") / "tools" / "generate_third_party_licenses.py"
LICENSE_GENERATOR_TOOL_MISSING = 3


def collect_requested_features(arguments: list) -> set:
    """Collects the feature names named across `--features` / `-F` flags.

    A feature flag may appear several times and may carry a comma-separated
    list, so this walks the argument list rather than matching a single value.
    """
    requested_features = set()
    index = 0
    while index < len(arguments):
        argument = arguments[index]
        if argument in ("--features", "-F"):
            index += 1
            if index < len(arguments):
                requested_features.update(arguments[index].split(","))
        elif argument.startswith("--features="):
            requested_features.update(argument[len("--features=") :].split(","))
        index += 1
    return requested_features


def collect_requested_packages(arguments: list) -> set:
    """Collects the package names named across `--package` / `-p` flags."""
    packages = set()
    index = 0
    while index < len(arguments):
        argument = arguments[index]
        if argument in ("--package", "-p"):
            index += 1
            if index < len(arguments):
                packages.add(arguments[index])
        elif argument.startswith("--package="):
            packages.add(argument[len("--package=") :])
        index += 1
    return packages


def extract_project_argument(arguments: list) -> tuple:
    """Pulls `--project <path>` (or `--project=<path>`) out of the forwarded
    cargo arguments, returning (project_path_or_None, remaining_arguments)."""
    project_path = None
    remaining = []
    index = 0
    while index < len(arguments):
        argument = arguments[index]
        if argument == "--project":
            if index + 1 >= len(arguments):
                raise ValueError("--project requires a value")
            project_path = arguments[index + 1]
            index += 2
            continue
        if argument.startswith("--project="):
            project_path = argument[len("--project=") :]
            index += 1
            continue
        remaining.append(argument)
        index += 1
    return project_path, remaining


def host_will_build(arguments: list) -> bool:
    """Whether this invocation compiles the `pill_standalone` host.

    The host is built when `--package`/`-p` names it, when `--workspace` (or
    `--all`) selects it, or when no package scoping is given at all (cargo then
    builds every workspace member). `--exclude pill_standalone` opts it out in
    every case.
    """
    packages = []
    excluded = set()
    index = 0
    while index < len(arguments):
        argument = arguments[index]
        if argument in ("-p", "--package"):
            index += 1
            if index < len(arguments):
                packages.append(arguments[index])
        elif argument.startswith("--package="):
            packages.append(argument[len("--package=") :])
        elif argument == "--exclude":
            index += 1
            if index < len(arguments):
                excluded.add(arguments[index])
        elif argument.startswith("--exclude="):
            excluded.add(argument[len("--exclude=") :])
        index += 1
    if "pill_standalone" in excluded:
        return False
    if packages:
        return "pill_standalone" in packages
    # No package scoping (or `--workspace`): cargo builds every workspace member.
    return True


def package_selection_present(arguments: list) -> bool:
    """Whether the invocation already scopes which packages cargo builds.

    Any `-p`/`--package`, `--workspace`/`--all`, or `--exclude` counts; without
    one of these the script applies its shipping-host default.
    """
    return any(
        argument in ("-p", "--package", "--workspace", "--all", "--exclude")
        or argument.startswith("--package=")
        or argument.startswith("--exclude=")
        for argument in arguments
    )


def explicitly_targets_host(arguments: list) -> bool:
    """Whether `pill_standalone` is named by `-p`/`--package`."""
    index = 0
    while index < len(arguments):
        argument = arguments[index]
        if argument in ("-p", "--package"):
            if index + 1 < len(arguments) and arguments[index + 1] == "pill_standalone":
                return True
        elif argument == "--package=pill_standalone":
            return True
        index += 1
    return False


def project_is_managed(project_root) -> bool:
    """Whether the project's scripting language is C#.

    A project whose root contains a `.csproj` is managed; anything else (no
    project at all, or a `Cargo.toml`) is native. Both ship with the same
    `shipping` feature - the generated bundle carries the backend - but a
    managed one also needs its assemblies built and copied.
    """
    return (
        project_root is not None
        and project_root.is_dir()
        and any(project_root.glob("*.csproj"))
    )


def dotnet_rid() -> str:
    """Maps the build platform to a .NET runtime identifier for AOT publish."""
    system = platform.system().lower()
    machine = platform.machine().lower()
    arm = machine in ("arm64", "aarch64")
    if system == "windows":
        return "win-arm64" if arm else "win-x64"
    if system == "darwin":
        return "osx-arm64" if arm else "osx-x64"
    return "linux-arm64" if arm else "linux-x64"


def host_target_triple() -> Optional[str]:
    """The triple rustc reports for its host, or None when it cannot be asked."""
    return rustc_verbose_info().get("host")


def is_embedded_device_target(target: Optional[str]) -> bool:
    """Whether `target` names a cross target rather than the host build."""
    return bool(target) and target != host_target_triple()


def embedded_device_target_directory(repository_root: Path) -> Path:
    """The short target directory an embedded device build must use on Windows.

    `esp-idf-sys` refuses an output directory longer than 88 characters, and
    its own `\\riscv32imac-esp-espidf\\release-embedded-device\\build\\esp-idf-sys-...\\out`
    tail is 79 of them, so the project's `build/build_meta/...` tree cannot
    host it. The default is a one-letter directory on the repository's drive;
    set `PILL_EMBEDDED_DEVICE_TARGET_DIR` to choose another short path.
    """
    override = os.environ.get(EMBEDDED_DEVICE_TARGET_DIR_ENV)
    if override:
        return Path(override)
    drive = repository_root.drive or "C:"
    return Path(f"{drive}\\p")


def build_artifacts_directory(project_root: Path) -> Path:
    """The folder a build copies its artifacts into.

    One folder per build, named after the minute it finished, so two builds
    never overwrite each other. `PILL_ARTIFACTS_DIR` names the folder instead,
    which is what a flashing script or a debugger wants: the path is the same
    after every build, and the newest image is always the one there.
    """
    override = os.environ.get(ARTIFACTS_DIR_ENV)
    if override:
        return Path(override)
    return project_root / "build" / datetime.datetime.now().strftime("%d-%m-%Y_%H-%M")


def embedded_device_crate_directory(repository_root: Path) -> Path:
    """The crate directory an embedded device build runs cargo in.

    The embedded device frontend is its own workspace, excluded from `modules/`: its
    only code links an embedded device SDK, and a host build has no such crate in the
    graph. Naming an excluded package with `-p` from the workspace root does not
    work, so an embedded device build runs cargo here instead.
    """
    return repository_root / EMBEDDED_DEVICE_CRATE_DIRECTORY


def embedded_device_sdkconfig_files(
    target_directory: Path, target: str, profile_name: str
) -> List[Path]:
    """The `sdkconfig` files an embedded device build's ESP-IDF project generated."""
    build_root = target_directory / target / profile_name
    return sorted(build_root.glob("build/esp-idf-sys-*/out/sdkconfig"))


def write_embedded_device_sdkconfig_defaults(
    repository_root: Path, target_directory: Path, target: str, profile_name: str
) -> Optional[Path]:
    """Writes the ESP-IDF defaults an embedded device build passes, and clears a stale sdkconfig.

    The repository's defaults file holds the settings that name no path. The
    partition table does, and ESP-IDF resolves a custom table against its own
    project directory - which is the `esp-idf-sys` output directory, not the
    repository - so the absolute path is appended here, at build time, into one
    generated file.

    A `sdkconfig` left by an earlier build outranks these defaults: `esp-idf-sys`
    passes it as the last defaults file on purpose, so a menuconfig edit
    survives. It has to go when the generated defaults change, or the previous
    flash size and partition table would keep winning.
    """
    settings = repository_root / EMBEDDED_DEVICE_SDKCONFIG_DEFAULTS
    partition_csv = embedded_device_partition_csv(repository_root)
    if not settings.is_file() or not partition_csv.is_file():
        print(
            f"  sdkconfig: {EMBEDDED_DEVICE_SDKCONFIG_DEFAULTS} or "
            f"{partition_csv.relative_to(repository_root).as_posix()} "
            "is missing; the build falls back to ESP-IDF's defaults",
            file=sys.stderr,
        )
        return None
    overlay = target_directory / "pill-sdkconfig.defaults"
    content = settings.read_text(encoding="utf-8").rstrip("\n") + "\n"
    # The embedded device config's settings come after the shared ones, so a value both
    # name - the console port, say - is read as the embedded device config's value. Only
    # an embedded device that is not the default has a file to add: the
    # shared file is already the default embedded device config's file.
    embedded_device = embedded_device_config()
    if embedded_device != DEFAULT_EMBEDDED_DEVICE_CONFIG:
        embedded_device_config_file = embedded_device_config_directory(repository_root) / "sdk_config"
        if embedded_device_config_file.is_file():
            content += "\n" + embedded_device_config_file.read_text(encoding="utf-8").rstrip("\n") + "\n"
        else:
            print(
                f"  sdkconfig: {embedded_device_config_file} is missing; {target} is built for the "
                f"default embedded device '{DEFAULT_EMBEDDED_DEVICE_CONFIG}' instead",
                file=sys.stderr,
            )
    print(f"  embedded_device: {embedded_device}")
    # Forward slashes: Kconfig reads `\` in a sdkconfig string as an escape, so a
    # Windows path written with backslashes arrives with its separators eaten.
    content += f'CONFIG_PARTITION_TABLE_CUSTOM_FILENAME="{partition_csv.as_posix()}"\n'
    previous = overlay.read_text(encoding="utf-8") if overlay.is_file() else None
    overlay.parent.mkdir(parents=True, exist_ok=True)
    overlay.write_text(content, encoding="utf-8")
    if content != previous:
        for stale in embedded_device_sdkconfig_files(target_directory, target, profile_name):
            stale.unlink()
            print(f"  sdkconfig: dropped {stale.parent}, its defaults changed")
    return overlay


def embedded_device_cargo_environment(
    repository_root: Path, target: str, target_directory: Path, profile_name: str
) -> Dict[str, str]:
    """The variables an embedded device build adds to the caller's environment.

    Shared by the build and the embedded device suite, so the clippy run checks the
    image's real configuration: no installed toolchain ships an embedded device std, so
    the linker is `ldproxy` (which rewrites the arguments ESP-IDF needs), the
    chip is named, and the sdkconfig overlay points at the repository's defaults
    plus the partition table.
    """
    environment: Dict[str, str] = {}
    # A triple that fits more than one chip needs the chip named. The chip is
    # the embedded device's chip, and only an embedded device that builds
    # for this triple can name it; it wins over an `MCU` left in the environment,
    # which would build the image for another chip.
    identity = embedded_device_identity(repository_root, embedded_device_config())
    mcu = identity.get("chip") if identity.get("triple") == target else None
    if mcu:
        report_replaced_mcu(mcu)
        environment["MCU"] = mcu
    # An espidf image links through `ldproxy`, which rewrites the linker
    # arguments for ESP-IDF and then calls the toolchain's gcc. The toolchain's
    # own target spec names the bare gcc, which cannot read those arguments.
    triple_key = target.upper().replace("-", "_")
    environment[f"CARGO_TARGET_{triple_key}_LINKER"] = "ldproxy"
    drop_foreign_esp_idf_builds(target_directory, target, profile_name)
    # The image's own ESP-IDF settings; the caller's environment wins.
    if "ESP_IDF_SDKCONFIG_DEFAULTS" in os.environ:
        print("  sdkconfig: the caller's ESP_IDF_SDKCONFIG_DEFAULTS is used as is")
    else:
        overlay = write_embedded_device_sdkconfig_defaults(
            repository_root, target_directory, target, profile_name
        )
        if overlay is not None:
            environment["ESP_IDF_SDKCONFIG_DEFAULTS"] = str(overlay)
    return environment


def resolve_project_root(repository_root: Path, project_path: str) -> Path:
    """Resolves the project directory, honouring both path conventions.

    The host resolves PROJECT_PATH against the working directory (so
    `../devops/tests/projects/native` works from the workspace dir); the shipping tools
    have historically resolved it against the repository root (so
    `devops/tests/projects/native` works from anywhere). The working directory is tried
    first, then the repository root, so both spellings work from either place.
    """
    cwd_candidate = (Path.cwd() / project_path).resolve()
    if cwd_candidate.is_dir():
        return cwd_candidate
    return (repository_root / project_path).resolve()


def apply_shipping_host_default(
    arguments: list, project_root, target: Optional[str]
) -> list:
    """Forces the posture a shipping build always has.

    With no package scoping the script defaults to the shipping host build; an
    explicit `-p pill_standalone` is forced to the shipping posture too, so a
    shipping build of the host can never carry the development host. An embedded device
    target always builds `pill_embedded`, whose `espidf` feature selects the
    ESP-IDF frontend and whose workspace excludes it from the host's. Other
    packages keep their arguments as given.
    """
    if not package_selection_present(arguments):
        if is_embedded_device_target(target):
            return [
                "--package",
                "pill_embedded",
                "--no-default-features",
                "--features",
                EMBEDDED_DEVICE_FEATURE,
            ] + arguments
        return [
            "--package",
            "pill_standalone",
            "--no-default-features",
            "--features",
            SHIPPING_FEATURE,
        ] + arguments
    if is_embedded_device_target(target):
        # An embedded device image is one crate's binary; naming another package would
        # build something that has no ESP-IDF frontend at all.
        if "pill_embedded" not in collect_requested_packages(arguments):
            raise BuildRequestError(
                f"an embedded device target builds `pill_embedded`, not the package this "
                f"invocation scopes: drop `-p`/`--package`, or name `pill_embedded`."
            )
        return arguments
    if explicitly_targets_host(arguments):
        injected = []
        if "--no-default-features" not in arguments:
            injected.append("--no-default-features")
        requested = collect_requested_features(arguments)
        if SHIPPING_FEATURE not in requested:
            injected += ["--features", SHIPPING_FEATURE]
        if injected:
            return injected + arguments
    return arguments


def copy_shipping_artifacts(
    target_directory: Path,
    artifacts_directory: Path,
    build_binary_name: str,
    profile_name: str,
    target: Optional[str] = None,
    partition_csv: Optional[Path] = None,
) -> list:
    """Copies the built shipping binary into a dated directory.

    The binary and PDB are renamed to the project's `build_binary_name`.
    A shipping build links the standard library into the binary, so the
    std dylib a development build needs is never copied. Cargo writes each
    release profile into a directory
    of its own name (`release`, `release-fast`, `release-with-debug`), so the
    profile picks where to look, and a cross target adds a directory named
    after the triple. A cross build ships the ELF and the flash layout ESP-IDF
    generated beside it - its bootloader, its partition table and, when given,
    the CSV behind that table - because a bare embedded device needs the layout to boot
    at all.
    Returns the names copied (empty when the build produced nothing to copy).
    """
    release_directory = target_directory / profile_name
    if target:
        release_directory = target_directory / target / profile_name
    extension = ".exe" if os.name == "nt" else ""
    artifacts_directory.mkdir(parents=True, exist_ok=True)
    copied = []

    def copy_renamed(source: Path, target_name: str) -> None:
        if source.is_file():
            shutil.copy2(source, artifacts_directory / target_name)
            copied.append(target_name)

    if target:
        copy_renamed(release_directory / EMBEDDED_DEVICE_BINARY_NAME, f"{build_binary_name}.elf")
        for name in EMBEDDED_DEVICE_FLASH_BINARIES:
            copy_renamed(release_directory / name, name)
        if partition_csv is not None:
            copy_renamed(partition_csv, partition_csv.name)
        return copied

    copy_renamed(
        release_directory / f"pill_standalone{extension}",
        f"{build_binary_name}{extension}",
    )
    copy_renamed(release_directory / "pill_standalone.pdb", f"{build_binary_name}.pdb")
    return copied


def copy_managed_artifacts(
    project_root: Path,
    workspace_root: Path,
    artifacts_directory: Path,
    managed_assembly_name: str,
    aot: bool = False,
    rid: str = "win-x64",
    configuration: str = "Release",
) -> list:
    """Copies the managed project and runtime assemblies into the artifact dir.

    A managed shipping host loads these by the workspace paths the bundle baked
    in at compile time, so the copies document what shipped rather than being
    what the binary loads; the artifact folder stays a complete record either
    way. With `aot=True` the managed side is one self-contained native library
    from the `dotnet publish` output instead. `configuration` is the MSBuild
    configuration the managed side was built in, which names its output
    directory. Returns the names copied (empty when nothing was produced).
    """
    copied = []
    if aot:
        # NativeAOT posture: a single native library (embedded trimmed runtime)
        # plus its PDB, straight from the publish output.
        publish_output = (
            project_root / "bin" / configuration / "net10.0" / rid / "publish"
        )
        for source_name in (f"{managed_assembly_name}.dll", f"{managed_assembly_name}.pdb"):
            source = publish_output / source_name
            if source.is_file():
                shutil.copy2(source, artifacts_directory / source_name)
                copied.append(source_name)
        return copied
    # The project assembly (plus its PDB), from `dotnet build`.
    project_output = project_root / "bin" / configuration / "net10.0"
    for source_name in (f"{managed_assembly_name}.dll", f"{managed_assembly_name}.pdb"):
        source = project_output / source_name
        if source.is_file():
            shutil.copy2(source, artifacts_directory / source_name)
            copied.append(source_name)
    # The C# runtime the project references, from the same dotnet build; it
    # lives in the engine workspace, not under the project.
    runtime_output = (
        workspace_root / "csharp" / "pill_csharp_runtime" / "bin" / configuration / "net10.0"
    )
    for source_name in ("csharp_runtime.dll", "csharp_runtime.runtimeconfig.json"):
        source = runtime_output / source_name
        if source.is_file():
            shutil.copy2(source, artifacts_directory / source_name)
            copied.append(source_name)
    return copied


def remove_misc_artifacts(
    artifacts_directory: Path, copied_artifacts: list
) -> list:
    """Deletes the files a shipped build never loads at runtime.

    Every entry in `copied_artifacts` whose name ends in one of the
    `MISC_ARTIFACT_SUFFIXES` suffixes (debug symbols, linker side products) is
    removed from the dated output folder. Returns the filtered list so the
    build report reflects exactly what remains.
    """
    kept = []
    for name in copied_artifacts:
        if name.lower().endswith(MISC_ARTIFACT_SUFFIXES):
            artifact_path = artifacts_directory / name
            try:
                artifact_path.unlink()
            except OSError:
                # A file that vanished on its own is fine - nothing to clean.
                pass
            continue
        kept.append(name)
    return kept


def load_project_settings(project_root: Path, include_local: bool = False) -> dict:
    """Loads the project's settings file for the build report.

    Returns {} when the file is missing or unreadable; the report then simply
    omits the fields the file would have supplied. `include_local` reads
    `project_settings.local.yaml` over it, as a `--local_project_settings` build
    does.
    """
    settings_path = project_root / "project_settings.yaml"
    if not settings_path.is_file():
        return {}
    try:
        import yaml
    except ImportError:
        return {}
    try:
        with settings_path.open(encoding="utf-8") as handle:
            data = yaml.safe_load(handle) or {}
        local_path = project_root / "project_settings.local.yaml"
        if include_local and local_path.is_file():
            with local_path.open(encoding="utf-8") as handle:
                local = yaml.safe_load(handle) or {}
            if isinstance(data, dict) and isinstance(local, dict):
                data = {**data, **local}
    except yaml.YAMLError:
        return {}
    return data if isinstance(data, dict) else {}


def human_readable_size(size_bytes: int) -> str:
    """Formats a byte count into a compact human-readable string (e.g. 1.5 MB)."""
    size = float(size_bytes)
    for unit in ("B", "KB", "MB", "GB", "TB"):
        if size < 1024 or unit == "TB":
            if unit == "B":
                return f"{int(size)} B"
            return f"{size:.1f} {unit}"
        size /= 1024
    return f"{size_bytes} B"


def format_duration(seconds: float) -> str:
    """Formats an elapsed time as `Xm Ys` (or just `Ys` under a minute)."""
    whole_seconds = int(seconds)
    minutes, remainder = divmod(whole_seconds, 60)
    if minutes:
        return f"{minutes}m {remainder}s"
    return f"{remainder}s"


def rustc_verbose_info() -> dict:
    """Parses `rustc -vV` output into a dict (host, release, ...); {} on failure."""
    try:
        result = subprocess.run(
            ["rustc", "-vV"], capture_output=True, text=True, timeout=30
        )
    except (OSError, subprocess.SubprocessError):
        return {}
    info = {}
    for line in result.stdout.splitlines():
        key, separator, value = line.partition(":")
        if separator:
            info[key.strip()] = value.strip()
    return info


def target_platform(build_target: Optional[str] = None) -> str:
    """Returns the triple the build produces: the requested one, else the host.

    The report names what was built, so a cross build shows the embedded device triple
    and not the machine that happened to run the script. Falls back to the OS
    name and machine architecture when rustc cannot be queried.
    """
    if build_target:
        return build_target
    host = rustc_verbose_info().get("host")
    if host:
        return host
    return f"{platform.system()} {platform.machine()}"


def toolchain_versions() -> str:
    """Returns rustc and cargo version strings, e.g. `rustc 1.87.0, cargo 1.87.0`."""
    rustc_release = rustc_verbose_info().get("release", "")
    rustc_version = f"rustc {rustc_release}" if rustc_release else ""
    try:
        cargo_result = subprocess.run(
            ["cargo", "-V"], capture_output=True, text=True, timeout=30
        )
        cargo_version = cargo_result.stdout.strip()
    except (OSError, subprocess.SubprocessError):
        cargo_version = ""
    return ", ".join(part for part in (rustc_version, cargo_version) if part)


def git_info(repository_root: Path) -> str:
    """Returns `branch@commit (dirty|clean)` for the repository.

    Returns an empty string when git is unavailable or the folder is not a
    repository, so the report simply omits the line.
    """

    def capture(arguments: list) -> str:
        result = subprocess.run(
            ["git", "-C", str(repository_root), *arguments],
            capture_output=True,
            text=True,
            timeout=30,
        )
        return result.stdout.strip()

    try:
        branch = capture(["rev-parse", "--abbrev-ref", "HEAD"])
        commit = capture(["rev-parse", "--short", "HEAD"])
    except (OSError, subprocess.SubprocessError):
        return ""
    if not branch or not commit:
        return ""
    try:
        dirty = bool(capture(["status", "--porcelain"]))
    except (OSError, subprocess.SubprocessError):
        dirty = False
    state = "dirty" if dirty else "clean"
    return f"{branch}@{commit} ({state})"


def extract_profile(arguments: list) -> str:
    """Returns the cargo profile from `--profile <name>`, or `release`."""
    index = 0
    while index < len(arguments):
        argument = arguments[index]
        if argument == "--profile":
            if index + 1 < len(arguments):
                return arguments[index + 1]
        elif argument.startswith("--profile="):
            return argument[len("--profile=") :]
        index += 1
    return "release"


def sha256_checksum(path: Path) -> str:
    """Returns the lowercase hex SHA-256 digest of a file's contents."""
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def render_tree_lines(root_label: str, branches: list) -> list:
    """Renders a two-level box-drawing tree: a root label with branches, each
    optionally holding leaf children. The last branch's children are indented
    with spaces, the others with a vertical bar.

    Example:
        root
        ├─ first
        └─ last
           ├─ a
           └─ b
    """
    lines = [root_label]
    branch_count = len(branches)
    for branch_index, (label, children) in enumerate(branches):
        last_branch = branch_index == branch_count - 1
        lines.append(("└─ " if last_branch else "├─ ") + label)
        if not children:
            continue
        child_prefix = "   " if last_branch else "│  "
        child_count = len(children)
        for child_index, child in enumerate(children):
            connector = "└─ " if child_index == child_count - 1 else "├─ "
            lines.append(child_prefix + connector + child)
    return lines


# =============================================================================
# Artifact size analysis (--analyze-size)
# =============================================================================

# Crate families for the size report's grouping, matched against cargo bloat's
# per-crate names. Anything `pill_`-prefixed that is not an engine library is
# treated as an extension.
ENGINE_LIBRARIES = {
    "pill_engine",
    "pill_engine_core",
    "pill_core",
    "pill_development_host",
    "pill_player",
    "pill_csharp_bridge",
    "pill_standalone",
    "pill_engine_macros",
    "pill_core_macros",
    "pill_hot_scan",
    "pill_editor",
    # Under `modules/extensions/`, but engine code rather than an extension:
    #  it is the renderer the host links when built windowed, never
    # something a project loads. Bucketing it with the engine keeps a
    # windowed build's size attributed where the code actually comes from.
    "pill_wgpu_renderer",
}
PROJECT_CRATES = {"project", "pill_shipping_bundle"}
STANDARD_LIBRARY_CRATES = {
    "core",
    "alloc",
    "std",
    "compiler_builtins",
    "std_detect",
    "std_float",
    "panic_unwind",
    "panic_abort",
    "unwind",
    "hashbrown",
    "rustc_demangle",
}


def read_pe_sections(executable: Path) -> list:
    """Parses the PE section table of a Windows executable.

    Returns a list of {name, raw_size, virtual_size} dicts, empty for non-PE
    files. Pure stdlib (struct), so the on-disk layout is always available
    even when no external size tool is installed.
    """
    try:
        with executable.open("rb") as handle:
            data = handle.read()
    except OSError:
        return []
    if len(data) < 0x40 or data[:2] != b"MZ":
        return []
    pe_offset = struct.unpack_from("<I", data, 0x3C)[0]
    if data[pe_offset : pe_offset + 4] != b"PE\0\0":
        return []
    coff_offset = pe_offset + 4
    number_of_sections = struct.unpack_from("<H", data, coff_offset + 2)[0]
    size_of_optional_header = struct.unpack_from("<H", data, coff_offset + 16)[0]
    section_table_offset = coff_offset + 20 + size_of_optional_header
    sections = []
    for index in range(number_of_sections):
        entry = section_table_offset + index * 40
        name = data[entry : entry + 8].rstrip(b"\0").decode("ascii", errors="replace")
        virtual_size = struct.unpack_from("<I", data, entry + 8)[0]
        raw_size = struct.unpack_from("<I", data, entry + 16)[0]
        sections.append(
            {"name": name, "raw_size": raw_size, "virtual_size": virtual_size}
        )
    return sections


def run_cargo_bloat_json(
    workspace_directory: Path,
    target_directory: Path,
    features: list,
    extra: list,
    rustflags: str,
) -> tuple:
    """Runs `cargo bloat` with JSON output and returns (data, error).

    `rustflags` is the build's own `RUSTFLAGS`: otherwise the internal
    `cargo build` fails on `-C prefer-dynamic` with fat LTO, or rebuilds
    every crate in the shared target directory with other flags. Returns
    (None, message) when cargo bloat is missing, its build fails, or its
    output is not JSON.
    """
    environment = dict(os.environ, RUSTFLAGS=rustflags)
    command = [
        "cargo",
        "bloat",
        "--release",
        "-p",
        "pill_standalone",
        "--no-default-features",
        "--features",
        " ".join(sorted(features)),
        "--target-dir",
        str(target_directory),
        *extra,
    ]
    try:
        result = subprocess.run(
            command,
            cwd=str(workspace_directory),
            env=environment,
            capture_output=True,
            text=True,
        )
    except OSError as error:
        return None, f"cargo bloat not available: {error}"
    if result.returncode != 0:
        return None, result.stderr.strip()
    try:
        return json.loads(result.stdout), None
    except json.JSONDecodeError as error:
        return None, f"unexpected cargo bloat output: {error}"


def group_bloat_crates(crate_items: list) -> list:
    """Buckets cargo-bloat crates into engine / extensions / project /
    standard library / third-party groups, each sorted by size descending.

    Returns a list of (group_title, [(name, size), ...]) tuples.
    """
    buckets = {
        "engine": [],
        "modules": [],
        "project": [],
        "std": [],
        "third_party": [],
    }
    for item in crate_items:
        name = item.get("name", "")
        size = item.get("size", 0)
        if name in ENGINE_LIBRARIES:
            buckets["engine"].append((name, size))
        elif name in PROJECT_CRATES:
            buckets["project"].append((name, size))
        elif name in STANDARD_LIBRARY_CRATES:
            buckets["std"].append((name, size))
        elif name.startswith("pill_"):
            buckets["modules"].append((name, size))
        else:
            buckets["third_party"].append((name, size))
    for key in buckets:
        buckets[key].sort(key=lambda pair: pair[1], reverse=True)
    return [
        ("engine libraries", buckets["engine"]),
        ("extensions", buckets["modules"]),
        ("project", buckets["project"]),
        ("standard library", buckets["std"]),
        ("third-party crates", buckets["third_party"]),
    ]


def print_size_group(title: str, items: list, total_bytes: int, limit: int = None) -> None:
    """Prints one group of the crate table with sizes and percentages."""
    shown = items if limit is None else items[:limit]
    if not shown:
        return
    print(f"    {title}")
    for name, size in shown:
        print(
            f"      {name:<26} {human_readable_size(size):>10}  "
            f"{100.0 * size / total_bytes:>6.1f}%"
        )
    subtotal = sum(size for _, size in shown)
    print(
        f"      {'---':<26} {human_readable_size(subtotal):>10}  "
        f"{100.0 * subtotal / total_bytes:>6.1f}%"
    )


def truncate_name(name: str, max_chars: int) -> str:
    """Truncates a long symbol name for table display, keeping the tail."""
    if len(name) <= max_chars:
        return name
    return "..." + name[-(max_chars - 3) :]


def analyze_artifact_size(
    artifact_path: Path,
    workspace_directory: Path,
    target_directory: Path,
    features: list,
    rustflags: str,
) -> None:
    """Prints the detailed size analysis of a built executable.

    Part 1 is the PE section layout (always available, pure stdlib). Parts 2
    and 3 - per-crate and top-function attribution - come from cargo bloat
    and are skipped with an install hint when it is unavailable.
    """
    if not artifact_path.is_file():
        print(f"size analysis skipped: {artifact_path} not found", file=sys.stderr)
        return
    file_bytes = artifact_path.stat().st_size
    print()
    print(f"size analysis: {artifact_path}")
    print(f"  file size: {human_readable_size(file_bytes)}")

    # Part 1: PE section layout - where the bytes actually live on disk.
    sections = read_pe_sections(artifact_path)
    if sections:
        print()
        print("  PE sections (on-disk layout)")
        accounted = 0
        for section in sections:
            raw_size = section["raw_size"]
            if raw_size == 0:
                continue
            accounted += raw_size
            print(
                f"    {section['name']:<10} {human_readable_size(raw_size):>10}  "
                f"{100.0 * raw_size / file_bytes:>6.1f}%"
            )
        if accounted < file_bytes:
            remainder = file_bytes - accounted
            print(
                f"    {'(other)':<10} {human_readable_size(remainder):>10}  "
                f"{100.0 * remainder / file_bytes:>6.1f}%"
            )
        print(f"    {'---':<10} {human_readable_size(file_bytes):>10}  100.0%")

    # Part 2: per-crate attribution via cargo bloat.
    print()
    print(
        "  gathering per-crate attribution (cargo bloat; the first run may "
        "rebuild with debug info for symbol names)...",
        file=sys.stderr,
    )
    crates_data, crates_error = run_cargo_bloat_json(
        workspace_directory,
        target_directory,
        features,
        ["--crates", "--split-std", "-n", "0", "--message-format", "json"],
        rustflags,
    )
    if crates_data is None:
        print()
        print("  (crate and function attribution skipped: cargo bloat unavailable)")
        if crates_error:
            print(f"    {crates_error.splitlines()[-1]}")
        print("    install it with: cargo install cargo-bloat")
        return
    text_bytes = crates_data.get("text-section-size") or file_bytes
    print()
    print(f"  crates (.text attribution, text size {human_readable_size(text_bytes)})")
    grouped = group_bloat_crates(crates_data.get("crates") or [])
    for group_title, group_items in grouped:
        if group_title == "third-party crates":
            print_size_group(group_title, group_items, text_bytes, limit=15)
        else:
            print_size_group(group_title, group_items, text_bytes)

    # Part 3: the largest functions in the binary.
    functions_data, _ = run_cargo_bloat_json(
        workspace_directory,
        target_directory,
        features,
        ["-n", "20", "--message-format", "json"],
        rustflags,
    )
    if functions_data is not None:
        function_items = functions_data.get("functions") or []
        if function_items:
            print()
            print("  top functions (.text)")
            for item in function_items:
                name = item.get("name", "")
                size = item.get("size", 0)
                print(f"    {human_readable_size(size):>10}  {truncate_name(name, 92)}")


class BuildRequestError(RuntimeError):
    """A shipping build cannot start; `main` prints the message with `error: `."""


@dataclass
class BuildRequest:
    """Everything the shipping phases need, resolved before any build runs."""

    repository_root: Path
    workspace_directory: Path
    arguments: List[str]
    requested_features: Set[str]
    project_path: str
    project_root: Optional[Path]
    shipping: bool
    managed: bool
    aot: bool
    target_directory: Optional[Path]
    artifacts_directory: Optional[Path]
    build_binary_name: str
    project_settings: Dict[str, object]
    profile_arguments: List[str]
    managed_manifest: Optional[Path]
    analyze_size: bool
    local_project_settings: bool
    start_time: float
    target: Optional[str]
    # The project's build target this build selected by name, or "" when it
    # named a triple (or none) instead.
    build_target: str = ""
    # The embedded device config the selected build names, or None for a build that has no
    # profile to check: a host build draws with no embedded device config's limits.
    embedded_device: Optional[str] = None
    # How much of the embedded device's factory app partition the image may fill, from
    # the target's `device.flash_use_limit_percent`; 90 when it sets none.
    flash_use_limit_percent: int = EMBEDDED_DEVICE_FLASH_BUDGET_PERCENT
    # The C# build profile (`debug` or `release`) and the MSBuild configuration
    # it builds; only a C# project's build reads them.
    csharp_profile: str = DEFAULT_SHIPPING_CSHARP_PROFILE
    csharp_configuration: str = CSHARP_PROFILE_CONFIGURATIONS[DEFAULT_SHIPPING_CSHARP_PROFILE]

    @property
    def profile_name(self) -> str:
        """The profile cargo really builds with, defaulted profile included."""
        return extract_profile(self.profile_arguments + self.arguments)


def resolve_build_request(argv: List[str]) -> BuildRequest:
    """Resolves the flags, project, output directories and profile.

    Everything that can refuse a build happens here, before any subprocess
    runs, so a bad invocation never leaves a half-built tree behind.
    """
    start_time = time.monotonic()
    repository_root = Path(__file__).resolve().parent.parent.parent
    workspace_directory = repository_root / "modules"
    if not (workspace_directory / "Cargo.toml").is_file():
        raise BuildRequestError(f"no workspace at {workspace_directory}")

    arguments = list(argv)
    # The embedded device config is the build target's; a value set by hand is not read.
    discard_hand_set_embedded_device_config()
    analyze_size = ANALYZE_SIZE_FLAG in arguments
    arguments = [argument for argument in arguments if argument != ANALYZE_SIZE_FLAG]
    aot = "--csharp-aot" in arguments
    arguments = [argument for argument in arguments if argument != "--csharp-aot"]
    csharp_profile_requested, csharp_profile, arguments = extract_csharp_profile(arguments)
    # A local build may read the uncommitted settings override; the released
    # artifact must not, so the generator reads it only when this asks.
    local_project_settings = "--local_project_settings" in arguments
    arguments = [
        argument
        for argument in arguments
        if argument != "--local_project_settings"
    ]
    try:
        project_path, arguments = extract_project_argument(arguments)
    except ValueError as error:
        raise BuildRequestError(str(error)) from error
    if not project_path:
        project_path = os.environ.get("PROJECT_PATH", "")

    project_root = (
        resolve_project_root(repository_root, project_path) if project_path else None
    )
    target = extract_target(arguments)
    # A `--target` value may name one of the project's builds instead of a
    # triple, spelled `<frontend>[.<name>]` - `embedded_device.esp32_c6`, or `embedded_device` for
    # the frontend's shared settings. A build is what separates two embedded device configs that
    # share a triple (the ESP32-S3 with and without PSRAM both build for
    # `xtensa-esp32s3-espidf`), and the resolver is what says which embedded_device, triple
    # and chip it is.
    build_target_name = ""
    build_target_embedded_device_config: Optional[str] = None
    flash_use_limit_percent = EMBEDDED_DEVICE_FLASH_BUDGET_PERCENT
    if target and project_root is not None and names_a_build_target(target):
        selected = resolved_build_target(repository_root, project_root, target)
        build_target_name = target
        selected_embedded_device_config = selected.get("embedded_device")
        if isinstance(selected_embedded_device_config, str) and selected_embedded_device_config.strip():
            build_target_embedded_device_config = selected_embedded_device_config.strip()
        # An embedded device target builds for its embedded device config's triple. Without an embedded device
        # config there is no triple, and the build would quietly make a desktop
        # executable under the embedded device target's name instead of an image.
        if target.split(".", 1)[0] == EMBEDDED_DEVICE_FRONTEND and build_target_embedded_device_config is None:
            raise BuildRequestError(
                f"`{target}` names no embedded device config, so there is nothing to build the "
                "image for: set `device.embedded_device` under the target in "
                "`build_target_overrides.embedded_device.targets`, or under "
                "`build_target_overrides.embedded_device.general` for every embedded device config "
                "target; the embedded device configs are the folders under "
                "modules/frontends/pill_embedded/res/embedded_device_configs/"
            )
        selected_limit = selected.get("flash_use_limit_percent")
        if isinstance(selected_limit, int) and not isinstance(selected_limit, bool):
            flash_use_limit_percent = selected_limit
        target = selected["triple"]
        arguments = replace_target_argument(arguments, target)
        select_embedded_device_config(selected)
    arguments = apply_shipping_host_default(arguments, project_root, target)

    requested_features = collect_requested_features(arguments)
    # An embedded device build is always a shipping build: it runs the bundle's linked
    # project through the player, and its frontend has no development posture at
    # all.
    shipping = is_embedded_device_target(target) or SHIPPING_FEATURE in requested_features
    managed = shipping and project_is_managed(project_root)
    if aot and not managed:
        raise BuildRequestError(
            "--csharp-aot requires a managed C# project shipping build; point "
            "PROJECT_PATH at a directory with a .csproj"
        )
    if csharp_profile_requested and not managed:
        raise BuildRequestError(
            "--csharp-profile requires a managed C# project shipping build; a Rust "
            "project's profile is --rust-profile"
        )

    if is_embedded_device_target(target) and (managed or aot):
        raise BuildRequestError(
            f"the embedded device target {target} is Rust-only: it has no CLR and no "
            "NativeAOT, so a C# shipping project or --csharp-aot cannot be "
            "built for it"
        )

    target_directory = None
    artifacts_directory = None
    if shipping:
        if "--no-default-features" not in arguments:
            raise BuildRequestError(
                "the shipping posture (`shipping`) needs `--no-default-features`, "
                "otherwise the default `dev` feature stays on and the binary "
                "ships the development host."
            )
        if requested_features & {"dev"}:
            raise BuildRequestError(
                "a shipping build cannot combine `shipping` with `dev`."
            )
        if not project_path:
            raise BuildRequestError(
                "no project path: set PROJECT_PATH or pass --project (the "
                "shipping bundle is generated from the project's "
                "project_settings.yaml)."
            )
        target_directory = project_root / "build" / "build_meta" / "pill_build_data"
        if is_embedded_device_target(target):
            target_directory = embedded_device_target_directory(repository_root)
        artifacts_directory = build_artifacts_directory(project_root)

    managed_manifest = None
    if managed:
        managed_manifests = sorted(project_root.glob("*.csproj"))
        if not managed_manifests:
            raise BuildRequestError(
                f"no .csproj in managed project root {project_root}"
            )
        managed_manifest = managed_manifests[0]

    profile_already_chosen = any(
        argument == "--profile" or argument.startswith("--profile=")
        for argument in arguments
    )
    if profile_already_chosen:
        profile_arguments = []
    elif is_embedded_device_target(target):
        profile_arguments = ["--profile", EMBEDDED_DEVICE_PROFILE]
    else:
        profile_arguments = ["--release"]

    return BuildRequest(
        repository_root=repository_root,
        workspace_directory=workspace_directory,
        arguments=arguments,
        requested_features=requested_features,
        project_path=project_path,
        project_root=project_root,
        shipping=shipping,
        managed=managed,
        aot=aot,
        target_directory=target_directory,
        artifacts_directory=artifacts_directory,
        build_binary_name="",
        project_settings={},
        profile_arguments=profile_arguments,
        managed_manifest=managed_manifest,
        analyze_size=analyze_size,
        local_project_settings=local_project_settings,
        start_time=start_time,
        target=target,
        build_target=build_target_name,
        embedded_device=build_target_embedded_device_config,
        flash_use_limit_percent=flash_use_limit_percent,
        csharp_profile=csharp_profile,
        csharp_configuration=CSHARP_PROFILE_CONFIGURATIONS[csharp_profile],
    )


def extract_csharp_profile(arguments: List[str]) -> Tuple[bool, str, List[str]]:
    """Takes `--csharp-profile <name>` out of the arguments.

    Returns whether the line named one, the profile (the shipping default when
    it did not), and the arguments without the flag, which cargo never sees.
    Raises BuildRequestError for a name that is neither `debug` nor `release`.
    """
    remaining: List[str] = []
    requested = False
    profile = DEFAULT_SHIPPING_CSHARP_PROFILE
    index = 0
    while index < len(arguments):
        argument = arguments[index]
        if argument == "--csharp-profile" or argument.startswith("--csharp-profile="):
            if argument == "--csharp-profile":
                index += 1
                if index >= len(arguments):
                    raise BuildRequestError("--csharp-profile needs a value")
                value = arguments[index]
            else:
                value = argument[len("--csharp-profile=") :]
            profile = value.strip().lower()
            if profile not in CSHARP_PROFILE_CONFIGURATIONS:
                raise BuildRequestError(
                    f"--csharp-profile must be debug or release, not `{value}`"
                )
            requested = True
        else:
            remaining.append(argument)
        index += 1
    return requested, profile, remaining


def resolved_plan_path(request: BuildRequest) -> Path:
    """The file the capability check writes its plan to."""
    return request.repository_root / "build" / "build_meta" / RESOLVED_PLAN_FILE


def capability_check_command(request: BuildRequest) -> List[str]:
    """The `pill_shader_check` command for the build's target."""
    return [
        "cargo",
        "run",
        "--quiet",
        "--manifest-path",
        str(request.repository_root / SHADER_CHECK_MANIFEST),
        "--package",
        SHADER_CHECK_PACKAGE,
        "--bin",
        SHADER_CHECK_BIN,
        "--",
        "check",
        "--project",
        str(request.project_root),
        "--target",
        request.build_target,
        "--plan",
        str(resolved_plan_path(request)),
    ]


def settings_bake_command(request: BuildRequest) -> List[str]:
    """The `pill_settings baked` command the build runs first."""
    return settings_tool.settings_tool_command(
        [
            "baked",
            "--project",
            str(request.project_root),
            *settings_tool.build_target_arguments(
                request.build_target or None, request.local_project_settings
            ),
        ]
    )


def run_capability_check(request: BuildRequest) -> int:
    """Runs the target's capability check, returning its exit code.

    The check is `pill_shader_check`, which can also be run by hand on a
    project and a target, so a build and a manual check give one answer. Its
    report goes straight to the console: a refusal must be readable where the
    build was started. A build that names no embedded device config has no profile to check
    against - a host build draws with no embedded device config's limits - and nothing to
    decide, so it passes and writes no plan.

    The target's limits come from the one settings resolution, which is the same
    one the bundle is generated from: the check is told the project and the
    build, and reads the embedded device config and the profile itself, so the profile, the SDK
    settings and the flash layout always describe one embedded device config.

    The resolved plan is written beside the build's metadata, and the generator
    carries it into the bundle.
    """
    if not request.embedded_device or request.project_root is None:
        return 0
    resolved_plan_path(request).parent.mkdir(parents=True, exist_ok=True)
    command = capability_check_command(request)
    print(f"$ {' '.join(command)}")
    try:
        completed = subprocess.run(command, cwd=str(request.workspace_directory))
    except (OSError, subprocess.SubprocessError) as error:
        print(f"error: the capability check did not run: {error}", file=sys.stderr)
        return 1
    return completed.returncode


def baked_settings_file(request: BuildRequest) -> Path:
    """The file the build writes its resolved settings to."""
    return request.repository_root / "build" / "build_meta" / BAKED_SETTINGS_FILE


def generator_command(request: BuildRequest) -> List[str]:
    """The `generate_shipping_bundle.py` command a shipping build runs."""
    generator_script = (
        request.repository_root / "devops" / "tools" / "generate_shipping_bundle.py"
    )
    # The generator resolves the path against the repository root, so a
    # cwd-relative PROJECT_PATH cannot leak `..` into the generated bundle.
    generator_project_path = os.path.relpath(
        request.project_root, request.repository_root
    )
    command = [sys.executable, str(generator_script), generator_project_path]
    if request.aot:
        command += ["--csharp-aot", "--rid", dotnet_rid()]
    if request.managed:
        # The bundle names the directories the managed side is loaded from,
        # and the configuration is part of those paths.
        command += ["--csharp-configuration", request.csharp_configuration]
    for feature in sorted(request.requested_features):
        command += ["--feature", feature]
    if request.local_project_settings:
        command.append("--local_project_settings")
    command += [
        "--resolved-settings",
        os.path.relpath(baked_settings_file(request), request.repository_root),
    ]
    if request.build_target:
        # The target the build chose by name; the bundle carries it as constants
        # beside the logging section.
        command += ["--build-target", request.build_target]
    if request.embedded_device:
        # The plan the check resolved for that target, which only a build that
        # names an embedded device config has: the check ran above and has just written it. A
        # host build names no plan, so a plan an earlier embedded device build left
        # behind never reaches it. The bundle carries the plan and generates
        # code for the project shaders it keeps.
        command += [
            "--resolved-plan",
            os.path.relpath(resolved_plan_path(request), request.repository_root),
        ]
    return command


def generate_bundle(request: BuildRequest) -> int:
    """Regenerates the shipping bundle and records the binary name."""
    if not request.shipping:
        return 0
    # The target's capability check runs here, before anything is generated or
    # compiled: a requirement the target refuses must stop the build with the
    # report, and a degraded one must get through with a warning, so the plan
    # the bundle carries is one the build has already agreed with.
    refused = run_capability_check(request)
    if refused != 0:
        print(
            "error: the capability check stopped the build; see the report above",
            file=sys.stderr,
        )
        return refused
    # The resolution the shipped build starts with. It is written beside the
    # build's metadata and handed to the generator, which carries it into the
    # bundle: a shipped build has no settings file, so this is how a module's
    # runtime settings become the project's values on a device.
    if request.project_root is None:
        print("error: a shipping build needs a project", file=sys.stderr)
        return 1
    try:
        baked = settings_tool.baked_settings(
            request.repository_root,
            request.project_root,
            request.build_target or None,
            request.local_project_settings,
        )
    except ValueError as error:
        print(f"error: {error}", file=sys.stderr)
        return 1
    settings_file = baked_settings_file(request)
    settings_file.parent.mkdir(parents=True, exist_ok=True)
    settings_file.write_text(baked + "\n", encoding="utf-8")
    generated = subprocess.run(
        generator_command(request), cwd=str(request.repository_root)
    )
    if generated.returncode != 0:
        return generated.returncode
    emitted = emit_project_shaders(request)
    if emitted != 0:
        return emitted
    name_file = (
        request.repository_root / "build" / "build_meta" / "build_binary_name.txt"
    )
    if not name_file.is_file():
        print(
            "error: build/build_meta/build_binary_name.txt missing (the "
            "generator did not record a build binary name)",
            file=sys.stderr,
        )
        return 1
    request.build_binary_name = name_file.read_text(encoding="utf-8").strip()
    return 0


def emit_project_shaders(request: BuildRequest) -> int:
    """Generates the code a bundle draws the project's own shaders from.

    The generator leaves one request per shader the capability check kept; this
    runs the translator over each of them, writing the module the bundle's
    project-shader table names. A project whose check kept no shaders leaves an
    empty list and nothing to emit.
    """
    if not request.shipping:
        return 0
    bundle_directory = request.repository_root / SHIPPING_BUNDLE_DIRECTORY
    request_file = bundle_directory / SHADER_REQUEST_FILE_NAME
    if not request_file.is_file():
        return 0
    requests = json.loads(request_file.read_text(encoding="utf-8"))
    module_directory = bundle_directory / SHADER_MODULE_DIRECTORY
    for entry in requests:
        output = module_directory / f"{entry['module']}.rs"
        command = [
            "cargo",
            "run",
            "--quiet",
            "--manifest-path",
            str(request.repository_root / SHADER_CHECK_MANIFEST),
            "--package",
            SHADER_CHECK_PACKAGE,
            "--bin",
            SHADER_CHECK_BIN,
            "--",
            "emit",
            "--name",
            entry["asset_name"],
            "--vertex",
            entry["vertex"],
            "--fragment",
            entry["fragment"],
            "--out",
            str(output),
        ]
        print(f"$ {' '.join(command)}")
        try:
            completed = subprocess.run(
                command, cwd=str(request.workspace_directory)
            )
        except (OSError, subprocess.SubprocessError) as error:
            print(
                f"error: the shader emit did not run: {error}",
                file=sys.stderr,
            )
            return 1
        if completed.returncode != 0:
            print(
                f"error: {entry['asset_name']} could not be translated into code "
                "for this target",
                file=sys.stderr,
            )
            return completed.returncode
    return 0


def managed_command(request: BuildRequest) -> List[str]:
    """The `dotnet` command that builds a managed project."""
    engine_root_property = (
        f"-p:PillEngineRoot={(request.repository_root / 'modules').as_posix()}/"
    )
    manifest = request.managed_manifest
    configuration = request.csharp_configuration
    if request.aot:
        return [
            "dotnet",
            "publish",
            str(manifest),
            "-c",
            configuration,
            "-r",
            dotnet_rid(),
            "-p:EnablePillAot=true",
            engine_root_property,
            "--nologo",
        ]
    return [
        "dotnet",
        "build",
        str(manifest),
        "-c",
        configuration,
        engine_root_property,
        "--nologo",
    ]


def build_managed_side(request: BuildRequest) -> int:
    """Builds the project assembly, or publishes it with NativeAOT."""
    if not request.managed:
        return 0
    if shutil.which("dotnet") is None:
        print(
            "error: a C# shipping build needs the .NET SDK (dotnet) on PATH",
            file=sys.stderr,
        )
        return 1
    configuration = request.csharp_configuration
    if request.aot:
        print(
            "Publishing the managed project with NativeAOT "
            f"(dotnet publish -c {configuration} -r {dotnet_rid()} -p:PublishAot=true)."
        )
    else:
        print(
            f"Building the managed project assembly (dotnet build -c {configuration})."
        )
    completed = subprocess.run(
        managed_command(request), cwd=str(request.repository_root)
    )
    return completed.returncode


def collect_project_settings(request: BuildRequest) -> None:
    """Reads the project's settings file into the request for the report."""
    request.project_settings = (
        load_project_settings(
            request.project_root,
            include_local=request.local_project_settings,
        )
        if request.project_root
        else {}
    )


def refuse_host_release(request: BuildRequest) -> int:
    """Refuses a shipping build of the host that escaped the shipping default."""
    if host_will_build(request.arguments) and not request.shipping:
        print(
            "error: a shipping build of `pill_standalone` is always the shipping "
            "posture - the development host is a development tool and must not "
            "ship. Scope the build away from the host (e.g. `-p pill_engine` or "
            "`--exclude pill_standalone`).",
            file=sys.stderr,
        )
        return 1
    return 0


def read_partition_table(path: Path) -> List[dict]:
    """The entries of an ESP-IDF partition table binary."""
    data = path.read_bytes()
    entries = []
    for start in range(0, len(data) - PARTITION_ENTRY_BYTES + 1, PARTITION_ENTRY_BYTES):
        entry = data[start : start + PARTITION_ENTRY_BYTES]
        if entry[:2] != PARTITION_MAGIC:
            break
        entries.append(
            {
                "type": entry[2],
                "subtype": entry[3],
                "offset": int.from_bytes(entry[4:8], "little"),
                "size": int.from_bytes(entry[8:12], "little"),
                "label": entry[12:28].rstrip(b"\0").decode("ascii", "replace"),
            }
        )
    return entries


def factory_partition(partition_table: Path) -> Optional[int]:
    """The size of the factory app partition in a table, or None without one."""
    if not partition_table.is_file():
        return None
    for entry in read_partition_table(partition_table):
        if (
            entry["type"] == PARTITION_TYPE_APP
            and entry["subtype"] == PARTITION_SUBTYPE_FACTORY
        ):
            return entry["size"]
    return None


def report_embedded_device_size(
    request: BuildRequest, elf_path: Path, partition_table: Path
) -> int:
    """Prints the embedded device image's flash and RAM cost, and enforces the budget.

    The flash budget is a share of the factory partition the build declares, so
    a layout change moves it: a budget fixed by hand could sit above the very
    partition it was meant to protect. The share is the build target's
    `device.flash_use_limit_percent`. The RAM budget stays absolute - it is
    about the chip, not about a partition.

    `elf_path` and `partition_table` are the files cargo left in its target
    directory: the check runs before anything is copied, so an image over
    budget never reaches the output folder.

    Returns 1 when either budget is exceeded, 0 otherwise (including when the
    `size` tool is missing: a missing tool must not fail a build).
    """
    size_tool = find_embedded_device_size_tool(request.target)
    if size_tool is None:
        print(
            "embedded device size report skipped: no riscv32/xtensa `size` tool found",
            file=sys.stderr,
        )
        return 0
    sections = embedded_device_size_sections(elf_path, size_tool)
    if sections is None:
        print(
            f"embedded device size report skipped: `{size_tool}` could not read "
            f"{elf_path.name}",
            file=sys.stderr,
        )
        return 0
    budget = dict(EMBEDDED_DEVICE_SIZE_BUDGET)
    notes = {"flash_bytes": "", "ram_bytes": ""}
    room = factory_partition(partition_table)
    if room is None:
        print(
            "embedded device flash budget: no partition table in the bundle, falling "
            f"back to {human_readable_size(budget['flash_bytes'])}",
            file=sys.stderr,
        )
    else:
        budget["flash_bytes"] = room * request.flash_use_limit_percent // 100
        notes["flash_bytes"] = (
            f" = {request.flash_use_limit_percent}% of the "
            f"{human_readable_size(room)} factory partition"
        )
    print()
    print(f"embedded device size: {request.build_binary_name}.elf")
    for key, label in (("flash_bytes", "flash image"), ("ram_bytes", "internal RAM")):
        print(
            f"  {label:<13} {human_readable_size(sections[key]):>10}  "
            f"budget {human_readable_size(budget[key])}{notes[key]}"
        )
    over = [key for key in budget if sections[key] > budget[key]]
    if over:
        print(
            "error: the embedded device image exceeds its size budget in: "
            + ", ".join(f"{key}{notes[key]}" for key in over)
            + "; nothing was copied to the output folder",
            file=sys.stderr,
        )
        return 1
    return 0


def find_embedded_device_size_tool(target: Optional[str]) -> Optional[str]:
    """The `size` tool for an embedded device target, from PATH or the Espressif tools."""
    prefix = "xtensa" if (target or "").startswith("xtensa") else "riscv32"
    tool_name = f"{prefix}-esp-elf-size"
    found = shutil.which(tool_name)
    if found:
        return found
    tools_root = (
        Path(os.environ.get("IDF_TOOLS_PATH") or (Path.home() / ".espressif"))
        / "tools"
        / f"{prefix}-esp-elf"
    )
    candidates = sorted(tools_root.glob(f"*/*/bin/{tool_name}.exe"), reverse=True)
    return str(candidates[0]) if candidates else None


def embedded_device_size_sections(elf_path: Path, size_tool: str) -> Optional[dict]:
    """Sums the loaded flash image and internal RAM from `size -A`."""
    completed = subprocess.run(
        [size_tool, "-A", str(elf_path)], capture_output=True, text=True
    )
    if completed.returncode != 0:
        return None
    flash_bytes = 0
    ram_bytes = 0
    for line in completed.stdout.splitlines():
        parts = line.split()
        if len(parts) < 2 or not parts[0].startswith("."):
            continue
        name = parts[0]
        try:
            size = int(parts[1], 0)
        except ValueError:
            continue
        if "dummy" in name:
            continue
        if name.startswith(".flash."):
            flash_bytes += size
        elif name.startswith((".iram0.", ".dram0.")):
            ram_bytes += size
    return {"flash_bytes": flash_bytes, "ram_bytes": ram_bytes}


def cargo_command(request: BuildRequest) -> List[str]:
    """The `cargo build` a request runs, before the build's own extra flags."""
    command = ["cargo"]
    if is_embedded_device_target(request.target):
        command.append("+esp")
    return command + [
        "build",
        "--offline",
        *request.profile_arguments,
        *request.arguments,
    ]


def shipping_rustflags(request: BuildRequest) -> str:
    """The `RUSTFLAGS` a build through this module compiles with.

    Empty, which drops the workspace's `-C prefer-dynamic`, so the standard
    library is linked into the binary. A desktop shipping build on Windows
    with the MSVC toolchain also links the C runtime into it
    (`+crt-static`): otherwise the executable imports `VCRUNTIME140.dll`,
    which a machine without the Visual C++ Redistributable does not have, and
    the shipped program does not start there.
    """
    host_triple = host_target_triple() or ""
    if (
        request.shipping
        and not is_embedded_device_target(request.target)
        and host_triple.endswith(WINDOWS_MSVC_TRIPLE_SUFFIX)
    ):
        return STATIC_C_RUNTIME_RUSTFLAGS
    return ""


def run_cargo(request: BuildRequest) -> subprocess.CompletedProcess:
    """Runs the release profile build with the workspace's `RUSTFLAGS` replaced."""
    embedded_device_target = is_embedded_device_target(request.target)
    # An embedded device build runs in the frontend's own workspace, which excludes it
    # from `modules/`: `-p` cannot name an excluded package from the host root.
    build_directory = cargo_build_directory(request)
    rustflags = shipping_rustflags(request)
    print(f"Building the release profile with RUSTFLAGS=\"{rustflags}\".")
    print(f"  workspace: {build_directory}")
    if request.target_directory is not None:
        print(f"  target: {request.target_directory}")
    # A set RUSTFLAGS, even an empty one, replaces `build.rustflags` outright
    # rather than merging with it, which is what removing `-C prefer-dynamic`
    # requires.
    environment = dict(os.environ, RUSTFLAGS=rustflags)
    if request.target_directory is not None:
        environment["CARGO_TARGET_DIR"] = str(request.target_directory)
    if embedded_device_target:
        # No installed toolchain ships an embedded device std, so it is built from
        # source: `+esp` is the espup toolchain, which carries the target.
        print(f"  embedded device target: {request.target} (std built from source)")
        environment.update(
            embedded_device_cargo_environment(
                request.repository_root,
                request.target,
                request.target_directory,
                request.profile_name,
            )
        )
    return subprocess.run(
        cargo_build_command(request), cwd=str(build_directory), env=environment
    )


def cargo_build_directory(request: BuildRequest) -> Path:
    """The folder the cargo build runs in."""
    if is_embedded_device_target(request.target):
        return embedded_device_crate_directory(request.repository_root)
    return request.workspace_directory


def cargo_build_command(request: BuildRequest) -> List[str]:
    """The cargo command a build runs, with the embedded device std flag added."""
    command = cargo_command(request)
    if is_embedded_device_target(request.target):
        command.append("-Zbuild-std=std,panic_abort")
    return command


def cargo_print_environment(request: BuildRequest) -> Dict[str, str]:
    """The variables the cargo step adds, without preparing anything on disk.

    `--print-command` must not write the ESP-IDF overlay or discard another
    embedded device's build outputs the way a real build does, so this repeats only the
    variables and leaves the files for the build itself. An embedded device's chip and the
    config's sdkconfig path are read from the same places the build reads them.
    """
    environment: Dict[str, str] = {"RUSTFLAGS": shipping_rustflags(request)}
    if request.target_directory is not None:
        environment["CARGO_TARGET_DIR"] = str(request.target_directory)
    if is_embedded_device_target(request.target):
        embedded_device = embedded_device_config()
        if embedded_device:
            environment[EMBEDDED_DEVICE_CONFIG_ENV] = embedded_device
        identity = embedded_device_identity(request.repository_root, embedded_device)
        mcu = identity.get("chip") if identity.get("triple") == request.target else None
        if mcu:
            environment["MCU"] = mcu
        triple_key = request.target.upper().replace("-", "_")
        environment[f"CARGO_TARGET_{triple_key}_LINKER"] = "ldproxy"
        overlay = os.environ.get("ESP_IDF_SDKCONFIG_DEFAULTS")
        if overlay is None and request.target_directory is not None:
            overlay = str(request.target_directory / "pill-sdkconfig.defaults")
        if overlay:
            environment["ESP_IDF_SDKCONFIG_DEFAULTS"] = overlay
    return environment


def build_command_steps(request: BuildRequest) -> List[CommandStep]:
    """Every command a build runs, in order, for `--print-command`."""
    steps: List[CommandStep] = []
    if request.shipping:
        if request.embedded_device:
            steps.append(
                CommandStep(
                    "Check that the target can draw what the project uses.",
                    request.workspace_directory,
                    capability_check_command(request),
                )
            )
        steps.append(
            CommandStep(
                "Bake the project's settings.",
                request.workspace_directory,
                settings_bake_command(request),
            )
        )
        steps.append(
            CommandStep(
                "Generate the shipping bundle.",
                request.repository_root,
                generator_command(request),
            )
        )
    if request.managed:
        steps.append(
            CommandStep(
                "Build the project's C# code.",
                request.repository_root,
                managed_command(request),
            )
        )
    steps.append(
        CommandStep(
            "Build the shipping program.",
            cargo_build_directory(request),
            cargo_build_command(request),
            cargo_print_environment(request),
        )
    )
    return steps


def copy_and_prune_artifacts(
    request: BuildRequest, completed: subprocess.CompletedProcess
) -> List[str]:
    """Copies the artifacts into the dated directory and prunes side products."""
    if completed.returncode != 0 or request.target_directory is None:
        return []
    copied_artifacts = copy_shipping_artifacts(
        request.target_directory,
        request.artifacts_directory,
        request.build_binary_name,
        request.profile_name,
        request.target,
        partition_csv=(
            embedded_device_partition_csv(request.repository_root)
            if is_embedded_device_target(request.target)
            else None
        ),
    )
    if request.managed:
        copied_artifacts += copy_managed_artifacts(
            request.project_root,
            request.workspace_directory,
            request.artifacts_directory,
            request.managed_manifest.stem,
            aot=request.aot,
            rid=dotnet_rid(),
            configuration=request.csharp_configuration,
        )
    if REMOVE_MISC_ARTIFACTS:
        copied_artifacts = remove_misc_artifacts(
            request.artifacts_directory, copied_artifacts
        )
    return copied_artifacts


# Returns the value of a `--target` cargo argument, or None for the host.
def extract_target(arguments: List[str]) -> Optional[str]:
    for index, argument in enumerate(arguments):
        if argument == "--target" and index + 1 < len(arguments):
            return arguments[index + 1]
        if argument.startswith("--target="):
            return argument[len("--target=") :]
    return None


def names_a_build_target(value: str) -> bool:
    """Whether a `--target` value names a project build rather than a triple.

    A build is `<frontend>` or `<frontend>.<name>`; a triple carries dashes and
    never starts with a frontend name, so the two spellings cannot be confused.
    """
    return value.split(".", 1)[0] in BUILD_FRONTENDS


def resolved_build_target(
    repository_root: Path, project_root: Path, name: str
) -> Dict[str, object]:
    """The build `name` describes, as the settings resolver reports it.

    The resolver is the one reader of a project's settings, so the build takes
    the target's embedded device config and triple from it instead of a map of its own.
    """
    try:
        report = settings_tool.resolve_build(repository_root, project_root, name)
    except ValueError as error:
        raise BuildRequestError(str(error)) from error
    return {
        "name": name,
        "embedded_device": report.get("embedded_device"),
        "triple": report.get("triple"),
        "chip": report.get("chip"),
        "flash_use_limit_percent": report.get("flash_use_limit_percent"),
    }


def discard_hand_set_embedded_device_config() -> None:
    """Drops a `PILL_EMBEDDED_DEVICE_CONFIG` a person set by hand, and says so.

    The embedded device config comes from the build target's `device.embedded_device` alone. The
    variable is how the build hands that embedded device config to the project's own build
    script, and a value left in a shell would build one embedded device's image with
    another embedded device's settings and pins.
    """
    named = os.environ.get(EMBEDDED_DEVICE_CONFIG_ENV, "").strip()
    if named and named != _embedded_device_config_written_by_build:
        print(
            f"  embedded_device: ignoring {EMBEDDED_DEVICE_CONFIG_ENV}={named}; a build target's "
            "`device.embedded_device` names the embedded device config"
        )
        os.environ.pop(EMBEDDED_DEVICE_CONFIG_ENV, None)


def report_replaced_mcu(mcu: str) -> None:
    """Says so when the embedded device's chip replaces a different `MCU` in the
    environment, which ESP-IDF's tools would otherwise build for.
    """
    named = os.environ.get("MCU", "").strip()
    if named and named != mcu:
        print(f"  chip: ignoring MCU={named}; the embedded device builds for {mcu}")


def select_embedded_device_config(selected: Dict[str, object]) -> None:
    """Points the build at the embedded device config a target names.

    A target's embedded device config is the folder under
    `modules/frontends/pill_embedded/res/embedded_device_configs/` whose `sdk_config` and
    layout the image is built with, and whose name reaches the project's own
    build script as `PILL_EMBEDDED_DEVICE_CONFIG` - that is how the project knows which
    pins its panel is wired to.
    """
    global _embedded_device_config_written_by_build
    embedded_device = selected.get("embedded_device")
    if not isinstance(embedded_device, str) or not embedded_device.strip():
        return
    _embedded_device_config_written_by_build = embedded_device.strip()
    os.environ[EMBEDDED_DEVICE_CONFIG_ENV] = _embedded_device_config_written_by_build


def replace_target_argument(arguments: List[str], target: Optional[str]) -> List[str]:
    """Returns `arguments` with `--target` naming `target`, or with the flag gone
    when the target builds for the host.
    """
    result: List[str] = []
    index = 0
    while index < len(arguments):
        argument = arguments[index]
        if argument == "--target":
            index += 2
            continue
        if argument.startswith("--target="):
            index += 1
            continue
        result.append(argument)
        index += 1
    if target:
        result += ["--target", target]
    return result


def write_license_notices(
    request: BuildRequest, completed: subprocess.CompletedProcess
) -> Optional[List[str]]:
    """Writes the third-party license notices beside a shipping binary.

    Returns the written files relative to the artifacts directory (empty when
    cargo-about is missing, which only warns), or None when the generation
    failed and the build must fail with it.
    """
    if completed.returncode != 0 or not request.shipping:
        return []
    # The manifest of the package that became the binary: the embedded device
    # frontend's own workspace for an embedded device build, the host's otherwise.
    if is_embedded_device_target(request.target):
        manifest = embedded_device_crate_directory(request.repository_root) / "Cargo.toml"
    else:
        manifest = (
            request.workspace_directory / "frontends" / "pill_standalone" / "Cargo.toml"
        )
    command = [
        sys.executable,
        str(request.repository_root / LICENSE_GENERATOR),
        "--manifest-path",
        str(manifest),
        "--output-directory",
        str(request.artifacts_directory),
        "--features",
        " ".join(sorted(request.requested_features)),
        "--title",
        f"{request.build_binary_name or 'Pill Engine'} - third-party licenses",
    ]
    if "--no-default-features" in request.arguments:
        command.append("--no-default-features")
    target = extract_target(request.arguments)
    if target:
        command += ["--target", target]
    if request.aot:
        command.append("--dotnet-runtime")
    print("Writing the third-party license notices.")
    generated = subprocess.run(command, cwd=str(request.repository_root))
    if generated.returncode == LICENSE_GENERATOR_TOOL_MISSING:
        return []
    if generated.returncode != 0:
        return None
    licenses_directory = request.artifacts_directory / "licenses"
    return sorted(
        str(path.relative_to(request.artifacts_directory))
        for path in licenses_directory.iterdir()
    )


def print_build_report(request: BuildRequest, copied_artifacts: List[str]) -> None:
    """Prints the build analysis tree for a successful build."""
    branches = []
    project_settings = request.project_settings
    if request.project_root is not None:
        for key in ("author", "version"):
            value = project_settings.get(key)
            if value:
                branches.append((f"{key}: {value}", None))
    branches.append((f"platform: {target_platform(request.target)}", None))
    branches.append((f"profile: {request.profile_name}", None))
    if request.managed:
        branches.append((f"C# profile: {request.csharp_profile}", None))
    features = sorted(request.requested_features)
    branches.append(
        (f"features: {', '.join(features) if features else '(none)'}", None)
    )
    toolchain = toolchain_versions()
    if toolchain:
        branches.append((f"toolchain: {toolchain}", None))
    repository_git = git_info(request.repository_root)
    if repository_git:
        branches.append((f"git: {repository_git}", None))
    branches.append(
        (
            "duration: "
            f"{format_duration(time.monotonic() - request.start_time)}",
            None,
        )
    )
    if request.project_root is not None:
        description = project_settings.get("description")
        if description:
            branches.append(("description:", [str(description)]))
        modules = project_settings.get("modules") or {}
        enabled = [
            str(name)
            for name, entry in (modules.items() if isinstance(modules, dict) else [])
            if isinstance(entry, dict) and entry.get("enabled") is True
        ]
        if enabled:
            branches.append(("modules:", enabled))
    if copied_artifacts:
        artifact_entries = []
        for name in copied_artifacts:
            artifact_path = request.artifacts_directory / name
            size = artifact_path.stat().st_size if artifact_path.is_file() else 0
            artifact_entries.append((name, artifact_path, size))
        total_size = sum(size for _, _, size in artifact_entries)
        name_width = max(len(name) for name, _, _ in artifact_entries)
        artifact_lines = [f"path: {request.artifacts_directory}"]
        for name, artifact_path, size in artifact_entries:
            checksum = sha256_checksum(artifact_path)
            artifact_lines.append(
                f"{name:<{name_width}}  {human_readable_size(size)}  "
                f"(sha256 {checksum})"
            )
        artifact_lines.append(
            f"{'':<{name_width}}  total: {human_readable_size(total_size)}"
        )
        branches.append(("artifacts:", artifact_lines))

    root_label = (
        project_settings.get("name") if request.project_root is not None else "Build"
    )
    print("✓ Build finished successfully")
    print()
    for line in render_tree_lines(str(root_label), branches):
        print(line)


def analyze_size(
    request: BuildRequest,
    completed: subprocess.CompletedProcess,
    copied_artifacts: List[str],
) -> None:
    """Optionally deep-dives into what makes up the executable."""
    if not request.analyze_size or completed.returncode != 0:
        return
    if is_embedded_device_target(request.target):
        print(
            f"{ANALYZE_SIZE_FLAG} skipped: the analysis reads PE sections, and the "
            "embedded device ELF gets its own section report with the size baseline.",
            file=sys.stderr,
        )
        return
    if copied_artifacts:
        executable_names = [
            name for name in copied_artifacts if name.lower().endswith(".exe")
        ]
        if executable_names:
            analyze_artifact_size(
                request.artifacts_directory / executable_names[0],
                request.workspace_directory,
                request.target_directory,
                sorted(request.requested_features),
                shipping_rustflags(request),
            )
        else:
            print(
                f"{ANALYZE_SIZE_FLAG}: no executable was copied in this build; "
                "nothing to analyze.",
                file=sys.stderr,
            )
    else:
        print(
            f"{ANALYZE_SIZE_FLAG} skipped: this build produced no shipping "
            "artifacts (only shipping host builds are analyzed).",
            file=sys.stderr,
        )


def main(argv=None, print_command: bool = False) -> int:
    """Runs the cargo build in the release profile with the workspace's
    `RUSTFLAGS` replaced (see `shipping_rustflags`).

    With `print_command`, it prints the `cargo build` it would run and stops
    before generating or compiling anything.
    """
    arguments = list(sys.argv[1:] if argv is None else argv)
    try:
        request = resolve_build_request(arguments)
        if is_embedded_device_target(request.target):
            require_esp_idf_environment(request.target)
    except BuildRequestError as error:
        print(f"error: {error}", file=sys.stderr)
        return 1

    if print_command:
        print_steps(build_command_steps(request), request.repository_root)
        return 0

    generated = generate_bundle(request)
    if generated != 0:
        return generated

    managed_status = build_managed_side(request)
    if managed_status != 0:
        return managed_status

    collect_project_settings(request)
    refused = refuse_host_release(request)
    if refused != 0:
        return refused

    completed = run_cargo(request)

    # An embedded device image is measured where cargo left it, before the copy: an
    # image over its budget must not land in the output folder, where it
    # looks like a finished build and could be flashed.
    if completed.returncode == 0 and is_embedded_device_target(request.target):
        release_directory = (
            request.target_directory / request.target / request.profile_name
        )
        image = release_directory / EMBEDDED_DEVICE_BINARY_NAME
        if image.is_file():
            over_budget = report_embedded_device_size(
                request, image, release_directory / "partition-table.bin"
            )
            if over_budget != 0:
                return over_budget

    copied_artifacts = copy_and_prune_artifacts(request, completed)

    license_notices = write_license_notices(request, completed)
    if license_notices is None:
        print(
            "error: the third-party license notices could not be written "
            "(see above); the build is not shippable without them.",
            file=sys.stderr,
        )
        return 1
    copied_artifacts += license_notices

    if completed.returncode == 0:
        print_build_report(request, copied_artifacts)

    analyze_size(request, completed, copied_artifacts)
    return completed.returncode


if __name__ == "__main__":
    sys.exit(main())
