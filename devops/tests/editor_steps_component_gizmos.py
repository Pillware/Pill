"""The editor suite's component gizmo steps.

A component declares its own gizmo, and the engine draws it for every entity
that carries the component. These steps drive the whole contract through the
project's own witness - the `FollowTarget` component, whose gizmo draws a line
to the entity the reference names:

- the pass drew it, and the surfaces it draws on are the frame's editor views,
  never the game's own surface (`dump gizmos` names them);
- the toolbar's Visibility popup switches the whole pass off and on;
- hiding the type through the editor settings stops it, and the list survives a
  project reload;
- showing it again brings the drawing back.

The log vocabulary comes from `editor_log_tokens`; the tokens' field order is
the contract these patterns pin.

The area runs inside the shared session, right after the scene views and
toolbar area: it clicks the viewport toolbar's viewport cell, so it needs
the toolbar and its logged rectangles as that area leaves them, and it reloads
the project once, which the areas after it count from rather than assume.
"""

import re

from core import log_layout
from core.editor_log_tokens import (
    ENGINE_COMMANDS_APPLIED_TOKEN,
    GIZMO_OVERRIDE_PATTERN,
    GIZMO_PATTERN,
    GIZMO_TYPE_STATE_TOKEN,
    GIZMOS_PATTERN,
    GIZMOS_STATE_TOKEN,
    HISTORY_PUSH_TOKEN,
    PROJECT_RELOAD_TOKEN,
    PANEL_ACTIVATED_TOKEN,
    VIEWPORT_TOOLBAR_ITEM_TOKEN,
)
from editor_step_areas import StepArea, StepContext
from editor_step_support import (
    occurrence_count,
    print_ok,
    send_toolbar_cell_click,
    wait_applied,
    wait_for_frame_advance,
    StepState,
)
from editor_steps_tool_extensions import read_entities, read_primary, select_entity

# The witness component's type name, matched by its suffix: the fully-qualified
# name carries the project's module path, which the editor setting write needs
# exactly, so the dump's own answer is what the steps write back.
WITNESS_TYPE_SUFFIX = "ShowcaseReferenceComponent"

# The type an editor crate overrides without anything declaring a gizmo for it:
# the rendering extension's editor part draws a directional light's figure.
OVERRIDDEN_TYPE_SUFFIX = "DirectionalLightComponent"

# The camera type the same editor part draws a frustum for.
CAMERA_OVERRIDE_SUFFIX = "CameraComponent"


def message_pattern(token: str, fields: str) -> str:
    """The one-line pattern for a token followed by `fields`."""
    return log_layout.message_then_fields_pattern(re.escape(token), fields)


def read_gizmos(session):
    """One `dump gizmos`: the summary match and the rows keyed by type name."""
    dump = session.request("dump gizmos", GIZMOS_PATTERN, 30, "the gizmo dump")
    summary = re.search(GIZMOS_PATTERN, dump)
    assert summary, "the gizmo dump carried no summary: {}".format(dump[-500:])
    rows = {match.group(1): match for match in re.finditer(GIZMO_PATTERN, dump)}
    return summary, rows


def front_view(session) -> None:
    """Brings the first scene view's panel to the front, so its window takes clicks.

    A scene view is a child window of its own, so only the frontmost one
    receives a click at coordinates the panel logs in.
    """
    begin = session.length()
    session.send("panel scene")
    session.wait(
        message_pattern(PANEL_ACTIVATED_TOKEN, r'\s+panel="scene"'),
        30,
        "the first scene view's panel",
        begin,
    )


def witness_row(rows, description):
    """The row of the project's witness gizmo, matched by its type suffix."""
    for type_name, row in rows.items():
        if type_name.endswith(WITNESS_TYPE_SUFFIX):
            return row
    raise AssertionError(
        "{}: no gizmo named ...{} in {}".format(
            description, WITNESS_TYPE_SUFFIX, sorted(rows)
        )
    )


def drawn_count(session, description):
    """The entity count the witness gizmo drew in the last frame."""
    _, rows = read_gizmos(session)
    return int(witness_row(rows, description).group(5))


def override_row(session, description, suffix=OVERRIDDEN_TYPE_SUFFIX):
    """The row of the override an editor crate registered for a type."""
    dump = session.request("dump gizmos", GIZMO_OVERRIDE_PATTERN, 30, description)
    for match in re.finditer(GIZMO_OVERRIDE_PATTERN, dump):
        if match.group(1).endswith(suffix):
            return match
    return None


