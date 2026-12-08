#!/usr/bin/env python3
"""
Enforces the commit policy on the tree, or on the files a branch changed.

PROTECTS: Only the documented example projects live under `examples/`, no binary
file a branch added or changed is larger than the policy allows, nothing in the
shipping bundle's scratch folder is tracked but the stub, and no commit credits
an AI tool - the same rules the commit hooks apply, so a clone that never
enabled the hooks is still caught by the gate and by CI.
TIER: build

REQUIREMENTS
  - Python 3.8+
  - Git. The size half needs a base to diff against: `PILL_BASE_REF`, or an
    `origin/*` default branch. Without one it prints [SKIP] for that half and
    still checks the example projects, the bundle folder and the messages.

DESCRIPTION
    Reads `devops/hooks/policy.env`, the single source of truth shared with
    the hooks, and checks four things.

    Example projects: every tracked path under `examples/` must sit in one of
    the listed project folders. Files directly in `examples/` (the README) are
    not project folders and are left alone.

    Shipping bundle: the only tracked paths in the bundle's folder may be the
    stub's own files. A generation is the build artifact of one project, so
    carrying one in the tree would let a shipping build type-check against
    whichever project was generated last. The hook checks the index, which also
    catches a path that is staged and then deleted before the gate runs.

    File size: every binary file the branch *added or changed*, relative to the
    merge base with the base branch, must be at or under the limit. Binary is
    decided by the extension list in the policy, not by content: text diffs and
    merges, so a large source file is no cost to the tree, while a large image,
    model or sound cannot be reviewed at all. Deletions are never measured.

    Commit messages: no commit reachable from HEAD may credit an AI tool, as a
    `Co-Authored-By:` trailer or as a "Generated with" line. A commit is
    authored by the people who made it. The commit-msg hook removes such a line
    as the commit is made; this check is what catches a commit the hook never
    saw - one made by a tool that writes the object directly, with `--no-verify`,
    or on a clone without the hooks. CI must fetch the whole history for it to
    see more than the tip.

USAGE
  python devops/tests/test_commit_policy.py [--self-test]

EXAMPLE USAGE
  python devops/tests/test_commit_policy.py
  python devops/tests/test_commit_policy.py --self-test
"""

# Standard library
import os
import re
import subprocess
import sys
from pathlib import Path
from typing import Dict, List, Optional

# =============================================================================
# Constants
# =============================================================================

REPOSITORY_ROOT = Path(__file__).resolve().parent.parent.parent
POLICY_FILE = Path("devops") / "hooks" / "policy.env"

# The refs the size check compares against, in the order they are tried. The
# branch's own upstream wins: a long-lived branch cut from `main` months ago
# would otherwise report every large file added since then as a violation of
# this branch, which is noise, not a mistake.
BASE_BRANCH_CANDIDATES = ("@{upstream}", "origin/HEAD", "origin/main", "origin/master")


# =============================================================================
# Free Functions
# =============================================================================

def run_git(*arguments: str, **options) -> subprocess.CompletedProcess:
    """Runs a git command in the repository root.

    `options` reach `subprocess.run`, so the commit-message check can name the
    encoding: a message is UTF-8 whatever the machine's locale is.
    """
    return subprocess.run(
        ["git", *arguments],
        cwd=str(REPOSITORY_ROOT),
        capture_output=True,
        text=True,
        **options,
    )


def read_policy() -> Dict[str, str]:
    """The policy values, read from the file the pre-commit hook also sources."""
    values: Dict[str, str] = {}
    for line in (REPOSITORY_ROOT / POLICY_FILE).read_text(encoding="utf-8").splitlines():
        stripped = line.strip()
        if not stripped or stripped.startswith("#") or "=" not in stripped:
            continue
        key, value = stripped.split("=", 1)
        values[key.strip()] = value.strip().strip('"').strip("'")
    return values


def example_project_violations(allowed: List[str]) -> List[str]:
    """Tracked paths under `examples/` that are outside the allowed projects."""
    listed = run_git("ls-files", "examples")
    if listed.returncode != 0:
        return []
    violations = []
    for path in listed.stdout.splitlines():
        parts = path.split("/")
        # `examples/<file>` is a file in the examples root, not a project folder.
        if len(parts) < 3:
            continue
        if parts[1] not in allowed:
            violations.append(path)
    return violations


def bundle_violations(directory: str, stub_files: List[str]) -> List[str]:
    """Tracked paths in the bundle's folder that are not the stub's own files."""
    listed = run_git("ls-files", directory)
    if listed.returncode != 0:
        return []
    allowed = {f"{directory}/{name}" for name in stub_files}
    return [
        path for path in listed.stdout.splitlines() if path and path not in allowed
    ]


