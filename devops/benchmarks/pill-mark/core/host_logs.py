"""
Parsers for the host and editor log lines the benchmarks read.

REQUIREMENTS: Python 3.11+ (standard library only).

DESCRIPTION
    The development host already measures most of what a benchmark wants and
    prints it; these parsers turn those lines into numbers. They match the
    rendered layout `core/log_layout.py` describes (`[time] LEVEL target
    message | field=value ...`), on lines already stripped of colour:

      Heartbeat | fps=18.6 entity_count=200001
      module build started | step=1 steps=2 module="pill_rendering"
      module DLL loaded successfully | module="ecs_performance_rust" abi_version=1
      watching for source changes | module="ecs_performance_rust" ...
      Hot reload finished | duration=(build=1040ms, stage=1.0ms, load=1.3ms,
          init=0.2ms, migrate=0.1ms) | size=... | module=pill_spline | ...
      crates rebuilt by cargo: pill_spline 370ms | host_module_pill_spline 340ms
      Total cascaded reload duration: 3.52s (3516ms)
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
HOT_RELOAD_FINISHED_PATTERN = re.compile(
    r"Hot reload finished\s*\|\s*duration=\(build=([0-9.]+)ms,\s*stage=([0-9.]+)ms,\s*"
    r"load=([0-9.]+)ms,\s*init=([0-9.]+)ms,\s*migrate=([0-9.]+)ms\).*?\|\s*module=(\S+)"
)
CRATES_REBUILT_PATTERN = re.compile(r"crates rebuilt by cargo:\s*(.*)$")
TOTAL_RELOAD_PATTERN = re.compile(r"Total (cascaded )?reload duration:.*?\((\d+)ms\)")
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


def parse_hot_reload_finished(text: str) -> Optional[Dict[str, Any]]:
    """The phases of one `Hot reload finished` line, in milliseconds, plus the module."""
    match = HOT_RELOAD_FINISHED_PATTERN.search(text)
    if not match:
        return None
    build, stage, load, init, migrate, module = match.groups()
    return {
        "module": module,
        "build_ms": float(build),
        "stage_ms": float(stage),
        "load_ms": float(load),
        "init_ms": float(init),
        "migrate_ms": float(migrate),
    }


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


def parse_total_reload_milliseconds(text: str) -> Optional[float]:
    """The whole transaction's duration from a `Total ... reload duration` line."""
    match = TOTAL_RELOAD_PATTERN.search(text)
    return float(match.group(2)) if match else None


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
