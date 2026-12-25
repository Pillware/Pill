"""
The terminal and Markdown renderings of a run and of a comparison.

REQUIREMENTS: Python 3.11+ (standard library only).

DESCRIPTION
    The viewer is the main way to read a measurement; these renderings are for
    the console a benchmark ran in, a pull request description, and an agent
    that reads text. The numbers come straight from the measurement and the
    comparison documents, so nothing here computes a statistic of its own.

    A run is a sequence: one operation triggers the next, and a breakdown is
    what one of them was made of. So a run's table is a tree - the totals, the
    phases under them, each phase's own breakdown under the phase - rather than
    one flat list, and a phase that a benchmark splits from the outside (the
    modules the module-loads phase loaded) hangs under that phase.

--- SCRIPT ---
"""

# Standard library
from typing import Any, Dict, List, Optional, Sequence, Tuple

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


def _indent(depth: int, markdown: bool) -> str:
    """One level of nesting; Markdown collapses real spaces in a table cell."""
    return ("&nbsp;&nbsp;" if markdown else "  ") * depth


def _tree(document: Dict[str, Any]) -> List[Tuple[int, Optional[Dict[str, Any]], Optional[Dict[str, Any]]]]:
    """A run as the sequence it is: `(depth, breakdown, metric)` in report order.

    A breakdown nests under the total it breaks down, or under the
    `parent_metric_id` a benchmark gave it when it splits a phase's timing from
    the outside; before such a breakdown's phases, a section row carries its
    label. A metric no breakdown lists is a root, in declaration order.
    """
    metrics = [metric for metric in document.get("metrics", []) if metric.get("id")]
    by_id = {metric["id"]: metric for metric in metrics}
    sections: Dict[Optional[str], List[Tuple[Dict[str, Any], List[str]]]] = {}
    child_ids = set()
    for breakdown in document.get("breakdowns", []):
        phases = [identifier for identifier in breakdown.get("metric_ids") or [] if identifier in by_id]
        if not phases:
            continue
        parent = breakdown.get("parent_metric_id") or breakdown.get("total_metric_id")
        if parent not in by_id:
            parent = None
        sections.setdefault(parent, []).append((breakdown, phases))
        child_ids.update(phases)

    nodes: List[Tuple[int, Optional[Dict[str, Any]], Optional[Dict[str, Any]]]] = []
    visited = set()

    def emit(metric: Dict[str, Any], depth: int) -> None:
        if metric["id"] in visited:
            return
        visited.add(metric["id"])
        nodes.append((depth, None, metric))
        for breakdown, phases in sections.get(metric["id"], []):
            if breakdown.get("total_metric_id") == metric["id"]:
                for identifier in phases:
                    emit(by_id[identifier], depth + 1)
            else:
                nodes.append((depth + 1, breakdown, None))
                for identifier in phases:
                    emit(by_id[identifier], depth + 2)

    for metric in metrics:
        if metric["id"] not in child_ids:
            emit(metric, 0)
    for breakdown, phases in sections.get(None, []):
        nodes.append((0, breakdown, None))
        for identifier in phases:
            emit(by_id[identifier], 1)
    # A phase whose parent did not record still prints, at the root.
    for metric in metrics:
        if metric["id"] not in visited:
            emit(metric, 0)
    return nodes


def _label_paths(document: Dict[str, Any]) -> Dict[str, str]:
    """Each metric's label with the labels of the metrics it nests under."""
    by_id = {metric["id"]: metric for metric in document.get("metrics", []) if metric.get("id")}
    parent_of: Dict[str, str] = {}
    for breakdown in document.get("breakdowns", []):
        parent = breakdown.get("parent_metric_id") or breakdown.get("total_metric_id")
        if parent not in by_id:
            continue
        for identifier in breakdown.get("metric_ids") or []:
            if identifier in by_id:
                parent_of.setdefault(identifier, parent)
    paths = {}
    for identifier, metric in by_id.items():
        chain = [metric.get("label", identifier)]
        walker = parent_of.get(identifier)
        seen = {identifier}
        while walker in by_id and walker not in seen:
            seen.add(walker)
            chain.append(by_id[walker].get("label", walker))
            walker = parent_of.get(walker)
        paths[identifier] = " / ".join(reversed(chain))
    return paths


