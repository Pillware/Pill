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
    is gitignored: timings are machine-specific. `PILL_LAB_MEASUREMENTS` points
    it elsewhere (a scratch directory for a trial run, a shared drive).

--- SCRIPT ---
"""

# Standard library
import os
import sys
from pathlib import Path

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

# The environment variable that moves the measurement store.
MEASUREMENTS_ENVIRONMENT_VARIABLE = "PILL_LAB_MEASUREMENTS"
DEFAULT_MEASUREMENTS_ROOT = BENCHMARKS_ROOT / "measurements"

# The shared `core` package lives in `devops/`; benchmarks import it for the
# host postures and the project catalogue, exactly as the suites do.
if str(DEVOPS_ROOT) not in sys.path:
    sys.path.insert(0, str(DEVOPS_ROOT))


def measurements_root() -> Path:
    """The directory measurements are stored in, honouring the override."""
    override = os.environ.get(MEASUREMENTS_ENVIRONMENT_VARIABLE, "").strip()
    if override:
        return Path(override).expanduser().resolve()
    return DEFAULT_MEASUREMENTS_ROOT


def repository_relative(path: Path) -> str:
    """`path` relative to the repository root with forward slashes, when inside it."""
    try:
        return Path(path).resolve().relative_to(REPOSITORY_ROOT).as_posix()
    except ValueError:
        return str(path)
