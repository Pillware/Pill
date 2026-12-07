"""
Reading the engine's metrics export: every frame's numbers, not a log line's.

REQUIREMENTS: Python 3.8+ (standard library only).

DESCRIPTION
    A host built with the `metrics` cargo feature and started with
    `PILL_METRICS_EXPORT=<file>` appends every `metrics` value the engine
    records to that file as JSON lines (`pill_core/src/metrics.rs` owns the
    format), flushed every quarter second:

        {"format":"pill-metrics","version":1,"pid":4242,"flush_interval_ms":250}
        {"t":1.25,"metric":"engine.frame_time_ms","kind":"histogram","values":[16.6,16.7]}
        {"t":1.25,"metric":"ecs.entities","kind":"gauge","value":200001}
        {"t":1.25,"metric":"assets.loaded","kind":"counter","total":42}

    The file is only appended to and each histogram line holds the samples
    recorded since the previous one, so `MetricsExportReader.read_new()`
    returns exactly what was recorded since the last call. A benchmark calls
    it once to discard the warm-up, then once per measuring window.

    Every histogram the engine records - the loop's period
    (`engine.loop_period_ms`), the frontend's frame up to the end of the
    systems (`engine.frame_time_ms`), the engine's own pass
    (`ecs.frame_time_ms`) and, from a windowed driver, the draw and present
    (`engine.present_time_ms`) - is there sample by sample, so a benchmark can
    report percentiles and the worst frame instead of a window's average.

--- SCRIPT ---
"""

# Standard library
import json
import time
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple

# Current package
from .processes import BenchmarkFailure

EXPORT_ENVIRONMENT_VARIABLE = "PILL_METRICS_EXPORT"
EXPORT_FORMAT_NAME = "pill-metrics"
SUPPORTED_EXPORT_VERSION = 1


class MetricsWindow:
    """The records one `read_new()` returned, with lookups by metric name.

    `scope_nodes` is the run's whole node table, including nodes described in
    an earlier window (the warm-up ones too), so a reader that sees only a
    node's `scope` lines can still name it.
    """

    def __init__(self, records: List[Dict[str, Any]], scope_nodes: Optional[Dict[int, Dict[str, Any]]] = None) -> None:
        self.records = records
        self._scope_nodes = scope_nodes or {}

    def scope_nodes(self) -> List[Dict[str, Any]]:
        """Every scope node described so far, in the order the export described them."""
        return list(self._scope_nodes.values())

    def scope_samples(self, node: int) -> List[Tuple[float, float, int]]:
        """One `(inclusive_ms, self_ms, calls)` per frame `node` recorded in the window."""
        samples: List[Tuple[float, float, int]] = []
        for record in self.records:
            if record.get("kind") != "scope" or record.get("node") != node:
                continue
            inclusive = record.get("inclusive_ms") or []
            self_time = record.get("self_ms") or []
            calls = record.get("calls") or []
            for index in range(min(len(inclusive), len(self_time), len(calls))):
                samples.append((float(inclusive[index]), float(self_time[index]), int(calls[index])))
        return samples

    def histogram(self, metric: str) -> List[float]:
        """Every sample `metric` recorded in the window, in order (nulls dropped)."""
        values: List[float] = []
        for record in self.records:
            if record.get("metric") == metric and record.get("kind") == "histogram":
                values.extend(float(value) for value in record.get("values", []) if value is not None)
        return values

    def gauge(self, metric: str) -> Optional[float]:
        """The last value `metric` was set to in the window, if it was set."""
        value = None
        for record in self.records:
            if record.get("metric") == metric and record.get("kind") == "gauge" and record.get("value") is not None:
                value = float(record["value"])
        return value

    def metric_names(self) -> List[str]:
        """Every metric that recorded something in the window, sorted."""
        return sorted({str(record.get("metric")) for record in self.records if record.get("metric")})


class MetricsExportReader:
    """Reads an export file incrementally, one complete line at a time."""

    def __init__(self, path: Path) -> None:
        self.path = Path(path)
        self._position = 0
        self._header_checked = False
        # Kept across reads, warm-up windows included: a node is described once,
        # in the first window that recorded it.
        self._scope_nodes: Dict[int, Dict[str, Any]] = {}

    def wait_until_started(self, timeout_seconds: float) -> None:
        """Blocks until the process created the file with its format line.

        Raises `BenchmarkFailure` when it does not, which means the binary was
        built without the `metrics` feature or the variable did not reach it.
        """
        deadline = time.monotonic() + timeout_seconds
        # A short poll: the file appears once, when the recorder installs.
        while time.monotonic() < deadline:
            if self.path.is_file() and self.path.stat().st_size > 0:
                self.read_new()
                return
            time.sleep(0.2)
        raise BenchmarkFailure(
            f"no metrics export appeared at {self.path} within {timeout_seconds:.0f} s; "
            "is the host built with the `metrics` feature?"
        )

    def read_new(self) -> MetricsWindow:
        """The records appended since the last call (complete lines only)."""
        if not self.path.is_file():
            return MetricsWindow([])
        with self.path.open("rb") as handle:
            handle.seek(self._position)
            data = handle.read()
        # A pass is written in one call, but a read can still land mid-write:
        # only lines that end in a newline are taken, the rest waits.
        end = data.rfind(b"\n")
        if end < 0:
            return MetricsWindow([])
        self._position += end + 1
        records: List[Dict[str, Any]] = []
        for line in data[: end + 1].decode("utf-8", errors="replace").splitlines():
            if not line.strip():
                continue
            try:
                record = json.loads(line)
            except ValueError as error:
                raise BenchmarkFailure(f"the metrics export holds a line that is not JSON: {line[:120]!r}") from error
            if "format" in record:
                self._check_header(record)
                continue
            if record.get("kind") == "scope_node" and isinstance(record.get("node"), int):
                self._scope_nodes[record["node"]] = record
                continue
            records.append(record)
        return MetricsWindow(records, self._scope_nodes)

    def _check_header(self, record: Dict[str, Any]) -> None:
        """Refuses an export of another format or a newer version."""
        if record.get("format") != EXPORT_FORMAT_NAME or int(record.get("version", 0)) > SUPPORTED_EXPORT_VERSION:
            raise BenchmarkFailure(f"unsupported metrics export: {record}")
        self._header_checked = True
