#!/usr/bin/env python3
"""
PillMark benchmark: a camera ride over the open world project, recorded as a capture.

REQUIREMENTS
  - Python 3.11+
  - The Rust toolchain on PATH (the host is built before it is measured)
  - A desktop session and a GPU, unless `--headless`

DESCRIPTION
    Launches the development host on the `open_world` benchmark project, whose
    camera rides a spline from one end to the other at a rate the benchmark
    sets, and records the ride as a **capture**: the engine's pill-capture
    version 2 file, with the scopes channel included when `--scopes` is on.

    A capture is frames, not a format of its own. The project contributes one
    metric - `open_world.rail.progress`, the camera's place on the rail, one
    sample per frame - and the engine contributes the frame time, the per-system
    times, gauges and, with `--scopes`, one span per scope. The frame time and the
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
    names them. `--scopes` is off by default: the scopes channel is about 16 KB
    per frame, so a 30 s ride at 60 fps is a 30 MB file, while the frame metrics
    of the same ride are well under a megabyte. `--render-graph` adds the
    render graph detail channel to the windowed capture, so each stable graph
    version carries a full per-pass record beside the structure records.

    The host is built with the renderer unless `--headless` is passed, and is
    started with an uncapped present mode (`PILL__ENGINE__PRESENT_MODE=immediate`)
    so a frame is the work and not the display's refresh. A windowed run also
    names `gpu_pass_times` in `PILL_PROFILING_CHANNELS`, so the renderer records
    every pass's GPU time as a per-frame series beside the frame time. The capture
    export needs no profiling feature; only `--scopes` builds with `profiling`,
    and every run records that build as the `profiling_feature` parameter so a
    comparison across builds is flagged. Hot reload watchers are off, so nothing
    polls the disk while frames are measured. The live stream is off: a
    benchmark file is the durable form.

    With `--isolated-host`, the benchmark mirrors the engine workspace and the
    project to `local/pill-mark/isolated_host/`, builds `pill_standalone` there
    and launches that private host. It neither takes the machine host lock nor
    clears other hosts, so a developer's running host or editor is left alone.
    The private workspace keeps its `target` directory between runs; the first
    isolated run builds cold.

USAGE
    python devops/benchmarks/scenarios/flythrough.py [shared options]
        [--project DIR] [--ride-seconds S] [--profile dev|development-optimized]
        [--headless] [--scopes] [--render-graph] [--skip-build] [--isolated-host]
        [--no-warmup]

EXAMPLE USAGE
    python devops/benchmarks/scenarios/flythrough.py
    python devops/benchmarks/scenarios/flythrough.py --isolated-host
    python devops/benchmarks/scenarios/flythrough.py --ride-seconds 12 --repetitions 6
    python devops/benchmarks/scenarios/flythrough.py --scopes --repetitions 2
    python devops/benchmarks/scenarios/flythrough.py --render-graph --repetitions 2
    python devops/benchmarks/pill-mark.py run flythrough --compare-to previous

--- SCRIPT ---
"""

# Standard library
import argparse
import sys
from pathlib import Path
from typing import List, Tuple

sys.path.insert(0, str(Path(__file__).resolve().parent))
sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "pill-mark"))

# Current package
from core import runner  # noqa: E402
from core.host_logs import STARTUP_TOKEN  # noqa: E402
from core.host_runs import (  # noqa: E402
    OPTIMIZED_DEVELOPMENT_PROFILE,
    exclusive_host,
    host_environment,
    isolated_host,
    prepare_host,
    resolve_project,
)
from core.locations import MODULES_ROOT, repository_relative  # noqa: E402
from core.metrics_export import (  # noqa: E402
    PROFILING_CHANNELS_ENVIRONMENT_VARIABLE,
    PROFILING_OUTPUT_FILE_ENVIRONMENT_VARIABLE,
    FRAME_CAPTURE_CHANNELS,
    FRAME_TIME_METRIC,
    SCOPE_CAPTURE_CHANNELS,
    MetricsExportReader,
    add_render_graph_detail_channel,
)
from core.processes import BenchmarkFailure, TimedProcess  # noqa: E402
from core.statistics import median, percentile_of_sorted  # noqa: E402

# Shared devops code: the project catalogue the suites read too.
from devops.core.projects import OPEN_WORLD_PROJECT_ROOT  # noqa: E402

