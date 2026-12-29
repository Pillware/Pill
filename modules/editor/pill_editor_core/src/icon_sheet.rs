//! Every icon the editor draws, rasterized once into one image.
//!
//! # Responsibilities
//!
//! - [`IconSheet`]: the image, one square cell per [`Icon`], and the sheet
//!   rectangle of each cell.
//! - [`rasterize`]: draws every icon's duotone fill, its line art and its
//!   shadow from the vendored faces into the image.
//! - The geometry the sheet is laid out from: [`SHEET_CELL_PIXELS`],
//!   [`SHEET_COLUMNS`], [`SHEET_MARK_FRACTION`] and the shadow's constants.
//!
//! # Design
//!
//! A renderer draws the scene badges, so the glyphs have to leave this crate as
//! pixels: a renderer reads no font and never names an editor icon. One image
//! carries the fill and line art the shell's [`icons::paint_duotone`] draws,
//! and the shadow the shell never draws, as independent channels in one pixel:
//!
//! - `R` - the duotone fill's coverage,
//! - `G` - the line art's coverage,
//! - `B` - the shadow, already blurred and at [`SHADOW_ALPHA`],
//! - `A` - opaque, since the composition happens in the shader.
//!
//! Keeping the layers apart is what lets a renderer tint the mark at any
//! brightness without re-rasterizing it, and it lets a test assert one layer at
//! a time.
//!
//! The sheet holds **every** icon rather than the ones a frame happens to use,
//! so its revision is a constant: a newly declared icon changes which cell a
//! badge reads, never the image, and no cache has to watch the icon registry.
//!
//! Rasterizing is a one-off of some tens of milliseconds (one cell per entry
//! in [`Icon::ALL`], two glyphs each, `4 × 4` samples per texel), so it runs
//! once per process, on the first frame a badge exists.

// Standard library
use std::sync::Arc;

// External crates
use kurbo::{flatten, BezPath, PathEl, Point, Shape};
use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::FontRef;
use skrifa::MetadataProvider;

// Current crate
use crate::icons::{self, Icon};

/// The side of one cell, in pixels.
pub const SHEET_CELL_PIXELS: u32 = 64;

/// How many samples each cell texel takes per side when it is covered.
pub const SHEET_SUPERSAMPLE: u32 = 4;

/// How many cells the sheet lays out per row.
pub const SHEET_COLUMNS: u32 = 8;

/// The share of a cell the mark's larger side fills.
///
/// The rest is margin: it keeps a glyph, and the shadow that spreads from it,
/// inside its cell, and a caller drawing the cell at an icon's size divides by
/// this to keep the mark the size it was before the sheet existed.
pub const SHEET_MARK_FRACTION: f32 = 0.72;

/// How far the mark is grown before it is blurred, in cell pixels, so a thin
/// stroke keeps its shadow.
pub const SHADOW_DILATE_PIXELS: u32 = 2;

/// How far the shadow blurs, in cell pixels.
pub const SHADOW_BLUR_PIXELS: u32 = 3;

/// How far down and right of the mark the shadow sits, in cell pixels.
pub const SHADOW_OFFSET_PIXELS: u32 = 2;

/// How much of its full strength the shadow keeps.
///
/// This is the opacity the sheet bakes into the `B` channel, which a renderer
/// composites under the mark; the shell's `paint_duotone` draws only the fill
/// and the line art.
pub const SHADOW_ALPHA: f32 = 0.55;

/// The size the glyph outlines are collected at, before the cell fit.
const OUTLINE_PPEM: f32 = 100.0;

/// How far a flattened curve may stray from the curve, in outline units.
const FLATTEN_TOLERANCE: f64 = 0.2;

/// The revision every sheet is published under.
///
/// The image changes only with the code that draws it - the layout, the channel
/// meaning or the faces - so a renderer that has uploaded one revision never
/// has to upload another at run time.
pub const SHEET_REVISION: u64 = 1;

