#!/usr/bin/env python3

# REQUIREMENTS: Python 3.8+ (standard library only).

# DESCRIPTION: Checks the Pill-Docs guide against itself and against this
#   repository.
#
#   Three reports, all of them objective:
#     links   every relative Markdown link whose file or anchor does not exist
#     paths   every engine path the guide names in backticks that is not in the
#             tree
#     tokens  every line carrying a retired name from `retired_names.txt`
#
#   They exit 1 when they find anything: a dead path, a broken link or a
#   retired name in the guide is wrong, whoever looks at it. The drift report,
#   which only warns, is a separate mode.
#
#   Nothing here is Pill-specific except the two roots, which are arguments:
#   the Pill-Docs workflow calls this file with `--engine _engine`, and a
#   checkout on a machine without the guide skips cleanly instead of failing.

# USAGE: python devops/guide/check_guide.py
#          [--engine PATH] [--guide PATH] [--only REPORT] [--files PAGE ...]
#          --engine PATH    the engine checkout the paths are resolved against
#                           (default: two folders above this file)
#          --guide PATH     the guide's folder (default: ../Pill-Docs/guide)
#          --only REPORT    one of links, paths, tokens
#          --files PAGE     check these pages instead of the whole guide
#
#   Exit codes: 0 clean, or skipped because the guide is not checked out; 1 a
#   problem was reported.

# Standard library
import argparse
import html
import re
import sys
from pathlib import Path

# The repository this file lives in: devops/guide/check_guide.py is two folders
# below the root that the guide's paths are resolved against.
DEFAULT_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_GUIDE = DEFAULT_ROOT.parent / "Pill-Docs" / "guide"

# Only these prefixes name a path in the engine repository. Everything else in
# backticks is a project path, a crate module path or prose.
ENGINE_PREFIXES = ("modules/", "devops/", "examples/", ".github/")

# Paths the guide uses to stand for something that is not in the repository: the
# reader's own project, a gitignored local project, a folder relative to an
# extension rather than to the repository root, a file a run creates, and the
# invented `pill_health` extension the editor pages use in their examples.
PLACEHOLDERS = (
    "examples/my_project",
    "examples/local",
    "modules/runtime",
    "modules/target",
    "modules/extensions/pill_health",
)

LINK = re.compile(r"(?<!!)\[[^\]]*\]\(([^)\s]+)(?:\s+\"[^\"]*\")?\)")
BACKTICK = re.compile(r"`([^`\n]+)`")
HEADING = re.compile(r"^#{1,6}\s+(.*)$")
INLINE_MARKUP = re.compile(r"[`*]")


def anchor_of(heading):
    """The anchor a Markdown viewer derives from a heading line."""
    text = INLINE_MARKUP.sub("", html.unescape(heading)).strip().lower()
    kept = "".join(
        character for character in text if character.isalnum() or character in " -_"
    )
    return kept.replace(" ", "-")


def anchors(page):
    """Every anchor a page defines."""
    found = set()
    for line in page.read_text(encoding="utf-8", errors="replace").splitlines():
        match = HEADING.match(line)
        if match:
            found.add(anchor_of(match.group(1)))
    return found


def pages_in(guide, files):
    """The pages to check: the given ones, or every page in the guide."""
    if files:
        return [Path(file) for file in files]
    return sorted(guide.rglob("*.md"))


def relative_links(page, guide):
    """Every relative link in one page, with the target it should resolve to."""
    found = []
    for match in LINK.finditer(page.read_text(encoding="utf-8", errors="replace")):
        target = match.group(1)
        if target.startswith(("http://", "https://", "mailto:")):
            continue
        path, _, anchor = target.partition("#")
        if path.startswith("/guide/"):
            resolved = guide / path[len("/guide/") :]
        elif path.startswith("/"):
            resolved = None
        elif path:
            resolved = (page.parent / path).resolve()
        else:
            resolved = page.resolve()
        found.append((target, resolved, anchor))
    return found


def check_links(pages, guide):
    """The links that do not resolve, or whose anchor a page does not define."""
    problems = []
    for page in pages:
        for target, resolved, anchor in relative_links(page, guide):
            if resolved is None or not resolved.exists():
                problems.append((page, target, "missing file"))
                continue
            if not anchor or resolved.suffix != ".md":
                continue
            if anchor not in anchors(resolved):
                problems.append((page, target, "missing anchor"))
    return problems


