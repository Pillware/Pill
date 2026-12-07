"""
The one command line: `pill.py run | build | settings`.

REQUIREMENTS: Python 3.11+, PyYAML, and the Rust toolchain on PATH.

DESCRIPTION
    One command for a project's three questions - run it, ship it, show its
    settings - with the work in the modules beside this one:

      * `run`       starts a development host on this machine (`core.run`), or
                    builds the page into the project's `build/web`
                    (`core.web`) with `--web`;
      * `build`     produces the artifact the build target asks for: a
                    standalone executable or an ESP-IDF image (`core.build`),
                    or a web module with its page and asset pack
                    (`core.web`, into the build's dated folder);
      * `settings`  lists every declared setting, or prints one project's
                    resolved values and where each came from, through the
                    settings resolver.

    This module only decides which of those runs: it parses the command line,
    refuses the combinations that make no sense, and hands over. A caller that
    wants one of them imports the module directly.

    Refused, each with a message saying what to write instead:

      * `build --editor` - the editor is not a shipped artifact;
      * `run --editor` with an embedded target - the editor runs on this
        machine;
      * a target named `general` - `general:` is the frontend's shared
        settings, spelled as the frontend alone;
      * a cargo `--target <triple>` - a build is named with
        `--build-target <frontend>[.<name>]`, and its triple comes from the
        board;
      * a C# project for `web` or `embedded` - neither has a CLR;
      * `--csharp-profile` for a Rust project - there is no C# to build;
      * `run --rust-profile` - a development run starts the host in the
        profile `cargo run` was given, so pick it with `cargo run --profile`;
      * `--profile` - the Rust and the C# profile are separate flags.

    The C# profile is `debug` for `run`, which a debugger can step through,
    and `release` for `build`, which ships optimized code. `run
    --csharp-profile` reaches the host as `PILL__HOST__CSHARP_PROFILE`, the
    variable that overrides `host.csharp_profile` for one run.

USAGE
  python devops/tools/pill.py run      <project> [--build-target T] [--editor]
                                                 [--web] [--headless]
                                                 [--csharp-profile debug|release]
  python devops/tools/pill.py build    <project> [--build-target T]
                                                 [--rust-profile <name>]
                                                 [--csharp-profile debug|release]
                                                 [--csharp-aot] [--analyze-size]
                                                 [--no-wasm-opt]
  python devops/tools/pill.py settings [<project>] [--build-target T]
  shared: --local_project_settings, --print-command

    `build` also forwards cargo's own `--features <list>`, `--timings`,
    `--release` and `-p <package>`, which the benchmarks use.

--- SCRIPT ---
"""

import sys
from pathlib import Path
from typing import List, Optional

from . import build, run, settings_tool, targets, web
from .paths import REPOSITORY_ROOT

# The commands the line accepts.
COMMANDS = ("run", "build", "settings")

# The flags `run` takes after its project path.
RUN_FLAGS = (
    "--build-target",
    "--editor",
    "--web",
    "--headless",
    "--local_project_settings",
    "--print-command",
)

# The flags `build` takes after its project path, and the ones `core.build`
# forward to cargo unchanged.
BUILD_FLAGS = RUN_FLAGS + (
    "--rust-profile",
    "--csharp-aot",
    "--analyze-size",
    "--no-wasm-opt",
    "--target",
    "--features",
    "--timings",
    "-p",
    "--release",
)

# The frontends whose frontend crate is a Rust project only.
RUST_ONLY_FRONTENDS = ("web", "embedded")

# The C# build profiles `--csharp-profile` accepts: the same names the host's
# `host.csharp_profile` setting accepts.
CSHARP_PROFILES = ("debug", "release")


class UsageError(ValueError):
    """A command line the CLI refuses, with the reason to print."""


