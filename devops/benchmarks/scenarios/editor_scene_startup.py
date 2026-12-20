#!/usr/bin/env python3
"""
PillMark benchmark: how long a cached editor takes to show the scene viewport.

REQUIREMENTS
  - Python 3.11+
  - Windows (the native editor suites' platform); `pill_editor` built once

DESCRIPTION
    Launches the already-built `pill_editor` against a project and times its
    startup from the spawn to the first frame the renderer presents on the
    SCENE viewport's surface, then quits through the scripted channel and times
    quit to exit.

    It is the surface-specific counterpart of `editor_startup`: that benchmark
    stops at the first surface to present, whichever it is; this one follows
    the first scene view's surface (from `[editor] scene surface attached
    surface=<id>`) to its `[render] surface <id> first frame presented` line.

    The startup is recorded as a chain of consecutive phases, in the order the
    editor's lines appear: the executable's start, the editor's window and
    posture, the engine's start, the loading splash, the one cargo batch, every
    module, the renderer module, the GPU adapter, the surface, the splash
    hiding, the game surface, the scene surface, the window, the shell's first
    UI session, and the scene viewport's first frame. Beside the per-module
    timings it records the same timings summed by phase (build/stage/load,
    registration, watchers), and the shutdown split the same way (the quit
    being noticed, the modules unloading, the exit).

    Nothing is built by default: it runs `target/debug/pill_editor.exe` as it
    is. Pass `--build` to rebuild it first (an incremental build, so a cached
    tree stays cached). An unrecorded warm-up launch writes the sandbox's
    layout and makes the host's startup cargo batch a no-op, so the measured
    launches are a returning user's start; `--no-warmup` measures the first
    launch too.

    Every launch reads and writes a sandboxed `LOCALAPPDATA` under
    `local/pill-mark/`, never the person's own layout or editor settings.

USAGE
    python devops/benchmarks/scenarios/editor_scene_startup.py [shared options]
        [--project DIR] [--build] [--no-warmup] [--settle-seconds S]

EXAMPLE USAGE
    python devops/benchmarks/scenarios/editor_scene_startup.py
    python devops/benchmarks/scenarios/editor_scene_startup.py --project devops/benchmarks/projects/minimal_scene/minimal_scene_csharp
    python devops/benchmarks/pill-mark.py run editor_scene_startup --compare-to previous

--- SCRIPT ---
"""

# Standard library
import argparse
import re
import sys
from pathlib import Path
from typing import Callable, List, Sequence, Tuple

sys.path.insert(0, str(Path(__file__).resolve().parent))
sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "pill-mark"))

