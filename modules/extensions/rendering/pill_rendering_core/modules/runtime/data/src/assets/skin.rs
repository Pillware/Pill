//! # Responsibilities
//! - Holds what moves a mesh's vertices, and poses them by the formulas of the glTF 2.0 standard.

// Standard library
use std::sync::Arc;

// External crates
use glam::{Mat3, Mat4, Quat, Vec3, Vec4};

// Current crate
use super::MeshVertex;

/// Where a node is in its parent.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NodePlace {
    pub translation: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
}

impl NodePlace {
    fn matrix(&self) -> Mat4 {
        Mat4::from_scale_rotation_translation(self.scale, self.rotation, self.translation)
    }
}

/// One node of a skeleton, and where it is when no clip moves it.
#[derive(Clone, Copy, Debug)]
pub struct SkeletonNode {
    pub parent: Option<usize>,
    pub rest: NodePlace,
}

/// The nodes that move one mesh, each with the matrix from the mesh into its space.
#[derive(Clone, Debug)]
pub struct Joints {
    pub nodes: Vec<usize>,
    pub inverse_bind: Vec<Mat4>,
}

/// The part of a node's place a channel moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipProperty {
    Translation,
    Rotation,
    Scale,
}

/// How a channel gets from one key to the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipInterpolation {
    Step,
    Linear,
    CubicSpline,
}

/// How a clip moves one node: key times in seconds, and their values one after the other. A cubic
/// spline's key is a tangent in, a value and a tangent out.
#[derive(Clone, Debug)]
pub struct ClipChannel {
    pub node: usize,
    pub property: ClipProperty,
    pub interpolation: ClipInterpolation,
    pub times: Vec<f32>,
    pub values: Vec<f32>,
}

/// One animation, `duration` seconds long.
#[derive(Clone, Debug)]
pub struct AnimationClip {
    pub name: String,
    pub channels: Vec<ClipChannel>,
    pub duration: f32,
}

/// The nodes of a model with all that moves them, shared by every mesh of it.
#[derive(Clone, Debug)]
pub struct Skeleton {
    nodes: Vec<SkeletonNode>,
    parents_first: Vec<usize>,
    skins: Vec<Joints>,
    clips: Vec<AnimationClip>,
}

impl Skeleton {
    /// A skeleton of nodes that each have one parent at most, and are no ancestor of themselves.
    pub fn new(nodes: Vec<SkeletonNode>, skins: Vec<Joints>, clips: Vec<AnimationClip>) -> Self {
        let mut parents_first = Vec::with_capacity(nodes.len());
        let mut listed = vec![false; nodes.len()];
        for start in 0..nodes.len() {
            let first = parents_first.len();
            let mut next = Some(start);
            while let Some(node) = next.filter(|&node| !listed[node]) {
                listed[node] = true;
                parents_first.push(node);
                next = nodes[node].parent;
            }
            parents_first[first..].reverse();
        }
        Self {
            nodes,
            parents_first,
            skins,
            clips,
        }
    }

    /// The animations, in the order the model's file has them.
    pub fn clips(&self) -> &[AnimationClip] {
        &self.clips
    }

    /// Every node's place in the model at `time` of `clip`, or at rest without one.
    fn pose(&self, clip: Option<&AnimationClip>, time: f32) -> Vec<Mat4> {
        let mut places: Vec<NodePlace> = self.nodes.iter().map(|node| node.rest).collect();
        for channel in clip.iter().flat_map(|clip| &clip.channels) {
            let value = channel.sample(time);
            let place = &mut places[channel.node];
            match channel.property {
                ClipProperty::Translation => place.translation = value.truncate(),
                ClipProperty::Rotation => place.rotation = Quat::from_vec4(value),
                ClipProperty::Scale => place.scale = value.truncate(),
            }
        }
        let mut posed = vec![Mat4::IDENTITY; self.nodes.len()];
        for &node in &self.parents_first {
            let local = places[node].matrix();
            let parent = self.nodes[node].parent;
            posed[node] = parent.map_or(local, |parent| posed[parent] * local);
        }
        posed
    }
}

