"""The editor suite's startup and hover steps.

Moved verbatim from `test_editor_egui.py`; the tools it reads through come
from `editor_step_support`, the log vocabulary from `editor_log_tokens`.
"""

import json
import re
import time

from core.editor_session import ScriptedCommandRejected
from core import log_layout
from core.editor_log_tokens import (
    CURSOR_ICON_TOKEN,
    EDITOR_WINDOW_CREATED_TOKEN,
    EDITOR_SHELL_LOADED_TOKEN,
    OUTLINE_SET_TOKEN,
    PICK_ENTITY_PATTERN,
    PICK_NOTHING_PATTERN,
    PICK_PROBE_TIMEOUT,
    RENDER_GRAPH_TOKEN,
    ROWS_PATTERN,
    SCENE_DEFAULT_PLACEMENT_TOKEN,
    SCENE_RECT_PATTERN,
    SCENE_SURFACE_TOKEN,
    SELECTION_CHANGED_TOKEN,
    SPLASH_HIDDEN_TOKEN,
    SPLASH_MESSAGE_TOKEN,
    SPLASH_SHOWN_TOKEN,
    STARTUP_BATCH_CRATES_TOKEN,
    SPLITTER_PROBE_OFFSETS,
    SPLITTER_PROBE_TIMEOUT,
    SYSTEM_FRAME_REMOVED_TOKEN,
)
from editor_step_areas import StepArea, StepContext
from editor_step_support import (
    occurrence_count,
    print_ok,
    StepState,
    visible_scene_rect,
)


