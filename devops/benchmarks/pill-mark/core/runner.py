"""
The command line and the run sequence every PillMark benchmark shares.

REQUIREMENTS: Python 3.11+ (standard library only).

DESCRIPTION
    A benchmark script declares one `BenchmarkDefinition` - its name, its own
    arguments and a `run(context)` function that fills `context.recorder` -
    and ends with `sys.exit(runner.main(DEFINITION))`. Everything else is
    here, so every benchmark accepts the same flags and writes the same file:

      --repetitions N   how many samples each metric collects
      --label TEXT      a name for the run (shown in every listing)
      --note TEXT       a sentence stored with the run (repeatable)
      --compare-to SEL  after saving, compare against a stored run
                        (`previous`, an index, a run id part)
      --no-save         measure and print, store nothing
      --json            print one result object on stdout; the progress
                        goes to stderr
      --verbose         echo the output of every process the benchmark drives
      --timeout-scale   multiply every timeout, for a slow machine
      --measurements-dir DIR
                        the store the run is written to and compared in
                        (default: devops/benchmarks/measurements)

    A run that keeps files beside its measurement (the build benchmarks copy
    cargo's timing reports) writes them to `context.output_directory()`:
    `<store>/<benchmark>/<run id>/`, or under `local/pill-mark/` with
    `--no-save`. A failed run's folder is removed with it.

    The CLI (`pill-mark.py run <name>`) calls the same `main`, so the two ways
    of starting a benchmark take one code path and accept the same flags.

--- SCRIPT ---
"""

# Standard library
import argparse
import contextlib
import json
import shutil
import sys
import time
from dataclasses import dataclass, field
from datetime import datetime
from pathlib import Path
from typing import Any, Callable, Dict, List, Optional, Sequence

# Current package
from . import comparison, reporting, storage
from .environment import environment_snapshot, git_snapshot
from .locations import (
    DEFAULT_MEASUREMENTS_ROOT,
    MEASUREMENTS_DIRECTORY_OPTION,
    REPOSITORY_ROOT,
    SCRATCH_ROOT,
    measurements_root,
    repository_relative,
    use_measurements_root,
)
from .measurement import FORMAT_NAME, SCHEMA_VERSION, MeasurementError, MeasurementRecorder
from .log_tokens import LogTokenLedger
from .processes import BenchmarkFailure


@dataclass
class BenchmarkDefinition:
    """What one benchmark script declares; the runner does the rest."""

    name: str
    title: str
    description: str
    run: Callable[["BenchmarkContext"], None]
    add_arguments: Callable[[argparse.ArgumentParser], None] = lambda parser: None
    default_repetitions: int = 5
    example_usage: Sequence[str] = field(default_factory=tuple)
    # Stored benchmark names this definition absorbed after a rename, so the
    # viewer merges their runs into this benchmark's history.
    former_names: Sequence[str] = field(default_factory=tuple)
    # Whether the environment snapshot asks for the .NET SDK version.
    include_dotnet: bool = False


class BenchmarkContext:
    """What a benchmark's `run` receives: its arguments, the recorder and the console."""

    def __init__(self, definition: BenchmarkDefinition, arguments: argparse.Namespace, run_identifier: str) -> None:
        self.definition = definition
        self.arguments = arguments
        self.run_identifier = run_identifier
        self.recorder = MeasurementRecorder()
        # The log lines the benchmark's numbers come from, checked launch by launch.
        self.log_tokens = LogTokenLedger()
        self.repetitions: int = arguments.repetitions
        self.timeout_scale: float = arguments.timeout_scale
        self.verbose: bool = arguments.verbose

    def check_log_tokens(self, lines: Sequence[Any], tokens: Sequence[Any]) -> List[Any]:
        """Checks one process's lines against the log tokens the benchmark reads.

        Every benchmark records what it read, so a run says whether the lines it
        depends on were all there; the result lands in the report and in the
        measurement's `log_tokens` attachment.
        """
        return self.log_tokens.check(lines, tokens)

    def output_directory(self) -> Path:
        """The folder for files this run keeps beside its measurement; created on first use.

        `<store>/<benchmark>/<run id>/` for a stored run, so the files sit next
        to the run's JSON in whatever store `--measurements-dir` names; under
        `local/pill-mark/` with `--no-save`, which stores nothing.
        """
        root = SCRATCH_ROOT if self.arguments.no_save else measurements_root()
        directory = root / self.definition.name / self.run_identifier
        directory.mkdir(parents=True, exist_ok=True)
        return directory

    def discard_output_directory(self) -> None:
        """Removes the run's folder from the store, for a run that stored nothing."""
        if self.arguments.no_save:
            return
        directory = measurements_root() / self.definition.name / self.run_identifier
        shutil.rmtree(directory, ignore_errors=True)
        # The benchmark's folder goes too when this run was the only thing in it.
        with contextlib.suppress(OSError):
            directory.parent.rmdir()

    def log(self, message: str = "") -> None:
        """Prints one progress line (to stderr when the run prints JSON)."""
        print(message, flush=True)

    def step(self, message: str) -> None:
        """Prints a phase heading: what the benchmark is about to do."""
        self.log(f"  [STEP] {message}")

    def progress(self, repetition: int, text: str) -> None:
        """Prints one repetition's result line: `[3/5] spawn to loop 812 ms`."""
        self.log(f"  [{repetition}/{self.repetitions}] {text}")

    def timeout(self, seconds: float) -> float:
        """`seconds`, scaled by `--timeout-scale`."""
        return seconds * self.timeout_scale


