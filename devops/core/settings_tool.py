"""
The settings resolver the shipping tools call: one project's values, resolved in Rust.

REQUIREMENTS: Python 3.8+ (standard library only), and the Rust toolchain on
              PATH - the resolver is a cargo binary, built on first use.

DESCRIPTION
    `pill_settings`, the tool in `modules/hosting/pill_settings`, is the one
    resolver of a project's settings: the model, the layers and the refusals
    live in `pill_engine`'s settings crate, so no Python script resolves a
    setting value itself. This module is how a script reaches that tool.

    Reading the raw `project_settings.yaml` document - the keys the resolver
    does not report, such as a renderer's build options - belongs to
    `core.project_settings`, the one reader of the file.

    Two commands answer what a build needs:

      * `resolve` - every value with the source it came from, plus the embedded device config,
        triple, chip and renderer the build is for;
      * `software_renderer_config` - the software renderer config that build draws with, as JSON in the
        config's own shape, which the bundle writes out and the capability
        check reads.

    Both take the project folder and, for a build, the target spelled
    `<frontend>[.<name>]` - `embedded_device.esp32_c6`, or `standalone` for the frontend's
    shared settings.

USAGE
  from core.settings_tool import software_renderer_config, resolve_build

  resolved = resolve_build(root, project_root, "embedded_device.esp32_c6")
  resolved["chip"]        # "esp32c6", from the embedded device config's `embedded_device.yaml`

--- SCRIPT ---
"""

import json
import subprocess
import sys
from pathlib import Path
from typing import Optional

from .paths import REPOSITORY_ROOT

# Where the resolver's manifest sits, below the repository root.
SETTINGS_TOOL_MANIFEST = Path("hosting") / "pill_settings" / "Cargo.toml"


def settings_tool_command(arguments: list) -> list:
    """The command that runs one `pill_settings` command.

    The tool is a cargo binary like the shader check, so a build runs the one
    that is compiled from this checkout rather than anything on PATH.
    """
    return [
        "cargo",
        "run",
        "--offline",
        "--quiet",
        "--manifest-path",
        str(SETTINGS_TOOL_MANIFEST),
        "--bin",
        "pill_settings",
        "--",
        *arguments,
    ]


def run_settings_tool(arguments: list, root: Path = REPOSITORY_ROOT) -> str:
    """Runs one `pill_settings` command and returns what it printed.

    Raises ValueError with the tool's own message when it refuses, so a caller
    reports one refusal rather than a stack trace.
    """
    completed = subprocess.run(
        settings_tool_command(arguments),
        cwd=str(root / "modules"),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    if completed.returncode != 0:
        message = completed.stderr.strip() or completed.stdout.strip()
        raise ValueError(message or "the settings tool failed")
    return completed.stdout


def build_target_arguments(build_target: Optional[str], read_local: bool) -> list:
    """The arguments that name one build: its target, and the local override."""
    arguments: list = []
    if build_target:
        arguments += ["--build-target", build_target]
    if read_local:
        arguments.append("--local")
    return arguments


def resolve_build(
    root: Path,
    project_root: Path,
    build_target: Optional[str] = None,
    read_local: bool = False,
) -> dict:
    """One project's settings, resolved, as the tool's JSON report.

    The keys are `embedded_device`, `triple`, `chip`, `renderer`,
    `flash_use_limit_percent` (the share of the app partition an embedded device image
    may fill, 90 unless the target sets it), `settings` (each value with its
    `source`) and `diagnostics`. A target that names no embedded device config - a host build -
    reports `null` for `embedded_device`, `triple` and `chip`.
    """
    arguments = [
        "resolve",
        "--project",
        str(project_root),
        "--json",
        *build_target_arguments(build_target, read_local),
    ]
    return json.loads(run_settings_tool(arguments, root))


def software_renderer_config(
    root: Path,
    project_root: Path,
    build_target: str,
    read_local: bool = False,
) -> str:
    """The software renderer config one embedded device build draws with, as JSON text.

    Raises ValueError when the build names no embedded device config: a host build has no
    config, and a caller that asked for one has chosen the wrong build.
    """
    arguments = [
        "software_renderer_config",
        "--project",
        str(project_root),
        *build_target_arguments(build_target, read_local),
    ]
    return run_settings_tool(arguments, root).strip()


def resolved_value(resolved: dict, path: str):
    """One resolved value out of `resolve_build`'s report, or None."""
    entry = resolved.get("settings", {}).get(path)
    return entry.get("value") if isinstance(entry, dict) else None


def baked_settings(
    root: Path,
    project_root: Path,
    build_target: Optional[str] = None,
    read_local: bool = False,
) -> str:
    """One build's whole resolution, as the JSON a shipping bundle carries.

    This is the resolution a shipped build starts with: the values the build
    agreed to, each with the layer that set it, so the game needs no settings
    file and no second resolver.

    Raises ValueError when the resolution reported anything a shipped build
    cannot carry - an unknown key, or a value its declaration refused - because
    a shipped artifact must not silently ignore what its project wrote.
    """
    arguments = [
        "baked",
        "--project",
        str(project_root),
        *build_target_arguments(build_target, read_local),
    ]
    return run_settings_tool(arguments, root).strip()


def run_settings_list(root: Path = REPOSITORY_ROOT) -> int:
    """Prints every setting a project's file accepts, with its default.

    The list is the documented YAML document: the project metadata, the entries
    the host declares, every module under `modules:` and the per-build
    overrides a build is written under.
    """
    try:
        sys.stdout.write(run_settings_tool(["list"], root))
    except ValueError as error:
        print(f"error: {error}", file=sys.stderr)
        return 2
    return 0


def main(argv: list) -> int:
    """Passes a command straight through, for a shell that needs one line."""
    try:
        sys.stdout.write(run_settings_tool(argv))
    except ValueError as error:
        print(f"error: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
