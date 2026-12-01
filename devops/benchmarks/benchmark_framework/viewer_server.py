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
      POST /api/jobs   {"benchmark", "arguments"}
                                              start `pill_lab.py run ...`
      GET  /api/jobs/<id>?offset=N            a job's state and new output
      POST /api/jobs/<id>/stop                stop a running job

    Comparisons are computed here by `comparison.py`, the same code the CLI
    prints, so the page never carries a statistic of its own. A job runs the
    CLI as a child process, one at a time - every benchmark drives the same
    shared build directory and host lock.

--- SCRIPT ---
"""

# Standard library
import json
import mimetypes
import os
import shlex
import subprocess
import sys
import threading
import time
import uuid
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Any, Dict, List, Optional
from urllib.parse import parse_qs, urlparse

# Current package
from . import comparison, registry, storage
from .locations import (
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
# The static files the viewer is made of; nothing else is served from disk.
STATIC_FILES = ("index.html", "app.js", "charts.js", "styles.css", "pill_mark.svg")


class Job:
    """One `pill_lab.py run` child process started from the page."""

    def __init__(self, benchmark: str, arguments: List[str]) -> None:
        self.identifier = uuid.uuid4().hex[:12]
        self.benchmark = benchmark
        self.arguments = arguments
        self.command = [sys.executable, "-u", str(CLI_SCRIPT), "run", benchmark, *arguments]
        # A run started from the page is stored where the viewer looks.
        if not measurements_root_is_default():
            self.command += [MEASUREMENTS_DIRECTORY_OPTION, str(measurements_root())]
        self.state = "running"
        self.exit_code: Optional[int] = None
        self.started = time.time()
        self.finished: Optional[float] = None
        self._output: List[str] = []
        self._output_offset = 0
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
                self._output.append(line)
                # Drop the oldest text once the buffer passes its cap; the
                # offset keeps the page's cursor meaningful.
                total = sum(len(chunk) for chunk in self._output)
                while total > MAXIMUM_JOB_OUTPUT_CHARACTERS and len(self._output) > 1:
                    removed = self._output.pop(0)
                    self._output_offset += len(removed)
                    total -= len(removed)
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

    def snapshot(self, offset: int) -> Dict[str, Any]:
        """The job's state plus the output text from character `offset` on."""
        with self._lock:
            text = "".join(self._output)
            start = max(0, offset - self._output_offset)
            return {
                "id": self.identifier,
                "benchmark": self.benchmark,
                "arguments": self.arguments,
                "command": " ".join(self.command[2:]),
                "state": self.state,
                "exit_code": self.exit_code,
                "started": self.started,
                "finished": self.finished,
                "output": text[start:],
                "next_offset": self._output_offset + len(text),
            }


class JobRegistry:
    """The jobs started from the page; at most one runs at a time."""

    def __init__(self) -> None:
        self._jobs: Dict[str, Job] = {}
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
        job = Job(benchmark, arguments)
        with self._lock:
            self._jobs[job.identifier] = job
        return job

    def get(self, identifier: str) -> Optional[Job]:
        """The job with this id, if it was started by this server."""
        with self._lock:
            return self._jobs.get(identifier)


def catalog() -> Dict[str, Any]:
    """The viewer's start-up document: every benchmark, its runs and any problem."""
    definitions, script_problems = registry.discover()
    runs, file_problems = storage.list_runs()
    names = list(definitions) + sorted(name for name in runs if name not in definitions)
    benchmarks = []
    # One entry per benchmark that has a script, stored runs, or both.
    for name in names:
        definition = definitions.get(name)
        entries = runs.get(name, [])
        benchmarks.append(
            {
                "name": name,
                "title": definition.title if definition else (entries[0]["title"] if entries else name),
                "description": definition.description if definition else "",
                "has_script": definition is not None,
                "default_repetitions": definition.default_repetitions if definition else None,
                "example_usage": list(definition.example_usage) if definition else [],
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
        },
    }


