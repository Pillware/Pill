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
//! so its revision is a constant. When a module declares an icon for a type,
//! that changes which cell a badge reads, never the image, so no cache has to
//! watch the icon registry.
//!
//! Rasterizing is a one-off of some tens of milliseconds (one cell per entry
//! in [`Icon::ALL`], two glyphs each, [`SHEET_SAMPLES_PER_TEXEL_SIDE`] sample
//! rows per texel row), so it runs once per process, on the first frame a badge
//! exists.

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

/// How many sample rows each texel row is split into when an outline's coverage
/// is measured. Along a row the overlap is computed exactly, not sampled.
pub const SHEET_SAMPLES_PER_TEXEL_SIDE: u32 = 4;

/// How many cells the sheet lays out per row.
pub const SHEET_COLUMNS: u32 = 8;

/// The share of a cell the mark's larger side fills.
///
/// The rest is margin: it keeps a glyph, and the shadow that spreads from it,
/// inside its cell. A caller that wants the mark itself at an icon's size
/// divides that size by this to get the size to draw the cell at.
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
const OUTLINE_PIXELS_PER_EM: f32 = 100.0;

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
    pub fn shared_pixels(&self) -> Arc<[u8]> {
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
    pub fn compute_cell_texture_coordinates(&self, icon: Icon) -> [f32; 4] {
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
        let byte_offset = ((y * self.width + x) * 4) as usize;
        [
            self.pixels[byte_offset],
            self.pixels[byte_offset + 1],
            self.pixels[byte_offset + 2],
            self.pixels[byte_offset + 3],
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
    let duotone_font = FontRef::new(icons::DUOTONE_FONT).ok()?;
    let row_count = Icon::ALL.len().div_ceil(SHEET_COLUMNS as usize) as u32;
    let width = SHEET_COLUMNS * SHEET_CELL_PIXELS;
    let height = row_count * SHEET_CELL_PIXELS;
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
        let (fill_character, line_character) = icon.duotone_glyphs();
        let fill_path = build_glyph_path(&duotone_font, fill_character);
        let line_path = build_glyph_path(&duotone_font, line_character);
        let cell_fit = CellFit::from_paths(&[&fill_path, &line_path]);
        let fill_coverage = measure_coverage(&fill_path, cell_fit);
        let line_coverage = measure_coverage(&line_path, cell_fit);
        // Step 2: the shadow under both, and the cell written out.
        let shadow_coverage = build_shadow_layer(&fill_coverage, &line_coverage);
        write_cell(
            &mut pixels,
            width,
            cell,
            &fill_coverage,
            &line_coverage,
            &shadow_coverage,
        );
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
    contour_start: Point,
    current_point: Point,
}

impl OutlinePen for PathPen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.contour_start = Point::new(f64::from(x), f64::from(y));
        self.current_point = self.contour_start;
        self.path.move_to(self.contour_start);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.current_point = Point::new(f64::from(x), f64::from(y));
        self.path.line_to(self.current_point);
    }

    fn quad_to(&mut self, control_x: f32, control_y: f32, x: f32, y: f32) {
        let control = Point::new(f64::from(control_x), f64::from(control_y));
        self.current_point = Point::new(f64::from(x), f64::from(y));
        self.path.quad_to(control, self.current_point);
    }

    fn curve_to(
        &mut self,
        first_control_x: f32,
        first_control_y: f32,
        second_control_x: f32,
        second_control_y: f32,
        x: f32,
        y: f32,
    ) {
        let first_control = Point::new(f64::from(first_control_x), f64::from(first_control_y));
        let second_control = Point::new(f64::from(second_control_x), f64::from(second_control_y));
        self.current_point = Point::new(f64::from(x), f64::from(y));
        self.path
            .curve_to(first_control, second_control, self.current_point);
    }

    fn close(&mut self) {
        self.path.close_path();
        self.current_point = self.contour_start;
    }
}

/// One character's outline, or an empty path when the face has no such glyph.
fn build_glyph_path(font: &FontRef<'_>, character: char) -> BezPath {
    let mut pen = PathPen::default();
    let Some(glyph_id) = font.charmap().map(character) else {
        return pen.path;
    };
    let Some(glyph) = font.outline_glyphs().get(glyph_id) else {
        return pen.path;
    };
    let draw_settings =
        DrawSettings::unhinted(Size::new(OUTLINE_PIXELS_PER_EM), LocationRef::default());
    // A face that cannot draw one glyph leaves it empty, which the cell then
    // draws as nothing rather than failing the whole sheet.
    let _ = glyph.draw(draw_settings, &mut pen);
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
    fn from_paths(paths: &[&BezPath]) -> CellFit {
        let mut union_bounds: Option<kurbo::Rect> = None;
        for path in paths {
            let path_bounds = path.bounding_box();
            union_bounds = Some(match union_bounds {
                Some(current) => current.union(path_bounds),
                None => path_bounds,
            });
        }
        let cell_side_pixels = SHEET_CELL_PIXELS as f32;
        let Some(bounds) = union_bounds else {
            return CellFit {
                scale: 1.0,
                offset_x: 0.0,
                offset_y: 0.0,
            };
        };
        let larger_side = (bounds.width().max(bounds.height()) as f32).max(f32::EPSILON);
        let scale = cell_side_pixels * SHEET_MARK_FRACTION / larger_side;
        let centre_x = bounds.center().x as f32;
        let centre_y = bounds.center().y as f32;
        CellFit {
            scale,
            offset_x: cell_side_pixels * 0.5 - centre_x * scale,
            offset_y: cell_side_pixels * 0.5 + centre_y * scale,
        }
    }

    /// One outline point, in cell pixels.
    fn map_point_to_cell(&self, outline_point: (f32, f32)) -> (f32, f32) {
        (
            self.offset_x + outline_point.0 * self.scale,
            self.offset_y - outline_point.1 * self.scale,
        )
    }
}

