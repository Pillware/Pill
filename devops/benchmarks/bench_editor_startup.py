#!/usr/bin/env python3
"""
Pill Lab benchmark: how long the editor takes to open a project, and to quit.

REQUIREMENTS
  - Python 3.8+
  - Windows (the native editor suites' platform), the Rust toolchain on PATH

DESCRIPTION
    Launches `pill_editor` against a project and times its startup from the
    spawn to the first frame it presents, milestone by milestone:

      process start to first output   the executable, its DLLs, the splash's GPU device
      until the engine starts         settings and host construction
      until the splash shows          the loading splash's first frame
      startup cargo build             the batch build; a no-op when warm
      module loads                    every module, one span each (see below)
      renderer module                 building and loading the renderer DLL
      GPU and surface setup           adapter, device and the first surface
      until the splash hides          the editor's own setup behind the splash
      until the window is created     the editor window and its child surfaces
      until the first frame           the first presented frame

    Every module the host loads gets its own span, split into the build check
    and DLL load, its registration, and the watchers that follow. Then the
    benchmark asks the editor to quit through the scripted channel and times
    the shutdown to the process exit.

    Every launch reads and writes a sandboxed LOCALAPPDATA under
    `local/pill_lab/`, never your own layout or preferences. An unrecorded
    warm-up launch writes that sandbox's first layout and makes the cargo
    batch a no-op; the measured launches are a returning user's start.

    The editor binary is built right before it is launched: a narrower build
    in between re-splits the shared DLLs and the launch would fail at load.

USAGE
    python devops/benchmarks/bench_editor_startup.py [shared options]
        [--project DIR] [--skip-build] [--no-warmup] [--settle-seconds S]

EXAMPLE USAGE
    python devops/benchmarks/bench_editor_startup.py
    python devops/benchmarks/bench_editor_startup.py --project devops/benchmarks/projects/minimal_scene/minimal_scene_csharp --repetitions 8
    python devops/benchmarks/pill_lab.py run editor_startup --compare-to previous

--- SCRIPT ---
"""

# Standard library
import argparse
import re
import shutil
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

# Current package
from benchmark_framework import runner  # noqa: E402
from benchmark_framework.host_logs import ANALYTICS_HEADING_TOKEN, parse_startup_analytics  # noqa: E402
from benchmark_framework.host_runs import (  # noqa: E402
    build_package,
    cargo_binary,
    exclusive_host,
    host_environment,
    resolve_project,
)
from benchmark_framework.locations import MODULES_ROOT, SCRATCH_ROOT, repository_relative  # noqa: E402
from benchmark_framework.processes import BenchmarkFailure, TimedProcess  # noqa: E402
from benchmark_framework.startup_timeline import (  # noqa: E402
    ENGINE_WELCOME,
    FIRST_OUTPUT,
    MODULE_LOADS,
    STARTUP_BUILD,
    Milestone,
    milestone_times,
    module_spans,
    record_host_analytics,
    record_milestones,
    record_module_spans,
    startup_log_tokens,
)

# Shared devops code: the project catalogue the suites read too.
from core.projects import MINIMAL_SCENE_PROJECT_ROOT  # noqa: E402

DEFAULT_PROJECT = repository_relative(MINIMAL_SCENE_PROJECT_ROOT)
STARTUP_TIMEOUT_SECONDS = 900.0
SHUTDOWN_TIMEOUT_SECONDS = 120.0
# The editor's own safety net: it quits by itself after this long, so a
# benchmark that dies mid-run never leaves an editor behind.
EDITOR_SAFETY_SECONDS = 1200

FIRST_FRAME_PATTERN = re.compile(r"first frame presented")
MILESTONES = [
    FIRST_OUTPUT,
    ENGINE_WELCOME,
    Milestone(
        "splash_shown",
        "until the splash shows",
        re.compile(r'\[editor\] splash shown.*posture="loading"'),
        "The loading splash's first frame.",
    ),
    STARTUP_BUILD,
    MODULE_LOADS,
    Milestone(
        "renderer_loaded",
        "renderer module",
        "renderer module loaded",
        "Building and loading the renderer's GPU module, after the project loop starts.",
    ),
    Milestone(
        "surface_configured",
        "GPU and surface setup",
        "surface configured",
        "Choosing the adapter, creating the device and configuring the first surface.",
    ),
    Milestone(
        "splash_hidden",
        "until the splash hides",
        "splash hidden",
        "The editor's own setup that finishes behind the splash.",
    ),
    Milestone(
        "window_created",
        "until the window is created",
        "window created",
        "The editor window, its scene and game surfaces.",
    ),
    Milestone(
        "first_frame",
        "until the first frame",
        FIRST_FRAME_PATTERN,
        "The first frame the renderer presents to a surface.",
    ),
]


