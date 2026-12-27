//! # Responsibilities
//! - Sorts the lamps into the cells of a grid over the view, so a pixel is lit by those near it.

// External crates
use glam::{Vec3, Vec4};
use pill_core::telemetry::telemetry_target;
use pill_core::warn;
use pill_renderer_api::error::Result;
use pill_renderer_api::gpu::BufferUsage;
use pill_renderer_api::pass::{
    FrameContext, InitContext, Pass, PassIo, PixelBuffer, QueryHandle, View,
};
use pill_renderer_api::pipeline::Pipeline;

// Current crate
use crate::camera::{sanitize_projection_inputs, view_matrix};
use crate::queries::{Lamp, LampQuery};

/// The most lamps a view is lit by; past that, the ones nearest to the camera.
pub(super) const MAX_LAMPS: usize = 1024;

/// How many slices the grid has in depth, and the most cells in all.
const SLICES: usize = 16;
const MAX_CELLS: usize = 8192;

/// How many lamps all cells together can name.
const MAX_INDICES: usize = 1 << 20;

/// The last part of the grid's depth, in which lamps fade out.
const LAMP_FADE: f32 = 0.1;

/// What the pass reads.
pub struct ClusterLightsInputs {
    pub lamps: QueryHandle<LampQuery>,
}

/// What the pass writes, for the lit shaders.
#[derive(Clone, Copy)]
pub struct ClusterLightsOutputs {
    pub grid: PixelBuffer,
    pub lamps: PixelBuffer,
    pub cells: PixelBuffer,
    pub indices: PixelBuffer,
}

impl ClusterLightsOutputs {
    /// Adds the buffers, each as large as the pass can need it.
    pub fn add(pipeline: &mut Pipeline) -> Self {
        let mut storage = |name: &str, count: usize, size: usize| {
            pipeline.fixed_buffer(name, (count * size) as u64, BufferUsage::Storage)
        };
        let lamps = storage("lamps", MAX_LAMPS, size_of::<GpuLamp>());
        let cells = storage("light_cells", MAX_CELLS, size_of::<[u32; 2]>());
        let indices = storage("lamp_indices", MAX_INDICES, size_of::<u16>());
        let grid_size = size_of::<GridValues>() as u64;
        Self {
            grid: pipeline.fixed_buffer("light_grid", grid_size, BufferUsage::Uniform),
            lamps,
            cells,
            indices,
        }
    }
}

/// How far from the camera lamps light anything, and how deep the first slice of the grid is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClusterLightsSettings {
    pub distance: f32,
    pub first_slice: f32,
}

impl Default for ClusterLightsSettings {
    fn default() -> Self {
        Self {
            distance: 100.0,
            first_slice: 5.0,
        }
    }
}

/// Lists the lamps near each part of the view. It draws nothing.
pub struct ClusterLightsPass {
    pub inputs: ClusterLightsInputs,
    pub outputs: ClusterLightsOutputs,
    pub settings: ClusterLightsSettings,
}

/// What the pass keeps of one surface.
#[derive(Default)]
pub struct ClusterLightsState {
    grid: Option<Grid>,
    lists: CellLists,
    reported_overflow: bool,
}

/// `ClusterGrid` of `clustered_lights.hlsl`.
#[repr(C)]
#[derive(Clone, Copy, Default, bytemuck::Pod, bytemuck::Zeroable)]
struct GridValues {
    forward: Vec3,
    distance: f32,
    origin: [f32; 2],
    tile_size: f32,
    slice_scale: f32,
    columns: u32,
    rows: u32,
    slices: u32,
    light_count: u32,
}

/// `Lamp` of `clustered_lights.hlsl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct GpuLamp {
    position: Vec3,
    inverse_square_range: f32,
    axis: Vec3,
    cone_scale: f32,
    light: Vec3,
    cone_offset: f32,
}

impl From<&Lamp> for GpuLamp {
    fn from(lamp: &Lamp) -> Self {
        let (axis, cone_scale, cone_offset) = lamp.cone.map_or((Vec3::ZERO, 0.0, 1.0), |cone| {
            let outer = cone.outer.cos();
            let scale = 1.0 / (cone.inner.cos() - outer).max(1e-4);
            (cone.axis, scale, -outer * scale)
        });
        Self {
            position: lamp.position,
            inverse_square_range: 1.0 / (lamp.range * lamp.range),
            axis,
            cone_scale,
            light: lamp.light,
            cone_offset,
        }
    }
}

