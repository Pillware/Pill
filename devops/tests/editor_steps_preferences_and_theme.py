"""The editor suite's preferences and theme steps.

Moved verbatim from `test_editor_egui.py`; the tools it reads through come
from `editor_step_support`, the log vocabulary from `editor_log_tokens`.
"""

import re

import yaml

from core.projects import THEMED_PROJECT_FONT
from core import log_layout
from core.editor_log_tokens import (
    CAMERA_SMOOTHING_TOKEN,
    CAMERA_SPEEDS_TOKEN,
    EDITOR_THEME_APPLIED_TOKEN,
    EDITOR_THEME_LEGACY_TOKEN,
    EDITOR_THEME_REFUSED_TOKEN,
    EDITOR_THEME_RESOLVED_TOKEN,
    EDITOR_TOKENS_DUMP_TOKEN,
    EGUI_ROWS_TOKEN,
    ENGINE_COMMANDS_APPLIED_TOKEN,
    GIZMO_ANCHOR_TOKEN,
    GIZMO_DRAG_ENDED_TOKEN,
    GIZMO_DRAG_PRESS_TOKEN,
    GIZMO_DRAG_RELEASED_TOKEN,
    GIZMO_DRAG_STARTED_TOKEN,
    GIZMO_PREFERENCES_WRITTEN_TOKEN,
    GIZMO_SCALE_TOKEN,
    HISTORY_TRIMMED_TOKEN,
    PREFERENCES_APPLIED_TOKEN,
    PREFERENCES_DUMP_TOKEN,
    PREFERENCES_SAVED_TOKEN,
    PREFERENCE_EDIT_QUEUED_TOKEN,
    PREFERENCE_PREVIEW_QUEUED_TOKEN,
    PREFERENCE_PREVIEW_TOKEN,
)
from editor_step_areas import StepArea, StepContext
from editor_step_support import (
    print_ok,
    StepState,
    assert_theme,
    dump_theme,
    occurrence_count,
    wait_applied,
    wait_for_entity_count,
    write_editor_theme,
    write_theme_file,
)

# The editor's default `editor.gizmo_scale`, the value the handles are drawn at
# before a step changes it (`pill_editor_core::preferences::GIZMO_SCALE_DEFAULT`).
GIZMO_SCALE_DEFAULT = 0.8


