"""
Shared code for the devops tooling.

REQUIREMENTS: Python 3.8+ (standard library only).

DESCRIPTION
    Everything the devops scripts have in common. Nothing here executes a
    measurement or asserts anything; it is the layer they all import.

      * `paths`         - devops/repository layout resolution, plus
                          `ensure_devops_on_path()` which every standalone
                          script calls before importing this package.
      * `projects`      - the projects the scripts drive, the files inside
                          them the scripts read or edit, and the project-path
                          resolver.
      * `environment`   - process queries and timestamps.
      * `build`         - the `pill.py build` launcher: one shipping or
                          embedded device build.
      * `cli`           - the `pill.py` command line behind `devops/tools/pill.py`.
      * `command_steps` - the printed steps of a command `--print-command`
                          shows.
      * `console`       - the leaf colour palettes and byte-size formatter.
      * `editor_log_tokens` - the editor driver's log constants.
      * `editor_session` - one editor run for a suite: the per-run sandbox,
                          the launch environment and the character-anchored
                          waits.
      * `log_layout`    - the one grammar of a rendered log line.
      * `project_settings` - the one reader of a project's
                          `project_settings.yaml` and its local override.
      * `run`           - the `pill.py run` launcher: one development run.
      * `scenario`      - the shared scenario runner those suites run their
                          tables on: edit, wait, assert, restore.
      * `settings_tool` - how a script reaches the Rust settings resolver.
      * `suite_common`  - host process plumbing: log tokens, the output
                          monitor, atomic source edits, backup/restore.
      * `targets`       - the build-target spelling (`<frontend>[.<name>]`).
      * `test_report`   - the pass/fail/skip tally, the summary block and the
                          size reports.
      * `web`           - the browser build (`pill.py run --web`) and the web
                          build's layout.
      * `win_clipboard` - the editor suite's side of the Windows clipboard.
      * `workspace_graph` - the Cargo-manifest reader, extension discovery and
                          `[package.metadata.pill]` tags.

    Nothing in this package imports a module from `devops/tools`: the tools
    import `core`, never the other way round.

    A standalone script reaches this package with:

        from pathlib import Path
        import sys
        sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
        from core.paths import ensure_devops_on_path

--- SCRIPT ---
"""
