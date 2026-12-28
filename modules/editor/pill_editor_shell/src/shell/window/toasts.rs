//! The toast stack: popup notifications about what the host or the editor
//! did, drawn as cards in the window's bottom-right corner.
//!
//! # Responsibilities
//!
//! - [`push_notices`]: queue each notification the stack has not shown yet as
//!   a toast, keeping the newest [`TOASTS_MAX`] of them.
//! - [`draw_toasts`]: run every toast's clock, drop the ones whose closing
//!   animation ended, then draw the rest as cards stacked upwards from the
//!   bottom-right corner and log each one once. It also publishes every card's
//!   rectangle, so a click on a toast is never a scene pick.
//! - [`advance_toast_clock`], [`measure_entrance_progress`], [`measure_exit_progress`] and
//!   [`compute_toast_bottoms`]: the clock, the animation progress and the
//!   stack layout as plain functions the tests drive with chosen times.
//!
//! # Design
//!
//! Each frame, the executable folds the host's
//! `pill_development_host::HostNotice`s into the [`EditorNotices`] resource.
//! This module reads that resource and draws the notifications as toasts. A
//! toast is identified by its notice sequence number, so a frame that draws
//! the same events again queues no card twice and logs no card twice.
//! [`ToastSession`] lives in the session, which survives a shell reload, so a
//! reload keeps the stack on screen.
//!
//! The newest toast sits at the bottom. A new one pushes the older cards up:
//! each card's bottom edge eases towards its slot through egui's animation
//! store, so the stack glides instead of jumping. A card slides in from the
//! right while it fades in, and slides back out while it fades when its time
//! is up or the person closes it. The pointer resting on a card stops its
//! clock.

// Current crate
// Deliberately unused in this compilation: a patch crate replays this
// file's opening, and the first sibling this body names resolves through it.
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
#[allow(unused_imports)]
use pill_editor_shell::shell::*;

// =============================================================================
// Constants
// =============================================================================

/// The stack's inset from the window's right and bottom edges, in points.
const TOAST_MARGIN: f32 = 14.0;
/// One card's width, in points.
const TOAST_WIDTH: f32 = 340.0;
/// The gap between two stacked cards, in points.
const TOAST_GAP: f32 = 8.0;
/// The space between a card's border and its content, in points.
const TOAST_PADDING: i8 = 12;
/// The width of the card's border, in points. egui draws it outside the
/// padding, so the content is narrower by both sides' border.
const TOAST_BORDER_WIDTH: f32 = 1.0;
/// The card's corner radius, in points.
const TOAST_CORNER_RADIUS: u8 = 8;
/// The side of the type icon at the card's left, in points.
const TOAST_ICON_SIZE: f32 = 20.0;
/// The side of the close button at the card's right, in points.
const TOAST_CLOSE_SIZE: f32 = 18.0;
/// The space between the icon, the text and the close button, in points.
const TOAST_CONTENT_GAP: f32 = 10.0;
/// How long a card takes to slide and fade in, in seconds.
const TOAST_ENTER_SECONDS: f32 = 0.22;
/// How long a card takes to slide and fade out, in seconds.
const TOAST_EXIT_SECONDS: f32 = 0.22;
/// How long a card takes to glide to its new slot in the stack, in seconds.
const TOAST_SLIDE_SECONDS: f32 = 0.2;
/// How far right of its slot a card starts its entrance and ends its exit,
/// in points.
const TOAST_SLIDE_DISTANCE: f32 = 48.0;
/// The most one pass may add to a card's clock, in seconds. A window that
/// was not drawn for a while (minimized, a long stall) must not expire every
/// card at once when it comes back.
const TOAST_CLOCK_STEP_MAX: f32 = 0.5;

// =============================================================================
// Free Functions
// =============================================================================

