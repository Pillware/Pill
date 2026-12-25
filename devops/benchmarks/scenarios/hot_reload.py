#!/usr/bin/env python3
"""
PillMark benchmark: how long a hot reload takes, from the saved edit to the swap.

REQUIREMENTS
  - Python 3.11+
  - The Rust toolchain on PATH (the host is built before it is measured)

DESCRIPTION
    Starts the development host on the minimal scene benchmark project and
    applies real, reversible source edits, timing each one from the moment the
    file is written:

      project_reload   the cube's spin rate in the project's `src/lib.rs`
                       (alternating 0.6 and 0.5), timed to the reload's total
                       line
      module_reload    `pill_spline`'s sample offset, timed to the module's
                       "extension hot reload complete" line
      cascade          the same module edit, timed to the cascaded project
                       reload's total line: the whole cost a person waits for

    Each case also records the host's own phases (build, stage, load, init,
    migrate), read from the capture's `host.reload.*_ms` metrics when the
    export holds them and from the `Hot reload finished` lines otherwise
    (the run's `timing_source` parameter says which), how long the watcher
    took to notice the edit (the write to the first build line), and the
    crates cargo rebuilt. The phases are laid out as one breakdown per case,
    with what is left of the wall time as `rest`.

    Function hot patching is off (`PILL__HOST__FUNCTION_HOT_PATCHING=0`), so
    every edit takes the reload path. Each case runs one unrecorded warm-up
    edit first. Every edited file is restored when the run ends, even when it
    fails or is interrupted.

USAGE
    python devops/benchmarks/scenarios/hot_reload.py [shared options]
        [--cases project_reload,module_reload] [--settle-seconds S] [--skip-build]

EXAMPLE USAGE
    python devops/benchmarks/scenarios/hot_reload.py
    python devops/benchmarks/scenarios/hot_reload.py --repetitions 8 --cases project_reload
    python devops/benchmarks/pill-mark.py run hot_reload --compare-to previous

--- SCRIPT ---
"""

# Standard library
import argparse
import re
import sys
import time
from pathlib import Path
from typing import Callable, Dict, List, Optional, Tuple

sys.path.insert(0, str(Path(__file__).resolve().parent))
sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "pill-mark"))

# Current package
from core import runner  # noqa: E402
from core.host_logs import (  # noqa: E402
    HOT_RELOAD_FINISHED_PATTERN,
    STARTUP_TOKEN,
    TOTAL_RELOAD_PATTERN,
    parse_crates_rebuilt,
    parse_hot_reload_finished,
    parse_total_reload_milliseconds,
)
from core.host_runs import (  # noqa: E402
    exclusive_host,
    host_environment,
    prepare_host,
)
from core.locations import MODULES_ROOT, SCRATCH_ROOT, repository_relative  # noqa: E402
from core.log_tokens import LogToken  # noqa: E402
from core.measurement import MeasurementRecorder  # noqa: E402
from core.metrics_export import (  # noqa: E402
    PROFILING_CHANNELS_ENVIRONMENT_VARIABLE,
    PROFILING_OUTPUT_FILE_ENVIRONMENT_VARIABLE,
    HOST_METRICS_CAPTURE_CHANNELS,
    MetricsExportReader,
    MetricsWindow,
)
from core.processes import BenchmarkFailure, TimedLine, TimedProcess  # noqa: E402

STARTUP_TIMEOUT_SECONDS = 900.0
RELOAD_TIMEOUT_SECONDS = 300.0
# The phases a `Hot reload finished` line reports, in the order they happen.
HOST_PHASES = ("build", "stage", "load", "init", "migrate")
# The first line a reload prints once the watcher has handed the edit over.
BUILD_STARTED_PATTERN = re.compile(r"building (extension|project module)")
MODULE_COMPLETE_TOKEN = "extension hot reload complete"
# A module edit's transaction ends with the cascaded project reload's total.
CASCADE_TOTAL_PATTERN = re.compile(r"Total cascaded reload duration")
# The extension whose edit the module case times; the minimal scene project
# loads it and depends on its crate, so the edit cascades into a project reload.
SPLINE_MODULE = "pill_spline"
CASE_NAMES = ("project_reload", "module_reload")

