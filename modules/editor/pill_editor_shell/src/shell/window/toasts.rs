//! The toast stack: popup notifications about what the host or the editor
//! did, drawn as cards in the window's bottom-right corner.
//!
//! # Responsibilities
//!
//! - [`push_notices`]: queue each notification the stack has not shown yet as
//!   a toast, keeping the newest [`TOASTS_MAX`] of them.
//! - [`draw_toasts`]: run every toast's clock, drop the ones whose closing
//!   animation ended, then draw the rest as cards stacked upwards from the
//!   bottom-right corner and log each one once. It also reports every card's
//!   rectangle, so a click on a toast is never a scene pick.
//! - [`advance_toast_clock`], [`measure_entrance_progress`],
//!   [`measure_exit_progress`] and [`compute_toast_bottoms`]: the clock, the
//!   animation progress and the stack layout as plain functions, which the
//!   tests call with chosen times.
//!
//! # Design
//!
//! Notifications arrive in the [`EditorNotices`] resource. The executable
//! turns each `pill_development_host::HostNotice` into one, and the editor's
//! own code adds the rest. This module reads that resource and draws the
//! notifications as toasts. Each toast keeps the notice id it came from, so a
//! frame that reads the same notices again queues no card twice and logs no
//! card twice. [`ToastSession`] lives in the session, which survives a shell
//! reload, so a reload keeps the stack on screen.
//!
//! The newest toast sits at the bottom. A new one pushes the older cards up,
//! and egui animates each card's bottom edge to its new slot, so the cards
//! slide instead of jumping. A card slides in from the right while it fades
//! in. It slides back out while it fades when its time is up or the person
//! closes it. The pointer resting on a card stops its clock.

// Current crate
// A hot patch compiles this file's functions in a crate of its own and copies
// these imports there. That is why they name the package instead of `crate`,
// and why both stay even when this build does not need one of them.
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
#[allow(unused_imports)]
use pill_editor_shell::shell::*;

// =============================================================================
// Constants
// =============================================================================

/// How long a card takes to slide and fade in, in seconds.
const TOAST_ENTER_SECONDS: f32 = 0.22;
/// How long a card takes to slide and fade out, in seconds.
const TOAST_EXIT_SECONDS: f32 = 0.22;
/// How long a card takes to glide to its new slot in the stack, in seconds.
const TOAST_SLIDE_SECONDS: f32 = 0.2;
/// The most one pass may add to a card's clock, in seconds. A window that
/// was not drawn for a while (minimized, a long stall) must not expire every
/// card at once when it comes back.
const TOAST_CLOCK_STEP_MAX_SECONDS: f32 = 0.5;

// =============================================================================
// Free Functions
// =============================================================================

/// Queues every notification the stack has not shown yet as a toast.
pub fn push_notices(shell_state: &mut EditorShellState, notices: &EditorNotices) {
    // Step 1: queue each notice the stack has not seen yet.
    let mut newest_toast_sequence = shell_state.toast_session.last_notice_id;
    for notice in &notices.notices {
        let is_fresh = shell_state
            .toast_session
            .last_notice_id
            .is_none_or(|last| notice.notice_id > last);
        if !is_fresh {
            continue;
        }
        shell_state
            .toast_session
            .push_toast(Toast::new(notice.notice_id, notice.notification.clone()));
        pill_core::debug!(
            target: telemetry_target::EDITOR,
            seq = notice.notice_id,
            level = notice.notification.level.name(),
            "toast queued"
        );
        newest_toast_sequence = Some(notice.notice_id);
    }
    // Step 2: remember the newest id, so the next frame starts after it.
    shell_state.toast_session.last_notice_id = newest_toast_sequence;
}