/// Queues every notification the stack has not shown yet as a toast.
pub fn push_notices(state: &mut EditorShellState, notices: &EditorNotices) {
    // Step 1: queue each event the stack has not seen yet.
    let mut newest_seq = state.toasts.last_seq;
    for event in &notices.events {
        let is_fresh = state.toasts.last_seq.is_none_or(|last| event.seq > last);
        if !is_fresh {
            continue;
        }
        state
            .toasts
            .push_toast(Toast::new(event.seq, event.notification.clone()));
        pill_core::info!(
            target: telemetry_target::EDITOR,
            seq = event.seq,
            level = event.notification.level.name(),
            "toast queued"
        );
        newest_seq = Some(event.seq);
    }
    // Step 2: remember the newest id, so the next frame starts after it.
    state.toasts.last_seq = newest_seq;
}

/// Draws the live toasts and publishes their rectangles.
///
/// The shell calls it from inside its egui pass, after the dock: a toast
/// floats over whatever it covers, and a click on one belongs to the UI.
pub fn draw_toasts(
    toasts: &mut ToastSession,
    context: &egui::Context,
    overlay_regions: &mut Vec<ShellRect>,
) {
    // Step 1: run every toast's clock to this pass's time.
    let now = context.input(|input| input.time);
    for toast in toasts.toasts.iter_mut() {
        advance_toast_clock(toast, now);
    }
    // Step 2: drop the toasts whose closing animation ended; with nothing
    // left to draw, forget the ids already logged too.
    toasts
        .toasts
        .retain(|toast| measure_exit_progress(toast, now) < 1.0);
    if toasts.toasts.is_empty() {
        toasts.logged.clear();
        return;
    }
    // Step 3: place each card's bottom edge, newest at the bottom.
    let screen = context.content_rect();
    let stack_right = screen.right() - TOAST_MARGIN;
    let toast_bottoms = compute_toast_bottoms(&toasts.toasts, screen.bottom() - TOAST_MARGIN);
    let mut is_animating = false;
    let mut on_screen_seqs = Vec::with_capacity(toasts.toasts.len());
    // Step 4: draw each card, record what it measured and log it once.
    for (toast, slot_bottom) in toasts.toasts.iter_mut().zip(toast_bottoms) {
        let animated_bottom = context.animate_value_with_time(
            egui::Id::new(("editor-toast-bottom", toast.seq)),
            slot_bottom,
            TOAST_SLIDE_SECONDS,
        );
        let entrance_progress = measure_entrance_progress(toast, now);
        let exit_progress = measure_exit_progress(toast, now);
        is_animating |=
            entrance_progress < 1.0 || exit_progress > 0.0 || animated_bottom != slot_bottom;
        let visibility = entrance_progress * (1.0 - exit_progress);
        let slide_offset = (1.0 - entrance_progress + exit_progress) * TOAST_SLIDE_DISTANCE;
        let mut close_clicked = false;
        let area = egui::Area::new(egui::Id::new(("editor-toast", toast.seq)))
            // The middle layer, not the foreground one: a menu popup lives in
            // the foreground layer and has to stay above the stack.
            .order(egui::Order::Middle)
            .fade_in(false)
            .pivot(egui::Align2::RIGHT_BOTTOM)
            .fixed_pos(egui::pos2(stack_right + slide_offset, animated_bottom))
            .show(context, |ui| {
                ui.multiply_opacity(visibility);
                close_clicked = draw_toast_card(ui, &toast.notification);
            });
        let rect = area.response.rect;
        toast.measured_height = rect.height();
        toast.is_hovered = area.response.contains_pointer();
        // A closing card no longer takes clicks: it is on its way out.
        if close_clicked && toast.closing_since.is_none() {
            toast.closing_since = Some(now);
            is_animating = true;
            pill_core::info!(
                target: telemetry_target::EDITOR,
                seq = toast.seq,
                "toast dismissed"
            );
        }
        overlay_regions.push(ShellRect {
            x: rect.min.x,
            y: rect.min.y,
            width: rect.width(),
            height: rect.height(),
        });
        on_screen_seqs.push(toast.seq);
        // Log each toast once, not once per frame. The suites read the level,
        // the title and where the card was placed; the detail comes last so
        // the suites' line pattern keeps matching. The card's first pass is
        // skipped: egui lays a new area out from a guessed size there, and a
        // card placed by its bottom-right corner moves once its size is known.
        let is_first_pass = toast.appeared_at == Some(now);
        if !is_first_pass && !toasts.logged.contains(&toast.seq) {
            toasts.logged.push(toast.seq);
            pill_core::info!(
                target: telemetry_target::EDITOR,
                level = toast.notification.level.name(),
                seq = toast.seq,
                text = toast.notification.title.as_str(),
                x = rect.min.x,
                y = rect.min.y,
                width = rect.width(),
                height = rect.height(),
                detail = toast.notification.detail.as_str(),
                "toast"
            );
        }
    }
    // Step 5: keep only the logged ids of toasts still on screen.
    toasts.logged.retain(|seq| on_screen_seqs.contains(seq));
    // Step 6: keep frames coming while a card moves, and otherwise wake up
    // when the next card's time runs out.
    if is_animating {
        context.request_repaint();
    } else if let Some(seconds_left) = measure_shortest_time_left(&toasts.toasts) {
        context.request_repaint_after(std::time::Duration::from_secs_f32(seconds_left));
    }
}

