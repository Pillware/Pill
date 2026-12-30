"""The editor suite's navigation-gizmo steps.

Every scene viewport carries Blender's navigation figure in its top-right
corner: six axis balls, a projection toggle and zoom and pan rows. These steps
drive what the person asked the item for:

- clicking an axis ball animates the view into that axis's orthographic view,
  which the snap's start and finish report and `dump cameras` confirms;
- orbiting afterwards keeps the view orthographic;
- the projection toggle switches the view directly;
- the zoom row zooms while it is dragged, and the pan row moves the pivot.

The log vocabulary comes from `editor_log_tokens`; the tokens' field order is
the contract these patterns pin.

The area runs inside the shared session right after the scene views and toolbar area: its
clicks need a scene view in front, which that area leaves there.
"""

import re

import yaml

from core import log_layout
from core.editor_log_tokens import (
    CAMERA_FLIGHT_ENDED_TOKEN,
    CAMERA_FLIGHT_PRESS_TOKEN,
    CAMERA_FLIGHT_SPEED_SAVED_TOKEN,
    CAMERA_FLIGHT_SPEED_TOKEN,
    CAMERA_FLIGHT_STARTED_TOKEN,
    CAMERA_PATTERN,
    CAMERAS_TOKEN,
    NAVIGATION_CLICK_TOKEN,
    NAVIGATION_GIZMO_TOKEN,
    NAVIGATION_ITEM_PATTERN,
    NAVIGATION_PROJECTION_TOKEN,
    NAVIGATION_SNAP_FINISHED_TOKEN,
    NAVIGATION_SNAP_STARTED_TOKEN,
    NAVIGATION_ZOOM_TOKEN,
    PANEL_ACTIVATED_TOKEN,
    PREFERENCES_SAVED_TOKEN,
    SCENE_VIEW_RECT_TOKEN,
)
from editor_step_areas import StepArea, StepContext
from editor_step_support import (
    SETTLE_DUMP_LIMIT,
    logged_scene_rect,
    print_ok,
    wait_for_frame_advance,
    StepState,
)

# The tolerance the camera angles are compared with: a snap lands on the axis
# exactly, and only the printed float is rounded.
ANGLE_TOLERANCE = 1e-3

# The editor's default `editor.fly_speed`, the speed a flight starts with.
FLY_SPEED_DEFAULT = 3

# How far a drag moves the pointer, in points.
DRAG_POINTS = 40.0

# The yaw a view looking down the world's X axis carries.
LOOKING_DOWN_X = 1.5707964


def message_pattern(token: str, fields: str) -> str:
    """The one-line pattern for a token followed by `fields`."""
    return log_layout.message_then_fields_pattern(re.escape(token), fields)


