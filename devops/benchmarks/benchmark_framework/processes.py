"""
Launching a process and timing every line it prints.

REQUIREMENTS: Python 3.8+ (standard library only).

DESCRIPTION
    Most Pill Lab timings are "from this moment until the process says X":
    spawn to the project loop, a source write to the reload line, spawn to the
    editor's first frame. `TimedProcess` makes that one shape: it launches a
    process with merged stdout and stderr, and a reader thread stamps each line
    with `time.perf_counter()` the moment it arrives, so a wait's latency never
    leaks into a measurement - a line's time is when it was read, not when a
    waiter noticed it.

    The host and the editor write their log through Rust's line-buffered
    stdout, so a line reaches the pipe when it is printed and the stamp is
    within a fraction of a millisecond of the log call.

    Lines that only flood (the native test project's `counter tick` lines,
    thousands a second) are counted but not kept, so a long run's memory and
    every search stay bounded.

--- SCRIPT ---
"""

# Standard library
import os
import re
import subprocess
import threading
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Dict, List, Optional, Pattern, Sequence, Union

# Colour codes a log line may carry when a tool believes it writes to a
# terminal; every stored line is stripped of them so patterns stay simple.
ANSI_ESCAPE_PATTERN = re.compile(r"\x1b\[[0-9;?]*[A-Za-z]")
# The lines kept in memory. Older lines are dropped first; a benchmark that
# needs every line of a long run reads them as they arrive instead.
MAXIMUM_KEPT_LINES = 200_000
# How long a stopped process gets to exit before it is killed.
TERMINATE_GRACE_SECONDS = 5.0

TextPattern = Union[str, Pattern[str]]


class BenchmarkFailure(RuntimeError):
    """A benchmark could not take its measurement; the message says why."""


@dataclass(frozen=True)
class TimedLine:
    """One output line and when it arrived, in seconds since the launch."""

    index: int
    seconds: float
    text: str

    @property
    def milliseconds(self) -> float:
        """The arrival time in milliseconds since the launch."""
        return self.seconds * 1000.0


def strip_ansi(text: str) -> str:
    """`text` without terminal colour codes."""
    return ANSI_ESCAPE_PATTERN.sub("", text)


def _matches(pattern: TextPattern, text: str) -> bool:
    """Whether `text` contains the literal `pattern`, or matches the regex."""
    if isinstance(pattern, str):
        return pattern in text
    return pattern.search(text) is not None


