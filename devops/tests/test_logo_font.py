"""The editor's logo font: a fresh build of the Pill logo, well formed, counters cut.

PROTECTS: The editor's logo font is a fresh build of the Pill logo SVG - so the menu bar's brand mark cannot drift from the logo the website ships, or be hand-edited into a font egui draws wrong - and the glyph's metrics are the box the menu bar lays out by.
TIER: static

The font lives at `modules/editor/pill_editor_core/assets/PillLogo.ttf` and is
built by `devops/tools/generate_logo_font.py` from
`modules/editor/pill_editor_core/assets/pill_logo.svg`. The suite rebuilds it
into a temporary file and compares byte for byte, then reads the committed font
back: the em, the ascender and descender the mark's box is drawn from, the
glyph's advance, the codepoint it sits at, the outline's bounds inside that box
and the winding of its nine contours - TrueType fills non-zero, so a counter
wound the wrong way would fill the p's bowl and the capsule's window solid.

USAGE:
  python devops/tests/test_logo_font.py
"""
import sys
import tempfile
from pathlib import Path

from fontTools.ttLib import TTFont

DEVOPS_ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(DEVOPS_ROOT))

from core.paths import load_script  # noqa: E402

generate_logo_font = load_script(
    DEVOPS_ROOT / "tools" / "generate_logo_font.py", "generate_logo_font"
)

# The outline's bounds in font units: the ink box the generator fits inside the
# em, a sixteenth of an em clear of every edge of the glyph's box.
EXPECTED_INK_LEFT = 66
EXPECTED_INK_RIGHT = 1790
EXPECTED_INK_TOP = 686
EXPECTED_INK_BOTTOM = -210
EXPECTED_CONTOURS = 9
# The two counters - the p's bowl and the capsule's window - are the only
# contours that run counter-clockwise in font units.
EXPECTED_COUNTERS = 2


class LogoFontError(AssertionError):
    """The logo font is not what the generator says it is."""


def check_generation_matches():
    """The committed font is byte for byte what the SVG builds today."""
    committed = generate_logo_font.OUTPUT_PATH
    if not committed.is_file():
        raise LogoFontError(
            "{} is missing; run python devops/tools/generate_logo_font.py".format(
                committed.name
            )
        )
    with tempfile.TemporaryDirectory() as temporary:
        rebuilt_path = Path(temporary) / committed.name
        rebuilt = generate_logo_font.write_logo_font(rebuilt_path)
        if rebuilt != committed.read_bytes():
            raise LogoFontError(
                "{} does not match a fresh build; run python "
                "devops/tools/generate_logo_font.py".format(committed.name)
            )


def measure_contour_area(points):
    """The signed area of one contour: negative when it runs clockwise."""
    total = 0.0
    for index, (start_x, start_y) in enumerate(points):
        end_x, end_y = points[(index + 1) % len(points)]
        total += start_x * end_y - end_x * start_y
    return total * 0.5


def collect_contour_points(font, glyph_name):
    """Every contour of one glyph, in font units, in the font's own order."""
    glyf = font["glyf"]
    coordinates, end_points, _flags = glyf[glyph_name].getCoordinates(glyf)
    contours = []
    start = 0
    for end in end_points:
        contours.append(
            [(coordinates[index][0], coordinates[index][1]) for index in range(start, end + 1)]
        )
        start = end + 1
    return contours


def check_metrics(font, glyph_name):
    """The em, the line metrics and the advance the shell lays the mark out by."""
    units_per_em = font["head"].unitsPerEm
    if units_per_em != generate_logo_font.UNITS_PER_EM:
        raise LogoFontError(
            "the font's em is {}, expected {}".format(
                units_per_em, generate_logo_font.UNITS_PER_EM
            )
        )
    ascent = font["hhea"].ascent
    descent = font["hhea"].descent
    if (ascent, descent) != (generate_logo_font.ASCENT, generate_logo_font.DESCENT):
        raise LogoFontError(
            "the font's line metrics are {} / {}, expected {} / {}".format(
                ascent,
                descent,
                generate_logo_font.ASCENT,
                generate_logo_font.DESCENT,
            )
        )
    advance, _bearing = font["hmtx"][glyph_name]
    if advance != generate_logo_font.ADVANCE_WIDTH:
        raise LogoFontError(
            "the glyph advances {}, expected {}".format(
                advance, generate_logo_font.ADVANCE_WIDTH
            )
        )


def check_cmap(font):
    """The logo sits at the one private-use codepoint and maps nothing else.

    Returns the name the font's character map gives the glyph: the post table
    keeps no glyph names, so this is how a reader finds it.
    """
    cmap = font.getBestCmap()
    expected = ord(generate_logo_font.GLYPH_CHARACTER)
    glyph_name = cmap.get(expected)
    if glyph_name is None:
        raise LogoFontError(
            "the font maps no character at {:#06x}".format(expected)
        )
    extra = sorted(codepoint for codepoint in cmap if codepoint != expected)
    if extra:
        raise LogoFontError(
            "the font maps characters besides the logo: {}".format(
                ", ".join("{:#06x}".format(codepoint) for codepoint in extra)
            )
        )
    return glyph_name


def check_outline(font, glyph_name):
    """The ink fills the box with a margin, and its counters are cut out."""
    contours = collect_contour_points(font, glyph_name)
    if len(contours) != EXPECTED_CONTOURS:
        raise LogoFontError(
            "the glyph has {} contours, expected {} - the logo's nine SVG "
            "subpaths".format(len(contours), EXPECTED_CONTOURS)
        )
    x_coordinates = [x for contour in contours for x, _ in contour]
    y_coordinates = [y for contour in contours for _, y in contour]
    bounds = (
        min(x_coordinates),
        min(y_coordinates),
        max(x_coordinates),
        max(y_coordinates),
    )
    expected = (
        EXPECTED_INK_LEFT,
        EXPECTED_INK_BOTTOM,
        EXPECTED_INK_RIGHT,
        EXPECTED_INK_TOP,
    )
    for actual_value, expected_value, side in zip(
        bounds, expected, ("left", "bottom", "right", "top")
    ):
        if abs(actual_value - expected_value) > 1:
            raise LogoFontError(
                "the ink's {} edge is at {}, expected {}".format(
                    side, actual_value, expected_value
                )
            )
    counters = sum(
        1 for contour in contours if measure_contour_area(contour) < 0.0
    )
    if counters != EXPECTED_COUNTERS:
        raise LogoFontError(
            "{} contours run counter-clockwise, expected the {} counters - a "
            "counter wound the other way fills solid".format(
                counters, EXPECTED_COUNTERS
            )
        )


def run_logo_font_checks():
    check_generation_matches()
    font = TTFont(str(generate_logo_font.OUTPUT_PATH))
    glyph_name = check_cmap(font)
    check_metrics(font, glyph_name)
    check_outline(font, glyph_name)


def main():
    try:
        run_logo_font_checks()
        print("  PASS  the logo font matches the SVG and its glyph is well formed")
    except LogoFontError as error:
        print("  FAIL  {}".format(error))
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
