#!/usr/bin/env python3
"""Shader conformance: the software renderer's two implementations, one corpus.

PROTECTS: every entry of the software renderer's conformance corpus - a built-in shader rewritten to mean the same maths - draws the same picture through the generated stage and through the interpreter, within one RGB565 step per channel.
TIER: build

REQUIREMENTS: Python 3.8+ (standard library only), `cargo` on PATH.

DESCRIPTION
    The renderer draws a shader either as the code the translator generated for
    it or as a program interpreted from its text, and an edit switches one for
    the other. Nothing in the gate used to check that the two agree.

    The corpus lives in the renderer's own tests, because the comparison draws
    through the crate's internals:
    `modules/extensions/rendering/pill_software_renderer/modules/runtime/core/src/interpret.rs`,
    the `conformance` module. Each entry is a built-in rewritten so it means the
    same maths; the generated stage draws one triangle, the interpreter draws
    the same triangle, and the two RGB565 buffers must agree within one step per
    channel. Two guards beside the corpus keep it honest: a rewrite that changes
    the picture must be caught, and a draw that paints one colour is refused.

    `devops/ci_cd/verify.py` runs no step for this crate's unit tests, so this
    suite is what keeps the corpus from rotting.

USAGE
  python devops/tests/test_shader_conformance.py [--timeout-scale S]

    --timeout-scale  multiply the cargo timeout for a slow machine (default: 1)

  Exit status: 0 when every entry agrees, 1 when one disagrees or the crate
  does not build, 2 when cargo is missing.

EXAMPLE USAGE
  python devops/tests/test_shader_conformance.py
  python devops/tests/test_shader_conformance.py --timeout-scale 2

--- SCRIPT ---
"""

import argparse
import re
import shutil
import subprocess
import sys
from pathlib import Path

MODULES = Path(__file__).resolve().parents[2] / "modules"

# The crate and the filter that select the corpus and its guards.
PACKAGE = "pill_software_renderer"
FEATURE = "interpreter"
FILTER = "conformance"

# A cold build of the crate and its dependencies takes a few minutes.
CARGO_TIMEOUT_SECONDS = 600


def cargo_test(timeout_seconds: float):
    """Runs the filtered test and returns its exit code and combined output."""
    command = [
        "cargo",
        "test",
        "--package",
        PACKAGE,
        "--features",
        FEATURE,
        "--lib",
        FILTER,
    ]
    completed = subprocess.run(
        command,
        cwd=str(MODULES),
        capture_output=True,
        text=True,
        timeout=timeout_seconds,
    )
    return completed.returncode, completed.stdout + completed.stderr


def passed_count(output: str) -> int:
    """How many tests the run reported passing, summed over its binaries."""
    return sum(int(count) for count in re.findall(r"test result: ok\. (\d+) passed", output))


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument(
        "--timeout-scale",
        type=float,
        default=1.0,
        help="multiply the cargo timeout for a slow machine",
    )
    arguments = parser.parse_args()

    if shutil.which("cargo") is None:
        print("  FAIL  cargo is not on PATH, so the corpus cannot be run")
        return 2

    exit_code, output = cargo_test(CARGO_TIMEOUT_SECONDS * arguments.timeout_scale)
    if exit_code != 0:
        print(output)
        print("  FAIL  the shader conformance tests did not pass")
        return 1

    passed = passed_count(output)
    if passed == 0:
        print(output)
        print(
            "  FAIL  the filter '{}' selected no test, so the corpus did not run".format(
                FILTER
            )
        )
        return 1

    print("  PASS  {} shader conformance tests, both implementations agreeing".format(passed))
    return 0


if __name__ == "__main__":
    sys.exit(main())
