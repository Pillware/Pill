"""
Dumping one launch's per-frame metrics and its log events to CSV, and plotting
them with `devops/benchmarks/plot_timeline.py`.

REQUIREMENTS: Python 3.11+ (standard library only).

DESCRIPTION
    `write()` reads the launch's metrics export and writes, beside it:
        <stem>.frames.csv   t_s,frame,loop_period_ms,frame_time_ms,present_time_ms,gpu_ms
        <stem>.events.csv   t_s,event
        <stem>.timeline.svg the plot script's output
    t_s is in seconds since the export started. A frame's time is when it
    ended: a `frames` line names the frames that ended before its flush, so
    the last of them ends at the flush and each earlier one a loop period
    before the next. Log lines carry PillMark's clock, which starts at the
    spawn; the engine's `metrics export started` line marks the export's zero
    on it.
"""

# Standard library
import csv
import re
import subprocess
import sys
from pathlib import Path
from typing import Dict, List, Optional, Sequence, Tuple

# Current package
from .host_logs import FIRST_FRAME_TOKEN, LOAD_READY_PATTERN, RENDERER_READY_TOKEN, UPLOADS_DRAINED_TOKEN
from .metrics_export import MetricsExportReader
from .processes import TimedLine

PLOT_SCRIPT = Path(__file__).resolve().parents[2] / "plot_timeline.py"

COLUMNS: Tuple[Tuple[str, str], ...] = (
    ("loop_period_ms", "engine.loop_period_ms"),
    ("frame_time_ms", "engine.frame_time_ms"),
    ("present_time_ms", "engine.present_time_ms"),
    ("gpu_ms", "renderer.gpu_ms"),
)

EXPORT_STARTED_TOKEN = "metrics export started"

EVENT_PATTERNS: Tuple[Tuple[re.Pattern, str], ...] = (
    (re.compile(re.escape(FIRST_FRAME_TOKEN)), "first frame"),
    (LOAD_READY_PATTERN, "{0} ready"),
    (re.compile(re.escape(UPLOADS_DRAINED_TOKEN)), "uploads drained"),
    (re.compile(re.escape(RENDERER_READY_TOKEN)), "renderer ready"),
    (re.compile(r"\] swap (unloaded|loaded)"), "swap {0}"),
)


def log_events(lines: Sequence[TimedLine], extra: Sequence[Tuple[float, str]] = ()) -> List[Tuple[float, str]]:
    """The matched log lines and `extra`, both on PillMark's clock, moved onto the export's."""
    origin = next((line.seconds for line in lines if EXPORT_STARTED_TOKEN in line.text), 0.0)
    events = list(extra)
    for line in lines:
        for pattern, label in EVENT_PATTERNS:
            match = pattern.search(line.text)
            if match:
                events.append((line.seconds, label.format(*match.groups())))
                break
    return sorted((seconds - origin, label) for seconds, label in events)


def dump(metrics_path: Path, events: Sequence[Tuple[float, str]], stem: Path) -> Path:
    """Writes `<stem>.frames.csv` and `<stem>.events.csv`; returns the frames CSV."""
    window = MetricsExportReader(metrics_path).read_new()
    series = {column: window.histogram_by_frame(metric) for column, metric in COLUMNS}
    loop = series["loop_period_ms"]
    ends: Dict[int, float] = {}
    for record in window.records:
        first, count, flushed = record.get("first"), record.get("count"), record.get("t")
        if record.get("kind") != "frames" or not isinstance(first, int) or not isinstance(count, int) or flushed is None:
            continue
        end = float(flushed)
        for frame in range(first + count - 1, first - 1, -1):
            ends[frame] = end
            end -= loop.get(frame, 0.0) / 1000.0

    frames_path = stem.with_name(f"{stem.name}.frames.csv")
    with frames_path.open("w", newline="") as handle:
        writer = csv.writer(handle)
        writer.writerow(["t_s", "frame"] + [column for column, _ in COLUMNS])
        for frame in sorted(ends):
            values = [series[column].get(frame) for column, _ in COLUMNS]
            writer.writerow([f"{ends[frame]:.4f}", frame] + ["" if value is None else f"{value:.3f}" for value in values])
    with stem.with_name(f"{stem.name}.events.csv").open("w", newline="") as handle:
        writer = csv.writer(handle)
        writer.writerow(["t_s", "event"])
        for seconds, label in events:
            writer.writerow([f"{seconds:.4f}", label])
    return frames_path


def write(
    metrics_path: Path,
    lines: Sequence[TimedLine],
    extra_events: Sequence[Tuple[float, str]],
    stem: Path,
    budget_ms: float,
    title: str,
) -> Tuple[Optional[Path], str]:
    """Dumps the CSVs and plots them: the SVG, or None and why there is none."""
    if not metrics_path.is_file():
        return None, f"no metrics export at {metrics_path}"
    frames_path = dump(metrics_path, log_events(lines, extra_events), stem)
    result = subprocess.run(
        [sys.executable, str(PLOT_SCRIPT), str(frames_path), "--budget-ms", f"{budget_ms:g}", "--title", title],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    if result.returncode != 0:
        return None, (result.stderr or result.stdout).strip()
    return Path(result.stdout.strip()), ""
