//! The bitmap font the debug labels are drawn in. It holds one 5 by 7 pixel
//! glyph per character and is shared by every renderer.
//!
//! # Responsibilities
//!
//! - Hold the glyphs as readable pixel art ([`GLYPHS`]) and the size of one
//!   glyph cell ([`GLYPH_WIDTH`], [`GLYPH_HEIGHT`]).
//! - Turn a character into the pixel rows of its glyph ([`glyph_rows`]). The
//!   letter is read as uppercase, and a character the font does not have has no
//!   glyph.
//!
//! # Design
//!
//! Debug labels need to be readable, not pretty, and they must not depend on a
//! font file being found at runtime. So the glyphs live in the source. One
//! table serves both renderers. The GPU renderer builds a texture atlas from
//! it, and the software renderer draws the rows straight into the display's
//! framebuffer, so a label looks the same on either.
//!
//! A lowercase letter draws as its uppercase form.

// =============================================================================
// Constants
// =============================================================================

/// Glyph width in pixels.
pub const GLYPH_WIDTH: u32 = 5;

/// Glyph height in pixels.
pub const GLYPH_HEIGHT: u32 = 7;

/// How many pixel rows one glyph has.
pub const GLYPH_ROW_COUNT: usize = GLYPH_HEIGHT as usize;

/// The character to use for one the font does not have (`?`), which the table
/// holds.
pub const MISSING_GLYPH_CHARACTER: char = '?';

/// Every glyph the font has, as its character and its pixel art.
///
/// The pixel art is seven rows separated by `/`. Each row is five characters
/// wide, with `#` for a lit pixel and `.` for a blank one.
pub const GLYPHS: &[(char, &str)] = &[
    (' ', "...../...../...../...../...../...../....."),
    ('!', "..#../..#../..#../..#../..#../...../..#.."),
    ('"', ".#.#./.#.#./...../...../...../...../....."),
    ('#', ".#.#./.#.#./#####/.#.#./#####/.#.#./.#.#."),
    ('%', "##..#/##..#/...#./..#../.#.../#..##/#..##"),
    ('\'', "..#../..#../...../...../...../...../....."),
    ('(', "...#./..#../.#.../.#.../.#.../..#../...#."),
    (')', ".#.../..#../...#./...#./...#./..#../.#..."),
    ('*', "...../..#../#.#.#/.###./#.#.#/..#../....."),
    ('+', "...../..#../..#../#####/..#../..#../....."),
    (',', "...../...../...../...../.##../..#../.#..."),
    ('-', "...../...../...../#####/...../...../....."),
    ('.', "...../...../...../...../...../.##../.##.."),
    ('/', "...../....#/...#./..#../.#.../#..../....."),
    ('0', ".###./#...#/#..##/#.#.#/##..#/#...#/.###."),
    ('1', "..#../.##../..#../..#../..#../..#../.###."),
    ('2', ".###./#...#/....#/...#./..#../.#.../#####"),
    ('3', "#####/...#./..#../...#./....#/#...#/.###."),
    ('4', "...#./..##./.#.#./#..#./#####/...#./...#."),
    ('5', "#####/#..../####./....#/....#/#...#/.###."),
    ('6', "..##./.#.../#..../####./#...#/#...#/.###."),
    ('7', "#####/....#/...#./..#../.#.../.#.../.#..."),
    ('8', ".###./#...#/#...#/.###./#...#/#...#/.###."),
    ('9', ".###./#...#/#...#/.####/....#/...#./.##.."),
    (':', "...../.##../.##../...../.##../.##../....."),
    (';', "...../.##../.##../...../.##../..#../.#..."),
    ('<', "...#./..#../.#.../#..../.#.../..#../...#."),
    ('=', "...../...../#####/...../#####/...../....."),
    ('>', ".#.../..#../...#./....#/...#./..#../.#..."),
    ('?', ".###./#...#/....#/...#./..#../...../..#.."),
    ('A', ".###./#...#/#...#/#####/#...#/#...#/#...#"),
    ('B', "####./#...#/#...#/####./#...#/#...#/####."),
    ('C', ".###./#...#/#..../#..../#..../#...#/.###."),
    ('D', "####./#...#/#...#/#...#/#...#/#...#/####."),
    ('E', "#####/#..../#..../####./#..../#..../#####"),
    ('F', "#####/#..../#..../####./#..../#..../#...."),
    ('G', ".###./#...#/#..../#.###/#...#/#...#/.####"),
    ('H', "#...#/#...#/#...#/#####/#...#/#...#/#...#"),
    ('I', ".###./..#../..#../..#../..#../..#../.###."),
    ('J', "..###/...#./...#./...#./...#./#..#./.##.."),
    ('K', "#...#/#..#./#.#../##.../#.#../#..#./#...#"),
    ('L', "#..../#..../#..../#..../#..../#..../#####"),
    ('M', "#...#/##.##/#.#.#/#.#.#/#...#/#...#/#...#"),
    ('N', "#...#/#...#/##..#/#.#.#/#..##/#...#/#...#"),
    ('O', ".###./#...#/#...#/#...#/#...#/#...#/.###."),
    ('P', "####./#...#/#...#/####./#..../#..../#...."),
    ('Q', ".###./#...#/#...#/#...#/#.#.#/#..#./.##.#"),
    ('R', "####./#...#/#...#/####./#.#../#..#./#...#"),
    ('S', ".####/#..../#..../.###./....#/....#/####."),
    ('T', "#####/..#../..#../..#../..#../..#../..#.."),
    ('U', "#...#/#...#/#...#/#...#/#...#/#...#/.###."),
    ('V', "#...#/#...#/#...#/#...#/#...#/.#.#./..#.."),
    ('W', "#...#/#...#/#...#/#.#.#/#.#.#/#.#.#/.#.#."),
    ('X', "#...#/#...#/.#.#./..#../.#.#./#...#/#...#"),
    ('Y', "#...#/#...#/.#.#./..#../..#../..#../..#.."),
    ('Z', "#####/....#/...#./..#../.#.../#..../#####"),
    ('[', ".###./.#.../.#.../.#.../.#.../.#.../.###."),
    ('\\', "...../#..../.#.../..#../...#./....#/....."),
    (']', ".###./...#./...#./...#./...#./...#./.###."),
    ('_', "...../...../...../...../...../...../#####"),
    ('|', "..#../..#../..#../..#../..#../..#../..#.."),
];

// =============================================================================
// Free Functions
// =============================================================================

/// Returns the pixel rows of `character`'s glyph, the top row first, or `None`
/// when the font has no glyph for it.
///
/// A lowercase letter uses its uppercase glyph. One row holds five pixels in
/// its low bits, with the leftmost pixel in bit 4.
pub fn glyph_rows(character: char) -> Option<[u8; GLYPH_ROW_COUNT]> {
    let uppercase_character = character.to_ascii_uppercase();
    let (_, pixel_art) = GLYPHS
        .iter()
        .find(|(candidate_character, _)| *candidate_character == uppercase_character)?;
    let mut pixel_rows = [0_u8; GLYPH_ROW_COUNT];
    for (row, pixels) in pixel_art.split('/').enumerate() {
        for (column, pixel) in pixels.chars().enumerate() {
            if pixel == '#' {
                pixel_rows[row] |= 1 << (GLYPH_WIDTH as usize - 1 - column);
            }
        }
    }
    Some(pixel_rows)
}