def run_preferences_and_theme_steps(state: StepState) -> None:
    """The steps through: the theme layers merge in order, live, and refuse individually."""
    session = state.session

    wait_applied(session, state.applied_before, "delete undo applied")
    wait_for_entity_count(session, state.count_before + 1, "the undo restored the entity")
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(EGUI_ROWS_TOKEN), r'[^\n]*detail="(?!-)[^"]+"'),
        60,
        "the selection came back with the restore",
        state.begin,
    )
    print_ok("entity create, delete and undo round-trip")

    # Step 4d: the Preferences tab - the file's rows through
    # the scripted channel, the live halves the reader applies (the
    # history limits and the snapping steps), and the per-project gizmo
    # entry the tool choices persist.
    preferences_path = session.sandbox / "RustHybridEcs" / "preferences.yaml"

    def wait_preference_value(key: str, expected: str, label: str) -> None:
        """Waits until the preferences document's dotted `key` shows `expected`."""

        def probe(_text: str):
            if not preferences_path.is_file():
                return None
            current = yaml.safe_load(preferences_path.read_text(encoding="utf-8"))
            for segment in key.split("."):
                current = current.get(segment) if isinstance(current, dict) else None
                if current is None:
                    break
            return True if current is not None and str(current) == expected else None

        session.wait_until(
            probe,
            30,
            f"{label}: {key} is not {expected!r} in {preferences_path}\n",
            label=label,
            # Poll until the save lands on disk.
            poll=0.2,
        )

    # The seed proves the startup read: the live reader applied its cap
    # and the tab's view carries its rows.
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(PREFERENCES_APPLIED_TOKEN), r"[^\n]*step_cap=400\s"),
        30,
        "the seeded step cap applied",
    )
    begin = session.length()
    session.send("dump preferences")
    session.wait(re.escape(PREFERENCES_DUMP_TOKEN), 30, "preferences dumped", begin)
    dump = session.read_since(begin)
    assert re.search(r'snapping_translation="0\.25"', dump), dump[-600:]
    assert re.search(r'history_step_cap="400"', dump), dump[-600:]
    assert re.search(r'project="scene"', dump), dump[-600:]
    print_ok("the seeded preferences reached the tab's view")

    # The defaults: a 29-point gizmo icon and a 3.0 fly-speed multiplier.
    assert re.search(r'gizmo_icon_size="29"', dump), dump[-600:]
    assert re.search(r'fly_speed="3"', dump), dump[-600:]
    print_ok("the default gizmo icon size is 29 and the default fly speed is 3")

    # A live preview reaches the running editor at once without writing the
    # file, and when the preview stops arriving the reader goes back to the
    # file's value with no preferences saved line.
    saved_before_preview = occurrence_count(session, re.escape(PREFERENCES_SAVED_TOKEN))
    begin = session.length()
    session.send("preview preference editor.gizmo_scale 2")
    session.wait(
        re.escape(PREFERENCE_PREVIEW_QUEUED_TOKEN), 30, "the preview queued", begin
    )
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(PREFERENCE_PREVIEW_TOKEN), r"\s+keys=1\s"),
        30,
        "the preview applied",
        begin,
    )
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(GIZMO_SCALE_TOKEN), r"\s+scale=2\.0\s"),
        30,
        "the gizmo scale previewed",
        begin,
    )
    previewed_file = yaml.safe_load(preferences_path.read_text(encoding="utf-8")) or {}
    assert (previewed_file.get("editor") or {}).get("gizmo_scale") != 2, (
        "a preview wrote editor.gizmo_scale to the file: {}".format(previewed_file)
    )
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(GIZMO_SCALE_TOKEN), r"\s+scale=0\.8"),
        30,
        "the preview dropped back to the file value",
        begin,
    )
    assert (
        occurrence_count(session, re.escape(PREFERENCES_SAVED_TOKEN))
        == saved_before_preview
    ), "a preview produced a preferences saved line"
    print_ok("a live preview applied without writing the file and then dropped back")

    # One row through the scripted save: the file, the tab's view and
    # the live reader all follow.
    begin = session.length()
    applied_before = occurrence_count(session, re.escape(ENGINE_COMMANDS_APPLIED_TOKEN))
    session.send("edit preference snapping_steps.rotation_degrees 7.5")
    session.wait(
        re.escape(PREFERENCE_EDIT_QUEUED_TOKEN), 30, "the preference edit queued", begin
    )
    session.wait(re.escape(PREFERENCES_SAVED_TOKEN), 30, "the preferences saved", begin)
    wait_applied(session, applied_before, "the preference row applied")
    wait_preference_value(
        "snapping_steps.rotation_degrees", "7.5", "the file carries the saved row"
    )
    session.wait(
        re.escape(PREFERENCES_APPLIED_TOKEN), 30, "the live reader reapplied", begin
    )
    begin = session.length()
    session.send("dump preferences")
    session.wait(re.escape(PREFERENCES_DUMP_TOKEN), 30, "preferences dumped again", begin)
    assert re.search(
        r'snapping_rotation_degrees="7\.5"', session.read_since(begin)
    ), session.read_since(begin)[-600:]
    print_ok("a saved row reaches the file, the view and the reader")

    # The project's remembered entry persists with a tool change; the
    # saved translate step then steers the gizmo, so a snapped drag
    # moves by a multiple of it.
    begin = session.length()
    session.send("command editor.tool_translate")
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(GIZMO_PREFERENCES_WRITTEN_TOKEN), r'\s+project="scene"'),
        30,
        "the tool choice persisted",
        begin,
    )
    wait_preference_value(
        "gizmo.projects.scene.mode",
        "translate",
        "the project entry carries the tool choice",
    )
    begin = session.length()
    session.send("edit preference snapping_steps.translation 0.3")
    session.wait(re.escape(PREFERENCES_SAVED_TOKEN), 30, "the translate step saved", begin)
    wait_preference_value(
        "snapping_steps.translation", "0.3", "the file carries the translate step"
    )
    session.wait(
        re.escape(PREFERENCES_APPLIED_TOKEN), 30, "the reader reapplied the step", begin
    )
    begin = session.length()
    session.send("command editor.tool_snap_toggle")
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(GIZMO_ANCHOR_TOKEN), r"[^\n]*snapped=true"),
        60,
        "snapping switched on",
        begin,
    )
    session.wait(
        re.escape(GIZMO_PREFERENCES_WRITTEN_TOKEN), 30, "the snap toggle persisted", begin
    )
    begin = session.length()
    session.send("gizmo drag x 30 0")
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(GIZMO_DRAG_STARTED_TOKEN), r'[^\n]*mode="translate"\s+axis="x"'),
        60,
        "the snapped drag started",
        begin,
    )
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(GIZMO_DRAG_ENDED_TOKEN), r'[^\n]*mode="translate"\s+axis="x"[^\n]*value=\[([-\d.eE+]+),'),
        60,
        "the snapped drag ended",
        begin,
    )
    match = re.search(r"value=\[([-\d.eE+]+),", session.read_since(begin))
    snapped_delta = float(match.group(1))
    ratio = snapped_delta / 0.3
    assert abs(ratio - round(ratio)) < 0.01, (
        f"the snapped drag moved {snapped_delta}, not a multiple of 0.3"
    )
    print_ok(f"the snapped drag moved x by {snapped_delta} (a multiple of 0.3)")
    begin = session.length()
    session.send("command editor.tool_snap_toggle")
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(GIZMO_ANCHOR_TOKEN), r"[^\n]*snapped=false"),
        60,
        "snapping switched off",
        begin,
    )

    # The gizmo's scale: the preference resizes the handles on the next
    # frame, the anchor log reports the world length they were built at, and
    # a press still grabs the X handle at the new size.
    length_field = r"[^\n]*\blength=([-\d.eE+]+)"
    anchors_before = re.findall(
        log_layout.message_then_fields_pattern(re.escape(GIZMO_ANCHOR_TOKEN), length_field),
        session.text(),
    )
    assert anchors_before, "no gizmo anchor reported the handles' length"
    base_length = float(anchors_before[-1])
    begin = session.length()
    session.send("edit preference editor.gizmo_scale 2")
    session.wait(re.escape(PREFERENCES_SAVED_TOKEN), 30, "the gizmo scale saved", begin)
    wait_preference_value("editor.gizmo_scale", "2", "the file carries the gizmo scale")
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(GIZMO_SCALE_TOKEN), r"\s+scale=2\.0\s"),
        30,
        "the gizmo scale applied",
        begin,
    )
    anchor_begin = session.length()
    session.send("dump preferences")
    session.wait(re.escape(PREFERENCES_DUMP_TOKEN), 30, "preferences dumped for the scale", begin)
    assert re.search(r'gizmo_scale="2"', session.read_since(begin)), (
        "the tab's view does not carry the gizmo scale: " + session.read_since(begin)[-600:]
    )
    scaled_anchor = log_layout.message_then_fields_pattern(
        re.escape(GIZMO_ANCHOR_TOKEN), length_field
    )
    session.wait(scaled_anchor, 60, "the handles rebuilt at the scaled length", anchor_begin)
    scaled_length = float(re.search(scaled_anchor, session.read_since(anchor_begin)).group(1))
    # The base length was drawn at the default scale, so a scale of 2 grows
    # it by 2 over that default.
    expected_length = base_length * 2.0 / GIZMO_SCALE_DEFAULT
    assert abs(scaled_length - expected_length) <= expected_length * 0.01, (
        f"the gizmo handle length went {base_length} -> {scaled_length}, not {expected_length}"
    )
    print_ok(
        f"the gizmo scale grew the handle length {base_length:.3f} -> {scaled_length:.3f}"
    )
    press_begin = session.length()
    session.send("gizmo press x")
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(GIZMO_DRAG_PRESS_TOKEN), r'\s+axis="x"\s+x=([-\d.]+)\s+y=([-\d.]+)'
        ),
        30,
        "the scaled X handle was pressed",
        press_begin,
    )
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(GIZMO_DRAG_STARTED_TOKEN), r'\s+mode="translate"\s+axis="x"'
        ),
        60,
        "the drag started on the scaled handle",
        press_begin,
    )
    session.send("gizmo release")
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(GIZMO_DRAG_RELEASED_TOKEN), r'\s+mode="translate"\s+axis="x"'
        ),
        60,
        "the scaled press released",
        press_begin,
    )
    print_ok("a press still grabs the X handle at the scaled size")
    restore_begin = session.length()
    session.send(f"edit preference editor.gizmo_scale {GIZMO_SCALE_DEFAULT}")
    session.wait(
        log_layout.message_then_fields_pattern(
            re.escape(GIZMO_SCALE_TOKEN), r"\s+scale=" + re.escape(str(GIZMO_SCALE_DEFAULT))
        ),
        30,
        "the gizmo scale restored",
        restore_begin,
    )

    # The gesture speeds: each key changes its own multiplier only.
    default_speeds = {"pan": "0.9", "rotation": "0.7", "zoom": "0.6"}
    for speed_key, changed_speed in (
        ("editor.pan_speed", "pan"),
        ("editor.rotate_speed", "rotation"),
        ("editor.zoom_speed", "zoom"),
    ):
        for speed_text in ("2", default_speeds[changed_speed]):
            expected_speeds = {**default_speeds, changed_speed: speed_text}
            expected_speed_fields = "".join(
                r'\s+{}_speed="?{}"?(?=\s)'.format(motion, re.escape(expected_speed))
                for motion, expected_speed in expected_speeds.items()
            )
            begin = session.length()
            session.send(f"edit preference {speed_key} {speed_text}")
            session.wait(
                log_layout.message_then_fields_pattern(
                    re.escape(CAMERA_SPEEDS_TOKEN), expected_speed_fields
                ),
                30,
                f"{speed_key} {speed_text} reached the cameras",
                begin,
            )
    print_ok("the pan, rotate and zoom speeds apply live")

    # The camera smoothing: a motion's own time reaches the editor alone, and
    # the switch turns every motion off whatever its time says.
    for key, stored_text, expected_fields in (
        (
            "editor.pan_smoothing_milliseconds",
            "200",
            r"\s+pan_milliseconds=200\s+flight_milliseconds=64\s+rotation_milliseconds=20\s+zoom_milliseconds=32\s",
        ),
        (
            "editor.camera_smoothing",
            "false",
            r"\s+pan_milliseconds=0\s+flight_milliseconds=0\s+rotation_milliseconds=0\s+zoom_milliseconds=0\s",
        ),
        (
            "editor.camera_smoothing",
            "true",
            r"\s+pan_milliseconds=200\s+flight_milliseconds=64\s",
        ),
        (
            "editor.pan_smoothing_milliseconds",
            "24",
            r"\s+pan_milliseconds=24\s+flight_milliseconds=64\s",
        ),
    ):
        begin = session.length()
        session.send(f"edit preference {key} {stored_text}")
        session.wait(
            log_layout.message_then_fields_pattern(
                re.escape(CAMERA_SMOOTHING_TOKEN), expected_fields
            ),
            30,
            f"{key} {stored_text} reached the cameras",
            begin,
        )
    print_ok("the camera smoothing times and the switch apply live")

    # The history limits are the file's other live half: a tiny cap
    # trims at once, and the restored cap stops the trimming - the
    # later steps' undo needs a working history.
    begin = session.length()
    session.send("edit preference history_step_cap 2")
    session.wait(re.escape(PREFERENCES_SAVED_TOKEN), 30, "the tiny cap saved", begin)
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(PREFERENCES_APPLIED_TOKEN), r"[^\n]*step_cap=2\s"),
        30,
        "the tiny cap applied",
        begin,
    )
    session.wait(re.escape(HISTORY_TRIMMED_TOKEN), 30, "the history trimmed", begin)
    begin = session.length()
    session.send("edit preference history_step_cap 500")
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(PREFERENCES_APPLIED_TOKEN), r"[^\n]*step_cap=500\s"),
        30,
        "the cap restored",
        begin,
    )
    print_ok("the history limits applied and trimmed live")

    # The project section: a tool choice persists under the project's
    # name, in the file and in the tab's view.
    begin = session.length()
    session.send("command editor.tool_rotate")
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(GIZMO_PREFERENCES_WRITTEN_TOKEN), r'\s+project="scene"'),
        30,
        "the second tool choice persisted",
        begin,
    )
    wait_preference_value(
        "gizmo.projects.scene.mode", "rotate", "the project entry followed"
    )
    wait_preference_value("gizmo.mode", "rotate", "the last-used mode followed")
    begin = session.length()
    session.send("dump preferences")
    session.wait(re.escape(PREFERENCES_DUMP_TOKEN), 30, "preferences dumped once more", begin)
    assert re.search(
        r"remembered=true[^\n]*mode=Some\(Rotate\)", session.read_since(begin)
    ), session.read_since(begin)[-600:]
    print_ok("the project's remembered tool round-trips")

    # Step 4d2: the editor's theme layers. Three layers
    # sit over the code default - the user's file, named by the `theme`
    # preference and read from the state directory, and the project's file
    # under `res/editor/`, named by the settings' `editor.theme` - and the
    # project wins where both name the same item. Every step goes through
    # the files a person would edit; `dump theme` reports the merge the
    # shell installs.

    # 1. The user's file: an accent and a panel fill over the code default,
    # one colour of the editor's own section and the gap inside a tab title.
    # The gap widens only the tab buttons, so the rest of the area's
    # rectangles stay where they are.
    user_theme_path = session.sandbox / "RustHybridEcs" / "theme_user.theme"
    user_theme_path.write_text(
        yaml.safe_dump(
            {
                "palette": {"accent": "#ff488c", "panel": "#101820"},
                "editor": {
                    "palette": {"line_hover": "#123456"},
                    "panel_title": {"icon_gap": 7.0},
                },
            },
            sort_keys=False,
            default_flow_style=False,
        ),
        encoding="utf-8",
    )
    begin = session.length()
    session.send("edit preference theme theme_user.theme")
    session.wait(re.escape(PREFERENCES_SAVED_TOKEN), 30, "the theme row saved", begin)
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(EDITOR_THEME_RESOLVED_TOKEN), r"\s+layers=code,user\s+generation=\d+"),
        60,
        "the user layer merged",
        begin,
    )
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(EDITOR_THEME_APPLIED_TOKEN), r"\s+layers=code,user\s+user=\S*theme_user\.theme"),
        60,
        "the shell installed the user layer",
        begin,
    )
    user_generation = assert_theme(
        dump_theme(session, "the user layer dumped"),
        "code,user",
        "#ff488c",
        "#101820",
        "the user file's accent and panel fill applied",
    )
    editor_tokens_text = session.request(
        "dump theme",
        re.escape(EDITOR_TOKENS_DUMP_TOKEN) + r"[^\n]*line_hover=#123456",
        30,
        "the user file's editor colour applied",
    )
    # The user file leaves the row height alone, so the code default's shows.
    assert "row_height=31" in editor_tokens_text, editor_tokens_text
    print_ok("the user file's editor colour applied")
    # The shell lays its tab titles out from the record it installed, so the
    # installed gap is the one the next frame's titles use.
    assert re.search(r"\binstalled_panel_title_icon_gap=7\b", editor_tokens_text), editor_tokens_text
    print_ok("the user file's tab title gap installed live")

    # 2. The project's own file names only the accent: it wins over the
    # user's accent and leaves the user's panel fill alone.
    write_theme_file(
        state.theme_root / "editor.theme",
        "000000000000000000000000000000b1",
        {"palette": {"accent": "#33d17a"}},
    )
    begin = session.length()
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(EDITOR_THEME_RESOLVED_TOKEN), r"\s+layers=code,user,project\s+generation=\d+"),
        60,
        "the project layer merged",
        begin,
    )
    project_generation = assert_theme(
        dump_theme(session, "the project layer dumped"),
        "code,user,project",
        "#33d17a",
        "#101820",
        "the project's accent won and the user's panel fill stayed",
    )
    assert project_generation > user_generation, (
        "the project layer did not raise the generation: {}".format(
            (user_generation, project_generation)
        )
    )

    # 3. Editing the project's file reaches the editor: the store
    # reimports it and the merge runs again.
    write_theme_file(
        state.theme_root / "editor.theme",
        "000000000000000000000000000000b1",
        {"palette": {"accent": "#0aa1ff"}},
    )
    begin = session.length()
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(EDITOR_THEME_RESOLVED_TOKEN), r"\s+layers=code,user,project\s+generation=\d+"),
        60,
        "the edited project layer merged",
        begin,
    )
    edited_generation = assert_theme(
        dump_theme(session, "the edited project layer dumped"),
        "code,user,project",
        "#0aa1ff",
        "#101820",
        "an edited project theme re-applied",
    )
    assert edited_generation > project_generation, (
        "the edited project file did not raise the generation: {}".format(
            (project_generation, edited_generation)
        )
    )

    # 4. The settings' `editor.theme` points the project layer at another file
    # without a restart.
    write_theme_file(
        state.theme_root / "alt.theme",
        "000000000000000000000000000000b2",
        {"palette": {"accent": "#d17a33"}},
    )
    write_editor_theme(state.project_settings_path, "editor/alt.theme")
    begin = session.length()
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(EDITOR_THEME_RESOLVED_TOKEN), r"\s+layers=code,user,project\s+generation=\d+"),
        60,
        "the named project layer merged",
        begin,
    )
    switched = dump_theme(session, "the named project layer dumped")
    assert "project=editor/alt.theme" in switched, switched
    switched_generation = assert_theme(
        switched,
        "code,user,project",
        "#d17a33",
        "#101820",
        "the settings file switched the project layer live",
    )
    assert switched_generation > edited_generation, (
        "the switched layer did not raise the generation: {}".format(
            (edited_generation, switched_generation)
        )
    )

    # 5. A path outside `editor/` is refused with the rule, and the
    # remaining layers still apply.
    write_editor_theme(state.project_settings_path, "ui/x.theme")
    begin = session.length()
    session.wait(
        re.escape(EDITOR_THEME_REFUSED_TOKEN)
        + r"project: [^\n]*must be under `editor/`",
        60,
        "the out-of-scope theme refused with the rule",
        begin,
    )
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(EDITOR_THEME_RESOLVED_TOKEN), r"\s+layers=code,user\s+generation=\d+"),
        60,
        "the refused project layer skipped",
        begin,
    )
    refused = dump_theme(session, "the refused project layer dumped")
    assert "project=none" in refused, refused
    assert_theme(
        refused,
        "code,user",
        "#ff488c",
        "#101820",
        "a refused project layer left the user's layer in force",
    )

    # 6. A name an earlier build understood names no file: it is reported
    # once, and the project layer still applies.
    write_editor_theme(state.project_settings_path, None)
    begin = session.length()
    session.send("edit preference theme dark")
    session.wait(
        re.escape(EDITOR_THEME_LEGACY_TOKEN)
        + r" 'dark' is not a file; no user layer",
        60,
        "the legacy theme name reported",
        begin,
    )
    session.wait(
        log_layout.message_then_fields_pattern(re.escape(EDITOR_THEME_RESOLVED_TOKEN), r"\s+layers=code,project\s+generation=\d+"),
        60,
        "the project layer alone applied",
        begin,
    )
    assert_theme(
        dump_theme(session, "the legacy name dumped"),
        "code,project",
        "#0aa1ff",
        "#1a1a1d",
        "a legacy theme name left the project layer alone",
    )

    # 7. A user file the merge refuses is named with its item, and the
    # project layer still applies: one broken file costs only itself.
    broken_path = session.sandbox / "RustHybridEcs" / "broken.theme"
    broken_path.write_text(
        "palette:\n  accent: not-a-colour\n", encoding="utf-8"
    )
    begin = session.length()
    session.send("edit preference theme broken.theme")
    session.wait(
        re.escape(EDITOR_THEME_REFUSED_TOKEN)
        + r"user: [^\n]*palette\.accent",
        60,
        "the broken user layer refused with its item",
        begin,
    )
    assert_theme(
        dump_theme(session, "the broken user layer dumped"),
        "code,project",
        "#0aa1ff",
        "#1a1a1d",
        "a refused user layer left the project's layer in force",
    )
    print_ok("the theme layers merge in order, live, and refuse individually")

    # 8. The project layer's font. A `.ttf` under
    # `res/editor/` loads through the project's asset store and installs
    # ahead of the editor's own families; a path that ships nothing is
    # refused by name and leaves that family to the built-ins.
    font_directory = state.theme_root / "fonts"
    font_directory.mkdir(parents=True, exist_ok=True)
    (font_directory / "Silkscreen-Regular.ttf").write_bytes(
        THEMED_PROJECT_FONT.read_bytes()
    )

    state.applied_before = applied_before
    state.begin = begin


def _area_entry(context: "StepContext") -> None:
    """Runs this area against the run's shared state."""
    run_preferences_and_theme_steps(context.state)


AREA = StepArea(
    name="preferences_and_theme",
    order=8,
    run=_area_entry,
    needs=("count_before",),
    provides=(),
)