/// Where one icon's cell sits in the sheet's grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SheetCell {
    /// The cell's column, counted from the left.
    pub column: u32,
    /// The cell's row, counted from the top.
    pub row: u32,
}

/// Every icon, rasterized into one image.
#[derive(Clone, Debug, PartialEq)]
pub struct IconSheet {
    /// The image's width in pixels.
    width: u32,
    /// The image's height in pixels.
    height: u32,
    /// The image's pixels, four bytes each, row by row from the top.
    pixels: Arc<[u8]>,
    /// One cell per icon, in [`Icon::ALL`]'s order.
    cells: Vec<SheetCell>,
}

impl IconSheet {
    /// The image's width in pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// The image's height in pixels.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// The image's pixels, four bytes each.
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// The image's pixels as one owned shared block, for a renderer's upload.
    pub fn pixel_arc(&self) -> Arc<[u8]> {
        Arc::clone(&self.pixels)
    }

    /// The revision this image is published under.
    pub fn revision(&self) -> u64 {
        SHEET_REVISION
    }

    /// The cell `icon` is drawn in.
    pub fn cell(&self, icon: Icon) -> SheetCell {
        self.cells[icon.index()]
    }

    /// `icon`'s cell as the texture coordinates a quad addresses it with:
    /// left, top, right and bottom, each in `0..=1`.
    pub fn uv(&self, icon: Icon) -> [f32; 4] {
        let cell = self.cell(icon);
        let left = (cell.column * SHEET_CELL_PIXELS) as f32 / self.width as f32;
        let top = (cell.row * SHEET_CELL_PIXELS) as f32 / self.height as f32;
        let right = left + SHEET_CELL_PIXELS as f32 / self.width as f32;
        let bottom = top + SHEET_CELL_PIXELS as f32 / self.height as f32;
        [left, top, right, bottom]
    }

    /// The pixel at `x`, `y`: the fill, line, shadow and alpha channels.
    ///
    /// A point outside the image answers transparent black.
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        if x >= self.width || y >= self.height {
            return [0, 0, 0, 0];
        }
        let offset = ((y * self.width + x) * 4) as usize;
        [
            self.pixels[offset],
            self.pixels[offset + 1],
            self.pixels[offset + 2],
            self.pixels[offset + 3],
        ]
    }
}

/// Rasterizes every icon into one sheet.
///
/// Returns `None` when a vendored face cannot be read, which only a broken
/// build causes; the caller then draws no icons instead of stopping the host. A
/// glyph a face does not carry leaves an empty cell rather than failing the
/// sheet.
pub fn rasterize() -> Option<IconSheet> {
    let duotone = FontRef::new(icons::DUOTONE_FONT).ok()?;
    let rows = Icon::ALL.len().div_ceil(SHEET_COLUMNS as usize) as u32;
    let width = SHEET_COLUMNS * SHEET_CELL_PIXELS;
    let height = rows * SHEET_CELL_PIXELS;
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    let mut cells = Vec::with_capacity(Icon::ALL.len());
    for (index, icon) in Icon::ALL.iter().enumerate() {
        let cell = SheetCell {
            column: index as u32 % SHEET_COLUMNS,
            row: index as u32 / SHEET_COLUMNS,
        };
        cells.push(cell);
        // Step 1: both glyphs of the icon, fitted into one cell together, so
        // the fill stays exactly under the line art.
        let (fill_char, line_char) = icon.duotone();
        let fill_path = glyph_path(&duotone, fill_char);
        let line_path = glyph_path(&duotone, line_char);
        let fit = CellFit::of(&[&fill_path, &line_path]);
        let fill = cover(&fill_path, fit);
        let line = cover(&line_path, fit);
        // Step 2: the shadow under both, and the cell written out.
        let shadow = shadow_layer(&fill, &line);
        write_cell(&mut pixels, width, cell, &fill, &line, &shadow);
    }
    Some(IconSheet {
        width,
        height,
        pixels: pixels.into(),
        cells,
    })
}

