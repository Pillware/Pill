#!/usr/bin/env python3
"""
PillMark: run, store, compare and browse Pill performance measurements.

REQUIREMENTS
  - Python 3.11+ (standard library only)
  - The Rust toolchain on PATH for the benchmarks that build the engine

DESCRIPTION
    One entry point over the benchmark scripts under `scenarios/`. Every
    `<name>.py` there is a benchmark; this CLI finds them by that name, so a
    new script needs no registration here. Each run writes one JSON file to
    `devops/benchmarks/measurements/<name>/` (gitignored), and every command
    below reads that store. `--measurements-dir <folder>` on `run`, `list`,
    `show`, `compare` and `serve` uses another folder as the store instead.

    Commands:
      benchmarks   list the benchmark scripts and what they measure
      run          run one benchmark (or `all`) and store the measurement
      list         the stored runs, newest first
      show         one stored run's metrics
      compare      the verdict for every metric of two stored runs
      import       store a pill-capture capture or game trace as one run
      serve        start the PillMark viewer on http://127.0.0.1:5180/
      self-test    check the statistics and the comparison against known answers

    The A/B loop:

        pill-mark.py run host_startup --label before
        ... change the code ...
        pill-mark.py run host_startup --label after --compare-to previous

    `compare` exits 2 when `--fail-on-regression` finds a significant
    regression, so a script can tell "it regressed" from "it failed" (1).
    Every command that prints data takes `--json` for scripts and agents.

USAGE
    python devops/benchmarks/pill-mark.py <command> [options]

EXAMPLE USAGE
    python devops/benchmarks/pill-mark.py benchmarks
    python devops/benchmarks/pill-mark.py run host_startup --repetitions 10
    python devops/benchmarks/pill-mark.py run all --repetitions 5
    python devops/benchmarks/pill-mark.py list host_startup
    python devops/benchmarks/pill-mark.py compare host_startup --baseline 3
    python devops/benchmarks/pill-mark.py compare hot_reload --format markdown
    python devops/benchmarks/pill-mark.py import open_world_trace.jsonl --label "before lighting"
    python devops/benchmarks/pill-mark.py serve --open
    python devops/benchmarks/pill-mark.py run development_clean_build_and_launch --measurements-dir D:/bench_results
    python devops/benchmarks/pill-mark.py compare development_clean_build_and_launch --measurements-dir D:/bench_results

--- SCRIPT ---
"""

# Standard library
import argparse
import json
import sys
from pathlib import Path
from typing import List

sys.path.insert(0, str(Path(__file__).resolve().parent / "pill-mark"))

# Current package
from core import capture_import, comparison, registry, reporting, runner, storage  # noqa: E402
from core.locations import (  # noqa: E402
    DEFAULT_MEASUREMENTS_ROOT,
    MEASUREMENTS_DIRECTORY_OPTION,
    measurements_root,
    repository_relative,
    use_measurements_root,
)


def command_benchmarks(arguments: argparse.Namespace) -> int:
    """Lists every benchmark script, its title and description."""
    definitions, problems = registry.discover()
    if arguments.json:
        print(
            json.dumps(
                {
                    "benchmarks": [
                        {
                            "name": definition.name,
                            "title": definition.title,
                            "description": definition.description,
                            "default_repetitions": definition.default_repetitions,
                        }
                        for definition in definitions.values()
                    ],
                    "problems": problems,
                },
                indent=2,
            )
        )
        return 0
    print("\n  PillMark benchmarks\n")
    # The name column is as wide as the longest name, so titles line up.
    name_width = max((len(name) for name in definitions), default=20)
    for definition in definitions.values():
        print(f"  {definition.name:<{name_width}}  {definition.title}")
        print(f"  {'':<{name_width}}  {definition.description}")
    for problem in problems:
        print(f"\n  [BROKEN] {problem['file']}: {problem['reason']}")
    print("\n  Run one: pill-mark.py run <name> [--help]")
    return 1 if problems else 0


