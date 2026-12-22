"""The editor suite's navigation-gizmo steps.

Every scene viewport carries Blender's navigation figure in its top-right
corner: six axis balls, a projection toggle and zoom and pan rows. These steps
drive what the person asked the item for:

- clicking an axis ball animates the view into that axis's orthographic view,
  which the snap's start and finish report and `dump cameras` confirms;
- orbiting afterwards returns the view to perspective (Auto Perspective);
- the projection toggle switches the view directly;
- the zoom rows change what the view covers, and the pan row moves the pivot.

The log vocabulary comes from `editor_log_tokens`; the tokens' field order is
the contract these patterns pin.

The area runs inside the shared session right after the toolboxes area: its
clicks need a scene view in front, which that area leaves there.
"""

import re

from core import log_layout
from core.editor_log_tokens import (
    CAMERA_PATTERN,
    CAMERAS_TOKEN,
    NAVIGATION_AUTO_PERSPECTIVE_TOKEN,
    NAVIGATION_CLICK_TOKEN,
    NAVIGATION_GIZMO_TOKEN,
    NAVIGATION_ITEM_PATTERN,
    NAVIGATION_PAN_TOKEN,
    NAVIGATION_PROJECTION_TOKEN,
    NAVIGATION_SNAP_FINISHED_TOKEN,
    NAVIGATION_SNAP_STARTED_TOKEN,
    NAVIGATION_ZOOM_TOKEN,
    TAB_ACTIVATED_TOKEN,
)
from editor_step_areas import StepArea, StepContext
from editor_step_support import print_ok, StepState

# The tolerance the camera angles are compared with: a snap lands on the axis
# exactly, and only the printed float is rounded.
ANGLE_TOLERANCE = 1e-3

# How far a drag moves the pointer, in points.
DRAG_POINTS = 40.0

# The yaw a view looking down the world's X axis carries.
LOOKING_DOWN_X = 1.5707964


def message_pattern(token: str, fields: str) -> str:
    """The one-line pattern for a token followed by `fields`."""
    return log_layout.message_then_fields_pattern(re.escape(token), fields)


def front_view(session) -> None:
    """Brings the first scene view's tab to the front, so its figure takes clicks."""
    begin = session.length()
    session.send("tab scene")
    session.wait(
        message_pattern(TAB_ACTIVATED_TOKEN, r'\s+tab="scene"'),
        30,
        "the first scene view's tab",
        begin,
    )


def item_rect(session, view: int, item: str) -> tuple:
    """One part of the figure as the log last reported it: (x, y, width, height)."""
    session.wait(NAVIGATION_ITEM_PATTERN, 30, "the figure's parts", 0)
    found = None
    for match in re.finditer(NAVIGATION_ITEM_PATTERN, session.read_log()):
        if int(match.group(1)) == view and match.group(2) == item:
            found = match
    assert found, "the log never reported the {!r} part of view {}'s figure".format(item, view)
    return (
        float(found.group(3)),
        float(found.group(4)),
        float(found.group(5)),
        float(found.group(6)),
    )


def item_centre(session, view: int, item: str) -> tuple:
    """The centre of one part of the figure, from its logged rectangle."""
    x, y, width, height = item_rect(session, view, item)
    return (x + width * 0.5, y + height * 0.5)


def click_part(session, view: int, item: str, request: str, label: str) -> None:
    """Clicks one part of the figure and waits for the request it queued.

    A click is delivered on one frame and can be swallowed while the pointer is
    settling, so a miss is retried once with the rectangle read again.
    """
    pattern = message_pattern(
        NAVIGATION_CLICK_TOKEN, r'\s+view={}\s+request="{}'.format(view, re.escape(request))
    )
    for attempt in (1, 2):
        x, y = item_centre(session, view, item)
        begin = session.length()
        session.send("click {:.0f} {:.0f}".format(x, y))
        try:
            session.wait(pattern, 30, label, begin)
            return
        except TimeoutError:
            if attempt == 2:
                raise
            print("  [RETRY] the {!r} click missed; retrying once".format(item))


def drag_from(session, start: tuple, dx: float, dy: float, pattern: str, label: str) -> None:
    """Drags from `start` by (dx, dy) and waits for the line the drag produces."""
    begin = session.length()
    session.send(
        "drag {:.0f} {:.0f} {:.0f} {:.0f}".format(
            start[0], start[1], start[0] + dx, start[1] + dy
        )
    )
    session.wait(pattern, 30, label, begin)


def camera(session, view: int) -> dict:
    """One scene view's camera, as `dump cameras` reports it."""
    dump = session.request("dump cameras", re.escape(CAMERAS_TOKEN), 30, "the camera dump")
    for match in re.finditer(CAMERA_PATTERN, dump):
        if int(match.group(1)) == view:
            return {
                "yaw": float(match.group(2)),
                "pitch": float(match.group(3)),
                "distance": float(match.group(4)),
                "orthographic": match.group(5) == "true",
                "height": float(match.group(6)),
                "pivot": (float(match.group(7)), float(match.group(8)), float(match.group(9))),
            }
    raise AssertionError("the camera dump carried no view {}: {}".format(view, dump[-500:]))


