#!/usr/bin/env python3
"""
Pill Lab benchmark: how long cargo takes to rebuild after an engine edit.

REQUIREMENTS
  - Python 3.8+
  - The Rust toolchain on PATH

DESCRIPTION
    Measures the builds a person working on the engine waits for, in
    `modules/` and with the workspace's own flags:

      noop                      `cargo build -p <package>` with nothing to do:
                                cargo's own fingerprint walk, paid on every run
      touch_<name>              the same build after bumping one source file's
                                modification time (its content is unchanged),
                                so that crate and everything above it rebuild
      check_<name>              with `--check`, the same touch then
                                `cargo check`: the type-check loop alone

    Every touched build runs with `--timings`, and the compile time of every
    unit cargo rebuilt is read from the report cargo writes
    (`target/cargo-timings/`), so a slower build says which crate grew.

    The default touch is `pill_engine_core`'s `lib.rs`. Pass `--touch
    name=path` (repeatable, relative to the repository root) for others.
    Touching an engine crate leaves the editor's shared DLLs stale; build the
    editor again (the editor benchmark does) before launching it.

USAGE
    python devops/benchmarks/bench_development_incremental_build.py [shared options]
        [--package NAME] [--touch NAME=PATH ...] [--check] [--profile dev|development-optimized]

EXAMPLE USAGE
    python devops/benchmarks/bench_development_incremental_build.py
    python devops/benchmarks/bench_development_incremental_build.py --check --repetitions 5
    python devops/benchmarks/bench_development_incremental_build.py --touch player=modules/hosting/pill_player/src/lib.rs
    python devops/benchmarks/pill_lab.py run development_incremental_build --compare-to previous

--- SCRIPT ---
"""

# Standard library
import argparse
import json
import os
import re
import sys
import time
from pathlib import Path
from typing import Dict, List, Optional, Tuple

sys.path.insert(0, str(Path(__file__).resolve().parent))

# Current package
from benchmark_framework import runner  # noqa: E402
from benchmark_framework.host_runs import OPTIMIZED_DEVELOPMENT_PROFILE, exclusive_host, run_cargo  # noqa: E402
from benchmark_framework.locations import MODULES_ROOT, REPOSITORY_ROOT, repository_relative  # noqa: E402
from benchmark_framework.processes import BenchmarkFailure  # noqa: E402

DEFAULT_PACKAGE = "pill_standalone"
DEFAULT_TOUCH = "engine_core=modules/engine/pill_engine_core/src/lib.rs"
TIMINGS_DIRECTORY = MODULES_ROOT / "target" / "cargo-timings"
UNIT_DATA_PATTERN = re.compile(r"const UNIT_DATA = (\[.*?\]);\s*\n", re.S)
TOUCH_NAME_PATTERN = re.compile(r"^[a-z][a-z0-9_]*$")


def add_arguments(parser: argparse.ArgumentParser) -> None:
    """The build times benchmark's own options."""
    parser.add_argument("--package", default=DEFAULT_PACKAGE, help=f"the package built (default: {DEFAULT_PACKAGE})")
    parser.add_argument(
        "--touch",
        action="append",
        default=None,
        metavar="NAME=PATH",
        help=f"a source file whose edit is measured, repeatable (default: {DEFAULT_TOUCH})",
    )
    parser.add_argument("--check", action="store_true", help="also measure `cargo check` after each touch")
    parser.add_argument(
        "--profile",
        default="dev",
        choices=("dev", OPTIMIZED_DEVELOPMENT_PROFILE),
        help="cargo profile (default: dev)",
    )


def _parse_touches(specifications: List[str]) -> List[Tuple[str, Path]]:
    """`[(name, path), ...]` from `name=path` arguments, each checked to exist."""
    touches = []
    for specification in specifications:
        if "=" not in specification:
            raise BenchmarkFailure(f"--touch {specification!r} is not NAME=PATH")
        name, path_text = specification.split("=", 1)
        if not TOUCH_NAME_PATTERN.match(name):
            raise BenchmarkFailure(f"--touch name {name!r} must be lowercase words and underscores")
        path = (REPOSITORY_ROOT / path_text).resolve()
        if not path.is_file():
            raise BenchmarkFailure(f"--touch {name}: {path_text} is not a file")
        touches.append((name, path))
    return touches


def _touch(path: Path) -> None:
    """Bumps `path`'s modification time to now without changing its content."""
    now = time.time()
    os.utime(path, (now, now))


def _newest_timings_report(since: float) -> Optional[Path]:
    """The cargo timings report written after `since` (seconds since the epoch), if any."""
    if not TIMINGS_DIRECTORY.is_dir():
        return None
    reports = [path for path in TIMINGS_DIRECTORY.glob("cargo-timing-*.html") if path.stat().st_mtime >= since - 1]
    return max(reports, key=lambda path: path.stat().st_mtime) if reports else None