impl Pass for ClusterLightsPass {
    type Gpu = ClusterLightsState;

    fn io(&self, io: &mut PassIo) {
        io.query(self.inputs.lamps);
        let outputs = &self.outputs;
        for buffer in [outputs.grid, outputs.lamps, outputs.cells, outputs.indices] {
            io.write(buffer);
        }
    }

    fn init(&self, _ctx: &mut InitContext<'_>) -> Result<ClusterLightsState> {
        Ok(ClusterLightsState::default())
    }

    fn draw(&mut self, state: &mut ClusterLightsState, frame: &mut FrameContext<'_>) -> Result<()> {
        let view = frame.view();
        let lamps = nearest_lamps(frame.query(self.inputs.lamps)?.lamps(), &view);
        let grid_buffer = frame.buffer(self.outputs.grid)?;
        if lamps.is_empty() {
            let values = GridValues::default();
            frame
                .gpu
                .write_buffer(grid_buffer, 0, bytemuck::bytes_of(&values));
            return Ok(());
        }

        let shape = GridShape::of_view(&view, &self.settings);
        let grid = match state.grid.take() {
            Some(grid) if grid.shape == shape => grid,
            _ => Grid::new(shape),
        };
        let to_view = view_matrix(&view.transform);
        let seen: Vec<SeenLamp> = lamps
            .iter()
            .map(|lamp| SeenLamp {
                position: to_view.transform_point3(lamp.position),
                range: lamp.range,
                cone: lamp.cone.map(|cone| SeenCone {
                    axis: to_view.transform_vector3(cone.axis),
                    sine: cone.outer.sin(),
                    cosine: cone.outer.cos(),
                }),
            })
            .collect();
        let fits = state.lists.fill(&grid, &seen);
        if !fits && !std::mem::replace(&mut state.reported_overflow, true) {
            warn!(
                target: telemetry_target::RENDERING,
                lamps = lamps.len(),
                "too many lamps overlap; the far part of the view tests all of them per pixel"
            );
        }

        let values = GridValues {
            forward: -to_view.row(2).truncate(),
            distance: grid.shape.distance,
            origin: [view.viewport.x as f32, view.viewport.y as f32],
            tile_size: grid.tile_size as f32,
            slice_scale: grid.slice_scale,
            columns: grid.columns as u32,
            rows: grid.rows as u32,
            slices: grid.slices() as u32,
            light_count: lamps.len() as u32,
        };
        let lamps: Vec<GpuLamp> = lamps
            .iter()
            .zip(&seen)
            .map(|(lamp, seen)| GpuLamp {
                light: lamp.light * grid.brightness(seen),
                ..GpuLamp::from(*lamp)
            })
            .collect();
        let writes = [
            (grid_buffer, bytemuck::bytes_of(&values)),
            (
                frame.buffer(self.outputs.lamps)?,
                bytemuck::cast_slice(&lamps),
            ),
            (
                frame.buffer(self.outputs.cells)?,
                bytemuck::cast_slice(&state.lists.cells),
            ),
            (
                frame.buffer(self.outputs.indices)?,
                bytemuck::cast_slice(&state.lists.indices),
            ),
        ];
        for (buffer, bytes) in writes {
            frame.gpu.write_buffer(buffer, 0, bytes);
        }
        state.grid = Some(grid);
        Ok(())
    }
}

/// The lamps a view is lit by, in the order the lit shaders number them.
pub(super) fn nearest_lamps<'a>(lamps: &'a [Lamp], view: &View) -> Vec<&'a Lamp> {
    let mut nearest: Vec<&Lamp> = lamps.iter().collect();
    if nearest.len() > MAX_LAMPS {
        let eye = Vec3::from(view.transform.translation);
        let distance = |lamp: &&Lamp| lamp.position.distance_squared(eye);
        nearest.select_nth_unstable_by(MAX_LAMPS, |one, other| {
            distance(one).total_cmp(&distance(other))
        });
        nearest.truncate(MAX_LAMPS);
    }
    nearest
}

/// What a grid is cut from. `half_width` and `half_height` are the view's at depth 1; a view
/// without perspective has none, and its grid is one cell.
#[derive(Clone, Copy, Debug, PartialEq)]
struct GridShape {
    size: (u32, u32),
    half_width: f32,
    half_height: f32,
    near: f32,
    distance: f32,
    first_slice: f32,
}

