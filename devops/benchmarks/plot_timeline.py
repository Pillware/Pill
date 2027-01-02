#!/usr/bin/env python3
"""
Plots a frame timeline CSV that PillMark dumped to an SVG: every per-frame
metric over the launch's time, one panel per metric, with hitches highlighted.

REQUIREMENTS: Python 3.11+ (standard library only).

USAGE
    python3 devops/benchmarks/plot_timeline.py RUN/ride_1.frames.csv \\
        [--events RUN/ride_1.events.csv] [--budget-ms 16.7] [--hitch-ms 25] \\
        [--title TEXT] [--output RUN/ride_1.timeline.svg]

INPUT
    frames CSV: t_s,frame,loop_period_ms,frame_time_ms,present_time_ms,gpu_ms
        t_s is when the frame ended, in seconds since the metrics export
        started; an empty cell is a metric the frame did not record.
    events CSV: t_s,event - log events on the same clock, drawn as markers.

READING THE PLOT
    A hitch is a frame whose loop period reaches --hitch-ms (default 1.5 x the
    budget: a missed refresh at the budget's rate). It is a red band over every
    panel, as wide as the frame took; hovering it in a browser lists that
    frame's metrics. Each panel draws the largest value among the frames that
    share a pixel column, so downsampling never hides a hitch. A value above a
    panel's scale is drawn at the top edge, and the loop panel labels the
    largest hitches with their duration.
"""

# Standard library
import argparse
import csv
import math
import sys
from pathlib import Path
from typing import Dict, List, Optional, Sequence, Tuple
from xml.sax.saxutils import escape

PANELS: Tuple[Tuple[str, str], ...] = (
    ("loop_period_ms", "Loop period, ms (main thread, frame start to frame start)"),
    ("frame_time_ms", "CPU frame, ms (input to the end of the systems)"),
    ("present_time_ms", "Draw and present, ms"),
    ("gpu_ms", "GPU frame, ms (the frame it was read back in)"),
)

WIDTH = 1400
LEFT = 64
RIGHT = 24
HEADER = 78
EVENT_ROWS = 4
EVENT_ROW_HEIGHT = 13
PANEL_TITLE = 20
PANEL_HEIGHT = 130
PANEL_GAP = 16
BOTTOM = 40
LABELLED_HITCHES = 12
LABEL_SPACING = 40

STYLE = """
.bg{fill:#ffffff}.t1{fill:#191919}.t2{fill:#666666}
.grid{stroke:#ebebeb;stroke-width:1}.axis{stroke:#bdbdbd;stroke-width:1}
.series{stroke:#257de0;stroke-width:1.25;fill:none;stroke-linejoin:round}
.clip{fill:#257de0}
.hitch{fill:#dc3c3d;fill-opacity:.22}.hitch:hover{fill-opacity:.5}.mark{fill:#dc3c3d}
.budget{stroke:#666666;stroke-width:1;stroke-dasharray:5 4}
.event{stroke:#666666;stroke-opacity:.6;stroke-width:1;stroke-dasharray:2 3}
text{font-family:-apple-system,BlinkMacSystemFont,"Segoe UI",Helvetica,Arial,sans-serif;font-size:11px}
.title{font-size:15px;font-weight:600}.subtitle{font-size:12px}.panel{font-size:12px;font-weight:600}
@media (prefers-color-scheme: dark){
.bg{fill:#191919}.t1{fill:#efefef}.t2{fill:#9c9c9c}
.grid{stroke:#2c2c2c}.axis{stroke:#4a4a4a}
.series{stroke:#338ced}.clip{fill:#338ced}
.budget{stroke:#9c9c9c}.event{stroke:#9c9c9c}
}
"""


def read_frames(path: Path) -> List[Dict[str, Optional[float]]]:
    """The frames CSV as rows of floats, empty cells as None, sorted by time."""
    rows: List[Dict[str, Optional[float]]] = []
    with path.open(newline="") as handle:
        for record in csv.DictReader(handle):
            row = {key: (float(value) if value not in ("", None) else None) for key, value in record.items()}
            if row.get("t_s") is not None:
                rows.append(row)
    rows.sort(key=lambda row: row["t_s"])
    return rows