# The lines a reload's numbers come from. A reload that stops printing one of
# them still ends at its total line, so the phases it feeds would silently keep
# their names with different meanings.
LOG_TOKENS = {
    "build_started": LogToken(
        "build_started",
        "the reload's first build line",
        BUILD_STARTED_PATTERN,
        "Where the watcher's detection ends and the host's build begins.",
    ),
    "finished": LogToken(
        "hot_reload_finished",
        "the host's phase line",
        HOT_RELOAD_FINISHED_PATTERN,
        "Splits one reload into build, stage, load, init and migrate.",
    ),
    "total": LogToken(
        "reload_total",
        "the host's total duration line",
        TOTAL_RELOAD_PATTERN,
        "The end of a project reload.",
    ),
    "module_complete": LogToken(
        "module_complete",
        "the module's completion line",
        MODULE_COMPLETE_TOKEN,
        "The end of a module's own reload, before the project it cascades into.",
    ),
    "cascade_total": LogToken(
        "cascade_total",
        "the cascade's total line",
        CASCADE_TOTAL_PATTERN,
        "The end of the project reload a module edit cascades into.",
    ),
}


def add_arguments(parser: argparse.ArgumentParser) -> None:
    """The hot reload benchmark's own options."""
    parser.add_argument(
        "--cases",
        default=",".join(CASE_NAMES),
        help=f"comma-separated cases to run (default: {','.join(CASE_NAMES)}; module_reload also records the cascade)",
    )
    parser.add_argument(
        "--settle-seconds",
        type=float,
        default=1.5,
        help="quiet time after each reload before the next edit (default: 1.5)",
    )
    parser.add_argument("--skip-build", action="store_true", help="launch the existing binary without building it")


class EditPoint:
    """One source file the benchmark edits, restored byte for byte at the end."""

    def __init__(self, path: Path, next_content: Callable[[str], str]) -> None:
        self.path = path
        self.next_content = next_content
        self.original: Optional[bytes] = None

    def snapshot(self) -> None:
        """Keeps the file's original bytes for `restore`."""
        self.original = self.path.read_bytes()

    def apply(self) -> None:
        """Writes the next edit of the file."""
        from devops.core.suite_common import atomic_write

        content = self.path.read_text(encoding="utf-8")
        atomic_write(self.path, self.next_content(content))

    def restore(self) -> None:
        """Puts the original bytes back when the file was changed."""
        if self.original is not None and self.path.read_bytes() != self.original:
            self.path.write_bytes(self.original)


# The project's edit point: the spin rate line, in its two alternating forms.
SPIN_RATES_LINES = (
    "pub const SPIN_RATES_RADIANS_PER_SECOND: [f32; 3] = [0.6, 1.0, 0.3];",
    "pub const SPIN_RATES_RADIANS_PER_SECOND: [f32; 3] = [0.5, 1.0, 0.3];",
)


def _toggle_spin_rate(content: str) -> str:
    """Moves the minimal scene's X spin rate between 0.6 and 0.5.

    The edit changes behaviour only, never a component's shape, so the reload
    takes the ordinary path rather than a schema migration.
    """
    first_line, second_line = SPIN_RATES_LINES
    if first_line in content:
        return content.replace(first_line, second_line, 1)
    if second_line in content:
        return content.replace(second_line, first_line, 1)
    raise BenchmarkFailure("the minimal scene project's `SPIN_RATES_RADIANS_PER_SECOND` line is not in either form")


def _bump_spline_offset(content: str) -> str:
    """Moves `pill_spline`'s sample offset one step, as the cascade suite does."""
    from devops.core.suite_common import edit_spline_sample_offset

    edit = edit_spline_sample_offset(content)
    return content.replace(edit.old_line, edit.new_line, 1)


def _finished_events(lines: List[TimedLine]) -> List[Dict]:
    """Every `Hot reload finished` line among `lines`, parsed."""
    events = []
    for line in lines:
        event = parse_hot_reload_finished(line.text)
        if event is not None:
            events.append(event)
    return events


def _capture_events(window: Optional[MetricsWindow]) -> List[Dict]:
    """The reload events the capture recorded, one per module, in record order."""
    if window is None:
        return []
    by_module: Dict[str, Dict] = {}
    order: List[str] = []
    for name, label, value in window.named_samples("host.reload."):
        if not label or not name.endswith("_ms"):
            continue
        step = name[len("host.reload.") : -len("_ms")]
        if step not in ("build", "stage", "load", "init", "migrate"):
            continue
        if label not in by_module:
            by_module[label] = {"module": label}
            order.append(label)
        by_module[label][f"{step}_ms"] = value
    events = []
    for module in order:
        event = by_module[module]
        for phase in HOST_PHASES:
            event.setdefault(f"{phase}_ms", 0.0)
        events.append(event)
    return events