def tree_rows(document: Dict[str, Any]) -> List[Dict[str, Any]]:
    """The run's tree as plain display-order nodes: stable ids, depth and labels."""
    rows: List[Dict[str, Any]] = []
    for depth, breakdown, metric in _tree(document):
        if breakdown is not None:
            rows.append(
                {
                    "id": f"section:{breakdown.get('id', '')}",
                    "kind": "section",
                    "depth": depth,
                    "label": breakdown.get("label", breakdown.get("id", "")),
                }
            )
        else:
            identifier = metric["id"]
            rows.append(
                {
                    "id": identifier,
                    "kind": "metric",
                    "metric_id": identifier,
                    "depth": depth,
                    "label": metric.get("label", identifier),
                }
            )
    return rows


def render_run(document: Dict[str, Any]) -> str:
    """One run's metrics as a tree: median, its interval, spread and sample count."""
    rows = []
    shown_group = None
    for depth, breakdown, metric in _tree(document):
        if breakdown is not None:
            label = breakdown.get("label", breakdown["id"])
            rows.append(["", _indent(depth, False) + label + ":", "", "", "", ""])
            continue
        summary = metric.get("summary") or {}
        unit = metric.get("unit", "")
        interval = "-"
        if "confidence_low" in summary:
            interval = f"{format_value(summary['confidence_low'], unit)} .. {format_value(summary['confidence_high'], unit)}"
        group = ""
        if depth == 0:
            candidate = metric.get("group", "") or "-"
            # A group is named once, not on every root that belongs to it.
            group = "" if candidate == shown_group else candidate
            shown_group = candidate
        rows.append(
            [
                group,
                _indent(depth, False) + metric.get("label", metric["id"]),
                format_value(summary.get("median"), unit),
                interval,
                f"{summary.get('relative_spread', 0.0) * 100:.1f}%",
                str(summary.get("count", 0)),
            ]
        )
    headers = ["group", "metric", "median", "95% interval", "spread", "n"]
    table = _table(headers, rows, markdown=False)
    lines = [line.rstrip() for line in table.splitlines()]
    drift = render_log_tokens(document.get("attachments", {}).get("log_tokens"))
    if drift:
        lines.append("")
        lines.append(drift)
    return "\n".join(lines)


def render_log_tokens(report: Optional[Dict[str, Any]]) -> str:
    """What the run's log-token check found: one line, and each missing token under it.

    An empty string when the benchmark declared no tokens (or the run predates
    the check), so a report never claims a contract it did not check.
    """
    if not report or not report.get("declared"):
        return ""
    declared = report["declared"]
    missing = report.get("missing") or []
    launches = report.get("launches", 0)
    heading = "  log tokens: {} of {} matched".format(declared - len(missing), declared)
    if not missing:
        return heading + " (the log lines this benchmark reads are unchanged)"
    lines = [heading + ", but these did not appear - so the phases they mark may have drifted:"]
    for token in missing:
        where = ""
        if launches and token.get("launches_missing"):
            where = "  [{} of {} launch(es)]".format(token["launches_missing"], launches)
        lines.append("    - {}{}".format(token.get("label", token["id"]), where))
        lines.append("        pattern: {}".format(token.get("pattern", "")))
        if token.get("description"):
            lines.append("        {}".format(token["description"]))
    return "\n".join(lines)


def _describe_side(side: Dict[str, Any]) -> str:
    """One comparison side as `run id  commit*  (label)`; `*` marks a dirty tree."""
    text = f"{side['run_id']}  {side['git_commit_short']}{'*' if side['git_dirty'] else ''}"
    if side.get("label"):
        text += f"  ({side['label']})"
    return text


