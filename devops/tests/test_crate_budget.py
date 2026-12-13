"""
Guards the size of the external crate graph each posture builds.

PROTECTS: The external crates the engine's postures compile stay at the recorded
          set: a new one names itself here, a removed one is reported, and a
          second version of a crate is only allowed when it is on the list.
TIER: static
SETS: engine

REQUIREMENTS
  - Python 3.8+
  - cargo on PATH. Reads `cargo tree --locked` only; nothing is built, so a run
    takes a few seconds.

DESCRIPTION
    `test_engine_feature_drift.py` keeps every build resolving the same
    features; nothing kept the graph from growing. Adding a dependency was
    invisible until someone counted by hand, and the counts in the dependency
    report had to be re-measured from scratch each time.

    This suite records the external packages each posture compiles - name and
    version, for one fixed target so the numbers mean the same thing on every
    machine - in `crate_budget.json` beside it. A run compares:

      - growth: a package the posture did not build before fails the run and is
        named, so a new dependency is a decision with a visible line in the
        review;
      - shrink: a package that left is printed, since a deletion is the point
        of the budget and worth seeing, but does not fail;
      - duplicates: two versions of one crate fail unless the crate is on
        `allowed_duplicate_names`, because each duplicate is a second compile
        of the same code and a pair of types that do not meet. An allowlisted
        crate is also checked against the versions `allowed_duplicate_versions`
        records for it, so a third version of it is a new decision too.

    Deliberate changes rewrite the baseline with `--write-baseline`, which makes
    the new numbers part of the same commit as the manifest that caused them.

    The allowed duplicates are the pairs the ecosystem still forces: `syn` 2
    and 3 (macro crates mid-migration), `hashbrown` (the YAML crate's
    `indexmap` beside the pinned one), `rustc-hash` and `unicode-width` (egui's
    own crates), `windows-sys` 0.52 (winit) beside 0.61, and the `wgpu` family
    (the renderer's 31 beside the editor's 30, which egui-wgpu pins). Each one
    is a second compile of the same code, so a new entry here is a decision to
    be justified in review.

USAGE
  python devops/tests/test_crate_budget.py [--write-baseline] [--baseline PATH]

EXAMPLE USAGE
  python devops/tests/test_crate_budget.py
  python devops/tests/test_crate_budget.py --write-baseline

  Exit status: 0 when every posture matches, 1 on growth or an unlisted
  duplicate, 2 when cargo tree fails.
--- SCRIPT ---
"""

import argparse
import json
import re
import subprocess
import sys
from collections import defaultdict
from pathlib import Path
from typing import Dict, List, Set

REPOSITORY = Path(__file__).resolve().parents[2]
MODULES = REPOSITORY / "modules"
BASELINE_PATH = Path(__file__).resolve().parent / "crate_budget.json"

# A workspace crate prints its local path in parentheses; a registry crate does
# not, and a proc-macro prints `(proc-macro)` instead. Only the first is the
# engine itself.
WORKSPACE_PACKAGE = re.compile(r"\((?:[A-Za-z]:[\\/]|/)")

# The target the counts are taken for. One fixed target keeps the numbers
# comparable across machines and platforms: the graph of another target is a
# different set of crates, and mixing them would hide a Windows-only addition.
TARGET = "x86_64-pc-windows-msvc"

# The postures the budget covers, each by the cargo selection that builds it.
# `pill_core` is first because every other posture includes it: a crate that
# appears there has already grown all of them.
POSTURES: Dict[str, List[str]] = {
    "pill_core": ["-p", "pill_core"],
    "pill_player": ["-p", "pill_player"],
    "pill_development_host": ["-p", "pill_development_host"],
    "pill_editor": ["-p", "pill_editor"],
}

# A `cargo tree --prefix depth -f "{p}"` line: depth, then the package line.
TREE_LINE_PREFIX = "v"


class TreeError(Exception):
    """A `cargo tree` invocation that failed."""


