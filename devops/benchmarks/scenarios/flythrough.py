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
    version 3 file, with the scopes channel included when `--scopes` is on.

    A capture is frames, not a format of its own. The project contributes one
    metric - `open_world.rail.progress`, the camera's place on the rail, one
    sample per frame - and the engine contributes the frame time, the per-system
    times, gauges and, with `--scopes`, one record per scope. The frame time and the
    rail progress are two per-frame series in the same file, so "frame 812 of
    the ride" is one frame in both.

    Each launch is one ride. The first is a warm-up (a cold pipeline makes the
    first pass slower) and is not recorded; then every repetition launches the
    host again and records one ride:

      frame time      mean, p50, p95, p99 and worst of the ride's frames
      frames          how many frames the ride recorded
      ride time       the ride's frames added up
      frames/second   the ride's frames over their total time
      slow frames     frames of 1 ms or more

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

    `--present-mode fifo` waits for the display instead, as a player sees it.
    `--profile release|release-fast` builds the shipping binary (`pill.py
    build`) with the project linked in and the settings above baked in, and
    launches it instead of the development host. A windowed run also records
    the time between submitted frames, from the first frame to the ride's end.

    With `--isolated-host`, the benchmark mirrors the engine workspace and the
    project to `local/pill-mark/isolated_host/`, builds `pill_standalone` there
    and launches that private host. It neither takes the machine host lock nor
    clears other hosts, so a developer's running host or editor is left alone.
    The private workspace keeps its `target` directory between runs; the first
    isolated run builds cold.

USAGE
    python devops/benchmarks/scenarios/flythrough.py [shared options]
        [--project DIR] [--ride-seconds S] [--profile dev|development-optimized|release|release-fast]
        [--present-mode immediate|fifo] [--headless] [--scopes] [--render-graph]
        [--skip-build] [--isolated-host] [--no-warmup]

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
import contextlib
import re
import sys
import time
from pathlib import Path
from typing import Dict, Iterator, List, Optional, Tuple

sys.path.insert(0, str(Path(__file__).resolve().parent))
sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "pill-mark"))

# Current package
from core import frame_timeline, runner  # noqa: E402
from core.host_logs import (  # noqa: E402
    FIRST_FRAME_TOKEN,
    HOT_RELOAD_FINISHED_PATTERN,
    LOAD_READY_PATTERN,
    STARTUP_TOKEN,
    UPLOADS_DRAINED_TOKEN,
    parse_hot_reload_blocks,
)
from core.host_runs import (  # noqa: E402
    OPTIMIZED_DEVELOPMENT_PROFILE,
    SHIPPING_PROFILES,
    build_shipping_binary,
    exclusive_host,
    host_environment,
    isolated_host,
    prepare_host,
    resolve_project,
    restore_shipping_bundle_stub,
    shipping_artifact,
    shipping_environment,
)
from core.locations import MODULES_ROOT, SCRATCH_ROOT, repository_relative  # noqa: E402
from core.metrics_export import (  # noqa: E402
    PROFILING_CHANNELS_ENVIRONMENT_VARIABLE,
    PROFILING_OUTPUT_FILE_ENVIRONMENT_VARIABLE,
    FRAME_CAPTURE_CHANNELS,
    FRAME_TIME_METRIC,
    SCOPE_CAPTURE_CHANNELS,
    MetricsExportReader,
    add_channels,
    add_render_graph_detail_channel,
)
from core.processes import BenchmarkFailure, TimedLine, TimedProcess  # noqa: E402
from core.statistics import percentile_of_sorted  # noqa: E402

