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
    gets its own span, read from the host's own lines:

        module build started | step=i steps=n module="X"   the span begins
        module DLL loaded successfully | module="X"         prepared and mapped
        loadable artifact loaded | module="X"               registered
          (or `watching for source changes | module="X"` for the project)
        the next module's build start, or the project loop  the span ends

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
from typing import Dict, List, Optional, Sequence, Union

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
# spans hang under it in a report's tree.
MODULE_LOADS_PHASE_IDENTIFIER = "phase.module_loads"

MODULE_REGISTERED_PATTERN = re.compile(r"loadable artifact loaded|watching for source changes")

# The lines the module spans and the host analytics are read from, beside the
# milestones a benchmark waits for. A missing one is drift, not a quiet no-op:
# the next module's build start ends the previous module's span.
STARTUP_LOG_TOKENS = [
    LogToken(
        "module_build_started",
        "a module's build step",
        MODULE_BUILD_STARTED_PATTERN,
        "Each module's span begins and the previous one ends at this line.",
    ),
    LogToken(
        "module_dll_loaded",
        "a module's DLL loaded",
        MODULE_DLL_LOADED_TOKEN,
        "Splits a module's span into what it prepared and what it registered.",
    ),
    LogToken(
        "module_registered",
        "a module's registration",
        MODULE_REGISTERED_PATTERN,
        "The end of a module's registration; the project's own span ends here instead of at its DLL.",
    ),
    LogToken(
        "startup_analytics",
        "the host's analytics table",
        ANALYTICS_HEADING_TOKEN,
        "The per-module build, stage, load and init times the host reports.",
    ),
]


def startup_log_tokens(milestones: Sequence[Milestone]) -> list:
    """The log tokens a startup benchmark reads: its milestones and the module-span lines."""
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
) -> None:
    """Records one launch's phases, their breakdown and the spawn-to-last total.

    Each phase's metric id is `<identifier_prefix>.<milestone>`; a benchmark
    that times two kinds of run in one repetition gives each its own prefix.
    """
    previous_time = 0.0
    phase_identifiers: List[str] = []
    last_found: Optional[float] = None
    # One sample per phase whose end milestone appeared.
    for milestone in milestones:
        if milestone.identifier not in times:
            continue
        end_time = times[milestone.identifier]
        identifier = f"{identifier_prefix}.{milestone.identifier}"
        recorder.add_sample(
            identifier,
            max(0.0, end_time - previous_time),
            label=milestone.phase_label,
            unit="ms",
            better="lower",
            group=group,
            description=milestone.description,
        )
        phase_identifiers.append(identifier)
        previous_time = end_time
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
class ModuleSpan:
    """One module's share of the startup, in milliseconds since the launch."""

    module: str
    started: float
    dll_loaded: Optional[float]
    registered: Optional[float]
    ended: float


def module_spans(lines: Sequence[TimedLine]) -> List[ModuleSpan]:
    """Every module's span, in the order the host built and loaded them."""
    starts = []
    for index, line in enumerate(lines):
        match = MODULE_BUILD_STARTED_PATTERN.search(line.text)
        if match:
            starts.append((index, match.group(3)))
    spans: List[ModuleSpan] = []
    # Each span runs from its build start to the next start or the loop line.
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
        spans.append(ModuleSpan(module, window[0].milliseconds, dll_loaded, registered, ended))
    return spans


def record_module_spans(
    recorder: MeasurementRecorder,
    spans: Sequence[ModuleSpan],
    parent_metric_identifier: Optional[str] = MODULE_LOADS_PHASE_IDENTIFIER,
) -> None:
    """Records each module's total, prepare, register and settle times, plus the breakdown.

    The modules hang under the module-loads phase `record_milestones` recorded,
    so a report's tree shows them inside the phase they are the inside of. A
    benchmark whose milestones use another prefix passes its own identifier.
    """
    totals: List[str] = []
    # Four metrics per module, declared in load order.
    for span in spans:
        group = f"Module: {span.module}"
        total_identifier = f"module.{span.module}.total"
        recorder.add_sample(
            total_identifier,
            span.ended - span.started,
            label=f"{span.module}",
            unit="ms",
            better="lower",
            group="Module loads",
            description="From the module's build step to the next module's (or the project loop).",
        )
        totals.append(total_identifier)
        parts: List[str] = []
        if span.dll_loaded is not None:
            recorder.add_sample(
                f"module.{span.module}.prepare",
                span.dll_loaded - span.started,
                label=f"{span.module}: build step, staging and DLL load",
                unit="ms",
                better="lower",
                group=group,
                description=(
                    "From the module's build step to its DLL being mapped: the batch validation (or a cargo "
                    "build when it fails), staging the hot copy, and loading the DLL with its imports. The "
                    "host's own `stage` and `load` figures cover only part of this span."
                ),
            )
            parts.append(f"module.{span.module}.prepare")
            if span.registered is not None:
                recorder.add_sample(
                    f"module.{span.module}.register",
                    span.registered - span.dll_loaded,
                    label=f"{span.module}: registration",
                    unit="ms",
                    better="lower",
                    group=group,
                    description="The module's components, systems, resources and register/init.",
                )
                recorder.add_sample(
                    f"module.{span.module}.settle",
                    span.ended - span.registered,
                    label=f"{span.module}: watchers and patch arming",
                    unit="ms",
                    better="lower",
                    group=group,
                    description="What follows registration: the source watcher and the hot patch session.",
                )
                parts.extend((f"module.{span.module}.register", f"module.{span.module}.settle"))
        if parts:
            # The module's span split into its own parts, for a report's tree.
            recorder.breakdown(
                f"module.{span.module}.parts",
                f"{span.module}'s parts",
                parts,
                total_metric_identifier=total_identifier,
                description="One module's span split into what it prepared, registered and settled.",
            )
    if totals:
        recorder.breakdown(
            "module_loads",
            "Modules in load order",
            totals,
            parent_metric_identifier=parent_metric_identifier,
            description="Each module's span, in the order the host loaded them.",
        )


def record_startup_analytics(recorder: MeasurementRecorder, lines: Sequence[TimedLine]) -> None:
    """Records the host's own analytics table when the launch printed it."""
    heading_indices = [position for position, line in enumerate(lines) if ANALYTICS_HEADING_TOKEN in line.text]
    if not heading_indices:
        return
    following = [line.text for line in lines[heading_indices[0] + 1:]]
    record_host_analytics(recorder, parse_startup_analytics(following))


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
