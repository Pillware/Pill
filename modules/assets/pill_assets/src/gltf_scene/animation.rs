//! The skins, clips and node tree of a glTF document.
//! # Responsibilities: read what moves a mesh's vertices, and refuse trees and indices that cannot be

use super::{accessor_layout, read_floats, Document, Extensions, IDENTITY};
use goth_gltf::{ComponentType, NodeTransform};

/// A node's place in its parent. Only nodes given in parts can be animated.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScenePlace {
    /// Column-major.
    Matrix([f32; 16]),
    /// The rotation is a quaternion, `xyzw`.
    Parts {
        translation: [f32; 3],
        rotation: [f32; 4],
        scale: [f32; 3],
    },
}

/// One node of the tree that joints are part of.
#[derive(Clone, Copy, Debug)]
pub struct SceneNode {
    pub parent: Option<usize>,
    pub place: ScenePlace,
}

/// The nodes that move a skinned mesh, each with the column-major matrix into its space.
#[derive(Clone, Debug)]
pub struct SceneSkin {
    pub joints: Vec<usize>,
    pub inverse_bind: Vec<[f32; 16]>,
}

/// Which 4 joints of one skin move each vertex of a mesh, and how much each does.
#[derive(Clone, Debug)]
pub struct SceneWeights {
    pub skin: usize,
    pub joints: Vec<[u16; 4]>,
    pub weights: Vec<[f32; 4]>,
}

/// The part of a node's place a channel moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SceneProperty {
    Translation,
    Rotation,
    Scale,
}

/// How a channel gets from one key to the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SceneInterpolation {
    Step,
    Linear,
    CubicSpline,
}

/// How one node moves in a clip: key times in seconds, and their values one after the other. A
/// cubic spline's key is a tangent in, a value and a tangent out.
#[derive(Clone, Debug)]
pub struct SceneChannel {
    pub node: usize,
    pub property: SceneProperty,
    pub interpolation: SceneInterpolation,
    pub times: Vec<f32>,
    pub values: Vec<f32>,
}

/// One animation of the file, `duration` seconds long.
#[derive(Clone, Debug)]
pub struct SceneClip {
    pub name: String,
    pub channels: Vec<SceneChannel>,
    pub duration: f32,
}

/// Every node with its parent.
pub(super) fn read_nodes(document: &Document) -> Result<Vec<SceneNode>, String> {
    let place = |node: &goth_gltf::Node<Extensions>| match node.transform() {
        NodeTransform::Matrix(matrix) => ScenePlace::Matrix(matrix),
        NodeTransform::Set {
            translation,
            rotation,
            scale,
        } => ScenePlace::Parts {
            translation,
            rotation,
            scale,
        },
    };
    let mut nodes: Vec<SceneNode> = document
        .nodes
        .iter()
        .map(|node| SceneNode {
            parent: None,
            place: place(node),
        })
        .collect();
    for (index, node) in document.nodes.iter().enumerate() {
        for &child in &node.children {
            let held = nodes
                .get_mut(child)
                .ok_or_else(|| format!("node {index}: child {child} out of range"))?;
            if held.parent.replace(index).is_some() {
                return Err(format!("node {child} has two parents"));
            }
        }
    }
    for start in 0..nodes.len() {
        let parents = std::iter::successors(nodes[start].parent, |&node| nodes[node].parent);
        if parents.take(nodes.len()).any(|node| node == start) {
            return Err(format!("node {start} is its own ancestor"));
        }
    }
    Ok(nodes)
}

/// Every skin, with the identity for a joint the file gives no matrix.
pub(super) fn read_skins(
    document: &Document,
    buffers: &[Vec<u8>],
) -> Result<Vec<SceneSkin>, String> {
    let read = |(index, skin): (usize, &goth_gltf::Skin)| {
        let nodes = document.nodes.len();
        if let Some(joint) = skin.joints.iter().find(|&&joint| joint >= nodes) {
            return Err(format!("skin {index}: joint node {joint} out of range"));
        }
        let inverse_bind = match skin.inverse_bind_matrices {
            Some(accessor) => read_floats(document, buffers, accessor)?
                .as_chunks::<16>()
                .0
                .to_vec(),
            None => vec![IDENTITY; skin.joints.len()],
        };
        if inverse_bind.len() < skin.joints.len() {
            return Err(format!("skin {index}: fewer matrices than joints"));
        }
        Ok(SceneSkin {
            joints: skin.joints.clone(),
            inverse_bind,
        })
    };
    document.skins.iter().enumerate().map(read).collect()
}

