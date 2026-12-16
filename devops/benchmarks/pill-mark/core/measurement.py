"""
The PillMark measurement file: its schema and the recorder a benchmark fills.

REQUIREMENTS: Python 3.11+ (standard library only).

DESCRIPTION
    One benchmark run is one JSON document. It is the same shape for every
    benchmark, so the CLI, the comparison and the viewer read any benchmark
    without code of their own for it:

        {
          "format": "pill-mark-measurement",
          "schema_version": 1,
          "benchmark": "host_startup",          the script's name
          "title": "Host startup",
          "description": "...",
          "run_id": "host_startup_2026-11-28_23-41-07",
          "timestamp": "2026-11-28T23:41:07+01:00",
          "label": "before the loader change",  optional, from --label
          "parameters": {...},                  what the run was asked to do
          "git": {...}, "environment": {...},   where it ran (environment.py)
          "command": {...},                     argv, cwd, wall duration
          "notes": ["..."],
          "metrics": [
            {
              "id": "spawn_to_project_loop",
              "label": "Spawn to project loop",
              "group": "Startup",
              "unit": "ms",                     ns, us, ms, s, fps, count,
                                                percent, bytes, ratio
              "better": "lower",                lower, higher, or null for a
                                                value that is only reported
              "description": "...",
              "samples": [1234.0, ...],         one value per repetition
              "summary": {...}                  statistics.summarize(samples)
            }
          ],
          "breakdowns": [
            {
              "id": "startup_phases",
              "label": "Startup phases",
              "unit": "ms",
              "metric_ids": ["...", "..."],     consecutive phases, in order
              "total_metric_id": "..."          optional: the whole they add to
            }
          ],
          "attachments": {...}                  free-form extra data
        }

    A metric always keeps its raw samples: the summary is derived from them,
    and a comparison resamples them. A breakdown names metrics that happen one
    after another, so the viewer can lay their medians end to end.

--- SCRIPT ---
"""

# Standard library
import math
from typing import Any, Dict, List, Optional, Sequence

# Current package
from . import statistics

FORMAT_NAME = "pill-mark-measurement"
# Format names earlier runs were stored with; they still pass validation.
LEGACY_FORMAT_NAMES = ("pill-lab-measurement",)
SCHEMA_VERSION = 1

# The units a metric may carry. The viewer formats each one; an unknown unit
# would print as a bare number, so it is refused when the metric is declared.
UNITS = ("ns", "us", "ms", "s", "fps", "count", "percent", "bytes", "ratio")
# Which direction is an improvement. None marks a value that is reported
# beside the others (an entity count, a crate count) but never judged.
BETTER_DIRECTIONS = ("lower", "higher", None)


class MeasurementError(RuntimeError):
    """A benchmark recorded something the schema cannot hold."""


