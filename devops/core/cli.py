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
    refuses a line that asks for two things at once, and hands over. A caller
    that wants one of them imports the module directly.

    Refused, each with a message saying what to write instead:

      * `build --editor` - the editor is not a shipped artifact;
      * a switch outside the commands that read it, such as `--web` on
        `build`, `--headless` on `build`, `--no-wasm-opt` on `run` or
        `--build-target` on `run` - a mode that is asked for must never be
        ignored, and a development run always uses the base settings;
      * `--headless` or `--local_project_settings` on `run --web` - the page
        always draws, and it carries the base settings only;
      * a target named `general` - `general:` is the frontend's shared
        settings, spelled as the frontend alone;
      * a cargo `--target <triple>` - a build is named with
        `--build-target <frontend>[.<name>]`, and its triple comes from the
        embedded device config;
      * a C# project for `web` or `embedded_device`, or for `run --web` - neither
        has a CLR;
      * `--csharp-profile` for a Rust project - there is no C# to build;
      * `run --rust-profile` - a development run starts the host in the
        profile `cargo run` was given, so pick it with `cargo run --profile`;
      * `--profile` - the Rust and the C# profile are separate flags.

    The C# profile is `debug` for `run`, which a debugger can step through,
    and `release` for `build`, which ships optimized code. `run
    --csharp-profile` reaches the host as `PILL__HOST__CSHARP_PROFILE`, the
    variable that overrides `host.csharp_profile` for one run.

USAGE
  python devops/tools/pill.py run      <project> [--editor]
                                                 [--web] [--headless]
                                                 [--editor-ui-debugger-callstack]
                                                 [--csharp-profile debug|release]
  python devops/tools/pill.py build    <project> [--build-target T]
                                                 [--rust-profile <name>]
                                                 [--csharp-profile debug|release]
                                                 [--csharp-aot] [--analyze-size]
                                                 [--no-wasm-opt]
  python devops/tools/pill.py settings [<project>] [--build-target T]
  shared: --local_project_settings, --print-command

    `build` also forwards cargo's own `-p <package>`, `--features <list>`,
    `--timings` and `--release`, which the benchmarks use.

