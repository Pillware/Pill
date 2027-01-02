#!/usr/bin/env python3
"""
The splash spinner's contours against the Pill mark SVG.

PROTECTS: The splash spinner's contour tables and centre are the Pill mark in `assets/pill_mark.svg`, so the start-up splash cannot draw a different mark from the window and app icons.
TIER: static

REQUIREMENTS: Python 3.8+ (standard library only).

DESCRIPTION
    `modules/editor/pill_editor_core/src/splash/pill_spinner.rs` carries the
    Pill mark's three contours (`HOLLOW_OUTER`, `HOLLOW_INNER` and `SOLID`) and
    the icon centre (`ICON_CENTRE`) as Rust constants transcribed from
    `modules/editor/pill_editor_core/assets/pill_mark.svg`. The app icons are
    rendered from the SVG by `devops/tools/generate_app_icons.py`, and nothing
    compared the spinner's copy with the SVG until this suite did.

    The suite parses the SVG's path into its three closed contours of
    `(start, segments)` and compares each segment's kind and points with the
    Rust constant; the path's translate gives the icon centre. An edited SVG
    or an edited spinner constant fails here naming both files. The suite
    checks the transcription rather than generating it - the SVG is the one
    definition, and a generator belongs here only if the SVG is meant to
    change.

USAGE:
  python devops/tests/test_pill_spinner.py
"""
import re
import sys
from pathlib import Path
from xml.etree import ElementTree

DEVOPS_ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(DEVOPS_ROOT))

from core.paths import REPOSITORY_ROOT  # noqa: E402

MARK_PATH = (
    REPOSITORY_ROOT
    / "modules"
    / "editor"
    / "pill_editor_core"
    / "assets"
    / "pill_mark.svg"
)
SPINNER_SOURCE_PATH = (
    REPOSITORY_ROOT
    / "modules"
    / "editor"
    / "pill_editor_core"
    / "src"
    / "splash"
    / "pill_spinner.rs"
)

CONTOUR_NAMES = ("HOLLOW_OUTER", "HOLLOW_INNER", "SOLID")
POINT_TOLERANCE = 1.0e-6
CENTRE_TOLERANCE = 1.0e-3

NUMBER_PATTERN = r"-?\d+(?:\.\d+)?"
PATH_TOKEN = re.compile(r"[A-Za-z]|-?\d*\.?\d+(?:[eE][-+]?\d+)?")
POINT_PATTERN = re.compile(
    r"\[\s*({number})\s*,\s*({number})\s*\]".format(number=NUMBER_PATTERN)
)
SEGMENT_PATTERN = re.compile(r"Segment::(Line|Curve)\(([^)]*)\)")
TRANSLATE_PATTERN = re.compile(r"translate\s*\(([^)]*)\)")


class SpinnerMarkError(AssertionError):
    """The spinner's contours or centre disagree with the Pill mark SVG."""


def read_svg_mark():
    """The mark SVG's path text and its own transform attribute."""
    root = ElementTree.parse(str(MARK_PATH)).getroot()
    path_elements = [
        svg_element
        for svg_element in root.iter()
        if svg_element.tag.split("}")[-1] == "path"
    ]
    if len(path_elements) != 1:
        raise SpinnerMarkError(
            "{} holds {} path elements, expected the mark's one path".format(
                MARK_PATH.name, len(path_elements)
            )
        )
    path_element = path_elements[0]
    return path_element.get("d") or "", path_element.get("transform") or ""


