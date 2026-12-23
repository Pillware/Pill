//! The menu bar: the menus built from the command rows, and the actions they run.
//!
//! # Responsibilities
//!
//! - The bar's menus and their items, drawn from the shell's mark and the frame's menu model.
//! - The actions a menu item runs (`File > Quit Editor`, the Window tab rows,
//!   the gizmo rows), all through [`run_menu_action`], which the command
//!   palette also calls.
//! - The About window the Help menu opens.
//!
//! The globs below are absolute paths, so a patch crate resolves them too.

// Current crate
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
use pill_editor_shell::shell::*;

// =============================================================================
// Constants
// =============================================================================

/// The gap between two menu titles in the bar, in points.
pub const MENU_TITLE_GAP: f32 = 2.0;

/// The gap between two play-toolbar buttons, in points.
pub const PLAY_BUTTON_GAP: f32 = 4.0;

/// How far below the window's top the play toolbar sits, in points. The bar is
/// [`menubar::MENU_BAR_HEIGHT`] tall and the toolbar is centred in it.
pub const PLAY_TOOLBAR_TOP: f32 = 4.0;

/// How far the lit band reaches past the play controls on each side, in points,
/// so the group sits in a block of the strip rather than in an exact outline.
pub const PLAY_BAND_PADDING: f32 = 8.0;

// =============================================================================
// Free Functions
// =============================================================================

/// Draws the menu bar above the dock: the pill mark, then Unity's six titles.
///
/// The bar is a top panel drawn before the dock, so the dock and every viewport
/// rectangle the frame reports start below it. Each title's rectangle is
/// logged once per placement, and an open menu's entries log theirs the same
/// way, so a suite can click a menu row without knowing the font or the theme
/// metrics.
///
/// Public because a hot patch of [`run_frame`] calls it through the package
/// path, like every other function a patch can reach.
pub fn menu_bar(
    ui: &mut egui::Ui,
    session: &mut MenubarSession,
    mark: &egui::TextureHandle,
    viewer: &mut EditorTabViewer<'_>,
) {
    let style = ui.ctx().global_style();
    let mark_tint = style.visuals.text_color();
    egui::Panel::top("pill_editor_shell.menu_bar")
        .exact_size(menubar::MENU_BAR_HEIGHT)
        .frame(
            egui::Frame::side_top_panel(style.as_ref()).inner_margin(egui::Margin::symmetric(0, 4)),
        )
        .show(ui, |ui| {
            // Step 1: Log the strip's rectangle when it moved.
            let bar_rect = ui.max_rect();
            let mut open_menu: Option<menubar::Menu> = None;
            if session.geometry.remember_exact(MenubarSlot::Bar, bar_rect) {
                pill_core::debug!(
                    target: telemetry_target::EDITOR,
                    x = bar_rect.min.x,
                    y = bar_rect.min.y,
                    width = bar_rect.width(),
                    height = bar_rect.height(),
                    "menu bar rect"
                );
            }
            // Step 2: Draw the mark and the titles, logging each title's
            // rectangle when it moved.
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                // Unity's strip: plain labels at rest, a wash under the
                // pointer or the open menu - not resting buttons.
                ui.visuals_mut().widgets.inactive.weak_bg_fill = egui::Color32::TRANSPARENT;
                ui.add_space(menubar::MENU_MARK_LEFT);
                let mark_size = egui::vec2(menubar::MENU_MARK_SIDE, menubar::MENU_MARK_SIDE);
                ui.add(egui::Image::new((mark.id(), mark_size)).tint(mark_tint));
                ui.add_space(menubar::MENU_MARK_GAP);
                for (index, menu) in menubar::Menu::ALL.iter().enumerate() {
                    if index > 0 {
                        ui.add_space(MENU_TITLE_GAP);
                    }
                    let title_button = ui.menu_button(menu.title(), |ui| {
                        menu_body(ui, *menu, session, viewer);
                    });
                    if title_button.inner.is_some() {
                        open_menu = Some(*menu);
                    }
                    let title_response = title_button.response;
                    if session
                        .geometry
                        .remember_exact(MenubarSlot::Title(index), title_response.rect)
                    {
                        pill_core::debug!(
                            target: telemetry_target::EDITOR,
                            name = menu.name(),
                            x = title_response.rect.min.x,
                            y = title_response.rect.min.y,
                            width = title_response.rect.width(),
                            height = title_response.rect.height(),
                            "menu item rect"
                        );
                    }
                }
            });
            // Step 3: the lit band the controls sit in while a session
            // runs, then the controls themselves over the strip, centred. The
            // group's rectangle is remembered so a suite can click it.
            play_band(ui, session, viewer);
            play_toolbar(ui, session, viewer);
            // Step 4: Remember which menu is open, and log a change once.
            if let Some(menu) = open_menu {
                if session.open != Some(menu) {
                    session.open = Some(menu);
                    pill_core::info!(
                        target: telemetry_target::EDITOR,
                        menu = menu.name(),
                        "menu opened"
                    );
                }
            } else {
                session.open = None;
            }
        });
}

