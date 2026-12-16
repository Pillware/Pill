"""
Catalog, trend, capture and option data for the PillMark viewer server.

REQUIREMENTS: Python 3.11+ (standard library only).

DESCRIPTION
    Builders and caches behind the viewer's read-only JSON API: benchmark
    discovery and runs, option introspection, measurement lookup, per-metric
    trends, capture file listings and viewer file versions. Every result is a
    plain document the HTTP server sends unchanged.

--- SCRIPT ---
"""

# Standard library
import argparse
import copy
import threading
from typing import Any, Dict, List, Optional, Sequence, Tuple

# Current package
from . import comparison, registry, storage
from .locations import (
    BENCHMARK_SCRIPT_GLOB,
    SCENARIOS_ROOT,
    VIEWER_ROOT,
    measurements_root,
    repository_relative,
)

# Capture file entries the live page's picker lists in one response.
MAXIMUM_CAPTURE_FILES = 200


def _script_signature() -> Tuple[Any, ...]:
    """The benchmark scripts' names, mtimes and sizes: the discovery cache key."""
    entries = []
    for path in sorted(SCENARIOS_ROOT.glob(BENCHMARK_SCRIPT_GLOB)):
        if path.name == "__init__.py":
            continue
        try:
            stat = path.stat()
        except OSError:
            continue
        entries.append((path.name, stat.st_mtime_ns, stat.st_size))
    return tuple(entries)


def _store_signature() -> Tuple[Any, ...]:
    """The measurement store root and its JSON files' mtimes and sizes."""
    root = measurements_root()
    entries = []
    if root.is_dir():
        for path in sorted(root.rglob("*.json")):
            try:
                stat = path.stat()
            except OSError:
                continue
            entries.append((str(path.relative_to(root)), stat.st_mtime_ns, stat.st_size))
    return (str(root), tuple(entries))


_CACHE_LOCK = threading.Lock()
_CATALOG_CACHE: Dict[Tuple[Any, ...], Dict[str, Any]] = {}
_TREND_CACHE: Dict[Tuple[Any, ...], Dict[str, Any]] = {}
_CAPTURE_CACHE: Dict[Tuple[Any, ...], Dict[str, Any]] = {}


def _cached(cache: Dict[Tuple[Any, ...], Dict[str, Any]], key: Tuple[Any, ...], compute: Any) -> Dict[str, Any]:
    """Returns a cached document copy, computing and storing it when absent."""
    with _CACHE_LOCK:
        cached = cache.get(key)
    if cached is not None:
        return copy.deepcopy(cached)
    value = compute()
    with _CACHE_LOCK:
        if len(cache) >= 32:
            cache.clear()
        cache[key] = value
    return copy.deepcopy(value)


def _argument_kind(action: argparse.Action) -> str:
    """The JSON-facing kind of one argparse option."""
    if isinstance(action, (argparse._StoreTrueAction, argparse._StoreFalseAction)):
        return "flag"
    if isinstance(action, argparse._AppendAction):
        return "multiple"
    if action.choices:
        return "choice"
    if action.type is int:
        return "integer"
    if action.type is float:
        return "number"
    return "string"


def benchmark_options(definition: Any) -> List[Dict[str, Any]]:
    """The argparse options a benchmark's `add_arguments` declares."""
    parser = argparse.ArgumentParser(add_help=False, prog=f"{definition.name}.py")
    try:
        definition.add_arguments(parser)
    except Exception:  # noqa: BLE001 - an option parser problem must not hide the benchmark
        return []
    options: List[Dict[str, Any]] = []
    for action in parser._actions:
        if isinstance(action, argparse._HelpAction) or not action.option_strings:
            continue
        default = action.default
        if not isinstance(default, (str, int, float, bool, type(None))):
            default = None
        choices = [str(choice) for choice in action.choices] if action.choices else []
        options.append(
            {
                "name": action.option_strings[0],
                "dest": action.dest,
                "kind": _argument_kind(action),
                "default": default,
                "choices": choices,
                "help": action.help or "",
            }
        )
    return options


def _benchmark_aliases(benchmark: str) -> List[str]:
    """The benchmark name plus the former names its definition absorbed."""
    definitions, _ = registry.discover()
    definition = definitions.get(benchmark)
    if definition is None:
        return [benchmark]
    return [benchmark, *[name for name in definition.former_names if name != benchmark]]


def _load_measurement(benchmark: str, run_identifier: str) -> Dict[str, Any]:
    """Loads a stored run, falling back to the benchmark's former names."""
    last_error: Optional[storage.StorageError] = None
    for alias in _benchmark_aliases(benchmark):
        try:
            return storage.load_measurement(alias, run_identifier)
        except storage.StorageError as error:
            last_error = error
    raise last_error or storage.StorageError(f"no stored run {run_identifier!r} for benchmark {benchmark!r}")


