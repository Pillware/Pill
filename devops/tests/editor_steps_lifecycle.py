"""The editor suite's lifecycle steps: restart, recovery, cadence, posture, panels.

Each function here is one step area of `test_editor_egui.py` that runs after
the suite's main session has closed: it opens its own sessions on the same
binary and project, and asserts on their logs exactly as the earlier steps do.
The suite's `main` keeps the parser, the preflight, the main session and the
`finally` restore, and calls `run_lifecycle_steps` once.

The step bodies are moved verbatim; their names (log patterns and tokens) come
from `core.editor_log_tokens`, the one owner of the vocabulary they share
with the steps that stay in `main`.
"""

import json
import re
import sys
import time
from pathlib import Path

from core import log_layout
from core.editor_log_tokens import EDITOR_WINDOW_CREATED_TOKEN
from core.editor_session import EditorSession
from editor_step_areas import StepArea
from core.paths import MODULES_ROOT, REPOSITORY_ROOT
from core.suite_common import MODULE_RELOAD_COMPLETE_TOKEN
from core.editor_log_tokens import (
    CADENCE_DUMP_TOKEN,
    CLIPBOARD_PASTED_TOKEN,
    CLIPBOARD_WRITTEN_TOKEN,
    ELEMENT_HANDLE_TOKEN,
    DOCK_DUMP_PATTERN,
    DOCK_LEAF_PATTERN,
    EDITOR_INTERRUPTED_TOKEN,
    EDITOR_SHELL_LOADED_TOKEN,
    EGUI_PANEL_UNDOCKED_TOKEN,
    ENTITIES_DUMP_TOKEN,
    FACTORY_SETTINGS_RESTORED_TOKEN,
    ENTITY_ROW_TOKEN,
    FIELD_TOKEN,
    FRAME_HEARTBEAT_TOKEN,
    FRAME_IDLE_TOKEN,
    HISTORY_PUSH_TOKEN,
    HISTORY_UNDO_TOKEN,
    LAYOUT_SAVED_TOKEN,
    NO_OVERLAY_TOKEN,
    OVERLAY_POSTURE_TOKEN,
    PANELS_DUMP_TOKEN,
    PANEL_FIELD_QUEUED_TOKEN,
    PANEL_LOG_TOKEN,
    PANEL_MODAL_ANSWERED_TOKEN,
    PANEL_OVER_BUDGET_TOKEN,
    PANEL_REGISTERED_TOKEN,
    PANEL_RESTORED_TOKEN,
    PANEL_ROW_TOKEN,
    PANEL_UNLOADED_TOKEN,
    PANEL_WINDOW_OPENED_TOKEN,
    PANEL_WINDOW_REQUESTED_TOKEN,
    PAUSE_TOGGLED_TOKEN,
    EDITOR_KEYBINDINGS_APPLIED_TOKEN,
    EDITOR_SETTINGS_DUMP_TOKEN,
    EDITOR_SETTINGS_SAVED_TOKEN,
    PROBLEMS_DUMP_TOKEN,
    PROBLEM_ROW_TOKEN,
    QUIT_REQUESTED_TOKEN,
    RECOVERED_STATE_TOKEN,
    REDRAW_ON_DEMAND_TOKEN,
    SAFE_MODE_RETRY_BUTTON_TOKEN,
    SAFE_MODE_RETRY_TOKEN,
    SAFE_MODE_TOKEN,
    SCENE_FILE_CHANGED_TOKEN,
    SCENE_FILE_MISSING_TOKEN,
    SCENE_FILE_MOVED_TOKEN,
    SCENE_KEPT_TOKEN,
    SCENE_NEW_TOKEN,
    SCENE_OPENED_TOKEN,
    SCENE_RECOVERED_TOKEN,
    SCENE_RECOVERY_DISCARDED_TOKEN,
    SCENE_RECOVERY_OFFERED_TOKEN,
    SCENE_RECOVERY_WRITTEN_TOKEN,
    SCENE_SAVED_TOKEN,
    SCENE_TITLE_TOKEN,
    SCENE_VIEW_RECT_TOKEN,
    SHOWCASE_COMPONENT,
    SPLASH_SHOWN_TOKEN,
    START_CANCELLED_TOKEN,
    SYSTEMS_DUMP_TOKEN,
    SYSTEM_FRAME_REMOVED_TOKEN,
    SYSTEM_ROW_PATTERN,
    TOAST_TOKEN,
    WINDOWS_DUMP_TOKEN,
    WINDOW_ROW_TOKEN,
)


from editor_step_support import print_ok, window_scale_factor

# The clipboard and window helpers bind Win32 and refuse to import elsewhere;
# the checks that use them run only where they exist.
if sys.platform == "win32":
    from core import win_clipboard, win_windows
else:
    win_clipboard = None
    win_windows = None


def run_lifecycle_steps(session: EditorSession, binary: Path, project: str) -> None:
    """Runs the step areas that follow the main session, in order."""
    step_11_layout_survives_restart(session, binary, project)
    step_11b_recovery_after_unclean_exit(binary, project)
    step_12_redraw_cadence(binary, project)
    step_13_no_overlay_posture(binary, project)
    step_14_module_panels(session, binary, project)
    step_15_close_during_start(binary, project)
    step_16_terminal_interrupt(binary, project)
    step_17_window_close(binary, project)
    step_18_window_placement(binary, project)


AREAS = (
    StepArea(
        name="layout_survives_restart",
        order=13,
        run=lambda context: step_11_layout_survives_restart(
            context.session, context.binary, context.project
        ),
        sequence_only=(
            "the dock layout and the clipboard payload the earlier session wrote"
        ),
    ),
    StepArea(
        name="recovery_after_unclean_exit",
        order=14,
        run=lambda context: step_11b_recovery_after_unclean_exit(
            context.binary, context.project
        ),
    ),
    StepArea(
        name="redraw_cadence",
        order=15,
        run=lambda context: step_12_redraw_cadence(context.binary, context.project),
    ),
    StepArea(
        name="no_overlay_posture",
        order=16,
        run=lambda context: step_13_no_overlay_posture(
            context.binary, context.project
        ),
    ),
    StepArea(
        name="module_panels",
        order=17,
        run=lambda context: step_14_module_panels(
            context.session, context.binary, context.project
        ),
    ),
    StepArea(
        name="close_during_start",
        order=17.2,
        run=lambda context: step_15_close_during_start(
            context.binary, context.project
        ),
    ),
    StepArea(
        name="terminal_interrupt",
        order=17.3,
        run=lambda context: step_16_terminal_interrupt(
            context.binary, context.project
        ),
    ),
    StepArea(
        name="window_close",
        order=17.4,
        run=lambda context: step_17_window_close(context.binary, context.project),
    ),
    StepArea(
        name="window_placement",
        order=17.45,
        run=lambda context: step_18_window_placement(context.binary, context.project),
    ),
)