/// One contour of a glyph outline, flattened to line segments.
type Contour = Vec<(f32, f32)>;

/// Collects a glyph's outline as a path, so its curves can be flattened once.
#[derive(Default)]
struct PathPen {
    path: BezPath,
    start: Point,
    cursor: Point,
}

impl OutlinePen for PathPen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.start = Point::new(f64::from(x), f64::from(y));
        self.cursor = self.start;
        self.path.move_to(self.start);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.cursor = Point::new(f64::from(x), f64::from(y));
        self.path.line_to(self.cursor);
    }

    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        let control = Point::new(f64::from(cx0), f64::from(cy0));
        self.cursor = Point::new(f64::from(x), f64::from(y));
        self.path.quad_to(control, self.cursor);
    }

    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        let first = Point::new(f64::from(cx0), f64::from(cy0));
        let second = Point::new(f64::from(cx1), f64::from(cy1));
        self.cursor = Point::new(f64::from(x), f64::from(y));
        self.path.curve_to(first, second, self.cursor);
    }

    fn close(&mut self) {
        self.path.close_path();
        self.cursor = self.start;
    }
}

/// One character's outline, or an empty path when the face has no such glyph.
fn glyph_path(font: &FontRef<'_>, character: char) -> BezPath {
    let mut pen = PathPen::default();
    let Some(glyph_id) = font.charmap().map(character) else {
        return pen.path;
    };
    let Some(glyph) = font.outline_glyphs().get(glyph_id) else {
        return pen.path;
    };
    let settings = DrawSettings::unhinted(Size::new(OUTLINE_PPEM), LocationRef::default());
    // A face that cannot draw one glyph leaves it empty, which the cell then
    // draws as nothing rather than failing the whole sheet.
    let _ = glyph.draw(settings, &mut pen);
    pen.path
}

/// How a glyph's outlines are mapped into one cell.
///
/// The outlines are collected at a fixed size and then scaled to fill the cell's
/// mark area, with the glyph's larger side filling it and the glyph centred -
/// which is what makes every icon the same visual size whatever its bounding
/// box. The outline's y axis points up and the image's points down, so the fit
/// flips it.
#[derive(Clone, Copy, Debug)]
struct CellFit {
    scale: f32,
    offset_x: f32,
    offset_y: f32,
}

impl CellFit {
    /// The fit that centres `paths`' union in a cell and fills
    /// [`SHEET_MARK_FRACTION`] of it.
    fn of(paths: &[&BezPath]) -> CellFit {
        let mut bounds: Option<kurbo::Rect> = None;
        for path in paths {
            let path_bounds = path.bounding_box();
            bounds = Some(match bounds {
                Some(current) => current.union(path_bounds),
                None => path_bounds,
            });
        }
        let cell = SHEET_CELL_PIXELS as f32;
        let Some(bounds) = bounds else {
            return CellFit {
                scale: 1.0,
                offset_x: 0.0,
                offset_y: 0.0,
            };
        };
        let span = (bounds.width().max(bounds.height()) as f32).max(f32::EPSILON);
        let scale = cell * SHEET_MARK_FRACTION / span;
        let centre_x = bounds.center().x as f32;
        let centre_y = bounds.center().y as f32;
        CellFit {
            scale,
            offset_x: cell * 0.5 - centre_x * scale,
            offset_y: cell * 0.5 + centre_y * scale,
        }
    }

    /// One outline point, in cell pixels.
    fn point(&self, point: (f32, f32)) -> (f32, f32) {
        (
            self.offset_x + point.0 * self.scale,
            self.offset_y - point.1 * self.scale,
        )
    }
}