def run_startup_and_hover_steps(state: StepState) -> None:
    """The steps through: hovering the splitter asked for the resize cursor."""
    begin = state.begin
    session = state.session

    # Step 1: startup, all the way to both tabs reporting rows.
    session.wait_for_match(re.escape(EDITOR_WINDOW_CREATED_TOKEN), 450, "startup")
    # The splash: the window is dark while the host builds and loads the
    # project, so the editor draws the splash from inside that wait and takes
    # it down when the project is up - both before the window is announced.
    session.wait_for_match(
        log_layout.message_then_fields_pattern(
            re.escape(SPLASH_SHOWN_TOKEN), r'\s+posture="loading"\s+modules=\d+'
        ),
        120,
        "startup splash",
    )
    session.wait_for_match(re.escape(SPLASH_HIDDEN_TOKEN), 120, "splash hidden")
    splash_shown = session.find(re.escape(SPLASH_SHOWN_TOKEN)).start()
    splash_hidden = session.find(re.escape(SPLASH_HIDDEN_TOKEN)).start()
    window_created = session.find(re.escape(EDITOR_WINDOW_CREATED_TOKEN)).start()
    assert splash_shown < splash_hidden < window_created, (
        "the splash's lines came out of order: shown at {}, hidden at {}, window "
        "created at {}".format(splash_shown, splash_hidden, window_created)
    )
    print_ok("the startup splash was shown and hidden")
    session.wait_for_match(
        log_layout.message_then_fields_pattern(
            re.escape(SYSTEM_FRAME_REMOVED_TOKEN),
            r"\s+fills_screen=false\s+moved=false\s+resized=false",
        ),
        60,
        "the system frame went and left the window in place",
    )

    # While the startup batch runs, the host precalculates the crates it will
    # compile and the splash names both the settled count and the total in
    # place of the module sections bar.
    crates_line = session.wait_for_match(
        log_layout.message_then_fields_pattern(
            re.escape(STARTUP_BATCH_CRATES_TOKEN), r"\s+total=(\d+)\s+settled=\d+"
        ),
        120,
        "the startup batch's crate total",
    )
    crate_total = int(re.search(r"total=(\d+)", crates_line).group(1))
    assert crate_total > 0, f"the batch planned no crates: {crates_line}"
    splash_message = session.wait_for_match(
        log_layout.message_then_fields_pattern(
            re.escape(SPLASH_MESSAGE_TOKEN),
            r"\s+text=Building \d+ modules - \d+ / {} crates".format(crate_total),
        ),
        120,
        "the splash names the batch's crate counts",
    )
    print_ok(
        f"the splash showed the batch's crate progress: {crate_total} crates "
        f"({splash_message.split('text=')[-1]})"
    )
    session.wait_for_match(log_layout.message_then_fields_pattern(re.escape(SCENE_SURFACE_TOKEN), r"\s+surface=1\s+detached=false"),
        120,
        "scene surface",
    )
    # Both scene viewports attach: the default layout's Scene tab at startup,
    # and the second viewport the session opens through New Scene View once
    # the shell has loaded (`open_second_scene_view`).
    session.wait_occurrence(
        log_layout.message_then_fields_pattern(re.escape(SCENE_SURFACE_TOKEN), r"\s+surface=\d+\s+detached=false"),
        2,
        30,
        "second scene surface",
    )
    session.wait_for_match(re.escape(EDITOR_SHELL_LOADED_TOKEN), 180, "shell load")
    # The heartbeat also logs on the shell's first frame, which can come before
    # the project's entities reach the snapshot, so the wait is for the newest
    # line that lists some: one logs on the frame they arrive.
    def rows_with_entities(text: str):
        listed = [
            match
            for match in re.finditer(ROWS_PATTERN, text)
            if int(match.group(2)) > 0
        ]
        return listed[-1].group(0) if listed else None

    rows = session.wait_until(
        rows_with_entities,
        180,
        "rows heartbeat: no heartbeat listed an entity\n",
        label="rows heartbeat",
    )
    match = re.search(r"entities=(\d+)\s+systems=(\d+)", rows)
    assert match and int(match.group(1)) > 0, f"no entities in the rows: {rows}"
    print_ok(f"shell loaded, {rows}")

    # The render graph dump: the editor writes the renderer's last resolved
    # graph summary to its state directory and logs the line naming the file.
    graph_begin = session.length()
    session.send("dump render_graph")
    session.wait(re.escape(RENDER_GRAPH_TOKEN), 30, "the render graph dumped", graph_begin)
    graph_line = session.find(re.escape(RENDER_GRAPH_TOKEN), graph_begin)
    assert graph_line, session.read_since(graph_begin)[-400:]
    report_path = state.session.editor_state_directory / "render_graph.json"
    assert report_path.exists(), f"the render graph file was not written: {report_path}"
    report = json.loads(report_path.read_text(encoding="utf-8"))
    assert report.get("schema_version") == 1, report
    assert isinstance(report.get("timings"), dict), report
    surfaces = report.get("surfaces") or []
    assert surfaces, f"the render graph report has no surfaces: {report}"
    primary_graph = next(
        (surface for surface in surfaces if surface.get("surface_id") == 0),
        surfaces[0],
    )
    assert primary_graph["budget_bytes_per_pixel"] > 0, primary_graph
    assert primary_graph.get("captured") is True, primary_graph
    frame_context = primary_graph.get("frame_context") or {}
    assert isinstance(frame_context.get("frame_sequence"), int), frame_context
    assert frame_context.get("surface_kind") in ("editor", "game"), frame_context
    camera = frame_context.get("camera") or {}
    assert {"position", "near", "far", "projection"} <= camera.keys(), camera
    node_names = {node["name"] for node in primary_graph["nodes"]}
    assert "overlay" in node_names, node_names
    assert any(name.startswith("chain.") for name in node_names), node_names
    resource_names = {resource["name"] for resource in primary_graph["resources"]}
    assert "surface" in resource_names and "gbuffer.depth" in resource_names, resource_names
    change_match = session.find(r"render graph change[^\n]*", 0)
    assert change_match, "the renderer logged no render graph change line"
    change_line = change_match.group(0)
    for field in ("ran=", "dropped=", "channels="):
        assert field in change_line, change_line
    for node in primary_graph["nodes"]:
        assert {
            "name",
            "kind",
            "order",
            "reads",
            "writes",
            "state",
            "reason",
            "once_per_frame",
        } <= node.keys(), node
    for resource in primary_graph["resources"]:
        assert {
            "name",
            "kind",
            "format",
            "width",
            "height",
            "bytes",
            "bytes_per_pixel",
            "producer",
            "writers",
            "readers",
            "first_use",
            "last_use",
            "previous_frame",
            "allocation",
            "this_frame",
            "history",
        } <= resource.keys(), resource
        allocation = resource.get("allocation") or {}
        assert {"label", "usage", "bytes", "mip_levels", "layers"} <= allocation.keys(), allocation
    assert isinstance(primary_graph["edges"], list), primary_graph["edges"]
    assert isinstance(primary_graph["once_per_frame"], list), primary_graph
    passes = primary_graph.get("passes") or []
    assert passes, primary_graph
    nodes_by_name = {node["name"]: node for node in primary_graph["nodes"]}
    dropped_names = {
        node["name"]
        for node in primary_graph["nodes"]
        if node.get("state") == "dropped"
    }
    execution_orders = []
    for pass_entry in passes:
        assert pass_entry["node"] not in dropped_names, pass_entry
        assert {"node", "kind", "execution_order", "shader", "pipeline", "attachments", "bindings", "work", "cost"} <= pass_entry.keys(), pass_entry
        execution_orders.append(pass_entry["execution_order"])
        assert pass_entry["shader"].get("asset_path"), pass_entry
        assert pass_entry["shader"].get("stages"), pass_entry
        assert pass_entry["attachments"], pass_entry
        assert pass_entry["bindings"], pass_entry
        assert isinstance(pass_entry["cost"].get("cpu_record_ms"), (int, float)), pass_entry
        declared = set(nodes_by_name[pass_entry["node"]].get("reads", [])) | set(
            nodes_by_name[pass_entry["node"]].get("writes", [])
        )
        for binding in pass_entry["bindings"]:
            graph_resource = binding.get("graph_resource")
            if graph_resource:
                assert graph_resource in declared, (pass_entry["node"], graph_resource, declared)
    assert execution_orders == sorted(execution_orders), execution_orders
    for edge in primary_graph["edges"]:
        source = nodes_by_name.get(edge["from"], {})
        target = nodes_by_name.get(edge["to"], {})
        resource = edge["resource"]
        if edge["kind"] == "read":
            assert resource in source.get("writes", []), edge
            assert resource in target.get("reads", []), edge
        else:
            assert resource in source.get("writes", []), edge
            assert resource in target.get("writes", []), edge
    print_ok(
        "dump render_graph wrote {} node(s) and {} resource(s) for surface 0".format(
            len(primary_graph["nodes"]), len(primary_graph["resources"])
        )
    )

    # A scene view is placed only where the dock says its tab's body is. The
    # default layout's rectangle is the fallback posture's placement alone, so
    # a run with a loaded shell must never reach it: a view put there is a view
    # that jumps to a guessed position and back, which is what a window resize
    # looked like before the placements came from the dock's rectangles.
    default_placements = occurrence_count(session, re.escape(SCENE_DEFAULT_PLACEMENT_TOKEN))
    assert default_placements == 0, (
        "a scene view was placed at the default layout's rectangle {} time(s) with the "
        "shell loaded; its position must come from the dock's rectangles".format(
            default_placements
        )
    )
    print_ok("no scene view was placed at the default rectangle")

    # A misspelled verb must be refused at once: the session raises on the
    # channel's rejection line instead of the suite waiting out its
    # timeout for an answer that never comes.
    started = time.monotonic()
    refusal = None
    try:
        session.request("nonsense-verb", "an answer that never comes", 30, "a refusal")
    except ScriptedCommandRejected as error:
        refusal = error
    elapsed = time.monotonic() - started
    assert refusal is not None, "the channel accepted a verb it does not know"
    assert refusal.command == "nonsense-verb", f"refused {refusal.command!r}, not the verb"
    assert "unknown verb" in refusal.reason, f"unexpected reason: {refusal.reason}"
    assert elapsed < 15, f"the refusal took {elapsed:.1f}s"
    print_ok(f"a misspelled verb was refused in {elapsed:.1f}s: {refusal.reason}")

    # The same rule for a line whose grammar is right and whose target is
    # not: a handle no entity answers to is refused at once, so a suite that
    # mistypes an entity sees the refusal instead of a step that times out
    # looking like a slow editor.
    started = time.monotonic()
    refusal = None
    try:
        session.request(
            "select entity 9v999",
            "an answer that never comes",
            30,
            "a target refusal",
        )
    except ScriptedCommandRejected as error:
        refusal = error
    elapsed = time.monotonic() - started
    assert refusal is not None, "the channel resolved an entity that is not there"
    assert refusal.command == "select entity 9v999", f"refused {refusal.command!r}"
    assert "9v999" in refusal.reason, f"unexpected reason: {refusal.reason}"
    assert elapsed < 15, f"the refusal took {elapsed:.1f}s"
    print_ok(f"an unresolvable entity was refused in {elapsed:.1f}s: {refusal.reason}")

    # Step 2: scene selection - a click inside a scene viewport picks
    # through the renderer's pick contract, and the answer moves the
    # shared selection and publishes the outline; a corner click hits
    # nothing and clears both. The view's rectangle comes from the
    # frontend's own log, in the physical pixels the scripted clicks
    # use.
    scenes = session.request(
        "dump scenes", SCENE_RECT_PATTERN, 30, "the scene rects dumped"
    )
    scene_rect = visible_scene_rect(scenes)
    assert scene_rect, "no visible scene view rect in the log"
    scene_x, scene_y, scene_width, scene_height = scene_rect
    print_ok(
        f"scene view rect x={scene_x} y={scene_y} "
        f"w={scene_width} h={scene_height}"
    )

    # Probe outward from the viewport centre until one click answers with an
    # entity. The centre is where the middle entity's badge sits - a chip the
    # shell owns, which selects that entity and asks for no pick at all - so it
    # is the point just off the centre that reaches the mesh underneath it. A
    # cell nothing answers is the UI's, not a failure: the next one is tried.
    picked_entity = None
    for fraction_x, fraction_y in (
        (0.5, 0.5),
        (0.56, 0.5),
        (0.44, 0.5),
        (0.56, 0.55),
        (0.44, 0.55),
        (0.5, 0.56),
        (0.5, 0.44),
        (0.62, 0.5),
        (0.38, 0.5),
        (0.35, 0.4),
        (0.65, 0.6),
        (0.5, 0.25),
        (0.5, 0.75),
    ):
        click_x = scene_x + scene_width * fraction_x
        click_y = scene_y + scene_height * fraction_y
        begin = session.length()
        session.send(f"click {click_x:.0f} {click_y:.0f}")
        try:
            found, _ = session.wait_either(
                [PICK_ENTITY_PATTERN, PICK_NOTHING_PATTERN], PICK_PROBE_TIMEOUT, begin
            )
        except TimeoutError:
            # Nothing answered: the shell took the click - a badge, a chip or the
            # viewport toolbar - and no scene pick was ever asked.
            print_ok(f"click at ({click_x:.0f}, {click_y:.0f}) was the UI's, next")
            continue
        if found == PICK_ENTITY_PATTERN:
            match = re.search(PICK_ENTITY_PATTERN, session.read_since(begin))
            picked_entity = match.group(1)
            print_ok(
                f"click at ({click_x:.0f}, {click_y:.0f}) picked "
                f"{picked_entity}"
            )
            break
        print_ok(f"click at ({click_x:.0f}, {click_y:.0f}) hit nothing, next")
    assert picked_entity, "no grid point hit an entity in the scene view"
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(SELECTION_CHANGED_TOKEN), rf"\s+entity={re.escape(picked_entity)}"),
        60,
        "the pick moved the shared selection",
    )
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(OUTLINE_SET_TOKEN), rf"\s+entity={re.escape(picked_entity)}"),
        60,
        "the outline was published for it",
    )

    # The dock's splitter: the grab band beside a
    # panel's edge takes the drag, so a press a few pixels outside the
    # one-pixel line still moves the split - and the scene window, which
    # the shell places at the dock's own rectangle, moves with it. The
    # band is the line plus eight points of grab width on each side, so a
    # press a few points above the scene's bottom edge is inside it and
    # was outside the four points the dock shipped with.
    badge_begin = session.length()
    splitter_x = scene_x + scene_width * 0.5
    # A hover on the band asks the dock for the resize cursor, which the
    # executable maps and logs on change - the half of the splitter's
    # story a drag cannot show. Where the band sits depends on the bottom
    # row's tab bar, which moves with the tabs the default layout docks
    # there, so the hover tries points further and further above the scene's
    # bottom edge and keeps the first one that gets the resize cursor.
    resize_cursor_pattern = log_layout.message_then_fields_pattern(
        re.escape(CURSOR_ICON_TOKEN), r'\s+icon="ResizeVertical"'
    )
    splitter_y = None
    for offset_above_edge in SPLITTER_PROBE_OFFSETS:
        candidate_y = scene_y + scene_height - offset_above_edge
        hover_begin = session.length()
        session.send(f"hover ui {splitter_x:.0f} {candidate_y:.0f}")
        try:
            session.wait_either([resize_cursor_pattern], SPLITTER_PROBE_TIMEOUT, hover_begin)
        except TimeoutError:
            continue
        splitter_y = candidate_y
        break
    assert splitter_y is not None, (
        "no hover from {} to {} points above the scene's bottom edge got the resize cursor".format(
            SPLITTER_PROBE_OFFSETS[0], SPLITTER_PROBE_OFFSETS[-1]
        )
    )
    print_ok(
        "hovering the splitter {:.0f} points above the scene's edge asked for the resize cursor".format(
            scene_y + scene_height - splitter_y
        )
    )

    state.badge_begin = badge_begin
    state.begin = begin
    state.picked_entity = picked_entity
    state.scene_height = scene_height
    state.scene_rect = scene_rect
    state.scene_x = scene_x
    state.scene_y = scene_y
    state.splitter_x = splitter_x
    state.splitter_y = splitter_y


def _area_entry(context: "StepContext") -> None:
    """Runs this area against the run's shared state."""
    run_startup_and_hover_steps(context.state)


AREA = StepArea(
    name="startup_and_hover",
    order=1,
    run=_area_entry,
    needs=(),
    provides=("badge_begin", "picked_entity", "scene_height", "scene_rect", "scene_x", "scene_y", "splitter_x", "splitter_y",),
)