/// The path's closed contours, flattened and mapped into the cell.
fn flatten_contours(path: &BezPath, cell_fit: CellFit) -> Vec<Contour> {
    let mut contours = Vec::new();
    let mut current_contour: Contour = Vec::new();
    flatten(path.iter(), FLATTEN_TOLERANCE, |element| match element {
        PathEl::MoveTo(point) => {
            if current_contour.len() > 2 {
                contours.push(std::mem::take(&mut current_contour));
            } else {
                current_contour.clear();
            }
            current_contour.push(cell_fit.map_point_to_cell((point.x as f32, point.y as f32)));
        }
        PathEl::LineTo(point) => {
            current_contour.push(cell_fit.map_point_to_cell((point.x as f32, point.y as f32)))
        }
        PathEl::ClosePath => {
            if current_contour.len() > 2 {
                contours.push(std::mem::take(&mut current_contour));
            } else {
                current_contour.clear();
            }
        }
        PathEl::QuadTo(..) | PathEl::CurveTo(..) => {}
    });
    if current_contour.len() > 2 {
        contours.push(current_contour);
    }
    contours
}

/// How much of each cell texel the outline `path` covers, in `0..=1`.
///
/// The coverage is accumulated row by row. Each texel row is split into
/// [`SHEET_SAMPLES_PER_TEXEL_SIDE`] sample rows. A sample row finds the spans
/// inside the outline with the non-zero winding rule, and each span adds its
/// exact overlap to every texel column it touches. That avoids the cost of
/// testing sample points one by one.
fn measure_coverage(path: &BezPath, cell_fit: CellFit) -> Vec<f32> {
    let cell_side_pixels = SHEET_CELL_PIXELS;
    let contours = flatten_contours(path, cell_fit);
    let mut coverage = vec![0.0f32; (cell_side_pixels * cell_side_pixels) as usize];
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
    let samples_per_side = SHEET_SAMPLES_PER_TEXEL_SIDE as f32;
    // A span's overlap is measured in whole texels, so each of a texel row's
    // `SHEET_SAMPLES_PER_TEXEL_SIDE` sample rows adds only its share of it.
    let sample_row_weight = 1.0 / samples_per_side;
    let mut crossings: Vec<(f32, i32)> = Vec::new();
    for sample_row in 0..cell_side_pixels * SHEET_SAMPLES_PER_TEXEL_SIDE {
        let y = (sample_row as f32 + 0.5) / samples_per_side;
        crossings.clear();
        for &(start, end) in &edges {
            if (start.1 <= y) == (end.1 <= y) {
                continue;
            }
            let edge_fraction = (y - start.1) / (end.1 - start.1);
            let x = start.0 + (end.0 - start.0) * edge_fraction;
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
                    cell_side_pixels,
                    sample_row / SHEET_SAMPLES_PER_TEXEL_SIDE,
                    span_start,
                    x,
                    sample_row_weight,
                );
            }
        }
    }
    coverage
}

/// Adds one horizontal span's coverage to one texel row.
fn add_span(
    coverage: &mut [f32],
    cell_side_pixels: u32,
    row: u32,
    span_start: f32,
    span_end: f32,
    sample_row_weight: f32,
) {
    let left = span_start.max(0.0);
    let right = span_end.min(cell_side_pixels as f32);
    if right <= left {
        return;
    }
    let first_column = left.floor() as u32;
    let end_column = (right.ceil() as u32).min(cell_side_pixels);
    for column in first_column..end_column {
        let column_left = (column as f32).max(left);
        let column_right = ((column + 1) as f32).min(right);
        if column_right > column_left {
            coverage[(row * cell_side_pixels + column) as usize] +=
                (column_right - column_left) * sample_row_weight;
        }
    }
}

