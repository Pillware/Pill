//! The menu bar: the menus built from the command rows, and the actions they run.
//!
//! # Responsibilities
//!
//! - The bar's menus and their items, drawn from the frame's menu model, with
//!   the shell's mark at the left.
//! - The actions a menu item runs (`File > Quit Editor`, the Window tab rows,
//!   the gizmo rows), all through [`run_menu_action`], which the command
//!   palette also calls.
//! - The About window `File > Help` opens.
//!
//! The globs below are absolute paths, so a patch crate resolves them too.

// Current crate
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
use pill_editor_shell::shell::*;

// =============================================================================
// Free Functions
// =============================================================================

/// Draws the menu bar above the dock: the Pill logo, then the menu titles.
///
/// The bar is a top panel drawn before the dock, so the dock and every viewport
/// rectangle the frame reports start below it. Each title's rectangle is
/// logged once per placement, and an open menu's entries log theirs the same
/// way. A test suite can then click a menu row without knowing the font or the
/// theme metrics.
///
/// Public because a hot patch of [`run_frame`] calls it through the package
/// path, like every other function a patch can reach.
pub fn draw_menu_bar(
    ui: &mut egui::Ui,
    menubar_session: &mut MenubarSession,
    viewer: &mut EditorPanelViewer<'_>,
) {
    let menu_bar_metrics = style::editor_tokens().menu_bar;
    let style = ui.ctx().global_style();
    let mark_tint = style.visuals.text_color();
    // The vertical margins centre the menu row's band in the bar, on the same
    // middle line as the play controls and the window caption. The panel
    // reserves room for its separator line inside its bottom edge, so the
    // bottom margin is that much smaller.
    let row_top = menubar::measure_row_top(&menu_bar_metrics) as i8;
    let separator_width = style.visuals.widgets.noninteractive.bg_stroke.width.round() as i8;
    let row_margin = egui::Margin {
        left: 0,
        right: 0,
        top: row_top,
        bottom: row_top.saturating_sub(separator_width),
    };
    egui::Panel::top("pill_editor_shell.menu_bar")
        .exact_size(menu_bar_metrics.height)
        // The bar is in the frame colour, as the tab strips are, so the panels
        // are the only raised surfaces.
        .frame(
            egui::Frame::side_top_panel(style.as_ref())
                .fill(style::frame())
                .inner_margin(row_margin),
        )
        .show(ui, |ui| {
            // Step 1: Log the strip's rectangle when it moved.
            let bar_rect = ui.max_rect();
            let mut open_menu: Option<(menubar::Menu, bool)> = None;
            if menubar_session
                .slot_rects
                .remember_exact(MenubarSlot::Bar, bar_rect)
            {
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
                // The title strip: plain labels at rest, the raised band under
                // the pointer and the control fill behind the open menu - not
                // resting buttons.
                let title_widgets = &mut ui.visuals_mut().widgets;
                title_widgets.inactive.weak_bg_fill = egui::Color32::TRANSPARENT;
                title_widgets.hovered.weak_bg_fill = style::panel_raised();
                title_widgets.active.weak_bg_fill = style::control();
                title_widgets.open.weak_bg_fill = style::control();
                ui.add_space(menu_bar_metrics.mark_left);
                // The row reserves the logo's room, and the glyph itself is
                // drawn on the titles' baseline: a widget centred in the row
                // sits a couple of points above that line.
                let mark_size = egui::vec2(
                    menubar::measure_mark_width(&menu_bar_metrics),
                    menu_bar_metrics.mark_height,
                );
                ui.allocate_exact_size(mark_size, egui::Sense::hover());
                let mark_rect = menubar::measure_mark_rect(bar_rect);
                let logo_galley = ui.painter().layout_no_wrap(
                    pill_editor_core::brand::LOGO_GLYPH.to_string(),
                    make_logo_font(menu_bar_metrics.mark_height),
                    mark_tint,
                );
                let title_baseline_y = mark_rect.top()
                    + menu_bar_metrics.mark_height * pill_editor_core::brand::MARK_BASELINE_SHARE;
                ui.painter().galley(
                    egui::pos2(
                        mark_rect.left(),
                        title_baseline_y - measure_galley_baseline(&logo_galley),
                    ),
                    logo_galley,
                    mark_tint,
                );
                ui.add_space(menu_bar_metrics.mark_gap);
                for (index, menu) in menubar::Menu::ALL.iter().enumerate() {
                    if index > 0 {
                        ui.add_space(menu_bar_metrics.title_gap);
                    }
                    // The menu and its submenus are drawn with the editor's
                    // menu style. The popup reports whether this frame is
                    // egui's hidden sizing pass, which lays the rows out but
                    // takes no clicks.
                    let (title_response, opened) =
                        egui::containers::menu::MenuButton::new(menu.title())
                            .config(style::build_editor_menu_configuration())
                            .ui(ui, |ui| {
                                draw_menu_body(ui, *menu, menubar_session, viewer);
                                ui.is_sizing_pass()
                            });
                    if let Some(popup) = opened {
                        open_menu = Some((*menu, popup.inner));
                    }
                    if menubar_session
                        .slot_rects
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
            draw_play_band(ui, menubar_session, viewer);
            draw_play_toolbar(ui, menubar_session, viewer);
            // Step 4: Remember which menu is open, and log a change once.
            // A popup's first frame is a sizing pass whose rows answer no
            // click, and egui hit-tests a click against the previous frame,
            // so the open is logged from the first frame drawn for real: a
            // click sent after the line reaches rows that take it.
            match open_menu {
                Some((_, true)) => {}
                Some((menu, false)) => {
                    if menubar_session.open_menu != Some(menu) {
                        menubar_session.open_menu = Some(menu);
                        pill_core::debug!(
                            target: telemetry_target::EDITOR,
                            menu = menu.name(),
                            "menu opened"
                        );
                    }
                }
                None => menubar_session.open_menu = None,
            }
        });
}

/// The font the logo's glyph is drawn from at `height_points` points.
///
/// The logo font's em is the mark's box, so the point size is the box's
/// height. The glyph's ascender holds the ink's top and its descender the
/// ink's bottom, each with a sixteenth of an em of padding.
pub fn make_logo_font(height_points: f32) -> egui::FontId {
    egui::FontId::new(
        height_points,
        egui::FontFamily::Name(pill_editor_core::brand::LOGO_FONT_FAMILY.into()),
    )
}

/// How far below the top of `galley` its first row's baseline sits.
///
/// egui rounds a row's ascent to the pixel grid when it lays the row out, so
/// the baseline is read back from the layout rather than derived from the
/// font's metrics. A caller that subtracts this offset from the line it wants
/// puts the wordmark's baseline exactly on that line.
pub fn measure_galley_baseline(galley: &egui::Galley) -> f32 {
    galley
        .rows
        .first()
        .and_then(|placed| {
            placed
                .row
                .glyphs
                .first()
                .map(|glyph| placed.pos.y + glyph.pos.y)
        })
        .unwrap_or(0.0)
}

/// Returns the band a running session lights behind the play controls: the
/// group's own rectangle, `editor.menu_bar.play_band_padding` wider on each
/// side, and the caption strip's full height.
#[must_use]
pub fn play_band_rect(caption_strip_rect: egui::Rect, play_toolbar_rect: egui::Rect) -> egui::Rect {
    let menu_bar_metrics = style::editor_tokens().menu_bar;
    egui::Rect::from_min_max(
        egui::pos2(
            play_toolbar_rect.left() - menu_bar_metrics.play_band_padding,
            caption_strip_rect.top(),
        ),
        egui::pos2(
            play_toolbar_rect.right() + menu_bar_metrics.play_band_padding,
            caption_strip_rect.bottom(),
        ),
    )
}

/// Returns the band's corners: the theme's control radius on the top two, and
/// square corners at the bottom, where the band meets the line along the
/// strip's edge.
///
/// The top rounding keeps the block from looking like a hard-cut hole in the
/// bar; the bottom stays square so the band and the line join without a seam.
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
/// The strip stays the panel's colour while no session runs. A running session
/// fills the part of it the controls sit in, so the controls look like one lit
/// block of the caption bar. The band is the same colour as the line along the
/// strip's bottom edge, so the caption says a game is live in one block rather
/// than two marks. The buttons keep their own fills, and the band sits in the
/// panel's layer, under them. Its width comes from the group's last placement,
/// so the first frame of a session, before a group has ever been placed, draws
/// none.
pub fn draw_play_band(
    ui: &egui::Ui,
    menubar_session: &MenubarSession,
    viewer: &EditorPanelViewer<'_>,
) {
    let Some(colour) = pill_editor_core::style::select_caption_line_color(
        &viewer.snapshot.theme,
        viewer.snapshot.run_mode,
    ) else {
        return;
    };
    let Some(play_toolbar_rect) = menubar_session.slot_rects.get(&MenubarSlot::Toolbar) else {
        return;
    };
    let caption_strip_rect = caption_strip(ui.ctx().content_rect());
    // The buttons' own rounding, so the block has the same corners as the
    // controls standing on it.
    let corners = play_band_corners(ui.visuals().widgets.inactive.corner_radius);
    ui.painter().with_clip_rect(caption_strip_rect).rect_filled(
        play_band_rect(caption_strip_rect, play_toolbar_rect),
        corners,
        colour,
    );
}

/// Draws the play controls centred over the menu bar: Play or Stop, then
/// Pause or Resume, then Step.
///
/// The group is centred on the window's horizontal middle and the bar's
/// vertical middle, so it lines up with the menu row and the window buttons
/// whatever height the theme gives its buttons. The first button's label
/// follows the run mode, so one control both starts a session and ends it. The
/// second button is a toggle: it keeps its icon and is highlighted while paused.
/// The buttons have a background only while a session runs, paused or not.
/// Every press queues the same command as its shortcut and the scripted
/// channel queue. None of them is recorded, because a session is not an undo
/// step. The group's rectangle joins the frame's overlay regions, so a click on
/// it belongs to the UI and never picks in the scene.
pub fn draw_play_toolbar(
    ui: &mut egui::Ui,
    menubar_session: &mut MenubarSession,
    viewer: &mut EditorPanelViewer<'_>,
) {
    let menu_bar_metrics = style::editor_tokens().menu_bar;
    let run_mode = viewer.snapshot.run_mode;
    let paused = viewer.snapshot.paused;
    let play_icon = match run_mode {
        pill_engine::RunMode::Editing => icons::Icon::Play,
        pill_engine::RunMode::Playing => icons::Icon::Stop,
    };
    let build_play_control = |icon: icons::Icon| {
        let icon_button = icons::IconButton::new(icon, "");
        match run_mode {
            pill_engine::RunMode::Editing => icon_button,
            pill_engine::RunMode::Playing => icon_button.filled_at_rest(),
        }
    };
    let mut group_rect = None;
    let window_content_rect = ui.ctx().content_rect();
    let bar_middle = egui::pos2(
        window_content_rect.center().x,
        window_content_rect.top() + menu_bar_metrics.height * 0.5,
    );
    egui::Area::new(egui::Id::new("pill_editor_shell.play_toolbar"))
        .fixed_pos(bar_middle)
        .pivot(egui::Align2::CENTER_CENTER)
        .order(egui::Order::Foreground)
        .show(ui.ctx(), |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = menu_bar_metrics.play_button_gap;
                let commands = &viewer.snapshot.commands;
                let play_shortcut = find_command_shortcut(commands, "editor.play_toggle");
                let pause_shortcut = find_command_shortcut(commands, "editor.pause_toggle");
                let step_shortcut = find_command_shortcut(commands, "editor.step");
                if draw_play_button(
                    ui,
                    build_play_control(play_icon),
                    menubar::select_play_title(run_mode),
                    play_shortcut,
                ) {
                    let play_toggle_command = menubar::build_play_toggle_command(run_mode);
                    run_play_control("play", play_toggle_command, viewer);
                }
                if draw_play_button(
                    ui,
                    build_play_control(icons::Icon::Pause).active(paused),
                    systems::build_pause_button_label(paused),
                    pause_shortcut,
                ) {
                    let pause_toggle_command = systems::build_pause_toggle_command(paused);
                    run_play_control("pause", pause_toggle_command, viewer);
                }
                if draw_play_button(
                    ui,
                    build_play_control(icons::Icon::SkipForward),
                    "Step",
                    step_shortcut,
                ) {
                    run_play_control("step", EditorCommand::StepOnce, viewer);
                }
                // After the play controls, the commands modules placed here,
                // in registration order, drawn from data or through their own
                // draw function.
                let target = CommandTarget::None;
                let slot = UiSlot::Toolbar;
                let matches_slot = |slot: &UiSlot| matches!(slot, UiSlot::Toolbar);
                let mut placements = PlacementHost {
                    commands: &viewer.snapshot.commands,
                    states: viewer.command_states,
                    draws: viewer.command_draws,
                    invocations: &mut viewer.shell_requests.invocations,
                };
                let placed_commands = rows_for_slot(
                    placements.commands,
                    placements.states,
                    &matches_slot,
                    &target,
                );
                for placed_command in &placed_commands {
                    let Some(command_rect) =
                        placements.draw_button(ui, placed_command, &slot, &target)
                    else {
                        continue;
                    };
                    let rect_key = format!("toolbar@{}", placed_command.id);
                    remember_command_rect(
                        &mut menubar_session.command_rects,
                        true,
                        &rect_key,
                        &placed_command.id,
                        &slot,
                        command_rect,
                    );
                }
            });
            group_rect = Some(ui.min_rect());
        });
    let Some(group_rect) = group_rect else {
        return;
    };
    if menubar_session
        .slot_rects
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
    claim_overlay_region(group_rect, &mut viewer.overlay_regions);
}

