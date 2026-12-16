"""
The local HTTP server behind the Pill Lab viewer.

REQUIREMENTS: Python 3.8+ (standard library only).

DESCRIPTION
    `pill_lab.py serve` starts this server on 127.0.0.1. It serves the static
    viewer (`devops/benchmarks/viewer/`, plain HTML, CSS and JavaScript, no
    build step) and a small JSON API over the measurement store:

      GET  /api/catalog                       benchmarks, their runs, problems
      GET  /api/measurement?benchmark=&run=   one stored run
      GET  /api/compare?benchmark=&current=&baseline=
                                              the comparison document
      GET  /api/trend?benchmark=              every metric's median per run
      GET  /api/viewer-version                each viewer file's modification
                                              time: the page polls it and
                                              reloads itself when one changes
      GET  /live                              the live capture page
      GET  /api/live?source=stream&port=      relay a running app's capture
      GET  /api/live?source=file&file=        relay a capture file as it grows
      POST /api/jobs   {"benchmark", "arguments"}
                                              start `pill_lab.py run ...`
      GET  /api/jobs/<id>?offset=N            a job's state and new output
      POST /api/jobs/<id>/stop                stop a running job

    Comparisons are computed here by `comparison.py`, the same code the CLI
    prints, so the page never carries a statistic of its own. A job runs the
    CLI as a child process, one at a time - every benchmark drives the same
    shared build directory and host lock.

    The live relay is a server-sent-events stream: the engine's capture stream
    (`PILL_STREAM_PORT`) is newline-delimited JSON, and the page receives it in
    batches of lines as the app records them. A file source tails a capture the
    same way, so a benchmark run can be watched while it runs.

--- SCRIPT ---
"""

# Standard library
import argparse
import copy
import json
import mimetypes
import os
import select
import shlex
import socket
import subprocess
import sys
import threading
import time
import uuid
from collections import deque
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any, Deque, Dict, List, Optional, Tuple
from urllib.parse import parse_qs, urlparse

# Current package
from . import comparison, registry, storage
from .locations import (
    BENCHMARKS_ROOT,
    CLI_SCRIPT,
    MEASUREMENTS_DIRECTORY_OPTION,
    REPOSITORY_ROOT,
    VIEWER_ROOT,
    measurements_root,
    measurements_root_is_default,
    repository_relative,
)

# How much of a job's output the server keeps; the page only shows the tail.
MAXIMUM_JOB_OUTPUT_CHARACTERS = 4_000_000
# Finished jobs kept for the page's history and after a reload.
MAXIMUM_JOB_HISTORY = 20
# Capture file entries the live page's picker lists in one response.
MAXIMUM_CAPTURE_FILES = 200
# The static files the viewer is made of; nothing else is served from disk.
STATIC_FILES = ("index.html", "app.js", "charts.js", "styles.css", "pill_mark.svg", "live.html", "live.js")
# The capture relay: how many lines go out in one event, how long a socket read
# waits before the relay checks whether the page is still there, and how often a
# followed file is polled for new lines.
LIVE_BATCH_LINES = 500
LIVE_SOCKET_TIMEOUT_SECONDS = 1.0
LIVE_FILE_POLL_SECONDS = 0.05
# The port the engine's capture stream listens on unless the page asks for
# another one; see `PILL_STREAM_PORT` in the engine.
DEFAULT_STREAM_PORT = 9090