/// Returns the band a running session lights behind the play controls: the
/// group's own rectangle, [`PLAY_BAND_PADDING`] wider on each side, and the
/// caption strip's full height.
///
/// It is the same colour as the line along the strip's bottom edge, so the
/// caption says a game is live in one block rather than two marks.
#[must_use]
pub fn play_band_rect(strip: egui::Rect, toolbar: egui::Rect) -> egui::Rect {
    egui::Rect::from_min_max(
        egui::pos2(toolbar.left() - PLAY_BAND_PADDING, strip.top()),
        egui::pos2(toolbar.right() + PLAY_BAND_PADDING, strip.bottom()),
    )
}

/// Returns the band's corners: the theme's control radius on the top two, and
/// square corners at the bottom, where the band meets the line along the
/// strip's edge.
///
/// The top rounding keeps the block from reading as a hard-cut hole in the bar;
/// the bottom stays square so the band and the line join without a seam.
#[must_use]
pub fn play_band_corners(radius: egui::CornerRadius) -> egui::CornerRadius {
    egui::CornerRadius {
        nw: radius.nw,
        ne: radius.ne,
        sw: 0,
        se: 0,
    }
}

/// Paints the play colour behind the play controls while a session runs.
///
/// The strip stays the panel's colour while the editor is being edited; a
/// running session fills the part of it the controls sit in, so the group reads
/// as one lit block of the caption bar. The buttons keep their own fills, and
/// the band sits in the panel's layer, under them. Its width comes from the
/// group's last placement, so the first frame of a session - before a group has
/// ever been placed - draws none.
pub fn play_band(ui: &egui::Ui, session: &MenubarSession, viewer: &EditorTabViewer<'_>) {
    let Some(colour) =
        pill_editor_core::style::caption_line(&viewer.snapshot.theme, viewer.snapshot.run_mode)
    else {
        return;
    };
    let Some(toolbar) = session.geometry.get(&MenubarSlot::Toolbar) else {
        return;
    };
    let strip = caption_strip(ui.ctx().content_rect());
    // The buttons' own rounding, so the block has the same corners as the
    // controls standing on it.
    let corners = play_band_corners(ui.visuals().widgets.inactive.corner_radius);
    ui.painter()
        .with_clip_rect(strip)
        .rect_filled(play_band_rect(strip, toolbar), corners, colour);
}