impl GridShape {
    fn of_view(view: &View, settings: &ClusterLightsSettings) -> Self {
        let (vertical_fov, near, far, _) = sanitize_projection_inputs(&view.camera);
        let size = (view.viewport.width.max(1), view.viewport.height.max(1));
        let half_height = if view.camera.orthographic {
            0.0
        } else {
            (vertical_fov.to_radians() * 0.5).tan()
        };
        let distance = settings.distance.min(far).max(near * 2.0);
        Self {
            size,
            half_width: half_height * size.0 as f32 / size.1 as f32,
            half_height,
            near,
            distance,
            first_slice: settings.first_slice.clamp(near * 1.001, distance * 0.999),
        }
    }
}

/// The cells of one view, in view space, which looks along -Z. Each slice is deeper than the last
/// by the same factor. The planes between them face right and up; a sphere has its radius in `w`.
struct Grid {
    shape: GridShape,
    tile_size: u32,
    columns: usize,
    rows: usize,
    slice_scale: f32,
    column_planes: Vec<Vec3>,
    row_planes: Vec<Vec3>,
    slice_depths: Vec<f32>,
    spheres: Vec<Vec4>,
}

impl Grid {
    fn new(shape: GridShape) -> Self {
        if shape.half_height == 0.0 {
            return Self {
                shape,
                tile_size: shape.size.0.max(shape.size.1),
                columns: 1,
                rows: 1,
                slice_scale: 0.0,
                column_planes: Vec::new(),
                row_planes: Vec::new(),
                slice_depths: Vec::new(),
                spheres: Vec::new(),
            };
        }
        let (width, height) = shape.size;
        // As many square tiles as the cells of one slice allow, each a multiple of 8 pixels.
        let tiles = (MAX_CELLS / SLICES) as f32;
        let aspect_ratio = width as f32 / height as f32;
        let most_columns = ((tiles * aspect_ratio).sqrt() as u32).max(1);
        let most_rows = ((tiles / aspect_ratio).sqrt() as u32).max(1);
        let tile_size = width
            .div_ceil(most_columns)
            .max(height.div_ceil(most_rows))
            .next_multiple_of(8);
        let columns = width.div_ceil(tile_size);
        let rows = height.div_ceil(tile_size);

        let slice_step = (shape.distance / shape.first_slice).log2() / (SLICES - 1) as f32;
        let slice_depths: Vec<f32> = (0..=SLICES)
            .map(|slice| match slice {
                0 => shape.near,
                _ => shape.distance * ((slice as f32 - SLICES as f32) * slice_step).exp2(),
            })
            .collect();
        // The view's sideways reach at depth 1, at the left edge of a column or the top of a row.
        let left = |column: u32| {
            shape.half_width * ((column * tile_size) as f32 * 2.0 / width as f32 - 1.0)
        };
        let top =
            |row: u32| shape.half_height * (1.0 - (row * tile_size) as f32 * 2.0 / height as f32);

        let mut spheres = Vec::with_capacity((columns * rows) as usize * SLICES);
        for depths in slice_depths.windows(2) {
            for row in 0..rows {
                for column in 0..columns {
                    let corners: [Vec3; 8] = std::array::from_fn(|corner| {
                        let depth = depths[corner >> 2];
                        let x = left(column + (corner & 1) as u32);
                        let y = top(row + ((corner >> 1) & 1) as u32);
                        Vec3::new(x * depth, y * depth, -depth)
                    });
                    let middle = corners.iter().sum::<Vec3>() / 8.0;
                    let radii = corners.iter().map(|corner| corner.distance(middle));
                    spheres.push(middle.extend(radii.fold(0.0, f32::max)));
                }
            }
        }
        Self {
            shape,
            tile_size,
            columns: columns as usize,
            rows: rows as usize,
            slice_scale: 1.0 / slice_step,
            column_planes: (0..=columns)
                .map(|column| Vec3::new(1.0, 0.0, left(column)).normalize())
                .collect(),
            row_planes: (0..=rows)
                .map(|row| Vec3::new(0.0, 1.0, top(row)).normalize())
                .collect(),
            slice_depths,
            spheres,
        }
    }

    fn slices(&self) -> usize {
        self.slice_depths.len().saturating_sub(1).max(1)
    }

    fn cell_count(&self) -> usize {
        self.columns * self.rows * self.slices()
    }