# Current package
from editor_startup import (  # noqa: E402
    FIRST_FRAME_PATTERN,
    STARTUP_TIMEOUT_SECONDS,
    editor_environment,
    launch_editor,
    reset_editor_sandbox,
)
from core import runner  # noqa: E402
from core.host_runs import (  # noqa: E402
    exclusive_host,
    prepare_host,
    resolve_project,
)
from core.locations import SCRATCH_ROOT, repository_relative  # noqa: E402
from core.log_tokens import LogToken  # noqa: E402
from core.measurement import MeasurementRecorder  # noqa: E402
from core.metrics_export import (  # noqa: E402
    PROFILING_CHANNELS_ENVIRONMENT_VARIABLE,
    PROFILING_OUTPUT_FILE_ENVIRONMENT_VARIABLE,
    HOST_METRICS_CAPTURE_CHANNELS,
)
from core.processes import BenchmarkFailure, TimedLine, TimedProcess  # noqa: E402
from core.startup_timeline import (  # noqa: E402
    FIRST_OUTPUT,
    MODULE_LOADS,
    MODULE_LOADS_PHASE_IDENTIFIER,
    STARTUP_BUILD,
    Milestone,
    ModuleTiming,
    capture_startup_metrics,
    milestone_times,
    module_timings,
    record_capture_module_phase_totals,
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

# The editor's first scene view logs its renderer surface id when it attaches.
SCENE_SURFACE_ATTACHED_PATTERN = re.compile(r"\[editor\] scene surface attached.*surface=(\d+)")


def scene_first_frame_pattern(surface_id: int) -> "re.Pattern[str]":
    """The renderer's line for one surface's first presented frame."""
    return re.compile(r"\[render\] surface {} first frame presented".format(surface_id))


def scene_milestones(surface_id: int) -> Sequence[Milestone]:
    """The startup's consecutive phases, from the spawn to the scene viewport's first frame.

    The phases keep the shared startup milestones' ids where they mean the same
    thing, so a phase is comparable across runs of this benchmark. The ones
    this benchmark narrows - the engine's start, the GPU setup, the window and
    the last frame - carry the description of the timing they now measure.
    """
    return [
        FIRST_OUTPUT,
        Milestone(
            "editor_window",
            "the editor's window and posture",
            re.compile(r"\[editor\] overlay posture"),
            "The overlay posture the editor picks once its window exists.",
        ),
        Milestone(
            "engine_welcome",
            "until the engine starts",
            "welcome to the Pill engine",
            "The editor's own GPU setup and the project settings, until the host starts.",
        ),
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
            "gpu_adapter",
            "GPU adapter and device",
            "using GPU",
            "Choosing the adapter and creating the device.",
        ),
        Milestone(
            "surface_configured",
            "GPU and surface setup",
            "surface configured",
            "The renderer's pipelines and the primary surface's configuration.",
        ),
        Milestone(
            "splash_hidden",
            "until the splash hides",
            "splash hidden",
            "The editor's own setup that finishes behind the splash.",
        ),
        Milestone(
            "game_surface",
            "the game viewport's surface",
            "game surface attached",
            "Attaching the surface the project draws through.",
        ),
        Milestone(
            "scene_surface",
            "the scene viewport's surface",
            re.compile(r"\[editor\] scene surface attached.*surface={}\b".format(surface_id)),
            "Creating the first scene viewport's surface: the one whose first frame is measured.",
        ),
        Milestone(
            "window_created",
            "until the window is created",
            "window created",
            "The editor window's own setup, after its surfaces are attached.",
        ),
        Milestone(
            "shell_session",
            "the shell's first UI session",
            "shell context claimed",
            "The icon sheet, the panels, the editor settings, the key bindings and the asset listing.",
        ),
        Milestone(
            "first_frame",
            "until the scene viewport's first frame",
            scene_first_frame_pattern(surface_id),
            "The scene viewport's first frame: one UI pass tessellated, uploaded and presented.",
        ),
    ]


def record_module_phase_totals(
    recorder: MeasurementRecorder,
    timings: Sequence[ModuleTiming],
    parent_metric_identifier: str,
) -> None:
    """Records what the modules' shared phases cost in total, summed across the modules.

    Modules load one at a time, so the sums add up to their shares of the
    module loads phase; the per-module breakdown shows the same data split by
    module instead.
    """
    if not timings:
        return
    prepare = [timing.dll_loaded - timing.started for timing in timings if timing.dll_loaded is not None]
    register = [
        timing.registered - timing.dll_loaded
        for timing in timings
        if timing.dll_loaded is not None and timing.registered is not None
    ]
    settle = [timing.ended - timing.registered for timing in timings if timing.registered is not None]
    phases = [
        (
            "module_phase.prepare",
            "build step, staging and DLL load",
            prepare,
            "From each module's build step to its DLL being mapped, summed across the modules.",
        ),
        (
            "module_phase.register",
            "registration",
            register,
            "Each module's components, systems, resources and register/init, summed across the modules.",
        ),
        (
            "module_phase.settle",
            "watchers and patch arming",
            settle,
            "Each module's source watcher and hot patch session, summed across the modules.",
        ),
    ]
    identifiers = []
    for identifier, label, values, description in phases:
        if not values:
            continue
        recorder.add_sample(
            identifier,
            sum(values),
            label=label,
            unit="ms",
            better="lower",
            group="Module phases",
            description=description,
        )
        identifiers.append(identifier)
    if not identifiers:
        return
    recorder.breakdown(
        "module_phases",
        "Module phases (summed)",
        identifiers,
        parent_metric_identifier=parent_metric_identifier,
        description="Each phase summed across the startup's modules, which load one at a time.",
    )


