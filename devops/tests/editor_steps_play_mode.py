"""The editor suite's play-mode steps: edit mode, Play, pause, step and Stop.

The steps read the vocabulary the engine, the editor core and the shell log:
`[engine] play entered|exited|refused`, `[editor] play toggled`, the toolbar's
rectangle, the tab focus the shell reports, and the `[test] play` dump.
"""

import re

from core import log_layout
from core.editor_log_tokens import (
    CAMERA_GESTURE_TOKEN,
    ENGINE_COMMANDS_APPLIED_TOKEN,
    GAME_INPUT_CAPTURED_TOKEN,
    GAME_INPUT_RELEASED_TOKEN,
    PAUSE_TOGGLED_TOKEN,
    PLAY_DUMP_TOKEN,
    PLAY_ENTERED_TOKEN,
    PLAY_EXITED_TOKEN,
    PLAY_FOCUSED_GAME_PANEL_TOKEN,
    PLAY_RESTORED_PANEL_TOKEN,
    PLAY_TOGGLED_TOKEN,
    PLAY_TOOLBAR_RECT_TOKEN,
    EDITOR_SETTINGS_APPLIED_TOKEN,
    PROBE_CREATE_TOKEN,
    PROBE_DESTROY_TOKEN,
    PROBE_START_TOKEN,
    PROBE_STOP_TOKEN,
    PROBE_UPDATE_TOKEN,
    PROJECT_RELOAD_TOKEN,
    STEP_QUEUED_TOKEN,
)
from core.editor_session import ScriptedCommandRejected
from editor_step_areas import StepArea, StepContext
from editor_step_support import (
    StepState,
    entity_count,
    occurrence_count,
    print_ok,
    read_settled_camera,
    wait_applied,
    wait_for_entity_count,
)

# The scene project's lifecycle probe, and the scripted channel's spelling of it.
PROBE_COMPONENT = "LifecycleProbe"