/// Draws the play controls centred over the menu bar: Play or Stop, then
/// Pause or Resume, then Step.
///
/// The first button's label follows the run mode, so one control both starts a
/// session and ends it. Every press queues the same command the View menu's row
/// and the scripted channel queue, and none is recorded: a session is not an
/// undo step. The group's rectangle joins the frame's overlay regions, so a
/// click on it is the UI's and never a scene pick.
pub fn play_toolbar(
    ui: &mut egui::Ui,
    session: &mut MenubarSession,
    viewer: &mut EditorTabViewer<'_>,
) {
    let run_mode = viewer.snapshot.run_mode;
    let paused = viewer.snapshot.paused;
    let play_icon = match run_mode {
        pill_engine::RunMode::Editing => icons::Icon::Play,
        pill_engine::RunMode::Playing => icons::Icon::Stop,
    };
    let pause_icon = if paused {
        icons::Icon::Play
    } else {
        icons::Icon::Pause
    };
    let mut group_rect = None;
    egui::Area::new(egui::Id::new("pill_editor_shell.play_toolbar"))
        .anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, PLAY_TOOLBAR_TOP))
        .order(egui::Order::Foreground)
        .show(ui.ctx(), |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = PLAY_BUTTON_GAP;
                if play_button(ui, play_icon, menubar::play_title(run_mode), "Ctrl+P") {
                    let command = menubar::play_toggle_command(run_mode);
                    run_play_control("play", command, viewer);
                }
                if play_button(
                    ui,
                    pause_icon,
                    systems::pause_button_label(paused),
                    "Ctrl+Alt+P",
                ) {
                    let command = systems::pause_toggle_command(paused);
                    run_play_control("pause", command, viewer);
                }
                if play_button(ui, icons::Icon::SkipForward, "Step", "F10") {
                    run_play_control("step", EditorCommand::StepOnce, viewer);
                }
                // After the play controls, the commands modules placed here,
                // in registration order, drawn from data or through their own
                // draw function.
                let placed: Vec<&CommandView> = viewer
                    .snapshot
                    .commands
                    .iter()
                    .filter(|command| {
                        command
                            .placements
                            .iter()
                            .any(|slot| matches!(slot, UiSlot::Toolbar))
                    })
                    .collect();
                let slot = UiSlot::Toolbar;
                for command in placed {
                    let rect = draw_placed_command(
                        ui,
                        command,
                        &slot,
                        &CommandTarget::None,
                        viewer.command_states,
                        viewer.command_draws,
                        &mut viewer.requests.invocations,
                    );
                    let Some(rect) = rect else {
                        continue;
                    };
                    let key = format!("toolbar@{}", command.id);
                    remember_command_rect(
                        &mut session.command_rects,
                        true,
                        &key,
                        &command.id,
                        &slot,
                        rect,
                    );
                }
            });
            group_rect = Some(ui.min_rect());
        });
    let Some(group_rect) = group_rect else {
        return;
    };
    if session
        .geometry
        .remember_exact(MenubarSlot::Toolbar, group_rect)
    {
        pill_core::debug!(
            target: telemetry_target::EDITOR,
            x = group_rect.min.x,
            y = group_rect.min.y,
            width = group_rect.width(),
            height = group_rect.height(),
            "play toolbar rect"
        );
    }
    claim_pointer(group_rect, &mut viewer.overlay_regions);
}

/// Draws one toolbar button and reports whether it was pressed.
///
/// The button shows only `icon`, centred, at one square size every play
/// control shares, so the group stays put when a state swaps the icon. `label`
/// is the action's word (`Play`, `Stop`, `Pause`, `Resume`, `Step`): the
/// tooltip carries it with `shortcut`, and the editor UI debugger records it.
pub fn play_button(ui: &mut egui::Ui, icon: icons::Icon, label: &str, shortcut: &str) -> bool {
    let text_height = ui.text_style_height(&egui::TextStyle::Button);
    let padding = ui.spacing().button_padding;
    let side = (text_height + 2.0 * padding.y).max(ui.spacing().interact_size.y);
    let response = widgets::record_response(
        ElementRole::Button,
        Some(label),
        ui.add(icons::IconButton::new(icon, "").fixed_size(egui::Vec2::new(side + 12.0, side))),
    );
    kit::tooltip::on_hover_text(response, format!("{label} ({shortcut})")).clicked()
}