def render_comparison(comparison: Dict[str, Any], top: Optional[int] = None, markdown: bool = False) -> str:
    """A comparison: the context, the verdict counts, and one row per metric.

    The rows follow the run's own tree, so a phase's children sit under it and
    a regression keeps its place in the sequence; a `regressed:` block above the
    table names every regression, with its path, so none is buried. With `top`,
    the loudest changes are shown instead, in verdict order.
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
    level_warning = comparison.get("level_warning")
    if level_warning:
        lines.append(f"  [WARNING] {level_warning}")
    timing_source_warning = comparison.get("timing_source_warning")
    if timing_source_warning:
        lines.append(f"  [WARNING] {timing_source_warning}")

    counts = comparison["counts"]
    summary = ", ".join(
        f"{counts[verdict]} {VERDICT_NAMES[verdict]}" for verdict in VERDICT_NAMES if counts.get(verdict)
    )
    lines.append(f"  verdicts: {summary or 'nothing to compare'}")
    rules = comparison["rules"]
    lines.append(
        f"  rules: a change must pass {rules['noise_threshold'] * 100:.0f}% and the unit's "
        f"absolute floor, and p < {rules['significance_level']}, with at least "
        f"{rules['minimum_samples']} samples a side"
    )
    # A line the current run lost changes what its metrics mean, so it comes
    # before the verdict table.
    drift = render_log_tokens(comparison.get("log_tokens"))
    if drift:
        lines.append("")
        lines.append(drift)
    lines.append("")

    paths = _label_paths(comparison)
    order = list(VERDICT_NAMES)
    shown = 0
    if top:
        # The loudest changes only: verdict order, then the size of the change.
        rows_sorted = sorted(
            comparison["metrics"],
            key=lambda row: (order.index(row["verdict"]), -abs(row.get("relative_change") or 0.0)),
        )[:top]
        displayed = [(0, None, row, row["label"]) for row in rows_sorted]
    else:
        # The run's own sequence, with each metric's children under it.
        displayed = [
            (
                depth,
                breakdown,
                metric,
                breakdown.get("label", breakdown["id"]) if breakdown is not None else metric.get("label", ""),
            )
            for depth, breakdown, metric in _tree(comparison)
        ]        # A regression keeps its place in the tree, so name every one here.
        regressions = [row for row in comparison["metrics"] if row["verdict"] == "regressed"]
        if regressions:
            lines.append("  regressed:")
            for row in regressions:
                lines.append(
                    "    ! {}  {}  ({} -> {})".format(
                        paths.get(row["id"], row["label"]),
                        format_percent(row.get("relative_change")),
                        format_value((row["baseline"] or {}).get("median"), row["unit"]),
                        format_value((row["current"] or {}).get("median"), row["unit"]),
                    )
                )
            lines.append("")

    rows = []
    for depth, breakdown, row, label in displayed:
        if breakdown is not None:
            rows.append(["", _indent(depth, markdown) + label + ":", "", "", "", "", "", ""])
            continue
        shown += 1
        unit = row["unit"]
        interval = row.get("relative_change_interval")
        interval_text = f"{format_percent(interval[0])} .. {format_percent(interval[1])}" if interval else "-"
        p_value = row.get("p_value")
        rows.append(
            [
                VERDICT_SYMBOLS[row["verdict"]],
                _indent(depth, markdown) + label,
                format_value((row["baseline"] or {}).get("median"), unit),
                format_value((row["current"] or {}).get("median"), unit),
                format_percent(row.get("relative_change")),
                interval_text,
                f"{p_value:.3f}" if p_value is not None else "-",
                row["verdict_text"],
            ]
        )
    headers = ["", "metric", "baseline", "current", "change", "95% interval", "p", "verdict"]
    table = _table(headers, rows, markdown)
    # A section row has no numbers, so it would otherwise end in padding.
    lines.append("\n".join(line.rstrip() for line in table.splitlines()))
    hidden = len(comparison["metrics"]) - shown
    if hidden > 0:
        lines.append(f"  ... {hidden} more row(s); pass --top 0 to show every row")
    return "\n".join(lines)
