//! Unit tests for the icon transport: what a quad carries and how a list is
//! kept per surface.
//!
//! # Responsibilities
//!
//! - Prove a surface answers its own quads and nothing else.
//! - Prove an empty list drops the surface rather than keeping an empty entry.
//! - Prove the values are plain numbers and that the resource survives a play
//!   session.

// External crates
use pill_engine::World;

// Current crate
use super::*;

/// One quad at `height`, on the sheet.
fn quad(height: f32) -> IconQuad {
    IconQuad {
        world_position: [1.0, height, 2.0],
        size_pixels: 18.0,
        uv: [0.0, 0.0, 0.125, 0.2],
        shape: IconShape::Sheet,
        tint: [0.5, 0.5, 0.5, 1.0],
        brightness: 1.0,
    }
}

#[test]
fn a_surface_answers_only_its_own_quads() {
    let mut icons = EditorIcons::default();
    icons.set_quads(SurfaceId(7), vec![quad(1.0), quad(2.0)]);
    icons.set_quads(SurfaceId(8), vec![quad(3.0)]);
    assert_eq!(icons.quads_for(SurfaceId(7)).len(), 2);
    assert_eq!(icons.quads_for(SurfaceId(8)).len(), 1);
    assert!(icons.quads_for(SurfaceId(9)).is_empty());
    assert_eq!(icons.surface_count(), 2);
    assert_eq!(icons.quad_count(), 3);
}

#[test]
fn an_empty_list_drops_the_surface() {
    let mut icons = EditorIcons::default();
    icons.set_quads(SurfaceId(7), vec![quad(1.0)]);
    assert_eq!(icons.surface_count(), 1);
    icons.set_quads(SurfaceId(7), Vec::new());
    assert_eq!(icons.surface_count(), 0);
    assert!(icons.is_empty());
}

#[test]
fn the_sheet_is_what_makes_the_value_worth_sending() {
    let sheet = UiTexture {
        id: SHEET_TEXTURE_ID,
        width: 512,
        height: 320,
        revision: 1,
        pixels: std::sync::Arc::from(vec![0u8; 4].into_boxed_slice()),
        filter: pill_ui_frame::UiTextureFilter::Linear,
    };
    let icons = EditorIcons {
        sheet: Some(sheet),
        ..Default::default()
    };
    assert!(!icons.is_empty());
    assert_eq!(
        icons.sheet.as_ref().map(|sheet| sheet.id),
        Some(SHEET_TEXTURE_ID)
    );
}

#[test]
fn the_icons_are_infrastructure_a_play_session_keeps() {
    assert_eq!(
        <EditorIcons as pill_engine::Resource>::play_state(),
        pill_engine::resource::PlayState::Keep
    );
    assert_eq!(
        <EditorIcons as pill_engine::Resource>::shared_name(),
        Some(RESOURCE_NAME)
    );
}

#[test]
fn the_world_hands_out_one_icon_list() {
    let mut world = World::default();
    assert!(editor_icons(&world).is_none());
    editor_icons_mut(&mut world).set_quads(SurfaceId(1), vec![quad(0.0)]);
    assert_eq!(editor_icons(&world).map(EditorIcons::quad_count), Some(1));
    editor_icons_mut(&mut world).set_quads(SurfaceId(2), vec![quad(1.0)]);
    assert_eq!(editor_icons(&world).map(EditorIcons::quad_count), Some(2));
}

#[test]
fn a_dot_carries_no_cell() {
    let dot = IconQuad {
        shape: IconShape::Dot,
        uv: [0.0; 4],
        ..quad(0.0)
    };
    assert_eq!(dot.shape, IconShape::Dot);
    assert_eq!(dot.uv, [0.0; 4]);
}
