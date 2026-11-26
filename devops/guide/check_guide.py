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
#          [--seed] [--stamp PAGE ...] [--drift]
#          --engine PATH    the engine checkout the paths are resolved against
#                           (default: two folders above this file)
#          --guide PATH     the guide's folder (default: ../Pill-Docs/guide)
#          --only REPORT    one of links, paths, tokens, drift
#          --files PAGE     check these pages instead of the whole guide
#          --seed           write guide-covers.yaml from the paths the pages name
#          --stamp PAGE ... rewrite those pages' verified_at from both HEADs
#          --drift          report which pages are due for review, and why
#
#   Exit codes: 0 clean, skipped because the guide is not checked out, or a
#   drift report that only warns; 1 an objective problem was reported.

# Standard library
import argparse
import html
import re
import subprocess
import sys
from pathlib import Path

# External crates
import yaml

# The repository this file lives in: devops/guide/check_guide.py is two folders
# below the root that the guide's paths are resolved against.
DEFAULT_ROOT = Path(__file__).resolve().parents[2]


def default_guide():
    """The guide this checkout should check.

    The docs repository is a sibling, and a machine can hold more than one
    checkout of it: the first candidate is `../Pill-Docs` beside the folder
    that holds this repository, the second one nested inside this repository
    (a worktree or an old copy). The first that exists wins, and every report
    prints which one it read, so two checkouts can never be confused silently.
    """
    for candidate in (
        DEFAULT_ROOT.parent.parent / "Pill-Docs" / "guide",
        DEFAULT_ROOT.parent / "Pill-Docs" / "guide",
    ):
        if candidate.is_dir():
            return candidate
    return DEFAULT_ROOT.parent.parent / "Pill-Docs" / "guide"


DEFAULT_GUIDE = default_guide()

# The map beside the guide's sidebar: one entry per page, the engine paths that
# page describes and the two commits it was last checked against.
COVERS_FILE = "guide-covers.yaml"

# The knowledge cards' thresholds, read from the site's policy when it is there
# so the guide and the cards cannot disagree about what stale means.
POLICY_FILE = Path(".agents") / "construction_site" / "policy.yaml"
FRESH_BELOW_LINES = 50
STALE_ABOVE_LINES = 300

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


# A line that says the name is gone is describing history, not recommending it:
# a page may record that something was retired, or that a type keeps a `former`
# name it is stored under. The engine's own check looks for the opposite - a
# guide that still teaches the old name - so these words exempt the line.
RETIREMENT_WORDS = re.compile(
    r"\b(retired|former|renamed|no longer|removed|replaced)\b", re.IGNORECASE
)


def retired(token, line, previous=""):
    """Whether the line carries the token as a retired name rather than inside a
    longer, correct path such as `modules/engine/<token>`, or in a sentence that
    says the name is gone.

    `previous` is the line above: prose wraps, so "they were retired" followed
    by a list on the next line is one sentence.
    """
    if not token or token not in line:
        return False
    if RETIREMENT_WORDS.search(line) or RETIREMENT_WORDS.search(previous):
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
        lines = text.splitlines()
        for number, line in enumerate(lines, 1):
            previous = lines[number - 2] if number >= 2 else ""
            for token in tokens:
                if retired(token, line, previous):
                    problems.append((page, number, token, line.strip()))
    return problems


def short(page, guide):
    """A page path relative to the guide root."""
    try:
        return str(page.relative_to(guide))
    except ValueError:
        return str(page)


# =============================================================================
# The covers map
# =============================================================================


def covers_path(guide):
    """Where the covers map lives for `guide`."""
    return guide / COVERS_FILE


def git_head(checkout):
    """The short commit `checkout` is on, or `None` outside a repository."""
    result = subprocess.run(
        ["git", "-C", str(checkout), "rev-parse", "--short", "HEAD"],
        capture_output=True,
        text=True,
        check=False,
    )
    if result.returncode != 0:
        return None
    return result.stdout.strip() or None


