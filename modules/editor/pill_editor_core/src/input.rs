//! Turns the editor's own window events into one frame of egui input.
//!
//! # Responsibilities
//!
//! - [`build_raw_input`]: builds one frame of [`RawInput`] from the events the
//!   frontend collected for the shell, plus the shell's geometry.
//! - [`map_key`], [`map_pointer_button`] and [`map_modifiers`]: the pure
//!   conversions it composes. Each maps one engine value (a key, a mouse
//!   button, the modifier state) to its egui counterpart.
//!
//! # Design
//!
//! The shell reads [`EditorShellInput::input_events`] and never the game's
//! `Input`. In the native editor a key typed into an Inspector field belongs
//! to the UI, and a project system must not see it. That frontend sorts window
//! events by window: the editor's own windows fill this list, and the game's
//! window fills the engine's input. The browser editor passes the events of
//! its UI window to both.
//!
//! This bridge replays the list as egui events. It carries the pointer
//! position and the modifier state forward as it goes, so each event reports
//! the state that was current at its place in the list.
//!
//! A key held with Ctrl is a command, not typing. The platform still reports
//! the letter as text, so the bridge drops that text. It also adds the copy
//! and cut events that egui's text fields wait for, because egui never reads
//! those two chords from the key itself.

// External crates
use egui::{
    Event, ImeEvent, Modifiers, MouseWheelUnit, Pos2, RawInput, Rect, Vec2, ViewportId,
    ViewportInfo,
};
use pill_core::math::Vector2f;
use pill_engine::input::{
    ButtonState, InputEvent, KeyCode, Modifiers as EngineModifiers, MouseButton, ScrollDelta,
};

// Current crate
use crate::boundary::EditorShellInput;

// =============================================================================
// Types
// =============================================================================

/// The state the bridge carries from one event to the next while it replays
/// the shell's list.
///
/// egui's pointer events carry their own position and modifier state, but the
/// engine reports those as separate events. This type remembers the last value
/// of each, so a button press reports where the pointer was and which modifier
/// keys were held at that point in the list.
#[derive(Default)]
struct EventReplayState {
    /// The modifier state the last `ModifiersChanged` event reported.
    modifiers: Modifiers,
    /// Whether the Super key is held. egui's [`Modifiers`] has no field for it.
    is_super_held: bool,
    /// The pointer's last known position, in logical points.
    pointer_position: Option<Pos2>,
}