def packages_of(selection: List[str]) -> Set[str]:
    """The external packages one posture compiles, as `name vX.Y.Z` strings.

    Workspace crates print a local path in parentheses; they are the engine
    itself, not dependencies, so they are left out.
    """
    completed = subprocess.run(
        [
            "cargo", "--color", "never", "tree", "--locked", "--target", TARGET,
            "-e", "normal,build",
            "--prefix", "depth", "-f", "{p}", *selection,
        ],
        cwd=str(MODULES),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    if completed.returncode != 0:
        raise TreeError(
            "cargo tree failed for {}:\n{}".format(" ".join(selection), completed.stderr[-800:])
        )
    packages = set()
    for line in completed.stdout.splitlines():
        stripped = line.strip()
        if not stripped or not stripped[0].isdigit():
            continue
        package = stripped.lstrip("0123456789").removesuffix(" (*)").strip()
        if WORKSPACE_PACKAGE.search(package):
            continue
        # A proc-macro prints `(proc-macro)`: it is a real dependency, so it
        # stays, under its name and version alone.
        package = package.replace(" (proc-macro)", "")
        if TREE_LINE_PREFIX not in package:
            continue
        packages.add(package)
    return packages


def duplicate_names(packages: Set[str]) -> Dict[str, List[str]]:
    """The crates one posture builds in more than one version, by crate name."""
    versions: Dict[str, List[str]] = defaultdict(list)
    for package in packages:
        name, _, version = package.partition(" ")
        versions[name].append(version)
    return {name: sorted(found) for name, found in versions.items() if len(found) > 1}


def load_baseline(path: Path) -> Dict:
    """The recorded budget, or an empty one when the file does not exist."""
    if not path.is_file():
        return {"target": TARGET, "postures": {}, "allowed_duplicate_names": [], "allowed_duplicate_versions": {}}
    return json.loads(path.read_text(encoding="utf-8"))


def duplicate_versions(measured: Dict[str, Set[str]]) -> Dict[str, List[str]]:
    """Every version each duplicated crate is built in, over all postures."""
    versions: Dict[str, Set[str]] = defaultdict(set)
    for packages in measured.values():
        for name, found in duplicate_names(packages).items():
            versions[name].update(found)
    return {name: sorted(found) for name, found in sorted(versions.items())}


def write_baseline(path: Path, measured: Dict[str, Set[str]], allowed_duplicates: List[str]) -> None:
    """Rewrites the baseline with what was just measured."""
    baseline = {
        "target": TARGET,
        "postures": {
            posture: {"count": len(packages), "crates": sorted(packages)}
            for posture, packages in measured.items()
        },
        "allowed_duplicate_names": allowed_duplicates,
        "allowed_duplicate_versions": duplicate_versions(measured),
    }
    path.write_text(json.dumps(baseline, indent=2) + "\n", encoding="utf-8")


def check_posture(posture: str, packages: Set[str], recorded: Dict) -> List[str]:
    """The growth lines for one posture, empty when it matches the budget."""
    before = set(recorded.get("crates") or [])
    if not before:
        return ["{} has no recorded budget".format(posture)]
    added = sorted(packages - before)
    if not added:
        return []
    return ["{} grew by {} crate(s): {}".format(posture, len(added), ", ".join(added))]


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[1])
    parser.add_argument(
        "--write-baseline",
        action="store_true",
        help="record the measured graph as the new budget",
    )
    parser.add_argument(
        "--baseline",
        type=Path,
        default=BASELINE_PATH,
        help="the budget file to compare against or rewrite",
    )
    arguments = parser.parse_args()

    baseline = load_baseline(arguments.baseline)
    allowed_duplicates = list(baseline.get("allowed_duplicate_names") or [])
    allowed_versions = baseline.get("allowed_duplicate_versions") or {}
    try:
        measured = {posture: packages_of(selection) for posture, selection in POSTURES.items()}
    except TreeError as error:
        print("error: {}".format(error), file=sys.stderr)
        return 2

    if arguments.write_baseline:
        write_baseline(arguments.baseline, measured, allowed_duplicates)
        for posture, packages in measured.items():
            print("  recorded {}: {} external crates".format(posture, len(packages)))
        print("  baseline rewritten: {}".format(arguments.baseline))
        return 0

    print("  target: {}  baseline: {}".format(TARGET, arguments.baseline.name))
    failures: List[str] = []
    for posture, packages in measured.items():
        recorded = (baseline.get("postures") or {}).get(posture) or {}
        count = len(packages)
        previous = recorded.get("count")
        print(
            "  {}: {} external crates{}".format(
                posture, count, "" if previous is None else " (was {})".format(previous)
            )
        )
        failures.extend(check_posture(posture, packages, recorded))
        left = sorted(set(recorded.get("crates") or []) - packages)
        if left:
            print("    left: {}".format(", ".join(left)))
        repeated = duplicate_names(packages)
        for name, versions in sorted(repeated.items()):
            line = "{} builds {} in {} versions: {}".format(
                posture, name, len(versions), ", ".join(versions)
            )
            if name in allowed_duplicates:
                print("    allowed duplicate: {}".format(line))
                recorded_versions = allowed_versions.get(name)
                if recorded_versions is not None:
                    unknown = sorted(set(versions) - set(recorded_versions))
                    if unknown:
                        failures.append(
                            "{} builds allowlisted {} in unrecorded version(s): {} (recorded: {})".format(
                                posture, name, ", ".join(unknown), ", ".join(recorded_versions)
                            )
                        )
            else:
                failures.append("unlisted duplicate: {}".format(line))

    print("-" * 70)
    for failure in failures:
        print("  [FAIL] {}".format(failure))
    if failures:
        print("  {} problem(s); rewrite the budget with --write-baseline once the change is meant".format(len(failures)))
        return 1
    print("  PASS  every posture matches its recorded external crate set")
    return 0


if __name__ == "__main__":
    sys.exit(main())
