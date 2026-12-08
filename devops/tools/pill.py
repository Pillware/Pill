#!/usr/bin/env python3

# REQUIREMENTS: Python 3.11+, PyYAML, and the Rust toolchain on PATH. A C#
#               project also needs the .NET SDK, a web build needs
#               `wasm-pack` and the `wasm32-unknown-unknown` target, and an
#               embedded device build needs the espup `esp` toolchain with ESP-IDF
#               exported.

# DESCRIPTION: One command for a project's three questions: run it, ship it,
#   show its settings.
#
#   `run` is always a development run on this machine - the host, or with
#   `--web` the page built into the project's `build/web`. `build` produces
#   the artifact its build target asks for: a standalone executable or an
#   ESP-IDF image, or for the web frontend a module with its page and asset
#   pack in the build's dated folder. `settings` lists every declared setting,
#   or prints one project's resolved values with where each came from.
#
#   A build is spelled `--build-target <frontend>[.<name>]` - `embedded_device.esp32_c6`,
#   `standalone`, `web` - and `build` means `standalone` without one. The
#   triple is never written on this line: it comes from the embedded device config, and
#   the settings resolver reports it.
#
#   The two languages have a profile each. `--rust-profile <name>` is cargo's
#   profile for `build` (`release` by default). `--csharp-profile
#   debug|release` is how a C# project is built: `debug` by default for `run`,
#   so a debugger can step through it, and `release` by default for `build`.
#
#   This script is the front door only; the work lives in `devops/core/`:
#   `cli.py` (this command line), `run.py`, `build.py`, `web.py` and the
#   settings bridge `settings_tool.py`.

# USAGE: python devops/tools/pill.py run      <project> [--editor]
#                                                      [--web] [--headless]
#                                                      [--csharp-profile debug|release]
#        python devops/tools/pill.py build    <project> [--build-target T]
#                                                      [--rust-profile <name>]
#                                                      [--csharp-profile debug|release]
#                                                      [--csharp-aot] [--analyze-size]
#                                                      [--no-wasm-opt]
#        python devops/tools/pill.py settings [<project>] [--build-target T]
#          shared flags: --local_project_settings, --print-command

# EXAMPLE USAGE:
#   python devops/tools/pill.py run examples/pills/pills_rust
#   python devops/tools/pill.py run devops/tests/projects/native --editor --print-command
#   python devops/tools/pill.py build examples/cube_esp32/cube_esp32_rust --build-target embedded_device.esp32_c6
#   python devops/tools/pill.py build devops/tests/projects/scene --build-target web
#   python devops/tools/pill.py run devops/tests/projects/managed --csharp-profile release
#   python devops/tools/pill.py settings devops/tests/projects/native

# --- SCRIPT ---

# Standard library
import sys
from pathlib import Path

# The devops package, which holds the modules this line dispatches to.
sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from core.cli import main  # noqa: E402 - the path is set above

if __name__ == "__main__":
    sys.exit(main())