def step_11_layout_survives_restart(
    session: EditorSession, binary: Path, project: str
) -> None:
    # Step 11: the layout survives a restart. The session
    # above quit through File -> Quit, which wrote the rearranged dock - the
    # second viewport floating on its own surface, in front - into the
    # sandbox; a second session on the same sandbox must open with it.
    # The copy the restart pastes crosses a process boundary through the OS
    # clipboard, so it is checked here as well: a payload another program
    # replaced reports itself, instead of surfacing as a timeout a minute into
    # the restarted editor.
    entity_payload = None
    if win_clipboard is not None:
        leftover = win_clipboard.read_payload()
        assert leftover and json.loads(leftover).get("kind") == "entity", (
            "the entity copy did not survive the quit: payload={!r} text={!r}".format(
                leftover, win_clipboard.read_text()
            )
        )
        # The bytes the first editor wrote, kept for the paste below: the
        # clipboard is machine-global, and the restart takes long enough (three
        # sessions' worth of startup) that another program can replace the
        # payload in between. Restoring the copy the first editor wrote keeps
        # the step about the payload crossing a process boundary rather than
        # about the machine staying quiet.
        entity_payload = leftover
    restart = EditorSession(
        "egui",
        "restart",
        project=project,
        test_seconds=240,
        binary=binary,
        sandbox=session.sandbox,
    )
    restart.start(editor_settings={"editor.continuous_redraw": True})
    try:
        restart.wait_for_match(re.escape(EDITOR_WINDOW_CREATED_TOKEN), 120, "restart startup"
        )
        restart.wait_for_match(re.escape(EDITOR_SHELL_LOADED_TOKEN), 120, "restart shell load"
        )
        restored = restart.request(
            "dump dock", DOCK_DUMP_PATTERN, 60, "the restored dock"
        )
        assert re.search(r"surfaces=3\b", restored), (
            "the rearranged dock did not survive the restart: {}".format(restored)
        )
        leaves = restart.text()
        floating = [
            match.group(0)
            for match in re.finditer(DOCK_LEAF_PATTERN, leaves)
            if (match.group(1), match.group(3)) in (("1", "entities"), ("2", "scene2"))
        ]
        assert len(floating) == 2, (
            "the floating surfaces did not come back with their tabs: {}".format(
                leaves[-2000:]
            )
        )
        print_ok("the rearranged dock came back after a restart")

        # The third scene view came back too: the layout
        # carried its tab, so this process opened a window and a surface for
        # it before it drew anything.
        begin = restart.length()
        restart.send("dump scenes")
        restart.wait(
            log_layout.message_then_fields_pattern(re.escape(SCENE_VIEW_RECT_TOKEN), r"\s+view=2\b"),
            60,
            "the third view after the restart",
            begin,
        )
        assert "scene3" in restart.text(), (
            "the third scene view's tab did not survive the restart"
        )
        print_ok("the third scene view survived the restart")

        # The clipboard crossed the process boundary: the
        # session above copied an entity onto the OS clipboard, and this
        # editor - a different process - pastes it as one recorded step.
        if entity_payload is not None:
            entities_here = len(
                re.findall(
                    re.escape(ENTITY_ROW_TOKEN),
                    restart.request(
                        "dump entities",
                        re.escape(ENTITIES_DUMP_TOKEN),
                        60,
                        "the restarted editor's entity list",
                    ),
                )
            )
            begin = restart.length()
            # The payload is put back when something else took the clipboard
            # while the restart was starting; without this the paste reports a
            # decode failure from a program the suite never asked, one step
            # from the end.
            current = win_clipboard.read_payload()
            if current != entity_payload:
                win_clipboard.write_payload(entity_payload)
                print_ok(
                    "the clipboard was restored for the restart: {!r}".format(
                        (current or "")[:80]
                    )
                )
            restart.send("command editor.paste")
            restart.wait(
                log_layout.message_then_fields_pattern(re.escape(CLIPBOARD_PASTED_TOKEN), r'\s+kind="entity"'),
                60,
                "the pasted entity",
                begin,
            )
            # The paste line is logged when the spawn is queued; the entity
            # exists once the next frame applies it, which its history push
            # follows. A dump before that still lists the old count.
            restart.wait(
                log_layout.message_then_fields_pattern(re.escape(HISTORY_PUSH_TOKEN), r'\s+label="paste entity"'),
                60,
                "the pasted entity was applied",
                begin,
            )
            pasted = len(
                re.findall(
                    re.escape(ENTITY_ROW_TOKEN),
                    restart.request(
                        "dump entities",
                        re.escape(ENTITIES_DUMP_TOKEN),
                        60,
                        "the entity list after the paste",
                    ),
                )
            )
            assert pasted == entities_here + 1, (
                "the paste did not add exactly one entity: {} vs {}".format(
                    pasted, entities_here
                )
            )
            begin = restart.length()
            restart.send("command editor.undo")
            restart.wait(
                re.escape(HISTORY_UNDO_TOKEN), 30, "the pasted entity's undo", begin
            )
            restored = len(
                re.findall(
                    re.escape(ENTITY_ROW_TOKEN),
                    restart.request(
                        "dump entities",
                        re.escape(ENTITIES_DUMP_TOKEN),
                        60,
                        "the entity list after the undo",
                    ),
                )
            )
            assert restored == entities_here, (
                "the undo did not remove the pasted entity: {} vs {}".format(
                    restored, entities_here
                )
            )
            print_ok("an entity copied in one editor pasted into another")
        else:
            print_ok("SKIP the cross-process paste: the clipboard helpers need Windows")

        # Leave through the scripted channel's own quit: the first click of a
        # freshly started session goes to focusing its window, and the menu's
        # quit path is the main session's check, not this one.
        begin = restart.length()
        restart.send("quit")
        restart.wait(
            re.escape(QUIT_REQUESTED_TOKEN), 30, "the restart's quit", begin
        )
        restart.wait(
            re.escape(LAYOUT_SAVED_TOKEN), 30, "the restart's layout save", begin
        )
        assert restart.wait_exit(timeout=60) == 0, "the restarted editor did not exit 0"
        print_ok("the restarted editor saved its layout and exited 0")
        # A clean exit leaves nothing to recover.
        recovery_file = restart.editor_state_directory / "editor_egui_recovery.yaml"
        assert not recovery_file.exists(), (
            "a clean exit left a recovery document behind: {}".format(recovery_file)
        )
        print_ok("a clean exit removed the recovery document")
    finally:
        restart.close()


# Waits until the editor writes `document_path` again after `written_before`, a
# modification time in nanoseconds.
def wait_for_rewrite(document_path: Path, written_before: int, change: str) -> None:
    deadline = time.time() + 30
    while time.time() < deadline and document_path.stat().st_mtime_ns == written_before:
        time.sleep(0.1)
    assert document_path.stat().st_mtime_ns != written_before, (
        "{} did not reach the recovery document".format(change)
    )


# Kills a session's editor, so nothing cleans up what it saved for recovery.
def kill_editor(session: EditorSession) -> None:
    process = session.process
    assert process is not None, "the session did not start"
    process.kill()
    process.wait(timeout=60)
    session.close()


# Quits a session's editor and checks that it ended cleanly.
def quit_editor(session: EditorSession) -> None:
    begin = session.length()
    session.send("quit")
    session.wait(re.escape(QUIT_REQUESTED_TOKEN), 30, "the survivor's quit", begin)
    assert session.wait_exit(timeout=60) == 0, "the recovering editor did not exit 0"


# Finds the entities that carry the showcase component. A recovered scene's
# entities have new handles, so each caller looks them up again.
def find_showcase_entities(session: EditorSession) -> list[str]:
    entities_dump = session.request(
        "dump entities", re.escape(ENTITIES_DUMP_TOKEN), 60, "the scene's entities"
    )
    showcase_entities = re.findall(
        log_layout.message_then_fields_pattern(
            re.escape(ENTITY_ROW_TOKEN),
            r'\s+display="([^"]+)"\s+components="[^"]*' + SHOWCASE_COMPONENT,
        ),
        entities_dump,
    )
    assert showcase_entities, "no entity carries {}".format(SHOWCASE_COMPONENT)
    return showcase_entities


# Reads `lean`, the field the recovery step edits, from one showcase entity.
def read_showcase_lean(session: EditorSession, entity: str) -> float:
    answer = session.request(
        "dump field {} {} lean".format(entity, SHOWCASE_COMPONENT),
        re.escape(FIELD_TOKEN),
        60,
        "the showcase entity's lean",
    )
    lean_match = re.search(r"value=(?:F32\()?(-?[0-9.]+)", answer)
    assert lean_match is not None, "no lean in the answer: {}".format(answer[-300:])
    return float(lean_match.group(1))


# Checks that the scene's showcase entities hold `expected_leans`, in any order:
# a loaded scene may list its entities in another order than the one saved.
def check_showcase_leans(
    session: EditorSession, expected_leans: list[float], failure: str
) -> None:
    leans = sorted(
        read_showcase_lean(session, entity) for entity in find_showcase_entities(session)
    )
    assert leans == sorted(expected_leans), "{}: {} instead of {}".format(
        failure, leans, sorted(expected_leans)
    )