/// Draws one card: the type icon, the title over the smaller detail, and the
/// close button. Returns whether the close button was clicked.
pub fn draw_toast_card(ui: &mut egui::Ui, notification: &Notification) -> bool {
    let frame = egui::Frame::new()
        .fill(style::panel_raised())
        .stroke(egui::Stroke::new(
            TOAST_BORDER_WIDTH,
            style::overlay_border(),
        ))
        .corner_radius(egui::CornerRadius::same(TOAST_CORNER_RADIUS))
        .inner_margin(egui::Margin::same(TOAST_PADDING))
        .shadow(egui::Shadow {
            offset: [0, 4],
            blur: 16,
            spread: 0,
            color: style::shadow(),
        });
    let content_width = TOAST_WIDTH - 2.0 * (f32::from(TOAST_PADDING) + TOAST_BORDER_WIDTH);
    let text_width = content_width - TOAST_ICON_SIZE - TOAST_CLOSE_SIZE - 2.0 * TOAST_CONTENT_GAP;
    let mut close_clicked = false;
    show_frame(ui, ElementRole::Frame, &notification.title, frame, |ui| {
        ui.set_width(content_width);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = TOAST_CONTENT_GAP;
            // The type icon, painted rather than added as a widget: it is
            // not something to click.
            let (icon_rect, _) = ui.allocate_exact_size(
                egui::vec2(TOAST_ICON_SIZE, TOAST_ICON_SIZE),
                egui::Sense::hover(),
            );
            let (icon, icon_colour) = select_level_icon(notification.level);
            icons::paint_duotone(ui.painter(), icon_rect, icon, icon_colour);
            ui.vertical(|ui| {
                ui.set_width(text_width);
                ui.spacing_mut().item_spacing.y = 2.0;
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
            close_clicked = icons::add_icon_button(
                ui,
                icons::IconButton::new(icons::Icon::X, "")
                    .fixed_size(egui::vec2(TOAST_CLOSE_SIZE, TOAST_CLOSE_SIZE)),
            )
            .on_hover_text("Close")
            .clicked();
        });
    });
    close_clicked
}

/// Returns the icon and its colour for one notification type: a green
/// check, a red cross, a yellow warning sign or a white information mark.
pub fn select_level_icon(level: NoticeLevel) -> (icons::Icon, egui::Color32) {
    match level {
        NoticeLevel::Success => (icons::Icon::CheckCircle, style::success()),
        NoticeLevel::Failure => (icons::Icon::XCircle, style::danger()),
        NoticeLevel::Warning => (icons::Icon::Warning, style::warning()),
        NoticeLevel::Info => (icons::Icon::InfoCircle, style::text_strong()),
    }
}