impl EventReplayState {
    /// Turns `event` into its egui events and appends them to `egui_events`.
    ///
    /// The pointer position and modifier state are updated as it goes, so the
    /// next event is reported with them. Events the shell has no use for (raw
    /// motion, gamepads, focus) append nothing.
    fn push_egui_events(
        &mut self,
        event: &InputEvent,
        scale_factor: f32,
        egui_events: &mut Vec<Event>,
    ) {
        let to_logical_position =
            |position: Vector2f| Pos2::new(position.x / scale_factor, position.y / scale_factor);
        match event {
            InputEvent::ModifiersChanged {
                modifiers: engine_modifiers,
            } => {
                self.is_super_held = engine_modifiers.super_key;
                let egui_modifiers = map_modifiers(*engine_modifiers);
                // egui keeps the held modifiers itself and learns of a change
                // only from this event. A Shift or Ctrl click reads them there.
                if egui_modifiers != self.modifiers {
                    self.modifiers = egui_modifiers;
                    egui_events.push(Event::ModifiersChanged(egui_modifiers));
                }
            }
            InputEvent::CursorMoved { position } => {
                let logical_position = to_logical_position(*position);
                self.pointer_position = Some(logical_position);
                egui_events.push(Event::PointerMoved(logical_position));
            }
            InputEvent::CursorLeft => {
                self.pointer_position = None;
                egui_events.push(Event::PointerGone);
            }
            InputEvent::MouseButton {
                button: engine_button,
                state: button_state,
            } => {
                // Without a position egui cannot attribute the press to a
                // widget, so a button event before any move is dropped.
                let (Some(position), Some(egui_button)) =
                    (self.pointer_position, map_pointer_button(*engine_button))
                else {
                    return;
                };
                egui_events.push(Event::PointerButton {
                    pos: position,
                    button: egui_button,
                    pressed: *button_state == ButtonState::Pressed,
                    modifiers: self.modifiers,
                });
            }
            InputEvent::MouseWheel {
                delta: scroll_delta,
            } => {
                let (unit, delta) = match scroll_delta {
                    ScrollDelta::Lines(lines) => {
                        (MouseWheelUnit::Line, Vec2::new(lines.x, lines.y))
                    }
                    ScrollDelta::Pixels(pixels) => (
                        MouseWheelUnit::Point,
                        Vec2::new(pixels.x / scale_factor, pixels.y / scale_factor),
                    ),
                };
                egui_events.push(Event::MouseWheel {
                    unit,
                    delta,
                    modifiers: self.modifiers,
                    phase: egui::TouchPhase::Move,
                });
            }
            InputEvent::Key {
                key,
                state: button_state,
            } => {
                let is_pressed = *button_state == ButtonState::Pressed;
                if let Some(key) = map_key(*key) {
                    egui_events.push(Event::Key {
                        key,
                        physical_key: Some(key),
                        pressed: is_pressed,
                        repeat: false,
                        modifiers: self.modifiers,
                    });
                }
                // The key event stays beside these two, because the Console
                // reads its own copy chord from the key.
                if is_pressed && self.modifiers.command && !self.modifiers.alt {
                    match key {
                        KeyCode::KeyC => egui_events.push(Event::Copy),
                        KeyCode::KeyX => egui_events.push(Event::Cut),
                        _ => {}
                    }
                }
            }
            InputEvent::KeyRepeat { key } => {
                if let Some(key) = map_key(*key) {
                    egui_events.push(Event::Key {
                        key,
                        physical_key: Some(key),
                        pressed: true,
                        repeat: true,
                        modifiers: self.modifiers,
                    });
                }
            }
            InputEvent::TextInput { text } => {
                if !self.is_command_chord_held() {
                    egui_events.push(Event::Text(text.clone()));
                }
            }
            InputEvent::ImePreedit { text, .. } => {
                egui_events.push(Event::Ime(ImeEvent::Preedit {
                    text: text.clone(),
                    active_range_chars: None,
                }));
            }
            InputEvent::ImeCommit { text } => {
                egui_events.push(Event::Ime(ImeEvent::Commit(text.clone())));
            }
            // Raw motion, focus and gamepads are not for the shell. The game
            // receives them through its own input, and the editor's cameras
            // read the pointer themselves.
            InputEvent::MouseMotion { .. }
            | InputEvent::FocusLost
            | InputEvent::GamepadConnected { .. }
            | InputEvent::GamepadDisconnected { .. }
            | InputEvent::GamepadButton { .. }
            | InputEvent::GamepadAxis { .. } => {}
        }
    }

