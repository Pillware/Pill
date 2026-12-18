#!/usr/bin/env python3
"""
PillMark benchmark: frame time of the pills demo, one hundred thousand entities.

REQUIREMENTS
  - Python 3.11+
  - The Rust toolchain on PATH (the host is built before it is measured)

DESCRIPTION
    Runs the `ecs_performance_rust` benchmark project - 100,000 entities moved
    through a curl noise field every frame - and measures its frames. Headless
    by default: the headless loop has no frame pacing, so a frame is the
    engine's update work (the curl noise system, the camera, the queries over
    every pill) and nothing else. `--windowed` adds the renderer, uncapped through
    the `engine.present_mode: immediate` setting the build bakes in, so a frame
    includes drawing every pill.

    What runs is the shipping binary, built by `pill.py build` in a release
    profile: the project is linked in, there is no development
    host and no reload machinery, so the numbers are what a player's machine
    does. The build generates the shipping bundle from the project, and the
    committed stub is put back after the run, whatever it did.

    The binary is started with `PILL_CAPTURE_EXPORT` and
    `PILL_CAPTURE_CHANNELS`, so the engine writes pill-capture version 2 frames
    to a file (`pill-mark/core/metrics_export.py`). One sample of each metric is
    one `--window-seconds` window of frames:

      loop period           the mean time from one frame's start to the next
                            (`engine.loop_period_ms`): the whole loop, draw and
                            present included, so 1000 over it is the rate the
                            demo actually runs at
      engine frame          the frontend's frame up to the end of the systems
                            (`engine.frame_time_ms`); the draw and the present
                            come after it, so this is shorter than the loop
      engine pass           the engine's own pass (`ecs.frame_time_ms`), the
                            part of the frame the systems and commands take
      draw and present      the windowed driver's draw and swapchain present
                            (`engine.present_time_ms`), which `--windowed`
                            reports; the rest of the loop is the wait for the
                            next redraw
      p50 / p95 / p99 / max the percentiles of both the loop period and the
                            engine frame - the tail is where hitches show
      world                 entities, archetypes, systems, components

    The capture export needs no profiling feature. Only a run that records the
    scope tree (`--no-scopes` is off) builds with `profiling`; the build is
    recorded as the `profiling_feature` parameter so a comparison across builds
    is flagged. `--no-metrics` samples the binary's Heartbeat line instead of the
    capture export: one window-average frame rate every three seconds.

    The first `--warmup-windows` windows are discarded. The profile is always a
    release profile (`release` by default, `release-fast` for throughput):
    a development build measures debug code, which is not what this benchmark
    is about. Startup timing belongs to `host_startup`.

USAGE
    python devops/benchmarks/scenarios/pills_iteration.py [shared options]
        [--project DIR] [--windowed] [--profile release|release-fast]
        [--window-seconds S] [--warmup-windows N] [--no-metrics] [--skip-build]

EXAMPLE USAGE
    python devops/benchmarks/scenarios/pills_iteration.py
    python devops/benchmarks/scenarios/pills_iteration.py --profile release-fast --repetitions 15
    python devops/benchmarks/scenarios/pills_iteration.py --windowed
    python devops/benchmarks/pill-mark.py run pills_iteration --compare-to previous

--- SCRIPT ---
"""

# Standard library
import argparse
import sys
import time
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple

sys.path.insert(0, str(Path(__file__).resolve().parent))
sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "pill-mark"))

# Current package
from core import runner  # noqa: E402
from core.host_logs import (  # noqa: E402
    HEARTBEAT_PATTERN,
    parse_gpu_timestamp_blocks,
    parse_heartbeat,
    parse_surface_size,
)
from core.host_runs import (  # noqa: E402
    SHIPPING_PROFILES,
    build_shipping_binary,
    exclusive_host,
    resolve_project,
    restore_shipping_bundle_stub,
    shipping_artifact,
    shipping_environment,
)
from core.cargo_timings import metric_safe  # noqa: E402
from core.locations import MODULES_ROOT, SCRATCH_ROOT, repository_relative  # noqa: E402
from core.measurement import MeasurementRecorder  # noqa: E402
from core.metrics_export import (  # noqa: E402
    CAPTURE_CHANNELS_ENVIRONMENT_VARIABLE,
    ENGINE_PASS_METRIC,
    EXPORT_ENVIRONMENT_VARIABLE,
    FRAME_CAPTURE_CHANNELS,
    FRAME_TIME_METRIC,
    SCOPE_CAPTURE_CHANNELS,
    MetricsExportReader,
    MetricsWindow,
)
from core.processes import BenchmarkFailure, TimedProcess  # noqa: E402
from core.statistics import percentile_of_sorted  # noqa: E402