# Resets the layout and then the editor's settings, and checks that the floating
# tab went back into the default groups and both settings files were put aside.
def check_layout_and_factory_resets(survivor: EditorSession) -> None:
    survivor.send("command editor.reset_layout")
    reset_dock = survivor.request(
        "dump dock", DOCK_DUMP_PATTERN, 60, "the dock after a reset"
    )
    assert re.search(r"surfaces=1\b", reset_dock), (
        "the layout reset left a floating tab: {}".format(reset_dock)
    )
    print_ok("the layout reset put the default dock back")
    begin = survivor.length()
    survivor.write_keybindings({"preset": "blender"})
    # A reset in the same frame would put the file aside unread, and the
    # editor would have no shortcut change to report.
    survivor.wait(
        log_layout.message_then_fields_pattern(re.escape(EDITOR_KEYBINDINGS_APPLIED_TOKEN), r"\s+preset=blender"),
        30,
        "the Blender shortcuts applied before the reset",
        begin,
    )
    begin = survivor.length()
    survivor.send("command editor.reset_factory_settings")
    survivor.wait(
        re.escape(FACTORY_SETTINGS_RESTORED_TOKEN), 30, "the factory reset", begin
    )
    survivor.wait(
        log_layout.message_then_fields_pattern(re.escape(EDITOR_KEYBINDINGS_APPLIED_TOKEN), r"\s+preset=pill\s+overrides=0"),
        30,
        "the default shortcuts applied after the reset",
        begin,
    )
    # Nothing the running editor holds writes the settings files again.
    state_directory = survivor.editor_state_directory
    for file_name in ("editor_settings.yaml", "keybindings.yaml"):
        assert not (state_directory / file_name).exists(), (
            f"the factory reset left {file_name} behind"
        )
        assert (state_directory / f"{file_name}.bak").is_file(), (
            f"the factory reset kept no copy of {file_name}"
        )
    print_ok("the factory reset put the settings files aside")


# Checks the scene half of the recovery: `editor` edits a saved scene and is
# killed twice. The first survivor recovers the edit and the second declines it.
# Returns the dock dump of the first survivor, and leaves no editor running.
def check_scene_recovery(editor: EditorSession, binary: Path, project: str) -> str:
    scene_path = "scenes/egui_suite.scene"
    scene_file = (MODULES_ROOT / project / "res" / scene_path).resolve()
    recovery_file = editor.editor_state_directory / "editor_egui_recovery.yaml"

    # Starts an editor over the killed one's state and waits for its offer.
    def start_survivor(session_name: str) -> EditorSession:
        survivor = EditorSession(
            "egui",
            session_name,
            project=project,
            test_seconds=180,
            binary=binary,
            sandbox=editor.sandbox,
        )
        survivor.start(editor_settings={"editor.continuous_redraw": True})
        survivor.wait_for_match(
            re.escape(SCENE_RECOVERY_OFFERED_TOKEN), 120, "the offered scene"
        )
        return survivor

    try:
        begin = editor.length()
        editor.send("scene save {}".format(scene_path))
        editor.wait(re.escape(SCENE_SAVED_TOKEN), 60, "the scene save", begin)
        saved_text = scene_file.read_text(encoding="utf-8")
        showcase_entities = find_showcase_entities(editor)
        saved_leans = [
            read_showcase_lean(editor, entity) for entity in showcase_entities
        ]
        # The first entity's lean moves to a value no other entity holds.
        edited_leans = [saved_leans[0] + 0.25] + saved_leans[1:]
        begin = editor.length()
        editor.send(
            "edit set {} {} lean {}".format(
                showcase_entities[0], SHOWCASE_COMPONENT, edited_leans[0]
            )
        )
        editor.wait(
            re.escape(SCENE_RECOVERY_WRITTEN_TOKEN), 30, "the recovery copy", begin
        )
        kill_editor(editor)

        survivor = start_survivor("recovered")
        try:
            survivor.wait_for_match(
                re.escape(RECOVERED_STATE_TOKEN), 120, "the recovered state"
            )
            restored_dock = survivor.request(
                "dump dock", DOCK_DUMP_PATTERN, 60, "the recovered dock"
            )
            begin = survivor.length()
            survivor.send("key Enter")
            survivor.wait(
                re.escape(SCENE_RECOVERED_TOKEN), 60, "the recovered scene", begin
            )
            wait_for_scene_title(survivor, True, "the recovery", begin)
            check_showcase_leans(
                survivor, edited_leans, "the recovered scene does not hold the edit"
            )
            assert scene_file.read_text(encoding="utf-8") == saved_text, (
                "the recovery wrote the scene file"
            )
            survivor.wait(
                re.escape(SCENE_RECOVERY_WRITTEN_TOKEN), 30, "the copy written again", begin
            )
            print_ok("a killed editor's unsaved scene was recovered as unsaved")
        finally:
            kill_editor(survivor)

        survivor = start_survivor("declined")
        try:
            begin = survivor.length()
            survivor.send("scene discard_recovery")
            survivor.wait(
                re.escape(SCENE_RECOVERY_DISCARDED_TOKEN), 60, "the declined scene", begin
            )
            survivor.send("scene open {}".format(scene_path))
            survivor.wait(re.escape(SCENE_OPENED_TOKEN), 60, "the saved scene", begin)
            check_showcase_leans(
                survivor, saved_leans, "the declined edit is in the opened scene"
            )
            assert scene_file.read_text(encoding="utf-8") == saved_text
            check_layout_and_factory_resets(survivor)
            quit_editor(survivor)
        finally:
            survivor.close()
        assert not recovery_file.exists(), (
            "the recovering editor's clean exit left the document behind"
        )
        assert not list(recovery_file.parent.glob("editor_egui_recovery_scene_*")), (
            "the declined scene's recovery copy is still there"
        )
        print_ok("a declined scene stayed as last saved, and no copy was left")
    finally:
        scene_file.unlink(missing_ok=True)
    return restored_dock


def step_11b_recovery_after_unclean_exit(binary: Path, project: str) -> None:
    # Step 11b: recovery after an unclean exit. A killed
    # editor leaves its dock and selection in the recovery document; the next
    # run applies them and says so, and its own clean exit removes the file.
    recovered = EditorSession(
        "egui",
        "recovery",
        project=project,
        test_seconds=180,
        binary=binary,
    )
    recovered.start(editor_settings={"editor.continuous_redraw": True})
    try:
        recovered.wait_for_match(re.escape(EDITOR_WINDOW_CREATED_TOKEN), 120, "recovery startup"
        )
        recovered.wait_for_match(re.escape(EDITOR_SHELL_LOADED_TOKEN), 120, "recovery shell load"
        )
        # The document exists from the first frames; a change the autosave
        # watches (here an undock) rewrites it, which is what the survivor must
        # see, so the step waits for that write rather than for the file.
        recovery_file = recovered.editor_state_directory / "editor_egui_recovery.yaml"
        deadline = time.time() + 30
        while time.time() < deadline and not recovery_file.exists():
            # The editor writes the document on its own cadence; poll the
            # file system until it appears or the deadline passes.
            time.sleep(0.25)
        assert recovery_file.exists(), (
            "the running editor never wrote its recovery document: {}".format(
                recovery_file
            )
        )
        # A tab switch changes no count of tabs or windows, only which tab is
        # in front, so it shows that the whole arrangement is compared.
        written_before = recovery_file.stat().st_mtime_ns
        recovered.send("panel editor_settings")
        wait_for_rewrite(recovery_file, written_before, "the tab switch")
        written_before = recovery_file.stat().st_mtime_ns
        recovered.send("undock entities")
        recovered.wait_for_match(
            re.escape(EGUI_PANEL_UNDOCKED_TOKEN), 60, "the recovery undock"
        )
        wait_for_rewrite(recovery_file, written_before, "the undock")
        print_ok("the autosave recorded the switched tab and the rearranged dock")

        restored_dock = check_scene_recovery(recovered, binary, project)
        assert re.search(r"surfaces=2\b", restored_dock), (
            "the rearranged dock did not come back from the recovery document: {}".format(
                restored_dock
            )
        )
        print_ok("a killed editor's dock came back, and a clean exit cleared it")
    finally:
        recovered.close()