def read_covers(guide):
    """The map's document: `{"version": 1, "pages": {page: entry}}`."""
    path = covers_path(guide)
    if not path.is_file():
        return {"version": 1, "pages": {}}
    document = yaml.safe_load(path.read_text(encoding="utf-8")) or {}
    document.setdefault("version", 1)
    document.setdefault("pages", {})
    return document


def write_covers(guide, document):
    """Writes the map, sorted by page, with the paths one per line."""
    lines = [
        "# Every page of this guide and the engine paths it describes.",
        "#",
        "# `covers` is what `git log` can prove: engine-repository paths (a",
        "# folder covers everything under it). `verified_at` is the pair of",
        "# commits the page was checked against - `<engine>@<guide>` - or null",
        "# while it has never been checked.",
        "#",
        "# The engine checks this file: `devops/guide/check_guide.py --drift`",
        "# names the pages whose covered paths changed since their stamp. Pages",
        "# with no covers are the prose-only ones, which only a read can check.",
        "version: {}".format(document.get("version", 1)),
        "pages:",
    ]
    pages = document.get("pages", {})
    for page in sorted(pages):
        entry = pages[page] or {}
        lines.append("  {}:".format(page))
        covers = entry.get("covers") or []
        if covers:
            lines.append("    covers:")
            for path in covers:
                lines.append("      - {}".format(path))
        else:
            lines.append("    covers: []")
        lines.append("    verified_at: {}".format(entry.get("verified_at") or "null"))
    covers_path(guide).write_text("\n".join(lines) + "\n", encoding="utf-8")


# The whole engine, named as one folder: a page that says only this describes
# nothing a stamp could check, so the seed leaves it out.
WHOLE_TREES = ("modules", "devops", "examples", ".github", "docs")


def prune_covers(covers):
    """The covers worth keeping: no bare whole trees, no duplicates."""
    return sorted({path for path in covers if path not in WHOLE_TREES})


def seed_covers(pages, guide, engine):
    """Writes a map from the engine paths the pages name, keeping old stamps."""
    existing = read_covers(guide).get("pages", {})
    document = {"version": 1, "pages": {}}
    for page in pages:
        name = page.relative_to(guide).as_posix()
        document["pages"][name] = {
            "covers": prune_covers(candidate_paths(page)),
            "verified_at": (existing.get(name) or {}).get("verified_at"),
        }
    write_covers(guide, document)
    empty = [name for name, entry in document["pages"].items() if not entry["covers"]]
    print(
        "seeded {} page(s): {} with covered engine paths, {} prose-only".format(
            len(document["pages"]),
            len(document["pages"]) - len(empty),
            len(empty),
        )
    )
    return document


def stamp_covers(wanted, guide, engine):
    """Records that the `wanted` pages (names, or `all`) were checked now."""
    document = read_covers(guide)
    engine_head = git_head(engine)
    guide_head = git_head(guide)
    stamp = "{}@{}".format(engine_head or "unknown", guide_head or "unknown")
    stamped = 0
    for name, entry in document["pages"].items():
        if wanted == "all" or name in wanted:
            entry["verified_at"] = stamp
            stamped += 1
    write_covers(guide, document)
    print("stamped {} page(s) at {}".format(stamped, stamp))
    return document


def changed_lines(numstat):
    """The lines a `git log --numstat` report says were added and deleted."""
    total = 0
    for line in numstat.splitlines():
        columns = line.split("\t")
        if len(columns) < 2:
            continue
        for column in columns[:2]:
            # A binary file reports `-` for both counts.
            if column.isdigit():
                total += int(column)
    return total


def thresholds(engine):
    """The policy's fresh and stale line counts, with the card defaults."""
    path = Path(engine) / POLICY_FILE
    fresh, stale = FRESH_BELOW_LINES, STALE_ABOVE_LINES
    if path.is_file():
        try:
            policy = yaml.safe_load(path.read_text(encoding="utf-8")) or {}
            freshness = policy.get("freshness") or {}
            fresh = int(freshness.get("fresh_below_lines", fresh))
            stale = int(freshness.get("stale_above_lines", stale))
        except (yaml.YAMLError, TypeError, ValueError):
            # A policy that will not parse leaves the defaults; the drift
            # report is a warning, never the thing that fails a run.
            pass
    return fresh, stale


