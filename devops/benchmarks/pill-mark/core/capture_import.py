"""
Importing a pill-capture version 3 capture or game trace as a PillMark run.

REQUIREMENTS: Python 3.11+ (standard library only).

DESCRIPTION
    `pill-mark.py import <capture.jsonl>` turns one whole capture into a stored
    PillMark measurement so the dashboard, history and `compare` see it:

      * every capture metric (labels resolved as `name{label=value}`) becomes
        one measurement metric with its capture samples and summary;
      * each channel named by the capture becomes one breakdown of its metrics;
      * a capture with a scope node table gains per-scope inclusive, self and
        calls metrics;
      * the capture file is copied into the run's attachment folder and named
        in `attachments.capture.files`, where the viewer lists it.

    The document follows the same `pill-mark-measurement` schema version 1 and
    field layout the benchmark runner writes.

--- SCRIPT ---
"""

# Standard library
import re
import shutil
from datetime import datetime
from pathlib import Path
from typing import Any, Dict, List, Optional, Sequence, Tuple

# Current package
from . import measurement, storage
from .environment import environment_snapshot, git_snapshot
from .locations import REPOSITORY_ROOT, measurements_root, repository_relative
from .measurement import FORMAT_NAME, MeasurementError, MeasurementRecorder, SCHEMA_VERSION, UNITS
from .metrics_export import (
    EXPORT_FORMAT_NAME,
    SUPPORTED_EXPORT_VERSION,
    MetricsExportReader,
    MetricsWindow,
)
from .processes import BenchmarkFailure


class CaptureImportError(RuntimeError):
    """A capture could not be imported as a PillMark measurement."""


_CAPTURE_UNITS = {
    "": "ratio",
    "none": "ratio",
    "ratio": "ratio",
    "percent": "percent",
    "%": "percent",
    "count": "count",
    "bytes": "bytes",
    "ns": "ns",
    "us": "us",
    "ms": "ms",
    "s": "s",
    "seconds": "s",
    "fps": "fps",
}
_LOWER_UNITS = {"ns", "us", "ms", "s", "bytes"}


def sanitize_benchmark_name(raw: Any, fallback: str = "capture") -> str:
    """A stored benchmark name from a trace name or file stem."""
    text = re.sub(r"[^a-z0-9]+", "_", str(raw or "").lower()).strip("_")
    if not text:
        text = fallback
    if not text[0].isalpha():
        text = f"capture_{text}"
    return text[:60].rstrip("_") or fallback


def capture_benchmark_name(path: Path, header: Dict[str, Any]) -> str:
    """The benchmark name: the trace name when the header carries one, else the file stem."""
    trace_name = header.get("trace") if isinstance(header, dict) else None
    return sanitize_benchmark_name(trace_name or path.stem)


def _capture_unit(definition: Dict[str, Any], metric_name: str) -> str:
    """PillMark's unit vocabulary for a capture metric."""
    raw_unit = str(definition.get("unit", "")).strip().lower()
    unit = _CAPTURE_UNITS.get(raw_unit)
    if unit in UNITS:
        return unit
    if metric_name.endswith("_ms"):
        return "ms"
    if metric_name.endswith("_ns"):
        return "ns"
    if metric_name.endswith("_us"):
        return "us"
    if metric_name.endswith("_seconds"):
        return "s"
    if metric_name.endswith("_fps"):
        return "fps"
    return "ratio"


def _capture_direction(unit: str) -> Optional[str]:
    """Lower is better for timing and bytes, higher for fps, none otherwise."""
    if unit in _LOWER_UNITS:
        return "lower"
    if unit == "fps":
        return "higher"
    return None


def _metric_names_in_order(window: MetricsWindow) -> List[str]:
    """Resolved metric names in metric-table order, with labelled names together."""
    observed = window.metric_names()
    ordered: List[str] = []
    for definition in window.metric_definitions().values():
        base = str(definition.get("name", ""))
        for name in observed:
            if name == base or name.startswith(f"{base}{{"):
                if name not in ordered:
                    ordered.append(name)
    for name in observed:
        if name not in ordered:
            ordered.append(name)
    return sorted(ordered, key=lambda name: ordered.index(name))


def _scope_paths(window: MetricsWindow) -> Dict[int, str]:
    """Each scope node's path through the node table, e.g. `frame.physics`."""
    nodes: Dict[int, Dict[str, Any]] = {}
    for node in window.scope_nodes():
        node_id = node.get("node")
        if isinstance(node_id, int):
            nodes[node_id] = node
    paths: Dict[int, str] = {}

    def path_for(node_id: int, visiting: set) -> str:
        if node_id in paths:
            return paths[node_id]
        node = nodes.get(node_id, {})
        name = sanitize_benchmark_name(node.get("name") or f"node_{node_id}", f"node_{node_id}")
        parent = node.get("parent")
        if isinstance(parent, int) and parent != node_id and parent in nodes and parent not in visiting:
            visiting.add(node_id)
            parent_path = path_for(parent, visiting)
            visiting.discard(node_id)
            if parent_path:
                paths[node_id] = f"{parent_path}.{name}"
                return paths[node_id]
        paths[node_id] = name
        return paths[node_id]

    for node_id in nodes:
        path_for(node_id, set())
    return paths


