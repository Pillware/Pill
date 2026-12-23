#!/usr/bin/env python3

# REQUIREMENTS: Python 3.8+; fontTools (`pip install fonttools`).
#
# DESCRIPTION: Builds the editor's brand-mark font from the Pill logo SVG.
#
#   The menu bar and the About window draw the Pill logo as one text glyph, the
#   way the Phosphor icons are drawn: egui rasterizes a font's outlines at the
#   pixel size the frame asks for, so the logo stays sharp at every display
#   scale and takes the theme's text colour without a texture of its own. This
#   tool turns the logo's SVG path into `PillLogo.ttf`, a font carrying one
#   glyph at a private-use codepoint:
#
#     modules/editor/pill_editor_core/assets/PillLogo.ttf
#
#   The glyph's em is the logo's box: `MARGIN` units of padding above the ink
#   and below it fill the ascender and the descender, and the same padding at
#   both ends of the line makes the advance. The wordmark's baseline is the
#   font's own baseline, so text drawn beside the logo stands on one line with
#   it. The SVG's curves are flattened to polygons, and because TrueType fills
#   non-zero, every contour is oriented from its nesting depth - clockwise for
#   an outside edge, counter-clockwise for a counter such as the p's bowl or
#   the capsule's window.
#
#   The file is deterministic: a re-run writes the same bytes, which the devops
#   suite compares against the committed font.
#
# USAGE:
#   --output <path.ttf>  font file to write (default: the editor's asset)
#   --svg <path.svg>     the logo the glyph is built from (default: the Pill
#                        logo)
#
# EXAMPLE USAGE:
#   python devops/tools/generate_logo_font.py
#
# --- SCRIPT ---

import argparse
import sys
from pathlib import Path

from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen

# Standalone-runnable: put `devops/` and this folder on `sys.path` before
# importing the shared path helper and the SVG reader the icons use.
sys.path.insert(0, str(Path(__file__).resolve().parent))
sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from core.paths import REPOSITORY_ROOT  # noqa: E402
from generate_app_icons import mark_subpaths  # noqa: E402

LOGO_SVG_PATH = (
    REPOSITORY_ROOT
    / "modules"
    / "editor"
    / "pill_editor_core"
    / "assets"
    / "pill_logo.svg"
)
OUTPUT_PATH = (
    REPOSITORY_ROOT
    / "modules"
    / "editor"
    / "pill_editor_core"
    / "assets"
    / "PillLogo.ttf"
)

# The glyph's box in font units. The em is the box the shell draws the logo at:
# its height is the ascender plus the descender, and its width is the advance.
UNITS_PER_EM = 1024
ASCENT = 750
DESCENT = -274
ADVANCE_WIDTH = 1856
# The padding between the ink and the box, in font units. It is a sixteenth of
# the em on every side, which is what keeps the capsule off the bar's edge.
MARGIN = 64
# The glyph's name and the codepoint it sits at. Every Phosphor codepoint lies
# below 0xEE70, so the logo's own family cannot pick up an icon by accident.
GLYPH_NAME = "pill"
GLYPH_CHARACTER = "\uf000"
FAMILY_NAME = "Pill Logo"
STYLE_NAME = "Regular"
POSTSCRIPT_NAME = "PillLogo-Regular"
# The head table's timestamps, in seconds from 1904-01-01: a fixed instant so
# that a re-run of this tool writes the same bytes as the committed font.
BUILD_TIMESTAMP = 3849984000


# --- Geometry -------------------------------------------------------------


def measure_polygon_area(points):
    """The signed area of one closed contour: negative when it runs clockwise."""
    total = 0.0
    for index, (start_x, start_y) in enumerate(points):
        end_x, end_y = points[(index + 1) % len(points)]
        total += start_x * end_y - end_x * start_y
    return total * 0.5


def contains_point(points, point):
    """Whether `points` encloses `point`, by the even-odd ray test."""
    point_x, point_y = point
    inside = False
    for index, (start_x, start_y) in enumerate(points):
        end_x, end_y = points[(index + 1) % len(points)]
        if (start_y > point_y) != (end_y > point_y):
            crossing = start_x + (point_y - start_y) * (end_x - start_x) / (end_y - start_y)
            if crossing > point_x:
                inside = not inside
    return inside


def sample_first_edge_middle(points):
    """The middle of the contour's first edge: a point on its own outline."""
    (start_x, start_y), (end_x, end_y) = points[0], points[1]
    return (start_x + end_x) * 0.5, (start_y + end_y) * 0.5


def set_contour_winding(polygons):
    """The contours wound for TrueType's non-zero fill: outside edges clockwise.

    A contour nested inside an odd number of others is a counter and runs the
    other way, which is what turns the p's bowl, the capsule's window and the
    gap in the capsule's cap into holes. A contour's nesting is read from a
    point on its own outline: the outline cannot cross another contour, so it
    lies inside another exactly when the whole contour does. The average of a
    contour's corners would not do - the p's outline averages to a point in its
    bowl, which its counter covers.
    """
    oriented = []
    for index, points in enumerate(polygons):
        on_outline = sample_first_edge_middle(points)
        depth = sum(
            1
            for other_index, other in enumerate(polygons)
            if other_index != index and contains_point(other, on_outline)
        )
        wants_clockwise = depth % 2 == 0
        clockwise = measure_polygon_area(points) < 0.0
        oriented.append(list(reversed(points)) if clockwise != wants_clockwise else points)
    return oriented


