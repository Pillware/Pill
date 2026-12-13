//! The plain data a UI producer builds and a renderer draws.
//!
//! # Responsibilities
//!
//! - [`draw`]: what a UI asks a backend to draw. [`DrawList`] holds the
//!   vertices, the indices and the commands that use them (clip changes and
//!   draws). The module also defines the values those commands use
//!   ([`UiVertex`], [`DrawCommand`], [`Color`], [`Rect`], [`TextureId`]).
//! - [`frame`]: a frame of UI output. [`UiFrame`] holds one [`UiDraw`] per
//!   surface, and the frame carries the textures those draws sample.
//! - [`texture`]: the texture set ([`UiTextureSet`], [`UiTexture`],
//!   [`UiTextureFilter`]). Each texture carries a revision number, and a
//!   backend uploads it when that number changes. A rebuilt backend asks for
//!   every texture again, so it uploads what it lacks instead of drawing
//!   nothing.
//! - [`slot`]: the world resource ([`UiFrameSlot`]) that carries a frame from
//!   the producer to the renderer.
//! - The crate root re-exports every type named above, so a consumer can
//!   write `pill_ui_frame::DrawList` instead of the module path.
//!
//! # Design
//!
//! These types cross DLL boundaries. One DLL builds the UI data and another
//! one draws it (see `pill_renderer_api::RenderFrame.ui`). They live in their
//! own shared crate, so every artifact that builds or draws UI uses the same
//! types. Keeping them here also means the renderer contract can carry them
//! without depending on the UI library. Everything here owns its data, so a
//! consumer never borrows memory from the producer.

/// The values a UI asks a backend to draw.
pub mod draw;
/// A frame of UI output.
pub mod frame;
/// The world resource that carries a frame from the producer to the renderer.
pub mod slot;
/// The textures a frame carries, with a revision number on each.
pub mod texture;

// Current crate
pub use draw::{Color, DrawCommand, DrawList, Rect, TextureId, UiVertex};
pub use frame::{UiDraw, UiFrame};
pub use slot::UiFrameSlot;
pub use texture::{UiTexture, UiTextureFilter, UiTextureSet};
