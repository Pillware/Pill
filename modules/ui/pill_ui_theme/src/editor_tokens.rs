//! The editor's own tokens: the colour roles and the metrics only the editor
//! paints with.
//!
//! # Responsibilities
//!
//! - [`EditorTokens`]: the `editor` section of a [`Theme`](crate::Theme). It
//!   holds the editor's colour roles ([`EditorPalette`]), the metrics many of
//!   its widgets share ([`EditorMetrics`], [`IconMetrics`]), the look of each
//!   kind of control egui draws through one shared set of widget states
//!   ([`FieldStyle`], [`CheckBoxStyle`], [`MenuRowStyle`]), and one group of
//!   metrics per surface (the dock, the menu bar, the viewport toolbar, the
//!   toasts, ...).
//! - [`EditorTokensOverrides`]: the `editor:` section of a `.theme` document,
//!   with every item optional.
//! - [`TokenValue`]: how one token's document value is checked and merged.
//!
//! # Design
//!
//! Each group is declared once, as a `token_group!` table: one row per token,
//! with its doc, its name, its type and the editor's code default. The macro
//! writes the group's struct, its `Default`, the sparse override struct a
//! `.theme` document fills, and the merge that applies one to the other. A
//! token added to a table is therefore in the theme, the document and the
//! merge at once, and its dotted path (`editor.toolbar.item_height`) comes from
//! the table too.
//!
//! The defaults are the editor's own values. A game theme carries the section
//! with these values and never reads it.

// External crates
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

// Current crate
use crate::theme::{check_number, parse_color, Rgba, ThemeError};

// =============================================================================
// Token values
// =============================================================================

/// One kind of token value: how a `.theme` document writes it, and how a
/// document value replaces the token's value.
pub trait TokenValue: Copy {
    /// The value as a `.theme` document writes it.
    type Document: Clone + std::fmt::Debug + PartialEq + Serialize + DeserializeOwned;

    /// Replaces this value with `document`.
    ///
    /// # Errors
    ///
    /// [`ThemeError::Item`] naming `item_path` when `document` is out of range: a
    /// number that is negative, infinite or NaN, or a colour that does not
    /// parse.
    fn merge_document(
        &mut self,
        document: &Self::Document,
        item_path: &str,
    ) -> Result<(), ThemeError>;
}

/// A size, gap, width, opacity or ratio, in points where it has a unit.
impl TokenValue for f32 {
    type Document = f32;

    fn merge_document(&mut self, document: &f32, item_path: &str) -> Result<(), ThemeError> {
        *self = check_number(item_path, *document)?;
        Ok(())
    }
}

/// A corner radius, or a colour step, in egui's whole points.
impl TokenValue for u8 {
    type Document = u8;

    fn merge_document(&mut self, document: &u8, _item_path: &str) -> Result<(), ThemeError> {
        *self = *document;
        Ok(())
    }
}

/// A margin, in egui's whole points.
impl TokenValue for i8 {
    type Document = i8;

    fn merge_document(&mut self, document: &i8, _item_path: &str) -> Result<(), ThemeError> {
        *self = *document;
        Ok(())
    }
}

/// A horizontal and vertical pair of sizes, in points.
impl TokenValue for [f32; 2] {
    type Document = [f32; 2];

    fn merge_document(&mut self, document: &[f32; 2], item_path: &str) -> Result<(), ThemeError> {
        *self = [
            check_number(&format!("{item_path}[0]"), document[0])?,
            check_number(&format!("{item_path}[1]"), document[1])?,
        ];
        Ok(())
    }
}

/// A colour, written `#rrggbb` or `#rrggbbaa` in a document.
impl TokenValue for Rgba {
    type Document = String;

    fn merge_document(&mut self, document: &String, item_path: &str) -> Result<(), ThemeError> {
        *self = parse_color(item_path, document)?;
        Ok(())
    }
}

// =============================================================================
// The group table
// =============================================================================