def front_view(session) -> None:
    """Brings the first scene view's panel to the front, so its figure takes clicks."""
    begin = session.length()
    session.send("panel scene")
    session.wait(
        message_pattern(PANEL_ACTIVATED_TOKEN, r'\s+panel="scene"'),
        30,
        "the first scene view's panel",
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
    """One scene view's camera, as `dump cameras` reports it once it stopped easing."""
    for _ in range(SETTLE_DUMP_LIMIT):
        dump = session.request("dump cameras", re.escape(CAMERAS_TOKEN), 30, "the camera dump")
        matches = [
            match for match in re.finditer(CAMERA_PATTERN, dump) if int(match.group(1)) == view
        ]
        assert matches, "the camera dump carried no view {}: {}".format(view, dump[-500:])
        match = matches[-1]
        if match.group(10) == "true":
            return {
                "yaw": float(match.group(2)),
                "pitch": float(match.group(3)),
                "distance": float(match.group(4)),
                "orthographic": match.group(5) == "true",
                "height": float(match.group(6)),
                "pivot": (float(match.group(7)), float(match.group(8)), float(match.group(9))),
            }
        wait_for_frame_advance(session, "a frame of view {}'s camera easing".format(view))
    raise AssertionError("view {}'s camera never settled: {}".format(view, dump[-500:]))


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
    for part in ("x", "-x", "y", "-y", "z", "-z", "projection", "zoom", "pan"):
        item_rect(session, 0, part)
    print_ok("the navigation figure reported its six axes and its three controls")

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

    # Step 4: an orbit keeps the orthographic projection. A drag on the circle
    # orbits, and the view stays orthographic while its yaw or pitch moves.
    drag_from(
        session,
        figure_centre(session),
        DRAG_POINTS,
        DRAG_POINTS,
        message_pattern(NAVIGATION_CLICK_TOKEN, r'\s+view=0\s+request="orbit'),
        "the orbit reached the camera",
    )
    orbited = camera(session, 0)
    assert orbited["orthographic"], (
        "the orbit left the orthographic projection: {}".format(orbited)
    )
    assert (
        abs(orbited["yaw"] - snapped["yaw"]) > ANGLE_TOLERANCE
        or abs(orbited["pitch"] - snapped["pitch"]) > ANGLE_TOLERANCE
    ), "the orbit moved nothing: {}".format(orbited)
    print_ok("orbiting kept the orthographic projection")

    # Step 5: the projection toggle switches the view directly, both ways.
    begin = session.length()
    click_part(session, 0, "projection", "toggle projection", "the projection row's request")
    session.wait(
        message_pattern(NAVIGATION_PROJECTION_TOKEN, r"\s+view=0\s+orthographic=false"),
        30,
        "the toggle switched to perspective",
        begin,
    )
    assert not camera(session, 0)["orthographic"], "the toggle did not reach the camera"
    begin = session.length()
    click_part(session, 0, "projection", "toggle projection", "the projection row's request again")
    session.wait(
        message_pattern(NAVIGATION_PROJECTION_TOKEN, r"\s+view=0\s+orthographic=true"),
        30,
        "the toggle switched back",
        begin,
    )
    print_ok("the projection row switches the view both ways")

    # Step 6: the zoom row zooms while it is dragged: dragging the mouse up
    # scales down what the orthographic view covers.
    before = camera(session, 0)
    assert before["orthographic"], (
        "the projection toggles left the view in perspective: {}".format(before)
    )
    drag_from(
        session,
        item_centre(session, 0, "zoom"),
        0.0,
        -DRAG_POINTS,
        message_pattern(NAVIGATION_ZOOM_TOKEN, r"\s+view=0\s+orthographic=true"),
        "the zoom row's request",
    )
    after = camera(session, 0)
    assert after["height"] < before["height"], (
        "dragging the zoom row up did not shrink the covered height: {} then {}".format(
            before, after
        )
    )
    print_ok("the zoom row scaled down the orthographic view when dragged up")

    # Step 7: the pan row pans while it is dragged, which moves the pivot.
    before = camera(session, 0)
    drag_from(
        session,
        item_centre(session, 0, "pan"),
        DRAG_POINTS,
        0.0,
        message_pattern(NAVIGATION_CLICK_TOKEN, r'\s+view=0\s+request="pan'),
        "the pan row's request",
    )
    after = camera(session, 0)
    moved = sum(abs(left - right) for left, right in zip(before["pivot"], after["pivot"]))
    assert moved > 1e-4, "the pan row moved no pivot: {} then {}".format(before, after)
    print_ok("the pan row slid the view")

    # Step 8: RMB free-fly. A press released without moving is a click and does
    # not fly; holding RMB and moving starts a flight that turns the view in
    # place, moves it with WASD/QE in its own space, tunes the speed from the
    # wheel and saves editor.fly_speed once on release.
    session.request(
        "dump scenes",
        re.escape(SCENE_VIEW_RECT_TOKEN),
        30,
        "the scene view rectangles",
    )
    scene_rect = logged_scene_rect(session, 0)
    assert scene_rect[4], "view 0 is not visible for the flight step"
    # Away from the centre chip, which belongs to the UI.
    press_x = scene_rect[0] + scene_rect[2] * 0.3
    press_y = scene_rect[1] + scene_rect[3] * 0.35
    before = camera(session, 0)
    begin = session.length()
    session.send("camera fly press {:.0f} {:.0f}".format(press_x, press_y))
    session.wait(
        message_pattern(CAMERA_FLIGHT_PRESS_TOKEN, r"\s+view=0"),
        30,
        "the right-button press",
        begin,
    )
    session.send("camera fly release")
    wait_for_frame_advance(session, "the still click released")
    assert camera(session, 0) == before, "a still RMB press flew the camera"
    print_ok("a still RMB press stays a click and does not fly")

    moved_x = press_x + DRAG_POINTS
    begin = session.length()
    session.send("camera fly press {:.0f} {:.0f}".format(press_x, press_y))
    session.send("camera fly move {:.0f} {:.0f}".format(moved_x, press_y))
    session.wait(
        message_pattern(CAMERA_FLIGHT_STARTED_TOKEN, r"\s+view=0"),
        30,
        "the flight started",
        begin,
    )
    after = camera(session, 0)
    assert abs(after["yaw"] - before["yaw"]) > ANGLE_TOLERANCE, (
        "holding RMB and moving turned no yaw: {} then {}".format(before, after)
    )
    assert after["orthographic"], "the flight left the orthographic projection"
    assert abs(after["height"] - before["height"]) < ANGLE_TOLERANCE, (
        "the flight changed the orthographic height: {} then {}".format(
            before, after
        )
    )
    assert abs(after["distance"] - before["distance"]) < ANGLE_TOLERANCE, (
        "the flight changed the orbit distance: {} then {}".format(before, after)
    )
    print_ok("holding RMB and moving turned the orthographic view in place")

    pivot_before = after["pivot"]
    session.send("camera fly keys 1 0 0")
    wait_for_frame_advance(session, "a frame of forward flight")
    wait_for_frame_advance(session, "a second frame of forward flight")
    session.send("camera fly keys 0 0 0")
    wait_for_frame_advance(session, "a frame with the flight keys released")
    after = camera(session, 0)
    flown = sum(
        abs(left - right) for left, right in zip(pivot_before, after["pivot"])
    )
    assert flown > 1e-4, "held forward moved no pivot: {} then {}".format(
        pivot_before, after["pivot"]
    )
    assert after["orthographic"], "forward flight left the orthographic projection"
    assert abs(after["height"] - before["height"]) < ANGLE_TOLERANCE, (
        "forward flight changed the orthographic height: {}".format(after)
    )
    print_ok("held forward moved the flying camera {:.3f} units in its own space".format(flown))

    preferences_path = session.sandbox / "RustHybridEcs" / "preferences.yaml"
    # The default speed after two wheel lines, as the file stores it.
    expected_fly_speed = round(FLY_SPEED_DEFAULT * 1.15 ** 2, 2)
    before_tuning = yaml.safe_load(preferences_path.read_text(encoding="utf-8")) or {}
    assert (before_tuning.get("editor") or {}).get("fly_speed") != expected_fly_speed, (
        "a flight wrote editor.fly_speed before the release: {}".format(before_tuning)
    )
    begin = session.length()
    session.send("camera fly wheel 2")
    session.wait(
        message_pattern(
            CAMERA_FLIGHT_SPEED_TOKEN,
            r"\s+view=0\s+lines=2\.0\s+fly_speed=[0-9.eE+]+",
        ),
        30,
        "the wheel tuned the flight",
        begin,
    )
    session.send("camera fly release")
    session.wait(
        message_pattern(CAMERA_FLIGHT_ENDED_TOKEN, r"\s+view=0"),
        30,
        "the flight ended",
        begin,
    )
    session.wait(
        message_pattern(CAMERA_FLIGHT_SPEED_SAVED_TOKEN, r"\s+fly_speed=[0-9.eE+]+"),
        30,
        "the tuned fly speed saved",
        begin,
    )
    session.wait(re.escape(PREFERENCES_SAVED_TOKEN), 30, "the fly speed preference written", begin)

    def read_written_fly_speed(_text):
        try:
            document = yaml.safe_load(preferences_path.read_text(encoding="utf-8")) or {}
        except (OSError, yaml.YAMLError):
            document = {}
        stored = (document.get("editor") or {}).get("fly_speed")
        return True if stored == expected_fly_speed else None

    session.wait_until(
        read_written_fly_speed,
        30,
        "the file did not store editor.fly_speed={}".format(expected_fly_speed),
        label="the fly speed file value",
        poll=0.2,
    )
    print_ok("the wheel tuned the flight speed and release saved editor.fly_speed")

    begin = session.length()
    session.send(f"edit preference editor.fly_speed {FLY_SPEED_DEFAULT}")
    session.wait(re.escape(PREFERENCES_SAVED_TOKEN), 30, "the fly speed restored", begin)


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