/// Draws the live toasts and adds their rectangles to `overlay_regions`.
///
/// The shell calls it from inside its egui pass, after the dock, because
/// toasts are drawn over the panels. A click inside one of the rectangles
/// goes to the UI, never to the scene behind it.
pub fn draw_toasts(
    toast_session: &mut ToastSession,
    egui_context: &egui::Context,
    overlay_regions: &mut Vec<ShellRect>,
) {
    let toast_metrics = style::editor_tokens().toasts;
    // Step 1: run every toast's clock to this pass's time.
    let now_seconds = egui_context.input(|input| input.time);
    for toast in toast_session.toasts.iter_mut() {
        advance_toast_clock(toast, now_seconds);
    }
    // Step 2: drop the toasts whose closing animation ended; with nothing
    // left to draw, forget the ids already logged too.
    toast_session
        .toasts
        .retain(|toast| measure_exit_progress(toast, now_seconds) < 1.0);
    if toast_session.toasts.is_empty() {
        toast_session.logged_notice_ids.clear();
        return;
    }
    // Step 3: place each card's bottom edge, newest at the bottom.
    let screen_rect = egui_context.content_rect();
    let stack_right = screen_rect.right() - toast_metrics.margin;
    let toast_bottoms = compute_toast_bottoms(
        &toast_session.toasts,
        screen_rect.bottom() - toast_metrics.margin,
    );
    let mut is_animating = false;
    let mut on_screen_toast_sequences = Vec::with_capacity(toast_session.toasts.len());
    // Step 4: draw each card, record what it measured and log it once.
    for (toast, slot_bottom) in toast_session.toasts.iter_mut().zip(toast_bottoms) {
        let animated_bottom = egui_context.animate_value_with_time(
            egui::Id::new(("editor-toast-bottom", toast.notice_id)),
            slot_bottom,
            TOAST_SLIDE_SECONDS,
        );
        let entrance_progress = measure_entrance_progress(toast, now_seconds);
        let exit_progress = measure_exit_progress(toast, now_seconds);
        is_animating |=
            entrance_progress < 1.0 || exit_progress > 0.0 || animated_bottom != slot_bottom;
        let card_opacity = entrance_progress * (1.0 - exit_progress);
        let slide_offset = (1.0 - entrance_progress + exit_progress) * toast_metrics.slide_distance;
        let mut close_clicked = false;
        let toast_area_response = egui::Area::new(egui::Id::new(("editor-toast", toast.notice_id)))
            // The middle layer, not the foreground one, so a menu popup in the
            // foreground layer stays above the stack.
            .order(egui::Order::Middle)
            .fade_in(false)
            .pivot(egui::Align2::RIGHT_BOTTOM)
            .fixed_pos(egui::pos2(stack_right + slide_offset, animated_bottom))
            .show(egui_context, |ui| {
                ui.multiply_opacity(card_opacity);
                close_clicked = draw_toast_card(ui, &toast.notification);
            });
        let card_rect = toast_area_response.response.rect;
        toast.measured_height = card_rect.height();
        toast.is_hovered = toast_area_response.response.contains_pointer();
        // A card already closing ignores the close click and keeps its closing
        // time.
        if close_clicked && toast.closing_started_at.is_none() {
            toast.closing_started_at = Some(now_seconds);
            is_animating = true;
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                seq = toast.notice_id,
                "toast dismissed"
            );
        }
        claim_overlay_region(card_rect, overlay_regions);
        on_screen_toast_sequences.push(toast.notice_id);
        // Log each toast once, not once per frame. The test suites read the
        // level, the title and the card's rectangle. The detail comes last
        // because their line pattern expects the other fields in this order.
        //
        // The card's first pass is not logged. On that pass egui only guesses
        // the card's size, and the card moves once the real size is known.
        let is_first_pass = toast.appeared_at == Some(now_seconds);
        if !is_first_pass && !toast_session.logged_notice_ids.contains(&toast.notice_id) {
            toast_session.logged_notice_ids.push(toast.notice_id);
            pill_core::debug!(
                target: telemetry_target::EDITOR,
                level = toast.notification.level.name(),
                seq = toast.notice_id,
                text = toast.notification.title.as_str(),
                x = card_rect.min.x,
                y = card_rect.min.y,
                width = card_rect.width(),
                height = card_rect.height(),
                detail = toast.notification.detail.as_str(),
                "toast"
            );
        }
    }
    // Step 5: keep only the logged ids of toasts still on screen.
    toast_session
        .logged_notice_ids
        .retain(|toast_sequence| on_screen_toast_sequences.contains(toast_sequence));
    // Step 6: keep frames coming while a card moves, and otherwise wake up
    // when the next card's time runs out.
    if is_animating {
        egui_context.request_repaint();
    } else if let Some(seconds_left) = measure_shortest_remaining_seconds(&toast_session.toasts) {
        egui_context.request_repaint_after(std::time::Duration::from_secs_f32(seconds_left));
    }
}

