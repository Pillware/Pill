#!/usr/bin/env python3
"""
PillMark benchmark: the editor's frame with each viewport tab in front.

REQUIREMENTS
  - Python 3.11+
  - Windows (the native editor suites' platform), the Rust toolchain on PATH

DESCRIPTION
    Opens `pill_editor` once on a project in its default layout, where the
    `Scene` and `Game` viewports are tabs of one dock group; a second scene view
    is docked with them, and only the tab in front is on screen. It then brings each viewport tab to
    the front in turn through the scripted channel and measures the editor's
    frames while that tab is the visible one:

      loop period         the mean time from one frame's start to the next
                          (`engine.loop_period_ms`), and its p95
      engine frame        the frame up to the end of the systems
                          (`engine.frame_time_ms`)
      draw and present    the renderer drawing and presenting every surface
                          it draws (`engine.present_time_ms`)
      GPU time            the renderer's GPU time per frame (`renderer.gpu_ms`),
                          when the adapter reports timestamps
      shell time          the editor UI's own pass, from the Statistics tab's
                          numbers (`dump stats`), and its frame rate
      surfaces drawn      how many renderer surfaces the captured frame drew,
                          and their pixels, from `dump render_graph`

    The surface count is the number that shows whether a hidden viewport is
    still drawn: in the default layout one tab is on screen, so one surface
    drawing is the floor. On a fast GPU the frame times may move less than the
    surface count does.

    One sample of each metric is one `--window-seconds` window with that tab
    in front, after `--settle-seconds` for the switch. A round visits every
    tab once, so a run's samples alternate between the tabs instead of
    measuring each tab in one block. The first round is a warm-up and is not
    recorded (`--no-warmup` records it).

    The editor is started with `PILL_PROFILING_OUTPUT_FILE`, so every frame's numbers
    reach a file beside the measurement; the capture export needs no cargo
    feature. Its present mode is uncapped (`--present-mode`), GPU timing is
    on (`gpu_pass_times` in `PILL_PROFILING_CHANNELS`), the hot reload watchers are off, and
    the `editor.continuous_redraw` setting is on so the editor draws every
    frame instead of only when something changes. Every launch reads and
    writes a sandboxed LOCALAPPDATA under `local/pill-mark/`, never your own
    layout or editor settings.

    The editor binary is built right before it is launched: a narrower build
    in between re-splits the shared DLLs and the launch would fail at load.

USAGE
    python devops/benchmarks/scenarios/editor_viewports.py [shared options]
        [--project DIR] [--tabs NAMES] [--window-seconds S] [--settle-seconds S]
        [--present-mode immediate|fifo] [--no-gpu-timing] [--no-warmup] [--skip-build]

EXAMPLE USAGE
    python devops/benchmarks/scenarios/editor_viewports.py
    python devops/benchmarks/scenarios/editor_viewports.py --tabs scene,game --window-seconds 5
    python devops/benchmarks/pill-mark.py run editor_viewports --repetitions 8 --label before
    python devops/benchmarks/pill-mark.py run editor_viewports --repetitions 8 --label after --compare-to previous

--- SCRIPT ---
"""

# Standard library
import argparse
import json
import re
import shutil
import sys
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Dict, List, Optional, Sequence

sys.path.insert(0, str(Path(__file__).resolve().parent))
sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "pill-mark"))

# Current package
from editor_startup import (  # noqa: E402
    EDITOR_SAFETY_SECONDS,
    FIRST_FRAME_PATTERN,
    SHUTDOWN_TIMEOUT_SECONDS,
    STARTUP_TIMEOUT_SECONDS,
    editor_environment,
    reset_editor_sandbox,
)
from core import runner  # noqa: E402
from core.host_runs import (  # noqa: E402
    QUIET_HOST_SWITCHES,
    exclusive_host,
    prepare_host,
    resolve_project,
)
from core.locations import MODULES_ROOT, SCRATCH_ROOT, repository_relative  # noqa: E402
from core.log_tokens import LogToken  # noqa: E402
from core.measurement import MeasurementRecorder  # noqa: E402
from core.metrics_export import (  # noqa: E402
    PROFILING_CHANNELS_ENVIRONMENT_VARIABLE,
    PROFILING_OUTPUT_FILE_ENVIRONMENT_VARIABLE,
    FRAME_CAPTURE_CHANNELS,
    FRAME_TIME_METRIC,
    MetricsExportReader,
    MetricsWindow,
)
from core.processes import BenchmarkFailure, TimedLine, TimedProcess  # noqa: E402
from core.statistics import percentile_of_sorted  # noqa: E402