# Shared devops code: the project catalogue the suites read too.
from devops.core.projects import ECS_PERFORMANCE_PROJECT_ROOT  # noqa: E402

DEFAULT_PROJECT = repository_relative(ECS_PERFORMANCE_PROJECT_ROOT)
STARTUP_TIMEOUT_SECONDS = 900.0
# A Heartbeat window is about three seconds; a missing one means a stall.
HEARTBEAT_TIMEOUT_SECONDS = 60.0
# The settings a windowed build bakes in: an uncapped present mode, and the
# renderer timing every GPU pass. A shipped binary reads its settings from its
# build, so these reach the build, not the run.
WINDOWED_SETTINGS_OVERRIDES = {
    "PILL__ENGINE__PRESENT_MODE": "immediate",
    "PILL__ENGINE__GPU_PROFILING": "1",
}
# The histograms the engine records every frame. Each covers one span: the
# loop's period (start to start), the frame up to the end of the systems, the
# engine's own pass, and the draw and present that follow the frame.
LOOP_PERIOD_METRIC = "engine.loop_period_ms"
PRESENT_METRIC = "engine.present_time_ms"
# The gauges reported beside the frames: (export name, metric id, label).
WORLD_GAUGES = (
    ("ecs.entities", "entities", "entities"),
    ("ecs.storage.archetypes", "archetypes", "archetypes"),
    ("ecs.systems", "systems", "systems"),
    ("ecs.components", "components", "component types"),
)


def add_arguments(parser: argparse.ArgumentParser) -> None:
    """The pills benchmark's own options: the shared ones and the windowed switch."""
    parser.add_argument("--windowed", action="store_true", help="include the renderer (uncapped present mode)")
    add_shared_arguments(parser)


def add_shared_arguments(parser: argparse.ArgumentParser) -> None:
    """The options the headless and the windowed pills benchmarks share."""
    parser.add_argument("--project", default=DEFAULT_PROJECT, help=f"project directory (default: {DEFAULT_PROJECT})")
    parser.add_argument(
        "--profile",
        default="release",
        choices=SHIPPING_PROFILES,
        help="cargo release profile of the shipping build (default: release)",
    )
    parser.add_argument("--window-seconds", type=float, default=3.0, help="length of one sample window (default: 3)")
    parser.add_argument("--warmup-windows", type=int, default=2, help="windows discarded before recording (default: 2)")
    parser.add_argument(
        "--no-metrics",
        action="store_true",
        help="sample the Heartbeat line instead of the capture export",
    )
    parser.add_argument(
        "--no-scopes",
        action="store_true",
        help="run with the scope recorder off: the frame-time baseline for an overhead A/B",
    )
    parser.add_argument("--skip-build", action="store_true", help="launch the existing binary without building it")


