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
from pathlib import Path
from typing import Any, Dict, List, Optional, Sequence, Tuple

# Current package
from . import comparison, registry, storage
from .locations import (
    BENCHMARK_PROJECTS_ROOT,
    BENCHMARK_SCRIPT_GLOB,
    REPOSITORY_ROOT,
    SCENARIOS_ROOT,
    VIEWER_ROOT,
    measurements_root,
    repository_relative,
)

# Capture file entries the live page's picker lists in one response.
MAXIMUM_CAPTURE_FILES = 200
# Whole-file captures the live page loads in one piece.
MAXIMUM_WHOLE_FILE_BYTES = 64 * 1024 * 1024
WHOLE_FILE_BUDGET_LABEL = "64 MiB"
# Paths the server remembers from opens by path, newest first.
MAXIMUM_OPENED_CAPTURE_FILES = 20


class CaptureFileError(RuntimeError):
    """A whole-file capture read failed before its text was served."""


class CaptureFileNotFound(CaptureFileError):
    """No capture file exists at the requested path."""


class CaptureFileTooLarge(CaptureFileError):
    """A capture file exceeds the whole-file budget."""

    def __init__(self, size_bytes: int, limit_bytes: int) -> None:
        self.size_bytes = size_bytes
        self.limit_bytes = limit_bytes
        super().__init__(
            f"the capture is {_byte_size_text(size_bytes)}; the whole-file view loads up to "
            f"{_byte_budget_label(limit_bytes)}"
        )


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


_OPENED_CAPTURE_LOCK = threading.Lock()
_OPENED_CAPTURE_FILES: List[Dict[str, str]] = []
_SKIPPED_PROJECT_DIRECTORIES = {"target", "build", ".git", "node_modules"}


def _byte_size_text(size_bytes: int) -> str:
    """A short human size for a capture-file message."""
    if size_bytes < 1024:
        return f"{size_bytes} bytes"
    if size_bytes < 1024 * 1024:
        return f"{size_bytes / 1024:.1f} KiB"
    return f"{size_bytes / (1024 * 1024):.1f} MiB"


def _byte_budget_label(limit_bytes: int) -> str:
    """The budget text named in whole-file refusals."""
    if limit_bytes == MAXIMUM_WHOLE_FILE_BYTES and limit_bytes % (1024 * 1024) == 0:
        return WHOLE_FILE_BUDGET_LABEL
    if limit_bytes % (1024 * 1024) == 0:
        return f"{limit_bytes // (1024 * 1024)} MiB"
    if limit_bytes % 1024 == 0:
        return f"{limit_bytes // 1024} KiB"
    return f"{limit_bytes} bytes"


def _project_capture_paths() -> List[Path]:
    """Capture files found under the benchmark projects tree, in path order."""
    if not BENCHMARK_PROJECTS_ROOT.is_dir():
        return []
    found: List[Path] = []
    for path in sorted(BENCHMARK_PROJECTS_ROOT.rglob("*.jsonl")):
        relative_parts = path.relative_to(BENCHMARK_PROJECTS_ROOT).parts
        if any(part in _SKIPPED_PROJECT_DIRECTORIES for part in relative_parts[:-1]):
            continue
        if path.is_file():
            found.append(path)
        if len(found) >= MAXIMUM_CAPTURE_FILES:
            break
    return found


def _capture_sources_signature() -> Tuple[Any, ...]:
    """The project capture files and remembered opened paths: the capture-list key."""
    project_entries = []
    for path in _project_capture_paths():
        try:
            stat = path.stat()
        except OSError:
            continue
        project_entries.append((repository_relative(path), stat.st_mtime_ns, stat.st_size))
    with _OPENED_CAPTURE_LOCK:
        opened = tuple(item["path"] for item in _OPENED_CAPTURE_FILES)
    return (tuple(project_entries), opened)


def remember_opened_capture(path: Path) -> None:
    """Records a capture path the server opened, newest first, without duplicates."""
    relative = repository_relative(path)
    entry = {"name": Path(relative).name, "path": relative, "source": "opened"}
    with _OPENED_CAPTURE_LOCK:
        _OPENED_CAPTURE_FILES[:] = [item for item in _OPENED_CAPTURE_FILES if item["path"] != relative]
        _OPENED_CAPTURE_FILES.insert(0, entry)
        del _OPENED_CAPTURE_FILES[MAXIMUM_OPENED_CAPTURE_FILES:]


def clear_opened_capture_files() -> None:
    """Forgets every path opened by path (used by the self-tests)."""
    with _OPENED_CAPTURE_LOCK:
        _OPENED_CAPTURE_FILES.clear()


def opened_capture_files() -> List[Dict[str, str]]:
    """The capture paths opened by path so far, newest first."""
    with _OPENED_CAPTURE_LOCK:
        return [dict(item) for item in _OPENED_CAPTURE_FILES]


def resolve_capture_path(path_value: Any) -> Path:
    """Resolves a page-supplied capture path from the repository root when relative."""
    path = Path(str(path_value)).expanduser()
    return path.resolve() if path.is_absolute() else (REPOSITORY_ROOT / path).resolve()


def read_capture_file(path_value: Any, limit_bytes: Optional[int] = None) -> Dict[str, Any]:
    """Reads one whole capture file under the configured whole-file budget.

    Raises `CaptureFileNotFound` when the path is not a file, and
    `CaptureFileTooLarge` naming the budget when it is larger than the limit.
    A successfully read path joins the opened-file list.
    """
    path = resolve_capture_path(path_value)
    if not path.is_file():
        raise CaptureFileNotFound(f"no capture file at {path_value}")
    size_bytes = path.stat().st_size
    limit = MAXIMUM_WHOLE_FILE_BYTES if limit_bytes is None else limit_bytes
    if size_bytes > limit:
        raise CaptureFileTooLarge(size_bytes, limit)
    text = path.read_text(encoding="utf-8", errors="replace")
    remember_opened_capture(path)
    return {
        "path": repository_relative(path),
        "name": path.name,
        "size": size_bytes,
        "limit": limit,
        "text": text,
    }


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
    flat_files: List[Dict[str, Any]] = []
    seen_paths = set()

    def add_flat(entry: Dict[str, Any]) -> None:
        if entry["path"] in seen_paths:
            return
        seen_paths.add(entry["path"])
        flat_files.append(entry)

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
                relative = repository_relative(path)
                files.append({"name": str(name), "path": relative})
                add_flat(
                    {
                        "name": str(name),
                        "path": relative,
                        "source": "run",
                        "benchmark": folder,
                        "run_id": entry["run_id"],
                        "title": entry.get("title", ""),
                        "label": entry.get("label", ""),
                        "timestamp": entry.get("timestamp", ""),
                    }
                )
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
    for path in _project_capture_paths():
        if file_count >= MAXIMUM_CAPTURE_FILES:
            break
        add_flat({"name": path.name, "path": repository_relative(path), "source": "project"})
        file_count += 1
    for opened in opened_capture_files():
        if file_count >= MAXIMUM_CAPTURE_FILES:
            break
        if not resolve_capture_path(opened["path"]).is_file():
            continue
        add_flat(dict(opened))
        file_count += 1
    return {"captures": captures, "files": flat_files, "problems": problems}


def capture_files(benchmark: Optional[str] = None) -> Dict[str, Any]:
    """Capture and trace files from stored runs, project folders and opened paths."""
    return _cached(
        _CAPTURE_CACHE,
        (benchmark or "", _script_signature(), _store_signature(), _capture_sources_signature()),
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