def _capture_cascade_total(window: Optional[MetricsWindow]) -> Optional[float]:
    """The host's whole-transaction duration from the capture, if it recorded one."""
    if window is None:
        return None
    samples = [
        value
        for name, label, value in window.named_samples("host.reload.")
        if name == "host.reload.cascade_ms"
    ]
    return samples[-1] if samples else None


def _rebuilt_crates(lines: List[TimedLine]) -> List[Tuple[str, float]]:
    """Every crate cargo rebuilt, from the `crates rebuilt by cargo:` lines."""
    crates: List[Tuple[str, float]] = []
    for line in lines:
        crates.extend(parse_crates_rebuilt(line.text))
    return crates


def _record_case(
    recorder: MeasurementRecorder,
    case: str,
    label: str,
    wall_milliseconds: float,
    detection_milliseconds: Optional[float],
    events: List[Tuple[Optional[str], Optional[Dict]]],
    rebuilt: List[Tuple[str, float]],
) -> None:
    """Records one reload of `case`: wall time, detection, the host's phases and the rest.

    `events` pairs each `Hot reload finished` event with the name its metrics
    carry: None for a case with one reload (`project_reload.build`), a name
    for each reload of a cascade (`cascade.module.build`).
    """
    recorder.add_sample(
        f"{case}.wall",
        wall_milliseconds,
        label=f"{label}: edit to reloaded",
        unit="ms",
        better="lower",
        group="Totals",
        description="From the edited file's write to the reload's completion line, watcher latency included.",
    )
    phase_identifiers: List[str] = []
    accounted = 0.0
    if detection_milliseconds is not None:
        identifier = f"{case}.detection"
        recorder.add_sample(
            identifier,
            detection_milliseconds,
            label=f"{label}: watcher notices the edit",
            unit="ms",
            better="lower",
            group=label,
            description="From the write to the reload's first build line: the file watcher's debounce and hand-over.",
        )
        phase_identifiers.append(identifier)
        accounted += detection_milliseconds
    # The host's phases, per reload of the transaction, in the order they ran.
    for event_name, event in events:
        if event is None:
            continue
        prefix = f"{case}.{event_name}" if event_name else case
        phase_label = f"{label}: {event_name} " if event_name else f"{label}: "
        for phase in HOST_PHASES:
            identifier = f"{prefix}.{phase}"
            recorder.add_sample(
                identifier,
                event[f"{phase}_ms"],
                label=f"{phase_label}{phase}",
                unit="ms",
                better="lower",
                group=label,
                description=f"The host's own `{phase}` time for {event['module']}.",
            )
            phase_identifiers.append(identifier)
            accounted += event[f"{phase}_ms"]
    identifier = f"{case}.rest"
    recorder.add_sample(
        identifier,
        max(0.0, wall_milliseconds - accounted),
        label=f"{label}: rest",
        unit="ms",
        better="lower",
        group=label,
        description="Wall time no recorded phase accounts for: scheduling, logging, the frame the swap waits for.",
    )
    phase_identifiers.append(identifier)
    if rebuilt:
        recorder.add_sample(
            f"{case}.rebuilt_crates",
            len(rebuilt),
            label=f"{label}: crates rebuilt",
            unit="count",
            better=None,
            group=label,
            description="How many crates cargo recompiled or relinked for this reload.",
        )
    recorder.breakdown(
        f"{case}_phases",
        f"{label} phases",
        phase_identifiers,
        total_metric_identifier=f"{case}.wall",
        description="Detection, the host's phases, then the rest of the wall time.",
    )


def _reload_once(
    context: runner.BenchmarkContext,
    process: TimedProcess,
    edit_point: EditPoint,
    end_pattern,
    end_description: str,
) -> Tuple[float, TimedLine, Optional[float], float]:
    """Applies one edit and waits for `end_pattern` after it.

    Returns the wall time in milliseconds, the end line, the detection time
    (the write to the first build line, or None) and the write's moment in
    seconds on the process clock.
    """
    anchor = process.line_count
    edit_written = process.elapsed_seconds
    edit_point.apply()
    end_line = process.wait_for(
        end_pattern,
        context.timeout(RELOAD_TIMEOUT_SECONDS),
        start_index=anchor,
        description=end_description,
    )
    detection = None
    for line in process.lines(anchor):
        if BUILD_STARTED_PATTERN.search(line.text):
            detection = (line.seconds - edit_written) * 1000.0
            break
    return (end_line.seconds - edit_written) * 1000.0, end_line, detection, edit_written


