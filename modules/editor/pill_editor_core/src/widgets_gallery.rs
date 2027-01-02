//! The widgets gallery's content: every shared editor widget in the order the
//! gallery shows it, with the states each one is previewed in.
//!
//! # Responsibilities
//!
//! - [`WidgetsGalleryEntry`]: one widget's wire word, heading, module, drawer
//!   and fixed preview states.
//! - [`WIDGETS_GALLERY_ENTRIES`]: every entry, the core widgets first, then the
//!   shell's row kinds.
//! - [`SHARED_WIDGET_MODULES`]: the `pill_editor_core` modules the gallery
//!   covers, which the unit test checks against the directory and the entries.
//!
//! # Design
//!
//! The table is plain data, so a test can compare it with the crate's own
//! module directory: a module that records editor UI elements without a
//! gallery entry fails that test. The gallery tab body reads the table and
//! draws one block per entry; the shell's row kinds are marked
//! [`GalleryDrawer::Shell`] because `shell/common/rows.rs` in
//! `pill_editor_shell` owns their paint.

// Current crate
use crate::preview::PreviewState;

// =============================================================================
// Types
// =============================================================================

/// Which side draws a gallery entry's cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GalleryDrawer {
    /// The gallery tab body draws the entry with the widget's own paint code
    /// in `pill_editor_core`.
    Core,
    /// The shell's row kinds, drawn by the gallery tab body from
    /// `shell/common/rows.rs` in `pill_editor_shell`.
    Shell,
}

/// One widget the gallery previews.
#[derive(Clone, Copy, Debug)]
pub struct WidgetsGalleryEntry {
    /// The widget's wire word, which the cell log uses: lowercase, with `_`
    /// between words.
    pub widget_name: &'static str,
    /// The heading the gallery prints above the widget's rows.
    pub title: &'static str,
    /// The `pill_editor_core` module the widget lives in, or `None` for the
    /// shell's row kinds.
    pub module_name: Option<&'static str>,
    /// Which side draws the entry's cells.
    pub drawer: GalleryDrawer,
    /// The fixed preview states the widget is shown in, in row order.
    pub states: &'static [PreviewState],
}

// =============================================================================
// Constants
// =============================================================================

/// The `pill_editor_core` modules the gallery shows a widget from.
pub const SHARED_WIDGET_MODULES: &[&str] = &[
    "value_field",
    "switch",
    "tag",
    "combo_button",
    "icons",
    "slider",
    "number_field",
    "reference_field",
    "section",
    "menu_row",
    "tooltip",
    "outline",
    "popup",
    "floating_panel",
];

