"""The editor suite's scene views and toolbar steps.

Moved verbatim from `test_editor_egui.py`; the tools it reads through come
from `editor_step_support`, the log vocabulary from `editor_log_tokens`.
"""

import json
import re

from core import log_layout
from core.editor_log_tokens import (
    ACTIVE_VIEWPORT_TOKEN,
    APPEND_PASSES_PATTERN,
    CAMERA_GESTURE_TOKEN,
    CAMERA_ZOOM_TOKEN,
    CURSOR_ICON_TOKEN,
    EDITOR_FONTS_INSTALLED_TOKEN,
    EDITOR_FONT_REFUSED_TOKEN,
    ENGINE_COMMANDS_APPLIED_TOKEN,
    ENTITIES_DUMP_TOKEN,
    ENTITY_ROW_TOKEN,
    GAME_RECT_PATTERN,
    GIZMO_ANCHOR_TOKEN,
    PANEL_ACTIVATED_TOKEN,
    POINTER_DRAG_TOKEN,
    RENDER_GRAPH_TOKEN,
    SCENE_RECT_PATTERN,
    SCENE_SURFACE_TOKEN,
    SCENE_VIEW_ADDED_TOKEN,
    SCENE_VIEW_OPENED_TOKEN,
    SCENE_VIEW_RECT_TOKEN,
    SELECTION_DUMP_TOKEN,
    SPLITTER_PROBE_OFFSETS,
    SPLITTER_PROBE_TIMEOUT,
    VIEWPORT_CAMERA_TOKEN,
    VIEWPORT_DUMP_TOKEN,
    VIEWPORT_TOOLBAR_ITEM_TOKEN,
    VIEWPORT_TOOLBAR_RECT_TOKEN,
)
from core.editor_session import EditorSession
from core.projects import THEMED_PROJECT_FONT
from editor_step_areas import StepArea, StepContext
from editor_step_support import (
    SETTLE_DUMP_LIMIT,
    print_ok,
    StepState,
    assert_theme,
    dump_theme,
    logged_scene_rect,
    occurrence_count,
    rect_center,
    rect_contains,
    send_toolbar_cell_click,
    read_toolbar_group,
    read_toolbar_cell,
    wait_applied,
    wait_for_frame_advance,
)


# The pass the project's append-pass fixture names, as the renderer labels it:
# the path the pass was imported under. The manager is handed its pipeline with
# `EditorViews` surfaces, so the scene views draw it and the game's surface does
# not.
APPEND_FIXTURE_PASS = "append_depth_probe.render_pass"


def select_mesh_entity_when_none_is_selected(session: EditorSession) -> None:
    """Selects the first entity with a mesh when the selection holds no entity.

    The entity is read from the current list, because a scene load gives every
    entity a new handle.
    """
    selection = session.request(
        "dump selection", re.escape(SELECTION_DUMP_TOKEN), 30, "the selection before the toolbar"
    )
    if not re.search(r"\bcount=0\b", selection):
        return
    entity_list = session.request(
        "dump entities", re.escape(ENTITIES_DUMP_TOKEN), 30, "the entity list before the toolbar"
    )
    row_pattern = log_layout.message_then_fields_pattern(
        re.escape(ENTITY_ROW_TOKEN), r'\s+display="([^"]+)"\s+components="([^"]*)"'
    )
    mesh_entity = next(
        (
            row.group(1)
            for row in re.finditer(row_pattern, entity_list)
            if "MeshRendererComponent" in row.group(2)
        ),
        None,
    )
    assert mesh_entity is not None, f"no entity carries a mesh renderer: {entity_list[-800:]}"
    session.send(f"select entity {mesh_entity}")