def _record_scope_tree(recorder: MeasurementRecorder, window: MetricsWindow) -> None:
    """Records the window's scope tree: one metric per node and one tree breakdown per node.

    Node ids are the recorder's, which follow creation order and change
    between runs; every metric id and breakdown id is built from the node's
    path instead, so a comparison lines the same tree node up in both runs.
    """
    nodes = window.scope_nodes()
    if not nodes:
        return
    by_id = {node["node"]: node for node in nodes}

    def path_parts(node_id: int) -> List[str]:
        parts: List[str] = []
        seen = set()
        while node_id and node_id in by_id and node_id not in seen:
            seen.add(node_id)
            node = by_id[node_id]
            parts.append(str(node.get("name") or node_id))
            node_id = node.get("parent") or 0
        return list(reversed(parts))

    def label_of(node_id: int) -> str:
        return "/".join(path_parts(node_id)) or f"node {node_id}"

    base = {node["node"]: "scope." + ".".join(metric_safe(part) or "pass" for part in path_parts(node["node"])) for node in nodes}
    measured = {}
    group = "Scope tree (one sample per window)"
    for node in nodes:
        samples = window.scope_samples(node["node"])
        if not samples:
            continue
        measured[node["node"]] = samples
        inclusive = sorted(sample[0] for sample in samples)
        self_times = [sample[1] for sample in samples]
        calls = [sample[2] for sample in samples]
        node_base = base[node["node"]]
        label = label_of(node["node"])
        recorder.add_sample(
            node_base + ".inclusive",
            sum(inclusive) / len(inclusive),
            label=f"{label} (inclusive)",
            unit="ms",
            better="lower",
            group=group,
            description="The node's mean time per frame, its children included.",
        )
        recorder.add_sample(
            node_base + ".inclusive_p95",
            percentile_of_sorted(inclusive, 0.95),
            label=f"{label} p95",
            unit="ms",
            better="lower",
            group=group,
            description="One frame in twenty spent longer than this in the node.",
        )
        recorder.add_sample(
            node_base + ".self",
            sum(self_times) / len(self_times),
            label=f"{label} (own work)",
            unit="ms",
            better="lower",
            group=group,
            description="The node's mean time per frame with its children removed.",
        )
        recorder.add_sample(
            node_base + ".calls",
            sum(calls) / len(calls),
            label=f"{label} (calls)",
            unit="count",
            better=None,
            group=group,
            description="How many times per frame the node was entered.",
        )

    children: Dict[int, List[int]] = {}
    for node in nodes:
        children.setdefault(node.get("parent") or 0, []).append(node["node"])
    for node in nodes:
        node_id = node["node"]
        if node_id not in measured:
            continue
        child_ids = [child for child in children.get(node_id, []) if child in measured]
        if not child_ids:
            continue
        phases = [base[child] + ".inclusive" for child in child_ids] + [base[node_id] + ".self"]
        recorder.breakdown(
            "scope." + (metric_safe(label_of(node_id)) or "pass"),
            label_of(node_id),
            phases,
            total_metric_identifier=base[node_id] + ".inclusive",
            description="The node's frame time, split into its child nodes and its own work.",
            tree=True,
        )

    for kind, kind_label in (("frame", "frame thread"), ("other", "other threads")):
        roots = [
            node["node"]
            for node in nodes
            if (node.get("parent") or 0) == 0 and node.get("root") == kind and node["node"] in measured
        ]
        if not roots:
            continue
        total_id = f"scope.roots.{kind}"
        total = sum(sum(sample[0] for sample in measured[root]) / len(measured[root]) for root in roots)
        recorder.add_sample(
            total_id,
            total,
            label=f"scope roots: {kind_label}",
            unit="ms",
            better="lower",
            group=group,
            description=f"Every root scope recorded on {kind_label}, added up: CPU time, one group per thread kind.",
        )
        recorder.breakdown(
            f"scope.roots.{kind}",
            f"Scope roots: {kind_label}",
            [base[root] + ".inclusive" for root in roots],
            total_metric_identifier=total_id,
            description=f"The roots recorded on {kind_label}.",
            tree=True,
        )

    system_names = sorted(name for name in window.metric_names() if name.startswith("ecs.system_time_ms{"))
    if system_names:
        identifiers: List[str] = []
        total = 0.0
        for name in system_names:
            samples = window.histogram(name)
            if not samples:
                continue
            mean = sum(samples) / len(samples)
            total += mean
            system = name[len("ecs.system_time_ms{") : -1]
            identifier = "system." + (metric_safe(system) or "pass")
            recorder.add_sample(
                identifier,
                mean,
                label=f"system: {system}",
                unit="ms",
                better="lower",
                group="Systems",
                description="The system's mean run per frame, measured by the engine's scheduler.",
            )
            identifiers.append(identifier)
        if identifiers:
            recorder.add_sample(
                "system.total",
                total,
                label="all systems",
                unit="ms",
                better="lower",
                group="Systems",
                description="Every system's mean run added up.",
            )
            recorder.breakdown(
                "systems",
                "Systems",
                identifiers,
                total_metric_identifier="system.total",
                description="Each system's mean run per frame, measured with the scopes off too.",
            )