/// The path's closed contours, flattened and mapped into the cell.
fn contours(path: &BezPath, fit: CellFit) -> Vec<Contour> {
    let mut contours = Vec::new();
    let mut current: Contour = Vec::new();
    flatten(path.iter(), FLATTEN_TOLERANCE, |element| match element {
        PathEl::MoveTo(point) => {
            if current.len() > 2 {
                contours.push(std::mem::take(&mut current));
            } else {
                current.clear();
            }
            current.push(fit.point((point.x as f32, point.y as f32)));
        }
        PathEl::LineTo(point) => current.push(fit.point((point.x as f32, point.y as f32))),
        PathEl::ClosePath => {
            if current.len() > 2 {
                contours.push(std::mem::take(&mut current));
            } else {
                current.clear();
            }
        }
        PathEl::QuadTo(..) | PathEl::CurveTo(..) => {}
    });
    if current.len() > 2 {
        contours.push(current);
    }
    contours
}

/// How much of each cell texel `contours` covers, in `0..=1`.
///
/// The coverage is accumulated per scanline: each of the
/// [`SHEET_SUPERSAMPLE`] sub-rows per texel row crosses the contours once with
/// the non-zero winding rule, and every span it finds spreads its overlap over
/// the texel columns it touches. That is the same supersampled answer as
/// testing every sample on its own, without the sample-by-sample cost.
fn cover(path: &BezPath, fit: CellFit) -> Vec<f32> {
    let cell = SHEET_CELL_PIXELS;
    let contours = contours(path, fit);
    let mut coverage = vec![0.0f32; (cell * cell) as usize];
    if contours.is_empty() {
        return coverage;
    }
    // Every contour edge, once.
    let mut edges: Vec<((f32, f32), (f32, f32))> = Vec::new();
    for contour in &contours {
        for pair in contour.windows(2) {
            edges.push((pair[0], pair[1]));
        }
        if let (Some(first), Some(last)) = (contour.first(), contour.last()) {
            edges.push((*last, *first));
        }
    }
    let samples = SHEET_SUPERSAMPLE as f32;
    // One sub-row's span overlap is already measured in cell pixels, so each
    // of the `SHEET_SUPERSAMPLE` sub-rows contributes its own share of a texel.
    let weight = 1.0 / samples;
    let mut crossings: Vec<(f32, i32)> = Vec::new();
    for row in 0..cell * SHEET_SUPERSAMPLE {
        let y = (row as f32 + 0.5) / samples;
        crossings.clear();
        for &(start, end) in &edges {
            if (start.1 <= y) == (end.1 <= y) {
                continue;
            }
            let along = (y - start.1) / (end.1 - start.1);
            let x = start.0 + (end.0 - start.0) * along;
            crossings.push((x, if end.1 > start.1 { 1 } else { -1 }));
        }
        if crossings.is_empty() {
            continue;
        }
        crossings.sort_by(|left, right| {
            left.0
                .partial_cmp(&right.0)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        let mut winding = 0;
        let mut span_start = 0.0f32;
        for &(x, direction) in &crossings {
            let was_inside = winding != 0;
            winding += direction;
            let is_inside = winding != 0;
            if !was_inside && is_inside {
                span_start = x;
            } else if was_inside && !is_inside {
                add_span(
                    &mut coverage,
                    cell,
                    row / SHEET_SUPERSAMPLE,
                    span_start,
                    x,
                    weight,
                );
            }
        }
    }
    coverage
}

/// Adds one horizontal span's coverage to one texel row.
fn add_span(coverage: &mut [f32], cell: u32, row: u32, start: f32, end: f32, weight: f32) {
    let left = start.max(0.0);
    let right = end.min(cell as f32);
    if right <= left {
        return;
    }
    let first = left.floor() as u32;
    let last = (right.ceil() as u32).min(cell);
    for column in first..last {
        let column_left = (column as f32).max(left);
        let column_right = ((column + 1) as f32).min(right);
        if column_right > column_left {
            coverage[(row * cell + column) as usize] += (column_right - column_left) * weight;
        }
    }
}

/// The shadow layer: the mark grown, blurred and shifted down and right.
fn shadow_layer(fill: &[f32], line: &[f32]) -> Vec<f32> {
    let cell = SHEET_CELL_PIXELS;
    let mut mark: Vec<f32> = fill
        .iter()
        .zip(line)
        .map(|(fill, line)| fill.max(*line))
        .collect();
    // Growing the mark first keeps a thin stroke's shadow at its strength
    // instead of averaging it away; one blur then gives the soft edge.
    mark = grow(&mark, cell, SHADOW_DILATE_PIXELS);
    mark = box_blur(&mark, cell, SHADOW_BLUR_PIXELS);
    let mut shadow = vec![0.0f32; mark.len()];
    let offset = SHADOW_OFFSET_PIXELS as i32;
    for row in 0..cell as i32 {
        for column in 0..cell as i32 {
            let source_column = column - offset;
            let source_row = row - offset;
            if source_column < 0
                || source_row < 0
                || source_column >= cell as i32
                || source_row >= cell as i32
            {
                continue;
            }
            let value = mark[(source_row as u32 * cell + source_column as u32) as usize];
            shadow[(row as u32 * cell + column as u32) as usize] =
                (value * SHADOW_ALPHA).clamp(0.0, 1.0);
        }
    }
    shadow
}

/// Grows every sample to the strongest one within `radius` of it.
fn grow(samples: &[f32], cell: u32, radius: u32) -> Vec<f32> {
    let mut output = vec![0.0f32; samples.len()];
    for row in 0..cell {
        for column in 0..cell {
            let mut strongest = 0.0f32;
            for other_row in row.saturating_sub(radius)..=(row + radius).min(cell - 1) {
                for other_column in column.saturating_sub(radius)..=(column + radius).min(cell - 1)
                {
                    strongest = strongest.max(samples[(other_row * cell + other_column) as usize]);
                }
            }
            output[(row * cell + column) as usize] = strongest;
        }
    }
    output
}

/// A separable box blur of one cell-sized square of samples.
fn box_blur(samples: &[f32], cell: u32, radius: u32) -> Vec<f32> {
    let blurred = blur_axis(samples, cell, radius, true);
    blur_axis(&blurred, cell, radius, false)
}

/// One axis of [`box_blur`]: `horizontal` walks rows, otherwise columns.
fn blur_axis(samples: &[f32], cell: u32, radius: u32, horizontal: bool) -> Vec<f32> {
    let mut output = vec![0.0f32; samples.len()];
    let span = (radius * 2 + 1) as f32;
    for line in 0..cell {
        for position in 0..cell {
            let mut total = 0.0f32;
            for step in position.saturating_sub(radius)..=(position + radius).min(cell - 1) {
                let index = if horizontal {
                    line * cell + step
                } else {
                    step * cell + line
                };
                total += samples[index as usize];
            }
            let index = if horizontal {
                line * cell + position
            } else {
                position * cell + line
            };
            output[index as usize] = total / span;
        }
    }
    output
}

/// Writes one icon's three layers into the sheet.
fn write_cell(
    pixels: &mut [u8],
    sheet_width: u32,
    cell: SheetCell,
    fill: &[f32],
    line: &[f32],
    shadow: &[f32],
) {
    let origin_x = cell.column * SHEET_CELL_PIXELS;
    let origin_y = cell.row * SHEET_CELL_PIXELS;
    for row in 0..SHEET_CELL_PIXELS {
        for column in 0..SHEET_CELL_PIXELS {
            let index = (row * SHEET_CELL_PIXELS + column) as usize;
            let pixel = [
                coverage_byte(fill[index]),
                coverage_byte(line[index]),
                coverage_byte(shadow[index]),
                u8::MAX,
            ];
            let offset = (((origin_y + row) * sheet_width + origin_x + column) * 4) as usize;
            pixels[offset..offset + 4].copy_from_slice(&pixel);
        }
    }
}

/// One coverage value as a channel byte.
fn coverage_byte(coverage: f32) -> u8 {
    (coverage.clamp(0.0, 1.0) * f32::from(u8::MAX)).round() as u8
}

#[cfg(test)]
mod icon_sheet_tests;