def step_12_redraw_cadence(binary: Path, project: str) -> None:
    # Step 12: the redraw cadence. Without the continuous
    # switch, a paused idle editor sleeps between frames: two dumps three
    # seconds apart must not advance by the display's frame rate. Every other
    # session runs with the switch, so the older steps keep their pace.
    cadence = EditorSession(
        "egui", "cadence", project=project, test_seconds=180, binary=binary
    )
    cadence.start(editor_settings={"editor.continuous_redraw": False})
    try:
        cadence.wait_for_match(re.escape(EDITOR_WINDOW_CREATED_TOKEN), 120, "cadence startup"
        )
        assert REDRAW_ON_DEMAND_TOKEN in cadence.text(), (
            "the editor never reported its redraw posture"
        )
        begin = cadence.length()
        cadence.send("command editor.pause_toggle")
        cadence.wait(
            log_layout.message_then_fields_pattern(re.escape(PAUSE_TOGGLED_TOKEN), r"\s+paused=true"),
            60,
            "the project paused for the cadence step",
            begin,
        )
        # A settled editor says so once, with the poll it settles into:
        # a running project draws at the display rate and a paused one stops
        # drawing until something asks for a frame.
        cadence.wait(
            log_layout.message_then_fields_pattern(re.escape(FRAME_IDLE_TOKEN), r"\s+poll_millis=250\b"),
            60,
            "the editor settled into its idle poll",
            begin,
        )
        cadence_frames = []
        for index in range(2):
            begin = cadence.length()
            cadence.send("dump cadence")
            cadence.wait(re.escape(CADENCE_DUMP_TOKEN), 60, "the cadence dump", begin)
            dump = re.search(
                log_layout.message_then_fields_pattern(re.escape(CADENCE_DUMP_TOKEN), r"\s+continuous=(?:true|false)\s+frames=(\d+)"),
                cadence.read_since(begin),
            )
            assert dump is not None, "the cadence dump carried no frame count"
            cadence_frames.append(int(dump.group(1)))
            if index == 0:
                # The second dump is the one an idle stretch separates from
                # the first; the suite's own sleep is that stretch.
                time.sleep(3.0)
        idle_frames = cadence_frames[1] - cadence_frames[0]
        # A continuous loop draws at the display's pace - well over a hundred
        # frames in three seconds - while the idle poll owes twelve plus
        # whatever the host's own log lines changed.
        assert idle_frames <= 45, (
            "the editor drew {} frames in three idle seconds; the loop is not "
            "waiting (frames={})".format(idle_frames, cadence_frames)
        )
        print_ok(
            "the paused editor waited ({} frames in three seconds)".format(
                idle_frames
            )
        )
    finally:
        cadence.close()


def step_13_no_overlay_posture(binary: Path, project: str) -> None:
    # Step 13: the no-overlay posture. The `editor.ui_overlay: false`
    # setting puts the UI on the window's own surface instead of the composition
    # overlay; the editor must still start, dock and edit, and the warning must
    # be said once rather than every frame.
    plain = EditorSession(
        "egui", "no-overlay", project=project, test_seconds=180, binary=binary
    )
    plain.start(
        editor_settings={
            "editor.ui_overlay": False,
            "editor.continuous_redraw": True,
        }
    )
    try:
        plain.wait_for_match(re.escape(EDITOR_WINDOW_CREATED_TOKEN), 120, "no-overlay startup"
        )
        plain.wait_for_match(re.escape(EDITOR_SHELL_LOADED_TOKEN), 120, "the shell in that posture"
        )
        log = plain.text()
        assert NO_OVERLAY_TOKEN in log, (
            "the editor never reported the no-overlay posture: {}".format(log[-800:])
        )
        assert log.count(NO_OVERLAY_TOKEN) == 1, (
            "the no-overlay warning repeated {} times".format(
                log.count(NO_OVERLAY_TOKEN)
            )
        )
        assert re.search(log_layout.message_then_fields_pattern(re.escape(OVERLAY_POSTURE_TOKEN), r"\s+window_surface=true"), log), (
            "the posture line did not name the window surface: {}".format(log[-800:])
        )
        # Docks: a tab is activated and undocked, and the dock reports the
        # second surface it became.
        plain.send("panel statistics")
        plain.send("undock statistics")
        dock = plain.request(
            "dump dock", DOCK_DUMP_PATTERN, 60, "the dock in that posture"
        )
        surfaces = re.search(DOCK_DUMP_PATTERN, dock)
        assert surfaces and int(surfaces.group(1)) >= 2, (
            "the undocked tab did not become a surface: {}".format(dock[-600:])
        )
        assert "statistics" in dock, "the dock never named the undocked tab"
        # Edits: an editor setting row goes through the same queued path a click
        # takes, and reads back through the dump.
        begin = plain.length()
        plain.send("edit editor_setting snapping_steps.rotation_degrees 9.5")
        plain.wait(
            re.escape(EDITOR_SETTINGS_SAVED_TOKEN), 60, "the edit saved", begin
        )
        begin = plain.length()
        plain.send("dump editor_settings")
        plain.wait(re.escape(EDITOR_SETTINGS_DUMP_TOKEN), 60, "the edit read back", begin)
        assert re.search(
            r'snapping_rotation_degrees="9\.5"', plain.read_since(begin)
        ), plain.read_since(begin)[-600:]
        print_ok("the no-overlay posture started, docked and edited")
    finally:
        plain.close()


# Waits until the title line says whether the suite's scene is unsaved.
def wait_for_scene_title(
    session: EditorSession, is_unsaved: bool, action: str, begin: int
) -> None:
    title = r"egui_suite\.scene \*" if is_unsaved else r"egui_suite\.scene"
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(SCENE_TITLE_TOKEN), r'\s+title="{}"'.format(title)
        ),
        60,
        "the {} title after {}".format("unsaved" if is_unsaved else "saved", action),
        begin,
    )


# Runs `commands`, waits for the scene to read as unsaved, then undoes the
# edit and waits for the scene to read as saved again.
def check_edit_marks_scene(session: EditorSession, action: str, commands: list) -> None:
    begin = session.length()
    for command in commands:
        session.send(command)
    wait_for_scene_title(session, True, action, begin)
    begin = session.length()
    session.send("command editor.undo")
    wait_for_scene_title(session, False, "undoing {}".format(action), begin)


# Edits the saved scene in every way a person can, and checks that each edit
# marks it unsaved, that its undo clears the mark and that a selection never
# sets it. Ends with the scene saved.
def check_unsaved_marker(session: EditorSession, scene_path: str) -> None:
    entities_dump = session.request(
        "dump entities", re.escape(ENTITIES_DUMP_TOKEN), 60, "the scene's entities"
    )
    entity_components = re.findall(
        log_layout.message_then_fields_pattern(
            re.escape(ENTITY_ROW_TOKEN), r'\s+display="([^"]+)"\s+components="([^"]*)"'
        ),
        entities_dump,
    )
    showcase_entity = next(
        display for display, component_names in entity_components if SHOWCASE_COMPONENT in component_names
    )
    placed_entity = next(
        display for display, component_names in entity_components if "TransformComponent" in component_names
    )

    # The dump answers after the selection applied, so a title line the
    # selection caused would be in the log by then.
    begin = session.length()
    session.send("select entity {}".format(showcase_entity))
    session.send("select entity {}".format(placed_entity))
    session.request(
        "dump entities", re.escape(ENTITIES_DUMP_TOKEN), 60, "the list after selecting"
    )
    assert SCENE_TITLE_TOKEN not in session.read_since(begin), (
        "selecting an entity changed the scene's title: {}".format(
            session.read_since(begin)[-600:]
        )
    )

    select_placed_entity = "select entity {}".format(placed_entity)
    check_edit_marks_scene(
        session,
        "an Inspector edit",
        ["edit set {} {} points[1].y 6.5".format(showcase_entity, SHOWCASE_COMPONENT)],
    )
    check_edit_marks_scene(
        session,
        "a gizmo drag",
        [select_placed_entity, "gizmo translate", "gizmo drag x 30 0"],
    )
    # A drag needs the selected element's handle on screen first.
    begin = session.length()
    session.send("tool fixture")
    session.send("select element 0")
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(ELEMENT_HANDLE_TOKEN), r"[^\n]*element=0\s[^\n]*selected=true"
        ),
        30,
        "the selected element's handle",
        begin,
    )
    check_edit_marks_scene(session, "an element tool drag", ["gizmo drag z 0 -40"])
    check_edit_marks_scene(
        session, "a create", ["tool none", "command editor.entity_create"]
    )
    check_edit_marks_scene(
        session, "a delete", [select_placed_entity, "command editor.entity_delete"]
    )
    if win_clipboard is not None:
        begin = session.length()
        session.send("select entity {}".format(showcase_entity))
        session.send("command editor.copy")
        session.wait(
            re.escape(CLIPBOARD_WRITTEN_TOKEN), 30, "the copied entity", begin
        )
        check_edit_marks_scene(session, "a paste", ["command editor.paste"])

    # The save moves to the redone edit, so undoing it leaves the saved state.
    begin = session.length()
    session.send("command editor.redo")
    wait_for_scene_title(session, True, "a redo", begin)
    begin = session.length()
    session.send("scene save {}".format(scene_path))
    wait_for_scene_title(session, False, "the save", begin)
    begin = session.length()
    session.send("command editor.undo")
    wait_for_scene_title(session, True, "undoing past the save", begin)
    begin = session.length()
    session.send("scene save {}".format(scene_path))
    wait_for_scene_title(session, False, "the last save", begin)
    print_ok("every scene edit marked the scene unsaved, and undo and save cleared it")


