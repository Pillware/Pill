#!/usr/bin/env python3
"""
PillMark benchmark: a fresh checkout's wait, from no build at all to a running editor.

REQUIREMENTS
  - Python 3.11+
  - Windows (the editor's platform), the Rust toolchain on PATH
  - Free disk space for one more build of the editor and its modules: the
    existing build is moved aside, not deleted

DESCRIPTION
    Measures what a person waits for after a clean checkout, `cargo clean` or
    a toolchain update. Every repetition starts with no build at all:

      1. `modules/target/<profile>` and `modules/target/hot` (the host's module
         build tree) are set aside - renamed, never deleted - so the build
         starts cold and the person's own build comes back afterwards
      2. the frontend builds: `cargo build -p pill_editor --timings`
         (`--frontend standalone`: `pill_standalone`, `--windowed` adds
         `rendering`)
      3. the frontend opens the project once, with `PILL_CARGO_TIMINGS=1`, so
         every cargo build the host starts writes a timings report too: the
         startup batch that compiles every module and the project into the
         host's own build tree, and the renderer module after it
      4. the editor runs to its first frame and quits through the scripted
         channel (the standalone host runs to its project loop, or its first
         frame with `--windowed`, and is stopped)

    and records:

      clean to ready            the frontend build plus the launch to its first
                                frame (or project loop): the whole wait
      frontend build            cargo's wall time, summed unit time split into
                                modules, engine crates and external crates,
                                every module and engine unit, the slowest
                                external crates, and the critical path
      every host build          the same for each build the host started
                                during the launch, from its own timings report:
                                the startup batch (every module's compile) and
                                any module built after it
      startup phases            spawn, engine start, startup batch, module
                                loads, renderer, GPU and surface, window, first
                                frame - the editor startup benchmark's phases
      module timings            each module's build step, registration and
                                watchers, from the host's lines
      shader cook               the host cooking the project's shader sources
      host analytics            the host's own per-module table

    Each report cargo wrote is copied beside the run's measurement, to
    `<store>/development_clean_build_and_launch/<run id>/repetition_<n>/`
    (`--measurements-dir` moves the store), and named in the run's
    attachments, together with every unit and the critical path of each build.

    The editor's state files go to a sandboxed LOCALAPPDATA that is empty for
    every repetition, so each launch is a new user's first start.

USAGE
    python devops/benchmarks/scenarios/development_clean_build_and_launch.py [shared options]
        [--frontend editor|standalone] [--windowed] [--project DIR]
        [--profile dev|development-optimized] [--settle-seconds S]

EXAMPLE USAGE
    python devops/benchmarks/scenarios/development_clean_build_and_launch.py
    python devops/benchmarks/scenarios/development_clean_build_and_launch.py --repetitions 5 --label before
    python devops/benchmarks/scenarios/development_clean_build_and_launch.py --frontend standalone --windowed
    python devops/benchmarks/pill-mark.py run development_clean_build_and_launch --compare-to previous

--- SCRIPT ---
"""

# Standard library
import argparse
import re
import sys
import time
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple

sys.path.insert(0, str(Path(__file__).resolve().parent))
sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "pill-mark"))