def _unique_metric_base(path: str, used: Dict[str, int], node_id: int) -> str:
    """A stable scope metric id piece, disambiguating two nodes with one path."""
    if path in used:
        used[path] += 1
        return f"scope.{path}.{used[path]}"
    used[path] = 1
    return f"scope.{path}"


def _add_capture_metrics(
    recorder: MeasurementRecorder, window: MetricsWindow
) -> Tuple[Dict[str, Dict[str, Any]], List[str]]:
    """Declares every capture metric and returns metadata plus declaration order."""
    metadata: Dict[str, Dict[str, Any]] = {}
    order: List[str] = []
    for name in _metric_names_in_order(window):
        samples = window.metric_samples(name)
        if not samples:
            continue
        definition = window.metric_definition(name) or {}
        unit = _capture_unit(definition, name)
        channel = str(definition.get("channel") or "")
        recorder.metric(
            identifier=name,
            label=name,
            unit=unit,
            better=_capture_direction(unit),
            group=channel or "Capture",
            description=str(definition.get("description") or ""),
        )
        for sample in samples:
            recorder.add_sample(name, sample)
        metadata[name] = {"unit": unit, "channel": channel or None}
        order.append(name)
    return metadata, order


def _add_channel_breakdowns(
    recorder: MeasurementRecorder, window: MetricsWindow, metadata: Dict[str, Dict[str, Any]]
) -> None:
    """One breakdown per channel that has recorded metrics."""
    channels: List[Tuple[str, str]] = []
    seen = set()
    for record in window.channels():
        name = str(record.get("name") or "")
        if name and name not in seen:
            seen.add(name)
            channels.append((name, str(record.get("state") or "unknown")))
    for meta in metadata.values():
        channel = meta.get("channel")
        if channel and channel not in seen:
            seen.add(channel)
            channels.append((channel, "unknown"))
    for channel, state in channels:
        metric_ids = [name for name in metadata if metadata[name].get("channel") == channel]
        if not metric_ids:
            continue
        first_unit = metadata[metric_ids[0]]["unit"]
        recorder.breakdown(
            identifier=f"channel_{sanitize_benchmark_name(channel, 'channel')}",
            label=f"Channel {channel}",
            metric_identifiers=metric_ids,
            unit=first_unit,
            description=f"Capture metrics on channel {channel} (state: {state})",
        )


def _add_scope_metrics(recorder: MeasurementRecorder, window: MetricsWindow) -> int:
    """Per-scope inclusive, self and calls metrics; returns how many scopes were added."""
    paths = _scope_paths(window)
    used: Dict[str, int] = {}
    added = 0
    for node in window.scope_nodes():
        node_id = node.get("node")
        if not isinstance(node_id, int):
            continue
        samples = window.scope_samples(node_id)
        if not samples:
            continue
        path = paths.get(node_id) or f"node_{node_id}"
        base = _unique_metric_base(path, used, node_id)
        label_path = path.replace(".", " / ")
        recorder.metric(
            identifier=f"{base}.inclusive",
            label=f"Scope {label_path} inclusive",
            unit="ms",
            better="lower",
            group="Scopes",
            description=f"Inclusive time of scope {path}",
        )
        recorder.metric(
            identifier=f"{base}.self",
            label=f"Scope {label_path} self",
            unit="ms",
            better="lower",
            group="Scopes",
            description=f"Self time of scope {path}",
        )
        recorder.metric(
            identifier=f"{base}.calls",
            label=f"Scope {label_path} calls",
            unit="count",
            better=None,
            group="Scopes",
            description=f"Call count of scope {path}",
        )
        for inclusive, self_time, calls in samples:
            recorder.add_sample(f"{base}.inclusive", inclusive)
            recorder.add_sample(f"{base}.self", self_time)
            recorder.add_sample(f"{base}.calls", calls)
        added += 1
    return added


