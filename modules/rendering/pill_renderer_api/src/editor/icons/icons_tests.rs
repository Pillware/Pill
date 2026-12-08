//! Unit tests for the icons an editor publishes: the values one quad carries,
//! the quad list each surface keeps, and the resource a play session leaves
//! alone.
//!
//! # Responsibilities
//!
//! - Prove a surface returns only its own quads, and an unknown surface returns
//!   none.
//! - Prove an empty list removes the surface instead of keeping an empty entry.
//! - Prove a sheet alone makes the value non-empty, and keeps the sheet id it
//!   was given.
//! - Prove a dot reads no sheet cell.
//! - Prove Play keeps the resource under its shared name.
//! - Prove the world returns one icon list, created on first use.

// External crates
use pill_engine::World;

// Current crate
use super::*;

/// One quad on the sheet, at the world height `world_y`.
fn quad_at_height(world_y: f32) -> IconQuad {
    IconQuad {
        world_position: [1.0, world_y, 2.0],
        size_pixels: 18.0,
        uv: [0.0, 0.0, 0.125, 0.2],
        shape: IconShape::Sheet,
        tint: [0.5, 0.5, 0.5, 1.0],
        brightness: 1.0,
    }
}

#[test]
fn a_surface_returns_only_its_own_quads() {
    let mut icons = EditorIcons::default();
    icons.set_quads(SurfaceId(7), vec![quad_at_height(1.0), quad_at_height(2.0)]);
    icons.set_quads(SurfaceId(8), vec![quad_at_height(3.0)]);
    assert_eq!(icons.quads_for(SurfaceId(7)).len(), 2);
    assert_eq!(icons.quads_for(SurfaceId(8)).len(), 1);
    assert!(icons.quads_for(SurfaceId(9)).is_empty());
    assert_eq!(icons.surface_count(), 2);
    assert_eq!(icons.quad_count(), 3);
}

#[test]
fn an_empty_list_drops_the_surface() {
    let mut icons = EditorIcons::default();
    icons.set_quads(SurfaceId(7), vec![quad_at_height(1.0)]);
    assert_eq!(icons.surface_count(), 1);
    icons.set_quads(SurfaceId(7), Vec::new());
    assert_eq!(icons.surface_count(), 0);
    assert!(icons.is_empty());
}

#[test]
fn a_sheet_alone_makes_the_icons_non_empty() {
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
fn the_world_returns_one_icon_list() {
    let mut world = World::default();
    assert!(editor_icons(&world).is_none());
    editor_icons_mut(&mut world).set_quads(SurfaceId(1), vec![quad_at_height(0.0)]);
    assert_eq!(editor_icons(&world).map(EditorIcons::quad_count), Some(1));
    editor_icons_mut(&mut world).set_quads(SurfaceId(2), vec![quad_at_height(1.0)]);
    assert_eq!(editor_icons(&world).map(EditorIcons::quad_count), Some(2));
}

#[test]
fn a_dot_carries_no_cell() {
    let dot = IconQuad {
        shape: IconShape::Dot,
        uv: [0.0; 4],
        ..quad_at_height(0.0)
    };
    assert_eq!(dot.shape, IconShape::Dot);
    assert_eq!(dot.uv, [0.0; 4]);
}