def wait_for_visibility(
    session, type_name: str, visible: bool, description: str, begin: int
) -> None:
    """Waits for one gizmo type's visibility to reach `visible`."""
    session.wait(
        message_pattern(
            GIZMO_TYPE_STATE_TOKEN,
            r'\s+gizmo_type="?{}\"?\s+visible={}'.format(
                re.escape(type_name), "true" if visible else "false"
            ),
        ),
        60,
        description,
        begin,
    )


def run_component_gizmo_steps(state: StepState) -> None:
    """The steps through: a declared gizmo draws, hides and comes back."""
    session = state.session

    # Step 1: the first scene view is the one on top, so its toolbar is the one
    # a click reaches. Every viewport has a child window of its own, and the tab
    # an earlier area left in front covers the others.
    front_view(session)

    # Step 2: the pass drew the witness, and the surfaces it draws on are the
    # frame's editor views - never the game's surface, whose id is zero.
    summary, rows = read_gizmos(session)
    assert int(summary.group(1)) >= 1, "no component gizmo was registered at all"
    assert summary.group(3) == "true", "the gizmo pass started switched off"
    surfaces = [text for text in summary.group(4).split(",") if text]
    assert len(surfaces) >= 2, (
        "the gizmos reach {} editor view surface(s), not the two scene views".format(
            len(surfaces)
        )
    )
    assert "0" not in surfaces, (
        "the primary (game) surface is among the gizmo surfaces: {}".format(surfaces)
    )
    witness = witness_row(rows, "the first dump")
    witness_type = witness.group(1)
    assert witness.group(3) == "always", (
        "the witness declares when={}, not the default".format(witness.group(3))
    )
    assert witness.group(4) == "true", "the witness type started hidden"
    drew_before = int(witness.group(5))
    assert drew_before >= 1, (
        "the gizmo pass drew no witness entity, so it never ran: {}".format(
            witness.group(0)
        )
    )
    print_ok(
        "a component gizmo drew {} entit(ies) on {} editor views, and the game "
        "surface is not one of them".format(drew_before, len(surfaces))
    )

    # Step 2b: the source of the drawing. The project's witness draws its own
    # declaration; an extension's editor crate that overrides a type would report
    # `source=override` with its package in `source_owner`.
    assert witness.group(6) == "declared", (
        "the witness's drawing came from {} rather than its declaration: {}".format(
            witness.group(6), witness.group(0)
        )
    )
    print_ok("the witness gizmo reports its own declaration as its source")

    # Step 3: the viewport popup's gizmos checkbox switches the whole pass
    # off, which the pass reports by drawing nothing. Each anchor is taken
    # before the click: the click's own line and the switch's land in the same
    # few milliseconds, so an anchor taken after the click has already read
    # past the switch.
    open_begin = session.length()
    send_toolbar_cell_click(session, 0, "viewport", "the viewport popup opened")
    session.wait(
        message_pattern(VIEWPORT_TOOLBAR_ITEM_TOKEN, r'\s+view=0\s+item="gizmos"'),
        30,
        "the viewport popup's gizmos box reported its rectangle",
        open_begin,
    )
    begin = session.length()
    send_toolbar_cell_click(session, 0, "gizmos", "the viewport popup's gizmos box")
    session.wait(
        message_pattern(GIZMOS_STATE_TOKEN, r"\s+enabled=false"),
        60,
        "the gizmo pass switched off",
        begin,
    )
    assert (
        drawn_count(session, "the switched-off dump") == 0
    ), "a switched-off pass still drew"
    begin = session.length()
    send_toolbar_cell_click(session, 0, "gizmos", "the viewport popup's gizmos box again")
    session.wait(
        message_pattern(GIZMOS_STATE_TOKEN, r"\s+enabled=true"),
        60,
        "the gizmo pass switched on",
        begin,
    )
    assert (
        drawn_count(session, "the switched-on dump") >= 1
    ), "a switched-on pass drew nothing"
    # The popup stays open across presses inside it, and it reaches over the
    # navigation gizmo below the toolbar, so its own button closes it again
    # before the areas after this one click there.
    send_toolbar_cell_click(session, 0, "viewport", "the viewport popup closed")
    print_ok("the viewport popup's gizmos box switches the whole gizmo pass, and the drawing follows")

    # Step 4: hiding the type through the editor settings stops it. The scripted
    # verb writes the same key the Editor Settings tab's switch writes, so the file
    # itself is the record the next session starts from.
    begin = session.length()
    session.send('edit editor_setting gizmo.hidden_types ["{}"]'.format(witness_type))
    wait_for_visibility(session, witness_type, False, "the hide applied", begin)
    editor_settings_path = session.sandbox / "RustHybridEcs" / "editor_settings.yaml"
    assert editor_settings_path.is_file(), (
        "the editor settings file is missing at {}".format(editor_settings_path)
    )
    saved = editor_settings_path.read_text(encoding="utf-8")
    assert witness_type in saved, (
        "the hidden type is not in the editor settings file: {}".format(saved)
    )
    _, rows = read_gizmos(session)
    witness = witness_row(rows, "the hidden dump")
    assert witness.group(4) == "false", "the hidden type still reports visible"
    assert int(witness.group(5)) == 0, "a hidden type still drew"
    print_ok("hiding the type in the editor settings stops its gizmo and reaches the file")

    # Step 5: a project reload re-registers the gizmo and keeps the switch, so
    # the reloaded generation still draws nothing for the hidden type.
    project_text = state.project_source.read_bytes().decode("utf-8")
    reloads = occurrence_count(session, re.escape(PROJECT_RELOAD_TOKEN))
    session.edit_source(
        state.project_source, project_text + "\n// egui suite: gizmo reload marker\n"
    )
    session.wait_occurrence(
        re.escape(PROJECT_RELOAD_TOKEN), reloads + 1, 240, "the project reload"
    )
    wait_for_frame_advance(session, "a frame after the reload")
    summary, rows = read_gizmos(session)
    assert int(summary.group(1)) >= 1, "the reloaded project registered no gizmo"
    assert summary.group(2) == "1", (
        "the hidden type was forgotten across the reload: {}".format(summary.group(0))
    )
    witness = witness_row(rows, "the reloaded dump")
    assert witness.group(4) == "false", "the reloaded generation shows the hidden type"
    assert int(witness.group(5)) == 0, "the reloaded generation drew the hidden type"
    print_ok("the hide survived the project reload")

    # Step 6: showing it again brings the drawing back, so the switch is a
    # switch and not a one-way edit.
    begin = session.length()
    session.send("edit editor_setting gizmo.hidden_types []")
    wait_for_visibility(session, witness_type, True, "the show applied", begin)
    assert (
        drawn_count(session, "the shown dump") >= 1
    ), "showing the type again drew nothing"
    print_ok("showing the type again draws it")

    # Step 7: an override, which is the other half of the pass. The rendering
    # extension's editor part draws a directional light's figure, and nothing
    # declares a gizmo for that component, so the drawing exists only through
    # the override. The component is attached to an entity that is already
    # there and taken off again, so the step neither needs the project to have
    # seeded a light nor leaves one behind.
    rows = read_entities(session)
    assert rows, "the entity list is empty, so there is nothing to attach a light to"
    carrier, label = rows[0]
    assert OVERRIDDEN_TYPE_SUFFIX not in label, (
        "the entity the step would attach the light to already carries one: {} {}".format(
            carrier, label
        )
    )
    selected_before = read_primary(session)
    begin = session.length()
    applied_before = occurrence_count(session, re.escape(ENGINE_COMMANDS_APPLIED_TOKEN))
    session.send("edit add {} {}".format(carrier, OVERRIDDEN_TYPE_SUFFIX))
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(HISTORY_PUSH_TOKEN), r'\s+label="add {}"'.format(OVERRIDDEN_TYPE_SUFFIX)
        ),
        30,
        "the light attach recorded",
        begin,
    )
    wait_applied(session, applied_before, "the light attach applied")
    select_entity(session, carrier, "the entity carrying the light selected")
    wait_for_frame_advance(session, "a frame with the light selected")
    override = override_row(session, "the light's override row")
    assert override, "no override was registered for {}".format(OVERRIDDEN_TYPE_SUFFIX)
    assert override.group(3) == "replace", (
        "the light's override mode is {} rather than replace".format(override.group(3))
    )
    assert override.group(4) == "selected", (
        "the light's override draws when={} rather than for the selection".format(
            override.group(4)
        )
    )
    assert override.group(7) == "false", (
        "the light's type declares a gizmo of its own, so the override is not "
        "proving the undeclared case: {}".format(override.group(0))
    )
    drew_selected = int(override.group(6))
    assert drew_selected >= 1, (
        "the light's override drew nothing while the light was selected: {}".format(
            override.group(0)
        )
    )
    print_ok(
        "an editor crate's override drew the selected light ({} entit(ies)) for a "
        "type that declares no gizmo".format(drew_selected)
    )

    other_handle = next((display for display, _label in rows if display != carrier), None)
    assert other_handle, "the scene carries no second entity to select instead"
    select_entity(session, other_handle, "another entity selected instead")
    wait_for_frame_advance(session, "a frame with another entity selected")
    override = override_row(session, "the light's override row after the selection moved")
    assert int(override.group(6)) == 0, (
        "the light's override kept drawing once the selection moved: {}".format(
            override.group(0)
        )
    )
    print_ok("the light's override draws for the selected entity only")

    # Step 8: the attachment comes off again, so the scene the later areas see
    # carries what it did before this step, and the earlier selection is back.
    begin = session.length()
    applied_before = occurrence_count(session, re.escape(ENGINE_COMMANDS_APPLIED_TOKEN))
    session.send("edit remove {} {}".format(carrier, OVERRIDDEN_TYPE_SUFFIX))
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(HISTORY_PUSH_TOKEN), r'\s+label="remove {}"'.format(OVERRIDDEN_TYPE_SUFFIX)
        ),
        30,
        "the light detach recorded",
        begin,
    )
    wait_applied(session, applied_before, "the light detach applied")
    if selected_before and selected_before != "none":
        select_entity(session, selected_before, "the earlier selection restored")
    print_ok("the light came off again and the earlier selection is back")

    # Step 9: the camera frustum override draws for a selected camera entity
    # only. The camera component is attached and taken off again, so the scene
    # keeps what it had.
    rows = read_entities(session)
    camera_carrier = next(
        (display for display, label in rows if CAMERA_OVERRIDE_SUFFIX not in label), None
    )
    assert camera_carrier, "no entity without a camera to attach one to"
    selected_before = read_primary(session)
    begin = session.length()
    applied_before = occurrence_count(session, re.escape(ENGINE_COMMANDS_APPLIED_TOKEN))
    session.send("edit add {} {}".format(camera_carrier, CAMERA_OVERRIDE_SUFFIX))
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(HISTORY_PUSH_TOKEN),
            r'\s+label="add {}"'.format(CAMERA_OVERRIDE_SUFFIX),
        ),
        30,
        "the camera attach recorded",
        begin,
    )
    wait_applied(session, applied_before, "the camera attach applied")
    select_entity(session, camera_carrier, "the entity carrying the camera selected")
    wait_for_frame_advance(session, "a frame with the camera selected")
    override = override_row(session, "the camera's override row", CAMERA_OVERRIDE_SUFFIX)
    assert override, "no override was registered for {}".format(CAMERA_OVERRIDE_SUFFIX)
    assert override.group(3) == "replace", (
        "the camera override mode is {} rather than replace".format(override.group(3))
    )
    assert override.group(4) == "selected", (
        "the camera override draws when={} rather than for the selection".format(
            override.group(4)
        )
    )
    assert override.group(7) == "false", (
        "the camera type declares a gizmo of its own: {}".format(override.group(0))
    )
    drew_selected = int(override.group(6))
    assert drew_selected >= 1, (
        "the camera override drew nothing while the camera was selected: {}".format(
            override.group(0)
        )
    )
    other_handle = next(
        (
            display
            for display, label in rows
            if display != camera_carrier and CAMERA_OVERRIDE_SUFFIX not in label
        ),
        None,
    )
    assert other_handle, "the scene carries no entity without a camera to select instead"
    select_entity(session, other_handle, "another entity selected instead")
    wait_for_frame_advance(session, "a frame with another entity selected")
    override = override_row(
        session, "the camera's override row after the selection moved", CAMERA_OVERRIDE_SUFFIX
    )
    assert int(override.group(6)) == 0, (
        "the camera override kept drawing once the selection moved: {}".format(
            override.group(0)
        )
    )
    print_ok("the camera frustum override draws for the selected camera only")

    begin = session.length()
    applied_before = occurrence_count(session, re.escape(ENGINE_COMMANDS_APPLIED_TOKEN))
    session.send("edit remove {} {}".format(camera_carrier, CAMERA_OVERRIDE_SUFFIX))
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(HISTORY_PUSH_TOKEN),
            r'\s+label="remove {}"'.format(CAMERA_OVERRIDE_SUFFIX),
        ),
        30,
        "the camera detach recorded",
        begin,
    )
    wait_applied(session, applied_before, "the camera detach applied")
    if selected_before and selected_before != "none":
        select_entity(session, selected_before, "the earlier selection restored")
    print_ok("the camera came off again and the earlier selection is back")


def _area_entry(context: "StepContext") -> None:
    """Runs this area against the run's shared state."""
    run_component_gizmo_steps(context.state)


AREA = StepArea(
    name="component_gizmos",
    order=9.5,
    run=_area_entry,
    needs=(),
    provides=(),
)
