#!/usr/bin/env python3
"""
Pill Lab benchmark: frame time of the pills demo, one hundred thousand entities.

REQUIREMENTS
  - Python 3.8+
  - The Rust toolchain on PATH (the host is built before it is measured)

DESCRIPTION
    Runs the `ecs_performance_rust` benchmark project - 100,000 entities moved
    through a curl noise field every frame - and measures its frames. Headless
    by default: the headless loop has no frame pacing, so a frame is the
    engine's update work (the curl noise system, the camera, the queries over
    every pill) and nothing else. `--windowed` adds the renderer, uncapped through
    `PILL_PRESENT_MODE=immediate`, so a frame includes drawing every pill.

    The host is built with the `metrics` cargo feature and started with
    `PILL_METRICS_EXPORT`, so the engine writes every frame's time to a file
    (`benchmark_framework/metrics_export.py`). One sample of each metric is one
    `--window-seconds` window of frames:

      frame time            the mean of the window's frames
      p50 / p95 / p99 / max the window's frame time percentiles - the tail is
                            where hitches show
      engine pass           the engine's own pass (`ecs.frame_time_ms`), the
                            part of the frame the systems and commands take
      world                 entities, archetypes, systems, components

    `--no-metrics` skips the feature (no engine rebuild) and samples the host's
    Heartbeat line instead: one window-average frame rate every three seconds.

    The first `--warmup-windows` windows are discarded. The hot reload
    watchers are off unless `--keep-watchers`, so no background thread polls
    the disk while frames are measured. `--profile development-optimized`
    measures optimized code, which is what a performance change should be
    judged on; the default `dev` profile is the one every development run uses.

USAGE
    python devops/benchmarks/bench_pills_iteration.py [shared options]
        [--project DIR] [--windowed] [--profile dev|development-optimized]
        [--window-seconds S] [--warmup-windows N] [--no-metrics]
        [--keep-watchers] [--skip-build]

EXAMPLE USAGE
    python devops/benchmarks/bench_pills_iteration.py
    python devops/benchmarks/bench_pills_iteration.py --profile development-optimized --repetitions 15
    python devops/benchmarks/bench_pills_iteration.py --windowed
    python devops/benchmarks/pill_lab.py run pills_iteration --compare-to previous

--- SCRIPT ---
"""

# Standard library
import argparse
import re
import sys
import time
from pathlib import Path
from typing import Dict, List

sys.path.insert(0, str(Path(__file__).resolve().parent))

# Current package
from benchmark_framework import runner  # noqa: E402
from benchmark_framework.host_logs import (  # noqa: E402
    HEARTBEAT_PATTERN,
    STARTUP_TOKEN,
    parse_gpu_timestamp_blocks,
    parse_heartbeat,
    parse_surface_size,
)
from benchmark_framework.host_runs import (  # noqa: E402
    OPTIMIZED_DEVELOPMENT_PROFILE,
    build_package,
    cargo_binary,
    exclusive_host,
    host_environment,
    resolve_project,
)
from benchmark_framework.locations import MODULES_ROOT, SCRATCH_ROOT, repository_relative  # noqa: E402
from benchmark_framework.log_tokens import LogToken  # noqa: E402
from benchmark_framework.measurement import MeasurementRecorder  # noqa: E402
from benchmark_framework.metrics_export import EXPORT_ENVIRONMENT_VARIABLE, MetricsExportReader, MetricsWindow  # noqa: E402
from benchmark_framework.processes import BenchmarkFailure, TimedProcess  # noqa: E402
from benchmark_framework.statistics import percentile_of_sorted  # noqa: E402

# Shared devops code: the project catalogue the suites read too.
from core.projects import ECS_PERFORMANCE_PROJECT_ROOT  # noqa: E402