def run_play_mode_steps(state: StepState) -> None:
    """The steps through: a session that leaves the edit world as it found it."""
    session = state.session

    # Step 1: the editor starts in edit mode, with the play toolbar drawn.
    # The toolbar reports its placement once, while the editor is still
    # starting, so this one wait reads the whole log rather than the shared
    # begin index, which the startup area moved past that line. The first start
    # of a cold tree also builds every module before the shell draws, so the
    # wait is generous.
    session.wait(
        re.escape(PLAY_TOOLBAR_RECT_TOKEN),
        120,
        "the play toolbar drew",
    )
    dump = play_dump(session, "the starting run mode")
    assert 'mode="editing"' in dump, "the editor did not start in edit mode: {}".format(dump)
    assert "restore_epoch=0" in dump, "nothing has been restored yet: {}".format(dump)
    print_ok("play mode: the editor starts in edit mode with the toolbar drawn")

    # Step 2: the world and the history before Play.
    entities_before = entity_count(session)
    undo_before = play_undo_depth(dump)

    # Step 3: Play. The engine copies the world, the shell reports the mode and
    # brings the Game tab forward.
    begin = session.length()
    session.send("command editor.play")
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(PLAY_ENTERED_TOKEN), r"\s+entities=(\d+)\s+components=(\d+)"
        ),
        60,
        "the session entered",
        begin,
    )
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(PLAY_TOGGLED_TOKEN), r"\s+mode=\"playing\""
        ),
        30,
        "the editor reported the playing mode",
        begin,
    )
    session.wait(
        re.escape(PLAY_FOCUSED_GAME_PANEL_TOKEN),
        30,
        "the Game tab came forward",
        begin,
    )
    dump = play_dump(session, "the playing run mode")
    assert 'mode="playing"' in dump, "Play did not switch the run mode: {}".format(dump)
    print_ok("play mode: Play copies the world, switches the mode and focuses the Game tab")

    # Step 3b: the lifecycle probe the scene project seeds. Play started it, so
    # the engine attached it (PlayStarted), started it (PlayEntered) and runs
    # its update every frame. The probe reports the handle the scripted channel
    # spells, which the next steps reuse.
    probe_entity = wait_for_probe(
        session, PROBE_CREATE_TOKEN, r"cause=PlayStarted mode=Playing", begin
    )
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(PROBE_START_TOKEN), r"\s+cause=PlayEntered\s+entity="
        ),
        60,
        "the probe started",
        begin,
    )
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(PROBE_UPDATE_TOKEN), r"\s+entity=\S+\s+updates=0"
        ),
        60,
        "the probe updated",
        begin,
    )
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(PROBE_UPDATE_TOKEN), r"\s+entity=\S+\s+updates=1"
        ),
        60,
        "the probe updated again",
        begin,
    )
    print_ok("play mode: Play creates, starts and updates the scene's script component")

    # Step 3c: a removal during the session stops the script before it is
    # destroyed, and re-adding it creates and starts it again - the running
    # world's copy, whose start cause says it appeared mid-session.
    begin = session.length()
    applied_before = occurrence_count(session, re.escape(ENGINE_COMMANDS_APPLIED_TOKEN))
    session.send("edit remove {} {}".format(probe_entity, PROBE_COMPONENT))
    wait_applied(session, applied_before, "the probe removal applied")
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(PROBE_STOP_TOKEN), rf"\s+cause=Removed\s+entity={re.escape(probe_entity)}"
        ),
        60,
        "the probe stopped before it was destroyed",
        begin,
    )
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(PROBE_DESTROY_TOKEN), r"\s+cause=Authored\s+entity="
        ),
        60,
        "the probe was destroyed",
        begin,
    )
    begin = session.length()
    applied_before = occurrence_count(session, re.escape(ENGINE_COMMANDS_APPLIED_TOKEN))
    session.send("edit add {} {}".format(probe_entity, PROBE_COMPONENT))
    wait_applied(session, applied_before, "the probe re-attach applied")
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(PROBE_CREATE_TOKEN), r"\s+cause=Authored\s+mode=Playing\s+entity="
        ),
        60,
        "the probe was created during the session",
        begin,
    )
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(PROBE_START_TOKEN), r"\s+cause=SpawnedDuringPlay\s+entity="
        ),
        60,
        "the probe started during the session",
        begin,
    )
    print_ok(
        "play mode: removing a script stops it before destroying it, and re-adding starts the new copy"
    )

    # Step 4: an edit made during the session. It must not survive Stop, and it
    # must not reach the document's history.
    session.send("command editor.entity_create")
    wait_for_entity_count(session, entities_before + 1, "the play-time entity")
    print_ok("play mode: an entity spawned during the session reaches the world")

    # Step 4b: a reload while the game runs. The reload walks both the live and
    # the held entity storage and re-homes the held copies, so the playing
    # world keeps its entities and the edit world is still there to come back
    # to. The source goes back to what it was straight after, which reloads
    # once more.
    # Read byte-faithfully: the session writes the text back as given, so a
    # translated read would rewrite every line ending.
    with state.project_source.open("r", encoding="utf-8", newline="") as project_file:
        project_text = project_file.read()
    begin = session.length()
    session.edit_source(
        state.project_source,
        project_text + "\n// The play-mode steps reload the project once.\n",
    )
    session.wait(
        re.escape(PROJECT_RELOAD_TOKEN),
        240,
        "the project reloaded during the session",
        begin,
    )
    wait_for_entity_count(
        session, entities_before + 1, "the playing world's entities after the reload"
    )
    begin = session.length()
    session.edit_source(state.project_source, project_text)
    session.wait(
        re.escape(PROJECT_RELOAD_TOKEN),
        240,
        "the project reloaded back",
        begin,
    )
    print_ok("play mode: a reload during the session leaves the playing world and the held edit world alone")

    # Step 4c: the game holds the keyboard and mouse while the session plays.
    # The scripted capture starts the same capture a click in the Game view
    # starts and the release verb gives the input back; the play dump reports
    # the capture. Pause ends a capture and Resuming does not start one again.
    dump = play_dump(session, "the session before a capture")
    assert "capture=false" in dump, "the session started out captured: {}".format(dump)

    begin = session.length()
    session.send("command editor.game_input_capture")
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(GAME_INPUT_CAPTURED_TOKEN), r'\s+via="script"'
        ),
        30,
        "the game input was captured",
        begin,
    )
    dump = play_dump(session, "the captured session")
    assert "capture=true" in dump, "the capture did not reach the play dump: {}".format(dump)
    assert 'cursor="confined"' in dump, (
        "a capture that asked for nothing did not confine the cursor: {}".format(dump)
    )
    assert "cursor_visible=true" in dump, (
        "the confined cursor was hidden: {}".format(dump)
    )
    print_ok("play mode: the scripted capture takes the input and confines the cursor")

    begin = session.length()
    session.send("command editor.game_input_release")
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(GAME_INPUT_RELEASED_TOKEN), r'\s+reason="script"'
        ),
        30,
        "the game input was released",
        begin,
    )
    dump = play_dump(session, "the released session")
    assert "capture=false" in dump, "the release did not reach the play dump: {}".format(dump)
    assert 'cursor="free"' in dump, "the release left the cursor confined: {}".format(dump)
    assert "cursor_visible=true" in dump, (
        "the release hid the cursor: {}".format(dump)
    )

    begin = session.length()
    session.send("command editor.game_input_capture")
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(GAME_INPUT_CAPTURED_TOKEN), r'\s+via="script"'
        ),
        30,
        "the game input was captured again",
        begin,
    )
    begin = session.length()
    session.send("command editor.pause_toggle")
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(PAUSE_TOGGLED_TOKEN), r"\s+paused=true"
        ),
        30,
        "the pause toggle reached the engine",
        begin,
    )
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(GAME_INPUT_RELEASED_TOKEN), r'\s+reason="pause"'
        ),
        30,
        "Pause released the game input",
        begin,
    )
    refusal = None
    try:
        session.request(
            "command editor.game_input_capture",
            re.escape(GAME_INPUT_CAPTURED_TOKEN),
            30,
            "the capture while paused",
        )
    except ScriptedCommandRejected as error:
        refusal = error
    assert refusal is not None, "a paused session accepted the game input capture"
    assert "running systems" in refusal.reason, (
        "unexpected capture refusal: {}".format(refusal.reason)
    )
    begin = session.length()
    session.send("command editor.pause_toggle")
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(PAUSE_TOGGLED_TOKEN), r"\s+paused=false"
        ),
        30,
        "the resume toggle reached the engine",
        begin,
    )
    dump = play_dump(session, "the resumed session")
    assert "capture=false" in dump, "Resume captured the game input again: {}".format(dump)
    print_ok(
        "play mode: Pause releases the game input, a paused session refuses it and Resume leaves it released"
    )

    # The scene cameras are the editor's own, so a view moved during the
    # session keeps its place after Stop. The first orbit names the view the
    # gestures reach, and the second shows that a gesture moves it.
    gesture_pattern = log_layout.message_then_fields_pattern(
        re.escape(CAMERA_GESTURE_TOKEN), r'\s+view=(\d+)\s+navigation="orbit"'
    )
    camera_poses = []
    for _ in range(2):
        begin = session.length()
        session.send("camera orbit 30 10")
        session.wait(gesture_pattern, 30, "the orbit during the session", begin)
        moved_view = int(session.find(gesture_pattern, begin).group(1))
        camera_poses.append(read_settled_camera(session, moved_view))
    assert camera_poses[0] != camera_poses[1], (
        "the orbit did not move view {}: {}".format(moved_view, camera_poses)
    )

    # A capture still held when Stop arrives is released by the Stop.
    begin = session.length()
    session.send("command editor.game_input_capture")
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(GAME_INPUT_CAPTURED_TOKEN), r'\s+via="script"'
        ),
        30,
        "the game input was captured before Stop",
        begin,
    )

    # Step 5: Stop. The engine puts the edit world back, the shell reports the
    # mode and restores the tab.
    begin = session.length()
    session.send("command editor.stop")
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(PLAY_EXITED_TOKEN), r"\s+restore_epoch=1"
        ),
        60,
        "the session exited",
        begin,
    )
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(GAME_INPUT_RELEASED_TOKEN), r'\s+reason="stop"'
        ),
        30,
        "Stop released the game input",
        begin,
    )
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(PLAY_TOGGLED_TOKEN), r"\s+mode=\"editing\""
        ),
        30,
        "the editor reported the editing mode",
        begin,
    )
    session.wait(
        re.escape(PLAY_RESTORED_PANEL_TOKEN),
        30,
        "the tab that was in front came back",
        begin,
    )
    dump = play_dump(session, "the restored run mode")
    assert 'mode="editing"' in dump, "Stop did not switch the run mode back: {}".format(dump)
    assert "restore_epoch=1" in dump, "Stop did not announce its restore: {}".format(dump)
    assert "capture=false" in dump, "Stop left the game holding the input: {}".format(dump)
    assert 'cursor="free"' in dump, "Stop left the cursor confined: {}".format(dump)
    wait_for_entity_count(session, entities_before, "the edit world's entities")
    print_ok("play mode: Stop restores the world, the epoch and the tab")
    camera_after_stop = read_settled_camera(session, moved_view)
    assert camera_after_stop == camera_poses[1], (
        "Stop moved view {}: {} then {}".format(moved_view, camera_poses[1], camera_after_stop)
    )
    # The opposite orbit, so the steps after this area find the view they expect.
    session.send("camera orbit -60 -20")
    print_ok("play mode: Stop leaves the scene cameras where the session moved them")

    # Step 5b: the script the session held stopped and was destroyed by the
    # restore, which is what releases what it took from the runtime.
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(PROBE_STOP_TOKEN),
            rf"\s+cause=PlayExited\s+entity={re.escape(probe_entity)}",
        ),
        60,
        "the probe stopped with the session",
        begin,
    )
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(PROBE_DESTROY_TOKEN), r"\s+cause=PlayStopRestored\s+entity="
        ),
        60,
        "the probe was destroyed by the restore",
        begin,
    )
    print_ok("play mode: Stop stops every running script and destroys the session's copies")

    # Step 6: the history is the document's own. A session records into an
    # empty stack and drops it, so the depth is what it was.
    undo_after = play_undo_depth(dump)
    assert undo_after == undo_before, (
        "the session changed the undo depth: {} before, {} after".format(
            undo_before, undo_after
        )
    )
    print_ok("play mode: the session leaves the undo history as it found it")

    # Step 7: pause, resume and step keep working, and none of them records.
    begin = session.length()
    session.send("command editor.pause_toggle")
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(PAUSE_TOGGLED_TOKEN), r"\s+paused=true"
        ),
        30,
        "the pause toggle reached the engine",
        begin,
    )
    session.send("command editor.pause_toggle")
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(PAUSE_TOGGLED_TOKEN), r"\s+paused=false"
        ),
        30,
        "the resume toggle reached the engine",
        begin,
    )
    begin = session.length()
    session.send("command editor.step")
    session.wait(
        re.escape(STEP_QUEUED_TOKEN),
        30,
        "the step reached the engine",
        begin,
    )
    print_ok("play mode: pause, resume and step reach the engine")

    # Step 8: the editor setting that keeps Play from bringing the Game tab forward.
    # The dump is answered by a frame after the mode changed, so the shell has
    # already decided about the tab when it arrives.
    begin = session.length()
    session.send("edit editor_setting editor.focus_game_on_play false")
    session.wait(
        re.escape(EDITOR_SETTINGS_APPLIED_TOKEN), 30, "the focus setting applied", begin
    )
    begin = session.length()
    session.send("command editor.play")
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(PLAY_TOGGLED_TOKEN), r"\s+mode=\"playing\""
        ),
        30,
        "Play started with the focus turned off",
        begin,
    )
    play_dump(session, "the unfocused session settled")
    play_dump(session, "the unfocused session drew another frame")
    assert PLAY_FOCUSED_GAME_PANEL_TOKEN not in session.read_since(begin), (
        "Play brought the Game tab forward with the editor setting off"
    )
    begin = session.length()
    session.send("command editor.stop")
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(PLAY_TOGGLED_TOKEN), r"\s+mode=\"editing\""
        ),
        30,
        "the unfocused session stopped",
        begin,
    )
    begin = session.length()
    session.send("edit editor_setting editor.focus_game_on_play true")
    session.wait(
        re.escape(EDITOR_SETTINGS_APPLIED_TOKEN), 30, "the focus setting restored", begin
    )
    print_ok("play mode: the editor setting keeps the Game tab where it is")