/// Queues one play control's command, unrecorded, and logs the press.
pub fn run_play_control(control: &str, command: EditorCommand, viewer: &mut EditorTabViewer<'_>) {
    viewer.pending.push(vec![command]);
    pill_core::info!(
        target: telemetry_target::EDITOR,
        control,
        "play control"
    );
}

/// Draws one open menu: the rows its model returns, each row's rectangle in
/// the placement log, and the action a click runs.
pub fn menu_body(
    ui: &mut egui::Ui,
    menu: menubar::Menu,
    session: &mut MenubarSession,
    viewer: &mut EditorTabViewer<'_>,
) {
    // Step 1: Build the view the model reads and draw the rows it returns.
    let view = menubar::MenuView {
        snapshot: viewer.snapshot,
        selection: viewer.selection,
        commands: &viewer.snapshot.commands,
        ui_debugger: viewer.ui_debugger.enabled,
    };
    for entry in menubar::entries(menu, &view) {
        match entry {
            menubar::MenuEntry::Separator => {
                ui.separator();
            }
            menubar::MenuEntry::Action {
                label,
                action,
                enabled,
                checked,
            } => {
                let row_response = widgets::record_response(
                    ElementRole::Button,
                    Some(label.as_str()),
                    ui.add_enabled(
                        enabled,
                        egui::Button::selectable(checked.unwrap_or(false), label.as_str()),
                    ),
                );
                let entry_key = format!("{}/{}", menu.name(), label);
                if session.entries.remember_exact(entry_key, row_response.rect) {
                    pill_core::debug!(
                        target: telemetry_target::EDITOR,
                        menu = menu.name(),
                        label,
                        x = row_response.rect.min.x,
                        y = row_response.rect.min.y,
                        width = row_response.rect.width(),
                        height = row_response.rect.height(),
                        "menu entry rect"
                    );
                }
                if row_response.clicked() {
                    run_menu_action(menu.name(), label.as_str(), action, session, viewer);
                    ui.close();
                }
            }
        }
    }
    // Step 2: Record the popup's rectangle as an overlay region, so a click on
    // it is the UI's and never a scene pick.
    let popup_rect = ui.min_rect();
    viewer.overlay_regions.push(ShellRect {
        x: popup_rect.min.x,
        y: popup_rect.min.y,
        width: popup_rect.width(),
        height: popup_rect.height(),
    });
}

