"""
Building and launching the host and the editor for a benchmark.

REQUIREMENTS: Python 3.11+ and PyYAML (for the shipping bundle generator); the Rust toolchain on PATH.

DESCRIPTION
    The host-driving benchmarks share the functional suites' discipline,
    because they drive the same shared `modules/target` and the same test
    projects:

      * `exclusive_host()` takes the machine-global host lock from
        `core.suite_common` (waiting for a running suite or benchmark) and
        clears stray hosts and editors, so two runs never fight over the
        shared DLLs or kill each other's process;
      * `build_package()` builds the binary a benchmark launches right before
        it launches it, so the images beside it all come from one build - a
        narrower build in between re-splits the shared DLLs and the launch
        fails with `0xC0000139`;
      * `host_environment()` names the project and, for the measurements
        that must not be disturbed by background work, turns the three hot
        reload watchers off.

--- SCRIPT ---
"""

# Standard library
import contextlib
import os
import subprocess
import sys
import time
from pathlib import Path
from typing import Dict, Iterator, Optional, Sequence

# Current package
from .locations import MODULES_ROOT, REPOSITORY_ROOT, repository_relative
from .processes import BenchmarkFailure

# The cargo profile directory each profile name builds into.
PROFILE_DIRECTORIES = {"dev": "debug", "release": "release"}
# The workspace's optimized development profile: hot reload at full speed.
OPTIMIZED_DEVELOPMENT_PROFILE = "development-optimized"
# The cargo profiles a shipping build can use. Both are release profiles: the
# development host is a development tool and never ships, and a release build
# cannot host hot reload (fat LTO refuses `-C prefer-dynamic`).
SHIPPING_PROFILES = ("release", "release-fast")
# The commands a shipping build runs: `pill.py build` regenerates the bundle
# from the project and clears the RUSTFLAGS the release profile cannot use, and
# the generator puts the committed stub back afterwards.
PILL = REPOSITORY_ROOT / "devops" / "tools" / "pill.py"
SHIPPING_GENERATOR = REPOSITORY_ROOT / "devops" / "tools" / "generate_shipping_bundle.py"
DEFAULT_BUILD_TIMEOUT_SECONDS = 3600.0

# The three startup switches that decide which watchers a host starts; all
# off means no background thread polls the disk while a frame is measured.
QUIET_HOST_SWITCHES = {
    "PILL__HOST__HOT_RELOADING": "0",
    "PILL__HOST__FUNCTION_HOT_PATCHING": "0",
    "PILL__HOST__ASSETS_HOT_RELOADING": "0",
}


def executable_suffix() -> str:
    """`.exe` on Windows, nothing elsewhere."""
    return ".exe" if os.name == "nt" else ""


def cargo_binary(package: str, profile: str = "dev") -> Path:
    """Where `cargo build -p <package> --profile <profile>` writes its executable."""
    directory = PROFILE_DIRECTORIES.get(profile, profile)
    return MODULES_ROOT / "target" / directory / f"{package}{executable_suffix()}"


def resolve_project(project: str) -> Path:
    """The project directory `project` names (relative to the repository root, or absolute)."""
    candidate = Path(project)
    if not candidate.is_absolute():
        candidate = REPOSITORY_ROOT / candidate
    candidate = candidate.resolve()
    if not (candidate / "project_settings.yaml").is_file():
        raise BenchmarkFailure(f"{project} is not a project directory (no project_settings.yaml)")
    return candidate


def host_environment(
    project_root: Path,
    quiet: bool = False,
    extra: Optional[Dict[str, str]] = None,
) -> Dict[str, str]:
    """The environment a host or editor launch gets: the project, plus `extra`.

    `quiet` turns the hot reload watchers off for a measurement that only
    watches the frame loop.
    """
    environment = dict(os.environ)
    environment["PROJECT_PATH"] = str(project_root)
    if quiet:
        environment.update(QUIET_HOST_SWITCHES)
    environment.update(extra or {})
    return environment