def candidate_paths(page):
    """Every engine path a page names in backticks, ready to be resolved."""
    candidates = []
    for match in BACKTICK.finditer(page.read_text(encoding="utf-8", errors="replace")):
        text = match.group(1).strip()
        if not text.startswith(ENGINE_PREFIXES):
            continue
        # Drop a trailing line number, a trailing comment or a piece of prose.
        text = re.split(r"[\s(]", text, maxsplit=1)[0]
        text = re.sub(r":\d+(-\d+)?$", "", text)
        text = text.rstrip(".,;:")
        if text.endswith("/"):
            text = text[:-1]
        # A placeholder, a glob or an ellipsis names no single file.
        if not text or any(mark in text for mark in ("<", ">", "*", "…", "...")):
            continue
        if any(text == holder or text.startswith(holder + "/") for holder in PLACEHOLDERS):
            continue
        candidates.append(text)
    return candidates


def check_paths(pages, root):
    """The engine paths that do not exist, as (page, path) pairs."""
    problems = []
    for page in pages:
        for text in candidate_paths(page):
            if not (root / text).exists():
                problems.append((page, text))
    return problems


def retired(token, line):
    """Whether the line carries the token as a retired name rather than inside a
    longer, correct path such as `modules/engine/<token>`."""
    if not token or token not in line:
        return False
    if "/" not in token:
        return True
    return not any(
        prefix + token in line
        for prefix in (
            "modules/engine/",
            "modules/extensions/",
            "modules/hosting/",
            "modules/editor/",
            "modules/csharp/",
        )
    )


def read_tokens(path):
    """The retired names in `path`: one per line, `#` starts a comment."""
    if not path.is_file():
        return []
    tokens = []
    for line in path.read_text(encoding="utf-8").splitlines():
        name = line.split("#", 1)[0].strip()
        if name:
            tokens.append(name)
    return tokens


def check_tokens(pages, tokens):
    """Every line carrying a retired token, as (page, line number, token, line)."""
    problems = []
    for page in pages:
        text = page.read_text(encoding="utf-8", errors="replace")
        for number, line in enumerate(text.splitlines(), 1):
            for token in tokens:
                if retired(token, line):
                    problems.append((page, number, token, line.strip()))
    return problems


def short(page, guide):
    """A page path relative to the guide root."""
    try:
        return str(page.relative_to(guide))
    except ValueError:
        return str(page)


def main(argv=None):
    # The guide holds arrows and quotes a legacy console encoding cannot print.
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    parser = argparse.ArgumentParser(
        description="Check the Pill-Docs guide against itself and the engine."
    )
    parser.add_argument("--engine", default=str(DEFAULT_ROOT), help="the engine checkout")
    parser.add_argument("--guide", default=str(DEFAULT_GUIDE), help="the guide's folder")
    parser.add_argument(
        "--only", choices=("links", "paths", "tokens"), default=None, help="one report"
    )
    parser.add_argument("--files", nargs="*", default=None, help="pages instead of the guide")
    arguments = parser.parse_args(argv)

    guide = Path(arguments.guide).resolve()
    root = Path(arguments.engine).resolve()
    if not guide.is_dir():
        print("skip: no guide at {} (nothing to check)".format(guide))
        return 0

    pages = pages_in(guide, arguments.files)
    tokens = read_tokens(Path(__file__).with_name("retired_names.txt"))
    report = []

    if arguments.only in (None, "links"):
        for page, target, reason in check_links(pages, guide):
            report.append("link  {}  ->  {}  ({})".format(short(page, guide), target, reason))

    if arguments.only in (None, "paths"):
        for page, text in check_paths(pages, root):
            report.append("path  {}  ->  {}".format(short(page, guide), text))

    if arguments.only in (None, "tokens"):
        for page, number, token, line in check_tokens(pages, tokens):
            report.append(
                "token {}:{}  {}  |  {}".format(short(page, guide), number, token, line)
            )

    checked = "{} page(s)".format(len(pages))
    if report:
        print("{} problem(s) over {}:".format(len(report), checked))
        for line in report:
            print("  " + line)
        return 1
    print(
        "clean over {}: no broken links, no missing engine paths".format(checked)
        + (", no retired tokens" if tokens else "")
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