# Shared devops code: the project catalogue the suites read too.
from devops.core.projects import MINIMAL_SCENE_PROJECT_ROOT  # noqa: E402

DEFAULT_PROJECT = repository_relative(MINIMAL_SCENE_PROJECT_ROOT)
# The viewport tabs to measure, by the names the scripted `panel`
# command takes: the two scene views, then the project's own view.
DEFAULT_TABS = "scene,scene2,game"
# How long one scripted command may take to answer. A software adapter draws a
# frame in about a second, and a dump waits for the next drawn frame.
COMMAND_TIMEOUT_SECONDS = 60.0
# How long the editor may take to create the metrics export after its first frame.
EXPORT_START_TIMEOUT_SECONDS = 60.0

# The editor's state folder inside the LOCALAPPDATA sandbox, and the files the
# benchmark writes or reads there.
EDITOR_STATE_DIRECTORY_NAME = "RustHybridEcs"
EDITOR_SETTINGS_FILE_NAME = "editor_settings.yaml"
RENDER_GRAPH_FILE_NAME = "render_graph.json"

# The engine setting the launch overrides through the environment.
PRESENT_MODE_VARIABLE = "PILL__ENGINE__PRESENT_MODE"

# The histograms one window reads from the metrics export.
LOOP_PERIOD_METRIC = "engine.loop_period_ms"
PRESENT_TIME_METRIC = "engine.present_time_ms"
GPU_TOTAL_METRIC = "renderer.gpu_ms"

# The editor's answers to the scripted commands this benchmark sends.
# A scene view the layout does not hold is docked, in front, when it is asked for.
PANEL_ACTIVATED_PATTERN = re.compile(r"panel activated|scene panel docked")
STATS_DUMP_PATTERN = re.compile(r"\[test\] stats(?! panel)")
STATS_SHELL_MICROSECONDS_PATTERN = re.compile(r"\bshell_us=(\d+)")
STATS_FRAMES_PER_SECOND_PATTERN = re.compile(r"\bfps=([0-9.]+)")
RENDER_GRAPH_DUMP_PATTERN = re.compile(r"\[test\] render graph(?! unwritten)")

LOG_TOKENS = [
    LogToken(
        "first_frame",
        "the editor's first frame",
        FIRST_FRAME_PATTERN,
        "Where the measuring starts; the tab switches wait for it.",
    ),
    LogToken(
        "panel_activated",
        "a viewport tab brought to the front",
        PANEL_ACTIVATED_PATTERN,
        "Confirms each `panel <name>` switch reached the dock before its window is measured.",
    ),
    LogToken(
        "stats_dump",
        "the Statistics tab's numbers",
        STATS_DUMP_PATTERN,
        "The shell time and frame rate each window records.",
    ),
    LogToken(
        "render_graph_dump",
        "the render graph written",
        RENDER_GRAPH_DUMP_PATTERN,
        "The surfaces drawn: each window's surface and pixel counts come from that file.",
    ),
]


@dataclass
class DrawnSurface:
    """One renderer surface the captured frame drew, as the render graph names it."""

    surface_id: int
    surface_kind: str
    width: int
    height: int


@dataclass
class TabWindow:
    """What one window with one tab in front measured."""

    tab_name: str
    metrics_window: MetricsWindow
    stats_line: TimedLine
    drawn_surfaces: List[DrawnSurface]
    render_graph_path: Path


