//! The commands a place offers and the button every place draws them with.
//!
//! # Responsibilities
//!
//! - Collect the commands a place offers, and draw a menu section from them
//!   with its separator.
//! - Draw one placed command: an icon button from the command's title, icon
//!   and the state published for its target, or the module's own draw
//!   function when it registered one for that command and place.
//! - Report the invocation a click produces, into the pass's request list, so
//!   the executable hands it to the module that owns the id.
//!
//! # Design
//!
//! The data path is the default: the button is drawn here, in the editor's own
//! look, with the hover fill, the icon, the published dots and the hover text.
//! A module draw function is the exception, for a command whose look no data
//! describes (the Blender logo). Its click reports through the same invocation
//! path, so a place never learns which of the two drew it.
//!
//! The button reports the rectangle it drew at, so the caller can log where a
//! suite should click - the module draw path reports none, because the module
//! owns that geometry.

// Current crate
// Deliberately unused in this build. A patch crate replays this file's
// opening `use` lines, so a patched body that calls a sibling in the shell
// module finds it through this glob.
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
#[allow(unused_imports)]
use pill_editor_shell::shell::*;

// =============================================================================
// Types
// =============================================================================

/// What a place needs to draw the commands modules put there: the registered
/// commands, the state published for each target, the draw functions, and the
/// list a click adds its invocation to.
pub struct PlacementHost<'a> {
    /// Every registered command, as the frame's snapshot carries it.
    pub commands: &'a [CommandView],
    /// The states the modules published for their commands.
    pub states: &'a CommandStates,
    /// The draw functions the modules registered for a free-form place.
    pub draws: &'a CommandDraws,
    /// The commands this pass asked modules to run.
    pub invocations: &'a mut Vec<CommandInvocation>,
}