--- SCRIPT ---
"""

import sys
from pathlib import Path
from typing import List, Optional, Tuple

from . import build, run, settings_tool, targets, web
from .paths import repository_relative
from .projects import resolve_project_root

# The commands the line accepts.
COMMANDS = ("run", "build", "settings")

# The switches that only flip a field on the line, and the commands that read
# that field: asking for a mode the command does not have is refused, never
# ignored.
BOOLEAN_FLAGS = {
    "--editor": ("editor", ("run", "build")),
    "--headless": ("headless", ("run",)),
    "--local_project_settings": ("local_project_settings", ("run", "build", "settings")),
    "--print-command": ("print_command", ("run", "build")),
    "--no-wasm-opt": ("no_wasm_opt", ("build",)),
    "--editor-ui-debugger-callstack": ("editor_ui_debugger_callstack", ("run",)),
}

# Switches `build` sets on the line and also hands to `core.build` unchanged.
FORWARDED_FLAGS = {
    "--csharp-aot": "csharp_aot",
    "--analyze-size": "analyze_size",
}

# Cargo flags a build forwards untouched, and that take no value here.
BUILD_PASSTHROUGH_FLAGS = ("--release", "--timings")

# The frontends whose frontend crate is a Rust project only.
RUST_ONLY_FRONTENDS = ("web", "embedded_device")

# The C# build profiles `--csharp-profile` accepts: the same names the host's
# `host.csharp_profile` setting accepts.
CSHARP_PROFILES = ("debug", "release")


class UsageError(ValueError):
    """A command line the CLI refuses, with the reason to print."""


def parse(arguments: List[str]) -> dict:
    """Reads one `pill.py` line into the command, its project and its flags."""
    command, rest = split_command(arguments)
    flags, positional = read_flags(command, rest)
    return finish_line(command, flags, positional)


def split_command(arguments: List[str]) -> Tuple[str, List[str]]:
    """The command a line starts with, and the words after it."""
    if not arguments:
        raise UsageError("a command is required: " + ", ".join(COMMANDS))
    command, rest = arguments[0], arguments[1:]
    if command not in COMMANDS:
        raise UsageError(f"`{command}` is not a command; use " + ", ".join(COMMANDS))
    return command, rest


def read_flags(command: str, rest: List[str]) -> Tuple[dict, List[str]]:
    """The flags a line sets, and the bare words left over: its project path.

    The command decides what a project path means: `run` and `build` need one,
    `settings` takes one or none - without a project it lists every declared
    setting.
    """
    positional: List[str] = []
    flags: dict = {
        "build_target": None,
        "editor": False,
        "web": False,
        "headless": False,
        "local_project_settings": False,
        "print_command": False,
        "no_wasm_opt": False,
        "editor_ui_debugger_callstack": False,
        "csharp_aot": False,
        "csharp_profile": None,
        "analyze_size": False,
        "passthrough": [],
    }
    index = 0
    while index < len(rest):
        argument = rest[index]
        if takes_value(argument, "--build-target"):
            # A development run reads the base settings and no overlay, so a
            # target named here would change nothing.
            if command == "run":
                raise UsageError(
                    "`run` takes no --build-target: a development run always uses "
                    "the base settings; build a target with `pill.py build <project> "
                    "--build-target <T>`, and see its values with `pill.py settings "
                    "<project> --build-target <T>`"
                )
            flags["build_target"], index = value_after(rest, index, "--build-target")
        elif takes_value(argument, "--profile"):
            # One `--profile` cannot say which language it means, so each
            # language has its own flag.
            raise UsageError(
                "use --rust-profile <name> for the Rust profile and "
                "--csharp-profile debug|release for the C# one"
            )
        elif takes_value(argument, "--rust-profile"):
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
        elif takes_value(argument, "--csharp-profile"):
            if command == "settings":
                raise UsageError("`settings` takes no --csharp-profile")
            value, index = value_after(rest, index, "--csharp-profile")
            flags["csharp_profile"] = csharp_profile_of(value)
        elif takes_value(argument, "--features"):
            if command != "build":
                raise UsageError(f"`{command}` takes no --features")
            value, index = value_after(rest, index, "--features")
            flags["passthrough"] += ["--features", value]
        elif takes_value(argument, "-p"):
            if command != "build":
                raise UsageError(f"`{command}` takes no -p")
            value, index = value_after(rest, index, "-p")
            flags["passthrough"] += ["-p", value]
        elif argument == "--web":
            # `web` names a frontend, which a build spells with --build-target;
            # accepted here it would be ignored and a native build would run.
            if command != "run":
                raise UsageError(
                    f"`{command}` takes no --web; a browser build is "
                    "`build <project> --build-target web`"
                )
            flags["web"] = True
        elif argument in BOOLEAN_FLAGS:
            field, commands = BOOLEAN_FLAGS[argument]
            if command not in commands:
                raise UsageError(f"`{command}` takes no {argument}")
            flags[field] = True
        elif argument in FORWARDED_FLAGS:
            if command != "build":
                raise UsageError(f"`{command}` takes no {argument}")
            flags[FORWARDED_FLAGS[argument]] = True
            flags["passthrough"].append(argument)
        elif argument in BUILD_PASSTHROUGH_FLAGS:
            if command != "build":
                raise UsageError(f"`{command}` takes no {argument}")
            flags["passthrough"].append(argument)
        elif takes_value(argument, "--target"):
            raise UsageError(
                "a build is named with `--build-target <frontend>[.<name>]`, not "
                "with cargo's `--target`: the triple comes from the embedded device config the "
                "build names"
            )
        elif argument.startswith("-"):
            raise UsageError(f"`{command}` takes no {argument}")
        else:
            positional.append(argument)
        index += 1
    return flags, positional


def finish_line(command: str, flags: dict, positional: List[str]) -> dict:
    """The line `dispatch` reads, once its project path is known."""
    if len(positional) > 1:
        raise UsageError("one project path is required")
    flags["project"] = positional[0] if positional else None
    if command != "settings" and flags["project"] is None:
        raise UsageError(
            f"`{command}` needs a project path: the directory holding "
            "project_settings.yaml"
        )
    return {"command": command, **flags}


def takes_value(argument: str, flag: str) -> bool:
    """True when `argument` is `--flag` itself or `--flag=value`."""
    return argument == flag or argument.startswith(flag + "=")


def value_after(arguments: List[str], index: int, flag: str) -> Tuple[str, int]:
    """The value of `--flag value` or `--flag=value`, and the last index it used."""
    argument = arguments[index]
    if argument.startswith(flag + "="):
        return argument[len(flag) + 1 :], index
    if index + 1 >= len(arguments):
        raise UsageError(f"{flag} needs a value")
    return arguments[index + 1], index + 1


def csharp_profile_of(value: str) -> str:
    """The C# profile `--csharp-profile` names, matched like the host matches it."""
    profile = value.strip().lower()
    if profile not in CSHARP_PROFILES:
        raise UsageError(f"--csharp-profile must be debug or release, not `{value}`")
    return profile