def _record_frame_window(recorder: MeasurementRecorder, window: MetricsWindow, window_seconds: float) -> str:
    """Records one window's frame metrics from the export; returns the progress text."""
    frames = sorted(window.histogram(FRAME_TIME_METRIC))
    if not frames:
        raise BenchmarkFailure(f"the capture export recorded no {FRAME_TIME_METRIC} sample in a {window_seconds:.0f} s window")
    engine_frame_mean = sum(frames) / len(frames)
    loop_periods = sorted(window.histogram(LOOP_PERIOD_METRIC))
    present_times = sorted(window.histogram(PRESENT_METRIC))
    group = "Frame time (every frame of a window)"

    # The loop's period, one frame's start to the next: the frame as the person
    # watching the window sees it, including the draw and the present, which the
    # engine frame below ends before.
    loop_period_mean = None
    if loop_periods:
        loop_period_mean = sum(loop_periods) / len(loop_periods)
        for identifier, label, value, description in (
            ("frame_period", "frame period (mean)", loop_period_mean, "The mean time from one frame's start to the next: the whole loop, draw and present included."),
            ("frame_period.p50", "frame period p50", percentile_of_sorted(loop_periods, 0.50), "Half the window's loops were shorter."),
            ("frame_period.p95", "frame period p95", percentile_of_sorted(loop_periods, 0.95), "One loop in twenty was longer."),
            ("frame_period.p99", "frame period p99", percentile_of_sorted(loop_periods, 0.99), "One loop in a hundred was longer: where hitches show."),
            ("frame_period.max", "longest loop", loop_periods[-1], "The slowest loop of the window."),
        ):
            recorder.add_sample(identifier, value, label=label, unit="ms", better="lower", group=group, description=description)

    for identifier, label, value, description in (
        ("frame_time", "engine frame (mean)", engine_frame_mean, "The frontend's frame up to the end of the engine's systems; the draw and the present come after it."),
        ("frame_time.p50", "engine frame p50", percentile_of_sorted(frames, 0.50), "Half the window's engine frames were shorter."),
        ("frame_time.p95", "engine frame p95", percentile_of_sorted(frames, 0.95), "One engine frame in twenty was longer."),
        ("frame_time.p99", "engine frame p99", percentile_of_sorted(frames, 0.99), "One engine frame in a hundred was longer: where hitches show."),
        ("frame_time.max", "worst engine frame", frames[-1], "The slowest engine frame of the window."),
    ):
        recorder.add_sample(identifier, value, label=label, unit="ms", better="lower", group=group, description=description)

    # The window's own length is the denominator, so the rate agrees with
    # `frame_count`. Dividing time taken alone would report a rate for a span
    # that leaves out the draw and the present - a rate the demo never runs at.
    recorder.add_sample(
        "frames_per_second",
        len(frames) / window_seconds,
        label="frames per second",
        unit="fps",
        better="higher",
        group=group,
        description="The window's frames over its duration: the rate the demo runs at.",
    )
    recorder.add_sample(
        "frame_count",
        len(frames),
        label="frames in the window",
        unit="count",
        better=None,
        group=group,
        description="How many frames the window held; every percentile above is over these.",
    )

    # The engine's own pass, and the rest of the engine frame around it.
    engine_pass = sorted(window.histogram(ENGINE_PASS_METRIC))
    if engine_pass:
        pass_mean = sum(engine_pass) / len(engine_pass)
        pass_group = "Engine pass"
        recorder.add_sample(
            "engine_pass",
            pass_mean,
            label="engine pass (mean)",
            unit="ms",
            better="lower",
            group=pass_group,
            description="The engine's own pass each frame: every system (in a windowed run the renderer's frame build and submit too), the scripts and the deferred commands.",
        )
        recorder.add_sample(
            "engine_pass.p95",
            percentile_of_sorted(engine_pass, 0.95),
            label="engine pass p95",
            unit="ms",
            better="lower",
            group=pass_group,
            description="One engine pass in twenty was slower.",
        )
        recorder.add_sample(
            "frame_outside_engine_pass",
            max(0.0, engine_frame_mean - pass_mean),
            label="frame bookkeeping (mean)",
            unit="ms",
            better="lower",
            group=pass_group,
            description="The engine frame outside the engine's pass: the failure reporter and the frame-statistics line the runtime logs around it.",
        )

    # What the loop period holds besides the engine frame: the windowed driver's
    # draw and present, and the frontend's wait for the next redraw.
    present_mean = None
    if present_times:
        present_mean = sum(present_times) / len(present_times)
        recorder.add_sample(
            "draw_and_present",
            present_mean,
            label="draw and present (mean)",
            unit="ms",
            better="lower",
            group="Outside the engine frame",
            description="The windowed driver's draw and swapchain present, which run after the engine frame.",
        )
    if loop_period_mean is not None:
        parts = ["engine_pass", "frame_outside_engine_pass"] if engine_pass else []
        if present_mean is not None:
            parts.append("draw_and_present")
        parts.append("frame_turnaround")
        recorder.add_sample(
            "frame_turnaround",
            max(0.0, loop_period_mean - engine_frame_mean - (present_mean or 0.0)),
            label="wait for the next redraw (mean)",
            unit="ms",
            better="lower",
            group="Outside the engine frame",
            description="What the loop period leaves after the engine frame and the present: the frontend's event loop waiting for and dispatching the next redraw.",
        )
        recorder.breakdown(
            "frame_composition",
            "Frame composition",
            parts,
            total_metric_identifier="frame_period",
            description="The mean loop period, split into the engine's pass, the rest of the engine frame, the draw and the present, and the wait for the next redraw.",
        )
    elif engine_pass:
        recorder.breakdown(
            "frame_composition",
            "Frame composition",
            ["engine_pass", "frame_outside_engine_pass"],
            total_metric_identifier="frame_time",
            description="The mean engine frame, split into the engine's pass and the rest of the frame around it.",
        )

    # The world the frames ran on, as the engine last reported it.
    for export_name, identifier, label in WORLD_GAUGES:
        value = window.gauge(export_name)
        if value is not None:
            recorder.add_sample(
                identifier,
                value,
                label=label,
                unit="count",
                better=None,
                group="World",
                description=f"The engine's `{export_name}` gauge at the end of the window.",
            )
    _record_scope_tree(recorder, window)
    if loop_period_mean is not None:
        return (
            f"{len(frames)} frames, period {loop_period_mean:.2f} ms "
            f"({len(frames) / window_seconds:.1f} fps), engine {engine_frame_mean:.2f} ms, "
            f"p99 {percentile_of_sorted(loop_periods, 0.99):.2f} ms"
        )
    p99 = percentile_of_sorted(frames, 0.99)
    return f"{len(frames)} frames, mean {engine_frame_mean:.2f} ms, p99 {p99:.2f} ms, worst {frames[-1]:.2f} ms"


