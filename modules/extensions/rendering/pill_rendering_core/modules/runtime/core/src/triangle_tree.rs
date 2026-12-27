//! # Responsibilities
//! - Sorts triangles into a tree of boxes, so a ray in a compute shader tests few of them.

// Standard library
use std::collections::{HashMap, HashSet};

// External crates
use glam::Vec3;

// Current crate
use crate::scene::Aabb;

/// A leaf this small is not split any further.
const LEAF_SIZE: usize = 4;

/// How many places along an axis a box may be cut at.
const BINS: usize = 12;

/// `TREE_STACK_SIZE` of `triangle_trace.hlsl`.
#[cfg(test)]
const STACK_SIZE: usize = 32;

/// The deepest level. A ray waits with one node per level, and with the root of a second tree.
const MAX_DEPTH: usize = 29;

/// A triangle in the world. `color` is the share of light it scatters, and `coverage` the share of
/// rays it stops: below 1 for leaves and other cut-out materials.
#[derive(Clone, Copy, Debug)]
pub struct Triangle {
    pub corners: [Vec3; 3],
    pub color: [f32; 3],
    pub coverage: f32,
}

/// `TreeNode` of `triangle_trace.hlsl`. A leaf has `count` triangles from `first` on. Any other
/// node has none: one child comes right after it, and `first` is the other.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct TreeNode {
    pub min: [f32; 3],
    pub first: u32,
    pub max: [f32; 3],
    pub count: u32,
}

/// `TreeTriangle` of `triangle_trace.hlsl`. `color` is RGBA8 with the coverage as alpha.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct TreeTriangle {
    pub corner: [f32; 3],
    pub color: u32,
    pub edge_1: [f32; 3],
    unused_1: u32,
    pub edge_2: [f32; 3],
    unused_2: u32,
}

/// Triangles and the boxes around them, as the shader reads them. Node 0 is the root.
#[derive(Clone, Debug, Default)]
pub struct TriangleTree {
    pub nodes: Vec<TreeNode>,
    pub triangles: Vec<TreeTriangle>,
}

impl TriangleTree {
    /// Cuts each box where the two halves cost a ray the least. Triangles without area go.
    pub fn build(triangles: &[Triangle]) -> Self {
        let triangles: Vec<&Triangle> = triangles
            .iter()
            .filter(|triangle| {
                let [a, b, c] = triangle.corners;
                (b - a).cross(c - a).length_squared() > 1e-20
            })
            .collect();
        let mut order: Vec<u32> = (0..triangles.len() as u32).collect();
        let middles = triangles.iter().map(|triangle| {
            let [a, b, c] = triangle.corners;
            (a + b + c) / 3.0
        });
        let mut builder = Builder {
            middles: middles.collect(),
            triangles: &triangles,
            nodes: Vec::with_capacity(triangles.len() * 2 / LEAF_SIZE + 1),
        };
        if !order.is_empty() {
            builder.build(&mut order, 0, 0);
        }
        Self {
            nodes: builder.nodes,
            triangles: order
                .iter()
                .map(|place| packed(triangles[*place as usize]))
                .collect(),
        }
    }

    /// The nodes of this tree when it lies behind another one in the same two buffers.
    pub fn nodes_behind(&self, nodes: u32, triangles: u32) -> Vec<TreeNode> {
        let moved = self.nodes.iter().map(|node| TreeNode {
            first: node.first + if node.count > 0 { triangles } else { nodes },
            ..*node
        });
        moved.collect()
    }
}

fn packed(triangle: &Triangle) -> TreeTriangle {
    let [a, b, c] = triangle.corners;
    let [red, green, blue] = triangle.color;
    let bytes = [red, green, blue, triangle.coverage]
        .map(|share| (share.clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
    TreeTriangle {
        corner: a.to_array(),
        color: u32::from_le_bytes(bytes),
        edge_1: (b - a).to_array(),
        unused_1: 0,
        edge_2: (c - a).to_array(),
        unused_2: 0,
    }
}

fn joined(one: &Aabb, other: &Aabb) -> Aabb {
    Aabb {
        min: Vec3::from(one.min).min(other.min.into()).to_array(),
        max: Vec3::from(one.max).max(other.max.into()).to_array(),
    }
}

/// The cost of a box to rays from everywhere: half its surface, times the triangles in it.
fn cost(bounds: &Aabb, count: usize) -> f32 {
    if count == 0 {
        return 0.0;
    }
    let size = Vec3::from(bounds.max) - Vec3::from(bounds.min);
    (size.x * size.y + size.y * size.z + size.z * size.x) * count as f32
}

struct Builder<'a> {
    triangles: &'a [&'a Triangle],
    middles: Vec<Vec3>,
    nodes: Vec<TreeNode>,
}

