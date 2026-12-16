"""
Writing, listing and selecting stored PillMark measurements.

REQUIREMENTS: Python 3.11+ (standard library only).

DESCRIPTION
    The store is a plain directory tree, one folder per benchmark and one file
    per run, never overwritten:

        measurements/
          host_startup/
            host_startup_2026-11-28_23-41-07.json
            host_startup_2026-11-29_09-12-55.json
          hot_reload/
            ...

    There is no index file: every listing reads the tree, so deleting a file
    removes the run everywhere and nothing can drift. Parsed documents are
    cached by path and modification time, which keeps the viewer's repeated
    listings cheap.

    A run is selected with the vocabulary the CLI and the viewer share:
    `latest` (or `newest`), `previous` (or `prev`), a zero-based index with
    the newest run at 0, or any unique part of a run id or label.

--- SCRIPT ---
"""

# Standard library
import json
import os
import re
import threading
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple

# Current package
from .locations import measurements_root, repository_relative
from .measurement import validate_document

# A benchmark name and a run id: lowercase words, digits, underscores and the
# timestamp's dashes. Everything that becomes a path goes through these, so a
# request can never name a file outside the store.
BENCHMARK_NAME_PATTERN = re.compile(r"^[a-z][a-z0-9_]*$")
RUN_IDENTIFIER_PATTERN = re.compile(r"^[a-z][a-z0-9_]*_\d{4}-\d{2}-\d{2}_\d{2}-\d{2}-\d{2}(_\d+)?$")


class StorageError(RuntimeError):
    """A run could not be found, selected or written."""


# Parsed documents keyed by path, with the modification time they were read at.
_DOCUMENT_CACHE: Dict[str, Tuple[int, Any]] = {}
_DOCUMENT_CACHE_LOCK = threading.Lock()


def benchmark_directory(benchmark: str) -> Path:
    """The folder holding one benchmark's runs."""
    if not BENCHMARK_NAME_PATTERN.match(benchmark):
        raise StorageError(f"{benchmark!r} is not a benchmark name")
    return measurements_root() / benchmark


def measurement_path(benchmark: str, run_identifier: str) -> Path:
    """The file one run is stored in."""
    if not RUN_IDENTIFIER_PATTERN.match(run_identifier):
        raise StorageError(f"{run_identifier!r} is not a run id")
    return benchmark_directory(benchmark) / f"{run_identifier}.json"


def write_measurement(document: Dict[str, Any]) -> Path:
    """Stores `document` under its run id and returns the file.

    A run id that already exists - two runs started within one second - gets
    a numeric suffix, so nothing is ever overwritten. The file is written to a
    temporary name and renamed, so a reader never sees half a document.
    """
    benchmark = document["benchmark"]
    run_identifier = document["run_id"]
    path = measurement_path(benchmark, run_identifier)
    suffix = 2
    # Find the first free name for this second.
    while path.exists():
        document["run_id"] = f"{run_identifier}_{suffix}"
        path = measurement_path(benchmark, document["run_id"])
        suffix += 1
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary_path = path.with_suffix(".json.partial")
    temporary_path.write_text(json.dumps(document, indent=1) + "\n", encoding="utf-8")
    os.replace(temporary_path, path)
    return path


def read_document(path: Path) -> Any:
    """The parsed JSON at `path`, from the cache when the file has not changed."""
    key = str(path)
    modification_time = path.stat().st_mtime_ns
    with _DOCUMENT_CACHE_LOCK:
        cached = _DOCUMENT_CACHE.get(key)
        if cached is not None and cached[0] == modification_time:
            return cached[1]
    document = json.loads(path.read_text(encoding="utf-8"))
    with _DOCUMENT_CACHE_LOCK:
        _DOCUMENT_CACHE[key] = (modification_time, document)
    return document


def _headline(document: Dict[str, Any]) -> Optional[Dict[str, Any]]:
    """The first judged metric's median: the one number a run list shows."""
    for metric in document.get("metrics", []):
        summary = metric.get("summary") or {}
        if metric.get("better") is not None and "median" in summary:
            return {
                "id": metric["id"],
                "label": metric.get("label", metric["id"]),
                "unit": metric.get("unit", ""),
                "median": summary["median"],
            }
    return None