def _last_event_for(events: List[Dict], module: str) -> Optional[Dict]:
    """The last `Hot reload finished` event of `module`, if any."""
    matching = [event for event in events if event["module"] == module]
    return matching[-1] if matching else None


def _run_project_reload(
    context: runner.BenchmarkContext,
    process: TimedProcess,
    edit_point: EditPoint,
    project_package: str,
    record: bool,
    capture_reader: Optional[MetricsExportReader] = None,
) -> Tuple[str, List[Tuple[str, float]], Optional[bool]]:
    """One project edit to its total line; records it unless `record` is false."""
    anchor = process.line_count
    wall, end_line, detection, _ = _reload_once(
        context, process, edit_point, TOTAL_RELOAD_PATTERN, "the project reload's total line"
    )
    lines = process.lines(anchor)
    rebuilt = _rebuilt_crates(lines)
    context.check_log_tokens(lines, [LOG_TOKENS[name] for name in ("build_started", "finished", "total")])
    capture_window = capture_reader.read_new() if capture_reader is not None else None
    capture_events = _capture_events(capture_window)
    used_capture = bool(capture_events)
    if record:
        event = _last_event_for(capture_events, project_package) or _last_event_for(
            _finished_events(lines), project_package
        )
        _record_case(context.recorder, "project_reload", "Project reload", wall, detection, [(None, event)], rebuilt)
        host_total = _capture_cascade_total(capture_window)
        if host_total is None:
            host_total = parse_total_reload_milliseconds(end_line.text)
        if host_total is not None:
            context.recorder.add_sample(
                "project_reload.host_total",
                host_total,
                label="Project reload: host-measured total",
                unit="ms",
                better="lower",
                group="Project reload",
                description="The host's own total for the transaction, from its first build to the swap.",
            )
    return f"edit to reloaded {wall:.0f} ms", rebuilt, used_capture


def _run_module_reload(
    context: runner.BenchmarkContext,
    process: TimedProcess,
    edit_point: EditPoint,
    project_package: str,
    record: bool,
    capture_reader: Optional[MetricsExportReader] = None,
) -> Tuple[str, List[Tuple[str, float]], Optional[bool]]:
    """One module edit, timed twice: to the module's swap and to the cascade's total line."""
    anchor = process.line_count
    module_wall, module_line, detection, _ = _reload_once(
        context, process, edit_point, MODULE_COMPLETE_TOKEN, "the module reload"
    )
    cascade_line = process.wait_for(
        CASCADE_TOTAL_PATTERN,
        context.timeout(RELOAD_TIMEOUT_SECONDS),
        start_index=anchor,
        description="the cascaded reload's total line",
    )
    # Both ends are measured from the same write.
    cascade_wall = module_wall + (cascade_line.milliseconds - module_line.milliseconds)
    lines = process.lines(anchor)
    capture_window = capture_reader.read_new() if capture_reader is not None else None
    capture_events = _capture_events(capture_window)
    used_capture = bool(capture_events)
    events = capture_events or _finished_events(lines)
    rebuilt = _rebuilt_crates(lines)
    context.check_log_tokens(
        lines,
        [LOG_TOKENS[name] for name in ("build_started", "finished", "module_complete", "cascade_total")],
    )
    if record:
        module_event = _last_event_for(events, SPLINE_MODULE)
        project_event = _last_event_for(events, project_package)
        _record_case(context.recorder, "module_reload", "Module reload", module_wall, detection, [(None, module_event)], [])
        _record_case(
            context.recorder,
            "cascade",
            "Cascade",
            cascade_wall,
            detection,
            [("module", module_event), ("project", project_event)],
            rebuilt,
        )
    return f"module {module_wall:.0f} ms, cascade {cascade_wall:.0f} ms", rebuilt, used_capture