/// Draws one toolbar button and reports whether it was pressed.
///
/// `icon_button` is drawn at one fixed size every play control shares, so the
/// group stays put when a state swaps an icon. `button_label` is the action's
/// word (`Play`, `Stop`, `Pause`, `Resume`, `Step`): the tooltip carries it with
/// `shortcut_text`, when one is bound, and the editor UI debugger records it.
pub fn draw_play_button(
    ui: &mut egui::Ui,
    icon_button: icons::IconButton<'_>,
    button_label: &str,
    shortcut_text: Option<&str>,
) -> bool {
    let text_height = ui.text_style_height(&egui::TextStyle::Button);
    let padding = ui.spacing().button_padding;
    let button_side = (text_height + 2.0 * padding.y).max(ui.spacing().interact_size.y);
    let response = widgets::record_response(
        ElementRole::Button,
        Some(button_label),
        ui.add(icon_button.fixed_size(egui::Vec2::new(
            button_side + style::editor_tokens().menu_bar.play_button_extra_width,
            button_side,
        ))),
    );
    let response_with_tooltip = match shortcut_text {
        Some(shortcut) => tooltip::on_hover_shortcut(response, button_label, shortcut),
        None => tooltip::on_hover_text(response, button_label),
    };
    response_with_tooltip.clicked()
}

