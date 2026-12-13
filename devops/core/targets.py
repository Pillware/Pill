"""
Build targets: the spelling one command line uses, and the resolver behind it.

REQUIREMENTS: Python 3.8+ (standard library only), and the Rust toolchain on
              PATH for the resolution itself.

DESCRIPTION
    A build is spelled `<frontend>` for a frontend's shared settings, or
    `<frontend>.<name>` for one named target - `embedded_device.esp32_c6`, `standalone`,
    `web`. The frontends are the three a project writes overrides for, and this
    module is the one place in the devops tooling that reads that spelling, so
    `pill.py` and the modules it calls agree on it.

    `resolved` answers what a build is: the settings resolver (`pill_settings`)
    reports its embedded device config, triple, chip, renderer and every value with its
    source.
    Nothing here reads `project_settings.yaml` itself.

USAGE
  from core.targets import parse, resolved

  frontend, name = parse("embedded_device.esp32_c6")

--- SCRIPT ---
"""

from typing import Optional, Tuple

from . import settings_tool
from .paths import REPOSITORY_ROOT

# The frontends a project writes overrides for, in the order the file may list
# them.
FRONTENDS = ("standalone", "web", "embedded_device")

# The name a target may not take: it is the frontend's shared settings.
GENERAL_SECTION = "general"


def parse(text: str) -> Tuple[str, Optional[str]]:
    """The `(frontend, name)` a `<frontend>[.<name>]` spelling describes.

    Raises ValueError with a message naming what is wrong: a frontend that does
    not exist, no name after the dot, or the reserved name `general`.
    """
    spelling = (text or "").strip()
    if not spelling:
        raise ValueError("a build target is `standalone`, `web` or `embedded_device`, or one of them followed by `.<target>`")
    frontend, _, name = spelling.partition(".")
    if frontend not in FRONTENDS:
        raise ValueError(
            f"`{spelling}` does not name a frontend; use "
            + ", ".join(FRONTENDS)
            + ", or one of them followed by `.<target>`"
        )
    if name == "" and "." in spelling:
        raise ValueError(f"`{spelling}` names no target after the dot")
    if name == GENERAL_SECTION:
        raise ValueError(
            f"`{spelling}` names `{GENERAL_SECTION}`, which is the frontend's shared "
            f"settings; write `{frontend}` for those"
        )
    return frontend, (name or None)


def render(spelling: Optional[str]) -> str:
    """The spelling a target takes, with `standalone` as the default."""
    return (spelling or "standalone").strip()


def resolved(project_root, spelling: Optional[str], read_local: bool = False) -> dict:
    """One project's settings, resolved for the build `spelling` names."""
    return settings_tool.resolve_build(
        REPOSITORY_ROOT, project_root, render(spelling), read_local
    )
