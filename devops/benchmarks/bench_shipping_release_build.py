#!/usr/bin/env python3
"""
Pill Lab benchmark: how long a project's shipping build takes, phase by phase and crate by crate.

REQUIREMENTS
  - Python 3.8+ with PyYAML (the shipping build reads the project's settings)
  - The Rust toolchain on PATH; cargo-about for the license notices (without
    it the shipping build warns, ships no notices, and that phase is short)
  - The .NET SDK for a C# project
  - Free disk space for one more release build of the project: its existing
    shipping build cache is moved aside, not deleted

DESCRIPTION
    Runs `devops/ci_cd/build_shipping.py --project <dir> --timings` - the
    command `run_pill.py --shipping` runs - and times what it does from its
    own output lines:

      bundle generation        resolving the request and writing the shipping
                               bundle crate from `project_settings.yaml`
      managed build            `dotnet build` / `dotnet publish` (C# projects)
      cargo release build      every crate in the release profile: the engine,
                               every module the bundle links, the bundle's
                               build script packing the assets, and the fat-LTO
                               link of the shipping binary
      copying the artifacts    into `<project>/build/<date>/`
      license notices          cargo-about's third-party notices
      build report and exit    the build analysis the script prints

    The cargo build's own timings report gives its wall time, its summed unit
    time split into modules, engine crates and external crates, every module
    unit (the asset pack is `pill_shipping_bundle (build script run)`), every
    engine unit (the final link is `pill_standalone (bin)`), the slowest
    external crates and the critical path. The shipped executable's size is
    recorded too.

    Two states, chosen with `--state`:

      cold    the project's shipping cache
              (`<project>/build/build_meta/pill_build_data`) is set aside -
              renamed, never deleted - so the build compiles everything; it is
              restored when the run ends
      warm    the same build again right after, with nothing changed: what a
              second shipping build of an unchanged tree costs

    `both` (the default) runs a cold build, then a warm one, per repetition.

    The run leaves the tree as it found it: `build/pill_shipping_bundle/`
    (normally the committed stub) and `modules/Cargo.lock`, which generating
    the bundle rewrites, get their bytes from before the run back, and the
    dated artifact folders the run created are deleted unless
    `--keep-artifacts` is given. Each timings report is copied beside the
    run's measurement, to
    `<store>/shipping_release_build/<run id>/repetition_<n>/`
    (`--measurements-dir` moves the store), and named in the attachments.

USAGE
    python devops/benchmarks/bench_shipping_release_build.py [shared options]
        [--project DIR] [--state cold|warm|both] [--windowed]
        [--profile release|release-fast|release-with-debug] [--csharp-aot] [--keep-artifacts]

EXAMPLE USAGE
    python devops/benchmarks/bench_shipping_release_build.py
    python devops/benchmarks/bench_shipping_release_build.py --project devops/benchmarks/projects/ecs_performance/ecs_performance_rust --windowed
    python devops/benchmarks/bench_shipping_release_build.py --state warm --repetitions 5
    python devops/benchmarks/pill_lab.py run shipping_release_build --compare-to previous

--- SCRIPT ---
"""

# Standard library
import argparse
import os
import re
import sys
import time
from pathlib import Path
from typing import List, Optional, Sequence, Set

sys.path.insert(0, str(Path(__file__).resolve().parent))

# Current package
from benchmark_framework import runner  # noqa: E402
from benchmark_framework.build_caches import ColdBuildDirectories, remove_tree  # noqa: E402
from benchmark_framework.cargo_timings import (  # noqa: E402
    CrateCatalogue,
    copy_report,
    describe_build,
    read_report,
    record_build,
    reports_written_since,
)
from benchmark_framework.host_runs import exclusive_host, resolve_project  # noqa: E402
from benchmark_framework.locations import REPOSITORY_ROOT, repository_relative  # noqa: E402
from benchmark_framework.processes import BenchmarkFailure, TimedProcess  # noqa: E402
from benchmark_framework.log_tokens import milestone_token  # noqa: E402
from benchmark_framework.startup_timeline import Milestone, milestone_times, record_milestones  # noqa: E402

# Shared devops code: the project catalogue the suites read too.
from core.projects import MINIMAL_SCENE_PROJECT_ROOT  # noqa: E402