DEFAULT_PROJECT = repository_relative(ECS_PERFORMANCE_PROJECT_ROOT)
STARTUP_TIMEOUT_SECONDS = 900.0
# A Heartbeat window is about three seconds; a missing one means a stall.
HEARTBEAT_TIMEOUT_SECONDS = 60.0
# The renderer's switch for timing every GPU pass.
GPU_PROFILE_ENVIRONMENT_VARIABLE = "PILL_GPU_PROFILE"
# The scope recorder's switch and its span stream.
SCOPE_PROFILING_ENVIRONMENT_VARIABLE = "PILL__ENGINE__SCOPE_PROFILING__LEVEL"
SPAN_EXPORT_ENVIRONMENT_VARIABLE = "PILL_SPAN_EXPORT"
# The histograms the engine records every frame.
FRAME_METRIC = "engine.frame_time_ms"
ENGINE_PASS_METRIC = "ecs.frame_time_ms"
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
        default="dev",
        choices=("dev", OPTIMIZED_DEVELOPMENT_PROFILE),
        help="cargo profile of the host and the project (default: dev)",
    )
    parser.add_argument("--window-seconds", type=float, default=3.0, help="length of one sample window (default: 3)")
    parser.add_argument("--warmup-windows", type=int, default=2, help="windows discarded before recording (default: 2)")
    parser.add_argument(
        "--no-metrics",
        action="store_true",
        help="sample the Heartbeat line instead of the metrics export (no `metrics` feature build)",
    )
    parser.add_argument(
        "--no-scopes",
        action="store_true",
        help="run with the scope recorder off: the frame-time baseline for an overhead A/B",
    )
    parser.add_argument("--keep-watchers", action="store_true", help="leave the hot reload watchers on")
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

    base = {node["node"]: "scope." + ".".join(_metric_safe(part) for part in path_parts(node["node"])) for node in nodes}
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
            "scope." + _metric_safe(label_of(node_id)),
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
            description=f"Every root zone recorded on {kind_label}, added up: CPU time, one group per thread kind.",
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
            identifier = "system." + _metric_safe(system)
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
    frames = sorted(window.histogram(FRAME_METRIC))
    if not frames:
        raise BenchmarkFailure(f"the metrics export recorded no {FRAME_METRIC} sample in a {window_seconds:.0f} s window")
    mean = sum(frames) / len(frames)
    group = "Frame time (every frame of a window)"
    for identifier, label, value, description in (
        ("frame_time", "frame time (mean)", mean, "The mean of every frame in the window."),
        ("frame_time.p50", "frame time p50", percentile_of_sorted(frames, 0.50), "Half the window's frames were faster."),
        ("frame_time.p95", "frame time p95", percentile_of_sorted(frames, 0.95), "One frame in twenty was slower."),
        ("frame_time.p99", "frame time p99", percentile_of_sorted(frames, 0.99), "One frame in a hundred was slower: where hitches show."),
        ("frame_time.max", "worst frame", frames[-1], "The slowest frame of the window."),
    ):
        recorder.add_sample(identifier, value, label=label, unit="ms", better="lower", group=group, description=description)
    recorder.add_sample(
        "frames_per_second",
        1000.0 / mean if mean > 0 else 0.0,
        label="frames per second",
        unit="fps",
        better="higher",
        group=group,
        description="The window's frames over their total time.",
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

    # The engine's own pass, and the rest of the frame around it.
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
            max(0.0, mean - pass_mean),
            label="rest of the frame (mean)",
            unit="ms",
            better="lower",
            group=pass_group,
            description="The frame time outside the engine pass: the frontend's own loop around it (events, input, pacing).",
        )
        recorder.breakdown(
            "frame_composition",
            "Frame composition",
            ["engine_pass", "frame_outside_engine_pass"],
            total_metric_identifier="frame_time",
            description="The mean frame, split into the engine's pass and the rest of the frame around it.",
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
    p99 = percentile_of_sorted(frames, 0.99)
    return f"{len(frames)} frames, mean {mean:.2f} ms, p99 {p99:.2f} ms, worst {frames[-1]:.2f} ms"


def _measure_with_export(context: runner.BenchmarkContext, process: TimedProcess, reader: MetricsExportReader) -> int:
    """Discards the warm-up windows, then records one window per repetition.

    Returns the output line index the recording began at, so log reports
    (the GPU profile's) can be taken from the same span.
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
    for repetition in range(1, context.repetitions + 1):
        # One window: the frames the export appends while this sleep runs.
        time.sleep(arguments.window_seconds)
        if not process.alive():
            raise BenchmarkFailure(f"the host exited during window {repetition}\n--- last output ---\n{process.tail()}")
        summary = _record_frame_window(context.recorder, reader.read_new(), arguments.window_seconds)
        context.progress(repetition, summary)
    return recording_started_at_line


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
            "frame_time",
            1000.0 / frames_per_second,
            label="frame time (mean)",
            unit="ms",
            better="lower",
            group="Frame time (Heartbeat windows)",
            description="The mean frame time of one Heartbeat window: its duration over its frames.",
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


def _metric_safe(text: str) -> str:
    """`text` reduced to the characters a metric id holds."""
    return re.sub(r"[^a-z0-9_]+", "_", text.lower()).strip("_") or "pass"


def _record_rendering(context: runner.BenchmarkContext, process: TimedProcess, recording_started_at_line: int) -> None:
    """Records the surface size and every GPU pass time the renderer reported while frames were recorded.

    The renderer prints one GPU timestamps report every 120 frames, so one
    sample of a pass is one report; a slow frame rate gives few of them.
    """
    recorder = context.recorder
    # The surface size: frames drawn at another size are another workload.
    for line in process.lines():
        size = parse_surface_size(line.text)
        if size:
            recorder.parameter("surface", f"{size[0]}x{size[1]}")
            break
    reports = parse_gpu_timestamp_blocks(line.text for line in process.lines(recording_started_at_line))
    if not reports:
        recorder.note(
            "No GPU timestamps report arrived while frames were recorded (the renderer prints one every "
            "120 frames); record more windows to get GPU pass times."
        )
        return
    group = "GPU passes (one report per 120 frames)"
    pass_identifiers: List[str] = []
    for report in reports:
        for label, milliseconds in report.items():
            identifier = f"gpu.{_metric_safe(label)}"
            recorder.add_sample(
                identifier,
                milliseconds,
                label=label,
                unit="ms",
                better="lower",
                group=group,
                description="The pass's GPU time in one profile report, from the renderer's timestamp queries.",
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
    """The pills measurement: headless, or `windowed` with the renderer and its GPU profile.

    `scratch_name` names the scratch folder the metrics export is written to.
    """
    arguments = context.arguments
    recorder = context.recorder
    project = resolve_project(arguments.project)
    use_metrics = not arguments.no_metrics
    features: List[str] = (["rendering"] if windowed else []) + (["metrics"] if use_metrics else [])
    feature_arguments = ("--features", ",".join(features)) if features else ()
    recorder.parameter("project", repository_relative(project))
    recorder.parameter("windowed", windowed)
    recorder.parameter("profile", arguments.profile)
    recorder.parameter("source", "metrics export" if use_metrics else "heartbeat")
    use_scopes = use_metrics and not arguments.no_scopes
    recorder.parameter("scope_profiling", "standard" if use_scopes else "off")
    recorder.parameter("window_seconds", arguments.window_seconds if use_metrics else 3.0)
    recorder.parameter("warmup_windows", arguments.warmup_windows)
    recorder.parameter("watchers", arguments.keep_watchers)
    if use_metrics:
        recorder.note("One sample is one window of frames; every frame's time comes from the engine's metrics export.")
    else:
        recorder.note("One sample is one Heartbeat window of about three seconds: its frame count over its duration.")
    if arguments.profile == "dev":
        recorder.note("Unoptimized dev profile: compare runs of the same profile only.")

    export_path = SCRATCH_ROOT / scratch_name / "metrics.jsonl"
    # A windowed run draws uncapped and has the renderer time every GPU pass.
    extra = {"PILL_PRESENT_MODE": "immediate", GPU_PROFILE_ENVIRONMENT_VARIABLE: "1"} if windowed else {}
    if use_metrics:
        export_path.unlink(missing_ok=True)
        extra[EXPORT_ENVIRONMENT_VARIABLE] = str(export_path)
    if use_scopes:
        span_path = SCRATCH_ROOT / scratch_name / "spans.jsonl"
        span_path.unlink(missing_ok=True)
        extra[SCOPE_PROFILING_ENVIRONMENT_VARIABLE] = "standard"
        extra[SPAN_EXPORT_ENVIRONMENT_VARIABLE] = str(span_path)
    environment = host_environment(project, quiet=not arguments.keep_watchers, extra=extra)

    with exclusive_host():
        if arguments.skip_build:
            binary = cargo_binary("pill_standalone", arguments.profile)
            if not binary.is_file():
                raise BenchmarkFailure(f"--skip-build: {repository_relative(binary)} does not exist")
        else:
            context.step("building the host" + (" with the metrics feature" if use_metrics else ""))
            binary = build_package("pill_standalone", feature_arguments, arguments.profile, echo=context.verbose)

        context.step("starting the project (the first start builds it)")
        with TimedProcess([str(binary)], MODULES_ROOT, environment, echo=context.verbose) as process:
            loop_line = process.wait_for(
                STARTUP_TOKEN, context.timeout(STARTUP_TIMEOUT_SECONDS), description="the project loop"
            )
            context.log(f"  [STEP] project loop after {loop_line.milliseconds / 1000.0:.1f} s; measuring frames")
            if use_metrics:
                recording_started_at_line = _measure_with_export(context, process, MetricsExportReader(export_path))
            else:
                recording_started_at_line = _measure_with_heartbeat(context, process, loop_line.index)
            if windowed:
                _record_rendering(context, process, recording_started_at_line)
            # The lines this run's numbers came from. A `--no-metrics` run reads
            # every frame from the Heartbeat; a GPU report is optional and noted
            # by `_record_rendering` when it does not arrive, so it is not a token.
            tokens = [
                LogToken("project_loop", "the project loop", STARTUP_TOKEN, "The moment the measured frames begin."),
            ]
            if not use_metrics:
                tokens.append(
                    LogToken(
                        "heartbeat",
                        "the host's Heartbeat line",
                        HEARTBEAT_PATTERN,
                        "Every frame of a `--no-metrics` run is read from these windows.",
                    )
                )
            context.check_log_tokens(process.lines(), tokens)
            recorder.add_sample(
                "spawn_to_project_loop",
                loop_line.milliseconds,
                label="spawn to project loop",
                unit="ms",
                better=None,
                group="World",
                description="Reported only: the startup includes spawning every entity (see host_startup for detail).",
            )


DEFINITION = runner.BenchmarkDefinition(
    name="pills_iteration",
    title="Pills iteration",
    description="Frame time of the pills demo: 100,000 entities updated every frame, every frame measured.",
    run=run,
    add_arguments=add_arguments,
    default_repetitions=10,
    example_usage=(
        "python devops/benchmarks/bench_pills_iteration.py",
        "python devops/benchmarks/bench_pills_iteration.py --profile development-optimized --repetitions 15",
    ),
)


if __name__ == "__main__":
    sys.exit(runner.main(DEFINITION))
