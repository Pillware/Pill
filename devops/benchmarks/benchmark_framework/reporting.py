"""
The terminal and Markdown renderings of a run and of a comparison.

REQUIREMENTS: Python 3.8+ (standard library only).

DESCRIPTION
    The viewer is the main way to read a measurement; these renderings are for
    the console a benchmark ran in, a pull request description, and an agent
    that reads text. The numbers come straight from the measurement and the
    comparison documents, so nothing here computes a statistic of its own.

--- SCRIPT ---
"""

# Standard library
from typing import Any, Dict, List, Optional, Sequence

# The symbol each verdict prints with, so a verdict never rests on colour.
VERDICT_SYMBOLS = {
    "improved": "+",
    "regressed": "!",
    "noise": "~",
    "too_few_samples": "?",
    "unchanged": "=",
    "only_current": "*",
    "only_baseline": "-",
    "informational": " ",
}
# How the verdicts are named in a report, in the order a report lists them.
VERDICT_NAMES = {
    "regressed": "regressed",
    "improved": "improved",
    "noise": "within noise",
    "too_few_samples": "too few samples",
    "unchanged": "unchanged",
    "only_current": "new",
    "only_baseline": "gone",
    "informational": "reported only",
}


def format_value(value: Optional[float], unit: str) -> str:
    """`value` in `unit`, with the precision a reader needs and the unit spelled out."""
    if value is None:
        return "-"
    magnitude = abs(value)
    if unit in ("ns", "us", "ms", "s") and value == 0:
        return f"0 {unit}"
    if unit in ("ns", "us", "ms", "s"):
        # Normalize every time to the unit that keeps the number readable.
        nanoseconds = value * {"ns": 1.0, "us": 1e3, "ms": 1e6, "s": 1e9}[unit]
        absolute = abs(nanoseconds)
        if absolute >= 1e9:
            return f"{nanoseconds / 1e9:.2f} s"
        if absolute >= 1e6:
            return f"{nanoseconds / 1e6:.1f} ms" if absolute >= 1e7 else f"{nanoseconds / 1e6:.2f} ms"
        if absolute >= 1e3:
            return f"{nanoseconds / 1e3:.1f} us"
        return f"{nanoseconds:.0f} ns"
    if unit == "percent":
        return f"{value:.1f}%"
    if unit == "fps":
        return f"{value:.1f} fps"
    if unit == "bytes":
        for divisor, name in ((1024 ** 3, "GiB"), (1024 ** 2, "MiB"), (1024, "KiB")):
            if magnitude >= divisor:
                return f"{value / divisor:.1f} {name}"
        return f"{value:.0f} B"
    if unit == "ratio":
        return f"{value:.2f}x"
    if float(value).is_integer():
        return f"{int(value):,}"
    return f"{value:,.2f}"


def format_percent(ratio: Optional[float]) -> str:
    """A signed relative change: `+4.2%`."""
    if ratio is None:
        return "-"
    return f"{ratio * 100:+.1f}%"


def _table(headers: Sequence[str], rows: List[Sequence[str]], markdown: bool) -> str:
    """A column-aligned text table, or a Markdown table."""
    if markdown:
        lines = ["| " + " | ".join(headers) + " |", "|" + "|".join(" --- " for _ in headers) + "|"]
        lines += ["| " + " | ".join(row) + " |" for row in rows]
        return "\n".join(lines)
    widths = [len(header) for header in headers]
    for row in rows:
        widths = [max(width, len(cell)) for width, cell in zip(widths, row)]
    lines = ["  " + "  ".join(header.ljust(width) for header, width in zip(headers, widths))]
    lines.append("  " + "  ".join("-" * width for width in widths))
    lines += ["  " + "  ".join(cell.ljust(width) for cell, width in zip(row, widths)) for row in rows]
    return "\n".join(lines)


