//! The tag: a short state word in a fully rounded pill, such as `Play` beside
//! a system or `Restart` beside an editor setting.
//!
//! # Responsibilities
//!
//! - [`Tag`]: the widget, a word with an optional small icon before it, or the
//!   icon alone.
//! - [`TagLook`]: which pair of colours it takes.
//! - [`add_tag`]: adds a tag and records it for the editor UI debugger.
//!
//! # Design
//!
//! A tag only shows a state and takes no clicks, so the row it sits in keeps
//! its own click area. Its size comes from [`Tag::measure_size`], which a row
//! that reserves the space first calls before it lays its text out.

// External crates
use egui::{Color32, FontId, Pos2, Rect, Response, Sense, Ui, Vec2, Widget};

// Current crate
use crate::icons::{paint_duotone, Icon};
use crate::preview::{apply_preview_state, PreviewState};
use crate::style;
use crate::tooltip;
use crate::ui_debugger::{record_element, ElementRole, HelperOrigin};

// =============================================================================
// Types
// =============================================================================

/// The colours a tag takes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TagLook {
    /// Grey: a plain fact or a count.
    #[default]
    Neutral,
    /// Blue: something that happens only while the game plays.
    Play,
    /// Yellow: something to look at.
    Warning,
}

impl TagLook {
    /// The pill's fill and the colour of its word and icon, in that order.
    pub fn select_colors(self) -> (Color32, Color32) {
        match self {
            Self::Neutral => (style::tag_neutral_fill(), style::text()),
            Self::Play => (style::tag_play_fill(), style::axis_z_text()),
            Self::Warning => (style::tag_warn_fill(), style::warning()),
        }
    }
}

/// A short word, an icon or both in a rounded pill.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tag<'a> {
    /// The word the pill shows, as written. The editor UI debugger names the
    /// tag by it even when the pill shows its icon alone.
    label: &'a str,
    /// Whether the pill shows its icon without the word.
    is_icon_only: bool,
    /// The small icon before the word.
    icon: Option<Icon>,
    /// The text shown while the pointer rests on the pill.
    tooltip: Option<&'a str>,
    /// The pill's colours.
    look: TagLook,
    /// A fixed preview state the widgets gallery draws the tag in instead of
    /// the pointer's state.
    preview_state: Option<PreviewState>,
}

impl<'a> Tag<'a> {
    /// Creates a grey tag that shows `label` and no icon.
    pub fn new(label: &'a str) -> Self {
        Self {
            label,
            is_icon_only: false,
            icon: None,
            tooltip: None,
            look: TagLook::Neutral,
            preview_state: None,
        }
    }

    /// Draws the tag in the fixed preview `preview_state` instead of from
    /// the pointer. A tag takes no pointer input, so every state keeps its
    /// look.
    pub fn with_preview_state(mut self, preview_state: PreviewState) -> Self {
        self.preview_state = Some(preview_state);
        self
    }

    /// Creates a grey tag that shows `icon` alone. `label` is the word the
    /// editor UI debugger names it by.
    pub fn from_icon(icon: Icon, label: &'a str) -> Self {
        Self {
            is_icon_only: true,
            icon: Some(icon),
            ..Self::new(label)
        }
    }

    /// Shows `tooltip` while the pointer rests on the tag.
    pub fn with_tooltip(mut self, tooltip: &'a str) -> Self {
        self.tooltip = Some(tooltip);
        self
    }

    /// The text shown while the pointer rests on the tag, when it has one.
    pub fn tooltip(&self) -> Option<&'a str> {
        self.tooltip
    }

    /// Puts `icon` before the word.
    pub fn with_icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Gives the tag the colours of `look`.
    pub fn with_look(mut self, look: TagLook) -> Self {
        self.look = look;
        self
    }

    /// The size the tag takes in `ui`, in points.
    pub fn measure_size(&self, ui: &Ui) -> Vec2 {
        let editor_tokens = style::editor_tokens();
        let tag_metrics = editor_tokens.tag;
        if self.is_icon_only {
            return Vec2::new(
                tag_metrics.icon_side_padding * 2.0 + editor_tokens.icons.tag,
                tag_metrics.height,
            );
        }
        let label_width = self.build_label_galley(ui).size().x;
        Vec2::new(
            self.measure_label_offset() + label_width + tag_metrics.side_padding,
            tag_metrics.height,
        )
    }

    /// The distance from the pill's left edge to the word: the padding, and the
    /// icon with its gap when there is one.
    fn measure_label_offset(&self) -> f32 {
        let editor_tokens = style::editor_tokens();
        let tag_metrics = editor_tokens.tag;
        match self.icon {
            Some(_) => {
                tag_metrics.icon_side_padding + editor_tokens.icons.tag + tag_metrics.icon_gap
            }
            None => tag_metrics.side_padding,
        }
    }

    /// Lays the word out in the tag's text size and colour.
    fn build_label_galley(&self, ui: &Ui) -> std::sync::Arc<egui::Galley> {
        let (_, text_color) = self.look.select_colors();
        ui.painter().layout_no_wrap(
            self.label.to_owned(),
            FontId::proportional(style::editor_tokens().tag.text_size),
            text_color,
        )
    }
}