DEFAULT_PROJECT = repository_relative(MINIMAL_SCENE_PROJECT_ROOT)
SHIPPING_SCRIPT = REPOSITORY_ROOT / "devops" / "ci_cd" / "build_shipping.py"
# The generated bundle crate the shipping build links (tracked as a stub).
BUNDLE_CRATE = "pill_shipping_bundle"
# The dated folder `build_shipping.py` copies a build's artifacts into.
ARTIFACT_DIRECTORY_PATTERN = re.compile(r"^\d{2}-\d{2}-\d{4}_\d{2}-\d{2}$")
STATES = ("cold", "warm")
BUILD_TIMEOUT_SECONDS = 5400.0
# How long a process whose output closed gets to report its exit code.
EXIT_CODE_GRACE_SECONDS = 10.0

PROCESS_EXIT = Milestone(
    "process_exit",
    "build report and exit",
    re.compile(r"(?!)"),
    "The build analysis report `build_shipping.py` prints, and the process exit.",
)
CARGO_FINISHED = Milestone(
    "cargo_finished",
    "cargo release build",
    re.compile(r"^\s*Finished\s+`"),
    "The release-profile cargo build: every crate, the bundle's asset pack and the shipping binary's link.",
)
ARTIFACTS_COPIED = Milestone(
    "licenses_started",
    "copying the artifacts",
    "Writing the third-party license notices.",
    "Copying the binary and its sidecars into the dated folder and pruning the side products.",
)
LICENSES_WRITTEN = Milestone(
    "build_finished",
    "license notices",
    "Build finished successfully",
    "cargo-about's third-party license notices beside the binary.",
)
CARGO_STARTED_TOKEN = "Building the release profile with RUSTFLAGS cleared."
NATIVE_MILESTONES = [
    Milestone(
        "cargo_started",
        "bundle generation",
        CARGO_STARTED_TOKEN,
        "Resolving the request and generating the shipping bundle crate from the project's settings.",
    ),
    CARGO_FINISHED,
    ARTIFACTS_COPIED,
    LICENSES_WRITTEN,
    PROCESS_EXIT,
]
MANAGED_MILESTONES = [
    Milestone(
        "managed_started",
        "bundle generation",
        re.compile(r"Building the managed project assembly|Publishing the managed project with NativeAOT"),
        "Resolving the request and generating the shipping bundle crate from the project's settings.",
    ),
    Milestone(
        "cargo_started",
        "managed build (dotnet)",
        CARGO_STARTED_TOKEN,
        "`dotnet build -c Release`, or `dotnet publish` with NativeAOT: the project's assemblies.",
    ),
    CARGO_FINISHED,
    ARTIFACTS_COPIED,
    LICENSES_WRITTEN,
    PROCESS_EXIT,
]


def add_arguments(parser: argparse.ArgumentParser) -> None:
    """The shipping build benchmark's own options."""
    parser.add_argument("--project", default=DEFAULT_PROJECT, help=f"project directory (default: {DEFAULT_PROJECT})")
    parser.add_argument(
        "--state",
        default="both",
        choices=("cold", "warm", "both"),
        help="cold: from an empty build cache; warm: again with nothing changed; both (default): one of each",
    )
    parser.add_argument("--windowed", action="store_true", help="ship with the renderer (`--features rendering`)")
    parser.add_argument(
        "--profile",
        default="release",
        choices=("release", "release-fast", "release-with-debug"),
        help="the release profile (default: release)",
    )
    parser.add_argument("--csharp-aot", action="store_true", help="a C# project ships with NativeAOT")
    parser.add_argument(
        "--keep-artifacts", action="store_true", help="keep the dated artifact folders the run creates"
    )


def _artifact_directories(artifacts_root: Path) -> Set[Path]:
    """The dated artifact folders under the project's `build/`."""
    if not artifacts_root.is_dir():
        return set()
    return {
        path for path in artifacts_root.iterdir() if path.is_dir() and ARTIFACT_DIRECTORY_PATTERN.match(path.name)
    }


