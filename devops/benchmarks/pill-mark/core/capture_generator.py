"""Generate synthetic pill-capture version 3 captures at a measured volume.

REQUIREMENTS: Python 3.11+ (standard library only).

DESCRIPTION
    The live timeline performance check needs a capture at the measured
    standard volume without a committed large file. The generator writes a
    version 3 capture with 418 scopes per frame: a 258-scope main thread and
    20 named workers with 8 scopes each, at 55.6 frames a second, with depth,
    scope text and metric series.

    Presets:
      - `standard`: 60 seconds at 55.6 fps.
      - `whole-file`: frames until the file nearly fills the 64 MiB whole-file
        budget.
"""

# Standard library
import json
import math
import time
from pathlib import Path
from typing import Callable, Dict, Optional

FPS = 55.6
FRAME_PERIOD_NS = int(round(1_000_000_000 / FPS))
STANDARD_FRAMES = int(round(60 * FPS))
WORKER_COUNT = 20
WORKER_SCOPES_PER_FRAME = 8
MAIN_SCOPES_PER_FRAME = 258
TOTAL_SCOPES_PER_FRAME = MAIN_SCOPES_PER_FRAME + WORKER_COUNT * WORKER_SCOPES_PER_FRAME
WHOLE_FILE_BYTES = 64 * 1024 * 1024
WHOLE_FILE_END_MARGIN_BYTES = 256
PROJECT_SYSTEM_COLOR = 0x2F6FDF
SYSTEMS = ("curl_noise", "tuning_overlay", "camera", "demo_control", "ui_theme")
MAIN_QUERY_COUNTS = (50, 49, 49, 49, 49)
SYSTEM_DURATIONS_MS = (6.5, 0.12, 0.02, 0.01, 0.005)
PRESETS = ("standard", "whole-file")


def _json(record: Dict) -> bytes:
    return (json.dumps(record, separators=(",", ":")) + "\n").encode("utf-8")


def _table_lines() -> list[bytes]:
    lines: list[bytes] = [
        _json(
            {
                "kind": "header",
                "format": "pill-capture",
                "version": 3,
                "pid": 4242,
                "source": "export",
            }
        )
    ]
    for channel in (
        "fps",
        "frame_time",
        "entity_count",
        "archetype_count",
        "component_count",
        "memory",
        "system_count",
        "system_durations",
        "gpu_pass_times",
        "gpu_draw_calls",
        "gpu_render_graph",
        "scopes",
    ):
        lines.append(_json({"kind": "channel", "name": channel, "state": "gathered"}))

    metrics = (
        (1, "engine.frame_time_ms", "histogram", "ms", "frame_time", "Frontend frame time", None),
        (2, "engine.loop_period_ms", "histogram", "ms", "frame_time", "Frame period", None),
        (3, "ecs.frame_time_ms", "histogram", "ms", "frame_time", "Engine pass time", None),
        (4, "ecs.entities", "gauge", "count", "entity_count", "Entities in the world", None),
        (5, "ecs.memory_estimate_kb", "gauge", "count", "memory", "Estimated world memory in kilobytes", None),
        (6, "ecs.storage.archetypes", "gauge", "count", "archetype_count", "Archetypes", None),
        (7, "ecs.systems", "gauge", "count", "system_count", "Registered systems", None),
        (8, "ecs.system_time_ms", "histogram", "ms", "system_durations", "Time one system took", "system"),
        (9, "renderer.gpu_ms", "histogram", "ms", "gpu_pass_times", "GPU frame time", None),
        (10, "renderer.gpu_pass_ms", "histogram", "ms", "gpu_pass_times", "GPU time per pass", "pass"),
    )
    for identifier, name, metric_type, unit, channel, description, label in metrics:
        record = {
            "kind": "metric",
            "id": identifier,
            "name": name,
            "type": metric_type,
            "unit": unit,
            "description": description,
            "channel": channel,
        }
        if label:
            record["label"] = label
        lines.append(_json(record))

    call_sites = (
        (1, "frame", "run", "src/main.rs", 10, "coarse"),
        (2, "run systems parallel", "run_systems", "src/scheduler.rs", 40, "coarse"),
        (3, "system", "run", "src/scheduler.rs", 80, "coarse"),
        (4, "parallel scope", "for_each_parallel", "src/query/iter.rs", 520, "coarse"),
        (5, "worker group", "run_group", "src/query/iter.rs", 680, "coarse"),
        (6, "work group inner", "run_group_inner", "src/query/iter.rs", 720, "fine"),
        (7, "query setup", "create_query", "src/query/iter.rs", 300, "coarse"),
    )
    for identifier, name, function, file_name, line, lane in call_sites:
        lines.append(
            _json(
                {
                    "kind": "call_site",
                    "id": identifier,
                    "name": name,
                    "function": function,
                    "file": file_name,
                    "line": line,
                    "lane": lane,
                }
            )
        )

    lines.append(_json({"kind": "thread", "id": 0, "name": "main", "root": "frame"}))
    for worker in range(WORKER_COUNT):
        lines.append(
            _json(
                {
                    "kind": "thread",
                    "id": worker + 1,
                    "name": f"pill worker {worker}",
                    "root": "other",
                }
            )
        )

    def node(identifier: int, parent: int, call_site: int, name: Optional[str] = None, color: Optional[int] = None) -> None:
        record = {
            "kind": "scope_node",
            "node": identifier,
            "parent": parent,
            "call_site": call_site,
        }
        if name is not None:
            record["name"] = name
        if color is not None:
            record["color"] = color
        lines.append(_json(record))

    node(1, 0, 1)
    node(2, 1, 2)
    for index, system_name in enumerate(SYSTEMS):
        system_node = 10 + index
        node(system_node, 2, 3, f"system: {system_name}", PROJECT_SYSTEM_COLOR)
        node(20 + index, system_node, 4, f"generated::{system_name} parallel scope")
        node(40 + index, 20 + index, 7)
    node(30, 0, 5, "generated::curl_noise", PROJECT_SYSTEM_COLOR)
    node(31, 30, 6)
    node(32, 30, 7)
    node(33, 32, 7)
    return lines


