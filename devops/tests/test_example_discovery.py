#!/usr/bin/env python3
"""
Discovery of example and benchmark projects: the `examples/` walk, the
benchmark walk, the extension glob and the curated catalogues.

PROTECTS: The rules that find example and benchmark projects, so a project added to `examples/`, `devops/benchmarks/projects/` or an extension's `examples/` is built without an edit and never silently skipped.
TIER: static

REQUIREMENTS: Python 3.11+ (standard library only).

DESCRIPTION
    `devops/tests/test_examples.py` builds every project `example_project_roots()`
    and `benchmark_project_roots()` return. That makes the two functions the one
    place a project can go missing: a project the walk does not reach is not
    built, and nothing fails - the suite simply has less to do and still exits 0.

    Both walk a folder with the same project-or-group rule
    (`project_directories`): a directory holding a `project_settings.yaml` is a
    project and is never looked inside, any other directory is a group. The
    checks below pin that rule against a temporary tree - a project, a group, a
    nested local group, a folder that is neither, a bookkeeping folder, a
    project's own build output and a group deeper than the walk goes.

    The extension half of the rule is the least obvious, because nothing named
    in `devops/` points at it: a module ships
    `modules/extensions/<extension>/examples/<name>/` - one level deeper when
    the extension sits in a group folder - and the glob finds it. The checks
    pin that rule, and the extension-folder rule it rests on, against a
    temporary tree, so they hold whether or not an extension currently ships an
    example, and they pin the real tree against handing out a path that does
    not exist.

    They also pin the curated catalogues, which name projects by role: every
    entry must exist and must be one the walk builds, so a rename surfaces here
    rather than as a suite failing to launch a project minutes later.

USAGE
    python devops/tests/test_example_discovery.py

EXAMPLE USAGE
    python devops/tests/test_example_discovery.py
"""

from __future__ import annotations

import sys
import tempfile
from pathlib import Path

SUITES_DIRECTORY = Path(__file__).resolve().parent
DEVOPS_ROOT = SUITES_DIRECTORY.parent
if str(DEVOPS_ROOT) not in sys.path:
    sys.path.insert(0, str(DEVOPS_ROOT))

from core.projects import (  # noqa: E402
    BENCHMARK_PROJECTS,
    OFFICIAL_EXAMPLE_PROJECTS,
    PROJECT_SETTINGS_FILENAME,
    benchmark_project_roots,
    example_project_roots,
    extension_example_roots,
    extension_folders,
    project_directories,
    project_settings_yaml,
)


def check(condition: bool, message: str, failures: list[str]) -> None:
    """Records one failed expectation, printing it as it happens."""
    if not condition:
        failures.append(message)
        print(f"  FAIL  {message}")


def build_extension_tree(root: Path) -> None:
    """Creates the temporary extension tree the discovery checks run against.

    Covers the five shapes the rule has to tell apart: a shipped example, a
    directory under `examples/` that is not a project, an extension with no
    `examples/` folder, an extension whose `examples/` folder is empty, and an
    extension inside a group folder.

    The trees carry no `modules/` folder: the example rule is the path, so a
    folder is extension-shaped exactly when it holds `examples/`.
    """
    (root / "audio" / "examples" / "demo").mkdir(parents=True)
    project_settings_yaml(root / "audio" / "examples" / "demo").write_text(
        'name: "Demo"\n', encoding="utf-8"
    )
    (root / "audio" / "examples" / "not_a_project").mkdir()
    (root / "spline").mkdir()
    (root / "empty" / "examples").mkdir(parents=True)
    grouped_example = root / "rendering" / "embedded_device" / "examples" / "preview"
    grouped_example.mkdir(parents=True)
    project_settings_yaml(grouped_example).write_text('name: "Preview"\n', encoding="utf-8")


def check_extension_glob(failures: list[str]) -> None:
    """Checks the extension glob against a temporary tree."""
    with tempfile.TemporaryDirectory() as temporary_directory:
        root = Path(temporary_directory)
        build_extension_tree(root)

        discovered = extension_example_roots(root)
        check(
            discovered
            == [
                root / "audio" / "examples" / "demo",
                root / "rendering" / "embedded_device" / "examples" / "preview",
            ],
            f"the glob finds exactly the shipped examples, got {discovered}",
            failures,
        )

        missing_root = extension_example_roots(root / "does_not_exist")
        check(missing_root == [], f"a missing root yields nothing, got {missing_root}", failures)

        (root / "spline" / "examples" / "second" ).mkdir(parents=True)
        project_settings_yaml(root / "spline" / "examples" / "second").write_text(
            'name: "Second"\n', encoding="utf-8"
        )
        discovered = extension_example_roots(root)
        check(
            [path.name for path in discovered] == ["demo", "preview", "second"],
            f"every extension folder is discovered in sorted order, got "
            f"{[path.name for path in discovered]}",
            failures,
        )


def make_project(directory: Path) -> None:
    """Creates a minimal project directory: the folder and its settings file."""
    directory.mkdir(parents=True)
    project_settings_yaml(directory).write_text('name: "Project"\n', encoding="utf-8")