DEFAULT_PROJECT = repository_relative(OPEN_WORLD_PROJECT_ROOT)
DEFAULT_RIDE_SECONDS = 30.0
# The project's place on the rail.
PROGRESS_METRIC = "open_world.rail.progress"
# The project's line for the frame that reaches the end of the rail.
RIDE_COMPLETE_TOKEN = "[open_world] rail complete"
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
        "--scopes",
        action="store_true",
        help="also record every scope as a span (about 16 KB per frame)",
    )
    parser.add_argument(
        "--render-graph",
        action="store_true",
        help="also capture full per-pass render graph detail records (windowed runs only)",
    )
    parser.add_argument("--skip-build", action="store_true", help="launch the existing binary without building it")
    parser.add_argument(
        "--isolated-host",
        action="store_true",
        help=(
            "build and launch a private copy of the engine workspace and standalone host "
            "(local/pill-mark/isolated_host), without waiting for or clearing other hosts"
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
            "was the capture export active for the host?"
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
    if arguments.render_graph and arguments.headless:
        raise BenchmarkFailure("--render-graph needs a windowed run; remove --headless")
    host_features: List[str] = ["rendering"] if windowed else []
    if arguments.scopes:
        host_features.append("profiling")
    features = ("--features", ",".join(host_features)) if host_features else ()
    selected_channels = (
        SCOPE_CAPTURE_CHANNELS if arguments.scopes else FRAME_CAPTURE_CHANNELS if windowed else None
    )
    if arguments.render_graph and selected_channels is not None:
        selected_channels = add_render_graph_detail_channel(selected_channels)
    recorder.parameter("project", repository_relative(project))
    recorder.parameter("ride_seconds", ride_seconds)
    recorder.parameter("windowed", windowed)
    recorder.parameter("scopes", arguments.scopes)
    recorder.parameter("render_graph", arguments.render_graph)
    recorder.parameter("profile", arguments.profile)
    recorder.parameter("isolated_host", arguments.isolated_host)
    recorder.parameter("profiling_feature", "on" if arguments.scopes else "off")
    recorder.parameter("warmup", not arguments.no_warmup)
    recorder.note(
        "The capture is the engine's pill-capture version 2 file: one frame time and one rail progress "
        "sample per frame, with the scopes channel in the same file when --scopes is on. Capture export "
        "needs no profiling feature; --scopes builds the host with the profiling feature."
    )

    with isolated_host(project) if arguments.isolated_host else exclusive_host() as host_workspace:
        modules_root = host_workspace.modules_root if host_workspace is not None else MODULES_ROOT
        host_project = host_workspace.project_root if host_workspace is not None else project
        binary = prepare_host(
            context,
            "pill_standalone",
            features,
            arguments.profile,
            arguments.skip_build,
            modules_root=host_workspace.modules_root if arguments.isolated_host else None,
            build_step="building the host",
        )

        output_directory = context.output_directory()
        capture_files: List[str] = []
        for launch_index, is_warmup, repetition in runner.warmup_launches(context, not arguments.no_warmup):
            metrics_path = output_directory / f"ride_{launch_index + 1}.metrics.jsonl"
            extra = {
                PROFILING_OUTPUT_FILE_ENVIRONMENT_VARIABLE: str(metrics_path),
                "OPEN_WORLD_RIDE_SECONDS": f"{ride_seconds:.3}",
            }
            if selected_channels is not None:
                extra[PROFILING_CHANNELS_ENVIRONMENT_VARIABLE] = selected_channels
            if windowed:
                # Uncapped, so a frame is the work rather than the display's refresh.
                extra["PILL__ENGINE__PRESENT_MODE"] = "immediate"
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
                continue
            summary = _record_ride(context, frame_times)
            context.progress(repetition, summary)
            capture_files.append(metrics_path.name)

    recorder.attach(
        "capture",
        {
            "files": capture_files,
            "scopes": arguments.scopes,
            "profiling_channels": selected_channels,
            "frame_time_metric": FRAME_TIME_METRIC,
            "progress_metric": PROGRESS_METRIC,
            "reads": (
                "One capture per recorded ride in this run's folder; with --scopes the scopes channel is in the "
                "same pill-capture version 2 file. The frame time, the rail progress and - in a windowed run - "
                "every GPU pass's time are per-frame series naming the frame they belong to."
            ),
        },
    )


DEFINITION = runner.BenchmarkDefinition(
    name="flythrough",
    title="Flythrough",
    description=(
        "A camera ride over the open world project, recorded as a capture of metrics "
        "and, optionally, the `scopes` channel."
    ),
    run=run,
    add_arguments=add_arguments,
    default_repetitions=5,
    example_usage=(
        "python devops/benchmarks/scenarios/flythrough.py",
        "python devops/benchmarks/scenarios/flythrough.py --isolated-host",
        "python devops/benchmarks/scenarios/flythrough.py --ride-seconds 12 --repetitions 6",
        "python devops/benchmarks/scenarios/flythrough.py --scopes --repetitions 2",
    ),
)


if __name__ == "__main__":
    sys.exit(runner.main(DEFINITION))