def parse_svg_contours(path_text):
    """The path's closed contours as `(start, segments)` in the icon's units."""
    tokens = PATH_TOKEN.findall(path_text)
    contours = []
    start = None
    position = None
    segments = []
    command = None
    index = 0
    while index < len(tokens):
        token = tokens[index]
        if token.isalpha():
            command = token
            index += 1
            if command == "Z":
                if start is None:
                    raise SpinnerMarkError(
                        "{} closes a contour it never opened".format(MARK_PATH.name)
                    )
                # A close whose point is not the start is a straight line back
                # to it, which the spinner's contour tables spell out.
                if position != start:
                    segments.append(("Line", (start,)))
                contours.append((start, segments))
                start = None
                position = None
                segments = []
            continue
        if command == "M":
            if start is not None:
                raise SpinnerMarkError(
                    "{} starts a contour before closing the last".format(MARK_PATH.name)
                )
            start = (float(tokens[index]), float(tokens[index + 1]))
            position = start
            index += 2
            # SVG reads coordinate pairs after a move as implicit lines.
            command = "L"
        elif command == "L":
            position = (float(tokens[index]), float(tokens[index + 1]))
            segments.append(("Line", (position,)))
            index += 2
        elif command == "C":
            control_one = (float(tokens[index]), float(tokens[index + 1]))
            control_two = (float(tokens[index + 2]), float(tokens[index + 3]))
            end = (float(tokens[index + 4]), float(tokens[index + 5]))
            position = end
            segments.append(("Curve", (control_one, control_two, end)))
            index += 6
        else:
            raise SpinnerMarkError(
                "{} uses an unsupported path command: {}".format(
                    MARK_PATH.name, command
                )
            )
    if start is not None:
        raise SpinnerMarkError(
            "{} leaves its last contour unclosed".format(MARK_PATH.name)
        )
    return contours


def read_svg_icon_centre(transform_text):
    """The icon centre the path's translate moves the mark away from."""
    match = TRANSLATE_PATTERN.search(transform_text)
    if not match:
        raise SpinnerMarkError(
            "{} carries no translate transform on its path".format(MARK_PATH.name)
        )
    numbers = [
        float(part) for part in re.split(r"[,\s]+", match.group(1).strip()) if part
    ]
    if len(numbers) == 1:
        numbers.append(0.0)
    if len(numbers) != 2:
        raise SpinnerMarkError(
            "{} path translate has {} numbers, expected one point".format(
                MARK_PATH.name, len(numbers)
            )
        )
    return -numbers[0], -numbers[1]


def parse_rust_contour(source_text, contour_name):
    """The `(start, segments)` one Rust `Contour` constant declares."""
    block_match = re.search(
        r"const {name}: Contour = \((.*?)\n\);".format(name=contour_name),
        source_text,
        re.DOTALL,
    )
    if not block_match:
        raise SpinnerMarkError(
            "{} declares no `{}` contour".format(
                SPINNER_SOURCE_PATH.name, contour_name
            )
        )
    block = block_match.group(1)
    start_match = POINT_PATTERN.search(block)
    if not start_match:
        raise SpinnerMarkError(
            "{} `{}` has no start point".format(
                SPINNER_SOURCE_PATH.name, contour_name
            )
        )
    start = (float(start_match.group(1)), float(start_match.group(2)))
    segments_marker = block.find("&[")
    if segments_marker < 0:
        raise SpinnerMarkError(
            "{} `{}` has no segment list".format(
                SPINNER_SOURCE_PATH.name, contour_name
            )
        )
    segments = []
    for kind, arguments in SEGMENT_PATTERN.findall(block[segments_marker:]):
        points = [
            (float(x_coordinate), float(y_coordinate))
            for x_coordinate, y_coordinate in POINT_PATTERN.findall(arguments)
        ]
        expected_points = 1 if kind == "Line" else 3
        if len(points) != expected_points:
            raise SpinnerMarkError(
                "{} `{}` has a {} segment with {} points, expected {}".format(
                    SPINNER_SOURCE_PATH.name,
                    contour_name,
                    kind,
                    len(points),
                    expected_points,
                )
            )
        segments.append((kind, tuple(points)))
    return start, segments


def read_spinner_centre(source_text):
    """The `ICON_CENTRE` point the spinner declares."""
    match = re.search(
        r"const ICON_CENTRE: \[f32; 2\] = \[([^\]]+)\];",
        source_text,
    )
    if not match:
        raise SpinnerMarkError(
            "{} declares no `ICON_CENTRE`".format(SPINNER_SOURCE_PATH.name)
        )
    numbers = [float(part.strip()) for part in match.group(1).split(",")]
    if len(numbers) != 2:
        raise SpinnerMarkError(
            "{} `ICON_CENTRE` has {} numbers, expected one point".format(
                SPINNER_SOURCE_PATH.name, len(numbers)
            )
        )
    return numbers[0], numbers[1]