class Job:
    """One `pill_lab.py run` child process started from the page."""

    def __init__(
        self,
        benchmark: str,
        arguments: List[str],
        command: Optional[List[str]] = None,
    ) -> None:
        self.identifier = uuid.uuid4().hex[:12]
        self.benchmark = benchmark
        self.arguments = arguments
        if command is None:
            command = [sys.executable, "-u", str(CLI_SCRIPT), "run", benchmark, *arguments]
            # A run started from the page is stored where the viewer looks.
            if not measurements_root_is_default():
                command += [MEASUREMENTS_DIRECTORY_OPTION, str(measurements_root())]
        self.command = command
        self.state = "running"
        self.exit_code: Optional[int] = None
        self.started = time.time()
        self.finished: Optional[float] = None
        self._output: Deque[Tuple[int, str]] = deque()
        self._output_offset = 0
        self._output_end = 0
        self._lock = threading.Lock()
        environment = os.environ.copy()
        environment["PYTHONUNBUFFERED"] = "1"
        environment["PYTHONIOENCODING"] = "utf-8"
        self._process = subprocess.Popen(
            self.command,
            cwd=str(REPOSITORY_ROOT),
            env=environment,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            stdin=subprocess.DEVNULL,
            text=True,
            encoding="utf-8",
            errors="replace",
            bufsize=1,
        )
        threading.Thread(target=self._read_loop, daemon=True).start()

    def _read_loop(self) -> None:
        """Collects the child's output until it exits, then records the outcome."""
        assert self._process.stdout is not None
        for line in iter(self._process.stdout.readline, ""):
            with self._lock:
                self._output.append((self._output_end, line))
                self._output_end += len(line)
                # Drop the oldest text once the buffer passes its cap; the
                # offset keeps the page's cursor meaningful.
                while (
                    self._output_end - self._output_offset > MAXIMUM_JOB_OUTPUT_CHARACTERS
                    and len(self._output) > 1
                ):
                    chunk_start, removed = self._output.popleft()
                    self._output_offset = chunk_start + len(removed)
        exit_code = self._process.wait()
        with self._lock:
            self.exit_code = exit_code
            self.finished = time.time()
            if self.state != "stopped":
                self.state = "passed" if exit_code == 0 else "failed"

    def stop(self) -> None:
        """Stops the child and every process it started."""
        with self._lock:
            if self.state != "running":
                return
            self.state = "stopped"
        if os.name == "nt":
            subprocess.run(["taskkill", "/PID", str(self._process.pid), "/T", "/F"], capture_output=True)
        else:
            self._process.terminate()

    def summary(self) -> Dict[str, Any]:
        """The job's state without its output, for history lists."""
        with self._lock:
            return {
                "id": self.identifier,
                "benchmark": self.benchmark,
                "arguments": self.arguments,
                "command": " ".join(self.command[2:]),
                "state": self.state,
                "exit_code": self.exit_code,
                "started": self.started,
                "finished": self.finished,
            }

    def snapshot(self, offset: int) -> Dict[str, Any]:
        """The job's state plus the output text from character `offset` on."""
        with self._lock:
            start = max(0, offset, self._output_offset)
            if start >= self._output_end:
                output = ""
            else:
                pieces: List[str] = []
                for chunk_start, chunk in self._output:
                    chunk_end = chunk_start + len(chunk)
                    if chunk_end <= start:
                        continue
                    pieces.append(chunk[max(0, start - chunk_start):])
                output = "".join(pieces)
            summary = {
                "id": self.identifier,
                "benchmark": self.benchmark,
                "arguments": self.arguments,
                "command": " ".join(self.command[2:]),
                "state": self.state,
                "exit_code": self.exit_code,
                "started": self.started,
                "finished": self.finished,
            }
            summary.update({"output": output, "next_offset": self._output_end})
            return summary


class JobRegistry:
    """The jobs started from the page; at most one runs at a time."""

    def __init__(self) -> None:
        self._jobs: Dict[str, Job] = {}
        self._order: List[str] = []
        self._lock = threading.Lock()

    def running(self) -> Optional[Job]:
        """The job still running, if any."""
        with self._lock:
            for job in self._jobs.values():
                if job.state == "running":
                    return job
        return None

    def start(self, benchmark: str, arguments: List[str]) -> Job:
        """Starts a job, refusing while another one runs."""
        current = self.running()
        if current is not None:
            raise RuntimeError(f"{current.benchmark} is still running; stop it or wait for it")
        return self.track(Job(benchmark, arguments))

    def track(self, job: Job) -> Job:
        """Keeps a job addressable by id, trimming the oldest finished jobs."""
        with self._lock:
            self._jobs[job.identifier] = job
            self._order.append(job.identifier)
            while len(self._order) > MAXIMUM_JOB_HISTORY:
                removed = False
                for candidate in list(self._order):
                    existing = self._jobs.get(candidate)
                    if existing is None or existing.state != "running":
                        self._order.remove(candidate)
                        self._jobs.pop(candidate, None)
                        removed = True
                        break
                if not removed:
                    break
        return job

    def get(self, identifier: str) -> Optional[Job]:
        """The job with this id, if it was started by this server."""
        with self._lock:
            return self._jobs.get(identifier)

    def summaries(self) -> List[Dict[str, Any]]:
        """Every retained job's state, newest first, without output."""
        with self._lock:
            jobs = [self._jobs[identifier] for identifier in reversed(self._order) if identifier in self._jobs]
        return [job.summary() for job in jobs]