def _build_catalog() -> Dict[str, Any]:
    definitions, script_problems = registry.discover()
    runs, file_problems = storage.list_runs()
    former_to_current = {
        former: name for name, definition in definitions.items() for former in definition.former_names
    }
    names = list(definitions) + sorted(
        name for name in runs if name not in definitions and name not in former_to_current
    )
    benchmarks = []
    # One entry per benchmark that has a script, stored runs, or both.
    for name in names:
        definition = definitions.get(name)
        aliases = [name] + list(definition.former_names) if definition else [name]
        entries = []
        for alias in aliases:
            for entry in runs.get(alias, []):
                merged = dict(entry)
                merged["benchmark"] = name
                merged["storage_benchmark"] = alias
                entries.append(merged)
        entries.sort(key=lambda entry: (entry.get("timestamp", ""), entry.get("run_id", "")), reverse=True)
        benchmarks.append(
            {
                "name": name,
                "title": definition.title if definition else (entries[0]["title"] if entries else name),
                "description": definition.description if definition else "",
                "has_script": definition is not None,
                "default_repetitions": definition.default_repetitions if definition else None,
                "example_usage": list(definition.example_usage) if definition else [],
                "former_names": list(definition.former_names) if definition else [],
                "options": benchmark_options(definition) if definition else [],
                "runs": entries,
            }
        )
    return {
        "benchmarks": benchmarks,
        "problems": script_problems + file_problems,
        "measurements_root": repository_relative(measurements_root()),
        "rules": {
            "noise_threshold": comparison.NOISE_THRESHOLD,
            "significance_level": comparison.SIGNIFICANCE_LEVEL,
            "minimum_samples": comparison.MINIMUM_SAMPLES,
            "absolute_floors": dict(comparison.ABSOLUTE_CHANGE_FLOORS),
        },
    }


def catalog() -> Dict[str, Any]:
    """The viewer's start-up document: every benchmark, its runs and any problem."""
    return _cached(_CATALOG_CACHE, (_script_signature(), _store_signature()), _build_catalog)


def _build_trend(benchmark: str) -> Dict[str, Any]:
    entries = []
    for alias in _benchmark_aliases(benchmark):
        runs, _ = storage.list_runs(alias)
        entries.extend((alias, entry) for entry in runs.get(alias, []))
    entries.sort(key=lambda pair: (pair[1].get("timestamp", ""), pair[1].get("run_id", "")), reverse=True)
    entries = list(reversed(entries))
    metrics: Dict[str, Dict[str, Any]] = {}
    # Walk the runs in time order and append each metric's point.
    for alias, entry in entries:
        document = storage.load_measurement(alias, entry["run_id"])
        for metric in document.get("metrics", []):
            summary = metric.get("summary") or {}
            record = metrics.setdefault(
                metric["id"],
                {
                    "id": metric["id"],
                    "label": metric.get("label", metric["id"]),
                    "group": metric.get("group", ""),
                    "unit": metric.get("unit", ""),
                    "better": metric.get("better"),
                    "points": [],
                },
            )
            record["points"].append(
                {
                    "run_id": entry["run_id"],
                    "timestamp": entry["timestamp"],
                    "label": entry["label"],
                    "git_commit_short": entry["git_commit_short"],
                    "git_dirty": entry["git_dirty"],
                    "median": summary.get("median"),
                    "confidence_low": summary.get("confidence_low"),
                    "confidence_high": summary.get("confidence_high"),
                    "count": summary.get("count", 0),
                }
            )
    return {
        "benchmark": benchmark,
        "run_ids": [entry["run_id"] for _, entry in entries],
        "metrics": list(metrics.values()),
    }


def trend(benchmark: str) -> Dict[str, Any]:
    """Every metric's median and interval per stored run, oldest run first."""
    return _cached(
        _TREND_CACHE,
        (benchmark, _script_signature(), _store_signature()),
        lambda: _build_trend(benchmark),
    )


def _build_capture_files(benchmark: Optional[str]) -> Dict[str, Any]:
    all_runs, _ = storage.list_runs()
    aliases = set(_benchmark_aliases(benchmark)) if benchmark else None
    pairs = []
    for folder, entries in all_runs.items():
        if aliases is not None and folder not in aliases:
            continue
        for entry in entries:
            pairs.append((folder, entry))
    pairs.sort(key=lambda pair: (pair[1].get("timestamp", ""), pair[1].get("run_id", "")), reverse=True)
    captures = []
    problems: List[Dict[str, str]] = []
    file_count = 0
    for folder, entry in pairs:
        if file_count >= MAXIMUM_CAPTURE_FILES:
            break
        try:
            document = storage.load_measurement(folder, entry["run_id"])
        except (storage.StorageError, OSError, ValueError) as error:
            problems.append({"file": repository_relative(storage.measurement_path(folder, entry["run_id"])), "reason": str(error)})
            continue
        capture = (document.get("attachments") or {}).get("capture") or {}
        names = capture.get("files") or []
        if not names:
            continue
        run_folder = storage.measurement_path(folder, entry["run_id"]).parent / entry["run_id"]
        files = []
        for name in names:
            if file_count >= MAXIMUM_CAPTURE_FILES:
                break
            path = run_folder / str(name)
            if path.is_file():
                files.append({"name": str(name), "path": repository_relative(path)})
                file_count += 1
        if files:
            captures.append(
                {
                    "benchmark": folder,
                    "run_id": entry["run_id"],
                    "title": entry.get("title", ""),
                    "label": entry.get("label", ""),
                    "timestamp": entry.get("timestamp", ""),
                    "files": files,
                }
            )
    return {"captures": captures, "problems": problems}


def capture_files(benchmark: Optional[str] = None) -> Dict[str, Any]:
    """Capture files listed from stored runs' `attachments.capture.files`."""
    return _cached(
        _CAPTURE_CACHE,
        (benchmark or "", _script_signature(), _store_signature()),
        lambda: _build_capture_files(benchmark),
    )


def viewer_versions(static_files: Sequence[str] = ()) -> Dict[str, int]:
    """Each viewer file's modification time in nanoseconds, for the page's live reload."""
    versions: Dict[str, int] = {}
    for name in static_files:
        path = VIEWER_ROOT / name
        if path.is_file():
            versions[name] = path.stat().st_mtime_ns
    return versions
