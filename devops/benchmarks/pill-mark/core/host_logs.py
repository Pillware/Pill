"""
Parsers for the host and editor log lines the benchmarks read.

REQUIREMENTS: Python 3.11+ (standard library only).

DESCRIPTION
    The development host already measures most of what a benchmark wants and
    prints it; these parsers turn those lines into numbers. They match the
    rendered layout the host's formatter produces (`[time] LEVEL target
    message | field=value ...`, with a `│ ` gutter on a block's later lines),
    on lines already stripped of colour:

      Heartbeat | fps=18.6 entity_count=200001
      module build started | step=1 steps=2 module="pill_rendering"
      module DLL loaded successfully | module="ecs_performance_rust" abi_version=1
      watching for source changes | module="ecs_performance_rust" ...
      Hot reload finished - Success
      │ duration=4.63s (build=4502ms, stage=20.6ms, load=6.3ms, init=0.5ms,
      │     migrate=0.2ms)
      │ size=2.4MB
      │ module=pill_spline
      │ kind=module hot reload
      │ number=2
      │     crates rebuilt by cargo: pill_spline 370ms | host_module_pill_spline 340ms
      │ total duration=6.10s          (a cascade, one group per reloaded artifact)
      attaching the engine renderer to the window surface | width=1280 height=720
      GPU timestamps                (engine.gpu_profiling, every 120 frames)
      │ shadow                  :  0.412 ms

    plus the startup analytics table under
    `BUILD / LINK / HOT-RELOAD ANALYTICS`, whose rows give every module's
    stage, load and init time as the host itself measured them.

    A parser that finds nothing returns None or an empty list; the benchmark
    decides whether that is a failure.

--- SCRIPT ---
"""

# Standard library
import re
from typing import Any, Dict, Iterable, List, Optional, Tuple

STARTUP_TOKEN = "Entering project loop"
ANALYTICS_HEADING_TOKEN = "BUILD / LINK / HOT-RELOAD ANALYTICS"
MODULE_DLL_LOADED_TOKEN = "module DLL loaded successfully"
FIRST_FRAME_TOKEN = "First frame presented"
UPLOADS_DRAINED_TOKEN = "Uploads drained"
RENDERER_READY_TOKEN = "renderer ready"
LOAD_READY_PATTERN = re.compile(r"Load `([^`]+)` ready")

HEARTBEAT_PATTERN = re.compile(r"Heartbeat\s*\|\s*fps=([0-9.]+)\s+entity_count=(\d+)")
MODULE_BUILD_STARTED_PATTERN = re.compile(r'module build started\s*\|\s*step=(\d+)\s+steps=(\d+)\s+module="([^"]+)"')
MODULE_DLL_LOADED_PATTERN = re.compile(r'module DLL loaded successfully\s*\|\s*module="([^"]+)"')
# The heading that opens a reload report: the transaction is over when it
# prints, and its outcome is the word after the dash.
HOT_RELOAD_FINISHED_PATTERN = re.compile(r"Hot reload finished - (Success|Failure)")
# The first detail line of one event: the transaction's seconds, then the
# phases inside the parentheses.
RELOAD_DURATION_PATTERN = re.compile(
    r"duration=([0-9.]+)s\s*\(build=([0-9.]+)ms,\s*stage=([0-9.]+)ms,\s*"
    r"load=([0-9.]+)ms,\s*init=([0-9.]+)ms,\s*migrate=([0-9.]+)ms\)"
)
# One `key=value` detail line of an event, behind the block's gutter.
RELOAD_FIELD_PATTERN = re.compile(r"^[│|]\s*(size|module|kind|number|route|copies)=(.+?)\s*$")
# A cascade's closing line, which gives the whole transaction's seconds.
RELOAD_TOTAL_PATTERN = re.compile(r"^[│|]\s*total duration=([0-9.]+)s\s*$")
CRATES_REBUILT_PATTERN = re.compile(r"crates rebuilt by cargo:\s*(.*)$")
ANALYTICS_SUMMARY_PATTERN = re.compile(r"elapsed:\s*([0-9.]+)s\s+builds:\s*(\d+)\s+reloads:\s*(\d+)")
HOST_MEMORY_PATTERN = re.compile(r"host RSS\s*([0-9.]+)MB")
# The renderer's GPU profile block (`engine.gpu_profiling`): a heading, then one
# `label : 1.234 ms` line per timed pass, each line led by the block's bar.
GPU_TIMESTAMPS_HEADING_TOKEN = "GPU timestamps"
GPU_PASS_LINE_PATTERN = re.compile(r"^[│|]\s*(.+?)\s*:\s*([0-9.]+)\s*ms$")
# The renderer attaching to a window: the surface size frames are drawn at.
SURFACE_ATTACHED_PATTERN = re.compile(r"attaching the engine renderer to the window surface\s*\|\s*width=(\d+)\s+height=(\d+)")
# A duration as the analytics print it: `1.88s`, `2.4ms`, `370ms`, `1m 12s`.
DURATION_PATTERN = re.compile(r"^(?:(\d+)m\s*)?([0-9.]+)(ms|s)$")
# The box-drawing rule the analytics table prints between its sections.
TABLE_RULE_CHARACTERS = set("─━-═┄┈ ")


