"""
The startup timeline the host and editor benchmarks share.

REQUIREMENTS: Python 3.11+ (standard library only).

DESCRIPTION
    A startup is a sequence of milestones - log lines whose arrival marks the
    end of a phase. `Milestone` names one, and `record_milestones` turns the
    times of a launch into one metric per phase: the time from the previous
    milestone that appeared to this one. A milestone a launch does not print
    (a headless host has no window) is skipped, so the phase after it simply
    starts from the last one that did appear; metric ids are named after the
    milestone that ends the phase, so they stay comparable across runs.

    Inside the "module loads" phase, every module the host builds and loads
    gets its own timing window, read from the host's own lines:

        module build started | step=i steps=n module="X"   the timing begins
        module DLL loaded successfully | module="X"         prepared and mapped
        loadable artifact loaded | module="X"               registered
          (or `watching for source changes | module="X"` for the project)
        the next module's build start, or the project loop  the timing ends

    which gives per module: `prepare` (the build step's batch validation or
    cargo build, staging the hot copy, mapping the DLL and its imports),
    `register` (the module's own
    registration and init) and `settle` (the watchers and hot patch arming
    that follow). Their sum is the module's whole share of the startup.

--- SCRIPT ---
"""

# Standard library
import re
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Dict, List, Optional, Sequence, Union

# Current package
from .host_logs import (
    ANALYTICS_HEADING_TOKEN,
    MODULE_BUILD_STARTED_PATTERN,
    MODULE_DLL_LOADED_PATTERN,
    MODULE_DLL_LOADED_TOKEN,
    STARTUP_TOKEN,
    parse_startup_analytics,
)
from .log_tokens import LogToken, milestone_token
from .measurement import MeasurementRecorder
from .metrics_export import HOST_METRICS_CAPTURE_CHANNELS, read_whole_capture
from .processes import TimedLine, matches

PatternText = Union[str, "re.Pattern[str]"]


@dataclass(frozen=True)
class Milestone:
    """One log line that ends a startup phase."""

    identifier: str
    # The phase that ends at this milestone, as a report names it.
    phase_label: str
    pattern: PatternText
    description: str = ""


# The first line of any kind: the executable has mapped its DLLs and started.
FIRST_OUTPUT = Milestone(
    "first_output",
    "process start to first output",
    re.compile(r"."),
    "From the spawn to the first line the process prints: loading the executable and its DLLs.",
)
ENGINE_WELCOME = Milestone(
    "engine_welcome",
    "until the engine starts",
    "welcome to the Pill engine",
    "Reading the project settings and starting the host.",
)
STARTUP_BUILD = Milestone(
    "startup_build",
    "startup cargo build",
    MODULE_BUILD_STARTED_PATTERN,
    "The one cargo invocation that builds every module before the first load; a no-op when nothing changed.",
)
MODULE_LOADS = Milestone(
    "module_loads",
    "module loads",
    STARTUP_TOKEN,
    "Staging, loading, registering and watching every module, then the project.",
)
# The metric `record_milestones` gives the module-loads milestone; the module
# timings hang under it in a report's tree.
MODULE_LOADS_PHASE_IDENTIFIER = "phase.module_loads"

MODULE_REGISTERED_PATTERN = re.compile(r"loadable artifact loaded|watching for source changes")

# The lines the module timings and the host analytics are read from, beside the
# milestones a benchmark waits for. A missing one is drift, not a quiet no-op:
# the next module's build start ends the previous module's timing window.
STARTUP_LOG_TOKENS = [
    LogToken(
        "module_build_started",
        "a module's build step",
        MODULE_BUILD_STARTED_PATTERN,
        "Each module's timing begins and the previous one ends at this line.",
    ),
    LogToken(
        "module_dll_loaded",
        "a module's DLL loaded",
        MODULE_DLL_LOADED_TOKEN,
        "Splits a module's timing into what it prepared and what it registered.",
    ),
    LogToken(
        "module_registered",
        "a module's registration",
        MODULE_REGISTERED_PATTERN,
        "The end of a module's registration; the project's own timing ends here instead of at its DLL.",
    ),
    LogToken(
        "startup_analytics",
        "the host's analytics table",
        ANALYTICS_HEADING_TOKEN,
        "The per-module build, stage, load and init times the host reports.",
    ),
]