    /// The slice of a depth, as `lamps_near` finds it.
    fn slice(&self, depth: f32) -> usize {
        let slice = (depth / self.shape.distance).log2() * self.slice_scale + SLICES as f32;
        slice.floor().clamp(0.0, (SLICES - 1) as f32) as usize
    }

    /// How much of a lamp's light is left. It fades before the grid's end, where no cell names it.
    fn brightness(&self, lamp: &SeenLamp) -> f32 {
        if self.spheres.is_empty() {
            return 1.0;
        }
        let nearest = -lamp.position.z - lamp.range;
        ((1.0 - nearest / self.shape.distance) / LAMP_FADE).clamp(0.0, 1.0)
    }

    /// The cells a lamp can reach, in order.
    fn reached(&self, lamp: &SeenLamp, mut reach: impl FnMut(usize)) {
        if self.spheres.is_empty() {
            return reach(0);
        }
        let SeenLamp {
            position, range, ..
        } = *lamp;
        let nearest = (-position.z - range).max(0.0);
        let farthest = (-position.z + range).min(self.shape.distance);
        if farthest < nearest || farthest <= 0.0 {
            return;
        }
        let between = |planes: &[Vec3], place: usize| {
            let [one, other] = [place, place + 1].map(|plane| planes[plane].dot(position));
            one.max(other) >= -range && one.min(other) <= range
        };
        let columns: Vec<usize> = (0..self.columns)
            .filter(|column| between(&self.column_planes, *column))
            .collect();
        for slice in self.slice(nearest)..=self.slice(farthest) {
            for row in 0..self.rows {
                if !between(&self.row_planes, row) {
                    continue;
                }
                for column in &columns {
                    let cell = column + (row + slice * self.rows) * self.columns;
                    // The last slice also has the pixels behind it, which its spheres do not hold.
                    if slice + 1 == SLICES || lamp.touches(self.spheres[cell]) {
                        reach(cell);
                    }
                }
            }
        }
    }
}

/// A lamp in view space.
struct SeenLamp {
    position: Vec3,
    range: f32,
    cone: Option<SeenCone>,
}

impl SeenLamp {
    fn touches(&self, sphere: Vec4) -> bool {
        let reach = self.range + sphere.w;
        sphere.truncate().distance_squared(self.position) <= reach * reach
            && self
                .cone
                .as_ref()
                .is_none_or(|cone| cone.touches(self.position, sphere))
    }
}

/// The cone of a spot light in view space: its axis, and the sine and cosine of half its angle.
struct SeenCone {
    axis: Vec3,
    sine: f32,
    cosine: f32,
}

impl SeenCone {
    /// Whether a sphere can touch the cone: its middle lies in the cone moved back by enough to
    /// hold every point that near to it.
    fn touches(&self, tip: Vec3, sphere: Vec4) -> bool {
        let moved_tip = tip - self.axis * (sphere.w / self.sine);
        let to_middle = sphere.truncate() - moved_tip;
        self.axis.dot(to_middle) >= to_middle.length() * self.cosine
    }
}

/// Which lamps each cell names: its first place in `indices`, and how many are its own.
/// `bits` has one bit per lamp for every cell.
#[derive(Default)]
struct CellLists {
    cells: Vec<[u32; 2]>,
    indices: Vec<u16>,
    bits: Vec<u64>,
}

impl CellLists {
    /// Returns whether the lists had room. Without it the cells left over name every lamp.
    fn fill(&mut self, grid: &Grid, lamps: &[SeenLamp]) -> bool {
        self.fill_up_to(MAX_INDICES, grid, lamps)
    }

