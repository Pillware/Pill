#!/usr/bin/env python3
"""
Pill Lab benchmark: a camera ride over the open world project, recorded as a capture.

REQUIREMENTS
  - Python 3.8+
  - The Rust toolchain on PATH (the host is built before it is measured)
  - A desktop session and a GPU, unless `--headless`

DESCRIPTION
    Launches the development host on the `open_world` benchmark project, whose
    camera rides a spline from one end to the other at a rate the benchmark
    sets, and records the ride as a **capture**: the engine's metrics export,
    and with `--spans` also the span stream every zone of every frame.

    A capture is frames, not a format of its own. The project contributes one
    metric - `open_world.rail.progress`, the camera's place on the rail, one
    sample per frame - and the engine contributes the frame time, the per-system
    times, gauges and, with `--spans`, one span per zone. The frame time and the
    rail progress are two per-frame series in the same file, so "frame 812 of
    the ride" is one frame in both.

    Each launch is one ride. The first is a warm-up (a cold pipeline makes the
    first pass slower) and is not recorded; then every repetition launches the
    host again and records one ride:

      frame time      mean, p50, p95, p99 and worst of the ride's frames
      frames          how many frames the ride recorded
      ride time       the ride's frames added up
      frames/second   the ride's frames over their total time
      slow frames     frames at least twice the ride's median

    The capture files stay beside the measurement, and `attachments.capture`
    names them. `--spans` is off by default: a standard-level span stream is
    about 16 KB per frame, so a 30 s ride at 60 fps is a 30 MB file, while the
    metrics export of the same ride is well under a megabyte.

    The host is built with the renderer unless `--headless` is passed, and is
    started with an uncapped present mode (`PILL_PRESENT_MODE=immediate`) so a
    frame is the work and not the display's refresh. A windowed run also turns
    GPU profiling on (`PILL_GPU_PROFILE=1`), which records every pass's GPU time
    as a per-frame series beside the frame time. Hot reload watchers are off, so
    nothing polls the disk while frames are measured. The capture stream is off:
    a benchmark file is the durable form.

    With `--isolated-host`, the benchmark mirrors the engine workspace and the
    project to `local/pill_lab/isolated_host/`, builds `pill_standalone` there
    and launches that private host. It neither takes the machine host lock nor
    clears other hosts, so a developer's running host or editor is left alone.
    The private workspace keeps its `target` directory between runs; the first
    isolated run builds cold.

USAGE
    python devops/benchmarks/bench_flythrough.py [shared options]
        [--project DIR] [--ride-seconds S] [--profile dev|development-optimized]
        [--headless] [--spans] [--skip-build] [--isolated-host] [--no-warmup]

EXAMPLE USAGE
    python devops/benchmarks/bench_flythrough.py
    python devops/benchmarks/bench_flythrough.py --isolated-host
    python devops/benchmarks/bench_flythrough.py --ride-seconds 12 --repetitions 6
    python devops/benchmarks/bench_flythrough.py --spans --repetitions 2
    python devops/benchmarks/pill_lab.py run flythrough --compare-to previous

--- SCRIPT ---
"""

# Standard library
import argparse
import sys
from pathlib import Path
from typing import List, Tuple

sys.path.insert(0, str(Path(__file__).resolve().parent))

# Current package
from benchmark_framework import runner  # noqa: E402
from benchmark_framework.host_logs import STARTUP_TOKEN  # noqa: E402
from benchmark_framework.host_runs import (  # noqa: E402
    OPTIMIZED_DEVELOPMENT_PROFILE,
    build_package,
    cargo_binary,
    exclusive_host,
    host_environment,
    isolated_host,
    resolve_project,
)
from benchmark_framework.locations import MODULES_ROOT, repository_relative  # noqa: E402
from benchmark_framework.metrics_export import MetricsExportReader  # noqa: E402
from benchmark_framework.processes import BenchmarkFailure, TimedProcess  # noqa: E402
from benchmark_framework.statistics import median, percentile_of_sorted  # noqa: E402