def _script_signature() -> Tuple[Any, ...]:
    """The benchmark scripts' names, mtimes and sizes: the discovery cache key."""
    entries = []
    for path in sorted(BENCHMARKS_ROOT.glob("bench_*.py")):
        try:
            stat = path.stat()
        except OSError:
            continue
        entries.append((path.name, stat.st_mtime_ns, stat.st_size))
    return tuple(entries)


def _store_signature() -> Tuple[Any, ...]:
    """The measurement store root and its JSON files' mtimes and sizes."""
    root = measurements_root()
    entries = []
    if root.is_dir():
        for path in sorted(root.rglob("*.json")):
            try:
                stat = path.stat()
            except OSError:
                continue
            entries.append((str(path.relative_to(root)), stat.st_mtime_ns, stat.st_size))
    return (str(root), tuple(entries))


_CACHE_LOCK = threading.Lock()
_CATALOG_CACHE: Dict[Tuple[Any, ...], Dict[str, Any]] = {}
_TREND_CACHE: Dict[Tuple[Any, ...], Dict[str, Any]] = {}
_CAPTURE_CACHE: Dict[Tuple[Any, ...], Dict[str, Any]] = {}


def _cached(cache: Dict[Tuple[Any, ...], Dict[str, Any]], key: Tuple[Any, ...], compute: Any) -> Dict[str, Any]:
    """Returns a cached document copy, computing and storing it when absent."""
    with _CACHE_LOCK:
        cached = cache.get(key)
    if cached is not None:
        return copy.deepcopy(cached)
    value = compute()
    with _CACHE_LOCK:
        if len(cache) >= 32:
            cache.clear()
        cache[key] = value
    return copy.deepcopy(value)


def _argument_kind(action: argparse.Action) -> str:
    """The JSON-facing kind of one argparse option."""
    if isinstance(action, (argparse._StoreTrueAction, argparse._StoreFalseAction)):
        return "flag"
    if isinstance(action, argparse._AppendAction):
        return "multiple"
    if action.choices:
        return "choice"
    if action.type is int:
        return "integer"
    if action.type is float:
        return "number"
    return "string"


def benchmark_options(definition: Any) -> List[Dict[str, Any]]:
    """The argparse options a benchmark's `add_arguments` declares."""
    parser = argparse.ArgumentParser(add_help=False, prog=f"bench_{definition.name}.py")
    try:
        definition.add_arguments(parser)
    except Exception:  # noqa: BLE001 - an option parser problem must not hide the benchmark
        return []
    options: List[Dict[str, Any]] = []
    for action in parser._actions:
        if isinstance(action, argparse._HelpAction) or not action.option_strings:
            continue
        default = action.default
        if not isinstance(default, (str, int, float, bool, type(None))):
            default = None
        choices = [str(choice) for choice in action.choices] if action.choices else []
        options.append(
            {
                "name": action.option_strings[0],
                "option_strings": list(action.option_strings),
                "dest": action.dest,
                "kind": _argument_kind(action),
                "default": default,
                "choices": choices,
                "nargs": action.nargs if isinstance(action.nargs, str) else None,
                "help": action.help or "",
            }
        )
    return options


def _benchmark_aliases(benchmark: str) -> List[str]:
    """The benchmark name plus the former names its definition absorbed."""
    definitions, _ = registry.discover()
    definition = definitions.get(benchmark)
    if definition is None:
        return [benchmark]
    return [benchmark, *[name for name in definition.former_names if name != benchmark]]


def _load_measurement(benchmark: str, run_identifier: str) -> Dict[str, Any]:
    """Loads a stored run, falling back to the benchmark's former names."""
    last_error: Optional[storage.StorageError] = None
    for alias in _benchmark_aliases(benchmark):
        try:
            return storage.load_measurement(alias, run_identifier)
        except storage.StorageError as error:
            last_error = error
    raise last_error or storage.StorageError(f"no stored run {run_identifier!r} for benchmark {benchmark!r}")