def command_run(arguments: argparse.Namespace) -> int:
    """Runs one benchmark (or every one) with the remaining arguments."""
    definitions, problems = registry.discover()
    for problem in problems:
        print(f"  [BROKEN] {problem['file']}: {problem['reason']}", file=sys.stderr)
    passthrough: List[str] = list(arguments.benchmark_arguments)
    if passthrough and passthrough[0] == "--":
        passthrough = passthrough[1:]
    if arguments.benchmark == "all":
        outcomes = []
        # Every benchmark runs with its defaults plus the shared arguments; a
        # failing one is reported and the rest still run.
        for name, definition in definitions.items():
            exit_code = runner.main(definition, passthrough, program=f"pill-mark.py run {name}")
            outcomes.append((name, exit_code))
        print("\n  SUMMARY")
        for name, exit_code in outcomes:
            print(f"  [{'OK  ' if exit_code == 0 else 'FAIL'}] {name}")
        return 0 if all(exit_code == 0 for _, exit_code in outcomes) else 1
    definition = definitions.get(arguments.benchmark)
    if definition is None:
        known = ", ".join(definitions) or "none"
        print(f"  [FAIL] no benchmark named {arguments.benchmark!r} (known: {known})", file=sys.stderr)
        return 1
    return runner.main(definition, passthrough, program=f"pill-mark.py run {definition.name}")


def command_list(arguments: argparse.Namespace) -> int:
    """Prints the stored runs, newest first."""
    runs, problems = storage.list_runs(arguments.benchmark)
    if arguments.json:
        print(json.dumps({"runs": runs, "problems": problems}, indent=2))
        return 0
    print(f"\n  Stored measurements in {repository_relative(measurements_root())}")
    if not runs:
        print("  (none yet - run a benchmark: pill-mark.py run <name>)")
    for benchmark, entries in runs.items():
        print(f"\n  {benchmark} ({len(entries)} run(s))")
        for position, entry in enumerate(entries[: arguments.limit]):
            headline = entry.get("headline")
            headline_text = (
                f"{headline['label']} {reporting.format_value(headline['median'], headline['unit'])}"
                if headline
                else ""
            )
            dirty = "*" if entry["git_dirty"] else " "
            label = f"  [{entry['label']}]" if entry["label"] else ""
            print(
                f"  {position:>3}  {entry['run_id']:<40} {entry['git_commit_short']:<10}{dirty} "
                f"{headline_text}{label}"
            )
        if len(entries) > arguments.limit:
            print(f"       ... {len(entries) - arguments.limit} older")
    for problem in problems:
        print(f"\n  [UNREADABLE] {problem['file']}: {problem['reason']}")
    print("\n  A '*' marks a run taken on a dirty working tree.")
    return 0


def command_show(arguments: argparse.Namespace) -> int:
    """Prints one stored run's metrics."""
    runs, _ = storage.list_runs(arguments.benchmark)
    entry = storage.select_run(runs.get(arguments.benchmark, []), arguments.run)
    document = storage.load_measurement(arguments.benchmark, entry["run_id"])
    if arguments.json:
        print(json.dumps(document, indent=2))
        return 0
    git = document.get("git") or {}
    print(f"\n  {document.get('title')}  {document['run_id']}")
    print(f"  {document.get('timestamp')}  {git.get('branch', '')} {git.get('commit_short', '')}"
          f"{' (dirty)' if git.get('dirty') else ''}")
    if document.get("label"):
        print(f"  label: {document['label']}")
    print(f"  parameters: {json.dumps(document.get('parameters') or {})}")
    for note in document.get("notes") or []:
        print(f"  note: {note}")
    print("")
    print(reporting.render_run(document))
    return 0


def command_compare(arguments: argparse.Namespace) -> int:
    """Compares two stored runs of one benchmark; exit 2 on a gated regression."""
    runs, _ = storage.list_runs(arguments.benchmark)
    entries = runs.get(arguments.benchmark, [])
    if len(entries) < 2:
        print(f"  [FAIL] {arguments.benchmark} has {len(entries)} stored run(s); comparing needs two")
        return 1
    current_entry = storage.select_run(entries, arguments.current)
    baseline_entry = storage.select_run(entries, arguments.baseline)
    if current_entry["run_id"] == baseline_entry["run_id"]:
        print(f"  [FAIL] current and baseline are the same run ({current_entry['run_id']})")
        return 1
    current = storage.load_measurement(arguments.benchmark, current_entry["run_id"])
    baseline = storage.load_measurement(arguments.benchmark, baseline_entry["run_id"])
    result = comparison.compare_documents(current, baseline, threshold=arguments.threshold)
    if arguments.json:
        print(json.dumps(result, indent=2))
    else:
        print("")
        print(reporting.render_comparison(result, top=arguments.top, markdown=arguments.format == "markdown"))
    if arguments.fail_on_regression:
        offending = comparison.significant_regressions(result, include_unjudged=arguments.include_unjudged)
        if offending:
            if not arguments.json:
                print(f"\n  [FAIL] {len(offending)} regression(s) trip the gate")
            return 2
        if not arguments.json:
            print("\n  [OK] no regression trips the gate")
    return 0