/// Draws one card: the type icon, the title over the smaller detail, and the
/// close button. Returns whether the close button was clicked.
pub fn draw_toast_card(ui: &mut egui::Ui, notification: &Notification) -> bool {
    let icon_metrics = style::icon_metrics();
    let toast_metrics = style::editor_tokens().toasts;
    let card_frame = egui::Frame::new()
        .fill(style::panel_raised())
        .stroke(egui::Stroke::new(
            toast_metrics.border_width,
            style::overlay_border(),
        ))
        .corner_radius(egui::CornerRadius::same(toast_metrics.corner_radius))
        .inner_margin(egui::Margin::same(toast_metrics.padding))
        .shadow(egui::Shadow {
            offset: [0, toast_metrics.shadow_offset_y],
            blur: toast_metrics.shadow_blur,
            spread: 0,
            color: style::shadow(),
        });
    let content_width =
        toast_metrics.width - 2.0 * (f32::from(toast_metrics.padding) + toast_metrics.border_width);
    let text_width = content_width
        - icon_metrics.toast
        - icon_metrics.toast_close
        - 2.0 * toast_metrics.content_gap;
    let mut close_clicked = false;
    show_frame(
        ui,
        ElementRole::Frame,
        &notification.title,
        card_frame,
        |ui| {
            ui.set_width(content_width);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = toast_metrics.content_gap;
                // The type icon, painted rather than added as a widget: it is
                // not something to click.
                let (icon_rect, _) = ui.allocate_exact_size(
                    egui::vec2(icon_metrics.toast, icon_metrics.toast),
                    egui::Sense::hover(),
                );
                let (icon, icon_colour) = select_level_icon(notification.level);
                icons::paint_duotone(ui.painter(), icon_rect, icon, icon_colour);
                ui.vertical(|ui| {
                    ui.set_width(text_width);
                    ui.spacing_mut().item_spacing.y = toast_metrics.title_detail_gap;
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(&notification.title)
                                .color(style::text_strong())
                                .strong(),
                        )
                        .wrap(),
                    );
                    if !notification.detail.is_empty() {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(&notification.detail)
                                    .small()
                                    .color(style::text_muted()),
                            )
                            .wrap(),
                        );
                    }
                });
                let close_button_response = icons::add_icon_button(
                    ui,
                    icons::IconButton::new(icons::Icon::X, "").fixed_size(egui::vec2(
                        icon_metrics.toast_close,
                        icon_metrics.toast_close,
                    )),
                );
                close_clicked = tooltip::on_hover_text(close_button_response, "Close").clicked();
            });
        },
    );
    close_clicked
}

/// Returns the icon and its colour for one notification type: a green
/// check, a red cross, a yellow warning sign or a white information mark.
pub fn select_level_icon(level: NoticeLevel) -> (icons::Icon, egui::Color32) {
    match level {
        NoticeLevel::Success => (icons::Icon::CheckCircle, style::success()),
        NoticeLevel::Failure => (icons::Icon::XCircle, style::danger()),
        NoticeLevel::Warning => (icons::Icon::Warning, style::warning()),
        NoticeLevel::Info => (icons::Icon::Info, style::text_strong()),
    }
}

/// Moves `toast`'s clock to `now_seconds` and starts its closing animation
/// once its duration has run out.
///
/// The clock stands still while the pointer rests on the card and once it is
/// closing, and one pass adds at most [`TOAST_CLOCK_STEP_MAX_SECONDS`].
pub fn advance_toast_clock(toast: &mut Toast, now_seconds: f64) {
    toast.appeared_at.get_or_insert(now_seconds);
    let is_clock_running = !toast.is_hovered && toast.closing_started_at.is_none();
    if let (Some(last_drawn_at), true) = (toast.last_drawn_at, is_clock_running) {
        let step_seconds = (now_seconds - last_drawn_at).max(0.0) as f32;
        toast.shown_seconds += step_seconds.min(TOAST_CLOCK_STEP_MAX_SECONDS);
    }
    toast.last_drawn_at = Some(now_seconds);
    if toast.closing_started_at.is_none()
        && toast.shown_seconds >= toast.notification.duration_seconds
    {
        toast.closing_started_at = Some(now_seconds);
    }
}

/// Returns how far `toast`'s entrance has run at `now_seconds`, eased, from 0
/// (not shown yet) to 1 (in place).
pub fn measure_entrance_progress(toast: &Toast, now_seconds: f64) -> f32 {
    let Some(appeared_at) = toast.appeared_at else {
        return 0.0;
    };
    let linear_progress =
        ((now_seconds - appeared_at) as f32 / TOAST_ENTER_SECONDS).clamp(0.0, 1.0);
    // Ease out: fast at first, then slowing down until the card is in place.
    1.0 - (1.0 - linear_progress).powi(3)
}

