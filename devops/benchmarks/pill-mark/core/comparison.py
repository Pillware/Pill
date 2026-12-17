"""
The verdict for every metric of two PillMark measurements.

REQUIREMENTS: Python 3.11+ (standard library only).

DESCRIPTION
    A comparison answers one question per metric: did it really move? It is
    computed here and nowhere else - the CLI prints it and the viewer asks the
    server for it - so the terminal and the page can never disagree.

    The verdicts, in the order they are decided:

      informational    the metric is only reported (`better` is null)
      only_current /   the metric exists on one side only
      only_baseline
      unchanged        the medians differ by less than the noise threshold or
                       the unit's absolute floor
      too_few_samples  the change is past the threshold, but a side has fewer
                       than `MINIMUM_SAMPLES` samples, so no test is trusted
      noise            the change is past the threshold, but the rank test
                       cannot tell the two runs apart (p >= 0.05): it is
                       within the run-to-run spread
      improved /       past the threshold and the unit's absolute floor, and
      regressed        significant, in the metric's better or worse direction

    The threshold guards against changes too small to matter even when they
    are real; the test guards against changes that are large only by luck.
    Both are needed: two back-to-back runs of identical code routinely differ
    by more than the threshold, and a long run can make a 0.3% change
    "significant".

--- SCRIPT ---
"""

# Standard library
from typing import Any, Dict, List, Optional

# Current package
from . import statistics
from .environment import COMPARED_ENVIRONMENT_FIELDS

# A relative change of the medians below this is reported as no change.
NOISE_THRESHOLD = 0.03
# The rank test's significance level.
SIGNIFICANCE_LEVEL = 0.05
# Fewer samples than this on either side and no verdict is trusted.
MINIMUM_SAMPLES = 5
# A change below its unit's absolute floor is not meaningful, even at a large
# relative size: 1 µs to 2 µs is real, but it is not a regression worth leading
# with. Time floors all equal 10 µs; the other units get their own small floor.
ABSOLUTE_FLOOR_MS = 0.01
ABSOLUTE_CHANGE_FLOORS = {
    "ns": ABSOLUTE_FLOOR_MS * 1e6,
    "us": ABSOLUTE_FLOOR_MS * 1e3,
    "ms": ABSOLUTE_FLOOR_MS,
    "s": ABSOLUTE_FLOOR_MS / 1000,
    "fps": 0.5,
    "count": 1.0,
    "percent": 0.5,
    "bytes": 1024.0,
    "ratio": 0.01,
}


def absolute_floor(unit: str) -> float:
    """The smallest absolute change in `unit` that can receive a verdict."""
    return ABSOLUTE_CHANGE_FLOORS.get(unit, 0.0)

VERDICTS = (
    "regressed",
    "improved",
    "noise",
    "too_few_samples",
    "unchanged",
    "only_current",
    "only_baseline",
    "informational",
)

# Units whose lower value reads "faster" rather than "lower".
TIME_UNITS = ("ns", "us", "ms", "s")


def _side(metric: Optional[Dict[str, Any]]) -> Optional[Dict[str, Any]]:
    """The few summary numbers a comparison row shows for one side."""
    if metric is None:
        return None
    summary = metric.get("summary") or statistics.summarize(metric.get("samples") or []) or {}
    return {
        "median": summary.get("median"),
        "count": summary.get("count", 0),
        "confidence_low": summary.get("confidence_low"),
        "confidence_high": summary.get("confidence_high"),
        "relative_spread": summary.get("relative_spread"),
    }


def _direction_words(unit: str, relative_change: float) -> str:
    """`faster`/`slower` for a time, `higher`/`lower` for anything else."""
    if unit in TIME_UNITS:
        return "faster" if relative_change < 0 else "slower"
    return "higher" if relative_change > 0 else "lower"