def wait_for_probe(session, token: str, fields: str, since: int) -> str:
    """Waits for one probe line in the slice `since` opened, and answers the
    entity handle it carried."""
    pattern = (
        "{}".format(re.escape(token))
        + log_layout.SEPARATOR_PATTERN
        + "{}".format(fields)
        + r"\s+entity=(\S+)"
    )
    session.wait(pattern, 60, "the probe reported {}".format(token), since)
    match = re.search(pattern, session.read_since(since))
    assert match is not None, "the probe line named no entity: {}".format(token)
    return match.group(1)


def play_dump(session, label: str) -> str:
    """One `dump play` round-trip: the mode, the pause and capture flags, the
    cursor the game view holds, the epoch and the history's depths."""
    begin = session.length()
    session.send("dump play")
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(PLAY_DUMP_TOKEN),
            r"\s+mode=\"(\w+)\"\s+paused=(\w+)\s+capture=(\w+)\s+cursor=\"(\w+)\"\s+"
            r"cursor_visible=(\w+)\s+restore_epoch=(\d+)\s+undo=(\d+)\s+redo=(\d+)",
        ),
        30,
        label,
        begin,
    )
    return session.read_since(begin)


def play_undo_depth(dump: str) -> int:
    """The undo depth one `dump play` reported."""
    match = re.search(r"\[test\] play .*undo=(\d+)", dump)
    assert match, "the play dump carried no undo depth: {}".format(dump[-400:])
    return int(match.group(1))


def _area_entry(context: "StepContext") -> None:
    """Runs this area against the run's shared state."""
    run_play_mode_steps(context.state)


AREA = StepArea(
    name="play_mode",
    order=10.5,
    run=_area_entry,
    needs=(),
    provides=(),
)
