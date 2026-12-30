//! The Inspector panel and the helpers its rows are drawn with.
//!
//! # Responsibilities
//!
//! - [`inspector_panel`]: the panel body, its header and its sections.
//! - [`subject_header`]: the icon tile, name and second line at the top.
//! - [`inspector_fields`]: the field rows and the control each row draws.
//! - [`inspector_widgets`]: the field controls.
//! - [`inspector_settings`]: the asset import settings rows.
//! - [`resource_section`]: the rows for one editable world resource.

// Current crate
// Unused in this build, but kept on purpose. A generated patch replays this
// file's opening lines, and any shell sibling its body names resolves through
// this glob.
#[allow(unused_imports)]
use pill_editor_shell::shell::prelude::*;
#[allow(unused_imports)]
use pill_editor_shell::shell::*;

/// The [`inspector_panel`] module: the inspector tab with the selection's
/// components and their rows.
pub mod inspector_panel;

pub use inspector_panel::addable_component_type_names;
pub use inspector_panel::draw_asset_inspector;
pub use inspector_panel::draw_entity_inspector;
pub use inspector_panel::draw_inspector_add_popup;
pub use inspector_panel::draw_inspector_header;
pub use inspector_panel::draw_inspector_panel;
pub use inspector_panel::draw_inspector_section_commands;
pub use inspector_panel::draw_inspector_section_header;

/// The [`subject_header`] module: the row at the top of the Inspector that names its subject.
pub mod subject_header;

pub use subject_header::draw_second_line_text;
pub use subject_header::draw_subject_header;
pub use subject_header::format_component_count;
pub use subject_header::SubjectHeader;
pub use subject_header::SubjectHeaderPlacement;

/// The [`inspector_fields`] module: the inspector's field rows, with the
/// decorators a component declares, the row model and the control each row
/// draws.
pub mod inspector_fields;

pub use inspector_fields::collect_asset_picker_candidates;
pub use inspector_fields::draw_inspector_entity_row;
pub use inspector_fields::draw_inspector_field_row;
pub use inspector_fields::draw_inspector_row;
pub use inspector_fields::draw_vector_row;
pub use inspector_fields::draw_vector_slots;
pub use inspector_fields::field_widget_name;
pub use inspector_fields::has_field_editor;
pub use inspector_fields::is_scalar_field;
pub use inspector_fields::remember_entity_row_rect;
pub use inspector_fields::remember_entity_row_text;
pub use inspector_fields::slot_width_within;
pub use inspector_fields::vector_slot_width;
pub use inspector_fields::EntityRowInput;
pub use inspector_fields::{
    build_vector_link_id, draw_linked_slots, draw_vector_label_cell, queue_vector_edit,
    read_number, replace_number, VectorEditTarget, VectorRow,
};

/// The [`inspector_widgets`] module: the inspector's field controls.
pub mod inspector_widgets;

pub use inspector_widgets::build_field_edit;
pub use inspector_widgets::draw_decorated_scalar_edit;
pub use inspector_widgets::draw_enum_edit;
pub use inspector_widgets::draw_fixed_width_field;
pub use inspector_widgets::draw_float_field;
pub use inspector_widgets::draw_inspector_color_field;
pub use inspector_widgets::draw_integer_edit;
pub use inspector_widgets::draw_scalar_edit;
pub use inspector_widgets::paint_asset_drop_border;
pub use inspector_widgets::FieldEditResponse;
pub use inspector_widgets::Number;
pub use inspector_widgets::SINGLE_PRECISION;
pub use pill_editor_core::value_field::add_stretched_drag_value;

/// The [`inspector_settings`] module: the inspector's asset import settings.
pub mod inspector_settings;

pub use inspector_settings::build_settings_reference_field_id;
pub use inspector_settings::collect_settings_reference_candidates;
pub use inspector_settings::draw_asset_settings_row;
pub use inspector_settings::draw_asset_settings_rows;
pub use inspector_settings::settings_commit;
pub use inspector_settings::SettingsWalk;

/// The [`resource_section`] module: the Inspector's rows for one editable
/// world resource.
pub mod resource_section;

pub use resource_section::{
    draw_resource_section, queue_resource_field_edit as queue_resource_edit,
};
