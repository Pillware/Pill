#!/usr/bin/env python3
"""
PillMark benchmark: how long the development host takes to start a project.

REQUIREMENTS
  - Python 3.11+
  - The Rust toolchain on PATH (the host is built before it is measured)

DESCRIPTION
    Launches `pill_standalone` against a project and times every startup
    phase from the spawn to "Entering project loop" (and, with `--windowed`,
    to the first presented frame):

      process start to first output   loading the executable and its DLLs
      until the engine starts         settings, host construction
      startup cargo build             the batch build; a no-op when warm
      module loads                    every module's stage, load and register

    Inside "module loads" every module gets its own span split into the
    build check and DLL load, its registration, and the watchers that follow,
    and the host's own analytics table is recorded beside it, so a slow
    startup says which module and which step. Each launch writes a capture
    export; the phases and module spans come from the host's own metrics
    (`host.startup.phase_ms`, `host.module.*_ms`) and the run records its
    `timing_source` parameter (`capture`, or `log` when no capture arrived).

    One unrecorded warm-up launch comes first, so the cargo batch is a no-op
    in every measured launch; `--no-warmup` measures the first launch too.

USAGE
    python devops/benchmarks/scenarios/host_startup.py [shared options]
        [--project DIR] [--windowed] [--profile dev|development-optimized]
        [--skip-build] [--no-warmup]

EXAMPLE USAGE
    python devops/benchmarks/scenarios/host_startup.py
    python devops/benchmarks/scenarios/host_startup.py --repetitions 10 --label baseline
    python devops/benchmarks/scenarios/host_startup.py --project devops/benchmarks/projects/ecs_performance/ecs_performance_rust --windowed
    python devops/benchmarks/pill-mark.py run host_startup --compare-to previous

--- SCRIPT ---
"""

# Standard library
import argparse
import re
import sys
from pathlib import Path
from typing import List

sys.path.insert(0, str(Path(__file__).resolve().parent))
sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "pill-mark"))

# Current package
from core import runner  # noqa: E402
from core.host_logs import STARTUP_TOKEN  # noqa: E402
from core.host_runs import (  # noqa: E402
    OPTIMIZED_DEVELOPMENT_PROFILE,
    exclusive_host,
    host_environment,
    prepare_host,
    resolve_project,
)
from core.locations import MODULES_ROOT, SCRATCH_ROOT, repository_relative  # noqa: E402
from core.metrics_export import (  # noqa: E402
    CAPTURE_CHANNELS_ENVIRONMENT_VARIABLE,
    EXPORT_ENVIRONMENT_VARIABLE,
    HOST_METRICS_CAPTURE_CHANNELS,
)
from core.processes import TimedProcess  # noqa: E402
from core.startup_timeline import (  # noqa: E402
    ENGINE_WELCOME,
    FIRST_OUTPUT,
    MODULE_LOADS,
    STARTUP_BUILD,
    Milestone,
    capture_startup_metrics,
    milestone_times,
    module_spans,
    record_capture_module_spans,
    record_capture_startup_analytics,
    record_milestones,
    record_module_spans,
    record_startup_analytics,
    startup_log_tokens,
)

# Shared devops code: the project catalogue the suites read too.
from devops.core.projects import MINIMAL_SCENE_PROJECT_ROOT  # noqa: E402

DEFAULT_PROJECT = repository_relative(MINIMAL_SCENE_PROJECT_ROOT)
# A first launch may compile the project and its modules; later ones do not.
STARTUP_TIMEOUT_SECONDS = 900.0
FIRST_FRAME_TIMEOUT_SECONDS = 120.0

FIRST_FRAME = Milestone(
    "first_frame",
    "until the first frame",
    re.compile(r"first frame presented"),
    "Renderer setup and the first presented frame (windowed hosts only).",
)
MILESTONES = [FIRST_OUTPUT, ENGINE_WELCOME, STARTUP_BUILD, MODULE_LOADS, FIRST_FRAME]