# Changes the saved scene's file outside the editor, and checks that the editor
# asks about an edit, holds back the save that would lose it, follows a rename
# and reports a delete. Ends with the scene saved under its first path.
def check_scene_file_changes(
    session: EditorSession, scene_path: str, scene_file: Path
) -> None:
    # The host reports the editor's own save too, so by the time an outside edit
    # of the same file is noticed, that report was handled as well.
    begin = session.length()
    session.send("scene save {}".format(scene_path))
    session.wait(re.escape(SCENE_SAVED_TOKEN), 60, "the save before the edits", begin)
    session.wait(
        re.escape("[assets] the file's content is already loaded"),
        30,
        "the host recognizing the editor's own save",
        begin,
    )
    assert "[assets] reimported" not in session.read_since(begin), (
        "the editor's own save was reimported"
    )
    assert SCENE_FILE_CHANGED_TOKEN not in session.read_since(begin), (
        "the editor's own save was reported as a change"
    )

    begin = session.length()
    edited_text = scene_file.read_text(encoding="utf-8") + "\n"
    scene_file.write_text(edited_text, encoding="utf-8", newline="\n")
    session.wait(re.escape(SCENE_FILE_CHANGED_TOKEN), 30, "the edited scene file", begin)
    session.send("key Escape")
    session.wait(re.escape(SCENE_KEPT_TOKEN), 30, "the scene kept open", begin)

    begin = session.length()
    session.send("scene save")
    session.wait(
        "changed outside the editor", 30, "the save that was held back", begin
    )
    assert scene_file.read_text(encoding="utf-8") == edited_text, (
        "the save replaced the edited file without an answer"
    )
    session.send("scene replace")
    session.wait(re.escape(SCENE_SAVED_TOKEN), 60, "the save that replaces", begin)
    assert scene_file.read_text(encoding="utf-8") != edited_text
    print_ok("an outside edit of the open scene asked before the save replaced it")

    moved_file = scene_file.with_name("egui_suite_moved.scene")
    try:
        for source_file, target_file in (
            (scene_file, moved_file),
            (moved_file, scene_file),
        ):
            begin = session.length()
            source_file.rename(target_file)
            session.wait(
                re.escape(SCENE_FILE_MOVED_TOKEN), 30, "the moved scene file", begin
            )
    finally:
        moved_file.unlink(missing_ok=True)
    begin = session.length()
    scene_file.unlink()
    session.wait(re.escape(SCENE_FILE_MISSING_TOKEN), 30, "the deleted file", begin)
    session.send("scene save")
    session.wait(re.escape(SCENE_SAVED_TOKEN), 60, "the scene saved again", begin)
    assert scene_file.is_file(), "the save did not write the deleted scene again"
    print_ok("a renamed scene file was followed and a deleted one was reported")