def build_measurement_document(
    capture_path: Path,
    *,
    label: str = "",
    notes: Sequence[str] = (),
    argv: Optional[Sequence[str]] = None,
    benchmark: Optional[str] = None,
    run_id: Optional[str] = None,
    timestamp: Optional[datetime] = None,
) -> Dict[str, Any]:
    """Builds the measurement document for `capture_path`, without storing it."""
    path = Path(capture_path)
    if not path.is_file():
        raise CaptureImportError(f"no capture file at {capture_path}")
    try:
        window = MetricsExportReader(path).read_new()
    except BenchmarkFailure as error:
        raise CaptureImportError(
            f"{capture_path} is not a readable pill-capture v{SUPPORTED_EXPORT_VERSION} file: {error}"
        ) from error
    header = window.header
    if not header:
        raise CaptureImportError(
            f"{capture_path} is not a pill-capture version {SUPPORTED_EXPORT_VERSION} capture: no header record"
        )
    if header.get("format") != EXPORT_FORMAT_NAME or header.get("version") != SUPPORTED_EXPORT_VERSION:
        raise CaptureImportError(
            f"{capture_path} is not a pill-capture version {SUPPORTED_EXPORT_VERSION} capture: "
            f"found {header.get('format', 'no format')} version {header.get('version', 'no version')}: {header}"
        )

    recorder = MeasurementRecorder()
    metadata, _order = _add_capture_metrics(recorder, window)
    if not metadata:
        raise CaptureImportError(f"{capture_path} recorded no metric values to import")
    _add_channel_breakdowns(recorder, window, metadata)
    scope_count = _add_scope_metrics(recorder, window)

    benchmark_name = benchmark or capture_benchmark_name(path, header)
    now = timestamp or datetime.now().astimezone()
    run_identifier = run_id or f"{benchmark_name}_{now.strftime('%Y-%m-%d_%H-%M-%S')}"
    recorder.parameter("capture", repository_relative(path))
    recorder.parameter("capture_frames", len(window.frame_numbers()))
    if scope_count:
        recorder.parameter("capture_scopes", scope_count)
    for note in notes:
        recorder.note(note)
    recorder.note(f"Imported from {repository_relative(path)} (pill-capture version {SUPPORTED_EXPORT_VERSION})")
    recorder.attach(
        "capture",
        {
            "files": [path.name],
            "source": repository_relative(path),
        },
    )
    metrics = recorder.metrics_document()
    document: Dict[str, Any] = {
        "format": FORMAT_NAME,
        "schema_version": SCHEMA_VERSION,
        "benchmark": benchmark_name,
        "title": str(header.get("trace") or benchmark_name),
        "description": f"Imported capture {repository_relative(path)}",
        "run_id": run_identifier,
        "timestamp": now.isoformat(timespec="seconds"),
        "label": label,
        "parameters": recorder.parameters,
        "git": git_snapshot(),
        "environment": environment_snapshot(include_dotnet=False),
        "command": {
            "argv": list(argv) if argv is not None else ["pill-mark.py", "import", str(path)],
            "cwd": repository_relative(REPOSITORY_ROOT),
            "duration_seconds": 0.0,
        },
        "notes": recorder.notes,
        "metrics": metrics,
        "breakdowns": recorder.breakdowns_document([metric["id"] for metric in metrics]),
        "attachments": recorder.attachments,
    }
    problems = measurement.validate_document(document)
    if problems:
        raise CaptureImportError("the imported measurement is invalid: " + "; ".join(problems))
    return document


def _free_run_identifier(benchmark_name: str, base: str) -> str:
    """The first run id whose measurement file and attachment folder do not exist."""
    suffix = 1
    candidate = base
    while True:
        try:
            file_path = storage.measurement_path(benchmark_name, candidate)
        except storage.StorageError as error:
            raise CaptureImportError(str(error)) from error
        folder = file_path.parent / candidate
        if not file_path.exists() and not folder.exists():
            return candidate
        suffix += 1
        candidate = f"{base}_{suffix}"


def import_capture(
    capture_path: Path,
    *,
    label: str = "",
    notes: Sequence[str] = (),
    argv: Optional[Sequence[str]] = None,
    benchmark: Optional[str] = None,
) -> Dict[str, Any]:
    """Stores `capture_path` as a PillMark measurement and returns its summary."""
    path = Path(capture_path)
    document = build_measurement_document(
        path,
        label=label,
        notes=notes,
        argv=argv,
        benchmark=benchmark,
    )
    document["run_id"] = _free_run_identifier(document["benchmark"], document["run_id"])
    run_folder = measurements_root() / document["benchmark"] / document["run_id"]
    try:
        run_folder.mkdir(parents=True, exist_ok=True)
        attachment_path = run_folder / path.name
        if path.resolve() != attachment_path.resolve():
            shutil.copy2(path, attachment_path)
        stored_path = storage.write_measurement(document)
    except (OSError, MeasurementError, storage.StorageError) as error:
        shutil.rmtree(run_folder, ignore_errors=True)
        raise CaptureImportError(f"could not store the imported capture: {error}") from error
    return {
        "benchmark": document["benchmark"],
        "run_id": document["run_id"],
        "measurement": repository_relative(stored_path),
        "attachment": repository_relative(attachment_path),
        "document": document,
    }