def render_run(document: Dict[str, Any]) -> str:
    """One run's metrics: median, its interval, spread and sample count."""
    rows = []
    for metric in document.get("metrics", []):
        summary = metric.get("summary") or {}
        unit = metric.get("unit", "")
        interval = "-"
        if "confidence_low" in summary:
            interval = f"{format_value(summary['confidence_low'], unit)} .. {format_value(summary['confidence_high'], unit)}"
        rows.append(
            [
                metric.get("group", "") or "-",
                metric.get("label", metric["id"]),
                format_value(summary.get("median"), unit),
                interval,
                f"{summary.get('relative_spread', 0.0) * 100:.1f}%",
                str(summary.get("count", 0)),
            ]
        )
    headers = ["group", "metric", "median", "95% interval", "spread", "n"]
    return _table(headers, rows, markdown=False)


def _describe_side(side: Dict[str, Any]) -> str:
    """One comparison side as `run id  commit*  (label)`; `*` marks a dirty tree."""
    text = f"{side['run_id']}  {side['git_commit_short']}{'*' if side['git_dirty'] else ''}"
    if side.get("label"):
        text += f"  ({side['label']})"
    return text


def render_comparison(comparison: Dict[str, Any], top: Optional[int] = None, markdown: bool = False) -> str:
    """A comparison: the context, the verdict counts, and one row per metric.

    Rows are ordered regressions first, then improvements, then the rest, and
    `top` caps how many are shown (None or 0 shows every row).
    """
    current = comparison["current"]
    baseline = comparison["baseline"]
    lines: List[str] = []
    title = comparison.get("title") or comparison.get("benchmark")
    heading = f"## {title}" if markdown else f"  {title}"
    lines.append(heading)
    lines.append("")
    lines.append(f"  current:  {_describe_side(current)}")
    lines.append(f"  baseline: {_describe_side(baseline)}")

    # The setup differences come before any verdict: they explain the verdicts.
    for title_text, key in (("parameters differ", "parameter_differences"), ("environment differs", "environment_differences")):
        differences = comparison.get(key) or []
        if differences:
            lines.append(f"  {title_text}:")
            for difference in differences:
                lines.append(f"    {difference['name']}: {difference['baseline']!r} -> {difference['current']!r}")

    counts = comparison["counts"]
    summary = ", ".join(
        f"{counts[verdict]} {VERDICT_NAMES[verdict]}" for verdict in VERDICT_NAMES if counts.get(verdict)
    )
    lines.append(f"  verdicts: {summary or 'nothing to compare'}")
    rules = comparison["rules"]
    lines.append(
        f"  rules: a change must pass {rules['noise_threshold'] * 100:.0f}% and p < "
        f"{rules['significance_level']}, with at least {rules['minimum_samples']} samples a side"
    )
    lines.append("")

    order = list(VERDICT_NAMES)
    rows_sorted = sorted(
        comparison["metrics"],
        key=lambda row: (order.index(row["verdict"]), -abs(row.get("relative_change") or 0.0)),
    )
    if top:
        rows_sorted = rows_sorted[:top]
    rows = []
    for row in rows_sorted:
        unit = row["unit"]
        interval = row.get("relative_change_interval")
        interval_text = f"{format_percent(interval[0])} .. {format_percent(interval[1])}" if interval else "-"
        p_value = row.get("p_value")
        rows.append(
            [
                VERDICT_SYMBOLS[row["verdict"]],
                row["label"],
                format_value((row["baseline"] or {}).get("median"), unit),
                format_value((row["current"] or {}).get("median"), unit),
                format_percent(row.get("relative_change")),
                interval_text,
                f"{p_value:.3f}" if p_value is not None else "-",
                row["verdict_text"],
            ]
        )
    headers = ["", "metric", "baseline", "current", "change", "95% interval", "p", "verdict"]
    lines.append(_table(headers, rows, markdown))
    hidden = len(comparison["metrics"]) - len(rows_sorted)
    if hidden > 0:
        lines.append(f"  ... {hidden} more row(s); pass --top 0 to show every row")
    return "\n".join(lines)