def parse_duration_milliseconds(text: str) -> Optional[float]:
    """`1.88s` -> 1880.0, `2.4ms` -> 2.4, `-` -> None."""
    cleaned = text.strip()
    match = DURATION_PATTERN.match(cleaned)
    if not match:
        return None
    minutes = float(match.group(1) or 0)
    value = float(match.group(2))
    milliseconds = value if match.group(3) == "ms" else value * 1000.0
    return minutes * 60_000.0 + milliseconds


def parse_heartbeat(text: str) -> Optional[Tuple[float, int]]:
    """`(fps, entity_count)` from one Heartbeat line, or None."""
    match = HEARTBEAT_PATTERN.search(text)
    if not match:
        return None
    return float(match.group(1)), int(match.group(2))


def parse_hot_reload_blocks(lines: Iterable[str]) -> List[Dict[str, Any]]:
    """Every event of the hot reload blocks among `lines`, one dict per event.

    A block opens with its heading, which names the outcome for everything in
    it, then carries one detail group per event: the duration line with its
    phases, then `size`, `module`, `kind` and `number`, plus `route` and
    `copies` for a function hot reload. A cascade closes with a `total
    duration` line, which reports the whole transaction's seconds and is read
    into the last event as `transaction_ms`.
    """
    events: List[Dict[str, Any]] = []
    outcome: Optional[str] = None
    current: Optional[Dict[str, Any]] = None
    for raw_line in lines:
        text = raw_line.strip()
        heading = HOT_RELOAD_FINISHED_PATTERN.search(text)
        if heading:
            outcome = heading.group(1).lower()
            current = None
            continue
        if outcome is None:
            continue
        duration = RELOAD_DURATION_PATTERN.search(text)
        if duration:
            current = {"outcome": outcome}
            events.append(current)
            current["duration_ms"] = float(duration.group(1)) * 1000.0
            current["build_ms"] = float(duration.group(2))
            current["stage_ms"] = float(duration.group(3))
            current["load_ms"] = float(duration.group(4))
            current["init_ms"] = float(duration.group(5))
            current["migrate_ms"] = float(duration.group(6))
            continue
        if current is None:
            continue
        total = RELOAD_TOTAL_PATTERN.match(text)
        if total:
            current["transaction_ms"] = float(total.group(1)) * 1000.0
            continue
        field_match = RELOAD_FIELD_PATTERN.match(text)
        if field_match:
            key, field_value = field_match.group(1), field_match.group(2)
            current[key] = int(field_value) if key in ("number", "copies") else field_value
    return events