def _build_catalog() -> Dict[str, Any]:
    definitions, script_problems = registry.discover()
    runs, file_problems = storage.list_runs()
    former_to_current = {
        former: name for name, definition in definitions.items() for former in definition.former_names
    }
    names = list(definitions) + sorted(
        name for name in runs if name not in definitions and name not in former_to_current
    )
    benchmarks = []
    # One entry per benchmark that has a script, stored runs, or both.
    for name in names:
        definition = definitions.get(name)
        aliases = [name] + list(definition.former_names) if definition else [name]
        entries = []
        for alias in aliases:
            for entry in runs.get(alias, []):
                merged = dict(entry)
                merged["benchmark"] = name
                merged["storage_benchmark"] = alias
                entries.append(merged)
        entries.sort(key=lambda entry: (entry.get("timestamp", ""), entry.get("run_id", "")), reverse=True)
        benchmarks.append(
            {
                "name": name,
                "title": definition.title if definition else (entries[0]["title"] if entries else name),
                "description": definition.description if definition else "",
                "has_script": definition is not None,
                "default_repetitions": definition.default_repetitions if definition else None,
                "example_usage": list(definition.example_usage) if definition else [],
                "former_names": list(definition.former_names) if definition else [],
                "options": benchmark_options(definition) if definition else [],
                "runs": entries,
            }
        )
    return {
        "benchmarks": benchmarks,
        "problems": script_problems + file_problems,
        "measurements_root": repository_relative(measurements_root()),
        "rules": {
            "noise_threshold": comparison.NOISE_THRESHOLD,
            "significance_level": comparison.SIGNIFICANCE_LEVEL,
            "minimum_samples": comparison.MINIMUM_SAMPLES,
            "absolute_floors": dict(comparison.ABSOLUTE_CHANGE_FLOORS),
        },
    }


def catalog() -> Dict[str, Any]:
    """The viewer's start-up document: every benchmark, its runs and any problem."""
    return _cached(_CATALOG_CACHE, (_script_signature(), _store_signature()), _build_catalog)


def _build_trend(benchmark: str) -> Dict[str, Any]:
    entries = []
    for alias in _benchmark_aliases(benchmark):
        runs, _ = storage.list_runs(alias)
        entries.extend((alias, entry) for entry in runs.get(alias, []))
    entries.sort(key=lambda pair: (pair[1].get("timestamp", ""), pair[1].get("run_id", "")), reverse=True)
    entries = list(reversed(entries))
    metrics: Dict[str, Dict[str, Any]] = {}
    # Walk the runs in time order and append each metric's point.
    for alias, entry in entries:
        document = storage.load_measurement(alias, entry["run_id"])
        for metric in document.get("metrics", []):
            summary = metric.get("summary") or {}
            record = metrics.setdefault(
                metric["id"],
                {
                    "id": metric["id"],
                    "label": metric.get("label", metric["id"]),
                    "group": metric.get("group", ""),
                    "unit": metric.get("unit", ""),
                    "better": metric.get("better"),
                    "points": [],
                },
            )
            record["points"].append(
                {
                    "run_id": entry["run_id"],
                    "timestamp": entry["timestamp"],
                    "label": entry["label"],
                    "git_commit_short": entry["git_commit_short"],
                    "git_dirty": entry["git_dirty"],
                    "median": summary.get("median"),
                    "confidence_low": summary.get("confidence_low"),
                    "confidence_high": summary.get("confidence_high"),
                    "count": summary.get("count", 0),
                }
            )
    return {
        "benchmark": benchmark,
        "run_ids": [entry["run_id"] for _, entry in entries],
        "metrics": list(metrics.values()),
    }


def trend(benchmark: str) -> Dict[str, Any]:
    """Every metric's median and interval per stored run, oldest run first."""
    return _cached(
        _TREND_CACHE,
        (benchmark, _script_signature(), _store_signature()),
        lambda: _build_trend(benchmark),
    )


