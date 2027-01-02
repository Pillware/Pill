//! The editor's brand mark: the Pill logo - the capsule followed by the
//! lowercase wordmark - carried as a one-glyph font.
//!
//! # Responsibilities
//!
//! - [`LOGO_FONT_BYTES`], the vendored `PillLogo.ttf`, with the family name,
//!   font key and codepoint the shell draws its glyph by.
//! - [`append_font_definitions`]: the logo's font and its own family, added to
//!   the definitions [`crate::style::append_editor_fonts`] installs.
//! - The mark's proportions the bar lays the logo out by: [`MARK_ASPECT_RATIO`]
//!   and [`MARK_BASELINE_SHARE`].
//!
//! # Design
//!
//! egui reads no SVG, so the logo is carried the way the Phosphor icons are
//! ([`crate::icons`]): as a font. egui rasterizes a font's outlines at the
//! pixel size the frame asks for, so the logo stays sharp at every display
//! scale, takes the theme's text colour and needs no texture of its own. The
//! wordmark's baseline is the font's baseline, so a frame that draws the glyph
//! on the menu titles' baseline sets the two on one line.
//!
//! `devops/tools/generate_logo_font.py` builds the font from
//! `assets/pill_logo.svg` (the website's `pill_logo_white.svg`: a 403x210
//! viewBox, one white path of nine subpaths - the capsule's cap, its window
//! and its body, the p with its descender and counter, the i's stem and dot,
//! and the two l stems). The glyph's em is the logo's box: the ascender holds
//! the ink's top and the descender its bottom, each with a sixteenth of an em
//! of padding, and the advance holds the ink's width with the same padding at
//! both ends. That tool's output is deterministic, and the devops suite
//! compares the committed font against a fresh build, so the SVG stays the
//! source of the shape.

// Standard library
use std::sync::Arc;

// External crates
use egui::{FontData, FontDefinitions, FontFamily};

// =============================================================================
// Constants
// =============================================================================

/// The editor's name, and the title its main window opens with. An extension
/// that shows the editor inside another application uses it too, so the
/// person reads the same name in both.
pub const PILL_EDITOR_WINDOW_TITLE: &str = "Pill";

/// The logo font's key in egui's font data.
pub const LOGO_FONT_KEY: &str = "pill.logo";

/// The family the logo's glyph is drawn from. It holds the logo's font alone,
/// so no character the UI writes can draw the mark by accident.
pub const LOGO_FONT_FAMILY: &str = "pill.logo";

/// The codepoint the logo's glyph sits at: a private-use character no keyboard
/// writes, clear of the Phosphor range the icons occupy.
pub const LOGO_GLYPH: char = '\u{f000}';

/// The logo's font, as `devops/tools/generate_logo_font.py` wrote it.
pub const LOGO_FONT_BYTES: &[u8] = include_bytes!("../assets/PillLogo.ttf");

/// The logo box's width over its height: the font's advance over its em. The
/// bar derives the mark's width from its height with it.
pub const MARK_ASPECT_RATIO: f32 = 1856.0 / 1024.0;

/// The wordmark's baseline as a share of the logo box's height: the font's
/// ascender over its em. The bar places the box so this row meets the menu
/// titles' baseline.
pub const MARK_BASELINE_SHARE: f32 = 750.0 / 1024.0;

// =============================================================================
// Free Functions
// =============================================================================