# Shared devops code: the project catalogue the suites read too.
from core.projects import OPEN_WORLD_PROJECT_ROOT  # noqa: E402

DEFAULT_PROJECT = repository_relative(OPEN_WORLD_PROJECT_ROOT)
DEFAULT_RIDE_SECONDS = 30.0
# The two per-frame series the ride is read from: the engine's frame time and
# the project's place on the rail.
FRAME_TIME_METRIC = "engine.frame_time_ms"
PROGRESS_METRIC = "open_world.rail.progress"
# The project's line for the frame that reaches the end of the rail.
RIDE_COMPLETE_TOKEN = "[open_world] rail complete"
# The environment the capture is recorded from; see the engine's metrics docs.
METRICS_EXPORT_VARIABLE = "PILL_METRICS_EXPORT"
SPAN_EXPORT_VARIABLE = "PILL_SPAN_EXPORT"
SCOPE_LEVEL_VARIABLE = "PILL__ENGINE__SCOPE_PROFILING__LEVEL"
SCOPE_LEVEL = "standard"
# The first launch compiles the project and its modules.
STARTUP_TIMEOUT_SECONDS = 900.0
# Long enough for a stall to be reported rather than waited out.
RIDE_TIMEOUT_MARGIN_SECONDS = 120.0
# A frame at least this many times the ride's median is a hitch.
SLOW_FRAME_FACTOR = 2.0


def add_arguments(parser: argparse.ArgumentParser) -> None:
    """The flythrough benchmark's own options."""
    parser.add_argument("--project", default=DEFAULT_PROJECT, help=f"project directory (default: {DEFAULT_PROJECT})")
    parser.add_argument(
        "--ride-seconds",
        type=float,
        default=DEFAULT_RIDE_SECONDS,
        help=f"how long one pass over the rail takes (default: {DEFAULT_RIDE_SECONDS:g})",
    )
    parser.add_argument(
        "--profile",
        default="dev",
        choices=("dev", OPTIMIZED_DEVELOPMENT_PROFILE),
        help="cargo profile of the host and its modules (default: dev)",
    )
    parser.add_argument("--headless", action="store_true", help="run without the renderer and measure the update only")
    parser.add_argument(
        "--spans",
        action="store_true",
        help="also record every zone as a span (about 16 KB per frame)",
    )
    parser.add_argument("--skip-build", action="store_true", help="launch the existing binary without building it")
    parser.add_argument(
        "--isolated-host",
        action="store_true",
        help=(
            "build and launch a private copy of the engine workspace and standalone host "
            "(local/pill_lab/isolated_host), without waiting for or clearing other hosts"
        ),
    )
    parser.add_argument("--no-warmup", action="store_true", help="record the first ride too")


def _ride_frames(window) -> Tuple[List[float], List[float]]:
    """The ride's frame times and rail progress, aligned by frame and trimmed.

    Both series record one sample per frame, and each sample names its frame,
    so the two join on the frame number rather than on their order. The settle
    frames at the start (progress still 0) are dropped, and the ride ends at the
    frame that reports progress 1.
    """
    frame_times = window.histogram_by_frame(FRAME_TIME_METRIC)
    progress = window.histogram_by_frame(PROGRESS_METRIC)
    if not frame_times or not progress:
        raise BenchmarkFailure(
            f"the capture holds no {FRAME_TIME_METRIC} or {PROGRESS_METRIC} samples; "
            "is the host built with the `metrics` feature?"
        )
    shared = sorted(set(frame_times) & set(progress))
    if not shared:
        raise BenchmarkFailure(
            f"{FRAME_TIME_METRIC} and {PROGRESS_METRIC} share no frame; "
            "the capture may have been written by a host that does not stamp frames"
        )
    times = [frame_times[frame] for frame in shared]
    positions = [progress[frame] for frame in shared]
    start = next((index for index, value in enumerate(positions) if value > 0.0), 0)
    end = next((index for index, value in enumerate(positions) if value >= 1.0), len(positions) - 1)
    if end <= start:
        raise BenchmarkFailure("the capture holds no complete ride")
    return times[start : end + 1], positions[start : end + 1]