def _build_capture_files(benchmark: Optional[str]) -> Dict[str, Any]:
    all_runs, _ = storage.list_runs()
    aliases = set(_benchmark_aliases(benchmark)) if benchmark else None
    pairs = []
    for folder, entries in all_runs.items():
        if aliases is not None and folder not in aliases:
            continue
        for entry in entries:
            pairs.append((folder, entry))
    pairs.sort(key=lambda pair: (pair[1].get("timestamp", ""), pair[1].get("run_id", "")), reverse=True)
    captures = []
    problems: List[Dict[str, str]] = []
    file_count = 0
    for folder, entry in pairs:
        if file_count >= MAXIMUM_CAPTURE_FILES:
            break
        try:
            document = storage.load_measurement(folder, entry["run_id"])
        except (storage.StorageError, OSError, ValueError) as error:
            problems.append({"file": repository_relative(storage.measurement_path(folder, entry["run_id"])), "reason": str(error)})
            continue
        capture = (document.get("attachments") or {}).get("capture") or {}
        names = capture.get("files") or []
        if not names:
            continue
        run_folder = storage.measurement_path(folder, entry["run_id"]).parent / entry["run_id"]
        files = []
        for name in names:
            if file_count >= MAXIMUM_CAPTURE_FILES:
                break
            path = run_folder / str(name)
            if path.is_file():
                files.append({"name": str(name), "path": repository_relative(path)})
                file_count += 1
        if files:
            captures.append(
                {
                    "benchmark": folder,
                    "run_id": entry["run_id"],
                    "title": entry.get("title", ""),
                    "label": entry.get("label", ""),
                    "timestamp": entry.get("timestamp", ""),
                    "files": files,
                }
            )
    return {"captures": captures, "problems": problems}


def capture_files(benchmark: Optional[str] = None) -> Dict[str, Any]:
    """Capture files listed from stored runs' `attachments.capture.files`."""
    return _cached(
        _CAPTURE_CACHE,
        (benchmark or "", _script_signature(), _store_signature()),
        lambda: _build_capture_files(benchmark),
    )


def viewer_versions() -> Dict[str, int]:
    """Each viewer file's modification time in nanoseconds, for the page's live reload."""
    versions: Dict[str, int] = {}
    for name in STATIC_FILES:
        path = VIEWER_ROOT / name
        if path.is_file():
            versions[name] = path.stat().st_mtime_ns
    return versions


class ViewerHTTPServer(ThreadingHTTPServer):
    """The viewer's server: a page that reloads drops its stream quietly.

    Reuse the port when a previous server just stopped so a quick restart does
    not fail on the TIME_WAIT window.
    """

    allow_reuse_address = True

    def handle_error(self, request: Any, client_address: Any) -> None:
        """Reports a real failure only: a viewer that goes away is not one."""
        error = sys.exc_info()[1]
        if isinstance(error, (ConnectionResetError, ConnectionAbortedError, BrokenPipeError)):
            return
        super().handle_error(request, client_address)


LOCAL_HOSTNAMES = {"127.0.0.1", "localhost", "::1", "[::1]"}


def _host_header_is_local(host_header: str, server_port: int) -> bool:
    """Whether a `Host` header names this local viewer server."""
    if not host_header:
        return False
    text = host_header.strip().lower()
    if text.startswith("["):
        hostname, _, remainder = text.partition("]")
        hostname = hostname + "]"
        port_text = remainder[1:] if remainder.startswith(":") else ""
    else:
        hostname, _, port_text = text.partition(":")
    if hostname not in LOCAL_HOSTNAMES:
        return False
    if port_text:
        try:
            return int(port_text) == server_port
        except ValueError:
            return False
    return True


def _origin_is_local(origin: str, server_port: int) -> bool:
    """Whether an `Origin` header is this viewer's own origin."""
    parsed = urlparse(origin)
    if parsed.scheme not in ("http", "https") or not parsed.hostname:
        return False
    if parsed.hostname.lower() not in LOCAL_HOSTNAMES:
        return False
    port = parsed.port or (443 if parsed.scheme == "https" else 80)
    return port == server_port


def _client_disconnected(connection: socket.socket) -> bool:
    """Whether a browser-side socket has closed without relying on a write."""
    try:
        readable, _, _ = select.select([connection], [], [], 0)
        if not readable:
            return False
        peeked = connection.recv(1, socket.MSG_PEEK)
        return peeked == b""
    except OSError:
        return True


