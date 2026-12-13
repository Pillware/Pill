//! Input translation shared by the frontends.
//!
//! # Responsibilities
//!
//! - Turn winit window and device events into the engine's
//!   [`InputEvent`](pill_engine::InputEvent)s ([`winit_events`], feature
//!   `winit`).
//! - Own the gamepads: poll them into input events, and play the rumble (the
//!   controller vibration) the game's systems ask for ([`gamepads`], feature
//!   `gamepad`, native builds only).
//!
//! # Design
//!
//! The engine defines what input is (`pill_engine::input`) and links no
//! platform library. `pill_player` does not link winit either. Each frontend
//! receives its platform's events in its own loop, so the translation lives
//! here, shared by every frontend that handles winit events: `pill_standalone`,
//! `pill_editor`, `pill_web` and `pill_web_editor`.
//!
//! Only `pill_standalone` polls gamepads and plays their rumble; the others
//! pass window input only. A frontend sends the translated events to
//! `FrameDriver::push_input` between frames. One that also polls gamepads gives
//! the requests from `FrameDriver::take_rumble_requests` to
//! [`gamepads::Gamepads::play_rumble`] after the frame.

/// Gamepads: polled into input events, with rumble played on request.
#[cfg(all(feature = "gamepad", not(target_arch = "wasm32")))]
pub mod gamepads;

/// winit's window and device events as engine input events.
#[cfg(feature = "winit")]
pub mod winit_events;