impl Builder<'_> {
    /// Adds a node for the triangles in `order`, whose final places start at `first`, and sorts
    /// them. Returns the node's place.
    fn build(&mut self, order: &mut [u32], first: usize, depth: usize) -> usize {
        let bounds = self.bounds_of(order);
        let place = self.nodes.len();
        self.nodes.push(TreeNode {
            min: bounds.min,
            first: first as u32,
            max: bounds.max,
            count: order.len() as u32,
        });
        if order.len() <= LEAF_SIZE || depth == MAX_DEPTH {
            return place;
        }
        let Some(cut) = self.cut(order, &bounds) else {
            return place;
        };
        let (before, behind) = order.split_at_mut(cut);
        self.build(before, first, depth + 1);
        let other = self.build(behind, first + cut, depth + 1);
        self.nodes[place].first = other as u32;
        self.nodes[place].count = 0;
        place
    }

    fn bounds_of(&self, order: &[u32]) -> Aabb {
        let corners = order
            .iter()
            .flat_map(|place| self.triangles[*place as usize].corners);
        Aabb::of_points(corners.map(|corner| corner.to_array()))
    }

    /// Sorts `order` around the best cut along the axis its triangles spread on most, and returns
    /// where that is. `None` when one leaf costs less.
    fn cut(&self, order: &mut [u32], bounds: &Aabb) -> Option<usize> {
        let middle_of = |place: u32| self.middles[place as usize];
        let spread = Aabb::of_points(order.iter().map(|place| middle_of(*place).to_array()));
        let start = Vec3::from(spread.min);
        let extent = Vec3::from(spread.max) - start;
        let axis = extent.max_position();
        let may_stay = order.len() <= LEAF_SIZE * 4;
        if extent[axis] <= 1e-9 {
            return (!may_stay).then_some(order.len() / 2);
        }
        let bin_of = |place: u32| {
            let share = (middle_of(place)[axis] - start[axis]) / extent[axis];
            ((share * BINS as f32) as usize).min(BINS - 1)
        };
        let mut bins = [(Aabb::EMPTY, 0); BINS];
        for place in order.iter() {
            let (bounds, count) = &mut bins[bin_of(*place)];
            *bounds = joined(bounds, &self.bounds_of(&[*place]));
            *count += 1;
        }

        let mut costs_behind = [0.0; BINS];
        let mut behind = (Aabb::EMPTY, 0);
        for bin in (1..BINS).rev() {
            behind = (joined(&behind.0, &bins[bin].0), behind.1 + bins[bin].1);
            costs_behind[bin - 1] = cost(&behind.0, behind.1);
        }
        let mut best = (f32::INFINITY, 0);
        let mut before = (Aabb::EMPTY, 0);
        for bin in 0..BINS - 1 {
            before = (joined(&before.0, &bins[bin].0), before.1 + bins[bin].1);
            let total = cost(&before.0, before.1) + costs_behind[bin];
            if before.1 > 0 && before.1 < order.len() && total < best.0 {
                best = (total, bin);
            }
        }
        if best.0 >= cost(bounds, order.len()) && may_stay {
            return None;
        }
        if best.0.is_infinite() {
            return Some(order.len() / 2);
        }
        let mut cut = 0;
        for place in 0..order.len() {
            if bin_of(order[place]) <= best.1 {
                order.swap(place, cut);
                cut += 1;
            }
        }
        Some(cut)
    }
}