def _measure_with_export(
    context: runner.BenchmarkContext, process: TimedProcess, reader: MetricsExportReader
) -> Tuple[int, List[Any]]:
    """Discards the warm-up windows, then records one window per repetition.

    Returns the output line index the recording began at and the captured
    windows, so capture metrics (the GPU passes) can be recorded from the same
    span.
    """
    arguments = context.arguments
    reader.wait_until_started(context.timeout(30.0))
    warmup_seconds = arguments.warmup_windows * arguments.window_seconds
    if warmup_seconds > 0:
        context.log(f"  [warm-up] {warmup_seconds:.0f} s of frames (not recorded)")
        # The warm-up is time the frames run unmeasured; nothing to poll for.
        time.sleep(warmup_seconds)
    reader.read_new()
    recording_started_at_line = process.line_count
    windows = []
    for repetition in range(1, context.repetitions + 1):
        # One window: the frames the export appends while this sleep runs.
        time.sleep(arguments.window_seconds)
        if not process.alive():
            raise BenchmarkFailure(f"the host exited during window {repetition}\n--- last output ---\n{process.tail()}")
        window = reader.read_new()
        windows.append(window)
        summary = _record_frame_window(context.recorder, window, arguments.window_seconds)
        context.progress(repetition, summary)
    return recording_started_at_line, windows


def _measure_with_heartbeat(context: runner.BenchmarkContext, process: TimedProcess, cursor: int) -> int:
    """The fallback: one Heartbeat window (about three seconds) per repetition.

    Returns the output line index the recording began at.
    """
    arguments = context.arguments
    recording_started_at_line = cursor
    needed = arguments.warmup_windows + context.repetitions
    seen = 0
    # Every Heartbeat after the project loop is one window.
    while seen < needed:
        heartbeat = process.wait_for(
            HEARTBEAT_PATTERN,
            context.timeout(HEARTBEAT_TIMEOUT_SECONDS),
            start_index=cursor,
            description="the next Heartbeat line",
        )
        cursor = heartbeat.index + 1
        seen += 1
        parsed = parse_heartbeat(heartbeat.text)
        if parsed is None:
            continue
        frames_per_second, _ = parsed
        if seen <= arguments.warmup_windows:
            context.log(f"  [warm-up] {frames_per_second:.1f} fps (not recorded)")
            recording_started_at_line = cursor
            continue
        if frames_per_second <= 0:
            raise BenchmarkFailure(f"a Heartbeat reported {frames_per_second} fps after the warm-up")
        context.recorder.add_sample(
            "frame_period",
            1000.0 / frames_per_second,
            label="frame period (mean)",
            unit="ms",
            better="lower",
            group="Frame time (Heartbeat windows)",
            description="The mean frame period of one Heartbeat window: its duration over its frames, the whole loop. The Heartbeat reads no engine frame, so the period is all it reports.",
        )
        context.recorder.add_sample(
            "frames_per_second",
            frames_per_second,
            label="frames per second",
            unit="fps",
            better="higher",
            group="Frame time (Heartbeat windows)",
            description="The Heartbeat's own rate for the window.",
        )
        context.progress(seen - arguments.warmup_windows, f"{frames_per_second:.1f} fps ({1000.0 / frames_per_second:.2f} ms)")
    return recording_started_at_line


