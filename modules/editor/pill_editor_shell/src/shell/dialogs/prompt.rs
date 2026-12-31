//! A modal prompt: a question with a body the caller draws and a row of
//! answers, which every editor prompt is built from.
//!
//! # Responsibilities
//!
//! - [`Prompt`] and [`PromptButton`]: what one prompt shows and offers, as
//!   plain data - its title, width, buttons, the buttons Enter and Escape
//!   press, and a busy line that stands in for the buttons while the work an
//!   answer started is still running.
//! - [`draw_prompt_window`]: draw a prompt as an egui modal around the caller's
//!   body, and report the button the person chose this frame.
//!
//! # Design
//!
//! A prompt answers with the index of a button in its own list, not with a
//! value of the caller's type. The shell declares no generic functions, so
//! every function stays patchable by address; each caller maps the index to
//! its own answer (a panel modal maps it to accepted or not). What an answer
//! means, and the log line it leaves, stay with the caller.
//!
//! The globs below are absolute paths, so a patch crate resolves them too.

// Current crate
// Unused in this build on purpose: a patch crate replays this file's opening
// `use` lines, and the file's own public items resolve through this glob
// there.
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
#[allow(unused_imports)]
use pill_editor_shell::shell::*;

// =============================================================================
// Types
// =============================================================================

/// One answer a prompt offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PromptButton<'a> {
    /// The button's text.
    pub label: &'a str,
    /// Whether the answer throws work away; the button is drawn in the danger
    /// colour so it does not look like the safe choice.
    pub destructive: bool,
}

impl<'a> PromptButton<'a> {
    /// A button whose answer throws nothing away.
    pub const fn new(label: &'a str) -> Self {
        Self {
            label,
            destructive: false,
        }
    }

    /// A button whose answer throws work away.
    pub const fn new_destructive(label: &'a str) -> Self {
        Self {
            label,
            destructive: true,
        }
    }
}

/// What one prompt shows and offers.
///
/// The body is not part of it: [`draw_prompt_window`] takes it as a closure,
/// so a prompt can show anything from one sentence to a list of what would be
/// lost.
#[derive(Clone, Copy, Debug)]
pub struct Prompt<'a> {
    /// The modal's identity. It must stay the same from frame to frame while
    /// the prompt is open, and differ between prompts open at once.
    pub id: egui::Id,
    /// The title in the strip above the body.
    pub title: &'a str,
    /// The body's width, in points.
    pub width: f32,
    /// The answers, left to right. A prompt answers with an index into this
    /// list.
    pub buttons: &'a [PromptButton<'a>],
    /// The button Enter presses, when one does.
    pub enter_button_index: Option<usize>,
    /// The button Escape presses, when one does.
    pub escape_button_index: Option<usize>,
    /// While set, the buttons are replaced by a spinner and this line, and the
    /// prompt answers nothing. The work an earlier answer started is still
    /// running, and the caller closes the prompt when it ends.
    pub busy_text: Option<&'a str>,
}