/// Moves `toast`'s clock to `now` and starts its closing animation once its
/// duration has run out.
///
/// The clock stands still while the pointer rests on the card and once it is
/// closing, and one pass adds at most [`TOAST_CLOCK_STEP_MAX`].
pub fn advance_toast_clock(toast: &mut Toast, now: f64) {
    toast.appeared_at.get_or_insert(now);
    let is_clock_running = !toast.is_hovered && toast.closing_since.is_none();
    if let (Some(last_drawn_at), true) = (toast.last_drawn_at, is_clock_running) {
        let step = (now - last_drawn_at).max(0.0) as f32;
        toast.shown_seconds += step.min(TOAST_CLOCK_STEP_MAX);
    }
    toast.last_drawn_at = Some(now);
    if toast.closing_since.is_none() && toast.shown_seconds >= toast.notification.duration_seconds {
        toast.closing_since = Some(now);
    }
}

/// Returns how far `toast`'s entrance has run at `now`, eased, from 0 (not
/// shown yet) to 1 (in place).
pub fn measure_entrance_progress(toast: &Toast, now: f64) -> f32 {
    let Some(appeared_at) = toast.appeared_at else {
        return 0.0;
    };
    let progress = ((now - appeared_at) as f32 / TOAST_ENTER_SECONDS).clamp(0.0, 1.0);
    // Ease out: fast at first, settling gently into place.
    1.0 - (1.0 - progress).powi(3)
}

/// Returns how far `toast`'s exit has run at `now`, eased, from 0 (staying)
/// to 1 (gone).
pub fn measure_exit_progress(toast: &Toast, now: f64) -> f32 {
    let Some(closing_since) = toast.closing_since else {
        return 0.0;
    };
    let progress = ((now - closing_since) as f32 / TOAST_EXIT_SECONDS).clamp(0.0, 1.0);
    // Ease in and out, so the card leaves without a jolt at either end.
    progress * progress * (3.0 - 2.0 * progress)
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
    let mut toast_bottoms = vec![0.0; toasts.len()];
    let mut slot_bottom = stack_bottom;
    for (index, toast) in toasts.iter().enumerate().rev() {
        toast_bottoms[index] = slot_bottom;
        slot_bottom -= toast.measured_height + TOAST_GAP;
    }
    toast_bottoms
}

