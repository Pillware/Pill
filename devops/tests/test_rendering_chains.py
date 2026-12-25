#!/usr/bin/env python3
"""
A committed .pipeline runs the frame a windowed build renders.

PROTECTS: The example's .pipeline loads by path and the renderer records its pass in the frame rendering chain with a positive draw count.
TIER: host

REQUIREMENTS
  - Python 3.8+
  - Rust toolchain (cargo) and a display: the rendering chain is only built
    with a surface, so this drives the windowed development host.

DESCRIPTION
    `devops/tests/projects/native` ships `res/pipelines/main.pipeline`, which names the
    project's own `dwdw.render_pass` by guid, and its `init` imports both and
    hands the rendering chain to `RenderingManager`. A rendering chain is only
    built when a surface exists, so the suite launches the windowed development
    host on that project and reads the renderer's observation line:

        rendering chain: <pass label>(<draws>) ...

    The line is printed once per change. The suite requires a line whose only
    entry is the project's pass with a positive draw count: that is the
    rendering chain the file describes actually running, and it cannot come
    from the built-in default rendering chain, whose passes carry the data
    crate's names.

    Nothing is edited; the host is terminated on every path. The project's DLL
    is rebuilt by the host itself when it is stale.

USAGE
  python devops/tests/test_rendering_chains.py [--timeout-scale S] [--skip-build]

EXAMPLE USAGE
  python devops/tests/test_rendering_chains.py
  python devops/tests/test_rendering_chains.py --skip-build

--- SCRIPT ---
"""

import argparse
import os
import re
import sys
from pathlib import Path

# Standalone-runnable: `devops/` holds `core`, and the suites sit beside it.
sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from core.projects import NATIVE_PROJECT_PATH, NATIVE_PROJECT_ROOT  # noqa: E402
from core.suite_common import (  # noqa: E402
    HOST_DEV_RENDERING,
    MODULES_ROOT,
    add_common_suite_arguments,
    ensure_host_lock,
    host_command,
    launch_process,
    prepare_host,
    run_suite_with_timing,
    terminate_process,
)

# =============================================================================
# Constants
# =============================================================================

PROJECT_ROOT = NATIVE_PROJECT_ROOT

# The renderer's G-buffer prepass line is logged at debug; a local settings
# override raises only that target for this run and is removed afterwards.
LOCAL_SETTINGS_PATH = PROJECT_ROOT / "project_settings.local.yaml"
LOCAL_SETTINGS = """\
host:
  logging:
    targets:
      engine::rendering: debug
"""

# The pass the committed chain names, as the artist named the file. The
# renderer labels a pass with its asset name, which is the path it was
# imported under.
PASS_LABEL = "dwdw.render_pass"

# A pass of the rendering chain the renderer installs for itself. Seeing one on
# the same line as the project's pass would mean the file's rendering chain
# never replaced it.
DEFAULT_RENDERING_CHAIN_LABEL = "pill.pbr.pass."

RENDERING_CHAIN_TOKEN = "rendering chain:"
ENTRY_PATTERN = re.compile(r"(?P<label>[^\s()]+)\((?P<draws>\d+)\)")

# The passes an owner appended after the surface's rendering chain. The
# project's fixture pass is scoped to editor views, so this windowed run's only
# surface - the game's own - must log the line with nothing appended to it.
APPEND_TOKEN = "append passes"
APPEND_PATTERN = re.compile(r'append passes\s*\|\s+surface=(?P<surface>\d+)\s+passes="(?P<passes>[^"]*)"')
APPEND_FIXTURE_PASS = "append_depth_probe.render_pass"

CUSTOM_VERTEX_SHADER = "shaders/gbuffer_custom_vertex_fragment.hlsl"
DISCARD_SHADER = "shaders/gbuffer_discard_fragment.hlsl"

# The host builds the project DLL on its first run; a cold one is slow.
RENDERING_CHAIN_TIMEOUT_SECONDS = 240


# =============================================================================
# Free functions
# =============================================================================


def rendering_chain_lines(text: str) -> list:
    """Every `rendering chain:` line in `text`, newest last."""
    return [line for line in text.splitlines() if RENDERING_CHAIN_TOKEN in line]


def append_lines(text: str) -> list:
    """Every `append passes` line in `text`, newest last."""
    return [
        match
        for match in APPEND_PATTERN.finditer(text)
    ]


def entries(line: str) -> list:
    """The (label, draws) pairs one rendering chain line lists."""
    return [
        (match.group("label"), int(match.group("draws")))
        for match in ENTRY_PATTERN.finditer(line.split(RENDERING_CHAIN_TOKEN, 1)[1])
    ]