def warmup_launches(context: BenchmarkContext, warmup: bool):
    """Yields `(launch_index, is_warmup, repetition)` for a benchmark's launch loop."""
    launch_count = context.repetitions + (1 if warmup else 0)
    for launch_index in range(launch_count):
        is_warmup = warmup and launch_index == 0
        repetition = launch_index if warmup else launch_index + 1
        yield launch_index, is_warmup, repetition


def build_parser(definition: BenchmarkDefinition, program: Optional[str] = None) -> argparse.ArgumentParser:
    """The benchmark's parser: its own arguments after the shared ones."""
    epilog = ""
    if definition.example_usage:
        epilog = "examples:\n" + "\n".join(f"  {line}" for line in definition.example_usage)
    parser = argparse.ArgumentParser(
        prog=program or f"{definition.name}.py",
        description=f"{definition.title}. {definition.description}",
        formatter_class=argparse.RawDescriptionHelpFormatter,
        epilog=epilog,
    )
    shared = parser.add_argument_group("shared benchmark options")
    shared.add_argument(
        "--repetitions",
        type=int,
        default=definition.default_repetitions,
        help=f"samples per metric (default: {definition.default_repetitions}; "
        f"use at least {comparison.MINIMUM_SAMPLES} for a comparison)",
    )
    shared.add_argument("--label", default="", help="a name for this run, shown in every listing")
    shared.add_argument("--note", action="append", default=[], help="a sentence stored with the run (repeatable)")
    shared.add_argument(
        "--compare-to",
        metavar="SELECTOR",
        default=None,
        help="after saving, compare against a stored run: previous, an index, or part of a run id",
    )
    shared.add_argument("--no-save", action="store_true", help="measure and print, store nothing")
    shared.add_argument("--json", action="store_true", help="print one result object on stdout")
    shared.add_argument("--verbose", action="store_true", help="echo the output of the processes driven")
    shared.add_argument("--timeout-scale", type=float, default=1.0, help="multiply every timeout (default: 1.0)")
    shared.add_argument(
        MEASUREMENTS_DIRECTORY_OPTION,
        dest="measurements_dir",
        metavar="DIR",
        default=None,
        help=f"the measurement store to write to and compare in (default: {repository_relative(DEFAULT_MEASUREMENTS_ROOT)})",
    )
    definition.add_arguments(parser.add_argument_group(f"{definition.name} options"))
    return parser


def _measurement_document(
    definition: BenchmarkDefinition,
    context: BenchmarkContext,
    started_at: datetime,
    duration_seconds: float,
    argv: Sequence[str],
    git: Dict[str, Any],
    environment: Dict[str, Any],
) -> Dict[str, Any]:
    """The measurement file for a finished run (see `measurement.py` for the schema)."""
    recorder = context.recorder
    metrics = recorder.metrics_document()
    parameters = {"repetitions": context.repetitions}
    parameters.update(recorder.parameters)
    return {
        "format": FORMAT_NAME,
        "schema_version": SCHEMA_VERSION,
        "benchmark": definition.name,
        "title": definition.title,
        "description": definition.description,
        "run_id": context.run_identifier,
        "timestamp": started_at.isoformat(timespec="seconds"),
        "label": context.arguments.label,
        "parameters": parameters,
        "git": git,
        "environment": environment,
        "command": {
            "argv": list(argv),
            "cwd": repository_relative(REPOSITORY_ROOT),
            "duration_seconds": round(duration_seconds, 2),
        },
        "notes": list(context.arguments.note) + recorder.notes,
        "metrics": metrics,
        "breakdowns": recorder.breakdowns_document([metric["id"] for metric in metrics]),
        "attachments": recorder.attachments,
    }