/// Adds the logo's font and its family to `fonts`.
///
/// The family carries the logo's font alone: the logo has no fallback, so a
/// character the frame draws in it either is the mark or leaves nothing.
pub fn append_font_definitions(fonts: &mut FontDefinitions) {
    fonts.font_data.insert(
        LOGO_FONT_KEY.to_owned(),
        Arc::new(FontData::from_static(LOGO_FONT_BYTES)),
    );
    fonts.families.insert(
        FontFamily::Name(LOGO_FONT_FAMILY.into()),
        vec![LOGO_FONT_KEY.to_owned()],
    );
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use egui::FontFamily;
    use kurbo::{BezPath, PathEl, Point, Shape};
    use skrifa::instance::{LocationRef, Size};
    use skrifa::outline::{DrawSettings, OutlinePen};
    use skrifa::{FontRef, MetadataProvider};

    /// Collects a glyph's outline as a path, so its extent and area can be
    /// read back from the font's own coordinates.
    #[derive(Default)]
    struct OutlinePath(BezPath);

    impl OutlinePen for OutlinePath {
        fn move_to(&mut self, x: f32, y: f32) {
            self.0.move_to(Point::new(x.into(), y.into()));
        }

        fn line_to(&mut self, x: f32, y: f32) {
            self.0.line_to(Point::new(x.into(), y.into()));
        }

        fn quad_to(&mut self, control_x: f32, control_y: f32, x: f32, y: f32) {
            self.0.quad_to(
                Point::new(control_x.into(), control_y.into()),
                Point::new(x.into(), y.into()),
            );
        }

        fn curve_to(
            &mut self,
            first_x: f32,
            first_y: f32,
            second_x: f32,
            second_y: f32,
            x: f32,
            y: f32,
        ) {
            self.0.curve_to(
                Point::new(first_x.into(), first_y.into()),
                Point::new(second_x.into(), second_y.into()),
                Point::new(x.into(), y.into()),
            );
        }

        fn close(&mut self) {
            self.0.close_path();
        }
    }

    /// The logo's glyph, outlined at one unit per font unit.
    fn logo_outline() -> BezPath {
        let font = FontRef::new(LOGO_FONT_BYTES).expect("the logo font parses");
        let glyph_id = font
            .charmap()
            .map(LOGO_GLYPH)
            .expect("the font carries GLYPH");
        let glyph = font
            .outline_glyphs()
            .get(glyph_id)
            .expect("the glyph has an outline");
        let mut path = OutlinePath::default();
        glyph
            .draw(
                // One pixel per font unit: the outline comes back in the
                // font's own coordinates.
                DrawSettings::unhinted(Size::new(1024.0), LocationRef::default()),
                &mut path,
            )
            .expect("the glyph draws");
        path.0
    }

    #[test]
    fn the_font_carries_the_box_the_bar_lays_out() {
        let font = FontRef::new(LOGO_FONT_BYTES).expect("the logo font parses");
        let metrics = font.metrics(Size::unscaled(), LocationRef::default());
        assert_eq!(metrics.units_per_em, 1024);
        assert_eq!(metrics.ascent, 750.0);
        assert_eq!(metrics.descent, -274.0);
        let glyph_id = font
            .charmap()
            .map(LOGO_GLYPH)
            .expect("the font carries GLYPH");
        let advance = font
            .glyph_metrics(Size::unscaled(), LocationRef::default())
            .advance_width(glyph_id);
        assert_eq!(advance, Some(1856.0));
        assert!(
            (MARK_ASPECT_RATIO - advance.unwrap() / f32::from(metrics.units_per_em)).abs() < 0.0001
        );
        let baseline_share = metrics.ascent / (metrics.ascent - metrics.descent);
        assert!((MARK_BASELINE_SHARE - baseline_share).abs() < 0.0001);
    }

    #[test]
    fn the_glyph_holds_the_logo_box_with_a_margin_on_every_side() {
        let path = logo_outline();
        let bounds = path.bounding_box();
        assert!(
            (bounds.x0 - 66.0).abs() < 1.0,
            "ink starts at {}",
            bounds.x0
        );
        assert!(
            (bounds.x1 - 1790.0).abs() < 1.0,
            "ink ends at {}",
            bounds.x1
        );
        assert!(
            (bounds.y0 + 210.0).abs() < 1.0,
            "descender ends at {}",
            bounds.y0
        );
        assert!(
            (bounds.y1 - 686.0).abs() < 1.0,
            "ascender ends at {}",
            bounds.y1
        );
    }

    #[test]
    fn the_counters_are_holes_in_the_ink() {
        // The path's area with its counters cut out is a little under three
        // tenths of the box; a logo whose counters were wound the same way as
        // its outside edges would cover over a third of it.
        let path = logo_outline();
        let box_area = 1856.0 * 1024.0;
        let ink_share = path.area().abs() / box_area;
        assert!(
            (0.26..0.30).contains(&ink_share),
            "the glyph's ink covers {ink_share:.3} of its box"
        );
    }

    #[test]
    fn the_outline_keeps_every_subpath_of_the_svg() {
        let path = logo_outline();
        let mut subpath_count = 0;
        for path_element in path.elements() {
            if matches!(path_element, PathEl::MoveTo(_)) {
                subpath_count += 1;
            }
        }
        assert_eq!(subpath_count, 9, "the logo has nine subpaths");
    }

    #[test]
    fn the_definitions_register_the_logo_family_alone() {
        let mut fonts = FontDefinitions::default();
        append_font_definitions(&mut fonts);
        assert!(fonts.font_data.contains_key(LOGO_FONT_KEY));
        assert_eq!(
            fonts
                .families
                .get(&FontFamily::Name(LOGO_FONT_FAMILY.into())),
            Some(&vec![LOGO_FONT_KEY.to_owned()])
        );
    }
}
