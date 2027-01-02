//! Unit tests for the icon sheet: its layout, its three layers and its
//! stability.
//!
//! # Responsibilities
//!
//! - Prove every icon has its own cell and the cells tile the sheet.
//! - Prove each icon puts ink in the fill and the line layer inside its own
//!   cell only.
//! - Prove the shadow layer covers more than the line art and is strong under a
//!   solid mark.
//! - Prove two rasterizations of the same faces give the same image, and that
//!   the revision does not move.

// Current crate
use super::*;

/// The sheet, built once for the whole module: rasterizing it is the slowest
/// thing these tests do.
fn shared_sheet() -> &'static IconSheet {
    static SHEET: std::sync::OnceLock<IconSheet> = std::sync::OnceLock::new();
    SHEET.get_or_init(|| rasterize().expect("the vendored faces load"))
}

/// How many texels of one cell carry ink in a channel.
fn count_inked_texels(sheet: &IconSheet, icon: Icon, channel_index: usize) -> usize {
    let cell = sheet.cell(icon);
    let origin_x = cell.column * SHEET_CELL_PIXELS;
    let origin_y = cell.row * SHEET_CELL_PIXELS;
    let mut inked_texel_count = 0;
    for row in 0..SHEET_CELL_PIXELS {
        for column in 0..SHEET_CELL_PIXELS {
            if sheet.pixel(origin_x + column, origin_y + row)[channel_index] > 0 {
                inked_texel_count += 1;
            }
        }
    }
    inked_texel_count
}

#[test]
fn every_icon_has_its_own_cell() {
    let sheet = shared_sheet();
    let row_count = Icon::ALL.len().div_ceil(SHEET_COLUMNS as usize) as u32;
    assert_eq!(sheet.width(), SHEET_COLUMNS * SHEET_CELL_PIXELS);
    assert_eq!(sheet.height(), row_count * SHEET_CELL_PIXELS);
    let mut seen_cells = std::collections::HashSet::new();
    for icon in Icon::ALL {
        let cell = sheet.cell(icon);
        assert!(
            seen_cells.insert((cell.column, cell.row)),
            "{} shares a cell with another icon",
            icon.name()
        );
    }
    assert_eq!(seen_cells.len(), Icon::ALL.len());
}

#[test]
fn an_icons_cell_rectangle_is_inside_the_sheet() {
    let sheet = shared_sheet();
    for icon in Icon::ALL {
        let [left, top, right, bottom] = sheet.compute_cell_texture_coordinates(icon);
        assert!((0.0..1.0).contains(&left), "{} left", icon.name());
        assert!((0.0..1.0).contains(&top), "{} top", icon.name());
        assert!(right <= 1.0, "{} right", icon.name());
        assert!(bottom <= 1.0, "{} bottom", icon.name());
        // One cell wide, in texture coordinates.
        let cell_fraction = SHEET_CELL_PIXELS as f32 / sheet.width() as f32;
        assert!((right - left - cell_fraction).abs() < 1e-6);
    }
}

#[test]
fn every_icon_draws_both_layers_in_its_own_cell() {
    let sheet = shared_sheet();
    for icon in Icon::ALL {
        assert!(
            count_inked_texels(sheet, icon, 0) > 8,
            "{} put no fill ink in its cell",
            icon.name()
        );
        assert!(
            count_inked_texels(sheet, icon, 1) > 8,
            "{} put no line ink in its cell",
            icon.name()
        );
    }
}

#[test]
fn a_cell_keeps_its_mark_to_itself() {
    let sheet = shared_sheet();
    // The mark's own layers stay inside the cell's margin, so two icons never
    // touch. The shadow may reach the cell's edge - it is clipped there - which
    // is why only the fill and the line art are checked.
    for icon in Icon::ALL {
        let cell = sheet.cell(icon);
        let origin_x = cell.column * SHEET_CELL_PIXELS;
        let origin_y = cell.row * SHEET_CELL_PIXELS;
        for step in 0..SHEET_CELL_PIXELS {
            let left_pixel = sheet.pixel(origin_x, origin_y + step);
            let right_pixel = sheet.pixel(origin_x + SHEET_CELL_PIXELS - 1, origin_y + step);
            let top_pixel = sheet.pixel(origin_x + step, origin_y);
            let bottom_pixel = sheet.pixel(origin_x + step, origin_y + SHEET_CELL_PIXELS - 1);
            for pixel in [left_pixel, right_pixel, top_pixel, bottom_pixel] {
                assert_eq!(
                    [pixel[0], pixel[1]],
                    [0, 0],
                    "{} reached its cell's edge",
                    icon.name()
                );
            }
        }
    }
}

#[test]
fn the_shadow_layer_reaches_past_the_mark() {
    let sheet = shared_sheet();
    let icon = Icon::GridFour;
    let line_texel_count = count_inked_texels(sheet, icon, 1);
    let shadow_texel_count = count_inked_texels(sheet, icon, 2);
    assert!(
        shadow_texel_count > line_texel_count,
        "the shadow ({shadow_texel_count}) should cover more than the line art ({line_texel_count})"
    );
}

#[test]
fn an_icon_that_draws_solid_ink_has_a_solid_shadow_under_it() {
    let sheet = shared_sheet();
    let icon = Icon::Circle;
    let cell = sheet.cell(icon);
    let origin_x = cell.column * SHEET_CELL_PIXELS;
    let origin_y = cell.row * SHEET_CELL_PIXELS;
    let mut strongest_shadow = 0u8;
    for row in 0..SHEET_CELL_PIXELS {
        for column in 0..SHEET_CELL_PIXELS {
            strongest_shadow =
                strongest_shadow.max(sheet.pixel(origin_x + column, origin_y + row)[2]);
        }
    }
    assert!(
        strongest_shadow > 90,
        "the shadow never reached its strength: {strongest_shadow}"
    );
}

#[test]
fn rasterizing_twice_gives_the_same_image() {
    let first_sheet = rasterize().expect("the vendored faces load");
    let second_sheet = rasterize().expect("the vendored faces load");
    assert_eq!(first_sheet.width(), second_sheet.width());
    assert_eq!(first_sheet.height(), second_sheet.height());
    assert_eq!(first_sheet.pixels(), second_sheet.pixels());
    assert_eq!(first_sheet.revision(), second_sheet.revision());
}

#[test]
fn the_sheet_keeps_its_revision() {
    assert_eq!(shared_sheet().revision(), SHEET_REVISION);
}

#[test]
fn a_point_outside_the_image_is_transparent() {
    let sheet = shared_sheet();
    assert_eq!(sheet.pixel(sheet.width(), 0), [0, 0, 0, 0]);
    assert_eq!(sheet.pixel(0, sheet.height()), [0, 0, 0, 0]);
}

#[test]
fn the_pixel_block_is_shared_rather_than_copied() {
    let sheet = shared_sheet();
    assert_eq!(sheet.shared_pixels().len(), sheet.pixels().len());
    assert!(Arc::ptr_eq(&sheet.shared_pixels(), &sheet.shared_pixels()));
}

#[test]
fn every_icon_index_is_its_place_in_the_list() {
    for (index, icon) in Icon::ALL.iter().enumerate() {
        assert_eq!(icon.index(), index, "{} has the wrong index", icon.name());
    }
}