def parse_crates_rebuilt(text: str) -> List[Tuple[str, float]]:
    """`[(crate, milliseconds), ...]` from a `crates rebuilt by cargo:` line."""
    match = CRATES_REBUILT_PATTERN.search(text)
    if not match:
        return []
    crates = []
    for entry in match.group(1).split("|"):
        parts = entry.strip().rsplit(" ", 1)
        if len(parts) != 2:
            continue
        duration = parse_duration_milliseconds(parts[1])
        if duration is not None:
            crates.append((parts[0].strip(), duration))
    return crates


def parse_gpu_timestamp_blocks(lines: Iterable[str]) -> List[Dict[str, float]]:
    """Every `GPU timestamps` block among `lines`: one `{pass: milliseconds}` per report.

    The renderer prints the block every 120 frames when `engine.gpu_profiling`
    is set, one `label : 1.234 ms` line per timed pass under the heading.
    """
    reports: List[Dict[str, float]] = []
    current: Optional[Dict[str, float]] = None
    for raw_text in lines:
        text = raw_text.strip()
        if GPU_TIMESTAMPS_HEADING_TOKEN in text:
            current = {}
            reports.append(current)
            continue
        if current is None:
            continue
        # The block's lines follow the heading; anything else ends it.
        match = GPU_PASS_LINE_PATTERN.match(text)
        if not match:
            current = None
            continue
        current[match.group(1).strip()] = float(match.group(2))
    return [report for report in reports if report]


def parse_surface_size(text: str) -> Optional[Tuple[int, int]]:
    """`(width, height)` from the line that attaches the renderer to a window surface."""
    match = SURFACE_ATTACHED_PATTERN.search(text)
    return (int(match.group(1)), int(match.group(2))) if match else None


def parse_startup_analytics(lines: Iterable[str]) -> Optional[Dict[str, Any]]:
    """The startup analytics block: totals and one row per module.

    `lines` are the texts that follow the block's heading line. Returns None
    when no table row was found. A row is `module kind build stage load init
    size imports`; `-` marks a phase the module did not run (the batch build
    carries the build time, each module its stage, load and init).
    """
    summary: Dict[str, Any] = {"modules": []}
    # The block's lines are continuations: they start with the tree's bar.
    for raw_text in lines:
        text = raw_text.strip()
        if not text.startswith(("│", "|")):
            if summary["modules"]:
                break
            continue
        body = text.lstrip("│|").strip()
        if not body or set(body) <= TABLE_RULE_CHARACTERS:
            continue
        summary_match = ANALYTICS_SUMMARY_PATTERN.search(body)
        if summary_match:
            summary["elapsed_ms"] = float(summary_match.group(1)) * 1000.0
            summary["builds"] = int(summary_match.group(2))
            summary["reloads"] = int(summary_match.group(3))
            continue
        memory_match = HOST_MEMORY_PATTERN.search(body)
        if memory_match:
            summary["host_rss_megabytes"] = float(memory_match.group(1))
            continue
        columns = body.split()
        # A module row has eight columns, or nine when the name is the
        # two-word `startup batch`.
        if len(columns) >= 9 and columns[0] == "startup" and columns[1] == "batch":
            columns = ["startup batch"] + columns[2:]
        if len(columns) != 8 or columns[0] in ("module", "total"):
            continue
        name, kind, build, stage, load, init, size, _imports = columns
        if kind not in ("extension", "project", "editor", "module"):
            continue
        summary["modules"].append(
            {
                "name": name,
                "kind": kind,
                "build_ms": parse_duration_milliseconds(build),
                "stage_ms": parse_duration_milliseconds(stage),
                "load_ms": parse_duration_milliseconds(load),
                "init_ms": parse_duration_milliseconds(init),
                "size": None if size == "-" else size,
            }
        )
    return summary if summary["modules"] else None