def project_root(project_path: Optional[str]) -> Path:
    """The project directory a line names, resolved against either convention."""
    if not project_path:
        raise UsageError("a project path is required")
    try:
        return resolve_project_root(project_path)
    except ValueError as error:
        raise UsageError(str(error)) from error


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
    page_run = line["command"] == "run" and line["web"]
    # The page always draws, and it carries the base settings only, so these
    # two would be ignored.
    if page_run and line["headless"]:
        raise UsageError(
            "`run --web` takes no --headless: the page always draws; a headless "
            "development run is `pill.py run <project> --headless`"
        )
    if page_run and line["local_project_settings"]:
        raise UsageError(
            "`run --web` takes no --local_project_settings: the page carries the "
            "base settings only; a shipped page reads the local file with "
            "`pill.py build <project> --build-target web --local_project_settings`"
        )
    if page_run and line["editor_ui_debugger_callstack"]:
        raise UsageError(
            "`run --web` takes no --editor-ui-debugger-callstack: the page has no "
            "call stack; run the desktop editor with "
            "`pill.py run --editor --editor-ui-debugger-callstack`"
        )
    managed = build.project_is_managed(project)
    target_frontend = "web" if page_run else frontend
    if target_frontend in RUST_ONLY_FRONTENDS and managed:
        raise UsageError(
            f"a C# project cannot be built for {target_frontend}: it has no CLR; use "
            + (
                "a Rust project, or run it without --web"
                if page_run
                else "a Rust project, or build it with `--build-target standalone`"
            )
        )
    if line["csharp_profile"] is not None and not managed:
        raise UsageError(
            "--csharp-profile needs a C# project (a .csproj in the project root); "
            "a Rust project's profile is --rust-profile"
        )


def dispatch(line: dict) -> int:
    """Runs the module the line names; returns its exit code."""
    project = project_root(line["project"]) if line["project"] is not None else None
    if line["command"] == "settings":
        return settings(line, project)
    frontend = frontend_of(line)
    refuse(line, frontend, project)
    if line["command"] == "run":
        return run_project(line, project)
    return build_project(line, project, frontend)


def csharp_profile_flags(line: dict) -> List[str]:
    """`--csharp-profile <name>`, when the line names one."""
    if line["csharp_profile"] is None:
        return []
    return ["--csharp-profile", line["csharp_profile"]]


def run_project(line: dict, project: Path) -> int:
    """A development run: a host on this machine, or the page in `build/web`."""
    if line["web"]:
        page = [repository_relative(project), "--dev"]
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
    if line["editor_ui_debugger_callstack"]:
        arguments.append("--editor-ui-debugger-callstack")
    if line["headless"]:
        arguments.append("--headless")
    arguments += csharp_profile_flags(line)
    if line["local_project_settings"]:
        arguments.append("--local_project_settings")
    if line["print_command"]:
        arguments.append("--print-command")
    return run.main(arguments)


def build_project(line: dict, project: Path, frontend: str) -> int:
    """A shipping build: the artifact the build target asks for."""
    spelling = targets.render(line["build_target"])
    if frontend == "web":
        page = [repository_relative(project)]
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
    arguments += csharp_profile_flags(line)
    arguments += line["passthrough"]
    return build.main(arguments, print_command=line["print_command"])


def settings(line: dict, project: Optional[Path]) -> int:
    """The declared settings, or one project's resolved values."""
    if project is None:
        if line["build_target"] is not None:
            raise UsageError("`settings` takes no build target without a project")
        return settings_tool.run_settings_list()
    spelling = targets.render(line["build_target"])
    targets.parse(spelling)  # a bad target is refused before the resolver runs
    arguments = ["resolve", "--project", str(project), "--build-target", spelling]
    if line["local_project_settings"]:
        arguments.append("--local")
    print(settings_tool.run_settings_tool(arguments).rstrip())
    return 0


def main(arguments: Optional[List[str]] = None) -> int:
    """Runs one `pill.py` line; returns the process exit code."""
    argv = list(sys.argv[1:] if arguments is None else arguments)
    try:
        return dispatch(parse(argv))
    except ValueError as error:
        # A bad line: a UsageError, or a build target the resolver refused.
        print(f"error: {error}", file=sys.stderr)
        return 2
    except KeyboardInterrupt:
        print("\nInterrupted.", file=sys.stderr)
        return 130
