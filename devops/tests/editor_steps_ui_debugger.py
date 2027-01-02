"""The editor suite's editor UI debugger steps.

The editor UI debugger shows how the editor's own UI is laid out and leads
from an element to the shell line that drew it. These steps turn it on through
the scripted channel, arm the picker, click a known control - the Inspector's
Add Component button, whose rectangle the Inspector logs - wait for the pin
line, dump the pin with its parent containers, then turn the debugger off and
dump again: turning it off forgets the pin.

The area opens a session of its own, like the project settings area, because
the run's shared session has already quit its editor by the time a standalone
area runs.
"""

import re

from core import log_layout
from core.editor_log_tokens import (
    EDITOR_SHELL_LOADED_TOKEN,
    EDITOR_WINDOW_CREATED_TOKEN,
    ENTITIES_DUMP_TOKEN,
    ENTITY_ROW_TOKEN,
    INSPECTOR_ADD_RECT_PATTERN,
    INSPECTOR_ADD_RECT_TOKEN,
    PANEL_ACTIVATED_TOKEN,
    UI_DEBUGGER_DUMP_PATTERN,
    UI_DEBUGGER_DUMP_TOKEN,
    UI_DEBUGGER_PARENT_PATTERN,
    UI_DEBUGGER_PARENT_TOKEN,
    UI_DEBUGGER_PINNED_PATTERN,
    UI_DEBUGGER_PINNED_TOKEN,
    UI_DEBUGGER_STATE_TOKEN,
)
from core.editor_session import EditorSession
from editor_step_areas import StepArea, StepContext
from editor_step_support import print_ok


def first_entity(session) -> str:
    """The display name of the first entity `dump entities` lists."""
    begin = session.length()
    session.send("dump entities")
    session.wait(re.escape(ENTITIES_DUMP_TOKEN), 60, "the entity list", begin)
    match = re.search(
        log_layout.message_then_fields_pattern(
            re.escape(ENTITY_ROW_TOKEN), r"\s+display=(\S+)\s+components=(.*)"
        ),
        session.read_since(begin),
    )
    assert match is not None, "dump entities listed no entity:\n" + session.read_since(begin)
    return match.group(1).strip('"')


def wait_debugger_state(session, state_name: str, picking: bool, begin: int, label: str) -> str:
    """Waits for the debugger's state line to read the wanted state."""
    return session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(UI_DEBUGGER_STATE_TOKEN),
            r'\s+state="{}"\s+picking={}'.format(state_name, "true" if picking else "false"),
        ),
        30,
        label,
        begin,
    )


def dump_debugger(session, label: str) -> str:
    """Sends `dump editor_ui_debugger` and returns the text it wrote."""
    begin = session.length()
    session.send("dump editor_ui_debugger")
    session.wait(re.escape(UI_DEBUGGER_DUMP_TOKEN), 30, label, begin)
    return session.read_since(begin)


def run_ui_debugger_steps(context: "StepContext") -> None:
    """The steps through: on, pick, pin a known control, dump, off, dump."""
    session = EditorSession(
        "ui_debugger",
        "main",
        project=context.project,
        test_seconds=420,
        binary=context.binary,
    )
    session.start(editor_settings={"editor.continuous_redraw": True})
    try:
        session.wait_for_match(
            re.escape(EDITOR_WINDOW_CREATED_TOKEN), 180, "debugger startup"
        )
        session.wait_for_match(
            re.escape(EDITOR_SHELL_LOADED_TOKEN), 180, "debugger shell load"
        )
        _drive_debugger(session)
    finally:
        session.close()


