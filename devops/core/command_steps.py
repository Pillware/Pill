#!/usr/bin/env python3

# DESCRIPTION: One command a `pill.py` command runs, and how its sequence is
#   printed by `--print-command`.
#
#   A step names the folder it runs in and the environment variables it adds.
#   Printing all of a build's steps, not only the cargo line, is what lets a
#   reader see that baking the settings and generating the bundle come first:
#   a copied `cargo build` does not make a shipping program by itself.

# --- SCRIPT ---

# Standard library
from dataclasses import dataclass, field
from pathlib import Path
from typing import Dict, List


@dataclass(frozen=True)
class CommandStep:
    """One command, the folder it runs in, and the variables it adds."""

    description: str
    directory: Path
    command: List[str]
    environment: Dict[str, str] = field(default_factory=dict)


def _display_directory(directory: Path, root: Path) -> str:
    """The folder as it reads from `root`, with a trailing slash."""
    try:
        relative = directory.relative_to(root)
    except ValueError:
        relative = directory
    text = relative.as_posix()
    if text == ".":
        return "the repository root"
    return text.rstrip("/") + "/"


def _environment_assignment(name: str, value: str) -> str:
    """One `NAME=value`, quoted when the value is empty or holds a space."""
    if not value or " " in value:
        return f'{name}="{value}"'
    return f"{name}={value}"


def format_steps(steps: List[CommandStep], root: Path) -> str:
    """The copyable description of every step, in the order they run."""
    lines: List[str] = []
    for number, step in enumerate(steps, 1):
        lines.append(f"# {number}. {step.description}")
        lines.append(f"# from {_display_directory(step.directory, root)}")
        if step.environment:
            assignments = " ".join(
                _environment_assignment(name, value)
                for name, value in step.environment.items()
            )
            lines.append(f"# environment: {assignments}")
        lines.append(" ".join(str(part) for part in step.command))
    return "\n".join(lines)


def print_steps(steps: List[CommandStep], root: Path) -> None:
    """Prints every step's description, folder, environment and command."""
    print(format_steps(steps, root))