class ViewerRequestHandler(BaseHTTPRequestHandler):
    """Serves the static viewer and the JSON API."""

    server_version = "PillLab/1"
    jobs: JobRegistry = JobRegistry()
    # Whether a live relay forwards span records; set per request.
    send_spans: bool = True

    def log_message(self, format_string: str, *values: Any) -> None:  # noqa: A002 - the base signature
        """Keeps the console quiet: only failed requests are logged."""
        if values and isinstance(values[1], str) and values[1].startswith(("4", "5")):
            sys.stderr.write("  [http] " + (format_string % values) + "\n")

    # ------------------------------------------------------------------------
    # Responses
    # ------------------------------------------------------------------------

    def _send_json(self, payload: Any, status: HTTPStatus = HTTPStatus.OK) -> None:
        """Writes `payload` as an uncached JSON response."""
        body = json.dumps(payload).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def _send_error_json(self, status: HTTPStatus, message: str) -> None:
        """Writes `{"error": message}` with `status`."""
        self._send_json({"error": message}, status)

    def _send_static(self, name: str) -> None:
        """Writes one of the viewer's own files."""
        path = VIEWER_ROOT / name
        if name not in STATIC_FILES or not path.is_file():
            self._send_error_json(HTTPStatus.NOT_FOUND, f"no file {name!r}")
            return
        body = path.read_bytes()
        content_type = mimetypes.guess_type(name)[0] or "application/octet-stream"
        if name.endswith(".js"):
            content_type = "text/javascript"
        self.send_response(HTTPStatus.OK)
        self.send_header("Content-Type", f"{content_type}; charset=utf-8")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    # ------------------------------------------------------------------------
    # Live capture relay
    # ------------------------------------------------------------------------

    def _begin_events(self) -> bool:
        """Starts a server-sent-events response; false when the page already left."""
        try:
            self.send_response(HTTPStatus.OK)
            self.send_header("Content-Type", "text/event-stream; charset=utf-8")
            self.send_header("Cache-Control", "no-store")
            self.send_header("Connection", "keep-alive")
            self.end_headers()
        except OSError:
            return False
        return True

    def _write_events(self, lines: List[str]) -> bool:
        """Sends one event carrying `lines`; false when the page left."""
        if not lines:
            return not _client_disconnected(self.connection)
        payload = "".join(f"data: {line}\n" for line in lines) + "\n"
        try:
            self.wfile.write(payload.encode("utf-8"))
            self.wfile.flush()
        except (BrokenPipeError, ConnectionResetError, OSError):
            return False
        return True

    def _client_gone(self) -> bool:
        """Whether the page closed this relay's socket while the source is idle."""
        return _client_disconnected(self.connection)

    def _request_is_local(self) -> bool:
        """Rejects requests whose Host or Origin is not this local viewer."""
        if not _host_header_is_local(self.headers.get("Host", ""), self.server.server_port):
            self._send_error_json(HTTPStatus.FORBIDDEN, "Host is not this local viewer")
            return False
        origin = self.headers.get("Origin")
        if origin and not _origin_is_local(origin, self.server.server_port):
            self._send_error_json(HTTPStatus.FORBIDDEN, "Origin is not this local viewer")
            return False
        return True

    def _relay_live(self, query: Dict[str, str]) -> None:
        """Relays a running app's capture stream or a capture file, as it grows."""
        # `spans=0` asks for the numbers only: the zone stream is the heavy
        # part, and a chart of frame times does not need it.
        self.send_spans = query.get("spans", "1") != "0"
        if query.get("source", "stream") == "file":
            path = Path(query.get("file", ""))
            if not path.is_absolute():
                path = (REPOSITORY_ROOT / path).resolve()
            self._relay_file(path)
            return
        try:
            port = int(query.get("port", str(DEFAULT_STREAM_PORT)) or DEFAULT_STREAM_PORT)
        except ValueError:
            self._send_error_json(HTTPStatus.BAD_REQUEST, "the port is not a number")
            return
        self._relay_stream(query.get("host", "127.0.0.1"), port)

    def _wanted(self, line: str) -> bool:
        """Whether a record goes to this client; only spans can be filtered out."""
        return self.send_spans or '"kind":"span"' not in line

    def _relay_stream(self, host: str, port: int) -> None:
        """Connects to the engine's capture stream and forwards its lines."""
        try:
            connection = socket.create_connection((host, port), timeout=2.0)
        except OSError as error:
            self._send_error_json(
                HTTPStatus.BAD_GATEWAY,
                f"no capture stream at {host}:{port} ({error}); start the app with PILL_STREAM_PORT={port}",
            )
            return
        connection.settimeout(LIVE_SOCKET_TIMEOUT_SECONDS)
        if not self._begin_events():
            connection.close()
            return
        buffer = b""
        try:
            while True:
                try:
                    chunk = connection.recv(65536)
                except socket.timeout:
                    if self._client_gone():
                        return
                    continue
                if not chunk:
                    break
                buffer += chunk
                lines: List[str] = []
                start = 0
                while True:
                    newline = buffer.find(b"\n", start)
                    if newline < 0:
                        break
                    raw = buffer[start:newline]
                    start = newline + 1
                    text = raw.decode("utf-8", errors="replace").strip()
                    if text and self._wanted(text):
                        lines.append(text)
                        if len(lines) >= LIVE_BATCH_LINES:
                            if not self._write_events(lines):
                                return
                            lines = []
                buffer = buffer[start:]
                if not self._write_events(lines):
                    return
        except OSError:
            pass
        finally:
            connection.close()

    def _relay_file(self, path: Path) -> None:
        """Tails a capture file, sending the lines appended to it."""
        if not path.is_file():
            self._send_error_json(HTTPStatus.NOT_FOUND, f"no capture file at {path}")
            return
        if not self._begin_events():
            return
        with path.open("r", encoding="utf-8", errors="replace") as handle:
            lines: List[str] = []
            while True:
                line = handle.readline()
                if line:
                    text = line.rstrip("\r\n")
                    if text and self._wanted(text):
                        lines.append(text)
                        if len(lines) >= LIVE_BATCH_LINES:
                            if not self._write_events(lines):
                                return
                            lines = []
                    continue
                if not self._write_events(lines):
                    return
                lines = []
                if self._client_gone():
                    return
                time.sleep(LIVE_FILE_POLL_SECONDS)

    # ------------------------------------------------------------------------
    # Routing
    # ------------------------------------------------------------------------

    def do_GET(self) -> None:  # noqa: N802 - the base class's name
        """Routes a GET to a static file or an API endpoint."""
        if not self._request_is_local():
            return
        parsed = urlparse(self.path)
        query = {key: values[-1] for key, values in parse_qs(parsed.query).items()}
        route = parsed.path
        try:
            if route in ("/", "/index.html"):
                self._send_static("index.html")
            elif route in ("/live", "/live.html"):
                self._send_static("live.html")
            elif route == "/api/live":
                self._relay_live(query)
            elif route.startswith("/api/jobs/"):
                job = self.jobs.get(route[len("/api/jobs/"):])
                if job is None:
                    self._send_error_json(HTTPStatus.NOT_FOUND, "no such job")
                else:
                    offset_text = query.get("offset", "0") or "0"
                    try:
                        offset = int(offset_text)
                    except ValueError:
                        self._send_error_json(HTTPStatus.BAD_REQUEST, "offset is not a number")
                        return
                    if offset < 0:
                        self._send_error_json(HTTPStatus.BAD_REQUEST, "offset must not be negative")
                        return
                    self._send_json(job.snapshot(offset))
            elif route == "/api/jobs":
                self._send_json({"jobs": self.jobs.summaries()})
            elif route == "/api/catalog":
                payload = catalog()
                running = self.jobs.running()
                payload["running_job"] = running.snapshot(0) if running else None
                if payload["running_job"]:
                    payload["running_job"]["output"] = ""
                payload["recent_jobs"] = self.jobs.summaries()
                self._send_json(payload)
            elif route == "/api/measurement":
                self._send_json(_load_measurement(query.get("benchmark", ""), query.get("run", "")))
            elif route == "/api/compare":
                benchmark = query.get("benchmark", "")
                current = _load_measurement(benchmark, query.get("current", ""))
                baseline = _load_measurement(benchmark, query.get("baseline", ""))
                self._send_json(comparison.compare_documents(current, baseline))
            elif route == "/api/trend":
                self._send_json(trend(query.get("benchmark", "")))
            elif route == "/api/options":
                benchmark = query.get("benchmark", "")
                definitions, _ = registry.discover()
                definition = definitions.get(benchmark)
                if definition is None:
                    self._send_error_json(HTTPStatus.NOT_FOUND, f"no benchmark script named {benchmark!r}")
                else:
                    self._send_json({"benchmark": benchmark, "options": benchmark_options(definition)})
            elif route == "/api/captures":
                self._send_json(capture_files(query.get("benchmark") or None))
            elif route == "/api/viewer-version":
                self._send_json({"files": viewer_versions()})
            else:
                self._send_static(route.lstrip("/"))
        except storage.StorageError as error:
            self._send_error_json(HTTPStatus.NOT_FOUND, str(error))
        except ValueError as error:
            self._send_error_json(HTTPStatus.BAD_REQUEST, str(error))
        except OSError as error:
            self._send_error_json(HTTPStatus.INTERNAL_SERVER_ERROR, str(error))
        except Exception as error:  # noqa: BLE001 - an API must always answer
            sys.stderr.write(f"  [http] GET {route} failed: {error}\n")
            self._send_error_json(HTTPStatus.INTERNAL_SERVER_ERROR, "the server could not read this request")

    def do_POST(self) -> None:  # noqa: N802 - the base class's name
        """Starts or stops a job."""
        if not self._request_is_local():
            return
        content_type = self.headers.get("Content-Type", "").split(";")[0].strip().lower()
        if content_type != "application/json":
            self._send_error_json(
                HTTPStatus.UNSUPPORTED_MEDIA_TYPE,
                "POST requests need Content-Type: application/json",
            )
            return
        parsed = urlparse(self.path)
        route = parsed.path
        try:
            length = int(self.headers.get("Content-Length", "0") or 0)
        except ValueError:
            self._send_error_json(HTTPStatus.BAD_REQUEST, "Content-Length is not a number")
            return
        try:
            body = json.loads(self.rfile.read(length) or b"{}") if length else {}
        except ValueError:
            self._send_error_json(HTTPStatus.BAD_REQUEST, "the request body is not JSON")
            return
        if not isinstance(body, dict):
            self._send_error_json(HTTPStatus.BAD_REQUEST, "the request body must be a JSON object")
            return
        try:
            if route == "/api/jobs":
                benchmark = str(body.get("benchmark", ""))
                definitions, _ = registry.discover()
                if benchmark not in definitions:
                    self._send_error_json(HTTPStatus.BAD_REQUEST, f"no benchmark script named {benchmark!r}")
                    return
                try:
                    arguments = shlex.split(str(body.get("arguments", "")))
                    job = self.jobs.start(benchmark, arguments)
                except ValueError as error:
                    self._send_error_json(HTTPStatus.BAD_REQUEST, f"cannot read the arguments: {error}")
                    return
                except RuntimeError as error:
                    self._send_error_json(HTTPStatus.CONFLICT, str(error))
                    return
                self._send_json(job.snapshot(0))
            elif route.startswith("/api/jobs/") and route.endswith("/stop"):
                job = self.jobs.get(route[len("/api/jobs/"):-len("/stop")])
                if job is None:
                    self._send_error_json(HTTPStatus.NOT_FOUND, "no such job")
                    return
                job.stop()
                self._send_json(job.snapshot(0))
            else:
                self._send_error_json(HTTPStatus.NOT_FOUND, f"no endpoint {route}")
        except Exception as error:  # noqa: BLE001 - an API must always answer
            sys.stderr.write(f"  [http] POST {route} failed: {error}\n")
            self._send_error_json(HTTPStatus.INTERNAL_SERVER_ERROR, "the server could not handle this request")


def serve(port: int, open_browser: bool) -> int:
    """Runs the viewer server until Ctrl+C; returns the exit code."""
    try:
        server = ViewerHTTPServer(("127.0.0.1", port), ViewerRequestHandler)
    except OSError as error:
        print(f"  [FAIL] Cannot listen on 127.0.0.1:{port}: {error}")
        return 1
    address = f"http://127.0.0.1:{port}/"
    print(f"  Pill Lab viewer: {address}")
    print(f"  Live capture:    {address}live  (start the app with PILL_STREAM_PORT={DEFAULT_STREAM_PORT})")
    print(f"  Measurements:    {repository_relative(measurements_root())}")
    print("  Ctrl+C stops the server.")
    if open_browser:
        import webbrowser

        threading.Timer(0.5, lambda: webbrowser.open(address)).start()
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        print("\n  [STOP] Viewer server stopped.")
    finally:
        running = ViewerRequestHandler.jobs.running()
        if running is not None:
            running.stop()
        server.server_close()
    return 0