def startup_log_tokens(milestones: Sequence[Milestone]) -> list:
    """The log tokens a startup benchmark reads: its milestones and the module-timing lines."""
    return [milestone_token(milestone) for milestone in milestones] + list(STARTUP_LOG_TOKENS)


def milestone_times(lines: Sequence[TimedLine], milestones: Sequence[Milestone]) -> Dict[str, float]:
    """The arrival time in milliseconds of each milestone, searched in order.

    Each milestone is looked for after the previous one that was found, so a
    pattern that also matches earlier lines (a module build start) is pinned
    to its place in the sequence.
    """
    times: Dict[str, float] = {}
    position = 0
    for milestone in milestones:
        # Search from the last found milestone's line onwards.
        for offset in range(position, len(lines)):
            line = lines[offset]
            if matches(milestone.pattern, line.text):
                times[milestone.identifier] = line.milliseconds
                position = offset
                break
    return times


def record_milestones(
    recorder: MeasurementRecorder,
    milestones: Sequence[Milestone],
    times: Dict[str, float],
    group: str,
    breakdown_identifier: str,
    breakdown_label: str,
    total_identifier: str,
    total_label: str,
    identifier_prefix: str = "phase",
    phase_values: Optional[Dict[str, float]] = None,
) -> None:
    """Records one launch's phases, their breakdown and the spawn-to-last total.

    Each phase's metric id is `<identifier_prefix>.<milestone>`; a benchmark
    that times two kinds of run in one repetition gives each its own prefix.
    `phase_values` carries phases the host measured itself (capture metrics);
    a phase in it keeps its id and takes the captured value, while spawn-timed
    phases and the total stay on the log timeline.
    """
    previous_time = 0.0
    phase_identifiers: List[str] = []
    last_found: Optional[float] = None
    # One sample per phase whose end milestone appeared.
    for milestone in milestones:
        captured = (phase_values or {}).get(milestone.identifier)
        if milestone.identifier not in times and captured is None:
            continue
        end_time = times.get(milestone.identifier, previous_time)
        identifier = f"{identifier_prefix}.{milestone.identifier}"
        value = captured if captured is not None else max(0.0, end_time - previous_time)
        recorder.add_sample(
            identifier,
            value,
            label=milestone.phase_label,
            unit="ms",
            better="lower",
            group=group,
            description=milestone.description,
        )
        phase_identifiers.append(identifier)
        previous_time = end_time
        if milestone.identifier in times:
            last_found = end_time
    if last_found is None:
        return
    recorder.add_sample(
        total_identifier,
        last_found,
        label=total_label,
        unit="ms",
        better="lower",
        group="Totals",
        description="From the spawn to the last milestone of the timeline.",
    )
    recorder.breakdown(
        breakdown_identifier,
        breakdown_label,
        phase_identifiers,
        total_metric_identifier=total_identifier,
        description="Consecutive phases of one launch; each bar is the median over the repetitions.",
    )


@dataclass
class ModuleTiming:
    """One module's share of the startup, in milliseconds since the launch."""

    module: str
    started: float
    dll_loaded: Optional[float]
    registered: Optional[float]
    ended: float