/// Queues one play control's command, unrecorded, and logs the press.
pub fn run_play_control(control: &str, command: EditorCommand, viewer: &mut EditorPanelViewer<'_>) {
    viewer.pending_editor_commands.push(vec![command]);
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        control,
        "play control"
    );
}

/// Draws one open menu: the rows its model returns, through
/// [`draw_menu_entries`].
pub fn draw_menu_body(
    ui: &mut egui::Ui,
    menu: menubar::Menu,
    menubar_session: &mut MenubarSession,
    viewer: &mut EditorPanelViewer<'_>,
) {
    let menu_view = menubar::MenuView {
        snapshot: viewer.snapshot,
        selection: viewer.selection,
        commands: &viewer.snapshot.commands,
        is_ui_debugger_enabled: viewer.ui_debugger.enabled,
    };
    let menu_entries = menubar::build_menu_entries(menu, &menu_view);
    draw_menu_entries(ui, menu.name(), &menu_entries, menubar_session, viewer);
}

/// Draws the rows of one menu or submenu and runs the one a click picks.
///
/// `menu_name` is the name the rows log their menu under: a menu's own
/// (`file`), and for a submenu the names of the rows that lead to it
/// (`file/help`).
pub fn draw_menu_entries(
    ui: &mut egui::Ui,
    menu_name: &str,
    menu_entries: &[menubar::MenuEntry],
    menubar_session: &mut MenubarSession,
    viewer: &mut EditorPanelViewer<'_>,
) {
    // Step 1: Draw the rows. A submenu draws its own rows while it is open.
    for menu_entry in menu_entries {
        match menu_entry {
            menubar::MenuEntry::Separator => add_menu_separator(ui),
            menubar::MenuEntry::Submenu { label, entries } => {
                let submenu_name = format!("{menu_name}/{}", label.to_lowercase());
                let row_response = add_submenu_row(ui, MenuRow::new(label), &mut |ui| {
                    draw_menu_entries(ui, &submenu_name, entries, menubar_session, viewer);
                });
                log_menu_entry_rect(menu_name, label, row_response.rect, menubar_session);
            }
            menubar::MenuEntry::Action {
                label,
                action,
                enabled,
                checked,
                shortcut,
                is_destructive,
            } => {
                let mut row = MenuRow::new(label)
                    .with_check(checked.unwrap_or(false))
                    .with_shortcut(shortcut.as_deref())
                    .with_enabled(*enabled);
                if *is_destructive {
                    row = row.with_destructive_look();
                }
                let row_response = add_menu_row(ui, row);
                log_menu_entry_rect(menu_name, label, row_response.rect, menubar_session);
                if row_response.clicked() {
                    run_menu_action(menu_name, label, action.clone(), menubar_session, viewer);
                    ui.close();
                }
            }
        }
    }
    // Step 2: Record the popup's rectangle as an overlay region, so a click on
    // it is the UI's and never a scene pick.
    claim_overlay_region(ui.min_rect(), &mut viewer.overlay_regions);
}

/// Logs where a menu row is drawn, once per placement, so a suite can click it.
pub fn log_menu_entry_rect(
    menu_name: &str,
    label: &str,
    row_rect: egui::Rect,
    menubar_session: &mut MenubarSession,
) {
    let entry_key = format!("{menu_name}/{label}");
    if menubar_session
        .entry_rects
        .remember_exact(entry_key, row_rect)
    {
        pill_core::debug!(
            target: telemetry_target::EDITOR,
            menu = menu_name,
            label,
            x = row_rect.min.x,
            y = row_rect.min.y,
            width = row_rect.width(),
            height = row_rect.height(),
            "menu entry rect"
        );
    }
}

