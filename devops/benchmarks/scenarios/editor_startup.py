#!/usr/bin/env python3
"""
PillMark benchmark: how long the editor takes to open a project, and to quit.

REQUIREMENTS
  - Python 3.11+
  - Windows (the native editor suites' platform), the Rust toolchain on PATH

DESCRIPTION
    Launches `pill_editor` against a project and times its startup from the
    spawn to the first frame it presents, milestone by milestone:

      process start to first output   the executable, its DLLs, the splash's GPU device
      until the engine starts         settings and host construction
      until the splash shows          the loading splash's first frame
      startup cargo build             the batch build; a no-op when warm
      module loads                    every module, one timing each (see below)
      renderer module                 building and loading the renderer DLL
      GPU and surface setup           adapter, device and the first surface
      until the splash hides          the editor's own setup behind the splash
      until the window is created     the editor window and its child surfaces
      until the first frame           the first presented frame

    Every module the host loads gets its own timing, split into the build check
    and DLL load, its registration, and the watchers that follow. Then the
    benchmark asks the editor to quit through the scripted channel and times
    the shutdown to the process exit.

    Every launch reads and writes a sandboxed LOCALAPPDATA under
    `local/pill-mark/`, never your own layout or editor settings. An unrecorded
    warm-up launch writes that sandbox's first layout and makes the cargo
    batch a no-op; the measured launches are a returning user's start.

    The editor binary is built right before it is launched: a narrower build
    in between re-splits the shared DLLs and the launch would fail at load.

USAGE
    python devops/benchmarks/scenarios/editor_startup.py [shared options]
        [--project DIR] [--skip-build] [--no-warmup] [--settle-seconds S]

EXAMPLE USAGE
    python devops/benchmarks/scenarios/editor_startup.py
    python devops/benchmarks/scenarios/editor_startup.py --project devops/benchmarks/projects/minimal_scene/minimal_scene_csharp --repetitions 8
    python devops/benchmarks/pill-mark.py run editor_startup --compare-to previous

--- SCRIPT ---
"""

# Standard library
import argparse
import re
import shutil
import sys
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Callable, Dict, List, Optional, Tuple

sys.path.insert(0, str(Path(__file__).resolve().parent))
sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "pill-mark"))

# Current package
from core import runner  # noqa: E402
from core.host_runs import (  # noqa: E402
    exclusive_host,
    host_environment,
    prepare_host,
    resolve_project,
)
from core.locations import MODULES_ROOT, SCRATCH_ROOT, repository_relative  # noqa: E402
from core.metrics_export import (  # noqa: E402
    PROFILING_CHANNELS_ENVIRONMENT_VARIABLE,
    PROFILING_OUTPUT_FILE_ENVIRONMENT_VARIABLE,
    HOST_METRICS_CAPTURE_CHANNELS,
)
from core.processes import TimedLine, TimedProcess  # noqa: E402
from core.startup_timeline import (  # noqa: E402
    ENGINE_WELCOME,
    FIRST_OUTPUT,
    MODULE_LOADS,
    STARTUP_BUILD,
    Milestone,
    capture_startup_metrics,
    milestone_times,
    module_timings,
    record_capture_module_timings,
    record_capture_startup_analytics,
    record_milestones,
    record_module_timings,
    record_startup_analytics,
    startup_log_tokens,
)

# Shared devops code: the project catalogue the suites read too.
from devops.core.projects import MINIMAL_SCENE_PROJECT_ROOT  # noqa: E402

DEFAULT_PROJECT = repository_relative(MINIMAL_SCENE_PROJECT_ROOT)
STARTUP_TIMEOUT_SECONDS = 900.0
SHUTDOWN_TIMEOUT_SECONDS = 120.0
# The editor's own safety net: it quits by itself after this long, so a
# benchmark that dies mid-run never leaves an editor behind.
EDITOR_SAFETY_SECONDS = 1200

FIRST_FRAME_PATTERN = re.compile(r"first frame presented")


@dataclass
class EditorLaunch:
    """One scripted editor launch: its ready line, startup lines and quit timing."""

    ready_line: TimedLine
    ready_extra: Any
    lines: List[TimedLine]
    final_lines: List[TimedLine]
    quit_requested: float
    exited: float
    shutdown_milliseconds: float


def reset_editor_sandbox(scratch: Path) -> Tuple[Path, Path]:
    """Makes an empty editor state sandbox under `scratch`; returns its folder and commands file."""
    sandbox = scratch / "appdata"
    commands_path = scratch / "commands.txt"
    shutil.rmtree(sandbox, ignore_errors=True)
    sandbox.mkdir(parents=True, exist_ok=True)
    return sandbox, commands_path


def editor_environment(
    project: Path,
    sandbox: Path,
    commands_path: Path,
    safety_seconds: float = EDITOR_SAFETY_SECONDS,
    extra: Optional[Dict[str, str]] = None,
) -> Dict[str, str]:
    """The sandboxed editor environment: its state folder, scripted commands and safety timeout."""
    editor_extra = {
        "LOCALAPPDATA": str(sandbox),
        "XDG_STATE_HOME": str(sandbox),
        "PILL_EDITOR_TEST_COMMANDS": str(commands_path),
        "PILL_EDITOR_TEST_SECONDS": str(safety_seconds),
    }
    editor_extra.update(extra or {})
    return host_environment(project, extra=editor_extra)