impl Widget for Tag<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        let icon_size = style::editor_tokens().icons.tag;
        let (fill_color, text_color) = self.look.select_colors();
        let (tag_rect, mut response) =
            ui.allocate_exact_size(self.measure_size(ui), Sense::hover());
        if let Some(preview_state) = self.preview_state {
            apply_preview_state(&mut response, preview_state);
        }
        ui.painter()
            .rect_filled(tag_rect, tag_rect.height() / 2.0, fill_color);
        if let Some(icon) = self.icon {
            let icon_left = tag_rect.left() + style::editor_tokens().tag.icon_side_padding;
            let icon_rect = Rect::from_min_size(
                Pos2::new(icon_left, tag_rect.center().y - icon_size / 2.0),
                Vec2::splat(icon_size),
            );
            paint_duotone(ui.painter(), icon_rect, icon, text_color);
        }
        if self.is_icon_only {
            return response;
        }
        let label_galley = self.build_label_galley(ui);
        let label_position = Pos2::new(
            tag_rect.left() + self.measure_label_offset(),
            tag_rect.center().y - label_galley.size().y / 2.0,
        );
        ui.painter()
            .galley(label_position, label_galley, text_color);
        response
    }
}

// =============================================================================
// Free Functions
// =============================================================================

/// Adds `tag` to `ui` and records it for the editor UI debugger under its
/// word. The tag shows its tooltip, unless a later widget covers it.
#[track_caller]
pub fn add_tag(ui: &mut Ui, tag: Tag<'_>) -> Response {
    let response = ui.add(tag);
    record_element(
        ElementRole::Tag,
        Some(tag.label),
        response.rect,
        std::panic::Location::caller(),
        HelperOrigin::new("add_tag", file!(), line!()),
    );
    match tag.tooltip {
        Some(tooltip_text) => tooltip::on_hover_text(response, tooltip_text),
        None => response,
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, RawInput};

    /// Runs `check` inside one egui pass in the editor's style.
    fn run_in_pass(mut check: impl FnMut(&mut Ui)) {
        let egui_context = Context::default();
        style::apply_current_theme(&egui_context);
        let mut pass_output = egui_context.run_ui(RawInput::default(), |ui| check(ui));
        // Nothing paints here, so the font atlas has no texture to reach.
        pass_output.textures_delta.clear();
    }

    /// The icon adds its size and gap, and the padding before it is smaller
    /// than the padding before a word.
    #[test]
    fn an_icon_widens_the_pill() {
        run_in_pass(|ui| {
            let plain_size = Tag::new("Play").measure_size(ui);
            let icon_size = Tag::new("Play").with_icon(Icon::Play).measure_size(ui);
            assert_eq!(plain_size.y, 18.0);
            assert_eq!(icon_size.y, 18.0);
            // 6 + 8 + 4 before the word instead of 8.
            assert_eq!(icon_size.x - plain_size.x, 10.0);
            assert_eq!(ui.add(Tag::new("Play")).rect.size(), plain_size);
        });
    }

    /// An icon-only pill is as wide as its icon and the two equal paddings,
    /// whatever its word is.
    #[test]
    fn an_icon_only_tag_takes_no_room_for_its_word() {
        run_in_pass(|ui| {
            let play_tag = Tag::from_icon(Icon::Play, "Play");
            // 6 + 8 + 6.
            assert_eq!(play_tag.measure_size(ui), Vec2::new(20.0, 18.0));
            assert_eq!(ui.add(play_tag).rect.size(), Vec2::new(20.0, 18.0));
        });
    }

    #[test]
    fn each_look_has_its_own_colors() {
        assert_eq!(
            TagLook::Neutral.select_colors(),
            (style::tag_neutral_fill(), style::text())
        );
        assert_eq!(
            TagLook::Play.select_colors(),
            (style::tag_play_fill(), style::axis_z_text())
        );
        assert_eq!(
            TagLook::Warning.select_colors(),
            (style::tag_warn_fill(), style::warning())
        );
    }

    /// A tag takes no pointer input: a hovered preview flags the response the
    /// way a hover does and paints the same colours as idle.
    #[test]
    fn a_hovered_preview_paints_the_idle_look() {
        let egui_context = Context::default();
        style::apply_current_theme(&egui_context);
        let mut responses = Vec::new();
        let mut frame_output = egui_context.run_ui(RawInput::default(), |ui| {
            for preview_state in [PreviewState::Idle, PreviewState::Hovered] {
                let tag = Tag::new("Play")
                    .with_look(TagLook::Play)
                    .with_preview_state(preview_state);
                responses.push((preview_state, ui.add(tag)));
            }
        });
        frame_output.textures_delta.clear();
        let idle_fill = frame_output
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Rect(rect_shape) if rect_shape.rect == responses[0].1.rect => {
                    Some(rect_shape.fill)
                }
                _ => None,
            })
            .expect("the idle tag painted its pill");
        let hovered_fill = frame_output
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Rect(rect_shape) if rect_shape.rect == responses[1].1.rect => {
                    Some(rect_shape.fill)
                }
                _ => None,
            })
            .expect("the hovered tag painted its pill");
        assert_eq!(idle_fill, hovered_fill);
        assert!(!responses[0].1.hovered());
        assert!(responses[1].1.hovered());
    }
}