impl ClipChannel {
    /// The value at `time`: `xyz`, or `xyzw` for a rotation. Times outside the keys take the
    /// nearest end's, and what is no time the first.
    fn sample(&self, time: f32) -> Vec4 {
        let is_rotation = self.property == ClipProperty::Rotation;
        let width = if is_rotation { 4 } else { 3 };
        let (parts, value) = match self.interpolation {
            ClipInterpolation::CubicSpline => (3, 1),
            _ => (1, 0),
        };
        let at = |key: usize, part: usize| {
            let first = (key * parts + part) * width;
            let mut read = [0.0; 4];
            read[..width].copy_from_slice(&self.values[first..first + width]);
            Vec4::from_array(read)
        };
        let last = self.times.len() - 1;
        if time.is_nan() || time <= self.times[0] {
            return at(0, value);
        }
        if time >= self.times[last] {
            return at(last, value);
        }
        let key = self.times.partition_point(|&key| key <= time) - 1;
        let length = self.times[key + 1] - self.times[key];
        let t = (time - self.times[key]) / length;
        match self.interpolation {
            ClipInterpolation::Step => at(key, 0),
            ClipInterpolation::Linear if is_rotation => {
                let [from, to] = [key, key + 1].map(|key| Quat::from_vec4(at(key, 0)));
                from.slerp(to, t).into()
            }
            ClipInterpolation::Linear => at(key, 0).lerp(at(key + 1, 0), t),
            ClipInterpolation::CubicSpline => {
                let (t2, t3) = (t * t, t * t * t);
                let curve = (2.0 * t3 - 3.0 * t2 + 1.0) * at(key, 1)
                    + length * (t3 - 2.0 * t2 + t) * at(key, 2)
                    + (3.0 * t2 - 2.0 * t3) * at(key + 1, 1)
                    + length * (t3 - t2) * at(key + 1, 0);
                if is_rotation {
                    curve.normalize()
                } else {
                    curve
                }
            }
        }
    }
}

/// A box by its least and largest corner.
type Corners = (Vec3, Vec3);

/// What moves one mesh: for each vertex 4 joints and how much each does.
#[derive(Clone, Debug)]
pub struct MeshSkin {
    skeleton: Arc<Skeleton>,
    skin: usize,
    joints: Vec<[u16; 4]>,
    weights: Vec<[f32; 4]>,
    flat_normals: bool,
    joint_boxes: Vec<Option<Corners>>,
    unmoved_box: Option<Corners>,
}

impl MeshSkin {
    /// The skin of `vertices`, moved by the skeleton's skin of that number. With `flat_normals`
    /// every 3 vertices are a triangle, and take the side it shows in each pose.
    pub fn new(
        skeleton: Arc<Skeleton>,
        skin: usize,
        (joints, weights): (Vec<[u16; 4]>, Vec<[f32; 4]>),
        flat_normals: bool,
        vertices: &[MeshVertex],
    ) -> Self {
        let mut joint_boxes = vec![None; skeleton.skins[skin].nodes.len()];
        let mut unmoved_box = None;
        let grow = |corners: &mut Option<Corners>, position: Vec3| {
            let (low, high) = corners.get_or_insert((position, position));
            (*low, *high) = (low.min(position), high.max(position));
        };
        for ((vertex, joints), weights) in vertices.iter().zip(&joints).zip(&weights) {
            let position = Vec3::from(vertex.position);
            if *weights == [0.0; 4] {
                grow(&mut unmoved_box, position);
            }
            for (&joint, _) in joints
                .iter()
                .zip(weights)
                .filter(|(_, &weight)| weight > 0.0)
            {
                grow(&mut joint_boxes[usize::from(joint)], position);
            }
        }
        Self {
            skeleton,
            skin,
            joints,
            weights,
            flat_normals,
            joint_boxes,
            unmoved_box,
        }
    }