    /// Whether the held modifiers make a key a command, so its text is not
    /// typing.
    ///
    /// Ctrl and Alt together still type: a browser reports AltGr that way, and
    /// AltGr is how many layouts write their own letters. On macOS Alt alone
    /// types too, because Option is that system's AltGr.
    fn is_command_chord_held(&self) -> bool {
        let is_alt_command = self.modifiers.alt && !cfg!(target_os = "macos");
        self.is_super_held
            || (self.modifiers.ctrl && !self.modifiers.alt)
            || (is_alt_command && !self.modifiers.ctrl)
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Builds one frame of egui input from the shell's events and geometry.
///
/// The engine reports the cursor position and pixel scroll deltas in physical
/// pixels, so they are divided by `shell_input.scale_factor`. The screen size
/// is already in logical points and is used as it is.
///
/// A scale factor that is zero or negative falls back to one, so the divisions
/// stay finite.
///
/// `held_modifiers` is what the egui context that takes this input already
/// holds. A window reports a modifier only when it changes, so a key held
/// since an earlier frame is known from there alone.
pub fn build_raw_input(shell_input: &EditorShellInput, held_modifiers: Modifiers) -> RawInput {
    let scale_factor = if shell_input.scale_factor > 0.0 {
        shell_input.scale_factor
    } else {
        1.0
    };
    // Step 1: build the state the events are replayed against. The pointer
    // starts where the frontend last saw it, in logical points.
    let mut event_replay_state = EventReplayState {
        modifiers: held_modifiers,
        is_super_held: false,
        pointer_position: shell_input
            .cursor_position
            .map(|position| Pos2::new(position.x / scale_factor, position.y / scale_factor)),
    };
    // Step 2: replay the events, in the order they happened.
    let mut egui_events = Vec::new();
    for event in &shell_input.input_events {
        event_replay_state.push_egui_events(event, scale_factor, &mut egui_events);
    }
    // Step 3: the OS clipboard's text. egui pastes only from an `Event::Paste`,
    // and the clipboard is not one of the window events. So the frontend reads
    // the clipboard on a frame whose events hold a paste chord, and passes the
    // text here to be appended.
    if let Some(text) = shell_input.paste_text.as_ref() {
        egui_events.push(Event::Paste(text.clone()));
    }

    RawInput {
        screen_rect: Some(Rect::from_min_size(
            Pos2::ZERO,
            Vec2::new(shell_input.window_size.x, shell_input.window_size.y),
        )),
        viewports: build_root_viewport(scale_factor),
        time: Some(shell_input.elapsed_seconds),
        focused: shell_input.focused,
        events: egui_events,
        ..Default::default()
    }
}

/// The root viewport at the display's scale, so egui draws a point as
/// `scale_factor` physical pixels.
pub fn build_root_viewport(scale_factor: f32) -> egui::ViewportIdMap<ViewportInfo> {
    std::iter::once((
        ViewportId::ROOT,
        ViewportInfo {
            native_pixels_per_point: Some(scale_factor),
            ..Default::default()
        },
    ))
    .collect()
}

/// Returns the egui pointer button for an engine mouse button.
///
/// The side buttons (`Back` and `Forward`) have no mapping, so they return
/// `None` and their presses never reach egui.
pub fn map_pointer_button(engine_button: MouseButton) -> Option<egui::PointerButton> {
    Some(match engine_button {
        MouseButton::Left => egui::PointerButton::Primary,
        MouseButton::Right => egui::PointerButton::Secondary,
        MouseButton::Middle => egui::PointerButton::Middle,
        _ => return None,
    })
}

/// Copies the engine's modifier state into egui's.
///
/// Ctrl becomes both `ctrl` and `command`, because egui's `command` means the
/// platform's shortcut key. The engine's Super key is dropped, since egui's
/// `Modifiers` has no field for it.
pub fn map_modifiers(engine_modifiers: EngineModifiers) -> Modifiers {
    Modifiers {
        alt: engine_modifiers.alt,
        ctrl: engine_modifiers.control,
        shift: engine_modifiers.shift,
        mac_cmd: false,
        command: engine_modifiers.control,
    }
}

/// Returns the egui key for an engine key, or `None` for a key egui does not name.
pub fn map_key(key: KeyCode) -> Option<egui::Key> {
    use egui::Key;
    Some(match key {
        KeyCode::KeyA => Key::A,
        KeyCode::KeyB => Key::B,
        KeyCode::KeyC => Key::C,
        KeyCode::KeyD => Key::D,
        KeyCode::KeyE => Key::E,
        KeyCode::KeyF => Key::F,
        KeyCode::KeyG => Key::G,
        KeyCode::KeyH => Key::H,
        KeyCode::KeyI => Key::I,
        KeyCode::KeyJ => Key::J,
        KeyCode::KeyK => Key::K,
        KeyCode::KeyL => Key::L,
        KeyCode::KeyM => Key::M,
        KeyCode::KeyN => Key::N,
        KeyCode::KeyO => Key::O,
        KeyCode::KeyP => Key::P,
        KeyCode::KeyQ => Key::Q,
        KeyCode::KeyR => Key::R,
        KeyCode::KeyS => Key::S,
        KeyCode::KeyT => Key::T,
        KeyCode::KeyU => Key::U,
        KeyCode::KeyV => Key::V,
        KeyCode::KeyW => Key::W,
        KeyCode::KeyX => Key::X,
        KeyCode::KeyY => Key::Y,
        KeyCode::KeyZ => Key::Z,
        KeyCode::Digit0 => Key::Num0,
        KeyCode::Digit1 => Key::Num1,
        KeyCode::Digit2 => Key::Num2,
        KeyCode::Digit3 => Key::Num3,
        KeyCode::Digit4 => Key::Num4,
        KeyCode::Digit5 => Key::Num5,
        KeyCode::Digit6 => Key::Num6,
        KeyCode::Digit7 => Key::Num7,
        KeyCode::Digit8 => Key::Num8,
        KeyCode::Digit9 => Key::Num9,
        KeyCode::Numpad0 => Key::Num0,
        KeyCode::Numpad1 => Key::Num1,
        KeyCode::Numpad2 => Key::Num2,
        KeyCode::Numpad3 => Key::Num3,
        KeyCode::Numpad4 => Key::Num4,
        KeyCode::Numpad5 => Key::Num5,
        KeyCode::Numpad6 => Key::Num6,
        KeyCode::Numpad7 => Key::Num7,
        KeyCode::Numpad8 => Key::Num8,
        KeyCode::Numpad9 => Key::Num9,
        KeyCode::F1 => Key::F1,
        KeyCode::F2 => Key::F2,
        KeyCode::F3 => Key::F3,
        KeyCode::F4 => Key::F4,
        KeyCode::F5 => Key::F5,
        KeyCode::F6 => Key::F6,
        KeyCode::F7 => Key::F7,
        KeyCode::F8 => Key::F8,
        KeyCode::F9 => Key::F9,
        KeyCode::F10 => Key::F10,
        KeyCode::F11 => Key::F11,
        KeyCode::F12 => Key::F12,
        KeyCode::F13 => Key::F13,
        KeyCode::F14 => Key::F14,
        KeyCode::F15 => Key::F15,
        KeyCode::F16 => Key::F16,
        KeyCode::F17 => Key::F17,
        KeyCode::F18 => Key::F18,
        KeyCode::F19 => Key::F19,
        KeyCode::F20 => Key::F20,
        KeyCode::ArrowUp => Key::ArrowUp,
        KeyCode::ArrowDown => Key::ArrowDown,
        KeyCode::ArrowLeft => Key::ArrowLeft,
        KeyCode::ArrowRight => Key::ArrowRight,
        KeyCode::Enter | KeyCode::NumpadEnter => Key::Enter,
        KeyCode::Space => Key::Space,
        KeyCode::Tab => Key::Tab,
        KeyCode::Escape => Key::Escape,
        KeyCode::Backspace => Key::Backspace,
        KeyCode::Delete => Key::Delete,
        KeyCode::Insert => Key::Insert,
        KeyCode::Home => Key::Home,
        KeyCode::End => Key::End,
        KeyCode::PageUp => Key::PageUp,
        KeyCode::PageDown => Key::PageDown,
        KeyCode::Minus | KeyCode::NumpadSubtract => Key::Minus,
        KeyCode::Equal => Key::Equals,
        KeyCode::Comma | KeyCode::NumpadDecimal => Key::Comma,
        KeyCode::Period => Key::Period,
        KeyCode::Slash => Key::Slash,
        KeyCode::Backslash => Key::Backslash,
        KeyCode::Semicolon => Key::Semicolon,
        KeyCode::Quote => Key::Quote,
        KeyCode::BracketLeft => Key::OpenBracket,
        KeyCode::BracketRight => Key::CloseBracket,
        _ => return None,
    })
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_map_to_egui() {
        assert_eq!(map_key(KeyCode::KeyA), Some(egui::Key::A));
        assert_eq!(map_key(KeyCode::Digit7), Some(egui::Key::Num7));
        assert_eq!(map_key(KeyCode::ArrowUp), Some(egui::Key::ArrowUp));
        assert_eq!(map_key(KeyCode::F12), Some(egui::Key::F12));
        assert_eq!(map_key(KeyCode::LaunchMail), None);
    }

    #[test]
    fn modifiers_map_to_egui() {
        let engine_modifiers = EngineModifiers {
            shift: true,
            control: true,
            alt: false,
            super_key: true,
        };
        let egui_modifiers = map_modifiers(engine_modifiers);
        assert!(egui_modifiers.shift);
        assert!(egui_modifiers.ctrl);
        assert!(egui_modifiers.command);
        assert!(!egui_modifiers.alt);
    }

    #[test]
    fn raw_input_carries_geometry_and_replays_the_events() {
        let mut shell_input = EditorShellInput {
            window_size: Vector2f::new(800.0, 600.0),
            scale_factor: 2.0,
            focused: true,
            elapsed_seconds: 12.5,
            frames_per_second: 117.0,
            ..Default::default()
        };
        let egui_input = build_raw_input(&shell_input, Modifiers::default());
        assert_eq!(
            egui_input.screen_rect,
            Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0)))
        );
        assert_eq!(egui_input.viewport().native_pixels_per_point, Some(2.0));
        assert_eq!(egui_input.time, Some(12.5));
        assert!(egui_input.focused);
        // The shell reads its own event list, so a frame with no events has
        // no input at all. Nothing is filled in from the game's state.
        assert!(egui_input.events.is_empty());