/// Runs one menu item through the same calls the tabs, the toolbox and the
/// scripted channel make.
///
/// `menu_name` is the name the menu logs itself under (`file`, `window`, ...,
/// or `palette`), so every surface that runs a command logs the same field.
pub fn run_menu_action(
    menu_name: &str,
    label: &str,
    action: menubar::MenuAction,
    session: &mut MenubarSession,
    viewer: &mut EditorTabViewer<'_>,
) {
    // Step 1: Run the action the row carries.
    match action {
        menubar::MenuAction::Inert => {}
        menubar::MenuAction::Queue {
            label: history_label,
            commands,
        } => {
            viewer.pending.push_recorded(commands, history_label, None);
        }
        menubar::MenuAction::CreateAsset => {
            assets::open_create(
                viewer.asset_dialog,
                viewer.selection,
                &viewer.snapshot.assets,
                &viewer.snapshot.standalone_types,
            );
        }
        menubar::MenuAction::CreateScene => {
            assets::open_create_scene(
                viewer.asset_dialog,
                viewer.selection,
                &viewer.snapshot.assets,
                &viewer.snapshot.standalone_types,
                assets::CreateKind::EmptyScene,
            );
        }
        menubar::MenuAction::SaveSceneAs => {
            assets::open_create_scene(
                viewer.asset_dialog,
                viewer.selection,
                &viewer.snapshot.assets,
                &viewer.snapshot.standalone_types,
                assets::CreateKind::SaveWorld,
            );
        }
        menubar::MenuAction::WriteAssetMeta => {
            assets::write_meta_selection(viewer.pending, viewer.selection, &viewer.snapshot.assets);
        }
        menubar::MenuAction::Undo => viewer
            .requests
            .history
            .push(pill_editor_core::requests::HistoryRequest::Undo),
        menubar::MenuAction::Redo => viewer
            .requests
            .history
            .push(pill_editor_core::requests::HistoryRequest::Redo),
        menubar::MenuAction::ActivateTab(tab) => viewer.requests.pending_tab = Some(tab),
        // Play and Stop share one action, the same way the toolbar's first
        // button does.
        menubar::MenuAction::TogglePlay => {
            viewer
                .pending
                .push(vec![menubar::play_toggle_command(viewer.snapshot.run_mode)]);
        }
        // The dock is borrowed by the `DockArea` while this menu draws, so the
        // new view is docked after the pass.
        menubar::MenuAction::NewSceneView => viewer.deferred.new_scene_view = true,
        // A command a module owns runs in that module. The shell cannot reach
        // it, so the invocation leaves with the pass and the executable hands
        // it to the inbox.
        menubar::MenuAction::Invoke(invocation) => {
            pill_core::info!(
                target: telemetry_target::EDITOR,
                command = invocation.id.as_str(),
                "command requested"
            );
            viewer.requests.invoke(invocation);
        }
        // The debugger's toggle flips the session state and brings its tab
        // forward when it turns on.
        menubar::MenuAction::ToggleUiDebugger => {
            viewer.ui_debugger.toggle();
            log_ui_debugger_state(viewer.ui_debugger);
            if viewer.ui_debugger.enabled {
                viewer.requests.pending_tab = Some(EditorTab::EditorUiDebugger);
            }
        }
        menubar::MenuAction::About => session.about_open = true,
        menubar::MenuAction::Quit => viewer.deferred.quit_requested = true,
        // The shell cannot reach the OS clipboard. This call builds the
        // payload and queues a request; the executable carries it out at the
        // frame boundary.
        menubar::MenuAction::Clipboard(clipboard_action) => {
            let payload_summary = pill_editor_core::clipboard::queue_action(
                viewer.clipboard,
                clipboard_action,
                viewer.selection,
                viewer.snapshot,
                viewer.pending,
            );
            pill_core::info!(
                target: telemetry_target::EDITOR,
                action = match clipboard_action {
                    pill_editor_core::clipboard::ClipboardAction::Copy => "copy",
                    pill_editor_core::clipboard::ClipboardAction::Cut => "cut",
                    pill_editor_core::clipboard::ClipboardAction::Paste => "paste",
                },
                payload = payload_summary.as_deref().unwrap_or("nothing"),
                "clipboard queued"
            );
        }
    }
    // Step 2: Log which menu ran which row, so a suite can follow the surface.
    pill_core::info!(
        target: telemetry_target::EDITOR,
        menu = menu_name,
        label,
        "menu action"
    );
}

/// Draws the About window: the mark, the editor's name and the shell's version.
///
/// While the window is open its rectangle joins the frame's overlay regions,
/// so a click on it is the UI's and never a scene pick.
pub fn about_window(
    context: &egui::Context,
    mark: &egui::TextureHandle,
    open: &mut bool,
    overlay_regions: &mut Vec<ShellRect>,
) {
    if !*open {
        return;
    }
    // Step 1: Draw the window.
    let mut opened = *open;
    let window = egui::Window::new("About Pill Editor")
        .open(&mut opened)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .show(context, |ui| {
            ui.horizontal(|ui| {
                let mark_size = egui::vec2(40.0, 40.0);
                ui.add(egui::Image::new((mark.id(), mark_size)));
                ui.vertical(|ui| {
                    ui.heading("Pill Editor");
                    ui.label(format!("shell {}", env!("CARGO_PKG_VERSION")));
                    ui.label("an egui frontend for the Pill engine");
                });
            });
        });
    // Step 2: Record the window's rectangle as an overlay region, and keep
    // the open flag egui reports back.
    if let Some(window) = window {
        claim_pointer(window.response.rect, overlay_regions);
    }
    *open = opened;
}