/// Returns how far `toast`'s exit has run at `now_seconds`, eased, from 0
/// (staying) to 1 (gone).
pub fn measure_exit_progress(toast: &Toast, now_seconds: f64) -> f32 {
    let Some(closing_since) = toast.closing_started_at else {
        return 0.0;
    };
    let linear_progress =
        ((now_seconds - closing_since) as f32 / TOAST_EXIT_SECONDS).clamp(0.0, 1.0);
    // Ease in and out: the card starts and stops moving gradually.
    linear_progress * linear_progress * (3.0 - 2.0 * linear_progress)
}

/// Returns each toast's bottom edge, in the deque's order, for a stack whose
/// lowest card ends at `stack_bottom`.
///
/// The newest toast (the deque's back) takes the lowest slot and each older
/// one sits above the next newer one's measured height.
pub fn compute_toast_bottoms(
    toasts: &std::collections::VecDeque<Toast>,
    stack_bottom: f32,
) -> Vec<f32> {
    let toast_metrics = style::editor_tokens().toasts;
    let mut toast_bottoms = vec![0.0; toasts.len()];
    let mut slot_bottom = stack_bottom;
    for (index, toast) in toasts.iter().enumerate().rev() {
        toast_bottoms[index] = slot_bottom;
        slot_bottom -= toast.measured_height + toast_metrics.gap;
    }
    toast_bottoms
}

