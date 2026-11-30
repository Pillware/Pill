"""
The directories the Pill Lab benchmarks read and write.

REQUIREMENTS: Python 3.8+ (standard library only).

DESCRIPTION
    Every path is derived from this file's own location, so a benchmark, the
    CLI and the viewer server run from any working directory. Importing this
    module also puts `devops/` on `sys.path`, which is what lets a benchmark
    reach the shared `core` package (host postures, project paths, the host
    lock) the functional suites use.

    The measurement store defaults to `devops/benchmarks/measurements/`, which
    is gitignored: timings are machine-specific. `--measurements-dir <folder>`,
    which every Pill Lab command takes, points one process at another store (a
    scratch folder for a trial run, a shared drive); the command calls
    `use_measurements_root` with it before it reads or writes anything.

--- SCRIPT ---
"""

# Standard library
import sys
from pathlib import Path
from typing import Optional

# devops/benchmarks/benchmark_framework/locations.py -> devops/benchmarks
BENCHMARKS_ROOT = Path(__file__).resolve().parent.parent
DEVOPS_ROOT = BENCHMARKS_ROOT.parent
REPOSITORY_ROOT = DEVOPS_ROOT.parent
MODULES_ROOT = REPOSITORY_ROOT / "modules"
VIEWER_ROOT = BENCHMARKS_ROOT / "viewer"
CLI_SCRIPT = BENCHMARKS_ROOT / "pill_lab.py"

# The file name every benchmark script carries, which is how the CLI and the
# viewer find them: adding `bench_<name>.py` adds a benchmark.
BENCHMARK_SCRIPT_GLOB = "bench_*.py"

# Scratch space a benchmark may write while it runs (an editor sandbox, a
# command file); under the gitignored `local/` tree, never part of a result.
SCRATCH_ROOT = REPOSITORY_ROOT / "local" / "pill_lab"

# The measurement store, and the option every command takes to move it.
DEFAULT_MEASUREMENTS_ROOT = BENCHMARKS_ROOT / "measurements"
MEASUREMENTS_DIRECTORY_OPTION = "--measurements-dir"
# The store this process uses when a command named one; None means the default.
_measurements_root_override: Optional[Path] = None

# The shared `core` package lives in `devops/`; benchmarks import it for the
# host postures and the project catalogue, exactly as the suites do.
if str(DEVOPS_ROOT) not in sys.path:
    sys.path.insert(0, str(DEVOPS_ROOT))


def use_measurements_root(directory: Optional[str]) -> None:
    """Points this process's measurement store at `directory`; None restores the default.

    A relative path is taken from the working directory, like any path on a
    command line.
    """
    global _measurements_root_override
    _measurements_root_override = Path(directory).expanduser().resolve() if directory else None


def measurements_root() -> Path:
    """The directory measurements are stored in: the one a command named, or the default."""
    return _measurements_root_override or DEFAULT_MEASUREMENTS_ROOT


def measurements_root_is_default() -> bool:
    """Whether no command moved the store, so a child process needs no option to find it."""
    return _measurements_root_override is None


def repository_relative(path: Path) -> str:
    """`path` relative to the repository root with forward slashes, when inside it."""
    try:
        return Path(path).resolve().relative_to(REPOSITORY_ROOT).as_posix()
    except ValueError:
        return str(path)