impl<'a> Prompt<'a> {
    /// A prompt with `buttons` that no key answers and that is not busy.
    pub fn new(id: egui::Id, title: &'a str, width: f32, buttons: &'a [PromptButton<'a>]) -> Self {
        Self {
            id,
            title,
            width,
            buttons,
            enter_button_index: None,
            escape_button_index: None,
            busy_text: None,
        }
    }

    /// Lets Enter press the button at `button_index`.
    pub fn with_enter(mut self, button_index: usize) -> Self {
        self.enter_button_index = Some(button_index);
        self
    }

    /// Lets Escape press the button at `button_index`.
    pub fn with_escape(mut self, button_index: usize) -> Self {
        self.escape_button_index = Some(button_index);
        self
    }

    /// Shows `busy_text` beside a spinner in place of the buttons, so the
    /// prompt answers nothing while it is busy.
    pub fn with_busy_text(mut self, busy_text: &'a str) -> Self {
        self.busy_text = Some(busy_text);
        self
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Draws `prompt` as an egui modal: the shared dialog strip with its title,
/// then the caller's `body`, then its buttons. Returns the index of the button
/// the person chose this frame, by click or by the key bound to it.
///
/// The strip's close button answers what Escape answers, and is disabled when
/// Escape answers nothing.
///
/// The modal darkens the editor and takes its input, so the caller publishes
/// no overlay rectangle for it. A busy prompt draws the body and its busy line
/// and returns `None`. A key bound to an index the prompt has no button for
/// answers nothing.
pub fn draw_prompt_window(
    egui_context: &egui::Context,
    prompt: &Prompt<'_>,
    body: &mut dyn FnMut(&mut egui::Ui),
) -> Option<usize> {
    let is_busy = prompt.busy_text.is_some();
    let find_bound_index = |button_index: Option<usize>| {
        button_index.filter(|&index| index < prompt.buttons.len() && !is_busy)
    };
    let enter_answer_index = find_bound_index(prompt.enter_button_index);
    let escape_answer_index = find_bound_index(prompt.escape_button_index);
    let modal_frame = egui::Frame::window(&egui_context.global_style()).inner_margin(0);
    egui::Modal::new(prompt.id)
        .backdrop_color(style::modal_backdrop())
        .frame(modal_frame)
        .show(egui_context, |ui| {
            let mut clicked_button_index = None;
            ui.set_max_width(prompt.width + ui.spacing().window_margin.sum().x);
            let is_close_clicked = draw_dialog_contents(
                ui,
                prompt.title,
                Some(prompt.width),
                escape_answer_index.is_some(),
                &mut |ui| {
                    // Step 1: what the question is about.
                    body(ui);
                    ui.separator();
                    // Step 2: the buttons. A busy prompt only says so; its
                    // caller ends the work and closes it.
                    if let Some(busy_text) = prompt.busy_text {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(busy_text);
                        });
                    } else {
                        clicked_button_index = draw_prompt_buttons(ui, prompt.buttons);
                    }
                },
            );
            // Step 3: the keys and the close button.
            let (enter_pressed, escape_pressed) = ui.input(|input| {
                (
                    input.key_pressed(egui::Key::Enter),
                    input.key_pressed(egui::Key::Escape),
                )
            });
            clicked_button_index
                .or(enter_answer_index.filter(|_| enter_pressed))
                .or(escape_answer_index.filter(|_| escape_pressed || is_close_clicked))
        })
        .inner
}

/// Draws a prompt's buttons in one row and returns the index of the one
/// clicked this frame.
pub fn draw_prompt_buttons(ui: &mut egui::Ui, buttons: &[PromptButton<'_>]) -> Option<usize> {
    ui.horizontal(|ui| {
        let mut clicked_button_index = None;
        for (button_index, button) in buttons.iter().enumerate() {
            let button_text = if button.destructive {
                egui::RichText::new(button.label).color(style::danger())
            } else {
                egui::RichText::new(button.label)
            };
            if widgets::record_response(
                ElementRole::Button,
                Some(button.label),
                ui.button(button_text),
            )
            .clicked()
            {
                clicked_button_index = Some(button_index);
            }
        }
        clicked_button_index
    })
    .inner
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::test_support::*;

    /// A prompt answers Enter and Escape with the buttons bound to them, draws
    /// the caller's body, and answers nothing on a frame with no input.
    #[test]
    fn a_prompt_answers_its_keys_with_their_buttons() {
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let buttons = [
            PromptButton::new("Keep"),
            PromptButton::new_destructive("Discard"),
            PromptButton::new("Cancel"),
        ];
        let prompt = Prompt::new(egui::Id::new("test.prompt"), "Question", 300.0, &buttons)
            .with_enter(0)
            .with_escape(2);
        for (events, expected_answer) in [
            (vec![key_press_event(egui::Key::Enter)], Some(0)),
            (vec![key_press_event(egui::Key::Escape)], Some(2)),
            (Vec::new(), None),
        ] {
            let mut answer_index = None;
            let mut body_drawn = false;
            run_pass_with(&egui_context, events, &mut |ui| {
                answer_index = draw_prompt_window(ui.ctx(), &prompt, &mut |_ui| body_drawn = true);
            });
            assert_eq!(answer_index, expected_answer);
            assert!(body_drawn, "the prompt draws the caller's body");
        }
    }

    /// The strip's close button answers what Escape answers.
    #[test]
    fn the_close_button_answers_like_escape() {
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let buttons = [PromptButton::new("Keep"), PromptButton::new("Cancel")];
        let prompt = Prompt::new(egui::Id::new("test.close"), "Question", 300.0, &buttons)
            .with_enter(0)
            .with_escape(1);
        let mut close_button_rect = egui::Rect::NOTHING;
        // The modal is centred on its size from the pass before, so the button
        // is read from a settled pass.
        for _ in 0..3 {
            let mut editor_ui_debugger = EditorUiDebugger::default();
            editor_ui_debugger.set_enabled(true);
            begin_pass(&editor_ui_debugger);
            run_pass_with(&egui_context, Vec::new(), &mut |ui| {
                draw_prompt_window(ui.ctx(), &prompt, &mut |_ui| ());
            });
            end_pass(&mut editor_ui_debugger);
            close_button_rect = editor_ui_debugger
                .elements
                .iter()
                .find(|recorded| recorded.role == ElementRole::IconButton)
                .expect("the prompt draws its close button")
                .rect;
        }
        let mut answer_index = None;
        run_pass_with(
            &egui_context,
            click_events_at(close_button_rect.center()),
            &mut |ui| answer_index = draw_prompt_window(ui.ctx(), &prompt, &mut |_ui| ()),
        );
        assert_eq!(answer_index, Some(1));
    }

    /// A busy prompt still draws its body but takes no answer, and a key bound to
    /// a button the prompt does not have answers nothing.
    #[test]
    fn a_busy_prompt_and_an_unbound_key_answer_nothing() {
        let egui_context = egui::Context::default();
        style::apply_current_theme(&egui_context);
        let buttons = [PromptButton::new("Apply")];
        let busy_prompt = Prompt::new(egui::Id::new("test.busy"), "Busy", 300.0, &buttons)
            .with_enter(0)
            .with_busy_text("Working");
        let unbound_prompt =
            Prompt::new(egui::Id::new("test.unbound"), "Unbound", 300.0, &buttons).with_enter(3);
        for prompt in [busy_prompt, unbound_prompt] {
            let mut answer_index = Some(usize::MAX);
            let mut body_drawn = false;
            run_pass_with(
                &egui_context,
                vec![key_press_event(egui::Key::Enter)],
                &mut |ui| {
                    answer_index =
                        draw_prompt_window(ui.ctx(), &prompt, &mut |_ui| body_drawn = true);
                },
            );
            assert_eq!(answer_index, None, "{}", prompt.title);
            assert!(body_drawn, "{}", prompt.title);
        }
    }
}