/// Runs one menu item through the same calls the tabs, the viewport toolbar and
/// the scripted channel make.
///
/// `menu_name` is the name the menu logs itself under (`file`, `window`, ...,
/// or `palette`), so every surface that runs a command logs the same field.
pub fn run_menu_action(
    menu_name: &str,
    label: &str,
    menu_action: menubar::MenuAction,
    menubar_session: &mut MenubarSession,
    viewer: &mut EditorPanelViewer<'_>,
) {
    // Step 1: Run the action the row carries.
    match menu_action {
        menubar::MenuAction::Inert => {}
        menubar::MenuAction::Queue {
            label: history_label,
            commands,
        } => {
            viewer
                .pending_editor_commands
                .push_recorded(commands, history_label, None);
        }
        menubar::MenuAction::CreateAsset => {
            assets::open_create_dialog(
                viewer.asset_dialog,
                viewer.selection,
                &viewer.snapshot.assets,
                &viewer.snapshot.standalone_types,
            );
        }
        menubar::MenuAction::CreateScene => {
            assets::open_create_scene_dialog(
                viewer.asset_dialog,
                viewer.selection,
                &viewer.snapshot.assets,
                &viewer.snapshot.standalone_types,
                assets::CreateKind::EmptyScene,
            );
        }
        menubar::MenuAction::SaveSceneAs => {
            assets::open_create_scene_dialog(
                viewer.asset_dialog,
                viewer.selection,
                &viewer.snapshot.assets,
                &viewer.snapshot.standalone_types,
                assets::CreateKind::SaveWorld,
            );
        }
        menubar::MenuAction::WriteAssetMeta => {
            assets::write_selected_asset_meta(
                viewer.pending_editor_commands,
                viewer.selection,
                &viewer.snapshot.assets,
            );
        }
        menubar::MenuAction::Undo => viewer
            .shell_requests
            .history_requests
            .push(pill_editor_core::requests::HistoryRequest::Undo),
        menubar::MenuAction::Redo => viewer
            .shell_requests
            .history_requests
            .push(pill_editor_core::requests::HistoryRequest::Redo),
        menubar::MenuAction::ActivatePanel(tab) => viewer.shell_requests.pending_panel = Some(tab),
        // Play and Stop share one action, the same way the toolbar's first
        // button does.
        menubar::MenuAction::TogglePlay => {
            viewer
                .pending_editor_commands
                .push(vec![menubar::build_play_toggle_command(
                    viewer.snapshot.run_mode,
                )]);
        }
        // The dock is borrowed by the `DockArea` while this menu draws, so the
        // new view is docked after the pass.
        menubar::MenuAction::NewSceneView => {
            viewer.deferred_frame_requests.scene_view_requested = true
        }
        // Deferred for the same reason.
        menubar::MenuAction::ResetLayout => {
            viewer.deferred_frame_requests.layout_reset_requested = true
        }
        // A command a module owns runs in that module. The shell cannot reach
        // it, so the invocation leaves with the pass and the executable hands
        // it to the inbox.
        menubar::MenuAction::Invoke(invocation) => {
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                command = invocation.id.as_str(),
                "command requested"
            );
            viewer.shell_requests.queue_invocation(invocation);
        }
        // The debugger's toggle flips the session state and brings its tab
        // forward when it turns on.
        menubar::MenuAction::ToggleUiDebugger => {
            viewer.ui_debugger.toggle();
            log_ui_debugger_state(viewer.ui_debugger);
            if viewer.ui_debugger.enabled {
                viewer.shell_requests.pending_panel = Some(EditorPanel::EditorUiDebugger);
            }
        }
        menubar::MenuAction::About => menubar_session.about_open = true,
        // The settings are only reset once the prompt is confirmed.
        menubar::MenuAction::ResetFactorySettings => {
            menubar_session.is_factory_reset_prompt_open = true
        }
        menubar::MenuAction::Quit => viewer.deferred_frame_requests.quit_requested = true,
        // The shell cannot reach the OS clipboard. This call builds the
        // payload and queues a request; the executable carries it out at the
        // frame boundary.
        menubar::MenuAction::Clipboard(clipboard_action) => {
            let payload_summary = pill_editor_core::clipboard::queue_action(
                viewer.clipboard,
                clipboard_action,
                viewer.selection,
                viewer.snapshot,
                viewer.pending_editor_commands,
            );
            pill_core::debug!(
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
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        menu = menu_name,
        label,
        "menu action"
    );
}

/// Draws the About window: the logo, the editor's name and the shell's version,
/// centred under each other in the shared dialog window.
pub fn draw_about_window(
    egui_context: &egui::Context,
    open: &mut bool,
    overlay_regions: &mut Vec<ShellRect>,
) {
    if !*open {
        return;
    }
    let menu_bar_metrics = style::editor_tokens().menu_bar;
    let mark_height = menu_bar_metrics.about_mark_height;
    let mark_size = egui::vec2(
        mark_height * menubar::measure_mark_width(&menu_bar_metrics) / menu_bar_metrics.mark_height,
        mark_height,
    );
    // The width follows the logo's, so a theme that resizes the logo keeps the
    // space around it.
    let dialog = DialogWindow::new(
        egui::Id::new("pill_editor_shell.about"),
        "About Pill Editor",
    )
    .with_body_width(mark_size.x * 3.0);
    let is_close_clicked = draw_dialog_window(egui_context, &dialog, overlay_regions, &mut |ui| {
        ui.vertical_centered(|ui| {
            ui.add_space(mark_height / 2.0);
            let (mark_rect, _) = ui.allocate_exact_size(mark_size, egui::Sense::hover());
            let logo_tint = style::text_strong();
            let logo_galley = ui.painter().layout_no_wrap(
                pill_editor_core::brand::LOGO_GLYPH.to_string(),
                make_logo_font(mark_height),
                logo_tint,
            );
            ui.painter().galley(mark_rect.min, logo_galley, logo_tint);
            ui.add_space(ui.spacing().item_spacing.x);
            ui.heading(egui::RichText::new("Pill Editor").color(style::text_strong()));
            ui.label(
                egui::RichText::new(format!("Version {}", env!("CARGO_PKG_VERSION")))
                    .color(style::text_muted()),
            );
            ui.add_space(mark_height / 2.0);
        });
    });
    *open = !is_close_clicked;
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use pill_engine::Engine;

    use crate::shell::test_support::visit_painted_shapes;

    /// The play band is the strip's full height and the controls' own width plus
    /// the padding on each side, so the buttons sit in a block of the bar.
    #[test]
    fn the_play_band_wraps_the_controls_at_the_strips_height() {
        let menu_bar_metrics = style::editor_tokens().menu_bar;
        let caption_strip_rect = caption_strip(egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(800.0, 600.0),
        ));
        let play_toolbar_rect =
            egui::Rect::from_min_max(egui::pos2(360.0, 4.0), egui::pos2(440.0, 26.0));
        let band_rect = play_band_rect(caption_strip_rect, play_toolbar_rect);
        assert_eq!(band_rect.left(), 360.0 - menu_bar_metrics.play_band_padding);
        assert_eq!(
            band_rect.right(),
            440.0 + menu_bar_metrics.play_band_padding
        );
        assert_eq!(band_rect.top(), caption_strip_rect.top());
        assert_eq!(band_rect.bottom(), caption_strip_rect.bottom());
    }

    /// The band is rounded on its top two corners only, so it meets the line along
    /// the strip's edge without a seam.
    #[test]
    fn the_play_band_rounds_its_top_corners_alone() {
        let corners = play_band_corners(egui::CornerRadius {
            nw: 4,
            ne: 4,
            sw: 4,
            se: 4,
        });
        assert_eq!((corners.nw, corners.ne), (4, 4));
        assert_eq!((corners.sw, corners.se), (0, 0));
    }

    #[cfg(test)]
    fn run_toolbar_pass(
        egui_context: &egui::Context,
        editor_snapshot: &EditorSnapshot,
        pending_editor_commands: &mut PendingEditorCommands,
        menubar_session: &mut MenubarSession,
    ) -> Option<ShellRect> {
        let mut editor_ui_debugger = EditorUiDebugger::default();
        let (group, _painted_texts) = run_toolbar_pass_with_debugger(
            egui_context,
            editor_snapshot,
            pending_editor_commands,
            menubar_session,
            &mut editor_ui_debugger,
        );
        group
    }

    #[cfg(test)]
    fn collect_toolbar_texts(
        painted_shapes: &[egui::epaint::ClippedShape],
    ) -> Vec<(String, egui::Rect)> {
        let mut toolbar_texts = Vec::new();
        visit_painted_shapes(painted_shapes, |shape| {
            if let egui::Shape::Text(text) = shape {
                toolbar_texts.push((text.galley.text().to_string(), text.visual_bounding_rect()));
            }
        });
        toolbar_texts
    }

    /// Runs one pass of the bar with a viewer over the default sessions,
    /// hands it to `paint_bar`, and returns the shapes the pass painted.
    #[cfg(test)]
    fn run_bar_pass(
        egui_context: &egui::Context,
        editor_snapshot: &EditorSnapshot,
        pending_editor_commands: &mut PendingEditorCommands,
        menubar_session: &mut MenubarSession,
        editor_ui_debugger: &mut EditorUiDebugger,
        mut paint_bar: impl FnMut(&mut egui::Ui, &mut MenubarSession, &mut EditorPanelViewer<'_>),
    ) -> Vec<egui::epaint::ClippedShape> {
        let raw_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 720.0),
            )),
            events: Vec::new(),
            ..Default::default()
        };
        let mut frame_output = egui_context.run_ui(raw_input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let mut inspector_session = InspectorSession::default();
                let mut project_browser = ProjectBrowser::default();
                let mut navigation_session = NavigationSession::default();
                let mut asset_dialog: Option<AssetDialog> = None;
                let mut deferred_frame_requests = FrameRequests::default();
                let mut console_filter_settings = ConsoleFilterSettings::default();
                let mut shell_requests = ShellRequests::default();
                let mut statistics_session = StatisticsSession::default();
                let panel_registry = PanelRegistry::default();
                let mut panel_budget = PanelBudget::default();
                let mut panel_commands = Vec::new();
                let mut panel_windows = Vec::new();
                let mut editor_clipboard = pill_editor_core::clipboard::EditorClipboard::default();
                let mut preview_states = pill_editor_core::session::PreviewStates::default();
                let mut editor_selection = EditorSelection::default();
                let mut viewer = EditorPanelViewer {
                    unfocused_front_tabs: Vec::new(),
                    snapshot: editor_snapshot,
                    selection: &mut editor_selection,
                    ui_debugger: editor_ui_debugger,
                    asset_dialog: &mut asset_dialog,
                    pending_editor_commands,
                    viewport_toolbar: &mut ViewportToolbarSession::default(),
                    navigation: &mut navigation_session,
                    sections: &mut section::SectionSession::default(),
                    browser: &mut project_browser,
                    inspector: &mut inspector_session,
                    reveal: &mut RevealSession::default(),
                    widgets_gallery: &mut WidgetsGallerySession::default(),
                    scene_rects: Vec::new(),
                    game_rect: None,
                    overlay_regions: Vec::new(),
                    hot_badge: None,
                    pressed_badge: None,
                    frames_per_second: 60.0,
                    deferred_frame_requests: &mut deferred_frame_requests,
                    console_filters: &mut console_filter_settings,
                    console_session: &mut ConsoleSession::default(),
                    shell_requests: &mut shell_requests,
                    statistics_session: &mut statistics_session,
                    panels: &panel_registry,
                    panel_budget: &mut panel_budget,
                    panel_commands: &mut panel_commands,
                    command_states: &pill_editor_core::placements::CommandStates::default(),
                    command_draws: &pill_editor_core::placements::CommandDraws::default(),
                    panel_entities: &[],
                    panel_detail: None,
                    panel_answer: None,
                    panel_window_requests: &mut panel_windows,
                    pending_panel_window: None,
                    pending_panel_window_used: false,
                    clipboard: &mut editor_clipboard,
                    previews: &mut preview_states,
                    badges: &[],
                    marquee: None,
                    gizmo_label: None,
                    game_capture: None,
                };
                paint_bar(ui, menubar_session, &mut viewer);
            });
        });
        frame_output.textures_delta.clear();
        frame_output.shapes
    }

    #[cfg(test)]
    fn run_toolbar_pass_with_debugger(
        egui_context: &egui::Context,
        editor_snapshot: &EditorSnapshot,
        pending_editor_commands: &mut PendingEditorCommands,
        menubar_session: &mut MenubarSession,
        editor_ui_debugger: &mut EditorUiDebugger,
    ) -> (Option<ShellRect>, Vec<(String, egui::Rect)>) {
        let mut group_rect = None;
        let painted_shapes = run_bar_pass(
            egui_context,
            editor_snapshot,
            pending_editor_commands,
            menubar_session,
            editor_ui_debugger,
            |ui, session, viewer| {
                draw_play_toolbar(ui, session, viewer);
                group_rect = viewer.overlay_regions.last().copied();
            },
        );
        let toolbar_texts = collect_toolbar_texts(&painted_shapes);
        (group_rect, toolbar_texts)
    }

    #[test]
    fn the_play_toolbar_claims_its_rectangle_over_the_bar() {
        let menu_bar_metrics = style::editor_tokens().menu_bar;
        let engine = Engine::new();
        let editor_snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        let mut pending_editor_commands = PendingEditorCommands::default();
        let mut menubar_session = MenubarSession::default();
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);

        // The group is centred on its size from the pass before, so a first
        // pass measures it and the second is the settled placement.
        run_toolbar_pass(
            &egui_context,
            &editor_snapshot,
            &mut pending_editor_commands,
            &mut menubar_session,
        )
        .expect("the toolbar claims its rectangle on the first pass");
        let group_rect = run_toolbar_pass(
            &egui_context,
            &editor_snapshot,
            &mut pending_editor_commands,
            &mut menubar_session,
        )
        .expect("the toolbar claims its rectangle");

        assert!(
            group_rect.width > 0.0 && group_rect.height > 0.0,
            "the bar drew"
        );
        let group_middle = group_rect.y + group_rect.height * 0.5;
        assert!(
            (group_middle - menu_bar_metrics.height * 0.5).abs() <= 0.5,
            "the toolbar is centred on the bar's middle, but its middle is at {group_middle}"
        );
        assert!(
            group_rect.y < menu_bar_metrics.height,
            "the toolbar sits in the menu bar, but it starts at {}",
            group_rect.y
        );
        assert!(
            group_rect.width < 600.0,
            "three controls, not the whole strip: the group is {} wide",
            group_rect.width
        );
        assert!(
            pending_editor_commands.batches.is_empty(),
            "an idle pass queues nothing"
        );
    }

    #[cfg(test)]
    fn run_play_control_command(
        editor_snapshot: &EditorSnapshot,
        control: &str,
        command: EditorCommand,
    ) -> Vec<EditorCommand> {
        let mut pending_editor_commands = PendingEditorCommands::default();
        let mut inspector_session = InspectorSession::default();
        let mut project_browser = ProjectBrowser::default();
        let mut navigation_session = NavigationSession::default();
        let mut asset_dialog: Option<AssetDialog> = None;
        let mut deferred_frame_requests = FrameRequests::default();
        let mut console_filter_settings = ConsoleFilterSettings::default();
        let mut shell_requests = ShellRequests::default();
        let mut statistics_session = StatisticsSession::default();
        let panel_registry = PanelRegistry::default();
        let mut panel_budget = PanelBudget::default();
        let mut panel_commands = Vec::new();
        let mut panel_windows = Vec::new();
        let mut editor_clipboard = pill_editor_core::clipboard::EditorClipboard::default();
        let mut preview_states = pill_editor_core::session::PreviewStates::default();
        let mut editor_selection = EditorSelection::default();
        let mut viewer = EditorPanelViewer {
            unfocused_front_tabs: Vec::new(),
            snapshot: editor_snapshot,
            selection: &mut editor_selection,
            ui_debugger: &mut EditorUiDebugger::default(),
            asset_dialog: &mut asset_dialog,
            pending_editor_commands: &mut pending_editor_commands,
            viewport_toolbar: &mut ViewportToolbarSession::default(),
            navigation: &mut navigation_session,
            sections: &mut section::SectionSession::default(),
            browser: &mut project_browser,
            inspector: &mut inspector_session,
            reveal: &mut RevealSession::default(),
            widgets_gallery: &mut WidgetsGallerySession::default(),
            scene_rects: Vec::new(),
            game_rect: None,
            overlay_regions: Vec::new(),
            hot_badge: None,
            pressed_badge: None,
            frames_per_second: 60.0,
            deferred_frame_requests: &mut deferred_frame_requests,
            console_filters: &mut console_filter_settings,
            console_session: &mut ConsoleSession::default(),
            shell_requests: &mut shell_requests,
            statistics_session: &mut statistics_session,
            panels: &panel_registry,
            panel_budget: &mut panel_budget,
            panel_commands: &mut panel_commands,
            command_states: &pill_editor_core::placements::CommandStates::default(),
            command_draws: &pill_editor_core::placements::CommandDraws::default(),
            panel_entities: &[],
            panel_detail: None,
            panel_answer: None,
            panel_window_requests: &mut panel_windows,
            pending_panel_window: None,
            pending_panel_window_used: false,
            clipboard: &mut editor_clipboard,
            previews: &mut preview_states,
            badges: &[],
            marquee: None,
            gizmo_label: None,
            game_capture: None,
        };
        run_play_control(control, command, &mut viewer);
        assert_eq!(
            pending_editor_commands.batches.len(),
            1,
            "one press queues one batch"
        );
        let batch = &pending_editor_commands.batches[0];
        assert!(!batch.is_recorded, "a session is not an undo step");
        batch.commands.clone()
    }

    #[test]
    fn the_play_controls_queue_their_commands_unrecorded() {
        let mut engine = Engine::new();
        engine.set_run_mode(pill_engine::RunMode::Editing);
        let editing_snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        assert_eq!(
            run_play_control_command(
                &editing_snapshot,
                "play",
                pill_editor_core::menubar::build_play_toggle_command(pill_engine::RunMode::Editing),
            ),
            vec![EditorCommand::EnterPlay],
            "the first control starts a session while the editor is editing"
        );

        engine.set_run_mode(pill_engine::RunMode::Playing);
        let mut playing_snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        assert_eq!(
            run_play_control_command(
                &playing_snapshot,
                "play",
                pill_editor_core::menubar::build_play_toggle_command(pill_engine::RunMode::Playing),
            ),
            vec![EditorCommand::ExitPlay],
            "the first control ends a running session"
        );

        assert_eq!(
            run_play_control_command(
                &playing_snapshot,
                "pause",
                pill_editor_core::systems::build_pause_toggle_command(false)
            ),
            vec![EditorCommand::SetPaused { paused: true }],
            "a running session pauses"
        );
        playing_snapshot.paused = true;
        assert_eq!(
            run_play_control_command(
                &playing_snapshot,
                "pause",
                pill_editor_core::systems::build_pause_toggle_command(true)
            ),
            vec![EditorCommand::SetPaused { paused: false }],
            "a paused session resumes"
        );
        assert_eq!(
            run_play_control_command(&playing_snapshot, "step", EditorCommand::StepOnce),
            vec![EditorCommand::StepOnce],
            "the third control steps one frame"
        );
    }

    #[test]
    fn the_play_controls_share_one_width_in_every_state() {
        let engine = Engine::new();
        let base_snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut rects_by_state = Vec::new();
        for (state, run_mode, paused) in [
            ("editing", pill_engine::RunMode::Editing, false),
            ("playing", pill_engine::RunMode::Playing, false),
            ("paused", pill_engine::RunMode::Playing, true),
        ] {
            let mut editor_snapshot = base_snapshot.clone();
            editor_snapshot.run_mode = run_mode;
            editor_snapshot.paused = paused;
            let mut pending_editor_commands = PendingEditorCommands::default();
            let mut menubar_session = MenubarSession::default();
            let mut rects = Vec::new();
            // The anchored area settles on its second pass, the way it does in a
            // live editor; the first pass only measures its content.
            for _ in 0..2 {
                let mut editor_ui_debugger = EditorUiDebugger::default();
                editor_ui_debugger.set_enabled(true);
                begin_pass(&editor_ui_debugger);
                let _ = run_toolbar_pass_with_debugger(
                    &egui_context,
                    &editor_snapshot,
                    &mut pending_editor_commands,
                    &mut menubar_session,
                    &mut editor_ui_debugger,
                );
                end_pass(&mut editor_ui_debugger);
                rects = editor_ui_debugger
                    .elements
                    .iter()
                    .filter(|recorded| recorded.role == ElementRole::Button)
                    .map(|recorded| recorded.rect)
                    .collect();
            }
            assert_eq!(rects.len(), 3, "{state}: the three play controls draw");
            let widths: Vec<f32> = rects.iter().map(|rect| rect.width()).collect();
            assert!(
                widths
                    .windows(2)
                    .all(|pair| (pair[0] - pair[1]).abs() < 0.01),
                "{state}: the three play controls do not share one width: {widths:?}"
            );
            rects_by_state.push(rects);
        }
        for (index, state_rects) in rects_by_state.iter().enumerate().skip(1) {
            for (slot, (first, later)) in rects_by_state[0].iter().zip(state_rects).enumerate() {
                assert!(
                    (first.min.x - later.min.x).abs() < 0.01
                        && (first.width() - later.width()).abs() < 0.01,
                    "control {slot} moved between editing and state {index}: {first:?} then {later:?}"
                );
            }
        }
    }

    #[test]
    fn the_play_controls_are_filled_only_while_a_session_runs() {
        let engine = Engine::new();
        let base_snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        // An egui area fades in over the animation time. Two test passes end
        // before the fade does, which would leave the fills see-through.
        egui_context.all_styles_mut(|egui_style| egui_style.animation_time = 0.0);
        let resting_fill = egui_context
            .global_style()
            .visuals
            .widgets
            .inactive
            .weak_bg_fill;
        for (run_mode, paused, expected_highlight_count, expected_resting_count) in [
            (pill_engine::RunMode::Editing, false, 0, 0),
            (pill_engine::RunMode::Playing, false, 0, 3),
            (pill_engine::RunMode::Playing, true, 1, 2),
        ] {
            let mut editor_snapshot = base_snapshot.clone();
            editor_snapshot.run_mode = run_mode;
            editor_snapshot.paused = paused;
            let mut pending_editor_commands = PendingEditorCommands::default();
            let mut menubar_session = MenubarSession::default();
            let mut painted_shapes = Vec::new();
            // The anchored area settles on its second pass, the way it does in a
            // live editor; the first pass only measures its content.
            for _ in 0..2 {
                painted_shapes = run_bar_pass(
                    &egui_context,
                    &editor_snapshot,
                    &mut pending_editor_commands,
                    &mut menubar_session,
                    &mut EditorUiDebugger::default(),
                    draw_play_toolbar,
                );
            }
            let mut highlight_count = 0;
            let mut resting_count = 0;
            visit_painted_shapes(&painted_shapes, |shape| {
                if let egui::Shape::Rect(rect_shape) = shape {
                    if rect_shape.fill == style::selection() {
                        highlight_count += 1;
                    }
                    if rect_shape.fill == resting_fill {
                        resting_count += 1;
                    }
                }
            });
            assert_eq!(
                highlight_count, expected_highlight_count,
                "{run_mode:?} paused={paused}: the highlighted play controls"
            );
            assert_eq!(
                resting_count, expected_resting_count,
                "{run_mode:?} paused={paused}: the play controls with the resting background"
            );
        }
    }

    #[test]
    fn the_play_controls_draw_the_states_icon() {
        let engine = Engine::new();
        let base_snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        for (state, run_mode, paused, expected_icons) in [
            (
                "editing",
                pill_engine::RunMode::Editing,
                false,
                [
                    icons::Icon::Play,
                    icons::Icon::Pause,
                    icons::Icon::SkipForward,
                ],
            ),
            (
                "playing",
                pill_engine::RunMode::Playing,
                false,
                [
                    icons::Icon::Stop,
                    icons::Icon::Pause,
                    icons::Icon::SkipForward,
                ],
            ),
            (
                "paused",
                pill_engine::RunMode::Playing,
                true,
                [
                    icons::Icon::Stop,
                    icons::Icon::Pause,
                    icons::Icon::SkipForward,
                ],
            ),
        ] {
            let mut editor_snapshot = base_snapshot.clone();
            editor_snapshot.run_mode = run_mode;
            editor_snapshot.paused = paused;
            let mut pending_editor_commands = PendingEditorCommands::default();
            let mut menubar_session = MenubarSession::default();
            let mut group_and_texts = (None, Vec::new());
            // The anchored area settles on its second pass, the way it does in a
            // live editor; the first pass only measures its content.
            for _ in 0..2 {
                let mut editor_ui_debugger = EditorUiDebugger::default();
                group_and_texts = run_toolbar_pass_with_debugger(
                    &egui_context,
                    &editor_snapshot,
                    &mut pending_editor_commands,
                    &mut menubar_session,
                    &mut editor_ui_debugger,
                );
            }
            let (claimed_group, painted_texts) = group_and_texts;
            let group_rect = claimed_group.expect("the toolbar drew");
            let play_toolbar_rect = egui::Rect::from_min_size(
                egui::pos2(group_rect.x, group_rect.y),
                egui::vec2(group_rect.width, group_rect.height),
            );
            let inside_toolbar_texts: Vec<(String, egui::Rect)> = painted_texts
                .into_iter()
                .filter(|(_, rect)| play_toolbar_rect.intersects(*rect))
                .collect();
            for icon in expected_icons {
                let (_, line_glyph) = icon.duotone_glyphs();
                assert!(
                    inside_toolbar_texts
                        .iter()
                        .any(|(text, _)| *text == line_glyph.to_string()),
                    "{state}: the toolbar paints {icon:?}: {inside_toolbar_texts:?}"
                );
            }
            for word in ["Play", "Stop", "Pause", "Resume", "Step"] {
                assert!(
                    !inside_toolbar_texts.iter().any(|(text, _)| text == word),
                    "{state}: the toolbar paints the text {word}: {inside_toolbar_texts:?}"
                );
            }
        }
    }

    /// Returns the rectangle and the baseline a pass painted `searched_text`
    /// at, if it painted it at all.
    #[cfg(test)]
    fn find_painted_text(
        painted_shapes: &[egui::epaint::ClippedShape],
        searched_text: &str,
    ) -> Option<(egui::Rect, f32)> {
        let mut painted_text_rect_and_baseline = None;
        visit_painted_shapes(painted_shapes, |shape| match shape {
            egui::Shape::Text(shape) if shape.galley.text() == searched_text => {
                let painted_text_rect = egui::Rect::from_min_size(shape.pos, shape.galley.size());
                painted_text_rect_and_baseline = Some((
                    painted_text_rect,
                    shape.pos.y + measure_galley_baseline(&shape.galley),
                ));
            }
            _ => {}
        });
        painted_text_rect_and_baseline
    }

    /// The About window draws the same logo glyph the menu bar does.
    #[test]
    fn the_about_window_paints_the_logo_glyph() {
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut open = true;
        let mut overlay_regions = Vec::new();
        let raw_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 720.0),
            )),
            ..Default::default()
        };
        // The anchored window settles on its second pass, the way it does in a
        // live editor; the first pass only measures its content.
        let mut last_pass_output = None;
        for _ in 0..2 {
            let mut pass = egui_context.run_ui(raw_input.clone(), |_ui| {
                draw_about_window(&egui_context, &mut open, &mut overlay_regions);
            });
            pass.textures_delta.clear();
            last_pass_output = Some(pass);
        }
        let settled_pass_output = last_pass_output.expect("the passes ran");

        let logo_text = pill_editor_core::brand::LOGO_GLYPH.to_string();
        assert!(
            find_painted_text(&settled_pass_output.shapes, &logo_text).is_some(),
            "the About window paints the logo glyph"
        );
        assert!(
            !overlay_regions.is_empty(),
            "the About window claims its rectangle"
        );
    }

    /// The logo is a glyph, so it stands on the same baseline as the titles
    /// beside it: a box centred in the band would float above them, and the
    /// wordmark is what makes the bar read as one line of text.
    #[test]
    fn the_menu_bar_sets_the_logo_on_the_title_baseline() {
        let menu_bar_metrics = style::editor_tokens().menu_bar;
        let engine = Engine::new();
        let editor_snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        let mut pending_editor_commands = PendingEditorCommands::default();
        let mut menubar_session = MenubarSession::default();
        let mut editor_ui_debugger = EditorUiDebugger::default();
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let painted_shapes = run_bar_pass(
            &egui_context,
            &editor_snapshot,
            &mut pending_editor_commands,
            &mut menubar_session,
            &mut editor_ui_debugger,
            draw_menu_bar,
        );

        let logo_text = pill_editor_core::brand::LOGO_GLYPH.to_string();
        let (logo_rect, logo_baseline) =
            find_painted_text(&painted_shapes, &logo_text).expect("the logo is painted");
        let bar_rect = menubar_session
            .slot_rects
            .get(&MenubarSlot::Bar)
            .expect("the bar records the band it laid out");
        // The bar starts where the harness's panel places it, so its middle is
        // measured from the band's own top margin.
        let bar_top = bar_rect.top() - menubar::measure_row_top(&menu_bar_metrics);
        assert!(
            (bar_rect.height() - menu_bar_metrics.row_height).abs() <= 0.01,
            "the menu row's band keeps its height: {bar_rect:?}"
        );
        assert!(
            (bar_rect.center().y - (bar_top + menu_bar_metrics.height * 0.5)).abs() <= 0.01,
            "the menu row's band is centred in the bar: {bar_rect:?}"
        );
        assert!(
            (logo_rect.left() - (bar_rect.left() + menu_bar_metrics.mark_left)).abs() < 0.01,
            "the logo starts at {} instead of {}",
            logo_rect.left(),
            bar_rect.left() + menu_bar_metrics.mark_left
        );
        assert!(
            (logo_rect.width() - menubar::measure_mark_width(&menu_bar_metrics)).abs() < 0.01,
            "the logo is {} wide, not {}",
            logo_rect.width(),
            menubar::measure_mark_width(&menu_bar_metrics)
        );

        let toolbar_texts = collect_toolbar_texts(&painted_shapes);
        let (_, title_rect) = toolbar_texts
            .iter()
            .find(|(text, _)| text == menubar::Menu::ALL[0].title())
            .expect("the first title is painted");
        assert!(
            (logo_baseline - title_rect.bottom()).abs() <= 0.75,
            "the wordmark's baseline sits at {logo_baseline}, the titles stand on {}",
            title_rect.bottom()
        );
    }
}
