//! Linked vector components: an edit of one component of a vector field
//! changes the others with it.
//!
//! # Responsibilities
//!
//! - [`VectorLink`]: one vector row's link state, kept between frames.
//! - [`VectorLink::compute_component_values`]: the values every component takes
//!   when one of them is edited.
//! - [`is_row_held`]: whether a component of a row is being dragged or typed
//!   into.
//!
//! # Design
//!
//! A typed number is a new value, so every component takes it. A drag is a
//! change, so every component gets the same distance added to the value it had
//! when the drag began. Counting from those start values, not from the previous
//! frame's, keeps the differences between the components exact.

// External crates
use egui::{Context, Id, Rect};

// Current crate
use crate::hooks::FieldEditPhase;

// =============================================================================
// VectorLink
// =============================================================================

/// The link state of one vector row, kept in egui's memory under the row's id.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VectorLink {
    /// Whether an edit of one component changes the others too.
    pub modify_linked: bool,
    /// Whether a component was dragged or typed into when the row was last
    /// drawn.
    pub is_held: bool,
    /// Every component's value when the running drag began.
    drag_start_values: Option<Vec<f64>>,
}

impl VectorLink {
    /// Returns the state kept for the row `row_id`, or an unlinked one.
    pub fn load(egui_context: &Context, row_id: Id) -> Self {
        egui_context
            .data(|memory_data| memory_data.get_temp(row_id))
            .unwrap_or_default()
    }

    /// Keeps this state for the row `row_id`.
    pub fn store(self, egui_context: &Context, row_id: Id) {
        egui_context.data_mut(|memory_data| memory_data.insert_temp(row_id, self));
    }

    /// Returns the value every component takes when the component
    /// `edited_index` of `current_values` is set to `edited_value`.
    ///
    /// `Interactive` edits belong to a drag, and the first one records the
    /// values the drag starts from. A committed edit belongs to that drag when
    /// one is recorded, and is a typed number otherwise.
    pub fn compute_component_values(
        &mut self,
        current_values: &[f64],
        edited_index: usize,
        edited_value: f64,
        phase: FieldEditPhase,
    ) -> Vec<f64> {
        if phase == FieldEditPhase::Interactive && self.drag_start_values.is_none() {
            self.drag_start_values = Some(current_values.to_vec());
        }
        if let Some(start_values) = &self.drag_start_values {
            let drag_delta = edited_value - start_values[edited_index];
            return start_values
                .iter()
                .map(|start_value| start_value + drag_delta)
                .collect();
        }
        // A drag that was released before it moved the value also commits, with
        // the value it found. It must not spread that value to the others.
        if current_values[edited_index] == edited_value {
            return current_values.to_vec();
        }
        vec![edited_value; current_values.len()]
    }

    /// Records whether a component `is_held`, and forgets the drag's start
    /// values once no widget is dragged. Call it after the row's components
    /// were drawn, so the release still counts as part of the drag.
    pub fn finish_row(&mut self, egui_context: &Context, is_held: bool) {
        if egui_context.dragged_id().is_none() {
            self.drag_start_values = None;
        }
        // The components read `is_held` when they are drawn, so a change shows
        // on the next frame.
        if self.is_held != is_held {
            self.is_held = is_held;
            egui_context.request_repaint();
        }
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Returns whether the widget that is dragged or has the keyboard focus lies in
/// `components_rect`.
pub fn is_row_held(egui_context: &Context, components_rect: Rect) -> bool {
    let focused_id = egui_context.memory(|memory| memory.focused());
    [egui_context.dragged_id(), focused_id]
        .into_iter()
        .flatten()
        .filter_map(|widget_id| egui_context.read_response(widget_id))
        .any(|response| components_rect.contains(response.rect.center()))
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_typed_number_goes_to_every_component() {
        let mut vector_link = VectorLink::default();
        let component_values = vector_link.compute_component_values(
            &[1.0, 2.0, 3.0],
            1,
            5.0,
            FieldEditPhase::Committed,
        );
        assert_eq!(component_values, [5.0; 3]);
    }

    /// Every move counts from the values at the drag's start, so the
    /// components keep their differences, and the release is part of the drag.
    #[test]
    fn a_drag_adds_its_distance_to_every_component() {
        let mut vector_link = VectorLink::default();
        for (current_values, edited_value, phase, expected_values) in [
            (
                [1.0, 2.0, 3.0],
                1.5,
                FieldEditPhase::Interactive,
                [1.5, 2.5, 3.5],
            ),
            (
                [1.5, 2.5, 3.5],
                0.0,
                FieldEditPhase::Interactive,
                [0.0, 1.0, 2.0],
            ),
            (
                [0.0, 1.0, 2.0],
                0.0,
                FieldEditPhase::Committed,
                [0.0, 1.0, 2.0],
            ),
        ] {
            assert_eq!(
                vector_link.compute_component_values(&current_values, 0, edited_value, phase),
                expected_values
            );
        }
        // Once the drag is over, a committed edit is a typed number again.
        vector_link.finish_row(&Context::default(), false);
        assert_eq!(
            vector_link.compute_component_values(
                &[0.0, 1.0, 2.0],
                2,
                7.0,
                FieldEditPhase::Committed
            ),
            [7.0; 3]
        );
    }

    #[test]
    fn a_drag_that_never_moved_keeps_the_components() {
        let mut vector_link = VectorLink::default();
        assert_eq!(
            vector_link.compute_component_values(
                &[1.0, 2.0, 3.0],
                0,
                1.0,
                FieldEditPhase::Committed
            ),
            [1.0, 2.0, 3.0]
        );
    }

    #[test]
    fn the_state_is_kept_for_its_own_row() {
        let egui_context = Context::default();
        let vector_link = VectorLink {
            modify_linked: true,
            ..VectorLink::default()
        };
        vector_link
            .clone()
            .store(&egui_context, Id::new("scale row"));
        assert_eq!(
            VectorLink::load(&egui_context, Id::new("scale row")),
            vector_link
        );
        assert!(!VectorLink::load(&egui_context, Id::new("other row")).modify_linked);
    }
}