def _compare_after_run(document: Dict[str, Any], selector: str) -> Optional[Dict[str, Any]]:
    """The comparison of the run just finished against the run `selector` names.

    The selector is read against the stored runs with this one first, newest
    first, exactly as `pill-mark.py compare` reads it: `previous` is the run
    before this one. A run that was not stored (`--no-save`) still takes that
    first place, so the selector means the same either way.
    """
    runs, _ = storage.list_runs(document["benchmark"])
    entries = [entry for entry in runs.get(document["benchmark"], []) if entry["run_id"] != document["run_id"]]
    entries.insert(0, {"run_id": document["run_id"], "label": document.get("label", "")})
    baseline_entry = storage.select_run(entries, selector)
    if baseline_entry["run_id"] == document["run_id"]:
        raise storage.StorageError(f"{selector!r} names this run itself; name an earlier one")
    baseline = storage.load_measurement(document["benchmark"], baseline_entry["run_id"])
    return comparison.compare_documents(document, baseline)


def execute(definition: BenchmarkDefinition, arguments: argparse.Namespace, argv: Sequence[str]) -> int:
    """Runs one benchmark with parsed `arguments`; returns the process exit code.

    0 when the run measured and stored, 1 when it failed, 130 when it was
    interrupted. A failed or interrupted run stores nothing: a partial
    measurement would read as a regression in the next comparison.
    """
    if arguments.repetitions < 1:
        print("  [FAIL] --repetitions must be at least 1", file=sys.stderr)
        return 1
    # Everything below reads and writes the store the command line named.
    use_measurements_root(arguments.measurements_dir)
    real_stdout = sys.stdout
    started_at = datetime.now().astimezone()
    started_clock = time.perf_counter()
    context = BenchmarkContext(definition, arguments, f"{definition.name}_{started_at.strftime('%Y-%m-%d_%H-%M-%S')}")
    document: Optional[Dict[str, Any]] = None
    stored_path = None
    compared: Optional[Dict[str, Any]] = None

    # With --json the progress lines go to stderr, leaving stdout to the result.
    output_target = sys.stderr if arguments.json else sys.stdout
    with contextlib.redirect_stdout(output_target):
        print(f"\n  PILL LAB - {definition.title}")
        print(f"  {definition.description}\n")
        git = git_snapshot()
        environment = environment_snapshot(include_dotnet=definition.include_dotnet)
        try:
            definition.run(context)
        except KeyboardInterrupt:
            context.discard_output_directory()
            print("\n  [ABORT] Interrupted; nothing was stored.")
            return 130
        except (BenchmarkFailure, MeasurementError, storage.StorageError) as error:
            context.discard_output_directory()
            print(f"\n  [FAIL] {error}")
            print("  Nothing was stored.")
            return 1
        if context.recorder.sample_count() == 0:
            context.discard_output_directory()
            print("\n  [FAIL] The benchmark recorded no samples; nothing was stored.")
            return 1

        # What the benchmark read, and what was not there to read.
        context.log_tokens.commit(context.recorder)
        duration_seconds = time.perf_counter() - started_clock
        document = _measurement_document(
            definition, context, started_at, duration_seconds, argv, git, environment
        )
        print("")
        print(reporting.render_run(document))
        if not arguments.no_save:
            stored_path = storage.write_measurement(document)
            print(f"\n  [SAVED] {repository_relative(stored_path)}")
        if arguments.compare_to:
            try:
                compared = _compare_after_run(document, arguments.compare_to)
                print("")
                print(reporting.render_comparison(compared))
            except storage.StorageError as error:
                print(f"\n  [SKIP] No comparison: {error}")
        print(f"\n  [DONE] {definition.title} in {duration_seconds:.1f} s")

    if arguments.json:
        result = {
            "benchmark": definition.name,
            "run_id": document["run_id"],
            "measurement": repository_relative(stored_path) if stored_path else None,
            "metrics": [
                {
                    "id": metric["id"],
                    "label": metric["label"],
                    "unit": metric["unit"],
                    "median": (metric.get("summary") or {}).get("median"),
                    "count": len(metric["samples"]),
                }
                for metric in document["metrics"]
            ],
            "comparison": compared,
        }
        real_stdout.write(json.dumps(result, indent=2) + "\n")
    return 0


def main(definition: BenchmarkDefinition, argv: Optional[List[str]] = None, program: Optional[str] = None) -> int:
    """Parses `argv` (default: the process's) and runs the benchmark."""
    arguments_list = list(sys.argv[1:] if argv is None else argv)
    parser = build_parser(definition, program)
    arguments = parser.parse_args(arguments_list)
    recorded_argv = [program or f"devops/benchmarks/scenarios/{definition.name}.py"] + arguments_list
    return execute(definition, arguments, recorded_argv)