/// Returns the seconds until the next open toast's time runs out, or `None`
/// when no toast's clock is running (every one is hovered or closing).
pub fn measure_shortest_remaining_seconds(
    toasts: &std::collections::VecDeque<Toast>,
) -> Option<f32> {
    toasts
        .iter()
        .filter(|toast| !toast.is_hovered && toast.closing_started_at.is_none())
        .map(|toast| (toast.notification.duration_seconds - toast.shown_seconds).max(0.0))
        .reduce(f32::min)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds the notice list a frame hands the stack, one info notification
    /// per id in `notice_ids`.
    fn build_notices(notice_ids: std::ops::Range<u64>) -> EditorNotices {
        let next_notice_id = notice_ids.end;
        EditorNotices {
            notices: notice_ids
                .map(|notice_id| Notice {
                    notice_id,
                    notification: Notification::info(format!("notice {notice_id}")),
                })
                .collect(),
            next_notice_id,
            ..Default::default()
        }
    }

    #[test]
    fn each_notice_is_queued_once() {
        let mut shell_state = EditorShellState::new();
        let notices = build_notices(0..1);
        push_notices(&mut shell_state, &notices);
        assert_eq!(shell_state.toast_session.toasts.len(), 1);
        // Pushing the same list again queues nothing, because the notice's id
        // was already seen.
        push_notices(&mut shell_state, &notices);
        assert_eq!(shell_state.toast_session.toasts.len(), 1);
    }

    #[test]
    fn the_stack_keeps_the_newest_toasts() {
        let mut shell_state = EditorShellState::new();
        push_notices(&mut shell_state, &build_notices(0..(TOASTS_MAX as u64 + 2)));
        assert_eq!(shell_state.toast_session.toasts.len(), TOASTS_MAX);
        // The two oldest are the ones that dropped off.
        assert_eq!(shell_state.toast_session.toasts[0].notice_id, 2);
    }

    #[test]
    fn a_toast_closes_when_its_duration_runs_out() {
        let mut toast = Toast::new(0, Notification::success("done").with_duration_seconds(1.0));
        advance_toast_clock(&mut toast, 10.0);
        assert_eq!(toast.appeared_at, Some(10.0));
        for step in 1..=4 {
            advance_toast_clock(&mut toast, 10.0 + f64::from(step) * 0.2);
        }
        assert!(toast.closing_started_at.is_none(), "0.8 s of a 1 s toast");
        advance_toast_clock(&mut toast, 11.0);
        assert_eq!(toast.closing_started_at, Some(11.0));
        assert_eq!(measure_exit_progress(&toast, 11.0), 0.0);
        assert_eq!(
            measure_exit_progress(&toast, 11.0 + f64::from(TOAST_EXIT_SECONDS)),
            1.0
        );
    }

    #[test]
    fn a_hovered_toast_keeps_its_clock_still() {
        let mut toast = Toast::new(0, Notification::warning("look").with_duration_seconds(1.0));
        advance_toast_clock(&mut toast, 0.0);
        toast.is_hovered = true;
        advance_toast_clock(&mut toast, 0.4);
        advance_toast_clock(&mut toast, 0.8);
        assert_eq!(toast.shown_seconds, 0.0);
        toast.is_hovered = false;
        advance_toast_clock(&mut toast, 1.2);
        assert!((toast.shown_seconds - 0.4).abs() < 1e-6);
    }

    #[test]
    fn a_long_gap_between_passes_adds_one_capped_step() {
        let mut toast = Toast::new(0, Notification::info("later"));
        advance_toast_clock(&mut toast, 0.0);
        advance_toast_clock(&mut toast, 60.0);
        assert_eq!(toast.shown_seconds, TOAST_CLOCK_STEP_MAX_SECONDS);
        assert!(toast.closing_started_at.is_none());
    }

    #[test]
    fn the_entrance_eases_from_hidden_to_in_place() {
        let mut toast = Toast::new(0, Notification::info("hello"));
        assert_eq!(measure_entrance_progress(&toast, 0.0), 0.0);
        advance_toast_clock(&mut toast, 5.0);
        assert_eq!(measure_entrance_progress(&toast, 5.0), 0.0);
        let halfway_entrance_progress =
            measure_entrance_progress(&toast, 5.0 + f64::from(TOAST_ENTER_SECONDS) * 0.5);
        assert!(
            halfway_entrance_progress > 0.5 && halfway_entrance_progress < 1.0,
            "ease out runs ahead: {halfway_entrance_progress}"
        );
        assert_eq!(measure_entrance_progress(&toast, 6.0), 1.0);
    }

    #[test]
    fn the_newest_toast_sits_at_the_bottom_and_pushes_the_others_up() {
        let toast_metrics = style::editor_tokens().toasts;
        let mut toasts = std::collections::VecDeque::new();
        for (seq, height) in [(0, 50.0), (1, 70.0), (2, 40.0)] {
            let mut toast = Toast::new(seq, Notification::info("stacked"));
            toast.measured_height = height;
            toasts.push_back(toast);
        }
        let toast_bottoms = compute_toast_bottoms(&toasts, 1000.0);
        assert_eq!(toast_bottoms[2], 1000.0);
        assert_eq!(toast_bottoms[1], 1000.0 - 40.0 - toast_metrics.gap);
        assert_eq!(
            toast_bottoms[0],
            1000.0 - 40.0 - 70.0 - 2.0 * toast_metrics.gap
        );
    }

    #[test]
    fn the_next_wake_up_is_the_soonest_running_clock() {
        let mut toasts = std::collections::VecDeque::new();
        let mut slow_toast = Toast::new(0, Notification::info("slow").with_duration_seconds(5.0));
        slow_toast.shown_seconds = 1.0;
        let mut held_toast = Toast::new(1, Notification::info("held").with_duration_seconds(2.0));
        held_toast.is_hovered = true;
        toasts.push_back(slow_toast);
        toasts.push_back(held_toast);
        assert_eq!(measure_shortest_remaining_seconds(&toasts), Some(4.0));
        toasts[0].is_hovered = true;
        assert_eq!(measure_shortest_remaining_seconds(&toasts), None);
    }

    #[test]
    fn a_card_settles_in_the_bottom_right_corner_and_claims_its_rectangle() {
        let toast_metrics = style::editor_tokens().toasts;
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let mut toast_session = ToastSession::default();
        toast_session.push_toast(Toast::new(
            0,
            Notification::failure("demo reload failed")
                .with_detail("The previous generation still runs."),
        ));
        let screen_rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 720.0));
        let mut overlay_regions = Vec::new();
        // Twenty passes 50 ms apart: a second, well past the entrance and
        // well short of a failure's duration.
        for pass_index in 0..20 {
            overlay_regions.clear();
            let raw_input = egui::RawInput {
                screen_rect: Some(screen_rect),
                time: Some(f64::from(pass_index) * 0.05),
                ..Default::default()
            };
            let mut pass_output = egui_context.run_ui(raw_input, |ui| {
                draw_toasts(&mut toast_session, ui.ctx(), &mut overlay_regions);
            });
            pass_output.textures_delta.clear();
        }
        let card_region = overlay_regions[0];
        assert!(
            (card_region.x + card_region.width - (screen_rect.right() - toast_metrics.margin))
                .abs()
                < 1.0,
            "the card's right edge sits at the margin: {card_region:?}"
        );
        assert!(
            (card_region.y + card_region.height - (screen_rect.bottom() - toast_metrics.margin))
                .abs()
                < 1.0,
            "the card's bottom edge sits at the margin: {card_region:?}"
        );
        assert!(
            (card_region.width - toast_metrics.width).abs() < 1.0,
            "the card keeps its width: {card_region:?}"
        );
        assert_eq!(
            toast_session.logged_notice_ids,
            vec![0],
            "the card logged once"
        );
        assert!(toast_session.toasts[0].closing_started_at.is_none());
    }
}