/// Every widget the gallery shows, in the order it shows them.
pub const WIDGETS_GALLERY_ENTRIES: &[WidgetsGalleryEntry] = &[
    // The core widgets.
    WidgetsGalleryEntry {
        widget_name: "field",
        title: "Field",
        module_name: Some("value_field"),
        drawer: GalleryDrawer::Core,
        states: &[
            PreviewState::Idle,
            PreviewState::Hovered,
            PreviewState::Active,
            PreviewState::Invalid,
        ],
    },
    WidgetsGalleryEntry {
        widget_name: "switch",
        title: "Switch",
        module_name: Some("switch"),
        drawer: GalleryDrawer::Core,
        states: &[PreviewState::Idle, PreviewState::Hovered, PreviewState::On],
    },
    WidgetsGalleryEntry {
        widget_name: "tag",
        title: "Tag",
        module_name: Some("tag"),
        drawer: GalleryDrawer::Core,
        states: &[PreviewState::Idle, PreviewState::Hovered],
    },
    WidgetsGalleryEntry {
        widget_name: "combo_button",
        title: "Combo Button",
        module_name: Some("combo_button"),
        drawer: GalleryDrawer::Core,
        states: &[
            PreviewState::Idle,
            PreviewState::Hovered,
            PreviewState::Active,
            PreviewState::On,
        ],
    },
    WidgetsGalleryEntry {
        widget_name: "icon_button",
        title: "Icon Button",
        module_name: Some("icons"),
        drawer: GalleryDrawer::Core,
        states: &[
            PreviewState::Idle,
            PreviewState::Hovered,
            PreviewState::Active,
            PreviewState::On,
        ],
    },
    WidgetsGalleryEntry {
        widget_name: "slider",
        title: "Slider",
        module_name: Some("slider"),
        drawer: GalleryDrawer::Core,
        states: &[
            PreviewState::Idle,
            PreviewState::Hovered,
            PreviewState::Active,
        ],
    },
    WidgetsGalleryEntry {
        widget_name: "colour_field",
        title: "Colour Field",
        module_name: Some("value_field"),
        drawer: GalleryDrawer::Core,
        states: &[
            PreviewState::Idle,
            PreviewState::Hovered,
            PreviewState::Active,
        ],
    },
    WidgetsGalleryEntry {
        widget_name: "number_field",
        title: "Number Field",
        module_name: Some("number_field"),
        drawer: GalleryDrawer::Core,
        states: &[
            PreviewState::Idle,
            PreviewState::Hovered,
            PreviewState::Active,
            PreviewState::Invalid,
        ],
    },
    WidgetsGalleryEntry {
        widget_name: "check_box",
        title: "Check Box",
        module_name: Some("value_field"),
        drawer: GalleryDrawer::Core,
        states: &[
            PreviewState::Idle,
            PreviewState::Hovered,
            PreviewState::Active,
            PreviewState::On,
        ],
    },
    WidgetsGalleryEntry {
        widget_name: "text_field",
        title: "Text Field",
        module_name: Some("value_field"),
        drawer: GalleryDrawer::Core,
        states: &[
            PreviewState::Idle,
            PreviewState::Hovered,
            PreviewState::Active,
            PreviewState::Invalid,
        ],
    },
    WidgetsGalleryEntry {
        widget_name: "choice_field",
        title: "Choice Field",
        module_name: Some("value_field"),
        drawer: GalleryDrawer::Core,
        states: &[
            PreviewState::Idle,
            PreviewState::Hovered,
            PreviewState::Active,
        ],
    },
    WidgetsGalleryEntry {
        widget_name: "read_only_field",
        title: "Read-Only Field",
        module_name: Some("value_field"),
        drawer: GalleryDrawer::Core,
        states: &[PreviewState::Idle, PreviewState::Invalid],
    },
    WidgetsGalleryEntry {
        widget_name: "reference_field",
        title: "Reference Field",
        module_name: Some("reference_field"),
        drawer: GalleryDrawer::Core,
        states: &[
            PreviewState::Idle,
            PreviewState::Hovered,
            PreviewState::Refused,
        ],
    },
    WidgetsGalleryEntry {
        widget_name: "section_header",
        title: "Section Header",
        module_name: Some("section"),
        drawer: GalleryDrawer::Core,
        states: &[PreviewState::Idle, PreviewState::Hovered],
    },
    WidgetsGalleryEntry {
        widget_name: "menu_row",
        title: "Menu Row",
        module_name: Some("menu_row"),
        drawer: GalleryDrawer::Core,
        states: &[
            PreviewState::Idle,
            PreviewState::Hovered,
            PreviewState::Active,
            PreviewState::On,
        ],
    },
    WidgetsGalleryEntry {
        widget_name: "tooltip",
        title: "Tooltip",
        module_name: Some("tooltip"),
        drawer: GalleryDrawer::Core,
        states: &[PreviewState::Idle, PreviewState::Hovered],
    },
    WidgetsGalleryEntry {
        widget_name: "outline",
        title: "Outline",
        module_name: Some("outline"),
        drawer: GalleryDrawer::Core,
        states: &[
            PreviewState::Idle,
            PreviewState::Refused,
            PreviewState::Invalid,
        ],
    },
    WidgetsGalleryEntry {
        widget_name: "popup",
        title: "Popup",
        module_name: Some("popup"),
        drawer: GalleryDrawer::Core,
        states: &[PreviewState::Idle, PreviewState::Hovered],
    },
    WidgetsGalleryEntry {
        widget_name: "floating_panel",
        title: "Floating Panel",
        module_name: Some("floating_panel"),
        drawer: GalleryDrawer::Core,
        states: &[PreviewState::Idle, PreviewState::Hovered],
    },
    // The shell's row kinds.
    WidgetsGalleryEntry {
        widget_name: "field_row",
        title: "Field Row",
        module_name: None,
        drawer: GalleryDrawer::Shell,
        states: &[PreviewState::Idle],
    },
    WidgetsGalleryEntry {
        widget_name: "vector_row",
        title: "Vector Row",
        module_name: None,
        drawer: GalleryDrawer::Shell,
        states: &[PreviewState::Idle],
    },
    WidgetsGalleryEntry {
        widget_name: "header_row",
        title: "Header",
        module_name: None,
        drawer: GalleryDrawer::Shell,
        states: &[PreviewState::Idle],
    },
    WidgetsGalleryEntry {
        widget_name: "space_row",
        title: "Space",
        module_name: None,
        drawer: GalleryDrawer::Shell,
        states: &[PreviewState::Idle],
    },
    WidgetsGalleryEntry {
        widget_name: "read_only_row",
        title: "Read-Only Row",
        module_name: None,
        drawer: GalleryDrawer::Shell,
        states: &[PreviewState::Idle],
    },
];

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// The entries keep the order listed here: the core widgets first, then
    /// the shell's row kinds.
    #[test]
    fn the_entries_keep_the_planned_order() {
        let widget_names: Vec<&str> = WIDGETS_GALLERY_ENTRIES
            .iter()
            .map(|gallery_entry| gallery_entry.widget_name)
            .collect();
        assert_eq!(
            widget_names,
            [
                "field",
                "switch",
                "tag",
                "combo_button",
                "icon_button",
                "slider",
                "colour_field",
                "number_field",
                "check_box",
                "text_field",
                "choice_field",
                "read_only_field",
                "reference_field",
                "section_header",
                "menu_row",
                "tooltip",
                "outline",
                "popup",
                "floating_panel",
                "field_row",
                "vector_row",
                "header_row",
                "space_row",
                "read_only_row",
            ]
        );
        let first_shell_entry_index = WIDGETS_GALLERY_ENTRIES
            .iter()
            .position(|gallery_entry| gallery_entry.drawer == GalleryDrawer::Shell)
            .unwrap_or(WIDGETS_GALLERY_ENTRIES.len());
        assert!(
            first_shell_entry_index == WIDGETS_GALLERY_ENTRIES.len().saturating_sub(5),
            "the shell row kinds come last"
        );
        for gallery_entry in &WIDGETS_GALLERY_ENTRIES[first_shell_entry_index..] {
            assert_eq!(gallery_entry.drawer, GalleryDrawer::Shell);
            assert!(
                gallery_entry.module_name.is_none(),
                "a shell row kind has no module"
            );
        }
        for gallery_entry in &WIDGETS_GALLERY_ENTRIES[..first_shell_entry_index] {
            assert_eq!(gallery_entry.drawer, GalleryDrawer::Core);
            assert!(
                gallery_entry.module_name.is_some(),
                "a core widget names its module"
            );
        }
    }

    /// Every entry has a unique lowercase wire word and a title, and its
    /// states start with `Idle` without repeating.
    #[test]
    fn every_entry_names_itself_and_its_states() {
        let mut widget_names = Vec::new();
        for gallery_entry in WIDGETS_GALLERY_ENTRIES {
            assert_eq!(
                gallery_entry.widget_name,
                gallery_entry.widget_name.to_lowercase(),
                "{} is not lowercase",
                gallery_entry.widget_name
            );
            assert!(
                !widget_names.contains(&gallery_entry.widget_name),
                "{} is listed twice",
                gallery_entry.widget_name
            );
            widget_names.push(gallery_entry.widget_name);
            assert!(
                !gallery_entry.title.is_empty(),
                "{} has no title",
                gallery_entry.widget_name
            );
            assert_eq!(
                gallery_entry.states.first(),
                Some(&PreviewState::Idle),
                "{} does not start at Idle",
                gallery_entry.widget_name
            );
            if gallery_entry.drawer == GalleryDrawer::Core {
                assert!(
                    gallery_entry.states.len() >= 2,
                    "{} shows fewer than two states",
                    gallery_entry.widget_name
                );
            }
            let mut seen_states = Vec::new();
            for state in gallery_entry.states {
                assert!(
                    !seen_states.contains(state),
                    "{} repeats {state:?}",
                    gallery_entry.widget_name
                );
                seen_states.push(*state);
            }
            let state_positions = PreviewState::ALL
                .iter()
                .filter_map(|state| {
                    seen_states
                        .iter()
                        .position(|seen_state| seen_state == state)
                })
                .collect::<Vec<_>>();
            let mut sorted_state_positions = state_positions.clone();
            sorted_state_positions.sort_unstable();
            assert_eq!(
                state_positions, sorted_state_positions,
                "{} lists its states out of order",
                gallery_entry.widget_name
            );
        }
        assert_eq!(
            WIDGETS_GALLERY_ENTRIES.len(),
            widget_names.len(),
            "two entries share a wire word"
        );
    }

    /// Every module in the declared shared-widget list is a file in this
    /// crate's source directory, and each has at least one entry.
    #[test]
    fn every_shared_widget_module_has_a_gallery_entry() {
        let source_directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        for module in SHARED_WIDGET_MODULES {
            let module_path = source_directory.join(format!("{module}.rs"));
            assert!(
                module_path.is_file(),
                "the shared widget module {module} has no source file"
            );
            assert!(
                WIDGETS_GALLERY_ENTRIES
                    .iter()
                    .any(|gallery_entry| gallery_entry.module_name == Some(module)),
                "the shared widget module {module} has no gallery entry"
            );
        }
        for gallery_entry in WIDGETS_GALLERY_ENTRIES {
            if let Some(module) = gallery_entry.module_name {
                assert!(
                    SHARED_WIDGET_MODULES.contains(&module),
                    "{} names the module {module}, which is not in the shared widget list",
                    gallery_entry.widget_name
                );
            }
        }
    }

    /// A module that records editor UI elements is a widget: it must have a
    /// gallery entry unless it is the debugger that defines the records.
    #[test]
    fn every_module_that_records_ui_elements_has_a_gallery_entry() {
        let source_directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        // Spelled in two pieces so this test's own source does not read as a
        // module that records elements.
        let recording_needle = concat!("record_", "element(");
        let mut recording_modules = Vec::new();
        for directory_entry in
            std::fs::read_dir(&source_directory).expect("the source directory is readable")
        {
            let path = directory_entry
                .expect("the directory entry is readable")
                .path();
            if path.extension().and_then(|extension| extension.to_str()) != Some("rs") {
                continue;
            }
            let module_name = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .expect("the source file has a name");
            let source_text = std::fs::read_to_string(&path).expect("the source file is readable");
            if source_text.contains(recording_needle) && module_name != "ui_debugger" {
                recording_modules.push(module_name.to_string());
            }
        }
        assert!(!recording_modules.is_empty(), "no module records elements");
        for module in recording_modules {
            assert!(
                WIDGETS_GALLERY_ENTRIES
                    .iter()
                    .any(|gallery_entry| gallery_entry.module_name == Some(module.as_str())),
                "the module {module} records editor UI elements but has no gallery entry"
            );
        }
    }
}
