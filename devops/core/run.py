#!/usr/bin/env python3

# REQUIREMENTS: Python 3.11+ and PyYAML, and the Rust toolchain on PATH.

# DESCRIPTION: The `run` half of `devops/tools/pill.py`: one development run of
#   a project, started from the settings the project wrote.
#
#   A run reads only what decides the command - the modules the project enables
#   and which of them is a renderer - and never rewrites a file. The host owns
#   the generated module wrappers, so the `cargo run` this starts writes them
#   itself before the first build.
#
#   The environment variable the host reads is `PROJECT_PATH`, so the command a
#   `--print-command` run prints sets it: copy the line and it runs the same
#   thing this module would. `--csharp-profile debug|release` adds
#   `PILL__HOST__CSHARP_PROFILE`, which overrides the project's
#   `host.csharp_profile` for this run; without it the host builds C# in the
#   profile the settings name, `debug` by default.
#
#   A run is always a development run on this machine. Building a shipping
#   artifact - a standalone executable, a web module or an ESP-IDF image - is
#   `pill.py build`, and a browser run is `pill.py run --web`, which builds the
#   page into the project's `build/web`.

# --- SCRIPT ---

# Standard library
import os
import subprocess
import sys
from pathlib import Path
from typing import List

from .command_steps import CommandStep, print_steps

# Locations, relative to the repository root.
WORKSPACE_DIRECTORY = Path("modules")
GENERATOR_SCRIPT = Path("devops") / "tools" / "generate_shipping_bundle.py"
# The frontend crates a run starts.
PROJECT_PACKAGE = "pill_standalone"
EDITOR_PACKAGE = "pill_editor"
# The cargo feature a window needs: the loop, the input and the renderer
# attach live behind it.
RENDERING_FEATURE = "rendering"
# The variable that overrides the project's `host.csharp_profile` for one run.
CSHARP_PROFILE_VARIABLE = "PILL__HOST__CSHARP_PROFILE"


def repository_root() -> Path:
    """The repository root, located from this module."""
    return Path(__file__).resolve().parent.parent.parent


def load_generator(root: Path):
    """Imports the bundle generator, whose settings readers this script shares.

    One reader serves the shipping build and this launcher, so a project that
    runs under one runs under the other.
    """
    sys.path.insert(0, str(root / GENERATOR_SCRIPT.parent))
    try:
        import generate_shipping_bundle  # noqa: E402 - the path is set above
    finally:
        sys.path.pop(0)
    return generate_shipping_bundle


def parse_arguments(argv):
    """Splits a `run` line into the project path and the flags.

    The CLI in `pill.py` has already refused what this module does not run -
    a shipping build, an embedded device build, a browser page - so what is left is one
    project path and the switches that decide the command.
    """
    flags = {
        "editor": False,
        "headless": False,
        "local_project_settings": False,
        "print_command": False,
        "csharp_profile": None,
    }
    positional = []
    index = 0
    while index < len(argv):
        argument = argv[index]
        if argument == "--editor":
            flags["editor"] = True
        elif argument == "--headless":
            flags["headless"] = True
        elif argument == "--local_project_settings":
            flags["local_project_settings"] = True
        elif argument == "--print-command":
            flags["print_command"] = True
        elif argument == "--csharp-profile":
            # The CLI has already checked the value; the host checks it again
            # when it reads the variable, so a direct caller cannot skip that.
            index += 1
            if index >= len(argv):
                raise ValueError("--csharp-profile needs a value")
            flags["csharp_profile"] = argv[index]
        elif argument.startswith("-"):
            raise ValueError(f"unknown option {argument}")
        else:
            positional.append(argument)
        index += 1
    if len(positional) != 1:
        raise ValueError(
            "one project path is required: the directory holding "
            "project_settings.yaml"
        )
    return positional[0], flags


def resolve_project(root: Path, project_path: str) -> Path:
    """The project directory, resolved against the working directory or the root."""
    candidate = (Path.cwd() / project_path).resolve()
    if candidate.is_dir():
        return candidate
    from_root = (root / project_path).resolve()
    if from_root.is_dir():
        return from_root
    raise ValueError(f"no project directory at {project_path}")


def describe_command(command, environment) -> str:
    """One copyable line: the environment it needs, then the command."""
    prefix = " ".join(f"{name}={value}" for name, value in environment.items())
    return f"{prefix} {' '.join(str(part) for part in command)}"


def build_host_command(generator, project_root: Path, flags) -> list:
    """The `cargo run` the project's settings ask for.

    A window needs the `rendering` feature and nothing else decides it: a
    project that enables a renderer gets one unless `--headless` says no, and a
    project that enables none is headless by construction. The module features
    are the host's business - its generated wrappers carry them - so they never
    appear here.

    The editor needs no such feature: it links `pill_player` with `rendering`
    unconditionally, because it is always a window, and it has no feature of
    that name to pass.
    """
    if flags["editor"]:
        return ["cargo", "run", "-p", EDITOR_PACKAGE]
    draws = False
    if not flags["headless"]:
        draws = generator.load_renderer(project_root) is not None
    command = ["cargo", "run", "-p", PROJECT_PACKAGE]
    if draws:
        command += ["--features", RENDERING_FEATURE]
    return command


def main(argv=None) -> int:
    """Runs the project the command line names; returns the process exit code."""
    arguments = list(sys.argv[1:] if argv is None else argv)
    root = repository_root()
    try:
        project_path, flags = parse_arguments(arguments)
        generator = load_generator(root)
        project_root = resolve_project(root, project_path)
        generator.INCLUDE_LOCAL_SETTINGS = flags["local_project_settings"]
        command = build_host_command(generator, project_root, flags)
    except (ValueError, FileNotFoundError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 2

    environment = {"PROJECT_PATH": str(project_root)}
    # A profile named on the line overrides the project's setting for this run
    # only, so the printed line carries it too.
    if flags["csharp_profile"] is not None:
        environment[CSHARP_PROFILE_VARIABLE] = flags["csharp_profile"]
    if flags["print_command"]:
        print_steps(
            [
                CommandStep(
                    "Start the development host.",
                    root / WORKSPACE_DIRECTORY,
                    command,
                    environment,
                )
            ],
            root,
        )
        return 0
    print("$ " + describe_command(command, environment), flush=True)
    launch_environment = dict(os.environ)
    launch_environment.update(environment)
    return subprocess.call(
        [str(part) for part in command],
        cwd=str(root / WORKSPACE_DIRECTORY),
        env=launch_environment,
    )


if __name__ == "__main__":
    sys.exit(main())