def _record_rendering(
    context: runner.BenchmarkContext,
    process: TimedProcess,
    recording_started_at_line: int,
    windows: Optional[List[Any]] = None,
) -> None:
    """Records the surface size and every GPU pass time the renderer reported while frames were recorded.

    With capture export on, one sample of a pass is the mean over one
    recording window from `renderer.gpu_pass_ms`; without it, the renderer's
    `GPU timestamps` log reports are parsed.
    """
    recorder = context.recorder
    # The surface size: frames drawn at another size are another workload.
    for line in process.lines():
        size = parse_surface_size(line.text)
        if size:
            recorder.parameter("surface", f"{size[0]}x{size[1]}")
            break
    reports: List[Dict[str, float]] = []
    from_capture = False
    for window in windows or []:
        grouped = window.labelled_histogram("renderer.gpu_pass_ms")
        if grouped:
            from_capture = True
            reports.append(
                {label: sum(values) / len(values) for label, values in grouped.items()}
            )
    if not reports:
        reports = parse_gpu_timestamp_blocks(line.text for line in process.lines(recording_started_at_line))
    if not reports:
        recorder.note(
            "No GPU timestamps report arrived while frames were recorded (the renderer prints one every "
            "120 frames); record more windows to get GPU pass times."
        )
        return
    group = (
        "GPU passes (one sample per window)"
        if from_capture
        else "GPU passes (one report per 120 frames)"
    )
    pass_identifiers: List[str] = []
    for report in reports:
        for label, milliseconds in report.items():
            identifier = f"gpu.{metric_safe(label) or 'pass'}"
            recorder.add_sample(
                identifier,
                milliseconds,
                label=label,
                unit="ms",
                better="lower",
                group=group,
                description="The pass's GPU time from the renderer's GPU timestamp queries.",
            )
            if identifier not in pass_identifiers:
                pass_identifiers.append(identifier)
        recorder.add_sample(
            "gpu.total",
            sum(report.values()),
            label="GPU time per frame (sum of passes)",
            unit="ms",
            better="lower",
            group=group,
            description="Every timed pass of one report added up: the GPU's share of a frame.",
        )
    recorder.breakdown(
        "gpu_passes",
        "GPU passes",
        pass_identifiers,
        total_metric_identifier="gpu.total",
        description="Each timed pass's median GPU time, in the order the renderer reports them.",
    )
    context.log(f"  [GPU] {len(reports)} profile report(s), {len(pass_identifiers)} timed pass(es)")


def run(context: runner.BenchmarkContext) -> None:
    """Runs the project once and records `repetitions` windows of frames."""
    run_pills(context, windowed=context.arguments.windowed, scratch_name="pills_iteration")