def resolve_base() -> Optional[str]:
    """The ref the size check compares against, or None when there is none."""
    configured = os.environ.get("PILL_BASE_REF")
    if configured:
        return configured
    for candidate in BASE_BRANCH_CANDIDATES:
        if run_git("rev-parse", "--verify", "--quiet", candidate).returncode == 0:
            return candidate
    return None


def is_binary_path(path: str, extensions: List[str]) -> bool:
    """Whether a path's last extension is one the policy treats as binary.

    A path with no extension, or whose last dot is in a folder name
    (`my.dir/file`), counts as text and is never size-limited.
    """
    suffix = Path(path).suffix.lower().lstrip(".")
    return bool(suffix) and suffix in extensions


def size_violations(
    base: str, limit_bytes: int, binary_extensions: List[str]
) -> Optional[List[str]]:
    """Binary files above the limit that the branch added or changed, or None.

    Only files the branch *added or changed* are measured, and only the ones the
    policy calls binary. A deletion carries no blob and stays possible; a text
    file has no limit at all, because it can still be read in a diff.
    """
    merge_base = run_git("merge-base", base, "HEAD")
    if merge_base.returncode != 0:
        return None
    changed = run_git(
        "diff", "--name-only", "--diff-filter=AM", merge_base.stdout.strip(), "HEAD"
    )
    if changed.returncode != 0:
        return None
    violations = []
    for path in changed.stdout.splitlines():
        if not is_binary_path(path, binary_extensions):
            continue
        # The size the commit stores, not the working tree's file, which may
        # have been touched since.
        measured = run_git("cat-file", "-s", f"HEAD:{path}")
        size_text = measured.stdout.strip()
        if measured.returncode != 0 or not size_text.isdigit():
            continue
        size = int(size_text)
        if size > limit_bytes:
            violations.append(f"{path} ({size} bytes)")
    return violations


def attribution_pattern(policy: Dict[str, str]) -> Optional["re.Pattern"]:
    """The regex that marks a message line as crediting an AI tool, or None.

    Built from the vendors and verbs in policy.env, the list the commit-msg hook
    reads too. A line matches when it is a `Co-Authored-By:` trailer naming one
    of the vendors, or when it says the work was generated, authored, written or
    made "with" or "by" one of them.

    The phrase shape does not anchor on the line's first character, because a
    tool writes an emoji before "Generated with" and the hook's `grep` cannot
    match a negated letter class across those bytes in a UTF-8 locale.
    """
    vendors = policy.get("AI_ATTRIBUTION_VENDORS", "").split()
    verbs = policy.get("AI_ATTRIBUTION_VERBS", "").split()
    if not vendors or not verbs:
        return None
    names = "|".join(vendors)
    actions = "|".join(verbs)
    return re.compile(
        rf"^co-authored-by:.*(?:{names})|(?:{actions}) (?:with|by) +.*(?:{names})",
        re.IGNORECASE,
    )


def attribution_violations_in(log_text: str, pattern: "re.Pattern") -> List[str]:
    """Commits in `git log --format=%h%x1f%B%x1e` output that credit an AI tool.

    `%x1f` separates a commit's hash from its message and `%x1e` one commit from
    the next, so a body holding anything but those two bytes reads back whole.
    """
    violations = []
    for record in log_text.split("\x1e"):
        commit, _, message = record.strip("\n").partition("\x1f")
        if not message:
            continue
        for line in message.splitlines():
            if pattern.search(line.strip()):
                violations.append(f"{commit} credits an AI tool: {line.strip()}")
    return violations


def attribution_violations(pattern: "re.Pattern") -> List[str]:
    """Commits reachable from HEAD whose message credits an AI tool."""
    listed = run_git("log", "--format=%h%x1f%B%x1e", "HEAD", encoding="utf-8")
    if listed.returncode != 0:
        return []
    return attribution_violations_in(listed.stdout, pattern)