def _drive_debugger(session) -> None:
    """The debugger's own steps, run while the area's session is alive."""
    # 1. An entity is selected and the Inspector opens, so its Add Component
    # button is on screen and its rectangle is in the log.
    entity = first_entity(session)
    begin = session.length()
    session.send(f"select entity {entity}")
    session.send("panel inspector")
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(PANEL_ACTIVATED_TOKEN), r'\s+panel="inspector"'
        ),
        90,
        "the Inspector panel activated",
        begin,
    )
    session.wait(re.escape(INSPECTOR_ADD_RECT_TOKEN), 90, "the Inspector add rectangle", begin)
    add_rects = re.findall(INSPECTOR_ADD_RECT_PATTERN, session.text())
    assert add_rects, "the Inspector logged no add button rectangle"
    add_rect = add_rects[-1]
    click_x = float(add_rect[0]) + float(add_rect[2]) * 0.5
    click_y = float(add_rect[1]) + float(add_rect[3]) * 0.5
    print_ok("the Inspector add button is at {:.0f},{:.0f}".format(click_x, click_y))

    # 2. The debugger turns on and arms its picker.
    begin = session.length()
    session.send("editor_ui_debugger on")
    wait_debugger_state(session, "on", False, begin, "the debugger turned on")
    begin = session.length()
    session.send("editor_ui_debugger pick")
    wait_debugger_state(session, "on", True, begin, "the debugger armed its picker")
    print_ok("the debugger is on and picking")

    # 3. A click on the button pins the element it drew and leaves picking.
    begin = session.length()
    session.send("click {:.0f} {:.0f}".format(click_x, click_y))
    pinned_line = session.wait_for_match(
        UI_DEBUGGER_PINNED_PATTERN, 30, "the pinned element", begin
    )
    pinned = re.search(UI_DEBUGGER_PINNED_PATTERN, pinned_line)
    assert pinned is not None, pinned_line
    assert pinned.group(1) == "icon-button", pinned_line
    assert pinned.group(3).endswith("inspector_panel.rs"), pinned_line
    assert int(pinned.group(4)) > 0, pinned_line
    assert int(pinned.group(5)) >= 1, "the pin has no parent container: " + pinned_line
    assert pinned.group(6) == "add_icon_button", (
        "the pin does not name the helper that drew it: " + pinned_line
    )
    print_ok(
        "the click pinned {} drawn by {} at {}:{} with {} containers".format(
            pinned.group(1),
            pinned.group(6),
            pinned.group(3),
            pinned.group(4),
            pinned.group(5),
        )
    )

    # 4. The dump reads the pin and its parent containers back.
    dumped = dump_debugger(session, "the pinned debugger dump")
    summary = re.search(UI_DEBUGGER_DUMP_PATTERN, dumped)
    assert summary is not None, "no debugger dump:\n" + dumped
    assert summary.group(1) == "true", "the debugger is off after the pin:\n" + dumped
    assert summary.group(2) == "false", "the pin left the picker armed:\n" + dumped
    assert summary.group(3) == "icon-button", dumped
    assert summary.group(12) == "add_icon_button", (
        "the dump does not name the helper that drew the pin:\n" + dumped
    )
    parents = re.findall(UI_DEBUGGER_PARENT_PATTERN, dumped)
    assert len(parents) == int(summary.group(11)), (
        "the dump listed {} parents, the summary {}:\n{}".format(
            len(parents), summary.group(11), dumped
        )
    )
    assert any(parent[1] == "panel-body" and parent[2] == "inspector" for parent in parents), (
        "the Inspector's tab body is not the pin's parent:\n" + dumped
    )
    assert any(parent[8] == "panel_body" for parent in parents), (
        "no parent names the helper that drew it:\n" + dumped
    )
    print_ok("the dump lists the pin's {} parent containers".format(len(parents)))

    # 5. Turning it off forgets the pin, and the dump says so.
    begin = session.length()
    session.send("editor_ui_debugger off")
    wait_debugger_state(session, "off", False, begin, "the debugger turned off")
    dumped = dump_debugger(session, "the turned-off debugger dump")
    summary = re.search(UI_DEBUGGER_DUMP_PATTERN, dumped)
    assert summary is not None, "no debugger dump:\n" + dumped
    assert summary.group(1) == "false", dumped
    assert summary.group(3) == "none", "off kept the pin:\n" + dumped
    assert summary.group(11) == "0", dumped
    assert UI_DEBUGGER_PARENT_TOKEN not in dumped, (
        "off kept the parent rows:\n" + dumped
    )
    print_ok("turning the debugger off forgets the pin")


AREA = StepArea(
    name="ui_debugger",
    order=19,
    run=run_ui_debugger_steps,
    needs=(),
    provides=(),
)