class EditorCommandChannel:
    """Sends scripted lines to a running editor and waits for each answer line."""

    def __init__(self, context: runner.BenchmarkContext, process: TimedProcess, commands_path: Path) -> None:
        self._context = context
        self._process = process
        self._commands_path = commands_path

    # Appends `command_line` to the scripted file the editor tails, without waiting.
    def send_without_answer(self, command_line: str) -> None:
        with self._commands_path.open("a", encoding="utf-8") as commands:
            commands.write(command_line + "\n")

    # Appends `command_line`, then returns the first matching line logged after it.
    # Raises `BenchmarkFailure` when the editor does not answer in time.
    def send_and_wait(self, command_line: str, answer_pattern: "re.Pattern[str]", description: str) -> TimedLine:
        anchor_index = self._process.line_count
        self.send_without_answer(command_line)
        answer_line = self._process.wait_for(
            answer_pattern,
            self._context.timeout(COMMAND_TIMEOUT_SECONDS),
            start_index=anchor_index,
            description=description,
        )
        assert answer_line is not None
        return answer_line


# Names a tab the way the dock's tab button does: `scene` is `Scene: 0`, `scene2` is `Scene: 1`.
def describe_tab(tab_name: str) -> str:
    if tab_name.startswith("scene"):
        view_number_text = tab_name[len("scene") :]
        if not view_number_text:
            return "Scene: 0"
        if view_number_text.isdigit():
            return f"Scene: {int(view_number_text) - 1}"
    return tab_name.replace("_", " ").title()


# Turns on continuous redraw in the sandbox's editor settings, which the editor reads once at startup.
# An editor that only redraws on demand stops drawing while nothing changes, so a window would
# measure its idle poll instead of its frames.
def write_continuous_redraw_setting(sandbox: Path) -> None:
    state_directory = sandbox / EDITOR_STATE_DIRECTORY_NAME
    state_directory.mkdir(parents=True, exist_ok=True)
    (state_directory / EDITOR_SETTINGS_FILE_NAME).write_text("editor:\n  continuous_redraw: true\n", encoding="utf-8")


