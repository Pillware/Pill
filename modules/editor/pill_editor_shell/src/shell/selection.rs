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
//! - [`report_selection_change`]: the `[editor] selection changed` token a
//!   move the click helpers made logs.
//!
//! The globs below are absolute paths, so a patch crate resolves them too.

// Current crate
// Unused here on purpose: a patch crate repeats this file's opening lines, so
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
/// `rows` is the list's own order, which only a range click reads: a range is
/// every row from the primary to the clicked one, so Shift-click selects what
/// the list shows between them. With no anchor in `rows`, a range click
/// behaves like a plain one. Returns whether the selection changed.
pub fn select_entity_click(
    selection: &mut EditorSelection,
    entity: Entity,
    click: SelectionClick,
    rows: &[Entity],
) -> bool {
    let before = selection.entities().to_vec();
    let clicked = selection.clicked(click, entity, rows);
    selection.set_entities(clicked);
    report_selection_change(selection, &before, entity)
}

/// Logs the `[editor] selection changed` token for a move the click helpers
/// made, and returns whether the entity set changed.
pub fn report_selection_change(
    selection: &EditorSelection,
    before: &[Entity],
    entity: Entity,
) -> bool {
    if selection.entities() == before {
        return false;
    }
    pill_core::info!(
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
pub fn select_asset(selection: &mut EditorSelection, path: &str) -> bool {
    if selection.inspector_state() == InspectorState::Asset(path.to_string()) {
        return false;
    }
    selection.select_asset(path.to_string());
    pill_core::info!(
        target: telemetry_target::EDITOR,
        path,
        "asset selected"
    );
    true
}
