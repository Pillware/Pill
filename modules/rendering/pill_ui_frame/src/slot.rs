//! The world resource a UI producer puts a frame into and a renderer takes it
//! from.
//!
//! # Responsibilities
//!
//! - [`UiFrameSlot`]: the world resource that holds the newest [`UiFrame`] a UI
//!   producer built. It offers `publish` and `take` for the frame, `is_empty`,
//!   and `clear` to drop a frame but keep the memory it allocated.
//! - `request_texture_resend` and `texture_resend_generation`: the pair a
//!   painter uses to ask for every texture again, and a producer uses to see
//!   whether that request is new.
//!
//! # Design
//!
//! A UI producer and a renderer meet here instead of naming each other. The
//! producer (a project's egui pass) writes what it drew, and the renderer
//! takes the frame and draws it. Neither side depends on the other's crate,
//! so a project can link the game-UI library while the renderer module draws
//! without linking it too. On Windows, one link unit cannot hold two copies of
//! the same third-party dependency graph built in different ways.
//!
//! The slot lives beside the data it holds rather than in the engine core, so
//! the core names no UI types. Both sides link this crate, so they share one
//! slot type, and its [`Resource::shared_name`] is pinned. The resource id
//! comes from that name rather than from a per-artifact type id, so the
//! project's DLL and the renderer module reach one resource. A changed name
//! would register a second one.

// External crates
use pill_engine_core::resource::Resource;

// Current crate
use crate::frame::UiFrame;

// =============================================================================
// UiFrameSlot
// =============================================================================

/// Holds the frame the last UI pass published until the renderer takes it.
#[derive(Debug, Default)]
pub struct UiFrameSlot {
    /// The frame waiting for the renderer; `None` before the first publish
    /// and again after a `take`.
    frame: Option<UiFrame>,
    /// The number of the newest request to send every texture again.
    ///
    /// A rebuilt renderer module starts with an empty texture map. The
    /// producer, a shared library that outlives it, has already sent every
    /// image once, so nothing new is waiting to go out. A painter in that
    /// state asks for everything again. The producer compares this number
    /// with the one it last served, and when the two differ it sends every
    /// texture it holds again.
    texture_resend_generation: u64,
}

impl UiFrameSlot {
    /// Creates an empty slot.
    pub fn new() -> UiFrameSlot {
        UiFrameSlot::default()
    }

    /// Whether the slot holds no frame, or only an empty one.
    pub fn is_empty(&self) -> bool {
        self.frame.as_ref().is_none_or(UiFrame::is_empty)
    }

    /// Stores `frame` for the renderer, replacing any frame not taken yet.
    ///
    /// The newest frame is the one worth drawing. When a producer runs twice
    /// between two renderer passes, the second frame replaces the first, so
    /// the renderer never works through a queue of older frames.
    pub fn publish(&mut self, frame: UiFrame) {
        self.frame = Some(frame);
    }

    /// Takes the frame out of the slot, leaving it empty.
    ///
    /// Returns an empty frame when none is waiting.
    pub fn take(&mut self) -> UiFrame {
        self.frame.take().unwrap_or_default()
    }

    /// Empties the waiting frame but keeps the memory it allocated.
    pub fn clear(&mut self) {
        if let Some(frame) = self.frame.as_mut() {
            frame.clear();
        }
    }

    /// Asks the producer to send every texture again.
    ///
    /// A painter calls this when its texture map starts empty, which happens
    /// after a renderer module is rebuilt. The producer sends a texture only
    /// when its revision changed, so without this request a rebuilt painter
    /// would wait for each image to change again. The full rule, covering the
    /// revision set and this request, is in [`crate::texture`].
    pub fn request_texture_resend(&mut self) {
        self.texture_resend_generation = self.texture_resend_generation.wrapping_add(1);
    }

    /// The number of the newest request to send every texture again.
    ///
    /// A producer sends its textures again when this differs from the value
    /// it last served.
    pub fn texture_resend_generation(&self) -> u64 {
        self.texture_resend_generation
    }
}