# Shared devops code: the project catalogue the suites read too.
from devops.core.projects import OPEN_WORLD_PROJECT_ROOT  # noqa: E402
from hot_reload import EditPoint  # noqa: E402
from pills_iteration import WINDOWED_SETTINGS_OVERRIDES  # noqa: E402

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
# An engine frame this long is slow.
SLOW_FRAME_MS = 1.0
# The renderer's per-frame GPU series (`gpu_pass_times`): one per pass,
# labelled `{pass=...}`, and the frame's total.
GPU_PASS_METRIC_PREFIX = "renderer.gpu_pass_ms{pass="
GPU_TOTAL_METRIC = "renderer.gpu_ms"
# The window is shown with the first frame; its line names the frame's prepare.
FIRST_FRAME_PREPARE_PATTERN = re.compile(r"First frame: .*prepare_micros=(\d+)")
# The reload case's edit: a trailing comment in the project's `src/lib.rs`,
# toggled between two forms, so any project can be edited the same way.
RELOAD_EDIT_FILE = Path("src") / "lib.rs"
RELOAD_MARKERS = ("// pill-mark reload edit: a\n", "// pill-mark reload edit: b\n")
RELOAD_TIMEOUT_SECONDS = 300.0
# Lets the watchers come up after the first frame before the first edit.
RELOAD_SETTLE_SECONDS = 2.0
# The main-thread budget lines (`PILL_MAIN_THREAD_BUDGET_MS`): the host logs
# every loop iteration and startup step that took longer than the budget.
BUDGET_ENVIRONMENT_VARIABLE = "PILL_MAIN_THREAD_BUDGET_MS"
DEFAULT_BUDGET_MS = 16.7
OVER_BUDGET_PATTERN = re.compile(r"main thread over budget.*?ms=([0-9.]+).*?frame=(\d+)")
WINDOW_SHOWN_PATTERN = re.compile(r"[Ww]indow shown")
LOOP_PERIOD_METRIC = "engine.loop_period_ms"
# A reload's window for over-budget lines runs this long past its report.
RELOAD_BUDGET_TAIL_SECONDS = 0.5
# A reload can queue more, each with its own report (a data crate edit
# rebuilds the project, then the renderer). An edit is done once every reload
# that started after it has ended, and none starts within this long after.
RELOAD_TRIGGERED_PATTERN = re.compile(r"reload triggered")
RELOAD_ENDED_PATTERN = re.compile(rf"(?:{HOT_RELOAD_FINISHED_PATTERN.pattern})|reload failed")
RELOAD_CASCADE_SETTLE_SECONDS = 1.0
# Shipping builds, one folder per project, profile and baked settings.
SHIPPING_ARTIFACTS = SCRATCH_ROOT / "flythrough" / "artifacts"
# The renderer's time from one submitted surface frame to the next.
FRAME_INTERVAL_METRIC = "renderer.frame_interval_ms"
# The metrics read here that no channel carries: a capture that names its
# channels records them only when it names them too.
UNDECLARED_METRICS = (PROGRESS_METRIC, FRAME_INTERVAL_METRIC)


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
        choices=("dev", OPTIMIZED_DEVELOPMENT_PROFILE, *SHIPPING_PROFILES),
        help="cargo profile of the host and its modules; release and release-fast build the shipping binary (default: dev)",
    )
    parser.add_argument(
        "--present-mode",
        default="immediate",
        choices=("immediate", "fifo"),
        help="immediate draws uncapped; fifo waits for the display, as a player sees it (default: immediate)",
    )
    parser.add_argument("--headless", action="store_true", help="run without the renderer and measure the update only")
    parser.add_argument(
        "--scopes",
        action="store_true",
        help="also record every scope (about 16 KB per frame)",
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
    parser.add_argument(
        "--swap-at-s",
        type=float,
        default=0.0,
        help="Bistro only: this many seconds after the scene is in, unload every other texture and load "
        "them back 5 s later (PILL_BISTRO_SWAP_AT_S; default: 0, no swap)",
    )
    parser.add_argument(
        "--max-texture",
        type=int,
        default=0,
        help="Bistro only: halve each texture until its longer edge is at most this many texels "
        "(PILL_BISTRO_MAX_TEXTURE; default: 0, full size)",
    )
    parser.add_argument(
        "--budget-ms",
        type=float,
        default=DEFAULT_BUDGET_MS,
        help=f"the main-thread budget per loop iteration (default: {DEFAULT_BUDGET_MS:g}; 33.3 for 30 Hz)",
    )
    parser.add_argument(
        "--reload-edits",
        type=int,
        default=0,
        help="after the rides, edit the project's src/lib.rs this many times and record each hot reload (default: 0)",
    )
    parser.add_argument(
        "--reload-file",
        default=None,
        help="the file --reload-edits edits instead of the project's src/lib.rs: relative to the project, "
        "or to the repository when it starts with modules/ (a renderer or data crate source)",
    )


def _ride_frames(window) -> Tuple[List[float], List[int]]:
    """The ride's frame times and frame numbers, aligned with the rail progress and trimmed.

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
    return times[start : end + 1], shared[start : end + 1]


def _record_gpu_passes(context: runner.BenchmarkContext, window, frames: List[int]) -> None:
    """Records each GPU pass's time, and the frame's total, over the ride's frames.

    A readback lands a few frames after the frame it measured, so a sample is
    kept when the frame it was recorded in falls inside the ride.
    """
    first, last = frames[0], frames[-1]
    group = "GPU time per frame (each pass, then the total)"
    pass_metrics = [name for name in window.metric_names() if name.startswith(GPU_PASS_METRIC_PREFIX)]
    for metric in pass_metrics + [GPU_TOTAL_METRIC]:
        samples = sorted(value for frame, value in window.histogram_by_frame(metric).items() if first <= frame <= last)
        if not samples:
            continue
        name = metric[len(GPU_PASS_METRIC_PREFIX) : -1] if metric != GPU_TOTAL_METRIC else "total"
        for quantile in (50, 95):
            context.recorder.add_sample(
                f"gpu.{name}.p{quantile}",
                percentile_of_sorted(samples, quantile / 100.0),
                label=f"{name} p{quantile}",
                unit="ms",
                better="lower",
                group=group,
                description=f"GPU time of {name} per frame, from the pass's timestamp pair ({metric}).",
            )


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
    slow_frames = sum(1 for value in frame_times if value >= SLOW_FRAME_MS)
    context.recorder.add_sample(
        f"frames_over_{SLOW_FRAME_MS:g}ms",
        float(slow_frames),
        label=f"frames of {SLOW_FRAME_MS:g} ms or more",
        unit="count",
        better="lower",
        group=group,
        description=f"Engine frames of at least {SLOW_FRAME_MS:g} ms: the hitches the capture localises.",
    )
    return f"{len(frame_times)} frames, mean {mean:.2f} ms, p99 {p99:.2f} ms, worst {frame_times[-1]:.2f} ms"


def _record_startup(
    context: runner.BenchmarkContext, process: TimedProcess, project_loop: Optional[TimedLine], first_frame: Optional[TimedLine]
) -> None:
    """Records how long one launch took to reach the project loop (a development host's) and, windowed, its first frame."""
    group = "Startup (spawn to the first frame)"
    rows = []
    if project_loop is not None:
        rows.append(("startup.project_loop", "spawn to project loop", project_loop.seconds, "From spawn to the project loop: host setup, the module build check and the project's init."))
    if first_frame is not None:
        prepare = next(
            (
                int(match.group(1)) / 1_000_000.0
                for line in process.lines(0)
                for match in [FIRST_FRAME_PREPARE_PATTERN.search(line.text)]
                if match
            ),
            None,
        )
        if prepare is not None:
            rows.append(("startup.first_frame_prepare", "first frame prepare", prepare, "The renderer's prepare of the first frame: the scene's GPU upload."))
        rows.append(("startup.first_frame", "spawn to first frame", first_frame.seconds, "From spawn to the first presented frame, when the window is shown."))
    for identifier, label, seconds, description in rows:
        context.recorder.add_sample(identifier, seconds, label=label, unit="s", better="lower", group=group, description=description)


def _over_budget(
    process: TimedProcess,
    start_seconds: float = 0.0,
    end_seconds: float = float("inf"),
    before_frame: Optional[int] = None,
) -> List[float]:
    """The over-budget times, in milliseconds, the host logged between two moments,
    and before a frame when `before_frame` is given."""
    over_budget_milliseconds = []
    for line in process.lines(0):
        match = OVER_BUDGET_PATTERN.search(line.text)
        if not match or not start_seconds <= line.seconds <= end_seconds:
            continue
        if before_frame is not None and int(match.group(2)) >= before_frame:
            continue
        over_budget_milliseconds.append(float(match.group(1)))
    return over_budget_milliseconds


def _record_budget(
    context: runner.BenchmarkContext, group: str, prefix: str, label: str, over_budget_milliseconds: List[float]
) -> None:
    """Records how many main-thread steps in a window went over budget, and the longest."""
    context.recorder.add_sample(
        f"{prefix}.over_budget",
        float(len(over_budget_milliseconds)),
        label=f"{label}: iterations over budget",
        unit="count",
        better="lower",
        group=group,
        description="Loop iterations and startup steps whose main-thread time exceeded --budget-ms.",
    )
    context.recorder.add_sample(
        f"{prefix}.longest_over_budget",
        max(over_budget_milliseconds, default=0.0),
        label=f"{label}: longest over budget",
        unit="ms",
        better="lower",
        group=group,
        description="The longest main-thread step over budget; 0 when none was.",
    )


def _record_main_thread(
    context: runner.BenchmarkContext, process: TimedProcess, window, frames: List[int], budget_ms: float
) -> None:
    """Records when the window was shown and the scene was ready, the over-budget times
    before the ride's first frame, and the ride's loop periods over budget."""
    group = "Main-thread budget (startup, then the ride)"
    lines = process.lines(0)
    window_shown = next((line.seconds for line in lines if WINDOW_SHOWN_PATTERN.search(line.text)), None)
    load_ready = next((line.seconds for line in lines if LOAD_READY_PATTERN.search(line.text)), 0.0)
    scene_ready = next(
        (line.seconds for line in lines if UPLOADS_DRAINED_TOKEN in line.text and line.seconds >= load_ready),
        None,
    )
    for identifier, label, seconds, description in (
        ("startup.window_shown", "spawn to window shown", window_shown, "From spawn to the window appearing."),
        ("startup.scene_ready", "spawn to scene ready", scene_ready, "From spawn to the renderer's uploads draining after the scene loaded."),
    ):
        if seconds is not None:
            context.recorder.add_sample(identifier, seconds, label=label, unit="s", better="lower", group=group, description=description)
    _record_budget(context, group, "main.startup", "startup", _over_budget(process, before_frame=frames[0]))
    periods = window.histogram_by_frame(LOOP_PERIOD_METRIC)
    ride_periods = [periods[frame] for frame in frames if frame in periods]
    _record_budget(context, group, "main.ride", "ride", [period for period in ride_periods if period > budget_ms])


def _record_presented(context: runner.BenchmarkContext, window, frames: List[int], budget_ms: float) -> None:
    """Records the intervals between submitted surface frames, from the first one to the ride's end."""
    intervals = window.histogram_by_frame(FRAME_INTERVAL_METRIC)
    launch = [value for frame, value in intervals.items() if frame <= frames[-1]]
    ride = [intervals[frame] for frame in frames if frame in intervals]
    if not launch or not ride:
        return
    group = "Presented frames (first frame to the ride's end)"
    over = [value for value in launch if value > budget_ms]
    for identifier, label, value, unit, better, description in (
        ("presented.over_budget", "intervals over budget", float(len(over)), "count", "lower", "Submitted frames that came more than --budget-ms after the one before."),
        ("presented.longest", "longest interval", max(launch), "ms", "lower", "The longest time between two submitted frames."),
        ("presented.ride_fps", "ride frames per second", 1000.0 * len(ride) / sum(ride), "fps", "higher", "Submitted frames per second during the ride."),
    ):
        context.recorder.add_sample(identifier, value, label=label, unit=unit, better=better, group=group, description=description)


def _toggle_reload_marker(content: str) -> str:
    """Appends the reload marker comment, or swaps it for its other form."""
    first, second = RELOAD_MARKERS
    if content.endswith(first):
        return content[: -len(first)] + second
    if content.endswith(second):
        return content[: -len(second)] + first
    return content + first


def _launch_environment(host_project: Path, binary: Path, quiet: bool, extra: Dict[str, str]) -> Dict[str, str]:
    """The host's environment, with the host's folders first in dyld's search on macOS."""
    environment = host_environment(host_project, quiet=quiet, extra=extra)
    if sys.platform == "darwin":
        # dyld tells dylibs apart by path, so a module built under
        # target/hot would load a second pill_core beside the host's.
        # Searching the host's folders first resolves both by file name,
        # as Windows and Linux do, and also finds std (`$ORIGIN` rpath).
        folders = [str(binary.parent / "deps"), str(binary.parent), environment.get("DYLD_LIBRARY_PATH", "")]
        environment["DYLD_LIBRARY_PATH"] = ":".join(folder for folder in folders if folder)
    return environment


def _reload_edit_file(argument: Optional[str], modules_root: Path, host_project: Path) -> Path:
    """The file a reload edit writes: the project's src/lib.rs, or the one --reload-file names."""
    if argument is None:
        return host_project / RELOAD_EDIT_FILE
    path = Path(argument)
    if path.is_absolute():
        return path
    if path.parts and path.parts[0] == "modules":
        return modules_root.joinpath(*path.parts[1:])
    return host_project / path


def _measure_reloads(
    context: runner.BenchmarkContext,
    binary: Path,
    modules_root: Path,
    host_project: Path,
    edits: int,
    windowed: bool,
    ride_seconds: float,
    budget_ms: float,
    edit_file: Path,
) -> Tuple[Optional[Path], str]:
    """One launch with the watchers on: a warm-up edit, then `edits` recorded hot reloads.

    Returns the launch's timeline plot, or None and why there is none."""
    if not edit_file.is_file():
        raise BenchmarkFailure(f"the reload edit file does not exist: {edit_file}")
    edit_label = str(edit_file)
    for root in (host_project, modules_root.parent):
        if edit_file.is_relative_to(root):
            edit_label = edit_file.relative_to(root).as_posix()
            break
    edit_point = EditPoint(edit_file, _toggle_reload_marker)
    edit_point.snapshot()
    # Long enough that the ride does not end while the edits run.
    metrics_path = context.output_directory() / "reload.metrics.jsonl"
    extra = {
        "PILL__HOST__FUNCTION_HOT_PATCHING": "0",
        "OPEN_WORLD_RIDE_SECONDS": f"{ride_seconds + edits * RELOAD_TIMEOUT_SECONDS:.0f}",
        BUDGET_ENVIRONMENT_VARIABLE: f"{budget_ms:g}",
        PROFILING_OUTPUT_FILE_ENVIRONMENT_VARIABLE: str(metrics_path),
    }
    if windowed:
        extra[PROFILING_CHANNELS_ENVIRONMENT_VARIABLE] = FRAME_CAPTURE_CHANNELS
    edit_events: List[Tuple[float, str]] = []
    environment = _launch_environment(host_project, binary, quiet=False, extra=extra)
    group = f"Hot reload ({edit_label} edited, save to swap)"
    context.step(f"hot reload: {edits} edits of {edit_label}, after one warm-up edit")
    try:
        with TimedProcess([str(binary)], modules_root, environment, echo=context.verbose) as process:
            process.wait_for(STARTUP_TOKEN, context.timeout(STARTUP_TIMEOUT_SECONDS), description="the project loop")
            if windowed:
                process.wait_for(FIRST_FRAME_TOKEN, context.timeout(STARTUP_TIMEOUT_SECONDS), description="the first frame")
            time.sleep(RELOAD_SETTLE_SECONDS)
            for edit_index in range(edits + 1):
                anchor = process.line_count
                written = process.elapsed_seconds
                edit_point.apply()
                report_line = process.wait_for(
                    HOT_RELOAD_FINISHED_PATTERN,
                    context.timeout(RELOAD_TIMEOUT_SECONDS),
                    start_index=anchor,
                    description="the reload's report heading",
                )
                ended_line = report_line
                while True:
                    time.sleep(RELOAD_CASCADE_SETTLE_SECONDS)
                    lines = process.lines(anchor)
                    started = sum(1 for line in lines if RELOAD_TRIGGERED_PATTERN.search(line.text))
                    ended = sum(1 for line in lines if RELOAD_ENDED_PATTERN.search(line.text))
                    if ended >= started:
                        break
                    ended_line = process.wait_for(
                        RELOAD_ENDED_PATTERN,
                        context.timeout(RELOAD_TIMEOUT_SECONDS),
                        start_index=ended_line.index + 1,
                        description="the queued reload's end",
                    )
                    if HOT_RELOAD_FINISHED_PATTERN.search(ended_line.text):
                        report_line = ended_line
                wall = (report_line.seconds - written) * 1000.0
                edit_name = f"edit {edit_index}" if edit_index else "warm-up edit"
                edit_events.extend([(written, f"{edit_name} saved"), (report_line.seconds, f"{edit_name} reloaded")])
                if edit_index == 0:
                    context.log(f"  [warm-up] reload {wall:.0f} ms, not recorded")
                    continue
                events = parse_hot_reload_blocks(line.text for line in process.lines(anchor))
                phases = events[0] if events else {}
                rows = [
                    ("reload.wall", "save to reload done", wall, "From the file write to the reload's report, the watcher included."),
                    ("reload.total", "host reload total", phases.get("duration_ms"), "The host's own total for the reload transaction."),
                    ("reload.build", "build", phases.get("build_ms"), "The project crate's cargo build."),
                    ("reload.load", "load", phases.get("load_ms"), "Loading the new image."),
                    ("reload.init", "init", phases.get("init_ms"), "The new image's registration (its init, when it has no registration entry point)."),
                ]
                for identifier, label, value, description in rows:
                    if value is not None:
                        context.recorder.add_sample(identifier, value, label=label, unit="ms", better="lower", group=group, description=description)
                time.sleep(RELOAD_BUDGET_TAIL_SECONDS)
                over_budget_milliseconds = _over_budget(process, written, report_line.seconds + RELOAD_BUDGET_TAIL_SECONDS)
                _record_budget(context, group, "reload.main", "reload", over_budget_milliseconds)
                context.progress(edit_index, f"reload {wall:.0f} ms (host {phases.get('build_ms', 0):.0f} ms build)")
        return frame_timeline.write(
            metrics_path,
            process.lines(0),
            edit_events,
            metrics_path.with_name("reload"),
            budget_ms,
            f"{host_project.name} · {edits} reloads of {edit_label} · {context.arguments.profile}",
        )
    finally:
        edit_point.restore()


@contextlib.contextmanager
def _shipping_stub(generated: bool) -> Iterator[None]:
    """Puts the committed shipping bundle stub back after a build generated it, even when the run failed."""
    try:
        yield
    finally:
        if generated:
            restore_shipping_bundle_stub()


def _shipping_binary(context: runner.BenchmarkContext, project: Path, features: Tuple[str, str], settings: Dict[str, str]) -> Path:
    """Builds the project's shipping binary, or with --skip-build finds the last one built with the same settings."""
    arguments = context.arguments
    artifacts = SHIPPING_ARTIFACTS / project.name / f"{arguments.profile}-{arguments.present_mode}{'-scopes' if arguments.scopes else ''}"
    if arguments.skip_build:
        binary = shipping_artifact(artifacts, arguments.profile)
        if binary is None or not binary.is_relative_to(artifacts):
            raise BenchmarkFailure(f"--skip-build: no shipping binary in {repository_relative(artifacts)}")
        return binary
    artifacts.mkdir(parents=True, exist_ok=True)
    context.step(f"building the shipping binary ({arguments.profile})")
    return build_shipping_binary(project, features, arguments.profile, artifacts, echo=context.verbose, settings_overrides=settings)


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
    if selected_channels is not None:
        selected_channels = add_channels(selected_channels, UNDECLARED_METRICS)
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
    recorder.parameter("reload_edits", arguments.reload_edits)
    recorder.parameter("budget_ms", arguments.budget_ms)
    recorder.parameter("present_mode", arguments.present_mode)
    recorder.parameter("swap_at_s", arguments.swap_at_s)
    recorder.parameter("max_texture", arguments.max_texture)
    recorder.note(
        "The capture is the engine's pill-capture version 3 file: one frame time and one rail progress "
        "sample per frame, with the scopes channel in the same file when --scopes is on. Capture export "
        "needs no profiling feature; --scopes builds the host with the profiling feature."
    )
    shipping = arguments.profile in SHIPPING_PROFILES
    if shipping and (arguments.isolated_host or arguments.reload_edits > 0 or arguments.headless):
        raise BenchmarkFailure("a shipping profile is windowed with no development host: --isolated-host, --reload-edits and --headless need dev")
    # Baked in at build time for a shipping binary; read at launch by a development host.
    settings = {**WINDOWED_SETTINGS_OVERRIDES, "PILL__ENGINE__PRESENT_MODE": arguments.present_mode} if windowed else {}

    with isolated_host(project) if arguments.isolated_host else exclusive_host() as host_workspace, _shipping_stub(shipping and not arguments.skip_build):
        modules_root = host_workspace.modules_root if host_workspace is not None else MODULES_ROOT
        host_project = host_workspace.project_root if host_workspace is not None else project
        if shipping:
            binary = _shipping_binary(context, project, features, settings)
        else:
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
        timelines: List[Tuple[Optional[Path], str]] = []
        for launch_index, is_warmup, repetition in runner.warmup_launches(context, not arguments.no_warmup):
            metrics_path = output_directory / f"ride_{launch_index + 1}.metrics.jsonl"
            extra = {
                PROFILING_OUTPUT_FILE_ENVIRONMENT_VARIABLE: str(metrics_path),
                "OPEN_WORLD_RIDE_SECONDS": repr(ride_seconds),
                BUDGET_ENVIRONMENT_VARIABLE: f"{arguments.budget_ms:g}",
            }
            if arguments.swap_at_s > 0.0:
                extra["PILL_BISTRO_SWAP_AT_S"] = f"{arguments.swap_at_s:g}"
            if arguments.max_texture > 0:
                extra["PILL_BISTRO_MAX_TEXTURE"] = str(arguments.max_texture)
            if selected_channels is not None:
                extra[PROFILING_CHANNELS_ENVIRONMENT_VARIABLE] = selected_channels
            if shipping:
                environment = shipping_environment(extra)
            else:
                extra.update(settings)
                environment = _launch_environment(host_project, binary, quiet=True, extra=extra)
            with TimedProcess([str(binary)], modules_root, environment, echo=context.verbose) as process:
                # A shipping binary has no project loop line; its first milestone is the window.
                startup_line = process.wait_for(
                    WINDOW_SHOWN_PATTERN if shipping else STARTUP_TOKEN,
                    context.timeout(STARTUP_TIMEOUT_SECONDS),
                    description="the window" if shipping else "the project loop",
                )
                # The scene loads after the first frame, so the ride's timeout covers the load.
                first_frame = (
                    process.wait_for(FIRST_FRAME_TOKEN, context.timeout(STARTUP_TIMEOUT_SECONDS), description="the first frame")
                    if windowed
                    else None
                )
                process.wait_for(
                    RIDE_COMPLETE_TOKEN,
                    context.timeout(ride_seconds * 3.0 + RIDE_TIMEOUT_MARGIN_SECONDS),
                    description="the end of the ride",
                )
            window = MetricsExportReader(metrics_path).read_new()
            frame_times, frames = _ride_frames(window)
            if is_warmup:
                context.log(f"  [warm-up] {len(frame_times)} frames, not recorded")
                metrics_path.unlink(missing_ok=True)
                continue
            summary = _record_ride(context, frame_times)
            _record_gpu_passes(context, window, frames)
            _record_startup(context, process, None if shipping else startup_line, first_frame)
            _record_main_thread(context, process, window, frames, arguments.budget_ms)
            _record_presented(context, window, frames, arguments.budget_ms)
            timelines.append(
                frame_timeline.write(
                    metrics_path,
                    process.lines(0),
                    (),
                    output_directory / f"ride_{launch_index + 1}",
                    arguments.budget_ms,
                    f"{host_project.name} · flythrough ride {launch_index + 1} · {arguments.profile}",
                )
            )
            context.progress(repetition, summary)
            capture_files.append(metrics_path.name)

        if arguments.reload_edits > 0:
            timelines.append(_measure_reloads(
                context,
                binary,
                modules_root,
                host_project,
                arguments.reload_edits,
                windowed,
                ride_seconds,
                arguments.budget_ms,
                _reload_edit_file(arguments.reload_file, modules_root, host_project),
            ))
        for timeline, problem in timelines:
            context.log(f"  [TIMELINE] {timeline}" if timeline else f"  [TIMELINE] not plotted: {problem}")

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
                "same pill-capture version 3 file. The frame time, the rail progress and - in a windowed run - "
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