    /// The animations that move the mesh.
    pub fn clips(&self) -> &[AnimationClip] {
        &self.skeleton.clips
    }

    /// The 4 joints of each vertex.
    pub fn joints(&self) -> &[[u16; 4]] {
        &self.joints
    }

    /// How much each of its 4 joints moves a vertex. One with none at all stays where it is.
    pub fn weights(&self) -> &[[f32; 4]] {
        &self.weights
    }

    /// Whether every 3 vertices are a triangle that gives them its normal.
    pub fn flat_normals(&self) -> bool {
        self.flat_normals
    }

    /// What each joint does to the vertices it moves, at `time` of the clip of that number. A
    /// number no clip has gives the skeleton at rest.
    pub fn pose(&self, clip: u32, time: f32) -> Vec<Mat4> {
        let posed = self.skeleton.pose(self.clips().get(clip as usize), time);
        let joints = &self.skeleton.skins[self.skin];
        let nodes = joints.nodes.iter().zip(&joints.inverse_bind);
        nodes
            .map(|(&node, inverse_bind)| posed[node] * *inverse_bind)
            .collect()
    }

    /// A box around every vertex in a pose, by its least and largest corner. Each vertex is
    /// between the places its joints take it to, so the joints' moved boxes hold it.
    pub fn bounds(&self, pose: &[Mat4]) -> Option<([f32; 3], [f32; 3])> {
        let moved = self.joint_boxes.iter().zip(pose);
        let moved = moved.filter_map(|(corners, joint)| Some(((*corners)?, *joint)));
        let unmoved = self.unmoved_box.map(|corners| (corners, Mat4::IDENTITY));
        let boxes = moved.chain(unmoved).map(|((low, high), joint)| {
            let center = joint.transform_point3((low + high) * 0.5);
            let turn = Mat3::from_mat4(joint);
            let turn = Mat3::from_cols(turn.x_axis.abs(), turn.y_axis.abs(), turn.z_axis.abs());
            let extent = turn * ((high - low) * 0.5);
            (center - extent, center + extent)
        });
        let around = boxes.reduce(|one, other| (one.0.min(other.0), one.1.max(other.1)));
        around.map(|(low, high)| (low.to_array(), high.to_array()))
    }