def module_timings(lines: Sequence[TimedLine]) -> List[ModuleTiming]:
    """Every module's timing, in the order the host built and loaded them."""
    starts = []
    for index, line in enumerate(lines):
        match = MODULE_BUILD_STARTED_PATTERN.search(line.text)
        if match:
            starts.append((index, match.group(3)))
    timings: List[ModuleTiming] = []
    # Each window runs from its build start to the next start or the loop line.
    for position, (start_index, module) in enumerate(starts):
        next_start_index = starts[position + 1][0] if position + 1 < len(starts) else len(lines)
        window = lines[start_index:next_start_index]
        dll_loaded: Optional[float] = None
        registered: Optional[float] = None
        ended: Optional[float] = None
        quoted = f'module="{module}"'
        for line in window[1:]:
            text = line.text
            if dll_loaded is None and MODULE_DLL_LOADED_PATTERN.search(text) and quoted in text:
                dll_loaded = line.milliseconds
            elif (
                dll_loaded is not None
                and registered is None
                and quoted in text
                and MODULE_REGISTERED_PATTERN.search(text)
            ):
                registered = line.milliseconds
            # The project loop ends the last module the startup loads.
            if STARTUP_TOKEN in text:
                ended = line.milliseconds
                break
        if ended is None:
            if next_start_index < len(lines):
                ended = lines[next_start_index].milliseconds
            else:
                # The last module of the run (a renderer loaded after the
                # loop) ends where its own lines end, not at whatever the
                # process printed last.
                ended = registered or dll_loaded or window[0].milliseconds
        timings.append(ModuleTiming(module, window[0].milliseconds, dll_loaded, registered, ended))
    return timings


def record_module_timings(
    recorder: MeasurementRecorder,
    timings: Sequence[ModuleTiming],
    parent_metric_identifier: Optional[str] = MODULE_LOADS_PHASE_IDENTIFIER,
) -> None:
    """Records each module's total, prepare, register and settle times, plus the breakdown.

    The modules hang under the module-loads phase `record_milestones` recorded,
    so a report's tree shows them inside the phase they are the inside of. A
    benchmark whose milestones use another prefix passes its own identifier.
    """
    totals: List[str] = []
    # Four metrics per module, declared in load order.
    for timing in timings:
        group = f"Module: {timing.module}"
        total_identifier = f"module.{timing.module}.total"
        recorder.add_sample(
            total_identifier,
            timing.ended - timing.started,
            label=f"{timing.module}",
            unit="ms",
            better="lower",
            group="Module loads",
            description="From the module's build step to the next module's (or the project loop).",
        )
        totals.append(total_identifier)
        parts: List[str] = []
        if timing.dll_loaded is not None:
            recorder.add_sample(
                f"module.{timing.module}.prepare",
                timing.dll_loaded - timing.started,
                label=f"{timing.module}: build step, staging and DLL load",
                unit="ms",
                better="lower",
                group=group,
                description=(
                    "From the module's build step to its DLL being mapped: the batch validation (or a cargo "
                    "build when it fails), staging the hot copy, and loading the DLL with its imports. The "
                    "host's own `stage` and `load` figures cover only part of this window."
                ),
            )
            parts.append(f"module.{timing.module}.prepare")
            if timing.registered is not None:
                recorder.add_sample(
                    f"module.{timing.module}.register",
                    timing.registered - timing.dll_loaded,
                    label=f"{timing.module}: registration",
                    unit="ms",
                    better="lower",
                    group=group,
                    description="The module's components, systems, resources and register/init.",
                )
                recorder.add_sample(
                    f"module.{timing.module}.settle",
                    timing.ended - timing.registered,
                    label=f"{timing.module}: watchers and patch arming",
                    unit="ms",
                    better="lower",
                    group=group,
                    description="What follows registration: the source watcher and the hot patch session.",
                )
                parts.extend((f"module.{timing.module}.register", f"module.{timing.module}.settle"))
        if parts:
            # The module's timing split into its own parts, for a report's tree.
            recorder.breakdown(
                f"module.{timing.module}.parts",
                f"{timing.module}'s parts",
                parts,
                total_metric_identifier=total_identifier,
                description="One module's timing split into what it prepared, registered and settled.",
            )
    if totals:
        recorder.breakdown(
            "module_loads",
            "Modules in load order",
            totals,
            parent_metric_identifier=parent_metric_identifier,
            description="Each module's timing, in the order the host loaded them.",
        )


def record_startup_analytics(recorder: MeasurementRecorder, lines: Sequence[TimedLine]) -> None:
    """Records the host's own analytics table when the launch printed it."""
    heading_indices = [position for position, line in enumerate(lines) if ANALYTICS_HEADING_TOKEN in line.text]
    if not heading_indices:
        return
    following = [line.text for line in lines[heading_indices[0] + 1:]]
    record_host_analytics(recorder, parse_startup_analytics(following))


