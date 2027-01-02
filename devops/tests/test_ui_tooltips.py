"""The editor's and the UI's tooltips all open through the kit, so all open above.

PROTECTS: Every tooltip in the editor and the shared UI crates is asked for through a `tooltip` module that aims it above the widget; egui's own `Response::on_hover_text` and its siblings aim it below and cannot be reached from either tree any more.
TIER: static

egui's tooltip methods are inherent on `Response`, so no setting on the context
can redirect them - a single `response.on_hover_text(..)` would open below while
the rest of the UI opens above. This suite is the guard that keeps the adoption
complete: it reads the editor's sources and the UI crates' sources and refuses
the inherent methods, naming the line and the replacement.

The kit's own `tooltip.rs` is the one place allowed to build egui's tooltip. The
editor asks through `pill_editor_core::tooltip`, which adds the editor's padding
and text size to the kit's tooltip, so a direct call to the kit is refused there.
The editor tree must still hold tooltip calls - a scan that found none at all
would otherwise pass while the feature was quietly gone.
"""

import re
import sys
from pathlib import Path

REPOSITORY_ROOT = Path(__file__).resolve().parent.parent.parent
SCAN_ROOTS = (
    REPOSITORY_ROOT / "modules" / "editor",
    REPOSITORY_ROOT / "modules" / "ui",
)
# The kit's own module builds egui's tooltip; that is the point of it.
ALLOWED_PATH = REPOSITORY_ROOT / "modules" / "ui" / "pill_ui_kit" / "src" / "tooltip.rs"
# egui's tooltip methods, which all place the tooltip below the widget.
FORBIDDEN = re.compile(r"\.(on_hover_text|on_hover_ui|on_disabled_hover_text|on_disabled_hover_ui)\s*\(")
# What a call site has to say instead.
REPLACEMENT = "tooltip::on_hover_text(response, text)"
# The kit's tooltip functions, which draw without the editor's look.
KIT_CALL = re.compile(r"\bkit::tooltip::on_\w+\s*\(")
# The editor's own calls, which must still be there.
EDITOR_CALL = re.compile(r"\btooltip::on_\w+\s*\(")
EDITOR_CALL_MINIMUM = 30


class TooltipError(AssertionError):
    """A tooltip is asked for through egui's own method."""


def rust_sources(root):
    """Every `.rs` file under `root`."""
    return sorted(path for path in root.rglob("*.rs") if "__pycache__" not in path.parts)


def check_none_bypass_the_kit():
    """No source under the scan roots calls egui's tooltip methods."""
    offenders = []
    for root in SCAN_ROOTS:
        if not root.is_dir():
            raise TooltipError("{} is not a folder; the scan roots moved".format(root))
        for path in rust_sources(root):
            if path.resolve() == ALLOWED_PATH:
                continue
            for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), start=1):
                if FORBIDDEN.search(line):
                    offenders.append(
                        "{}:{}: {} - use {} instead".format(
                            path.relative_to(REPOSITORY_ROOT).as_posix(),
                            number,
                            line.strip(),
                            REPLACEMENT,
                        )
                    )
    if offenders:
        raise TooltipError(
            "egui's tooltip methods open below the widget:\n  " + "\n  ".join(offenders)
        )


def check_the_editor_uses_its_own_tooltips():
    """The editor's tooltips go through its own module, and there are some."""
    call_count = 0
    for source_path in rust_sources(REPOSITORY_ROOT / "modules" / "editor"):
        source_text = source_path.read_text(encoding="utf-8")
        if KIT_CALL.search(source_text):
            raise TooltipError(
                "{} calls the kit's tooltip, which has no editor padding - use {} instead".format(
                    source_path.relative_to(REPOSITORY_ROOT).as_posix(), REPLACEMENT
                )
            )
        call_count += len(EDITOR_CALL.findall(source_text))
    if call_count < EDITOR_CALL_MINIMUM:
        raise TooltipError(
            "the editor tree holds {} tooltip call(s), fewer than the {} expected; the scan "
            "is looking at the wrong tree".format(call_count, EDITOR_CALL_MINIMUM)
        )


def main():
    try:
        check_none_bypass_the_kit()
        check_the_editor_uses_its_own_tooltips()
    except TooltipError as error:
        print("  FAIL  {}".format(error))
        return 1
    print("  PASS  every editor and UI tooltip opens above its widget")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