def run_summary(document: Dict[str, Any], path: Path) -> Dict[str, Any]:
    """The listing entry for one stored run."""
    git = document.get("git") or {}
    metrics = document.get("metrics") or []
    return {
        "run_id": document["run_id"],
        "benchmark": document["benchmark"],
        "title": document.get("title", document["benchmark"]),
        "timestamp": document.get("timestamp", ""),
        "label": document.get("label", ""),
        "git_commit_short": git.get("commit_short", ""),
        "git_branch": git.get("branch", ""),
        "git_dirty": bool(git.get("dirty")),
        "git_subject": git.get("subject", ""),
        "parameters": document.get("parameters") or {},
        "metric_count": len(metrics),
        "sample_count": sum(len(metric.get("samples") or []) for metric in metrics),
        "duration_seconds": (document.get("command") or {}).get("duration_seconds"),
        "headline": _headline(document),
        "file": repository_relative(path),
    }


def list_runs(benchmark: Optional[str] = None) -> Tuple[Dict[str, List[Dict[str, Any]]], List[Dict[str, str]]]:
    """Every stored run by benchmark, newest first, plus the files that could not be read.

    The second list names each unreadable file and why, so a broken file is
    reported rather than silently missing from the history.
    """
    root = measurements_root()
    runs: Dict[str, List[Dict[str, Any]]] = {}
    problems: List[Dict[str, str]] = []
    if not root.is_dir():
        return runs, problems
    directories = [benchmark_directory(benchmark)] if benchmark else sorted(
        path for path in root.iterdir() if path.is_dir() and BENCHMARK_NAME_PATTERN.match(path.name)
    )
    # Read every run file of every selected benchmark folder.
    for directory in directories:
        if not directory.is_dir():
            continue
        entries: List[Dict[str, Any]] = []
        for path in sorted(directory.glob("*.json")):
            try:
                document = read_document(path)
            except (OSError, ValueError) as error:
                problems.append({"file": repository_relative(path), "reason": str(error)})
                continue
            reasons = validate_document(document)
            if reasons:
                problems.append({"file": repository_relative(path), "reason": "; ".join(reasons)})
                continue
            entries.append(run_summary(document, path))
        entries.sort(key=lambda entry: (entry["timestamp"], entry["run_id"]), reverse=True)
        if entries:
            runs[directory.name] = entries
    return runs, problems


def load_measurement(benchmark: str, run_identifier: str) -> Dict[str, Any]:
    """The full document of one run."""
    path = measurement_path(benchmark, run_identifier)
    if not path.is_file():
        raise StorageError(f"no stored run {run_identifier!r} for benchmark {benchmark!r}")
    return read_document(path)


def select_run(entries: List[Dict[str, Any]], selector: str) -> Dict[str, Any]:
    """The run `selector` names among `entries` (newest first)."""
    if not entries:
        raise StorageError("there are no stored runs to select from")
    normalized = selector.strip().lower()
    if normalized in ("latest", "newest", "last"):
        return entries[0]
    if normalized in ("previous", "prev"):
        if len(entries) < 2:
            raise StorageError("'previous' needs at least two stored runs")
        return entries[1]
    if normalized.isdigit():
        index = int(normalized)
        if index >= len(entries):
            raise StorageError(f"index {index} is past the {len(entries)} stored runs")
        return entries[index]
    # An exact run id wins over a substring match.
    for entry in entries:
        if entry["run_id"] == selector:
            return entry
    matches = [
        entry
        for entry in entries
        if normalized in entry["run_id"].lower() or (normalized and normalized in entry["label"].lower())
    ]
    if len(matches) == 1:
        return matches[0]
    if not matches:
        raise StorageError(f"no stored run matches {selector!r}")
    names = ", ".join(entry["run_id"] for entry in matches[:5])
    raise StorageError(f"{selector!r} matches {len(matches)} runs ({names}); be more specific")
