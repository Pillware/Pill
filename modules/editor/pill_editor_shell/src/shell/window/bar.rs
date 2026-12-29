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
// Free Functions
// =============================================================================

/// Draws the menu bar above the dock: the Pill logo, then Unity's six titles.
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
    viewer: &mut EditorPanelViewer<'_>,
) {
    let menu_bar_metrics = style::editor_tokens().menu_bar;
    let style = ui.ctx().global_style();
    let mark_tint = style.visuals.text_color();
    // The vertical margins centre the menu row's band in the bar, on the
    // middle line the play controls and the window caption are centred on.
    // The panel reserves its separator line's width inside its bottom edge,
    // so the bottom margin is that much smaller.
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
                // Unity's strip: plain labels at rest, the raised band under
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
                let mark_rect = menubar::mark_rect(bar_rect);
                let logo = ui.painter().layout_no_wrap(
                    pill_editor_core::brand::GLYPH.to_string(),
                    make_logo_font(menu_bar_metrics.mark_height),
                    mark_tint,
                );
                let baseline = mark_rect.top()
                    + menu_bar_metrics.mark_height * pill_editor_core::brand::MARK_BASELINE_SHARE;
                ui.painter().galley(
                    egui::pos2(mark_rect.left(), baseline - measure_galley_baseline(&logo)),
                    logo,
                    mark_tint,
                );
                ui.add_space(menu_bar_metrics.mark_gap);
                for (index, menu) in menubar::Menu::ALL.iter().enumerate() {
                    if index > 0 {
                        ui.add_space(menu_bar_metrics.title_gap);
                    }
                    // The menu and its submenus are drawn with the editor's
                    // menu style.
                    let (title_response, opened) =
                        egui::containers::menu::MenuButton::new(menu.title())
                            .config(style::build_editor_menu_config())
                            .ui(ui, |ui| {
                                menu_body(ui, *menu, session, viewer);
                            });
                    if opened.is_some() {
                        open_menu = Some(*menu);
                    }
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
                    pill_core::debug!(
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

/// The font the logo's glyph is drawn from at `height_points` points.
///
/// The logo font's em is the mark's box, so the point size is the box's
/// height: the glyph fills the box's ascent and descent the way its design
/// placed the ink.
pub fn make_logo_font(height_points: f32) -> egui::FontId {
    egui::FontId::new(
        height_points,
        egui::FontFamily::Name(pill_editor_core::brand::FAMILY.into()),
    )
}

/// How far below the top of `galley` its first row's baseline sits.
///
/// egui rounds a row's ascent to the pixel grid when it lays the row out, so
/// the baseline is read back from the layout rather than derived from the
/// font's metrics: a frame that draws the logo by this offset puts the
/// wordmark's baseline exactly where it draws its text on.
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
/// group's own rectangle, `editor.menu_bar.play_band_padding` wider on each side, and the
/// caption strip's full height.
///
/// It is the same colour as the line along the strip's bottom edge, so the
/// caption says a game is live in one block rather than two marks.
#[must_use]
pub fn play_band_rect(strip: egui::Rect, toolbar: egui::Rect) -> egui::Rect {
    let menu_bar_metrics = style::editor_tokens().menu_bar;
    egui::Rect::from_min_max(
        egui::pos2(
            toolbar.left() - menu_bar_metrics.play_band_padding,
            strip.top(),
        ),
        egui::pos2(
            toolbar.right() + menu_bar_metrics.play_band_padding,
            strip.bottom(),
        ),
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
pub fn play_band(ui: &egui::Ui, session: &MenubarSession, viewer: &EditorPanelViewer<'_>) {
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
/// The group's centre is the window's horizontal middle and the bar's vertical
/// middle, so it lines up with the menu row and the window buttons whatever
/// height the theme gives its buttons.
/// The first button's label follows the run mode, so one control both starts a
/// session and ends it. Every press queues the same command the View menu's row
/// and the scripted channel queue, and none is recorded: a session is not an
/// undo step. The group's rectangle joins the frame's overlay regions, so a
/// click on it is the UI's and never a scene pick.
pub fn play_toolbar(
    ui: &mut egui::Ui,
    session: &mut MenubarSession,
    viewer: &mut EditorPanelViewer<'_>,
) {
    let menu_bar_metrics = style::editor_tokens().menu_bar;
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
    let screen = ui.ctx().content_rect();
    let bar_middle = egui::pos2(
        screen.center().x,
        screen.top() + menu_bar_metrics.height * 0.5,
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
                if play_button(ui, play_icon, menubar::play_title(run_mode), play_shortcut) {
                    let command = menubar::play_toggle_command(run_mode);
                    run_play_control("play", command, viewer);
                }
                if play_button(
                    ui,
                    pause_icon,
                    systems::pause_button_label(paused),
                    pause_shortcut,
                ) {
                    let command = systems::pause_toggle_command(paused);
                    run_play_control("pause", command, viewer);
                }
                if play_button(ui, icons::Icon::SkipForward, "Step", step_shortcut) {
                    run_play_control("step", EditorCommand::StepOnce, viewer);
                }
                // After the play controls, the commands modules placed here,
                // in registration order, drawn from data or through their own
                // draw function.
                let target = CommandTarget::None;
                let slot = UiSlot::Toolbar;
                let matches = |slot: &UiSlot| matches!(slot, UiSlot::Toolbar);
                let mut placements = PlacementHost {
                    commands: &viewer.snapshot.commands,
                    states: viewer.command_states,
                    draws: viewer.command_draws,
                    invocations: &mut viewer.requests.invocations,
                };
                let rows = rows_for_slot(placements.commands, placements.states, &matches, &target);
                for placed_command in &rows {
                    let Some(rect) = placements.draw(ui, placed_command, &slot, &target) else {
                        continue;
                    };
                    let key = format!("toolbar@{}", placed_command.id);
                    remember_command_rect(
                        &mut session.command_rects,
                        true,
                        &key,
                        &placed_command.id,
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
/// tooltip carries it with `shortcut`, when one is bound, and the editor UI
/// debugger records it.
pub fn play_button(
    ui: &mut egui::Ui,
    icon: icons::Icon,
    label: &str,
    shortcut: Option<&str>,
) -> bool {
    let text_height = ui.text_style_height(&egui::TextStyle::Button);
    let padding = ui.spacing().button_padding;
    let side = (text_height + 2.0 * padding.y).max(ui.spacing().interact_size.y);
    let response = widgets::record_response(
        ElementRole::Button,
        Some(label),
        ui.add(icons::IconButton::new(icon, "").fixed_size(egui::Vec2::new(
            side + style::editor_tokens().menu_bar.play_button_extra_width,
            side,
        ))),
    );
    let response_with_tooltip = match shortcut {
        Some(shortcut) => tooltip::on_hover_shortcut(response, label, shortcut),
        None => tooltip::on_hover_text(response, label),
    };
    response_with_tooltip.clicked()
}

/// Queues one play control's command, unrecorded, and logs the press.
pub fn run_play_control(control: &str, command: EditorCommand, viewer: &mut EditorPanelViewer<'_>) {
    viewer.pending.push(vec![command]);
    pill_core::debug!(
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
    viewer: &mut EditorPanelViewer<'_>,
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
            menubar::MenuEntry::Separator => add_menu_separator(ui),
            menubar::MenuEntry::Action {
                label,
                action,
                enabled,
                checked,
                shortcut,
                is_destructive,
            } => {
                let mut row = MenuRow::new(&label)
                    .with_check(checked.unwrap_or(false))
                    .with_shortcut(shortcut.as_deref())
                    .with_enabled(enabled);
                if is_destructive {
                    row = row.with_destructive_look();
                }
                let row_response = add_menu_row(ui, row);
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
    claim_pointer(ui.min_rect(), &mut viewer.overlay_regions);
}

/// Runs one menu item through the same calls the tabs, the viewport toolbar and
/// the scripted channel make.
///
/// `menu_name` is the name the menu logs itself under (`file`, `window`, ...,
/// or `palette`), so every surface that runs a command logs the same field.
pub fn run_menu_action(
    menu_name: &str,
    label: &str,
    action: menubar::MenuAction,
    session: &mut MenubarSession,
    viewer: &mut EditorPanelViewer<'_>,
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
        menubar::MenuAction::ActivatePanel(tab) => viewer.requests.pending_panel = Some(tab),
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
            pill_core::debug!(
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
                viewer.requests.pending_panel = Some(EditorPanel::EditorUiDebugger);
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

/// Draws the About window: the logo, the editor's name and the shell's version.
///
/// While the window is open its rectangle joins the frame's overlay regions,
/// so a click on it is the UI's and never a scene pick.
pub fn about_window(
    context: &egui::Context,
    open: &mut bool,
    overlay_regions: &mut Vec<ShellRect>,
) {
    let menu_bar_metrics = style::editor_tokens().menu_bar;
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
                let mark_height = menu_bar_metrics.about_mark_height;
                let mark_size = egui::vec2(
                    mark_height * menubar::measure_mark_width(&menu_bar_metrics)
                        / menu_bar_metrics.mark_height,
                    mark_height,
                );
                let (slot, _response) = ui.allocate_exact_size(mark_size, egui::Sense::hover());
                let logo_tint = ui.visuals().text_color();
                let logo = ui.painter().layout_no_wrap(
                    pill_editor_core::brand::GLYPH.to_string(),
                    make_logo_font(mark_height),
                    logo_tint,
                );
                ui.painter().galley(slot.min, logo, logo_tint);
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
        let strip = caption_strip(egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(800.0, 600.0),
        ));
        let toolbar = egui::Rect::from_min_max(egui::pos2(360.0, 4.0), egui::pos2(440.0, 26.0));
        let band = play_band_rect(strip, toolbar);
        assert_eq!(band.left(), 360.0 - menu_bar_metrics.play_band_padding);
        assert_eq!(band.right(), 440.0 + menu_bar_metrics.play_band_padding);
        assert_eq!(band.top(), strip.top());
        assert_eq!(band.bottom(), strip.bottom());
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
    fn toolbar_pass(
        context: &egui::Context,
        snapshot: &EditorSnapshot,
        pending: &mut PendingEditorCommands,
        session: &mut MenubarSession,
    ) -> Option<ShellRect> {
        let mut debugger = EditorUiDebugger::default();
        let (group, _painted_texts) =
            run_toolbar_pass_with_debugger(context, snapshot, pending, session, &mut debugger);
        group
    }

    #[cfg(test)]
    fn collect_toolbar_texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<(String, egui::Rect)> {
        let mut collected = Vec::new();
        visit_painted_shapes(shapes, |shape| {
            if let egui::Shape::Text(text) = shape {
                collected.push((text.galley.text().to_string(), text.visual_bounding_rect()));
            }
        });
        collected
    }

    /// Runs one pass of the bar with a viewer over the default sessions,
    /// hands it to `paint`, and returns the shapes the pass painted.
    #[cfg(test)]
    fn run_bar_pass(
        egui_context: &egui::Context,
        snapshot: &EditorSnapshot,
        pending: &mut PendingEditorCommands,
        session: &mut MenubarSession,
        debugger: &mut EditorUiDebugger,
        mut paint: impl FnMut(&mut egui::Ui, &mut MenubarSession, &mut EditorPanelViewer<'_>),
    ) -> Vec<egui::epaint::ClippedShape> {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 720.0),
            )),
            events: Vec::new(),
            ..Default::default()
        };
        let mut frame_output = egui_context.run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let mut inspector = InspectorSession::default();
                let mut browser = ProjectBrowser::default();
                let mut navigation = NavigationSession::default();
                let mut dialog: Option<AssetDialog> = None;
                let mut deferred = FrameRequests::default();
                let mut console_filters = ConsoleFilterSettings::default();
                let mut requests = ShellRequests::default();
                let mut stats = StatisticsSession::default();
                let panels = PanelRegistry::default();
                let mut budget = PanelBudget::default();
                let mut panel_commands = Vec::new();
                let mut panel_windows = Vec::new();
                let mut clipboard = pill_editor_core::clipboard::EditorClipboard::default();
                let mut previews = pill_editor_core::session::PreviewStates::default();
                let mut selection = EditorSelection::default();
                let mut viewer = EditorPanelViewer {
                    unfocused_front_tabs: Vec::new(),
                    snapshot,
                    selection: &mut selection,
                    ui_debugger: debugger,
                    asset_dialog: &mut dialog,
                    pending,
                    viewport_toolbar: &mut ViewportToolbarSession::default(),
                    navigation: &mut navigation,
                    sections: &mut section::SectionSession::default(),
                    browser: &mut browser,
                    inspector: &mut inspector,
                    reveal: &mut RevealSession::default(),
                    scene_rects: Vec::new(),
                    game_rect: None,
                    overlay_regions: Vec::new(),
                    hot_badge: None,
                    pressed_badge: None,
                    frames_per_second: 60.0,
                    deferred: &mut deferred,
                    console_filters: &mut console_filters,
                    console_session: &mut ConsoleSession::default(),
                    requests: &mut requests,
                    stats: &mut stats,
                    panels: &panels,
                    panel_budget: &mut budget,
                    panel_commands: &mut panel_commands,
                    command_states: &pill_editor_core::placements::CommandStates::default(),
                    command_draws: &pill_editor_core::placements::CommandDraws::default(),
                    panel_entities: &[],
                    panel_detail: None,
                    panel_answer: None,
                    panel_window_requests: &mut panel_windows,
                    pending_panel_window: None,
                    pending_panel_window_used: false,
                    clipboard: &mut clipboard,
                    previews: &mut previews,
                    badges: &[],
                    marquee: None,
                    gizmo_label: None,
                    game_capture: None,
                };
                paint(ui, session, &mut viewer);
            });
        });
        frame_output.textures_delta.clear();
        frame_output.shapes
    }

    #[cfg(test)]
    fn run_toolbar_pass_with_debugger(
        egui_context: &egui::Context,
        snapshot: &EditorSnapshot,
        pending: &mut PendingEditorCommands,
        session: &mut MenubarSession,
        debugger: &mut EditorUiDebugger,
    ) -> (Option<ShellRect>, Vec<(String, egui::Rect)>) {
        let mut group = None;
        let shapes = run_bar_pass(
            egui_context,
            snapshot,
            pending,
            session,
            debugger,
            |ui, session, viewer| {
                play_toolbar(ui, session, viewer);
                group = viewer.overlay_regions.last().copied();
            },
        );
        let collected_texts = collect_toolbar_texts(&shapes);
        (group, collected_texts)
    }

    #[test]
    fn the_play_toolbar_claims_its_rectangle_over_the_bar() {
        let menu_bar_metrics = style::editor_tokens().menu_bar;
        let engine = Engine::new();
        let snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        let mut pending = PendingEditorCommands::default();
        let mut session = MenubarSession::default();
        let context = egui::Context::default();
        style::apply(&context);

        // The group is centred on its size from the pass before, so a first
        // pass measures it and the second is the settled placement.
        toolbar_pass(&context, &snapshot, &mut pending, &mut session)
            .expect("the toolbar claims its rectangle on the first pass");
        let group = toolbar_pass(&context, &snapshot, &mut pending, &mut session)
            .expect("the toolbar claims its rectangle");

        assert!(group.width > 0.0 && group.height > 0.0, "the bar drew");
        let group_middle = group.y + group.height * 0.5;
        assert!(
            (group_middle - menu_bar_metrics.height * 0.5).abs() <= 0.5,
            "the toolbar is centred on the bar's middle, but its middle is at {group_middle}"
        );
        assert!(
            group.y < menu_bar_metrics.height,
            "the toolbar sits in the menu bar, but it starts at {}",
            group.y
        );
        assert!(
            group.width < 600.0,
            "three controls, not the whole strip: the group is {} wide",
            group.width
        );
        assert!(pending.batches.is_empty(), "an idle pass queues nothing");
    }

    #[cfg(test)]
    fn run_control(
        snapshot: &EditorSnapshot,
        control: &str,
        command: EditorCommand,
    ) -> Vec<EditorCommand> {
        let mut pending = PendingEditorCommands::default();
        let mut inspector = InspectorSession::default();
        let mut browser = ProjectBrowser::default();
        let mut navigation = NavigationSession::default();
        let mut dialog: Option<AssetDialog> = None;
        let mut deferred = FrameRequests::default();
        let mut console_filters = ConsoleFilterSettings::default();
        let mut requests = ShellRequests::default();
        let mut stats = StatisticsSession::default();
        let panels = PanelRegistry::default();
        let mut budget = PanelBudget::default();
        let mut panel_commands = Vec::new();
        let mut panel_windows = Vec::new();
        let mut clipboard = pill_editor_core::clipboard::EditorClipboard::default();
        let mut previews = pill_editor_core::session::PreviewStates::default();
        let mut selection = EditorSelection::default();
        let mut viewer = EditorPanelViewer {
            unfocused_front_tabs: Vec::new(),
            snapshot,
            selection: &mut selection,
            ui_debugger: &mut EditorUiDebugger::default(),
            asset_dialog: &mut dialog,
            pending: &mut pending,
            viewport_toolbar: &mut ViewportToolbarSession::default(),
            navigation: &mut navigation,
            sections: &mut section::SectionSession::default(),
            browser: &mut browser,
            inspector: &mut inspector,
            reveal: &mut RevealSession::default(),
            scene_rects: Vec::new(),
            game_rect: None,
            overlay_regions: Vec::new(),
            hot_badge: None,
            pressed_badge: None,
            frames_per_second: 60.0,
            deferred: &mut deferred,
            console_filters: &mut console_filters,
            console_session: &mut ConsoleSession::default(),
            requests: &mut requests,
            stats: &mut stats,
            panels: &panels,
            panel_budget: &mut budget,
            panel_commands: &mut panel_commands,
            command_states: &pill_editor_core::placements::CommandStates::default(),
            command_draws: &pill_editor_core::placements::CommandDraws::default(),
            panel_entities: &[],
            panel_detail: None,
            panel_answer: None,
            panel_window_requests: &mut panel_windows,
            pending_panel_window: None,
            pending_panel_window_used: false,
            clipboard: &mut clipboard,
            previews: &mut previews,
            badges: &[],
            marquee: None,
            gizmo_label: None,
            game_capture: None,
        };
        run_play_control(control, command, &mut viewer);
        assert_eq!(pending.batches.len(), 1, "one press queues one batch");
        let batch = &pending.batches[0];
        assert!(!batch.record, "a session is not an undo step");
        batch.commands.clone()
    }

    #[test]
    fn the_play_controls_queue_their_commands_unrecorded() {
        let mut engine = Engine::new();
        engine.set_run_mode(pill_engine::RunMode::Editing);
        let editing = EditorSnapshot::capture_engine_tiers(&engine, 0);
        assert_eq!(
            run_control(
                &editing,
                "play",
                pill_editor_core::menubar::play_toggle_command(pill_engine::RunMode::Editing),
            ),
            vec![EditorCommand::EnterPlay],
            "the first control starts a session while the editor is editing"
        );

        engine.set_run_mode(pill_engine::RunMode::Playing);
        let mut playing = EditorSnapshot::capture_engine_tiers(&engine, 0);
        assert_eq!(
            run_control(
                &playing,
                "play",
                pill_editor_core::menubar::play_toggle_command(pill_engine::RunMode::Playing),
            ),
            vec![EditorCommand::ExitPlay],
            "the first control ends a running session"
        );

        assert_eq!(
            run_control(
                &playing,
                "pause",
                pill_editor_core::systems::pause_toggle_command(false)
            ),
            vec![EditorCommand::SetPaused { paused: true }],
            "a running session pauses"
        );
        playing.paused = true;
        assert_eq!(
            run_control(
                &playing,
                "pause",
                pill_editor_core::systems::pause_toggle_command(true)
            ),
            vec![EditorCommand::SetPaused { paused: false }],
            "a paused session resumes"
        );
        assert_eq!(
            run_control(&playing, "step", EditorCommand::StepOnce),
            vec![EditorCommand::StepOnce],
            "the third control steps one frame"
        );
    }

    #[test]
    fn the_play_controls_share_one_width_in_every_state() {
        let engine = Engine::new();
        let base = EditorSnapshot::capture_engine_tiers(&engine, 0);
        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let mut rects_by_state = Vec::new();
        for (state, run_mode, paused) in [
            ("editing", pill_engine::RunMode::Editing, false),
            ("playing", pill_engine::RunMode::Playing, false),
            ("paused", pill_engine::RunMode::Playing, true),
        ] {
            let mut snapshot = base.clone();
            snapshot.run_mode = run_mode;
            snapshot.paused = paused;
            let mut pending = PendingEditorCommands::default();
            let mut session = MenubarSession::default();
            let mut rects = Vec::new();
            // The anchored area settles on its second pass, the way it does in a
            // live editor; the first pass only measures its content.
            for _ in 0..2 {
                let mut debugger = EditorUiDebugger::default();
                debugger.set_enabled(true);
                begin_pass(&debugger);
                let _ = run_toolbar_pass_with_debugger(
                    &egui_context,
                    &snapshot,
                    &mut pending,
                    &mut session,
                    &mut debugger,
                );
                end_pass(&mut debugger);
                rects = debugger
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
    fn the_play_controls_draw_the_states_icon() {
        let engine = Engine::new();
        let base = EditorSnapshot::capture_engine_tiers(&engine, 0);
        let egui_context = egui::Context::default();
        style::apply(&egui_context);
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
                    icons::Icon::Play,
                    icons::Icon::SkipForward,
                ],
            ),
        ] {
            let mut snapshot = base.clone();
            snapshot.run_mode = run_mode;
            snapshot.paused = paused;
            let mut pending = PendingEditorCommands::default();
            let mut session = MenubarSession::default();
            let mut group_and_texts = (None, Vec::new());
            // The anchored area settles on its second pass, the way it does in a
            // live editor; the first pass only measures its content.
            for _ in 0..2 {
                let mut debugger = EditorUiDebugger::default();
                group_and_texts = run_toolbar_pass_with_debugger(
                    &egui_context,
                    &snapshot,
                    &mut pending,
                    &mut session,
                    &mut debugger,
                );
            }
            let (claimed_group, painted_texts) = group_and_texts;
            let group = claimed_group.expect("the toolbar drew");
            let toolbar = egui::Rect::from_min_size(
                egui::pos2(group.x, group.y),
                egui::vec2(group.width, group.height),
            );
            let inside: Vec<(String, egui::Rect)> = painted_texts
                .into_iter()
                .filter(|(_, rect)| toolbar.intersects(*rect))
                .collect();
            for icon in expected_icons {
                let (_, line_glyph) = icon.duotone();
                assert!(
                    inside
                        .iter()
                        .any(|(text, _)| *text == line_glyph.to_string()),
                    "{state}: the toolbar paints {icon:?}: {inside:?}"
                );
            }
            for word in ["Play", "Stop", "Pause", "Resume", "Step"] {
                assert!(
                    !inside.iter().any(|(text, _)| text == word),
                    "{state}: the toolbar paints the text {word}: {inside:?}"
                );
            }
        }
    }

    /// Returns the rectangle and the baseline a pass painted `text` at, if it
    /// painted it at all.
    #[cfg(test)]
    fn find_painted_text(
        shapes: &[egui::epaint::ClippedShape],
        text: &str,
    ) -> Option<(egui::Rect, f32)> {
        let mut painted_text = None;
        visit_painted_shapes(shapes, |shape| match shape {
            egui::Shape::Text(shape) if shape.galley.text() == text => {
                let rect = egui::Rect::from_min_size(shape.pos, shape.galley.size());
                painted_text = Some((rect, shape.pos.y + measure_galley_baseline(&shape.galley)));
            }
            _ => {}
        });
        painted_text
    }

    /// The About window draws the same logo glyph the menu bar does.
    #[test]
    fn the_about_window_paints_the_logo_glyph() {
        let egui_context = egui::Context::default();
        style::apply(&egui_context);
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
        let mut passes = None;
        for _ in 0..2 {
            let mut pass = egui_context.run_ui(raw_input.clone(), |_ui| {
                about_window(&egui_context, &mut open, &mut overlay_regions);
            });
            pass.textures_delta.clear();
            passes = Some(pass);
        }
        let settled = passes.expect("the passes ran");

        let logo_text = pill_editor_core::brand::GLYPH.to_string();
        assert!(
            find_painted_text(&settled.shapes, &logo_text).is_some(),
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
        let snapshot = EditorSnapshot::capture_engine_tiers(&engine, 0);
        let mut pending = PendingEditorCommands::default();
        let mut session = MenubarSession::default();
        let mut debugger = EditorUiDebugger::default();
        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let shapes = run_bar_pass(
            &egui_context,
            &snapshot,
            &mut pending,
            &mut session,
            &mut debugger,
            menu_bar,
        );

        let logo_text = pill_editor_core::brand::GLYPH.to_string();
        let (logo_rect, logo_baseline) =
            find_painted_text(&shapes, &logo_text).expect("the logo is painted");
        let band = session
            .geometry
            .get(&MenubarSlot::Bar)
            .expect("the bar records the band it laid out");
        // The bar starts where the harness's panel places it, so its middle is
        // measured from the band's own top margin.
        let bar_top = band.top() - menubar::measure_row_top(&menu_bar_metrics);
        assert!(
            (band.height() - menu_bar_metrics.row_height).abs() <= 0.01,
            "the menu row's band keeps its height: {band:?}"
        );
        assert!(
            (band.center().y - (bar_top + menu_bar_metrics.height * 0.5)).abs() <= 0.01,
            "the menu row's band is centred in the bar: {band:?}"
        );
        assert!(
            (logo_rect.left() - (band.left() + menu_bar_metrics.mark_left)).abs() < 0.01,
            "the logo starts at {} instead of {}",
            logo_rect.left(),
            band.left() + menu_bar_metrics.mark_left
        );
        assert!(
            (logo_rect.width() - menubar::measure_mark_width(&menu_bar_metrics)).abs() < 0.01,
            "the logo is {} wide, not {}",
            logo_rect.width(),
            menubar::measure_mark_width(&menu_bar_metrics)
        );

        let collected_texts = collect_toolbar_texts(&shapes);
        let (_, title) = collected_texts
            .iter()
            .find(|(text, _)| text == menubar::Menu::ALL[0].title())
            .expect("the first title is painted");
        assert!(
            (logo_baseline - title.bottom()).abs() <= 0.75,
            "the wordmark's baseline sits at {logo_baseline}, the titles stand on {}",
            title.bottom()
        );
    }
}