def capture_startup_metrics(export_path: Path) -> Optional[Dict[str, Any]]:
    """The host's startup timing from one launch's capture export, if it holds any.

    Reads `host.startup.phase_ms{phase}`, `host.module.*_ms{module}` and
    `host.memory.rss_mb` from the capture the launch wrote.
    """
    window = read_whole_capture(export_path)
    if window is None:
        return None
    phase_samples: Dict[str, List[float]] = {}
    modules: Dict[str, Dict[str, float]] = {}
    rss_mb: Optional[float] = None
    for name, label, value in window.named_values():
        if name == "host.startup.phase_ms" and label:
            phase_samples.setdefault(str(label), []).append(value)
        elif name == "host.memory.rss_mb":
            rss_mb = value
        elif name.startswith("host.module.") and name.endswith("_ms") and label:
            step = name[len("host.module.") : -len("_ms")]
            if step in ("build", "stage", "load", "prepare", "register", "settle"):
                modules.setdefault(str(label), {})[step] = value
    if not phase_samples and not modules:
        return None
    return {
        "phases": {phase: sum(values) / len(values) for phase, values in phase_samples.items()},
        "modules": modules,
        "rss_mb": rss_mb,
    }


def record_capture_module_timings(
    recorder: MeasurementRecorder,
    modules: Dict[str, Dict[str, float]],
    parent_metric_identifier: Optional[str] = MODULE_LOADS_PHASE_IDENTIFIER,
) -> None:
    """Records the module timings the host measured, under the log-timeline ids."""
    totals: List[str] = []
    for module, steps in modules.items():
        parts: List[str] = []
        total_identifier = f"module.{module}.total"
        total = sum(steps.get(step, 0.0) for step in ("prepare", "register", "settle"))
        if total <= 0.0:
            continue
        recorder.add_sample(
            total_identifier,
            total,
            label=f"{module}",
            unit="ms",
            better="lower",
            group="Module loads",
            description="From the module's build step to the next module's (or the project loop).",
        )
        totals.append(total_identifier)
        group = f"Module: {module}"
        if "prepare" in steps:
            recorder.add_sample(
                f"module.{module}.prepare",
                steps["prepare"],
                label=f"{module}: build step, staging and DLL load",
                unit="ms",
                better="lower",
                group=group,
                description="The host-measured window from the module's build step to its DLL being mapped.",
            )
            parts.append(f"module.{module}.prepare")
        if "register" in steps:
            recorder.add_sample(
                f"module.{module}.register",
                steps["register"],
                label=f"{module}: registration",
                unit="ms",
                better="lower",
                group=group,
                description="The module's components, systems, resources and register/init, as the host measured it.",
            )
            parts.append(f"module.{module}.register")
        if "settle" in steps:
            recorder.add_sample(
                f"module.{module}.settle",
                steps["settle"],
                label=f"{module}: watchers and patch arming",
                unit="ms",
                better="lower",
                group=group,
                description="What follows registration: the source watcher and the hot patch session.",
            )
            parts.append(f"module.{module}.settle")
        if parts:
            recorder.breakdown(
                f"module.{module}.parts",
                f"{module}'s parts",
                parts,
                total_metric_identifier=total_identifier,
                description="One module's timing split into what it prepared, registered and settled.",
            )
    if totals:
        recorder.breakdown(
            "module_loads",
            "Modules in load order",
            totals,
            parent_metric_identifier=parent_metric_identifier,
            description="Each module's timing, in the order the host loaded them.",
        )


