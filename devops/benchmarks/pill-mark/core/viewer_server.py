"""
The local HTTP server behind the PillMark viewer.

REQUIREMENTS: Python 3.11+ (standard library only).

DESCRIPTION
    `pill-mark.py serve` starts this server on 127.0.0.1. It serves the static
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
      GET  /render-graph                      one render graph in its own page
      GET  /api/capture?file=                 a whole capture file as NDJSON
                                              under the 64 MiB budget
      GET  /api/live?source=stream&port=      relay a running app's capture
      GET  /api/live?source=file&file=        relay a capture file as it grows
      GET  /api/ingest                        WebSocket capture ingest from a
                                              web build; writes a local file
      POST /api/jobs   {"benchmark", "arguments"}
                                              start `pill-mark.py run ...`
      GET  /api/jobs/<id>?offset=N            a job's state and new output
      POST /api/jobs/<id>/stop                stop a running job

    Comparisons are computed here by `comparison.py`, the same code the CLI
    prints, so the page never carries a statistic of its own. A job runs the
    CLI as a child process, one at a time - every benchmark drives the same
    shared build directory and host lock.

    The live relay is a server-sent-events stream: the engine's capture stream
    (`PILL_PROFILING_STREAM_PORT`) is newline-delimited JSON, and the page receives it in
    batches of lines as the app records them. A file source tails a capture the
    same way, so a benchmark run can be watched while it runs.

--- SCRIPT ---
"""

# Standard library
import json
import mimetypes
import select
import shlex
import socket
import sys
import threading
import time
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any, Dict, Iterable, List
from urllib.parse import parse_qs, quote, urlparse

# Current package
from . import comparison, registry, reporting, storage, viewer_ingest
from .locations import REPOSITORY_ROOT, VIEWER_ROOT, measurements_root, repository_relative
from .viewer_api import (
    CaptureFileError,
    CaptureFileNotFound,
    CaptureFileTooLarge,
    _load_measurement,
    capture_files,
    catalog,
    read_capture_file,
    remember_opened_capture,
    trend,
    viewer_versions,
)
from .viewer_jobs import JobRegistry

# The static files the viewer is made of; nothing else is served from disk.
STATIC_FILES = (
    "index.html",
    "app.js",
    "format.js",
    "dom.js",
    "store.js",
    "tree.js",
    "run-panel.js",
    "report-sections.js",
    "charts.js",
    "styles.css",
    "pill-mark.svg",
    "live.html",
    "live.js",
    "capture_model.mjs",
    "timeline_layout.mjs",
    "timeline_view.mjs",
    "render-graph.js",
    "render-graph.html",
    "render-graph-popout.js",
)
# The capture relay: how many lines go out in one event, how long a socket read
# waits before the relay checks whether the page is still there, and how often a
# followed file is polled for new lines.
LIVE_BATCH_LINES = 500
LIVE_SOCKET_TIMEOUT_SECONDS = 1.0
LIVE_FILE_POLL_SECONDS = 0.05
# The port the engine's capture stream listens on unless the page asks for
# another one; see `PILL_PROFILING_STREAM_PORT` in the engine.
DEFAULT_STREAM_PORT = 9090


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