class TimedProcess:
    """A launched process whose output lines carry their arrival times.

    Use it as a context manager so the process is always stopped:

        with TimedProcess([str(binary)], MODULES_ROOT, environment) as process:
            ready = process.wait_for("Entering project loop", timeout_seconds=120)
            print(ready.milliseconds)
    """

    def __init__(
        self,
        command: Sequence[str],
        working_directory: Path,
        environment: Optional[Dict[str, str]] = None,
        echo: bool = False,
        ignored_substrings: Sequence[str] = ("counter tick",),
    ) -> None:
        self.command = [str(part) for part in command]
        self.working_directory = Path(working_directory)
        self.environment = environment
        self.echo = echo
        self.ignored_substrings = tuple(ignored_substrings)
        self._process: Optional[subprocess.Popen] = None
        self._lines: List[TimedLine] = []
        self._next_index = 0
        self._ignored_count = 0
        self._condition = threading.Condition()
        self._reader: Optional[threading.Thread] = None
        self._finished = False
        self.launch_time = 0.0
        # When the output stream closed, in seconds since the launch: the
        # moment the process let go of its stdout, which is its exit as far as
        # a benchmark can observe it. None while the stream is open.
        self.stream_closed_seconds: Optional[float] = None

    # ------------------------------------------------------------------------
    # Lifecycle
    # ------------------------------------------------------------------------

    def start(self) -> "TimedProcess":
        """Launches the process; the clock every line is measured on starts here."""
        self.launch_time = time.perf_counter()
        try:
            self._process = subprocess.Popen(
                self.command,
                cwd=str(self.working_directory),
                env=self.environment,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                stdin=subprocess.DEVNULL,
                text=True,
                encoding="utf-8",
                errors="replace",
                bufsize=1,
            )
        except OSError as error:
            raise BenchmarkFailure(f"could not launch {self.command[0]}: {error}") from error
        self._reader = threading.Thread(target=self._read_loop, daemon=True)
        self._reader.start()
        return self

    def __enter__(self) -> "TimedProcess":
        return self.start()

    def __exit__(self, *exception_information: object) -> None:
        self.stop()

    def _read_loop(self) -> None:
        """Stamps and stores each line as it arrives, until the stream ends."""
        assert self._process is not None and self._process.stdout is not None
        try:
            for raw_line in iter(self._process.stdout.readline, ""):
                arrived = time.perf_counter() - self.launch_time
                text = strip_ansi(raw_line.rstrip("\r\n"))
                # Flood lines are counted, never stored.
                if any(substring in text for substring in self.ignored_substrings):
                    with self._condition:
                        self._ignored_count += 1
                    continue
                with self._condition:
                    self._lines.append(TimedLine(self._next_index, arrived, text))
                    self._next_index += 1
                    if len(self._lines) > MAXIMUM_KEPT_LINES:
                        del self._lines[: len(self._lines) - MAXIMUM_KEPT_LINES]
                    self._condition.notify_all()
                if self.echo:
                    print(f"    | {text}", flush=True)
        except (OSError, ValueError):
            pass
        finally:
            with self._condition:
                self._finished = True
                self.stream_closed_seconds = time.perf_counter() - self.launch_time
                self._condition.notify_all()

    def stop(self) -> Optional[int]:
        """Stops the process and everything it started; returns its exit code."""
        process = self._process
        if process is None:
            return None
        if process.poll() is None:
            if os.name == "nt":
                # `taskkill /T` also ends the children a launcher started.
                subprocess.run(
                    ["taskkill", "/PID", str(process.pid), "/T", "/F"],
                    capture_output=True,
                )
            else:
                process.terminate()
            try:
                process.wait(timeout=TERMINATE_GRACE_SECONDS)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
        if self._reader is not None:
            self._reader.join(timeout=TERMINATE_GRACE_SECONDS)
        return process.returncode

    # ------------------------------------------------------------------------
    # Queries
    # ------------------------------------------------------------------------

    @property
    def elapsed_seconds(self) -> float:
        """Seconds since the launch, on the same clock as every line."""
        return time.perf_counter() - self.launch_time

    @property
    def line_count(self) -> int:
        """The index the next stored line will get: an anchor for later waits."""
        with self._condition:
            return self._next_index

    @property
    def ignored_line_count(self) -> int:
        """How many flood lines were counted and dropped."""
        with self._condition:
            return self._ignored_count

    def alive(self) -> bool:
        """Whether the process is still running."""
        return self._process is not None and self._process.poll() is None

    def exit_code(self) -> Optional[int]:
        """The exit code once the process ended, else None."""
        return None if self._process is None else self._process.poll()

    def wait_for_exit(self, timeout_seconds: float) -> float:
        """Blocks until the output stream closes; returns that moment in seconds since launch.

        Raises `BenchmarkFailure` when the process is still writing after the
        timeout.
        """
        deadline = time.perf_counter() + timeout_seconds
        with self._condition:
            while not self._finished:
                remaining = deadline - time.perf_counter()
                if remaining <= 0:
                    raise BenchmarkFailure(
                        f"the process did not exit within {timeout_seconds:.0f} s\n--- last output ---\n{self.tail()}"
                    )
                self._condition.wait(timeout=min(remaining, 0.5))
            assert self.stream_closed_seconds is not None
            return self.stream_closed_seconds

    def _position_of(self, index: int) -> int:
        """Where line `index` sits in the stored list; call with the condition held.

        Stored indices are contiguous (dropped flood lines take none, and old
        lines leave from the front), so the position is a subtraction.
        """
        first_index = self._lines[0].index if self._lines else self._next_index
        return max(0, index - first_index)

    def lines(self, start_index: int = 0) -> List[TimedLine]:
        """The stored lines from `start_index` on."""
        with self._condition:
            return self._lines[self._position_of(start_index):]

    def find_all(self, pattern: TextPattern, start_index: int = 0) -> List[TimedLine]:
        """Every stored line from `start_index` on that matches `pattern`."""
        return [line for line in self.lines(start_index) if _matches(pattern, line.text)]

    def tail(self, count: int = 40) -> str:
        """The last `count` stored lines, for a failure message."""
        with self._condition:
            return "\n".join(line.text for line in self._lines[-count:])

    def wait_for(
        self,
        pattern: TextPattern,
        timeout_seconds: float,
        start_index: int = 0,
        required: bool = True,
        description: str = "",
    ) -> Optional[TimedLine]:
        """The first line from `start_index` on that matches `pattern`.

        Blocks until it arrives, the process ends, or the timeout passes. With
        `required` (the default) the last two raise `BenchmarkFailure` with the
        output's tail; otherwise they return None.
        """
        deadline = time.perf_counter() + timeout_seconds
        searched_until = start_index
        with self._condition:
            while True:
                # Only lines that arrived since the last pass are searched.
                for line in self._lines[self._position_of(searched_until):]:
                    if _matches(pattern, line.text):
                        return line
                searched_until = self._next_index
                remaining = deadline - time.perf_counter()
                if self._finished or remaining <= 0:
                    break
                self._condition.wait(timeout=min(remaining, 0.5))
        if not required:
            return None
        # The stream ends a moment before the process does; give it that moment
        # so the failure names the real exit code.
        if self._finished and self._process is not None:
            try:
                self._process.wait(timeout=TERMINATE_GRACE_SECONDS)
            except subprocess.TimeoutExpired:
                pass
        shown = pattern if isinstance(pattern, str) else pattern.pattern
        reason = "the process exited" if self._finished else f"nothing within {timeout_seconds:.0f} s"
        raise BenchmarkFailure(
            f"waiting for {description or repr(shown)}: {reason}"
            f" (exit code {self.exit_code()})\n--- last output ---\n{self.tail()}"
        )