def check_points_match(label, svg_point, spinner_point):
    """Raises when one SVG point and one spinner point differ."""
    if (
        abs(svg_point[0] - spinner_point[0]) > POINT_TOLERANCE
        or abs(svg_point[1] - spinner_point[1]) > POINT_TOLERANCE
    ):
        raise SpinnerMarkError(
            "{} disagrees with {} at {}: the spinner has {}, the SVG has {}".format(
                SPINNER_SOURCE_PATH.name,
                MARK_PATH.name,
                label,
                spinner_point,
                svg_point,
            )
        )


def check_contour_matches(contour_name, svg_contour, spinner_contour):
    """Compares one spinner contour constant with the SVG's same subpath."""
    svg_start, svg_segments = svg_contour
    spinner_start, spinner_segments = spinner_contour
    check_points_match("{} start".format(contour_name), svg_start, spinner_start)
    if len(svg_segments) != len(spinner_segments):
        raise SpinnerMarkError(
            "{}: {} has {} segments, {} has {}".format(
                contour_name,
                SPINNER_SOURCE_PATH.name,
                len(spinner_segments),
                MARK_PATH.name,
                len(svg_segments),
            )
        )
    for segment_index, (svg_segment, spinner_segment) in enumerate(
        zip(svg_segments, spinner_segments)
    ):
        svg_kind, svg_points = svg_segment
        spinner_kind, spinner_points = spinner_segment
        segment_label = "{} segment {}".format(contour_name, segment_index + 1)
        if svg_kind != spinner_kind:
            raise SpinnerMarkError(
                "{}: {} has a {}, {} has a {}".format(
                    segment_label,
                    SPINNER_SOURCE_PATH.name,
                    spinner_kind,
                    MARK_PATH.name,
                    svg_kind,
                )
            )
        for point_index, (svg_point, spinner_point) in enumerate(
            zip(svg_points, spinner_points)
        ):
            check_points_match(
                "{} point {}".format(segment_label, point_index + 1),
                svg_point,
                spinner_point,
            )


def check_spinner_matches_mark():
    """Checks the spinner's contours and centre against the Pill mark SVG."""
    path_text, transform_text = read_svg_mark()
    contours = parse_svg_contours(path_text)
    if len(contours) != len(CONTOUR_NAMES):
        raise SpinnerMarkError(
            "{} has {} contours, expected the Pill mark's {}".format(
                MARK_PATH.name, len(contours), len(CONTOUR_NAMES)
            )
        )
    source_text = SPINNER_SOURCE_PATH.read_text(encoding="utf-8")
    for contour_name, svg_contour in zip(CONTOUR_NAMES, contours):
        spinner_contour = parse_rust_contour(source_text, contour_name)
        check_contour_matches(contour_name, svg_contour, spinner_contour)
    svg_centre = read_svg_icon_centre(transform_text)
    spinner_centre = read_spinner_centre(source_text)
    for axis, svg_coordinate, spinner_coordinate in zip(
        "xy", svg_centre, spinner_centre
    ):
        if abs(svg_coordinate - spinner_coordinate) > CENTRE_TOLERANCE:
            raise SpinnerMarkError(
                "{} `ICON_CENTRE` {} is {}, the SVG translate gives {}".format(
                    SPINNER_SOURCE_PATH.name,
                    axis,
                    spinner_coordinate,
                    svg_coordinate,
                )
            )


def run_spinner_checks():
    """Runs every check the suite makes."""
    check_spinner_matches_mark()


def main():
    """Runs the checks and prints the suite's pass or fail line."""
    try:
        run_spinner_checks()
        print("  PASS  the splash spinner's contours match the Pill mark SVG")
    except SpinnerMarkError as error:
        print("  FAIL  {}".format(error))
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