def _record_ride(context: runner.BenchmarkContext, frame_times: List[float]) -> str:
    """Records one ride's metrics from its frames; returns the progress text."""
    frame_times.sort()
    mean = sum(frame_times) / len(frame_times)
    p99 = percentile_of_sorted(frame_times, 0.99)
    group = "Frame time (every frame of a ride)"
    for identifier, label, value, description in (
        ("frame_time", "frame time (mean)", mean, "The mean of every frame the ride recorded."),
        ("frame_time.p50", "frame time p50", percentile_of_sorted(frame_times, 0.50), "Half the ride's frames were faster."),
        ("frame_time.p95", "frame time p95", percentile_of_sorted(frame_times, 0.95), "One ride frame in twenty was slower."),
        ("frame_time.p99", "frame time p99", p99, "One ride frame in a hundred was slower: where hitches show."),
        ("frame_time.max", "worst frame", frame_times[-1], "The slowest frame of the ride."),
    ):
        context.recorder.add_sample(identifier, value, label=label, unit="ms", better="lower", group=group, description=description)
    context.recorder.add_sample(
        "frames",
        len(frame_times),
        label="frames in the ride",
        unit="count",
        better=None,
        group=group,
        description="How many frames the ride recorded; every percentile above is over these.",
    )
    context.recorder.add_sample(
        "ride_time",
        sum(frame_times) / 1000.0,
        label="ride time",
        unit="s",
        better=None,
        group=group,
        description="The ride's frames added up: how long the camera took to cross the rail.",
    )
    context.recorder.add_sample(
        "frames_per_second",
        1000.0 / mean if mean > 0.0 else 0.0,
        label="frames per second",
        unit="fps",
        better="higher",
        group=group,
        description="The ride's frames over their total time.",
    )
    median_frame = median(frame_times)
    slow_frames = sum(1 for value in frame_times if value >= median_frame * SLOW_FRAME_FACTOR)
    context.recorder.add_sample(
        "slow_frames",
        float(slow_frames),
        label="slow frames",
        unit="count",
        better="lower",
        group=group,
        description=f"Frames at least {SLOW_FRAME_FACTOR:g} times the ride's median: the hitches the capture localises.",
    )
    return f"{len(frame_times)} frames, mean {mean:.2f} ms, p99 {p99:.2f} ms, worst {frame_times[-1]:.2f} ms"