def add_arguments(parser: argparse.ArgumentParser) -> None:
    """The host startup benchmark's own options."""
    parser.add_argument("--project", default=DEFAULT_PROJECT, help=f"project directory (default: {DEFAULT_PROJECT})")
    parser.add_argument("--windowed", action="store_true", help="build with the renderer and time the first frame too")
    parser.add_argument(
        "--profile",
        default="dev",
        choices=("dev", OPTIMIZED_DEVELOPMENT_PROFILE),
        help="cargo profile of the host and its modules (default: dev)",
    )
    parser.add_argument("--skip-build", action="store_true", help="launch the existing binary without building it")
    parser.add_argument("--no-warmup", action="store_true", help="measure the first launch too")


def run(context: runner.BenchmarkContext) -> None:
    """Launches the host `repetitions` times (plus a warm-up) and records each startup."""
    arguments = context.arguments
    recorder = context.recorder
    project = resolve_project(arguments.project)
    features = ("--features", "rendering") if arguments.windowed else ()
    recorder.parameter("project", repository_relative(project))
    recorder.parameter("windowed", arguments.windowed)
    recorder.parameter("profile", arguments.profile)
    recorder.parameter("warmup", not arguments.no_warmup)
    recorder.note("Times are line arrival times on the benchmark's clock, from the process spawn.")

    with exclusive_host():
        binary = prepare_host(
            context,
            "pill_standalone",
            features,
            arguments.profile,
            arguments.skip_build,
            build_step="building the host",
        )
        capture_path = SCRATCH_ROOT / "host_startup" / "capture.jsonl"
        capture_path.parent.mkdir(parents=True, exist_ok=True)
        environment = host_environment(
            project,
            extra={
                EXPORT_ENVIRONMENT_VARIABLE: str(capture_path),
                CAPTURE_CHANNELS_ENVIRONMENT_VARIABLE: HOST_METRICS_CAPTURE_CHANNELS,
            },
        )
        captured_launches: List[bool] = []

        # Each launch runs until the project loop (and the first frame), then stops.
        for _launch_index, is_warmup, repetition in runner.warmup_launches(context, not arguments.no_warmup):
            capture_path.unlink(missing_ok=True)
            with TimedProcess([str(binary)], MODULES_ROOT, environment, echo=context.verbose) as process:
                loop_line = process.wait_for(
                    STARTUP_TOKEN, context.timeout(STARTUP_TIMEOUT_SECONDS), description="the project loop"
                )
                if arguments.windowed:
                    process.wait_for(
                        FIRST_FRAME.pattern,
                        context.timeout(FIRST_FRAME_TIMEOUT_SECONDS),
                        start_index=loop_line.index,
                        description="the first presented frame",
                    )
                lines = process.lines()
            if is_warmup:
                context.log(f"  [warm-up] spawn to project loop {loop_line.milliseconds:.0f} ms (not recorded)")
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
                total_identifier="spawn_to_ready",
                total_label="spawn to ready",
                phase_values=capture["phases"] if capture else None,
            )
            # A headless host presents no frame, so only its own phases are expected.
            expected = MILESTONES if arguments.windowed else [m for m in MILESTONES if m is not FIRST_FRAME]
            context.check_log_tokens(lines, startup_log_tokens(expected))
            if capture:
                captured_launches.append(True)
                record_capture_module_spans(recorder, capture["modules"])
                record_capture_startup_analytics(recorder, capture, lines)
            else:
                captured_launches.append(False)
                record_module_spans(recorder, module_spans(lines))
                record_startup_analytics(recorder, lines)
            context.progress(repetition, f"spawn to project loop {loop_line.milliseconds:.0f} ms")
        recorder.parameter("timing_source", "capture" if any(captured_launches) else "log")


DEFINITION = runner.BenchmarkDefinition(
    name="host_startup",
    title="Host startup",
    description=(
        "Spawn to the project loop of the development host, phase by phase and module by module."
    ),
    run=run,
    add_arguments=add_arguments,
    default_repetitions=5,
    example_usage=(
        "python devops/benchmarks/scenarios/host_startup.py",
        "python devops/benchmarks/scenarios/host_startup.py --project devops/benchmarks/projects/ecs_performance/ecs_performance_rust --windowed",
    ),
)


if __name__ == "__main__":
    sys.exit(runner.main(DEFINITION))