def read_events(path: Optional[Path]) -> List[Tuple[float, str]]:
    """The events CSV as (time, label), sorted by time; none when there is no file."""
    if path is None or not path.is_file():
        return []
    with path.open(newline="") as handle:
        events = [(float(record["t_s"]), record["event"]) for record in csv.DictReader(handle) if record.get("t_s")]
    return sorted(events)


def percentile(values: Sequence[float], fraction: float) -> float:
    ordered = sorted(values)
    if not ordered:
        return 0.0
    return ordered[min(len(ordered) - 1, int(fraction * (len(ordered) - 1)))]


def nice_step(time_range: float, count: int) -> float:
    """A 1, 2 or 5 times a power of ten step that cuts `time_range` into about `count` parts."""
    raw = time_range / max(count, 1)
    magnitude = 10 ** math.floor(math.log10(raw)) if raw > 0 else 1.0
    for multiple in (1, 2, 5, 10):
        if multiple * magnitude >= raw:
            return multiple * magnitude
    return 10 * magnitude


def tick_text(value: float) -> str:
    return f"{value:g}" if value >= 1 or value == 0 else f"{value:.2g}"


def plot(
    frames: List[Dict[str, Optional[float]]],
    events: List[Tuple[float, str]],
    budget_ms: float,
    hitch_ms: float,
    title: str,
) -> str:
    """The SVG document for `frames` and `events`."""
    panels = [(key, label) for key, label in PANELS if any(row.get(key) is not None for row in frames)]
    plot_width = WIDTH - LEFT - RIGHT
    plots_top = HEADER + EVENT_ROWS * EVENT_ROW_HEIGHT + 6
    panel_tops = [plots_top + PANEL_TITLE + index * (PANEL_TITLE + PANEL_HEIGHT + PANEL_GAP) for index in range(len(panels))]
    plots_bottom = (panel_tops[-1] + PANEL_HEIGHT) if panels else plots_top
    height = plots_bottom + BOTTOM

    start = min([frames[0]["t_s"]] + [time for time, _ in events]) if frames else 0.0
    end = max([frames[-1]["t_s"]] + [time for time, _ in events]) if frames else 1.0
    end = max(end, start + 1e-3)

    def x_of(seconds: float) -> float:
        return LEFT + (seconds - start) / (end - start) * plot_width

    out: List[str] = [
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{WIDTH}" height="{height}" viewBox="0 0 {WIDTH} {height}">',
        f"<style>{STYLE}</style>",
        f'<rect class="bg" width="{WIDTH}" height="{height}"/>',
    ]

    # Header: what the run was, the hitch count and the key.
    loop = [(row["t_s"], row["loop_period_ms"]) for row in frames if row.get("loop_period_ms") is not None]
    hitches = [row for row in frames if (row.get("loop_period_ms") or 0.0) >= hitch_ms]
    over_budget = sum(1 for _, value in loop if value >= budget_ms)
    worst = max(hitches, key=lambda row: row["loop_period_ms"], default=None)
    summary = (
        f"{len(frames)} frames over {end - start:.1f} s · {len(hitches)} hitches "
        f"(loop period ≥ {hitch_ms:g} ms) · {over_budget} frames ≥ {budget_ms:g} ms budget"
    )
    if worst is not None:
        summary += f" · worst {worst['loop_period_ms']:.1f} ms at {worst['t_s']:.2f} s"
    out.append(f'<text class="t1 title" x="{LEFT}" y="22">{escape(title)}</text>')
    out.append(f'<text class="t2 subtitle" x="{LEFT}" y="42">{escape(summary)}</text>')
    key_y = 62
    key_x = LEFT
    out.append(f'<rect class="hitch" x="{key_x}" y="{key_y - 9}" width="14" height="11"/>')
    out.append(f'<text class="t1" x="{key_x + 20}" y="{key_y}">hitch: loop period ≥ {hitch_ms:g} ms</text>')
    key_x += 220
    out.append(f'<line class="budget" x1="{key_x}" y1="{key_y - 4}" x2="{key_x + 22}" y2="{key_y - 4}"/>')
    out.append(f'<text class="t1" x="{key_x + 28}" y="{key_y}">budget {budget_ms:g} ms</text>')
    key_x += 140
    out.append(f'<line class="event" x1="{key_x + 6}" y1="{key_y - 10}" x2="{key_x + 6}" y2="{key_y + 2}"/>')
    out.append(f'<text class="t1" x="{key_x + 16}" y="{key_y}">log event</text>')
    key_x += 100
    out.append(f'<line class="series" x1="{key_x}" y1="{key_y - 4}" x2="{key_x + 22}" y2="{key_y - 4}"/>')
    out.append(f'<text class="t1" x="{key_x + 28}" y="{key_y}">largest value in each pixel column</text>')

    # Time grid and axis, shared by every panel.
    step = nice_step(end - start, 12)
    tick = math.ceil(start / step) * step
    while tick <= end + 1e-9:
        x = x_of(tick)
        for top in panel_tops:
            out.append(f'<line class="grid" x1="{x:.1f}" y1="{top}" x2="{x:.1f}" y2="{top + PANEL_HEIGHT}"/>')
        out.append(f'<text class="t2" x="{x:.1f}" y="{plots_bottom + 16}" text-anchor="middle">{tick_text(tick)}</text>')
        tick += step
    out.append(f'<text class="t2" x="{LEFT + plot_width}" y="{plots_bottom + 32}" text-anchor="end">seconds since the capture export started</text>')

    # Hitch bands over every panel, each with its frame's metrics as a tooltip.
    for row in hitches:
        right = x_of(row["t_s"])
        left = min(x_of(row["t_s"] - row["loop_period_ms"] / 1000.0), right - 2.0)
        details = " · ".join(
            f"{label.split(',')[0]} {row[key]:.1f} ms" for key, label in panels if row.get(key) is not None
        )
        tooltip = escape(f"hitch ending at {row['t_s']:.3f} s: {details}")
        out.append(
            f'<rect class="hitch" x="{left:.1f}" y="{plots_top}" width="{right - left:.1f}" '
            f'height="{plots_bottom - plots_top}"><title>{tooltip}</title></rect>'
        )

    # Events: a dashed line each, named on hover, and labelled in the first of
    # the rows above the panels with room; an event no row has room for keeps
    # only its line.
    row_ends = [-1e9] * EVENT_ROWS
    for seconds, label in events:
        x = x_of(seconds)
        out.append(
            f'<line class="event" x1="{x:.1f}" y1="{plots_top}" x2="{x:.1f}" y2="{plots_bottom}">'
            f"<title>{escape(label)} at {seconds:.3f} s</title></line>"
        )
        width = 6.6 * len(label)
        label_x = min(x + 3, WIDTH - 4 - width)
        row = next((index for index in range(EVENT_ROWS) if row_ends[index] < label_x - 3), None)
        if row is None:
            continue
        row_ends[row] = label_x + width
        y = HEADER + (row + 1) * EVENT_ROW_HEIGHT - 2
        out.append(f'<text class="t2" x="{label_x:.1f}" y="{y}"><title>{seconds:.3f} s</title>{escape(label)}</text>')

    # Panels: the column maxima as a line, clipped at the panel's scale.
    for (key, label), top in zip(panels, panel_tops):
        values = [(row["t_s"], row[key]) for row in frames if row.get(key) is not None]
        columns: Dict[int, float] = {}
        for seconds, value in values:
            column = int(round(x_of(seconds)))
            columns[column] = max(value, columns.get(column, value))
        typical = percentile([value for _, value in values], 0.995)
        if key == "loop_period_ms":
            scale = max(hitch_ms * 1.6, typical * 1.2)
        else:
            scale = max(percentile([value for _, value in values], 0.999) * 1.25, 1.0)
        y_step = nice_step(scale, 4)
        scale = math.ceil(scale / y_step) * y_step

        def y_of(value: float) -> float:
            return top + PANEL_HEIGHT - min(value, scale) / scale * PANEL_HEIGHT

        out.append(f'<text class="t1 panel" x="{LEFT}" y="{top - 6}">{escape(label)}</text>')
        y_tick = 0.0
        while y_tick <= scale + 1e-9:
            y = y_of(y_tick)
            out.append(f'<line class="grid" x1="{LEFT}" y1="{y:.1f}" x2="{LEFT + plot_width}" y2="{y:.1f}"/>')
            out.append(f'<text class="t2" x="{LEFT - 6}" y="{y + 4:.1f}" text-anchor="end">{tick_text(y_tick)}</text>')
            y_tick += y_step
        out.append(f'<line class="axis" x1="{LEFT}" y1="{top + PANEL_HEIGHT}" x2="{LEFT + plot_width}" y2="{top + PANEL_HEIGHT}"/>')
        if key == "loop_period_ms" and budget_ms <= scale:
            y = y_of(budget_ms)
            out.append(f'<line class="budget" x1="{LEFT}" y1="{y:.1f}" x2="{LEFT + plot_width}" y2="{y:.1f}"/>')
        points = " ".join(f"{column},{y_of(value):.1f}" for column, value in sorted(columns.items()))
        out.append(f'<polyline class="series" points="{points}"/>')
        for column, value in sorted(columns.items()):
            if value > scale:
                out.append(
                    f'<rect class="clip" x="{column - 1.5}" y="{top - 1}" width="3" height="3">'
                    f"<title>{value:.1f} ms, above the scale</title></rect>"
                )

        if key == "loop_period_ms":
            placed: List[float] = []
            for row in sorted(hitches, key=lambda row: -row["loop_period_ms"]):
                if len(placed) >= LABELLED_HITCHES:
                    break
                x = x_of(row["t_s"])
                if any(abs(x - other) < LABEL_SPACING for other in placed):
                    continue
                placed.append(x)
                y = min(y_of(row["loop_period_ms"]), top + PANEL_HEIGHT - 4) - 4
                out.append(f'<path class="mark" d="M{x - 4:.1f},{y - 6:.1f} h8 l-4,6 z"/>')
                out.append(f'<text class="t1" x="{x:.1f}" y="{y - 9:.1f}" text-anchor="middle">{row["loop_period_ms"]:.0f}</text>')

    out.append("</svg>")
    return "\n".join(out) + "\n"