# Current package
from editor_startup import (  # noqa: E402
    FIRST_FRAME_PATTERN,
    editor_environment,
    launch_editor,
    reset_editor_sandbox,
)
from editor_startup import MILESTONES as EDITOR_MILESTONES  # noqa: E402
from host_startup import FIRST_FRAME as HOST_FIRST_FRAME  # noqa: E402
from host_startup import MILESTONES as HOST_MILESTONES  # noqa: E402
from core import runner  # noqa: E402
from core.build_caches import ColdBuildDirectories  # noqa: E402
from core.cargo_timings import (  # noqa: E402
    CrateCatalogue,
    TimingsReport,
    metric_safe,
    read_report,
    record_and_describe,
    reports_written_since,
)
from core.host_logs import STARTUP_TOKEN  # noqa: E402
from core.host_runs import (  # noqa: E402
    OPTIMIZED_DEVELOPMENT_PROFILE,
    PROFILE_DIRECTORIES,
    cargo_binary,
    exclusive_host,
    host_environment,
    resolve_project,
    run_cargo,
)
from core.locations import MODULES_ROOT, SCRATCH_ROOT, repository_relative  # noqa: E402
from core.metrics_export import (  # noqa: E402
    PROFILING_CHANNELS_ENVIRONMENT_VARIABLE,
    PROFILING_OUTPUT_FILE_ENVIRONMENT_VARIABLE,
    HOST_METRICS_CAPTURE_CHANNELS,
)
from core.processes import BenchmarkFailure, TimedLine, TimedProcess  # noqa: E402
from core.startup_timeline import (  # noqa: E402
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

BENCHMARK_NAME = "development_clean_build_and_launch"
# Shared devops code: the project catalogue the suites read too.
from devops.core.projects import MINIMAL_SCENE_PROJECT_ROOT  # noqa: E402

DEFAULT_PROJECT = repository_relative(MINIMAL_SCENE_PROJECT_ROOT)
FRONTEND_PACKAGES = {"editor": "pill_editor", "standalone": "pill_standalone"}
TARGET_ROOT = MODULES_ROOT / "target"
# The host's private module build tree; cargo writes its reports beside it.
HOST_BUILD_ROOT = TARGET_ROOT / "hot"
HOST_TIMINGS_DIRECTORY = HOST_BUILD_ROOT / "build" / "cargo-timings"
# Where `cargo build` run in `modules/` writes its timings reports.
FRONTEND_TIMINGS_DIRECTORY = TARGET_ROOT / "cargo-timings"
# The host passes `--timings` to every cargo build it starts while this is set.
CARGO_TIMINGS_VARIABLE = "PILL_CARGO_TIMINGS"

BUILD_TIMEOUT_SECONDS = 3600.0
# A cold launch compiles every module and the project before its first frame.
READY_TIMEOUT_SECONDS = 2400.0
SHUTDOWN_TIMEOUT_SECONDS = 300.0
# The editor quits by itself after this long, so a benchmark that dies never
# leaves an editor behind.
EDITOR_SAFETY_SECONDS = 3600

SHADER_COOK_PATTERN = re.compile(r"cooked the project's shader sources.*?cook_ms=(\d+)")
STARTUP_BATCH_PATTERN = re.compile(r"building every module in one cargo invocation.*?modules=(\d+)")


def add_arguments(parser: argparse.ArgumentParser) -> None:
    """The clean build benchmark's own options."""
    parser.add_argument(
        "--frontend",
        default="editor",
        choices=sorted(FRONTEND_PACKAGES),
        help="what is built and opened: the editor (default) or the development host",
    )
    parser.add_argument(
        "--windowed",
        action="store_true",
        help="standalone only: build with the renderer and wait for the first frame",
    )
    parser.add_argument("--project", default=DEFAULT_PROJECT, help=f"project directory (default: {DEFAULT_PROJECT})")
    parser.add_argument(
        "--profile",
        default="dev",
        choices=("dev", OPTIMIZED_DEVELOPMENT_PROFILE),
        help="cargo profile of the frontend and its modules (default: dev)",
    )
    parser.add_argument(
        "--settle-seconds",
        type=float,
        default=1.0,
        help="editor only: how long it runs after its first frame before it is asked to quit (default: 1)",
    )


def _host_build_identifier(report: TimingsReport, position: int, used: Dict[str, int]) -> Tuple[str, str]:
    """A stable `(metric id, label)` for one build the host started during the launch.

    The startup batch selects several packages (or the project wrapper); any
    later build selects one module's wrapper, which names it.
    """
    packages = report.target_packages()
    is_batch = len(packages) != 1 or any(package.startswith("host_project_") for package in packages)
    if is_batch and position == 0:
        identifier, label = "host_startup_batch", "host startup batch"
    else:
        module = packages[0] if len(packages) == 1 else "build"
        for prefix in ("host_module_", "host_project_"):
            module = module[len(prefix):] if module.startswith(prefix) else module
        identifier, label = f"host_build_{metric_safe(module)}", f"host build of {module}"
    # The same module built twice in one launch keeps its builds apart.
    used[identifier] = used.get(identifier, 0) + 1
    if used[identifier] > 1:
        identifier, label = f"{identifier}_{used[identifier]}", f"{label} ({used[identifier]})"
    return identifier, label


def _record_launch_lines(recorder, lines: List[TimedLine], capture: Optional[Dict[str, Any]] = None) -> None:
    """The shader cook, the startup batch's size and the host's analytics table."""
    for line in lines:
        cook = SHADER_COOK_PATTERN.search(line.text)
        if cook:
            recorder.add_sample(
                "startup.shader_cook",
                float(cook.group(1)),
                label="cooking the project's shader sources",
                unit="ms",
                better="lower",
                group="Other startup work",
                description="The host's own `cook_ms` for the project's shader tree, part of the engine start.",
            )
        batch = STARTUP_BATCH_PATTERN.search(line.text)
        if batch:
            recorder.add_sample(
                "startup.batch_packages",
                float(batch.group(1)),
                label="packages in the startup batch",
                unit="count",
                better=None,
                group="Other startup work",
                description="How many modules, project and editor crates the startup batch compiled.",
            )
    if capture:
        record_capture_startup_analytics(recorder, capture, lines)
    else:
        record_startup_analytics(recorder, lines)


def _launch(
    context: runner.BenchmarkContext,
    binary: Path,
    project: Path,
    scratch: Path,
) -> Tuple[List[TimedLine], Optional[Dict[str, Any]]]:
    """Opens the frontend once on the cold module tree; returns its lines and capture metrics."""
    arguments = context.arguments
    capture_path = scratch / "capture.jsonl"
    capture_path.unlink(missing_ok=True)
    extra_environment = {
        CARGO_TIMINGS_VARIABLE: "1",
        PROFILING_OUTPUT_FILE_ENVIRONMENT_VARIABLE: str(capture_path),
        PROFILING_CHANNELS_ENVIRONMENT_VARIABLE: HOST_METRICS_CAPTURE_CHANNELS,
    }
    if arguments.frontend == "editor":
        # A fresh sandbox per repetition: every launch is a first start.
        sandbox, commands_path = reset_editor_sandbox(scratch)
        environment = editor_environment(
            project,
            sandbox,
            commands_path,
            safety_seconds=EDITOR_SAFETY_SECONDS,
            extra=extra_environment,
        )

        def wait_for_first_frame(process: TimedProcess) -> Tuple[TimedLine, object]:
            line = process.wait_for(
                FIRST_FRAME_PATTERN,
                context.timeout(READY_TIMEOUT_SECONDS),
                description="the editor's first frame",
            )
            return line, None

        # The quit is asked for once the startup's tail has settled, and the
        # exit waited for, so the host's builds are over before the clean.
        launch = launch_editor(
            context,
            binary,
            environment,
            commands_path,
            wait_for_first_frame,
            arguments.settle_seconds,
            "# PillMark clean build\n",
            shutdown_timeout_seconds=SHUTDOWN_TIMEOUT_SECONDS,
        )
        return launch.lines, capture_startup_metrics(capture_path)
    environment = host_environment(project, extra=extra_environment)

    with TimedProcess([str(binary)], MODULES_ROOT, environment, echo=context.verbose) as process:
        loop_line = process.wait_for(
            STARTUP_TOKEN, context.timeout(READY_TIMEOUT_SECONDS), description="the project loop"
        )
        if arguments.windowed:
            process.wait_for(
                HOST_FIRST_FRAME.pattern,
                context.timeout(READY_TIMEOUT_SECONDS),
                start_index=loop_line.index,
                description="the first presented frame",
            )
        lines = process.lines()
    return lines, capture_startup_metrics(capture_path)


def run(context: runner.BenchmarkContext) -> None:
    """Builds and opens the frontend from nothing, `repetitions` times."""
    arguments = context.arguments
    recorder = context.recorder
    if arguments.windowed and arguments.frontend != "standalone":
        raise BenchmarkFailure("--windowed applies to --frontend standalone; the editor always draws")
    project = resolve_project(arguments.project)
    package = FRONTEND_PACKAGES[arguments.frontend]
    feature_arguments = ["--features", "rendering"] if arguments.windowed else []
    profile_arguments = [] if arguments.profile == "dev" else ["--profile", arguments.profile]
    profile_directory = TARGET_ROOT / PROFILE_DIRECTORIES.get(arguments.profile, arguments.profile)
    is_editor = arguments.frontend == "editor"
    milestones = EDITOR_MILESTONES if is_editor else HOST_MILESTONES
    ready_label = "first frame" if is_editor or arguments.windowed else "project loop"

    captured_launches: List[bool] = []
    recorder.parameter("project", repository_relative(project))
    recorder.parameter("frontend", arguments.frontend)
    recorder.parameter("package", package)
    recorder.parameter("windowed", arguments.windowed)
    recorder.parameter("profile", arguments.profile)
    recorder.note(
        f"Every repetition builds from nothing: {repository_relative(profile_directory)} and "
        f"{repository_relative(HOST_BUILD_ROOT)} are set aside before it and restored after the run."
    )
    recorder.note("Unit times are cargo's own (--timings); summed unit time is work done, not wall time.")
    recorder.metric(
        "clean_to_ready",
        f"clean build to {ready_label}",
        group="Totals",
        description=f"The frontend's cold build plus its first launch, up to its {ready_label}: the whole wait.",
    )

    # The editor's sandbox is scratch; the copied reports belong to the run.
    scratch = SCRATCH_ROOT / BENCHMARK_NAME
    report_root = context.output_directory()
    recorder.parameter("reports", repository_relative(report_root))
    binary = cargo_binary(package, arguments.profile)

    with exclusive_host(), ColdBuildDirectories([profile_directory, HOST_BUILD_ROOT], context.log) as cold_directories:
        # The crate catalogue reads the workspace once; generated wrappers are
        # recognized by name, so it need not wait for the host to write them.
        catalogue = CrateCatalogue.for_project(project)
        for repetition in range(1, context.repetitions + 1):
            cold_directories.clear()
            report_directory = report_root / f"repetition_{repetition}"

            context.step(f"building {package} from nothing")
            build_started_epoch = time.time()
            build_milliseconds = run_cargo(
                ["build", "-p", package, *feature_arguments, *profile_arguments, "--timings"],
                f"{package} (cold)",
                context.timeout(BUILD_TIMEOUT_SECONDS),
                echo=context.verbose,
            )
            frontend_reports = reports_written_since(FRONTEND_TIMINGS_DIRECTORY, build_started_epoch)
            if not frontend_reports:
                raise BenchmarkFailure(f"cargo wrote no timings report into {repository_relative(FRONTEND_TIMINGS_DIRECTORY)}")
            record_and_describe(
                context.recorder,
                read_report(frontend_reports[-1]),
                "frontend_build",
                f"{package} build",
                catalogue,
                report_directory,
                measured_wall_milliseconds=build_milliseconds,
                log=context.log,
            )
            if not binary.is_file():
                raise BenchmarkFailure(f"the build reported success but {repository_relative(binary)} is missing")

            context.step(f"opening the project with a cold module build tree ({ready_label})")
            launch_started_epoch = time.time()
            lines, capture = _launch(context, binary, project, scratch)
            captured_launches.append(capture is not None)

            # The launch's phases, then everything around them.
            times = milestone_times(lines, milestones)
            record_milestones(
                recorder,
                milestones,
                times,
                group="Startup phases",
                breakdown_identifier="startup_phases",
                breakdown_label="First launch phases",
                total_identifier="spawn_to_ready",
                total_label=f"spawn to {ready_label}",
                phase_values=capture["phases"] if capture else None,
            )
            if not times:
                raise BenchmarkFailure("the launch printed none of the startup milestones")
            ready_milliseconds = max(times.values())
            recorder.add_sample("clean_to_ready", build_milliseconds + ready_milliseconds)
            phase_identifiers = [f"phase.{milestone.identifier}" for milestone in milestones if milestone.identifier in times]
            recorder.breakdown(
                "cold_start",
                f"Clean build to {ready_label}",
                ["frontend_build.wall", *phase_identifiers],
                total_metric_identifier="clean_to_ready",
                description="The frontend's cold build, then each phase of its first launch.",
            )
            used_identifiers: Dict[str, int] = {}
            host_reports = reports_written_since(HOST_TIMINGS_DIRECTORY, launch_started_epoch)
            if not host_reports:
                recorder.note("The host wrote no timings report during a launch; its module builds are not broken down.")
            for position, report_path in enumerate(host_reports):
                report = read_report(report_path)
                identifier, label = _host_build_identifier(report, position, used_identifiers)
                record_and_describe(context.recorder, report, identifier, label, catalogue, report_directory, log=context.log)
            if capture:
                record_capture_module_timings(recorder, capture["modules"])
            else:
                record_module_timings(recorder, module_timings(lines))
            _record_launch_lines(recorder, lines, capture)
            # The lines this launch's phases and timings are read from. A headless
            # host presents no frame, so its first-frame line is only expected
            # of a posture that asks for one.
            expects_first_frame = is_editor or arguments.windowed
            context.check_log_tokens(
                lines,
                startup_log_tokens(
                    [milestone for milestone in milestones if milestone.identifier != "first_frame" or expects_first_frame]
                ),
            )
            context.progress(
                repetition,
                f"build {build_milliseconds / 1000.0:.1f} s + launch to {ready_label} "
                f"{ready_milliseconds / 1000.0:.1f} s = {(build_milliseconds + ready_milliseconds) / 1000.0:.1f} s",
            )
    recorder.parameter("timing_source", "capture" if any(captured_launches) else "log")


DEFINITION = runner.BenchmarkDefinition(
    name=BENCHMARK_NAME,
    title="Development clean build and launch",
    description=(
        "From no build at all to a running editor (or host): the cold build and the first launch, "
        "with every module's compile time."
    ),
    run=run,
    add_arguments=add_arguments,
    default_repetitions=3,
    example_usage=(
        "python devops/benchmarks/scenarios/development_clean_build_and_launch.py",
        "python devops/benchmarks/scenarios/development_clean_build_and_launch.py --frontend standalone --windowed",
    ),
)


if __name__ == "__main__":
    sys.exit(runner.main(DEFINITION))