        shell_input.input_events = vec![InputEvent::CursorLeft];
        let cursor_left_egui_input = build_raw_input(&shell_input, Modifiers::default());
        assert!(matches!(
            cursor_left_egui_input.events.as_slice(),
            [Event::PointerGone]
        ));
    }

    #[test]
    fn a_key_carries_the_modifiers_in_force_when_it_happened() {
        let shell_input = EditorShellInput {
            input_events: vec![
                InputEvent::ModifiersChanged {
                    modifiers: EngineModifiers {
                        control: true,
                        ..Default::default()
                    },
                },
                InputEvent::Key {
                    key: KeyCode::KeyD,
                    state: ButtonState::Pressed,
                },
                InputEvent::ModifiersChanged {
                    modifiers: EngineModifiers::default(),
                },
                InputEvent::Key {
                    key: KeyCode::KeyD,
                    state: ButtonState::Released,
                },
            ],
            ..Default::default()
        };
        let egui_input = build_raw_input(&shell_input, Modifiers::default());
        let [Event::ModifiersChanged(_), Event::Key {
            modifiers, pressed, ..
        }, Event::ModifiersChanged(_), Event::Key {
            modifiers: released_modifiers,
            pressed: released,
            ..
        }] = egui_input.events.as_slice()
        else {
            panic!(
                "expected two changes and two keys, got {:?}",
                egui_input.events
            );
        };
        assert!(modifiers.ctrl);
        assert!(pressed);
        assert!(!released_modifiers.ctrl);
        assert!(!released);
    }

    #[test]
    fn a_button_press_lands_where_the_pointer_was() {
        let shell_input = EditorShellInput {
            scale_factor: 2.0,
            input_events: vec![
                InputEvent::CursorMoved {
                    position: Vector2f::new(200.0, 100.0),
                },
                InputEvent::MouseButton {
                    button: MouseButton::Left,
                    state: ButtonState::Pressed,
                },
            ],
            ..Default::default()
        };
        let egui_input = build_raw_input(&shell_input, Modifiers::default());
        let [Event::PointerMoved(moved_position), Event::PointerButton {
            pos: position,
            button: pointer,
            pressed,
            ..
        }] = egui_input.events.as_slice()
        else {
            panic!("expected a move and a press, got {:?}", egui_input.events);
        };
        assert_eq!(*moved_position, Pos2::new(100.0, 50.0));
        assert_eq!(*position, Pos2::new(100.0, 50.0));
        assert_eq!(*pointer, egui::PointerButton::Primary);
        assert!(pressed);
    }

    #[test]
    fn a_button_before_any_move_is_dropped() {
        let shell_input = EditorShellInput {
            input_events: vec![InputEvent::MouseButton {
                button: MouseButton::Left,
                state: ButtonState::Released,
            }],
            ..Default::default()
        };
        assert!(build_raw_input(&shell_input, Modifiers::default())
            .events
            .is_empty());
    }

    #[test]
    fn a_seeded_cursor_places_a_release_that_has_no_move() {
        let shell_input = EditorShellInput {
            scale_factor: 2.0,
            cursor_position: Some(Vector2f::new(200.0, 100.0)),
            input_events: vec![InputEvent::MouseButton {
                button: MouseButton::Left,
                state: ButtonState::Released,
            }],
            ..Default::default()
        };
        let egui_input = build_raw_input(&shell_input, Modifiers::default());
        let [Event::PointerButton {
            pos: position,
            pressed,
            ..
        }] = egui_input.events.as_slice()
        else {
            panic!("expected one release, got {:?}", egui_input.events);
        };
        assert_eq!(*position, Pos2::new(100.0, 50.0));
        assert!(!pressed);
    }

    #[test]
    fn text_and_ime_commit_forward_to_egui() {
        let shell_input = EditorShellInput {
            input_events: vec![
                InputEvent::TextInput {
                    text: "zzz".to_owned(),
                },
                InputEvent::ImePreedit {
                    text: "zo".to_owned(),
                    cursor: None,
                },
                InputEvent::ImeCommit {
                    text: "zoo".to_owned(),
                },
            ],
            ..Default::default()
        };
        let egui_input = build_raw_input(&shell_input, Modifiers::default());
        assert_eq!(
            egui_input.events,
            vec![
                Event::Text("zzz".to_owned()),
                Event::Ime(ImeEvent::Preedit {
                    text: "zo".to_owned(),
                    active_range_chars: None,
                }),
                Event::Ime(ImeEvent::Commit("zoo".to_owned())),
            ]
        );
    }

    /// Presses `key` and reports `text` for it while `modifiers` are held, the
    /// way a window does.
    fn replay_typed_key(modifiers: EngineModifiers, key: KeyCode, text: &str) -> Vec<Event> {
        let shell_input = EditorShellInput {
            input_events: vec![
                InputEvent::ModifiersChanged { modifiers },
                InputEvent::Key {
                    key,
                    state: ButtonState::Pressed,
                },
                InputEvent::TextInput {
                    text: text.to_owned(),
                },
            ],
            ..Default::default()
        };
        build_raw_input(&shell_input, Modifiers::default()).events
    }

    /// Whether `egui_events` types anything.
    fn has_text(egui_events: &[Event]) -> bool {
        egui_events
            .iter()
            .any(|egui_event| matches!(egui_event, Event::Text(_)))
    }

    #[test]
    fn a_ctrl_chord_copies_and_cuts_instead_of_typing() {
        let control_held = EngineModifiers {
            control: true,
            ..Default::default()
        };
        let copy_events = replay_typed_key(control_held, KeyCode::KeyC, "c");
        assert!(copy_events.contains(&Event::Copy));
        assert!(!has_text(&copy_events));
        let cut_events = replay_typed_key(control_held, KeyCode::KeyX, "x");
        assert!(cut_events.contains(&Event::Cut));
        assert!(!has_text(&cut_events));
    }

    #[test]
    fn a_plain_or_shifted_letter_still_types() {
        let plain_events = replay_typed_key(EngineModifiers::default(), KeyCode::KeyC, "c");
        assert!(has_text(&plain_events));
        assert!(!plain_events.contains(&Event::Copy));
        let shift_held = EngineModifiers {
            shift: true,
            ..Default::default()
        };
        assert!(has_text(&replay_typed_key(shift_held, KeyCode::KeyC, "C")));
    }

    /// A browser reports AltGr as Ctrl and Alt together, and the letter it
    /// writes must reach the field.
    #[test]
    fn an_alt_gr_letter_types_and_never_copies() {
        let alt_gr_held = EngineModifiers {
            control: true,
            alt: true,
            ..Default::default()
        };
        let alt_gr_events = replay_typed_key(alt_gr_held, KeyCode::KeyC, "\u{107}");
        assert!(has_text(&alt_gr_events));
        assert!(!alt_gr_events.contains(&Event::Copy));
    }

    /// Ctrl was pressed in an earlier frame, so this frame's list never names
    /// it.
    #[test]
    fn a_modifier_held_since_an_earlier_frame_still_counts() {
        let shell_input = EditorShellInput {
            input_events: vec![InputEvent::Key {
                key: KeyCode::KeyC,
                state: ButtonState::Pressed,
            }],
            ..Default::default()
        };
        let egui_input = build_raw_input(&shell_input, Modifiers::COMMAND | Modifiers::CTRL);
        assert!(egui_input.events.contains(&Event::Copy));
    }

    /// Runs the chords through a real text field: everything is selected, cut
    /// and reported for the clipboard.
    #[test]
    fn a_focused_field_selects_all_and_cuts() {
        let egui_context = egui::Context::default();
        let mut field_text = "metal".to_owned();
        let field_id = egui::Id::new("field");
        let mut copied_text = None;
        for key in [None, Some(KeyCode::KeyA), Some(KeyCode::KeyX)] {
            let egui_input = match key {
                Some(key) => RawInput {
                    events: replay_typed_key(
                        EngineModifiers {
                            control: true,
                            ..Default::default()
                        },
                        key,
                        "a",
                    ),
                    ..Default::default()
                },
                None => RawInput::default(),
            };
            let mut egui_output = egui_context.run_ui(egui_input, |ui| {
                ui.memory_mut(|memory| memory.request_focus(field_id));
                ui.add(egui::TextEdit::singleline(&mut field_text).id(field_id));
            });
            egui_output.textures_delta.clear();
            for output_command in &egui_output.platform_output.commands {
                if let egui::OutputCommand::CopyText(text) = output_command {
                    copied_text = Some(text.clone());
                }
            }
        }
        assert_eq!(copied_text.as_deref(), Some("metal"));
        assert_eq!(field_text, "");
    }
}