def trend(benchmark: str) -> Dict[str, Any]:
    """Every metric's median and interval per stored run, oldest run first."""
    runs, _ = storage.list_runs(benchmark)
    entries = list(reversed(runs.get(benchmark, [])))
    metrics: Dict[str, Dict[str, Any]] = {}
    # Walk the runs in time order and append each metric's point.
    for entry in entries:
        document = storage.load_measurement(benchmark, entry["run_id"])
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
    return {"benchmark": benchmark, "run_ids": [entry["run_id"] for entry in entries], "metrics": list(metrics.values())}


def viewer_versions() -> Dict[str, int]:
    """Each viewer file's modification time in nanoseconds, for the page's live reload."""
    versions: Dict[str, int] = {}
    for name in STATIC_FILES:
        path = VIEWER_ROOT / name
        if path.is_file():
            versions[name] = path.stat().st_mtime_ns
    return versions


class ViewerRequestHandler(BaseHTTPRequestHandler):
    """Serves the static viewer and the JSON API."""

    server_version = "PillLab/1"
    jobs: JobRegistry = JobRegistry()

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
    # Routing
    # ------------------------------------------------------------------------

    def do_GET(self) -> None:  # noqa: N802 - the base class's name
        """Routes a GET to a static file or an API endpoint."""
        parsed = urlparse(self.path)
        query = {key: values[-1] for key, values in parse_qs(parsed.query).items()}
        route = parsed.path
        try:
            if route in ("/", "/index.html"):
                self._send_static("index.html")
            elif route.startswith("/api/jobs/"):
                job = self.jobs.get(route[len("/api/jobs/"):])
                if job is None:
                    self._send_error_json(HTTPStatus.NOT_FOUND, "no such job")
                else:
                    self._send_json(job.snapshot(int(query.get("offset", "0") or 0)))
            elif route == "/api/catalog":
                payload = catalog()
                running = self.jobs.running()
                payload["running_job"] = running.snapshot(0) if running else None
                if payload["running_job"]:
                    payload["running_job"]["output"] = ""
                self._send_json(payload)
            elif route == "/api/measurement":
                self._send_json(storage.load_measurement(query.get("benchmark", ""), query.get("run", "")))
            elif route == "/api/compare":
                benchmark = query.get("benchmark", "")
                current = storage.load_measurement(benchmark, query.get("current", ""))
                baseline = storage.load_measurement(benchmark, query.get("baseline", ""))
                self._send_json(comparison.compare_documents(current, baseline))
            elif route == "/api/trend":
                self._send_json(trend(query.get("benchmark", "")))
            elif route == "/api/viewer-version":
                self._send_json({"files": viewer_versions()})
            else:
                self._send_static(route.lstrip("/"))
        except storage.StorageError as error:
            self._send_error_json(HTTPStatus.NOT_FOUND, str(error))
        except (OSError, ValueError) as error:
            self._send_error_json(HTTPStatus.INTERNAL_SERVER_ERROR, str(error))

    def do_POST(self) -> None:  # noqa: N802 - the base class's name
        """Starts or stops a job."""
        parsed = urlparse(self.path)
        route = parsed.path
        length = int(self.headers.get("Content-Length", "0") or 0)
        try:
            body = json.loads(self.rfile.read(length) or b"{}") if length else {}
        except ValueError:
            self._send_error_json(HTTPStatus.BAD_REQUEST, "the request body is not JSON")
            return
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


def serve(port: int, open_browser: bool) -> int:
    """Runs the viewer server until Ctrl+C; returns the exit code."""
    try:
        server = ThreadingHTTPServer(("127.0.0.1", port), ViewerRequestHandler)
    except OSError as error:
        print(f"  [FAIL] Cannot listen on 127.0.0.1:{port}: {error}")
        return 1
    address = f"http://127.0.0.1:{port}/"
    print(f"  Pill Lab viewer: {address}")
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
