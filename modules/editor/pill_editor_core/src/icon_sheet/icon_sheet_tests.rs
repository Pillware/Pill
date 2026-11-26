//! Unit tests for the icon sheet: its layout, its three layers and its
//! stability.
//!
//! # Responsibilities
//!
//! - Prove every icon has its own cell and the cells tile the sheet.
//! - Prove each icon puts ink in the fill and the line layer inside its own
//!   cell only.
//! - Prove the shadow layer has ink where the mark does and reaches past it.
//! - Prove two rasterizations of the same faces give the same image, and that
//!   the revision does not move.

// Current crate
use super::*;

/// The sheet, built once for the whole module: rasterizing it is the slowest
/// thing these tests do.
fn sheet() -> &'static IconSheet {
    static SHEET: std::sync::OnceLock<IconSheet> = std::sync::OnceLock::new();
    SHEET.get_or_init(|| rasterize().expect("the vendored faces load"))
}

/// How many texels of one cell carry ink in a channel.
fn ink(sheet: &IconSheet, icon: Icon, channel: usize) -> usize {
    let cell = sheet.cell(icon);
    let origin_x = cell.column * SHEET_CELL_PIXELS;
    let origin_y = cell.row * SHEET_CELL_PIXELS;
    let mut count = 0;
    for row in 0..SHEET_CELL_PIXELS {
        for column in 0..SHEET_CELL_PIXELS {
            if sheet.pixel(origin_x + column, origin_y + row)[channel] > 0 {
                count += 1;
            }
        }
    }
    count
}

#[test]
fn every_icon_has_its_own_cell() {
    let sheet = sheet();
    let rows = Icon::ALL.len().div_ceil(SHEET_COLUMNS as usize) as u32;
    assert_eq!(sheet.width(), SHEET_COLUMNS * SHEET_CELL_PIXELS);
    assert_eq!(sheet.height(), rows * SHEET_CELL_PIXELS);
    let mut seen = std::collections::HashSet::new();
    for icon in Icon::ALL {
        let cell = sheet.cell(icon);
        assert!(
            seen.insert((cell.column, cell.row)),
            "{} shares a cell with another icon",
            icon.name()
        );
    }
    assert_eq!(seen.len(), Icon::ALL.len());
}

#[test]
fn an_icons_cell_rectangle_is_inside_the_sheet() {
    let sheet = sheet();
    for icon in Icon::ALL {
        let [left, top, right, bottom] = sheet.uv(icon);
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
    let sheet = sheet();
    for icon in Icon::ALL {
        assert!(
            ink(sheet, icon, 0) > 8,
            "{} put no fill ink in its cell",
            icon.name()
        );
        assert!(
            ink(sheet, icon, 1) > 8,
            "{} put no line ink in its cell",
            icon.name()
        );
    }
}

#[test]
fn a_cell_keeps_its_mark_to_itself() {
    let sheet = sheet();
    // The mark's own layers stay inside the cell's margin, so two icons never
    // touch. The shadow may reach the cell's edge - it is clipped there - which
    // is why only the fill and the line art are checked.
    for icon in Icon::ALL {
        let cell = sheet.cell(icon);
        let origin_x = cell.column * SHEET_CELL_PIXELS;
        let origin_y = cell.row * SHEET_CELL_PIXELS;
        for step in 0..SHEET_CELL_PIXELS {
            let left = sheet.pixel(origin_x, origin_y + step);
            let right = sheet.pixel(origin_x + SHEET_CELL_PIXELS - 1, origin_y + step);
            let top = sheet.pixel(origin_x + step, origin_y);
            let bottom = sheet.pixel(origin_x + step, origin_y + SHEET_CELL_PIXELS - 1);
            for pixel in [left, right, top, bottom] {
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
    let sheet = sheet();
    let icon = Icon::GridFour;
    let line = ink(sheet, icon, 1);
    let shadow = ink(sheet, icon, 2);
    assert!(
        shadow > line,
        "the shadow ({shadow}) should cover more than the line art ({line})"
    );
}

#[test]
fn an_icon_that_draws_solid_ink_has_a_solid_shadow_under_it() {
    let sheet = sheet();
    let icon = Icon::Circle;
    let cell = sheet.cell(icon);
    let origin_x = cell.column * SHEET_CELL_PIXELS;
    let origin_y = cell.row * SHEET_CELL_PIXELS;
    let mut strongest = 0u8;
    for row in 0..SHEET_CELL_PIXELS {
        for column in 0..SHEET_CELL_PIXELS {
            strongest = strongest.max(sheet.pixel(origin_x + column, origin_y + row)[2]);
        }
    }
    assert!(
        strongest > 90,
        "the shadow never reached its strength: {strongest}"
    );
}

#[test]
fn rasterizing_twice_gives_the_same_image() {
    let first = rasterize().expect("the vendored faces load");
    let second = rasterize().expect("the vendored faces load");
    assert_eq!(first.width(), second.width());
    assert_eq!(first.height(), second.height());
    assert_eq!(first.pixels(), second.pixels());
    assert_eq!(first.revision(), second.revision());
}

#[test]
fn the_sheet_keeps_its_revision() {
    assert_eq!(sheet().revision(), SHEET_REVISION);
}

#[test]
fn a_point_outside_the_image_is_transparent() {
    let sheet = sheet();
    assert_eq!(sheet.pixel(sheet.width(), 0), [0, 0, 0, 0]);
    assert_eq!(sheet.pixel(0, sheet.height()), [0, 0, 0, 0]);
}

#[test]
fn the_pixel_block_is_shared_rather_than_copied() {
    let sheet = sheet();
    assert_eq!(sheet.pixel_arc().len(), sheet.pixels().len());
    assert!(Arc::ptr_eq(&sheet.pixel_arc(), &sheet.pixel_arc()));
}

#[test]
fn every_icon_index_is_its_place_in_the_list() {
    for (index, icon) in Icon::ALL.iter().enumerate() {
        assert_eq!(icon.index(), index, "{} has the wrong index", icon.name());
    }
}