def run_scene_views_and_toolbar_steps(state: StepState) -> None:
    """The steps through: three scene views hold three independent cameras."""
    session = state.session

    # The user's theme file names a font beside it. A path that holds nothing is
    # refused by name and leaves that family to the built-in fonts.
    state_directory = session.sandbox / "RustHybridEcs"
    font_directory = state_directory / "fonts"
    font_directory.mkdir(parents=True, exist_ok=True)
    (font_directory / THEMED_PROJECT_FONT.name).write_bytes(THEMED_PROJECT_FONT.read_bytes())
    font_theme_path = state_directory / "font.theme"
    font_theme_text = "palette:\n  accent: '#33d17a'\nfonts:\n  body: fonts/{}\n"
    font_theme_path.write_text(font_theme_text.format("missing.ttf"), encoding="utf-8")
    begin = session.length()
    session.send("edit editor_setting theme font.theme")
    session.wait(
        re.escape(EDITOR_FONT_REFUSED_TOKEN) + r"[^\n]*missing\.ttf",
        60,
        "the missing font refused by name",
        begin,
    )
    # The font that is there installs, and the signature is not the one the
    # built-in families alone produce.
    installed_before = re.findall(
        r"signature=([0-9a-f]{16})", session.text()
    )[-1]
    begin = session.length()
    font_theme_path.write_text(
        font_theme_text.format(THEMED_PROJECT_FONT.name), encoding="utf-8"
    )
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(EDITOR_FONTS_INSTALLED_TOKEN), r"\s+signature=([0-9a-f]{16})"),
        60,
        "the theme file's font installed",
        begin,
    )
    installed_after = re.findall(r"signature=([0-9a-f]{16})", session.read_since(begin))[-1]
    assert installed_after != installed_before, (
        "the installed font set did not change the signature: {}".format(
            (installed_before, installed_after)
        )
    )
    assert_theme(
        dump_theme(session, "the theme file with a font dumped"),
        "code,user",
        "#33d17a",
        "#1a1a1d",
        "the file with a font kept its accent and the default panel",
    )
    print_ok("a theme file's font loads, installs and refuses with its name")
    font_generation = int(
        re.search(r"generation=(\d+)", dump_theme(session, "the font step's last dump")).group(1)
    )

    # Step 4e: the Game tab's viewport - the primary
    # surface's child window sits at the active tab's body, so the
    # project shows through it, and hides when another tab of the
    # group is active.
    def wait_game_rect(visible: bool, label: str) -> "re.Match":
        """Dumps the scene rects until the game line reports `visible`.

        The window follows the tab on the next layout pass, so a dump may
        reach the log before the placement did; each dump is its own
        anchored request, so no sleep stands in for the answer.
        """
        wanted = "true" if visible else "false"

        def probe(_text: str):
            scenes = session.request(
                "dump scenes", SCENE_RECT_PATTERN, 30, "the scene dump"
            )
            for match in re.finditer(GAME_RECT_PATTERN, scenes):
                if match.group(5) == wanted:
                    return match
            return None

        return session.wait_until(
            probe,
            30,
            f"{label}: the game view rect never reported visible={wanted}\n",
            label=label,
            # Each round waits for its own dump; the outer poll only spaces
            # the rounds out.
            poll=0.2,
        )

    begin = session.length()
    session.send("panel game")
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(PANEL_ACTIVATED_TOKEN), r'\s+panel="game"'),
        30,
        "the game panel activated",
        begin,
    )
    game = wait_game_rect(True, "the game viewport placed and visible")
    assert int(game.group(3)) > 0 and int(game.group(4)) > 0, game.group(0)
    print_ok(f"the game viewport sits at {game.group(3)}x{game.group(4)}")

    # The splitter around the game viewport: the composition overlay grows the
    # game's child window past its tab body, so the pointer on the band below
    # the game view is over the game's window; the shell still takes it, asks
    # for the resize cursor and moves the split, with the game window
    # following.
    resize_cursor_pattern = log_layout.message_then_fields_pattern(
        re.escape(CURSOR_ICON_TOKEN), r'\s+icon="ResizeVertical"'
    )
    game_x = int(game.group(1))
    game_y = int(game.group(2))
    game_width = int(game.group(3))
    game_height = int(game.group(4))
    game_splitter_x = game_x + game_width * 0.5
    game_splitter_y = None
    # The editor logs the cursor icon only when it changes, and an earlier area
    # can leave the pointer on this splitter, so the pointer moves to the middle
    # of the game view first.
    session.send(f"hover ui {game_splitter_x:.0f} {game_y + game_height * 0.5:.0f}")
    wait_for_frame_advance(session, "the frame after the pointer left the splitter")
    for offset_above_edge in SPLITTER_PROBE_OFFSETS:
        candidate_y = game_y + game_height - offset_above_edge
        hover_begin = session.length()
        session.send(f"hover ui {game_splitter_x:.0f} {candidate_y:.0f}")
        try:
            session.wait_either([resize_cursor_pattern], SPLITTER_PROBE_TIMEOUT, hover_begin)
        except TimeoutError:
            continue
        game_splitter_y = candidate_y
        break
    assert game_splitter_y is not None, (
        "no hover from {} to {} points above the game view's edge got the "
        "resize cursor".format(
            SPLITTER_PROBE_OFFSETS[0], SPLITTER_PROBE_OFFSETS[-1]
        )
    )
    print_ok("hovering the splitter beside the game view asked for the resize cursor")
    game_rect_before = (game_x, game_y, game_width, game_height)
    session.send(
        f"drag {game_splitter_x:.0f} {game_splitter_y:.0f} {game_splitter_x:.0f} {game_splitter_y + 24:.0f}"
    )
    wait_for_frame_advance(session, "the frame after the game splitter drag")
    scenes_after_drag = session.request(
        "dump scenes", SCENE_RECT_PATTERN, 30, "the game rect after the splitter drag"
    )
    game_moved = [
        match
        for match in re.finditer(GAME_RECT_PATTERN, scenes_after_drag)
        if match.group(5) == "true"
    ]
    assert game_moved, "the game view rect vanished after the splitter drag"
    game_after = tuple(int(coordinate) for coordinate in game_moved[-1].groups()[:4])
    assert game_after != game_rect_before, (
        "a drag on the game view's splitter left it where it was: {} -> {}".format(
            game_rect_before, game_after
        )
    )
    print_ok("a splitter drag beside the game view moved it to {}".format(game_after))
    scenes = session.request(
        "dump scenes", SCENE_RECT_PATTERN, 30, "the scene rects behind the game tab"
    )
    scene_lines = list(re.finditer(SCENE_RECT_PATTERN, scenes))
    assert scene_lines and all(match.group(6) == "false" for match in scene_lines), (
        "the scene viewports did not hide behind the game tab: {}".format(scenes[-600:])
    )
    print_ok("the scene viewports hide behind the game tab")
    begin = session.length()
    session.send("panel scene")
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(PANEL_ACTIVATED_TOKEN), r'\s+panel="scene"'),
        30,
        "the scene tab back",
        begin,
    )
    wait_game_rect(False, "the game view hidden with its tab")

    # The project appends a pass of its own after a surface's chain: a
    # fullscreen pass that samples the depth the chain left behind. The
    # contract scopes it to editor views, so the scene views draw it and the
    # game's own surface never does. The line names the surface and every pass
    # that ran on it, which is what makes this readable without pixels.
    def appended_on_scene_view(_text: str) -> "re.Match | None":
        for match in re.finditer(APPEND_PASSES_PATTERN, session.text()):
            if match.group(1) != "0" and APPEND_FIXTURE_PASS in match.group(2):
                return match
        return None

    appended = session.wait_until(
        appended_on_scene_view,
        30,
        "the appended pass never ran on a scene view\n",
        label="the appended pass on a scene view",
        poll=0.2,
    )
    print_ok("the appended pass draws on scene view surface {}".format(appended.group(1)))
    game_passes = [
        match.group(2)
        for match in re.finditer(APPEND_PASSES_PATTERN, session.text())
        if match.group(1) == "0"
    ]
    assert game_passes, "the game's surface logged no append passes line"
    assert not any(APPEND_FIXTURE_PASS in passes for passes in game_passes), (
        "the appended pass drew on the game's own surface: {}".format(game_passes)
    )
    print_ok("the appended pass never draws on the game's surface")

    # The G-buffer debug view: a scripted channel selection reaches the
    # renderer's frame through the surface cameras, and the dump line reports
    # the selected channel with the scene surfaces it draws on. Selecting Off
    # returns the normal picture.
    begin = session.length()
    session.send("gbuffer normals")
    session.send("dump gbuffer")
    session.wait(
        r'\[test\] gbuffer debug view[^\n]*view="?normals"?[^\n]*surfaces=[0-9,]+',
        30,
        "the G-buffer normals view selected and dumped with its surfaces",
        begin,
    )
    begin = session.length()
    session.send("dump render_graph")
    session.wait(
        re.escape(RENDER_GRAPH_TOKEN),
        30,
        "the G-buffer render graph dumped",
        begin,
    )
    report_path = state.session.editor_state_directory / "render_graph.json"
    report = json.loads(report_path.read_text(encoding="utf-8"))
    debug_surfaces = [
        surface
        for surface in report["surfaces"]
        if any(node["name"] == "gbuffer.debug_view" for node in surface["nodes"])
    ]
    assert debug_surfaces, "no surface graph carried the G-buffer debug view node"
    debug_surface = debug_surfaces[0]
    nodes = {node["name"]: node for node in debug_surface["nodes"]}
    assert nodes["gbuffer.debug_view"]["state"] == "ran", nodes["gbuffer.debug_view"]
    assert nodes["gbuffer.prepass"]["state"] == "ran", nodes["gbuffer.prepass"]
    assert (
        nodes["gbuffer.prepass"]["execution_order"]
        < nodes["gbuffer.debug_view"]["execution_order"]
    ), "the G-buffer prepass did not run before the debug view"
    begin = session.length()
    session.send("gbuffer off")
    session.send("dump gbuffer")
    session.wait(
        r'\[test\] gbuffer debug view[^\n]*view="?off"?',
        30,
        "the G-buffer debug view switched off",
        begin,
    )
    print_ok("the G-buffer debug view switches channels and runs the prepass")

    # Role, history and graph-summary debug views: each selected mode reaches
    # the renderer and the graph JSON names what that view reads.
    role_checks = (
        ("shadow", "role_tree", "role.shadow_visibility"),
        ("history", "history_tree", "traced.history_lengths"),
        ("graph", "graph_overlay", None),
    )
    for mode, readback, expected_read in role_checks:
        begin = session.length()
        session.send("gbuffer " + mode)
        session.send("dump gbuffer")
        session.wait(
            r'\[test\] gbuffer debug view[^\n]*view="?'
            + re.escape(mode)
            + r'"?[^\n]*readback="?'
            + re.escape(readback)
            + r'"?',
            30,
            "the G-buffer " + mode + " debug view dumped",
            begin,
        )
        graph_begin = session.length()
        session.send("dump render_graph")
        session.wait(
            re.escape(RENDER_GRAPH_TOKEN),
            30,
            "the debug graph dumped",
            graph_begin,
        )
        report = json.loads(report_path.read_text(encoding="utf-8"))
        # The graph summary is text over the picture, so the UI pass draws it.
        drawn_by = "ui" if mode == "graph" else "gbuffer.debug_view"
        debug_nodes = [
            (surface, node)
            for surface in report["surfaces"]
            for node in surface["nodes"]
            if node["name"] == drawn_by
        ]
        assert debug_nodes, f"no {drawn_by} node for {mode}"
        surface, debug_node = debug_nodes[0]
        assert debug_node["state"] == "ran", debug_node
        # A device that cannot trace has no traced buffer to read.
        context = surface.get("frame_context") or {}
        if expected_read and context.get("ray_tracing", {}).get("on"):
            assert expected_read in debug_node["reads"], debug_node["reads"]
        assert "GPU error" not in session.read_since(begin), (
            "the G-buffer debug view produced a GPU error"
        )
    begin = session.length()
    session.send("gbuffer off")
    session.send("dump gbuffer")
    session.wait(
        r'\[test\] gbuffer debug view[^\n]*view="?off"?',
        30,
        "the G-buffer debug views switched off",
        begin,
    )
    print_ok("role, history and graph-summary debug views select and run")

    # Step 4f: the viewport toolbar - the gizmo's tools, its space and its
    # snapping as two floating groups over the scene viewport's top edge. A
    # cell click switches the tool without picking the scene, the gap between
    # the groups stays the scene's, and the second viewport carries its own.
    step_begin = session.length()
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(VIEWPORT_TOOLBAR_RECT_TOKEN), r'\s+view=0\s+group="left"'
        ),
        30,
        "the viewport toolbar placed",
    )
    session.wait(re.escape(VIEWPORT_TOOLBAR_ITEM_TOKEN), 30, "the toolbar cells reported")
    left_group = read_toolbar_group(session, 0, "left")
    right_group = read_toolbar_group(session, 0, "right")
    viewport = logged_scene_rect(session, 0)
    for group_name, group in (("left", left_group), ("right", right_group)):
        assert rect_contains(viewport, group), (
            f"the {group_name} toolbar group {group} is not inside the scene viewport {viewport[:4]}"
        )
    assert left_group[0] + left_group[2] < right_group[0], (
        f"the toolbar groups overlap: left {left_group}, right {right_group}"
    )
    cell = read_toolbar_cell(session, 0, "translate")
    assert rect_contains(left_group, cell), (
        f"the translate cell {cell} is outside the left group {left_group}"
    )
    print_ok(f"the toolbar floats at {left_group} and {right_group} inside the viewport")

    # The cells act: each click queues the same `SetGizmoSettings` edit the
    # viewport menu's items queue, and the anchor line carries the state the
    # edit left. The anchor is drawn for a selected entity only, so one is
    # selected here, and the rotate tool is set first so that every
    # switch below is a real change.
    select_mesh_entity_when_none_is_selected(session)
    session.send("gizmo rotate")
    begin = session.length()
    applied_before = occurrence_count(session, re.escape(ENGINE_COMMANDS_APPLIED_TOKEN))
    send_toolbar_cell_click(session, 0, "translate", "the toolbar switched to translate")
    wait_applied(session, applied_before, "the toolbar tool applied")
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(GIZMO_ANCHOR_TOKEN), r'[^\n]*mode="translate"'
        ),
        60,
        "the anchor carries the toolbar's tool",
        begin,
    )
    for cell_name, expected_anchor, step_label in (
        ("snap_translation_and_scale", "snapped=true", "the translation and scale snap turned on"),
        ("snap_translation_and_scale", "snapped=false", "the translation and scale snap turned off"),
        ("space", 'space="local"', "the toolbar switched the space to local"),
        ("scale", r'mode="scale"\s+space="local"', "scale kept the local space"),
        ("translate", r'mode="translate"\s+space="local"', "translate kept the local space"),
        ("space", 'space="world"', "the toolbar switched the space back"),
    ):
        begin = session.length()
        send_toolbar_cell_click(session, 0, cell_name, step_label + " click")
        session.wait(
            re.escape(GIZMO_ANCHOR_TOKEN) + r"[^\n]*" + expected_anchor,
            60,
            step_label,
            begin,
        )
    print_ok("the toolbar cells switch the tool, its space and its snapping")

    # The angle snap is its own flag: on the rotate tool it turns snapping on
    # and off without touching the translation and scale flag.
    begin = session.length()
    send_toolbar_cell_click(session, 0, "rotate", "the toolbar switched to rotate")
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(GIZMO_ANCHOR_TOKEN), r'[^\n]*mode="rotate"'
        ),
        60,
        "the anchor carries the rotate tool",
        begin,
    )
    for angle_anchor, angle_label in (
        ("snapped=true", "the angle snap turned on"),
        ("snapped=false", "the angle snap turned off"),
    ):
        begin = session.length()
        send_toolbar_cell_click(session, 0, "snap_angle", angle_label + " click")
        session.wait(
            re.escape(GIZMO_ANCHOR_TOKEN) + r"[^\n]*" + angle_anchor,
            60,
            angle_label,
            begin,
        )
    print_ok("the angle snap flips on the rotate tool")

    # The second viewport carries its own toolbar, aligned to its own top
    # edge; the first viewport's stays where it was.
    begin = session.length()
    session.send("panel scene2")
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(PANEL_ACTIVATED_TOKEN), r'\s+panel="scene2"'),
        30,
        "the second viewport's panel activated",
        begin,
    )
    # The whole log is searched: a group is logged once per placement, and the
    # session's setup showed the second view in this same tab group once, so
    # its toolbar may already be logged at this exact place.
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(VIEWPORT_TOOLBAR_RECT_TOKEN), r'\s+view=1\s+group="left"'
        ),
        30,
        "the second viewport's toolbar placed",
    )
    session.request(
        "dump scenes", SCENE_RECT_PATTERN, 30, "the second viewport's rects"
    )
    second_view = logged_scene_rect(session, 1)
    assert second_view[4], "the second viewport did not become visible"
    second_left = read_toolbar_group(session, 1, "left")
    assert rect_contains(second_view, second_left), (
        f"the second toolbar {second_left} is not inside its viewport {second_view[:4]}"
    )
    assert second_left[1] - second_view[1] == left_group[1] - viewport[1], (
        "the second viewport's toolbar is not at the same inset from its top edge"
    )
    begin = session.length()
    session.send("panel scene")
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(PANEL_ACTIVATED_TOKEN), r'\s+panel="scene"'),
        30,
        "the scene tab back",
        begin,
    )
    assert read_toolbar_group(session, 0, "left") == left_group, (
        "the first viewport's toolbar moved while the second was shown"
    )
    # No toolbar cell click picked the scene: every one landed in a group's
    # overlay region, and only the gaps between the groups stay the scene's.
    picks = session.read_since(step_begin)
    assert "scene pick" not in picks, (
        "a toolbar click reached the scene: {}".format(picks[-500:])
    )
    print_ok("the second viewport's toolbar stays inside its own viewport")

    # The active viewport: a click inside a viewport makes it
    # the one camera navigation addresses, and navigation moves only
    # that view's camera.
    begin = session.length()
    session.send("panel scene2")
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(PANEL_ACTIVATED_TOKEN), r'\s+panel="scene2"'),
        30,
        "the second viewport shown again",
        begin,
    )
    session.request(
        "dump scenes",
        SCENE_RECT_PATTERN,
        30,
        "the second viewport's rects after the tab switch",
    )
    second_rect = logged_scene_rect(session, 1)
    # The bottom-left corner holds no overlay: the toolbar runs along the top
    # and the selection counter sits bottom-right. The view's left and bottom
    # edges are dock separators whose grab bands reach up to 16 points into
    # the view (the splitter probes above find them there), so the click
    # is made 24 points in from both.
    corner_x = second_rect[0] + 24
    corner_y = second_rect[1] + second_rect[3] - 24
    begin = session.length()
    session.send(f"click {corner_x} {corner_y}")
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(ACTIVE_VIEWPORT_TOKEN), r"\s+view=1"),
        30,
        "the second viewport activated",
        begin,
    )
    begin = session.length()
    session.send("dump viewport")
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(VIEWPORT_DUMP_TOKEN), r'\s+active=1\s+interaction="idle"'),
        30,
        "the second viewport is active",
        begin,
    )
    print_ok("a click activates the viewport it lands in")

    def viewport_cameras() -> dict:
        """The per-view camera rows of the first viewport dump with every camera settled."""
        for _ in range(SETTLE_DUMP_LIMIT):
            rows = dump_viewport_camera_rows()
            if rows and all(row[-1] == "true" for row in rows):
                return {int(row[0]): row[1:-1] for row in rows}
            wait_for_frame_advance(session, "a frame of the cameras easing")
        raise AssertionError("the viewport cameras never settled: {}".format(rows))

    def dump_viewport_camera_rows() -> list:
        """One viewport dump's camera rows, each ending with its settled flag."""
        begin = session.length()
        session.send("dump viewport")
        session.wait(re.escape(VIEWPORT_DUMP_TOKEN), 30, "the viewport dumped", begin)
        return re.findall(
            log_layout.message_then_fields_pattern(re.escape(VIEWPORT_CAMERA_TOKEN), r'\s+view=(\d+)\s+eye="([-\d.,]+)"\s+pivot="([-\d.,]+)"')
            + r"\s+distance=([-\d.eE+]+)\s+yaw=([-\d.eE+]+)\s+pitch=([-\d.eE+]+)\s+settled=(true|false)",
            session.read_since(begin),
        )

    before_navigation = viewport_cameras()
    begin = session.length()
    session.send("camera orbit 60 20")
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(CAMERA_GESTURE_TOKEN), r'\s+view=1\s+navigation="orbit"'),
        30,
        "the orbit applied",
        begin,
    )
    session.send("camera pan 30 10")
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(CAMERA_GESTURE_TOKEN), r'\s+view=1\s+navigation="pan"'),
        30,
        "the pan applied",
        begin,
    )
    session.send("camera dolly 25")
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(CAMERA_GESTURE_TOKEN), r'\s+view=1\s+navigation="dolly"'),
        30,
        "the dolly applied",
        begin,
    )
    session.send("camera zoom 3")
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(CAMERA_ZOOM_TOKEN), r"\s+view=1"),
        30,
        "the wheel zoom applied",
        begin,
    )
    after_navigation = viewport_cameras()
    assert after_navigation[0] == before_navigation[0], (
        "navigation moved the inactive viewport's camera: {} -> {}".format(
            before_navigation[0], after_navigation[0]
        )
    )
    assert after_navigation[1] != before_navigation[1], (
        "navigation left the active viewport's camera where it was"
    )
    print_ok("camera navigation moved the active viewport only")

    # Step 4e2: any number of scene views. The Window
    # menu's "New Scene View" docks one more, and the frontend opens a
    # child window, a renderer surface and a camera for it - the same
    # three the two startup views get. The third view's camera then
    # moves on its own: the three cameras are independent.
    begin = session.length()
    session.send("command editor.scene_new_view")
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(SCENE_VIEW_ADDED_TOKEN), r'\s+panel="scene3"\s+view=2\b'),
        30,
        "the third scene view",
        begin,
    )
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(SCENE_VIEW_OPENED_TOKEN), r"\s+view=2\s+surface=3"),
        60,
        "the third view's child window",
        begin,
    )
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(SCENE_SURFACE_TOKEN), r"\s+surface=3\b"),
        60,
        "the third view's surface",
        begin,
    )
    session.send("dump scenes")
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(SCENE_VIEW_RECT_TOKEN), r"\s+view=2\b"),
        30,
        "the third view's rectangle",
        begin,
    )
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(VIEWPORT_TOOLBAR_RECT_TOKEN), r"\s+view=2\b"),
        30,
        "the third view's toolbar",
        begin,
    )
    third_rect = logged_scene_rect(session, 2)
    assert third_rect[4], "the third viewport did not become visible"
    print_ok("a third scene view opened its own window and toolbar")

    # The third viewport becomes the active one, so navigation may move
    # it; the other two keep their cameras.
    before_third = viewport_cameras()
    begin = session.length()
    # The view's free bottom-left corner, past the separators' grab bands, as
    # for the second view.
    session.send(f"click {third_rect[0] + 24} {third_rect[1] + third_rect[3] - 24}")
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(ACTIVE_VIEWPORT_TOKEN), r"\s+view=2"),
        30,
        "the third viewport activated",
        begin,
    )
    session.send("camera orbit -40 15")
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(CAMERA_GESTURE_TOKEN), r'\s+view=2\s+navigation="orbit"'),
        30,
        "the third viewport's orbit",
        begin,
    )
    after_third = viewport_cameras()
    assert len(after_third) >= 3, (
        "the viewport dump does not list three views: {}".format(after_third)
    )
    assert after_third[2] != before_third[2], (
        "the third viewport's camera did not move"
    )
    assert after_third[0] == before_third[0] and after_third[1] == before_third[1], (
        "the third viewport's navigation moved another view's camera"
    )
    print_ok("three scene views hold three independent cameras")

    state.begin = begin
    state.font_generation = font_generation
    # The new-view step above waited for this surface id.
    state.third_scene_surface = 3


def _area_entry(context: "StepContext") -> None:
    """Runs this area against the run's shared state."""
    run_scene_views_and_toolbar_steps(context.state)


AREA = StepArea(
    name="scene_views_and_toolbar",
    order=9,
    run=_area_entry,
    needs=(),
    provides=("font_generation", "third_scene_surface",),
)