/// Declares one token group from its table: the struct, its `Default`, the
/// override struct and the merge. Each row is `name: Type = default,` with its
/// doc comment above it.
macro_rules! token_group {
    (
        $(#[doc = $group_doc:literal])*
        $group:ident, $overrides:ident, $path:literal {
            $(
                $(#[doc = $token_doc:literal])*
                $token:ident: $token_type:ty = $default:expr,
            )*
        }
    ) => {
        $(#[doc = $group_doc])*
        ///
        /// Its defaults are the editor's own look; a `.theme` document replaces
        /// any item it names.
        #[derive(Clone, Copy, Debug, PartialEq)]
        pub struct $group {
            $(
                $(#[doc = $token_doc])*
                pub $token: $token_type,
            )*
        }

        impl Default for $group {
            fn default() -> Self {
                Self {
                    $($token: $default,)*
                }
            }
        }

        /// The items of one token group a `.theme` document changes. An item
        /// left out keeps its base value.
        #[doc = concat!("\n\nIts section path is `", $path, "`.")]
        #[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
        #[serde(default, deny_unknown_fields)]
        pub struct $overrides {
            $(
                $(#[doc = $token_doc])*
                pub $token: Option<<$token_type as TokenValue>::Document>,
            )*
        }

        impl $group {
            /// Replaces every item `overrides` names.
            ///
            /// # Errors
            ///
            /// [`ThemeError::Item`] naming the first item the document gets
            /// wrong, by its dotted path.
            pub fn merge_overrides(&mut self, overrides: &$overrides) -> Result<(), ThemeError> {
                $(
                    if let Some(document) = &overrides.$token {
                        self.$token
                            .merge_document(document, concat!($path, ".", stringify!($token)))?;
                    }
                )*
                Ok(())
            }
        }
    };
}

// =============================================================================
// Colours
// =============================================================================

token_group! {
    /// The colour roles only the editor's own widgets paint with. The roles a
    /// game UI shares with the editor (`well`, `line`, `control`, ...) are in
    /// [`Palette`](crate::Palette).
    EditorPalette, EditorPaletteOverrides, "editor.palette" {
        /// A field's fill under the pointer.
        well_hover: Rgba = Rgba::rgb(21, 21, 24),
        /// A field's border under the pointer, and the selected tree guide.
        line_hover: Rgba = Rgba::rgb(74, 74, 84),
        /// A check box's border under the pointer, and a tree caret.
        line_strong: Rgba = Rgba::rgb(106, 106, 116),
        /// The border of a field being edited, dragged or focused.
        field_border_active: Rgba = Rgba::rgb(139, 44, 51),
        /// A disabled icon.
        icon_disabled: Rgba = Rgba::rgb(58, 58, 66),
        /// A button or toggle under the pointer.
        control_hover: Rgba = Rgba::rgb(52, 52, 58),
        /// A disabled button's fill.
        control_disabled: Rgba = Rgba::rgb(31, 31, 35),
        /// A section header's bar, slightly lighter than the panel behind it.
        section_header: Rgba = Rgba::rgb(30, 30, 34),
        /// A switch's track while it is on.
        switch_on: Rgba = Rgba::rgb(164, 164, 172),
        /// A switch's track while it is on, under the pointer.
        switch_on_hover: Rgba = Rgba::rgb(190, 190, 198),
        /// A toggle while it is on, under the pointer.
        selection_hover: Rgba = Rgba::rgb(74, 35, 40),
        /// The X axis tab while its value is dragged.
        axis_x: Rgba = Rgba::rgb(229, 72, 77),
        /// The X axis letter.
        axis_x_text: Rgba = Rgba::rgb(255, 138, 142),
        /// The fill behind the X axis letter.
        axis_x_fill: Rgba = Rgba::with_alpha(229, 72, 77, 46),
        /// The Y axis tab while its value is dragged.
        axis_y: Rgba = Rgba::rgb(111, 191, 115),
        /// The Y axis letter.
        axis_y_text: Rgba = Rgba::rgb(148, 219, 152),
        /// The fill behind the Y axis letter.
        axis_y_fill: Rgba = Rgba::with_alpha(111, 191, 115, 46),
        /// The Z axis tab while its value is dragged.
        axis_z: Rgba = Rgba::rgb(79, 139, 255),
        /// The Z axis letter, and the play tag's text.
        axis_z_text: Rgba = Rgba::rgb(147, 184, 255),
        /// The fill behind the Z axis letter.
        axis_z_fill: Rgba = Rgba::with_alpha(79, 139, 255, 51),
        /// A warning tag's fill, under the warning colour's text.
        tag_warn_fill: Rgba = Rgba::with_alpha(224, 176, 64, 31),
        /// A neutral tag's fill, under the text colour.
        tag_neutral_fill: Rgba = Rgba::with_alpha(138, 138, 147, 36),
        /// The play tag's fill.
        tag_play_fill: Rgba = Rgba::with_alpha(79, 139, 255, 36),
        /// A viewport toolbar cell under the pointer.
        overlay_hover: Rgba = Rgba::with_alpha(58, 58, 66, 217),
        /// A viewport toolbar chevron cell while its popup is open.
        overlay_open: Rgba = Rgba::with_alpha(70, 70, 78, 230),
        /// The backdrop behind a modal prompt, over the whole editor.
        modal_backdrop: Rgba = Rgba::with_alpha(0, 0, 0, 102),
        /// The ring inside a colour swatch.
        swatch_ring: Rgba = Rgba::with_alpha(255, 255, 255, 31),
    }
}

// =============================================================================
// Shared metrics
// =============================================================================

token_group! {
    /// The measures many editor widgets share: the row layout every tab's
    /// fields use, and the gaps around icons in labels.
    EditorMetrics, EditorMetricsOverrides, "editor.metrics" {
        /// The height of every row: its label cell and the slot its control is
        /// centred in.
        row_height: f32 = 31.0,
        /// The height of a tree or list row: an Entities row, an Assets
        /// folder, a UI debugger entry.
        list_row_height: f32 = 28.0,
        /// The space between two rows of a tree or list.
        list_row_gap: f32 = 1.0,
        /// The height of a panel's tool row: the Assets count row and the
        /// UI debugger's switch row.
        tool_row_height: f32 = 30.0,
        /// The length of one dash of a dashed outline.
        dash_length: f32 = 3.0,
        /// The space between two dashes of a dashed outline.
        dash_gap: f32 = 3.0,
        /// The space between a row's label column and its control.
        row_label_gap: f32 = 24.0,
        /// The space before a row's label text, inside its label cell.
        row_label_padding_left: f32 = 6.0,
        /// The space after a panel's widest label, inside its label cell.
        row_label_padding_right: f32 = 8.0,
        /// The fixed label column of a list that does not scale with its
        /// panel, such as the editor UI debugger's entries.
        row_label_width: f32 = 80.0,
        /// The narrowest the label column gets.
        label_column_min_width: f32 = 84.0,
        /// The widest the label column grows when no panel scope measures its
        /// labels.
        label_column_max_width: f32 = 200.0,
        /// The share of a panel's width the label column takes when no panel
        /// scope measures its labels.
        label_column_fraction: f32 = 0.3,
        /// The share of its panel a fitted label column may take.
        label_column_max_fraction: f32 = 0.6,
        /// The narrowest a field's control gets once the label column has
        /// taken its room.
        control_min_width: f32 = 16.0,
        /// The gap between an icon and the label after it.
        icon_label_gap: f32 = 6.0,
        /// The gap between an icon and the count after it.
        icon_count_gap: f32 = 4.0,
        /// The width of the outline that flashes around a revealed element.
        reveal_stroke_width: f32 = 2.0,
        /// The text size a widget lays its label out in when the theme defines
        /// no `button` style.
        fallback_text_size: f32 = 13.0,
        /// The space between a popup and the widget it opens under.
        popup_gap: f32 = 2.0,
        /// The text size a row's label is measured in when the theme defines
        /// no `body` style.
        label_fallback_text_size: f32 = 12.5,
        /// The height of the empty strip under a panel's rows, where the
        /// panel's own context menu opens.
        empty_area_height: f32 = 32.0,
        /// The space above a panel's message when it has nothing to show.
        empty_message_top: f32 = 12.0,
    }
}

token_group! {
    /// The size of each kind of icon, in points, and how an icon is tinted.
    IconMetrics, IconMetricsOverrides, "editor.icons" {
        /// A section or component header's icon.
        header: f32 = 15.0,
        /// A section header's fold caret.
        caret: f32 = 12.0,
        /// A viewport toolbar cell's icon.
        toolbar: f32 = 17.0,
        /// The chevron of a combo button or a picker cell.
        combo_chevron: f32 = 10.0,
        /// The chevron at the end of a choice field.
        choice_chevron: f32 = 12.0,
        /// An icon inside a field, or of an icon button beside one.
        field: f32 = 14.0,
        /// The severity icon of a row in the Problems tab.
        problem: f32 = 14.0,
        /// The icon inside a tag pill.
        tag: f32 = 8.0,
        /// How much larger than its text an inline icon is drawn.
        text_ratio: f32 = 1.15,
        /// The opacity of a duotone icon's fill layer.
        duotone_fill_alpha: f32 = 0.2,
        /// How many steps an icon button brightens under the pointer.
        hover_brighten: u8 = 14,
        /// The provenance glyph before a project setting.
        setting: f32 = 13.0,
        /// The read and write marks in the Systems tab.
        system_access: f32 = 12.0,
        /// A toast's type icon.
        toast: f32 = 20.0,
        /// A toast's close button.
        toast_close: f32 = 18.0,
        /// The badge in an asset tile's corner.
        asset_badge: f32 = 14.0,
    }
}

// =============================================================================
// Shared widgets
// =============================================================================

token_group! {
    /// A value field: a drag value, a text field, a dropdown, a value slider
    /// or a colour field. A border colour with zero alpha draws no border at
    /// all, the way a state without an outline does.
    FieldStyle, FieldStyleOverrides, "editor.field" {
        /// The fill at rest: the palette's `well`.
        fill: Rgba = Rgba::rgb(17, 17, 19),
        /// The fill under the pointer, and while the field's popup is open:
        /// the editor palette's `well_hover`.
        fill_hover: Rgba = Rgba::rgb(21, 21, 24),
        /// The fill while the field is pressed or dragged.
        fill_active: Rgba = Rgba::rgb(17, 17, 19),
        /// The border at rest.
        border: Rgba = Rgba::with_alpha(0, 0, 0, 0),
        /// The border under the pointer: the editor palette's `line_hover`.
        border_hover: Rgba = Rgba::rgb(74, 74, 84),
        /// The border while the field is pressed or dragged: the editor
        /// palette's `field_border_active`.
        border_active: Rgba = Rgba::rgb(139, 44, 51),
        /// The border while text is typed into the field.
        border_focused: Rgba = Rgba::rgb(139, 44, 51),
        /// The border while the field's popup is open.
        border_open: Rgba = Rgba::rgb(139, 44, 51),
        /// The width of every border the field draws.
        border_width: f32 = 1.0,
        /// The value's text at rest.
        text: Rgba = Rgba::rgb(201, 201, 208),
        /// The value's text under the pointer, pressed or open.
        text_hover: Rgba = Rgba::rgb(240, 240, 244),
        /// The field's corner radius.
        corner_radius: u8 = 4,
        /// The least height of the field's box.
        height: f32 = 25.0,
        /// The space at each side of a text field's text, and above and below
        /// it.
        text_margin: [f32; 2] = [4.0, 2.0],
        /// The extra space before the text of a text field, on top of its
        /// margin.
        text_inset_left: f32 = 2.0,
    }
}

token_group! {
    /// A check box's box and mark. A border colour with zero alpha draws no
    /// border at all.
    CheckBoxStyle, CheckBoxStyleOverrides, "editor.check_box" {
        /// The box's fill at rest while it is not ticked: the palette's
        /// `well`.
        fill: Rgba = Rgba::rgb(17, 17, 19),
        /// The box's fill under the pointer while it is not ticked: the
        /// palette's `panel`.
        fill_hover: Rgba = Rgba::rgb(26, 26, 29),
        /// The box's fill while it is pressed.
        fill_active: Rgba = Rgba::rgb(26, 26, 29),
        /// The box's fill while it is ticked: the palette's `line`.
        fill_checked: Rgba = Rgba::rgb(46, 46, 52),
        /// The box's border at rest.
        border: Rgba = Rgba::with_alpha(0, 0, 0, 0),
        /// The box's border under the pointer: the editor palette's
        /// `line_strong`.
        border_hover: Rgba = Rgba::rgb(106, 106, 116),
        /// The box's border while it is pressed.
        border_active: Rgba = Rgba::rgb(106, 106, 116),
        /// The width of the box's border.
        border_width: f32 = 1.0,
        /// The check mark, and the label beside the box, at rest.
        check: Rgba = Rgba::rgb(240, 240, 244),
        /// The check mark and the label under the pointer or pressed.
        check_hover: Rgba = Rgba::rgb(240, 240, 244),
        /// The box's corner radius.
        corner_radius: u8 = 3,
        /// The side of the box.
        size: f32 = 15.0,
        /// The side of the square the check mark is drawn in, in the box's
        /// middle.
        check_size: f32 = 11.0,
        /// The width of the check mark's line.
        check_stroke_width: f32 = 1.5,
    }
}

token_group! {
    /// An icon button: an icon with no label, such as a row's clear, focus or
    /// reset action. It has no fill until the pointer is over it; its icon
    /// takes the muted text colour at rest, the strong one under the pointer
    /// or while it is on, and the editor palette's `icon_disabled` while it
    /// is disabled.
    IconButtonStyle, IconButtonStyleOverrides, "editor.icon_button" {
        /// The fill under the pointer or while pressed: the palette's `line`.
        fill_hover: Rgba = Rgba::rgb(46, 46, 52),
        /// The corner radius of that fill.
        corner_radius: u8 = 3,
        /// The least side of an icon button that stands on its own.
        size: f32 = 22.0,
        /// The least side of an icon button inside a field or a row.
        row_size: f32 = 20.0,
    }
}

token_group! {
    /// One row of a menu, a dropdown's list or the command palette. A row has
    /// no fill at rest.
    MenuRowStyle, MenuRowStyleOverrides, "editor.menu_row" {
        /// The fill under the pointer, and behind the row whose submenu is
        /// open: the palette's `panel_raised`, one step above the popup's
        /// panel colour.
        fill_hover: Rgba = Rgba::rgb(35, 35, 39),
        /// The fill while the row is pressed: the palette's `line`.
        fill_active: Rgba = Rgba::rgb(46, 46, 52),
        /// The row's text and icon at rest.
        text: Rgba = Rgba::rgb(201, 201, 208),
        /// The row's text and icon under the pointer, pressed or open.
        text_hover: Rgba = Rgba::rgb(240, 240, 244),
        /// The corner radius of the row's fill.
        corner_radius: u8 = 3,
        /// The least height of a row.
        height: f32 = 24.0,
        /// The space between two rows.
        gap: f32 = 2.0,
        /// The text and icon of a row that cannot be used: the palette's
        /// `line_hover`.
        text_disabled: Rgba = Rgba::rgb(74, 74, 84),
        /// The space before a menu row's leading slot.
        left_padding: f32 = 6.0,
        /// The space after a menu row's last part.
        right_padding: f32 = 8.0,
        /// The leading slot, which holds the row's icon or its check.
        slot_size: f32 = 14.0,
        /// The space between the slot and the label.
        slot_gap: f32 = 6.0,
        /// The least space between the label and the shortcut or chevron.
        shortcut_gap: f32 = 20.0,
        /// The shortcut's text size.
        shortcut_text_size: f32 = 11.5,
        /// The chevron of a row that opens a submenu.
        chevron_size: f32 = 12.0,
        /// The width of the line between two groups of rows.
        separator_width: f32 = 1.0,
        /// The space between that line's ends and the menu's sides.
        separator_inset: f32 = 6.0,
        /// The space above and below that line.
        separator_margin: f32 = 3.0,
    }
}

token_group! {
    /// Tooltips.
    TooltipMetrics, TooltipMetricsOverrides, "editor.tooltip" {
        /// The space between the frame's sides and the text.
        horizontal_padding: i8 = 8,
        /// The space between the frame's top and bottom and the text.
        vertical_padding: i8 = 5,
        /// The text size.
        text_size: f32 = 11.5,
        /// The gap between the tooltip and its widget.
        widget_gap: f32 = 4.0,
        /// The gap between the words and the shortcut after them.
        shortcut_gap: f32 = 6.0,
    }
}

token_group! {
    /// A section header's spacing.
    SectionMetrics, SectionMetricsOverrides, "editor.section" {
        /// The space between a header row's ends and its contents.
        side_padding: f32 = 0.0,
        /// The space under an open section's last row.
        bottom_gap: f32 = 6.0,
        /// The width of the line along the top of a section header's bar.
        separator_width: f32 = 1.0,
        /// The height of a header row; its contents are centred in it.
        header_height: f32 = 28.0,
        /// The space between a header's caret, icon, title and tags.
        part_gap: f32 = 7.0,
        /// The space after the summary at a header's right end.
        summary_right_padding: f32 = 10.0,
        /// The height of a group heading inside a section.
        heading_height: f32 = 22.0,
        /// The space before a group heading and after its line.
        heading_side_padding: f32 = 6.0,
        /// The space between a group heading and the line after it.
        heading_line_gap: f32 = 8.0,
        /// The side of the square a nested row centres its caret in.
        row_caret_cell: f32 = 20.0,
        /// The space before a nested row's caret cell.
        row_left_padding: f32 = 2.0,
        /// The space after a nested row's last part.
        row_right_padding: f32 = 6.0,
        /// The space between a nested row's caret cell, title and tags.
        row_part_gap: f32 = 6.0,
        /// The corner radius of a nested row's hover fill.
        row_corner_radius: u8 = 4,
        /// The extra space between the letters of a group heading inside a
        /// section, such as a Systems run phase: 0.05 of its 11 pt text.
        heading_letter_spacing: f32 = 0.55,
    }
}

token_group! {
    /// The Project Settings tab.
    ProjectSettingsMetrics, ProjectSettingsMetricsOverrides, "editor.project_settings" {
        /// The space above and below the line that explains the source icons.
        legend_padding: f32 = 6.0,
        /// The space between two sources of that line.
        legend_column_gap: f32 = 12.0,
        /// The space between two lines of sources.
        legend_row_gap: f32 = 4.0,
        /// The space between a source's icon and its name.
        legend_icon_gap: f32 = 4.0,
        /// The width of the column that holds a setting's source icon.
        source_column_width: f32 = 16.0,
    }
}

token_group! {
    /// The Systems tab: its summary line, its sections' bodies and the lines
    /// under an open system.
    SystemsMetrics, SystemsMetricsOverrides, "editor.systems" {
        /// The height of the line that counts the enabled systems.
        summary_height: f32 = 18.0,
        /// The space around that line.
        summary_padding: f32 = 6.0,
        /// The radius of the dot before the count.
        status_dot_radius: f32 = 3.0,
        /// The space at a section body's sides and above its first row.
        body_padding: f32 = 4.0,
        /// How far the line beside an open system's details is indented.
        detail_guide_indent: f32 = 11.0,
        /// The space between that line and the details.
        detail_text_indent: f32 = 16.0,
        /// The height of one line of the details.
        detail_row_height: f32 = 20.0,
        /// The space between two lines of the details, and half the space
        /// around them.
        detail_row_gap: f32 = 2.0,
        /// How far a component or resource name is indented under its heading.
        detail_name_indent: f32 = 10.0,
        /// The space between a name and the read or write mark before it.
        detail_icon_gap: f32 = 6.0,
    }
}

token_group! {
    /// The Problems tab's rows.
    ProblemsMetrics, ProblemsMetricsOverrides, "editor.problems" {
        /// The height of one problem's row.
        row_height: f32 = 28.0,
        /// The space before a row's severity icon.
        left_padding: f32 = 12.0,
        /// The space after a row's message.
        right_padding: f32 = 10.0,
        /// The space between the icon, the location and the message.
        part_gap: f32 = 8.0,
        /// The width of the location column.
        location_width: f32 = 150.0,
        /// The location's text size.
        location_text_size: f32 = 12.0,
        /// The space above and below a module's rows.
        group_padding: f32 = 3.0,
        /// The space between the check and the words of an empty panel.
        empty_gap: f32 = 7.0,
    }
}

token_group! {
    /// Tags: short state words in a rounded pill.
    TagMetrics, TagMetricsOverrides, "editor.tag" {
        /// The pill's height; its ends are fully round.
        height: f32 = 18.0,
        /// The space between the pill's ends and its word.
        side_padding: f32 = 8.0,
        /// The space between the pill's left end and its icon.
        icon_side_padding: f32 = 6.0,
        /// The gap between the icon and the word.
        icon_gap: f32 = 4.0,
        /// The word's text size.
        text_size: f32 = 11.0,
    }
}

token_group! {
    /// Switches: a knob that slides in a rounded track.
    SwitchMetrics, SwitchMetricsOverrides, "editor.switch" {
        /// The track's width.
        track_width: f32 = 30.0,
        /// The track's height; its ends are fully round.
        track_height: f32 = 16.0,
        /// The space between the knob and the track's edge. The knob fills the
        /// height that is left.
        knob_inset: f32 = 2.0,
    }
}

token_group! {
    /// The value slider: its fill up to the value, the grip and the value
    /// text. The track under the fill is the palette's `well`, and its border
    /// and corners are the field's.
    SliderMetrics, SliderMetricsOverrides, "editor.slider" {
        /// The fill up to the value at rest: the theme's resting widget fill.
        fill: Rgba = Rgba::rgb(38, 38, 43),
        /// The fill up to the value under the pointer or while dragged: the
        /// palette's `line`.
        fill_hover: Rgba = Rgba::rgb(46, 46, 52),
        /// The grip's dots at rest: the palette's `text_muted`.
        grip: Rgba = Rgba::rgb(138, 138, 147),
        /// The grip's dots under the pointer.
        grip_hover: Rgba = Rgba::rgb(201, 201, 208),
        /// The grip's dots while the slider is dragged.
        grip_active: Rgba = Rgba::rgb(240, 240, 244),
        /// The value text at rest.
        text: Rgba = Rgba::rgb(201, 201, 208),
        /// The value text under the pointer or while dragged.
        text_hover: Rgba = Rgba::rgb(240, 240, 244),
        /// The radius of one of the grip's dots.
        grip_dot_radius: f32 = 1.0,
        /// The distance between the grip's dots.
        grip_dot_spacing: f32 = 4.0,
        /// How far the grip sits inside the fill's edge.
        grip_edge_inset: f32 = 5.0,
    }
}

token_group! {
    /// The combo button: an action and the chevron that opens its menu.
    ComboMetrics, ComboMetricsOverrides, "editor.combo" {
        /// The width of the chevron half.
        arrow_width: f32 = 16.0,
    }
}

token_group! {
    /// The colour field and its picker.
    ColorFieldMetrics, ColorFieldMetricsOverrides, "editor.color_field" {
        /// How far the swatch sits inside the field.
        inset: f32 = 3.0,
        /// The space between the swatch and the hex text.
        text_gap: f32 = 6.0,
        /// The swatch's corner radius.
        swatch_corner_radius: u8 = 3,
        /// The width of the picker's hue and alpha rails.
        picker_slider_width: f32 = 275.0,
    }
}

token_group! {
    /// The asset and entity reference field.
    ReferenceFieldMetrics, ReferenceFieldMetricsOverrides, "editor.reference_field" {
        /// The width of each button inside the field's right end.
        side_button_width: f32 = 22.0,
        /// The height of each of those buttons.
        side_button_height: f32 = 21.0,
        /// The space before the field's icon.
        left_padding: f32 = 7.0,
        /// The space after the field's last button.
        right_padding: f32 = 1.0,
        /// The space between the icon, the name and each button.
        part_gap: f32 = 6.0,
        /// The height of the picker's list.
        picker_height: f32 = 180.0,
        /// The narrowest the picker popup gets.
        popup_min_width: f32 = 180.0,
    }
}

token_group! {
    /// A panel that floats over a viewport.
    FloatingPanelMetrics, FloatingPanelMetricsOverrides, "editor.floating_panel" {
        /// The space between the panel and the viewport's edge.
        margin: f32 = 10.0,
        /// The height of the panel's drag handle.
        handle_height: f32 = 18.0,
        /// The space between the panel's items.
        item_gap: f32 = 3.0,
        /// The height of one item.
        item_height: f32 = 24.0,
        /// The space inside the panel's frame.
        padding: f32 = 6.0,
        /// The panel frame's corner radius.
        corner_radius: u8 = 5,
        /// The panel frame's border width.
        border_width: f32 = 1.0,
    }
}

token_group! {
    /// The widgets gallery: the fixed size of a preview cell and the gaps
    /// between its rows and widget blocks.
    WidgetsGalleryMetrics, WidgetsGalleryMetricsOverrides, "editor.widgets_gallery" {
        /// The fixed width of one preview cell.
        cell_width: f32 = 160.0,
        /// The fixed height of one preview cell.
        cell_height: f32 = 28.0,
        /// The gap between the rows of one widget block.
        row_gap: f32 = 4.0,
        /// The gap above each widget block.
        block_gap: f32 = 10.0,
    }
}

token_group! {
    /// A command button placed in a panel or header.
    PlacedCommandMetrics, PlacedCommandMetricsOverrides, "editor.placed_command" {
        /// The button's side.
        size: f32 = 16.0,
        /// The radius of the dot that marks a command with no icon.
        dot_radius: f32 = 2.6,
        /// How far the icon sits inside the button.
        icon_inset: f32 = 1.0,
        /// The corner radius of the button's hover fill.
        hover_corner_radius: u8 = 3,
    }
}

// =============================================================================
// Chrome
// =============================================================================

token_group! {
    /// The dock's tab strip.
    DockMetrics, DockMetricsOverrides, "editor.dock" {
        /// The height of a tab.
        tab_height: f32 = 29.0,
        /// The empty band above the tabs.
        tab_top_margin: i8 = 5,
        /// The rounded top corners of a raised tab.
        tab_corner_radius: u8 = 5,
        /// The space at the strip's left and right ends.
        strip_side_padding: i8 = 6,
        /// The space between two tabs.
        tab_gap: f32 = 2.0,
        /// The space inside a panel's body.
        tab_body_padding: i8 = 6,
        /// The width of the line between two panels.
        separator_width: f32 = 1.0,
        /// How far past the line between two panels a drag still catches it.
        separator_grab_width: f32 = 8.0,
        /// How far the line moves from the line colour towards the muted text
        /// colour under the pointer, from 0 to 1.
        separator_hover_blend: f32 = 0.44,
        /// How far the line moves from the line colour towards the text colour
        /// while it is dragged, from 0 to 1.
        separator_drag_blend: f32 = 0.47,
    }
}

token_group! {
    /// A dock tab's title: its icon and its label.
    PanelTitleMetrics, PanelTitleMetricsOverrides, "editor.panel_title" {
        /// How much larger than the title's letters its icon is.
        icon_size_increase: f32 = 3.5,
        /// How much smaller than the theme's `button` text the title is; 0
        /// draws the title at the button size.
        text_size_decrease: f32 = 0.0,
        /// The space before the icon and after the label, on top of the 8 pt
        /// the dock leaves on each side of a title.
        side_padding: f32 = 4.0,
        /// The space between the icon and the label.
        icon_gap: f32 = 6.0,
        /// The title's text size when the theme defines no `button` style.
        fallback_size: f32 = 14.0,
    }
}

token_group! {
    /// The menu bar along the window's top: the logo, the menus and the play
    /// controls.
    MenuBarMetrics, MenuBarMetricsOverrides, "editor.menu_bar" {
        /// The bar's height.
        height: f32 = 32.0,
        /// The height of the band the menu buttons sit in, centred in the bar.
        row_height: f32 = 22.0,
        /// The height of the logo.
        mark_height: f32 = 21.0,
        /// The space before the logo.
        mark_left: f32 = 10.0,
        /// The space between the logo and the first menu.
        mark_gap: f32 = 10.0,
        /// The baseline the project title stands on, from the bar's top.
        title_baseline: f32 = 17.0,
        /// The space between two menu titles.
        title_gap: f32 = 2.0,
        /// The space between two play controls.
        play_button_gap: f32 = 4.0,
        /// The space inside the band behind the play controls.
        play_band_padding: f32 = 8.0,
        /// How much wider than tall a play control is.
        play_button_extra_width: f32 = 12.0,
        /// The height of the logo in the About window.
        about_mark_height: f32 = 40.0,
        /// The width of the prompt that confirms the factory reset.
        factory_reset_prompt_width: f32 = 380.0,
    }
}

token_group! {
    /// The caption strip's window controls and drag zones.
    CaptionMetrics, CaptionMetricsOverrides, "editor.caption" {
        /// The width of one window button.
        button_width: f32 = 46.0,
        /// The side of the glyph a window button draws.
        glyph_side: f32 = 10.0,
        /// How far the restore glyph's back square is offset.
        restore_offset: f32 = 3.0,
        /// The width of the resize border around the window.
        resize_border: f32 = 4.0,
        /// The narrowest drag zone the strip keeps.
        drag_zone_min: f32 = 8.0,
        /// The space between the title and its neighbours.
        title_gap: f32 = 10.0,
        /// The height of the line between the scene's and the project's name.
        title_separator_height: f32 = 14.0,
        /// The width of that line.
        title_separator_width: f32 = 1.0,
        /// The share of the project name's colour the scene's name and the
        /// line keep.
        scene_name_opacity: f32 = 0.75,
        /// The narrowest room a scene's name is still drawn in.
        scene_name_min_width: f32 = 40.0,
        /// The line under the strip while a session plays.
        accent_height: f32 = 5.0,
        /// The width of a window button glyph's lines.
        glyph_stroke_width: f32 = 1.0,
    }
}

token_group! {
    /// The command palette window.
    CommandPaletteMetrics, CommandPaletteMetricsOverrides, "editor.command_palette" {
        /// The space above the palette.
        top: f32 = 72.0,
        /// The palette's width.
        width: f32 = 360.0,
    }
}

token_group! {
    /// The modal prompts the shell asks.
    PromptMetrics, PromptMetricsOverrides, "editor.prompts" {
        /// A prompt's width.
        width: f32 = 420.0,
    }
}

token_group! {
    /// The toast cards in the window's corner.
    ToastMetrics, ToastMetricsOverrides, "editor.toasts" {
        /// The space between the cards and the window's edges.
        margin: f32 = 14.0,
        /// A card's width.
        width: f32 = 340.0,
        /// The space between two cards.
        gap: f32 = 8.0,
        /// The space inside a card.
        padding: i8 = 12,
        /// The card's border width.
        border_width: f32 = 1.0,
        /// The card's corner radius.
        corner_radius: u8 = 6,
        /// The space between a card's icon, text and close button.
        content_gap: f32 = 10.0,
        /// The space between a card's title and its detail.
        title_detail_gap: f32 = 2.0,
        /// How far below a card its shadow falls.
        shadow_offset_y: i8 = 4,
        /// The blur radius of a card's shadow.
        shadow_blur: u8 = 16,
        /// How far a card slides in from the right.
        slide_distance: f32 = 48.0,
    }
}

token_group! {
    /// The startup splash.
    SplashMetrics, SplashMetricsOverrides, "editor.splash" {
        /// The splash panel's width.
        panel_width: f32 = 420.0,
        /// The splash panel's height.
        panel_height: f32 = 240.0,
        /// The space above the spinner.
        spinner_top: f32 = 12.0,
        /// The side of the spinner's box.
        spinner_size: f32 = 96.0,
        /// How much narrower than the panel its progress bar is.
        bar_inset: f32 = 64.0,
        /// The progress bar's height.
        bar_height: f32 = 10.0,
        /// The space between the splash's sections.
        section_gap: f32 = 4.0,
        /// The space above the progress bar.
        bar_gap: f32 = 20.0,
        /// The space above the status message.
        message_gap: f32 = 18.0,
    }
}

// =============================================================================
// Scene views
// =============================================================================

token_group! {
    /// The viewport toolbar over a scene view.
    ToolbarMetrics, ToolbarMetricsOverrides, "editor.toolbar" {
        /// The space between the toolbar and the viewport's edges.
        margin: f32 = 8.0,
        /// The space between two pills of joined cells.
        pill_gap: f32 = 4.0,
        /// A cell's height, which is also its pill's. It is odd like
        /// `editor.icons.toolbar`, so an icon has whole pixels on both sides.
        item_height: f32 = 27.0,
        /// The width of a button cell between two others, and of a pill's only
        /// cell.
        button_width: f32 = 27.0,
        /// The width of a button cell at a pill's rounded end.
        end_button_width: f32 = 30.0,
        /// The width of a chevron cell, which always ends its pill.
        arrow_width: f32 = 22.0,
        /// How far the scale tool's icon sits left of its cell's centre.
        scale_icon_shift_left: f32 = 2.0,
        /// How far the angle snapping icon sits above its cell's centre.
        angle_icon_shift_up: f32 = 1.0,
        /// The width of the line between two cells of a pill and around it.
        line_width: f32 = 1.0,
        /// The width of a step picker's popup.
        popup_width: f32 = 190.0,
        /// The width of the viewport popup.
        viewport_popup_width: f32 = 215.0,
        /// The space between the toolbar and the navigation gizmo below it.
        navigation_gizmo_gap: f32 = 8.0,
    }
}

token_group! {
    /// The navigation gizmo in a scene view's corner.
    NavigationMetrics, NavigationMetricsOverrides, "editor.navigation" {
        /// The space between the gizmo and the viewport's edges.
        margin: f32 = 14.0,
        /// The radius of the circle the axis balls sit on.
        radius: f32 = 34.0,
        /// An axis ball's radius.
        ball_radius: f32 = 9.0,
        /// The least distance between two axis balls.
        min_separation: f32 = 6.0,
        /// The diameter of one round button below the circle.
        row_size: f32 = 24.0,
        /// The size of a round button's icon.
        row_icon_size: f32 = 15.0,
        /// The space between two round buttons, and above the row they form.
        row_gap: f32 = 4.0,
        /// The space below the circle that its axis balls reach into, before
        /// the gap above the button row.
        row_drop: f32 = 18.0,
        /// The opacity of a round button the pointer is neither over nor
        /// holding.
        row_rest_opacity: f32 = 0.3,
        /// The opacity of a negative axis ball.
        negative_ball_alpha: f32 = 0.45,
        /// The width of the circle's outline.
        circle_stroke_width: f32 = 1.2,
        /// The width of a positive axis's line.
        axis_line_width: f32 = 2.0,
    }
}

token_group! {
    /// The marks a scene or game view draws over its picture.
    SceneMetrics, SceneMetricsOverrides, "editor.scene" {
        /// The width of the frame counter chip.
        counter_width: f32 = 76.0,
        /// The height of the frame counter chip.
        counter_height: f32 = 20.0,
        /// The space between the counter and the view's edges.
        counter_margin: f32 = 8.0,
        /// The space around a scene badge's icon.
        badge_padding: f32 = 3.0,
        /// The opacity of a box selection's fill.
        marquee_fill_opacity: f32 = 0.14,
        /// The width of a box selection's outline.
        marquee_stroke_width: f32 = 1.0,
        /// The space between a drag readout and the line it labels.
        drag_label_gap: f32 = 6.0,
        /// The space inside a drag readout's chip.
        drag_label_padding: [f32; 2] = [6.0, 3.0],
        /// The corner radius of a drag readout's chip.
        drag_label_corner_radius: u8 = 4,
        /// The height of the Game tab's capture hint.
        capture_hint_height: f32 = 20.0,
        /// The space between the capture hint and the view's edges.
        capture_hint_margin: f32 = 10.0,
        /// The space inside the capture hint.
        capture_hint_padding: f32 = 8.0,
        /// The corner radius of the viewport overlays: the toolbar's pills, whose
        /// ends are round at half of `editor.toolbar.item_height` or more,
        /// the selection counter and the capture hint.
        overlay_corner_radius: u8 = 14,
    }
}

// =============================================================================
// Panels
// =============================================================================

token_group! {
    /// The Assets tab: its folder tree and its tiles.
    AssetsMetrics, AssetsMetricsOverrides, "editor.assets" {
        /// The folder tree's width.
        tree_width: f32 = 176.0,
        /// The narrowest the splitter drags the folder tree.
        tree_width_min: f32 = 96.0,
        /// The widest the splitter drags the folder tree.
        tree_width_max: f32 = 320.0,
        /// How far a first-level folder is indented.
        tree_first_indent: f32 = 8.0,
        /// How far each tree level below the first is indented.
        tree_indent: f32 = 16.0,
        /// The width of the slot a tree row's caret or file icon is centred in.
        tree_caret_width: f32 = 14.0,
        /// The space between that slot and the row's name.
        tree_part_gap: f32 = 5.0,
        /// The height of a tree row.
        tree_row_height: f32 = 24.0,
        /// The space after a tree row's name.
        tree_row_right_padding: f32 = 8.0,
        /// The space above the tree's first row and below its last.
        tree_padding: f32 = 6.0,
        /// The height of a root's heading.
        tree_heading_height: f32 = 26.0,
        /// How far a root's heading is indented.
        tree_heading_indent: f32 = 10.0,
        /// The space above every root's heading but the first.
        tree_heading_gap: f32 = 10.0,
        /// The line down from a folder's caret past what the folder holds.
        tree_guide: Rgba = Rgba::rgb(38, 38, 43),
        /// That line of the folder that holds the current item.
        tree_guide_current: Rgba = Rgba::rgb(74, 74, 84),
        /// The width of those lines and of the lines between the tab's panes.
        line_width: f32 = 1.0,
        /// The height of the path bar above the tiles.
        path_bar_height: f32 = 30.0,
        /// The space before the path bar's first folder.
        path_bar_left_padding: f32 = 10.0,
        /// The space at the right end of the path bar and at both ends of the
        /// bar under the tiles.
        bar_padding: f32 = 12.0,
        /// The space between the path bar's folders and the chevrons between
        /// them.
        path_part_gap: f32 = 4.0,
        /// The space around a folder's name inside its hover fill.
        path_name_padding: f32 = 2.0,
        /// The corner radius of that fill.
        path_name_corner_radius: u8 = 3,
        /// The size of the chevron between two folders.
        path_chevron_size: f32 = 10.0,
        /// The height of the bar under the tiles.
        zoom_bar_height: f32 = 28.0,
        /// The space between that bar's parts.
        zoom_part_gap: f32 = 8.0,
        /// The side of the button before the tile size slider, which switches
        /// between tiles and a list.
        view_button_size: f32 = 20.0,
        /// The size of that button's icon.
        view_icon_size: f32 = 14.0,
        /// The tile size slider's width.
        zoom_slider_width: f32 = 120.0,
        /// The tile size slider's height.
        zoom_slider_height: f32 = 18.0,
        /// The space at the tiles' left and right.
        grid_side_padding: i8 = 10,
        /// The space above and below the tiles.
        grid_top_padding: i8 = 8,
        /// The space above a tile's icon and below its name.
        tile_vertical_padding: f32 = 6.0,
        /// The space beside a tile's name.
        tile_side_padding: f32 = 4.0,
        /// The space between a tile's icon and its name.
        tile_label_gap: f32 = 4.0,
        /// The height of one line of a tile's name.
        tile_label_line_height: f32 = 14.0,
        /// The share of a tile's width its icon takes.
        tile_icon_ratio: f32 = 0.6,
        /// A tile's corner radius.
        tile_corner_radius: f32 = 4.0,
        /// The height of a row of the list view.
        list_row_height: f32 = 24.0,
        /// The space at both ends of a list row.
        list_row_side_padding: f32 = 6.0,
        /// The side of a list row's preview or icon.
        list_icon_size: f32 = 18.0,
        /// The space between a list row's icon and its name.
        list_part_gap: f32 = 8.0,
        /// The height of the strip that names the folder a dropped file goes
        /// into.
        drop_strip_height: f32 = 28.0,
        /// The drop strip's corner radius.
        drop_strip_corner_radius: f32 = 4.0,
        /// The drop strip's text size.
        drop_strip_text_size: f32 = 11.0,
        /// The space around the drop strip.
        drop_strip_margin: f32 = 6.0,
    }
}

token_group! {
    /// The Inspector tab's vector rows, actions and settings rows.
    InspectorMetrics, InspectorMetricsOverrides, "editor.inspector" {
        /// The width of one value field in a vector row.
        vector_field_width: f32 = 58.0,
        /// The width of the axis tab inside a vector component's field.
        axis_tab_width: f32 = 16.0,
        /// The space between the axis tab and the number.
        axis_tab_gap: f32 = 6.0,
        /// The narrowest one slot of a vector row gets beside its label.
        vector_slot_min_width: f32 = 46.0,
        /// How far a vector row that wraps onto its own line is indented.
        vector_own_line_indent: f32 = 12.0,
        /// The space between two slots of a vector row.
        vector_slot_gap: f32 = 4.0,
        /// The height of the button that links a vector's components, and its
        /// width before `link_button_extra_right_padding`.
        link_button_size: f32 = 18.0,
        /// The space that button has to the right of its icon beyond the space
        /// on the left.
        link_button_extra_right_padding: f32 = 2.0,
        /// The side of the lock icon on that button.
        link_icon_size: f32 = 13.0,
        /// The space between the label's text and that button.
        link_button_gap: f32 = 4.0,
        /// The side of a header action button.
        action_size: f32 = 16.0,
        /// How far a nested settings row is indented.
        settings_row_indent: f32 = 12.0,
        /// The width of a list element's remove button.
        list_remove_width: f32 = 22.0,
        /// The space above a `[Header]` decorator's title.
        header_gap_above: f32 = 6.0,
        /// The space below a `[Header]` decorator's title.
        header_gap_below: f32 = 2.0,
        /// The size of the Add Component button.
        add_button_size: [f32; 2] = [28.0, 28.0],
        /// The narrowest the Add Component popup gets.
        add_popup_min_width: f32 = 220.0,
        /// The tallest the Add Component popup's list grows before it scrolls.
        add_popup_max_height: f32 = 260.0,
        /// The space under a component that has no editable fields.
        read_only_gap: f32 = 4.0,
        /// The space after each component's section.
        component_gap: f32 = 6.0,
    }
}

token_group! {
    /// The Inspector's top header: the subject's icon, its name and the line
    /// under it.
    InspectorHeaderMetrics, InspectorHeaderMetricsOverrides, "editor.inspector_header" {
        /// The side of the icon.
        icon_size: f32 = 22.0,
        /// The space between the icon, the text and the buttons.
        part_gap: f32 = 10.0,
        /// The space at the left and right of the header.
        side_padding: f32 = 2.0,
        /// The space above the header's content.
        top_padding: f32 = 2.0,
        /// The space below the header's content.
        bottom_padding: f32 = 8.0,
        /// The height of the name's line.
        name_line_height: f32 = 18.0,
        /// The height of the second line.
        second_line_height: f32 = 15.0,
        /// The second line's text size.
        second_line_text_size: f32 = 11.0,
        /// The space between the two lines.
        line_gap: f32 = 1.0,
    }
}

token_group! {
    /// The Console tab.
    ConsoleMetrics, ConsoleMetricsOverrides, "editor.console" {
        /// The search field's width.
        search_width: f32 = 180.0,
        /// The space after the widest row when rows do not wrap.
        unwrapped_margin: f32 = 16.0,
        /// The text size a row is laid out in when the theme defines no
        /// `monospace` style.
        fallback_text_size: f32 = 12.0,
    }
}

token_group! {
    /// The editor UI debugger's tab and its pick overlay.
    UiDebuggerMetrics, UiDebuggerMetricsOverrides, "editor.ui_debugger" {
        /// The space between the tab's blocks.
        block_gap: f32 = 8.0,
        /// The space between the tab's edge and its texts and buttons.
        side_padding: f32 = 6.0,
        /// The space between the tab's buttons and the hint under them.
        hint_gap: f32 = 7.0,
        /// The height of the row that names the pinned element.
        title_height: f32 = 30.0,
        /// The space above a section's first row.
        body_padding: f32 = 4.0,
        /// The space before an entry's first column.
        entry_left_padding: f32 = 12.0,
        /// The space after an entry's last column.
        entry_right_padding: f32 = 16.0,
        /// The width of an entry's role column.
        role_column_width: f32 = 96.0,
        /// The width of an entry's helper column.
        helper_column_width: f32 = 104.0,
        /// The width of an entry's source column.
        source_column_width: f32 = 148.0,
        /// The space between two columns of an entry.
        column_gap: f32 = 8.0,
        /// The label column of the selected entry's details and of the style
        /// in effect.
        detail_label_width: f32 = 142.0,
        /// The side of the swatch before a colour.
        swatch_size: f32 = 14.0,
        /// The swatch's corner radius.
        swatch_corner_radius: f32 = 3.0,
        /// The space between the swatch and the colour's code.
        swatch_gap: f32 = 7.0,
        /// Where the pick overlay's hint starts, from the window's top-left
        /// corner.
        hint_offset: [f32; 2] = [12.0, 36.0],
        /// The pick overlay hint's text size.
        hint_text_size: f32 = 13.0,
    }
}

// =============================================================================
// The section
// =============================================================================

/// Declares [`EditorTokens`] and [`EditorTokensOverrides`] from the list of
/// groups, with the merge that applies each group's overrides.
macro_rules! editor_sections {
    ($( $(#[doc = $section_doc:literal])* $section:ident: $group:ident / $overrides:ident, )*) => {
        /// The `editor` section of a theme: every colour role and metric the
        /// editor paints with beyond the shared palette.
        #[derive(Clone, Copy, Debug, Default, PartialEq)]
        pub struct EditorTokens {
            $( $(#[doc = $section_doc])* pub $section: $group, )*
        }

        /// The `editor:` section of a `.theme` document. A group left out
        /// keeps every base value.
        #[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
        #[serde(default, deny_unknown_fields)]
        pub struct EditorTokensOverrides {
            $( $(#[doc = $section_doc])* pub $section: $overrides, )*
        }

        impl EditorTokens {
            /// Replaces every item `overrides` names, group by group.
            ///
            /// # Errors
            ///
            /// [`ThemeError::Item`] naming the first item the document gets
            /// wrong. Groups before it may already have changed, so the caller
            /// merges into a copy.
            pub fn merge_overrides(&mut self, overrides: &EditorTokensOverrides) -> Result<(), ThemeError> {
                $( self.$section.merge_overrides(&overrides.$section)?; )*
                Ok(())
            }
        }
    };
}

editor_sections! {
    /// The editor's own colour roles.
    palette: EditorPalette / EditorPaletteOverrides,
    /// The measures many widgets share.
    metrics: EditorMetrics / EditorMetricsOverrides,
    /// The icon sizes per role.
    icons: IconMetrics / IconMetricsOverrides,
    /// Value fields.
    field: FieldStyle / FieldStyleOverrides,
    /// Check boxes.
    check_box: CheckBoxStyle / CheckBoxStyleOverrides,
    /// Icon buttons.
    icon_button: IconButtonStyle / IconButtonStyleOverrides,
    /// Menu, dropdown and palette rows.
    menu_row: MenuRowStyle / MenuRowStyleOverrides,
    /// Tooltips.
    tooltip: TooltipMetrics / TooltipMetricsOverrides,
    /// Section headers.
    section: SectionMetrics / SectionMetricsOverrides,
    /// The Problems tab's rows.
    problems: ProblemsMetrics / ProblemsMetricsOverrides,
    /// The Project Settings tab.
    project_settings: ProjectSettingsMetrics / ProjectSettingsMetricsOverrides,
    /// The Systems tab.
    systems: SystemsMetrics / SystemsMetricsOverrides,
    /// Tags.
    tag: TagMetrics / TagMetricsOverrides,
    /// Switches.
    switch: SwitchMetrics / SwitchMetricsOverrides,
    /// The value slider.
    slider: SliderMetrics / SliderMetricsOverrides,
    /// The combo button.
    combo: ComboMetrics / ComboMetricsOverrides,
    /// The colour field.
    color_field: ColorFieldMetrics / ColorFieldMetricsOverrides,
    /// The reference field.
    reference_field: ReferenceFieldMetrics / ReferenceFieldMetricsOverrides,
    /// Panels floating over a viewport.
    floating_panel: FloatingPanelMetrics / FloatingPanelMetricsOverrides,
    /// The widgets gallery's cells.
    widgets_gallery: WidgetsGalleryMetrics / WidgetsGalleryMetricsOverrides,
    /// Placed command buttons.
    placed_command: PlacedCommandMetrics / PlacedCommandMetricsOverrides,
    /// The dock's tab strip.
    dock: DockMetrics / DockMetricsOverrides,
    /// A dock tab's title.
    panel_title: PanelTitleMetrics / PanelTitleMetricsOverrides,
    /// The menu bar.
    menu_bar: MenuBarMetrics / MenuBarMetricsOverrides,
    /// The caption strip.
    caption: CaptionMetrics / CaptionMetricsOverrides,
    /// The command palette.
    command_palette: CommandPaletteMetrics / CommandPaletteMetricsOverrides,
    /// The modal prompts.
    prompts: PromptMetrics / PromptMetricsOverrides,
    /// The toast cards.
    toasts: ToastMetrics / ToastMetricsOverrides,
    /// The startup splash.
    splash: SplashMetrics / SplashMetricsOverrides,
    /// The viewport toolbar.
    toolbar: ToolbarMetrics / ToolbarMetricsOverrides,
    /// The navigation gizmo.
    navigation: NavigationMetrics / NavigationMetricsOverrides,
    /// A view's own marks.
    scene: SceneMetrics / SceneMetricsOverrides,
    /// The Assets tab.
    assets: AssetsMetrics / AssetsMetricsOverrides,
    /// The Inspector tab.
    inspector: InspectorMetrics / InspectorMetricsOverrides,
    /// The Inspector's top header.
    inspector_header: InspectorHeaderMetrics / InspectorHeaderMetricsOverrides,
    /// The Console tab.
    console: ConsoleMetrics / ConsoleMetricsOverrides,
    /// The editor UI debugger.
    ui_debugger: UiDebuggerMetrics / UiDebuggerMetricsOverrides,
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_override_replaces_only_the_items_it_names() {
        let mut tokens = EditorTokens::default();
        let overrides: EditorTokensOverrides =
            serde_json::from_value(serde_json::json!({"metrics": {"row_height": 30.0}})).unwrap();
        tokens.merge_overrides(&overrides).unwrap();
        assert_eq!(tokens.metrics.row_height, 30.0);
        assert_eq!(
            tokens.metrics.row_label_gap,
            EditorMetrics::default().row_label_gap
        );
        assert_eq!(tokens.toolbar, ToolbarMetrics::default());
    }

    #[test]
    fn a_refused_item_is_named_by_its_dotted_path() {
        let mut tokens = EditorTokens::default();
        let overrides: EditorTokensOverrides =
            serde_json::from_value(serde_json::json!({"toolbar": {"item_height": -1.0}})).unwrap();
        let error = tokens.merge_overrides(&overrides).unwrap_err().to_string();
        assert!(error.contains("editor.toolbar.item_height"), "{error}");
    }

    #[test]
    fn a_colour_item_parses_or_is_refused_by_path() {
        let mut tokens = EditorTokens::default();
        let overrides: EditorTokensOverrides =
            serde_json::from_value(serde_json::json!({"palette": {"control_hover": "#34343a"}}))
                .unwrap();
        tokens.merge_overrides(&overrides).unwrap();
        assert_eq!(tokens.palette.control_hover, Rgba::rgb(52, 52, 58));
        let refused: EditorTokensOverrides =
            serde_json::from_value(serde_json::json!({"palette": {"well_hover": "red"}})).unwrap();
        let error = tokens.merge_overrides(&refused).unwrap_err().to_string();
        assert!(error.contains("editor.palette.well_hover"), "{error}");
    }

    #[test]
    fn a_pair_item_checks_each_half() {
        let mut tokens = EditorTokens::default();
        let overrides: EditorTokensOverrides = serde_json::from_value(
            serde_json::json!({"scene": {"drag_label_padding": [4.0, -2.0]}}),
        )
        .unwrap();
        let error = tokens.merge_overrides(&overrides).unwrap_err().to_string();
        assert!(
            error.contains("editor.scene.drag_label_padding[1]"),
            "{error}"
        );
    }

    #[test]
    fn an_unknown_item_in_a_group_is_refused() {
        let parsed: Result<EditorTokensOverrides, _> =
            serde_json::from_value(serde_json::json!({"toolbar": {"item_hieght": 20.0}}));
        let error = parsed.unwrap_err().to_string();
        assert!(error.contains("item_hieght"), "{error}");
    }
}