def _origin_host_is_loopback(origin: str) -> bool:
    """Whether an `Origin` header names a loopback host on any port."""
    parsed = urlparse(origin)
    return (
        parsed.scheme in ("http", "https")
        and bool(parsed.hostname)
        and parsed.hostname.lower() in LOCAL_HOSTNAMES
    )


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

    server_version = "PillMark/1"
    jobs: JobRegistry = JobRegistry()
    # Whether a live relay forwards scope records; set per request.
    send_scopes: bool = True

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
        if name.endswith(".js") or name.endswith(".mjs"):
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

    def _handle_ingest_websocket(self) -> None:
        """Accepts a loopback WebSocket and writes its capture lines to a file."""
        if not _host_header_is_local(self.headers.get("Host", ""), self.server.server_port):
            self._send_error_json(HTTPStatus.FORBIDDEN, "Host is not this local viewer")
            return
        origin = self.headers.get("Origin", "")
        if not origin or not _origin_host_is_loopback(origin):
            self._send_error_json(HTTPStatus.FORBIDDEN, "Origin is not a loopback origin")
            return
        issue = viewer_ingest.handshake_issue(self.headers)
        if issue is not None:
            self._send_error_json(HTTPStatus.BAD_REQUEST, issue)
            return
        key = self.headers.get("Sec-WebSocket-Key", "").strip()
        try:
            capture_path, capture_handle = viewer_ingest.create_capture_file()
        except OSError as error:
            self._send_error_json(
                HTTPStatus.INTERNAL_SERVER_ERROR, f"cannot start the capture file: {error}"
            )
            return
        remember_opened_capture(capture_path)
        try:
            self.send_response(HTTPStatus.SWITCHING_PROTOCOLS)
            self.send_header("Upgrade", "websocket")
            self.send_header("Connection", "Upgrade")
            self.send_header("Sec-WebSocket-Accept", viewer_ingest.accept_value(key))
            self.end_headers()
            self.wfile.flush()
            self.close_connection = True
            viewer_ingest.serve(self.rfile, self.wfile, capture_handle)
        except OSError:
            pass
        finally:
            capture_handle.close()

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
        # `scopes=0` asks for the numbers only: the scope stream is the heavy
        # part, and a chart of frame times does not need it.
        self.send_scopes = query.get("scopes", "1") != "0"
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
        self._relay_stream(port)

    def _wanted(self, line: str) -> bool:
        """Whether a record goes to this client; only scope records can be filtered out."""
        return self.send_scopes or '"kind":"scope_batch"' not in line

    def _relay_lines(self, chunks: Iterable[Iterable[str]]) -> bool:
        """Sends each chunk's wanted lines in batches; false when the page left."""
        for chunk in chunks:
            lines: List[str] = []
            for text in chunk:
                if not text or not self._wanted(text):
                    continue
                lines.append(text)
                if len(lines) >= LIVE_BATCH_LINES:
                    if not self._write_events(lines):
                        return False
                    lines = []
            if not self._write_events(lines):
                return False
        return True

    def _data_stream_chunks(self, connection: socket.socket) -> Iterable[List[str]]:
        """Decoded lines from a running capture stream, one receive at a time."""
        buffer = b""
        while True:
            try:
                chunk = connection.recv(65536)
            except socket.timeout:
                if self._client_gone():
                    return
                continue
            if not chunk:
                return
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
                if text:
                    lines.append(text)
            buffer = buffer[start:]
            yield lines

    def _file_chunks(self, handle: Any) -> Iterable[List[str]]:
        """Lines read from a capture file, one poll of its complete lines at a time."""
        while True:
            lines: List[str] = []
            while True:
                line = handle.readline()
                if not line:
                    break
                text = line.rstrip("\r\n")
                if text:
                    lines.append(text)
            yield lines
            if self._client_gone():
                return
            time.sleep(LIVE_FILE_POLL_SECONDS)

    def _relay_stream(self, port: int) -> None:
        """Connects to the engine's loopback capture stream and forwards its lines."""
        try:
            connection = socket.create_connection(("127.0.0.1", port), timeout=2.0)
        except OSError as error:
            self._send_error_json(
                HTTPStatus.BAD_GATEWAY,
                f"no capture stream at 127.0.0.1:{port} ({error}); start the app with PILL_PROFILING_STREAM_PORT={port}",
            )
            return
        connection.settimeout(LIVE_SOCKET_TIMEOUT_SECONDS)
        if not self._begin_events():
            connection.close()
            return
        try:
            self._relay_lines(self._data_stream_chunks(connection))
        except OSError:
            pass
        finally:
            connection.close()

    def _relay_file(self, path: Path) -> None:
        """Tails a capture file, sending the lines appended to it."""
        if not path.is_file():
            self._send_error_json(HTTPStatus.NOT_FOUND, f"no capture file at {path}")
            return
        remember_opened_capture(path)
        if not self._begin_events():
            return
        with path.open("r", encoding="utf-8", errors="replace") as handle:
            self._relay_lines(self._file_chunks(handle))

    def _send_capture_file(self, path_value: str) -> None:
        """Serves one whole capture file as NDJSON text under the file budget."""
        if not path_value:
            self._send_error_json(HTTPStatus.BAD_REQUEST, "a capture file path is required")
            return
        try:
            capture = read_capture_file(path_value)
        except CaptureFileNotFound as error:
            self._send_error_json(HTTPStatus.NOT_FOUND, str(error))
            return
        except CaptureFileTooLarge as error:
            self._send_error_json(HTTPStatus.REQUEST_ENTITY_TOO_LARGE, str(error))
            return
        except CaptureFileError as error:
            self._send_error_json(HTTPStatus.INTERNAL_SERVER_ERROR, str(error))
            return
        body = capture["text"].encode("utf-8")
        self.send_response(HTTPStatus.OK)
        self.send_header("Content-Type", "application/x-ndjson; charset=utf-8")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("X-Capture-Path", quote(capture["path"], safe="/:"))
        self.send_header("X-Capture-Name", quote(capture["name"], safe=""))
        self.send_header("X-Capture-Size", str(capture["size"]))
        self.send_header("X-Capture-Limit", str(capture["limit"]))
        self.end_headers()
        self.wfile.write(body)

    # ------------------------------------------------------------------------
    # Routing
    # ------------------------------------------------------------------------

    def do_GET(self) -> None:  # noqa: N802 - the base class's name
        """Routes a GET to a static file or an API endpoint."""
        parsed = urlparse(self.path)
        route = parsed.path
        if route == "/api/ingest":
            self._handle_ingest_websocket()
            return
        if not self._request_is_local():
            return
        query = {key: values[-1] for key, values in parse_qs(parsed.query).items()}
        try:
            if route in ("/", "/index.html"):
                self._send_static("index.html")
            elif route in ("/live", "/live.html"):
                self._send_static("live.html")
            elif route in ("/render-graph", "/render-graph.html"):
                self._send_static("render-graph.html")
            elif route == "/api/live":
                self._relay_live(query)
            elif route == "/api/capture":
                self._send_capture_file(query.get("file", ""))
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
            elif route == "/api/catalog":
                payload = catalog()
                running = self.jobs.running()
                payload["running_job"] = running.snapshot(0) if running else None
                if payload["running_job"]:
                    payload["running_job"]["output"] = ""
                payload["recent_jobs"] = self.jobs.summaries()
                self._send_json(payload)
            elif route == "/api/measurement":
                document = _load_measurement(query.get("benchmark", ""), query.get("run", ""))
                document["tree"] = reporting.tree_rows(document)
                self._send_json(document)
            elif route == "/api/compare":
                benchmark = query.get("benchmark", "")
                current = _load_measurement(benchmark, query.get("current", ""))
                baseline = _load_measurement(benchmark, query.get("baseline", ""))
                self._send_json(comparison.compare_documents(current, baseline))
            elif route == "/api/trend":
                self._send_json(trend(query.get("benchmark", "")))
            elif route == "/api/captures":
                self._send_json(capture_files(query.get("benchmark") or None))
            elif route == "/api/viewer-version":
                self._send_json({"files": viewer_versions(STATIC_FILES)})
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
    print(f"  PillMark viewer: {address}")
    print(f"  Live capture:    {address}live  (start the app with PILL_PROFILING_STREAM_PORT={DEFAULT_STREAM_PORT})")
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