def _timing_units(report: Path) -> List[Dict]:
    """The units of one cargo timings report: name, mode, target, start and duration."""
    match = UNIT_DATA_PATTERN.search(report.read_text(encoding="utf-8", errors="replace"))
    if not match:
        raise BenchmarkFailure(f"{repository_relative(report)} carries no UNIT_DATA; cargo's report format changed")
    return json.loads(match.group(1))


def _unit_name(unit: Dict) -> str:
    """A unit's readable name: the crate, its target kind, and a build-script marker."""
    name = unit.get("name", "?")
    # Cargo spells a non-library target as `<name> "bin"`; keep only the kind.
    target_words = [word.strip('"') for word in (unit.get("target") or "").split()]
    kinds = [word for word in target_words if word and word != name]
    if kinds:
        name = f"{name} ({' '.join(kinds)})"
    if unit.get("mode") == "run-custom-build":
        name = f"{name} (build script run)"
    return name


def _metric_safe(text: str) -> str:
    """`text` reduced to the characters a metric id holds."""
    return re.sub(r"[^a-z0-9_]+", "_", text.lower()).strip("_")


def _record_build(
    context: runner.BenchmarkContext,
    case: str,
    label: str,
    arguments: List[str],
    with_timings: bool,
) -> float:
    """Runs one cargo command, records its wall time (and units); returns the milliseconds."""
    recorder = context.recorder
    started = time.time()
    command = arguments + (["--timings"] if with_timings else [])
    milliseconds = run_cargo(command, label, echo=context.verbose)
    recorder.add_sample(
        f"{case}.wall",
        milliseconds,
        label=label,
        unit="ms",
        better="lower",
        group="Builds",
        description=f"Wall time of `cargo {' '.join(command)}` in modules/.",
    )
    if not with_timings:
        return milliseconds
    report = _newest_timings_report(started)
    if report is None:
        context.recorder.note(f"{case}: cargo wrote no timings report; per-crate times are missing.")
        return milliseconds
    units = _timing_units(report)
    recorder.add_sample(
        f"{case}.unit_count",
        len(units),
        label=f"{label}: units rebuilt",
        unit="count",
        better=None,
        group="Builds",
        description="How many compilation units cargo ran: a changed count explains a changed wall time.",
    )
    # One metric per rebuilt unit, slowest first in the declaration order of
    # the first repetition.
    for unit in sorted(units, key=lambda unit: -float(unit.get("duration", 0.0))):
        name = _unit_name(unit)
        recorder.add_sample(
            f"{case}.crate.{_metric_safe(name)}",
            float(unit.get("duration", 0.0)) * 1000.0,
            label=name,
            unit="ms",
            better="lower",
            group=f"Crates: {label}",
            description="This unit's compile time from cargo's timings report.",
        )
    return milliseconds


def run(context: runner.BenchmarkContext) -> None:
    """Runs the no-op build, then each touch (and check), `repetitions` times."""
    arguments = context.arguments
    recorder = context.recorder
    touches = _parse_touches(arguments.touch or [DEFAULT_TOUCH])
    profile_arguments = [] if arguments.profile == "dev" else ["--profile", arguments.profile]
    build_arguments = ["build", "-p", arguments.package, *profile_arguments]
    check_arguments = ["check", "-p", arguments.package, *profile_arguments]
    recorder.parameter("package", arguments.package)
    recorder.parameter("profile", arguments.profile)
    recorder.parameter("touches", {name: repository_relative(path) for name, path in touches})
    recorder.parameter("check", arguments.check)
    recorder.note("A touch bumps the file's modification time only; its content never changes.")

    with exclusive_host():
        context.step("warming the build (not recorded)")
        run_cargo(build_arguments, f"{arguments.package} warm-up", echo=context.verbose)
        if arguments.check:
            run_cargo(check_arguments, f"{arguments.package} check warm-up", echo=context.verbose)

        # Every repetition runs every case once, so drift spreads evenly.
        for repetition in range(1, context.repetitions + 1):
            results = []
            noop = _record_build(context, "noop", "no-op build", build_arguments, with_timings=False)
            results.append(f"no-op {noop / 1000.0:.2f} s")
            for name, path in touches:
                _touch(path)
                built = _record_build(context, f"touch_{name}", f"build after touching {name}", build_arguments, True)
                results.append(f"{name} {built / 1000.0:.1f} s")
                if arguments.check:
                    _touch(path)
                    checked = _record_build(
                        context, f"check_{name}", f"check after touching {name}", check_arguments, True
                    )
                    results.append(f"check {checked / 1000.0:.1f} s")
            context.progress(repetition, ", ".join(results))


DEFINITION = runner.BenchmarkDefinition(
    name="development_incremental_build",
    title="Development incremental build",
    description="No-op and incremental cargo builds after an engine edit, with every rebuilt crate's compile time.",
    run=run,
    add_arguments=add_arguments,
    default_repetitions=3,
    example_usage=(
        "python devops/benchmarks/bench_development_incremental_build.py",
        "python devops/benchmarks/bench_development_incremental_build.py --check --repetitions 5",
    ),
)


if __name__ == "__main__":
    sys.exit(runner.main(DEFINITION))