@contextlib.contextmanager
def exclusive_host(clear_stray_hosts: bool = True) -> Iterator[None]:
    """Holds the host lock for the block, with stray hosts and editors cleared first.

    A benchmark that launches no host or editor (a shipping build) passes
    `clear_stray_hosts=False`: it still waits its turn behind a suite, but
    leaves the editors a person has open alone.
    """
    from core.suite_common import ensure_host_lock, kill_stale_hosts, release_host_lock

    ensure_host_lock()
    if clear_stray_hosts:
        kill_stale_hosts()
    try:
        yield
    finally:
        release_host_lock()


def run_cargo(
    arguments: Sequence[str],
    description: str,
    timeout_seconds: float = DEFAULT_BUILD_TIMEOUT_SECONDS,
    environment: Optional[Dict[str, str]] = None,
    echo: bool = False,
) -> float:
    """Runs `cargo <arguments>` in `modules/`; returns its wall time in milliseconds.

    Raises `BenchmarkFailure` with the end of cargo's output when it fails.
    """
    command = ["cargo", *arguments]
    print(f"  [BUILD] {description}: {' '.join(command)}", flush=True)
    started = time.perf_counter()
    try:
        completed = subprocess.run(
            command,
            cwd=str(MODULES_ROOT),
            env=environment,
            capture_output=not echo,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=timeout_seconds,
        )
    except subprocess.TimeoutExpired as error:
        raise BenchmarkFailure(f"{description} timed out after {timeout_seconds:.0f} s") from error
    except OSError as error:
        raise BenchmarkFailure(f"cannot run cargo: {error}") from error
    elapsed_milliseconds = (time.perf_counter() - started) * 1000.0
    if completed.returncode != 0:
        tail = (completed.stderr or "")[-3000:] if not echo else ""
        raise BenchmarkFailure(f"{description} failed (exit {completed.returncode})\n{tail}")
    print(f"  [BUILD] done in {elapsed_milliseconds / 1000.0:.1f} s", flush=True)
    return elapsed_milliseconds


def build_package(
    package: str,
    feature_arguments: Sequence[str] = (),
    profile: str = "dev",
    timeout_seconds: float = DEFAULT_BUILD_TIMEOUT_SECONDS,
    echo: bool = False,
) -> Path:
    """Builds `package` in `profile` and returns the executable it produced."""
    arguments = ["build", "-p", package, *feature_arguments]
    if profile != "dev":
        arguments += ["--profile", profile]
    run_cargo(arguments, f"{package} ({profile})", timeout_seconds, echo=echo)
    binary = cargo_binary(package, profile)
    if not binary.is_file():
        raise BenchmarkFailure(f"the build reported success but {repository_relative(binary)} is missing")
    return binary


def shipping_environment(extra: Optional[Dict[str, str]] = None) -> Dict[str, str]:
    """The environment a shipping binary gets: this process's, plus `extra`.

    A shipping build links the project in, so there is no `PROJECT_PATH` to
    name and no hot reload watcher to turn off: the reload machinery is not
    compiled into the binary at all.
    """
    environment = dict(os.environ)
    environment.update(extra or {})
    return environment


def shipping_artifact(artifacts_directory: Optional[Path], profile: str = "release") -> Optional[Path]:
    """The runnable binary a shipping build copied into `artifacts_directory`.

    The shipping build renames the binary to the project's own name
    (`build/build_meta/build_binary_name.txt`, e.g. `PillsRust.exe`) and copies
    it beside the sidecars it needs, so that folder is the bundle a player
    would run. Falls back to the cargo output when the copy is not there.
    """
    name_file = REPOSITORY_ROOT / "build" / "build_meta" / "build_binary_name.txt"
    if artifacts_directory is not None and name_file.is_file():
        name = name_file.read_text(encoding="utf-8").strip()
        if name:
            binary = artifacts_directory / f"{name}{executable_suffix()}"
            if binary.is_file():
                return binary
    binary = cargo_binary("pill_standalone", profile)
    return binary if binary.is_file() else None