def record_capture_module_phase_totals(
    recorder: MeasurementRecorder,
    modules: Dict[str, Dict[str, float]],
    parent_metric_identifier: Optional[str] = MODULE_LOADS_PHASE_IDENTIFIER,
) -> None:
    """Records the summed module phases the host measured, under the log ids."""
    phases = [
        ("module_phase.prepare", "build step, staging and DLL load", "prepare"),
        ("module_phase.register", "registration", "register"),
        ("module_phase.settle", "watchers and patch arming", "settle"),
    ]
    identifiers: List[str] = []
    for identifier, label, step in phases:
        values = [steps[step] for steps in modules.values() if step in steps]
        if not values:
            continue
        recorder.add_sample(
            identifier,
            sum(values),
            label=label,
            unit="ms",
            better="lower",
            group="Module phases",
            description=f"The {label} time, summed across the modules.",
        )
        identifiers.append(identifier)
    if identifiers:
        recorder.breakdown(
            "module_phases",
            "Module phases (summed)",
            identifiers,
            parent_metric_identifier=parent_metric_identifier,
            description="Each phase summed across the startup's modules, which load one at a time.",
        )


def record_capture_startup_analytics(
    recorder: MeasurementRecorder,
    capture: Dict[str, Any],
    lines: Sequence[TimedLine],
) -> None:
    """Records the host's analytics metrics from the capture, and elapsed from the log.

    The per-module build, stage, load and init times and the RSS gauge come
    from the host's capture metrics, under the ids the analytics table's parse
    used.
    """
    heading_indices = [position for position, line in enumerate(lines) if ANALYTICS_HEADING_TOKEN in line.text]
    log_analytics = None
    if heading_indices:
        following = [line.text for line in lines[heading_indices[0] + 1:]]
        log_analytics = parse_startup_analytics(following)
    if log_analytics and "elapsed_ms" in log_analytics:
        recorder.add_sample(
            "analytics.elapsed",
            log_analytics["elapsed_ms"],
            label="host-measured startup",
            unit="ms",
            better="lower",
            group="Host analytics",
            description="The analytics block's own `elapsed`: what the host counts as its startup.",
        )
    if capture.get("rss_mb") is not None:
        recorder.add_sample(
            "analytics.host_rss",
            capture["rss_mb"] * 1024.0 * 1024.0,
            label="host resident memory",
            unit="bytes",
            better="lower",
            group="Host analytics",
            description="The host's resident set size when the analytics block printed.",
        )
    step_to_phase = (
        ("build", "build"),
        ("stage", "stage"),
        ("load", "load"),
        ("register", "init"),
    )
    for module, steps in capture.get("modules", {}).items():
        for step, phase in step_to_phase:
            if step not in steps:
                continue
            recorder.add_sample(
                f"analytics.{module.replace(' ', '_')}.{phase}",
                steps[step],
                label=f"{module}: {phase}",
                unit="ms",
                better="lower",
                group="Host analytics",
                description=f"The {phase} time the host measured for {module}.",
            )


def record_host_analytics(recorder: MeasurementRecorder, analytics: Optional[Dict]) -> None:
    """Records the host's own startup analytics: per-module load and init, and the totals."""
    if not analytics:
        return
    if "elapsed_ms" in analytics:
        recorder.add_sample(
            "analytics.elapsed",
            analytics["elapsed_ms"],
            label="host-measured startup",
            unit="ms",
            better="lower",
            group="Host analytics",
            description="The analytics block's own `elapsed`: what the host counts as its startup.",
        )
    if "host_rss_megabytes" in analytics:
        recorder.add_sample(
            "analytics.host_rss",
            analytics["host_rss_megabytes"] * 1024 * 1024,
            label="host resident memory",
            unit="bytes",
            better="lower",
            group="Host analytics",
            description="The host's resident set size when the analytics block printed.",
        )
    # One metric per module and phase the table reports.
    for row in analytics.get("modules", []):
        for phase in ("build", "stage", "load", "init"):
            value = row.get(f"{phase}_ms")
            if value is None:
                continue
            recorder.add_sample(
                f"analytics.{row['name'].replace(' ', '_')}.{phase}",
                value,
                label=f"{row['name']}: {phase}",
                unit="ms",
                better="lower",
                group="Host analytics",
                description=f"The {phase} time the host measured for {row['name']} ({row['kind']}).",
            )