def step_14_module_panels(session: EditorSession, binary: Path, project: str) -> None:
    # Step 14: module panels. The shell module registers an
    # editor panel of its own; the tab docks, the layout remembers it by panel
    # id, and a panel whose module unloaded reads "module not loaded" rather
    # than calling into an image that is gone. The deliberately slow body
    # proves the budget: a badge on the tab and a warning toast.
    panels = EditorSession(
        "egui", "panels", project=project, test_seconds=240, binary=binary
    )
    # The budget's run is shortened to ten frames: the default 120 is a
    # minute on a software renderer, and the core's unit tests prove it.
    panels.start(
        extra_env={"PILL_TEST_PANEL_SLOW": "1", "PILL_TEST_PANEL_BUDGET_FRAMES": "10"},
        editor_settings={"editor.continuous_redraw": True},
    )
    try:
        panels.wait_for_match(re.escape(EDITOR_WINDOW_CREATED_TOKEN), 120, "panel startup"
        )
        panels.wait_for_match(log_layout.message_then_fields_pattern(re.escape(PANEL_REGISTERED_TOKEN), r'\s+id="shell\.demo"'),
            120,
            "the demo panel registration",
        )
        dump = panels.request(
            "dump panels", re.escape(PANELS_DUMP_TOKEN), 60, "the panel dump"
        )
        row = re.search(
            log_layout.message_then_fields_pattern(re.escape(PANEL_ROW_TOKEN), r'\s+slot=(\d+)\s+id="shell\.demo"\s+source="[^"]+"\s+alive=true'),
            dump,
        )
        assert row is not None, "the demo panel is not registered: {}".format(
            dump[-800:]
        )
        slot = row.group(1)
        # Docking it draws it every frame, which is what the slow body needs to
        # cross the shortened budget.
        begin = panels.length()
        panels.send("panel module:{}".format(slot))
        panels.wait(
            re.escape(PANEL_OVER_BUDGET_TOKEN), 180, "the over-budget panel", begin
        )
        dump = panels.request(
            "dump panels", re.escape(PANELS_DUMP_TOKEN), 60, "the armed panel dump"
        )
        assert re.search(
            log_layout.message_then_fields_pattern(re.escape(PANEL_ROW_TOKEN), r"\s+slot={}\s+.*?slow=true").format(slot),
            dump,
        ), "the panel's budget badge never armed: {}".format(dump[-800:])
        # The toast is drawn from the over-budget notice on a later frame than
        # the warning line, so it is waited for, not read once.
        panels.wait(
            log_layout.message_then_fields_pattern(re.escape(TOAST_TOKEN), r'\s+level="warning"\s+seq=\d+\s+text="Panel .* over its frame budget'),
            60,
            "the over-budget panel's toast",
            begin,
        )
        print_ok("a slow module panel armed its badge and queued a toast")
        # The module unloads: its marker is dropped, and its panel reads so.
        begin = panels.length()
        panels.send("panel unload pill_editor_shell")
        panels.wait(re.escape(PANEL_UNLOADED_TOKEN), 60, "the unload", begin)
        dump = panels.request(
            "dump panels", re.escape(PANELS_DUMP_TOKEN), 60, "the unloaded panel dump"
        )
        assert re.search(
            log_layout.message_then_fields_pattern(re.escape(PANEL_ROW_TOKEN), r"\s+slot={}\s+.*?alive=false").format(slot),
            dump,
        ), "the unloaded panel still reads alive: {}".format(dump[-800:])
        assert "module not loaded" in dump or "Module not loaded" in panels.text(), (
            "the tab did not say the module is gone: {}".format(dump[-800:])
        )
        begin = panels.length()
        panels.send("panel restore pill_editor_shell")
        panels.wait(
            re.escape(PANEL_RESTORED_TOKEN), 60, "the restore", begin
        )
        assert re.search(
            re.escape(PANEL_RESTORED_TOKEN) + r".*?restored=[1-9][0-9]*",
            panels.read_since(begin),
        ), "the restore registered nothing: {}".format(panels.read_since(begin)[-400:])
        dump = panels.request(
            "dump panels", re.escape(PANELS_DUMP_TOKEN), 60, "the restored panel dump"
        )
        assert re.search(
            log_layout.message_then_fields_pattern(re.escape(PANEL_ROW_TOKEN), r"\s+slot={}\s+.*?alive=true").format(slot),
            dump,
        ), "the restored panel did not come back: {}".format(dump[-800:])
        print_ok("a panel outlived its module's unload and came back")

        # Stages 12 and 13: the shell module's other two panels - the Spline
        # Tool, and the windows and modals a panel asks the shell for. The
        # demo panel's confirmation is driven through `panel window`, which
        # reaches the same code its own button does, and answered with Enter.
        dump = panels.request(
            "dump panels", re.escape(PANELS_DUMP_TOKEN), 60, "the spline panel"
        )
        spline = re.search(
            log_layout.message_then_fields_pattern(re.escape(PANEL_ROW_TOKEN), r'\s+slot=(\d+)\s+id="shell\.spline_tool"'),
            dump,
        )
        assert spline is not None, (
            "the Spline Tool did not register: {}".format(dump[-800:])
        )
        spline_slot = spline.group(1)
        panels.send("panel module:{}".format(spline_slot))
        # The tab has to be drawn before its panel has a timing: the dump that
        # reads it is retried until it does, rather than raced.
        def drawn_panel(_text: str):
            dump = panels.request(
                "dump panels", re.escape(PANELS_DUMP_TOKEN), 60, "the drawn spline panel"
            )
            row = re.search(
                log_layout.message_then_fields_pattern(re.escape(PANEL_ROW_TOKEN), r"\s+slot={}\s+.*?passes=(\d+)").format(spline_slot),
                dump,
            )
            return row if row is not None and int(row.group(1)) > 0 else None

        panels.wait_until(
            drawn_panel,
            30,
            "the Spline Tool never drew\n",
            label="the Spline Tool registered and drew",
            # The panel's draw line arrives on its own frame; each attempt asks
            # for a fresh dump, so the poll is the dump's own cadence.
            poll=0.5,
        )

        # A control point is a leaf of the spline's struct array, and
        # a panel row writes it through the panel contract - a queued
        # `SetComponentField`, applied at the frame boundary as a recorded edit. The row
        # itself is a drag value the test channel cannot press, so the write is
        # queued where the row puts it (`panel field`); the row-to-command
        # mapping is the shell crate's `spline_tool` unit tests, and what this
        # proves is the rest of the path: the queue, the recorded step and the
        # undo, on a real entity of a real project.
        dump = panels.request(
            "dump entities", re.escape(ENTITIES_DUMP_TOKEN), 60, "the entities"
        )
        showcase_row = next(
            (
                match
                for match in re.finditer(
                    log_layout.message_then_fields_pattern(re.escape(ENTITY_ROW_TOKEN), r'\s+display="([^"]+)"\s+components="([^"]*)"'),
                    dump,
                )
                if SHOWCASE_COMPONENT in match.group(2)
            ),
            None,
        )
        assert showcase_row is not None, (
            "no entity carries the showcase component: {}".format(dump[-800:])
        )
        showcase_entity = showcase_row.group(1)
        panels.send("select entity {}".format(showcase_entity))
        leaf = "points[1].y"
        before = panels.request(
            "dump field {} {} {}".format(showcase_entity, SHOWCASE_COMPONENT, leaf),
            re.escape(FIELD_TOKEN),
            60,
            "the panel element's value",
        )
        original = re.search(r"value=(?:F32\()?(-?[0-9.]+)", before)
        assert original is not None, (
            "the panel element did not read back: {}".format(before[-600:])
        )
        begin = panels.length()
        panels.send("panel field {} {} 4.5".format(SHOWCASE_COMPONENT, leaf))
        panels.wait(
            re.escape(PANEL_FIELD_QUEUED_TOKEN), 60, "the panel's queued field write", begin
        )
        queued = panels.read_since(begin)
        assert re.search(
            r'component="[^"]*{}"\s+field="{}"\s+value="4\.5"'.format(
                re.escape(SHOWCASE_COMPONENT), re.escape(leaf)
            ),
            queued,
        ), "the panel queued a different write: {}".format(queued[-600:])
        panels.wait(
            log_layout.message_then_fields_pattern(re.escape(HISTORY_PUSH_TOKEN), r'\s+label="set {}[^"]*"').format(re.escape(SHOWCASE_COMPONENT)),
            60,
            "the panel edit recorded a step",
            begin,
        )
        begin = panels.length()
        panels.send(
            "dump field {} {} {}".format(showcase_entity, SHOWCASE_COMPONENT, leaf)
        )
        panels.wait(re.escape(FIELD_TOKEN), 60, "the panel-edited leaf", begin)
        assert "4.5" in panels.read_since(begin), (
            "the panel's write did not apply: {}".format(
                panels.read_since(begin)[-600:]
            )
        )
        begin = panels.length()
        panels.send("command editor.undo")
        panels.wait(re.escape(HISTORY_UNDO_TOKEN), 60, "the panel write's undo", begin)
        begin = panels.length()
        panels.send(
            "dump field {} {} {}".format(showcase_entity, SHOWCASE_COMPONENT, leaf)
        )
        panels.wait(re.escape(FIELD_TOKEN), 60, "the restored panel leaf", begin)
        restored = re.search(r"value=(?:F32\()?(-?[0-9.]+)", panels.read_since(begin))
        assert restored is not None and float(restored.group(1)) == float(
            original.group(1)
        ), "the undo did not restore the panel's element: {}".format(
            panels.read_since(begin)[-600:]
        )
        print_ok("a panel row's control-point write applied and undid")
        # The confirmation lives on the demo panel's tab, so that tab comes to
        # the front first: `panel window` stands in for clicking the panel's
        # own button, and a button is only clickable while its tab is shown.
        panels.send("panel module:{}".format(slot))
        begin = panels.length()
        panels.send("panel window {} demo.confirm".format(slot))
        panels.wait(
            re.escape(PANEL_WINDOW_REQUESTED_TOKEN), 60, "the window request", begin
        )
        panels.wait(
            log_layout.message_then_fields_pattern(re.escape(PANEL_WINDOW_OPENED_TOKEN), r'\s+slot=\d+\s+window="demo\.confirm"'),
            60,
            "the panel window",
            begin,
        )
        dump = panels.request(
            "dump windows", re.escape(WINDOWS_DUMP_TOKEN), 60, "the panel windows"
        )
        assert re.search(r"count=1\b", dump), (
            "the panel window is not on screen: {}".format(dump[-600:])
        )
        assert re.search(
            log_layout.message_then_fields_pattern(re.escape(WINDOW_ROW_TOKEN), r'\s+id="demo\.confirm".*?modal=true'), dump
        ), "the window is not modal: {}".format(dump[-600:])
        begin = panels.length()
        panels.send("key Enter")
        panels.wait(
            log_layout.message_then_fields_pattern(re.escape(PANEL_MODAL_ANSWERED_TOKEN), r'\s+window="[^"]+"\s+accepted=true'),
            60,
            "the modal answer",
            begin,
        )
        panels.wait(
            log_layout.message_then_fields_pattern(re.escape(PANEL_LOG_TOKEN), r'\s+text="demo confirmed"'),
            60,
            "the panel's confirmation",
            begin,
        )
        dump = panels.request(
            "dump windows", re.escape(WINDOWS_DUMP_TOKEN), 60, "the closed window"
        )
        assert re.search(r"count=0\b", dump), (
            "the answered modal is still on screen: {}".format(dump[-600:])
        )
        print_ok("a modal window opened, took Enter and closed")
        # A window dies with its module: open it again, unload the source, and
        # the shell drops it rather than drawing through a dead image.
        begin = panels.length()
        panels.send("panel window {} demo.confirm".format(slot))
        panels.wait(
            log_layout.message_then_fields_pattern(re.escape(PANEL_WINDOW_OPENED_TOKEN), r'\s+slot=\d+\s+window="demo\.confirm"'),
            60,
            "the reopened window",
            begin,
        )
        begin = panels.length()
        panels.send("panel unload pill_editor_shell")
        panels.wait(re.escape(PANEL_UNLOADED_TOKEN), 60, "the second unload", begin)
        dump = panels.request(
            "dump windows", re.escape(WINDOWS_DUMP_TOKEN), 60, "the unloaded windows"
        )
        assert re.search(r"count=0\b", dump), (
            "an unloaded module's window is still on screen: {}".format(dump[-600:])
        )
        begin = panels.length()
        panels.send("panel restore pill_editor_shell")
        panels.wait(
            re.escape(PANEL_RESTORED_TOKEN),
            60,
            "the second restore",
            begin,
        )
        begin = panels.length()
        panels.send("panel window {} demo.confirm".format(slot))
        panels.wait(
            log_layout.message_then_fields_pattern(re.escape(PANEL_WINDOW_OPENED_TOKEN), r'\s+slot=\d+\s+window="demo\.confirm"'),
            60,
            "the re-registered window",
            begin,
        )
        print_ok("a module's window closes on its unload and reopens after")
        begin = panels.length()
        panels.send("key Escape")
        panels.wait(
            log_layout.message_then_fields_pattern(re.escape(PANEL_MODAL_ANSWERED_TOKEN), r'\s+window="[^"]+"\s+accepted=false'),
            60,
            "the dismiss",
            begin,
        )
        print_ok("Escape dismisses a modal")
        # A scene saves, empties and opens again. Save
        # writes the live world to a new `.scene` under the project's asset
        # directory, New replaces it with nothing, and Open brings the same
        # entities back. The window title names the file the whole time.
        scene_path = "scenes/egui_suite.scene"
        scene_file = (MODULES_ROOT / project / "res" / scene_path).resolve()
        scene_file.unlink(missing_ok=True)
        begin = panels.length()
        panels.send("scene save {}".format(scene_path))
        panels.wait(re.escape(SCENE_SAVED_TOKEN), 60, "the scene save", begin)
        saved = re.search(
            log_layout.message_then_fields_pattern(re.escape(SCENE_SAVED_TOKEN), r'\s+path="scenes/egui_suite\.scene"\s+guid=\S+\s+entities=(\d+)'),
            panels.read_since(begin),
        )
        assert saved is not None, "the save did not name the scene it wrote"
        saved_count = int(saved.group(1))
        assert saved_count > 0, "the save wrote no entities"
        assert scene_file.is_file(), "the scene file was not written: {}".format(
            scene_file
        )
        panels.wait(
            log_layout.message_then_fields_pattern(re.escape(SCENE_TITLE_TOKEN), r'\s+title="egui_suite\.scene"'),
            60,
            "the title naming the saved scene",
            begin,
        )
        check_unsaved_marker(panels, scene_path)
        check_scene_file_changes(panels, scene_path, scene_file)
        begin = panels.length()
        panels.send("scene new")
        panels.wait(re.escape(SCENE_NEW_TOKEN), 60, "the new scene", begin)
        removed = re.search(
            log_layout.message_then_fields_pattern(re.escape(SCENE_NEW_TOKEN), r"\s+entities=(\d+)"),
            panels.read_since(begin),
        )
        assert removed is not None and int(removed.group(1)) == saved_count, (
            "the new scene did not empty the world: {}".format(
                (removed.group(0) if removed else "no scene new line")
            )
        )
        begin = panels.length()
        panels.send("scene open {}".format(scene_path))
        panels.wait(re.escape(SCENE_OPENED_TOKEN), 60, "the scene open", begin)
        reopened = re.search(
            log_layout.message_then_fields_pattern(re.escape(SCENE_OPENED_TOKEN), r'\s+path="scenes/egui_suite\.scene"\s+guid=\S+\s+entities=(\d+)')
            + r"\s+components=(\d+)",
            panels.read_since(begin),
        )
        assert reopened is not None, "the open did not name the scene it read"
        assert int(reopened.group(1)) == saved_count, (
            "the scene opened with {} of {} entities".format(
                reopened.group(1), saved_count
            )
        )
        assert int(reopened.group(2)) > 0, "the scene opened with no components"
        panels.wait(
            log_layout.message_then_fields_pattern(re.escape(SCENE_TITLE_TOKEN), r'\s+title="egui_suite\.scene"'),
            60,
            "the title naming the opened scene",
            begin,
        )
        print_ok("a scene saved, emptied and opened with its entities")
        # The scene is a suite artifact: it must not outlive the run that made
        # it, or the next start's asset scan finds it.
        scene_file.unlink(missing_ok=True)
        # Float the tab and leave: the layout writes the panel id beside it.
        panels.send("undock module:{}".format(slot))
        dock = panels.request(
            "dump dock", DOCK_DUMP_PATTERN, 60, "the panel dock"
        )
        surfaces = re.search(DOCK_DUMP_PATTERN, dock)
        assert surfaces and int(surfaces.group(1)) >= 2, dock[-600:]
        assert any(
            "module" in match.group(4)
            for match in re.finditer(DOCK_LEAF_PATTERN, dock)
        ), "the panel tab never reached the dock: {}".format(dock[-600:])
        begin = panels.length()
        panels.send("quit")
        panels.wait(re.escape(QUIT_REQUESTED_TOKEN), 30, "the panel quit", begin)
        panels.wait(re.escape(LAYOUT_SAVED_TOKEN), 30, "the panel layout", begin)
        assert panels.wait_exit(timeout=60) == 0, "the panel editor did not exit 0"
    finally:
        panels.close()

    # The layout remembered the panel by id, not by slot: a second session on
    # the same sandbox opens with the module tab still there.
    panels_restart = EditorSession(
        "egui",
        "panels-restart",
        project=project,
        test_seconds=180,
        binary=binary,
        sandbox=panels.sandbox,
    )
    panels_restart.start(editor_settings={"editor.continuous_redraw": True})
    try:
        panels_restart.wait_for_match(re.escape(EDITOR_SHELL_LOADED_TOKEN),
            120,
            "the panel restart",
        )
        dump = panels_restart.request(
            "dump dock", DOCK_DUMP_PATTERN, 60, "the restored panel dock"
        )
        assert any(
            "module" in match.group(4)
            for match in re.finditer(DOCK_LEAF_PATTERN, dump)
        ), "the module tab did not survive the restart: {}".format(dump[-800:])
        restored = panels_restart.request(
            "dump panels", re.escape(PANELS_DUMP_TOKEN), 60, "the restart's panels"
        )
        assert re.search(
            log_layout.message_then_fields_pattern(re.escape(PANEL_ROW_TOKEN), r'\s+slot=\d+\s+id="shell\.demo"\s+.*?alive=true'),
            restored,
        ), "the restarted editor did not register the panel: {}".format(
            restored[-800:]
        )
        print_ok("the module tab and its panel survived a restart")
        begin = panels_restart.length()
        panels_restart.send("quit")
        panels_restart.wait(re.escape(QUIT_REQUESTED_TOKEN), 30, "the restart's quit", begin)
        assert panels_restart.wait_exit(timeout=60) == 0, "the restarted panel editor did not exit 0"
    finally:
        panels_restart.close()

    # Safe mode: the editor starts against a shell whose source does
    # not compile: it shows the build errors with their `file:line` and a
    # Retry, and once the source is fixed Retry loads the shell - all without
    # restarting the process.
    shell_source = (
        REPOSITORY_ROOT / "modules" / "editor" / "pill_editor_shell" / "src" / "shell.rs"
    )
    shell_text = shell_source.read_bytes().decode("utf-8")
    safe = EditorSession(
        "egui", "safe", project=project, test_seconds=300, binary=binary
    )
    session.edit_source(
        shell_source, shell_text + '\ncompile_error!("egui suite: broken shell");\n'
    )
    # A staged DLL from the good build would load over the broken source and
    # there would be no safe mode to test: remove it so the failed build is the
    # only generation the editor can find. The retry below rebuilds it.
    staged_shell = MODULES_ROOT / "target" / "hot" / "pill_editor_shell.dll"
    staged_shell.unlink(missing_ok=True)
    try:
        safe.start(editor_settings={"editor.continuous_redraw": True})
        try:
            safe.wait_for_match(re.escape(EDITOR_WINDOW_CREATED_TOKEN), 120, "safe-mode startup"
            )
            # The panel is drawn once, and the host's build failing can make it
            # appear before this suite reads `window created` - so the search
            # starts at the log's beginning rather than at a later anchor.
            safe.wait(re.escape(SAFE_MODE_TOKEN), 240, "the safe-mode panel")
            rows_begin = safe.length()
            rows = safe.request(
                "dump problems",
                re.escape(PROBLEMS_DUMP_TOKEN),
                60,
                "the safe-mode problems",
            )
            assert re.search(r"count=[1-9][0-9]*", rows), (
                "safe mode reported no build error: {}".format(rows)
            )
            located = re.search(
                log_layout.message_then_fields_pattern(re.escape(PROBLEM_ROW_TOKEN), r'\s+module="[^"]*"\s+severity="error"\s+file="([^"]+)"\s+line=([1-9][0-9]*)'),
                safe.read_since(rows_begin),
            )
            assert located and located.group(1).endswith("shell.rs"), (
                "the safe-mode panel did not name the shell's source: {}".format(located)
            )
            print_ok("safe mode showed the shell's error with its location")
            # Fix the source, then click the panel's Retry. The button sits
            # below the error rows, so its last reported place is the one to
            # click. Rectangles are in points and `click` takes pixels.
            session.edit_source(shell_source, shell_text)
            button_places = re.findall(
                log_layout.message_then_fields_pattern(re.escape(SAFE_MODE_RETRY_BUTTON_TOKEN), r"\s+x=([\d.]+)\s+y=([\d.]+)\s+width=([\d.]+)\s+height=([\d.]+)"),
                safe.text(),
            )
            assert button_places, "the safe-mode panel reported no Retry button"
            left, top, width, height = (float(coordinate) for coordinate in button_places[-1])
            scale_factor = window_scale_factor(safe)
            retry_begin = safe.length()
            safe.send(
                "click {:.0f} {:.0f}".format(
                    (left + width / 2) * scale_factor, (top + height / 2) * scale_factor
                )
            )
            safe.wait(
                re.escape(SAFE_MODE_RETRY_TOKEN), 60, "the safe-mode retry", retry_begin
            )
            safe.wait(
                re.escape(EDITOR_SHELL_LOADED_TOKEN),
                480,
                "the shell loaded after the retry",
                retry_begin,
            )
            print_ok("Retry loaded the fixed shell without a restart")

            # The retried shell and the renderer now share one process, and the
            # renderer's `rendering` system lives under a reserved owner: a shell
            # generation that took that owner (an owner derived from the loaded
            # extension count aliased the pending shell's) would clear the
            # renderer's system when its own reload retired its generation, and
            # the scene would stop drawing with nothing in the log to say why.
            def rendering_systems() -> list:
                """The systems dump's `rendering` rows."""
                dump = safe.request(
                    "dump systems",
                    re.escape(SYSTEMS_DUMP_TOKEN),
                    60,
                    "the systems after the retry",
                )
                return [
                    match.group(0)
                    for match in re.finditer(SYSTEM_ROW_PATTERN, dump)
                    if 'name="rendering"' in match.group(0)
                ]

            after_retry = rendering_systems()
            assert len(after_retry) == 1, (
                "the renderer registers exactly one `rendering` system: {}".format(
                    after_retry
                )
            )
            assert 'owner="renderer"' in after_retry[0], (
                "the rendering system is not under the reserved renderer owner: "
                + after_retry[0]
            )
            print_ok("the retried shell and the renderer hold separate owners")

            # A shell edit retires the shell's generation. The renderer's system
            # is not that generation's to clear, so it must still be there
            # afterwards, and the editor must keep drawing frames.
            session.edit_source(
                shell_source,
                shell_text + "\n// The safe-mode lane reloads the shell once.\n",
            )
            reload_begin = safe.length()
            safe.wait(
                re.escape(MODULE_RELOAD_COMPLETE_TOKEN),
                600,
                "the shell reloaded after the edit",
                reload_begin,
            )
            after_reload = rendering_systems()
            assert len(after_reload) == 1, (
                "a shell reload cleared or duplicated the renderer's system: "
                "{}".format(after_reload)
            )
            assert 'owner="renderer"' in after_reload[0], after_reload[0]
            safe.wait(
                re.escape(FRAME_HEARTBEAT_TOKEN),
                120,
                "the frame kept running after the shell reload",
                reload_begin,
            )
            print_ok("a shell reload left the renderer's system and the frame alone")
        finally:
            safe.close()
    finally:
        # A failed step must not leave a compile error behind for the next run.
        session.edit_source(shell_source, shell_text)


