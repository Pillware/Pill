"""
Terminal colours and byte sizes for the devops scripts' output.

REQUIREMENTS: Python 3.8+ (standard library only).

DESCRIPTION
    The one colour and size vocabulary the scripts share. Nothing here imports
    host plumbing (`core.suite_common`), so a lint or a build check can print
    its coloured verdict without pulling in the host-process modules.

    The enable check honours `NO_COLOR` and checks that stdout is a terminal;
    on Windows it turns on virtual-terminal processing first. Two palettes name
    the escape codes: `PLAIN` is the suite output's palette and `BOLD` the
    check reports' palette, so neither output changes now the codes live here.

USAGE
  from core.console import BOLD, colorize, format_size

  print(colorize("PASS", BOLD.green))
  print(format_size(1536))   # "1.5 KiB"

--- SCRIPT ---
"""

import os
import sys
from typing import NamedTuple


class Palette(NamedTuple):
    """One set of ANSI escape codes."""

    reset: str
    bold: str
    dim: str
    red: str
    green: str
    yellow: str
    blue: str
    magenta: str
    cyan: str


# The suite output's palette: plain 30-range colours and a dim style.
PLAIN = Palette(
    "\033[0m",
    "\033[1m",
    "\033[2m",
    "\033[31m",
    "\033[32m",
    "\033[33m",
    "\033[34m",
    "\033[35m",
    "\033[36m",
)
# The check reports' palette: bold status colours.
BOLD = Palette(
    "\033[0m",
    "\033[1m",
    "\033[2m",
    "\033[0;31m",
    "\033[0;32m",
    "\033[1;33m",
    "\033[34m",
    "\033[35m",
    "\033[0;36m",
)


def _enable_windows_ansi() -> bool:
    """Enables ANSI color processing on Windows terminals when possible."""
    if os.name != "nt":
        return True
    try:
        import ctypes

        kernel32 = ctypes.windll.kernel32
        standard_output_handle = -11
        enable_virtual_terminal_processing = 0x0004

        handle = kernel32.GetStdHandle(standard_output_handle)
        if handle == 0:
            return False
        mode = ctypes.c_uint32()
        if kernel32.GetConsoleMode(handle, ctypes.byref(mode)) == 0:
            return False
        new_mode = mode.value | enable_virtual_terminal_processing
        if kernel32.SetConsoleMode(handle, new_mode) == 0:
            return False
        return True
    except Exception:
        return False


def _detect_color_support() -> bool:
    """Returns True when stdout supports ANSI colors and NO_COLOR is not set."""
    if os.getenv("NO_COLOR"):
        return False
    if not sys.stdout.isatty():
        return False
    return _enable_windows_ansi()


USE_COLOR = _detect_color_support()


def colorize(text: str, color: str) -> str:
    """Wraps text in a color when the terminal supports it."""
    return f"{color}{text}{BOLD.reset}" if USE_COLOR else text


# The units a byte count is reduced through: binary multiples, stepping up
# until the value fits the next one or the list ends.
DEFAULT_SIZE_UNITS = ("B", "KiB", "MiB", "GiB", "TiB")


def format_size(byte_count: int, *, precision: int = 1, units=DEFAULT_SIZE_UNITS) -> str:
    """Formats a byte count with the largest unit that keeps it readable."""
    value = float(byte_count)
    for unit in units:
        if value < 1024.0 or unit == units[-1]:
            if unit == "B":
                return f"{int(value)} B"
            return f"{value:.{precision}f} {unit}"
        value /= 1024.0
    return f"{byte_count} B"