def figure_centre(session) -> tuple:
    """The centre of the figure's circle, from the logged gizmo rectangle."""
    pattern = message_pattern(
        NAVIGATION_GIZMO_TOKEN,
        r"\s+view=0\s+x=(-?[0-9.]+)\s+y=(-?[0-9.]+)\s+width=([0-9.]+)\s+height=([0-9.]+)",
    )
    session.wait(pattern, 30, "the figure's rectangle", 0)
    last = None
    for match in re.finditer(pattern, session.read_log()):
        last = match
    assert last, "the log never reported view 0's figure"
    x, y, width, height = (
        float(last.group(1)),
        float(last.group(2)),
        float(last.group(3)),
        float(last.group(4)),
    )
    return (x + width * 0.5, y + height * 0.5)


def run_navigation_gizmo_steps(state: StepState) -> None:
    """The steps through: a snap, Auto Perspective, the toggle, zoom and pan."""
    session = state.session

    # Step 1: the first scene view is the one on top, so its figure is the one a
    # click reaches. Every viewport is a child window of its own.
    front_view(session)

    # Step 2: the figure reported its parts, which is what the clicks aim at.
    camera(session, 0)
    for item in ("x", "-x", "y", "-y", "z", "-z", "projection", "zoom_in", "zoom_out", "pan"):
        item_rect(session, 0, item)
    print_ok("the navigation figure reported its six axes and its four controls")

    # Step 3: the +X ball carries the view into the orthographic X view, over the
    # smooth view rather than at once.
    begin = session.length()
    click_part(session, 0, "x", "snap axis=x", "the +X ball's request")
    session.wait(
        message_pattern(NAVIGATION_SNAP_STARTED_TOKEN, r'\s+view=0\s+axis="x"'),
        30,
        "the snap started",
        begin,
    )
    session.wait(
        message_pattern(NAVIGATION_SNAP_FINISHED_TOKEN, r"\s+view=0\s+orthographic=true"),
        30,
        "the snap finished",
        begin,
    )
    snapped = camera(session, 0)
    assert snapped["orthographic"], "the snap left the view in perspective: {}".format(snapped)
    assert abs(snapped["yaw"] - LOOKING_DOWN_X) < ANGLE_TOLERANCE, (
        "the view does not look down X: {}".format(snapped)
    )
    assert abs(snapped["pitch"]) < ANGLE_TOLERANCE, (
        "the X view is not level: {}".format(snapped)
    )
    print_ok("an axis click animated the view into the orthographic X view")

    # Step 4: Auto Perspective. A drag on the circle orbits, and an orbit out of
    # an axis view returns it to perspective.
    drag_from(
        session,
        figure_centre(session),
        DRAG_POINTS,
        DRAG_POINTS,
        re.escape(NAVIGATION_AUTO_PERSPECTIVE_TOKEN),
        "the orbit left the axis view",
    )
    orbited = camera(session, 0)
    assert not orbited["orthographic"], (
        "the orbit kept the orthographic projection: {}".format(orbited)
    )
    assert (
        abs(orbited["yaw"] - snapped["yaw"]) > ANGLE_TOLERANCE
        or abs(orbited["pitch"] - snapped["pitch"]) > ANGLE_TOLERANCE
    ), "the orbit moved nothing: {}".format(orbited)
    print_ok("orbiting an axis view returned it to perspective")

    # Step 5: the projection toggle switches the view directly, both ways.
    begin = session.length()
    click_part(session, 0, "projection", "toggle projection", "the projection row's request")
    session.wait(
        message_pattern(NAVIGATION_PROJECTION_TOKEN, r"\s+view=0\s+orthographic=true"),
        30,
        "the toggle switched to orthographic",
        begin,
    )
    assert camera(session, 0)["orthographic"], "the toggle did not reach the camera"
    begin = session.length()
    click_part(session, 0, "projection", "toggle projection", "the projection row's request again")
    session.wait(
        message_pattern(NAVIGATION_PROJECTION_TOKEN, r"\s+view=0\s+orthographic=false"),
        30,
        "the toggle switched back",
        begin,
    )
    print_ok("the projection row switches the view both ways")

    # Step 6: the zoom rows change what a perspective view covers by moving the
    # eye, so the distance is what moves.
    before = camera(session, 0)
    begin = session.length()
    click_part(session, 0, "zoom_in", "zoom lines=", "the zoom-in row's request")
    session.wait(
        message_pattern(NAVIGATION_ZOOM_TOKEN, r"\s+view=0\s+orthographic=false"),
        30,
        "the zoom reached the camera",
        begin,
    )
    after = camera(session, 0)
    assert after["distance"] < before["distance"], (
        "zoom in did not move the eye closer: {} then {}".format(before, after)
    )
    print_ok("the zoom-in row moved the eye closer")

    # Step 7: the pan row pans while it is dragged, which moves the pivot. The
    # row's request is applied one frame after it is queued, so the wait is for
    # the line the applied pan logs, not for the request.
    before = camera(session, 0)
    drag_from(
        session,
        item_centre(session, 0, "pan"),
        DRAG_POINTS,
        0.0,
        message_pattern(NAVIGATION_PAN_TOKEN, r"\s+view=0\s+pivot_x="),
        "the pan reached the camera",
    )
    after = camera(session, 0)
    moved = sum(abs(left - right) for left, right in zip(before["pivot"], after["pivot"]))
    assert moved > 1e-4, "the pan row moved no pivot: {} then {}".format(before, after)
    print_ok("the pan row slid the view")


def _area_entry(context: "StepContext") -> None:
    """Runs this area against the run's shared state."""
    run_navigation_gizmo_steps(context.state)


AREA = StepArea(
    name="navigation_gizmo",
    order=9.6,
    run=_area_entry,
    needs=(),
    provides=(),
)