/// The joints and weights of a primitive drawn with `skin`, or `None` when it has none.
pub(super) fn read_weights(
    document: &Document,
    buffers: &[Vec<u8>],
    primitive: &goth_gltf::Primitive<Extensions>,
    (skin, joint_count): (usize, usize),
) -> Result<Option<SceneWeights>, String> {
    let attributes = &primitive.attributes;
    let (Some(joints), Some(weights)) = (attributes.joints_0, attributes.weights_0) else {
        return Ok(None);
    };
    let joints = read_joints(document, buffers, joints)?;
    if let Some(joint) = joints
        .as_flattened()
        .iter()
        .find(|&&joint| usize::from(joint) >= joint_count)
    {
        return Err(format!("joint {joint} of a skin with {joint_count}"));
    }
    Ok(Some(SceneWeights {
        skin,
        joints,
        weights: read_floats(document, buffers, weights)?
            .as_chunks::<4>()
            .0
            .to_vec(),
    }))
}

/// Joint numbers, which are never normalised.
fn read_joints(
    document: &Document,
    buffers: &[Vec<u8>],
    accessor: usize,
) -> Result<Vec<[u16; 4]>, String> {
    let (buffer, base, stride, size) = accessor_layout(document, buffers, accessor)?;
    let entry = &document.accessors[accessor];
    if entry.accessor_type.num_components() != 4 {
        return Err(format!("accessor {accessor}: joints come in fours"));
    }
    let number = |at: usize| match entry.component_type {
        ComponentType::UnsignedByte => Ok(u16::from(buffer[at])),
        ComponentType::UnsignedShort => Ok(u16::from_le_bytes([buffer[at], buffer[at + 1]])),
        other => Err(format!("accessor {accessor}: {other:?} joints")),
    };
    (0..entry.count)
        .map(|element| {
            let mut joints = [0; 4];
            for (component, joint) in joints.iter_mut().enumerate() {
                *joint = number(base + element * stride + component * size)?;
            }
            Ok(joints)
        })
        .collect()
}

/// Every animation. Channels that move a mesh's shape rather than a node are left out.
pub(super) fn read_clips(
    document: &Document,
    buffers: &[Vec<u8>],
) -> Result<Vec<SceneClip>, String> {
    let read = |(index, animation): (usize, &goth_gltf::Animation)| {
        let mut channels = Vec::with_capacity(animation.channels.len());
        for channel in &animation.channels {
            let property = match channel.target.path {
                goth_gltf::TargetPath::Translation => SceneProperty::Translation,
                goth_gltf::TargetPath::Rotation => SceneProperty::Rotation,
                goth_gltf::TargetPath::Scale => SceneProperty::Scale,
                goth_gltf::TargetPath::Weights => continue,
            };
            let Some(node) = channel.target.node else {
                continue;
            };
            let channel = read_channel(
                document,
                buffers,
                animation,
                channel.sampler,
                (node, property),
            )
            .map_err(|error| format!("animation {index}: {error}"))?;
            channels.push(channel);
        }
        let ends = channels.iter().filter_map(|channel| channel.times.last());
        Ok(SceneClip {
            name: animation
                .name
                .clone()
                .unwrap_or_else(|| format!("animation_{index}")),
            duration: ends.fold(0.0, |longest, &end| end.max(longest)),
            channels,
        })
    };
    document.animations.iter().enumerate().map(read).collect()
}

fn read_channel(
    document: &Document,
    buffers: &[Vec<u8>],
    animation: &goth_gltf::Animation,
    sampler: usize,
    (node, property): (usize, SceneProperty),
) -> Result<SceneChannel, String> {
    if node >= document.nodes.len() {
        return Err(format!("node {node} out of range"));
    }
    let keys = animation
        .samplers
        .get(sampler)
        .ok_or_else(|| format!("sampler {sampler} out of range"))?;
    let (interpolation, values_per_key) = match keys.interpolation {
        goth_gltf::Interpolation::Step => (SceneInterpolation::Step, 1),
        goth_gltf::Interpolation::Linear => (SceneInterpolation::Linear, 1),
        goth_gltf::Interpolation::CubicSpline => (SceneInterpolation::CubicSpline, 3),
    };
    let width = if property == SceneProperty::Rotation {
        4
    } else {
        3
    };
    let times = read_floats(document, buffers, keys.input)?;
    let values = read_floats(document, buffers, keys.output)?;
    if times.is_empty() || values.len() != times.len() * values_per_key * width {
        return Err(format!(
            "sampler {sampler}: {} values for {} keys",
            values.len(),
            times.len()
        ));
    }
    let is_ordered = times.windows(2).all(|pair| pair[0] < pair[1]);
    if !is_ordered || !times.iter().all(|time| time.is_finite()) {
        return Err(format!("sampler {sampler}: key times that do not grow"));
    }
    Ok(SceneChannel {
        node,
        property,
        interpolation,
        times,
        values,
    })
}

#[cfg(test)]
mod tests {
    use super::super::{parse, Scene};
    use super::*;