def command_import(arguments: argparse.Namespace) -> int:
    """Imports one capture file as a stored measurement."""
    try:
        result = capture_import.import_capture(
            Path(arguments.file),
            label=arguments.label,
            notes=arguments.note,
            argv=sys.argv,
        )
    except capture_import.CaptureImportError as error:
        print(f"  [FAIL] {error}", file=sys.stderr)
        return 1
    document = result["document"]
    if arguments.json:
        print(
            json.dumps(
                {
                    "benchmark": result["benchmark"],
                    "run_id": result["run_id"],
                    "measurement": result["measurement"],
                    "attachment": result["attachment"],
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
                    "breakdowns": [
                        {"id": breakdown["id"], "metric_ids": breakdown["metric_ids"]}
                        for breakdown in document["breakdowns"]
                    ],
                },
                indent=2,
            )
        )
        return 0
    print(f"\n  Imported {result['measurement']}")
    print(
        f"  {document['benchmark']} · {document['run_id']} · "
        f"{len(document['metrics'])} metrics · {len(document['breakdowns'])} breakdowns"
    )
    print(f"  attachment: {result['attachment']}\n")
    print(reporting.render_run(document))
    return 0


def command_serve(arguments: argparse.Namespace) -> int:
    """Starts the viewer server in the foreground."""
    from core import viewer_server

    return viewer_server.serve(arguments.port, arguments.open)


def command_self_test(arguments: argparse.Namespace) -> int:
    """Checks the statistics and the comparison against known answers."""
    from core import self_test

    return self_test.run(arguments.only or "")


