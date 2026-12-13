//! A frame of UI output, holding one draw list per surface and the textures
//! those lists sample.
//!
//! # Responsibilities
//!
//! - [`UiFrame`]: everything a UI producer (a game's overlay, a tool's panels)
//!   built in this update, as owned plain data.
//! - [`UiDraw`]: one surface's draw list, and the monitor scale its logical
//!   pixels are measured in.
//!
//! # Design
//!
//! This value crosses a DLL boundary: a project's system builds it inside one
//! DLL, and a renderer in another DLL draws it. Everything it carries is
//! therefore owned data. The draw list holds plain vertices, indices and
//! commands. The textures are a versioned set of whole images (see
//! [`crate::texture`]), never pointers into the producer's memory. The
//! renderer keeps its own GPU textures, and it uploads an image only when the
//! set carries a revision it has not applied yet.

// Current crate
use crate::draw::DrawList;
use crate::texture::UiTextureSet;

// =============================================================================
// UiDraw
// =============================================================================

/// One surface's UI for a frame.
#[derive(Clone, Debug, Default)]
pub struct UiDraw {
    /// The id of the surface to draw into. The primary surface has id `0`.
    pub surface: u32,
    /// The scale factor of the monitor this list was built for.
    ///
    /// Positions in the list are logical pixels. The backend multiplies them
    /// by this factor when it draws.
    pub scale_factor: f32,
    /// The vertices, indices and commands to draw for this surface.
    pub list: DrawList,
}

// =============================================================================
// UiFrame
// =============================================================================

/// The UI output for one frame. It holds the lists to draw on the surfaces
/// and the textures those lists sample.
#[derive(Clone, Debug, Default)]
pub struct UiFrame {
    /// The lists to draw, in draw order (later entries draw over earlier).
    pub draws: Vec<UiDraw>,
    /// The textures the lists sample, and the ids of the ones to free.
    ///
    /// The producer sends a texture only when its content changed, or when a
    /// renderer that was just rebuilt asked for the whole set again (see
    /// [`crate::texture`]). An empty set therefore means there is nothing to
    /// upload or free.
    pub textures: UiTextureSet,
}

impl UiFrame {
    /// Returns `true` when there is nothing to draw, upload or free.
    pub fn is_empty(&self) -> bool {
        self.draws.is_empty() && self.textures.is_empty()
    }

    /// Clears the draws and the textures, keeping the memory they allocated so
    /// the next frame can reuse it.
    pub fn clear(&mut self) {
        self.draws.clear();
        self.textures.clear();
    }
}
