"""
Reading the engine's capture export: every frame's numbers, not a log line's.

REQUIREMENTS: Python 3.11+ (standard library only).

DESCRIPTION
    A host started with `PILL_PROFILING_OUTPUT_FILE=<file>` writes pill-capture
    version 3 JSON lines (`pill_core/src/capture/writer.rs` owns the format);
    `PILL_PROFILING_CHANNELS` selects channels (for example `scopes` and the
    built-in metric channels):

        {"kind":"header","format":"pill-capture","version":3,"pid":4242,"source":"export"}
        {"kind":"channel","name":"frame_time","state":"gathered"}
        {"kind":"metric","id":5,"name":"engine.frame_time_ms","type":"histogram","unit":"ms",
         "description":"...","channel":"frame_time"}
        {"kind":"frame","n":61,"t_ns":250000,"values":[[5,16.6],[1,256]],"scope_totals":[]}
        {"kind":"late_values","n":58,"values":[[7,"opaque",0.42]]}
        {"kind":"scope_node","node":17,"parent":4,"call_site":3,"name":"physics","color":16711680}
        {"kind":"scope_batch","n":61,"th":0,"t0":0,"s":[1],"node":[17],"p":[0],"b":[0],"e":[100],
         "text":[[0,"bodies=64"]]}

    A frame's `values` entries are `[metric_id, value]` or
    `[metric_id, label_value, value]`; the metric table names the id, type,
    unit and label key. `late_values` carries values for an earlier frame,
    such as GPU timings read back after that frame was written. A frame's
    `scope_totals` rows are `[node_id, inclusive_ms, self_ms, calls]`. Scope
    table records (`call_site`, `thread`, `scope_node`) and `scope_batch`
    records update the reader's caches; tables may be repeated across windows.
    `scope_node` carries `name` when the runtime name differs from its call
    site and `color` only for an explicit `0xRRGGBB` color; `scope_batch`
    carries detail `text` as sparse `[index, text]` entries beside its columns.

    The file is only appended to, so `MetricsExportReader.read_new()` returns
    exactly what arrived since the last call. A benchmark calls it once to
    discard the warm-up, then once per measuring window. Metric definitions,
    scope nodes and scope tables are kept across windows.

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
from typing import Any, Dict, Iterable, List, Optional, Tuple

# Current package
from .processes import BenchmarkFailure

PROFILING_OUTPUT_FILE_ENVIRONMENT_VARIABLE = "PILL_PROFILING_OUTPUT_FILE"
PROFILING_CHANNELS_ENVIRONMENT_VARIABLE = "PILL_PROFILING_CHANNELS"
EXPORT_FORMAT_NAME = "pill-capture"
SUPPORTED_EXPORT_VERSION = 3
FRAME_TIME_METRIC = "engine.frame_time_ms"
ENGINE_PASS_METRIC = "ecs.frame_time_ms"
# The host's own timing metrics are on no channel of their own; a metric
# pattern selects them.
HOST_METRICS_CAPTURE_CHANNELS = "host.*"
# The engine's built-in metric channels, plus the scopes channel when the
# scope tree and scopes are wanted.
FRAME_CAPTURE_CHANNELS = (
    "fps,frame_time,entity_count,archetype_count,component_count,memory,"
    "system_count,system_durations,gpu_pass_times,gpu_draw_calls,gpu_render_graph"
)
SCOPE_CAPTURE_CHANNELS = FRAME_CAPTURE_CHANNELS + ",scopes"
# The full per-pass render graph capture channel; structure records already
# ride `gpu_render_graph` in the frame channels.
RENDER_GRAPH_DETAIL_CHANNEL = "gpu_render_graph_detail"


def add_channels(channels: str, added_names: Iterable[str]) -> str:
    """Returns `channels` with each channel or metric name of `added_names` added once."""
    names = [name.strip() for name in channels.split(",") if name.strip()]
    names.extend(name for name in added_names if name not in names)
    return ",".join(names)


def add_render_graph_detail_channel(channels: str) -> str:
    """Returns `channels` with `gpu_render_graph_detail` added once."""
    return add_channels(channels, (RENDER_GRAPH_DETAIL_CHANNEL,))


def read_whole_capture(path: Path) -> Optional["MetricsWindow"]:
    """Reads every record of a finished capture export, or returns None when absent."""
    capture_path = Path(path)
    if not capture_path.is_file():
        return None
    reader = MetricsExportReader(capture_path)
    window = reader.read_new()
    return window if window.records else None


class MetricsWindow:
    """The records one `read_new()` returned, with lookups by metric name.

    `scope_nodes` is the run's whole node table, including nodes described in
    an earlier window (the warm-up ones too). `_metric_definitions` is the
    reader's metric table, cached across windows by id.
    """

    def __init__(
        self,
        records: List[Dict[str, Any]],
        scope_nodes: Optional[Dict[int, Dict[str, Any]]] = None,
        metric_definitions: Optional[Dict[int, Dict[str, Any]]] = None,
        header: Optional[Dict[str, Any]] = None,
    ) -> None:
        self.records = records
        self._scope_nodes = scope_nodes or {}
        self._metric_definitions = metric_definitions or {}
        self.header = dict(header or {})

    def scope_nodes(self) -> List[Dict[str, Any]]:
        """Every scope node described so far, in the order the capture described them."""
        return list(self._scope_nodes.values())

    def metric_definitions(self) -> Dict[int, Dict[str, Any]]:
        """The capture's metric table by metric id."""
        return {key: dict(value) for key, value in self._metric_definitions.items()}

    def metric_definition(self, metric: str) -> Optional[Dict[str, Any]]:
        """The metric table entry for a resolved metric name (labels stripped)."""
        base_name = metric.split("{", 1)[0]
        for definition in self._metric_definitions.values():
            if str(definition.get("name", "")) in (metric, base_name):
                return dict(definition)
        return None

    def channels(self) -> List[Dict[str, Any]]:
        """The capture's channel records, with their gathered/missing state."""
        return [dict(record) for record in self.records if record.get("kind") == "channel"]

    def frame_numbers(self) -> List[int]:
        """Every frame number a frame or late-values record named, sorted."""
        frames = set()
        for record in self.records:
            if record.get("kind") in ("frame", "late_values") and isinstance(record.get("n"), int):
                frames.add(record["n"])
        return sorted(frames)

    def scope_samples(self, node: int) -> List[Tuple[float, float, int]]:
        """One `(inclusive_ms, self_ms, calls)` per frame `node` recorded in the window."""
        samples: List[Tuple[float, float, int]] = []
        for record in self.records:
            if record.get("kind") != "frame":
                continue
            for scope in record.get("scope_totals") or []:
                if not isinstance(scope, (list, tuple)) or len(scope) < 4 or scope[0] != node:
                    continue
                samples.append((float(scope[1]), float(scope[2]), int(scope[3])))
        return samples

    def dropped_by_frame(self) -> Dict[int, int]:
        """How many scopes each frame dropped, keyed by frame number."""
        drops: Dict[int, int] = {}
        for record in self.records:
            if record.get("kind") != "dropped":
                continue
            frame = record.get("n")
            count = record.get("count")
            if isinstance(frame, int) and isinstance(count, int):
                drops[frame] = drops.get(frame, 0) + count
        return drops

    def scope_texts(self) -> Dict[Tuple[int, int, int], str]:
        """Detail text by `(frame, thread, scope id)` from the batches' text column."""
        texts: Dict[Tuple[int, int, int], str] = {}
        for record in self.records:
            if record.get("kind") != "scope_batch":
                continue
            frame = record.get("n")
            thread = record.get("th")
            ids = record.get("s") or []
            entries = record.get("text") or []
            if not isinstance(frame, int) or not isinstance(thread, int):
                continue
            for entry in entries:
                if not isinstance(entry, (list, tuple)) or len(entry) != 2:
                    continue
                index, text = entry
                if (
                    isinstance(index, int)
                    and 0 <= index < len(ids)
                    and isinstance(ids[index], int)
                    and isinstance(text, str)
                ):
                    texts[(frame, thread, ids[index])] = text
        return texts

    def named_values(self):
        """Yields `(metric_name, label, value)` for every recorded value, in record order."""
        for record in self.records:
            kind = record.get("kind")
            if kind == "frame":
                values = record.get("values") or []
            elif kind == "late_values":
                values = record.get("values") or []
            else:
                continue
            for value in values:
                if not isinstance(value, (list, tuple)) or len(value) not in (2, 3):
                    continue
                metric_id = value[0]
                label = value[1] if len(value) == 3 else None
                number = value[2] if len(value) == 3 else value[1]
                if number is None:
                    continue
                definition = self._metric_definitions.get(metric_id, {})
                name = str(definition.get("name", f"metric_{metric_id}"))
                yield name, label, float(number)

    def named_samples(self, prefix: str) -> List[Tuple[str, Optional[str], float]]:
        """Every recorded value whose metric name starts with `prefix`, in record order."""
        return [
            (name, label, value)
            for name, label, value in self.named_values()
            if name.startswith(prefix)
        ]

    def labelled_histogram(self, metric: str) -> Dict[str, List[float]]:
        """Every histogram sample of `metric`, grouped by its label value."""
        grouped: Dict[str, List[float]] = {}
        for name, label, value in self.named_values():
            if name == metric and label is not None:
                grouped.setdefault(str(label), []).append(value)
        return grouped

    def _resolved_values(self):
        """Yields `(frame, metric_name, metric_type, value)` for every recorded value."""
        for record in self.records:
            kind = record.get("kind")
            if kind == "frame":
                frame = record.get("n")
                values = record.get("values") or []
            elif kind == "late_values":
                frame = record.get("n")
                values = record.get("values") or []
            else:
                continue
            if not isinstance(frame, int):
                continue
            for value in values:
                if not isinstance(value, (list, tuple)) or len(value) not in (2, 3):
                    continue
                metric_id = value[0]
                label = value[1] if len(value) == 3 else None
                number = value[2] if len(value) == 3 else value[1]
                if number is None:
                    continue
                definition = self._metric_definitions.get(metric_id, {})
                name = str(definition.get("name", f"metric_{metric_id}"))
                if label is not None:
                    label_key = definition.get("label")
                    name = f"{name}{{{label_key}={label}}}" if label_key else f"{name}{{{label}}}"
                yield frame, name, str(definition.get("type", "histogram")), float(number)

    def histogram(self, metric: str) -> List[float]:
        """Every histogram sample `metric` recorded in the window, in order."""
        return [
            number
            for _frame, name, metric_type, number in self._resolved_values()
            if name == metric and metric_type == "histogram"
        ]

    def histogram_by_frame(self, metric: str) -> Dict[int, float]:
        """Every histogram sample of `metric` keyed by the frame it was recorded in.

        A value in `late_values` is merged into the frame that record names, and
        the last sample of a metric in one frame wins, so two series align on
        frame numbers even when one skipped a frame.
        """
        samples: Dict[int, float] = {}
        for frame, name, metric_type, number in self._resolved_values():
            if name == metric and metric_type == "histogram":
                samples[frame] = number
        return samples

    def gauge(self, metric: str) -> Optional[float]:
        """The last value `metric` was set to in the window, if it was set."""
        value = None
        for _frame, name, metric_type, number in self._resolved_values():
            if name == metric and metric_type == "gauge":
                value = number
        return value

    def gauge_by_frame(self, metric: str) -> Dict[int, float]:
        """Every gauge value of `metric` keyed by the frame it was set in."""
        samples: Dict[int, float] = {}
        for frame, name, metric_type, number in self._resolved_values():
            if name == metric and metric_type == "gauge":
                samples[frame] = number
        return samples

    def metric_names(self) -> List[str]:
        """Every metric that recorded something in the window, sorted."""
        return sorted({name for _frame, name, _type, _number in self._resolved_values()})

    def metric_type(self, metric: str) -> Optional[str]:
        """Whether `metric` is a histogram or a gauge, from its recorded values."""
        for _frame, name, metric_type, _number in self._resolved_values():
            if name == metric:
                return metric_type
        return None

    def gauge_samples(self, metric: str) -> List[float]:
        """Gauge values carried forward across every capture frame, in frame order.

        A gauge is only written in a frame where its value changed, so its
        samples are the change values repeated until the next change.
        """
        changes = self.gauge_by_frame(metric)
        if not changes:
            return []
        frames = sorted(set(self.frame_numbers()) | set(changes))
        if not frames:
            return [changes[frame] for frame in sorted(changes)]
        samples: List[float] = []
        current: Optional[float] = None
        for frame in frames:
            if frame in changes:
                current = changes[frame]
            if current is not None:
                samples.append(current)
        return samples

    def metric_samples(self, metric: str) -> List[float]:
        """Every sample of `metric`: histogram frames or gauge values carried forward."""
        metric_type = self.metric_type(metric)
        if metric_type == "gauge":
            return self.gauge_samples(metric)
        samples = self.histogram_by_frame(metric)
        return [samples[frame] for frame in sorted(samples)]