def record_quit_phases(
    recorder: MeasurementRecorder,
    lines: Sequence[TimedLine],
    quit_requested_seconds: float,
    exit_seconds: float,
) -> None:
    """Records the shutdown's phases, from the benchmark's quit command to the process exit."""
    total_milliseconds = (exit_seconds - quit_requested_seconds) * 1000.0
    recorder.add_sample(
        "quit_to_exit",
        total_milliseconds,
        label="quit to exit",
        unit="ms",
        better="lower",
        group="Totals",
        description=(
            "From the scripted quit to the process closing its output: the command being noticed, "
            "every module unloaded, and the exit."
        ),
    )
    closing_index = next((index for index, line in enumerate(lines) if 'posture="closing"' in line.text), None)
    if closing_index is None:
        return
    closing = lines[closing_index]
    hidden = None
    for line in lines[closing_index + 1:]:
        if "splash hidden" in line.text:
            hidden = line
    identifiers = []
    notice = closing.milliseconds - quit_requested_seconds * 1000.0
    recorder.add_sample(
        "quit.notice",
        max(0.0, notice),
        label="the quit being noticed",
        unit="ms",
        better="lower",
        group="Quit phases",
        description="From the benchmark writing `quit` to the editor's closing splash: the command channel's cadence.",
    )
    identifiers.append("quit.notice")
    if hidden is not None and hidden.milliseconds >= closing.milliseconds:
        recorder.add_sample(
            "quit.unloading",
            hidden.milliseconds - closing.milliseconds,
            label="unloading the modules",
            unit="ms",
            better="lower",
            group="Quit phases",
            description="From the closing splash to the last splash frame: every module unloaded.",
        )
        identifiers.append("quit.unloading")
        exit_milliseconds = max(0.0, exit_seconds * 1000.0 - hidden.milliseconds)
    else:
        exit_milliseconds = max(0.0, exit_seconds * 1000.0 - closing.milliseconds)
    recorder.add_sample(
        "quit.exit",
        exit_milliseconds,
        label="the exit",
        unit="ms",
        better="lower",
        group="Quit phases",
        description="From the last splash frame to the process closing its output.",
    )
    identifiers.append("quit.exit")
    recorder.breakdown(
        "quit_phases",
        "Quit phases",
        identifiers,
        total_metric_identifier="quit_to_exit",
        description="The shutdown, from the scripted quit to the process exit.",
    )


def add_arguments(parser: argparse.ArgumentParser) -> None:
    """The editor scene startup benchmark's own options."""
    parser.add_argument("--project", default=DEFAULT_PROJECT, help=f"project directory (default: {DEFAULT_PROJECT})")
    parser.add_argument(
        "--build",
        action="store_true",
        help="build pill_editor before launching it (default: run the existing binary)",
    )
    parser.add_argument("--no-warmup", action="store_true", help="measure the first launch too")
    parser.add_argument(
        "--settle-seconds",
        type=float,
        default=1.0,
        help="how long the editor runs after the scene's first frame before it is asked to quit (default: 1)",
    )


def _scene_ready_waiter(
    context: runner.BenchmarkContext,
) -> Callable[[TimedProcess], Tuple[TimedLine, int]]:
    def wait_for_scene_frame(process: TimedProcess) -> Tuple[TimedLine, int]:
        scene_attach = process.wait_for(
            SCENE_SURFACE_ATTACHED_PATTERN,
            context.timeout(STARTUP_TIMEOUT_SECONDS),
            description="the editor's first scene surface",
        )
        matched = SCENE_SURFACE_ATTACHED_PATTERN.search(scene_attach.text)
        if matched is None:
            raise BenchmarkFailure(
                "the scene surface attach line carries no surface id: {}".format(scene_attach.text)
            )
        scene_surface_id = int(matched.group(1))
        scene_first_frame = process.wait_for(
            scene_first_frame_pattern(scene_surface_id),
            context.timeout(STARTUP_TIMEOUT_SECONDS),
            description="the first frame on the scene viewport's surface",
        )
        return scene_first_frame, scene_surface_id

    return wait_for_scene_frame