/// Returns the seconds until the next open toast's time runs out, or `None`
/// when no toast's clock is running (every one is hovered or closing).
pub fn measure_shortest_time_left(toasts: &std::collections::VecDeque<Toast>) -> Option<f32> {
    toasts
        .iter()
        .filter(|toast| !toast.is_hovered && toast.closing_since.is_none())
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
    /// per id in `seqs`.
    fn build_notices(seqs: std::ops::Range<u64>) -> EditorNotices {
        let next_event_seq = seqs.end;
        EditorNotices {
            events: seqs
                .map(|seq| Notice {
                    seq,
                    notification: Notification::info(format!("notice {seq}")),
                })
                .collect(),
            next_event_seq,
            ..Default::default()
        }
    }

    #[test]
    fn each_notice_is_queued_once() {
        let mut shell_state = EditorShellState::new();
        let notices = build_notices(0..1);
        push_notices(&mut shell_state, &notices);
        assert_eq!(shell_state.toasts.toasts.len(), 1);
        // Pushing the same list again queues nothing, because the notice's
        // id was already seen.
        push_notices(&mut shell_state, &notices);
        assert_eq!(shell_state.toasts.toasts.len(), 1);
    }

    #[test]
    fn the_stack_keeps_the_newest_toasts() {
        let mut shell_state = EditorShellState::new();
        push_notices(&mut shell_state, &build_notices(0..(TOASTS_MAX as u64 + 2)));
        assert_eq!(shell_state.toasts.toasts.len(), TOASTS_MAX);
        // The two oldest are the ones that dropped off.
        assert_eq!(shell_state.toasts.toasts[0].seq, 2);
    }

    #[test]
    fn a_toast_closes_when_its_duration_runs_out() {
        let mut toast = Toast::new(0, Notification::success("done").with_duration_seconds(1.0));
        advance_toast_clock(&mut toast, 10.0);
        assert_eq!(toast.appeared_at, Some(10.0));
        for step in 1..=4 {
            advance_toast_clock(&mut toast, 10.0 + f64::from(step) * 0.2);
        }
        assert!(toast.closing_since.is_none(), "0.8 s of a 1 s toast");
        advance_toast_clock(&mut toast, 11.0);
        assert_eq!(toast.closing_since, Some(11.0));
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
        assert_eq!(toast.shown_seconds, TOAST_CLOCK_STEP_MAX);
        assert!(toast.closing_since.is_none());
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
        let mut toasts = std::collections::VecDeque::new();
        for (seq, height) in [(0, 50.0), (1, 70.0), (2, 40.0)] {
            let mut toast = Toast::new(seq, Notification::info("stacked"));
            toast.measured_height = height;
            toasts.push_back(toast);
        }
        let toast_bottoms = compute_toast_bottoms(&toasts, 1000.0);
        assert_eq!(toast_bottoms[2], 1000.0);
        assert_eq!(toast_bottoms[1], 1000.0 - 40.0 - TOAST_GAP);
        assert_eq!(toast_bottoms[0], 1000.0 - 40.0 - 70.0 - 2.0 * TOAST_GAP);
    }

    #[test]
    fn the_next_wake_up_is_the_soonest_running_clock() {
        let mut toasts = std::collections::VecDeque::new();
        let mut slow = Toast::new(0, Notification::info("slow").with_duration_seconds(5.0));
        slow.shown_seconds = 1.0;
        let mut held = Toast::new(1, Notification::info("held").with_duration_seconds(2.0));
        held.is_hovered = true;
        toasts.push_back(slow);
        toasts.push_back(held);
        assert_eq!(measure_shortest_time_left(&toasts), Some(4.0));
        toasts[0].is_hovered = true;
        assert_eq!(measure_shortest_time_left(&toasts), None);
    }

    #[test]
    fn a_card_settles_in_the_bottom_right_corner_and_claims_its_rectangle() {
        let egui_context = egui::Context::default();
        style::apply(&egui_context);
        let mut toast_session = ToastSession::default();
        toast_session.push_toast(Toast::new(
            0,
            Notification::failure("demo reload failed")
                .with_detail("The previous generation still runs."),
        ));
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 720.0));
        let mut overlay_regions = Vec::new();
        // Twenty passes 50 ms apart: a second, well past the entrance and
        // well short of a failure's duration.
        for pass_index in 0..20 {
            overlay_regions.clear();
            let raw_input = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(f64::from(pass_index) * 0.05),
                ..Default::default()
            };
            let mut pass = egui_context.run_ui(raw_input, |ui| {
                draw_toasts(&mut toast_session, ui.ctx(), &mut overlay_regions);
            });
            pass.textures_delta.clear();
        }
        let card = overlay_regions[0];
        assert!(
            (card.x + card.width - (screen.right() - TOAST_MARGIN)).abs() < 1.0,
            "the card's right edge sits at the margin: {card:?}"
        );
        assert!(
            (card.y + card.height - (screen.bottom() - TOAST_MARGIN)).abs() < 1.0,
            "the card's bottom edge sits at the margin: {card:?}"
        );
        assert!(
            (card.width - TOAST_WIDTH).abs() < 1.0,
            "the card keeps its width: {card:?}"
        );
        assert_eq!(toast_session.logged, vec![0], "the card logged once");
        assert!(toast_session.toasts[0].closing_since.is_none());
    }
}