class MeasurementRecorder:
    """What one benchmark run measured, collected while it runs.

    A benchmark declares a metric once - or on its first sample - and then
    adds one sample per repetition. Metrics keep their declaration order,
    which is the order every report shows them in.
    """

    def __init__(self) -> None:
        self._metrics: Dict[str, Dict[str, Any]] = {}
        self._breakdowns: Dict[str, Dict[str, Any]] = {}
        self.parameters: Dict[str, Any] = {}
        self.notes: List[str] = []
        self.attachments: Dict[str, Any] = {}

    def metric(
        self,
        identifier: str,
        label: str,
        unit: str = "ms",
        better: Optional[str] = "lower",
        group: str = "",
        description: str = "",
    ) -> None:
        """Declares a metric; declaring one twice keeps the first declaration."""
        if identifier in self._metrics:
            return
        if unit not in UNITS:
            raise MeasurementError(f"metric {identifier!r} uses unknown unit {unit!r}")
        if better not in BETTER_DIRECTIONS:
            raise MeasurementError(f"metric {identifier!r} has unknown direction {better!r}")
        self._metrics[identifier] = {
            "id": identifier,
            "label": label,
            "group": group,
            "unit": unit,
            "better": better,
            "description": description,
            "samples": [],
        }

    def add_sample(self, identifier: str, value: float, **declaration: Any) -> None:
        """Adds one sample to a metric, declaring it first when `declaration` is given.

        The keyword arguments are `metric`'s, so a benchmark whose metrics are
        only known at run time (one per module it saw load) declares and fills
        each one in a single call.
        """
        if identifier not in self._metrics:
            if not declaration:
                raise MeasurementError(f"sample for undeclared metric {identifier!r}")
            self.metric(identifier, **declaration)
        if value is None or not math.isfinite(float(value)):
            raise MeasurementError(f"metric {identifier!r} got a non-finite sample {value!r}")
        self._metrics[identifier]["samples"].append(float(value))

    def breakdown(
        self,
        identifier: str,
        label: str,
        metric_identifiers: Sequence[str],
        unit: str = "ms",
        total_metric_identifier: Optional[str] = None,
        parent_metric_identifier: Optional[str] = None,
        description: str = "",
        tree: bool = False,
    ) -> None:
        """Declares a breakdown, or appends phases to an existing one.

        Phases already listed keep their place, so a benchmark that discovers
        its phases while it runs can call this once per phase it sees.

        A report nests the breakdown's phases under `parent_metric_identifier`,
        or under the total when there is one: a breakdown of one total's phases
        needs no parent, while a breakdown that re-splits a phase's span from
        the outside (`module loads` into its modules) names that phase.
        """
        existing = self._breakdowns.get(identifier)
        if existing is None:
            existing = {
                "id": identifier,
                "label": label,
                "unit": unit,
                "description": description,
                "metric_ids": [],
                "total_metric_id": total_metric_identifier,
                "parent_metric_id": parent_metric_identifier,
                "tree": tree,
            }
            self._breakdowns[identifier] = existing
        for metric_identifier in metric_identifiers:
            if metric_identifier not in existing["metric_ids"]:
                existing["metric_ids"].append(metric_identifier)
        if total_metric_identifier is not None:
            existing["total_metric_id"] = total_metric_identifier
        if parent_metric_identifier is not None:
            existing["parent_metric_id"] = parent_metric_identifier

    def parameter(self, name: str, value: Any) -> None:
        """Records one input of the run (repetitions, project, profile)."""
        self.parameters[name] = value

    def note(self, text: str) -> None:
        """Adds one sentence a reader of the run should know."""
        if text not in self.notes:
            self.notes.append(text)

    def attach(self, name: str, value: Any) -> None:
        """Stores free-form extra data under `attachments[name]`."""
        self.attachments[name] = value

    def sample_count(self) -> int:
        """How many samples the run recorded across every metric."""
        return sum(len(metric["samples"]) for metric in self._metrics.values())

    def metrics_document(self) -> List[Dict[str, Any]]:
        """The `metrics` list with each summary computed; metrics without samples are dropped."""
        documents = []
        for metric in self._metrics.values():
            if not metric["samples"]:
                continue
            document = dict(metric)
            document["samples"] = list(metric["samples"])
            document["summary"] = statistics.summarize(metric["samples"])
            documents.append(document)
        return documents

    def breakdowns_document(self, recorded_identifiers: Sequence[str]) -> List[Dict[str, Any]]:
        """The `breakdowns` list, keeping only the phases that recorded samples."""
        recorded = set(recorded_identifiers)
        documents = []
        for breakdown in self._breakdowns.values():
            phases = [identifier for identifier in breakdown["metric_ids"] if identifier in recorded]
            if not phases:
                continue
            document = dict(breakdown)
            document["metric_ids"] = phases
            if document.get("total_metric_id") not in recorded:
                document["total_metric_id"] = None
            documents.append(document)
        return documents


def validate_document(document: Any) -> List[str]:
    """Every reason `document` is not a measurement this version can read; empty when it is."""
    problems: List[str] = []
    if not isinstance(document, dict):
        return ["the file is not a JSON object"]
    if document.get("format") != FORMAT_NAME and document.get("format") not in LEGACY_FORMAT_NAMES:
        problems.append(f"format is {document.get('format')!r}, not {FORMAT_NAME!r}")
    version = document.get("schema_version")
    if not isinstance(version, int) or version > SCHEMA_VERSION:
        problems.append(f"schema_version {version!r} is newer than {SCHEMA_VERSION} or missing")
    for key in ("benchmark", "run_id", "timestamp"):
        if not isinstance(document.get(key), str) or not document.get(key):
            problems.append(f"{key} is missing")
    metrics = document.get("metrics")
    if not isinstance(metrics, list):
        problems.append("metrics is not a list")
        return problems
    # Every metric needs an id, a known unit and a list of samples.
    for position, metric in enumerate(metrics):
        if not isinstance(metric, dict) or not metric.get("id"):
            problems.append(f"metric {position} has no id")
            continue
        if metric.get("unit") not in UNITS:
            problems.append(f"metric {metric['id']!r} has unknown unit {metric.get('unit')!r}")
        if not isinstance(metric.get("samples"), list):
            problems.append(f"metric {metric['id']!r} has no samples list")
    return problems