def _exit_code(process: TimedProcess) -> Optional[int]:
    """The exit code of a process whose output already closed."""
    deadline = time.perf_counter() + EXIT_CODE_GRACE_SECONDS
    while time.perf_counter() < deadline:
        code = process.exit_code()
        if code is not None:
            return code
        time.sleep(0.05)
    return process.exit_code()


def _record_artifacts(context: runner.BenchmarkContext, state: str, artifacts_root: Path, since_epoch: float) -> None:
    """The shipped executable's size, and everything the build copied beside it."""
    produced = [path for path in _artifact_directories(artifacts_root) if path.stat().st_mtime >= since_epoch - 1.0]
    if not produced:
        context.recorder.note(f"A {state} build left no dated artifact folder; its sizes are missing.")
        return
    newest = max(produced, key=lambda path: path.stat().st_mtime)
    files = [path for path in newest.rglob("*") if path.is_file()]
    executables = [path for path in files if path.suffix.lower() == ".exe"] or [
        path for path in files if not path.suffix and os.access(path, os.X_OK)
    ]
    if executables:
        executable = max(executables, key=lambda path: path.stat().st_size)
        context.recorder.add_sample(
            f"{state}.executable_size",
            executable.stat().st_size,
            label=f"{state} build: shipped executable",
            unit="bytes",
            better="lower",
            group="Artifacts",
            description="The shipping binary `build_shipping.py` copied into the dated folder.",
        )
    context.recorder.add_sample(
        f"{state}.artifacts_size",
        sum(path.stat().st_size for path in files),
        label=f"{state} build: every artifact",
        unit="bytes",
        better="lower",
        group="Artifacts",
        description="Everything in the dated folder: the binary, the standard library sidecars, the license notices.",
    )


def _shipping_build(
    context: runner.BenchmarkContext,
    state: str,
    command: Sequence[str],
    milestones: Sequence[Milestone],
    cache_directory: Path,
    artifacts_root: Path,
    catalogue: CrateCatalogue,
    report_directory: Optional[Path],
) -> float:
    """Runs one shipping build and, with a `report_directory`, records it; returns its seconds."""
    started_epoch = time.time()
    # Unbuffered, so the script's own lines arrive in order with cargo's.
    environment = dict(os.environ, PYTHONUNBUFFERED="1")
    with TimedProcess(command, REPOSITORY_ROOT, environment, echo=context.verbose) as process:
        exited_seconds = process.wait_for_exit(context.timeout(BUILD_TIMEOUT_SECONDS))
        exit_code = _exit_code(process)
        lines = process.lines()
        tail = process.tail()
    if exit_code != 0:
        raise BenchmarkFailure(f"the {state} shipping build failed (exit {exit_code})\n--- last output ---\n{tail}")
    if report_directory is None:
        return exited_seconds

    times = milestone_times(lines, milestones)
    times[PROCESS_EXIT.identifier] = exited_seconds * 1000.0
    # Every milestone but the exit (which has no line of its own) is a token.
    context.check_log_tokens(lines, [milestone_token(m) for m in milestones if m is not PROCESS_EXIT])
    record_milestones(
        context.recorder,
        milestones,
        times,
        group=f"{state.capitalize()} build phases",
        breakdown_identifier=f"{state}_phases",
        breakdown_label=f"{state.capitalize()} shipping build",
        total_identifier=f"{state}.total",
        total_label=f"{state} shipping build",
        identifier_prefix=f"{state}.phase",
    )
    reports = reports_written_since(cache_directory / "cargo-timings", started_epoch)
    if reports:
        report = read_report(reports[-1])
        identifier = f"{state}_cargo"
        summary = record_build(
            context.recorder,
            report,
            identifier,
            f"{state} cargo build",
            catalogue,
            report_copy=copy_report(report, report_directory, identifier),
        )
        context.log(f"    {state} cargo build:")
        for line in describe_build(summary):
            context.log(f"      {line}")
    else:
        context.recorder.note(f"A {state} build wrote no cargo timings report; its crates are not broken down.")
    _record_artifacts(context, state, artifacts_root, started_epoch)
    return exited_seconds


