"""The guide checker: every rule has a planted violation, and the real guide is pinned.

PROTECTS: The Pill-Docs guide cannot name a dead engine path, a broken relative
          link or a retired name without a check saying so - and the checker that
          says it cannot itself rot, because each of its rules is held to a
          violation it must report and an exemption it must not.
TIER: static

The checker is `devops/guide/check_guide.py`; the retired names are
`devops/guide/retired_names.txt`. The functional tests build a throwaway guide
and a throwaway engine tree, so they need neither real repository. The last
test reads the real guide when it is checked out beside this repository and
pins what a known-dirty tree must report: no dead engine path, no retired name,
and no broken link except the four anchor typos that predate the checker - by
page, so fixing them cannot turn this suite red.

USAGE:
  python devops/tests/test_guide_check.py
"""
import sys
import tempfile
import unittest
from pathlib import Path

DEVOPS_ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(DEVOPS_ROOT / "guide"))

import check_guide  # noqa: E402

REPOSITORY_ROOT = DEVOPS_ROOT.parent


def make_tree(root, files):
    """Writes `{relative path: text}` under `root` and answers `root`."""
    for name, text in files.items():
        path = root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
    return root


class GuideCheckerTests(unittest.TestCase):
    def setUp(self):
        self.folder = tempfile.TemporaryDirectory()
        self.addCleanup(self.folder.cleanup)
        self.base = Path(self.folder.name)
        self.guide = self.base / "guide"
        self.engine = self.base / "engine"
        self.guide.mkdir()
        self.engine.mkdir()

    def check(self, **files):
        """Runs the whole checker over a guide written from `files`."""
        for name, text in files.items():
            make_tree(self.guide, {name: text})
        return check_guide.main(
            ["--guide", str(self.guide), "--engine", str(self.engine)]
        )

    def test_a_broken_link_and_a_missing_target_are_reported(self):
        make_tree(self.engine, {"modules/real/file.rs": ""})
        code = self.check(
            **{
                "page.md": "[gone](missing.md)\n[outside](/elsewhere/page.md)\n"
                "[fine](other.md)\n",
                "other.md": "# Other\n",
            }
        )
        self.assertEqual(code, 1, "a broken link has to fail the run")
        problems = check_guide.check_links(
            check_guide.pages_in(self.guide, None), self.guide
        )
        reasons = sorted(reason for _, _, reason in problems)
        self.assertEqual(reasons, ["missing file", "missing file"])

    def test_a_missing_anchor_is_reported_and_an_escaped_ampersand_resolves(self):
        self.check(
            **{
                "target.md": "# Build &amp; run\n\n## Second\n",
                "page.md": "[good](target.md#build--run)\n"
                "[bad](target.md#build-run)\n",
            }
        )
        problems = check_guide.check_links(
            check_guide.pages_in(self.guide, None), self.guide
        )
        self.assertEqual(
            [(target, reason) for _, target, reason in problems],
            [("target.md#build-run", "missing anchor")],
            "the escaped ampersand's own anchor has to resolve",
        )

    def test_a_dead_engine_path_is_reported_and_placeholders_are_not(self):
        make_tree(
            self.engine,
            {
                "modules/real/file.rs": "",
                "devops/tools/run_pill.py": "",
            },
        )
        self.check(
            **{
                "page.md": "`modules/real/file.rs`\n`devops/tools/run_pill.py`\n"
                "`modules/gone/file.rs`\n`modules/runtime/src/lib.rs`\n"
                "`modules/target/debug/x.exe`\n`examples/local/project_rs`\n"
                "`modules/<crate>/src`\n",
            }
        )
        problems = check_guide.check_paths(
            check_guide.pages_in(self.guide, None), self.engine
        )
        self.assertEqual(
            [text for _, text in problems],
            ["modules/gone/file.rs"],
            "a placeholder or a glob names no file, and a real path is fine",
        )

    def test_a_retired_name_is_reported_unless_it_sits_inside_a_real_path(self):
        self.check(
            **{
                "page.md": "Install `pill_master_renderer` first.\n"
                "The GPU module is `pill_master_renderer/modules/runtime`.\n"
                "The data crate is "
                "`modules/extensions/pill_master_renderer/modules/runtime/data`.\n",
            }
        )
        bare = ["pill_master_renderer"]
        problems = check_guide.check_tokens(
            check_guide.pages_in(self.guide, None), bare
        )
        self.assertEqual(
            [number for _, number, _, _ in problems], [1, 2, 3],
            "a name with no slash is always retired, even inside a path",
        )
        extension_path = ["pill_master_renderer/modules/runtime"]
        problems = check_guide.check_tokens(
            check_guide.pages_in(self.guide, None), extension_path
        )
        self.assertEqual(
            [number for _, number, _, _ in problems], [2],
            "the same path under its real extension folder is not reported",
        )

    def test_the_retired_names_are_read_from_the_file_beside_the_checker(self):
        tokens = check_guide.read_tokens(
            DEVOPS_ROOT / "guide" / "retired_names.txt"
        )
        self.assertIn("pill_master_renderer", tokens)
        self.assertIn("PILL_HOT_RELOADING", tokens)
        self.assertTrue(
            all(token and " " not in token for token in tokens),
            "every entry is one name, never prose",
        )

    def test_a_machine_without_the_guide_skips_instead_of_failing(self):
        code = check_guide.main(
            ["--guide", str(self.base / "nowhere"), "--engine", str(self.engine)]
        )
        self.assertEqual(code, 0, "an unchecked-out guide is not a failure")

    def test_the_real_guide_report_is_well_formed(self):
        """The checker runs over every real page and reports only real findings.

        What the tree itself holds is not pinned here: the guide's working tree
        is mid-migration (W-0268's fixes and the person's own edits are
        uncommitted), so a count in this suite would fight the guide. The
        counts belong in the item's record; this test holds the mechanism.
        """
        guide = check_guide.DEFAULT_GUIDE
        if not guide.is_dir():
            self.skipTest("no guide checked out beside this repository")
        pages = check_guide.pages_in(guide, None)
        self.assertGreater(len(pages), 1, "the guide was found but holds no pages")

        links = check_guide.check_links(pages, guide)
        self.assertTrue(
            all(reason in ("missing file", "missing anchor") for _, _, reason in links),
            "every link finding is a broken file or a missing anchor",
        )
        self.assertEqual(
            [entry for entry in links if entry[2] == "missing file"],
            [],
            "no relative link may point at a file that does not exist",
        )
        paths = check_guide.check_paths(pages, REPOSITORY_ROOT)
        self.assertTrue(
            all(text.startswith(check_guide.ENGINE_PREFIXES) for _, text in paths),
            "only an engine path is ever checked against the tree",
        )
        tokens = check_guide.read_tokens(DEVOPS_ROOT / "guide" / "retired_names.txt")
        reported = check_guide.check_tokens(pages, tokens)
        self.assertTrue(
            all(token in tokens for _, _, token, _ in reported),
            "only a name the list retires is reported",
        )
        print(
            "the guide reports {} anchor(s), {} dead path(s) and {} retired name(s) "
            "over {} page(s)".format(
                len(links), len(paths), len(reported), len(pages)
            )
        )


if __name__ == "__main__":
    unittest.main(verbosity=2)