/// The shadow layer: the mark grown, blurred and shifted down and right.
fn build_shadow_layer(fill_coverage: &[f32], line_coverage: &[f32]) -> Vec<f32> {
    let cell_side_pixels = SHEET_CELL_PIXELS;
    let mut mark_coverage: Vec<f32> = fill_coverage
        .iter()
        .zip(line_coverage)
        .map(|(fill, line)| fill.max(*line))
        .collect();
    // Growing the mark first keeps a thin stroke's shadow at its strength
    // instead of averaging it away; one blur then gives the soft edge.
    mark_coverage = grow_samples(&mark_coverage, cell_side_pixels, SHADOW_DILATE_PIXELS);
    mark_coverage = blur_samples(&mark_coverage, cell_side_pixels, SHADOW_BLUR_PIXELS);
    let mut shadow_coverage = vec![0.0f32; mark_coverage.len()];
    let offset = SHADOW_OFFSET_PIXELS as i32;
    for row in 0..cell_side_pixels as i32 {
        for column in 0..cell_side_pixels as i32 {
            let source_column = column - offset;
            let source_row = row - offset;
            if source_column < 0
                || source_row < 0
                || source_column >= cell_side_pixels as i32
                || source_row >= cell_side_pixels as i32
            {
                continue;
            }
            let source_coverage = mark_coverage
                [(source_row as u32 * cell_side_pixels + source_column as u32) as usize];
            shadow_coverage[(row as u32 * cell_side_pixels + column as u32) as usize] =
                (source_coverage * SHADOW_ALPHA).clamp(0.0, 1.0);
        }
    }
    shadow_coverage
}

/// Grows every sample to the strongest one within `radius_pixels` of it.
fn grow_samples(samples: &[f32], cell_side_pixels: u32, radius_pixels: u32) -> Vec<f32> {
    let mut grown_samples = vec![0.0f32; samples.len()];
    for row in 0..cell_side_pixels {
        for column in 0..cell_side_pixels {
            let mut strongest = 0.0f32;
            for other_row in
                row.saturating_sub(radius_pixels)..=(row + radius_pixels).min(cell_side_pixels - 1)
            {
                for other_column in column.saturating_sub(radius_pixels)
                    ..=(column + radius_pixels).min(cell_side_pixels - 1)
                {
                    strongest = strongest
                        .max(samples[(other_row * cell_side_pixels + other_column) as usize]);
                }
            }
            grown_samples[(row * cell_side_pixels + column) as usize] = strongest;
        }
    }
    grown_samples
}

/// A separable box blur of one cell-sized square of samples.
fn blur_samples(samples: &[f32], cell_side_pixels: u32, radius_pixels: u32) -> Vec<f32> {
    let horizontally_blurred_samples = blur_axis(samples, cell_side_pixels, radius_pixels, true);
    blur_axis(
        &horizontally_blurred_samples,
        cell_side_pixels,
        radius_pixels,
        false,
    )
}

/// One axis of [`blur_samples`]: along the rows when `is_horizontal`, otherwise
/// along the columns.
fn blur_axis(
    samples: &[f32],
    cell_side_pixels: u32,
    radius_pixels: u32,
    is_horizontal: bool,
) -> Vec<f32> {
    let mut blurred_samples = vec![0.0f32; samples.len()];
    let window_length = (radius_pixels * 2 + 1) as f32;
    for line in 0..cell_side_pixels {
        for position in 0..cell_side_pixels {
            let mut total = 0.0f32;
            for window_position in position.saturating_sub(radius_pixels)
                ..=(position + radius_pixels).min(cell_side_pixels - 1)
            {
                let source_index = if is_horizontal {
                    line * cell_side_pixels + window_position
                } else {
                    window_position * cell_side_pixels + line
                };
                total += samples[source_index as usize];
            }
            let target_index = if is_horizontal {
                line * cell_side_pixels + position
            } else {
                position * cell_side_pixels + line
            };
            blurred_samples[target_index as usize] = total / window_length;
        }
    }
    blurred_samples
}

/// Writes one icon's three layers into the sheet.
fn write_cell(
    sheet_pixels: &mut [u8],
    sheet_width: u32,
    cell: SheetCell,
    fill_coverage: &[f32],
    line_coverage: &[f32],
    shadow_coverage: &[f32],
) {
    let origin_x = cell.column * SHEET_CELL_PIXELS;
    let origin_y = cell.row * SHEET_CELL_PIXELS;
    for row in 0..SHEET_CELL_PIXELS {
        for column in 0..SHEET_CELL_PIXELS {
            let texel_index = (row * SHEET_CELL_PIXELS + column) as usize;
            let pixel = [
                quantize_coverage(fill_coverage[texel_index]),
                quantize_coverage(line_coverage[texel_index]),
                quantize_coverage(shadow_coverage[texel_index]),
                u8::MAX,
            ];
            let byte_offset = (((origin_y + row) * sheet_width + origin_x + column) * 4) as usize;
            sheet_pixels[byte_offset..byte_offset + 4].copy_from_slice(&pixel);
        }
    }
}

/// One coverage value as a channel byte.
fn quantize_coverage(coverage: f32) -> u8 {
    (coverage.clamp(0.0, 1.0) * f32::from(u8::MAX)).round() as u8
}

#[cfg(test)]
mod icon_sheet_tests;