/// The corners and indices of a mesh with at most one vertex in each cell of a grid: the one
/// farthest from the middle, so it meets its neighbours. Empty when all of it is less than a cell.
pub fn merged_by_cell(positions: &[Vec3], indices: &[u32], cell: f32) -> (Vec<Vec3>, Vec<u32>) {
    let bounds = Aabb::of_points(positions.iter().map(Vec3::to_array));
    let (min, max) = (Vec3::from(bounds.min), Vec3::from(bounds.max));
    if positions.is_empty() || (max - min).max_element() < cell {
        return (Vec::new(), Vec::new());
    }
    let distance = |position: Vec3| position.distance_squared((min + max) * 0.5);
    let mut cells: HashMap<[i32; 3], u32> = HashMap::new();
    let mut corners: Vec<Vec3> = Vec::new();
    let mut merged = Vec::with_capacity(positions.len());
    for position in positions {
        let place = ((*position - min) / cell).floor().as_ivec3().to_array();
        let corner = *cells.entry(place).or_insert_with(|| {
            corners.push(*position);
            corners.len() as u32 - 1
        });
        let kept = &mut corners[corner as usize];
        if distance(*position) > distance(*kept) {
            *kept = *position;
        }
        merged.push(corner);
    }

    let mut seen = HashSet::new();
    let mut kept = Vec::new();
    for triangle in indices.as_chunks::<3>().0 {
        let [a, b, c] = triangle.map(|index| merged[index as usize]);
        // The same triangle starts at its lowest corner, whichever one it was listed with.
        let turned = match a.min(b).min(c) {
            lowest if lowest == a => [a, b, c],
            lowest if lowest == b => [b, c, a],
            _ => [c, a, b],
        };
        if a != b && b != c && c != a && seen.insert(turned) {
            kept.extend(turned);
        }
    }
    (corners, kept)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The distance to the nearest triangle, followed the way `triangle_trace.hlsl` does.
    fn trace(tree: &TriangleTree, roots: &[u32], start: Vec3, direction: Vec3) -> Option<f32> {
        let mut nearest: Option<f32> = None;
        let mut waiting = roots.to_vec();
        while let Some(place) = waiting.pop() {
            let node = &tree.nodes[place as usize];
            let [near, far] =
                [node.min, node.max].map(|corner| (Vec3::from(corner) - start) / direction);
            let (enters, leaves) = (near.min(far).max_element(), near.max(far).min_element());
            if leaves < enters.max(0.0) {
                continue;
            }
            if node.count == 0 {
                waiting.extend([node.first, place + 1]);
                assert!(waiting.len() <= STACK_SIZE);
                continue;
            }
            for triangle in &tree.triangles[node.first as usize..][..node.count as usize] {
                let found = meets(triangle, start, direction);
                nearest = found.into_iter().chain(nearest).reduce(f32::min);
            }
        }
        nearest
    }

    /// Möller and Trumbore's test of one triangle.
    fn meets(triangle: &TreeTriangle, start: Vec3, direction: Vec3) -> Option<f32> {
        let [corner, edge_1, edge_2] =
            [triangle.corner, triangle.edge_1, triangle.edge_2].map(Vec3::from);
        let across = direction.cross(edge_2);
        let scale = 1.0 / edge_1.dot(across);
        let to_start = start - corner;
        let u = to_start.dot(across) * scale;
        let other = to_start.cross(edge_1);
        let v = direction.dot(other) * scale;
        let distance = edge_2.dot(other) * scale;
        (u >= 0.0 && v >= 0.0 && u + v <= 1.0 && distance > 0.0).then_some(distance)
    }

    fn triangle(corners: [Vec3; 3]) -> Triangle {
        Triangle {
            corners,
            color: [0.5; 3],
            coverage: 1.0,
        }
    }

    fn scattered(count: usize) -> Vec<Triangle> {
        let mut seed = 12345_u32;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as f32 / u32::MAX as f32
        };
        let mut point = |size: f32| (Vec3::new(next(), next(), next()) - 0.5) * size;
        let triangles = (0..count).map(|_| {
            let middle = point(20.0);
            triangle([(); 3].map(|()| middle + point(2.0)))
        });
        triangles.collect()
    }

    #[test]
    fn a_ray_finds_the_triangle_that_testing_all_of_them_finds() {
        let tree = TriangleTree::build(&scattered(2000));
        let mut found = 0;
        for ray in 0..500 {
            let turn = ray as f32;
            let start =
                Vec3::new((turn * 0.37).sin(), (turn * 0.71).cos(), (turn * 1.3).sin()) * 12.0;
            let direction = Vec3::new((turn * 2.1).cos(), (turn * 0.9).sin(), (turn * 1.7).cos());
            let direction = direction.normalize();
            let every = tree
                .triangles
                .iter()
                .filter_map(|triangle| meets(triangle, start, direction));
            let nearest = every.reduce(f32::min);
            assert_eq!(trace(&tree, &[0], start, direction), nearest, "ray {ray}");
            found += usize::from(nearest.is_some());
        }
        assert!(found > 50, "{found} rays met anything");
    }

    #[test]
    fn every_triangle_lies_in_one_leaf_and_in_the_boxes_above_it() {
        fn visit(tree: &TriangleTree, place: usize, uses: &mut [u32]) -> Aabb {
            let node = tree.nodes[place];
            let inside = if node.count == 0 {
                let before = visit(tree, place + 1, uses);
                joined(&before, &visit(tree, node.first as usize, uses))
            } else {
                assert!(node.count as usize <= LEAF_SIZE * 4);
                let range = node.first as usize..(node.first + node.count) as usize;
                uses[range.clone()].iter_mut().for_each(|uses| *uses += 1);
                let corners = tree.triangles[range].iter().flat_map(|triangle| {
                    let corner = Vec3::from(triangle.corner);
                    [Vec3::ZERO, triangle.edge_1.into(), triangle.edge_2.into()]
                        .map(|edge| (corner + edge).to_array())
                });
                Aabb::of_points(corners)
            };
            let around = Aabb {
                min: node.min,
                max: node.max,
            };
            let outside = (Vec3::from(around.min) - Vec3::from(inside.min))
                .max(Vec3::from(inside.max) - Vec3::from(around.max));
            assert!(outside.max_element() < 1e-4, "{around:?} around {inside:?}");
            around
        }
        let tree = TriangleTree::build(&scattered(1000));
        let mut uses = vec![0; tree.triangles.len()];
        visit(&tree, 0, &mut uses);
        assert_eq!(uses, vec![1; 1000]);
    }

    #[test]
    fn triangles_that_thin_out_stay_within_the_stack() {
        let triangles: Vec<Triangle> = (0..400)
            .map(|step| {
                let x = 0.9_f32.powi(step) * 100.0;
                triangle([[x, 0.0, 0.0], [x, 1.0, 0.0], [x, 0.0, 1.0]].map(Vec3::from))
            })
            .collect();
        let tree = TriangleTree::build(&triangles);
        let start = Vec3::new(-1.0, 0.2, 0.2);
        let direction = Vec3::new(1.0, 1e-6, 1e-6);
        assert!(trace(&tree, &[0, 0], start, direction).is_some());
    }

    #[test]
    fn a_tree_behind_another_is_followed_from_its_own_root() {
        let wall =
            |z: f32| triangle([[-1.0, -1.0, z], [1.0, -1.0, z], [0.0, 1.0, z]].map(Vec3::from));
        let still = TriangleTree::build(&[wall(-10.0)]);
        let moving = TriangleTree::build(&[wall(-5.0)]);
        let root = still.nodes.len() as u32;
        let mut both = still.clone();
        both.nodes
            .extend(moving.nodes_behind(root, still.triangles.len() as u32));
        both.triangles.extend(&moving.triangles);

        let direction = Vec3::new(1e-6, 1e-6, -1.0);
        let distance = |roots: &[u32]| trace(&both, roots, Vec3::ZERO, direction).unwrap();
        assert!((distance(&[0]) - 10.0).abs() < 1e-3);
        assert!((distance(&[0, root]) - 5.0).abs() < 1e-3);
        assert!(TriangleTree::build(&[]).nodes.is_empty());
    }

    #[test]
    fn color_packs_red_lowest_and_coverage_highest() {
        let mut red = triangle([Vec3::ZERO, Vec3::X, Vec3::Y]);
        red.color = [1.0, 0.0, 2.0];
        red.coverage = 0.5;
        assert_eq!(packed(&red).color, 0x80FF_00FF);
    }

    /// A flat square of `cells` by `cells` quads.
    fn sheet(size: f32, cells: u32) -> (Vec<Vec3>, Vec<u32>) {
        let side = cells + 1;
        let positions = (0..side * side).map(|place| {
            Vec3::new((place % side) as f32, 0.0, (place / side) as f32) * (size / cells as f32)
        });
        let corners = (0..cells * cells).flat_map(|place| {
            let corner = place % cells + place / cells * side;
            let beside = corner + side;
            [corner, beside, corner + 1, corner + 1, beside, beside + 1]
        });
        (positions.collect(), corners.collect())
    }

    #[test]
    fn a_fine_sheet_keeps_its_size_and_a_fraction_of_its_triangles() {
        let (positions, indices) = sheet(4.0, 80);
        let (corners, merged) = merged_by_cell(&positions, &indices, 0.25);
        assert!(merged.len() < indices.len() / 10, "{} left", merged.len());
        let area = |corners: &[Vec3], indices: &[u32]| -> f32 {
            let triangles = indices.as_chunks::<3>().0.iter();
            let areas = triangles.map(|triangle| {
                let [a, b, c] = triangle.map(|index| corners[index as usize]);
                (b - a).cross(c - a).y * 0.5
            });
            areas.sum()
        };
        assert!((area(&corners, &merged) - 16.0).abs() < 0.01);
    }

    #[test]
    fn a_coarse_mesh_stays_and_one_smaller_than_a_cell_goes() {
        let (positions, indices) = sheet(4.0, 2);
        let (corners, merged) = merged_by_cell(&positions, &indices, 0.25);
        assert_eq!((corners.len(), merged.len()), (9, indices.len()));
        let (positions, indices) = sheet(0.2, 20);
        assert_eq!(merged_by_cell(&positions, &indices, 0.25), (vec![], vec![]));
    }
}