def self_test() -> int:
    """Checks the rules against planted cases and the shapes they must keep.

    The attribution rule is fed a planted log; the binary rule is fed the paths a
    commit is expected to measure and the ones it must leave alone.
    """
    policy = {
        "AI_ATTRIBUTION_VENDORS": "claude copilot",
        "AI_ATTRIBUTION_VERBS": "generated written made",
    }
    pattern = attribution_pattern(policy)
    if pattern is None:
        print("  [FAIL] a policy naming vendors and verbs built no pattern")
        return 1

    caught = [
        "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>",
        "Co-authored-by: GitHub Copilot <copilot@github.com>",
        "Generated with [Claude Code](https://claude.com/claude-code)",
        "\U0001f916 Generated with Copilot",
        "   Written with Claude",
    ]
    kept = [
        "Co-authored-by: Jane Doe <jane.doe@example.com>",
        "The body mentions Claude in passing.",
        "Generated the mesh at startup.",
    ]
    passed = True
    for line in caught:
        if not pattern.search(line.strip()):
            print(f"  [FAIL] not caught: {line}")
            passed = False
    for line in kept:
        if pattern.search(line.strip()):
            print(f"  [FAIL] wrongly caught: {line}")
            passed = False

    planted_log = (
        "abc1234\x1ffeat(probe): add a file\n\n"
        "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>\n\x1e"
        "def5678\x1ffeat(probe): add another file\n\x1e"
    )
    violations = attribution_violations_in(planted_log, pattern)
    if violations != [
        "abc1234 credits an AI tool: Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
    ]:
        print(f"  [FAIL] the log scan found {violations}")
        passed = False

    extensions = ["png", "jpg", "obj", "mp3"]
    measured = ["res/texture.PNG", "res/models/pill.obj", "audio/theme.mp3"]
    ignored = ["src/lib.rs", "modules/Cargo.lock", "res/README", "my.dir/png"]
    for path in measured:
        if not is_binary_path(path, extensions):
            print(f"  [FAIL] not measured as binary: {path}")
            passed = False
    for path in ignored:
        if is_binary_path(path, extensions):
            print(f"  [FAIL] wrongly measured as binary: {path}")
            passed = False

    if passed:
        print(
            "  [PASS] a trailer and a 'Generated with' line are caught, a "
            "human co-author is kept, and only asset extensions are size-checked"
        )
        return 0
    return 1


def main() -> int:
    """Checks the policy and returns an exit code."""
    if not (REPOSITORY_ROOT / POLICY_FILE).is_file():
        print(f"[FAIL] the commit policy file {POLICY_FILE} is missing")
        return 1
    policy = read_policy()
    limit_bytes = int(policy.get("BINARY_SIZE_LIMIT_BYTES", "0"))
    binary_extensions = policy.get("BINARY_EXTENSIONS", "").split()
    allowed = policy.get("EXAMPLE_PROJECTS", "").split()
    bundle_directory = policy.get("BUNDLE_DIRECTORY", "").strip("/")
    bundle_stub_files = policy.get("BUNDLE_STUB_FILES", "").split()
    if (
        limit_bytes <= 0
        or not binary_extensions
        or not allowed
        or not bundle_directory
        or not bundle_stub_files
    ):
        print(
            f"[FAIL] {POLICY_FILE} does not name a binary size limit with its "
            "extensions, the example projects and the shipping bundle's folder "
            "and stub"
        )
        return 1

    print(f"[RUN] commit policy: example projects {', '.join(allowed)}")
    failures = []
    for path in example_project_violations(allowed):
        failures.append(f"{path} is in an example project that is not listed")

    print(
        f"[RUN] shipping bundle: nothing tracked in {bundle_directory} "
        f"but {', '.join(bundle_stub_files)}"
    )
    for path in bundle_violations(bundle_directory, bundle_stub_files):
        failures.append(f"{path} is in the shipping bundle's folder, which is build output")

    base = resolve_base()
    if base is None:
        print(
            "[SKIP] the file size half: no base to compare against "
            "(set PILL_BASE_REF, or fetch origin)"
        )
    else:
        over = size_violations(base, limit_bytes, binary_extensions)
        if over is None:
            print(f"[SKIP] the file size half: {base} has no merge base with HEAD")
        else:
            print(
                f"[RUN] binary file size: files added or changed against {base}, "
                f"limit {limit_bytes} bytes"
            )
            failures += [
                f"{entry} is a binary file over the {limit_bytes}-byte limit"
                for entry in over
            ]

    pattern = attribution_pattern(policy)
    if pattern is None:
        failures.append(
            f"{POLICY_FILE} does not name the AI attribution vendors and verbs"
        )
    else:
        shallow = (
            run_git("rev-parse", "--is-shallow-repository").stdout.strip() == "true"
        )
        scope = "the fetched history" if shallow else "every commit reachable from HEAD"
        print(f"[RUN] commit messages: no AI attribution in {scope}")
        if shallow:
            print(
                "[NOTE] this clone is shallow, so only the commits it holds are "
                "checked; CI fetches the whole history for this step"
            )
        failures += attribution_violations(pattern)

    for failure in failures:
        print(f"  - {failure}")
    if failures:
        print("[FAIL] the commit policy is broken")
        return 1
    print("[PASS] the commit policy holds")
    return 0


if __name__ == "__main__":
    if "--self-test" in sys.argv[1:]:
        sys.exit(self_test())
    sys.exit(main())