def check(text: str) -> list:
    """Returns one `(ok, description)` pair per assertion over the log."""
    checks = []
    lines = rendering_chain_lines(text)
    with_pass = [
        (line, entries(line)) for line in lines
    ]
    with_pass = [
        (line, pairs) for line, pairs in with_pass
        if any(label == PASS_LABEL for label, _ in pairs)
    ]
    checks.append(
        (
            bool(with_pass),
            "the renderer logged a rendering chain naming '{}'".format(PASS_LABEL),
        )
    )
    if not with_pass:
        return checks

    line, pairs = with_pass[-1]
    project_pairs = [pair for pair in pairs if pair[0] == PASS_LABEL]
    checks.append(
        (
            len(project_pairs) == 1,
            "the rendering chain names the project's pass once",
        )
    )
    single = project_pairs[0] if project_pairs else (PASS_LABEL, 0)
    checks.append(
        (
            single[1] > 0,
            "the project's pass was handed draws ({})".format(single[1]),
        )
    )
    checks.append(
        (
            not any(DEFAULT_RENDERING_CHAIN_LABEL in label for label, _ in pairs),
            "the rendering chain is the file's, not the renderer's installed one",
        )
    )
    checks.append(
        (
            len(pairs) == 1,
            "the committed rendering chain holds exactly its one pass",
        )
    )
    # The project appends a pass of its own after the rendering chain, scoped
    # to editor views. This run draws the game's surface alone, so the append
    # machinery reports it there and the fixture stays off it: a pass appended
    # for every surface would draw over the game's picture.
    appended = append_lines(text)
    checks.append(
        (
            any(match.group("surface") == "0" for match in appended),
            "the renderer reported the passes appended after the rendering chain",
        )
    )
    checks.append(
        (
            not any(
                APPEND_FIXTURE_PASS in match.group("passes")
                for match in appended
                if match.group("surface") == "0"
            ),
            "the fixture's append pass stays off the game's surface",
        )
    )
    path_lines = [line for line in text.splitlines() if "gbuffer prepass path" in line]
    custom_path = [
        line
        for line in path_lines
        if CUSTOM_VERTEX_SHADER in line and 'path="custom-vertex"' in line
    ]
    discard_path = [
        line
        for line in path_lines
        if DISCARD_SHADER in line and 'path="discard"' in line
    ]
    checks.append(
        (
            len(custom_path) == 1,
            "the custom-vertex shader is named once on the custom-vertex prepass path",
        )
    )
    checks.append(
        (
            len(discard_path) == 1,
            "the discard shader is named once on the discard prepass path",
        )
    )
    warnings = [
        line
        for line in text.splitlines()
        if "gbuffer custom vertex position is not invariant" in line
        and CUSTOM_VERTEX_SHADER in line
    ]
    checks.append(
        (
            len(warnings) == 1,
            "the custom-vertex shader without an invariant position warns once",
        )
    )
    return checks


def main() -> int:
    """Builds the windowed host, runs the project, checks the rendering chain line."""
    parser = argparse.ArgumentParser(
        description="Run the committed .pipeline through the windowed host."
    )
    add_common_suite_arguments(parser)
    arguments = parser.parse_args()
    scale = arguments.timeout_scale

    print("\n  Rendering chain suite")
    print("  Project: {}".format(PROJECT_ROOT))
    ensure_host_lock()
    if not prepare_host(HOST_DEV_RENDERING, arguments):
        return 1

    local_settings_original = (
        LOCAL_SETTINGS_PATH.read_bytes() if LOCAL_SETTINGS_PATH.exists() else None
    )
    LOCAL_SETTINGS_PATH.write_text(LOCAL_SETTINGS, encoding="utf-8")
    try:
        environment = dict(os.environ, PROJECT_PATH=NATIVE_PROJECT_PATH)
        process, monitor = launch_process(
            host_command(HOST_DEV_RENDERING), MODULES_ROOT, environment
        )
        failures = 0
        try:
            if not monitor.wait_for(RENDERING_CHAIN_TOKEN, RENDERING_CHAIN_TIMEOUT_SECONDS * scale):
                print("  [FAIL] the renderer logged no rendering chain; the last output was:")
                print(monitor.output_since(0)[-1500:])
                return 1
            # The rendering chain line is printed once per change and a later
            # reload can log it again; give the frame loop a moment to settle
            # before reading.
            monitor.wait_for(PASS_LABEL, 30 * scale)

            for ok, description in check(monitor.output_since(0)):
                print("  [{}] {}".format("OK" if ok else "FAIL", description))
                if not ok:
                    failures += 1
            if failures:
                print("\n  Rendering chain lines seen:")
                for line in rendering_chain_lines(monitor.output_since(0)):
                    print("    " + line.strip())
        finally:
            print("\n  [CLEANUP] Stopping the windowed host...")
            terminate_process(process, monitor)
    finally:
        if local_settings_original is None:
            LOCAL_SETTINGS_PATH.unlink(missing_ok=True)
        else:
            LOCAL_SETTINGS_PATH.write_bytes(local_settings_original)

    if failures:
        print("\n  [FAIL] {} check(s) failed".format(failures))
        return 1
    print("\n  [OK] the committed rendering chain runs the frame")
    return 0


if __name__ == "__main__":
    sys.exit(run_suite_with_timing(main))