def build_shipping_binary(
    project: Path,
    feature_arguments: Sequence[str] = (),
    profile: str = "release",
    artifacts_directory: Optional[Path] = None,
    timeout_seconds: float = DEFAULT_BUILD_TIMEOUT_SECONDS,
    echo: bool = False,
    settings_overrides: Optional[Dict[str, str]] = None,
) -> Path:
    """Builds the shipping binary for `project` and returns the executable.

    The build goes through `pill.py build`, never plain `cargo build
    --release`: the workspace sets `-C prefer-dynamic`, which rustc refuses to
    combine with the release profile's fat LTO, and only the build clears the
    flag. It also regenerates the shipping bundle from the project's settings,
    forwarding the requested features, so `rendering` links the project's
    renderer components and `metrics` exports the numbers.

    `artifacts_directory` receives the copied binary and its sidecars instead
    of `build/<date>` in the project, so a measurement leaves no build output
    in the example.

    `settings_overrides` holds `PILL__<ENTRY>__<KEY>` variables for the build
    only. A shipped binary carries the settings its build resolved and reads
    no settings variable when it runs, so a value such as
    `PILL__ENGINE__PRESENT_MODE` has to reach the build to count.
    """
    command = [
        sys.executable,
        str(PILL),
        "build",
        str(project),
        "--rust-profile",
        profile,
        *feature_arguments,
    ]
    environment = dict(os.environ)
    if artifacts_directory is not None:
        environment["PILL_ARTIFACTS_DIR"] = str(artifacts_directory)
    # The overrides join the resolution the build bakes into the binary.
    environment.update(settings_overrides or {})
    print(f"  [BUILD] pill_standalone ({profile}, shipping): {' '.join(command[1:])}", flush=True)
    started = time.perf_counter()
    try:
        completed = subprocess.run(
            command,
            cwd=str(REPOSITORY_ROOT),
            env=environment,
            capture_output=not echo,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=timeout_seconds,
        )
    except subprocess.TimeoutExpired as error:
        raise BenchmarkFailure(f"the shipping build timed out after {timeout_seconds:.0f} s") from error
    except OSError as error:
        raise BenchmarkFailure(f"cannot run the shipping build: {error}") from error
    elapsed_milliseconds = (time.perf_counter() - started) * 1000.0
    if completed.returncode != 0:
        tail = "" if echo else (completed.stdout or "")[-3000:]
        raise BenchmarkFailure(f"the shipping build failed (exit {completed.returncode})\n{tail}")
    print(f"  [BUILD] done in {elapsed_milliseconds / 1000.0:.1f} s", flush=True)
    binary = shipping_artifact(artifacts_directory, profile)
    if binary is None:
        raise BenchmarkFailure(
            "the shipping build reported success but no runnable binary is in "
            f"{repository_relative(artifacts_directory) if artifacts_directory else 'the build output'}"
        )
    return binary


def restore_shipping_bundle_stub() -> None:
    """Puts the committed shipping bundle stub back after a build generated it.

    The bundle is build output: the committed files are a project-agnostic stub
    so no shipping build can compile against another project's generation. A
    measurement restores the stub before it runs, so an interrupted run never
    leaves a generation for the next build to pick up.
    """
    command = [sys.executable, str(SHIPPING_GENERATOR), "--restore-stub"]
    completed = subprocess.run(
        command,
        cwd=str(REPOSITORY_ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=DEFAULT_BUILD_TIMEOUT_SECONDS,
    )
    if completed.returncode != 0:
        tail = (completed.stdout or "") + (completed.stderr or "")
        raise BenchmarkFailure(f"the shipping bundle stub could not be restored (exit {completed.returncode})\n{tail[-3000:]}")