def parse(arguments: List[str]) -> dict:
    """Reads one `pill.py` line into the command, its project and its flags.

    The command decides what a project path means: `run` and `build` need one,
    `settings` takes one or none - without a project it lists every declared
    setting.
    """
    if not arguments:
        raise UsageError("a command is required: " + ", ".join(COMMANDS))
    command, rest = arguments[0], arguments[1:]
    if command not in COMMANDS:
        raise UsageError(f"`{command}` is not a command; use " + ", ".join(COMMANDS))
    positional: List[str] = []
    flags: dict = {
        "build_target": None,
        "editor": False,
        "web": False,
        "headless": False,
        "local_project_settings": False,
        "print_command": False,
        "no_wasm_opt": False,
        "csharp_aot": False,
        "csharp_profile": None,
        "analyze_size": False,
        "passthrough": [],
    }
    allowed = BUILD_FLAGS if command != "run" else RUN_FLAGS
    index = 0
    while index < len(rest):
        argument = rest[index]
        if argument == "--build-target" or argument.startswith("--build-target="):
            value, index = value_after(rest, index, "--build-target")
            flags["build_target"] = value
        elif argument == "--profile" or argument.startswith("--profile="):
            # One `--profile` cannot say which language it means, so each
            # language has its own flag.
            raise UsageError(
                "use --rust-profile <name> for the Rust profile and "
                "--csharp-profile debug|release for the C# one"
            )
        elif argument == "--rust-profile" or argument.startswith("--rust-profile="):
            # A development run starts the host `cargo run` built, so its Rust
            # profile is the one `cargo run --profile` was given.
            if command != "build":
                raise UsageError(
                    f"`{command}` takes no --rust-profile; start a development host "
                    "in another Rust profile with `cargo run --package pill_standalone "
                    "--profile <name>` from modules/"
                )
            value, index = value_after(rest, index, "--rust-profile")
            flags["passthrough"] += ["--profile", value]
        elif argument == "--csharp-profile" or argument.startswith("--csharp-profile="):
            if command == "settings":
                raise UsageError("`settings` takes no --csharp-profile")
            value, index = value_after(rest, index, "--csharp-profile")
            # Matched without regard to case, like the host matches the setting.
            profile = value.strip().lower()
            if profile not in CSHARP_PROFILES:
                raise UsageError(
                    f"--csharp-profile must be debug or release, not `{value}`"
                )
            flags["csharp_profile"] = profile
        elif argument == "--features" or argument.startswith("--features="):
            if command != "build":
                raise UsageError(f"`{command}` takes no --features")
            value, index = value_after(rest, index, "--features")
            flags["passthrough"] += ["--features", value]
        elif argument == "--editor":
            flags["editor"] = True
        elif argument == "--web":
            flags["web"] = True
        elif argument == "--headless":
            flags["headless"] = True
        elif argument == "--local_project_settings":
            flags["local_project_settings"] = True
        elif argument == "--print-command":
            flags["print_command"] = True
        elif argument == "--no-wasm-opt":
            flags["no_wasm_opt"] = True
        elif argument == "--csharp-aot":
            flags["csharp_aot"] = True
            flags["passthrough"] += ["--csharp-aot"]
        elif argument == "--analyze-size":
            flags["analyze_size"] = True
            flags["passthrough"] += ["--analyze_size"]
        elif argument == "--target" or argument.startswith("--target="):
            raise UsageError(
                "a build is named with `--build-target <frontend>[.<name>]`, not "
                "with cargo's `--target`: the triple comes from the board the "
                "build names"
            )
        elif argument.startswith("-"):
            if command == "settings":
                raise UsageError(f"`settings` takes no {argument}")
            if argument in allowed:
                flags["passthrough"].append(argument)
            else:
                raise UsageError(f"`{command}` takes no {argument}")
        else:
            positional.append(argument)
        index += 1
    if len(positional) > 1:
        raise UsageError("one project path is required")
    flags["project"] = positional[0] if positional else None
    if command == "settings":
        return {"command": command, **flags}
    if flags["project"] is None:
        raise UsageError(
            f"`{command}` needs a project path: the directory holding "
            "project_settings.yaml"
        )
    return {"command": command, **flags}


def value_after(arguments: List[str], index: int, flag: str):
    """The value of `--flag value` or `--flag=value`, and the last index it used."""
    argument = arguments[index]
    if argument.startswith(flag + "="):
        return argument[len(flag) + 1 :], index
    if index + 1 >= len(arguments):
        raise UsageError(f"{flag} needs a value")
    return arguments[index + 1], index + 1


def project_root(project_path: Optional[str]) -> Path:
    """The project directory a line names, resolved against either convention."""
    if not project_path:
        raise UsageError("a project path is required")
    candidate = (Path.cwd() / project_path).resolve()
    if candidate.is_dir():
        return candidate
    from_root = (REPOSITORY_ROOT / project_path).resolve()
    if from_root.is_dir():
        return from_root
    raise UsageError(f"no project directory at {project_path}")


def frontend_of(line: dict) -> str:
    """The frontend a line's build target names, with `standalone` as default."""
    spelling = targets.render(line["build_target"])
    frontend, _name = targets.parse(spelling)
    return frontend