# Closes the window while the splash shows and checks that the editor leaves.
def step_15_close_during_start(binary: Path, project: str) -> None:
    """The window's close request ends the editor while the project starts.

    The start blocks the event loop, so the request is handled by the splash
    itself. The message is the one the title bar's button, Alt+F4 and the
    taskbar all end in. Windows only: elsewhere the request waits for the start.
    """
    if sys.platform != "win32":
        print_ok("closing during the start is handled on Windows only")
        return
    starting = EditorSession(
        "egui", "close_during_start", project=project, test_seconds=120, binary=binary
    )
    starting.start()
    try:
        starting.wait(re.escape(SPLASH_SHOWN_TOKEN), 60, "the starting splash")
        assert win_windows.close_process_windows(starting.process.pid) > 0, (
            "the starting editor showed no window to close"
        )
        exit_code = starting.wait_exit(30)
        assert exit_code == 0, "the closed start exited with {}".format(exit_code)
        starting.wait(re.escape(START_CANCELLED_TOKEN), 10, "the cancelled start")
        print_ok("closing the window during the start stopped the editor")
    finally:
        starting.close()


# Interrupts a running editor from its terminal and checks that it quits.
def step_16_terminal_interrupt(binary: Path, project: str) -> None:
    """An interrupt takes the ordinary quit: layout saved, exit code 0."""
    interrupted = EditorSession(
        "egui", "terminal_interrupt", project=project, test_seconds=120, binary=binary
    )
    interrupted.start(own_process_group=True)
    try:
        interrupted.wait(
            re.escape(EDITOR_WINDOW_CREATED_TOKEN), 120, "the interrupted session's window"
        )
        interrupted.interrupt()
        exit_code = interrupted.wait_exit(30)
        assert exit_code == 0, "the interrupted editor exited with {}".format(exit_code)
        interrupted.wait(re.escape(EDITOR_INTERRUPTED_TOKEN), 10, "the interrupt")
        interrupted.wait(re.escape(LAYOUT_SAVED_TOKEN), 10, "the saved layout")
        print_ok("the terminal's interrupt quit the editor cleanly")
    finally:
        interrupted.close()