# Reads the surfaces the captured frame drew from a `dump render_graph` document.
# A surface the report still lists but the captured frame did not draw carries
# `captured: false`, so only the captured ones count.
def read_drawn_surfaces(render_graph_path: Path) -> List[DrawnSurface]:
    try:
        document = json.loads(render_graph_path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        raise BenchmarkFailure(f"the render graph dump at {render_graph_path} cannot be read: {error}") from error
    drawn_surfaces: List[DrawnSurface] = []
    for surface in document.get("surfaces", []):
        frame_context = surface.get("frame_context")
        if not surface.get("captured") or not isinstance(frame_context, dict):
            continue
        # The frame context carries the surface's pixel size as `size: [width, height]`.
        surface_size = frame_context.get("size")
        if not isinstance(surface_size, list) or len(surface_size) != 2:
            raise BenchmarkFailure(
                f"surface {surface.get('surface_id')} in {render_graph_path} carries no `size: [width, height]`"
            )
        drawn_surfaces.append(
            DrawnSurface(
                surface_id=int(surface.get("surface_id", -1)),
                surface_kind=str(frame_context.get("surface_kind", "")),
                width=int(surface_size[0]),
                height=int(surface_size[1]),
            )
        )
    return drawn_surfaces


# The mean of a window's samples, or None when the window recorded none.
def compute_mean(samples: Sequence[float]) -> Optional[float]:
    if not samples:
        return None
    return sum(samples) / len(samples)


# Brings `tab_name` to the front, lets the switch settle, and measures one window with it there.
# The dumps run after the window, so their own frame cost is not in its numbers.
def measure_tab_window(
    context: runner.BenchmarkContext,
    channel: EditorCommandChannel,
    reader: MetricsExportReader,
    state_directory: Path,
    tab_name: str,
) -> TabWindow:
    arguments = context.arguments
    tab_label = describe_tab(tab_name)
    channel.send_and_wait(f"panel {tab_name}", PANEL_ACTIVATED_PATTERN, f"the {tab_label} tab brought to the front")
    time.sleep(arguments.settle_seconds)
    # Everything recorded before this read belongs to the switch, not to the window.
    reader.read_new()
    time.sleep(arguments.window_seconds)
    metrics_window = reader.read_new()

    stats_line = channel.send_and_wait("dump stats", STATS_DUMP_PATTERN, "the Statistics tab's numbers")
    render_graph_path = state_directory / RENDER_GRAPH_FILE_NAME
    # A file left by the previous window must not be read as this one's.
    render_graph_path.unlink(missing_ok=True)
    channel.send_and_wait("dump render_graph", RENDER_GRAPH_DUMP_PATTERN, "the render graph written")
    drawn_surfaces = read_drawn_surfaces(render_graph_path)
    return TabWindow(tab_name, metrics_window, stats_line, drawn_surfaces, render_graph_path)


# Records one window's samples under the tab's own metrics, and returns its progress text.
# Raises `BenchmarkFailure` when the window holds no frames, which means the editor stopped drawing.
def record_tab_window(recorder: MeasurementRecorder, tab_window: TabWindow) -> str:
    tab_name = tab_window.tab_name
    tab_label = describe_tab(tab_name)
    group = f"{tab_label} in front"
    loop_periods = tab_window.metrics_window.histogram(LOOP_PERIOD_METRIC)
    if not loop_periods:
        raise BenchmarkFailure(
            f"the window with {tab_label} in front recorded no {LOOP_PERIOD_METRIC} samples; "
            "the editor drew no frames, or the export did not reach it"
        )

    # The export's histograms: the frame parts, each a mean over the window.
    loop_period_mean = compute_mean(loop_periods)
    recorder.add_sample(
        f"{tab_name}.loop_period_ms",
        loop_period_mean,
        label=f"{tab_label}: loop period",
        unit="ms",
        better="lower",
        group=group,
        description="The mean time from one editor frame's start to the next: 1000 over it is the frame rate.",
    )
    recorder.add_sample(
        f"{tab_name}.loop_period_p95_ms",
        percentile_of_sorted(sorted(loop_periods), 0.95),
        label=f"{tab_label}: loop period p95",
        unit="ms",
        better="lower",
        group=group,
        description="The 95th percentile of the loop period: the slow frames of the window.",
    )
    frame_part_metrics = [
        (FRAME_TIME_METRIC, "frame_time_ms", "engine frame", "The frame up to the end of the systems."),
        (
            PRESENT_TIME_METRIC,
            "present_time_ms",
            "draw and present",
            "The renderer drawing and presenting every surface it draws this frame.",
        ),
        (
            GPU_TOTAL_METRIC,
            "gpu_ms",
            "GPU time",
            "The renderer's GPU time per frame, from its timestamp queries.",
        ),
    ]
    for metric_name, identifier_suffix, label_suffix, description in frame_part_metrics:
        frame_part_mean = compute_mean(tab_window.metrics_window.histogram(metric_name))
        # A metric the build or the adapter does not record is left out, not recorded as zero.
        if frame_part_mean is None:
            continue
        recorder.add_sample(
            f"{tab_name}.{identifier_suffix}",
            frame_part_mean,
            label=f"{tab_label}: {label_suffix}",
            unit="ms",
            better="lower",
            group=group,
            description=description,
        )

    # The Statistics tab's numbers, read from the `dump stats` line.
    shell_microseconds_match = STATS_SHELL_MICROSECONDS_PATTERN.search(tab_window.stats_line.text)
    if shell_microseconds_match is not None:
        recorder.add_sample(
            f"{tab_name}.shell_us",
            float(shell_microseconds_match.group(1)),
            label=f"{tab_label}: shell pass",
            unit="us",
            better="lower",
            group=group,
            description="The editor UI's own pass, as the Statistics tab reports it.",
        )
    frames_per_second_match = STATS_FRAMES_PER_SECOND_PATTERN.search(tab_window.stats_line.text)
    if frames_per_second_match is not None:
        recorder.add_sample(
            f"{tab_name}.statistics_fps",
            float(frames_per_second_match.group(1)),
            label=f"{tab_label}: frame rate",
            unit="fps",
            better="higher",
            group=group,
            description="The frame rate the Statistics tab shows.",
        )

    # The render graph's surfaces: what the captured frame drew.
    surface_count = len(tab_window.drawn_surfaces)
    pixel_count = sum(surface.width * surface.height for surface in tab_window.drawn_surfaces)
    recorder.add_sample(
        f"{tab_name}.surfaces_drawn",
        float(surface_count),
        label=f"{tab_label}: surfaces drawn",
        unit="count",
        better="lower",
        group=group,
        description="Renderer surfaces the captured frame drew. One tab is on screen, so one is the floor.",
    )
    recorder.add_sample(
        f"{tab_name}.pixels_drawn",
        float(pixel_count),
        label=f"{tab_label}: pixels drawn",
        unit="count",
        better="lower",
        group=group,
        description="The drawn surfaces' pixels summed: the rendering chain's work in pixels.",
    )
    return f"{tab_label} {loop_period_mean:.1f} ms, {surface_count} surfaces"


def add_arguments(parser: argparse.ArgumentParser) -> None:
    """The editor viewports benchmark's own options."""
    parser.add_argument("--project", default=DEFAULT_PROJECT, help=f"project directory (default: {DEFAULT_PROJECT})")
    parser.add_argument(
        "--tabs",
        default=DEFAULT_TABS,
        help=f"comma-separated viewport tabs to bring to the front, as `panel <name>` names them (default: {DEFAULT_TABS})",
    )
    parser.add_argument(
        "--window-seconds",
        type=float,
        default=3.0,
        help="how long one measured window lasts with a tab in front (default: 3)",
    )
    parser.add_argument(
        "--settle-seconds",
        type=float,
        default=1.0,
        help="how long a tab switch settles before its window starts (default: 1)",
    )
    parser.add_argument(
        "--present-mode",
        choices=("immediate", "fifo"),
        default="immediate",
        help="immediate draws uncapped; fifo waits for the display (default: immediate)",
    )
    parser.add_argument("--no-gpu-timing", action="store_true", help="leave the renderer's GPU timestamp queries off")
    parser.add_argument("--no-warmup", action="store_true", help="record the first round too")
    parser.add_argument("--skip-build", action="store_true", help="launch the existing binary without building it")


def run(context: runner.BenchmarkContext) -> None:
    """Opens the editor once and measures `repetitions` rounds (plus a warm-up) over the viewport tabs."""
    arguments = context.arguments
    recorder = context.recorder
    project = resolve_project(arguments.project)
    tab_names = [tab_name.strip() for tab_name in arguments.tabs.split(",") if tab_name.strip()]
    if not tab_names:
        raise BenchmarkFailure("--tabs names no tab")
    recorder.parameter("project", repository_relative(project))
    recorder.parameter("tabs", tab_names)
    recorder.parameter("window_seconds", arguments.window_seconds)
    recorder.parameter("settle_seconds", arguments.settle_seconds)
    recorder.parameter("present_mode", arguments.present_mode)
    recorder.parameter("gpu_timing", not arguments.no_gpu_timing)
    recorder.parameter("warmup", not arguments.no_warmup)
    recorder.note("One editor launch; each round brings every listed tab to the front once, in order.")
    recorder.note("The default layout keeps the viewport tabs in one dock group, so one of them is on screen at a time.")
    recorder.note("Continuous redraw is on and the hot reload watchers are off for the whole launch.")

    # The sandbox starts empty for every benchmark run, with only the redraw setting written.
    scratch = SCRATCH_ROOT / "editor_viewports"
    sandbox, commands_path = reset_editor_sandbox(scratch)
    write_continuous_redraw_setting(sandbox)
    state_directory = sandbox / EDITOR_STATE_DIRECTORY_NAME
    output_directory = context.output_directory()
    metrics_path = output_directory / "editor_viewports.metrics.jsonl"
    metrics_path.unlink(missing_ok=True)

    launch_settings: Dict[str, str] = dict(QUIET_HOST_SWITCHES)
    launch_settings[PROFILING_OUTPUT_FILE_ENVIRONMENT_VARIABLE] = str(metrics_path)
    launch_settings[PRESENT_MODE_VARIABLE] = arguments.present_mode
    # Naming `gpu_pass_times` is what makes the renderer time its passes.
    channel_names = [
        name for name in FRAME_CAPTURE_CHANNELS.split(",") if name != "gpu_pass_times" or not arguments.no_gpu_timing
    ]
    launch_settings[PROFILING_CHANNELS_ENVIRONMENT_VARIABLE] = ",".join(channel_names)

    # The editor's own safety net must outlast every round, however slow the adapter.
    round_count = context.repetitions + (0 if arguments.no_warmup else 1)
    round_seconds = len(tab_names) * (arguments.settle_seconds + arguments.window_seconds + 2 * COMMAND_TIMEOUT_SECONDS)
    safety_seconds = max(EDITOR_SAFETY_SECONDS, STARTUP_TIMEOUT_SECONDS + round_count * round_seconds)

    render_graph_copies: Dict[str, str] = {}
    with exclusive_host():
        binary = prepare_host(
            context,
            "pill_editor",
            skip_build=arguments.skip_build,
            build_step="building the editor",
        )
        environment = editor_environment(project, sandbox, commands_path, safety_seconds=safety_seconds, extra=launch_settings)
        commands_path.write_text("# PillMark editor viewports\n", encoding="utf-8")

        with TimedProcess([str(binary)], MODULES_ROOT, environment, echo=context.verbose) as process:
            process.wait_for(
                FIRST_FRAME_PATTERN,
                context.timeout(STARTUP_TIMEOUT_SECONDS),
                description="the editor's first frame",
            )
            reader = MetricsExportReader(metrics_path)
            reader.wait_until_started(context.timeout(EXPORT_START_TIMEOUT_SECONDS))
            channel = EditorCommandChannel(context, process, commands_path)

            # Each round: every tab in front once, one window each.
            for _round_index, is_warmup, repetition in runner.warmup_launches(context, not arguments.no_warmup):
                progress_parts: List[str] = []
                for tab_name in tab_names:
                    tab_window = measure_tab_window(context, channel, reader, state_directory, tab_name)
                    if is_warmup:
                        continue
                    progress_parts.append(record_tab_window(recorder, tab_window))
                    # The last round's render graph per tab stays beside the measurement.
                    copy_path = output_directory / f"render_graph_{tab_name}.json"
                    shutil.copyfile(tab_window.render_graph_path, copy_path)
                    render_graph_copies[tab_name] = repository_relative(copy_path)
                if is_warmup:
                    context.log("  [warm-up] one round over the tabs (not recorded)")
                    continue
                context.progress(repetition, "; ".join(progress_parts))

            channel.send_without_answer("quit")
            process.wait_for_exit(context.timeout(SHUTDOWN_TIMEOUT_SECONDS))
            launch_lines = process.lines()

    context.check_log_tokens(launch_lines, LOG_TOKENS)
    recorder.attach("render_graphs", render_graph_copies)
    recorder.attach("metrics_export", repository_relative(metrics_path))


DEFINITION = runner.BenchmarkDefinition(
    name="editor_viewports",
    title="Editor viewports",
    description="The editor's frame with each viewport tab in front: frame, draw and GPU time, and the surfaces drawn.",
    run=run,
    add_arguments=add_arguments,
    default_repetitions=5,
    example_usage=(
        "python devops/benchmarks/scenarios/editor_viewports.py",
        "python devops/benchmarks/scenarios/editor_viewports.py --tabs scene,game --window-seconds 5",
    ),
)


if __name__ == "__main__":
    sys.exit(runner.main(DEFINITION))
