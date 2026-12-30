//! The selection moves the shell's tabs and viewports make.
//!
//! # Responsibilities
//!
//! - [`SelectionClick`] and [`click_from_modifiers`]: what a click means with
//!   the modifiers held, which the core owns so a row click and a scene press
//!   cannot disagree.
//! - [`select_entity`] and [`select_entity_click`]: put the shared selection
//!   on one entity, alone or from a click on a list row.
//! - [`select_asset`]: put it on an asset the Assets tab drew.
//! - [`report_selection_change`]: logs the `[editor] selection changed` token
//!   when the click helpers move the selection.
//!
//! The globs below are absolute paths, so a patch crate resolves them too.

// Current crate
// Unused here on purpose. A patch crate repeats this file's opening lines, so
// the glob must be present for a patched body that names a sibling in the
// shell.
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
#[allow(unused_imports)]
use pill_editor_shell::shell::*;

// =============================================================================
// Types
// =============================================================================

/// What a click on an entity row means.
pub use pill_editor_core::editor_state::SelectionClick;

// =============================================================================
// Free Functions
// =============================================================================

/// Returns what a click means with these modifiers held: Shift selects a
/// range, Ctrl or Command adds to the selection, and a plain click resets it.
///
/// The rule itself is the core's ([`SelectionClick::from_modifiers`]), so a
/// row click and a scene press cannot disagree about what a held key means.
pub fn click_from_modifiers(modifiers: &egui::Modifiers) -> SelectionClick {
    SelectionClick::from_modifiers(modifiers.shift, modifiers.command || modifiers.ctrl)
}

/// Moves the shared selection onto `entity` alone.
///
/// It logs the same `[editor] selection changed` token a scene pick logs, so a
/// suite can watch either path. Returns whether the selection moved.
pub fn select_entity(selection: &mut EditorSelection, entity: Entity) -> bool {
    select_entity_click(selection, entity, SelectionClick::Reset, &[])
}

/// Applies one click on an entity row to the shared selection.
///
/// `rows` is the list's own order. A range click is the only click that reads
/// it: it selects every row from the primary to the clicked one, so
/// Shift-click selects what the list shows between them. With no anchor in
/// `rows`, a range click behaves like a plain one. Returns whether the
/// selection changed.
pub fn select_entity_click(
    selection: &mut EditorSelection,
    entity: Entity,
    click: SelectionClick,
    rows: &[Entity],
) -> bool {
    let previous_selection_entities = selection.entities().to_vec();
    let clicked = selection.entities_for_click(click, entity, rows);
    selection.set_entities(clicked);
    report_selection_change(selection, &previous_selection_entities, entity)
}

/// Logs the `[editor] selection changed` token for a move the click helpers
/// made, and returns whether the entity set changed.
pub fn report_selection_change(
    selection: &EditorSelection,
    previous_selection_entities: &[Entity],
    entity: Entity,
) -> bool {
    if selection.entities() == previous_selection_entities {
        return false;
    }
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        entity = %entity,
        count = selection.entities().len(),
        "selection changed"
    );
    true
}

/// Moves the shared selection onto the asset at `path` and logs the
/// `[editor] asset selected` token. Returns whether the selection moved.
///
/// An asset pick drops the selected entity, resource and elements, so clicking
/// an asset tile while an entity is selected is a move even when that asset
/// was already the last file picked.
pub fn select_asset(selection: &mut EditorSelection, asset_path: &str) -> bool {
    if selection.inspector_state() == InspectorState::Asset(asset_path.to_string()) {
        return false;
    }
    selection.select_asset(asset_path.to_string());
    pill_core::debug!(
        target: telemetry_target::EDITOR,
        path = asset_path,
        "asset selected"
    );
    true
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use pill_engine::Engine;

    /// A click on an entity row moves the shared selection; a second click on the
    /// selected row is not a change.
    #[test]
    fn a_row_click_moves_the_shared_selection() {
        let mut engine = Engine::new();
        let entity = engine
            .world_mut()
            .create_entity()
            .build()
            .expect("entity builds");
        let mut selection = EditorSelection::default();
        assert!(select_entity(&mut selection, entity));
        assert_eq!(selection.primary_entity(), Some(entity));
        // A second click on the selected row is not a change.
        assert!(!select_entity(&mut selection, entity));
    }

    #[test]
    fn an_asset_row_click_moves_the_asset_selection() {
        let mut selection = EditorSelection::default();
        assert!(select_asset(&mut selection, "textures/rock.png"));
        assert_eq!(selection.asset_path(), Some("textures/rock.png"));
        // A second click on the selected row is not a change.
        assert!(!select_asset(&mut selection, "textures/rock.png"));
    }

    /// A click on an entity row drops the selected asset and a click on an asset
    /// tile drops the selected entity; clicking the already-selected subject again
    /// changes nothing.
    #[test]
    fn an_entity_row_click_and_an_asset_tile_click_clear_the_other_slot() {
        let mut engine = Engine::new();
        let entity = engine
            .world_mut()
            .create_entity()
            .build()
            .expect("entity builds");
        let mut selection = EditorSelection::default();
        assert!(select_asset(&mut selection, "textures/rock.png"));
        assert!(select_entity(&mut selection, entity));
        assert_eq!(selection.inspector_state(), InspectorState::Entity(entity));
        assert_eq!(
            selection.asset_path(),
            None,
            "the entity click dropped the asset"
        );

        assert!(select_asset(&mut selection, "textures/rock.png"));
        assert_eq!(
            selection.inspector_state(),
            InspectorState::Asset("textures/rock.png".to_string())
        );
        assert!(
            selection.entities().is_empty(),
            "the asset click dropped the entity"
        );
        assert!(!select_asset(&mut selection, "textures/rock.png"));

        // A stored selection naming both an entity and the same asset: clicking
        // the asset is a move because it drops the entity.
        assert!(selection.restore(
            vec![entity],
            Some("textures/rock.png".to_string()),
            None,
            Default::default(),
        ));
        assert!(select_asset(&mut selection, "textures/rock.png"));
        assert!(selection.entities().is_empty());
    }
}