impl PlacementHost<'_> {
    /// Collects the commands `matches_slot` accepts on `target`, adds a
    /// separator when there is at least one, draws each as a menu row, and
    /// answers whether any row was drawn.
    pub fn draw_menu_section(
        &mut self,
        ui: &mut egui::Ui,
        slot: &UiSlot,
        target: &CommandTarget,
        matches_slot: &dyn Fn(&UiSlot) -> bool,
    ) -> bool {
        let rows = rows_for_slot(self.commands, self.states, matches_slot, target);
        if rows.is_empty() {
            return false;
        }
        add_menu_separator(ui);
        for command in &rows {
            self.draw_row(ui, command, slot, target);
        }
        true
    }

    /// Draws one placed command with [`draw_placed_command`], through this
    /// host's data and queues.
    pub fn draw_button(
        &mut self,
        ui: &mut egui::Ui,
        command: &CommandView,
        slot: &UiSlot,
        target: &CommandTarget,
    ) -> Option<egui::Rect> {
        draw_placed_command(
            ui,
            command,
            slot,
            target,
            self.states,
            self.draws,
            self.invocations,
        )
    }

    /// Draws one placed command as a menu row with [`draw_placed_menu_row`].
    pub fn draw_row(
        &mut self,
        ui: &mut egui::Ui,
        command: &CommandView,
        slot: &UiSlot,
        target: &CommandTarget,
    ) -> bool {
        draw_placed_menu_row(
            ui,
            command,
            slot,
            target,
            self.states,
            self.draws,
            self.invocations,
        )
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Returns the commands that place something in the slots `matches_slot`
/// accepts and are visible on `target`, in registration order.
///
/// A place collects its rows first and draws them second, so a hidden command
/// takes no row at all - no separator and no gap left behind it.
pub fn rows_for_slot(
    commands: &[CommandView],
    states: &CommandStates,
    matches_slot: &dyn Fn(&UiSlot) -> bool,
    target: &CommandTarget,
) -> Vec<CommandView> {
    commands
        .iter()
        .filter(|command| command.placements.iter().any(matches_slot))
        .filter(|command| states.is_visible(&command.id, target))
        .cloned()
        .collect()
}

/// Returns the rows the viewport toolbar offers: the `ViewportToolbox`
/// placements.
pub fn collect_viewport_toolbar_rows(
    commands: &[CommandView],
    states: &CommandStates,
    target: &CommandTarget,
) -> Vec<CommandView> {
    rows_for_slot(
        commands,
        states,
        &|slot: &UiSlot| matches!(slot, UiSlot::ViewportToolbox),
        target,
    )
}

/// Returns the hover text a placed command shows: its published tooltip lines
/// when there are any, the command's title otherwise.
pub fn format_placed_command_tooltip(
    published_state: Option<&CommandState>,
    command_title: &str,
) -> String {
    published_state
        .and_then(|published_state| published_state.tooltip_lines.as_ref())
        .map(|lines| lines.join("\n"))
        .unwrap_or_else(|| command_title.to_string())
}

/// Returns whether a placed command is in its checked state.
pub fn is_placed_command_checked(published_state: Option<&CommandState>) -> bool {
    published_state
        .and_then(|published_state| published_state.checked)
        .unwrap_or(false)
}

/// Queues a click on `id` for `target`, so the executable hands it to the
/// module that owns the id.
pub fn push_placed_invocation(
    invocations: &mut Vec<CommandInvocation>,
    id: &str,
    target: &CommandTarget,
) {
    invocations.push(CommandInvocation {
        id: id.to_string(),
        target: target.clone(),
    });
}

/// Draws one placed command and reports a click on it.
///
/// Returns the rectangle the editor drew, or `None` when the command is hidden
/// or a module's own draw function drew it.
pub fn draw_placed_command(
    ui: &mut egui::Ui,
    command: &CommandView,
    slot: &UiSlot,
    target: &CommandTarget,
    states: &CommandStates,
    draws: &CommandDraws,
    invocations: &mut Vec<CommandInvocation>,
) -> Option<egui::Rect> {
    let placed_metrics = style::editor_tokens().placed_command;
    // Step 1: a hidden command draws nothing at all, so its place closes up.
    if !states.is_visible(&command.id, target) {
        return None;
    }
    let published_state = states.find_state(&command.id, target);
    let enabled = states.is_enabled(&command.id, target);
    // Step 2: a module's own draw is the exception, and reports its own click.
    if let Some(draw) = draws.find_draw_function(&command.id, slot) {
        let mut command_draw_context = CommandDrawContext {
            command_id: &command.id,
            target,
            published_state,
            invocations,
        };
        ui.push_id((command.id.as_str(), slot.name()), |ui| {
            draw(ui, &mut command_draw_context);
        });
        return None;
    }
    // Step 3: from data. The icon is the usual look; a command with no icon
    // draws its label instead.
    let command_label = published_state
        .and_then(|published_state| published_state.label.clone())
        .unwrap_or_else(|| command.title.clone());
    let hover_text = format_placed_command_tooltip(published_state, &command.title);
    let button_rect = match command.icon {
        Some(icon) => {
            let (button_rect, response) = ui.allocate_exact_size(
                egui::vec2(placed_metrics.size, placed_metrics.size),
                egui::Sense::click(),
            );
            if response.hovered() && enabled {
                ui.painter().rect_filled(
                    button_rect,
                    placed_metrics.hover_corner_radius,
                    ui.visuals().widgets.hovered.weak_bg_fill,
                );
            }
            let checked = is_placed_command_checked(published_state);
            let color = if !enabled {
                style::text_muted()
            } else if checked {
                style::accent()
            } else {
                style::text_strong()
            };
            icons::paint_duotone(
                ui.painter(),
                button_rect.shrink(placed_metrics.icon_inset),
                icon,
                color,
            );
            if let Some(published_state) = published_state {
                paint_state_dots(ui.painter(), button_rect, published_state);
            }
            let response = add_hover_feedback(response, enabled, &hover_text);
            if response.clicked() && enabled {
                push_placed_invocation(invocations, &command.id, target);
            }
            button_rect
        }
        None => {
            let button_response = tooltip::on_hover_text(
                widgets::record_response(
                    ElementRole::Button,
                    Some(command_label.as_str()),
                    ui.add_enabled(enabled, egui::Button::new(command_label.as_str())),
                ),
                hover_text.as_str(),
            );
            if button_response.clicked() && enabled {
                push_placed_invocation(invocations, &command.id, target);
            }
            button_response.rect
        }
    };
    Some(button_rect)
}

/// Draws one placed command as a menu row and reports a click on it.
///
/// A row from data is the shared [`MenuRow`]. A command whose module
/// registered a draw function for this place draws its own row instead.
/// Returns whether a row was drawn: false when the command is hidden for its
/// target.
pub fn draw_placed_menu_row(
    ui: &mut egui::Ui,
    command: &CommandView,
    slot: &UiSlot,
    target: &CommandTarget,
    states: &CommandStates,
    draws: &CommandDraws,
    invocations: &mut Vec<CommandInvocation>,
) -> bool {
    if !states.is_visible(&command.id, target) {
        return false;
    }
    let published_state = states.find_state(&command.id, target);
    let enabled = states.is_enabled(&command.id, target);
    if let Some(draw) = draws.find_draw_function(&command.id, slot) {
        let mut command_draw_context = CommandDrawContext {
            command_id: &command.id,
            target,
            published_state,
            invocations,
        };
        ui.push_id((command.id.as_str(), slot.name()), |ui| {
            draw(ui, &mut command_draw_context);
        });
        return true;
    }
    let command_label = published_state
        .and_then(|published_state| published_state.label.clone())
        .unwrap_or_else(|| command.title.clone());
    let hover_text = format_placed_command_tooltip(published_state, &command.title);
    let icon = command.icon.unwrap_or(icons::Icon::Plus);
    let row = MenuRow::new(&command_label)
        .with_icon(icon)
        .with_check(is_placed_command_checked(published_state))
        .with_shortcut(command.shortcut.as_deref())
        .with_enabled(enabled);
    let response = tooltip::on_hover_text(add_menu_row(ui, row), hover_text.as_str());
    if response.clicked() && enabled {
        push_placed_invocation(invocations, &command.id, target);
        ui.close();
    }
    true
}

/// Paints a state's dots: the status dot in the lower-right corner and the
/// attention dot in the upper-right one.
pub fn paint_state_dots(
    painter: &egui::Painter,
    button_rect: egui::Rect,
    published_state: &CommandState,
) {
    let placed_metrics = style::editor_tokens().placed_command;
    let ring_color = style::panel();
    let paint_dot = |center: egui::Pos2, rgba: [u8; 4]| {
        painter.circle_filled(center, placed_metrics.dot_radius + 1.0, ring_color);
        painter.circle_filled(
            center,
            placed_metrics.dot_radius,
            style::build_published_color(rgba),
        );
    };
    if let Some(indicator) = published_state.indicator_color {
        paint_dot(
            button_rect.right_bottom()
                - egui::vec2(placed_metrics.dot_radius, placed_metrics.dot_radius),
            indicator,
        );
    }
    if let Some(attention) = published_state.attention_color {
        paint_dot(
            egui::pos2(
                button_rect.max.x - placed_metrics.dot_radius,
                button_rect.min.y + placed_metrics.dot_radius,
            ),
            attention,
        );
    }
}

/// Adds the hover text and, when the command can act, the pointing cursor.
pub fn add_hover_feedback(
    response: egui::Response,
    enabled: bool,
    hover_text: &str,
) -> egui::Response {
    let response = if enabled {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    };
    tooltip::on_hover_text(response, hover_text)
}

/// Logs one placed command's button when it moved, so a suite can click it.
///
/// `rect_key` names the place and the command
/// (`MeshRendererComponent@gadget.snap`), and `command_rects` is the session's
/// memory of the logged rectangles, so a button that stays put logs once. When
/// `log_rects` is off, the rectangle is still remembered and only the line is
/// skipped.
pub fn remember_command_rect(
    command_rects: &mut LoggedRects<String>,
    log_rects: bool,
    rect_key: &str,
    command: &str,
    slot: &UiSlot,
    command_rect: egui::Rect,
) {
    if log_rect_once(
        command_rects,
        log_rects,
        rect_key.to_string(),
        command_rect,
        false,
    )
    .is_none()
    {
        return;
    }
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        command,
        slot = slot.name(),
        x = command_rect.min.x,
        y = command_rect.min.y,
        width = command_rect.width(),
        height = command_rect.height(),
        "command button rect"
    );
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::test_support::*;

    /// One registered command carrying the placements named, as the frame's
    /// snapshot carries it.
    #[cfg(test)]
    fn build_placed_command_view(id: &str, placements: Vec<UiSlot>) -> CommandView {
        CommandView {
            id: id.to_string(),
            title: "Placed".to_string(),
            menu_path: Vec::new(),
            has_separator_before: false,
            command_owner: "test_editor".to_string(),
            icon: Some(icons::Icon::CheckCircle),
            shortcut: None,
            placements,
        }
    }

    /// The command ids of `rows`, keeping the order the place offered them in.
    #[cfg(test)]
    fn row_ids(rows: Vec<CommandView>) -> Vec<String> {
        rows.into_iter().map(|row| row.id).collect()
    }

    /// How many times the test draw function below ran.
    static DRAWN_COMMAND_CALL_COUNT: std::sync::atomic::AtomicUsize =
        std::sync::atomic::AtomicUsize::new(0);

    /// A command a module placed on a component header draws from data, follows
    /// the state published for its target, and reports that target on a click.
    #[test]
    fn a_placed_command_draws_from_data_and_reports_its_target() {
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let entity = Entity::from_raw(3, 0);
        let slot = UiSlot::inspector_component_header("ModuleTest");
        let target = CommandTarget::Entity {
            entity,
            component: Some("pill_test::ModuleTest".to_string()),
        };
        let command = CommandView {
            id: "test_editor.open".to_string(),
            title: "Open".to_string(),
            menu_path: Vec::new(),
            has_separator_before: false,
            command_owner: "test_editor".to_string(),
            icon: Some(icons::Icon::CheckCircle),
            shortcut: None,
            placements: vec![slot.clone()],
        };
        let states = CommandStates::default();
        let draws = CommandDraws::default();
        let mut invocations: Vec<CommandInvocation> = Vec::new();

        // Step 1: the button draws, and its rectangle is what a click aims at.
        let mut drawn_rect = None;
        run_pass(&egui_context, &mut |ui| {
            drawn_rect = draw_placed_command(
                ui,
                &command,
                &slot,
                &target,
                &states,
                &draws,
                &mut invocations,
            );
        });
        let center = drawn_rect
            .expect("a visible command draws a button")
            .center();
        assert!(invocations.is_empty(), "drawing reports no click");

        // Step 2: a click reports the command and the target it was drawn for.
        let click_events = vec![
            egui::Event::PointerMoved(center),
            egui::Event::PointerButton {
                pos: center,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            },
            egui::Event::PointerButton {
                pos: center,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            },
        ];
        run_pass_with(&egui_context, click_events, &mut |ui| {
            draw_placed_command(
                ui,
                &command,
                &slot,
                &target,
                &states,
                &draws,
                &mut invocations,
            );
        });
        assert_eq!(
            invocations,
            vec![CommandInvocation {
                id: "test_editor.open".to_string(),
                target: target.clone(),
            }]
        );

        // Step 3: a hidden command draws nothing and reserves nothing.
        let mut hidden = CommandStates::default();
        hidden.publish(
            "test_editor.open",
            std::collections::HashMap::from([(target.clone(), CommandState::hidden())]),
        );
        invocations.clear();
        let mut drawn_rect = None;
        run_pass(&egui_context, &mut |ui| {
            drawn_rect = draw_placed_command(
                ui,
                &command,
                &slot,
                &target,
                &hidden,
                &draws,
                &mut invocations,
            );
        });
        assert!(drawn_rect.is_none(), "a hidden command draws nothing");
    }

    /// A registered draw function is the exception the place uses instead of the
    /// data button, and its click reports through the same invocation path.
    #[test]
    fn a_registered_draw_function_replaces_the_data_button() {
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let entity = Entity::from_raw(4, 0);
        let slot = UiSlot::inspector_component_header("ModuleTest");
        let target = CommandTarget::Entity {
            entity,
            component: Some("pill_test::ModuleTest".to_string()),
        };
        let command = CommandView {
            id: "test_editor.drawn".to_string(),
            title: "Drawn".to_string(),
            menu_path: Vec::new(),
            has_separator_before: false,
            command_owner: "test_editor".to_string(),
            icon: Some(icons::Icon::CheckCircle),
            shortcut: None,
            placements: vec![slot.clone()],
        };
        // A closure that touches only a static captures nothing, so it can be
        // the fn pointer the registry stores.
        let test_drawer: fn(&mut egui::Ui, &mut CommandDrawContext<'_>) = |ui, context| {
            DRAWN_COMMAND_CALL_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if ui.button("drawn").clicked() {
                context.invoke();
            }
        };
        let mut draws = CommandDraws::default();
        let module_liveness =
            std::sync::Arc::new(pill_editor_core::panels::ModuleLiveness::default());
        draws.register(
            &pill_editor_core::placements::CommandDrawRequest {
                command_id: "test_editor.drawn",
                slot: slot.clone(),
                source: "test_editor",
                draw: test_drawer,
            },
            &module_liveness,
        );
        let states = CommandStates::default();
        let mut invocations: Vec<CommandInvocation> = Vec::new();
        let call_count_before = DRAWN_COMMAND_CALL_COUNT.load(std::sync::atomic::Ordering::Relaxed);

        // Step 1: the module drew it, so the place reports no rectangle of its own.
        let mut drawn_rect = Some(egui::Rect::NOTHING);
        run_pass(&egui_context, &mut |ui| {
            drawn_rect = draw_placed_command(
                ui,
                &command,
                &slot,
                &target,
                &states,
                &draws,
                &mut invocations,
            );
        });
        assert!(drawn_rect.is_none(), "a module draw reports no rectangle");
        assert_eq!(
            DRAWN_COMMAND_CALL_COUNT.load(std::sync::atomic::Ordering::Relaxed),
            call_count_before + 1,
            "the registered draw ran instead of the data button"
        );
        assert!(invocations.is_empty(), "drawing reports no click");

        // Step 2: its own button reports the click through the same path.
        let click_events = vec![
            egui::Event::PointerMoved(egui::pos2(10.0, 10.0)),
            egui::Event::PointerButton {
                pos: egui::pos2(10.0, 10.0),
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            },
            egui::Event::PointerButton {
                pos: egui::pos2(10.0, 10.0),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            },
        ];
        run_pass_with(&egui_context, click_events, &mut |ui| {
            draw_placed_command(
                ui,
                &command,
                &slot,
                &target,
                &states,
                &draws,
                &mut invocations,
            );
        });
        assert_eq!(
            invocations,
            vec![CommandInvocation {
                id: "test_editor.drawn".to_string(),
                target,
            }]
        );
    }

    /// A menu row draws from data, a click on it reports the command and its
    /// target, and the published state can grey it out or take it away.
    #[test]
    fn a_menu_row_invokes_with_its_target_and_a_state_can_disable_or_hide_it() {
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let entity = Entity::from_raw(7, 0);
        let slot = UiSlot::component_context_menu("ModuleTest");
        let target = CommandTarget::Entity {
            entity,
            component: Some("pill_test::ModuleTest".to_string()),
        };
        let command = build_placed_command_view("test_editor.menu", vec![slot.clone()]);
        let draws = CommandDraws::default();
        let states = CommandStates::default();
        let mut invocations = Vec::new();

        // Step 1: the row draws, and the rectangle it drew is where a click lands.
        let mut drawn = false;
        let mut row_rect = egui::Rect::NOTHING;
        run_pass(&egui_context, &mut |ui| {
            drawn = draw_placed_menu_row(
                ui,
                &command,
                &slot,
                &target,
                &states,
                &draws,
                &mut invocations,
            );
            row_rect = ui.min_rect();
        });
        assert!(drawn, "a visible command draws a row");
        assert!(invocations.is_empty(), "drawing reports no click");
        run_pass_with(
            &egui_context,
            click_events_at(row_rect.center()),
            &mut |ui| {
                draw_placed_menu_row(
                    ui,
                    &command,
                    &slot,
                    &target,
                    &states,
                    &draws,
                    &mut invocations,
                );
            },
        );
        assert_eq!(
            invocations,
            vec![CommandInvocation {
                id: command.id.clone(),
                target: target.clone(),
            }]
        );

        // Step 2: a disabled row keeps its place and reports no click.
        let mut disabled = CommandStates::default();
        disabled.publish(
            &command.id,
            std::collections::HashMap::from([(target.clone(), CommandState::disabled())]),
        );
        invocations.clear();
        let mut row_rect = egui::Rect::NOTHING;
        run_pass(&egui_context, &mut |ui| {
            drawn = draw_placed_menu_row(
                ui,
                &command,
                &slot,
                &target,
                &disabled,
                &draws,
                &mut invocations,
            );
            row_rect = ui.min_rect();
        });
        assert!(drawn, "a disabled command still takes its row");
        run_pass_with(
            &egui_context,
            click_events_at(row_rect.center()),
            &mut |ui| {
                draw_placed_menu_row(
                    ui,
                    &command,
                    &slot,
                    &target,
                    &disabled,
                    &draws,
                    &mut invocations,
                );
            },
        );
        assert!(invocations.is_empty(), "a disabled row reports no click");

        // Step 3: a hidden row takes no place at all.
        let mut hidden = CommandStates::default();
        hidden.publish(
            &command.id,
            std::collections::HashMap::from([(target.clone(), CommandState::hidden())]),
        );
        let mut drawn = true;
        run_pass(&egui_context, &mut |ui| {
            drawn = draw_placed_menu_row(
                ui,
                &command,
                &slot,
                &target,
                &hidden,
                &draws,
                &mut invocations,
            );
        });
        assert!(!drawn, "a hidden command takes no row");
    }

    /// Each place offers exactly the commands placed in it, in registration order,
    /// and a state hidden for one target leaves the other targets alone.
    #[test]
    fn each_place_offers_only_the_commands_placed_there() {
        let entity = Entity::from_raw(8, 0);
        let entity_target = CommandTarget::Entity {
            entity,
            component: None,
        };
        let component_target = CommandTarget::Entity {
            entity,
            component: Some("pill_test::ModuleTest".to_string()),
        };
        let asset_target = CommandTarget::Asset("scenes/main.scene".to_string());
        let view_target = CommandTarget::View(0);
        let commands = vec![
            build_placed_command_view(
                "menu.bar",
                vec![UiSlot::MenuBar {
                    path: vec!["Edit".to_string()],
                }],
            ),
            build_placed_command_view(
                "header",
                vec![UiSlot::inspector_component_header("ModuleTest")],
            ),
            build_placed_command_view(
                "component.menu",
                vec![UiSlot::component_context_menu("ModuleTest")],
            ),
            build_placed_command_view(
                "component.menu.late",
                vec![UiSlot::component_context_menu("ModuleTest")],
            ),
            build_placed_command_view("entity.menu", vec![UiSlot::entity_context_menu()]),
            build_placed_command_view("asset.menu", vec![UiSlot::asset_context_menu(".scene")]),
            build_placed_command_view("toolbox", vec![UiSlot::ViewportToolbox]),
        ];
        let states = CommandStates::default();
        assert_eq!(
            row_ids(rows_for_slot(
                &commands,
                &states,
                &|slot: &UiSlot| {
                    matches!(slot, UiSlot::ComponentContextMenu { .. })
                        && slot.matches_component("ModuleTest")
                },
                &component_target
            )),
            vec!["component.menu", "component.menu.late"],
            "a component's menu lists its own rows in registration order"
        );
        assert_eq!(
            row_ids(rows_for_slot(
                &commands,
                &states,
                &|slot: &UiSlot| matches!(slot, UiSlot::EntityContextMenu),
                &entity_target
            )),
            vec!["entity.menu"]
        );
        assert_eq!(
            row_ids(rows_for_slot(
                &commands,
                &states,
                &|slot: &UiSlot| slot.matches_extension(".scene"),
                &asset_target
            )),
            vec!["asset.menu"]
        );
        assert_eq!(
            row_ids(collect_viewport_toolbar_rows(
                &commands,
                &states,
                &view_target
            )),
            vec!["toolbox"]
        );

        // A state hidden for one view leaves every other view's row in place.
        let mut hidden = CommandStates::default();
        hidden.publish(
            "toolbox",
            std::collections::HashMap::from([(view_target.clone(), CommandState::hidden())]),
        );
        assert!(
            collect_viewport_toolbar_rows(&commands, &hidden, &view_target).is_empty(),
            "a hidden row takes no place"
        );
        assert_eq!(
            row_ids(collect_viewport_toolbar_rows(
                &commands,
                &hidden,
                &CommandTarget::View(1)
            )),
            vec!["toolbox"],
            "the same command stays on another view"
        );
    }
}