    /// The mesh's vertices in a pose, as the skinning shader writes them.
    pub fn posed(&self, vertices: &[MeshVertex], pose: &[Mat4]) -> Vec<MeshVertex> {
        let weighted = vertices.iter().zip(&self.joints).zip(&self.weights);
        let mut posed: Vec<MeshVertex> = weighted
            .map(|((vertex, joints), weights)| {
                if *weights == [0.0; 4] {
                    return *vertex;
                }
                let moved = joints.iter().zip(weights);
                let joint: Mat4 = moved
                    .map(|(&joint, &weight)| pose[usize::from(joint)] * weight)
                    .sum();
                let turn = Mat3::from_mat4(joint);
                let turned = |axis: [f32; 3]| (turn * Vec3::from(axis)).normalize_or_zero().into();
                let normal = turn.inverse().transpose() * Vec3::from(vertex.normal);
                MeshVertex {
                    position: joint.transform_point3(vertex.position.into()).into(),
                    texture_coordinates: vertex.texture_coordinates,
                    normal: normal.normalize_or_zero().into(),
                    tangent: turned(vertex.tangent),
                    bitangent: turned(vertex.bitangent),
                }
            })
            .collect();
        if self.flat_normals {
            for triangle in posed.as_chunks_mut::<3>().0 {
                let [a, b, c] = triangle.map(|vertex| Vec3::from(vertex.position));
                let normal = (b - a).cross(c - a).normalize_or_zero();
                for vertex in triangle {
                    vertex.normal = normal.into();
                }
            }
        }
        posed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REST: NodePlace = NodePlace {
        translation: Vec3::ZERO,
        rotation: Quat::IDENTITY,
        scale: Vec3::ONE,
    };

    fn channel(
        property: ClipProperty,
        interpolation: ClipInterpolation,
        times: &[f32],
        values: &[f32],
    ) -> ClipChannel {
        ClipChannel {
            node: 0,
            property,
            interpolation,
            times: times.to_vec(),
            values: values.to_vec(),
        }
    }

    fn close(a: Vec4, b: Vec4) -> bool {
        (a - b).abs().max_element() < 1e-5
    }

    fn vertex(position: [f32; 3]) -> MeshVertex {
        MeshVertex {
            position,
            texture_coordinates: [0.0; 2],
            normal: [0.0, 1.0, 0.0],
            tangent: [1.0, 0.0, 0.0],
            bitangent: [0.0, 0.0, 1.0],
        }
    }

    /// `vertex` moved by `weights` of joints that are each a node of their own.
    fn skin_of(
        nodes: &[SkeletonNode],
        vertices: &[MeshVertex],
        weights: &[([u16; 4], [f32; 4])],
    ) -> MeshSkin {
        let joints = Joints {
            nodes: (0..nodes.len()).collect(),
            inverse_bind: vec![Mat4::IDENTITY; nodes.len()],
        };
        let skeleton = Skeleton::new(nodes.to_vec(), vec![joints], Vec::new());
        let weights = weights.iter().copied().unzip();
        MeshSkin::new(Arc::new(skeleton), 0, weights, false, vertices)
    }

    fn at(x: f32, parent: Option<usize>) -> SkeletonNode {
        SkeletonNode {
            parent,
            rest: NodePlace {
                translation: Vec3::new(x, 0.0, 0.0),
                ..REST
            },
        }
    }

    #[test]
    fn step_channel_holds_the_key_before() {
        let held = channel(
            ClipProperty::Translation,
            ClipInterpolation::Step,
            &[0.0, 1.0],
            &[1.0, 2.0, 3.0, 9.0, 9.0, 9.0],
        );
        assert_eq!(held.sample(0.7), Vec4::new(1.0, 2.0, 3.0, 0.0));
    }

    #[test]
    fn channel_at_no_time_stands_at_its_first_key() {
        let moved = channel(
            ClipProperty::Scale,
            ClipInterpolation::Linear,
            &[0.0, 1.0],
            &[1.0, 2.0, 3.0, 9.0, 9.0, 9.0],
        );
        assert_eq!(moved.sample(f32::NAN), Vec4::new(1.0, 2.0, 3.0, 0.0));
    }

    #[test]
    fn linear_channel_mixes_2_keys_and_stays_at_the_ends() {
        let moved = channel(
            ClipProperty::Translation,
            ClipInterpolation::Linear,
            &[1.0, 3.0],
            &[0.0, 0.0, 0.0, 4.0, 8.0, -4.0],
        );
        assert!(close(moved.sample(1.5), Vec4::new(1.0, 2.0, -1.0, 0.0)));
        assert_eq!(moved.sample(0.0), Vec4::ZERO);
        assert_eq!(moved.sample(5.0), Vec4::new(4.0, 8.0, -4.0, 0.0));
    }

    #[test]
    fn rotation_takes_the_short_way_and_stands_still_without_nan() {
        let quarter = -Vec4::from(Quat::from_rotation_z(std::f32::consts::FRAC_PI_2));
        let turned = |end: Vec4| {
            let values = [Vec4::W, end].map(|rotation| rotation.to_array()).concat();
            let keys = channel(
                ClipProperty::Rotation,
                ClipInterpolation::Linear,
                &[0.0, 1.0],
                &values,
            );
            Quat::from_vec4(keys.sample(0.5))
        };
        let eighth = Quat::from_rotation_z(std::f32::consts::FRAC_PI_4);
        assert!(turned(quarter).angle_between(eighth) < 1e-3);
        assert!(close(turned(Vec4::W).into(), Vec4::W));
    }

    #[test]
    fn cubic_channel_follows_its_tangents_and_ends_on_its_values() {
        // Halfway through 2 s: 0.5 * 0 + 2 * 0.125 * 1 + 0.5 * 1 - 2 * 0.125 * 3 = 0.
        #[rustfmt::skip]
        let values = [
            9.0, 0.0, 0.0,  0.0, 0.0, 0.0,  1.0, 0.0, 0.0,
            3.0, 0.0, 0.0,  1.0, 0.0, 0.0,  9.0, 0.0, 0.0,
        ];
        let curve = channel(
            ClipProperty::Translation,
            ClipInterpolation::CubicSpline,
            &[0.0, 2.0],
            &values,
        );
        assert!(close(curve.sample(1.0), Vec4::ZERO));
        assert!(close(curve.sample(2.0), Vec4::X));
    }

    #[test]
    fn child_listed_before_its_parent_moves_with_it() {
        let skin = skin_of(&[at(1.0, Some(1)), at(10.0, None)], &[], &[]);
        let pose = skin.pose(0, 0.0);
        assert_eq!((pose[0].w_axis.x, pose[1].w_axis.x), (11.0, 10.0));
    }

    #[test]
    fn vertex_follows_its_joints_by_their_weights() {
        let vertices = [vertex([0.0, 5.0, 0.0]), vertex([1.0, 2.0, 3.0])];
        let weights = [([0, 1, 0, 0], [0.75, 0.25, 0.0, 0.0]), ([0; 4], [0.0; 4])];
        let skin = skin_of(&[at(1.0, None), at(-1.0, None)], &vertices, &weights);
        let pose = skin.pose(0, 0.0);
        let posed = skin.posed(&vertices, &pose);
        assert_eq!(posed[0].position, [0.5, 5.0, 0.0]);
        assert_eq!(posed[1].position, [1.0, 2.0, 3.0]);
        let (low, high) = skin.bounds(&pose).expect("2 vertices");
        assert_eq!((low, high), ([-1.0, 2.0, 0.0], [1.0, 5.0, 3.0]));
    }

    #[test]
    fn bind_pose_leaves_a_vertex_where_it_is() {
        let place = NodePlace {
            translation: Vec3::new(1.0, 2.0, 3.0),
            rotation: Quat::from_rotation_y(0.7),
            scale: Vec3::splat(2.0),
        };
        let node = SkeletonNode {
            parent: None,
            rest: place,
        };
        let joints = Joints {
            nodes: vec![0],
            inverse_bind: vec![place.matrix().inverse()],
        };
        let skeleton = Skeleton::new(vec![node], vec![joints], Vec::new());
        let vertices = [vertex([0.3, -0.2, 0.9])];
        let weights = (vec![[0; 4]], vec![[1.0, 0.0, 0.0, 0.0]]);
        let skin = MeshSkin::new(Arc::new(skeleton), 0, weights, false, &vertices);
        let posed = skin.posed(&vertices, &skin.pose(0, 0.0));
        let moved = Vec3::from(posed[0].position) - Vec3::from(vertices[0].position);
        assert!(moved.length() < 1e-5, "{moved}");
    }

    #[test]
    fn stretched_surface_keeps_its_normal_upright() {
        let node = SkeletonNode {
            parent: None,
            rest: NodePlace {
                scale: Vec3::new(2.0, 1.0, 1.0),
                ..REST
            },
        };
        let mut slope = vertex([0.0; 3]);
        slope.normal = Vec3::new(1.0, 1.0, 0.0).normalize().into();
        let skin = skin_of(&[node], &[slope], &[([0; 4], [1.0, 0.0, 0.0, 0.0])]);
        let posed = skin.posed(&[slope], &skin.pose(0, 0.0));
        let expected = Vec3::new(1.0, 2.0, 0.0).normalize();
        assert!((Vec3::from(posed[0].normal) - expected).length() < 1e-5);
    }
}