def add_arguments(parser: argparse.ArgumentParser) -> None:
    """The editor startup benchmark's own options."""
    parser.add_argument("--project", default=DEFAULT_PROJECT, help=f"project directory (default: {DEFAULT_PROJECT})")
    parser.add_argument("--skip-build", action="store_true", help="launch the existing binary without building it")
    parser.add_argument("--no-warmup", action="store_true", help="measure the first launch too")
    parser.add_argument(
        "--settle-seconds",
        type=float,
        default=1.0,
        help="how long the editor runs after its first frame before it is asked to quit (default: 1)",
    )


def run(context: runner.BenchmarkContext) -> None:
    """Opens the editor `repetitions` times (plus a warm-up) and records each start and quit."""
    import time

    arguments = context.arguments
    recorder = context.recorder
    project = resolve_project(arguments.project)
    recorder.parameter("project", repository_relative(project))
    recorder.parameter("warmup", not arguments.no_warmup)
    recorder.parameter("settle_seconds", arguments.settle_seconds)
    recorder.note("Times are line arrival times on the benchmark's clock, from the process spawn.")
    recorder.note("Each launch uses one sandboxed LOCALAPPDATA, written by the first launch.")

    # The sandbox starts empty for every benchmark run.
    scratch = SCRATCH_ROOT / "editor_startup"
    sandbox = scratch / "appdata"
    commands_path = scratch / "commands.txt"
    shutil.rmtree(sandbox, ignore_errors=True)
    sandbox.mkdir(parents=True, exist_ok=True)

    with exclusive_host():
        if arguments.skip_build:
            binary = cargo_binary("pill_editor")
            if not binary.is_file():
                raise BenchmarkFailure(f"--skip-build: {repository_relative(binary)} does not exist")
        else:
            context.step("building the editor")
            binary = build_package("pill_editor", echo=context.verbose)
        environment = host_environment(
            project,
            extra={
                "LOCALAPPDATA": str(sandbox),
                "XDG_STATE_HOME": str(sandbox),
                "PILL_EDITOR_TEST_COMMANDS": str(commands_path),
                "PILL_EDITOR_TEST_SECONDS": str(EDITOR_SAFETY_SECONDS),
            },
        )
        launch_count = context.repetitions + (0 if arguments.no_warmup else 1)

        # Each launch: open to the first frame, settle, quit, wait for the exit.
        for launch_index in range(launch_count):
            is_warmup = launch_index == 0 and not arguments.no_warmup
            commands_path.write_text("# pill lab editor startup\n", encoding="utf-8")
            with TimedProcess([str(binary)], MODULES_ROOT, environment, echo=context.verbose) as process:
                first_frame = process.wait_for(
                    FIRST_FRAME_PATTERN,
                    context.timeout(STARTUP_TIMEOUT_SECONDS),
                    description="the editor's first frame",
                )
                lines = process.lines()
                # The settle lets the startup's tail (icon sheet, first layout
                # write) finish, so the quit measures a quit and not a race.
                time.sleep(arguments.settle_seconds)
                quit_requested = process.elapsed_seconds
                with commands_path.open("a", encoding="utf-8") as commands:
                    commands.write("quit\n")
                exited = process.wait_for_exit(context.timeout(SHUTDOWN_TIMEOUT_SECONDS))
                shutdown_milliseconds = (exited - quit_requested) * 1000.0
            if is_warmup:
                context.log(f"  [warm-up] spawn to first frame {first_frame.milliseconds:.0f} ms (not recorded)")
                continue

            repetition = launch_index if not arguments.no_warmup else launch_index + 1
            times = milestone_times(lines, MILESTONES)
            record_milestones(
                recorder,
                MILESTONES,
                times,
                group="Startup phases",
                breakdown_identifier="startup_phases",
                breakdown_label="Startup phases",
                total_identifier="spawn_to_first_frame",
                total_label="spawn to first frame",
            )
            context.check_log_tokens(lines, startup_log_tokens(MILESTONES))
            recorder.add_sample(
                "quit_to_exit",
                shutdown_milliseconds,
                label="quit to exit",
                unit="ms",
                better="lower",
                group="Totals",
                description="From the scripted quit to the process closing its output: unloading every module.",
            )
            record_module_spans(recorder, module_spans(lines))
            heading_indices = [
                position for position, line in enumerate(lines) if ANALYTICS_HEADING_TOKEN in line.text
            ]
            if heading_indices:
                following = [line.text for line in lines[heading_indices[0] + 1:]]
                record_host_analytics(recorder, parse_startup_analytics(following))
            context.progress(
                repetition,
                f"spawn to first frame {first_frame.milliseconds:.0f} ms, quit to exit {shutdown_milliseconds:.0f} ms",
            )


DEFINITION = runner.BenchmarkDefinition(
    name="editor_startup",
    title="Editor startup",
    description="Spawn to the editor's first frame, phase by phase and module by module, then quit to exit.",
    run=run,
    add_arguments=add_arguments,
    default_repetitions=5,
    example_usage=(
        "python devops/benchmarks/bench_editor_startup.py",
        "python devops/benchmarks/bench_editor_startup.py --project devops/benchmarks/projects/minimal_scene/minimal_scene_csharp",
    ),
)


if __name__ == "__main__":
    sys.exit(runner.main(DEFINITION))