# Closes a running editor's window and checks that it quits like the menu does.
def step_17_window_close(binary: Path, project: str) -> None:
    """The window's close request saves the layout and exits with code 0.

    The message is the one Alt+F4 and the taskbar end in. Windows only: the
    helper that posts it binds Win32.
    """
    if sys.platform != "win32":
        print_ok("SKIP the window's close request: the window helpers need Windows")
        return
    closed = EditorSession(
        "egui", "window_close", project=project, test_seconds=120, binary=binary
    )
    closed.start(editor_settings={"editor.continuous_redraw": True})
    try:
        # A drawn frame means the start is over, so the request reaches the
        # window's own handler and not the start-up splash.
        closed.wait(re.escape(FRAME_HEARTBEAT_TOKEN), 120, "the first drawn frames")
        assert win_windows.close_process_windows(closed.process.pid) > 0, (
            "the running editor showed no window to close"
        )
        exit_code = closed.wait_exit(30)
        assert exit_code == 0, "the closed editor exited with {}".format(exit_code)
        closed.wait(re.escape(LAYOUT_SAVED_TOKEN), 10, "the saved layout")
        print_ok("closing the window saved the layout and quit cleanly")
    finally:
        closed.close()


def step_18_window_placement(binary: Path, project: str) -> None:
    """The window reopens where it was closed, and maximized when it was.

    Four runs share one sandbox. The last two are maximized, so a restored
    rectangle that grew by the system frame on each run would show here.
    Windows only: the helpers that move the window bind Win32.
    """
    if sys.platform != "win32":
        print_ok("SKIP the window's placement: the window helpers need Windows")
        return
    sandbox = None

    # Starts an editor on the shared sandbox, hands its process id to
    # `check_window` once frames are drawn, and closes it.
    def run_editor(label: str, check_window) -> None:
        nonlocal sandbox
        editor = EditorSession(
            "egui",
            "window_placement_" + label,
            project=project,
            test_seconds=120,
            binary=binary,
            sandbox=sandbox,
        )
        sandbox = editor.sandbox
        editor.start(editor_settings={"editor.continuous_redraw": True})
        try:
            # Without the system frame the outer rectangle is the visible one.
            editor.wait(
                re.escape(SYSTEM_FRAME_REMOVED_TOKEN), 120, "the editor's own frame"
            )
            check_window(editor.process.pid)
            assert win_windows.close_process_windows(editor.process.pid) > 0
            exit_code = editor.wait_exit(30)
            assert exit_code == 0, "the editor exited with {}".format(exit_code)
        finally:
            editor.close()

    placed_rectangle = None

    # Gives the window another place and the smallest size the editor allows,
    # which is three quarters of the default one.
    def place_window(process_id: int) -> None:
        nonlocal placed_rectangle
        left, top, width, height = win_windows.read_window_rectangle(process_id)
        placed_rectangle = (left + 37, top + 23, width * 3 // 4, height * 3 // 4)
        win_windows.move_window(process_id, placed_rectangle)
        rectangle = win_windows.read_window_rectangle(process_id)
        assert rectangle == placed_rectangle, (
            "the window moved to {} instead of {}".format(rectangle, placed_rectangle)
        )

    # Expects the saved rectangle, then maximizes the window.
    def check_and_maximize(process_id: int) -> None:
        rectangle = win_windows.read_window_rectangle(process_id)
        assert rectangle == placed_rectangle, (
            "the window reopened at {} instead of {}".format(
                rectangle, placed_rectangle
            )
        )
        win_windows.maximize_window(process_id)

    # Expects a maximized window and leaves it so.
    def check_maximized(process_id: int) -> None:
        assert win_windows.is_window_maximized(process_id), (
            "the window did not reopen maximized"
        )

    # Expects a maximized window that returns to the saved rectangle.
    def check_restored(process_id: int) -> None:
        check_maximized(process_id)
        win_windows.restore_window(process_id)
        rectangle = win_windows.read_window_rectangle(process_id)
        assert rectangle == placed_rectangle, (
            "the restored window is at {} instead of {}".format(
                rectangle, placed_rectangle
            )
        )

    run_editor("place", place_window)
    run_editor("reopen", check_and_maximize)
    run_editor("maximized", check_maximized)
    run_editor("restored", check_restored)
    print_ok("the window reopened at its saved place, also when maximized")