def main(arguments: Optional[Sequence[str]] = None) -> int:
    parser = argparse.ArgumentParser(description="Plot a PillMark frame timeline CSV to SVG.")
    parser.add_argument("frames", type=Path, help="the frames CSV")
    parser.add_argument("--events", type=Path, help="the events CSV (default: beside the frames CSV)")
    parser.add_argument("--budget-ms", type=float, default=16.7, help="the main-thread budget (default: 16.7)")
    parser.add_argument("--hitch-ms", type=float, help="the loop period that counts as a hitch (default: 1.5 x budget)")
    parser.add_argument("--title", help="the plot's title (default: the CSV's name)")
    parser.add_argument("--output", type=Path, help="the SVG (default: beside the CSV, .timeline.svg)")
    options = parser.parse_args(arguments)

    stem = options.frames.name.removesuffix(".frames.csv")
    events = options.events or options.frames.with_name(f"{stem}.events.csv")
    output = options.output or options.frames.with_name(f"{stem}.timeline.svg")
    frames = read_frames(options.frames)
    if not frames:
        print(f"{options.frames}: no frames to plot", file=sys.stderr)
        return 1
    hitch_ms = options.hitch_ms if options.hitch_ms is not None else 1.5 * options.budget_ms
    drawing = plot(frames, read_events(events), options.budget_ms, hitch_ms, options.title or options.frames.name)
    output.write_text(drawing, encoding="utf-8", newline="\n")
    print(output)
    return 0


if __name__ == "__main__":
    sys.exit(main())