impl Resource for UiFrameSlot {
    /// Infrastructure, not game state: Play leaves this value alone and
    /// Stop does not restore it.
    fn play_state() -> pill_engine_core::resource::PlayState {
        pill_engine_core::resource::PlayState::Keep
    }

    /// Names this resource across DLLs, so the project's DLL and a renderer
    /// module built separately find one slot. Changing the string would
    /// register a second resource.
    fn shared_name() -> Option<&'static str> {
        Some("pill_ui_frame::UiFrameSlot")
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::draw::{Color, DrawList, Rect, TextureId};
    use crate::frame::UiDraw;
    use crate::texture::{UiTexture, UiTextureFilter};

    /// Builds a frame with one draw list, so a test can see the slot is not
    /// empty.
    fn frame_with_one_draw_list() -> UiFrame {
        let mut frame = UiFrame::default();
        let mut draw_list = DrawList::new();
        draw_list.push_quad(
            TextureId(1),
            Rect::from_min_size(
                pill_core::math::Vector2f::ZERO,
                pill_core::math::Vector2f::new(2.0, 2.0),
            ),
            pill_core::math::Vector2f::ZERO,
            pill_core::math::Vector2f::new(1.0, 1.0),
            Color::WHITE,
        );
        frame.draws.push(UiDraw {
            surface: 0,
            scale_factor: 1.0,
            list: draw_list,
        });
        frame
    }

    #[test]
    fn a_fresh_slot_is_empty() {
        let mut slot = UiFrameSlot::new();
        assert!(slot.is_empty());
        assert!(slot.take().is_empty());
    }

    #[test]
    fn a_published_frame_is_what_the_next_take_returns() {
        let mut slot = UiFrameSlot::new();
        slot.publish(frame_with_one_draw_list());
        assert!(!slot.is_empty());
        let frame = slot.take();
        assert_eq!(frame.draws.len(), 1);
        assert!(slot.is_empty(), "the take drained the slot");
    }

    #[test]
    fn the_newest_frame_replaces_the_one_not_yet_drained() {
        let mut slot = UiFrameSlot::new();
        slot.publish(frame_with_one_draw_list());
        slot.publish(UiFrame::default());
        assert!(
            slot.take().is_empty(),
            "the second publish replaced the first frame"
        );
    }

    /// A painter that starts with no textures asks for them again. The
    /// producer sees the request as a number it compares.
    #[test]
    fn a_resend_request_increases_the_generation_the_producer_watches() {
        let mut slot = UiFrameSlot::new();
        assert_eq!(slot.texture_resend_generation(), 0, "nothing asked yet");

        slot.request_texture_resend();
        let generation_after_request = slot.texture_resend_generation();
        assert_ne!(generation_after_request, 0, "the request is visible");

        // Publishing and taking frames do not change the request.
        slot.publish(frame_with_one_draw_list());
        let _ = slot.take();
        assert_eq!(slot.texture_resend_generation(), generation_after_request);
    }

    /// A frame's textures still reach the renderer when the frame draws
    /// nothing: they belong to the frame update, not to a surface. The
    /// renderer applies them before it decides what to draw, so a frame with
    /// no draws still hands them over.
    #[test]
    fn a_frame_keeps_its_textures_until_a_renderer_takes_it() {
        let mut slot = UiFrameSlot::new();
        let mut frame = UiFrame::default();
        frame.textures.textures.push(UiTexture {
            id: TextureId(1),
            width: 1,
            height: 1,
            revision: 1,
            pixels: std::sync::Arc::from(vec![0u8, 0, 0, 255].into_boxed_slice()),
            filter: UiTextureFilter::Nearest,
        });
        slot.publish(frame);

        // A frame with no draws is still not an empty slot while it carries
        // textures. The renderer has something to apply.
        assert!(!slot.is_empty());
        let taken_frame = slot.take();
        assert_eq!(taken_frame.textures.textures.len(), 1);
        assert_eq!(taken_frame.textures.textures[0].revision, 1);
        assert!(
            slot.take().textures.textures.is_empty(),
            "the take drained them"
        );
    }
}
