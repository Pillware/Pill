//! The texture set a UI frame carries, with a revision number on each
//! texture, so a backend rebuilt mid-run can upload the images it lacks
//! instead of drawing nothing.
//!
//! # Responsibilities
//!
//! - [`UiTextureSet`]: the textures whose content changed since the producer
//!   last sent them, each with a revision number that only goes up, plus the
//!   ids of the textures to free.
//! - [`UiTexture`]: one texture's id, size, sampling mode and whole image at
//!   one revision, as owned plain data.
//!
//! # Design
//!
//! The revision number decides what a painter uploads. A painter remembers the
//! revision it holds for each texture and uploads the image again only when
//! the frame carries a different revision. Apart from the resend request
//! below, the producer sends a texture only when its revision changes, so a
//! frame does not carry every texture every time
//! ([`UiFrame`](crate::frame::UiFrame)).
//!
//! A frame's set is applied once per frame, before any surface decides whether
//! it draws. The textures belong to the frame update, not to a surface. A frame
//! that draws nothing, such as a minimized window or a surface that may not
//! present yet, still hands them over. The next drawn frame has them.
//!
//! Applying the same set twice in one frame uploads nothing the second time,
//! because the painter already holds those revisions. That saves work, but
//! nothing should depend on it.
//!
//! A painter that starts with no textures cannot wait for a change: the
//! producer sends only the images it marked as changed, and those sends have
//! already happened. A renderer module that was just rebuilt instead asks the
//! producer for every texture again with
//! [`UiFrameSlot::request_texture_resend`](crate::slot::UiFrameSlot::request_texture_resend).
//! The producer sends its whole set again when the request number changes.
//! Every entry holds the whole image, not a patch, so a texture that is sent
//! again needs no earlier data to apply.
//!
//! Every image is an [`Arc`] allocated by the code that produced it and passed
//! over as plain data. A project reload can drop the producer while a renderer
//! still holds the frame, so the bytes must be owned by the data, not borrowed
//! from the producer.

// Standard library
use std::sync::Arc;

// Current crate
use crate::draw::TextureId;

// =============================================================================
// UiTextureFilter
// =============================================================================

/// How a backend samples a UI texture.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum UiTextureFilter {
    /// Takes each pixel's colour from the nearest texel, so edges stay sharp.
    /// Used for glyph atlases and pixel art.
    #[default]
    Nearest,
    /// Mixes the neighbouring texels, so gradients stay smooth. Used for
    /// photo-like textures and scaled drawings.
    Linear,
}

// =============================================================================
// UiTexture
// =============================================================================

/// One texture sampled by a frame's draw lists, at one revision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UiTexture {
    /// The id the draw lists use to sample this texture.
    pub id: TextureId,
    /// The image's width in texels.
    pub width: u32,
    /// The image's height in texels.
    pub height: u32,
    /// The revision of the content this entry carries. It goes up every time
    /// the texture's content changes.
    pub revision: u64,
    /// The whole image as tightly packed straight-alpha sRGB RGBA8 rows,
    /// `width * height * 4` bytes. Straight alpha means each colour channel is
    /// stored on its own, not multiplied by the alpha.
    pub pixels: Arc<[u8]>,
    /// How the texture is sampled.
    pub filter: UiTextureFilter,
}

// =============================================================================
// UiTextureSet
// =============================================================================

/// The textures a frame carries to the backend, and the ones it frees.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UiTextureSet {
    /// The textures whose content changed since the producer last sent them,
    /// one entry per texture. Empty when nothing changed.
    pub textures: Vec<UiTexture>,
    /// The ids of the textures the producer no longer uses. A backend frees
    /// them.
    pub frees: Vec<TextureId>,
}

impl UiTextureSet {
    /// Creates an empty set.
    pub fn new() -> UiTextureSet {
        UiTextureSet::default()
    }

    /// Returns `true` when there is nothing to upload and nothing to free.
    pub fn is_empty(&self) -> bool {
        self.textures.is_empty() && self.frees.is_empty()
    }

    /// Clears the previous frame's textures and frees, keeping the memory they
    /// allocated.
    pub fn clear(&mut self) {
        self.textures.clear();
        self.frees.clear();
    }

    /// Adds the whole image of `id` at `revision`.
    ///
    /// `width` and `height` are in texels. `pixels` is straight-alpha sRGB
    /// RGBA8 and exactly `width * height * 4` bytes. A producer that passes any
    /// other length has a bug. The backend cannot upload such an image, so the
    /// call panics here instead of failing later while a frame is drawn.
    ///
    /// # Panics
    ///
    /// Panics when `pixels` is not exactly `width * height * 4` bytes.
    pub fn push_full(
        &mut self,
        id: TextureId,
        width: u32,
        height: u32,
        revision: u64,
        filter: UiTextureFilter,
        pixels: Arc<[u8]>,
    ) {
        assert_eq!(
            pixels.len(),
            width as usize * height as usize * 4,
            "a whole-texture upload needs exactly width * height * 4 bytes"
        );
        self.textures.push(UiTexture {
            id,
            width,
            height,
            revision,
            pixels,
            filter,
        });
    }

    /// Marks `id` to be freed in every backend that applied the set.
    pub fn push_free(&mut self, id: TextureId) {
        self.frees.push(id);
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_upload_carries_the_image_and_its_revision() {
        let mut texture_set = UiTextureSet::new();
        texture_set.push_full(
            TextureId(4),
            2,
            2,
            7,
            UiTextureFilter::Nearest,
            Arc::from(vec![255u8; 16]),
        );
        let texture = &texture_set.textures[0];
        assert_eq!(texture.pixels.len(), 16);
        assert_eq!((texture.id, texture.revision), (TextureId(4), 7));
    }

    #[test]
    fn a_wrongly_sized_upload_is_refused() {
        let upload_outcome = std::panic::catch_unwind(|| {
            let mut texture_set = UiTextureSet::new();
            texture_set.push_full(
                TextureId(1),
                2,
                2,
                1,
                UiTextureFilter::Nearest,
                Arc::from(vec![0u8; 8]),
            );
        });
        assert!(upload_outcome.is_err(), "a 2x2 image is 16 bytes, not 8");
    }

    #[test]
    fn a_free_alone_keeps_the_set_non_empty() {
        let mut texture_set = UiTextureSet::new();
        texture_set.push_free(TextureId(2));
        assert!(!texture_set.is_empty());
        assert!(texture_set.textures.is_empty());
        texture_set.clear();
        assert!(texture_set.is_empty());
    }
}