def build_examples_tree(root: Path) -> None:
    """Creates the temporary `examples/`-shaped tree the project walk runs against.

    Covers every shape the walk has to tell apart: a project directly under the
    root, a group of two projects, the local checkout holding a flat project
    and a group of its own, a folder that is neither, a bookkeeping folder, a
    project whose build output looks like a project, and a group nested one
    level deeper than the walk goes.
    """
    make_project(root / "solo")
    make_project(root / "cube" / "cube_rust")
    make_project(root / "cube" / "cube_csharp")
    (root / "cube" / "README.md").write_text("# Cube\n", encoding="utf-8")
    make_project(root / "local" / "flat")
    make_project(root / "local" / "demo" / "demo_rust")
    (root / "empty").mkdir()
    make_project(root / "_bookkeeping" / "hidden")
    make_project(root / "solo" / "target" / "generated")
    make_project(root / "local" / "deep" / "deeper" / "too_deep")


def check_project_walk(failures: list[str]) -> None:
    """Checks the project-or-group walk against a temporary tree."""
    with tempfile.TemporaryDirectory() as temporary_directory:
        root = Path(temporary_directory)
        build_examples_tree(root)

        discovered = project_directories(root, group_depth=2)
        expected = [
            root / "cube" / "cube_csharp",
            root / "cube" / "cube_rust",
            root / "local" / "demo" / "demo_rust",
            root / "local" / "flat",
            root / "solo",
        ]
        check(
            discovered == expected,
            f"the walk finds every project two group levels deep, never inside a project, "
            f"in path order, got {[str(path.relative_to(root)) for path in discovered]}",
            failures,
        )

        shallow = project_directories(root, group_depth=0)
        check(
            shallow == [root / "solo"],
            f"a walk with no group levels finds only the root's own projects, got {shallow}",
            failures,
        )

        missing_root = project_directories(root / "does_not_exist", group_depth=2)
        check(missing_root == [], f"a missing root yields nothing, got {missing_root}", failures)


def check_real_tree(failures: list[str]) -> None:
    """Checks the discovery against the checkout this suite runs in."""
    discovered = example_project_roots()
    check(bool(discovered), "the real tree yields at least one example project", failures)

    missing = [path for path in discovered if not (path / PROJECT_SETTINGS_FILENAME).is_file()]
    check(
        not missing,
        f"every discovered root holds a {PROJECT_SETTINGS_FILENAME}, missing: "
        f"{[str(path) for path in missing]}",
        failures,
    )

    benchmarks = benchmark_project_roots()
    check(bool(benchmarks), "the real tree yields at least one benchmark project", failures)

    extension_examples = extension_example_roots()
    unchecked = [path for path in extension_examples if path not in discovered]
    check(
        not unchecked,
        f"every extension example reaches example_project_roots, missing: "
        f"{[str(path) for path in unchecked]}",
        failures,
    )


def build_extension_folder_tree(root: Path) -> None:
    """A tree of extension folders: one directly under the root, one inside a
    group folder, and a bookkeeping folder at each level."""
    (root / "audio" / "modules" / "runtime").mkdir(parents=True)
    (root / "rendering" / "embedded_device" / "modules" / "runtime").mkdir(parents=True)
    (root / "rendering" / "_hidden" / "modules" / "runtime").mkdir(parents=True)
    (root / "_anchor" / "group" / "modules" / "runtime").mkdir(parents=True)


def check_extension_folders(failures: list[str]) -> None:
    """Checks that the rule tells an extension folder from a group folder."""
    with tempfile.TemporaryDirectory() as temporary_directory:
        root = Path(temporary_directory)
        build_extension_folder_tree(root)

        discovered = extension_folders(root)
        check(
            discovered == [root / "audio", root / "rendering" / "embedded_device"],
            f"an extension folder and a group's child are found, got {discovered}",
            failures,
        )


def check_catalogue(
    catalogue_name: str, catalogue: dict[str, Path], walked: list[Path], failures: list[str]
) -> None:
    """Checks that every entry of a role catalogue names a project on disk the walk builds."""
    missing = [
        name for name, path in catalogue.items() if not (path / PROJECT_SETTINGS_FILENAME).is_file()
    ]
    check(
        not missing,
        f"every {catalogue_name} entry exists on disk, missing: {missing}",
        failures,
    )
    unwalked = [name for name, path in catalogue.items() if path not in walked]
    check(
        not unwalked,
        f"every {catalogue_name} entry is a project the build sweep walks, not reached: {unwalked}",
        failures,
    )


def main() -> int:
    """Runs the discovery checks and returns the suite's exit code."""
    failures: list[str] = []
    check_project_walk(failures)
    check_extension_glob(failures)
    check_extension_folders(failures)
    check_real_tree(failures)
    check_catalogue(
        "OFFICIAL_EXAMPLE_PROJECTS", OFFICIAL_EXAMPLE_PROJECTS, example_project_roots(), failures
    )
    check_catalogue("BENCHMARK_PROJECTS", BENCHMARK_PROJECTS, benchmark_project_roots(), failures)
    if failures:
        return 1
    print(
        "  PASS  example discovery: the project walk finds every project two group "
        "levels deep and never one inside a project, the extension glob finds a "
        "shipped example and ignores a bare directory, the extension-folder rule "
        "finds a group's child, the real tree hands out no missing project, and "
        "every catalogue entry exists and is walked"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