def build_parser() -> argparse.ArgumentParser:
    """The CLI's parser, one subcommand per command."""
    parser = argparse.ArgumentParser(
        prog="pill-mark.py",
        description="PillMark - run, store, compare and browse Pill performance measurements.",
        formatter_class=argparse.RawDescriptionHelpFormatter,
        epilog=(
            "examples:\n"
            "  pill-mark.py benchmarks\n"
            "  pill-mark.py run host_startup --repetitions 10 --label before\n"
            "  pill-mark.py compare host_startup\n"
            "  pill-mark.py serve --open\n"
        ),
    )
    commands = parser.add_subparsers(dest="command", metavar="<command>")
    # The store option every command that reads stored runs shares; `run`
    # hands it to the benchmark, whose own parser takes it.
    store_option = argparse.ArgumentParser(add_help=False)
    store_option.add_argument(
        MEASUREMENTS_DIRECTORY_OPTION,
        dest="measurements_dir",
        metavar="DIR",
        default=None,
        help=f"the measurement store to read (default: {repository_relative(DEFAULT_MEASUREMENTS_ROOT)})",
    )

    benchmarks_parser = commands.add_parser("benchmarks", help="list the benchmark scripts")
    benchmarks_parser.add_argument("--json", action="store_true", help="print JSON")
    benchmarks_parser.set_defaults(handler=command_benchmarks)

    run_parser = commands.add_parser(
        "run",
        help="run a benchmark and store the measurement",
        description="Runs one benchmark (or `all`). Every argument after the name goes to the "
        "benchmark: pill-mark.py run host_startup --help lists them.",
    )
    run_parser.add_argument("benchmark", help="the benchmark's name, or all")
    run_parser.add_argument("benchmark_arguments", nargs=argparse.REMAINDER, help="the benchmark's own arguments")
    run_parser.set_defaults(handler=command_run)

    list_parser = commands.add_parser("list", help="the stored runs, newest first", parents=[store_option])
    list_parser.add_argument("benchmark", nargs="?", default=None, help="one benchmark only")
    list_parser.add_argument("--limit", type=int, default=10, help="runs shown per benchmark (default: 10)")
    list_parser.add_argument("--json", action="store_true", help="print JSON")
    list_parser.set_defaults(handler=command_list)

    show_parser = commands.add_parser("show", help="one stored run's metrics", parents=[store_option])
    show_parser.add_argument("benchmark")
    show_parser.add_argument("run", nargs="?", default="latest", help="latest, previous, an index or part of a run id")
    show_parser.add_argument("--json", action="store_true", help="print the stored document")
    show_parser.set_defaults(handler=command_show)

    compare_parser = commands.add_parser(
        "compare",
        help="compare two stored runs",
        parents=[store_option],
        formatter_class=argparse.RawDescriptionHelpFormatter,
        description=(
            "Compares a run against a baseline, metric by metric. A change counts when the medians "
            f"differ by more than the threshold (default {comparison.NOISE_THRESHOLD * 100:.0f}%) AND "
            f"the rank test separates the runs (p < {comparison.SIGNIFICANCE_LEVEL}) with at least "
            f"{comparison.MINIMUM_SAMPLES} samples a side."
        ),
        epilog=(
            "selectors: latest | previous | <index, newest = 0> | <part of a run id or label>\n"
            "exit codes: 0 compared, 1 failed, 2 --fail-on-regression tripped"
        ),
    )
    compare_parser.add_argument("benchmark")
    compare_parser.add_argument("--current", default="latest", metavar="SELECTOR", help="default: latest")
    compare_parser.add_argument("--baseline", default="previous", metavar="SELECTOR", help="default: previous")
    compare_parser.add_argument(
        "--threshold", type=float, default=comparison.NOISE_THRESHOLD, help="noise threshold as a fraction"
    )
    compare_parser.add_argument("--format", choices=("text", "markdown"), default="text")
    compare_parser.add_argument(
        "--top",
        type=int,
        default=None,
        help="show the loudest N changes (in verdict order) instead of the whole tree; 0 shows the tree (default: the tree)",
    )
    compare_parser.add_argument("--json", action="store_true", help="print the comparison document")
    compare_parser.add_argument("--fail-on-regression", action="store_true", help="exit 2 on a significant regression")
    compare_parser.add_argument(
        "--include-unjudged",
        action="store_true",
        help="let the gate also trip on worse changes it could not judge (noise, too few samples)",
    )
    compare_parser.set_defaults(handler=command_compare)

    import_parser = commands.add_parser(
        "import",
        help="import a capture or trace as a stored measurement",
        description="Imports one pill-capture version 3 capture or game trace as a stored run, "
        "with one metric per capture metric, channel breakdowns and scope metrics.",
        parents=[store_option],
    )
    import_parser.add_argument("file", help="path to the capture or trace JSON Lines file")
    import_parser.add_argument("--label", default="", help="a name for the run, shown in every listing")
    import_parser.add_argument("--note", action="append", default=[], help="a sentence stored with the run (repeatable)")
    import_parser.add_argument("--json", action="store_true", help="print one result object on stdout")
    import_parser.set_defaults(handler=command_import)

    serve_parser = commands.add_parser(
        "serve",
        help="start the PillMark viewer",
        description="Starts the viewer. With --measurements-dir it shows that store, and the runs "
        "started from the page are stored there too.",
        parents=[store_option],
    )
    serve_parser.add_argument("--port", type=int, default=5180, help="default: 5180")
    serve_parser.add_argument("--open", action="store_true", help="open the viewer in a browser")
    serve_parser.set_defaults(handler=command_serve)

    self_test_parser = commands.add_parser("self-test", help="check the statistics against known answers")
    self_test_parser.add_argument(
        "--only",
        default="",
        help="run only the checks whose name contains this text",
    )
    self_test_parser.set_defaults(handler=command_self_test)
    return parser


def main() -> int:
    """Parses the command line and runs the command."""
    parser = build_parser()
    arguments = parser.parse_args()
    if not getattr(arguments, "handler", None):
        parser.print_help()
        return 1
    # `run` leaves the option to the benchmark's own parser.
    use_measurements_root(getattr(arguments, "measurements_dir", None))
    try:
        return arguments.handler(arguments)
    except storage.StorageError as error:
        print(f"  [FAIL] {error}", file=sys.stderr)
        return 1
    except KeyboardInterrupt:
        print("\n  [ABORT] Interrupted.", file=sys.stderr)
        return 130


if __name__ == "__main__":
    sys.exit(main())
