"""The editor suite's widgets gallery steps.

The Widgets Gallery tab shows every shared editor widget once live and then
one preview row per state, each cell drawn by the widget's own paint code, and
logs one `[editor] widgets gallery cell` rectangle per preview cell. These
steps open the tab through the scripted channel, wait for the cell lines and
read them back: one cell per widget and state in the table's order, every
cell the same fixed size and non-empty, in one column with one row per cell so
no two cells overlap.

The area opens a session of its own, like the ui debugger area, because the
run's shared session has already quit its editor by the time a standalone
area runs.
"""

import re
from typing import Dict, List, NamedTuple, Tuple

from core import log_layout
from core.editor_log_tokens import (
    EDITOR_SHELL_LOADED_TOKEN,
    EDITOR_WINDOW_CREATED_TOKEN,
    PANEL_DOCKED_TOKEN,
    WIDGETS_GALLERY_CELL_PATTERN,
    WIDGETS_GALLERY_CELL_TOKEN,
)
from core.editor_session import EditorSession
from editor_step_areas import StepArea, StepContext
from editor_step_support import print_ok

# The states the gallery's preview rows name, beside `idle`.
GALLERY_STATES = ("idle", "hovered", "active", "on", "disabled", "refused", "invalid")

# The widgets the gallery's table lists, in draw order.
GALLERY_WIDGETS = (
    "field",
    "switch",
    "tag",
    "combo_button",
    "icon_button",
    "slider",
    "colour_field",
    "number_field",
    "check_box",
    "text_field",
    "choice_field",
    "read_only_field",
    "reference_field",
    "section_header",
    "menu_row",
    "tooltip",
    "outline",
    "popup",
    "floating_panel",
    "field_row",
    "vector_row",
    "header_row",
    "space_row",
    "read_only_row",
)

# The states each widget's cells must include: the table's own choices for the
# widgets whose states are not just idle and hovered.
REQUIRED_STATES = {
    "switch": ("idle", "hovered", "on"),
    "read_only_field": ("idle", "invalid"),
    "reference_field": ("idle", "hovered", "refused"),
    "outline": ("idle", "refused", "invalid"),
}

# The last cell the table draws: its line means the pass logged every cell.
LAST_CELL = ("read_only_row", "idle")


class GalleryCell(NamedTuple):
    """One logged gallery cell: the widget and preview state it shows, its rect."""

    widget_name: str
    preview_state: str
    x: float
    y: float
    width: float
    height: float


def collect_gallery_cells(session, begin: int) -> List[GalleryCell]:
    """Reads the gallery cell lines logged since `begin`, in log order."""
    return [
        GalleryCell(
            widget_name=match.group(1),
            preview_state=match.group(2),
            x=float(match.group(3)),
            y=float(match.group(4)),
            width=float(match.group(5)),
            height=float(match.group(6)),
        )
        for match in re.finditer(WIDGETS_GALLERY_CELL_PATTERN, session.read_since(begin))
    ]


def settle_cells(cells: List[GalleryCell]) -> Dict[Tuple[str, str], GalleryCell]:
    """The last cell logged for each widget and state: where it settled."""
    settled = {}
    for cell in cells:
        settled[(cell.widget_name, cell.preview_state)] = cell
    return settled


def assert_widget_order(cells: List[GalleryCell]) -> None:
    """The widgets are logged in the table's own order, each as one block."""
    widget_order: List[str] = []
    for cell in cells:
        if cell.widget_name not in widget_order:
            widget_order.append(cell.widget_name)
    assert widget_order == list(GALLERY_WIDGETS), (
        "the gallery logged its widgets out of the table's order:\n  logged:  {}\n  table:   {}".format(
            ", ".join(widget_order), ", ".join(GALLERY_WIDGETS)
        )
    )


def assert_states(settled: Dict[Tuple[str, str], GalleryCell]) -> None:
    """Every widget shows the states the table gives it, each once."""
    states_of: Dict[str, List[str]] = {}
    for cell_widget_name, cell_preview_state in settled:
        states_of.setdefault(cell_widget_name, []).append(cell_preview_state)
    for widget_name, preview_states in states_of.items():
        assert "idle" in preview_states, "{} has no idle cell: {}".format(
            widget_name, preview_states
        )
        for shown_state in preview_states:
            assert shown_state in GALLERY_STATES, "{} shows an unknown state: {}".format(
                widget_name, shown_state
            )
        for required_state in REQUIRED_STATES.get(widget_name, ()):
            assert required_state in preview_states, "{} has no {} cell: {}".format(
                widget_name, required_state, preview_states
            )
    assert set(states_of) == set(GALLERY_WIDGETS), (
        "the gallery logged cells for other widgets than the table names: {}".format(
            sorted(set(states_of) ^ set(GALLERY_WIDGETS))
        )
    )