    fn fill_up_to(&mut self, capacity: usize, grid: &Grid, lamps: &[SeenLamp]) -> bool {
        let words = lamps.len().div_ceil(64).max(1);
        self.bits.clear();
        self.bits.resize(grid.cell_count() * words, 0);
        for (index, lamp) in lamps.iter().enumerate() {
            let bits = &mut self.bits;
            grid.reached(lamp, |cell| {
                bits[cell * words + index / 64] |= 1 << (index % 64);
            });
        }

        // Every lamp first, for the cells that get no list of their own.
        self.indices.clear();
        self.indices.extend(0..lamps.len() as u16);
        self.cells.clear();
        let mut fits = true;
        let of_cell = |cell: usize| &self.bits[cell * words..(cell + 1) * words];
        for cell in 0..grid.cell_count() {
            let own = of_cell(cell);
            // Most cells have the lamps of the one to the left or above, and share its list.
            let neighbours = [1, grid.columns].map(|step| cell.checked_sub(step));
            let same = neighbours
                .into_iter()
                .flatten()
                .find(|neighbour| of_cell(*neighbour) == own);
            let count: u32 = own.iter().map(|word| word.count_ones()).sum();
            let list = if let Some(neighbour) = same {
                self.cells[neighbour]
            } else if count == 0 {
                [0, 0]
            } else if self.indices.len() + count as usize > capacity {
                fits = false;
                [0, lamps.len() as u32]
            } else {
                let first = self.indices.len() as u32;
                for (place, word) in own.iter().enumerate() {
                    let mut left = *word;
                    while left != 0 {
                        let bit = left.trailing_zeros() as usize;
                        self.indices.push((place * 64 + bit) as u16);
                        left &= left - 1;
                    }
                }
                [first, count]
            };
            self.cells.push(list);
        }
        // The shader reads them two at a time.
        if self.indices.len() % 2 == 1 {
            self.indices.push(0);
        }
        fits
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid() -> Grid {
        let half_height = 30_f32.to_radians().tan();
        Grid::new(GridShape {
            size: (1920, 1080),
            half_width: half_height * 16.0 / 9.0,
            half_height,
            near: 0.1,
            distance: 100.0,
            first_slice: 5.0,
        })
    }

    fn lamp(position: Vec3, range: f32) -> SeenLamp {
        SeenLamp {
            position,
            range,
            cone: None,
        }
    }

    /// The same scattered lamps every time, some with a cone.
    fn scattered(count: usize, range: f32) -> Vec<SeenLamp> {
        let place = |index: f32| {
            let (x, y) = ((index * 0.37).sin() * 20.0, (index * 0.71).cos() * 8.0);
            Vec3::new(x, y, 2.0 - (index * 0.53) % 60.0)
        };
        let cone = |index: usize| SeenCone {
            axis: place(index as f32 + 0.5).normalize(),
            sine: 0.5,
            cosine: 0.75_f32.sqrt(),
        };
        (0..count)
            .map(|index| SeenLamp {
                cone: (index % 3 == 0).then(|| cone(index)),
                ..lamp(place(index as f32), range + (index as f32 * 0.13) % 3.0)
            })
            .collect()
    }

    /// The cell a point of the view is in, as the shader finds it.
    fn cell_at(grid: &Grid, point: Vec3) -> usize {
        let tile = |reach: f32, half: f32, pixels: u32| {
            let pixel = (reach / half * 0.5 + 0.5) * pixels as f32;
            (pixel / grid.tile_size as f32) as usize
        };
        let (width, height) = grid.shape.size;
        let column = tile(point.x / -point.z, grid.shape.half_width, width);
        let row = tile(point.y / point.z, grid.shape.half_height, height);
        column + (row + grid.slice(-point.z) * grid.rows) * grid.columns
    }

    fn named(lists: &CellLists, cell: usize) -> &[u16] {
        let [first, count] = lists.cells[cell].map(|value| value as usize);
        &lists.indices[first..first + count]
    }

    #[test]
    fn grid_covers_the_view_with_few_enough_cells() {
        for size in [(1920, 1080), (320, 200), (200, 3000), (7, 5)] {
            let grid = Grid::new(GridShape {
                size,
                ..grid().shape
            });
            assert!(grid.cell_count() <= MAX_CELLS, "{size:?}");
            assert!(grid.columns * grid.tile_size as usize >= size.0 as usize);
            assert!(grid.rows * grid.tile_size as usize >= size.1 as usize);
        }
    }

    #[test]
    fn slice_bounds_are_where_the_slices_change() {
        let grid = grid();
        assert_eq!(
            (grid.slice(0.2), grid.slice(4.99), grid.slice(5.01)),
            (0, 0, 1)
        );
        assert_eq!(grid.slice(1000.0), SLICES - 1);
        for slice in 1..SLICES {
            let bound = grid.slice_depths[slice];
            assert_eq!(grid.slice(bound * 1.0001), slice);
            assert_eq!(grid.slice(bound * 0.9999), slice - 1);
        }
    }

    #[test]
    fn every_point_a_lamp_lights_is_in_a_cell_that_names_it() {
        let grid = grid();
        let lamps = scattered(300, 2.0);
        let mut lists = CellLists::default();
        assert!(lists.fill(&grid, &lamps));

        let mut lit = 0;
        for step in 0..60_000 {
            let part = |factor: f32| (step as f32 * factor).fract();
            let depth = 0.1 + part(0.754_877_7) * 99.0;
            let x = (part(0.569_840_3) * 2.0 - 1.0) * grid.shape.half_width * 0.999;
            let y = (part(0.438_579_2) * 2.0 - 1.0) * grid.shape.half_height * 0.999;
            let point = Vec3::new(x * depth, y * depth, -depth);
            let names = named(&lists, cell_at(&grid, point));
            for (index, lamp) in lamps.iter().enumerate() {
                let away = point - lamp.position;
                let in_cone = lamp
                    .cone
                    .as_ref()
                    .is_none_or(|cone| cone.axis.dot(away) >= away.length() * cone.cosine);
                if away.length() < lamp.range * 0.999 && in_cone {
                    lit += 1;
                    assert!(names.contains(&(index as u16)), "lamp {index} at {point}");
                }
            }
        }
        assert!(lit > 1000, "{lit}");
    }

    #[test]
    fn spot_light_that_widens_past_the_last_slice_is_named_there() {
        let grid = grid();
        let spot = SeenLamp {
            cone: Some(SeenCone {
                axis: Vec3::NEG_Z,
                sine: 0.5_f32.sqrt(),
                cosine: 0.5_f32.sqrt(),
            }),
            ..lamp(Vec3::new(0.0, 0.0, -98.0), 40.0)
        };
        let mut lists = CellLists::default();
        lists.fill(&grid, &[spot]);
        for aside in [0.0, 10.0, 19.0] {
            let point = Vec3::new(aside, 0.0, -118.0);
            assert_eq!(named(&lists, cell_at(&grid, point)), [0], "{aside}");
        }
    }

    #[test]
    fn lamp_fades_before_the_grid_ends() {
        let grid = grid();
        let of = |depth: f32| grid.brightness(&lamp(Vec3::new(0.0, 0.0, -depth), 5.0));
        assert_eq!((of(50.0), of(95.0), of(105.0)), (1.0, 1.0, 0.0));
        assert!((of(100.0) - 0.5).abs() < 1e-3, "{}", of(100.0));
    }

    #[test]
    fn small_lamp_is_named_by_few_cells_and_one_out_of_view_by_none() {
        let grid = grid();
        let mut lists = CellLists::default();
        for (position, range, most) in [
            (Vec3::new(0.3, -0.2, -8.0), 1.0, 60),
            (Vec3::new(0.0, 0.0, -150.0), 10.0, 0),
            (Vec3::new(0.0, 0.0, 5.0), 1.0, 0),
            (Vec3::new(50.0, 0.0, -8.0), 1.0, 0),
        ] {
            lists.fill(&grid, &[lamp(position, range)]);
            let naming = lists.cells.iter().filter(|[_, count]| *count > 0).count();
            assert!(
                naming <= most && (most == 0 || naming > 0),
                "{position}: {naming}"
            );
        }
    }

    #[test]
    fn neighbours_with_the_same_lamps_share_a_list() {
        let grid = grid();
        let mut lists = CellLists::default();
        lists.fill(&grid, &[lamp(Vec3::ZERO, 500.0)]);
        assert!(lists.cells.iter().all(|cell| *cell == [1, 1]));
        assert_eq!(lists.indices, [0, 0]);
    }

    #[test]
    fn lists_without_room_name_every_lamp() {
        let grid = grid();
        let lamps = scattered(500, 10.0);
        let mut lists = CellLists::default();
        assert!(!lists.fill_up_to(4096, &grid, &lamps));
        assert!(lists.indices.len() <= 4096);
        assert!(lists.cells.contains(&[0, 500]));
        assert!(lists.indices[..500].iter().copied().eq(0..500));
    }

    #[test]
    fn view_without_perspective_is_one_cell_with_every_lamp() {
        let grid = Grid::new(GridShape {
            half_width: 0.0,
            half_height: 0.0,
            ..grid().shape
        });
        let mut lists = CellLists::default();
        lists.fill(&grid, &scattered(5, 2.0));
        assert_eq!(lists.cells.len(), 1);
        assert_eq!(named(&lists, 0), [0, 1, 2, 3, 4]);
    }
}
