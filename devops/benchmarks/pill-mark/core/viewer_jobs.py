"""
Job supervision for the PillMark viewer server.

REQUIREMENTS: Python 3.11+ (standard library only).

DESCRIPTION
    A job is one `pill-mark.py run` child process started from the viewer
    page: its output buffer, offset cursor, stop handling and the server's
    finished-job history. The HTTP server starts, finds and stops jobs here.

--- SCRIPT ---
"""

# Standard library
import os
import subprocess
import sys
import threading
import time
import uuid
from collections import deque
from typing import Any, Deque, Dict, List, Optional, Tuple

# Current package
from .locations import (
    CLI_SCRIPT,
    MEASUREMENTS_DIRECTORY_OPTION,
    REPOSITORY_ROOT,
    measurements_root,
    measurements_root_is_default,
)

# How much of a job's output the server keeps; the page only shows the tail.
MAXIMUM_JOB_OUTPUT_CHARACTERS = 4_000_000
# Finished jobs kept for the page's history and after a reload.
MAXIMUM_JOB_HISTORY = 20


class Job:
    """One `pill-mark.py run` child process started from the page."""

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