def assert_cell_layout(settled: Dict[Tuple[str, str], GalleryCell]) -> None:
    """The cells are one fixed size, non-empty, in one column, one per row."""
    cells = list(settled.values())
    assert cells, "the gallery logged no cell"
    for cell in cells:
        assert cell.width > 0.0 and cell.height > 0.0, "{} logged an empty cell: {}".format(
            describe_cell(cell), cell
        )
    first_cell = cells[0]
    for candidate in cells:
        assert (candidate.width, candidate.height) == (first_cell.width, first_cell.height), (
            "{} is {}x{} where {} is {}x{}: the cells are not one fixed size".format(
                describe_cell(candidate),
                candidate.width,
                candidate.height,
                describe_cell(first_cell),
                first_cell.width,
                first_cell.height,
            )
        )
        assert abs(candidate.x - first_cell.x) <= 0.5, (
            "{} sits at x={}, not in the gallery's column at {}".format(
                describe_cell(candidate), candidate.x, first_cell.x
            )
        )
    rows = sorted(cells, key=lambda cell: cell.y)
    for above, below in zip(rows, rows[1:]):
        overlap = (above.y + above.height) - below.y
        assert overlap <= 0.5, "{} and {} overlap vertically by {}".format(
            describe_cell(above), describe_cell(below), overlap
        )


def describe_cell(cell: GalleryCell) -> str:
    """The widget and state a cell shows, for a failure message."""
    return "{}/{}".format(cell.widget_name, cell.preview_state)


def run_widgets_gallery_steps(context: "StepContext") -> None:
    """The steps through: open the tab and read its cell lines back."""
    session = EditorSession(
        "widgets_gallery",
        "main",
        project=context.project,
        test_seconds=300,
        binary=context.binary,
    )
    session.start(editor_settings={"editor.continuous_redraw": True})
    try:
        session.wait_for_match(
            re.escape(EDITOR_WINDOW_CREATED_TOKEN), 180, "gallery startup"
        )
        session.wait_for_match(
            re.escape(EDITOR_SHELL_LOADED_TOKEN), 180, "gallery shell load"
        )
        _drive_gallery(session)
    finally:
        session.close()


def _drive_gallery(session) -> None:
    """The gallery's own steps, run while the area's session is alive."""
    # 1. The tab is not in the default layout, so the scripted command docks it
    # in the focused group and its body draws every entry's live widget and
    # preview rows.
    begin = session.length()
    session.send("panel widgets_gallery")
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(PANEL_DOCKED_TOKEN), r'\s+panel="widgets_gallery"'
        ),
        90,
        "the Widgets Gallery panel docked",
        begin,
    )
    print_ok("the Widgets Gallery tab is open")

    # 2. Every cell of the pass is logged; the last table entry's line means the
    # draw reached the end of the gallery.
    last_widget, last_state = LAST_CELL
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(WIDGETS_GALLERY_CELL_TOKEN),
            r'\s+widget="{}"\s+state="{}"'.format(last_widget, last_state),
        ),
        60,
        "the gallery's last cell",
        begin,
    )
    cells = collect_gallery_cells(session, begin)
    print_ok("the gallery logged {} cell lines".format(len(cells)))

    # 3. One cell per widget and state, in the table's own order.
    assert_widget_order(cells)
    settled = settle_cells(cells)
    assert_states(settled)
    print_ok(
        "the gallery logged {} cells over {} widgets".format(
            len(settled), len(GALLERY_WIDGETS)
        )
    )

    # 4. The cells are one fixed size, in one column, one per row.
    assert_cell_layout(settled)
    print_ok("every cell is one fixed size with no two overlapping")


AREA = StepArea(
    name="widgets_gallery",
    order=20,
    run=run_widgets_gallery_steps,
    needs=(),
    provides=(),
)