def run(context: runner.BenchmarkContext) -> None:
    """Ships the project `repetitions` times in the requested states."""
    # The suites' shared module is imported when a run starts, not when the
    # viewer discovers the script.
    from core.suite_common import SHIPPING_BUNDLE_PATHS, restore_paths, snapshot_paths

    arguments = context.arguments
    recorder = context.recorder
    project = resolve_project(arguments.project)
    managed = any(project.glob("*.csproj"))
    if arguments.csharp_aot and not managed:
        raise BenchmarkFailure("--csharp-aot needs a C# project (a .csproj in the project root)")
    states = list(STATES) if arguments.state == "both" else [arguments.state]
    cache_directory = project / "build" / "build_meta" / "pill_build_data"
    artifacts_root = project / "build"
    milestones = MANAGED_MILESTONES if managed else NATIVE_MILESTONES

    command: List[str] = [sys.executable, "-u", str(SHIPPING_SCRIPT), "--project", str(project), "--timings"]
    if arguments.windowed:
        command += ["--features", "rendering"]
    if arguments.profile != "release":
        command += ["--profile", arguments.profile]
    if arguments.csharp_aot:
        command.append("--csharp-aot")

    recorder.parameter("project", repository_relative(project))
    recorder.parameter("state", arguments.state)
    recorder.parameter("windowed", arguments.windowed)
    recorder.parameter("profile", arguments.profile)
    recorder.parameter("managed", managed)
    recorder.parameter("csharp_aot", arguments.csharp_aot)
    recorder.note("Phase times are line arrival times on the benchmark's clock, from the script's spawn.")
    if "cold" in states:
        recorder.note(
            f"A cold build starts with {repository_relative(cache_directory)} set aside; the original comes back "
            "when the run ends."
        )
    for state in states:
        recorder.metric(
            f"{state}.total",
            f"{state} shipping build",
            group="Totals",
            description=f"`build_shipping.py` from spawn to exit, {state}.",
        )

    report_root = context.output_directory()
    recorder.parameter("reports", repository_relative(report_root))
    # What a shipping build rewrites in the tree: the bundle crate and the lockfile.
    tree_snapshot = snapshot_paths(SHIPPING_BUNDLE_PATHS)
    artifact_directories_before = _artifact_directories(artifacts_root)

    # The shipping build launches no host, so the editors a person has open stay.
    with exclusive_host(clear_stray_hosts=False):
        try:
            with ColdBuildDirectories([cache_directory], context.log) as cold_directories:
                catalogue = CrateCatalogue.for_project(project, extra_module_crates=[BUNDLE_CRATE])
                if states == ["warm"]:
                    context.step("priming the shipping cache (not recorded)")
                    _shipping_build(
                        context, "priming", command, milestones, cache_directory, artifacts_root, catalogue, None
                    )
                for repetition in range(1, context.repetitions + 1):
                    report_directory = report_root / f"repetition_{repetition}"
                    results = []
                    for state in states:
                        if state == "cold":
                            cold_directories.clear()
                        context.step(f"{state} shipping build of {project.name}")
                        seconds = _shipping_build(
                            context,
                            state,
                            command,
                            milestones,
                            cache_directory,
                            artifacts_root,
                            catalogue,
                            report_directory,
                        )
                        results.append(f"{state} {seconds:.1f} s")
                    context.progress(repetition, ", ".join(results))
        finally:
            # The tree goes back to how the run found it, whatever happened.
            restore_paths(SHIPPING_BUNDLE_PATHS, tree_snapshot)
            if not arguments.keep_artifacts:
                for directory in _artifact_directories(artifacts_root) - artifact_directories_before:
                    remove_tree(directory)


DEFINITION = runner.BenchmarkDefinition(
    name="shipping_release_build",
    title="Shipping release build",
    description=(
        "A project's shipping build, cold and warm: every phase of build_shipping.py and every crate of its "
        "release build."
    ),
    run=run,
    add_arguments=add_arguments,
    default_repetitions=3,
    include_dotnet=True,
    example_usage=(
        "python devops/benchmarks/bench_shipping_release_build.py",
        "python devops/benchmarks/bench_shipping_release_build.py --project devops/benchmarks/projects/ecs_performance/ecs_performance_rust --windowed",
    ),
)


if __name__ == "__main__":
    sys.exit(runner.main(DEFINITION))