def run(context: runner.BenchmarkContext) -> None:
    """Starts the host once and runs each requested case `repetitions` times."""
    from devops.core.projects import MINIMAL_SCENE_PROJECT_LIB_RS, MINIMAL_SCENE_PROJECT_ROOT

    arguments = context.arguments
    recorder = context.recorder
    cases = [name.strip() for name in arguments.cases.split(",") if name.strip()]
    unknown = [name for name in cases if name not in CASE_NAMES]
    if unknown:
        raise BenchmarkFailure(f"unknown case(s) {', '.join(unknown)}; known: {', '.join(CASE_NAMES)}")
    project_package = MINIMAL_SCENE_PROJECT_ROOT.name
    spline_source = MODULES_ROOT / "extensions" / "pill_spline" / "modules" / "runtime" / "src" / "component.rs"
    edit_points = {
        "project_reload": EditPoint(MINIMAL_SCENE_PROJECT_LIB_RS, _toggle_spin_rate),
        "module_reload": EditPoint(spline_source, _bump_spline_offset),
    }
    case_runners = {"project_reload": _run_project_reload, "module_reload": _run_module_reload}
    recorder.parameter("project", repository_relative(MINIMAL_SCENE_PROJECT_ROOT))
    recorder.parameter("cases", cases)
    recorder.parameter("settle_seconds", arguments.settle_seconds)
    recorder.parameter("function_hot_patching", False)
    recorder.note("Wall times run from the edited file's write, so they include the file watcher's latency.")

    capture_path = SCRATCH_ROOT / "hot_reload" / "capture.jsonl"
    capture_path.parent.mkdir(parents=True, exist_ok=True)
    capture_path.unlink(missing_ok=True)
    environment = host_environment(
        MINIMAL_SCENE_PROJECT_ROOT,
        extra={
            "PILL__HOST__FUNCTION_HOT_PATCHING": "0",
            "PILL_CARGO_TIMINGS": "1",
            PROFILING_OUTPUT_FILE_ENVIRONMENT_VARIABLE: str(capture_path),
            PROFILING_CHANNELS_ENVIRONMENT_VARIABLE: HOST_METRICS_CAPTURE_CHANNELS,
        },
    )
    for edit_point in edit_points.values():
        edit_point.snapshot()
    rebuilt_by_case: Dict[str, List] = {}
    captured_launches: List[bool] = []

    try:
        with exclusive_host():
            binary = prepare_host(
                context,
                "pill_standalone",
                skip_build=arguments.skip_build,
                build_step="building the host",
            )
            context.step("starting the host on the minimal scene project")
            with TimedProcess([str(binary)], MODULES_ROOT, environment, echo=context.verbose) as process:
                process.wait_for(STARTUP_TOKEN, context.timeout(STARTUP_TIMEOUT_SECONDS), description="the project loop")
                capture_reader = MetricsExportReader(capture_path)
                capture_reader.wait_until_started(context.timeout(30.0))
                # The settle lets the startup's watchers come up before the first edit.
                time.sleep(arguments.settle_seconds)

                # Each case: one warm-up edit, then `repetitions` recorded ones.
                for case in cases:
                    context.step(f"case {case}")
                    for _launch_index, is_warmup, repetition in runner.warmup_launches(context, warmup=True):
                        summary, rebuilt, used_capture = case_runners[case](
                            context,
                            process,
                            edit_points[case],
                            project_package,
                            not is_warmup,
                            capture_reader=capture_reader,
                        )
                        if is_warmup:
                            context.log(f"  [warm-up] {case}: {summary} (not recorded)")
                        else:
                            captured_launches.append(bool(used_capture))
                            context.progress(repetition, f"{case}: {summary}")
                            rebuilt_by_case.setdefault(case, []).append(
                                [[name, round(duration, 1)] for name, duration in rebuilt]
                            )
                        # A quiet gap keeps one reload's tail out of the next edit's timing.
                        time.sleep(arguments.settle_seconds)
        recorder.parameter("timing_source", "capture" if any(captured_launches) else "log")
    finally:
        for edit_point in edit_points.values():
            edit_point.restore()
    recorder.attach("rebuilt_crates", rebuilt_by_case)


DEFINITION = runner.BenchmarkDefinition(
    name="hot_reload",
    title="Hot reload",
    description="Edit-to-reloaded latency of a project reload, a module reload and its cascade, phase by phase.",
    run=run,
    add_arguments=add_arguments,
    default_repetitions=5,
    example_usage=(
        "python devops/benchmarks/scenarios/hot_reload.py",
        "python devops/benchmarks/scenarios/hot_reload.py --cases project_reload --repetitions 8",
    ),
)


if __name__ == "__main__":
    sys.exit(runner.main(DEFINITION))