def _main_scope_batch(frame: int) -> Dict:
    period = FRAME_PERIOD_NS
    nodes: list[int] = []
    parents: list[int] = []
    begins: list[int] = []
    ends: list[int] = []
    texts: list[list] = []

    def add_scope(node_id: int, parent_id: int, begin: int, end: int) -> int:
        identifier = len(nodes) + 1
        nodes.append(node_id)
        parents.append(parent_id)
        begins.append(begin)
        ends.append(max(begin + 1, end))
        return identifier

    add_scope(1, 0, 0, period)
    run_begin = 800
    run_end = period - 800
    run_id = add_scope(2, 1, run_begin, run_end)
    run_duration = run_end - run_begin
    slot = run_duration // len(SYSTEMS)
    for index, system_name in enumerate(SYSTEMS):
        system_begin = run_begin + index * slot + 100
        system_end = run_begin + (index + 1) * slot - 100
        system_id = add_scope(10 + index, run_id, system_begin, system_end)
        parallel_begin = system_begin + 200
        parallel_end = max(parallel_begin + 1, system_end - 200)
        parallel_id = add_scope(20 + index, system_id, parallel_begin, parallel_end)
        texts.append([parallel_id - 1, f"Total entities to process: 100000"])
        query_count = MAIN_QUERY_COUNTS[index]
        parallel_duration = parallel_end - parallel_begin
        query_slot = max(1, parallel_duration // query_count)
        for query_index in range(query_count):
            query_begin = parallel_begin + query_index * query_slot
            query_end = min(parallel_end, query_begin + query_slot - 1)
            add_scope(40 + index, parallel_id, query_begin, max(query_begin + 1, query_end))
        if index == 0:
            first_text = next((entry for entry in texts if "Total entities" in entry[1]), None)
            if first_text:
                first_text[1] = f"Total entities to process: 100000\nRayon thread pool size: {WORKER_COUNT}"
    return {
        "kind": "scope_batch",
        "n": frame,
        "th": 0,
        "t0": frame * period,
        "s": list(range(1, len(nodes) + 1)),
        "node": nodes,
        "p": parents,
        "b": begins,
        "e": ends,
        "text": texts,
    }


def _worker_scope_batch(frame: int, worker: int) -> Dict:
    period = FRAME_PERIOD_NS
    t0 = frame * period + period * 3 // 10
    root_begin = 0
    root_end = period // 2
    inner_begin = period // 20
    inner_end = root_end - period // 20
    children = 7
    step = max(1, (inner_end - inner_begin) // children)
    nodes = [30]
    parents = [0]
    begins = [root_begin]
    ends = [root_end]
    for child in range(children):
        nodes.append(31 if child < 4 else 32)
        parents.append(1)
        begin = inner_begin + child * step
        ends_value = min(inner_end, begin + step - 1)
        begins.append(begin)
        ends.append(max(begin + 1, ends_value))
    return {
        "kind": "scope_batch",
        "n": frame,
        "th": worker + 1,
        "t0": t0,
        "s": list(range(1, len(nodes) + 1)),
        "node": nodes,
        "p": parents,
        "b": begins,
        "e": ends,
        "text": [[0, f"Group: {worker + 1}/{WORKER_COUNT}\n4914 entities in this group"]],
    }


def _frame_values(frame: int) -> list[list]:
    frame_time_ms = 17.9 + 0.6 * math.sin(frame / 25.0)
    values: list[list] = [
        [1, round(frame_time_ms, 3)],
        [2, round(FRAME_PERIOD_NS / 1_000_000.0, 3)],
        [3, round(frame_time_ms - 1.2, 3)],
    ]
    for index, system_name in enumerate(SYSTEMS):
        duration = SYSTEM_DURATIONS_MS[index] + 0.05 * math.sin(frame / 17.0 + index)
        values.append([8, system_name, round(max(0.001, duration), 3)])
    values.append([9, round(2.0 + 0.15 * math.sin(frame / 40.0), 3)])
    values.append([10, "opaque", round(1.4 + 0.1 * math.sin(frame / 31.0), 3)])
    values.append([10, "shadow", round(0.3 + 0.03 * math.sin(frame / 23.0), 3)])
    if frame == 0 or frame % 1500 == 0:
        values.append([4, 100000 + (frame // 1500) * 3])
    if frame == 0 or frame % 600 == 0:
        values.append([5, round(26611.0 + (frame // 600) * 12.0, 1)])
    if frame == 0:
        values.append([6, 42])
        values.append([7, 12])
    return values


def _render_graph_record(frame: int) -> Optional[Dict]:
    if frame % 600 != 0:
        return None
    document = {
        "schema_version": 1,
        "timings": {"frame_sequence": frame},
        "surfaces": [
            {
                "surface_id": 0,
                "budget_bytes_per_pixel": 4,
                "bytes_per_pixel": 1.5,
                "within_budget": True,
                "captured": False,
                "frame_context": None,
                "nodes": [
                    {"name": "opaque", "state": "ran", "execution_order": 0, "reason": None},
                    {"name": "overlay", "state": "ran", "execution_order": 1, "reason": None},
                ],
                "resources": [],
                "edges": [],
                "once_per_frame": [],
                "passes": [],
            }
        ],
    }
    return {"kind": "render_graph", "n": frame, "surface": 0, "graph": document}


def _frame_records(frame: int) -> list[bytes]:
    records: list[Dict] = [_main_scope_batch(frame)]
    for worker in range(WORKER_COUNT):
        records.append(_worker_scope_batch(frame, worker))
    scope_totals = [
        [1, 17.9, 0.5, 1],
        [2, 17.4, 0.2, 1],
        [10, 6.5, 1.2, 1],
        [11, 0.12, 0.08, 1],
        [30, 5.5, 5.5, WORKER_COUNT],
    ]
    records.append(
        {
            "kind": "frame",
            "n": frame,
            "t_ns": (frame + 1) * FRAME_PERIOD_NS,
            "values": _frame_values(frame),
            "scope_totals": scope_totals,
        }
    )
    graph = _render_graph_record(frame)
    if graph is not None:
        records.append(graph)
    return [_json(record) for record in records]


def write_capture(
    path: Path | str,
    preset: str = "standard",
    pace_seconds: float = 0.0,
    on_frame: Optional[Callable[[int, int], None]] = None,
) -> Dict[str, float]:
    """Writes one generated capture; returns its frame, scope and byte counts."""
    if preset not in PRESETS:
        raise ValueError(f"unknown generator preset: {preset}")
    destination = Path(path)
    destination.parent.mkdir(parents=True, exist_ok=True)
    written = 0
    frame = 0
    scopes = 0
    with destination.open("wb") as handle:
        for line in _table_lines():
            handle.write(line)
            written += len(line)
        while True:
            if preset == "standard" and frame >= STANDARD_FRAMES:
                break
            frame_lines = _frame_records(frame)
            chunk_size = sum(len(line) for line in frame_lines)
            if (
                preset == "whole-file"
                and written + chunk_size + WHOLE_FILE_END_MARGIN_BYTES > WHOLE_FILE_BYTES
            ):
                break
            for line in frame_lines:
                handle.write(line)
            written += chunk_size
            frame += 1
            scopes += TOTAL_SCOPES_PER_FRAME
            if on_frame:
                on_frame(frame, scopes)
            if pace_seconds > 0:
                handle.flush()
                time.sleep(pace_seconds)
        end_line = _json(
            {
                "kind": "end",
                "frames": frame,
                "duration_ms": round(frame * 1000.0 / FPS, 1),
            }
        )
        handle.write(end_line)
        written += len(end_line)
        handle.flush()
    return {
        "frames": frame,
        "scopes": scopes,
        "bytes": written,
        "seconds": round(frame / FPS, 2),
    }


def preset_frame_count(preset: str = "standard") -> int:
    """The standard preset frame count; whole-file is decided while writing."""
    if preset == "standard":
        return STANDARD_FRAMES
    raise ValueError(f"{preset} has no fixed frame count; it fills the whole-file budget")
