//! The scene icons an editor asks a renderer to draw.
//!
//! # Responsibilities
//!
//! - [`IconQuad`]: one icon to draw at an entity's world position, with the
//!   sheet cell it samples and the style it is drawn in.
//! - [`IconShape`]: whether that icon is a cell of the sheet or the plain dot
//!   an entity with no icon of its own gets.
//! - [`EditorIcons`]: the sheet, at the revision it was rasterized at, and the
//!   quads of every surface that shows icons.
//!
//! # Design
//!
//! An editor's scene badges were drawn by its own UI until this existed, which
//! left them unable to know what was in front of the entity they mark. A
//! renderer can draw them where they belong - in the scene's depth - so the
//! editor hands over plain numbers instead of pixels.
//!
//! Nothing here names an editor: no icon type, no font and no UI library. The
//! sheet is the whole image the editor rasterized (see the editor's
//! `icon_sheet`), the `uv` of a quad is the cell that icon occupies, and the
//! tint is linear light with a brightness multiplier - which is what lets the
//! editor brighten an icon under the pointer without a second image.
//!
//! The sheet is a whole image at a revision, the same contract
//! `pill_ui_frame` uses for a UI texture: a renderer uploads a revision it has
//! not uploaded yet, so a renderer built after the editor published still gets
//! the sheet, with no handshake and no resend request.
//!
//! `world_position` is what makes the depth test possible: a renderer projects
//! it like any other point of the scene and draws a screen-space quad around
//! it, so the part behind geometry can be drawn again in the hidden look.

// Standard library
use std::collections::BTreeMap;

// External crates
use pill_engine::World;
use pill_ui_frame::{TextureId, UiTexture};

// Current crate
use crate::SurfaceId;

/// The texture id the icon sheet is uploaded under.
///
/// One value for every editor, so a renderer can tell the sheet from the
/// textures a project's own UI carries.
pub const SHEET_TEXTURE_ID: TextureId = TextureId(u64::MAX - 1);

/// The name [`EditorIcons`] registers under.
pub const RESOURCE_NAME: &str = "pill_renderer_api::editor::icons::EditorIcons";

/// What an icon quad draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconShape {
    /// A cell of the sheet, addressed by the quad's `uv`.
    Sheet,
    /// A plain filled dot, for an entity no type gives an icon to. The quad's
    /// `uv` is not read.
    Dot,
}

/// One icon an editor asks a renderer to draw.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IconQuad {
    /// The world position the icon marks, which is also the point the depth
    /// test compares against.
    pub world_position: [f32; 3],
    /// The side of the quad, in the surface's pixels.
    pub size_pixels: f32,
    /// The sheet cell to sample: left, top, right and bottom, each in
    /// `0.0..=1.0`. Ignored by [`IconShape::Dot`].
    pub uv: [f32; 4],
    /// What the quad draws.
    pub shape: IconShape,
    /// The linear colour the mark is drawn in.
    pub tint: [f32; 4],
    /// How much of the tint the mark keeps, from `0.0` to `1.0`. The editor
    /// raises it under the pointer and lowers it for a dimmed icon.
    pub brightness: f32,
}

/// The icons an editor asks for, and the sheet they are drawn from.
#[derive(Clone, Debug, Default)]
pub struct EditorIcons {
    /// The icon sheet, at the revision it was rasterized at, or `None` while an
    /// editor has built none.
    pub sheet: Option<UiTexture>,
    /// The quads of every surface that shows icons, in the order the editor
    /// placed them.
    pub quads: BTreeMap<SurfaceId, Vec<IconQuad>>,
}

impl EditorIcons {
    /// The quads `surface` shows. A surface with none answers an empty list.
    pub fn quads_for(&self, surface: SurfaceId) -> &[IconQuad] {
        self.quads
            .get(&surface)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    /// How many surfaces show at least one icon.
    pub fn surface_count(&self) -> usize {
        self.quads.len()
    }

    /// How many icons every surface shows together.
    pub fn quad_count(&self) -> usize {
        self.quads.values().map(Vec::len).sum()
    }

    /// Whether there is neither a sheet nor an icon.
    pub fn is_empty(&self) -> bool {
        self.sheet.is_none() && self.quads.is_empty()
    }

    /// Replaces `surface`'s quads, dropping the surface's entry when the list
    /// is empty.
    pub fn set_quads(&mut self, surface: SurfaceId, quads: Vec<IconQuad>) {
        if quads.is_empty() {
            self.quads.remove(&surface);
        } else {
            self.quads.insert(surface, quads);
        }
    }
}

impl pill_engine::Resource for EditorIcons {
    /// Infrastructure, not game state: Play leaves this value alone and Stop
    /// does not restore it.
    fn play_state() -> pill_engine::resource::PlayState {
        pill_engine::resource::PlayState::Keep
    }

    fn shared_name() -> Option<&'static str> {
        Some(RESOURCE_NAME)
    }
}

/// The icons an editor publishes, inserting an empty value when the world has
/// none.
pub fn editor_icons_mut(world: &mut World) -> &mut EditorIcons {
    if world.get_resource::<EditorIcons>().is_none() {
        world.insert_resource(EditorIcons::default());
    }
    world
        .get_resource_mut::<EditorIcons>()
        .expect("the icons were inserted just above")
}

/// The icons an editor published, or `None` when it published none.
pub fn editor_icons(world: &World) -> Option<&EditorIcons> {
    world.get_resource::<EditorIcons>()
}

#[cfg(test)]
mod icons_tests;