    /// One triangle on 2 joints, with joint numbers as bytes (accessor 1) or shorts (accessor 2),
    /// and a clip that moves the second joint by 2 along x in a second.
    fn skinned(joints: usize, nodes: &str) -> Result<Scene, String> {
        let floats = |values: &[f32]| -> Vec<u8> {
            values
                .iter()
                .flat_map(|value| value.to_le_bytes())
                .collect()
        };
        let numbers = [0u8, 1, 0, 0, 1, 0, 0, 0, 1, 1, 0, 0];
        let shorts = numbers
            .iter()
            .flat_map(|&number| u16::from(number).to_le_bytes());
        let buffer = [
            floats(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]),
            numbers.to_vec(),
            shorts.collect(),
            vec![255, 0, 0, 0, 51, 204, 0, 0, 128, 127, 0, 0],
            floats(&[0.0, 1.0]),
            floats(&[0.0, 0.0, 0.0, 2.0, 0.0, 0.0]),
        ];
        let buffer = buffer.concat();
        let gltf = format!(
            r#"{{"asset":{{"version":"2.0"}},"scene":0,"scenes":[{{"nodes":[0,1]}}],"nodes":[{nodes}],
            "skins":[{{"joints":[1,2]}}],
            "meshes":[{{"primitives":[{{"attributes":{{"POSITION":0,"JOINTS_0":{joints},"WEIGHTS_0":3}}}}]}}],
            "animations":[{{"name":"slide","channels":[{{"sampler":0,"target":{{"node":2,"path":"translation"}}}},
                {{"sampler":0,"target":{{"node":0,"path":"weights"}}}}],
                "samplers":[{{"input":4,"output":5}}]}}],
            "buffers":[{{"uri":"b.bin","byteLength":{}}}],
            "bufferViews":[{{"buffer":0,"byteLength":36}},{{"buffer":0,"byteOffset":36,"byteLength":12}},
                {{"buffer":0,"byteOffset":48,"byteLength":24}},{{"buffer":0,"byteOffset":72,"byteLength":12}},
                {{"buffer":0,"byteOffset":84,"byteLength":8}},{{"buffer":0,"byteOffset":92,"byteLength":24}}],
            "accessors":[{{"bufferView":0,"componentType":5126,"type":"VEC3","count":3}},
                {{"bufferView":1,"componentType":5121,"type":"VEC4","count":3}},
                {{"bufferView":2,"componentType":5123,"type":"VEC4","count":3}},
                {{"bufferView":3,"componentType":5121,"type":"VEC4","count":3,"normalized":true}},
                {{"bufferView":4,"componentType":5126,"type":"SCALAR","count":2}},
                {{"bufferView":5,"componentType":5126,"type":"VEC3","count":2}}]}}"#,
            buffer.len()
        );
        parse(gltf.as_bytes(), |_| Ok(buffer.clone()))
    }

    const NODES: &str =
        r#"{"mesh":0,"skin":0,"translation":[50,0,0]},{"children":[2],"translation":[0,1,0]},{}"#;

    #[test]
    fn skinned_mesh_keeps_its_own_space_joints_and_weights() {
        for joints in [1, 2] {
            let scene = skinned(joints, NODES).expect("parses");
            let mesh = &scene.meshes[0];
            assert_eq!(mesh.vertices[1].position, [1.0, 0.0, 0.0]);
            let weights = mesh.weights.as_ref().expect("a skinned mesh");
            assert_eq!(weights.joints, [[0, 1, 0, 0], [1, 0, 0, 0], [1, 1, 0, 0]]);
            assert_eq!(weights.weights[0], [1.0, 0.0, 0.0, 0.0]);
            assert_eq!(weights.weights[1], [0.2, 0.8, 0.0, 0.0]);
            assert_eq!(scene.skins[weights.skin].joints, [1, 2]);
            assert_eq!(scene.skins[weights.skin].inverse_bind, [IDENTITY; 2]);
            assert_eq!(scene.nodes[2].parent, Some(1));
        }
    }

    #[test]
    fn clip_holds_the_channels_that_move_nodes() {
        let scene = skinned(1, NODES).expect("parses");
        let [clip] = scene.clips.as_slice() else {
            panic!("{} clips", scene.clips.len());
        };
        assert_eq!((clip.name.as_str(), clip.duration), ("slide", 1.0));
        let [channel] = clip.channels.as_slice() else {
            panic!("{} channels", clip.channels.len());
        };
        assert_eq!(
            (channel.node, channel.property),
            (2, SceneProperty::Translation)
        );
        assert_eq!(channel.interpolation, SceneInterpolation::Linear);
        assert_eq!(channel.values[3..], [2.0, 0.0, 0.0]);
    }

    #[test]
    fn node_that_is_its_own_ancestor_is_refused() {
        let nodes = r#"{"mesh":0,"skin":0},{"children":[2]},{"children":[1]}"#;
        let error = skinned(1, nodes).expect_err("a cycle");
        assert!(error.contains("ancestor"), "{error}");
    }
}