def compare_metric(
    current: Optional[Dict[str, Any]],
    baseline: Optional[Dict[str, Any]],
    threshold: float = NOISE_THRESHOLD,
) -> Dict[str, Any]:
    """One comparison row: both sides' numbers, the change and its verdict."""
    reference = current or baseline or {}
    unit = reference.get("unit", "")
    better = reference.get("better")
    row: Dict[str, Any] = {
        "id": reference.get("id"),
        "label": reference.get("label", reference.get("id")),
        "group": reference.get("group", ""),
        "unit": unit,
        "better": better,
        "current": _side(current),
        "baseline": _side(baseline),
        "absolute_change": None,
        "relative_change": None,
        "relative_change_interval": None,
        "p_value": None,
    }

    # One side missing: nothing to measure the change against.
    if current is None or baseline is None:
        row["verdict"] = "only_current" if baseline is None else "only_baseline"
        row["verdict_text"] = "new in this run" if baseline is None else "not measured in this run"
        return row

    current_samples = current.get("samples") or []
    baseline_samples = baseline.get("samples") or []
    current_median = row["current"]["median"]
    baseline_median = row["baseline"]["median"]
    if current_median is None or baseline_median is None:
        row["verdict"] = "informational"
        row["verdict_text"] = "no samples"
        return row

    row["absolute_change"] = current_median - baseline_median
    relative_change = (current_median - baseline_median) / abs(baseline_median) if baseline_median else None
    row["relative_change"] = relative_change
    row["relative_change_interval"] = statistics.bootstrap_relative_change_interval(
        current_samples, baseline_samples
    )
    row["p_value"] = statistics.mann_whitney_p_value(current_samples, baseline_samples)

    percent_text = f"{abs(relative_change) * 100:.1f}%" if relative_change is not None else ""

    # The decision ladder the module docstring describes, top to bottom.
    if better is None:
        row["verdict"] = "informational"
        row["verdict_text"] = (
            f"{percent_text} {_direction_words(unit, relative_change)}" if relative_change else "same"
        )
    elif relative_change is None or abs(relative_change) < threshold:
        row["verdict"] = "unchanged"
        row["verdict_text"] = "no meaningful change"
    elif abs(row["absolute_change"]) < absolute_floor(unit):
        row["verdict"] = "unchanged"
        row["verdict_text"] = "change is below the unit's absolute floor"
    elif min(len(current_samples), len(baseline_samples)) < MINIMUM_SAMPLES:
        row["verdict"] = "too_few_samples"
        row["verdict_text"] = (
            f"{percent_text} {_direction_words(unit, relative_change)}, but only "
            f"{min(len(current_samples), len(baseline_samples))} sample(s) on a side "
            f"(at least {MINIMUM_SAMPLES} are needed to judge)"
        )
    elif row["p_value"] is None or row["p_value"] >= SIGNIFICANCE_LEVEL:
        row["verdict"] = "noise"
        row["verdict_text"] = (
            f"{percent_text} {_direction_words(unit, relative_change)}, within run-to-run spread"
        )
    else:
        is_better = relative_change < 0 if better == "lower" else relative_change > 0
        row["verdict"] = "improved" if is_better else "regressed"
        row["verdict_text"] = f"{percent_text} {_direction_words(unit, relative_change)}"
    return row


def _level_warning(current: Dict[str, Any], baseline: Dict[str, Any]) -> Optional[str]:
    """A warning when the two runs recorded scopes at different levels.

    The switch changes how much the recorder measures, so a frame-time verdict
    across two levels says more about the level than about the code.
    """
    current_level = current.get("scope_profiling")
    baseline_level = baseline.get("scope_profiling")
    if current_level == baseline_level:
        return None
    return (
        f"scope_profiling differs ({baseline_level!r} -> {current_level!r}): "
        "the frame time and every scope metric cross measurement levels, so read "
        "the verdicts as a level change, not a code change."
    )


def _timing_source_warning(current: Dict[str, Any], baseline: Dict[str, Any]) -> Optional[str]:
    """A warning when the two runs read a startup metric from different sources.

    One run timed a phase from log lines and the other from the host's own
    capture metrics; the ids stayed the same, so the difference is the source.
    """
    current_source = current.get("timing_source")
    baseline_source = baseline.get("timing_source")
    if current_source == baseline_source:
        return None
    return (
        f"timing_source differs ({baseline_source!r} -> {current_source!r}): "
        "startup metrics that switched from log-line timing to capture timing cross "
        "measurement sources, so read those verdicts as a source change, not a code change."
    )