def covered_lines(engine, since, covers):
    """The lines the covered paths changed between `since` and HEAD."""
    result = subprocess.run(
        ["git", "-C", str(engine), "log", "--numstat", "--format=",
         "{}..HEAD".format(since), "--", *covers],
        capture_output=True,
        text=True,
        check=False,
    )
    if result.returncode != 0:
        return None
    return changed_lines(result.stdout)


def drift_report(guide, engine):
    """One line per page: its state, its covered change and the reason."""
    document = read_covers(guide)
    fresh_below, stale_above = thresholds(engine)
    engine_head = git_head(engine)
    report = []
    for name in sorted(document["pages"]):
        entry = document["pages"][name] or {}
        covers = entry.get("covers") or []
        stamp = entry.get("verified_at")
        if not covers:
            report.append(("prose", name, 0, "no covered engine path"))
            continue
        if not stamp:
            report.append(("unstamped", name, 0, "never checked against the engine"))
            continue
        since = str(stamp).split("@", 1)[0]
        if engine_head and since == engine_head:
            report.append(("fresh", name, 0, "checked at HEAD"))
            continue
        changed = covered_lines(engine, since, covers)
        if changed is None:
            report.append(("unknown", name, 0, "{} is not in this history".format(since)))
        elif changed > stale_above:
            report.append(("stale", name, changed, "since {}".format(since)))
        elif changed >= fresh_below:
            report.append(("review", name, changed, "since {}".format(since)))
        else:
            report.append(("fresh", name, changed, "since {}".format(since)))
    return report


def print_drift(report):
    """Prints the drift report and says what it means; never fails a run."""
    order = {"stale": 0, "review": 1, "unstamped": 2, "unknown": 3, "fresh": 4, "prose": 5}
    for state, name, changed, reason in sorted(report, key=lambda row: (order[row[0]], row[1])):
        if state in ("fresh", "prose"):
            continue
        print("{}  {}  {} line(s)  {}".format(state, name, changed, reason))
    due = sum(1 for row in report if row[0] in ("stale", "review", "unstamped"))
    prose = sum(1 for row in report if row[0] == "prose")
    print(
        "drift: {} of {} page(s) due for review, {} prose-only".format(
            due, len(report), prose
        )
    )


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
        "--only",
        choices=("links", "paths", "tokens", "drift"),
        default=None,
        help="one report",
    )
    parser.add_argument("--files", nargs="*", default=None, help="pages instead of the guide")
    parser.add_argument(
        "--without-links",
        action="store_true",
        help="skip the link report: the guide's own typo, not the engine's",
    )
    parser.add_argument("--seed", action="store_true", help="write the covers map")
    parser.add_argument("--stamp", nargs="*", default=None, help="pages to stamp, or all")
    parser.add_argument("--drift", action="store_true", help="report pages due for review")
    arguments = parser.parse_args(argv)

    guide = Path(arguments.guide).resolve()
    root = Path(arguments.engine).resolve()
    if not guide.is_dir():
        print("skip: no guide at {} (nothing to check)".format(guide))
        return 0
    print("guide:  {}".format(guide))
    print("engine: {}".format(root))

    pages = pages_in(guide, arguments.files)

    if arguments.seed:
        seed_covers(pages, guide, root)
        return 0
    if arguments.stamp is not None:
        wanted = "all" if "all" in arguments.stamp else set(arguments.stamp)
        stamp_covers(wanted, guide, root)
        return 0
    if arguments.drift or arguments.only == "drift":
        print_drift(drift_report(guide, root))
        return 0

    tokens = read_tokens(Path(__file__).with_name("retired_names.txt"))
    report = []

    if arguments.only in (None, "links") and not arguments.without_links:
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
