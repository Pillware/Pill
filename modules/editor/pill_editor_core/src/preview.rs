//! Fixed preview states for the widgets gallery.
//!
//! # Responsibilities
//!
//! - [`PreviewState`]: the states a gallery cell draws a widget in.
//! - [`apply_preview_state`]: marks a widget's response with the pointer flags
//!   a state stands for, so the widget's paint selects the matching role.
//!
//! # Design
//!
//! A widget paints its state from the response egui gave it - hovered,
//! pressed, dragged. The gallery shows cells without a pointer, so it hands
//! the widget a [`PreviewState`] and the widget calls
//! [`apply_preview_state`] on its own response before it paints: the same
//! selectors a live hover or press uses then pick the preview state's role.
//! `On`, `Disabled`, `Refused` and `Invalid` leave the pointer clear; the
//! widget's own value (a switch's bool, a button's `active`) or its field
//! paint carries those looks.

// Standard library
use std::cell::Cell;

// External crates
use egui::response::Flags;
use egui::Response;

// =============================================================================
// Constants and State
// =============================================================================

thread_local! {
    /// The fixed preview state the field look of this thread is drawn in, or
    /// `None` when the fields follow the pointer.
    static ACTIVE_PREVIEW_STATE: Cell<Option<PreviewState>> = const { Cell::new(None) };
}

// =============================================================================
// Types
// =============================================================================

/// A fixed state a widgets-gallery cell draws a widget in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PreviewState {
    /// At rest, with no pointer on the widget.
    Idle,
    /// Under the pointer.
    Hovered,
    /// Pressed, dragged or being edited.
    Active,
    /// Switched on or selected.
    On,
    /// Dimmed and taking no input.
    Disabled,
    /// A drop target that refuses the dragged item.
    Refused,
    /// A field whose text does not parse, or another error look.
    Invalid,
}

impl PreviewState {
    /// Every state, in the order a gallery row shows them.
    pub const ALL: [PreviewState; 7] = [
        Self::Idle,
        Self::Hovered,
        Self::Active,
        Self::On,
        Self::Disabled,
        Self::Refused,
        Self::Invalid,
    ];

    /// The wire word the gallery's cell log uses.
    pub fn wire_name(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Hovered => "hovered",
            Self::Active => "active",
            Self::On => "on",
            Self::Disabled => "disabled",
            Self::Refused => "refused",
            Self::Invalid => "invalid",
        }
    }

    /// Whether the state stands for the widget switched on or selected.
    pub fn is_on(self) -> bool {
        matches!(self, Self::On)
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Runs `draw_contents` with `preview_state` as the field look's fixed
/// preview state, then restores the state that was active before.
///
/// The field and check-box style helpers ([`crate::style::apply_field_style`],
/// [`crate::style::apply_check_box_style`]) read this state, so a field widget
/// wrapped in it draws its fixed look whatever the pointer does.
pub fn draw_in_preview_state<R>(
    preview_state: PreviewState,
    draw_contents: impl FnOnce() -> R,
) -> R {
    let previous_preview_state =
        ACTIVE_PREVIEW_STATE.with(|cell| cell.replace(Some(preview_state)));
    let contents_return_value = draw_contents();
    ACTIVE_PREVIEW_STATE.with(|cell| cell.set(previous_preview_state));
    contents_return_value
}

/// The preview state the field look is fixed to, or `None` when it follows
/// the pointer.
pub fn active_preview_state() -> Option<PreviewState> {
    ACTIVE_PREVIEW_STATE.with(Cell::get)
}

/// Marks `response` as in the preview state `preview_state`: the pointer
/// flags a widget's paint reads are set or cleared, so the widget selects
/// the same per-state role a live state would.
///
/// `On`, `Disabled`, `Refused` and `Invalid` leave the pointer clear: those
/// looks belong to the widget's own value or to its field paint.
pub fn apply_preview_state(response: &mut Response, preview_state: PreviewState) {
    let pointer_flags = Flags::HOVERED | Flags::IS_POINTER_BUTTON_DOWN_ON;
    match preview_state {
        PreviewState::Hovered => {
            response.flags.insert(Flags::HOVERED);
            response.flags.remove(Flags::IS_POINTER_BUTTON_DOWN_ON);
        }
        PreviewState::Active => {
            response
                .flags
                .insert(Flags::HOVERED | Flags::IS_POINTER_BUTTON_DOWN_ON);
        }
        PreviewState::Idle
        | PreviewState::On
        | PreviewState::Disabled
        | PreviewState::Refused
        | PreviewState::Invalid => {
            response.flags.remove(pointer_flags);
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// Every state has its own wire word, and the word is lowercase.
    #[test]
    fn every_state_has_its_own_wire_word() {
        let mut wire_names = Vec::new();
        for preview_state in PreviewState::ALL {
            let wire_name = preview_state.wire_name();
            assert_eq!(
                wire_name,
                wire_name.to_lowercase(),
                "{wire_name} is not lowercase"
            );
            assert!(
                !wire_names.contains(&wire_name),
                "{wire_name} is listed twice"
            );
            wire_names.push(wire_name);
        }
        assert_eq!(wire_names.len(), PreviewState::ALL.len());
    }

    /// A response flags `Hovered` and `Active` as the pointer would and clears
    /// them for the states that leave the pointer alone.
    #[test]
    fn the_pointer_flags_follow_the_state() {
        let egui_context = egui::Context::default();
        let mut checked_states = Vec::new();
        let mut frame_output = egui_context.run_ui(egui::RawInput::default(), |ui| {
            for preview_state in PreviewState::ALL {
                let (_, mut response) =
                    ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::click());
                apply_preview_state(&mut response, preview_state);
                checked_states.push((
                    preview_state,
                    response.hovered(),
                    response.is_pointer_button_down_on(),
                ));
            }
        });
        frame_output.textures_delta.clear();
        for (state, is_hovered, is_pressed) in checked_states {
            match state {
                PreviewState::Hovered => {
                    assert!(is_hovered, "Hovered did not flag the response hovered");
                    assert!(!is_pressed);
                }
                PreviewState::Active => {
                    assert!(is_hovered, "Active did not flag the response hovered");
                    assert!(is_pressed, "Active did not flag the response pressed");
                }
                _ => {
                    assert!(!is_hovered, "{state:?} left the response hovered");
                    assert!(!is_pressed, "{state:?} left the response pressed");
                }
            }
        }
    }

    /// The preview scope is active only inside `draw_in_preview_state`, and a
    /// nested scope restores the state it replaced.
    #[test]
    fn the_preview_scope_is_active_only_while_it_draws() {
        assert_eq!(active_preview_state(), None);
        draw_in_preview_state(PreviewState::Hovered, || {
            assert_eq!(active_preview_state(), Some(PreviewState::Hovered));
            let nested_preview_state =
                draw_in_preview_state(PreviewState::Invalid, active_preview_state);
            assert_eq!(nested_preview_state, Some(PreviewState::Invalid));
            assert_eq!(active_preview_state(), Some(PreviewState::Hovered));
        });
        assert_eq!(active_preview_state(), None);
    }
}
