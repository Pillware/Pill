"""
Finding the benchmark scripts by their file name.

REQUIREMENTS: Python 3.11+ (standard library only).

DESCRIPTION
    A benchmark is any `devops/benchmarks/scenarios/<name>.py` that defines a
    module-level `DEFINITION` (a `runner.BenchmarkDefinition`); the file name
    is the benchmark's name. The CLI's `run` command and the viewer's benchmark
    list both come from this discovery, so adding a file adds a benchmark
    everywhere and no list needs an edit.

    A script that fails to import is reported with its error instead of
    hiding the others.

--- SCRIPT ---
"""

# Standard library
import importlib.util
import traceback
from pathlib import Path
from types import ModuleType
from typing import Dict, List, Tuple

# Current package
from .locations import BENCHMARK_SCRIPT_GLOB, SCENARIOS_ROOT
from .runner import BenchmarkDefinition

# Modules already imported, by path, so a long-lived server imports each once.
_LOADED_MODULES: Dict[str, ModuleType] = {}


def _load_script(path: Path) -> ModuleType:
    """Imports one benchmark script as a module named after its file."""
    key = str(path)
    if key in _LOADED_MODULES:
        return _LOADED_MODULES[key]
    specification = importlib.util.spec_from_file_location(f"pill_mark_{path.stem}", path)
    if specification is None or specification.loader is None:
        raise ImportError(f"cannot import {path}")
    module = importlib.util.module_from_spec(specification)
    specification.loader.exec_module(module)
    _LOADED_MODULES[key] = module
    return module


def discover() -> Tuple[Dict[str, BenchmarkDefinition], List[Dict[str, str]]]:
    """Every benchmark definition by name, plus the scripts that could not be loaded."""
    definitions: Dict[str, BenchmarkDefinition] = {}
    problems: List[Dict[str, str]] = []
    # Each matching script is imported and must expose `DEFINITION`; a package
    # marker is not a scenario.
    for path in sorted(SCENARIOS_ROOT.glob(BENCHMARK_SCRIPT_GLOB)):
        if path.name == "__init__.py":
            continue
        try:
            module = _load_script(path)
        except Exception:  # noqa: BLE001 - any import failure is reported, not raised
            problems.append({"file": path.name, "reason": traceback.format_exc(limit=3)})
            continue
        definition = getattr(module, "DEFINITION", None)
        if not isinstance(definition, BenchmarkDefinition):
            problems.append({"file": path.name, "reason": "defines no DEFINITION = BenchmarkDefinition(...)"})
            continue
        expected_name = path.stem
        if definition.name != expected_name:
            problems.append(
                {"file": path.name, "reason": f"DEFINITION.name is {definition.name!r}, expected {expected_name!r}"}
            )
            continue
        definitions[definition.name] = definition
    return definitions, problems