def run(context: runner.BenchmarkContext) -> None:
    """Launches the host once per ride (plus a warm-up) and records each ride."""
    arguments = context.arguments
    recorder = context.recorder
    project = resolve_project(arguments.project)
    ride_seconds = float(arguments.ride_seconds)
    if ride_seconds <= 0.0:
        raise BenchmarkFailure("--ride-seconds must be greater than zero")
    windowed = not arguments.headless
    features = ("--features", "rendering,metrics" if windowed else "metrics")
    recorder.parameter("project", repository_relative(project))
    recorder.parameter("ride_seconds", ride_seconds)
    recorder.parameter("windowed", windowed)
    recorder.parameter("spans", arguments.spans)
    recorder.parameter("profile", arguments.profile)
    recorder.parameter("isolated_host", arguments.isolated_host)
    recorder.parameter("warmup", not arguments.no_warmup)
    recorder.note(
        "The capture is the engine's metrics export: one frame time and one rail progress sample per frame, "
        "with the zone spans beside it when --spans is on."
    )

    with isolated_host(project) if arguments.isolated_host else exclusive_host() as host_workspace:
        modules_root = host_workspace.modules_root if host_workspace is not None else MODULES_ROOT
        host_project = host_workspace.project_root if host_workspace is not None else project
        if arguments.skip_build:
            binary = cargo_binary("pill_standalone", arguments.profile, modules_root)
            if not binary.is_file():
                raise BenchmarkFailure(f"--skip-build: {repository_relative(binary)} does not exist")
        else:
            context.step("building the host")
            binary = build_package(
                "pill_standalone",
                features,
                arguments.profile,
                echo=context.verbose,
                workspace_root=modules_root if arguments.isolated_host else None,
            )

        output_directory = context.output_directory()
        capture_files: List[str] = []
        launch_count = context.repetitions + (0 if arguments.no_warmup else 1)
        for launch_index in range(launch_count):
            is_warmup = launch_index == 0 and not arguments.no_warmup
            metrics_path = output_directory / f"ride_{launch_index + 1}.metrics.jsonl"
            spans_path = output_directory / f"ride_{launch_index + 1}.spans.jsonl"
            extra = {
                METRICS_EXPORT_VARIABLE: str(metrics_path),
                "OPEN_WORLD_RIDE_SECONDS": f"{ride_seconds:.3}",
            }
            if arguments.spans:
                extra[SPAN_EXPORT_VARIABLE] = str(spans_path)
                extra[SCOPE_LEVEL_VARIABLE] = SCOPE_LEVEL
            if windowed:
                # Uncapped, so a frame is the work rather than the display's refresh.
                extra["PILL_PRESENT_MODE"] = "immediate"
                # Each pass's GPU time as a per-frame series beside the frame
                # time, which is what the renderer needs to record it.
                extra["PILL_GPU_PROFILE"] = "1"
            environment = host_environment(host_project, quiet=True, extra=extra)
            with TimedProcess([str(binary)], modules_root, environment, echo=context.verbose) as process:
                process.wait_for(
                    STARTUP_TOKEN,
                    context.timeout(STARTUP_TIMEOUT_SECONDS),
                    description="the project loop",
                )
                process.wait_for(
                    RIDE_COMPLETE_TOKEN,
                    context.timeout(ride_seconds * 3.0 + RIDE_TIMEOUT_MARGIN_SECONDS),
                    description="the end of the ride",
                )
            frame_times, _progress = _ride_frames(MetricsExportReader(metrics_path).read_new())
            if is_warmup:
                context.log(f"  [warm-up] {len(frame_times)} frames, not recorded")
                metrics_path.unlink(missing_ok=True)
                spans_path.unlink(missing_ok=True)
                continue
            summary = _record_ride(context, frame_times)
            context.progress(launch_index if not arguments.no_warmup else launch_index + 1, summary)
            capture_files.append(metrics_path.name)
            if arguments.spans:
                capture_files.append(spans_path.name)

    recorder.attach(
        "capture",
        {
            "files": capture_files,
            "spans": arguments.spans,
            "scope_level": SCOPE_LEVEL if arguments.spans else None,
            "frame_time_metric": FRAME_TIME_METRIC,
            "progress_metric": PROGRESS_METRIC,
            "reads": (
                "One metrics export per recorded ride (and, with --spans, one span stream beside it), in this "
                "run's folder. The frame time, the rail progress and - in a windowed run - every GPU pass's time "
                "are per-frame series in the metrics export, each naming the frame of its first value."
            ),
        },
    )


DEFINITION = runner.BenchmarkDefinition(
    name="flythrough",
    title="Flythrough",
    description=(
        "A camera ride over the open world project, recorded as a capture of metrics and, optionally, spans."
    ),
    run=run,
    add_arguments=add_arguments,
    default_repetitions=5,
    example_usage=(
        "python devops/benchmarks/bench_flythrough.py",
        "python devops/benchmarks/bench_flythrough.py --isolated-host",
        "python devops/benchmarks/bench_flythrough.py --ride-seconds 12 --repetitions 6",
        "python devops/benchmarks/bench_flythrough.py --spans --repetitions 2",
    ),
    former_names=("camera_flythrough",),
)


if __name__ == "__main__":
    sys.exit(runner.main(DEFINITION))
