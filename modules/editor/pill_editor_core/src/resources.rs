//! The resources the editor lets a person inspect and edit.
//!
//! # Responsibilities
//!
//! - List the world resources that are *editable*: the engine keeps no
//!   resource reflection, so a resource joins this list by having a curated
//!   field table beside it (the gizmo settings' is
//!   [`crate::gizmo::RESOURCE_FIELDS`]).
//! - Expose, per resource, its label and the field table the Inspector reads
//!   and the write path goes through.
//!
//! # Design
//!
//! Each resource's field table is the single source of the row order, the
//! labels and the field names a write goes through, so the Inspector cannot
//! offer a field the write path would refuse. The gizmo settings are the only
//! resource today: a [`gizmo::ResourceField`] reads and writes
//! [`gizmo::GizmoSettings`] alone, so a second resource needs a field type and
//! a write path that cover it, as well as an entry here.

// Current crate
use crate::gizmo;

/// One editable world resource.
#[derive(Clone, Copy, Debug)]
pub struct ResourceEntry {
    /// The stable name a command addresses the resource by: the
    /// `<crate>::<Type>` name it registers under.
    pub name: &'static str,
    /// The label the Inspector's section shows.
    pub label: &'static str,
    /// The editable fields, in row order. This is the resource's own table,
    /// the same one its write path goes through.
    pub fields: &'static [gizmo::ResourceField],
}

/// The resources the Inspector can show, in list order.
pub const EDITABLE_RESOURCES: &[ResourceEntry] = &[ResourceEntry {
    name: gizmo::RESOURCE_NAME,
    label: "Gizmo Settings",
    fields: gizmo::RESOURCE_FIELDS,
}];

/// Returns the entry for the resource called `resource_name`, when the list
/// holds one.
pub fn find_editable_resource(resource_name: &str) -> Option<&'static ResourceEntry> {
    EDITABLE_RESOURCES
        .iter()
        .find(|entry| entry.name == resource_name)
}