class MetricsExportReader:
    """Reads a capture export file incrementally, one complete line at a time."""

    def __init__(self, path: Path) -> None:
        self.path = Path(path)
        self._position = 0
        # Kept across reads, warm-up windows included: tables are written once,
        # in the first window that recorded them.
        self._metric_definitions: Dict[int, Dict[str, Any]] = {}
        self._call_sites: Dict[int, Dict[str, Any]] = {}
        self._threads: Dict[int, Dict[str, Any]] = {}
        self._scope_nodes: Dict[int, Dict[str, Any]] = {}
        self._node_roots: Dict[int, str] = {}
        self._header: Dict[str, Any] = {}

    def wait_until_started(self, timeout_seconds: float) -> None:
        """Blocks until the process created the file with its header line.

        Raises `BenchmarkFailure` when it does not, which means
        `PILL_PROFILING_OUTPUT_FILE` did not reach the process.
        """
        deadline = time.monotonic() + timeout_seconds
        # A short poll: the file appears once, when the capture installs.
        while time.monotonic() < deadline:
            if self.path.is_file() and self.path.stat().st_size > 0:
                self.read_new()
                return
            time.sleep(0.2)
        raise BenchmarkFailure(
            f"no capture export appeared at {self.path} within {timeout_seconds:.0f} s; "
            "did PILL_PROFILING_OUTPUT_FILE reach the host?"
        )

    def _node_record(self, node_id: int) -> Dict[str, Any]:
        """The cached node entry, created when a table described the node first."""
        node = self._scope_nodes.get(node_id)
        if node is None:
            node = {"node": node_id}
            if node_id in self._node_roots:
                node["root"] = self._node_roots[node_id]
            self._scope_nodes[node_id] = node
        return node

    def _merge_call_site(self, node: Dict[str, Any]) -> None:
        """Fills in the call-site fields a node does not carry itself."""
        site = self._call_sites.get(node.get("call_site"))
        if not site:
            return
        for key in ("name", "function", "file", "line", "lane"):
            if key in site:
                node.setdefault(key, site[key])

    def read_new(self) -> MetricsWindow:
        """The records appended since the last call (complete lines only)."""
        if not self.path.is_file():
            return MetricsWindow([], self._scope_nodes, self._metric_definitions, self._header)
        with self.path.open("rb") as handle:
            handle.seek(self._position)
            data = handle.read()
        # A pass is written in one call, but a read can still land mid-write:
        # only lines that end in a newline are taken, the rest waits.
        end = data.rfind(b"\n")
        if end < 0:
            return MetricsWindow([], self._scope_nodes, self._metric_definitions, self._header)
        self._position += end + 1
        records: List[Dict[str, Any]] = []
        for line in data[: end + 1].decode("utf-8", errors="replace").splitlines():
            if not line.strip():
                continue
            try:
                record = json.loads(line)
            except ValueError as error:
                raise BenchmarkFailure(f"the capture export holds a line that is not JSON: {line[:120]!r}") from error
            self._ingest_record(record, records)
        return MetricsWindow(records, self._scope_nodes, self._metric_definitions, self._header)

    def _ingest_record(self, record: Dict[str, Any], records: List[Dict[str, Any]]) -> None:
        """Updates the cached tables and keeps the records a window exposes."""
        kind = record.get("kind")
        if kind == "header" or "format" in record:
            self._check_header(record)
            if kind == "header":
                self._header = dict(record)
        elif kind == "metric" and isinstance(record.get("id"), int):
            self._metric_definitions[record["id"]] = record
        elif kind == "call_site" and isinstance(record.get("id"), int):
            self._call_sites[record["id"]] = record
            for node in self._scope_nodes.values():
                if node.get("call_site") == record["id"]:
                    self._merge_call_site(node)
        elif kind == "thread" and isinstance(record.get("id"), int):
            self._threads[record["id"]] = record
        elif kind == "scope_node" and isinstance(record.get("node"), int):
            node = self._node_record(record["node"])
            for key in (
                "parent",
                "name",
                "color",
                "function",
                "file",
                "line",
                "lane",
                "root",
            ):
                if key in record:
                    node[key] = record[key]
            if "call_site" in record:
                node["call_site"] = record["call_site"]
                self._merge_call_site(node)
        elif kind == "scope_batch":
            thread = self._threads.get(record.get("th"))
            root = thread.get("root") if thread else None
            if root:
                for node_id in record.get("node") or []:
                    if isinstance(node_id, int):
                        self._node_roots.setdefault(node_id, root)
                        if node_id in self._scope_nodes:
                            self._scope_nodes[node_id].setdefault("root", root)
            records.append(record)
        else:
            records.append(record)

    def _check_header(self, record: Dict[str, Any]) -> None:
        """Refuses a capture of another format or version, naming the version found."""
        found_format = record.get("format", "no format")
        found_version = record.get("version", "no version")
        if found_format != EXPORT_FORMAT_NAME or found_version != SUPPORTED_EXPORT_VERSION:
            raise BenchmarkFailure(
                f"unsupported capture export: {found_format} version {found_version}; "
                f"this reader reads {EXPORT_FORMAT_NAME} version {SUPPORTED_EXPORT_VERSION}"
            )