def map_contours_into_box(polygons):
    """The contours in font units: the ink box centred in the glyph's box.

    The logo's baseline is the font's baseline, so the mapping is pinned by the
    ink's own top and bottom: `MARGIN` units below the ascender and `MARGIN`
    units above the descender.
    """
    x_coordinates = [x for points in polygons for x, _ in points]
    y_coordinates = [y for points in polygons for _, y in points]
    left, right = min(x_coordinates), max(x_coordinates)
    top, bottom = min(y_coordinates), max(y_coordinates)
    ink_height = bottom - top
    ink_width = right - left
    if ink_height <= 0.0 or ink_width <= 0.0:
        raise SystemExit("the logo has no extent: {}x{}".format(ink_width, ink_height))
    ink_top = ASCENT - MARGIN
    scale = (ink_top - (DESCENT + MARGIN)) / ink_height
    offset_x = (ADVANCE_WIDTH - ink_width * scale) * 0.5
    return [
        [
            (offset_x + (x - left) * scale, ink_top - (y - top) * scale)
            for x, y in points
        ]
        for points in polygons
    ]


# --- Font ----------------------------------------------------------------


def draw_contour(pen, points):
    """Adds one closed contour to `pen`."""
    pen.moveTo((round(points[0][0]), round(points[0][1])))
    for x, y in points[1:]:
        pen.lineTo((round(x), round(y)))
    pen.closePath()


def build_glyphs(contours):
    """The font's two glyphs: a `.notdef` box and the logo."""
    notdef_pen = TTGlyphPen(None)
    draw_contour(
        notdef_pen,
        [
            (MARGIN, DESCENT + MARGIN),
            (MARGIN, ASCENT - MARGIN),
            (ADVANCE_WIDTH - MARGIN, ASCENT - MARGIN),
            (ADVANCE_WIDTH - MARGIN, DESCENT + MARGIN),
        ],
    )
    logo_pen = TTGlyphPen(None)
    for points in contours:
        draw_contour(logo_pen, points)
    return {".notdef": notdef_pen.glyph(), GLYPH_NAME: logo_pen.glyph()}


def build_font(svg_path=LOGO_SVG_PATH):
    """The logo font, built from the SVG at `svg_path`."""
    polygons = mark_subpaths(svg_path)
    contours = map_contours_into_box(set_contour_winding(polygons))
    glyphs = build_glyphs(contours)
    left_side_bearing = min(x for points in contours for x, _ in points)
    builder = FontBuilder(UNITS_PER_EM, isTTF=True)
    builder.setupGlyphOrder([".notdef", GLYPH_NAME])
    builder.setupCharacterMap({ord(GLYPH_CHARACTER): GLYPH_NAME})
    builder.setupGlyf(glyphs)
    builder.setupHorizontalMetrics(
        {
            ".notdef": (ADVANCE_WIDTH, MARGIN),
            GLYPH_NAME: (ADVANCE_WIDTH, round(left_side_bearing)),
        }
    )
    builder.setupHorizontalHeader(ascent=ASCENT, descent=DESCENT)
    builder.setupNameTable(
        {
            "familyName": FAMILY_NAME,
            "styleName": STYLE_NAME,
            "uniqueFontIdentifier": "{} {}".format(FAMILY_NAME, STYLE_NAME),
            "fullName": "{} {}".format(FAMILY_NAME, STYLE_NAME),
            "psName": POSTSCRIPT_NAME,
            "version": "Version 1.000",
        }
    )
    builder.setupOS2(
        sTypoAscender=ASCENT,
        sTypoDescender=DESCENT,
        sTypoLineGap=0,
        usWinAscent=ASCENT,
        usWinDescent=-DESCENT,
        usBreakChar=0,
        usDefaultChar=0,
        achVendID="Pill",
    )
    builder.setupPost(keepGlyphNames=False)
    builder.setupHead(
        unitsPerEm=UNITS_PER_EM,
        created=BUILD_TIMESTAMP,
        modified=BUILD_TIMESTAMP,
    )
    return builder.font


def write_logo_font(output_path=OUTPUT_PATH, svg_path=LOGO_SVG_PATH):
    """Writes the logo font to `output_path` and returns the bytes written."""
    font = build_font(svg_path)
    output_path.parent.mkdir(parents=True, exist_ok=True)
    font.save(str(output_path))
    return output_path.read_bytes()


def parse_arguments():
    """The command line: the font's output path and the SVG it is built from."""
    parser = argparse.ArgumentParser(
        description="Builds the editor's brand-mark font from the Pill logo SVG."
    )
    parser.add_argument(
        "--output",
        type=Path,
        default=OUTPUT_PATH,
        help="font file to write",
    )
    parser.add_argument(
        "--svg",
        type=Path,
        default=LOGO_SVG_PATH,
        help="the logo the glyph is built from",
    )
    return parser.parse_args()


def main():
    """Builds the font and reports where it went."""
    arguments = parse_arguments()
    written = write_logo_font(arguments.output, arguments.svg)
    print("wrote {} ({} bytes)".format(arguments.output, len(written)))


if __name__ == "__main__":
    main()