def refuse(line: dict, frontend: str, project: Path) -> None:
    """Raises UsageError for a combination the CLI does not run."""
    if line["command"] == "build" and line["editor"]:
        raise UsageError(
            "`build --editor` is refused: the editor is a development posture, not "
            "a shipped artifact; run the editor with `pill.py run --editor`"
        )
    if line["command"] == "run" and line["editor"] and frontend == "embedded":
        raise UsageError(
            "`run --editor` with an embedded target is refused: the editor runs on "
            "this machine, so run it with `--build-target standalone` and build the "
            "image with `pill.py build`"
        )
    managed = build.project_is_managed(project)
    if frontend in RUST_ONLY_FRONTENDS and managed:
        raise UsageError(
            f"a C# project cannot be built for {frontend}: it has no CLR; use a Rust "
            "project, or build it with `--build-target standalone`"
        )
    if line["csharp_profile"] is not None and not managed:
        raise UsageError(
            "--csharp-profile needs a C# project (a .csproj in the project root); "
            "a Rust project's profile is --rust-profile"
        )


def dispatch(line: dict) -> int:
    """Runs the module the line names; returns its exit code."""
    project = None
    if line["project"] is not None:
        project = project_root(line["project"])
    if line["command"] == "settings":
        return settings(line, project)
    frontend = frontend_of(line)
    refuse(line, frontend, project)
    if line["command"] == "run":
        return run_project(line, project)
    return build_project(line, project, frontend)


def run_project(line: dict, project: Path) -> int:
    """A development run: a host on this machine, or the page in `build/web`."""
    if line["web"]:
        project_path = repository_relative(project)
        page = [project_path, "--dev"]
        if line["editor"]:
            page.append("--editor")
        # A page run is a development run: it carries the base settings, not a
        # build's overlay, and never the uncommitted override.
        return web.main(
            page,
            output_directory=project / "build" / "web",
            print_command=line["print_command"],
            read_local=False,
        )
    arguments = [repository_relative(project)]
    if line["editor"]:
        arguments.append("--editor")
    if line["headless"]:
        arguments.append("--headless")
    if line["csharp_profile"] is not None:
        arguments += ["--csharp-profile", line["csharp_profile"]]
    if line["local_project_settings"]:
        arguments.append("--local_project_settings")
    if line["print_command"]:
        arguments.append("--print-command")
    return run.main(arguments)


def build_project(line: dict, project: Path, frontend: str) -> int:
    """A shipping build: the artifact the build target asks for."""
    project_path = repository_relative(project)
    spelling = targets.render(line["build_target"])
    if frontend == "web":
        page = [project_path]
        if line["editor"]:
            page.append("--editor")
        if line["no_wasm_opt"]:
            page.append("--no-wasm-opt")
        # A shipped page carries the build's overlay, and the local override
        # only when the caller asked for it.
        return web.main(
            page,
            output_directory=build.build_artifacts_directory(project),
            print_command=line["print_command"],
            build_target=spelling,
            read_local=line["local_project_settings"],
        )
    arguments = ["--project", str(project), "--target", spelling]
    if line["local_project_settings"]:
        arguments.append("--local_project_settings")
    if line["csharp_profile"] is not None:
        arguments += ["--csharp-profile", line["csharp_profile"]]
    arguments += line["passthrough"]
    return build.main(arguments, print_command=line["print_command"])


def settings(line: dict, project: Optional[Path]) -> int:
    """The declared settings, or one project's resolved values."""
    if project is None:
        if line["build_target"] is not None:
            raise UsageError("`settings` takes no build target without a project")
        return settings_tool.run_settings_list()
    spelling = targets.render(line["build_target"])
    targets.parse(spelling)
    arguments = ["resolve", "--project", str(project), "--build-target", spelling]
    if line["local_project_settings"]:
        arguments.append("--local")
    print(settings_tool.run_settings_tool(arguments).rstrip())
    return 0


def repository_relative(path: Path) -> str:
    """A project path as the generator and the web build read it."""
    try:
        return path.relative_to(REPOSITORY_ROOT).as_posix()
    except ValueError:
        return str(path)


def main(arguments: Optional[List[str]] = None) -> int:
    """Runs one `pill.py` line; returns the process exit code."""
    argv = list(sys.argv[1:] if arguments is None else arguments)
    try:
        line = parse(argv)
        return dispatch(line)
    except UsageError as error:
        print(f"error: {error}", file=sys.stderr)
        return 2
    except ValueError as error:
        print(f"error: {error}", file=sys.stderr)
        return 2