def run_pills(context: runner.BenchmarkContext, windowed: bool, scratch_name: str) -> None:
    """The pills measurement: the shipping binary, headless or `windowed` with the renderer.

    `scratch_name` names the scratch folder the capture export and the copied
    build artifacts are written to.
    """
    arguments = context.arguments
    recorder = context.recorder
    project = resolve_project(arguments.project)
    use_metrics = not arguments.no_metrics
    use_scopes = use_metrics and not arguments.no_scopes
    features: List[str] = ["rendering"] if windowed else []
    if use_scopes:
        features.append("profiling")
    feature_arguments = ("--features", ",".join(features)) if features else ()
    recorder.parameter("project", repository_relative(project))
    recorder.parameter("windowed", windowed)
    recorder.parameter("posture", "shipping")
    recorder.parameter("profile", arguments.profile)
    recorder.parameter("source", "capture export" if use_metrics else "heartbeat")
    recorder.parameter("scope_profiling", "standard" if use_scopes else "off")
    recorder.parameter("profiling_feature", "on" if "profiling" in features else "off")
    recorder.parameter("window_seconds", arguments.window_seconds if use_metrics else 3.0)
    recorder.parameter("warmup_windows", arguments.warmup_windows)
    recorder.note("The shipping binary runs the project linked in: no development host, no reload machinery.")
    if use_metrics:
        recorder.note(
            "One sample is one window of frames; every frame's time comes from the engine's capture export, "
            "which needs no profiling feature. A scope-tree run builds with the profiling feature."
        )
    else:
        recorder.note("One sample is one Heartbeat window of about three seconds: its frame count over its duration.")

    scratch_directory = SCRATCH_ROOT / scratch_name
    export_path = scratch_directory / "metrics.jsonl"
    # The shipping build copies its artifacts here instead of into the example.
    artifacts_directory = scratch_directory / "artifacts"
    artifacts_directory.mkdir(parents=True, exist_ok=True)
    # A windowed build draws uncapped and has the renderer time every GPU pass
    # (`WINDOWED_SETTINGS_OVERRIDES`, given to the build below).
    extra: Dict[str, str] = {}
    if use_metrics:
        export_path.unlink(missing_ok=True)
        extra[EXPORT_ENVIRONMENT_VARIABLE] = str(export_path)
        extra[CAPTURE_CHANNELS_ENVIRONMENT_VARIABLE] = (
            SCOPE_CAPTURE_CHANNELS if use_scopes else FRAME_CAPTURE_CHANNELS
        )
    environment = shipping_environment(extra)

    with exclusive_host():
        try:
            if arguments.skip_build:
                binary = shipping_artifact(artifacts_directory, arguments.profile)
                if binary is None:
                    raise BenchmarkFailure(
                        f"--skip-build: no shipping binary in {repository_relative(artifacts_directory)} "
                        "and no cargo output to fall back on"
                    )
            else:
                context.step(
                    "building the shipping binary"
                    + (" with the profiling feature" if "profiling" in features else "")
                )
                binary = build_shipping_binary(
                    project,
                    feature_arguments,
                    arguments.profile,
                    artifacts_directory,
                    echo=context.verbose,
                    settings_overrides=WINDOWED_SETTINGS_OVERRIDES if windowed else None,
                )

            # A shipping binary has no development host, so no line announces
            # its loop: the first Heartbeat is the first proof that frames run,
            # one reporting window (about three seconds) in.
            context.step("starting the project")
            with TimedProcess([str(binary)], MODULES_ROOT, environment, echo=context.verbose) as process:
                first_frame = process.wait_for(
                    HEARTBEAT_PATTERN,
                    context.timeout(STARTUP_TIMEOUT_SECONDS),
                    description="the first Heartbeat (frames running)",
                )
                context.log(
                    f"  [STEP] frames running after {first_frame.milliseconds / 1000.0:.1f} s; measuring frames"
                )
                if use_metrics:
                    recording_started_at_line, windows = _measure_with_export(
                        context, process, MetricsExportReader(export_path)
                    )
                else:
                    recording_started_at_line = _measure_with_heartbeat(context, process, first_frame.index + 1)
                    windows = []
                if windowed:
                    _record_rendering(context, process, recording_started_at_line, windows)
                recorder.add_sample(
                    "spawn_to_first_frame_report",
                    first_frame.milliseconds,
                    label="spawn to first frame report",
                    unit="ms",
                    better=None,
                    group="World",
                    description="Reported only: the spawn to the first Heartbeat, which lands after one full three-second reporting window. Startup detail belongs to host_startup.",
                )
        finally:
            if not arguments.skip_build:
                # The bundle is build output. Put the committed stub back even
                # when the run failed, so the tree never keeps a generation that
                # a later build could compile against.
                restore_shipping_bundle_stub()


DEFINITION = runner.BenchmarkDefinition(
    name="pills_iteration",
    title="Pills iteration",
    description="Frame time of the pills demo: 100,000 entities updated every frame, every frame measured.",
    run=run,
    add_arguments=add_arguments,
    default_repetitions=10,
    example_usage=(
        "python devops/benchmarks/scenarios/pills_iteration.py",
        "python devops/benchmarks/scenarios/pills_iteration.py --profile release-fast --repetitions 15",
    ),
)


if __name__ == "__main__":
    sys.exit(runner.main(DEFINITION))
