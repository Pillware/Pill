"""
Cold builds without losing the build cache: set it aside, build, put it back.

REQUIREMENTS: Python 3.11+ (standard library only).

DESCRIPTION
    A clean-build measurement needs the build directories gone, but they are
    the person's build cache, and rebuilding it costs minutes. `ColdBuildDirectories`
    renames each directory to `<name>.pill-mark_set_aside` beside it (an instant
    rename on the same volume), lets the benchmark build from nothing, deletes
    what the benchmark built (`clear`, between repetitions and at the end), and
    renames the originals back.

    A run that dies without its cleanup (a killed terminal, a power cut)
    leaves the `.pill-mark_set_aside` folders behind. The next run that sets the
    same directories aside finds them first and puts them back - deleting
    whatever was built into the live folders since, which is only cache - so
    an interrupted run never costs more than one rebuild.

    Directories that do not exist are simply absent again at the end.

--- SCRIPT ---
"""

# Standard library
import os
import shutil
import stat
import sys
import time
from pathlib import Path
from typing import Callable, List, Optional, Sequence

# Current package
from .locations import repository_relative
from .processes import BenchmarkFailure

SET_ASIDE_SUFFIX = ".pill-mark_set_aside"
# A rename or delete on Windows fails while an antivirus or indexer holds a
# file open for a moment; a few spaced retries ride that out.
FILE_SYSTEM_RETRY_COUNT = 6
FILE_SYSTEM_RETRY_DELAY_SECONDS = 1.0


def _retry(action: Callable[[], None], description: str) -> None:
    """Runs a file system action, retrying while Windows reports the files busy."""
    for attempt in range(1, FILE_SYSTEM_RETRY_COUNT + 1):
        try:
            action()
            return
        except PermissionError as error:
            if attempt == FILE_SYSTEM_RETRY_COUNT:
                raise BenchmarkFailure(
                    f"{description} failed: {error}. Close any program using these files "
                    "(an editor, a host, a debugger) and run again."
                ) from error
            time.sleep(FILE_SYSTEM_RETRY_DELAY_SECONDS)


def _clear_read_only_and_retry(function: Callable[[str], None], path: str, _exception_information: object) -> None:
    """`shutil.rmtree`'s error hook: clears a read-only bit, then deletes again."""
    os.chmod(path, stat.S_IWRITE)
    function(path)


def remove_tree(directory: Path) -> None:
    """Deletes `directory` and everything in it; nothing happens when it does not exist."""
    if not directory.exists():
        return
    # Python 3.12 renamed the hook argument; both receive (function, path, error).
    if sys.version_info >= (3, 12):
        delete = lambda: shutil.rmtree(directory, onexc=_clear_read_only_and_retry)  # noqa: E731
    else:
        delete = lambda: shutil.rmtree(directory, onerror=_clear_read_only_and_retry)  # noqa: E731
    _retry(delete, f"deleting {repository_relative(directory)}")


def _set_aside_path(directory: Path) -> Path:
    """Where `directory` waits while a cold build runs."""
    return directory.with_name(directory.name + SET_ASIDE_SUFFIX)


class ColdBuildDirectories:
    """Build directories set aside for the length of a `with` block.

    Inside the block the directories do not exist until a build creates them;
    `clear()` deletes what was built so the next build is cold again. Leaving
    the block deletes what was built and puts the originals back.
    """

    def __init__(self, directories: Sequence[Path], log: Optional[Callable[[str], None]] = None) -> None:
        self.directories: List[Path] = [Path(directory) for directory in directories]
        self._log = log or (lambda message: print(message, flush=True))

    def _restore_interrupted_run(self, directory: Path) -> None:
        """Puts back the original a run that died left set aside."""
        set_aside = _set_aside_path(directory)
        if not set_aside.exists():
            return
        self._log(
            f"  [RESTORE] {repository_relative(set_aside)} was left by an interrupted run; putting it back "
            f"(the build in {repository_relative(directory)} since then is deleted)"
        )
        remove_tree(directory)
        _retry(lambda: set_aside.rename(directory), f"restoring {repository_relative(directory)}")

    def __enter__(self) -> "ColdBuildDirectories":
        for directory in self.directories:
            self._restore_interrupted_run(directory)
        # Each existing directory moves aside; a missing one stays missing.
        for directory in self.directories:
            if directory.exists():
                set_aside = _set_aside_path(directory)
                self._log(f"  [SET ASIDE] {repository_relative(directory)} -> {set_aside.name}")
                _retry(lambda: directory.rename(set_aside), f"setting {repository_relative(directory)} aside")
        return self

    def clear(self) -> None:
        """Deletes everything built into the directories since they were set aside."""
        for directory in self.directories:
            if directory.exists():
                self._log(f"  [CLEAN] deleting the benchmark's build in {repository_relative(directory)}")
                remove_tree(directory)

    def __exit__(self, *exception_information: object) -> None:
        self.clear()
        for directory in self.directories:
            set_aside = _set_aside_path(directory)
            if set_aside.exists():
                self._log(f"  [RESTORE] {set_aside.name} -> {repository_relative(directory)}")
                _retry(lambda: set_aside.rename(directory), f"restoring {repository_relative(directory)}")
