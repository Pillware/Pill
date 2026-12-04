#!/usr/bin/env python3
"""
Pill Lab benchmark: how long the development host takes to start a project.

REQUIREMENTS
  - Python 3.8+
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
    startup says which module and which step.

    One unrecorded warm-up launch comes first, so the cargo batch is a no-op
    in every measured launch; `--no-warmup` measures the first launch too.

USAGE
    python devops/benchmarks/bench_host_startup.py [shared options]
        [--project DIR] [--windowed] [--profile dev|development-optimized]
        [--skip-build] [--no-warmup]

EXAMPLE USAGE
    python devops/benchmarks/bench_host_startup.py
    python devops/benchmarks/bench_host_startup.py --repetitions 10 --label baseline
    python devops/benchmarks/bench_host_startup.py --project devops/benchmarks/projects/ecs_performance/ecs_performance_rust --windowed
    python devops/benchmarks/pill_lab.py run host_startup --compare-to previous

--- SCRIPT ---
"""

# Standard library
import argparse
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

# Current package
from benchmark_framework import runner  # noqa: E402
from benchmark_framework.host_logs import (  # noqa: E402
    ANALYTICS_HEADING_TOKEN,
    STARTUP_TOKEN,
    parse_startup_analytics,
)
from benchmark_framework.host_runs import (  # noqa: E402
    OPTIMIZED_DEVELOPMENT_PROFILE,
    build_package,
    cargo_binary,
    exclusive_host,
    host_environment,
    resolve_project,
)
from benchmark_framework.locations import MODULES_ROOT, repository_relative  # noqa: E402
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
        if arguments.skip_build:
            binary = cargo_binary("pill_standalone", arguments.profile)
            if not binary.is_file():
                raise BenchmarkFailure(f"--skip-build: {repository_relative(binary)} does not exist")
        else:
            context.step("building the host")
            binary = build_package("pill_standalone", features, arguments.profile, echo=context.verbose)
        environment = host_environment(project)
        launch_count = context.repetitions + (0 if arguments.no_warmup else 1)

        # Each launch runs until the project loop (and the first frame), then stops.
        for launch_index in range(launch_count):
            is_warmup = launch_index == 0 and not arguments.no_warmup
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

            repetition = launch_index if not arguments.no_warmup else launch_index + 1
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
            )
            # A headless host presents no frame, so only its own phases are expected.
            expected = MILESTONES if arguments.windowed else [m for m in MILESTONES if m is not FIRST_FRAME]
            context.check_log_tokens(lines, startup_log_tokens(expected))
            record_module_spans(recorder, module_spans(lines))
            heading_indices = [
                position for position, line in enumerate(lines) if ANALYTICS_HEADING_TOKEN in line.text
            ]
            if heading_indices:
                following = [line.text for line in lines[heading_indices[0] + 1:]]
                record_host_analytics(recorder, parse_startup_analytics(following))
            context.progress(repetition, f"spawn to project loop {loop_line.milliseconds:.0f} ms")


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
        "python devops/benchmarks/bench_host_startup.py",
        "python devops/benchmarks/bench_host_startup.py --project devops/benchmarks/projects/ecs_performance/ecs_performance_rust --windowed",
    ),
)


if __name__ == "__main__":
    sys.exit(runner.main(DEFINITION))