def run(context: runner.BenchmarkContext) -> None:
    """Opens the editor `repetitions` times (plus a warm-up) and times each scene start and quit."""
    arguments = context.arguments
    recorder = context.recorder
    project = resolve_project(arguments.project)
    recorder.parameter("project", repository_relative(project))
    recorder.parameter("warmup", not arguments.no_warmup)
    recorder.parameter("settle_seconds", arguments.settle_seconds)
    recorder.parameter("built", arguments.build)
    recorder.note("Times are line arrival times on the benchmark's clock, from the process spawn.")
    recorder.note("The target is the first scene view's surface; its id comes from the editor's attach line.")
    recorder.note("Each launch uses one sandboxed LOCALAPPDATA, written by the first launch.")

    # The sandbox starts empty for every benchmark run.
    scratch = SCRATCH_ROOT / "editor_scene_startup"
    sandbox, commands_path = reset_editor_sandbox(scratch)

    with exclusive_host():
        binary = prepare_host(
            context,
            "pill_editor",
            skip_build=not arguments.build,
            build_step="building the editor",
            skip_build_hint=" does not exist; build it once or pass --build",
        )
        capture_path = SCRATCH_ROOT / "editor_scene_startup" / "capture.jsonl"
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

        # Each launch: open to the scene viewport's first frame, settle, quit, wait for the exit.
        for _launch_index, is_warmup, repetition in runner.warmup_launches(context, not arguments.no_warmup):
            capture_path.unlink(missing_ok=True)
            launch = launch_editor(
                context,
                binary,
                environment,
                commands_path,
                _scene_ready_waiter(context),
                arguments.settle_seconds,
                "# PillMark editor scene startup\n",
            )
            lines = launch.lines
            final_lines = launch.final_lines
            scene_first_frame = launch.ready_line
            scene_surface_id = launch.ready_extra
            shutdown_milliseconds = launch.shutdown_milliseconds
            if is_warmup:
                context.log(
                    "  [warm-up] spawn to scene viewport first frame {:.0f} ms (not recorded)".format(
                        scene_first_frame.milliseconds
                    )
                )
                continue

            capture = capture_startup_metrics(capture_path)
            milestones = scene_milestones(scene_surface_id)
            times = milestone_times(lines, milestones)
            record_milestones(
                recorder,
                milestones,
                times,
                group="Startup phases",
                breakdown_identifier="startup_phases",
                breakdown_label="Startup phases",
                total_identifier="spawn_to_scene_first_frame",
                total_label="spawn to scene viewport first frame",
                phase_values=capture["phases"] if capture else None,
            )
            any_first_frame = next((line for line in lines if FIRST_FRAME_PATTERN.search(line.text)), None)
            if any_first_frame is not None:
                recorder.add_sample(
                    "spawn_to_first_frame",
                    any_first_frame.milliseconds,
                    label="spawn to first frame",
                    unit="ms",
                    better="lower",
                    group="Totals",
                    description="From the spawn to the first frame any surface presented.",
                )
            if capture:
                captured_launches.append(True)
                record_capture_module_phase_totals(
                    recorder, capture["modules"], MODULE_LOADS_PHASE_IDENTIFIER
                )
                record_capture_module_timings(recorder, capture["modules"])
            else:
                captured_launches.append(False)
                timings = module_timings(lines)
                record_module_phase_totals(recorder, timings, MODULE_LOADS_PHASE_IDENTIFIER)
                record_module_timings(recorder, timings)
            # The lines this launch's timeline and shutdown split are read from.
            context.check_log_tokens(
                lines + final_lines,
                startup_log_tokens(milestones)
                + [
                    LogToken(
                        "quit_noticed",
                        "the editor noticing the quit",
                        re.compile(r'\[editor\] splash shown.*posture="closing"'),
                        "Where the shutdown's phases begin; without it only quit to exit is measured.",
                    ),
                ],
            )
            record_quit_phases(recorder, final_lines, launch.quit_requested, launch.exited)
            if capture:
                record_capture_startup_analytics(recorder, capture, lines)
            else:
                record_startup_analytics(recorder, lines)
            context.progress(
                repetition,
                "spawn to scene viewport first frame {:.0f} ms (module loads {:.0f} ms, window to scene frame {:.0f} ms), "
                "quit to exit {:.0f} ms".format(
                    scene_first_frame.milliseconds,
                    times.get("module_loads", 0.0),
                    max(0.0, times.get("first_frame", 0.0) - times.get("window_created", 0.0)),
                    shutdown_milliseconds,
                ),
            )
        recorder.parameter("timing_source", "capture" if any(captured_launches) else "log")


DEFINITION = runner.BenchmarkDefinition(
    name="editor_scene_startup",
    title="Editor scene startup",
    description="Spawn to the first scene viewport's frame in a cached editor, phase by phase and module by module, then quit to exit.",
    run=run,
    add_arguments=add_arguments,
    default_repetitions=5,
    example_usage=(
        "python devops/benchmarks/scenarios/editor_scene_startup.py",
        "python devops/benchmarks/scenarios/editor_scene_startup.py --project devops/benchmarks/projects/minimal_scene/minimal_scene_csharp",
    ),
)


if __name__ == "__main__":
    sys.exit(runner.main(DEFINITION))