def _differences(current: Dict[str, Any], baseline: Dict[str, Any], keys: List[str]) -> List[Dict[str, Any]]:
    """The `keys` whose values differ between the two mappings."""
    differences = []
    for key in keys:
        if current.get(key) != baseline.get(key):
            differences.append({"name": key, "current": current.get(key), "baseline": baseline.get(key)})
    return differences


def _run_reference(document: Dict[str, Any]) -> Dict[str, Any]:
    """Who a comparison side is: run id, time, label and commit."""
    git = document.get("git") or {}
    return {
        "run_id": document.get("run_id"),
        "timestamp": document.get("timestamp"),
        "label": document.get("label", ""),
        "git_commit_short": git.get("commit_short", ""),
        "git_branch": git.get("branch", ""),
        "git_dirty": bool(git.get("dirty")),
    }


def compare_documents(
    current: Dict[str, Any],
    baseline: Dict[str, Any],
    threshold: float = NOISE_THRESHOLD,
) -> Dict[str, Any]:
    """The comparison of two runs of one benchmark: every metric's row plus the context.

    Rows follow the current run's metric order; metrics only the baseline has
    follow at the end. The context lists the parameters and environment
    fields that differ, because a verdict across two different setups says
    more about the setup than about the code.
    """
    current_metrics = {metric["id"]: metric for metric in current.get("metrics", [])}
    baseline_metrics = {metric["id"]: metric for metric in baseline.get("metrics", [])}
    ordered_identifiers = list(current_metrics) + [
        identifier for identifier in baseline_metrics if identifier not in current_metrics
    ]
    rows = [
        compare_metric(current_metrics.get(identifier), baseline_metrics.get(identifier), threshold)
        for identifier in ordered_identifiers
    ]
    counts = {verdict: 0 for verdict in VERDICTS}
    for row in rows:
        counts[row["verdict"]] += 1

    current_parameters = current.get("parameters") or {}
    baseline_parameters = baseline.get("parameters") or {}
    parameter_names = sorted(set(current_parameters) | set(baseline_parameters))
    return {
        "benchmark": current.get("benchmark"),
        "title": current.get("title", current.get("benchmark")),
        "current": _run_reference(current),
        "baseline": _run_reference(baseline),
        "rules": {
            "noise_threshold": threshold,
            "significance_level": SIGNIFICANCE_LEVEL,
            "minimum_samples": MINIMUM_SAMPLES,
            "absolute_floors": dict(ABSOLUTE_CHANGE_FLOORS),
        },
        "parameter_differences": _differences(current_parameters, baseline_parameters, parameter_names),
        "level_warning": _level_warning(current_parameters, baseline_parameters),
        "timing_source_warning": _timing_source_warning(
            current_parameters, baseline_parameters
        ),
        "environment_differences": _differences(
            current.get("environment") or {},
            baseline.get("environment") or {},
            list(COMPARED_ENVIRONMENT_FIELDS),
        ),
        "counts": counts,
        "metrics": rows,
        "breakdowns": current.get("breakdowns") or [],
        # What the current run's numbers were read from, for a report that says
        # when a line the comparison rests on has gone.
        "log_tokens": (current.get("attachments") or {}).get("log_tokens"),
    }


def significant_regressions(comparison: Dict[str, Any], include_unjudged: bool = False) -> List[Dict[str, Any]]:
    """The rows a regression gate trips on.

    Only `regressed` by default. `include_unjudged` widens it to every change
    past the threshold in the worse direction - noise and too-few-samples
    included - which is stricter and expects false alarms.
    """
    offending = []
    for row in comparison["metrics"]:
        if row["verdict"] == "regressed":
            offending.append(row)
            continue
        if include_unjudged and row["verdict"] in ("noise", "too_few_samples"):
            change = row.get("relative_change") or 0.0
            worse = change > 0 if row.get("better") == "lower" else change < 0
            if worse:
                offending.append(row)
    return offending