def launch_editor(
    context: runner.BenchmarkContext,
    binary: Path,
    environment: Dict[str, str],
    commands_path: Path,
    ready_waiter: Callable[[TimedProcess], Tuple[TimedLine, Any]],
    settle_seconds: float,
    commands_header: str,
    shutdown_timeout_seconds: float = SHUTDOWN_TIMEOUT_SECONDS,
) -> EditorLaunch:
    """Launches the editor, waits for `ready_waiter`, settles, requests quit and waits for exit."""
    commands_path.write_text(commands_header, encoding="utf-8")
    with TimedProcess([str(binary)], MODULES_ROOT, environment, echo=context.verbose) as process:
        ready_line, ready_extra = ready_waiter(process)
        lines = process.lines()
        # The settle lets the startup's tail (icon sheet, first layout
        # write) finish, so the quit measures a quit and not a race.
        time.sleep(settle_seconds)
        quit_requested = process.elapsed_seconds
        with commands_path.open("a", encoding="utf-8") as commands:
            commands.write("quit\n")
        exited = process.wait_for_exit(context.timeout(shutdown_timeout_seconds))
        shutdown_milliseconds = (exited - quit_requested) * 1000.0
        # The shutdown's own lines arrive after the quit, so they are
        # read from the log the process left behind.
        final_lines = process.lines()
    return EditorLaunch(
        ready_line,
        ready_extra,
        lines,
        final_lines,
        quit_requested,
        exited,
        shutdown_milliseconds,
    )


def _first_frame_waiter(context: runner.BenchmarkContext) -> Callable[[TimedProcess], Tuple[TimedLine, Any]]:
    def wait_for_frame(process: TimedProcess) -> Tuple[TimedLine, Any]:
        line = process.wait_for(
            FIRST_FRAME_PATTERN,
            context.timeout(STARTUP_TIMEOUT_SECONDS),
            description="the editor's first frame",
        )
        return line, None

    return wait_for_frame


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
    sandbox, commands_path = reset_editor_sandbox(scratch)

    with exclusive_host():
        binary = prepare_host(
            context,
            "pill_editor",
            skip_build=arguments.skip_build,
            build_step="building the editor",
        )
        capture_path = SCRATCH_ROOT / "editor_startup" / "capture.jsonl"
        capture_path.parent.mkdir(parents=True, exist_ok=True)
        environment = editor_environment(
            project,
            sandbox,
            commands_path,
            extra={
                PROFILING_OUTPUT_FILE_ENVIRONMENT_VARIABLE: str(capture_path),
                PROFILING_CHANNELS_ENVIRONMENT_VARIABLE: HOST_METRICS_CAPTURE_CHANNELS,
            },
        )
        captured_launches: List[bool] = []

        # Each launch: open to the first frame, settle, quit, wait for the exit.
        for _launch_index, is_warmup, repetition in runner.warmup_launches(context, not arguments.no_warmup):
            capture_path.unlink(missing_ok=True)
            launch = launch_editor(
                context,
                binary,
                environment,
                commands_path,
                _first_frame_waiter(context),
                arguments.settle_seconds,
                "# PillMark editor startup\n",
            )
            lines = launch.lines
            first_frame = launch.ready_line
            shutdown_milliseconds = launch.shutdown_milliseconds
            if is_warmup:
                context.log(f"  [warm-up] spawn to first frame {first_frame.milliseconds:.0f} ms (not recorded)")
                continue

            capture = capture_startup_metrics(capture_path)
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
                phase_values=capture["phases"] if capture else None,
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
            if capture:
                captured_launches.append(True)
                record_capture_module_timings(recorder, capture["modules"])
                record_capture_startup_analytics(recorder, capture, lines)
            else:
                captured_launches.append(False)
                record_module_timings(recorder, module_timings(lines))
                record_startup_analytics(recorder, lines)
            context.progress(
                repetition,
                f"spawn to first frame {first_frame.milliseconds:.0f} ms, quit to exit {shutdown_milliseconds:.0f} ms",
            )
        recorder.parameter("timing_source", "capture" if any(captured_launches) else "log")


DEFINITION = runner.BenchmarkDefinition(
    name="editor_startup",
    title="Editor startup",
    description="Spawn to the editor's first frame, phase by phase and module by module, then quit to exit.",
    run=run,
    add_arguments=add_arguments,
    default_repetitions=5,
    example_usage=(
        "python devops/benchmarks/scenarios/editor_startup.py",
        "python devops/benchmarks/scenarios/editor_startup.py --project devops/benchmarks/projects/minimal_scene/minimal_scene_csharp",
    ),
)


if __name__ == "__main__":
    sys.exit(runner.main(DEFINITION))
