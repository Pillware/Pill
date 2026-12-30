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
    /// The heading above the body.
    pub title: &'a str,
    /// The prompt's width, in points.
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

/// Draws `prompt` as an egui modal: its title, then the caller's `body`, then
/// its buttons. Returns the index of the button the person chose this frame,
/// by click or by the key bound to it.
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
    egui::Modal::new(prompt.id)
        .backdrop_color(style::modal_backdrop())
        .show(egui_context, |ui| {
            // Step 1: the question and what it is about.
            ui.set_width(prompt.width);
            ui.heading(prompt.title);
            ui.separator();
            body(ui);
            ui.separator();
            // Step 2: a busy prompt only says so; its caller ends the work and
            // closes it.
            if let Some(busy_text) = prompt.busy_text {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(busy_text);
                });
                return None;
            }
            // Step 3: the buttons, then the keys bound to them.
            let clicked_button_index = draw_prompt_buttons(ui, prompt.buttons);
            let (enter_pressed, escape_pressed) = ui.input(|input| {
                (
                    input.key_pressed(egui::Key::Enter),
                    input.key_pressed(egui::Key::Escape),
                )
            });
            let bound_index = |button_index: Option<usize>| {
                button_index.filter(|&index| index < prompt.buttons.len())
            };
            clicked_button_index
                .or(bound_index(prompt.enter_button_index).filter(|_| enter_pressed))
                .or(bound_index(prompt.escape_button_index).filter(|_| escape_pressed))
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

    /// A busy prompt still draws its body but takes no answer, and a key bound to
    /// a button the prompt does not have answers nothing.
    #[test]
    fn a_busy_prompt_and_an_unbound_key_answer_nothing() {
        let egui_context = egui::Context::default();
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
